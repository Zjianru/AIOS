//! 思考档按目录类型发、400 点名 output_config 去掉重发、输出上限先进预算。

use std::sync::{Arc, Mutex};

use model::request_log::{RequestEvent, RequestLogSink};
use model::resolve::{
    EffortTable, EffortVariant, ModelResolution, NumberValue, ReasoningKind, ReasoningValue, Source,
};
use model::{CancelToken, DeepSeek, DeepSeekConfig, Effort, ModelError, ToolRequest, budget_of};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::common::{SequenceResponder, test_credential};

/// 按一次请求的有效输出上限算实发档：≤2048 不发思考字段，实际是 none；
/// 4096 才真发配置的档。后台读面（看图等）据此记实际事实。
#[test]
fn sent_effort_is_none_when_the_output_limit_skips_thinking() {
    let client = DeepSeek::with_catalog_resolution(
        config("http://127.0.0.1:1", "deepseek-flash"),
        test_credential(),
    )
    .expect("构造");
    client.begin_turn();
    assert_eq!(client.sent_effort(1024), "none", "≤2048 不发思考");
    assert_eq!(client.sent_effort(2048), "none", "边界 2048 也不发");
    assert_eq!(client.sent_effort(4096), "high", "4096 真发配置的 high");
}

const TEXT_SSE: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"m\",\"content\":[],\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}\n\n",
    "event: content_block_start\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"好\"}}\n\n",
    "event: content_block_stop\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
    "event: message_stop\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

fn ok() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(TEXT_SSE)
}

fn bad(status: u16, message: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(json!({
        "type": "error",
        "error": {"type": "invalid_request_error", "message": message}
    }))
}

fn config(uri: &str, model: &str) -> DeepSeekConfig {
    DeepSeekConfig {
        provider: "custom".to_owned(),
        base_url: uri.to_owned(),
        model: model.to_owned(),
        max_tokens: 2_048,
        context_window: model::resolve::DEFAULT_CONTEXT_WINDOW,
        effort: Effort::new("high"),
        tool_update: None,
        supports_images: false,
    }
}

fn variant(name: &str, body: Value) -> EffortVariant {
    EffortVariant {
        name: name.to_owned(),
        body,
        headers: std::collections::BTreeMap::new(),
    }
}

fn reasoning(kind: ReasoningKind, efforts: &[&str], table: Vec<EffortVariant>) -> ModelResolution {
    let reasoning = ReasoningValue {
        kind,
        efforts: efforts.iter().map(|level| (*level).to_owned()).collect(),
        source: Source::Catalog,
    };
    ModelResolution {
        name: model::resolve::NameValue {
            value: "test".to_owned(),
            source: Source::Catalog,
        },
        context_window: NumberValue {
            value: 200_000,
            source: Source::Default,
        },
        max_tokens: NumberValue {
            value: 64_000,
            source: Source::Catalog,
        },
        price: model::resolve::PriceValue::EMPTY,
        reasoning,
        effort_table: EffortTable {
            variants: table,
            source: Source::Catalog,
            edited: 0,
        },
        images: model::resolve::ModelResolution::default().images,
        by: Default::default(),
    }
}

fn effort_table(levels: &[&str]) -> Vec<EffortVariant> {
    levels
        .iter()
        .map(|level| {
            let body = if *level == "none" {
                json!({"thinking": {"type": "disabled"}})
            } else {
                json!({
                    "thinking": {
                        "type": "enabled",
                        "budget_tokens": budget_of(level)
                    },
                    "output_config": {"effort": level}
                })
            };
            variant(level, body)
        })
        .collect()
}

fn budget_table() -> Vec<EffortVariant> {
    ["high", "max"]
        .iter()
        .map(|level| {
            variant(
                level,
                json!({"thinking": {"type": "enabled", "budget_tokens": budget_of(level)}}),
            )
        })
        .collect()
}

fn toggle_table() -> Vec<EffortVariant> {
    vec![
        variant("none", json!({"thinking": {"type": "disabled"}})),
        variant(
            "thinking",
            json!({"thinking": {"type": "enabled", "budget_tokens": budget_of("high")}}),
        ),
    ]
}

fn cancel() -> CancelToken {
    CancelToken::new(
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        Arc::new(tokio::sync::Notify::new()),
    )
}

async fn drain(deepseek: &DeepSeek) -> Result<(), ModelError> {
    let mut stream = deepseek
        .stream(&[], &ToolRequest::default(), &cancel())
        .await?;
    while let Some(chunk) = stream.next().await {
        chunk?;
    }
    Ok(())
}

fn body_of(request: &Request) -> Value {
    serde_json::from_slice(&request.body).expect("请求体是 JSON")
}

fn thinking(value: &Value) -> Option<(&str, Option<u64>)> {
    value.get("thinking").map(|thinking| {
        (
            thinking["type"].as_str().expect("thinking.type"),
            thinking.get("budget_tokens").and_then(Value::as_u64),
        )
    })
}

fn output_effort(value: &Value) -> Option<&str> {
    value
        .get("output_config")
        .and_then(|config| config.get("effort"))
        .and_then(Value::as_str)
}

async fn mount(server: &MockServer, responses: Vec<ResponseTemplate>) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(responses))
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn effort_budget_and_toggle_send_their_own_fields() {
    let server = MockServer::start().await;
    let responses = vec![ok(), ok(), ok()];
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(responses))
        .expect(3)
        .mount(&server)
        .await;

    let effort_model =
        DeepSeek::with_catalog_resolution(config(&server.uri(), "model-a"), test_credential())
            .expect("构造");
    effort_model.set_turn_resolution(Some(reasoning(
        ReasoningKind::Effort,
        &["low", "medium", "high", "max"],
        effort_table(&["low", "medium", "high", "max"]),
    )));
    effort_model.begin_turn();
    drain(&effort_model).await.expect("effort 请求");

    let budget_model =
        DeepSeek::with_catalog_resolution(config(&server.uri(), "model-b"), test_credential())
            .expect("构造");
    budget_model.set_turn_resolution(Some(reasoning(
        ReasoningKind::BudgetTokens,
        &[],
        budget_table(),
    )));
    budget_model.begin_turn();
    drain(&budget_model).await.expect("budget 请求");

    let toggle_model =
        DeepSeek::with_catalog_resolution(config(&server.uri(), "model-c"), test_credential())
            .expect("构造");
    toggle_model.set_turn_resolution(Some(reasoning(ReasoningKind::Toggle, &[], toggle_table())));
    toggle_model.begin_turn();
    drain(&toggle_model).await.expect("toggle 请求");

    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 3);
    let bodies: Vec<Value> = requests.iter().map(body_of).collect();
    assert_eq!(output_effort(&bodies[0]), Some("high"));
    assert_eq!(thinking(&bodies[0]), Some(("enabled", Some(24_000))));
    assert_eq!(bodies[0]["max_tokens"], 64_000);
    assert_eq!(output_effort(&bodies[1]), None, "budget_tokens 只发预算");
    assert_eq!(thinking(&bodies[1]), Some(("enabled", Some(24_000))));
    assert_eq!(output_effort(&bodies[2]), None, "toggle 只开关");
    assert_eq!(thinking(&bodies[2]), Some(("enabled", Some(24_000))));
}

#[tokio::test]
async fn catalog_type_beats_a_model_name_that_says_otherwise() {
    let server = MockServer::start().await;
    mount(&server, vec![ok()]).await;
    let deepseek = DeepSeek::with_catalog_resolution(
        config(&server.uri(), "MiniMax-M3.1-Flash"),
        test_credential(),
    )
    .expect("构造");
    deepseek.set_turn_resolution(Some(reasoning(
        ReasoningKind::BudgetTokens,
        &[],
        budget_table(),
    )));
    deepseek.begin_turn();
    drain(&deepseek).await.expect("请求");
    let requests = server.received_requests().await.expect("请求记录");
    let body = body_of(&requests[0]);
    assert_eq!(
        output_effort(&body),
        None,
        "名字像 effort 模型，目录说 budget_tokens 就只发预算"
    );
    assert_eq!(thinking(&body), Some(("enabled", Some(24_000))));
}

#[tokio::test]
async fn a_refused_output_config_is_dropped_once_and_remembered_per_connection() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![
            bad(400, "output_config: Extra inputs are not permitted"),
            ok(),
            ok(),
        ]))
        .expect(3)
        .mount(&server)
        .await;

    let events: Arc<Mutex<Vec<RequestEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink: RequestLogSink = {
        let events = Arc::clone(&events);
        Arc::new(move |event| events.lock().expect("events").push(event))
    };
    model::request_log::set_log_sink(Some(sink));

    let deepseek =
        DeepSeek::with_catalog_resolution(config(&server.uri(), "model-a"), test_credential())
            .expect("构造");
    deepseek.set_turn_resolution(Some(reasoning(
        ReasoningKind::Effort,
        &["low", "medium", "high", "max"],
        effort_table(&["low", "medium", "high", "max"]),
    )));
    deepseek.begin_turn();
    drain(&deepseek).await.expect("去掉后重发成功");
    deepseek.begin_turn();
    drain(&deepseek).await.expect("同一连接下一轮");

    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 3, "400 + 重发 + 下一轮");
    let bodies: Vec<Value> = requests.iter().map(body_of).collect();
    assert!(bodies[0].get("output_config").is_some());
    assert!(bodies[0].get("thinking").is_some(), "预算在第一次请求里");
    assert!(
        bodies[1].get("output_config").is_none(),
        "重发的请求没有 output_config"
    );
    assert!(bodies[1].get("thinking").is_some(), "预算照发");
    assert!(
        bodies[2].get("output_config").is_none(),
        "同一连接下一轮也不再带"
    );
    assert!(bodies[2].get("thinking").is_some());
    let events = events.lock().expect("events");
    assert_eq!(events.len(), 1, "同一连接只记一条：{events:?}");
    match &events[0] {
        RequestEvent::OutputConfigRefused(refusal) => {
            assert_eq!(refusal.status, 400);
            assert_eq!(refusal.model, "model-a");
            assert_eq!(refusal.provider, "custom");
            assert_eq!(refusal.base_url, server.uri());
        }
    }
    model::request_log::set_log_sink(None);
}

#[tokio::test]
async fn an_invalid_value_is_reported_as_is_and_sent_again_next_time() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![
            bad(
                400,
                "invalid value for output_config.effort: 'max' must be one of ['low','high']",
            ),
            ok(),
        ]))
        .expect(2)
        .mount(&server)
        .await;

    let events: Arc<Mutex<Vec<RequestEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink: RequestLogSink = {
        let events = Arc::clone(&events);
        Arc::new(move |event| events.lock().expect("events").push(event))
    };
    model::request_log::set_log_sink(Some(sink));

    let deepseek =
        DeepSeek::with_catalog_resolution(config(&server.uri(), "model-a"), test_credential())
            .expect("构造");
    deepseek.set_turn_resolution(Some(reasoning(
        ReasoningKind::Effort,
        &["low", "high", "max"],
        effort_table(&["low", "high", "max"]),
    )));
    deepseek.begin_turn();
    let error = drain(&deepseek).await.expect_err("值不对要原样报错");
    assert!(
        error
            .message
            .contains("invalid value for output_config.effort"),
        "原文返回：{}",
        error.message
    );
    drain(&deepseek).await.expect("下一次照发");

    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 2);
    let bodies: Vec<Value> = requests.iter().map(body_of).collect();
    assert!(bodies[0].get("output_config").is_some());
    assert!(
        bodies[1].get("output_config").is_some(),
        "值错误不去掉字段，下一次照发"
    );
    assert_eq!(
        events.lock().expect("events").len(),
        0,
        "值错误不记以后不发"
    );
    model::request_log::set_log_sink(None);
}

#[tokio::test]
async fn a_sixteen_k_output_limit_caps_the_max_budget() {
    let server = MockServer::start().await;
    mount(&server, vec![ok()]).await;
    let mut resolution = reasoning(
        ReasoningKind::Effort,
        &["low", "medium", "high", "max"],
        effort_table(&["low", "medium", "high", "max"]),
    );
    resolution.max_tokens = NumberValue {
        value: 16_000,
        source: Source::User,
    };
    let deepseek =
        DeepSeek::with_catalog_resolution(config(&server.uri(), "model-a"), test_credential())
            .expect("构造");
    deepseek.set_turn_resolution(Some(resolution));
    deepseek.begin_turn();
    drain(&deepseek).await.expect("不 400");

    let requests = server.received_requests().await.expect("请求记录");
    let body = body_of(&requests[0]);
    assert_eq!(body["max_tokens"], 16_000);
    assert_eq!(thinking(&body), Some(("enabled", Some(14_976))));
    assert!(
        thinking(&body).expect("thinking").1.expect("预算")
            < body["max_tokens"].as_u64().expect("max"),
        "预算小于 max_tokens：{body}"
    );
}

#[tokio::test]
async fn a_user_written_budget_is_sent_as_written() {
    let server = MockServer::start().await;
    mount(&server, vec![ok()]).await;
    let mut table = effort_table(&["low", "high", "max"]);
    table
        .iter_mut()
        .find(|variant| variant.name == "high")
        .expect("high")
        .body["thinking"]["budget_tokens"] = json!(2_000);
    let mut resolution = reasoning(ReasoningKind::Effort, &["low", "high", "max"], table);
    resolution.effort_table.source = Source::User;
    resolution.effort_table.edited = 1;
    resolution.max_tokens = NumberValue {
        value: 64_000,
        source: Source::Catalog,
    };

    let deepseek =
        DeepSeek::with_catalog_resolution(config(&server.uri(), "model-a"), test_credential())
            .expect("构造");
    deepseek.set_turn_resolution(Some(resolution));
    deepseek.begin_turn();
    drain(&deepseek).await.expect("用户写的预算照发");

    let requests = server.received_requests().await.expect("请求记录");
    let body = body_of(&requests[0]);
    assert_eq!(body["max_tokens"], 64_000);
    assert_eq!(
        thinking(&body),
        Some(("enabled", Some(2_000))),
        "用户档写的 2000 不被内核按 上限−1024 换掉：{body}"
    );
    assert_eq!(output_effort(&body), Some("high"));
}

#[tokio::test]
async fn a_user_written_budget_over_the_limit_is_sent_and_the_vendor_400_is_reported_raw() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![
            bad(
                400,
                "thinking.budget_tokens: 100000 must be less than max_tokens",
            ),
            ok(),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    let mut table = effort_table(&["low", "high", "max"]);
    table
        .iter_mut()
        .find(|variant| variant.name == "high")
        .expect("high")
        .body["thinking"]["budget_tokens"] = json!(100_000);
    let mut resolution = reasoning(ReasoningKind::Effort, &["low", "high", "max"], table);
    resolution.effort_table.source = Source::User;
    resolution.effort_table.edited = 1;
    resolution.max_tokens = NumberValue {
        value: 64_000,
        source: Source::Catalog,
    };

    let deepseek =
        DeepSeek::with_catalog_resolution(config(&server.uri(), "model-a"), test_credential())
            .expect("构造");
    deepseek.set_turn_resolution(Some(resolution));
    deepseek.begin_turn();
    let error = drain(&deepseek)
        .await
        .expect_err("预算超过上限时厂商 400 照原文报");
    assert!(
        error.message.contains("thinking.budget_tokens: 100000"),
        "厂商原文：{}",
        error.message
    );
    deepseek.begin_turn();
    drain(&deepseek).await.expect("下一次照发");

    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 2, "400 不触发自动改预算重发");
    for request in &requests {
        let body = body_of(request);
        assert_eq!(
            thinking(&body),
            Some(("enabled", Some(100_000))),
            "用户写的超上限预算照发，不自动收：{body}"
        );
    }
}

#[tokio::test]
async fn a_user_variant_that_changes_only_other_fields_keeps_the_kernel_budget() {
    let server = MockServer::start().await;
    mount(&server, vec![ok()]).await;
    let mut table = effort_table(&["low", "high", "max"]);
    table
        .iter_mut()
        .find(|variant| variant.name == "high")
        .expect("high")
        .body["temperature"] = json!(0.3);
    let mut resolution = reasoning(ReasoningKind::Effort, &["low", "high", "max"], table);
    resolution.effort_table.source = Source::User;
    resolution.max_tokens = NumberValue {
        value: 16_000,
        source: Source::Catalog,
    };

    let deepseek =
        DeepSeek::with_catalog_resolution(config(&server.uri(), "model-a"), test_credential())
            .expect("构造");
    deepseek.set_turn_resolution(Some(resolution));
    deepseek.begin_turn();
    drain(&deepseek).await.expect("用户字段照发");

    let requests = server.received_requests().await.expect("请求记录");
    let body = body_of(&requests[0]);
    assert_eq!(body["temperature"], 0.3);
    assert_eq!(
        thinking(&body),
        Some(("enabled", Some(14_976))),
        "只改 temperature 时预算仍是生成值，内核照旧按上限收：{body}"
    );
}

#[tokio::test]
async fn a_user_variant_is_layered_and_a_refused_user_field_stays() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![
            bad(400, "Unsupported parameter: 'temperature'"),
            ok(),
        ]))
        .expect(2)
        .mount(&server)
        .await;

    let mut table = effort_table(&["low", "high", "max"]);
    let high = table
        .iter_mut()
        .find(|variant| variant.name == "high")
        .expect("high");
    high.body["temperature"] = json!(0.3);
    high.headers
        .insert("x-aios-variant".to_owned(), "high".to_owned());
    let mut resolution = reasoning(ReasoningKind::Effort, &["low", "high", "max"], table);
    resolution.effort_table.source = Source::User;

    let deepseek =
        DeepSeek::with_catalog_resolution(config(&server.uri(), "model-a"), test_credential())
            .expect("构造");
    deepseek.set_turn_resolution(Some(resolution));
    deepseek.begin_turn();
    let error = drain(&deepseek).await.expect_err("用户字段被拒要原文");
    assert!(
        error
            .message
            .contains("Unsupported parameter: 'temperature'"),
        "{}",
        error.message
    );
    drain(&deepseek).await.expect("下一次照发");

    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 2);
    for request in &requests {
        let body = body_of(request);
        assert_eq!(body["temperature"], 0.3, "用户字段叠进请求体");
        assert_eq!(
            request
                .headers
                .get("x-aios-variant")
                .and_then(|v| v.to_str().ok()),
            Some("high"),
            "用户请求头叠进请求"
        );
    }
}

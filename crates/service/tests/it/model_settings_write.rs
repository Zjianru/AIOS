//! 用户改模型设置（写命令、幂等、恢复目录值、下一轮生效、窗口改小先压缩、
//! 缓存失效事实、坏项落层）。真内核 + 假厂商，不重启进程/会话。

use std::collections::BTreeMap;
use std::sync::Arc;

use credentials::{Keyring, ModelEffortVariant, ModelRow, NewConnection};
use model::resolve::Source;
use model::{DEFAULT_CONTEXT_WINDOW, DeepSeekConfig, Effort};
use service::{
    Call, DeliveryMode, ModelFactory, ModelSettingsRequest, ModelSettingsUpdateRequest, RootHost,
    RootSessionOptions, SendRequest, SessionModelSelectRequest,
};
use tools::{Tool, ToolCall, ToolContext, ToolSessionState};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn row(id: &str) -> ModelRow {
    ModelRow {
        id: id.to_owned(),
        name: None,
        context_window: None,
        max_tokens: None,
        price_input: None,
        price_output: None,
        price_cache_read: None,
        price_cache_write: None,
        input: None,
        reasoning_kind: None,
        efforts: None,
        effort_table: None,
        overrides_by: Default::default(),
    }
}

fn save_connection(dir: &std::path::Path, id: &str, model: &str, endpoint: &str) {
    let identity = dir.join("identity.txt");
    let keyring = Keyring::open(dir, Some(&identity)).expect("keyring");
    keyring
        .save_connection(NewConnection {
            id: id.to_owned(),
            name: id.to_owned(),
            model: model.to_owned(),
            endpoint: endpoint.to_owned(),
            api_key: "sk-test".to_owned(),
            preset: Some("custom".to_owned()),
            models: Some(vec![row(model)]),
            auth_header: None,
        })
        .expect("保存连接");
}

fn options(dir: &std::path::Path, endpoint: &str) -> RootSessionOptions {
    let data_dir = dir.to_path_buf();
    let base_url = endpoint.to_owned();
    let factory: ModelFactory = Arc::new(move |selection| {
        let model = selection
            .map(|selection| selection.model.clone())
            .unwrap_or_else(|| "MiniMax-M3.1-Flash".to_owned());
        Ok((
            "custom".to_owned(),
            DeepSeekConfig {
                provider: "custom".to_owned(),
                base_url: base_url.clone(),
                model,
                max_tokens: 2_048,
                context_window: DEFAULT_CONTEXT_WINDOW,
                effort: Effort::new("medium"),
                tool_update: None,
                supports_images: false,
            },
            Some(
                Arc::new(crate::common::TestCredential::new(&data_dir, "custom"))
                    as Arc<dyn model::CredentialSource>,
            ),
        ))
    });
    let mut options = crate::common::options(dir);
    options.identity = Some(dir.join("identity.txt"));
    options.model.base_url = endpoint.to_owned();
    options.credentials = None;
    options.model_factory = Some(factory);
    options
}

fn changes(pairs: &[(&str, serde_json::Value)]) -> BTreeMap<String, serde_json::Value> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect()
}

fn update_request(
    request_id: &str,
    pairs: &[(&str, serde_json::Value)],
) -> ModelSettingsUpdateRequest {
    ModelSettingsUpdateRequest {
        connection: "custom".to_owned(),
        model: "MiniMax-M3.1-Flash".to_owned(),
        request_id: request_id.to_owned(),
        changes: changes(pairs),
        expected: Default::default(),
        by: None,
    }
}

async fn update(
    host: &RootHost,
    request_id: &str,
    pairs: &[(&str, serde_json::Value)],
) -> service::ModelSettingsUpdateResponse {
    match host
        .dispatch(Call::ModelSettingsUpdate(update_request(request_id, pairs)))
        .await
        .expect("改模型设置")
    {
        service::Response::ModelSettingsUpdate(response) => response,
        other => panic!("不是改模型设置的回执：{other:?}"),
    }
}

/// 带作者和「打开时看到的值」的写请求（连接卡保存用）。
async fn update_full(
    host: &RootHost,
    request_id: &str,
    by: model::resolve::By,
    expected: &[(&str, serde_json::Value)],
    pairs: &[(&str, serde_json::Value)],
) -> service::ModelSettingsUpdateResponse {
    let request = ModelSettingsUpdateRequest {
        connection: "custom".to_owned(),
        model: "MiniMax-M3.1-Flash".to_owned(),
        request_id: request_id.to_owned(),
        changes: changes(pairs),
        expected: changes(expected),
        by: Some(by),
    };
    match host
        .dispatch(Call::ModelSettingsUpdate(request))
        .await
        .expect("改模型设置")
    {
        service::Response::ModelSettingsUpdate(response) => response,
        other => panic!("不是改模型设置的回执：{other:?}"),
    }
}

/// 读面这一行现在解析成什么（和设置页/请求同一个解析）。
async fn resolved(
    host: &RootHost,
    connection: &str,
    model: &str,
) -> model::resolve::ModelResolution {
    let response = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await
        .expect("model-settings");
    let service::Response::ModelSettings(response) = response else {
        panic!("不是 model-settings 回执");
    };
    response
        .resolved_models
        .into_iter()
        .find(|row| row.connection == connection && row.model == model)
        .unwrap_or_else(|| panic!("读面没有 {connection}/{model}"))
        .resolution
}

async fn send(host: &RootHost, request_id: &str, content: &str) {
    host.dispatch(Call::Send(SendRequest {
        request_id: request_id.to_owned(),
        content: content.to_owned(),
        delivery: DeliveryMode::FollowUp,
        pastes: Vec::new(),
        attachments: Vec::new(),
        object_refs: Vec::new(),
        quotes: Vec::new(),
        canvas: None,
        result_card: None,
        result_cards: Vec::new(),
        canvases: Vec::new(),
        source: None,
    }))
    .await
    .expect("Send");
}

fn sse(text: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(crate::common::text_sse(text))
}

#[tokio::test]
async fn write_read_restore_each_item_and_idempotent_request_id() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(dir.path(), "custom", "MiniMax-M3.1-Flash", &server.uri());
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;
    assert!(
        matches!(host.info().root, service::RootState::Ok),
        "{:?}",
        host.info().root
    );

    let response = update(
        &host,
        "write-1",
        &[
            ("name", serde_json::json!("M4 自定义")),
            ("contextWindow", serde_json::json!(300_000)),
            ("maxTokens", serde_json::json!(20_000)),
            ("priceInput", serde_json::json!(1.2)),
            ("priceOutput", serde_json::json!(2.4)),
            ("priceCacheRead", serde_json::json!(0.1)),
            ("priceCacheWrite", serde_json::json!(0.2)),
            ("images", serde_json::json!(true)),
            ("reasoningKind", serde_json::json!("effort")),
            (
                "efforts",
                serde_json::json!(["low", "medium", "high", "xlarge"]),
            ),
            (
                "effortTable",
                serde_json::json!([{
                    "name": "xlarge",
                    "body": {"temperature": 0.5},
                    "headers": {"x-aios-variant": "xlarge"}
                }]),
            ),
        ],
    )
    .await;
    assert!(!response.duplicate);
    assert_eq!(
        response.applied,
        vec![
            "name",
            "contextWindow",
            "maxTokens",
            "priceInput",
            "priceOutput",
            "priceCacheRead",
            "priceCacheWrite",
            "images",
            "reasoningKind",
            "effortTable",
            "efforts"
        ]
    );
    assert!(response.failed.is_empty(), "{:?}", response.failed);
    assert_eq!(response.resolution.context_window.value, 300_000);
    assert_eq!(response.resolution.context_window.source, Source::User);
    assert_eq!(response.resolution.max_tokens.value, 20_000);
    assert_eq!(response.resolution.max_tokens.source, Source::User);
    assert_eq!(
        response.resolution.reasoning.kind,
        model::resolve::ReasoningKind::Effort
    );
    assert_eq!(
        response.resolution.reasoning.efforts,
        vec!["low", "medium", "high", "xlarge"]
    );
    assert_eq!(response.resolution.reasoning.source, Source::User);
    assert_eq!(
        response.resolution.effort_table.source,
        Source::User,
        "加的一档进档位表"
    );
    assert!(response.cache_invalidation.as_ref().is_some_and(|fact| {
        fact.notice == model::resolve::CACHE_BREAK_NOTICE
            && fact.fields.contains(&"effortTable".to_owned())
    }));

    // 设置页模型行读同一份：窗口/输出上限已经写进模型行。
    let settings = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await
        .expect("model-settings");
    let settings_json = serde_json::to_value(&settings).expect("json");
    let stored = &settings_json["settings"]["connections"][0]["models"][0];
    assert_eq!(stored["name"], "M4 自定义");
    assert_eq!(stored["contextWindow"], 300_000);
    assert_eq!(stored["maxTokens"], 20_000);
    assert_eq!(stored["priceInput"], 1.2);
    assert_eq!(stored["priceCacheRead"], 0.1);
    assert_eq!(stored["reasoningKind"], "effort");
    assert_eq!(
        stored["efforts"],
        serde_json::json!(["low", "medium", "high", "xlarge"])
    );
    assert_eq!(stored["effortTable"][0]["name"], "xlarge");
    assert_eq!(stored["effortTable"][0]["body"]["temperature"], 0.5);
    assert_eq!(stored["input"], serde_json::json!(["text", "image"]));
    let resolved = settings_json["resolvedModels"]
        .as_array()
        .expect("resolvedModels")
        .iter()
        .find(|row| row["model"] == "MiniMax-M3.1-Flash")
        .expect("M3.1-Flash 的取值");
    assert_eq!(
        resolved["resolution"],
        serde_json::to_value(&response.resolution).unwrap()
    );
    // 读面补齐：名字/价格带来源、覆盖带作者、档位表 edited、每项恢复后的值。
    assert_eq!(resolved["resolution"]["name"]["value"], "M4 自定义");
    assert_eq!(resolved["resolution"]["name"]["source"], "user");
    assert_eq!(resolved["resolution"]["price"]["input"]["value"], 1.2);
    assert_eq!(resolved["resolution"]["price"]["input"]["source"], "user");
    assert_eq!(resolved["resolution"]["price"]["output"]["value"], 2.4);
    assert_eq!(resolved["resolution"]["price"]["cacheRead"]["value"], 0.1);
    assert_eq!(resolved["resolution"]["price"]["cacheWrite"]["value"], 0.2);
    assert_eq!(resolved["resolution"]["effortTable"]["edited"], 1);
    assert_eq!(resolved["resolution"]["by"]["name"], "you");
    assert_eq!(resolved["resolution"]["by"]["contextWindow"], "you");
    assert_eq!(resolved["resolution"]["by"]["effortTable"], "you");
    assert_eq!(stored["overridesBy"]["name"], "you");
    assert_eq!(stored["overridesBy"]["priceInput"], "you");
    let restore = &resolved["restore"];
    assert_eq!(restore["contextWindow"]["value"], 1_000_000);
    assert_eq!(restore["contextWindow"]["source"], "borrowed");
    assert_eq!(restore["maxTokens"]["value"], 256_000);
    assert_eq!(restore["maxTokens"]["source"], "borrowed");
    assert_eq!(restore["name"]["value"], "MiniMax-M3.1-Flash");
    assert_eq!(restore["name"]["source"], "default");
    assert_eq!(restore["price"]["input"]["value"], serde_json::Value::Null);
    assert_eq!(restore["images"]["value"], true);
    assert_eq!(restore["images"]["source"], "borrowed");
    assert_eq!(restore["effortTable"]["edited"], 0);
    assert_eq!(
        restore["effortTable"]["source"], "user",
        "只恢复档位表，你改的档位列表还在"
    );
    let restore_json = restore.clone();
    let fact = &settings_json["cacheInvalidation"];
    assert_eq!(fact["notice"], model::resolve::CACHE_BREAK_NOTICE);
    assert!(
        fact["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field == "effortTable")
    );
    assert!(fact["models"].as_array().unwrap().iter().any(|row| {
        row["connection"] == "custom"
            && row["model"] == "MiniMax-M3.1-Flash"
            && row["fields"]
                .as_array()
                .unwrap()
                .iter()
                .any(|field| field == "reasoningKind")
    }));

    // Kind 读面（aios_query models）用同一句、同一份来源。
    let tool = service::aios_query::QueryTool::new(
        dir.path(),
        Some(dir.path().join("identity.txt")),
        std::sync::Arc::new(service::model_settings_cache::ModelSettingsCache::new()),
    );
    let context = ToolContext::with_session(
        dir.path(),
        Arc::new(ToolSessionState::new(dir.path(), "settings-write")),
    );
    let result = tool
        .execute(
            ToolCall {
                id: "call-models".to_owned(),
                name: "aios_query".to_owned(),
                arguments: serde_json::json!({"topic": "models"}).to_string(),
            },
            &context,
        )
        .await;
    assert!(!result.is_error, "{}", result.content);
    let query: serde_json::Value = serde_json::from_str(&result.content).expect("query json");
    assert_eq!(
        query["cacheInvalidation"]["notice"],
        model::resolve::CACHE_BREAK_NOTICE,
        "Kind 读到同一句缓存失效事实"
    );
    let kind_model = query["connections"]
        .as_array()
        .expect("connections")
        .iter()
        .flat_map(|connection| connection["models"].as_array().into_iter().flatten())
        .find(|model| model["id"] == "MiniMax-M3.1-Flash")
        .expect("Kind 读面上的模型");
    assert_eq!(kind_model["resolution"], resolved["resolution"]);

    // 同一个 requestId 重发：返回第一次的回执，不按第二次的内容再写。
    let duplicate = update(&host, "write-1", &[("maxTokens", serde_json::json!(999))]).await;
    assert!(duplicate.duplicate);
    assert_eq!(duplicate.resolution.max_tokens.value, 20_000);
    assert_eq!(duplicate.applied, response.applied);

    // 每项单独恢复：删掉一项的覆盖，回到目录/借来的。
    let restored = update(&host, "restore-name", &[("name", serde_json::Value::Null)]).await;
    assert!(restored.restored.contains(&"name".to_owned()));
    let restored = update(
        &host,
        "restore-window",
        &[("contextWindow", serde_json::Value::Null)],
    )
    .await;
    assert_eq!(restored.resolution.context_window.value, 1_000_000);
    assert_eq!(restored.resolution.context_window.source, Source::Borrowed);
    assert_eq!(
        serde_json::to_value(restored.resolution.context_window).unwrap(),
        restore_json["contextWindow"],
        "读面的「恢复以后」和写命令的 null 恢复是同一份"
    );
    let restored = update(
        &host,
        "restore-output",
        &[("maxTokens", serde_json::Value::Null)],
    )
    .await;
    assert_eq!(restored.resolution.max_tokens.value, 256_000);
    assert_eq!(restored.resolution.max_tokens.source, Source::Borrowed);
    for (index, field) in [
        "priceInput",
        "priceOutput",
        "priceCacheRead",
        "priceCacheWrite",
    ]
    .iter()
    .enumerate()
    {
        let request_id = format!("restore-price-{index}");
        let restored = update(&host, &request_id, &[(field, serde_json::Value::Null)]).await;
        assert!(
            restored.restored.contains(&(*field).to_owned()),
            "第 {index} 格"
        );
    }
    let restored = update(
        &host,
        "restore-images",
        &[("images", serde_json::Value::Null)],
    )
    .await;
    assert_eq!(restored.resolution.images.source, Source::Borrowed);
    assert!(restored.resolution.images.value);
    let restored = update(
        &host,
        "restore-efforts",
        &[("efforts", serde_json::Value::Null)],
    )
    .await;
    assert_eq!(
        restored.resolution.reasoning.efforts,
        vec!["low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(
        restored.resolution.reasoning.source,
        Source::User,
        "类型仍是用户改的"
    );
    let restored = update(
        &host,
        "restore-table",
        &[("effortTable", serde_json::Value::Null)],
    )
    .await;
    assert_eq!(
        restored
            .resolution
            .effort_table
            .variants
            .iter()
            .map(|variant| variant.name.as_str())
            .collect::<Vec<_>>(),
        vec!["low", "medium", "high", "xhigh", "max"],
        "加的一档删掉了；类型还是用户改的，来源仍算 user"
    );
    let restored = update(
        &host,
        "restore-kind",
        &[("reasoningKind", serde_json::Value::Null)],
    )
    .await;
    assert_eq!(restored.resolution.reasoning.source, Source::Borrowed);
    assert_eq!(restored.resolution.effort_table.source, Source::Borrowed);
    assert_eq!(
        restored.resolution.reasoning.efforts,
        vec!["low", "medium", "high", "xhigh", "max"]
    );

    let settings = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await
        .expect("model-settings");
    let json = serde_json::to_value(&settings).expect("json");
    let stored = &json["settings"]["connections"][0]["models"][0];
    for key in [
        "name",
        "contextWindow",
        "maxTokens",
        "priceInput",
        "priceOutput",
        "priceCacheRead",
        "priceCacheWrite",
        "input",
        "reasoningKind",
        "efforts",
        "effortTable",
    ] {
        assert!(stored.get(key).is_none(), "{key} 应该已恢复：{stored}");
    }
    assert!(
        stored.get("overridesBy").is_none(),
        "每项恢复以后作者标记也清掉：{stored}"
    );
}

#[tokio::test]
async fn next_turn_uses_new_output_limit_and_effort_without_restart() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse("好"))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(dir.path(), "custom", "MiniMax-M3.1-Flash", &server.uri());
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;

    let written = update(
        &host,
        "write-next",
        &[
            ("contextWindow", serde_json::json!(300_000)),
            ("maxTokens", serde_json::json!(20_000)),
            (
                "efforts",
                serde_json::json!(["low", "medium", "high", "xlarge"]),
            ),
            (
                "effortTable",
                serde_json::json!([{
                    "name": "xlarge",
                    "body": {"temperature": 0.42},
                    "headers": {"x-aios-variant": "xlarge"}
                }]),
            ),
        ],
    )
    .await;
    assert_eq!(written.resolution.max_tokens.value, 20_000);

    let selected = host
        .dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
            connection: None,
            model: None,
            effort_wanted: Some("xlarge".to_owned()),
        }))
        .await
        .expect("选档");
    let session_json = serde_json::to_value(&selected).expect("json");
    assert_eq!(session_json["effortWanted"], "xlarge");
    assert_eq!(
        session_json["cacheInvalidation"]["notice"],
        model::resolve::CACHE_BREAK_NOTICE,
        "选档改动读面带同一句"
    );

    send(&host, "turn-1", "用新档发一轮").await;
    crate::common::wait_turns(&host, dir.path(), 1).await;
    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 1);
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("请求体");
    assert_eq!(body["max_tokens"], 20_000, "下一轮输出上限用新值");
    assert_eq!(body["output_config"]["effort"], "xlarge", "下一轮档按新表");
    assert_eq!(body["thinking"]["type"], "enabled");
    assert_eq!(body["thinking"]["budget_tokens"], 10_000);
    assert_eq!(body["temperature"], 0.42, "新加的一档叠进请求体");
    assert_eq!(
        requests[0]
            .headers
            .get("x-aios-variant")
            .and_then(|value| value.to_str().ok()),
        Some("xlarge"),
        "新加的一档叠请求头"
    );

    // 删档也下一轮生效：只留 low/high，选 low，请求里不能再出现 xlarge 的字段。
    let deleted = update(
        &host,
        "delete-levels",
        &[("efforts", serde_json::json!(["low", "high"]))],
    )
    .await;
    assert_eq!(deleted.resolution.reasoning.efforts, vec!["low", "high"]);
    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: None,
        model: None,
        effort_wanted: Some("low".to_owned()),
    }))
    .await
    .expect("选 low");
    send(&host, "turn-2", "删档后再发一轮").await;
    crate::common::wait_turns(&host, dir.path(), 2).await;
    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 2);
    let second: serde_json::Value = serde_json::from_slice(&requests[1].body).expect("第二次");
    assert_eq!(second["max_tokens"], 20_000);
    assert_eq!(second["output_config"]["effort"], "low", "删掉的档不再发");
    assert!(
        second.get("temperature").is_none(),
        "xlarge 档的字段不再叠进来"
    );
    assert!(
        requests[1].headers.get("x-aios-variant").is_none(),
        "xlarge 档的头不再叠进来"
    );
}

#[tokio::test]
async fn a_shrunk_window_compacts_before_the_next_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse("第一轮"),
            sse("日记：先给结论"),
            sse("压缩摘要"),
            sse("第二轮"),
        ]))
        .expect(4)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(dir.path(), "custom", "MiniMax-M3.1-Flash", &server.uri());
    let mut options = options(dir.path(), &server.uri());
    // 默认 0.8 阈值、保留 5%：6 万窗口下 4.8 万 token 就压；第一轮 1M 窗口下不压。
    // 固定块（系统提示/技能/工具定义）约 1.5 万 token，窗口不能再小，否则压不到阈值以下。
    options.config.compaction_retain_ratio = 0.05;
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;

    send(&host, "long", &format!("EARLY-BIG {}", "x".repeat(200_000))).await;
    crate::common::wait_turns(&host, dir.path(), 1).await;

    let written = update(
        &host,
        "shrink",
        &[("contextWindow", serde_json::json!(60_000))],
    )
    .await;
    assert_eq!(written.resolution.context_window.value, 60_000);
    assert_eq!(written.resolution.context_window.source, Source::User);

    send(&host, "after-shrink", "AFTER-SHRINK").await;
    let events = crate::common::wait_turns(&host, dir.path(), 2).await;

    // 事件顺序：第二轮 turn/start → step/start → compaction/start → compaction/end →
    // 这一轮的 assistant/message；压缩之前没有发过请求（没有 assistant/message）。
    let turn_two = events
        .iter()
        .position(|event| matches!(event.kind, session::EventKind::TurnStart { turn: 2 }))
        .expect("第二轮 turn/start");
    let step_start = events[turn_two..]
        .iter()
        .find(|event| matches!(event.kind, session::EventKind::StepStart { turn: 2, .. }))
        .expect("第二步");
    let compaction_start = events[turn_two..]
        .iter()
        .find(|event| {
            matches!(
                event.kind,
                session::EventKind::CompactionStart { turn: Some(2), .. }
            )
        })
        .expect("窗口改小后先压缩");
    assert!(step_start.seq < compaction_start.seq, "先开 step 再压缩");
    let before_compaction_assistant = events[turn_two..]
        .iter()
        .take_while(|event| event.seq < compaction_start.seq)
        .any(|event| matches!(event.kind, session::EventKind::AssistantMessage { .. }));
    assert!(!before_compaction_assistant, "压缩之前不能先发请求");
    let compaction_end = events[turn_two..]
        .iter()
        .find(|event| {
            matches!(
                event.kind,
                session::EventKind::CompactionEnd {
                    turn: Some(2),
                    error: None,
                    ..
                }
            )
        })
        .expect("压缩成功收尾");
    let assistant = events[turn_two..]
        .iter()
        .find(|event| {
            matches!(
                event.kind,
                session::EventKind::AssistantMessage { turn: 2, .. }
            )
        })
        .expect("压缩后的请求");
    assert!(compaction_end.seq < assistant.seq, "压缩完再发");

    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 4, "第一轮 + 日记 + 摘要 + 第二轮");
    let bodies: Vec<String> = requests
        .iter()
        .map(|request| String::from_utf8_lossy(&request.body).into_owned())
        .collect();
    assert!(bodies[1].contains("整理成一条简短日记"), "压缩前先记一笔");
    assert!(
        bodies[2].contains("compaction engine"),
        "下一轮先发摘要请求"
    );
    assert!(
        bodies[3].contains("<compacted-summary>") && bodies[3].contains("AFTER-SHRINK"),
        "压缩完再发新消息"
    );
}

#[tokio::test]
async fn a_bad_item_falls_through_logs_once_and_other_items_still_write() {
    let dir = tempfile::tempdir().unwrap();
    let monitor = monitor::Monitor::open(dir.path()).expect("monitor");
    let log_path = monitor.path();
    save_connection(
        dir.path(),
        "custom",
        "MiniMax-M3.1-Flash",
        "https://example.invalid/anthropic",
    );
    let host = RootHost::open(
        options(dir.path(), "https://example.invalid/anthropic"),
        DEFAULT_CONTEXT_WINDOW,
    )
    .await;

    let response = update(
        &host,
        "bad-items",
        &[
            ("contextWindow", serde_json::json!(0)),
            ("maxTokens", serde_json::json!(40_000)),
            ("priceInput", serde_json::json!(-1)),
            ("nope", serde_json::json!(1)),
        ],
    )
    .await;
    assert_eq!(response.applied, vec!["maxTokens"]);
    assert_eq!(
        response
            .failed
            .iter()
            .map(|failure| failure.field.as_str())
            .collect::<Vec<_>>(),
        vec!["contextWindow", "priceInput", "nope"]
    );
    assert_eq!(response.resolution.max_tokens.value, 40_000);
    assert_eq!(response.resolution.max_tokens.source, Source::User);
    assert_eq!(response.resolution.context_window.source, Source::Borrowed);
    assert_eq!(response.resolution.context_window.value, 1_000_000);

    // 存储被外部改坏一项：读面落到下一层并记一条 resolve 坏项，其他项照旧。
    let identity = dir.path().join("identity.txt");
    let keyring = Keyring::open(dir.path(), Some(&identity)).expect("keyring");
    let view = keyring.view();
    let connection = view
        .connections
        .into_iter()
        .find(|connection| connection.id == "custom")
        .expect("连接");
    let mut models = connection.models.expect("模型行");
    models[0].reasoning_kind = Some("banana".to_owned());
    models[0].effort_table = Some(vec![ModelEffortVariant {
        name: "high".to_owned(),
        body: serde_json::json!("不是对象"),
        headers: Default::default(),
    }]);
    keyring
        .update_connection_details(
            "custom",
            credentials::ConnectionUpdate {
                endpoint: connection.endpoint,
                model: connection.model,
                preset: None,
                models: Some(models),
                auth_header: None,
                models_write: credentials::ModelRowsWrite::Complete,
            },
        )
        .expect("改坏存储");

    let settings = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await
        .expect("model-settings");
    let json = serde_json::to_value(&settings).expect("json");
    let resolved = json["resolvedModels"]
        .as_array()
        .expect("resolvedModels")
        .iter()
        .find(|row| row["model"] == "MiniMax-M3.1-Flash")
        .expect("M4");
    assert_eq!(resolved["resolution"]["reasoning"]["source"], "borrowed");
    assert_eq!(resolved["resolution"]["maxTokens"]["value"], 40_000);
    assert_eq!(resolved["resolution"]["maxTokens"]["source"], "user");

    drop(host);
    monitor.shutdown();
    let text = std::fs::read_to_string(&log_path).expect("运维日志");
    let settings_bad = text
        .lines()
        .filter(|line| line.contains("aios.model.settings.bad"))
        .count();
    assert_eq!(settings_bad, 3, "三个坏项各一条：{text}");
    let resolve_bad: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("aios.model.resolve.bad"))
        .collect();
    assert!(!resolve_bad.is_empty(), "坏项落层要记日志：{text}");
    assert!(
        resolve_bad
            .iter()
            .any(|line| line.contains("reasoningKind"))
    );
    assert!(resolve_bad.iter().any(|line| line.contains("effortTable")));
    assert!(
        resolve_bad
            .iter()
            .all(|line| line.contains("reasoningKind") || line.contains("effortTable")),
        "坏项日志只认这两个字段：{text}"
    );
}

#[tokio::test]
async fn a_refused_user_field_is_reported_raw_and_sent_again() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "type": "error",
                "error": {
                    "type": "invalid_request_error",
                    "message": "temperature: Extra inputs are not permitted"
                }
            })),
            sse("第二次成了"),
        ]))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(dir.path(), "custom", "MiniMax-M3.1-Flash", &server.uri());
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;
    update(
        &host,
        "user-field",
        &[
            ("maxTokens", serde_json::json!(20_000)),
            ("efforts", serde_json::json!(["low", "medium", "high"])),
            (
                "effortTable",
                serde_json::json!([{"name": "high", "body": {"temperature": 0.9}}]),
            ),
        ],
    )
    .await;
    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: None,
        model: None,
        effort_wanted: Some("high".to_owned()),
    }))
    .await
    .expect("选 high");

    send(&host, "first", "第一次").await;
    let events = crate::common::wait_turns(&host, dir.path(), 1).await;
    let text = serde_json::to_string(&events).expect("events json");
    assert!(
        text.contains("temperature: Extra inputs are not permitted"),
        "400 原文要照实留下：{text}"
    );

    send(&host, "second", "第二次").await;
    crate::common::wait_turns(&host, dir.path(), 2).await;
    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 2);
    let first: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("第一次");
    let second: serde_json::Value = serde_json::from_slice(&requests[1].body).expect("第二次");
    assert_eq!(first["temperature"], 0.9);
    assert_eq!(
        second["temperature"], 0.9,
        "用户字段被拒后下一次照样发，不自动去掉"
    );
    assert_eq!(second["max_tokens"], 20_000);
}
#[tokio::test]
async fn a_touched_field_that_changed_after_open_is_reported_and_others_still_write() {
    let dir = tempfile::tempdir().unwrap();
    save_connection(
        dir.path(),
        "custom",
        "MiniMax-M3.1-Flash",
        "https://example.invalid/anthropic",
    );
    let host = RootHost::open(
        options(dir.path(), "https://example.invalid/anthropic"),
        DEFAULT_CONTEXT_WINDOW,
    )
    .await;

    // 用户第一次保存：连接卡草稿里写名字、窗口、输出上限。
    let opened = update_full(
        &host,
        "open-save",
        model::resolve::By::You,
        &[],
        &[
            ("name", serde_json::json!("草稿名")),
            ("contextWindow", serde_json::json!(300_000)),
            ("maxTokens", serde_json::json!(20_000)),
        ],
    )
    .await;
    assert!(opened.conflicts.is_empty(), "{:?}", opened.conflicts);
    assert_eq!(opened.resolution.by["name"], model::resolve::By::You);
    assert_eq!(opened.resolution.by["maxTokens"], model::resolve::By::You);

    // 卡片开着时 Kind 改了输出上限：只写这一项，作者记成 Kind。
    let kind = update_full(
        &host,
        "kind-save",
        model::resolve::By::Kind,
        &[],
        &[("maxTokens", serde_json::json!(30_000))],
    )
    .await;
    assert_eq!(kind.resolution.max_tokens.value, 30_000);
    assert_eq!(kind.resolution.by["maxTokens"], model::resolve::By::Kind);
    assert_eq!(
        kind.resolution.by["name"],
        model::resolve::By::You,
        "没写到的项作者不变"
    );

    // 用户点保存：expected 是打开时看到的 name/maxTokens；maxTokens 对不上 → 那一项不写。
    let saved = update_full(
        &host,
        "page-save",
        model::resolve::By::You,
        &[
            ("name", serde_json::json!("草稿名")),
            ("maxTokens", serde_json::json!(20_000)),
        ],
        &[
            ("name", serde_json::json!("新名字")),
            ("maxTokens", serde_json::json!(40_000)),
        ],
    )
    .await;
    assert_eq!(saved.applied, vec!["name"]);
    assert_eq!(saved.conflicts.len(), 1);
    assert_eq!(saved.conflicts[0].field, "maxTokens");
    assert!(
        saved.conflicts[0].reason.contains("已经变了"),
        "{}",
        saved.conflicts[0].reason
    );
    assert_eq!(
        saved.resolution.max_tokens.value, 30_000,
        "Kind 改的值还在，没被草稿覆盖"
    );
    assert_eq!(saved.resolution.by["maxTokens"], model::resolve::By::Kind);
    assert_eq!(saved.resolution.name.value, "新名字");
    assert_eq!(saved.resolution.by["name"], model::resolve::By::You);
    assert_eq!(
        saved.resolution.context_window.value, 300_000,
        "没出现在 changes 的项照现在存着的"
    );

    // 同一 requestId 重发（换了内容）：回第一次回执，冲突记录也一样，不再写。
    let duplicate = update_full(
        &host,
        "page-save",
        model::resolve::By::You,
        &[],
        &[("maxTokens", serde_json::json!(999))],
    )
    .await;
    assert!(duplicate.duplicate);
    assert_eq!(duplicate.applied, saved.applied);
    assert_eq!(duplicate.conflicts, saved.conflicts);
    assert_eq!(duplicate.resolution.max_tokens.value, 30_000);
    assert_eq!(duplicate.resolution.name.value, "新名字");
}

/// 换档回应里的「实际档」读的是每轮解析（用户改过的档位列表），不是目录/地址另算一份。
#[tokio::test]
async fn the_reported_actual_effort_reads_the_same_resolution_as_the_request() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(dir.path(), "custom", "MiniMax-M3.1-Flash", &server.uri());
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;
    assert!(
        matches!(host.info().root, service::RootState::Ok),
        "{:?}",
        host.info().root
    );

    let written = update(
        &host,
        "only-low-max",
        &[("efforts", serde_json::json!(["low", "max"]))],
    )
    .await;
    assert_eq!(written.applied, vec!["efforts"]);

    let selected = match host
        .dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
            connection: Some("custom".to_owned()),
            model: Some("MiniMax-M3.1-Flash".to_owned()),
            effort_wanted: Some("high".to_owned()),
        }))
        .await
        .expect("选模型")
    {
        service::Response::SessionModelSelect(selected) => selected,
        other => panic!("期望 SessionModelSelect，实际 {other:?}"),
    };
    assert_eq!(selected.effort_wanted, "high");
    assert_eq!(
        selected.effort_actual, "max",
        "目录那五档里 high 会被照发；用户档位只有 low/max 时实际是 max"
    );
}

/// 设置页存连接只带看得见的列；思考类型/档位/档位表/作者由写命令管，
/// 存一次连接不能把它们冲掉，恢复也只走 model-settings-update（D218）。
#[tokio::test]
async fn saving_a_connection_keeps_the_model_settings_the_page_does_not_carry() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(dir.path(), "custom", "MiniMax-M3.1-Flash", &server.uri());
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;

    // 先由写命令落下三项覆盖，作者记成 Kind；档位表里有一档是用户改过的。
    let written = update_full(
        &host,
        "write-before-page-save",
        model::resolve::By::Kind,
        &[],
        &[
            ("reasoningKind", serde_json::json!("effort")),
            ("efforts", serde_json::json!(["low", "high"])),
            (
                "effortTable",
                serde_json::json!([{
                    "name": "high",
                    "body": {"temperature": 0.4},
                    "headers": {"x-aios-variant": "high"}
                }]),
            ),
        ],
    )
    .await;
    assert!(written.failed.is_empty(), "{:?}", written.failed);
    assert_eq!(written.resolution.effort_table.source, Source::User);

    // 老页面形状：模型行只有看得见的列，没有 reasoningKind/efforts/effortTable/overridesBy。
    let page_rows = || {
        vec![ModelRow {
            id: "MiniMax-M3.1-Flash".to_owned(),
            name: None,
            context_window: None,
            max_tokens: None,
            price_input: None,
            price_output: None,
            price_cache_read: None,
            price_cache_write: None,
            input: None,
            reasoning_kind: None,
            efforts: None,
            effort_table: None,
            overrides_by: Default::default(),
        }]
    };

    // connection-update（不换 key）。
    host.dispatch(Call::ConnectionUpdate(service::ConnectionUpdateRequest {
        id: "custom".to_owned(),
        endpoint: server.uri(),
        model: "MiniMax-M3.1-Flash".to_owned(),
        models: Some(page_rows()),
        ..Default::default()
    }))
    .await
    .expect("connection-update");

    let read = resolved(&host, "custom", "MiniMax-M3.1-Flash").await;
    assert_eq!(
        read.effort_table.source,
        Source::User,
        "存连接不能把档位表冲掉"
    );
    assert_eq!(read.reasoning.source, Source::User, "思考类型还在");
    assert_eq!(
        read.reasoning.efforts,
        vec!["low".to_owned(), "high".to_owned()],
        "档位列表还在"
    );
    assert_eq!(
        read.by.get("effortTable"),
        Some(&model::resolve::By::Kind),
        "作者标记不变"
    );
    assert_eq!(
        read.by.get("reasoningKind"),
        Some(&model::resolve::By::Kind),
        "思考类型的作者也不变"
    );
    assert_eq!(
        read.by.get("efforts"),
        Some(&model::resolve::By::Kind),
        "档位列表的作者也不变"
    );

    // connection-save（带 key 的 upsert）同样只带看得见的列。
    host.dispatch(Call::ConnectionSave(service::ConnectionSaveRequest {
        id: "custom".to_owned(),
        name: "custom".to_owned(),
        model: "MiniMax-M3.1-Flash".to_owned(),
        endpoint: server.uri(),
        api_key: "sk-test".to_owned(),
        preset: Some("custom".to_owned()),
        models: Some(page_rows()),
        auth_header: None,
    }))
    .await
    .expect("connection-save");

    let read = resolved(&host, "custom", "MiniMax-M3.1-Flash").await;
    assert_eq!(
        read.effort_table.source,
        Source::User,
        "换 key 存连接也不能把档位表冲掉"
    );
    assert_eq!(
        read.by.get("effortTable"),
        Some(&model::resolve::By::Kind),
        "作者标记不变"
    );

    // 恢复只走写命令：null 把这一项从存储里清掉，其他两项不动。
    // （读面的 effortTable.source 会跟着 reasoning 的 user 来源走，这里看存储和 by。）
    update(
        &host,
        "restore-after-page-saves",
        &[("effortTable", serde_json::Value::Null)],
    )
    .await;
    let keyring =
        Keyring::open(dir.path(), Some(&dir.path().join("identity.txt"))).expect("keyring");
    let view = keyring.view();
    let row = view
        .connections
        .iter()
        .find(|connection| connection.id == "custom")
        .and_then(|connection| connection.models.as_deref())
        .and_then(|models| models.first())
        .expect("第一行");
    assert!(row.effort_table.is_none(), "写命令能恢复档位表");
    assert!(
        !row.overrides_by.contains_key("effortTable"),
        "恢复后作者标记没了"
    );
    let restored = resolved(&host, "custom", "MiniMax-M3.1-Flash").await;
    assert!(restored.by.contains_key("efforts"), "恢复一项不影响别的项");
}

/// Kind 换主模型到表里没有的模型：前面插一行只带 id 的，旧主模型行和它的覆盖都留着。
#[tokio::test]
async fn kind_switching_to_a_new_model_inserts_a_bare_row_and_keeps_the_old_row() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(dir.path(), "custom", "MiniMax-M3.1-Flash", &server.uri());
    let mut options = options(dir.path(), &server.uri());
    options.actions = Arc::new(service::ActionRegistry::settings(
        dir.path().to_path_buf(),
        Some(dir.path().join("identity.txt")),
    ));
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;

    // 旧模型写满覆盖，作者记成 Kind。
    let written = update_full(
        &host,
        "write-old-model",
        model::resolve::By::Kind,
        &[],
        &[
            ("name", serde_json::json!("旧模型的手改名")),
            ("reasoningKind", serde_json::json!("toggle")),
            ("efforts", serde_json::json!(["low", "high"])),
            (
                "effortTable",
                serde_json::json!([{
                    "name": "high",
                    "body": {"temperature": 0.2},
                    "headers": {}
                }]),
            ),
        ],
    )
    .await;
    assert!(written.failed.is_empty(), "{:?}", written.failed);
    assert_eq!(written.resolution.name.value, "旧模型的手改名");

    // Kind 走 connection_update 动作换主模型：models 是 None。
    host.dispatch(Call::ActionAct(service::ActionActRequest {
        action: "connection_update".to_owned(),
        details: serde_json::json!({
            "id": "custom",
            "endpoint": server.uri(),
            "model": "MiniMax-M2.7",
        }),
    }))
    .await
    .expect("Kind 改主模型");

    // 表里两行：新模型在前、只带 id，旧主模型在后、覆盖还在。
    let keyring =
        Keyring::open(dir.path(), Some(&dir.path().join("identity.txt"))).expect("keyring");
    let view = keyring.view();
    let models = view
        .connections
        .iter()
        .find(|connection| connection.id == "custom")
        .and_then(|connection| connection.models.as_deref())
        .expect("模型表");
    let ids: Vec<&str> = models.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(
        ids,
        ["MiniMax-M2.7", "MiniMax-M3.1-Flash"],
        "新行在前，旧行留着"
    );
    let new_row = &models[0];
    assert!(new_row.name.is_none(), "新行只带 id");
    assert!(new_row.reasoning_kind.is_none(), "新行没有旧思考类型");
    assert!(new_row.efforts.is_none(), "新行没有旧档位列表");
    assert!(new_row.effort_table.is_none(), "新行没有旧档位表");
    assert!(new_row.overrides_by.is_empty(), "新行没有旧作者标记");
    let old_row = &models[1];
    assert_eq!(
        old_row.name.as_deref(),
        Some("旧模型的手改名"),
        "旧行覆盖留着"
    );
    assert_eq!(old_row.reasoning_kind.as_deref(), Some("toggle"));
    assert_eq!(
        old_row.efforts.as_deref(),
        Some(["low".to_owned(), "high".to_owned()].as_slice())
    );
    assert_eq!(old_row.effort_table.as_ref().map(Vec::len), Some(1));
    assert_eq!(
        old_row.overrides_by.get("name").map(String::as_str),
        Some(model::resolve::By::Kind.as_str())
    );

    // 读面：新模型没有旧覆盖；旧模型仍按用户覆盖解析。
    let after = resolved(&host, "custom", "MiniMax-M2.7").await;
    assert!(after.by.is_empty(), "作者标记不跟过去：{:?}", after.by);
    assert_ne!(after.name.source, Source::User, "名字不跟过去");
    assert_ne!(after.reasoning.source, Source::User, "思考类型不跟过去");
    assert_ne!(after.effort_table.source, Source::User, "档位表不跟过去");
    let old = resolved(&host, "custom", "MiniMax-M3.1-Flash").await;
    assert_eq!(old.name.value, "旧模型的手改名", "旧模型的名字覆盖还在");
    assert_eq!(old.name.source, Source::User);
}

/// Kind 换到表里已有的另一行：那一行连同覆盖挪到第一行，旧主模型行留着。
#[tokio::test]
async fn kind_switching_to_an_existing_row_moves_its_overrides_to_the_front() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let identity = dir.path().join("identity.txt");
    Keyring::open(dir.path(), Some(&identity))
        .expect("keyring")
        .save_connection(NewConnection {
            id: "custom".to_owned(),
            name: "custom".to_owned(),
            model: "MiniMax-M3.1-Flash".to_owned(),
            endpoint: server.uri(),
            api_key: "sk-test".to_owned(),
            preset: Some("custom".to_owned()),
            models: Some(vec![row("MiniMax-M3.1-Flash"), row("MiniMax-M2.7")]),
            auth_header: None,
        })
        .expect("保存连接");
    let mut options = options(dir.path(), &server.uri());
    options.actions = Arc::new(service::ActionRegistry::settings(
        dir.path().to_path_buf(),
        Some(identity.clone()),
    ));
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;

    // 两行各写一项（作者记成 Kind），换主模型后各自的覆盖要跟着自己走。
    let old_written = update_full(
        &host,
        "write-old-primary",
        model::resolve::By::Kind,
        &[],
        &[("contextWindow", serde_json::json!(90_000))],
    )
    .await;
    assert!(old_written.failed.is_empty(), "{:?}", old_written.failed);
    let new_written = match host
        .dispatch(Call::ModelSettingsUpdate(ModelSettingsUpdateRequest {
            connection: "custom".to_owned(),
            model: "MiniMax-M2.7".to_owned(),
            request_id: "write-new-primary".to_owned(),
            changes: changes(&[("name", serde_json::json!("B 的手改名"))]),
            expected: changes(&[]),
            by: Some(model::resolve::By::Kind),
        }))
        .await
        .expect("写 B")
    {
        service::Response::ModelSettingsUpdate(response) => response,
        other => panic!("不是改模型设置的回执：{other:?}"),
    };
    assert!(new_written.failed.is_empty(), "{:?}", new_written.failed);

    host.dispatch(Call::ActionAct(service::ActionActRequest {
        action: "connection_update".to_owned(),
        details: serde_json::json!({
            "id": "custom",
            "endpoint": server.uri(),
            "model": "MiniMax-M2.7",
        }),
    }))
    .await
    .expect("Kind 改主模型");

    let keyring = Keyring::open(dir.path(), Some(&identity)).expect("keyring");
    let view = keyring.view();
    let models = view
        .connections
        .iter()
        .find(|connection| connection.id == "custom")
        .and_then(|connection| connection.models.as_deref())
        .expect("模型表");
    let ids: Vec<&str> = models.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(
        ids,
        ["MiniMax-M2.7", "MiniMax-M3.1-Flash"],
        "已有行挪到第一行"
    );
    assert_eq!(
        models[0].name.as_deref(),
        Some("B 的手改名"),
        "B 的覆盖跟到第一行"
    );
    assert_eq!(
        models[1].context_window,
        Some(90_000),
        "旧主模型行的覆盖留着"
    );
    let id_set: std::collections::BTreeSet<&str> = ids.iter().copied().collect();
    assert_eq!(id_set.len(), 2, "同 id 只有一行：{ids:?}");

    let b = resolved(&host, "custom", "MiniMax-M2.7").await;
    assert_eq!(b.name.value, "B 的手改名");
    assert_eq!(b.by.get("name"), Some(&model::resolve::By::Kind));
    let a = resolved(&host, "custom", "MiniMax-M3.1-Flash").await;
    assert_eq!(a.context_window.value, 90_000);
    assert_eq!(a.by.get("contextWindow"), Some(&model::resolve::By::Kind));
}

/// 页面改了一个值以后，作者按值重算：值变了算你，没变保留旧作者，清空去掉键。
#[tokio::test]
async fn a_page_save_recomputes_the_author_from_the_value() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(dir.path(), "custom", "MiniMax-M3.1-Flash", &server.uri());
    let host = RootHost::open(crate::common::options(dir.path()), DEFAULT_CONTEXT_WINDOW).await;

    // Kind 先把窗口改成 150000，作者记成 Kind。
    let written = update_full(
        &host,
        "kind-window",
        model::resolve::By::Kind,
        &[],
        &[("contextWindow", serde_json::json!(150_000))],
    )
    .await;
    assert!(written.failed.is_empty(), "{:?}", written.failed);

    // 页面改成 90000：值变了，作者应变成你。
    let mut page = row("MiniMax-M3.1-Flash");
    page.context_window = Some(90_000);
    host.dispatch(Call::ConnectionUpdate(service::ConnectionUpdateRequest {
        id: "custom".to_owned(),
        endpoint: server.uri(),
        model: "MiniMax-M3.1-Flash".to_owned(),
        models: Some(vec![page]),
        ..Default::default()
    }))
    .await
    .expect("页面存连接");
    let changed = resolved(&host, "custom", "MiniMax-M3.1-Flash").await;
    assert_eq!(changed.context_window.value, 90_000);
    assert_eq!(
        changed.by.get("contextWindow"),
        Some(&model::resolve::By::You),
        "页面改的值算你改的"
    );
}

/// 页面把值原样存回来：作者保留原来的 Kind，不算你改的。
#[tokio::test]
async fn a_page_save_with_the_same_value_keeps_the_old_author() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(dir.path(), "custom", "MiniMax-M3.1-Flash", &server.uri());
    let host = RootHost::open(crate::common::options(dir.path()), DEFAULT_CONTEXT_WINDOW).await;

    let written = update_full(
        &host,
        "kind-window-same",
        model::resolve::By::Kind,
        &[],
        &[("contextWindow", serde_json::json!(150_000))],
    )
    .await;
    assert!(written.failed.is_empty(), "{:?}", written.failed);

    let mut page = row("MiniMax-M3.1-Flash");
    page.context_window = Some(150_000);
    host.dispatch(Call::ConnectionUpdate(service::ConnectionUpdateRequest {
        id: "custom".to_owned(),
        endpoint: server.uri(),
        model: "MiniMax-M3.1-Flash".to_owned(),
        models: Some(vec![page]),
        ..Default::default()
    }))
    .await
    .expect("页面存连接");

    let same = resolved(&host, "custom", "MiniMax-M3.1-Flash").await;
    assert_eq!(same.context_window.value, 150_000);
    assert_eq!(
        same.by.get("contextWindow"),
        Some(&model::resolve::By::Kind),
        "值没变，作者还是 Kind"
    );
}

/// 页面把这一项清空：作者的键也去掉，读面回到目录/借来的。
#[tokio::test]
async fn a_page_save_that_clears_a_field_drops_its_author() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(dir.path(), "custom", "MiniMax-M3.1-Flash", &server.uri());
    let host = RootHost::open(crate::common::options(dir.path()), DEFAULT_CONTEXT_WINDOW).await;

    let written = update_full(
        &host,
        "kind-window-clear",
        model::resolve::By::Kind,
        &[],
        &[("contextWindow", serde_json::json!(150_000))],
    )
    .await;
    assert!(written.failed.is_empty(), "{:?}", written.failed);

    // 页面形状：这一项是空的。
    let page = row("MiniMax-M3.1-Flash");
    host.dispatch(Call::ConnectionUpdate(service::ConnectionUpdateRequest {
        id: "custom".to_owned(),
        endpoint: server.uri(),
        model: "MiniMax-M3.1-Flash".to_owned(),
        models: Some(vec![page]),
        ..Default::default()
    }))
    .await
    .expect("页面存连接");

    let cleared = resolved(&host, "custom", "MiniMax-M3.1-Flash").await;
    assert_ne!(cleared.context_window.value, 150_000, "清空后不再用旧窗口");
    assert_ne!(cleared.context_window.source, Source::User);
    assert!(
        !cleared.by.contains_key("contextWindow"),
        "清空的项没有作者：{:?}",
        cleared.by
    );
    let keyring =
        Keyring::open(dir.path(), Some(&dir.path().join("identity.txt"))).expect("keyring");
    let view = keyring.view();
    let row = view
        .connections
        .iter()
        .find(|connection| connection.id == "custom")
        .and_then(|connection| connection.models.as_deref())
        .and_then(|models| models.first())
        .expect("第一行");
    assert!(row.context_window.is_none(), "存储里也清掉了");
    assert!(
        !row.overrides_by.contains_key("contextWindow"),
        "作者标记跟着清掉"
    );
}

/// 同一个连接、空闲时换模型和档，紧接着手动压缩：摘要按下一轮要生效的模型/档/解析发，
/// 正式 compaction/summary 也记实际模型，不用装配时的旧值。
#[tokio::test]
async fn an_idle_manual_compaction_uses_the_selection_pending_for_the_next_turn() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse("第一轮"),
            sse("压缩摘要"),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let identity = dir.path().join("identity.txt");
    Keyring::open(dir.path(), Some(&identity))
        .expect("keyring")
        .save_connection(NewConnection {
            id: "custom".to_owned(),
            name: "custom".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: server.uri(),
            api_key: "sk-test".to_owned(),
            preset: Some("deepseek".to_owned()),
            models: Some(vec![row("deepseek-flash"), row("deepseek-v4-pro")]),
            auth_header: None,
        })
        .expect("保存连接");
    // 会话第一次打开用 deepseek-flash；这里只改工厂的缺省模型，不碰被测的下一次选择。
    let data_dir = dir.path().to_path_buf();
    let base_url = server.uri();
    let factory: ModelFactory = Arc::new(move |selection| {
        let model = selection
            .map(|selection| selection.model.clone())
            .unwrap_or_else(|| "deepseek-flash".to_owned());
        Ok((
            "custom".to_owned(),
            DeepSeekConfig {
                provider: "custom".to_owned(),
                base_url: base_url.clone(),
                model,
                max_tokens: 32_000,
                context_window: DEFAULT_CONTEXT_WINDOW,
                effort: Effort::new("high"),
                tool_update: None,
                supports_images: false,
            },
            Some(
                Arc::new(crate::common::TestCredential::new(&data_dir, "custom"))
                    as Arc<dyn model::CredentialSource>,
            ),
        ))
    });
    let mut options = options(dir.path(), &server.uri());
    options.model_factory = Some(factory);
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    send(&host, "first", "第一句").await;
    crate::common::wait_turns(&host, dir.path(), 1).await;
    host.wait_agent_idle().await;

    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: Some("custom".to_owned()),
        model: Some("deepseek-v4-pro".to_owned()),
        effort_wanted: Some("low".to_owned()),
    }))
    .await
    .expect("换模型和档");
    let compact = host
        .dispatch(Call::Compact(service::CompactRequest {
            command_id: Some("manual-compact".to_owned()),
        }))
        .await
        .expect("手动压缩");
    let service::Response::Compact(compacted) = compact else {
        panic!("不是手动压缩回执");
    };
    assert!(compacted.compacted.is_some(), "有历史可压");

    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 2, "第一轮 + 手动压缩摘要");
    let summary: serde_json::Value = serde_json::from_slice(&requests[1].body).expect("摘要请求体");
    assert!(
        serde_json::to_string(&summary)
            .expect("请求体")
            .contains("compaction engine"),
        "第二次是摘要请求"
    );
    assert_eq!(
        summary["model"], "deepseek-v4-pro",
        "摘要按下一轮要生效的模型发：{summary}"
    );
    assert_eq!(
        summary["output_config"]["effort"], "low",
        "档也按下一轮要生效的发：{summary}"
    );
    assert_eq!(
        summary["thinking"]["budget_tokens"], 4096,
        "low 档的实际预算：{summary}"
    );

    let events = crate::common::read_root_events(dir.path());
    let (model, usage) = events
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::CompactionSummary { model, usage, .. } => {
                Some((model.clone(), usage.clone()))
            }
            _ => None,
        })
        .expect("压缩摘要事件");
    assert_eq!(model, "deepseek-v4-pro", "正式事件记实际使用的模型");
    assert_eq!(usage.expect("摘要有用量").input_tokens, Some(50));
    host.shutdown().await;
}

/// DoD 4：手加目录里没有的模型 → 每项都是缺省值（low/medium/high）→ 选 high
/// 走正式一轮，厂商请求里带 output_config.effort 和预算；再手加一个别家目录里
/// 有的同名模型，它有借来的档。请求快照是厂商 HTTP，不是页面或解析对象。
#[tokio::test]
async fn a_hand_added_unknown_model_sends_default_high_effort_and_budget() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse("好"))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(dir.path(), "custom", "MiniMax-M3.1-Flash", &server.uri());
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;

    // 页面/连接保存同路：把目录里谁都没有的模型和别家目录里有的同名模型加到连接。
    host.dispatch(Call::ConnectionUpdate(service::ConnectionUpdateRequest {
        id: "custom".to_owned(),
        endpoint: server.uri(),
        model: "MiniMax-M3.1-Flash".to_owned(),
        preset: Some("custom".to_owned()),
        models: Some(vec![
            row("MiniMax-M3.1-Flash"),
            row("nobody-serves-this"),
            row("MiniMax-M2.7"),
        ]),
        auth_header: None,
    }))
    .await
    .expect("手加模型");

    let unknown = resolved(&host, "custom", "nobody-serves-this").await;
    assert_eq!(unknown.context_window.value, 200_000);
    assert_eq!(unknown.context_window.source, Source::Default);
    assert_eq!(unknown.max_tokens.value, 32_000);
    assert_eq!(unknown.max_tokens.source, Source::Default);
    assert_eq!(unknown.reasoning.source, Source::Default);
    assert_eq!(
        unknown.reasoning.efforts,
        vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()]
    );
    assert_eq!(unknown.effort_table.variants.len(), 3);
    assert_eq!(unknown.images.source, Source::Default);
    assert!(!unknown.images.value);

    // 别家目录里有的同名模型：档借过来，有可选的档（不是「什么都不知道」）。
    let borrowed = resolved(&host, "custom", "MiniMax-M2.7").await;
    assert_eq!(borrowed.reasoning.source, Source::Borrowed);
    assert!(
        !borrowed.effort_table.variants.is_empty(),
        "借来的模型有档：{borrowed:?}"
    );

    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: Some("custom".to_owned()),
        model: Some("nobody-serves-this".to_owned()),
        effort_wanted: Some("high".to_owned()),
    }))
    .await
    .expect("选 high");
    send(&host, "unknown-high", "用 high 发一轮").await;
    crate::common::wait_turns(&host, dir.path(), 1).await;

    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 1, "只发这一轮");
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("请求体");
    assert_eq!(body["model"], "nobody-serves-this");
    assert_eq!(body["max_tokens"], 32_000, "缺省输出上限进请求：{body}");
    assert_eq!(
        body["output_config"]["effort"], "high",
        "手加的未知模型也要真发档：{body}"
    );
    assert_eq!(body["thinking"]["type"], "enabled");
    assert_eq!(
        body["thinking"]["budget_tokens"], 24_000,
        "high 的预算也进请求：{body}"
    );
    host.shutdown().await;
}

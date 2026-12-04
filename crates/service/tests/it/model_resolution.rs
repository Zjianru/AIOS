//! 真内核一条：Kind 对话的窗口/压缩阈值来自每轮解析（目录借同名），不是装配配置。

use std::sync::Arc;

use credentials::{Keyring, ModelRow, NewConnection};
use model::{DEFAULT_CONTEXT_WINDOW, DeepSeekConfig, Effort};
use service::{
    AvailableModelsMode, AvailableModelsRequest, Call, DeliveryMode, ModelFactory, RootHost,
    RootSessionOptions, SendRequest,
};
use tools::{Tool, ToolCall, ToolContext, ToolSessionState};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TEXT_SSE: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"MiniMax-M2.7\",\"content\":[],\"usage\":{\"input_tokens\":12,\"output_tokens\":1}}}\n\n",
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
            models: Some(vec![ModelRow {
                id: model.to_owned(),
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
            }]),
            auth_header: None,
        })
        .expect("保存连接");
}

fn save_connection_with_limits(
    dir: &std::path::Path,
    id: &str,
    model: &str,
    endpoint: &str,
    context_window: Option<u64>,
    max_tokens: Option<u32>,
) {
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
            models: Some(vec![ModelRow {
                id: model.to_owned(),
                name: None,
                context_window,
                max_tokens,
                price_input: None,
                price_output: None,
                price_cache_read: None,
                price_cache_write: None,
                input: None,
                reasoning_kind: None,
                efforts: None,
                effort_table: None,
                overrides_by: Default::default(),
            }]),
            auth_header: None,
        })
        .expect("保存连接");
}

fn test_options(
    dir: &std::path::Path,
    endpoint: &str,
    factory: ModelFactory,
) -> RootSessionOptions {
    let mut options = crate::common::options(dir);
    options.identity = Some(dir.join("identity.txt"));
    options.model = DeepSeekConfig {
        provider: "custom".to_owned(),
        base_url: endpoint.to_owned(),
        model: "MiniMax-M2.7".to_owned(),
        max_tokens: 2_048,
        context_window: DEFAULT_CONTEXT_WINDOW,
        effort: Effort::new("high"),
        tool_update: None,
        supports_images: false,
    };
    options.model_factory = Some(factory);
    options.credentials = None;
    options
}

fn save_connection_with_context(
    dir: &std::path::Path,
    id: &str,
    model: &str,
    endpoint: &str,
    context_window: Option<u64>,
) {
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
            models: Some(vec![ModelRow {
                id: model.to_owned(),
                name: None,
                context_window,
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
            }]),
            auth_header: None,
        })
        .expect("保存连接");
}

#[tokio::test]
async fn a_bad_override_writes_one_ops_record() {
    let dir = tempfile::tempdir().unwrap();
    save_connection_with_context(
        dir.path(),
        "bad",
        "nobody-serves-this",
        "https://example.invalid/anthropic",
        Some(0),
    );
    let monitor = monitor::Monitor::open(dir.path()).expect("monitor");
    let path = monitor.path();
    let cache = service::model_settings_cache::ModelSettingsCache::new();
    let resolution = cache.resolve_from_keyring(dir.path(), None, "bad", "nobody-serves-this");
    assert_eq!(resolution.context_window.value, 200_000, "坏窗口落到缺省");
    assert_eq!(
        resolution.context_window.source,
        model::resolve::Source::Default
    );
    drop(cache);
    monitor.shutdown();
    let text = std::fs::read_to_string(&path).expect("运维日志");
    let hits = text
        .lines()
        .filter(|line| line.contains("aios.model.resolve.bad"))
        .count();
    assert_eq!(hits, 1, "坏项只写一条运维日志：{text}");
    assert!(text.contains("contextWindow"), "{text}");
}

#[tokio::test]
async fn kind_window_and_compact_point_come_from_resolution() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(TEXT_SSE),
        )
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    save_connection(dir.path(), "custom", "MiniMax-M2.7", &server.uri());
    save_connection(dir.path(), "unknown", "nobody-serves-this", &server.uri());
    let data_dir = dir.path().to_path_buf();
    let endpoint = server.uri();
    let factory: ModelFactory = Arc::new(move |_selection| {
        let config = DeepSeekConfig {
            provider: "custom".to_owned(),
            base_url: endpoint.clone(),
            model: "MiniMax-M2.7".to_owned(),
            max_tokens: 2_048,
            context_window: DEFAULT_CONTEXT_WINDOW,
            effort: Effort::new("high"),
            tool_update: None,
            supports_images: false,
        };
        Ok((
            "custom".to_owned(),
            config,
            Some(
                Arc::new(crate::common::TestCredential::new(&data_dir, "custom"))
                    as Arc<dyn model::CredentialSource>,
            ),
        ))
    });
    let options = test_options(dir.path(), &server.uri(), factory);
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;

    let info = host.info();
    assert!(
        matches!(info.root, service::RootState::Ok),
        "{:?}",
        info.root
    );
    assert_eq!(info.context.window, 204_800, "窗口借 minimax 同名模型");
    // 阈值 = min(0.8*204800, (204800-2048)-65536) = 137216。
    assert_eq!(info.context.compact_at, Some(137_216), "压缩阈值跟窗口");
    assert_eq!(info.context.max_output, Some(2_048));

    host.dispatch(Call::Send(SendRequest {
        request_id: "r1".to_owned(),
        content: "你好".to_owned(),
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
    crate::common::wait_turns(&host, dir.path(), 1).await;

    let after = host.info();
    assert_eq!(after.context.window, 204_800);
    assert_eq!(after.context.compact_at, Some(137_216));

    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 1, "一轮只发一次请求");
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("请求体");
    assert_eq!(body["model"], "MiniMax-M2.7");
    assert_eq!(
        body["max_tokens"], 131_072,
        "请求的输出上限来自每轮解析（借来的 M2.7），不是装配的 2048"
    );
    assert_eq!(
        body["thinking"]["type"], "enabled",
        "会思考的模型带开关和预算"
    );
    assert_eq!(body["thinking"]["budget_tokens"], 24_000);
    assert!(
        body.get("output_config").is_none(),
        "M2.7 借来的推理类型按多数是只开关，不发 output_config"
    );

    let settings = host
        .dispatch(Call::ModelSettings(service::ModelSettingsRequest {}))
        .await
        .expect("model-settings");
    let json = serde_json::to_value(settings).expect("json");
    let row = json["resolvedModels"]
        .as_array()
        .expect("resolvedModels")
        .iter()
        .find(|row| row["model"] == "MiniMax-M2.7")
        .expect("M2.7 的取值");
    assert_eq!(row["resolution"]["contextWindow"]["value"], 204_800);
    assert_eq!(row["resolution"]["contextWindow"]["source"], "borrowed");

    // Kind 读面（aios_query models）和设置读面同一份：逐字段 JSON 相等。
    let cache = Arc::new(service::model_settings_cache::ModelSettingsCache::new());
    let tool = service::aios_query::QueryTool::new(
        dir.path(),
        Some(dir.path().join("identity.txt")),
        Arc::clone(&cache),
    );
    let context = ToolContext::with_session(
        dir.path(),
        Arc::new(ToolSessionState::new(dir.path(), "resolution")),
    );
    let call = ToolCall {
        id: "call-models".to_owned(),
        name: "aios_query".to_owned(),
        arguments: serde_json::json!({"topic": "models"}).to_string(),
    };
    let result = tool.execute(call.clone(), &context).await;
    assert!(!result.is_error, "{}", result.content);
    // 再读一次：走的是注入的同一份缓存，没有另建一份从头解析。
    let again = tool.execute(call, &context).await;
    assert!(!again.is_error, "{}", again.content);
    let stats = cache.stats();
    assert!(stats.reused >= 1, "第二次读同一模型要复用：{stats:?}");
    assert_eq!(
        stats.reads,
        stats.resolved + stats.reused,
        "每次读只落 resolved 或 reused 之一：{stats:?}"
    );
    let query: serde_json::Value = serde_json::from_str(&result.content).expect("query json");
    let kind_row = query["connections"]
        .as_array()
        .expect("connections")
        .iter()
        .flat_map(|connection| connection["models"].as_array().into_iter().flatten())
        .find(|model| model["id"] == "MiniMax-M2.7")
        .expect("Kind 读面上的 M2.7");
    assert_eq!(
        kind_row["resolution"], row["resolution"],
        "Kind 和设置读面同一份解析，JSON 相等"
    );

    // 手加一个哪家目录都没有的模型：选择器读的 thinks/efforts 是缺省低中高，价格没有。
    let available = host
        .dispatch(Call::AvailableModels(AvailableModelsRequest {
            id: "unknown".to_owned(),
            mode: AvailableModelsMode::Query,
        }))
        .await
        .expect("available-models");
    let available = serde_json::to_value(available).expect("json");
    let unknown = available["models"]
        .as_array()
        .expect("models")
        .iter()
        .find(|row| row["id"] == "nobody-serves-this")
        .expect("手加模型");
    assert_eq!(unknown["thinks"], true);
    assert_eq!(
        unknown["efforts"],
        serde_json::json!(["low", "medium", "high"])
    );
    assert_eq!(unknown["resolution"]["contextWindow"]["value"], 200_000);
    assert_eq!(unknown["resolution"]["contextWindow"]["source"], "default");
    assert!(
        unknown.get("priceInput").is_none(),
        "价格不借，没有就写没有"
    );
}
#[tokio::test]
async fn sixteen_k_override_caps_the_max_budget_in_the_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(TEXT_SSE),
        )
        .expect(1)
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    save_connection_with_limits(
        dir.path(),
        "cap",
        "MiniMax-M3.1-Flash",
        &server.uri(),
        None,
        Some(16_000),
    );
    let data_dir = dir.path().to_path_buf();
    let endpoint = server.uri();
    let factory: ModelFactory = Arc::new(move |_selection| {
        let config = DeepSeekConfig {
            provider: "custom".to_owned(),
            base_url: endpoint.clone(),
            model: "MiniMax-M3.1-Flash".to_owned(),
            max_tokens: 2_048,
            context_window: DEFAULT_CONTEXT_WINDOW,
            effort: Effort::new("max"),
            tool_update: None,
            supports_images: false,
        };
        Ok((
            "cap".to_owned(),
            config,
            Some(
                Arc::new(crate::common::TestCredential::new(&data_dir, "cap"))
                    as Arc<dyn model::CredentialSource>,
            ),
        ))
    });
    let options = test_options(dir.path(), &server.uri(), factory);
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    assert!(
        matches!(host.info().root, service::RootState::Ok),
        "{:?}",
        host.info().root
    );

    host.dispatch(Call::Send(SendRequest {
        request_id: "r1".to_owned(),
        content: "你好".to_owned(),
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
    crate::common::wait_turns(&host, dir.path(), 1).await;

    let requests = server.received_requests().await.expect("请求记录");
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("请求体");
    assert_eq!(body["max_tokens"], 16_000, "用户覆盖的输出上限进请求");
    assert_eq!(body["thinking"]["type"], "enabled");
    assert_eq!(
        body["thinking"]["budget_tokens"], 14_976,
        "预算不超过 16000 - 1024"
    );
    assert_eq!(body["output_config"]["effort"], "max");
}

#[tokio::test]
async fn output_config_refusal_retries_once_logs_once_and_sticks_to_the_connection() {
    let server = MockServer::start().await;
    let refused = ResponseTemplate::new(400).set_body_json(serde_json::json!({
        "type": "error",
        "error": {
            "type": "invalid_request_error",
            "message": "output_config: Extra inputs are not permitted"
        }
    }));
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            refused,
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(TEXT_SSE),
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(TEXT_SSE),
        ]))
        .expect(3)
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    save_connection(dir.path(), "custom", "MiniMax-M3.1-Flash", &server.uri());
    let monitor = monitor::Monitor::open(dir.path()).expect("monitor");
    let log_path = monitor.path();
    service::model_events::install(&monitor);

    let data_dir = dir.path().to_path_buf();
    let endpoint = server.uri();
    let factory: ModelFactory = Arc::new(move |_selection| {
        let config = DeepSeekConfig {
            provider: "custom".to_owned(),
            base_url: endpoint.clone(),
            model: "MiniMax-M3.1-Flash".to_owned(),
            max_tokens: 2_048,
            context_window: DEFAULT_CONTEXT_WINDOW,
            effort: Effort::new("high"),
            tool_update: None,
            supports_images: false,
        };
        Ok((
            "custom".to_owned(),
            config,
            Some(
                Arc::new(crate::common::TestCredential::new(&data_dir, "custom"))
                    as Arc<dyn model::CredentialSource>,
            ),
        ))
    });
    let options = test_options(dir.path(), &server.uri(), factory);
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    for (request_id, text, turns) in [("r1", "第一轮", 1), ("r2", "第二轮", 2)] {
        host.dispatch(Call::Send(SendRequest {
            request_id: request_id.to_owned(),
            content: text.to_owned(),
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
        crate::common::wait_turns(&host, dir.path(), turns).await;
    }

    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 3, "400 + 重发 + 第二轮");
    let bodies: Vec<serde_json::Value> = requests
        .iter()
        .map(|request| serde_json::from_slice(&request.body).expect("请求体"))
        .collect();
    assert!(bodies[0].get("output_config").is_some());
    assert!(bodies[0].get("thinking").is_some(), "第一次预算在");
    assert!(
        bodies[1].get("output_config").is_none(),
        "重发去掉 output_config"
    );
    assert!(bodies[1].get("thinking").is_some(), "重发时预算照发");
    assert!(
        bodies[2].get("output_config").is_none(),
        "同一连接下一轮也不带"
    );

    drop(host);
    monitor.shutdown();
    let text = std::fs::read_to_string(&log_path).expect("运维日志");
    let hits = text
        .lines()
        .filter(|line| line.contains("aios.model.request.refused"))
        .count();
    assert_eq!(hits, 1, "拒收只记一条：{text}");
    assert!(text.contains("output_config"), "{text}");
}

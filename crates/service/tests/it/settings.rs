use std::path::Path;
use std::time::Duration;

use crate::common::SequenceResponder;
use credentials::CheckState;
use model::{DEFAULT_CONTEXT_WINDOW, DeepSeekConfig, Effort};
use service::{
    Call, ConnectionDeleteRequest, ConnectionQuotaRequest, ConnectionRevokeRequest,
    ConnectionSaveRequest, ConnectionUpdateRequest, FirstUseRequest, IssuesRequest,
    KeyringRelocateRequest, KeyringReopenRequest, KeyringRestartRequest, ModelSettingsRequest,
    RootHost, ServiceError, SessionModelSelectRequest,
};
use tempfile::tempdir;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TEST_KEY: &str = "sk-t008-service-0123456789";

/// 一轮成功并报 usage 的 SSE：A→B 热切换要证明已用上下文没被归零。
const USAGE_SSE: &str = r#"event: message_start
data: {"type":"message_start","message":{"id":"m_usage","type":"message","role":"assistant","model":"deepseek-flash","content":[],"usage":{"input_tokens":9,"output_tokens":2}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"完成。"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}

event: message_stop
data: {"type":"message_stop"}

"#;

async fn host(dir: &Path) -> RootHost {
    crate::common::open(crate::common::options(dir)).await
}

/// 空库的宿主：model_factory 报「还没有接模型」，根会话 unavailable。
/// 保存连接才会写 settings.last_selection（新会话默认模型）。
async fn empty_root_host(dir: &Path) -> RootHost {
    let mut options = crate::common::options(dir);
    options.credentials = None;
    options.model_factory = Some(std::sync::Arc::new(|_| Err("还没有接模型".to_owned())));
    RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await
}

fn no_key(json: &str) {
    assert!(
        !json.contains(TEST_KEY),
        "响应/事件里不能出现 key 正文：{json}"
    );
}

#[tokio::test]
async fn 第一次使用视图没有正文() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let response = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await;
    assert!(response.is_ok(), "model-settings 应可用：{response:?}");
    let json = serde_json::to_string(&response.unwrap()).unwrap();
    no_key(&json);
    assert!(
        json.contains("first_use") || json.contains("firstUse"),
        "json={json}"
    );
}

#[tokio::test]
async fn 存连接删连接都无正文() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let saved = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: "http://127.0.0.1:1/anthropic".to_owned(),
            api_key: TEST_KEY.to_owned(),
            ..Default::default()
        }))
        .await;
    assert!(saved.is_ok(), "connection-save 应成功：{saved:?}");
    no_key(&serde_json::to_string(&saved.unwrap()).unwrap());

    let view = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await
        .expect("settings");
    no_key(&serde_json::to_string(&view).unwrap());

    let deleted = host
        .dispatch(Call::ConnectionDelete(ConnectionDeleteRequest {
            id: "deepseek".to_owned(),
        }))
        .await;
    assert!(deleted.is_ok(), "connection-delete 应成功：{deleted:?}");
    no_key(&serde_json::to_string(&deleted.unwrap()).unwrap());
}

#[tokio::test]
async fn 换位置指回重新开始和记录() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let saved = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: "http://127.0.0.1:1/anthropic".to_owned(),
            api_key: TEST_KEY.to_owned(),
            ..Default::default()
        }))
        .await;
    assert!(saved.is_ok(), "save: {saved:?}");

    let issues = host.dispatch(Call::Issues(IssuesRequest {})).await;
    assert!(issues.is_ok(), "issues: {issues:?}");
    no_key(&serde_json::to_string(&issues.unwrap()).unwrap());

    let first = host.dispatch(Call::FirstUse(FirstUseRequest {})).await;
    assert!(first.is_ok(), "first-use: {first:?}");
    let json = serde_json::to_string(&first.unwrap()).unwrap();
    assert!(
        !json.contains("\"first_use\":true") && !json.contains("\"firstUse\":true"),
        "已有连接：{json}"
    );
}

#[tokio::test]
async fn 根会话不可用时设置仍可用() {
    let dir = tempdir().unwrap();
    std::fs::create_dir_all(dir.path()).unwrap();
    std::fs::write(dir.path().join("kind-root.json"), "{not json").unwrap();
    let host = RootHost::open(crate::common::options(dir.path()), DEFAULT_CONTEXT_WINDOW).await;
    let response = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await;
    assert!(response.is_ok(), "根会话坏了设置也应可用：{response:?}");
}

#[tokio::test]
async fn 换位置指回重新开始() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let saved = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: "http://127.0.0.1:1/anthropic".to_owned(),
            api_key: TEST_KEY.to_owned(),
            ..Default::default()
        }))
        .await;
    assert!(saved.is_ok(), "save: {saved:?}");
    let moved = dir.path().join("moved-identity.txt");
    let relocated = host
        .dispatch(Call::KeyringRelocate(KeyringRelocateRequest {
            to: moved.display().to_string(),
        }))
        .await;
    assert!(relocated.is_ok(), "relocate: {relocated:?}");
    assert!(moved.exists(), "新位置应有钥匙文件");
    let reopened = host
        .dispatch(Call::KeyringReopen(KeyringReopenRequest {
            at: moved.display().to_string(),
        }))
        .await;
    assert!(reopened.is_ok(), "reopen: {reopened:?}");
    let restarted = host
        .dispatch(Call::KeyringRestart(KeyringRestartRequest {}))
        .await;
    assert!(restarted.is_ok(), "restart: {restarted:?}");
    let json = serde_json::to_string(&restarted.unwrap()).unwrap();
    no_key(&json);
}

#[tokio::test]
async fn 设置变化会发事件且事件无正文() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let mut events = host.subscribe_events();
    let saved = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: "http://127.0.0.1:1/anthropic".to_owned(),
            api_key: TEST_KEY.to_owned(),
            ..Default::default()
        }))
        .await;
    assert!(saved.is_ok(), "save: {saved:?}");
    let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .expect("应收到设置变化事件")
        .expect("事件通道不应关闭");
    assert_eq!(event.event_type, "settings/changed", "event={event:?}");
    let keys = event
        .data
        .get("keys")
        .and_then(serde_json::Value::as_array)
        .expect("settings/changed 要带 keys");
    let keys: Vec<&str> = keys.iter().filter_map(serde_json::Value::as_str).collect();
    assert!(keys.contains(&"model.connections"), "{keys:?}");
    assert!(keys.contains(&"model.catalog"), "{keys:?}");
    no_key(&serde_json::to_string(&event).unwrap());
}

#[tokio::test]
async fn 选模型下一轮生效() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let response = host
        .dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
            model: Some("deepseek-pro".to_owned()),
            ..Default::default()
        }))
        .await;
    assert!(
        response.is_ok(),
        "session-model-select 应成功：{response:?}"
    );
    let json = serde_json::to_string(&response.unwrap()).unwrap();
    assert!(json.contains("deepseek-pro"), "json={json}");
    no_key(&json);
}

#[tokio::test]
async fn 编辑连接保留key且不换正文() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "deepseek".to_owned(),
        name: "DeepSeek".to_owned(),
        model: "deepseek-flash".to_owned(),
        endpoint: "http://127.0.0.1:1/anthropic".to_owned(),
        api_key: TEST_KEY.to_owned(),
        ..Default::default()
    }))
    .await
    .expect("save");
    let updated = host
        .dispatch(Call::ConnectionUpdate(ConnectionUpdateRequest {
            id: "deepseek".to_owned(),
            endpoint: "https://new.example/anthropic".to_owned(),
            model: "deepseek-pro".to_owned(),
            ..Default::default()
        }))
        .await;
    assert!(updated.is_ok(), "connection-update 应成功：{updated:?}");
    let json = serde_json::to_string(&updated.unwrap()).unwrap();
    no_key(&json);
    assert!(json.contains("https://new.example/anthropic"), "{json}");
    assert!(json.contains("deepseek-pro"), "{json}");
    assert!(
        json.contains("key_saved") && json.contains("true"),
        "{json}"
    );
    let keyring =
        credentials::Keyring::open(dir.path(), Some(&dir.path().join("identity.txt"))).unwrap();
    assert_eq!(
        keyring
            .issue("deepseek", "test", None, None)
            .unwrap()
            .into_secret(),
        TEST_KEY
    );
}

#[tokio::test]
async fn 撤销key后连接还在但签发失败() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "deepseek".to_owned(),
        name: "DeepSeek".to_owned(),
        model: "deepseek-flash".to_owned(),
        endpoint: "http://127.0.0.1:1/anthropic".to_owned(),
        api_key: TEST_KEY.to_owned(),
        ..Default::default()
    }))
    .await
    .expect("save");
    let revoked = host
        .dispatch(Call::ConnectionRevoke(ConnectionRevokeRequest {
            id: "deepseek".to_owned(),
        }))
        .await;
    assert!(revoked.is_ok(), "connection-revoke 应成功：{revoked:?}");
    let json = serde_json::to_string(&revoked.unwrap()).unwrap();
    no_key(&json);
    assert!(
        json.contains("key_saved") && json.contains("false"),
        "{json}"
    );
    let keyring =
        credentials::Keyring::open(dir.path(), Some(&dir.path().join("identity.txt"))).unwrap();
    assert!(
        keyring.issue("deepseek", "test", None, None).is_err(),
        "撤销后签发应失败"
    );
}

#[tokio::test]
async fn 获取可用模型合并目录与厂商列表且用户字段不动() {
    model::catalog::set_global(model::catalog::snapshot());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [
                {"id": "deepseek-flash", "display_name": "Vendor Flash", "context_length": 1000, "max_output_tokens": 200},
                {"id": "deepseek-v4-pro", "display_name": "Vendor Pro", "context_length": 2000, "max_output_tokens": 300},
                {"id": "deepseek-future", "display_name": "Future", "context_length": 3000}
            ]
        })))
        // 保存新连接拉一次，用户按「获取」再拉一次。
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let saved = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "list".to_owned(),
            name: "List".to_owned(),
            model: "old-model".to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("deepseek".to_owned()),
            models: Some(vec![
                credentials::ModelRow {
                    id: "deepseek-flash".to_owned(),
                    name: Some("我的名字".to_owned()),
                    context_window: Some(42),
                    max_tokens: Some(111),
                    price_input: Some(9.9),
                    price_output: None,
                    price_cache_read: None,
                    price_cache_write: None,
                    input: None,
                    reasoning_kind: None,
                    efforts: None,
                    effort_table: None,
                    overrides_by: Default::default(),
                },
                credentials::ModelRow {
                    id: "my-only-model".to_owned(),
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
                },
            ]),
            ..Default::default()
        }))
        .await;
    assert!(saved.is_ok(), "save: {saved:?}");
    let response = host
        .dispatch(Call::AvailableModels(discover_request("list")))
        .await
        .expect("available models");
    let service::Response::AvailableModels(response) = response else {
        panic!("expected AvailableModels");
    };
    assert!(response.live, "厂商列表成功");
    let find = |id: &str| {
        response
            .models
            .iter()
            .find(|row| row.model.id == id)
            .expect(id)
    };
    let flash = find("deepseek-flash");
    assert_eq!(flash.model.name, "我的名字", "用户填的名字不被厂商覆盖");
    assert_eq!(flash.model.context_window, Some(42), "用户填的窗口不动");
    assert_eq!(flash.model.max_tokens, Some(111), "用户填的输出上限不动");
    assert_eq!(flash.model.price_input, Some(9.9), "用户价格不动");
    assert!(flash.model.thinks, "thinks 来自目录");
    assert!(
        flash.model.efforts.contains(&"none".to_owned()),
        "档来自目录"
    );
    let pro = find("deepseek-v4-pro");
    assert_eq!(pro.model.name, "Vendor Pro", "厂商字段优先于目录");
    assert_eq!(pro.model.context_window, Some(2000));
    assert!(pro.model.price_input.is_some(), "目录价格仍在");
    assert_eq!(
        find("deepseek-future").model.context_window,
        Some(3000),
        "厂商多出的模型也列出"
    );
    // 手加、哪家目录都没有的模型按缺省值给低中高三档，不再一律当成不思考。
    let only = find("my-only-model");
    assert!(only.model.thinks);
    assert_eq!(
        only.model.efforts,
        vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()]
    );
    assert_eq!(only.model.context_window, Some(200_000));
    assert_eq!(only.model.max_tokens, Some(32_000));
}

/// 真实目录里的 M4 五档：获取可用模型和设置页的 listed 读的是同一份目录，
/// 不再给 M4 写 thinks=false / 空档位。
#[tokio::test]
async fn 获取可用模型时目录里的M4保留五档() {
    let sample = model::catalog::deserialize_snapshot(include_str!(
        "../../../model/tests/test_data/models.dev-20261204.json"
    ));
    model::catalog::set_global(std::sync::Arc::new(sample));
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [
                {"id": "MiniMax-M4", "display_name": "MiniMax M4"},
                {"id": "MiniMax-M3.1-Flash", "display_name": "MiniMax M3.1 Flash"}
            ]
        })))
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let saved = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "minimax".to_owned(),
            name: "MiniMax 国内站".to_owned(),
            model: "MiniMax-M4".to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("minimax-cn".to_owned()),
            ..Default::default()
        }))
        .await;
    assert!(saved.is_ok(), "save: {saved:?}");
    let list = available_models(&host, discover_request("minimax")).await;
    let m4 = list
        .models
        .iter()
        .find(|row| row.model.id == "MiniMax-M4")
        .expect("M4 在可用模型里");
    assert!(m4.model.thinks, "M4 会思考");
    assert_eq!(
        m4.model.efforts,
        vec!["low", "medium", "high", "xhigh", "max"]
    );

    // 设置页的 listed 也走目录，不自己写空档位。
    let response = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await
        .expect("model-settings");
    let service::Response::ModelSettings(settings) = response else {
        panic!("expected ModelSettings");
    };
    let listed = settings.listed.get("minimax").expect("存下的厂商列表");
    let m4 = listed
        .models
        .iter()
        .find(|row| row.id == "MiniMax-M4")
        .expect("listed 里有 M4");
    assert!(m4.thinks);
    assert_eq!(m4.efforts.len(), 5);
}

/// 「获取可用模型」（用户按了按钮）：服务端会把这一次的厂商列表存下来。
fn discover_request(id: &str) -> service::AvailableModelsRequest {
    service::AvailableModelsRequest {
        id: id.to_owned(),
        mode: service::AvailableModelsMode::Fetch,
    }
}

/// 页面只是看一眼（补价格/窗口/档）：服务端不写盘，也不挪动「新」的基准。
fn query_request(id: &str) -> service::AvailableModelsRequest {
    service::AvailableModelsRequest {
        id: id.to_owned(),
        mode: service::AvailableModelsMode::Query,
    }
}

/// 走接口问一次可用模型，返回整份响应。
async fn available_models(
    host: &RootHost,
    request: service::AvailableModelsRequest,
) -> service::AvailableModelsResponse {
    let response = host
        .dispatch(Call::AvailableModels(request))
        .await
        .expect("available models");
    let service::Response::AvailableModels(response) = response else {
        panic!("expected AvailableModels");
    };
    response
}

/// 设置页里某个连接存下的厂商列表（没有这个连接就是空表）。
async fn listed_ids(host: &RootHost, id: &str) -> Vec<String> {
    let response = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await
        .expect("model-settings");
    let service::Response::ModelSettings(settings) = response else {
        panic!("expected ModelSettings");
    };
    settings
        .listed
        .get(id)
        .map(|listed| listed.models.iter().map(|model| model.id.clone()).collect())
        .unwrap_or_default()
}

/// 从 Keyring 视图里取一个连接（设置页看到的形状）。
async fn connection_of(host: &RootHost, id: &str) -> credentials::ConnectionInfo {
    let response = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await
        .expect("model-settings");
    let service::Response::ModelSettings(settings) = response else {
        panic!("expected ModelSettings");
    };
    settings
        .settings
        .connections
        .into_iter()
        .find(|connection| connection.id == id)
        .unwrap_or_else(|| panic!("没有连接 {id}"))
}

/// 把一次 available-models 响应里某个模型的 fresh 读出来。
fn fresh_of(response: &service::AvailableModelsResponse, id: &str) -> bool {
    response
        .models
        .iter()
        .find(|row| row.model.id == id)
        .unwrap_or_else(|| panic!("响应里没有 {id}"))
        .fresh
}

fn fresh_ids(response: &service::AvailableModelsResponse) -> Vec<&str> {
    response
        .models
        .iter()
        .filter(|row| row.fresh)
        .map(|row| row.model.id.as_str())
        .collect()
}

/// 读出 live 列表文件里的模型 id 和 fetchedAt。
fn stored_live(data_dir: &Path, connection: &str) -> (Vec<String>, u64) {
    let path = model::catalog::live_path(data_dir, connection);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("读不到存下的厂商列表 {}：{error}", path.display()));
    assert!(!text.contains(TEST_KEY), "厂商列表文件里不能有 key：{text}");
    let value: serde_json::Value = serde_json::from_str(&text).expect("列表 JSON");
    let ids = value["models"]
        .as_array()
        .expect("models 数组")
        .iter()
        .map(|row| row["id"].as_str().expect("模型 id").to_owned())
        .collect();
    let fetched_at = value["fetchedAt"].as_u64().expect("fetchedAt");
    (ids, fetched_at)
}

/// 厂商列表接口只认 Authorization（MiniMax 国内站真 key：messages 双头都过，列表只认 Bearer）：
/// 连接没记过单个头时，列表请求要照 Magpie 默认把两个头都发上，不能只发 x-api-key。
#[tokio::test]
async fn 厂商列表只认小写bearer时默认两个鉴权头都发() {
    model::catalog::set_global(model::catalog::snapshot());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header(
            "authorization",
            format!("Bearer {TEST_KEY}").as_str(),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"id": "vendor-bearer-only"}]
        })))
        // 保存新连接拉一次，用户按「获取」再拉一次。
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let saved = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "bearer".to_owned(),
            name: "Bearer".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("deepseek".to_owned()),
            ..Default::default()
        }))
        .await;
    assert!(saved.is_ok(), "save: {saved:?}");

    let response = host
        .dispatch(Call::AvailableModels(discover_request("bearer")))
        .await
        .expect("获取");
    let service::Response::AvailableModels(response) = response else {
        panic!("expected AvailableModels");
    };
    assert!(
        response.live,
        "只认 Bearer 的列表接口也要成功（默认两个头都发）"
    );
    let (ids, _) = stored_live(dir.path(), "bearer");
    assert_eq!(ids, vec!["vendor-bearer-only".to_owned()]);
}

#[tokio::test]
async fn 获取成功只存厂商列表且第二次只标新增() {
    model::catalog::set_global(model::catalog::snapshot());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(SequenceResponder::new(vec![
            // 保存新连接时拉到的列表，也是「新」的基准。
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [
                    {"id": "deepseek-flash", "display_name": "Flash"},
                    {"id": "vendor-new-1", "display_name": "New One"}
                ]
            })),
            // 第一次获取：厂商列表没变。
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [
                    {"id": "deepseek-flash"},
                    {"id": "vendor-new-1"}
                ]
            })),
            // 第二次获取：厂商多了一个。
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [
                    {"id": "deepseek-flash"},
                    {"id": "vendor-new-1"},
                    {"id": "vendor-new-2"}
                ]
            })),
        ]))
        .expect(3)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let saved = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "fresh".to_owned(),
            name: "Fresh".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("deepseek".to_owned()),
            ..Default::default()
        }))
        .await;
    assert!(saved.is_ok(), "save: {saved:?}");

    let first = host
        .dispatch(Call::AvailableModels(discover_request("fresh")))
        .await
        .expect("第一次获取");
    let service::Response::AvailableModels(first) = first else {
        panic!("expected AvailableModels");
    };
    assert!(first.live, "厂商列表成功");
    assert!(
        fresh_ids(&first).is_empty(),
        "厂商列表和保存时一样：一条都不标新"
    );
    assert!(
        first
            .models
            .iter()
            .all(|row| row.model.id != "deepseek-v4-pro"),
        "目录独有项不是厂商这次给的：不进「获取」结果"
    );
    let (ids, first_fetched_at) = stored_live(dir.path(), "fresh");
    assert_eq!(
        ids,
        vec!["deepseek-flash", "vendor-new-1"],
        "文件只含厂商这次给的模型（顺序也照厂商）"
    );
    assert!(first_fetched_at > 0);

    let second = host
        .dispatch(Call::AvailableModels(discover_request("fresh")))
        .await
        .expect("第二次获取");
    let service::Response::AvailableModels(second) = second else {
        panic!("expected AvailableModels");
    };
    assert_eq!(
        fresh_ids(&second),
        vec!["vendor-new-2"],
        "第二次只有厂商新增的那一个是新"
    );
    let (ids, second_fetched_at) = stored_live(dir.path(), "fresh");
    assert_eq!(
        ids,
        vec!["deepseek-flash", "vendor-new-1", "vendor-new-2"],
        "第二次覆盖成新的厂商列表"
    );
    assert!(second_fetched_at >= first_fetched_at);
}

/// 列表跟厂商 live 顺序走（不按版本重排）；目录标 deprecated 的去掉，目录没有的保留；
/// 「获取」只列厂商这次给的成员（目录独有项是 query 的合并行为，不进口）；目录里的字段
/// 照常合并，目录没有的模型没有标价。
#[tokio::test]
async fn minimax_列表保留厂商顺序() {
    model::catalog::set_global(model::catalog::snapshot());
    // 故意不按版本排：厂商先给 M3.1，再给已下线的 M2，最后给目录里没有的 M2.1-highspeed。
    let vendor_ids = ["MiniMax-M3.1-Flash", "MiniMax-M2", "MiniMax-M2.1-highspeed"];
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": vendor_ids.iter().map(|id| serde_json::json!({"id": id})).collect::<Vec<_>>()
        })))
        // 保存新连接拉一次，用户按「获取」再拉一次。
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let saved = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "minimax-order".to_owned(),
            name: "MiniMax".to_owned(),
            model: "MiniMax-M3.1-Flash".to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("minimax-cn".to_owned()),
            models: Some(Vec::new()),
            ..Default::default()
        }))
        .await
        .expect("save");
    let service::Response::ConnectionSave(saved) = saved else {
        panic!("expected ConnectionSave");
    };
    let response = available_models(&host, discover_request("minimax-order")).await;
    let find = |id: &str| {
        response
            .models
            .iter()
            .find(|row| row.model.id == id)
            .unwrap_or_else(|| panic!("响应里没有 {id}"))
    };
    let order: Vec<&str> = response
        .models
        .iter()
        .map(|row| row.model.id.as_str())
        .collect();
    assert_eq!(
        order,
        vec!["MiniMax-M3.1-Flash", "MiniMax-M2.1-highspeed"],
        "厂商顺序原样保留（M2 已下线被去掉）；目录独有项不进「获取」结果"
    );
    assert!(
        find("MiniMax-M3.1-Flash").model.price_input.is_some(),
        "目录标价照常合并"
    );
    assert!(
        find("MiniMax-M2.1-highspeed").model.price_input.is_none(),
        "目录没有的模型没有标价"
    );
    assert_eq!(
        service::models::primary_model(dir.path(), &saved.connection),
        "MiniMax-M3.1-Flash",
        "跟着厂商走时默认模型是厂商列表的第一个"
    );
}

/// 「获取」只列厂商这次给的成员（目录只补同名行资料）；「看一眼」仍合并目录独有项。
/// 目录用真实 models.dev 截取，厂商列表固定：厂商独有的保留，目录独有的不进口，
/// 同名模型的窗口/价格从目录补，顺序照厂商。
#[tokio::test]
async fn 获取只列厂商这次给的模型查询仍合并目录() {
    let sample = model::catalog::deserialize_snapshot(include_str!(
        "../../../model/tests/test_data/models.dev-20261204.json"
    ));
    model::catalog::set_global(std::sync::Arc::new(sample));
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [
                {"id": "MiniMax-M4", "display_name": "MiniMax M4"},
                {"id": "vendor-only", "display_name": "Vendor Only"},
                {"id": "MiniMax-M3.1-Flash", "display_name": "MiniMax M3.1 Flash"}
            ]
        })))
        // 保存新连接拉一次；按「获取」拉一次；看一眼再拉一次。
        .expect(3)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "scope".to_owned(),
        name: "Scope".to_owned(),
        model: "MiniMax-M4".to_owned(),
        endpoint: server.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("minimax-cn".to_owned()),
        models: Some(Vec::new()),
        ..Default::default()
    }))
    .await
    .expect("save");

    let fetched = available_models(&host, discover_request("scope")).await;
    assert!(fetched.live, "厂商列表成功");
    let fetched_ids: Vec<&str> = fetched
        .models
        .iter()
        .map(|row| row.model.id.as_str())
        .collect();
    assert_eq!(
        fetched_ids,
        vec!["MiniMax-M4", "vendor-only", "MiniMax-M3.1-Flash"],
        "只列厂商这次给的成员，顺序照厂商；目录独有项不进口"
    );
    let m4 = fetched
        .models
        .iter()
        .find(|row| row.model.id == "MiniMax-M4")
        .expect("M4");
    assert_eq!(
        m4.model.context_window,
        Some(1_000_000),
        "同名行的目录窗口照常补"
    );
    assert_eq!(m4.model.price_input, Some(0.7491), "同名行的目录价格照常补");
    let vendor_only = fetched
        .models
        .iter()
        .find(|row| row.model.id == "vendor-only")
        .expect("目录没有的厂商模型");
    assert!(
        vendor_only.model.price_input.is_none(),
        "目录没有的模型不编价"
    );

    let peeked = available_models(&host, query_request("scope")).await;
    assert!(peeked.live, "看一眼也拿到厂商列表");
    let peeked_ids: Vec<&str> = peeked
        .models
        .iter()
        .map(|row| row.model.id.as_str())
        .collect();
    assert_eq!(
        peeked_ids,
        vec![
            "MiniMax-M4",
            "vendor-only",
            "MiniMax-M3.1-Flash",
            "MiniMax-M3"
        ],
        "query 仍合并目录独有项，且厂商成员顺序不变"
    );
}

/// 拉不到厂商列表时仍用目录兜底（「获取」也一样），不把目录当成厂商成员。
#[tokio::test]
async fn 获取失败仍用目录兜底() {
    let sample = model::catalog::deserialize_snapshot(include_str!(
        "../../../model/tests/test_data/models.dev-20261204.json"
    ));
    model::catalog::set_global(std::sync::Arc::new(sample));
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(SequenceResponder::new(vec![
            // 保存新连接时拉一次，连接存下这份厂商列表。
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "MiniMax-M3.1-Flash"}]
            })),
            // 用户按「获取」时厂商出错：退回目录。
            ResponseTemplate::new(500),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "fallback".to_owned(),
        name: "Fallback".to_owned(),
        model: "MiniMax-M3.1-Flash".to_owned(),
        endpoint: server.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("minimax-cn".to_owned()),
        models: Some(Vec::new()),
        ..Default::default()
    }))
    .await
    .expect("save");

    let fetched = available_models(&host, discover_request("fallback")).await;
    assert!(!fetched.live, "厂商回 500：live=false");
    let ids: Vec<&str> = fetched
        .models
        .iter()
        .map(|row| row.model.id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["MiniMax-M4", "MiniMax-M3.1-Flash", "MiniMax-M3"],
        "拉不到厂商列表仍用目录兜底（失败照旧），不是只列上次的厂商列表"
    );
    assert!(fresh_ids(&fetched).is_empty(), "失败兜底不标新");
}

#[tokio::test]
async fn 第一次获取内置和自定义都一条都不标新() {
    model::catalog::set_global(model::catalog::snapshot());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [
                {"id": "deepseek-flash", "display_name": "Flash"},
                {"id": "vendor-builtin", "display_name": "Builtin"}
            ]
        })))
        // 两个连接各：保存拉一次 + 用户获取拉一次。
        .expect(4)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    for (id, preset) in [("builtin-fresh", Some("deepseek")), ("custom-fresh", None)] {
        let saved = host
            .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
                id: id.to_owned(),
                name: id.to_owned(),
                model: "deepseek-flash".to_owned(),
                endpoint: server.uri(),
                api_key: TEST_KEY.to_owned(),
                preset: preset.map(str::to_owned),
                ..Default::default()
            }))
            .await;
        assert!(saved.is_ok(), "{id} save: {saved:?}");
        let response = available_models(&host, discover_request(id)).await;
        assert!(response.live, "{id} 厂商列表成功");
        assert!(
            fresh_ids(&response).is_empty(),
            "{id} 保存时和这次获取的列表一样，一条都不标新"
        );
        assert_eq!(
            stored_live(dir.path(), id).0,
            vec!["deepseek-flash", "vendor-builtin"],
            "{id} 存的是厂商这次给的列表"
        );
    }
}

#[tokio::test]
async fn 显式空模型列表跟着厂商走且主模型取可选第一个() {
    model::catalog::set_global(model::catalog::snapshot());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(SequenceResponder::new(vec![
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "zeta"}, {"id": "alpha"}]
            })),
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "omega"}, {"id": "alpha"}]
            })),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let saved = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "follow".to_owned(),
            name: "Follow".to_owned(),
            model: "ignored".to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("deepseek".to_owned()),
            models: Some(Vec::new()),
            ..Default::default()
        }))
        .await
        .expect("save");
    let service::Response::ConnectionSave(saved) = saved else {
        panic!("expected ConnectionSave");
    };
    assert_eq!(
        saved.connection.models,
        Some(Vec::new()),
        "显式空表原样保存"
    );
    // 保存时已经拉过列表：主模型就是列表第一个。
    assert_eq!(
        service::models::primary_model(dir.path(), &connection_of(&host, "follow").await),
        "zeta",
        "跟着厂商走时默认模型是保存时拉到的第一个"
    );
    assert_eq!(
        listed_ids(&host, "follow").await,
        vec!["zeta", "alpha"],
        "listed 是保存时存下的厂商列表"
    );

    // 厂商列表变了再获取：可选的跟着变，主模型是新列表的第一个。
    available_models(&host, discover_request("follow")).await;
    assert_eq!(listed_ids(&host, "follow").await, vec!["omega", "alpha"]);
    assert_eq!(
        service::models::primary_model(dir.path(), &connection_of(&host, "follow").await),
        "omega",
        "主模型跟着新的可选列表第一个变"
    );
}

#[tokio::test]
async fn 只读查询不落盘也不推进新基准() {
    model::catalog::set_global(model::catalog::snapshot());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(SequenceResponder::new(vec![
            // 保存新连接：存下列表，也是「新」的基准。
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "deepseek-flash"}, {"id": "vendor-new-1"}]
            })),
            // 打开选择器/设置页看一眼：列表没变。
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "deepseek-flash"}, {"id": "vendor-new-1"}]
            })),
            // 用户按「获取」：厂商多了一个。
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "deepseek-flash"}, {"id": "vendor-new-1"}, {"id": "vendor-new-2"}]
            })),
            // 再只看一眼：还是那份多了的列表。
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "deepseek-flash"}, {"id": "vendor-new-1"}, {"id": "vendor-new-2"}]
            })),
        ]))
        .expect(4)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "peek".to_owned(),
        name: "Peek".to_owned(),
        model: "deepseek-flash".to_owned(),
        endpoint: server.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("deepseek".to_owned()),
        models: Some(Vec::new()),
        ..Default::default()
    }))
    .await
    .expect("save");
    let (save_ids, saved_fetched_at) = stored_live(dir.path(), "peek");
    assert_eq!(save_ids, vec!["deepseek-flash", "vendor-new-1"]);

    // 打开选择器/设置页会问一次厂商（补价格、窗口、档）：这一次不能落盘，也不挪基准。
    let peeked = available_models(&host, query_request("peek")).await;
    assert!(peeked.live, "厂商列表拿到了");
    assert!(
        fresh_ids(&peeked).is_empty(),
        "列表和保存时一样，一条都不标新"
    );
    let (ids, peeked_fetched_at) = stored_live(dir.path(), "peek");
    assert_eq!(ids, save_ids, "只读查询不改文件");
    assert_eq!(peeked_fetched_at, saved_fetched_at, "只读查询不刷新时间");

    // 用户按「获取可用模型」：这一次才换下厂商列表。
    available_models(&host, discover_request("peek")).await;
    let (ids, fetched_at) = stored_live(dir.path(), "peek");
    assert_eq!(ids, vec!["deepseek-flash", "vendor-new-1", "vendor-new-2"]);

    // 再只看一眼：不落盘，也不推进「新」的基准。
    let peeked = available_models(&host, query_request("peek")).await;
    assert!(
        fresh_ids(&peeked).is_empty(),
        "这次查询和存下的列表一样，一条都不标新"
    );
    let (ids, peeked_fetched_at) = stored_live(dir.path(), "peek");
    assert_eq!(
        ids,
        vec!["deepseek-flash", "vendor-new-1", "vendor-new-2"],
        "只读查询不改文件"
    );
    assert_eq!(peeked_fetched_at, fetched_at, "只读查询不刷新时间");
}

#[tokio::test]
async fn 换端点后旧厂商列表作废获取后新表生效() {
    model::catalog::set_global(model::catalog::snapshot());
    let old_vendor = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"id": "old-vendor-model"}]
        })))
        .expect(1)
        .mount(&old_vendor)
        .await;
    let new_vendor = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"id": "new-vendor-model"}]
        })))
        .expect(1)
        .mount(&new_vendor)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "moved".to_owned(),
        name: "Moved".to_owned(),
        model: "deepseek-flash".to_owned(),
        endpoint: old_vendor.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("deepseek".to_owned()),
        models: Some(Vec::new()),
        ..Default::default()
    }))
    .await
    .expect("save");

    // 保存时拉到的旧地址厂商列表存下了：跟厂商走时主模型是它的第一个。
    assert_eq!(stored_live(dir.path(), "moved").0, vec!["old-vendor-model"]);
    assert_eq!(
        service::models::primary_model(dir.path(), &connection_of(&host, "moved").await),
        "old-vendor-model"
    );

    // 换 API 地址：旧地址存下的列表立刻作废，小标签和主模型回到内置目录。
    host.dispatch(Call::ConnectionUpdate(ConnectionUpdateRequest {
        id: "moved".to_owned(),
        endpoint: new_vendor.uri(),
        model: "deepseek-flash".to_owned(),
        ..Default::default()
    }))
    .await
    .expect("update");
    assert!(
        !model::catalog::live_path(dir.path(), "moved").exists(),
        "换地址要清掉旧厂商列表"
    );
    assert!(
        listed_ids(&host, "moved").await.is_empty(),
        "设置页不再显示旧表"
    );
    assert_eq!(
        service::models::primary_model(dir.path(), &connection_of(&host, "moved").await),
        "deepseek-flash",
        "回到内置目录的第一个"
    );

    // 在新地址按获取：新表生效，旧表不再出现。
    let fetched = available_models(&host, discover_request("moved")).await;
    assert!(
        fresh_ids(&fetched).is_empty(),
        "换到新地址后第一次获取没有基准，一条都不标新"
    );
    assert_eq!(stored_live(dir.path(), "moved").0, vec!["new-vendor-model"]);
    assert_eq!(listed_ids(&host, "moved").await, vec!["new-vendor-model"]);
    assert_eq!(
        service::models::primary_model(dir.path(), &connection_of(&host, "moved").await),
        "new-vendor-model"
    );
}

/// 页面在编辑器里重填密钥、换 API 地址：保存走 connection-save。旧地址存下的厂商列表
/// 不能留着；这次保存带着 key，新地址的列表当场拉到，小标签和主模型跟着换。
#[tokio::test]
async fn 重填密钥保存换地址后旧厂商列表作废获取后新表生效() {
    model::catalog::set_global(model::catalog::snapshot());
    let old_vendor = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(SequenceResponder::new(vec![
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "old-vendor-model"}]
            })),
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "old-vendor-model"}]
            })),
        ]))
        .expect(2)
        .mount(&old_vendor)
        .await;
    let new_vendor = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"id": "new-vendor-model"}]
        })))
        // 换地址的保存拉一次，用户按「获取」再拉一次。
        .expect(2)
        .mount(&new_vendor)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let save = |endpoint: &str| ConnectionSaveRequest {
        id: "edited".to_owned(),
        name: "Edited".to_owned(),
        model: "deepseek-flash".to_owned(),
        endpoint: endpoint.to_owned(),
        api_key: TEST_KEY.to_owned(),
        models: Some(Vec::new()),
        ..Default::default()
    };

    host.dispatch(Call::ConnectionSave(save(&old_vendor.uri())))
        .await
        .expect("save");
    assert_eq!(
        stored_live(dir.path(), "edited").0,
        vec!["old-vendor-model"]
    );

    // 只重填密钥、地址没换：存下的列表还在，不该顺手清掉。
    host.dispatch(Call::ConnectionSave(save(&old_vendor.uri())))
        .await
        .expect("re-save");
    assert_eq!(
        listed_ids(&host, "edited").await,
        vec!["old-vendor-model"],
        "地址和预设都没变，旧列表要留着"
    );

    // 换地址：旧表当场作废，这次保存带的 key 从新地址拉到新表。
    host.dispatch(Call::ConnectionSave(save(&new_vendor.uri())))
        .await
        .expect("save moved");
    assert_eq!(
        stored_live(dir.path(), "edited").0,
        vec!["new-vendor-model"],
        "旧表不能留着，换上新地址的列表"
    );
    assert_eq!(
        listed_ids(&host, "edited").await,
        vec!["new-vendor-model"],
        "设置页显示新表"
    );
    assert_eq!(
        service::models::primary_model(dir.path(), &connection_of(&host, "edited").await),
        "new-vendor-model",
        "主模型跟着新表"
    );

    // 在新地址按获取：列表没变，旧表不再出现。
    let fetched = available_models(&host, discover_request("edited")).await;
    assert!(fetched.live, "新地址获取成功");
    assert!(
        fresh_ids(&fetched).is_empty(),
        "列表和保存时一样，一条都不标新"
    );
    assert_eq!(
        stored_live(dir.path(), "edited").0,
        vec!["new-vendor-model"]
    );
    assert_eq!(listed_ids(&host, "edited").await, vec!["new-vendor-model"]);
    assert_eq!(
        service::models::primary_model(dir.path(), &connection_of(&host, "edited").await),
        "new-vendor-model"
    );
}

/// 同一个地址只换预设，也算换了厂商身份：旧表作废，这次保存直接拉到新预设的列表。
#[tokio::test]
async fn 保存换预设后旧厂商列表作废() {
    let vendor = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(SequenceResponder::new(vec![
            // 先用 deepseek 预设保存：拉到旧厂商列表。
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "old-vendor-model"}]
            })),
            // 同一个地址只换预设：旧表作废，这次保存直接拉到新预设的列表。
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "preset-vendor-model"}]
            })),
            // 用户按「获取」：列表没变。
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "preset-vendor-model"}]
            })),
        ]))
        .expect(3)
        .mount(&vendor)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let save = |preset: &str| ConnectionSaveRequest {
        id: "preset-moved".to_owned(),
        name: "Preset moved".to_owned(),
        model: "deepseek-flash".to_owned(),
        endpoint: vendor.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some(preset.to_owned()),
        models: Some(Vec::new()),
        ..Default::default()
    };

    host.dispatch(Call::ConnectionSave(save("deepseek")))
        .await
        .expect("save");
    assert_eq!(
        service::models::primary_model(dir.path(), &connection_of(&host, "preset-moved").await),
        "old-vendor-model"
    );

    host.dispatch(Call::ConnectionSave(save("minimax")))
        .await
        .expect("save preset");
    assert_eq!(
        stored_live(dir.path(), "preset-moved").0,
        vec!["preset-vendor-model"],
        "换预设要丢掉旧列表，换成新拉到的那份"
    );
    assert_eq!(
        listed_ids(&host, "preset-moved").await,
        vec!["preset-vendor-model"],
        "设置页只显示新表"
    );
    assert_eq!(
        service::models::primary_model(dir.path(), &connection_of(&host, "preset-moved").await),
        "preset-vendor-model",
        "主模型跟着新表"
    );

    let fetched = available_models(&host, discover_request("preset-moved")).await;
    assert!(fresh_ids(&fetched).is_empty(), "列表没变，一条都不标新");
    assert_eq!(
        listed_ids(&host, "preset-moved").await,
        vec!["preset-vendor-model"]
    );
}

/// 删连接时把存下的厂商列表一起删；同一个 id 再加回来，不能复活旧表。
#[tokio::test]
async fn 删除连接清掉旧厂商列表且同id重加不复活() {
    model::catalog::set_global(model::catalog::snapshot());
    let vendor = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(SequenceResponder::new(vec![
            // 第一次保存拉到的旧列表。
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "old-vendor-model"}]
            })),
            // 同一个 id 重新加回来：这次保存自己的列表，不是旧表复活。
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "new-vendor-model"}]
            })),
        ]))
        .expect(2)
        .mount(&vendor)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let save = || ConnectionSaveRequest {
        id: "gone".to_owned(),
        name: "Gone".to_owned(),
        model: "deepseek-flash".to_owned(),
        endpoint: vendor.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("deepseek".to_owned()),
        models: Some(Vec::new()),
        ..Default::default()
    };
    host.dispatch(Call::ConnectionSave(save()))
        .await
        .expect("save");
    assert_eq!(stored_live(dir.path(), "gone").0, vec!["old-vendor-model"]);

    let deleted = host
        .dispatch(Call::ConnectionDelete(ConnectionDeleteRequest {
            id: "gone".to_owned(),
        }))
        .await
        .expect("delete");
    let service::Response::ConnectionDelete(deleted) = deleted else {
        panic!("expected ConnectionDelete");
    };
    assert!(deleted.deleted);
    assert!(
        !model::catalog::live_path(dir.path(), "gone").exists(),
        "删连接要一起删掉旧厂商列表"
    );

    // 同一个 id 再加回来：拿到的是这次保存拉到的列表，旧表不能复活。
    host.dispatch(Call::ConnectionSave(save()))
        .await
        .expect("re-add");
    assert_eq!(
        stored_live(dir.path(), "gone").0,
        vec!["new-vendor-model"],
        "旧表不复活，换成这次拉到的列表"
    );
    assert_eq!(listed_ids(&host, "gone").await, vec!["new-vendor-model"]);
    assert_eq!(
        service::models::primary_model(dir.path(), &connection_of(&host, "gone").await),
        "new-vendor-model"
    );
}

/// 旧页面发 available-models 不带 mode：按「获取」读，行为跟以前一样。
#[test]
fn 旧页面不传mode时按获取处理() {
    let call: Call = serde_json::from_value(serde_json::json!({
        "method": "available-models",
        "id": "deepseek",
    }))
    .expect("旧页面的 available-models 要读得出来");
    let Call::AvailableModels(request) = call else {
        panic!("expected AvailableModels");
    };
    assert_eq!(request.mode, service::AvailableModelsMode::Fetch);
}

#[tokio::test]
async fn 获取可用模型时_anthropic_端点请求_chat_base_的列表() {
    // 审计 fix-now 1：endpoint 是 …/anthropic 时，列表必须请求 Chat base 的
    // /v1/models（不是 …/anthropic/v1/models）；用带 /anthropic 的 endpoint 断言路径。
    model::catalog::set_global(model::catalog::snapshot());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"id": "deepseek-flash", "display_name": "Chat base 列表"}]
        })))
        // 保存新连接拉一次，用户按「获取」再拉一次。
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let saved = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "list-chat-base".to_owned(),
            name: "Anthropic base".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: format!("{}/anthropic", server.uri()),
            api_key: TEST_KEY.to_owned(),
            preset: Some("deepseek".to_owned()),
            ..Default::default()
        }))
        .await;
    assert!(saved.is_ok(), "save: {saved:?}");
    let response = host
        .dispatch(Call::AvailableModels(discover_request("list-chat-base")))
        .await
        .expect("available models");
    let service::Response::AvailableModels(response) = response else {
        panic!("expected AvailableModels");
    };
    assert!(
        response.live,
        "带 /anthropic 的端点要请求 Chat base 的 /v1/models"
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2, "保存一次 + 获取一次列表请求");
    for request in &requests {
        assert_eq!(
            request.url.path(),
            "/v1/models",
            "列表路径是 Chat base：{}",
            request.url
        );
    }
}

/// 根会话 id（读状态文件；测试断言 session/model 事件用）。
fn root_session_id(dir: &std::path::Path) -> session::SessionId {
    let text = std::fs::read_to_string(dir.join(service::ROOT_STATE_FILE)).expect("root state");
    let value: serde_json::Value = serde_json::from_str(&text).expect("json");
    session::SessionId::parse(value["sessionId"].as_str().expect("sessionId")).expect("id")
}

#[tokio::test]
async fn 换模型在会话末尾追加当前模型和强度且旧前缀不变() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let id = root_session_id(dir.path());
    let before = session::SessionStore::open_read_only(dir.path(), &id)
        .expect("snapshot")
        .events()
        .to_vec();
    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: Some("deepseek".to_owned()),
        model: Some("deepseek-pro".to_owned()),
        effort_wanted: Some("low".to_owned()),
    }))
    .await
    .expect("session-model-select");
    let after = session::SessionStore::open_read_only(dir.path(), &id)
        .expect("snapshot")
        .events()
        .to_vec();
    assert!(after.len() > before.len(), "换选择要在会话末尾追加");
    assert_eq!(&after[..before.len()], before.as_slice(), "旧消息前缀不动");
    let last = after.last().expect("最后一条");
    // 走真实发送路径后，日志里是 InboxSpliced（投递由 agent 按真实轮次记账），
    // 不再是手填 turn=1 的 UserMessage。消息带本次请求的 rpcId，投递方式是 inject（不唤醒）。
    let session::EventKind::InboxSpliced { inserted, .. } = &last.kind else {
        panic!("末条应是发送路径的 inbox 事件，实际 {:?}", last.kind);
    };
    let message = inserted.first().expect("一条消息");
    let text = message
        .content
        .iter()
        .filter_map(model::ContentBlock::as_text)
        .collect::<String>();
    assert!(text.contains("deepseek-pro"), "带当前模型：{text}");
    assert!(
        text.contains("low") || text.contains("低"),
        "带实际档：{text}"
    );
    let model::MessageSource::User { rpc_id } = &message.source else {
        panic!("发送路径的消息来源是 user，实际 {:?}", message.source);
    };
    assert!(
        rpc_id
            .as_deref()
            .is_some_and(|id| id.starts_with("model-selection:")),
        "rpcId 是模型选择的请求 id：{rpc_id:?}"
    );
    assert!(
        matches!(&message.origin, model::MessageOrigin::Program { delivery } if delivery == "inject"),
        "投递方式是 inject，不触发回复：{:?}",
        message.origin
    );
}

#[tokio::test]
async fn 选模型写会话日志事件并保存上次选择() {
    // 故事 2/8：选择是 durable 事实（session/model 事件 + settings 上次选择）。
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let response = host
        .dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
            connection: Some("deepseek".to_owned()),
            model: Some("deepseek-pro".to_owned()),
            effort_wanted: Some("low".to_owned()),
        }))
        .await
        .expect("session-model-select");
    let service::Response::SessionModelSelect(response) = response else {
        panic!("expected SessionModelSelect");
    };
    assert_eq!(response.connection, "deepseek");
    assert_eq!(response.model, "deepseek-pro");
    assert_eq!(response.effort_wanted, "low");
    // durable：会话日志里有 session/model 事件（重开会话从日志恢复）。
    let id = root_session_id(dir.path());
    let snapshot = session::SessionStore::open_read_only(dir.path(), &id).expect("snapshot");
    let selection = session::last_model_selection(snapshot.events()).expect("session/model 事件");
    assert_eq!(
        selection,
        session::ModelSelection {
            connection: "deepseek".to_owned(),
            model: "deepseek-pro".to_owned(),
            effort_wanted: "low".to_owned(),
        }
    );
    // settings.json：新会话默认用上一次选的。
    let settings = service::settings::load(dir.path());
    assert_eq!(settings.last_selection, Some(selection));
    // 内存里的当前选择与它一致（status 从内存选择算）。
    let status = host
        .dispatch(Call::Status(service::StatusRequest {}))
        .await
        .expect("status");
    let service::Response::Status(status) = status else {
        panic!("expected Status");
    };
    let stats = status.stats.expect("stats");
    assert_eq!(stats.connection, "deepseek");
    assert_eq!(stats.model, "deepseek-pro", "内存选择跟 lastSelection 一致");
    assert_eq!(stats.effort_wanted, "low");
}

#[tokio::test]
async fn 重开会话从日志恢复模型选择() {
    // 故事 2：重开会话还是它（工厂收到日志里的选择）。
    fn recording_factory(
        seen: std::sync::Arc<std::sync::Mutex<Option<session::ModelSelection>>>,
        data_dir: std::path::PathBuf,
    ) -> service::ModelFactory {
        std::sync::Arc::new(move |selection: Option<&session::ModelSelection>| {
            *seen.lock().expect("seen") = selection.cloned();
            Ok((
                "deepseek".to_owned(),
                DeepSeekConfig::default(),
                Some(crate::common::test_credential(&data_dir)),
            ))
        })
    }
    let dir = tempdir().unwrap();
    let first_seen = std::sync::Arc::new(std::sync::Mutex::new(None));
    let mut first_options = crate::common::options(dir.path());
    first_options.model_factory = Some(recording_factory(
        std::sync::Arc::clone(&first_seen),
        dir.path().to_path_buf(),
    ));
    let host = RootHost::open(first_options, DEFAULT_CONTEXT_WINDOW).await;
    assert_eq!(
        *first_seen.lock().expect("seen"),
        None,
        "新会话没有会话选择"
    );
    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: Some("deepseek".to_owned()),
        model: Some("deepseek-pro".to_owned()),
        effort_wanted: Some("low".to_owned()),
    }))
    .await
    .expect("select");
    drop(host);
    // 重开：工厂收到日志里的选择。
    let second_seen = std::sync::Arc::new(std::sync::Mutex::new(None));
    let mut second_options = crate::common::options(dir.path());
    second_options.model_factory = Some(recording_factory(
        std::sync::Arc::clone(&second_seen),
        dir.path().to_path_buf(),
    ));
    let _host = RootHost::open(second_options, DEFAULT_CONTEXT_WINDOW).await;
    assert_eq!(
        *second_seen.lock().expect("seen"),
        Some(session::ModelSelection {
            connection: "deepseek".to_owned(),
            model: "deepseek-pro".to_owned(),
            effort_wanted: "low".to_owned(),
        }),
        "重开会话从日志恢复选择"
    );
}

/// 审计：空闲时跨连接切换重建根 agent——factory 收到新选择、下一轮走新连接、
/// settings 的上次选择同步。（运行中跨连接的 known：不打断本轮，见 handback。）
#[tokio::test]
async fn 空闲时跨连接切换重建根agent并走新连接() {
    let server_a = MockServer::start().await;
    let server_b = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(USAGE_SSE),
        )
        .expect(1)
        .mount(&server_a)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"),
        )
        .expect(1)
        .mount(&server_b)
        .await;
    let dir = tempdir().unwrap();
    let identity = dir.path().join("identity.txt");
    let keyring = credentials::Keyring::open(dir.path(), Some(&identity)).unwrap();
    keyring
        .save_connection(credentials::NewConnection {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: server_a.uri(),
            api_key: TEST_KEY.to_owned(),
            ..Default::default()
        })
        .expect("save A");
    keyring
        .save_connection(credentials::NewConnection {
            id: "minimax-cn".to_owned(),
            name: "MiniMax".to_owned(),
            model: "MiniMax-M3.1-Flash".to_owned(),
            endpoint: server_b.uri(),
            api_key: TEST_KEY.to_owned(),
            ..Default::default()
        })
        .expect("save B");
    let seen = std::sync::Arc::new(std::sync::Mutex::new(
        Vec::<Option<session::ModelSelection>>::new(),
    ));
    let seen_for_factory = std::sync::Arc::clone(&seen);
    let test_data = dir.path().to_path_buf();
    let uri_a = server_a.uri();
    let uri_b = server_b.uri();
    let factory: service::ModelFactory =
        std::sync::Arc::new(move |selection: Option<&session::ModelSelection>| {
            seen_for_factory
                .lock()
                .expect("seen")
                .push(selection.cloned());
            let connection = selection
                .map(|selection| selection.connection.clone())
                .unwrap_or_else(|| "deepseek".to_owned());
            let (endpoint, model, context_window) = if connection == "minimax-cn" {
                (uri_b.clone(), "MiniMax-M3.1-Flash", 222_000)
            } else {
                (uri_a.clone(), "deepseek-flash", 111_000)
            };
            Ok((
                connection,
                DeepSeekConfig {
                    provider: "deepseek".to_owned(),
                    base_url: endpoint,
                    model: model.to_owned(),
                    context_window,
                    ..DeepSeekConfig::default()
                },
                Some(crate::common::test_credential(&test_data)),
            ))
        });
    let mut options = crate::common::options(dir.path());
    options.model_factory = Some(factory);
    let hook_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hook_calls_for_hook = std::sync::Arc::clone(&hook_calls);
    options.keyring_changed = Some(std::sync::Arc::new(
        move |_keyring: &credentials::Keyring| {
            hook_calls_for_hook.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        },
    ));
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    assert_eq!(
        *seen.lock().expect("seen"),
        vec![None],
        "新会话 factory 收到 None"
    );
    assert_eq!(
        hook_calls.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "打开根会话不改 Keyring，不触发脱敏钩子"
    );
    // 先跑一轮：走连接 A（初始选择）。
    host.dispatch(Call::Send(service::SendRequest {
        request_id: "r1".to_owned(),
        content: "hi".to_owned(),
        delivery: service::DeliveryMode::FollowUp,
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
    .expect("send A");
    wait_for_requests(&server_a, 1).await;
    wait_host_idle(&host).await;
    wait_context_used(&host, 9).await;
    assert_eq!(
        stats_of(&host).await.context_window,
        111_000,
        "初始连接 A 的窗口"
    );
    assert_eq!(
        server_a.received_requests().await.unwrap().len(),
        1,
        "初始走连接 A"
    );
    // 空闲时换到连接 B：重建根 agent，factory 收到新选择。
    let selected = host
        .dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
            connection: Some("minimax-cn".to_owned()),
            model: Some("MiniMax-M3.1-Flash".to_owned()),
            effort_wanted: Some("low".to_owned()),
        }))
        .await
        .expect("select B");
    let service::Response::SessionModelSelect(selected) = selected else {
        panic!("expected SessionModelSelect");
    };
    assert_eq!(selected.connection, "minimax-cn");
    let selections = seen.lock().expect("seen").clone();
    assert_eq!(selections.len(), 2, "重建时 factory 被调用：{selections:?}");
    assert_eq!(
        selections[1]
            .as_ref()
            .map(|selection| selection.connection.as_str()),
        Some("minimax-cn"),
        "factory 收到新选择"
    );
    // 热切换只换窗口：已用上下文还是同一会话日志里的事实；Keyring 没动过，不能多触发钩子。
    let stats = stats_of(&host).await;
    assert_eq!(stats.context_window, 222_000, "热切换后窗口跟新模型");
    assert_eq!(stats.context_used, 9, "热切换保留已用上下文，不归零");
    assert_eq!(
        hook_calls.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "Keyring 没变，热切换不触发脱敏钩子"
    );
    // 下一轮走连接 B。
    host.dispatch(Call::Send(service::SendRequest {
        request_id: "r2".to_owned(),
        content: "hi again".to_owned(),
        delivery: service::DeliveryMode::FollowUp,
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
    .expect("send B");
    wait_for_requests(&server_b, 1).await;
    wait_host_idle(&host).await;
    assert_eq!(
        server_a.received_requests().await.unwrap().len(),
        1,
        "连接 A 不再收到请求"
    );
    assert_eq!(
        server_b.received_requests().await.unwrap().len(),
        1,
        "下一轮走新连接 B"
    );
    assert_eq!(
        service::settings::load(dir.path())
            .last_selection
            .map(|selection| selection.connection),
        Some("minimax-cn".to_owned()),
        "settings 的上次选择同步"
    );
}

/// 补审 F1：第 N 轮后换选择，备注走发送路径投递时 turn 取真实轮次（不是 1），
/// trace 父 span 是当轮。这里构造两轮后再换选择，第三轮把备注投递出去。
#[tokio::test]
async fn 换模型备注投递用真实轮次且trace父是当轮() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(USAGE_SSE),
        )
        .expect(3)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let identity = dir.path().join("identity.txt");
    let keyring = credentials::Keyring::open(dir.path(), Some(&identity)).unwrap();
    keyring
        .save_connection(credentials::NewConnection {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "model-a".to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("deepseek".to_owned()),
            models: Some(vec![
                model_row("model-a", 1_000_000),
                model_row("model-b", 204_800),
            ]),
            ..credentials::NewConnection::default()
        })
        .expect("save connection");
    let data = dir.path().to_path_buf();
    let uri = server.uri();
    let factory: service::ModelFactory =
        std::sync::Arc::new(move |selection: Option<&session::ModelSelection>| {
            Ok((
                "deepseek".to_owned(),
                DeepSeekConfig {
                    base_url: uri.clone(),
                    model: selection
                        .map(|selection| selection.model.clone())
                        .unwrap_or_else(|| "model-a".to_owned()),
                    context_window: DEFAULT_CONTEXT_WINDOW,
                    ..DeepSeekConfig::default()
                },
                Some(crate::common::test_credential(&data)),
            ))
        });
    let mut options = crate::common::options(dir.path());
    options.model.base_url = server.uri();
    options.credentials = None;
    options.identity = Some(identity);
    options.model_factory = Some(factory);
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    let root_id = host.info().session_id.expect("根会话 id");

    for (index, text) in ["第一轮", "第二轮"].iter().enumerate() {
        host.dispatch(Call::Send(service::SendRequest {
            request_id: format!("turn-{index}"),
            content: (*text).to_owned(),
            delivery: service::DeliveryMode::FollowUp,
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
        .expect("发送");
        wait_for_requests(&server, index + 1).await;
        wait_host_idle(&host).await;
    }

    // 第 2 轮后换选择：备注进 inbox，不唤醒。
    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: Some("deepseek".to_owned()),
        model: Some("model-b".to_owned()),
        effort_wanted: None,
    }))
    .await
    .expect("换模型");

    // 第三轮把备注投递出去，读它真实的 turn。
    host.dispatch(Call::Send(service::SendRequest {
        request_id: "turn-2".to_owned(),
        content: "第三轮".to_owned(),
        delivery: service::DeliveryMode::FollowUp,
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
    .expect("发送第三轮");
    wait_for_requests(&server, 3).await;
    wait_host_idle(&host).await;

    let events = crate::common::read_root_events(dir.path());
    let found = events
        .iter()
        .find_map(|event| {
            let session::EventKind::UserMessage { turn, message, .. } = &event.kind else {
                return None;
            };
            let model::MessageSource::User { rpc_id } = &message.source else {
                return None;
            };
            rpc_id
                .as_deref()
                .is_some_and(|id| id.starts_with("model-selection:"))
                .then_some((*turn, event))
        })
        .expect("换模型备注被投递成 user/message");
    let (turn, event) = found;
    assert!(turn > 1, "turn 取真实轮次，不是手填的 1：{turn}");
    assert_eq!(turn, 3, "两轮后换选择，第三轮投递：{turn}");
    // trace 落在当轮的 turn span（投递后它是该轮 user/message 的 trace 根，
    // 没有更高父；手填 turn=1 时这里会落到第 1 轮）。
    let fields = monitor::trace::trace_fields(&root_id, event);
    assert_eq!(
        fields.span_id,
        monitor::trace::span_id_for_turn(&root_id, turn),
        "trace span 是当轮 turn {turn}：{fields:?}"
    );
    assert_eq!(
        fields.trace_id,
        monitor::trace::trace_id_for_turn(&root_id, turn),
        "trace id 是当轮：{fields:?}"
    );
    assert!(
        fields.parent_span_id.is_none()
            || fields.parent_span_id.as_deref()
                == Some(monitor::trace::span_id_for_turn(&root_id, turn).as_str()),
        "父落在当轮（或当轮根没有更高父）：{fields:?}"
    );
}

/// 同一连接内换模型：窗口跟新模型走，下一轮请求用新模型（不先撞溢出再压缩）。
#[tokio::test]
async fn 同连接换模型窗口跟新模型() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(USAGE_SSE),
        )
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let identity = dir.path().join("identity.txt");
    let keyring = credentials::Keyring::open(dir.path(), Some(&identity)).unwrap();
    keyring
        .save_connection(credentials::NewConnection {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "model-a".to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("deepseek".to_owned()),
            models: Some(vec![
                model_row("model-a", 1_000_000),
                model_row("model-b", 204_800),
            ]),
            ..credentials::NewConnection::default()
        })
        .expect("save connection");
    let data = dir.path().to_path_buf();
    let uri = server.uri();
    let factory: service::ModelFactory =
        std::sync::Arc::new(move |selection: Option<&session::ModelSelection>| {
            Ok((
                "deepseek".to_owned(),
                DeepSeekConfig {
                    base_url: uri.clone(),
                    model: selection
                        .map(|selection| selection.model.clone())
                        .unwrap_or_else(|| "model-a".to_owned()),
                    context_window: DEFAULT_CONTEXT_WINDOW,
                    ..DeepSeekConfig::default()
                },
                Some(crate::common::test_credential(&data)),
            ))
        });
    let mut options = crate::common::options(dir.path());
    options.model.base_url = server.uri();
    options.credentials = None;
    options.identity = Some(identity);
    options.model_factory = Some(factory);
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    assert_eq!(
        stats_of(&host).await.context_window,
        1_000_000,
        "初始模型 model-a 的窗口"
    );

    host.dispatch(Call::Send(service::SendRequest {
        request_id: "window-r1".to_owned(),
        content: "第一轮".to_owned(),
        delivery: service::DeliveryMode::FollowUp,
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
    .expect("send 第一轮");
    wait_for_requests(&server, 1).await;
    wait_host_idle(&host).await;

    let selected = host
        .dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
            connection: Some("deepseek".to_owned()),
            model: Some("model-b".to_owned()),
            effort_wanted: None,
        }))
        .await
        .expect("换到 model-b");
    let service::Response::SessionModelSelect(selected) = selected else {
        panic!("expected SessionModelSelect");
    };
    assert_eq!(selected.model, "model-b");
    assert_eq!(
        stats_of(&host).await.context_window,
        204_800,
        "同一连接换模型后窗口跟着新模型"
    );

    host.dispatch(Call::Send(service::SendRequest {
        request_id: "window-r2".to_owned(),
        content: "第二轮".to_owned(),
        delivery: service::DeliveryMode::FollowUp,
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
    .expect("send 第二轮");
    wait_for_requests(&server, 2).await;
    wait_host_idle(&host).await;
    let requests = server.received_requests().await.unwrap();
    let body: serde_json::Value =
        serde_json::from_slice(&requests[1].body).expect("第二轮请求 JSON");
    assert_eq!(body["model"], "model-b", "下一轮请求用新模型");
}

/// 两个模型的连接（model-a 1M、model-b 204800）+ 模拟 CLI 的工厂：只填 model。
/// `window` 是 CLI 配置值（缺省 200k 表示「没显式指定」；传 5000 模拟显式
/// --context-window）。这组用例测启动/重开的初始窗口，每轮窗口另按模型设置解析。
fn two_model_options(
    dir: &std::path::Path,
    uri: String,
    window: u64,
) -> service::RootSessionOptions {
    let identity = dir.join("identity.txt");
    let keyring = credentials::Keyring::open(dir, Some(&identity)).unwrap();
    keyring
        .save_connection(credentials::NewConnection {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "model-a".to_owned(),
            endpoint: uri.clone(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("deepseek".to_owned()),
            models: Some(vec![
                model_row("model-a", 1_000_000),
                model_row("model-b", 204_800),
            ]),
            ..credentials::NewConnection::default()
        })
        .expect("save connection");
    let data = dir.to_path_buf();
    let endpoint = uri.clone();
    let factory: service::ModelFactory =
        std::sync::Arc::new(move |selection: Option<&session::ModelSelection>| {
            Ok((
                "deepseek".to_owned(),
                DeepSeekConfig {
                    base_url: endpoint.clone(),
                    model: selection
                        .map(|selection| selection.model.clone())
                        .unwrap_or_else(|| "model-a".to_owned()),
                    context_window: window,
                    ..DeepSeekConfig::default()
                },
                Some(crate::common::test_credential(&data)),
            ))
        });
    let mut options = crate::common::options(dir);
    options.model.base_url = uri;
    options.credentials = None;
    options.identity = Some(identity);
    options.model_factory = Some(factory);
    options
}

/// 重开根会话：窗口按会话日志里的选择从 Keyring 解析，不回到装配时的 CLI 缺省 200k。
#[tokio::test]
async fn 重开根会话窗口跟已选模型() {
    let server = MockServer::start().await;
    let dir = tempdir().unwrap();
    let options = two_model_options(dir.path(), server.uri(), DEFAULT_CONTEXT_WINDOW);
    let host = RootHost::open(options.clone(), DEFAULT_CONTEXT_WINDOW).await;
    assert_eq!(
        stats_of(&host).await.context_window,
        1_000_000,
        "初始模型 model-a 的窗口"
    );
    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: Some("deepseek".to_owned()),
        model: Some("model-b".to_owned()),
        effort_wanted: None,
    }))
    .await
    .expect("换到 model-b");
    assert_eq!(stats_of(&host).await.context_window, 204_800);
    drop(host);
    tokio::task::yield_now().await;
    let reopened = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    assert_eq!(
        stats_of(&reopened).await.context_window,
        204_800,
        "重开后窗口跟已选模型（不是装配时的 CLI 缺省 200k）"
    );
}

/// 显式 --context-window 是开发覆盖，只影响启动/重开的初始窗口：重开也不被 Keyring 的
/// 模型窗口盖掉。它不覆盖每轮；e2e 压每轮窗口走模型设置（connection-update）。
#[tokio::test]
async fn 显式窗口覆盖在重开后仍生效() {
    let server = MockServer::start().await;
    let dir = tempdir().unwrap();
    let options = two_model_options(dir.path(), server.uri(), 5_000);
    let host = RootHost::open(options.clone(), DEFAULT_CONTEXT_WINDOW).await;
    assert_eq!(stats_of(&host).await.context_window, 5_000);
    drop(host);
    tokio::task::yield_now().await;
    let reopened = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    assert_eq!(
        stats_of(&reopened).await.context_window,
        5_000,
        "启动/重开的显式覆盖优先于 Keyring 模型窗口"
    );
}

/// 重开根会话后长对话按已选模型的小窗口先压缩：不是先撞溢出再重试。
#[tokio::test]
async fn 重开后续轮按新窗口先压缩() {
    let server = MockServer::start().await;
    let sse = |body: String| {
        ResponseTemplate::new(200)
            .insert_header("content-type", "text/event-stream")
            .set_body_string(body)
    };
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![
            sse(USAGE_SSE.to_owned()),
            // 压缩前记一笔：Kind 根会话在真实压缩前多要一次日记。
            sse(crate::common::text_sse("日记：先给结论")),
            sse(crate::common::text_sse("压缩摘要")),
            sse(USAGE_SSE.to_owned()),
        ]))
        .expect(4)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let mut options = two_model_options(dir.path(), server.uri(), DEFAULT_CONTEXT_WINDOW);
    // 0.16 阈值、0.05 保留：model-a（1M）下 16 万 token 才压，model-b（204800）下 3.2 万就压。
    options.config.compaction_threshold_ratio = 0.16;
    options.config.compaction_retain_ratio = 0.05;
    let host = RootHost::open(options.clone(), DEFAULT_CONTEXT_WINDOW).await;
    // 约 5 万 token 的历史：按 1M 窗口不压，换到 model-b 就过阈值。
    host.dispatch(Call::Send(service::SendRequest {
        request_id: "reopen-big".to_owned(),
        content: format!("EARLY-BIG {}", "x".repeat(200_000)),
        delivery: service::DeliveryMode::FollowUp,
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
    .expect("send 长历史");
    wait_for_requests(&server, 1).await;
    wait_host_idle(&host).await;
    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: Some("deepseek".to_owned()),
        model: Some("model-b".to_owned()),
        effort_wanted: None,
    }))
    .await
    .expect("换到 model-b");
    drop(host);
    tokio::task::yield_now().await;
    let reopened = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    assert_eq!(
        stats_of(&reopened).await.context_window,
        204_800,
        "重开后窗口跟 model-b"
    );
    reopened
        .dispatch(Call::Send(service::SendRequest {
            request_id: "reopen-after".to_owned(),
            content: "AFTER-SWITCH".to_owned(),
            delivery: service::DeliveryMode::FollowUp,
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
        .expect("send 重开后那一轮");
    // 一轮结束就说明这一轮的请求（含压缩摘要）都已经发完，不用再等计数。
    wait_host_idle(&reopened).await;
    let requests = server.received_requests().await.unwrap();
    let bodies: Vec<String> = requests
        .iter()
        .map(|request| String::from_utf8_lossy(&request.body).into_owned())
        .collect();
    assert_eq!(
        bodies.len(),
        4,
        "第一轮 + 压缩前日记 + 摘要 + 压缩后的下一轮"
    );
    assert!(
        bodies[1].contains("整理成一条简短日记"),
        "压缩前先记一笔：摘要请求之前是日记说明"
    );
    assert!(
        bodies[2].contains("compaction engine"),
        "重开后下一轮先发摘要请求"
    );
    assert!(
        bodies[3].contains("<compacted-summary>") && bodies[3].contains("AFTER-SWITCH"),
        "下一轮请求由摘要 + 新消息组成"
    );
}

fn model_row(id: &str, context_window: u64) -> credentials::ModelRow {
    credentials::ModelRow {
        id: id.to_owned(),
        name: None,
        context_window: Some(context_window),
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

/// 等 mock 收到至少 n 个请求：请求到达/宿主事件都会叫醒重查，不按时间轮询。
async fn wait_for_requests(server: &MockServer, n: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let received = server
            .received_requests()
            .await
            .map(|requests| requests.len())
            .unwrap_or(0);
        if received >= n {
            return;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => panic!("等待 mock 收到 {n} 个请求超时"),
        }
    }
}

/// 等一轮真正结束：等 agent 的 idle（事件驱动，不按时间轮询）。
async fn wait_host_idle(host: &RootHost) {
    host.wait_agent_idle().await;
}

/// 等上下文占用变成期望值：宿主事件叫醒重查，不按时间轮询。
async fn wait_context_used(host: &RootHost, used: u64) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if stats_of(host).await.context_used == used {
            return;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => panic!("等待 context used 变成 {used} 超时"),
        }
    }
}

async fn stats_of(host: &RootHost) -> service::stats::SessionStats {
    let response = host
        .dispatch(Call::Status(service::StatusRequest {}))
        .await
        .expect("status");
    let service::Response::Status(status) = response else {
        panic!("expected Status");
    };
    status.stats.expect("stats")
}

/// 余额/余量按厂商形状查询（DeepSeek /user/balance、MiniMax /v1/token_plan/remains）；
/// 自定义地址不查（字段为空）、查不到不报错。
#[tokio::test]
async fn 余额和余量按厂商形状查询且查不到不报错() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user/balance"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "is_available": true,
            "balance_infos": [{"currency": "CNY", "total_balance": "110.00"}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/token_plan/remains"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "model_remains": [{
                "model_name": "general",
                "current_interval_remaining_percent": 99,
                "current_weekly_remaining_percent": 95
            }],
            "base_resp": {"status_code": 0}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let save = |id: &str, preset: &str| ConnectionSaveRequest {
        id: id.to_owned(),
        name: id.to_owned(),
        model: "deepseek-flash".to_owned(),
        endpoint: server.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some(preset.to_owned()),
        ..Default::default()
    };
    // DeepSeek：余额（厂商币种）。
    host.dispatch(Call::ConnectionSave(save("deepseek", "deepseek")))
        .await
        .expect("save deepseek");
    let response = host
        .dispatch(Call::ConnectionQuota(ConnectionQuotaRequest {
            id: "deepseek".to_owned(),
        }))
        .await
        .expect("quota deepseek");
    let service::Response::ConnectionQuota(response) = response else {
        panic!("expected ConnectionQuota");
    };
    let balance = response.balance.clone().expect("余额");
    assert_eq!(balance.currency, "CNY");
    assert!((balance.amount - 110.0).abs() < 1e-9);
    assert!(response.plan.is_none());
    assert!(response.checked_at > 0, "带查询时间");
    no_key(&serde_json::to_string(&response).unwrap());
    // MiniMax：套餐余量（5 小时窗口/每周剩余百分比）。
    host.dispatch(Call::ConnectionSave(save("minimax-cn", "minimax-cn")))
        .await
        .expect("save minimax");
    let response = host
        .dispatch(Call::ConnectionQuota(ConnectionQuotaRequest {
            id: "minimax-cn".to_owned(),
        }))
        .await
        .expect("quota minimax");
    let service::Response::ConnectionQuota(response) = response else {
        panic!("expected ConnectionQuota");
    };
    let plan = response.plan.expect("余量");
    assert_eq!(plan.interval_remaining_percent, Some(99.0));
    assert_eq!(plan.weekly_remaining_percent, Some(95.0));
    assert!(response.balance.is_none());
    // 自定义地址：不查（字段为空，不报错）。
    host.dispatch(Call::ConnectionSave(save("custom", "custom")))
        .await
        .expect("save custom");
    let response = host
        .dispatch(Call::ConnectionQuota(ConnectionQuotaRequest {
            id: "custom".to_owned(),
        }))
        .await
        .expect("quota custom");
    let service::Response::ConnectionQuota(response) = response else {
        panic!("expected ConnectionQuota");
    };
    assert!(response.balance.is_none() && response.plan.is_none());
}

/// 审计：打开会话时把初始模型选择写成 durable 事实（session/model），
/// 重开时第一条 session/model 就是真正初始选择（stats 定价用）。
#[tokio::test]
async fn 打开会话写初始模型选择事件() {
    let dir = tempdir().unwrap();
    let _host = host(dir.path()).await;
    let id = root_session_id(dir.path());
    let snapshot = session::SessionStore::open_read_only(dir.path(), &id).expect("snapshot");
    let selection = session::last_model_selection(snapshot.events())
        .expect("初始选择要写成 session/model 事件");
    assert_eq!(selection.connection, "deepseek");
    assert_eq!(selection.model, "deepseek-flash");
}

/// 设置 › 执行：全空请求只读；暂停/席位保存后回送、落盘；0/17 拒存且不改旧值。
#[tokio::test]
async fn 设置更新读写执行设置且拒绝越界席位() {
    let dir = tempdir().unwrap();
    let mut saved = service::settings::load(dir.path());
    saved.exec.paused = true;
    saved.exec.seats = 1;
    service::settings::save(dir.path(), &saved).expect("预置执行设置");
    let host = host(dir.path()).await;

    // 页面打开时用全空请求读当前值，不写文件。
    let response = host
        .dispatch(Call::SettingsUpdate(
            service::SettingsUpdateRequest::default(),
        ))
        .await
        .expect("读执行设置");
    let service::Response::SettingsUpdate(response) = response else {
        panic!("expected SettingsUpdate");
    };
    assert!(response.exec.paused);
    assert_eq!(response.exec.seats, 1);

    // 一次保存暂停和席位：响应和 settings.json 都是新值；币种不跟着改。
    let response = host
        .dispatch(Call::SettingsUpdate(service::SettingsUpdateRequest {
            paused: Some(false),
            seats: Some(16),
            ..Default::default()
        }))
        .await
        .expect("保存执行设置");
    let service::Response::SettingsUpdate(response) = response else {
        panic!("expected SettingsUpdate");
    };
    assert!(!response.exec.paused);
    assert_eq!(response.exec.seats, 16);
    let file = service::settings::load(dir.path());
    assert!(!file.exec.paused);
    assert_eq!(file.exec.seats, 16);

    // 越界席位拒存，已保存的值不动。
    for seats in [0_u8, 17] {
        let error = host
            .dispatch(Call::SettingsUpdate(service::SettingsUpdateRequest {
                seats: Some(seats),
                ..Default::default()
            }))
            .await
            .expect_err("越界拒存");
        assert!(error.to_string().contains("1–16"), "{error}");
        assert_eq!(
            service::settings::load(dir.path()).exec.seats,
            16,
            "拒存不改已保存的值"
        );
    }
}

/// 编辑连接（地址/模型/价格）不动 settings.json 里的上次选择。
#[tokio::test]
async fn 编辑连接不改上次选择() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "deepseek".to_owned(),
        name: "DeepSeek".to_owned(),
        model: "deepseek-flash".to_owned(),
        endpoint: "http://127.0.0.1:1".to_owned(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("deepseek".to_owned()),
        ..ConnectionSaveRequest::default()
    }))
    .await
    .expect("save");
    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: Some("deepseek".to_owned()),
        model: Some("deepseek-pro".to_owned()),
        effort_wanted: Some("low".to_owned()),
    }))
    .await
    .expect("select");
    let before = std::fs::read(service::settings::path(dir.path())).expect("settings.json");
    host.dispatch(Call::ConnectionUpdate(ConnectionUpdateRequest {
        id: "deepseek".to_owned(),
        endpoint: "http://127.0.0.1:2".to_owned(),
        model: "deepseek-v4-pro".to_owned(),
        preset: Some("deepseek".to_owned()),
        models: None,
        auth_header: None,
    }))
    .await
    .expect("connection-update");
    let after = std::fs::read(service::settings::path(dir.path())).expect("settings.json");
    assert_eq!(before, after, "编辑连接不能改上次选择");
}

/// 选模型时 settings.json 写不进去：报 settings/unavailable，内存选择和会话日志都不改。
#[tokio::test]
async fn 选模型写上次选择失败时报设置不可用且不改内存与日志() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    // 先正常选一次，让 settings.json 和日志里都已有上一次选择。
    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: Some("deepseek".to_owned()),
        model: Some("deepseek-pro".to_owned()),
        effort_wanted: Some("low".to_owned()),
    }))
    .await
    .expect("第一次选择");
    let id = root_session_id(dir.path());
    let before = {
        let snapshot = session::SessionStore::open_read_only(dir.path(), &id).expect("snapshot");
        session::last_model_selection(snapshot.events()).expect("session/model")
    };
    let before_settings =
        std::fs::read(service::settings::path(dir.path())).expect("settings.json");
    // 原子的临时文件位置被目录占住，rename 前的写入一定失败。
    std::fs::create_dir(dir.path().join("settings.json.tmp")).expect("tmp dir");
    let result = host
        .dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
            connection: Some("deepseek".to_owned()),
            model: Some("deepseek-flash".to_owned()),
            effort_wanted: Some("high".to_owned()),
        }))
        .await;
    let Err(error) = result else {
        panic!("写上次选择失败不能报成功");
    };
    assert_eq!(error.code().as_str(), "settings/unavailable");
    assert!(matches!(error, ServiceError::SettingsInvalid(_)));
    assert_eq!(
        std::fs::read(service::settings::path(dir.path())).expect("settings.json"),
        before_settings,
        "settings.json 字节不变"
    );
    let after = {
        let snapshot = session::SessionStore::open_read_only(dir.path(), &id).expect("snapshot");
        session::last_model_selection(snapshot.events()).expect("session/model")
    };
    assert_eq!(after, before, "日志里的选择不变");
    let status = host
        .dispatch(Call::Status(service::StatusRequest {}))
        .await
        .expect("status");
    let service::Response::Status(status) = status else {
        panic!("expected Status");
    };
    let stats = status.stats.expect("stats");
    assert_eq!(stats.model, before.model, "内存里的选择不变");
    assert_eq!(stats.effort_wanted, before.effort_wanted);
}

/// 可用模型响应的字段是 camelCase，目录里的四类价格都在。
#[tokio::test]
async fn 可用模型响应字段是驼峰命名且四类价格都在() {
    model::catalog::set_global(model::catalog::snapshot());
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "minimax".to_owned(),
        name: "MiniMax".to_owned(),
        model: "MiniMax-M2.7".to_owned(),
        endpoint: "http://127.0.0.1:1/anthropic".to_owned(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("minimax".to_owned()),
        ..ConnectionSaveRequest::default()
    }))
    .await
    .expect("save");
    let response = host
        .dispatch(Call::AvailableModels(query_request("minimax")))
        .await
        .expect("available models");
    let service::Response::AvailableModels(response) = response else {
        panic!("expected AvailableModels");
    };
    let row = response
        .models
        .iter()
        .find(|row| row.model.id == "MiniMax-M2.7")
        .expect("MiniMax-M2.7");
    assert_eq!(row.model.context_window, Some(204_800));
    assert_eq!(row.model.max_tokens, Some(131_072));
    assert_eq!(row.model.price_input, Some(0.3));
    assert_eq!(row.model.price_output, Some(1.2));
    assert_eq!(row.model.price_cache_read, Some(0.06));
    assert_eq!(row.model.price_cache_write, Some(0.375));
    let json = serde_json::to_value(&response).expect("json");
    let entry = json["models"]
        .as_array()
        .expect("models")
        .iter()
        .find(|model| model["id"] == "MiniMax-M2.7")
        .expect("JSON 里的 MiniMax-M2.7");
    for key in [
        "contextWindow",
        "maxTokens",
        "priceInput",
        "priceOutput",
        "priceCacheRead",
        "priceCacheWrite",
        "fresh",
    ] {
        assert!(entry.get(key).is_some(), "缺 {key}: {entry}");
    }
    assert_eq!(entry["fresh"], false, "没取到厂商列表时谁都不标新");
    for key in [
        "context_window",
        "max_tokens",
        "price_input",
        "price_output",
        "price_cache_read",
        "price_cache_write",
    ] {
        assert!(entry.get(key).is_none(), "旧字段 {key} 还在: {entry}");
    }
}

/// 按连接身份发一轮消息，返回会话日志里 assistant/message 的 provider。
async fn assistant_message_provider(connection_id: &str, preset: &str, model_id: &str) -> String {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(USAGE_SSE),
        )
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let identity = dir.path().join("identity.txt");
    credentials::Keyring::open(dir.path(), Some(&identity))
        .expect("keyring")
        .save_connection(credentials::NewConnection {
            id: connection_id.to_owned(),
            name: connection_id.to_owned(),
            model: model_id.to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some(preset.to_owned()),
            ..credentials::NewConnection::default()
        })
        .expect("save connection");
    let data = dir.path().to_path_buf();
    let identity_for_factory = identity.clone();
    // 和 cli 的 model_with_keyring 一样：连接的厂商 id 进模型配置。
    let factory: service::ModelFactory =
        std::sync::Arc::new(move |selection: Option<&session::ModelSelection>| {
            let keyring = credentials::Keyring::open(data.clone(), Some(&identity_for_factory))
                .map_err(|error| error.to_string())?;
            let view = keyring.view();
            let wanted = selection
                .map(|selection| selection.connection.clone())
                .or_else(|| {
                    view.connections
                        .first()
                        .map(|connection| connection.id.clone())
                })
                .ok_or_else(|| "还没有接模型".to_owned())?;
            let connection = view
                .connections
                .into_iter()
                .find(|connection| connection.id == wanted)
                .ok_or_else(|| "连接不在".to_owned())?;
            let same = selection.is_some_and(|selection| selection.connection == connection.id);
            let model = selection
                .filter(|_| same)
                .map(|selection| selection.model.clone())
                .unwrap_or_else(|| connection.primary_model().to_owned());
            let effort = selection
                .filter(|_| same)
                .map(|selection| selection.effort_wanted.clone())
                .unwrap_or_else(|| "high".to_owned());
            Ok((
                connection.id.clone(),
                DeepSeekConfig {
                    provider: model::catalog::provider_id_for_connection(
                        &connection.preset,
                        &connection.endpoint,
                    ),
                    base_url: connection.endpoint.clone(),
                    model,
                    max_tokens: 2048,
                    context_window: 111_000,
                    effort: Effort::new(effort),
                    tool_update: None,
                    supports_images: false,
                },
                Some(crate::common::test_credential(&data)),
            ))
        });
    let mut options = crate::common::options(dir.path());
    options.model_factory = Some(factory);
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    host.dispatch(Call::Send(service::SendRequest {
        request_id: "r1".to_owned(),
        content: "hi".to_owned(),
        delivery: service::DeliveryMode::FollowUp,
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
    .expect("send");
    wait_for_requests(&server, 1).await;
    wait_host_idle(&host).await;
    let id = root_session_id(dir.path());
    let snapshot = session::SessionStore::open_read_only(dir.path(), &id).expect("snapshot");
    snapshot
        .events()
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            session::EventKind::AssistantMessage { message, .. } => match &message.source {
                model::MessageSource::Model { provider, .. } => Some(provider.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("assistant/message")
}

/// MiniMax 连接的助手消息按连接身份记厂商，不记成 deepseek。
#[tokio::test]
async fn minimax连接的助手消息记真实厂商() {
    assert_eq!(
        assistant_message_provider("minimax", "minimax", "MiniMax-M3.1-Flash").await,
        "minimax"
    );
}

/// DeepSeek 连接仍记 deepseek（厂商身份来自连接，不是写死的）。
#[tokio::test]
async fn deepseek连接的助手消息仍记deepseek() {
    assert_eq!(
        assistant_message_provider("deepseek", "deepseek", "deepseek-flash").await,
        "deepseek"
    );
}

/// 设置 › 执行 的 bash 开关：默认关、旧文件缺字段按关读、保存后响应和文件都是新值。
#[tokio::test]
async fn 设置更新读写执行设置的bash开关() {
    let dir = tempdir().unwrap();
    // 旧设置文件没有 exec.bash：按默认关读。
    std::fs::write(
        dir.path().join("settings.json"),
        r#"{"exec":{"paused":false,"seats":3}}"#,
    )
    .expect("旧设置文件");
    assert!(
        !service::settings::load(dir.path()).exec.bash,
        "旧文件缺 bash 按关读"
    );

    let host = host(dir.path()).await;
    let response = host
        .dispatch(Call::SettingsUpdate(
            service::SettingsUpdateRequest::default(),
        ))
        .await
        .expect("读执行设置");
    let service::Response::SettingsUpdate(response) = response else {
        panic!("expected SettingsUpdate");
    };
    assert!(!response.exec.bash, "默认关");

    let response = host
        .dispatch(Call::SettingsUpdate(service::SettingsUpdateRequest {
            bash: Some(true),
            ..Default::default()
        }))
        .await
        .expect("打开 bash");
    let service::Response::SettingsUpdate(response) = response else {
        panic!("expected SettingsUpdate");
    };
    assert!(response.exec.bash);
    assert!(
        service::settings::load(dir.path()).exec.bash,
        "打开了写进文件"
    );

    let response = host
        .dispatch(Call::SettingsUpdate(service::SettingsUpdateRequest {
            bash: Some(false),
            ..Default::default()
        }))
        .await
        .expect("关掉 bash");
    let service::Response::SettingsUpdate(response) = response else {
        panic!("expected SettingsUpdate");
    };
    assert!(!response.exec.bash);
    assert!(
        !service::settings::load(dir.path()).exec.bash,
        "关掉了写进文件"
    );
}

/* ───────────── 保存时拉厂商列表（T035.2 接缝2） ───────────── */

/// 假厂商的 /v1/models 列表（照厂商顺序，原样返回）。
fn vendor_models(ids: &[&str]) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "data": ids
            .iter()
            .map(|id| serde_json::json!({ "id": id, "display_name": id }))
            .collect::<Vec<_>>()
    }))
}

/// 保存一个新连接：拉一次厂商列表，列表落盘、check 是 Ok、默认模型取列表里第一个没下线的。
#[tokio::test]
async fn 保存新连接拉一次厂商列表并写检查结果和默认模型() {
    model::catalog::set_global(model::catalog::snapshot());
    let server = MockServer::start().await;
    // 照 MiniMax 国内站真实列表顺序：M3.1、M3，然后已下线的 M2.7、M2。
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(vendor_models(&[
            "MiniMax-M3.1-Flash",
            "MiniMax-M3",
            "MiniMax-M2.7",
            "MiniMax-M2",
        ]))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = empty_root_host(dir.path()).await;
    let saved = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "saved-list".to_owned(),
            name: "MiniMax".to_owned(),
            model: "ignored".to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("minimax-cn".to_owned()),
            models: Some(Vec::new()),
            ..Default::default()
        }))
        .await;
    assert!(saved.is_ok(), "拉列表不能挡保存：{saved:?}");

    // 磁盘上照厂商原样存（含已下线）；过滤在读的时候做。
    assert_eq!(
        stored_live(dir.path(), "saved-list").0,
        vec![
            "MiniMax-M3.1-Flash",
            "MiniMax-M3",
            "MiniMax-M2.7",
            "MiniMax-M2"
        ],
        "厂商列表原样落盘"
    );
    let connection = connection_of(&host, "saved-list").await;
    assert!(
        matches!(connection.check, CheckState::Ok { .. }),
        "2xx 且解析出模型 → Ok：{:?}",
        connection.check
    );
    assert_eq!(
        service::settings::load(dir.path())
            .last_selection
            .expect("保存后写了上次选择")
            .model,
        "MiniMax-M3.1-Flash",
        "默认模型取列表里第一个没下线的"
    );
    let selectable: Vec<String> = service::models::selectable_models(
        dir.path(),
        &connection,
        &service::model_settings_cache::ModelSettingsCache::new(),
    )
    .into_iter()
    .map(|row| row.id)
    .collect();
    assert_eq!(
        selectable,
        vec!["MiniMax-M3.1-Flash", "MiniMax-M3"],
        "live 分支去掉目录标了 deprecated 的"
    );
}

/// 厂商列表里已下线的排在前面：默认模型、可选列表都跳过它。
#[tokio::test]
async fn 厂商列表里下线的排前面也不当默认() {
    model::catalog::set_global(model::catalog::snapshot());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(vendor_models(&["MiniMax-M2.7", "MiniMax-M3.1-Flash"]))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = empty_root_host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "deprecated-first".to_owned(),
        name: "MiniMax".to_owned(),
        model: "ignored".to_owned(),
        endpoint: server.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("minimax-cn".to_owned()),
        models: Some(Vec::new()),
        ..Default::default()
    }))
    .await
    .expect("save");
    let connection = connection_of(&host, "deprecated-first").await;
    assert_eq!(
        service::models::selectable_models(
            dir.path(),
            &connection,
            &service::model_settings_cache::ModelSettingsCache::new(),
        )
        .first()
        .map(|row| row.id.as_str()),
        Some("MiniMax-M3.1-Flash"),
        "已下线的不进可选列表"
    );
    assert_eq!(
        service::settings::load(dir.path())
            .last_selection
            .expect("上次选择")
            .model,
        "MiniMax-M3.1-Flash"
    );
}

/// 401：check 写成人话原因，保存照样成功。
#[tokio::test]
async fn 保存时密钥不对写失败原因但不挡保存() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
            "error": {"type": "authentication_error", "message": "invalid api key"}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = empty_root_host(dir.path()).await;
    let saved = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "bad-key".to_owned(),
            name: "Bad".to_owned(),
            model: "ignored".to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("minimax-cn".to_owned()),
            models: Some(Vec::new()),
            ..Default::default()
        }))
        .await;
    assert!(saved.is_ok(), "401 也不能挡保存：{saved:?}");
    let connection = connection_of(&host, "bad-key").await;
    match connection.check {
        CheckState::Fail { reason, .. } => {
            assert!(reason.contains("密钥不对"), "原因要说人话：{reason}");
            assert!(reason.contains("401"), "状态码照实填：{reason}");
        }
        other => panic!("401 应记 Fail：{other:?}"),
    }
    assert!(
        !model::catalog::live_path(dir.path(), "bad-key").exists(),
        "拉不到列表不落盘"
    );
    assert_eq!(
        service::settings::load(dir.path())
            .last_selection
            .expect("上次选择")
            .model,
        "MiniMax-M3.1-Flash",
        "没拉到列表就退回目录里第一个没下线的"
    );
}

/// 保存连接的响应带本次拉列表写下的 check：不是保存那一刻的旧状态（协议给出的事实）。
#[tokio::test]
async fn 保存连接的响应带拉列表后的检查结果() {
    model::catalog::set_global(model::catalog::snapshot());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(vendor_models(&["deepseek-flash"]))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = empty_root_host(dir.path()).await;
    let response = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "save-response".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("deepseek".to_owned()),
            models: Some(Vec::new()),
            ..Default::default()
        }))
        .await
        .expect("save");
    let service::Response::ConnectionSave(response) = response else {
        panic!("expected ConnectionSave");
    };
    assert!(
        matches!(response.connection.check, CheckState::Ok { .. }),
        "响应里的 check 要反映这次拉列表：{:?}",
        response.connection.check
    );
    let settings = connection_of(&host, "save-response").await;
    assert_eq!(
        response.connection.check, settings.check,
        "响应和设置页读到的是同一份事实"
    );
}

/// 密钥不对时保存响应里的 check 是 fail 且原因可读，不是保存那一刻的 Never。
#[tokio::test]
async fn 保存时密钥不对的响应带失败原因() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
            "error": {"type": "authentication_error", "message": "invalid api key"}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = empty_root_host(dir.path()).await;
    let response = host
        .dispatch(Call::ConnectionSave(ConnectionSaveRequest {
            id: "save-response-bad".to_owned(),
            name: "Bad".to_owned(),
            model: "ignored".to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("minimax-cn".to_owned()),
            models: Some(Vec::new()),
            ..Default::default()
        }))
        .await
        .expect("save");
    let service::Response::ConnectionSave(response) = response else {
        panic!("expected ConnectionSave");
    };
    let CheckState::Fail { reason, .. } = response.connection.check else {
        panic!(
            "401 时响应里的 check 应是 fail：{:?}",
            response.connection.check
        );
    };
    assert!(reason.contains("密钥不对"), "原因要说人话：{reason}");
    assert!(reason.contains("401"), "状态码照实填：{reason}");
}

/// 其他非 2xx：原因是「厂商回了 <码>」。
#[tokio::test]
async fn 保存时厂商回404写失败原因() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "not-found".to_owned(),
        name: "Custom".to_owned(),
        model: "vendor-model".to_owned(),
        endpoint: server.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("custom".to_owned()),
        ..Default::default()
    }))
    .await
    .expect("save");
    match connection_of(&host, "not-found").await.check {
        CheckState::Fail { reason, .. } => assert_eq!(reason, "厂商回了 404"),
        other => panic!("404 应记 Fail：{other:?}"),
    }
}

/// 网络不通：原因是「连不上 <host>」。
#[tokio::test]
async fn 保存时连不上厂商写连不上主机() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "unreachable".to_owned(),
        name: "Unreachable".to_owned(),
        model: "ignored".to_owned(),
        endpoint: "http://127.0.0.1:1/anthropic".to_owned(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("deepseek".to_owned()),
        models: Some(Vec::new()),
        ..Default::default()
    }))
    .await
    .expect("save");
    match connection_of(&host, "unreachable").await.check {
        CheckState::Fail { reason, .. } => {
            assert_eq!(reason, "连不上 127.0.0.1", "原因带 host：{reason}");
        }
        other => panic!("连不上应记 Fail：{other:?}"),
    }
}

/// 2xx 但空表：不算失败，check 保持 Never，也不落盘。
#[tokio::test]
async fn 保存时厂商回空表保持未检查() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": []
        })))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "empty-list".to_owned(),
        name: "Empty".to_owned(),
        model: "ignored".to_owned(),
        endpoint: server.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("minimax-cn".to_owned()),
        models: Some(Vec::new()),
        ..Default::default()
    }))
    .await
    .expect("save");
    assert_eq!(
        connection_of(&host, "empty-list").await.check,
        CheckState::Never,
        "空表不算失败，什么都不改"
    );
    assert!(
        !model::catalog::live_path(dir.path(), "empty-list").exists(),
        "空表不落盘"
    );
}

/// 只改地址的 connection-update 不带 key：不打厂商列表。
#[tokio::test]
async fn 只改地址的更新不拉厂商列表() {
    let vendor = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(vendor_models(&["deepseek-flash"]))
        .expect(1)
        .mount(&vendor)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "edited".to_owned(),
        name: "Edited".to_owned(),
        model: "deepseek-flash".to_owned(),
        endpoint: vendor.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("deepseek".to_owned()),
        ..Default::default()
    }))
    .await
    .expect("save");
    let moved = MockServer::start().await;
    host.dispatch(Call::ConnectionUpdate(ConnectionUpdateRequest {
        id: "edited".to_owned(),
        endpoint: moved.uri(),
        model: "deepseek-flash".to_owned(),
        ..Default::default()
    }))
    .await
    .expect("update");
    assert!(
        moved.received_requests().await.unwrap().is_empty(),
        "不带 key 的更新不打 /v1/models"
    );
}

/// 重新保存带 key：再拉一次厂商列表。
#[tokio::test]
async fn 带密钥重新保存再拉一次厂商列表() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(vendor_models(&["deepseek-flash"]))
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let save = || ConnectionSaveRequest {
        id: "rekey".to_owned(),
        name: "Rekey".to_owned(),
        model: "deepseek-flash".to_owned(),
        endpoint: server.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("deepseek".to_owned()),
        ..Default::default()
    };
    host.dispatch(Call::ConnectionSave(save()))
        .await
        .expect("save");
    host.dispatch(Call::ConnectionSave(save()))
        .await
        .expect("re-save");
    assert!(
        matches!(
            connection_of(&host, "rekey").await.check,
            CheckState::Ok { .. }
        ),
        "第二次保存也写 check"
    );
}

/// 显式模型行是用户自己填的：目录标了下线也不过滤，默认还是它。
#[tokio::test]
async fn 显式模型行里的下线模型不过滤() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(vendor_models(&["MiniMax-M3.1-Flash"]))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = empty_root_host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "explicit".to_owned(),
        name: "Explicit".to_owned(),
        model: "MiniMax-M2".to_owned(),
        endpoint: server.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("minimax-cn".to_owned()),
        models: Some(vec![credentials::ModelRow {
            id: "MiniMax-M2".to_owned(),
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
        ..Default::default()
    }))
    .await
    .expect("save");
    let connection = connection_of(&host, "explicit").await;
    assert_eq!(
        service::models::primary_model(dir.path(), &connection),
        "MiniMax-M2",
        "用户显式填的不动"
    );
    assert_eq!(
        service::settings::load(dir.path())
            .last_selection
            .expect("上次选择")
            .model,
        "MiniMax-M2"
    );
}

/// 「获取」只读列表，不写连接 check：check 只在保存时写。
#[tokio::test]
async fn 获取可用模型不写连接检查() {
    model::catalog::set_global(model::catalog::snapshot());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(vendor_models(&["deepseek-flash"]))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    // 直接写 Keyring（跳过 connection-save），check 保持 Never。
    let keyring = credentials::Keyring::open(dir.path(), Some(&dir.path().join("identity.txt")))
        .expect("keyring");
    keyring
        .save_connection(credentials::NewConnection {
            id: "peek".to_owned(),
            name: "Peek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: server.uri(),
            api_key: TEST_KEY.to_owned(),
            preset: Some("deepseek".to_owned()),
            models: Some(Vec::new()),
            auth_header: None,
        })
        .expect("save connection");
    let host = host(dir.path()).await;
    available_models(&host, discover_request("peek")).await;
    assert_eq!(
        connection_of(&host, "peek").await.check,
        CheckState::Never,
        "获取不写 check"
    );
}

/// 存下的厂商列表只给了 id：可选列表用目录里的显示名（页面和卡片事实不显示裸 id）。
#[tokio::test]
async fn 可选列表用目录里的显示名() {
    model::catalog::set_global(model::catalog::snapshot());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(vendor_models(&["deepseek-flash"]))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = empty_root_host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "named".to_owned(),
        name: "Named".to_owned(),
        model: "deepseek-flash".to_owned(),
        endpoint: server.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("deepseek".to_owned()),
        models: Some(Vec::new()),
        ..Default::default()
    }))
    .await
    .expect("save");
    let connection = connection_of(&host, "named").await;
    let selectable = service::models::selectable_models(
        dir.path(),
        &connection,
        &service::model_settings_cache::ModelSettingsCache::new(),
    );
    assert_eq!(
        selectable.first().map(|row| row.name.as_str()),
        Some("DeepSeek V4.1 Flash 1017"),
        "显示名从目录补：{selectable:?}"
    );
    assert!(
        selectable
            .first()
            .is_some_and(|row| row.price_input.is_some()),
        "目录价格也补上"
    );
}

/// `model-settings` 的 listed 和默认模型那一路用同一份目录过滤：厂商列表里已下线的
/// 不进设置页、选择器和首次使用的计数。假厂商照 MiniMax 国内站真实顺序回 9 个 id；
/// M2.1-highspeed 目录没有收录，照列（D90）。
#[tokio::test]
async fn listed_去掉目录标了下线的模型() {
    model::catalog::set_global(model::catalog::snapshot());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(vendor_models(&[
            "MiniMax-M3.1-Flash",
            "MiniMax-M3",
            "MiniMax-M2.7",
            "MiniMax-M2.7-highspeed",
            "MiniMax-M2.5",
            "MiniMax-M2.5-highspeed",
            "MiniMax-M2.1",
            "MiniMax-M2.1-highspeed",
            "MiniMax-M2",
        ]))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let host = empty_root_host(dir.path()).await;
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: "listed-filtered".to_owned(),
        name: "MiniMax（国内站）".to_owned(),
        model: "ignored".to_owned(),
        endpoint: server.uri(),
        api_key: TEST_KEY.to_owned(),
        preset: Some("minimax-cn".to_owned()),
        models: Some(Vec::new()),
        ..Default::default()
    }))
    .await
    .expect("save");

    let listed = listed_ids(&host, "listed-filtered").await;
    assert_eq!(
        listed,
        vec!["MiniMax-M3.1-Flash", "MiniMax-M3", "MiniMax-M2.1-highspeed"],
        "listed 只留目录没标下线的；厂商顺序和目录没收录的照旧"
    );
    let connection = connection_of(&host, "listed-filtered").await;
    let selectable: Vec<String> = service::models::selectable_models(
        dir.path(),
        &connection,
        &service::model_settings_cache::ModelSettingsCache::new(),
    )
    .into_iter()
    .map(|row| row.id)
    .collect();
    assert_eq!(listed, selectable, "listed 和默认模型那一路共用同一份过滤");
}

/// 协议里没有 connection-verify 了：按未知方法拒绝。
#[test]
fn 协议里没有connection_verify了() {
    let parsed = serde_json::from_value::<Call>(serde_json::json!({
        "method": "connection-verify",
        "id": "deepseek",
    }));
    assert!(
        parsed.is_err(),
        "connection-verify 要按未知方法拒绝：{parsed:?}"
    );
}

#[tokio::test]
async fn t105_exec_lines_update_round_trips_and_emits() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let mut events = host.subscribe_events();
    let response = host
        .dispatch(Call::ExecLinesUpdate(service::ExecLinesUpdateRequest {
            yellow_pct: Some(40),
            red_pct: Some(80),
            color: Some(false),
            notify: Some(true),
        }))
        .await
        .expect("update lines");
    let service::Response::ExecLinesUpdate(view) = response else {
        panic!("expect exec lines");
    };
    assert_eq!(view.yellow_pct, 40);
    assert_eq!(view.red_pct, 80);
    assert!(!view.color);
    assert!(view.notify);
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
        .await
        .expect("event")
        .expect("channel");
    assert_eq!(event.event_type, "settings/changed");
    assert_eq!(event.data["keys"], serde_json::json!(["exec"]));
}

fn line_task(title: &str) -> tasks::NewTask {
    tasks::NewTask {
        title: title.to_owned(),
        requirement: "改线".to_owned(),
        dod: "好看".to_owned(),
        cwd: std::path::PathBuf::from("/tmp"),
        conversation: tasks::ConversationId::new("kind-t123"),
        model: tasks::ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools: Vec::new(),
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        flow: None,
    }
}

/// D175：改执行默认阈值/开关，只给「没单独改过」的总任务发 task-changed（五个显示面靠它重读）。
#[tokio::test]
async fn exec_defaults_change_pushes_task_changed_for_affected_roots() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let runtime = host.task_runtime().expect("任务执行者").clone();
    runtime.set_pump_paused(true);
    let store = runtime.store();
    let plain = store
        .create_task(line_task("跟默认的总任务"), 1_790_000_000_000)
        .unwrap();
    store
        .update_red_line(&plain.id, |line| {
            // 远未来：避免 exec 默认变更后的即时红线检查把这件暂停（那是另一个事实变化）。
            line.deadline_at = Some(1_900_000_000_000);
        })
        .unwrap();
    let owned = store
        .create_task(line_task("单独改过的总任务"), 1_790_000_000_010)
        .unwrap();
    store
        .update_red_line(&owned.id, |line| {
            line.deadline_at = Some(1_900_000_000_000);
            line.yellow_pct = Some(20);
            line.red_pct = Some(70);
            line.color = Some(false);
            line.notify = Some(true);
        })
        .unwrap();

    let mut changed = host.subscribe_task_changed().expect("task-changed 通道");
    while changed.try_recv().is_ok() {}
    let mut events = host.subscribe_events();
    host.dispatch(Call::ExecLinesUpdate(service::ExecLinesUpdateRequest {
        yellow_pct: Some(10),
        red_pct: None,
        color: None,
        notify: None,
    }))
    .await
    .expect("update lines");
    let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .expect("settings event")
        .expect("channel");
    assert_eq!(event.event_type, "settings/changed");
    assert_eq!(event.data["keys"], serde_json::json!(["exec"]));

    let first = tokio::time::timeout(Duration::from_secs(2), changed.recv())
        .await
        .expect("task-changed")
        .expect("channel");
    assert_eq!(
        first,
        plain.id.as_str(),
        "没单独改过的总任务要收到 task-changed"
    );
    assert!(
        changed.try_recv().is_err(),
        "四项都单独改过的总任务不受默认变化影响，不该被推"
    );
}

/// 没有受影响的总任务时只发 settings/changed，不乱发 task-changed。
#[tokio::test]
async fn exec_defaults_change_without_affected_roots_skips_task_changed() {
    let dir = tempdir().unwrap();
    let host = host(dir.path()).await;
    let runtime = host.task_runtime().expect("任务执行者").clone();
    runtime.set_pump_paused(true);
    let mut changed = host.subscribe_task_changed().expect("task-changed 通道");
    while changed.try_recv().is_ok() {}
    host.dispatch(Call::ExecLinesUpdate(service::ExecLinesUpdateRequest {
        yellow_pct: Some(5),
        red_pct: None,
        color: None,
        notify: None,
    }))
    .await
    .expect("update lines");
    // 推送在 dispatch 内同步发出：返回后立刻就能判定，不 sleep 等。
    assert!(changed.try_recv().is_err(), "没有总任务时不发 task-changed");
}

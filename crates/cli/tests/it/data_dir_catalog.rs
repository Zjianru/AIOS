//! chat/run 和 serve 一样从数据目录加载目录：同一份截取里的模型档位直接用于请求。

use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 真实 models.dev 截取（来源和日期见 model crate 的 tests/test_data/README.md）。
const SAMPLE: &[u8] = include_bytes!("../../../model/tests/test_data/models.dev-20261204.json");

/// 一段最小的 Messages 流：够 agent 收尾，不依赖厂商。
const OK_STREAM: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",",
    "\"role\":\"assistant\",\"content\":[],\"model\":\"MiniMax-M4\",\"stop_reason\":null,",
    "\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
    "event: content_block_start\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,",
    "\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,",
    "\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
    "event: content_block_stop\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},",
    "\"usage\":{\"output_tokens\":2}}\n\n",
    "event: message_stop\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

#[tokio::test]
async fn run_resolves_effort_from_the_data_dir_catalog() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(OK_STREAM),
        )
        .expect(1)
        .mount(&server)
        .await;

    let data_dir = tempfile::tempdir().expect("数据目录");
    let catalog_dir = data_dir.path().join("catalog");
    std::fs::create_dir_all(&catalog_dir).expect("catalog 目录");
    std::fs::write(catalog_dir.join("models-dev.json"), SAMPLE).expect("写目录缓存");
    let identity = data_dir.path().join("identity.txt");
    let keyring = credentials::Keyring::open(data_dir.path(), Some(&identity)).expect("keyring");
    keyring
        .save_connection(credentials::NewConnection {
            id: "minimax-m4".to_owned(),
            name: "MiniMax M4".to_owned(),
            model: "MiniMax-M4".to_owned(),
            endpoint: server.uri(),
            api_key: "test-key".to_owned(),
            preset: Some("minimax-cn".to_owned()),
            ..Default::default()
        })
        .expect("保存连接");

    let home = tempfile::tempdir().expect("隔离 HOME");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_aios-dev"))
        .env("HOME", home.path())
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env_remove("all_proxy")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .args([
            "run",
            "--data-dir",
            data_dir.path().to_str().unwrap(),
            "--identity",
            identity.to_str().unwrap(),
            "--connection",
            "minimax-m4",
            "--model",
            "MiniMax-M4",
            "--effort",
            "max",
            "你好",
        ])
        .output()
        .expect("运行 aios-dev");

    let stderr = String::from_utf8_lossy(&output.stderr);
    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(
        requests.len(),
        1,
        "应当只发一次模型请求；exit={:?} stderr={stderr}",
        output.status.code()
    );
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("请求体是 JSON");
    let effort = &body["output_config"]["effort"];
    let budget = &body["thinking"]["budget_tokens"];
    assert_eq!(
        effort, "max",
        "数据目录的目录里 M4 有 max 档；实际 effort={effort} budget={budget} max_tokens={}",
        body["max_tokens"]
    );
    assert_eq!(
        budget, 32_000,
        "max 档的预算；实际 effort={effort} budget={budget} max_tokens={}",
        body["max_tokens"]
    );
    assert_eq!(body["thinking"]["type"], "enabled");
    assert!(
        output.status.success(),
        "回放 200 后这轮应当完成；exit={:?} stderr={stderr}",
        output.status.code()
    );
}

//! T006.16b：Kind 根会话四态/状态文件原子写、重启 pending inbox 自动领取（DoD6）、
//! durable rpcId 跨重启幂等。
//!
//! 需求来源：docs/02-Kind与协作.md 第 1 节（一个用户一条根会话；缺失/损坏报告、不静默新建）、
//! 06 篇恢复链、strategy §4；DSH 对照：session-controller 的 prompt requestId → user/message
//! source.rpcId（types.ts:397/589、commands.ts:540-556 hasPromptRequest）。

use agent::{AgentConfig, Delivery};
use credentials::{Keyring, ModelRow, NewConnection};
use service::{
    DeliveryMode, RootError, RootSessionOptions, RootStatus, SendRequest, ServiceHost,
    open_root_session,
};
use session::SessionStore;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const FINAL_TEXT_SSE: &str = r#"event: message_start
data: {"type":"message_start","message":{"id":"m_final","type":"message","role":"assistant","model":"deepseek-flash","content":[],"usage":{"input_tokens":9,"output_tokens":2}}}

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

fn sse() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(FINAL_TEXT_SSE.to_owned())
}

async fn mount(server: &MockServer, expected: u64) {
    let template = sse();
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(move |_: &wiremock::Request| template.clone())
        .expect(expected)
        .mount(server)
        .await;
}

fn root_options(
    data_dir: &std::path::Path,
    cwd: &std::path::Path,
    base_url: &str,
) -> RootSessionOptions {
    let mut options = crate::common::options(data_dir);
    options.cwd = cwd.to_path_buf();
    options.identity = None;
    options.model.base_url = base_url.to_owned();
    options.config = AgentConfig {
        instruction_roots: vec![data_dir.join("agents-home")],
        skill_roots: vec![data_dir.join("skills-home")],
        ..AgentConfig::default()
    };
    // 直开根会话没有 Keyring 连接可绑：测试只要目录缺省，显式给解析器，
    // 不靠「没选择就猜 deepseek」的退路。
    options.config.model_resolver = Some(crate::common::directory_only_resolver());
    options
}

fn sessions_dir(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("sessions")
}

fn session_file_count(data_dir: &std::path::Path) -> usize {
    std::fs::read_dir(sessions_dir(data_dir))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
                .count()
        })
        .unwrap_or(0)
}

fn turn_count(data_dir: &std::path::Path, id: &session::SessionId) -> usize {
    SessionStore::open_read_only(data_dir, id)
        .unwrap()
        .events()
        .iter()
        .filter(|event| matches!(event.kind, session::EventKind::TurnStart { .. }))
        .count()
}

#[tokio::test]
async fn root_created_on_first_start_and_recorded_atomically() {
    let server = MockServer::start().await;
    mount(&server, 0).await;
    let data_dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();

    let root = open_root_session(root_options(data_dir.path(), cwd.path(), &server.uri()))
        .await
        .expect("首次启动应建根会话");
    assert_eq!(root.status, RootStatus::Created);
    assert!(!root.claimed_pending, "新建时没有 pending inbox 可领");
    let state_path = service::RootSession::state_path(data_dir.path());
    assert!(state_path.exists(), "状态文件要落在数据目录");
    let record = std::fs::read_to_string(&state_path).unwrap();
    let record: serde_json::Value = serde_json::from_str(&record).unwrap();
    assert_eq!(record["sessionId"], root.session_id.as_str());
    assert!(
        !std::path::Path::new(&format!("{}.tmp", state_path.display())).exists(),
        "原子写完成后不应留下临时文件"
    );
    assert_eq!(session_file_count(data_dir.path()), 1);
}

#[tokio::test]
async fn root_restored_when_record_and_log_exist() {
    let server = MockServer::start().await;
    mount(&server, 0).await;
    let data_dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let first = open_root_session(root_options(data_dir.path(), cwd.path(), &server.uri()))
        .await
        .unwrap();
    let id = first.session_id.clone();
    drop(first);

    let second = open_root_session(root_options(data_dir.path(), cwd.path(), &server.uri()))
        .await
        .expect("记过且日志在，应找回同一条根会话");
    assert_eq!(second.status, RootStatus::Restored);
    assert_eq!(second.session_id, id);
    assert_eq!(session_file_count(data_dir.path()), 1, "不能新建第二条会话");
}

#[tokio::test]
async fn root_recorded_but_missing_log_reports_and_does_not_create() {
    let server = MockServer::start().await;
    mount(&server, 0).await;
    let data_dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let root = open_root_session(root_options(data_dir.path(), cwd.path(), &server.uri()))
        .await
        .unwrap();
    let id = root.session_id.clone();
    drop(root);
    // 记过 id，但日志被删掉（恢复链：缺失要报告，不静默新建）。
    let log = data_dir.path().join("sessions").join(format!("{id}.jsonl"));
    std::fs::remove_file(&log).unwrap();
    let before = session_file_count(data_dir.path());

    let error =
        match open_root_session(root_options(data_dir.path(), cwd.path(), &server.uri())).await {
            Ok(_) => panic!("记过但日志缺失必须报错"),
            Err(error) => error,
        };
    assert!(
        matches!(&error, RootError::RecordedSessionMissing { session_id, .. } if session_id == id.as_str()),
        "应是 RecordedSessionMissing：{error:?}"
    );
    assert_eq!(
        session_file_count(data_dir.path()),
        before,
        "报错时不能新建根会话"
    );
}

#[tokio::test]
async fn root_corrupt_state_file_reports_and_does_not_create() {
    let server = MockServer::start().await;
    mount(&server, 0).await;
    let data_dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    std::fs::write(
        service::RootSession::state_path(data_dir.path()),
        b"{ not valid json ",
    )
    .unwrap();

    let error =
        match open_root_session(root_options(data_dir.path(), cwd.path(), &server.uri())).await {
            Ok(_) => panic!("状态文件损坏必须报错"),
            Err(error) => error,
        };
    assert!(
        matches!(error, RootError::StateCorrupt { .. }),
        "应是 StateCorrupt：{error:?}"
    );
    assert_eq!(session_file_count(data_dir.path()), 0, "损坏时不能静默新建");
}

#[tokio::test]
async fn root_half_written_tmp_does_not_break_existing_state() {
    let server = MockServer::start().await;
    mount(&server, 0).await;
    let data_dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let first = open_root_session(root_options(data_dir.path(), cwd.path(), &server.uri()))
        .await
        .unwrap();
    let id = first.session_id.clone();
    drop(first);
    // 模拟上一次写状态文件时崩溃在 rename 之前：半个临时文件留着，目标文件完好。
    std::fs::write(
        std::path::Path::new(&format!(
            "{}.tmp",
            service::RootSession::state_path(data_dir.path()).display()
        )),
        b"{ half",
    )
    .unwrap();

    let second = open_root_session(root_options(data_dir.path(), cwd.path(), &server.uri()))
        .await
        .expect("半写的临时文件不能破坏已提交的状态");
    assert_eq!(second.status, RootStatus::Restored);
    assert_eq!(second.session_id, id);
}

#[tokio::test]
async fn restart_claims_pending_inbox_exactly_once() {
    let server = MockServer::start().await;
    mount(&server, 1).await;
    let data_dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();

    // 第一次启动：建根会话；投一条 Inject（进下一步队列但不唤醒，模拟重启前没跑完的输入）。
    let first = open_root_session(root_options(data_dir.path(), cwd.path(), &server.uri()))
        .await
        .unwrap();
    let id = first.session_id.clone();
    assert_eq!(first.status, RootStatus::Created);
    first
        .agent
        .send(model::UserMessage::text("重启后要做的事"), Delivery::Inject)
        .await
        .unwrap();
    assert!(!first.agent.is_running(), "Inject 不唤醒空闲 loop");
    drop(first);

    // 第二次启动（重启）：找回根会话，自动领取 pending inbox 并转成一轮，恰好一次。
    let second = open_root_session(root_options(data_dir.path(), cwd.path(), &server.uri()))
        .await
        .expect("重启应找回根会话");
    assert_eq!(second.status, RootStatus::Restored);
    assert_eq!(second.session_id, id);
    assert!(second.claimed_pending, "重启应自动领取 pending inbox");
    second.agent.idle().await;
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "领取后只跑一次模型请求"
    );
    assert_eq!(turn_count(data_dir.path(), &id), 1, "重启后续跑恰好一轮");
    let bodies: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| String::from_utf8(request.body.clone()).unwrap())
        .collect();
    assert!(
        bodies[0].contains("重启后要做的事"),
        "领取的输入要进到这一轮"
    );
    drop(second);

    // 第三次启动：队列已消费，不再领取、不再跑。
    let third = open_root_session(root_options(data_dir.path(), cwd.path(), &server.uri()))
        .await
        .unwrap();
    assert!(!third.claimed_pending, "没有 pending inbox 时不领取");
    third.agent.idle().await;
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    assert_eq!(turn_count(data_dir.path(), &id), 1);
}

#[tokio::test]
async fn durable_rpc_id_is_idempotent_across_restart() {
    let server = MockServer::start().await;
    mount(&server, 2).await;
    let data_dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();

    let first = open_root_session(root_options(data_dir.path(), cwd.path(), &server.uri()))
        .await
        .unwrap();
    let id = first.session_id.clone();
    let service = ServiceHost::new(first.agent.clone());
    let sent = service
        .send(SendRequest {
            request_id: "req-dup-restart".to_owned(),
            content: "同一条请求".to_owned(),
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
        })
        .await;
    assert!(sent.is_ok(), "发送应成功：{sent:?}");
    let sent = sent.unwrap();
    assert!(sent.accepted && !sent.duplicate);
    first.agent.idle().await;
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    drop(service);
    drop(first);

    // 重启后同一个 requestId 再发：durable rpcId 应判重，不产生第二条消息/第二次请求。
    let second = open_root_session(root_options(data_dir.path(), cwd.path(), &server.uri()))
        .await
        .unwrap();
    let service = ServiceHost::new(second.agent.clone());
    let duplicate = service
        .send(SendRequest {
            request_id: "req-dup-restart".to_owned(),
            content: "同一条请求".to_owned(),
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
        })
        .await;
    assert!(duplicate.is_ok(), "重复发送应返回受理回执：{duplicate:?}");
    let duplicate = duplicate.unwrap();
    assert!(duplicate.duplicate, "重启后同 requestId 要标 duplicate");
    second.agent.idle().await;
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "重复 id 不能触发第二次模型请求"
    );
    let store = SessionStore::open_read_only(data_dir.path(), &id).unwrap();
    // 只数用户自己发的那条：skill 目录注入也是 user/message，不是这条请求。
    let user_messages = store
        .events()
        .iter()
        .filter(|event| {
            matches!(
                &event.kind,
                session::EventKind::UserMessage { message, .. }
                    if matches!(
                        &message.source,
                        model::MessageSource::User { rpc_id: Some(rpc_id) }
                            if rpc_id == "req-dup-restart"
                    )
            )
        })
        .count();
    assert_eq!(user_messages, 1, "日志里只能有一条这条请求");

    // 换一个 id 正常进。
    let fresh = service
        .send(SendRequest {
            request_id: "req-new".to_owned(),
            content: "新请求".to_owned(),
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
        })
        .await
        .unwrap();
    assert!(!fresh.duplicate);
    second.agent.idle().await;
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
    assert_eq!(turn_count(data_dir.path(), &id), 2);
}

/// 直开根会话没有会话选择，也没有工厂：明确报错，不静默拿 deepseek 去读设置。
#[tokio::test]
async fn a_direct_root_without_a_model_choice_does_not_guess_a_connection() {
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let mut options = crate::common::options(data.path());
    options.cwd = cwd.path().to_path_buf();
    options.model_factory = None;
    let error = match open_root_session(options).await {
        Ok(_) => panic!("没有选择要明确报错"),
        Err(error) => error,
    };
    let message = error.to_string();
    assert!(
        message.contains("选择") && message.contains("model_factory"),
        "报错要说清没有选择也没有工厂：{message}"
    );
}

/// 直开根会话的退路用工厂返回的连接建解析器，不用写死的 deepseek。
#[tokio::test]
async fn a_direct_root_binds_the_connection_returned_by_the_model_factory() {
    let server = MockServer::start().await;
    mount(&server, 1).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let identity = data.path().join("identity.txt");
    Keyring::open(data.path(), Some(&identity))
        .expect("keyring")
        .save_connection(NewConnection {
            id: "factory-conn".to_owned(),
            name: "factory-conn".to_owned(),
            model: "MiniMax-M2.7".to_owned(),
            endpoint: server.uri(),
            api_key: "sk-test".to_owned(),
            preset: Some("custom".to_owned()),
            models: Some(vec![ModelRow {
                id: "MiniMax-M2.7".to_owned(),
                name: None,
                context_window: None,
                max_tokens: Some(2222),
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

    let mut options = crate::common::options(data.path());
    options.cwd = cwd.path().to_path_buf();
    options.identity = Some(identity);
    options.model.base_url = server.uri();
    options.model.model = "MiniMax-M2.7".to_owned();
    options.model.max_tokens = 32_000;
    options.config = AgentConfig {
        instruction_roots: vec![data.path().join("agents-home")],
        skill_roots: vec![data.path().join("skills-home")],
        ..AgentConfig::default()
    };
    let base_url = server.uri();
    let data_dir = data.path().to_path_buf();
    let factory: service::ModelFactory = std::sync::Arc::new(move |_selection| {
        Ok((
            "factory-conn".to_owned(),
            model::DeepSeekConfig {
                provider: "custom".to_owned(),
                base_url: base_url.clone(),
                model: "MiniMax-M2.7".to_owned(),
                max_tokens: 32_000,
                context_window: model::DEFAULT_CONTEXT_WINDOW,
                effort: model::Effort::new("medium"),
                tool_update: None,
                supports_images: false,
            },
            Some(std::sync::Arc::new(crate::common::TestCredential::new(
                &data_dir,
                "factory-conn",
            ))
                as std::sync::Arc<dyn model::CredentialSource>),
        ))
    });
    options.model_factory = Some(factory);

    let root = open_root_session(options).await.expect("根会话");
    let host = ServiceHost::new(root.agent.clone());
    host.send(SendRequest {
        request_id: "factory-fallback".to_owned(),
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
    })
    .await
    .expect("发送");
    root.agent.idle().await;
    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 1);
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("请求体");
    assert_eq!(
        body["max_tokens"], 2222,
        "解析读的是工厂返回的连接，不是写死的 deepseek"
    );
}

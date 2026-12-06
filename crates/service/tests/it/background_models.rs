//! 后台用的模型：压缩跟这段对话、做梦单独设、看图每模型档和输出上限。
//! 真内核 + 假厂商；门禁要求的压缩/做梦/看图各一条端到端都在这里。

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine as _;
use credentials::{Keyring, ModelRow, NewConnection};
use memory::types::DreamSettingsPatch;
use model::{DEFAULT_CONTEXT_WINDOW, DeepSeekConfig, Effort};
use service::{
    AttachmentPutRequest, BackgroundChoiceInput, BackgroundModelsUpdateRequest,
    BackgroundModelsView, Call, ConnectionDeleteRequest, ConnectionUpdateRequest, DeliveryMode,
    ModelFactory, ModelSettingsRequest, ModelSettingsUpdateRequest, MonitorRange,
    MonitorSnapshotRequest, RootHost, RootSessionOptions, SendAttachment, SendRequest,
    SessionModelSelectRequest, SettingsUpdateRequest, StatusRequest, VisionModelRefView,
};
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

fn vision_row(id: &str, reasoning_kind: Option<&str>) -> ModelRow {
    ModelRow {
        input: Some(vec!["text".to_owned(), "image".to_owned()]),
        reasoning_kind: reasoning_kind.map(str::to_owned),
        ..row(id)
    }
}

fn save_connection(dir: &Path, id: &str, model: &str, endpoint: &str, models: Vec<ModelRow>) {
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
            models: Some(models),
            auth_header: None,
        })
        .expect("保存连接");
}

fn options(dir: &Path, endpoint: &str) -> RootSessionOptions {
    let data_dir = dir.to_path_buf();
    let base_url = endpoint.to_owned();
    let factory: ModelFactory = Arc::new(move |selection| {
        let model = selection
            .map(|selection| selection.model.clone())
            .unwrap_or_else(|| "MiniMax-M3.1-Flash".to_owned());
        let effort = selection
            .map(|selection| selection.effort_wanted.clone())
            .unwrap_or_else(|| "medium".to_owned());
        Ok((
            "custom".to_owned(),
            DeepSeekConfig {
                provider: "custom".to_owned(),
                base_url: base_url.clone(),
                model,
                max_tokens: 32_000,
                context_window: DEFAULT_CONTEXT_WINDOW,
                effort: Effort::new(effort),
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

fn sse(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body.to_owned())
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
    .expect("发消息");
}

async fn shrink_window(host: &RootHost) {
    let response = host
        .dispatch(Call::ModelSettingsUpdate(ModelSettingsUpdateRequest {
            connection: "custom".to_owned(),
            model: "MiniMax-M3.1-Flash".to_owned(),
            request_id: "shrink".to_owned(),
            changes: [("contextWindow".to_owned(), serde_json::json!(60_000))]
                .into_iter()
                .collect(),
            expected: Default::default(),
            by: None,
        }))
        .await
        .expect("改窗口");
    let service::Response::ModelSettingsUpdate(response) = response else {
        panic!("不是改模型设置");
    };
    assert_eq!(response.resolution.context_window.value, 60_000);
}

async fn set_background(
    host: &RootHost,
    compaction: Option<BackgroundChoiceInput>,
    dream: Option<BackgroundChoiceInput>,
) -> BackgroundModelsView {
    let response = host
        .dispatch(Call::BackgroundModelsUpdate(
            BackgroundModelsUpdateRequest { compaction, dream },
        ))
        .await
        .expect("改后台用的模型");
    let service::Response::BackgroundModelsUpdate(view) = response else {
        panic!("不是后台设置回执");
    };
    view
}

fn choice(mode: &str, connection: &str, model: &str, effort: &str) -> BackgroundChoiceInput {
    BackgroundChoiceInput {
        mode: mode.to_owned(),
        connection: Some(connection.to_owned()),
        model: Some(model.to_owned()),
        effort: Some(effort.to_owned()),
    }
}

async fn read_background(host: &RootHost) -> BackgroundModelsView {
    let response = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await
        .expect("读模型设置");
    let service::Response::ModelSettings(response) = response else {
        panic!("不是模型设置");
    };
    response.background_models.expect("读面要带后台用的模型")
}

fn bodies(requests: &[wiremock::Request]) -> Vec<serde_json::Value> {
    requests
        .iter()
        .map(|request| {
            serde_json::from_slice(&request.body).unwrap_or_else(|error| {
                panic!(
                    "请求不是 JSON：{error}：{}",
                    String::from_utf8_lossy(&request.body)
                )
            })
        })
        .collect()
}

/// 两轮：第一轮短消息；把窗口改到比已用小，第二轮先压缩再发。
async fn two_turns_with_compaction(server: &MockServer, dir: &Path) -> RootHost {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&crate::common::text_sse("第一轮")),
            sse(&crate::common::text_sse("日记：先给结论")),
            sse(&crate::common::text_sse("压缩摘要")),
            sse(&crate::common::text_sse("第二轮")),
        ]))
        .expect(4)
        .mount(server)
        .await;
    save_connection(
        dir,
        "custom",
        "MiniMax-M3.1-Flash",
        &server.uri(),
        vec![row("MiniMax-M3.1-Flash")],
    );
    let mut options = options(dir, &server.uri());
    options.config.compaction_retain_ratio = 0.05;
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    send(
        &host,
        "early",
        &format!("EARLY-BIG {}", "x".repeat(200_000)),
    )
    .await;
    crate::common::wait_turns(&host, dir, 1).await;
    shrink_window(&host).await;
    send(&host, "after", "AFTER-SHRINK").await;
    crate::common::wait_turns(&host, dir, 2).await;
    host
}

#[tokio::test]
async fn the_compaction_request_matches_the_conversation_model_effort_prefix_and_tools() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let host = two_turns_with_compaction(&server, dir.path()).await;
    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 4, "第一轮 + 日记 + 摘要 + 第二轮");
    let bodies = bodies(&requests);
    assert!(
        bodies[1].to_string().contains("整理成一条简短日记"),
        "压缩前先记一笔：{}",
        bodies[1]
    );
    assert!(
        bodies[2].to_string().contains("compaction engine"),
        "第二轮先发摘要请求：{}",
        bodies[2]
    );
    let conversation = &bodies[3];
    assert_eq!(
        conversation["model"], "MiniMax-M3.1-Flash",
        "对话这一轮的模型"
    );
    // 日记和摘要都跟对话这一轮同一个模型、同一份系统提示和工具定义；档也相同。
    for body in [&bodies[1], &bodies[2]] {
        assert_eq!(
            body["model"], conversation["model"],
            "压缩请求跟对话同一模型"
        );
        assert_eq!(body["system"], conversation["system"], "系统提示同一份");
        assert_eq!(body["tools"], conversation["tools"], "工具定义同一份");
        assert_eq!(body["thinking"], conversation["thinking"], "思考档同一份");
        assert_eq!(
            body["output_config"], conversation["output_config"],
            "推理类型/档同一份"
        );
    }
    assert_eq!(conversation["thinking"]["type"], "enabled");
    assert_eq!(conversation["output_config"]["effort"], "medium");
    host.shutdown().await;
}

#[tokio::test]
async fn a_specified_compaction_model_runs_and_the_read_side_says_no_conversation_cache() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&crate::common::text_sse("第一轮")),
            sse(&crate::common::text_sse("日记：先给结论")),
            sse(&crate::common::text_sse("压缩摘要")),
            sse(&crate::common::text_sse("第二轮")),
        ]))
        .expect(4)
        .mount(&server)
        .await;
    save_connection(
        dir.path(),
        "custom",
        "MiniMax-M3.1-Flash",
        &server.uri(),
        vec![row("MiniMax-M3.1-Flash")],
    );
    save_connection(
        dir.path(),
        "other",
        "MiniMax-M2.7",
        &server.uri(),
        vec![row("MiniMax-M2.7")],
    );
    let mut options = options(dir.path(), &server.uri());
    options.config.compaction_retain_ratio = 0.05;
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;

    // 指定压缩用另一个连接/模型/档；读面写明这次用不上对话缓存。
    let view = set_background(
        &host,
        Some(choice("model", "other", "MiniMax-M2.7", "high")),
        None,
    )
    .await;
    assert_eq!(view.compaction.mode, "model");
    assert_eq!(view.compaction.connection.as_deref(), Some("other"));
    assert_eq!(view.compaction.model.as_deref(), Some("MiniMax-M2.7"));
    assert_eq!(
        view.compaction.cache_note.as_deref(),
        Some("这次用不上对话缓存")
    );
    // 现在实际会用指定的那个；跟这段对话不同，所以带「这次用不上对话缓存」。
    assert_eq!(view.compaction.current_connection.as_str(), "other");
    assert_eq!(view.compaction.current_model.as_str(), "MiniMax-M2.7");
    let read = read_background(&host).await;
    assert_eq!(
        read.compaction.cache_note.as_deref(),
        Some("这次用不上对话缓存")
    );

    send(
        &host,
        "early",
        &format!("EARLY-BIG {}", "x".repeat(200_000)),
    )
    .await;
    crate::common::wait_turns(&host, dir.path(), 1).await;
    shrink_window(&host).await;
    send(&host, "after", "AFTER-SHRINK").await;
    let events = crate::common::wait_turns(&host, dir.path(), 2).await;
    let summary_connection = events.iter().find_map(|event| match &event.kind {
        session::EventKind::CompactionSummary { connection, .. } => Some(connection.clone()),
        _ => None,
    });
    assert_eq!(
        summary_connection,
        Some(Some("other".to_owned())),
        "压缩事件要记实际用的连接，算价不能借对话连接"
    );

    let requests = server.received_requests().await.expect("请求记录");
    let bodies = bodies(&requests);
    let summary = bodies
        .iter()
        .find(|body| body.to_string().contains("compaction engine"))
        .expect("摘要请求");
    // 压缩按指定的模型/档发；对话这一轮仍是原来的模型。
    assert_eq!(summary["model"], "MiniMax-M2.7");
    // M2.7 借来是只开关：high 档只发思考预算（24000，medium 会是 10000），不发 output_config。
    assert_eq!(summary["thinking"]["type"], "enabled");
    assert_eq!(summary["thinking"]["budget_tokens"], 24_000);
    assert!(summary.get("output_config").is_none(), "{summary}");
    assert_eq!(bodies.last().unwrap()["model"], "MiniMax-M3.1-Flash");

    // 改回跟着对话：读面不再带那句事实。
    let follow = set_background(
        &host,
        Some(BackgroundChoiceInput {
            mode: "follow".to_owned(),
            connection: None,
            model: None,
            effort: None,
        }),
        None,
    )
    .await;
    assert_eq!(follow.compaction.mode, "follow");
    assert!(follow.compaction.cache_note.is_none());
    host.shutdown().await;
}

#[tokio::test]
async fn a_deleted_compaction_model_stops_with_the_reason_and_does_not_fall_back() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&crate::common::text_sse("第一轮")),
            sse(&crate::common::text_sse("压缩失败后照常发")),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    save_connection(
        dir.path(),
        "custom",
        "MiniMax-M3.1-Flash",
        &server.uri(),
        vec![row("MiniMax-M3.1-Flash")],
    );
    save_connection(
        dir.path(),
        "other",
        "MiniMax-M2.7",
        &server.uri(),
        vec![row("MiniMax-M2.7")],
    );
    let mut options = options(dir.path(), &server.uri());
    options.config.compaction_retain_ratio = 0.05;
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    set_background(
        &host,
        Some(choice("model", "other", "MiniMax-M2.7", "high")),
        None,
    )
    .await;
    host.dispatch(Call::ConnectionDelete(ConnectionDeleteRequest {
        id: "other".to_owned(),
    }))
    .await
    .expect("删掉指定的连接");
    send(
        &host,
        "early",
        &format!("EARLY-BIG {}", "x".repeat(200_000)),
    )
    .await;
    crate::common::wait_turns(&host, dir.path(), 1).await;
    shrink_window(&host).await;
    send(&host, "after", "AFTER-SHRINK").await;
    let events = crate::common::wait_turns(&host, dir.path(), 2).await;

    let compaction_error = events
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::CompactionEnd {
                turn: Some(2),
                error: Some(error),
                ..
            } => Some(error.clone()),
            _ => None,
        })
        .expect("压缩失败要有 compaction/end 原因");
    assert!(
        compaction_error.contains("压缩指定的模型用不了"),
        "压缩要停下并写原因，不换回对话模型：{compaction_error}"
    );
    // 没有悄悄改用对话模型再发一次摘要；自动压缩失败后这一轮照常发（沿用 loop 的语义）。
    let requests = server.received_requests().await.expect("请求记录");
    let bodies = bodies(&requests);
    assert_eq!(requests.len(), 2, "第一轮 + 压缩失败后的对话请求");
    assert!(
        bodies
            .iter()
            .all(|body| !body.to_string().contains("compaction engine")),
        "没有悄悄改用对话模型发摘要"
    );
    assert_eq!(bodies[1]["model"], "MiniMax-M3.1-Flash");
    host.shutdown().await;
}

#[tokio::test]
async fn dream_follows_kind_and_rereads_the_choice_every_run() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&crate::common::text_sse("好")),
            sse(&crate::common::text_sse("整理完了")),
            sse(&crate::common::text_sse("整理完了")),
        ]))
        .expect(3)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(
        dir.path(),
        "custom",
        "MiniMax-M3.1-Flash",
        &server.uri(),
        vec![row("MiniMax-M3.1-Flash"), row("MiniMax-M2.7")],
    );
    seed_dream(dir.path(), true, 1);
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;
    crate::common::wait_for("启动的做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;
    send(&host, "dream-user", "今天先这样").await;
    crate::common::wait_turns(&host, dir.path(), 1).await;
    let runs = wait_runs(dir.path(), 1).await;
    let run = runs
        .iter()
        .find(|run| run.outcome != "running")
        .expect("第一次做梦");
    assert_eq!(run.model, "MiniMax-M3.1-Flash", "没设就跟 Kind 当前的模型");

    // 换 Kind 的模型和档：下一次做梦重读，不沿用上一次的选择。
    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: None,
        model: Some("MiniMax-M2.7".to_owned()),
        effort_wanted: Some("high".to_owned()),
    }))
    .await
    .expect("换 Kind 的模型");
    due_again(dir.path());
    host.dream_now().expect("马上整理");
    crate::common::wait_for("第二次做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;
    let runs = wait_runs(dir.path(), 2).await;
    let second = runs
        .iter()
        .find(|run| run.outcome != "running")
        .expect("第二次做梦");
    assert_eq!(second.model, "MiniMax-M2.7", "每次跑都重读 Kind 的选择");
    assert_eq!(second.outcome, "done", "{}", second.error);
    // 第二次做梦的请求按 Kind 现在的 high 档发（M2.7 只开关：预算 24000，不发 output_config）。
    let requests = server.received_requests().await.expect("请求记录");
    let bodies = bodies(&requests);
    assert_eq!(requests.len(), 3, "Kind 一轮 + 两次做梦");
    let dream = &bodies[2];
    assert_eq!(dream["model"], "MiniMax-M2.7");
    assert_eq!(dream["thinking"]["type"], "enabled");
    assert_eq!(dream["thinking"]["budget_tokens"], 24_000);
    assert!(dream.get("output_config").is_none(), "{dream}");
    host.shutdown().await;
}

/// 工厂按调用次数换连接：第一次是 Kind 打开时的选择，之后是这次实际解析到的连接。
fn switching_model_factory(dir: &Path, endpoint: &str, first: &str, later: &str) -> ModelFactory {
    let calls = Arc::new(AtomicUsize::new(0));
    let data_dir = dir.to_path_buf();
    let base_url = endpoint.to_owned();
    let first = first.to_owned();
    let later = later.to_owned();
    Arc::new(move |_selection| {
        let connection = if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            first.clone()
        } else {
            later.clone()
        };
        Ok((
            connection.clone(),
            DeepSeekConfig {
                provider: "custom".to_owned(),
                base_url: base_url.clone(),
                model: "MiniMax-M2.7".to_owned(),
                max_tokens: 32_000,
                context_window: DEFAULT_CONTEXT_WINDOW,
                effort: Effort::new("medium"),
                tool_update: None,
                supports_images: false,
            },
            Some(
                Arc::new(crate::common::TestCredential::new(&data_dir, &connection))
                    as Arc<dyn model::CredentialSource>,
            ),
        ))
    })
}

/// 做梦解析设置用的是工厂这次返回的连接，不是打开时存下的选择快照。
#[tokio::test]
async fn dream_reads_settings_from_the_connection_the_factory_returns() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(&crate::common::text_sse("整理完了")))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(
        dir.path(),
        "c1",
        "MiniMax-M2.7",
        &server.uri(),
        vec![ModelRow {
            max_tokens: Some(1111),
            ..row("MiniMax-M2.7")
        }],
    );
    save_connection(
        dir.path(),
        "c2",
        "MiniMax-M2.7",
        &server.uri(),
        vec![ModelRow {
            max_tokens: Some(2222),
            ..row("MiniMax-M2.7")
        }],
    );
    seed_dream(dir.path(), true, 1);
    let mut options = options(dir.path(), &server.uri());
    options.model_factory = Some(switching_model_factory(
        dir.path(),
        &server.uri(),
        "c1",
        "c2",
    ));
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    crate::common::wait_for("启动的做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;

    assert_eq!(host.dream_now().expect("马上整理"), "开始整理");
    crate::common::wait_for("做梦检查收尾", || host.dream_checks_settled()).await;
    let runs = wait_runs(dir.path(), 1).await;
    let run = runs
        .iter()
        .find(|run| run.outcome != "running")
        .expect("一次做梦");
    assert_eq!(run.outcome, "done", "{}", run.error);

    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 1, "Kind 没发消息，只有做梦这一条");
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("请求体");
    assert_eq!(
        body["max_tokens"], 2222,
        "解析读的是工厂这次返回的连接 c2，不是选择快照里的 c1"
    );
    host.shutdown().await;
}

/// 工厂这次没返回连接：做梦明确失败，不静默猜一个连接去发。
#[tokio::test]
async fn dream_fails_when_the_factory_returns_no_connection() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(&crate::common::text_sse("不该发出去")))
        .expect(0)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(
        dir.path(),
        "c1",
        "MiniMax-M2.7",
        &server.uri(),
        vec![row("MiniMax-M2.7")],
    );
    seed_dream(dir.path(), true, 1);
    let mut options = options(dir.path(), &server.uri());
    options.model_factory = Some(switching_model_factory(dir.path(), &server.uri(), "c1", ""));
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    crate::common::wait_for("启动的做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;

    assert_eq!(host.dream_now().expect("马上整理"), "开始整理");
    crate::common::wait_for("做梦检查收尾", || host.dream_checks_settled()).await;
    let runs = wait_runs(dir.path(), 1).await;
    let run = runs
        .iter()
        .find(|run| run.outcome != "running")
        .expect("一次做梦");
    assert_eq!(run.outcome, "failed", "{}", run.error);
    assert!(
        run.error.contains("连接"),
        "要明确说没有连接，不静默跑：{}",
        run.error
    );
    let requests = server.received_requests().await.expect("请求记录");
    assert!(requests.is_empty(), "没有连接就不能拿默认连接去发");
    host.shutdown().await;
}

fn dream_store(data: &Path) -> memory::MemoryStore {
    memory::MemoryStore::open(data.join("memory.sqlite")).unwrap()
}

fn seed_dream(data: &Path, permit: bool, min_events: u64) {
    dream_store(data)
        .update_dream_settings(&DreamSettingsPatch {
            permit: Some(permit),
            min_events: Some(min_events),
            last_success_at: Some(0),
            last_attempt_at: Some(0),
            ..Default::default()
        })
        .unwrap();
}

fn due_again(data: &Path) {
    dream_store(data)
        .update_dream_settings(&DreamSettingsPatch {
            last_success_at: Some(0),
            last_attempt_at: Some(0),
            last_read_seq: Some(0),
            ..Default::default()
        })
        .unwrap();
}

async fn wait_runs(data: &Path, at_least: usize) -> Vec<memory::types::DreamRun> {
    let mut runs = Vec::new();
    crate::common::wait_for("做梦记录收尾", || {
        runs = dream_store(data).dream_runs(20).unwrap();
        runs.iter().filter(|run| run.outcome != "running").count() >= at_least
    })
    .await;
    runs
}

#[tokio::test]
async fn a_specified_dream_model_runs_and_a_deleted_one_fails_with_the_reason() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&crate::common::text_sse("好")),
            sse(&crate::common::text_sse("整理完了")),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    save_connection(
        dir.path(),
        "custom",
        "MiniMax-M3.1-Flash",
        &server.uri(),
        vec![row("MiniMax-M3.1-Flash")],
    );
    save_connection(
        dir.path(),
        "dream-conn",
        "MiniMax-M2.7",
        &server.uri(),
        vec![row("MiniMax-M2.7")],
    );
    seed_dream(dir.path(), true, 1);
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;
    crate::common::wait_for("启动的做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;
    set_background(
        &host,
        None,
        Some(choice("model", "dream-conn", "MiniMax-M2.7", "high")),
    )
    .await;
    send(&host, "dream-user", "今天先这样").await;
    crate::common::wait_turns(&host, dir.path(), 1).await;
    let runs = wait_runs(dir.path(), 1).await;
    let run = runs
        .iter()
        .find(|run| run.outcome != "running")
        .expect("一次做梦");
    assert_eq!(run.outcome, "done", "指定模型要真跑完：{}", run.error);
    assert_eq!(run.model, "MiniMax-M2.7", "日志里记指定模型，不是 Kind 的");
    let report: serde_json::Value = serde_json::from_str(&run.report_json).expect("报告 JSON");
    assert_eq!(report["purpose"], "dream");
    assert_eq!(report["model"], "MiniMax-M2.7");
    assert_eq!(report["effort"], "high");
    // 这一次做梦的请求按指定的模型/档发（M2.7 只开关：预算 24000，不发 output_config）。
    let requests = server.received_requests().await.expect("请求记录");
    let dream = bodies(&requests)
        .into_iter()
        .find(|body| body["model"] == "MiniMax-M2.7")
        .expect("做梦请求用指定模型");
    assert_eq!(dream["thinking"]["type"], "enabled");
    assert_eq!(dream["thinking"]["budget_tokens"], 24_000);
    assert!(dream.get("output_config").is_none(), "{dream}");

    // 指定的连接被删掉：下一次失败卡写原因，不换回 Kind 的模型。
    host.dispatch(Call::ConnectionDelete(ConnectionDeleteRequest {
        id: "dream-conn".to_owned(),
    }))
    .await
    .expect("删掉做梦的连接");
    due_again(dir.path());
    host.dream_now().expect("马上整理");
    crate::common::wait_for("第二次做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;
    let runs = wait_runs(dir.path(), 2).await;
    let failed = runs
        .iter()
        .find(|run| run.outcome != "running")
        .expect("失败的那次");
    assert_eq!(failed.outcome, "failed");
    assert_eq!(failed.model, "MiniMax-M2.7", "失败也要记指定模型");
    assert!(
        failed.error.contains("不在 Keyring 里"),
        "失败卡要写原因：{}",
        failed.error
    );
    let failed_report: serde_json::Value =
        serde_json::from_str(&failed.report_json).expect("失败报告 JSON");
    assert_eq!(failed_report["purpose"], "dream");
    assert_eq!(failed_report["model"], "MiniMax-M2.7");
    let card = wait_card(dir.path(), "dream_failed").await;
    assert!(matches!(card.kind, session::EventKind::MemoryCard { .. }));
    // 没有回退成 Kind 的模型再跑一次。
    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 2, "Kind 一轮 + 指定模型那次做梦");
    host.shutdown().await;
}

/// 连接还在、只把指定的模型从可用列表里移除：同一份可用事实判不可用，
/// 失败卡写原因，不发那次后台请求，也不换回 Kind 的模型。
#[tokio::test]
async fn a_specified_dream_model_removed_from_the_connection_fails_without_an_attempt() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&crate::common::text_sse("好")),
            sse(&crate::common::text_sse("整理完了")),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    save_connection(
        dir.path(),
        "custom",
        "MiniMax-M3.1-Flash",
        &server.uri(),
        vec![row("MiniMax-M3.1-Flash")],
    );
    save_connection(
        dir.path(),
        "dream-conn",
        "MiniMax-M2.7",
        &server.uri(),
        vec![row("MiniMax-M2.7")],
    );
    seed_dream(dir.path(), true, 1);
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;
    crate::common::wait_for("启动的做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;
    set_background(
        &host,
        None,
        Some(choice("model", "dream-conn", "MiniMax-M2.7", "high")),
    )
    .await;
    send(&host, "dream-remove-user", "今天先这样").await;
    crate::common::wait_turns(&host, dir.path(), 1).await;
    let runs = wait_runs(dir.path(), 1).await;
    let first = runs
        .iter()
        .find(|run| run.outcome != "running")
        .expect("一次做梦");
    assert_eq!(first.outcome, "done", "{}", first.error);

    host.dispatch(Call::ConnectionUpdate(service::ConnectionUpdateRequest {
        id: "dream-conn".to_owned(),
        endpoint: server.uri(),
        model: "MiniMax-M3.1-Flash".to_owned(),
        preset: None,
        models: Some(vec![row("MiniMax-M3.1-Flash")]),
        auth_header: None,
    }))
    .await
    .expect("改连接");
    let read = read_background(&host).await;
    assert!(
        read.dream
            .problem
            .as_deref()
            .is_some_and(|problem| problem.contains("不在连接 dream-conn 的可用列表里")),
        "读面也写同一份可用事实：{:?}",
        read.dream.problem
    );
    due_again(dir.path());
    host.dream_now().expect("马上整理");
    crate::common::wait_for("第二次做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;
    let runs = wait_runs(dir.path(), 2).await;
    let failed = runs
        .iter()
        .find(|run| run.outcome == "failed")
        .expect("失败的那次");
    assert_eq!(failed.model, "MiniMax-M2.7", "失败也记指定模型");
    assert!(
        failed.error.contains("不在连接 dream-conn 的可用列表里"),
        "失败卡写实际原因：{}",
        failed.error
    );
    let failed_report: serde_json::Value =
        serde_json::from_str(&failed.report_json).expect("失败报告 JSON");
    assert_eq!(failed_report["purpose"], "dream");
    assert_eq!(failed_report["model"], "MiniMax-M2.7");
    // 指定模型那次不能发出去，也不能换成 Kind 的模型顶上。
    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 2, "Kind 一轮 + 指定模型成功那次");
    let models = bodies(&requests)
        .into_iter()
        .map(|body| body["model"].as_str().unwrap_or("").to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        models
            .iter()
            .filter(|model| model.as_str() == "MiniMax-M2.7")
            .count(),
        1,
        "指定的模型只成功发过一次，移除后不再发也不换别的：{models:?}"
    );
    host.shutdown().await;
}

async fn vision_run(
    host: &RootHost,
    server: &MockServer,
    connection: &str,
    model: &str,
) -> serde_json::Value {
    let response = host
        .dispatch(Call::VisionTest(service::VisionTestRequest {
            connection: connection.to_owned(),
            model: model.to_owned(),
        }))
        .await
        .expect("测试看图");
    let service::Response::VisionTest(response) = response else {
        panic!("不是测试看图");
    };
    assert_eq!(response.state, "normal", "{response:?}");
    let requests = server.received_requests().await.expect("请求记录");
    let last = requests.last().expect("看图请求");
    let body: serde_json::Value = serde_json::from_slice(&last.body).expect("看图请求 JSON");
    // 图片和档位分开断言：档位对了不能替图片通过，图片没发出去也不能报正常。
    let content = body["messages"][0]["content"]
        .as_array()
        .expect("看图消息内容");
    let omitted: Vec<&serde_json::Value> = content
        .iter()
        .filter(|block| {
            block["type"] == "text"
                && block["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("image omitted"))
        })
        .collect();
    assert!(omitted.is_empty(), "出站仍是 image omitted 文字：{body}");
    let images: Vec<&serde_json::Value> = content
        .iter()
        .filter(|block| block["type"] == "image")
        .collect();
    assert_eq!(images.len(), 1, "回执 normal 但出站没有图片块：{body}");
    let source = &images[0]["source"];
    assert_eq!(source["type"], "base64", "{body}");
    assert_eq!(source["media_type"], "image/png", "{body}");
    let data = source["data"].as_str().expect("图片 base64");
    let png = base64::engine::general_purpose::STANDARD
        .decode(data)
        .expect("图片 base64 可解");
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "内置 PNG 签名");
    assert_eq!(
        u32::from_be_bytes(png[16..20].try_into().unwrap()),
        16,
        "内置图宽"
    );
    assert_eq!(
        u32::from_be_bytes(png[20..24].try_into().unwrap()),
        16,
        "内置图高"
    );
    body
}

async fn wait_card(data: &Path, kind: &str) -> session::Event {
    let mut found = None;
    crate::common::wait_for("记忆卡", || {
        found = crate::common::read_root_events(data)
            .into_iter()
            .find(|event| {
                matches!(&event.kind, session::EventKind::MemoryCard { kind: got, .. } if got == kind)
            });
        found.is_some()
    })
    .await;
    found.expect("等到了卡")
}

async fn send_image(host: &RootHost, request_id: &str) {
    let put = host
        .dispatch(Call::AttachmentPut(AttachmentPutRequest {
            name: "shot.png".to_owned(),
            // 每次内容不同，附件 id 才不同；同一张图第二次发给的是同一附件，不会重复描述。
            data: base64::engine::general_purpose::STANDARD.encode(format!("png-{request_id}")),
        }))
        .await
        .expect("put");
    let id = serde_json::to_value(&put).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    host.dispatch(Call::Send(SendRequest {
        request_id: request_id.to_owned(),
        content: "看一下".to_owned(),
        delivery: DeliveryMode::FollowUp,
        pastes: Vec::new(),
        attachments: vec![SendAttachment {
            id,
            name: "shot.png".to_owned(),
            bytes: 9,
            mime: Some("image/png".to_owned()),
            sent_as: None,
        }],
        object_refs: Vec::new(),
        quotes: Vec::new(),
        canvas: None,
        result_card: None,
        result_cards: Vec::new(),
        canvases: Vec::new(),
        source: None,
    }))
    .await
    .expect("发图");
}

async fn update_chain(host: &RootHost, rows: Vec<VisionModelRefView>) {
    let response = host
        .dispatch(Call::SettingsUpdate(SettingsUpdateRequest {
            vision_models: Some(rows),
            ..Default::default()
        }))
        .await
        .expect("写看图链");
    let service::Response::SettingsUpdate(_) = response else {
        panic!("不是设置回执");
    };
}

#[tokio::test]
async fn vision_links_use_their_own_effort_and_output_limit() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&crate::common::text_sse("一张图")),
            sse(&crate::common::text_sse("一张图")),
            sse(&crate::common::text_sse("一张图")),
            sse(&crate::common::text_sse("一张图")),
        ]))
        .expect(4)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(
        dir.path(),
        "v1",
        "vision-a",
        &server.uri(),
        vec![vision_row("vision-a", None)],
    );
    save_connection(
        dir.path(),
        "v2",
        "vision-b",
        &server.uri(),
        vec![vision_row("vision-b", Some("none"))],
    );
    service::set_test_vision_outcomes(Vec::new());
    let host = RootHost::open(crate::common::options(dir.path()), DEFAULT_CONTEXT_WINDOW).await;
    // 缺省：low / 1024；实际请求不带思考（上限不超过 2048）。
    update_chain(
        &host,
        vec![VisionModelRefView {
            connection: "v1".to_owned(),
            model: "vision-a".to_owned(),
            ..Default::default()
        }],
    )
    .await;
    let setting = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await
        .expect("读模型设置");
    let service::Response::ModelSettings(setting) = setting else {
        panic!("不是模型设置");
    };
    let link = &setting.vision_models[0];
    assert_eq!(link.effort.as_deref(), Some("low"));
    assert_eq!(link.effort_source, Some(model::resolve::Source::Default));
    assert_eq!(link.max_tokens, Some(1024));
    assert_eq!(
        link.max_tokens_source,
        Some(model::resolve::Source::Default)
    );
    let body = vision_run(&host, &server, "v1", "vision-a").await;
    assert_eq!(body["max_tokens"], 1024);
    assert!(
        body.get("thinking").is_none(),
        "缺省 low/1024 不发思考：{body}"
    );

    // 改 high / 2048：下一次描述用新上限；上限不超过 2048 仍不发思考。
    update_chain(
        &host,
        vec![VisionModelRefView {
            connection: "v1".to_owned(),
            model: "vision-a".to_owned(),
            effort: Some("high".to_owned()),
            max_tokens: Some(2048),
            ..Default::default()
        }],
    )
    .await;
    let body = vision_run(&host, &server, "v1", "vision-a").await;
    assert_eq!(body["max_tokens"], 2048);
    assert!(
        body.get("thinking").is_none(),
        "2048 还不给思考预算：{body}"
    );

    // 上限调到 2048 以上，high 档才真发出去（预算不超过上限减 1024）。
    update_chain(
        &host,
        vec![VisionModelRefView {
            connection: "v1".to_owned(),
            model: "vision-a".to_owned(),
            effort: Some("high".to_owned()),
            max_tokens: Some(4096),
            ..Default::default()
        }],
    )
    .await;
    let body = vision_run(&host, &server, "v1", "vision-a").await;
    assert_eq!(body["max_tokens"], 4096);
    assert_eq!(body["thinking"]["type"], "enabled");
    assert_eq!(body["thinking"]["budget_tokens"], 3072);
    assert_eq!(body["output_config"]["effort"], "high");
    let setting = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await
        .expect("读模型设置");
    let service::Response::ModelSettings(setting) = setting else {
        panic!("不是模型设置");
    };
    let link = &setting.vision_models[0];
    assert_eq!(link.effort.as_deref(), Some("high"));
    assert_eq!(link.effort_source, Some(model::resolve::Source::User));
    assert_eq!(link.max_tokens, Some(4096));
    assert_eq!(link.max_tokens_source, Some(model::resolve::Source::User));

    // 知道不思考的看图模型：不发档，也不发 output_config。
    update_chain(
        &host,
        vec![VisionModelRefView {
            connection: "v2".to_owned(),
            model: "vision-b".to_owned(),
            effort: Some("high".to_owned()),
            max_tokens: Some(4096),
            ..Default::default()
        }],
    )
    .await;
    let body = vision_run(&host, &server, "v2", "vision-b").await;
    assert_eq!(body["max_tokens"], 4096);
    assert!(body.get("thinking").is_none(), "不思考的模型不发档：{body}");
    assert!(body.get("output_config").is_none(), "{body}");
    host.shutdown().await;
}

/// DoD 7：改看图档和输出上限后，下一次「自动描述」真用新值；没改的仍是
/// low/1024。走发图触发的正式自动描述，不是「测试看图」按钮。
#[tokio::test]
async fn vision_automatic_description_uses_changed_effort_and_limit() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(&crate::common::text_sse("看到了")))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(
        dir.path(),
        "custom",
        "MiniMax-M3.1-Flash",
        &server.uri(),
        vec![row("MiniMax-M3.1-Flash")],
    );
    save_connection(
        dir.path(),
        "v1",
        "vision-a",
        &server.uri(),
        vec![vision_row("vision-a", None)],
    );
    save_connection(
        dir.path(),
        "v2",
        "vision-b",
        &server.uri(),
        vec![vision_row("vision-b", None)],
    );
    // 主模型用不支持看图的 deepseek-flash，发图才会触发自动描述（和真实缺省一致）。
    let mut root_options = crate::common::options(dir.path());
    root_options.model.base_url = server.uri();
    let host = crate::common::open(root_options).await;
    update_chain(
        &host,
        vec![VisionModelRefView {
            connection: "v1".to_owned(),
            model: "vision-a".to_owned(),
            ..Default::default()
        }],
    )
    .await;

    // 缺省：自动描述用 low / 1024，不带思考。
    send_image(&host, "auto-default").await;
    crate::common::wait_turns(&host, dir.path(), 1).await;
    let requests = server.received_requests().await.expect("请求记录");
    let first = requests
        .iter()
        .filter_map(|request| serde_json::from_slice::<serde_json::Value>(&request.body).ok())
        .filter(|body| body["model"] == "vision-a")
        .last()
        .expect("自动描述请求");
    assert_eq!(first["max_tokens"], 1024);
    assert!(first.get("thinking").is_none(), "缺省不发思考：{first}");

    // 改成 high / 4096：下一次自动描述用新上限、真发 high 和预算。
    update_chain(
        &host,
        vec![VisionModelRefView {
            connection: "v1".to_owned(),
            model: "vision-a".to_owned(),
            effort: Some("high".to_owned()),
            max_tokens: Some(4096),
            ..Default::default()
        }],
    )
    .await;
    let setting = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await
        .expect("读模型设置");
    let service::Response::ModelSettings(setting) = setting else {
        panic!("不是模型设置");
    };
    assert_eq!(
        setting.vision_models[0].max_tokens,
        Some(4096),
        "读面要看到改后的看图上限"
    );
    assert_eq!(setting.vision_models[0].effort.as_deref(), Some("high"));
    send_image(&host, "auto-changed").await;
    crate::common::wait_turns(&host, dir.path(), 2).await;
    let requests = server.received_requests().await.expect("请求记录");
    let second = requests
        .iter()
        .filter_map(|request| serde_json::from_slice::<serde_json::Value>(&request.body).ok())
        .filter(|body| body["model"] == "vision-a")
        .last()
        .expect("改档后的自动描述请求");
    assert_eq!(second["max_tokens"], 4096, "改后的输出上限真进请求");
    assert_eq!(second["thinking"]["type"], "enabled");
    assert_eq!(second["thinking"]["budget_tokens"], 3072);
    assert_eq!(second["output_config"]["effort"], "high");

    // 换另一个没改过的看图模型：仍是 low / 1024，不被上一个模型的新值带走。
    update_chain(
        &host,
        vec![VisionModelRefView {
            connection: "v2".to_owned(),
            model: "vision-b".to_owned(),
            ..Default::default()
        }],
    )
    .await;
    send_image(&host, "auto-unchanged").await;
    crate::common::wait_turns(&host, dir.path(), 3).await;
    let requests = server.received_requests().await.expect("请求记录");
    let third = requests
        .iter()
        .filter_map(|request| serde_json::from_slice::<serde_json::Value>(&request.body).ok())
        .filter(|body| body["model"] == "vision-b")
        .last()
        .expect("未改模型的自动描述请求");
    assert_eq!(third["max_tokens"], 1024);
    assert!(third.get("thinking").is_none(), "没改的仍不发思考：{third}");

    let seen: Vec<(String, Option<String>)> = crate::common::read_root_events(dir.path())
        .into_iter()
        .filter_map(|event| match &event.kind {
            session::EventKind::BackgroundUsage {
                purpose,
                model,
                effort,
                ..
            } if purpose == "vision" => Some((model.clone(), effort.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            ("vision-a".to_owned(), Some("none".to_owned())),
            ("vision-a".to_owned(), Some("high".to_owned())),
            ("vision-b".to_owned(), Some("none".to_owned())),
        ],
        "三次自动描述各记自己的实际模型和实发档：1024 上限时不发思考，档是 none"
    );
    host.shutdown().await;
}

/// 看图自动描述的花费算进触发它的会话；会话统计和监控读同一份日志。
/// 缺价时只标未知，不写 0——主模型没有连接价，看图这一段有用户价，正好分开看。
#[tokio::test]
async fn a_vision_description_counts_in_the_triggering_session_and_monitor() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&crate::common::text_sse("红色按钮在右上角")),
            sse(&crate::common::text_sse("看到了")),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let monitor = monitor::Monitor::open(dir.path()).expect("ops");
    let ops_path = monitor.path();
    let mut options = crate::common::options(dir.path());
    options.model.base_url = server.uri();
    let host = crate::common::open(options).await;
    host.dispatch(Call::ConnectionSave(service::ConnectionSaveRequest {
        id: "vision".to_owned(),
        name: "Vision".to_owned(),
        model: "vision-model".to_owned(),
        endpoint: server.uri(),
        api_key: "test-key".to_owned(),
        preset: Some("custom".to_owned()),
        models: Some(vec![ModelRow {
            input: Some(vec!["text".to_owned(), "image".to_owned()]),
            price_input: Some(2.0),
            ..vision_row("vision-model", None)
        }]),
        auth_header: None,
    }))
    .await
    .expect("保存看图连接");
    update_chain(
        &host,
        vec![VisionModelRefView {
            connection: "vision".to_owned(),
            model: "vision-model".to_owned(),
            ..Default::default()
        }],
    )
    .await;
    let put = host
        .dispatch(Call::AttachmentPut(AttachmentPutRequest {
            name: "shot.png".to_owned(),
            data: "cG5nLWJ5dGVz".to_owned(),
        }))
        .await
        .expect("put");
    let id = serde_json::to_value(&put).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    host.dispatch(Call::Send(SendRequest {
        request_id: "vision-cost".to_owned(),
        content: "看一下".to_owned(),
        delivery: DeliveryMode::FollowUp,
        pastes: Vec::new(),
        attachments: vec![SendAttachment {
            id: id.clone(),
            name: "shot.png".to_owned(),
            bytes: 9,
            mime: Some("image/png".to_owned()),
            sent_as: None,
        }],
        object_refs: Vec::new(),
        quotes: Vec::new(),
        canvas: None,
        result_card: None,
        result_cards: Vec::new(),
        canvases: Vec::new(),
        source: None,
    }))
    .await
    .expect("发图");
    let events = crate::common::wait_turns(&host, dir.path(), 1).await;
    let background = events
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::BackgroundUsage {
                purpose,
                connection,
                model,
                effort,
                usage,
                ..
            } if purpose == "vision" => Some((
                connection.clone(),
                model.clone(),
                effort.clone(),
                usage.clone(),
            )),
            _ => None,
        })
        .expect("看图自动描述要记一条后台用量");
    assert_eq!(background.0, "vision");
    assert_eq!(background.1, "vision-model");
    assert_eq!(
        background.2.as_deref(),
        Some("none"),
        "缺省 1024 不发思考：实发档不是配置里的 low"
    );
    let expected = (50.0 * 2.0 + 3.0 * 2.0) / 1e6;

    let status = host
        .dispatch(Call::Status(StatusRequest {}))
        .await
        .expect("状态");
    let service::Response::Status(status) = status else {
        panic!("不是状态");
    };
    let stats = status.stats.expect("根会话统计");
    // 看图这一段按 vision 连接的用户价；主模型没有 Keyring 连接价，只标 unknown。
    assert_eq!(stats.input_tokens, 100, "看图 + 主模型各 50");
    assert_eq!(stats.output_tokens, 6);
    assert!(
        (stats.cost_usd.unwrap_or_default() - expected).abs() < 1e-12,
        "会话统计要含看图这一段：{stats:?}"
    );
    assert!(
        stats.unpriced,
        "主模型没有连接价，合计标 unknown：{stats:?}"
    );

    let snapshot = host
        .dispatch(Call::MonitorSnapshot(MonitorSnapshotRequest {
            range: MonitorRange::Month,
            timezone: "UTC".to_owned(),
        }))
        .await
        .expect("监控");
    let service::Response::MonitorSnapshot(snapshot) = snapshot else {
        panic!("不是监控");
    };
    let row = snapshot
        .models
        .iter()
        .find(|row| row.key == "vision-model")
        .expect("看图模型一行");
    assert!(!row.is_dream);
    assert_eq!(row.requests, 1);
    assert!((row.cost_usd.unwrap() - expected).abs() < 1e-12, "{row:?}");
    assert!(
        snapshot
            .days
            .iter()
            .filter_map(|day| day.groups.iter().find(|group| group.label == "Kind 对话"))
            .any(|group| (group.cost_usd.unwrap_or_default() - expected).abs() < 1e-12),
        "每日 Kind 组要含看图这一段：{:?}",
        snapshot.days
    );
    host.shutdown().await;
    monitor.shutdown();
    let log = std::fs::read_to_string(&ops_path).expect("运维日志");
    let line = log
        .lines()
        .find(|line| line.contains("aios.background.vision"))
        .expect("vision 运维日志");
    for needle in ["vision-model", "\"none\"", "aios.background.purpose"] {
        assert!(line.contains(needle), "{needle} 不在：{line}");
    }
}

/// 做梦挂在每次记录上；记忆页那次的花费和监控「做梦」一行/一组同源同数，
/// 当天合计/全站环只算一次。
#[tokio::test]
async fn a_dream_run_carries_its_cost_and_the_monitor_dream_row_matches_it() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&crate::common::text_sse("好")),
            sse(&crate::common::text_sse("整理完了")),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let monitor = monitor::Monitor::open(dir.path()).expect("ops");
    let ops_path = monitor.path();
    save_connection(
        dir.path(),
        "dream-conn",
        "MiniMax-M2.7",
        &server.uri(),
        vec![ModelRow {
            price_input: Some(2.0),
            ..row("MiniMax-M2.7")
        }],
    );
    seed_dream(dir.path(), true, 1);
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;
    crate::common::wait_for("启动的做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;
    set_background(
        &host,
        None,
        Some(choice("model", "dream-conn", "MiniMax-M2.7", "high")),
    )
    .await;
    send(&host, "dream-cost-user", "今天先这样").await;
    crate::common::wait_turns(&host, dir.path(), 1).await;
    let run = wait_runs(dir.path(), 1)
        .await
        .into_iter()
        .find(|run| run.outcome != "running")
        .expect("一次做梦");
    assert_eq!(run.outcome, "done", "{}", run.error);
    assert_eq!(run.model, "MiniMax-M2.7");
    let report: serde_json::Value = serde_json::from_str(&run.report_json).expect("报告");
    assert_eq!(report["effort"], "high", "记录要有实际档：{report}");
    let usage: model::Usage = serde_json::from_str(&run.usage_json).expect("用量");
    let expected =
        (usage.input_tokens.unwrap_or(0) + usage.output_tokens.unwrap_or(0)) as f64 * 2.0 / 1e6;
    assert!(expected > 0.0, "做梦请求要有用量：{usage:?}");

    let memory = host
        .dispatch(Call::MemoryRead(service::MemoryReadRequest::default()))
        .await
        .expect("记忆页");
    let service::Response::MemoryRead(memory) = memory else {
        panic!("不是记忆页");
    };
    let view = memory
        .dream
        .runs
        .iter()
        .find(|view| view.id == run.id)
        .expect("记忆页这次做梦");
    assert_eq!(view.model, "MiniMax-M2.7");
    assert_eq!(view.effort, "high");
    assert!(
        (view.cost_usd.unwrap_or_default() - expected).abs() < 1e-12,
        "记录花费：{view:?}"
    );
    assert!(!view.unpriced);

    let snapshot = host
        .dispatch(Call::MonitorSnapshot(MonitorSnapshotRequest {
            range: MonitorRange::Month,
            timezone: "UTC".to_owned(),
        }))
        .await
        .expect("监控");
    let service::Response::MonitorSnapshot(snapshot) = snapshot else {
        panic!("不是监控");
    };
    let row = snapshot
        .models
        .iter()
        .find(|row| row.is_dream)
        .expect("模型排行里的做梦行");
    assert_eq!(row.key, "MiniMax-M2.7");
    assert_eq!(row.usage_kind.as_deref(), Some("dream"));
    assert!((row.cost_usd.unwrap_or_default() - expected).abs() < 1e-12);
    let dream_day = snapshot
        .days
        .iter()
        .find(|day| day.groups.iter().any(|group| group.is_dream))
        .expect("每日柱里的做梦组");
    let group = dream_day
        .groups
        .iter()
        .find(|group| group.is_dream)
        .unwrap();
    assert_eq!(group.label, "做梦");
    assert!((group.cost_usd.unwrap_or_default() - expected).abs() < 1e-12);
    assert!((dream_day.cost_usd.unwrap_or_default() - expected).abs() < 1e-12);
    assert!((snapshot.rings.cost_usd.unwrap_or_default() - expected).abs() < 1e-12);
    let dream_rows: f64 = snapshot
        .models
        .iter()
        .filter(|row| row.is_dream)
        .filter_map(|row| row.cost_usd)
        .sum();
    assert!(
        (dream_rows - expected).abs() < 1e-12,
        "做梦只算一次，行合计和记录相同"
    );
    host.shutdown().await;
    monitor.shutdown();
    let log = std::fs::read_to_string(&ops_path).expect("运维日志");
    let line = log
        .lines()
        .find(|line| line.contains("aios.background.dream"))
        .expect("dream 运维日志");
    for needle in ["MiniMax-M2.7", "\"high\"", "aios.background.purpose"] {
        assert!(line.contains(needle), "{needle} 不在：{line}");
    }
}

/// 看图没有价格时只标 unknown，不把这一段写成 0；会话和监控同一口径。
#[tokio::test]
async fn a_vision_without_a_price_stays_unknown_not_zero() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&crate::common::text_sse("一张图")),
            sse(&crate::common::text_sse("看到了")),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let mut options = crate::common::options(dir.path());
    options.model.base_url = server.uri();
    let host = crate::common::open(options).await;
    host.dispatch(Call::ConnectionSave(service::ConnectionSaveRequest {
        id: "vision".to_owned(),
        name: "Vision".to_owned(),
        model: "vision-model".to_owned(),
        endpoint: server.uri(),
        api_key: "test-key".to_owned(),
        preset: Some("custom".to_owned()),
        models: Some(vec![vision_row("vision-model", None)]),
        auth_header: None,
    }))
    .await
    .expect("保存看图连接");
    update_chain(
        &host,
        vec![VisionModelRefView {
            connection: "vision".to_owned(),
            model: "vision-model".to_owned(),
            ..Default::default()
        }],
    )
    .await;
    let put = host
        .dispatch(Call::AttachmentPut(AttachmentPutRequest {
            name: "shot.png".to_owned(),
            data: "cG5nLWJ5dGVz".to_owned(),
        }))
        .await
        .expect("put");
    let id = serde_json::to_value(&put).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    host.dispatch(Call::Send(SendRequest {
        request_id: "vision-no-price".to_owned(),
        content: "看一下".to_owned(),
        delivery: DeliveryMode::FollowUp,
        pastes: Vec::new(),
        attachments: vec![SendAttachment {
            id,
            name: "shot.png".to_owned(),
            bytes: 9,
            mime: Some("image/png".to_owned()),
            sent_as: None,
        }],
        object_refs: Vec::new(),
        quotes: Vec::new(),
        canvas: None,
        result_card: None,
        result_cards: Vec::new(),
        canvases: Vec::new(),
        source: None,
    }))
    .await
    .expect("发图");
    crate::common::wait_turns(&host, dir.path(), 1).await;
    let status = host
        .dispatch(Call::Status(StatusRequest {}))
        .await
        .expect("状态");
    let service::Response::Status(status) = status else {
        panic!("不是状态");
    };
    let stats = status.stats.expect("根会话统计");
    assert_eq!(stats.cost_usd, None, "缺价不写 0");
    assert!(stats.unpriced, "缺价要标 unknown：{stats:?}");
    let snapshot = host
        .dispatch(Call::MonitorSnapshot(MonitorSnapshotRequest {
            range: MonitorRange::Month,
            timezone: "UTC".to_owned(),
        }))
        .await
        .expect("监控");
    let service::Response::MonitorSnapshot(snapshot) = snapshot else {
        panic!("不是监控");
    };
    let row = snapshot
        .models
        .iter()
        .find(|row| row.key == "vision-model")
        .expect("看图模型一行");
    assert_eq!(row.cost_usd, None, "监控也标 unknown，不补 0");
    assert!(row.unpriced);
    host.shutdown().await;
}

/// 压缩的运维日志写用途和实际模型/档（跟着对话时也要有）。
#[tokio::test]
async fn compaction_ops_log_has_purpose_and_the_actual_model_and_effort() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&crate::common::text_sse("第一轮")),
            sse(&crate::common::text_sse("日记：先给结论")),
            sse(&crate::common::text_sse("压缩摘要")),
            sse(&crate::common::text_sse("第二轮")),
        ]))
        .expect(4)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let monitor = monitor::Monitor::open(dir.path()).expect("ops");
    let ops_path = monitor.path();
    save_connection(
        dir.path(),
        "custom",
        "MiniMax-M3.1-Flash",
        &server.uri(),
        vec![row("MiniMax-M3.1-Flash")],
    );
    let mut options = options(dir.path(), &server.uri());
    options.config.compaction_retain_ratio = 0.05;
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    send(
        &host,
        "early",
        &format!("EARLY-BIG {}", "x".repeat(200_000)),
    )
    .await;
    crate::common::wait_turns(&host, dir.path(), 1).await;
    shrink_window(&host).await;
    send(&host, "after", "AFTER-SHRINK").await;
    crate::common::wait_turns(&host, dir.path(), 2).await;
    host.shutdown().await;
    monitor.shutdown();
    let log = std::fs::read_to_string(&ops_path).expect("运维日志");
    let line = log
        .lines()
        .find(|line| line.contains("aios.background.compaction"))
        .expect("compaction 运维日志");
    for needle in [
        "MiniMax-M3.1-Flash",
        "\"medium\"",
        "aios.background.purpose",
    ] {
        assert!(line.contains(needle), "{needle} 不在：{line}");
    }
}

fn priced_row(id: &str, input_micros: f64, output_micros: f64) -> ModelRow {
    ModelRow {
        price_input: Some(input_micros),
        price_output: Some(output_micros),
        ..row(id)
    }
}

/// 同名模型的两条连接价格不同：做梦记录实际用的连接，记忆页和监控都按那条连接算，
/// 不从「后来还有哪些连接」里挑第一个同名模型。
#[tokio::test]
async fn a_dream_run_is_priced_by_the_connection_it_actually_used() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(&crate::common::text_sse("整理完了")))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(
        dir.path(),
        "dream-a",
        "MiniMax-M2.7",
        &server.uri(),
        vec![priced_row("MiniMax-M2.7", 2.0, 3.0)],
    );
    save_connection(
        dir.path(),
        "dream-b",
        "MiniMax-M2.7",
        &server.uri(),
        vec![priced_row("MiniMax-M2.7", 10.0, 30.0)],
    );
    seed_dream(dir.path(), true, 1);
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;
    crate::common::wait_for("启动的做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;
    set_background(
        &host,
        None,
        Some(choice("model", "dream-b", "MiniMax-M2.7", "high")),
    )
    .await;

    assert_eq!(host.dream_now().expect("马上整理"), "开始整理");
    crate::common::wait_for("做梦检查收尾", || host.dream_checks_settled()).await;
    let runs = wait_runs(dir.path(), 1).await;
    let run = runs
        .iter()
        .find(|run| run.outcome != "running")
        .expect("一次做梦");
    assert_eq!(run.outcome, "done", "{}", run.error);

    let report: serde_json::Value =
        serde_json::from_str(&run.report_json).expect("做梦报告是 JSON");
    assert_eq!(
        report["connection"], "dream-b",
        "做梦记录要存实际用的连接：{}",
        run.report_json
    );
    let usage: model::Usage = serde_json::from_str(&run.usage_json).expect("做梦用量");
    let expected = (usage.input_tokens.unwrap_or(0) as f64 * 10.0
        + usage.output_tokens.unwrap_or(0) as f64 * 30.0)
        / 1_000_000.0;
    let first_connection_price = (usage.input_tokens.unwrap_or(0) as f64 * 2.0
        + usage.output_tokens.unwrap_or(0) as f64 * 3.0)
        / 1_000_000.0;
    assert!(expected > first_connection_price, "两条连接价格要能区分");

    // 记忆页：同一条做梦记录的花费。
    let read = host
        .dispatch(Call::MemoryRead(service::MemoryReadRequest::default()))
        .await
        .expect("读记忆页");
    let service::Response::MemoryRead(read) = read else {
        panic!("不是记忆页读");
    };
    let page_run = read
        .dream
        .runs
        .iter()
        .find(|item| item.id == run.id)
        .expect("记忆页有这次做梦");
    let page_cost = page_run.cost_usd.expect("记忆页有价格");
    assert!(
        (page_cost - expected).abs() < 1e-9,
        "记忆页按实际连接 dream-b 计价：{page_cost} != {expected}"
    );
    assert!(
        (page_cost - first_connection_price).abs() > 1e-9,
        "不能按第一条同名模型的连接计价"
    );

    // 监控页：做梦那一行是同一个数。
    let snapshot = host
        .dispatch(Call::MonitorSnapshot(MonitorSnapshotRequest {
            range: MonitorRange::Today,
            timezone: "Asia/Shanghai".to_owned(),
        }))
        .await
        .expect("监控快照");
    let service::Response::MonitorSnapshot(snapshot) = snapshot else {
        panic!("不是监控快照");
    };
    let row = snapshot
        .models
        .iter()
        .find(|row| row.is_dream)
        .expect("监控有做梦一行");
    let monitor_cost = row.cost_usd.expect("监控有价格");
    assert!(
        (monitor_cost - expected).abs() < 1e-9,
        "监控按实际连接 dream-b 计价：{monitor_cost} != {expected}"
    );
    host.shutdown().await;
}

fn sse_event(event: &str, data: serde_json::Value) -> String {
    format!("event: {event}\ndata: {data}\n\n")
}

/// 一次工具调用、带用量的 SSE：做梦第一步正常结束（有量），后续请求再失败。
fn dream_tool_call_sse(id: &str, name: &str) -> String {
    let mut body = String::new();
    body.push_str(&sse_event(
        "message_start",
        serde_json::json!({
            "type": "message_start",
            "message": {
                "id": "msg-dream-tool",
                "type": "message",
                "role": "assistant",
                "model": "MiniMax-M2.7",
                "content": [],
                "usage": {"input_tokens": 10, "output_tokens": 1}
            }
        }),
    ));
    body.push_str(&sse_event(
        "content_block_start",
        serde_json::json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}
        }),
    ));
    body.push_str(&sse_event(
        "content_block_delta",
        serde_json::json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "input_json_delta", "partial_json": "{}"}
        }),
    ));
    body.push_str(&sse_event(
        "content_block_stop",
        serde_json::json!({"type": "content_block_stop", "index": 0}),
    ));
    body.push_str(&sse_event(
        "message_delta",
        serde_json::json!({
            "type": "message_delta",
            "delta": {"stop_reason": "tool_use"},
            "usage": {"output_tokens": 1}
        }),
    ));
    body.push_str(&sse_event(
        "message_stop",
        serde_json::json!({"type": "message_stop"}),
    ));
    body
}

/// 看图只报用量、没有正文的 SSE：自动描述会失败，但这次请求已经花了钱。
fn vision_usage_only_sse() -> String {
    let mut body = String::new();
    body.push_str(&sse_event(
        "message_start",
        serde_json::json!({
            "type": "message_start",
            "message": {
                "id": "msg-vision-empty",
                "type": "message",
                "role": "assistant",
                "model": "vision-model",
                "content": [],
                "usage": {"input_tokens": 50, "output_tokens": 3}
            }
        }),
    ));
    body.push_str(&sse_event(
        "content_block_start",
        serde_json::json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "thinking", "thinking": ""}
        }),
    ));
    body.push_str(&sse_event(
        "content_block_delta",
        serde_json::json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "thinking_delta", "thinking": "想一想"}
        }),
    ));
    body.push_str(&sse_event(
        "content_block_stop",
        serde_json::json!({"type": "content_block_stop", "index": 0}),
    ));
    body.push_str(&sse_event(
        "message_delta",
        serde_json::json!({
            "type": "message_delta",
            "delta": {"stop_reason": "end_turn"},
            "usage": {"output_tokens": 3}
        }),
    ));
    body.push_str(&sse_event(
        "message_stop",
        serde_json::json!({"type": "message_stop"}),
    ));
    body
}

/// 零内容块、只报用量的 SSE：适配器先交 usage 帧，再报 EMPTY_RESPONSE。
fn vision_empty_content_sse() -> String {
    let mut body = String::new();
    body.push_str(&sse_event(
        "message_start",
        serde_json::json!({
            "type": "message_start",
            "message": {
                "id": "msg-vision-empty-content",
                "type": "message",
                "role": "assistant",
                "model": "vision-model",
                "content": [],
                "usage": {"input_tokens": 50, "output_tokens": 1}
            }
        }),
    ));
    body.push_str(&sse_event(
        "message_delta",
        serde_json::json!({
            "type": "message_delta",
            "delta": {"stop_reason": "end_turn"},
            "usage": {"output_tokens": 3}
        }),
    ));
    body.push_str(&sse_event(
        "message_stop",
        serde_json::json!({"type": "message_stop"}),
    ));
    body
}

/// 看图回包一个内容块都没有、但厂商报了用量：这笔已经发生，失败也要入账。
#[tokio::test]
async fn a_vision_reply_without_content_blocks_keeps_the_reported_usage() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&vision_empty_content_sse()),
            sse(&crate::common::text_sse("看到了")),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let mut options = crate::common::options(dir.path());
    options.model.base_url = server.uri();
    let host = crate::common::open(options).await;
    host.dispatch(Call::ConnectionSave(service::ConnectionSaveRequest {
        id: "vision".to_owned(),
        name: "Vision".to_owned(),
        model: "vision-model".to_owned(),
        endpoint: server.uri(),
        api_key: "test-key".to_owned(),
        preset: Some("custom".to_owned()),
        models: Some(vec![ModelRow {
            input: Some(vec!["text".to_owned(), "image".to_owned()]),
            price_input: Some(2.0),
            ..vision_row("vision-model", None)
        }]),
        auth_header: None,
    }))
    .await
    .expect("保存看图连接");
    update_chain(
        &host,
        vec![VisionModelRefView {
            connection: "vision".to_owned(),
            model: "vision-model".to_owned(),
            ..Default::default()
        }],
    )
    .await;
    let put = host
        .dispatch(Call::AttachmentPut(AttachmentPutRequest {
            name: "shot.png".to_owned(),
            data: "cG5nLWJ5dGVz".to_owned(),
        }))
        .await
        .expect("put");
    let id = serde_json::to_value(&put).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    host.dispatch(Call::Send(SendRequest {
        request_id: "vision-empty-content".to_owned(),
        content: "看一下".to_owned(),
        delivery: DeliveryMode::FollowUp,
        pastes: Vec::new(),
        attachments: vec![SendAttachment {
            id,
            name: "shot.png".to_owned(),
            bytes: 9,
            mime: Some("image/png".to_owned()),
            sent_as: None,
        }],
        object_refs: Vec::new(),
        quotes: Vec::new(),
        canvas: None,
        result_card: None,
        result_cards: Vec::new(),
        canvases: Vec::new(),
        source: None,
    }))
    .await
    .expect("发图");
    let events = crate::common::wait_turns(&host, dir.path(), 1).await;
    let background = events
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::BackgroundUsage {
                purpose,
                connection,
                model,
                effort,
                usage,
            } if purpose == "vision" => Some((
                connection.clone(),
                model.clone(),
                effort.clone(),
                usage.clone(),
            )),
            _ => None,
        })
        .expect("零内容块但已报用量也要入账");
    assert_eq!(background.0, "vision");
    assert_eq!(background.1, "vision-model");
    assert_eq!(background.3.input_tokens, Some(50));
    assert_eq!(background.3.output_tokens, Some(3));

    let status = host
        .dispatch(Call::Status(StatusRequest {}))
        .await
        .expect("状态");
    let service::Response::Status(status) = status else {
        panic!("不是状态");
    };
    let stats = status.stats.expect("根会话统计");
    let expected = (50.0 * 2.0 + 3.0 * 2.0) / 1_000_000.0;
    assert!(
        (stats.cost_usd.unwrap_or_default() - expected).abs() < 1e-12,
        "零内容块失败前的用量按字面价算：{:?}",
        stats.cost_usd
    );
    host.shutdown().await;
}

/// 看图自动描述失败但厂商已报用量：失败旁注照实写，用量仍记进触发它的会话。
#[tokio::test]
async fn a_failed_vision_description_keeps_the_usage_it_reported() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&vision_usage_only_sse()),
            sse(&crate::common::text_sse("看到了")),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let mut options = crate::common::options(dir.path());
    options.model.base_url = server.uri();
    let host = crate::common::open(options).await;
    host.dispatch(Call::ConnectionSave(service::ConnectionSaveRequest {
        id: "vision".to_owned(),
        name: "Vision".to_owned(),
        model: "vision-model".to_owned(),
        endpoint: server.uri(),
        api_key: "test-key".to_owned(),
        preset: Some("custom".to_owned()),
        models: Some(vec![ModelRow {
            input: Some(vec!["text".to_owned(), "image".to_owned()]),
            price_input: Some(2.0),
            ..vision_row("vision-model", None)
        }]),
        auth_header: None,
    }))
    .await
    .expect("保存看图连接");
    update_chain(
        &host,
        vec![VisionModelRefView {
            connection: "vision".to_owned(),
            model: "vision-model".to_owned(),
            ..Default::default()
        }],
    )
    .await;
    let put = host
        .dispatch(Call::AttachmentPut(AttachmentPutRequest {
            name: "shot.png".to_owned(),
            data: "cG5nLWJ5dGVz".to_owned(),
        }))
        .await
        .expect("put");
    let id = serde_json::to_value(&put).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    host.dispatch(Call::Send(SendRequest {
        request_id: "vision-failed-usage".to_owned(),
        content: "看一下".to_owned(),
        delivery: DeliveryMode::FollowUp,
        pastes: Vec::new(),
        attachments: vec![SendAttachment {
            id,
            name: "shot.png".to_owned(),
            bytes: 9,
            mime: Some("image/png".to_owned()),
            sent_as: None,
        }],
        object_refs: Vec::new(),
        quotes: Vec::new(),
        canvas: None,
        result_card: None,
        result_cards: Vec::new(),
        canvases: Vec::new(),
        source: None,
    }))
    .await
    .expect("发图");
    let events = crate::common::wait_turns(&host, dir.path(), 1).await;
    let background = events
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::BackgroundUsage {
                purpose,
                connection,
                model,
                effort,
                usage,
            } if purpose == "vision" => Some((
                connection.clone(),
                model.clone(),
                effort.clone(),
                usage.clone(),
            )),
            _ => None,
        })
        .expect("失败前已收到的看图用量要入账");
    assert_eq!(background.0, "vision", "用实际连接记账");
    assert_eq!(background.1, "vision-model");
    assert_eq!(
        background.2.as_deref(),
        Some("none"),
        "1024 上限不发思考：实发档不是配置里的 low"
    );
    assert_eq!(background.3.input_tokens, Some(50));
    assert_eq!(background.3.output_tokens, Some(3));

    let status = host
        .dispatch(Call::Status(StatusRequest {}))
        .await
        .expect("状态");
    let service::Response::Status(status) = status else {
        panic!("不是状态");
    };
    let stats = status.stats.expect("根会话统计");
    let expected = (50.0 * 2.0 + 3.0 * 2.0) / 1_000_000.0;
    assert!(
        (stats.cost_usd.unwrap_or_default() - expected).abs() < 1e-12,
        "失败前已收到的看图用量按字面价算：{:?}",
        stats.cost_usd
    );
    host.shutdown().await;
}

/// 做梦的一次工具调用，参数由调用方给（用来把上下文撑过压缩阈值）。
fn dream_tool_call_with_args(id: &str, name: &str, arguments: &str) -> String {
    let mut body = String::new();
    body.push_str(&sse_event(
        "message_start",
        serde_json::json!({
            "type": "message_start",
            "message": {
                "id": "msg-dream-compact",
                "type": "message",
                "role": "assistant",
                "model": "MiniMax-M2.7",
                "content": [],
                "usage": {"input_tokens": 10, "output_tokens": 1}
            }
        }),
    ));
    body.push_str(&sse_event(
        "content_block_start",
        serde_json::json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}
        }),
    ));
    body.push_str(&sse_event(
        "content_block_delta",
        serde_json::json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "input_json_delta", "partial_json": arguments}
        }),
    ));
    body.push_str(&sse_event(
        "content_block_stop",
        serde_json::json!({"type": "content_block_stop", "index": 0}),
    ));
    body.push_str(&sse_event(
        "message_delta",
        serde_json::json!({
            "type": "message_delta",
            "delta": {"stop_reason": "tool_use"},
            "usage": {"output_tokens": 1}
        }),
    ));
    body.push_str(&sse_event(
        "message_stop",
        serde_json::json!({"type": "message_stop"}),
    ));
    body
}

/// 做梦自己的会话也会自动压缩：摘要请求的用量要进这次做梦的同一份账，不能只算
/// assistant/message 而漏掉已经落盘的 compaction/summary。
#[tokio::test]
async fn a_dream_summary_request_is_accounted_in_its_own_run() {
    let server = MockServer::start().await;
    let summary = sse(&crate::common::text_sse("压缩摘要"));
    let tool_call = sse(&dream_tool_call_with_args(
        "call-dream-tool",
        "memory_search",
        &serde_json::json!({"query": "x".repeat(60_000)}).to_string(),
    ));
    let final_text = sse(&crate::common::text_sse("整理完了"));
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            tool_call,
            summary.clone(),
            summary.clone(),
            final_text.clone(),
            final_text,
        ]))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let mut row = priced_row("MiniMax-M2.7", 2.0, 3.0);
    row.context_window = Some(8_000);
    save_connection(
        dir.path(),
        "dream-compact",
        "MiniMax-M2.7",
        &server.uri(),
        vec![row],
    );
    seed_dream(dir.path(), true, 1);
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;
    crate::common::wait_for("启动的做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;
    set_background(
        &host,
        None,
        Some(choice("model", "dream-compact", "MiniMax-M2.7", "high")),
    )
    .await;
    assert_eq!(host.dream_now().expect("马上整理"), "开始整理");
    crate::common::wait_for("做梦检查收尾", || host.dream_checks_settled()).await;

    let runs = wait_runs(dir.path(), 1).await;
    let run = runs
        .iter()
        .find(|run| run.outcome != "running")
        .expect("一次做梦");
    assert_eq!(run.outcome, "done", "{}", run.error);
    let report: serde_json::Value =
        serde_json::from_str(&run.report_json).expect("做梦报告是 JSON");
    let session_id = report["session_id"].as_str().expect("会话 id");
    let session_id = session::SessionId::parse(session_id).expect("会话 id 合法");
    let events = session::SessionStore::open_read_only(dir.path(), &session_id)
        .expect("读做梦会话")
        .events()
        .to_vec();
    let summaries: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            session::EventKind::CompactionSummary {
                connection,
                model,
                usage,
                ..
            } => Some((connection.clone(), model.clone(), usage.clone())),
            _ => None,
        })
        .collect();
    assert!(!summaries.is_empty(), "做梦会话应真的压缩过");
    for (connection, model, usage) in &summaries {
        assert_eq!(
            connection.as_deref(),
            Some("dream-compact"),
            "摘要记实际做梦连接"
        );
        assert_eq!(model, "MiniMax-M2.7");
        assert!(usage.as_ref().is_some_and(|usage| !usage.is_empty()));
    }

    // 独立从事件里加总每一笔已报用量（主消息、失败尝试、摘要/失败摘要），
    // 再与记录的 usage_json 对；只算 assistant/message 会少掉摘要那几笔。
    let (input, output, requests) = dream_usage_totals(&events);
    let recorded: model::Usage = serde_json::from_str(&run.usage_json).expect("用量 JSON");
    assert_eq!(recorded.input_tokens, Some(input), "摘要用量要进本次做梦账");
    assert_eq!(recorded.output_tokens, Some(output));
    let entries = report["usageEntries"].as_array().expect("逐笔用量条目");
    assert_eq!(entries.len(), requests, "每一笔已报用量一条，不合并成一条");
    for entry in entries {
        assert_eq!(entry["connection"], "dream-compact");
        assert_eq!(entry["model"], "MiniMax-M2.7");
    }

    let expected = (input as f64 * 2.0 + output as f64 * 3.0) / 1_000_000.0;
    let read = host
        .dispatch(Call::MemoryRead(service::MemoryReadRequest::default()))
        .await
        .expect("读记忆页");
    let service::Response::MemoryRead(read) = read else {
        panic!("不是记忆页读");
    };
    let page_run = read
        .dream
        .runs
        .iter()
        .find(|item| item.id == run.id)
        .expect("记忆页有这次做梦");
    assert!(
        (page_run.cost_usd.expect("有价") - expected).abs() < 1e-9,
        "记忆页包含摘要这一笔：{:?} != {expected}",
        page_run.cost_usd
    );
    let snapshot = host
        .dispatch(Call::MonitorSnapshot(MonitorSnapshotRequest {
            range: MonitorRange::Today,
            timezone: "Asia/Shanghai".to_owned(),
        }))
        .await
        .expect("监控快照");
    let service::Response::MonitorSnapshot(snapshot) = snapshot else {
        panic!("不是监控快照");
    };
    let row = snapshot
        .models
        .iter()
        .find(|row| row.is_dream)
        .expect("监控有做梦一行");
    assert!(
        (row.cost_usd.expect("有价") - expected).abs() < 1e-9,
        "监控同一份记录、同样包含摘要：{:?} != {expected}",
        row.cost_usd
    );
    host.shutdown().await;
}

fn dream_usage_totals(events: &[session::Event]) -> (u64, u64, usize) {
    let mut input = 0_u64;
    let mut output = 0_u64;
    let mut requests = 0_usize;
    let mut add = |usage: &model::Usage| {
        if usage.is_empty() {
            return;
        }
        requests += 1;
        input = input.saturating_add(usage.input_tokens.unwrap_or(0));
        output = output.saturating_add(usage.output_tokens.unwrap_or(0));
    };
    for event in events {
        match &event.kind {
            session::EventKind::AssistantMessage { usage, .. } => {
                if let Some(usage) = usage {
                    add(usage);
                }
            }
            session::EventKind::AssistantAttempt { stream, .. } => {
                let mut reported = model::Usage::default();
                for record in stream {
                    let model::AssistantStreamRecord::Chunk {
                        chunk: model::StreamChunk::Usage { usage },
                        ..
                    } = record
                    else {
                        continue;
                    };
                    reported.input_tokens = match (reported.input_tokens, usage.input_tokens) {
                        (Some(left), Some(right)) => Some(left.saturating_add(right)),
                        (left, right) => left.or(right),
                    };
                    reported.output_tokens = match (reported.output_tokens, usage.output_tokens) {
                        (Some(left), Some(right)) => Some(left.saturating_add(right)),
                        (left, right) => left.or(right),
                    };
                }
                if !reported.is_empty() {
                    add(&reported);
                }
            }
            session::EventKind::CompactionSummary { usage, .. } => {
                if let Some(usage) = usage {
                    add(usage);
                }
            }
            session::EventKind::BackgroundUsage { usage, .. } => add(usage),
            _ => {}
        }
    }
    (input, output, requests)
}

/// 做梦的请求零内容块、但厂商每次重试都报了用量：整条重试链的用量都要进这次做梦的账。
#[tokio::test]
async fn a_dream_with_no_content_blocks_keeps_every_retried_usage() {
    let server = MockServer::start().await;
    let empty = sse(&vision_empty_content_sse());
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            empty.clone(),
            empty.clone(),
            empty.clone(),
            empty.clone(),
            empty.clone(),
            empty,
        ]))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(
        dir.path(),
        "dream-empty",
        "MiniMax-M2.7",
        &server.uri(),
        vec![priced_row("MiniMax-M2.7", 2.0, 3.0)],
    );
    seed_dream(dir.path(), true, 1);
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;
    crate::common::wait_for("启动的做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;
    set_background(
        &host,
        None,
        Some(choice("model", "dream-empty", "MiniMax-M2.7", "high")),
    )
    .await;
    assert_eq!(host.dream_now().expect("马上整理"), "开始整理");
    crate::common::wait_for("做梦检查收尾", || host.dream_checks_settled()).await;

    let runs = wait_runs(dir.path(), 1).await;
    let run = runs
        .iter()
        .find(|run| run.outcome != "running")
        .expect("一次做梦");
    assert_eq!(run.outcome, "failed");
    assert!(
        run.error.contains("空响应"),
        "照旧报空响应错误：{}",
        run.error
    );
    let usage: model::Usage = serde_json::from_str(&run.usage_json).expect("用量 JSON");
    assert_eq!(usage.input_tokens, Some(300), "6 次重试各 50 输入");
    assert_eq!(usage.output_tokens, Some(18), "6 次重试各 3 输出");
    let report: serde_json::Value =
        serde_json::from_str(&run.report_json).expect("做梦报告是 JSON");
    assert_eq!(
        report["usageEntries"].as_array().expect("逐笔用量").len(),
        6,
        "每次重试各一笔，不合并"
    );
    let expected = (300.0 * 2.0 + 18.0 * 3.0) / 1_000_000.0;
    let read = host
        .dispatch(Call::MemoryRead(service::MemoryReadRequest::default()))
        .await
        .expect("读记忆页");
    let service::Response::MemoryRead(read) = read else {
        panic!("不是记忆页读");
    };
    let page_run = read
        .dream
        .runs
        .iter()
        .find(|item| item.id == run.id)
        .expect("记忆页有这次做梦");
    assert!(
        (page_run.cost_usd.expect("有价") - expected).abs() < 1e-9,
        "零内容块失败也不丢已报用量：{:?} != {expected}",
        page_run.cost_usd
    );
    host.shutdown().await;
}

/// 做梦失败但之前已经收到厂商的用量：失败记录保留用量和实际连接，记忆页/监控照价算。
#[tokio::test]
async fn a_failed_dream_keeps_the_usage_it_reported() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&dream_tool_call_sse("call-dream-read", "memory_read")),
            ResponseTemplate::new(400)
                .set_body_json(serde_json::json!({"error": {"message": "上游拒绝"}})),
        ]))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(
        dir.path(),
        "dream-fail",
        "MiniMax-M2.7",
        &server.uri(),
        vec![priced_row("MiniMax-M2.7", 2.0, 3.0)],
    );
    seed_dream(dir.path(), true, 1);
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;
    crate::common::wait_for("启动的做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;
    set_background(
        &host,
        None,
        Some(choice("model", "dream-fail", "MiniMax-M2.7", "high")),
    )
    .await;
    assert_eq!(host.dream_now().expect("马上整理"), "开始整理");
    crate::common::wait_for("做梦检查收尾", || host.dream_checks_settled()).await;

    let runs = wait_runs(dir.path(), 1).await;
    let run = runs
        .iter()
        .find(|run| run.outcome != "running")
        .expect("一次做梦");
    assert_eq!(run.outcome, "failed", "失败照实记：{}", run.error);
    assert!(!run.error.is_empty(), "失败原因照实写");
    let report: serde_json::Value =
        serde_json::from_str(&run.report_json).expect("做梦报告是 JSON");
    assert_eq!(
        report["connection"], "dream-fail",
        "失败记录也要留这次实际用的连接：{}",
        run.report_json
    );
    assert_eq!(report["effort"], "high");
    let usage: model::Usage = serde_json::from_str(&run.usage_json).expect("失败前的用量要留下");
    assert_eq!(usage.input_tokens, Some(10), "已经出站并报过的输入量不丢");
    assert_eq!(usage.output_tokens, Some(1));

    let expected = (10.0 * 2.0 + 1.0 * 3.0) / 1_000_000.0;
    let read = host
        .dispatch(Call::MemoryRead(service::MemoryReadRequest::default()))
        .await
        .expect("读记忆页");
    let service::Response::MemoryRead(read) = read else {
        panic!("不是记忆页读");
    };
    let page_run = read
        .dream
        .runs
        .iter()
        .find(|item| item.id == run.id)
        .expect("记忆页有这次失败的做梦");
    let page_cost = page_run.cost_usd.expect("失败记录也按已报用量计价");
    assert!(
        (page_cost - expected).abs() < 1e-9,
        "记忆页按失败前的用量和实际连接算：{page_cost} != {expected}"
    );

    let snapshot = host
        .dispatch(Call::MonitorSnapshot(MonitorSnapshotRequest {
            range: MonitorRange::Today,
            timezone: "Asia/Shanghai".to_owned(),
        }))
        .await
        .expect("监控快照");
    let service::Response::MonitorSnapshot(snapshot) = snapshot else {
        panic!("不是监控快照");
    };
    let row = snapshot
        .models
        .iter()
        .find(|row| row.is_dream)
        .expect("失败但有用量：监控要有做梦的一行");
    let monitor_cost = row.cost_usd.expect("监控有价格");
    assert!(
        (monitor_cost - expected).abs() < 1e-9,
        "监控同一份记录：{monitor_cost} != {expected}"
    );
    host.shutdown().await;
}

/// 做梦在收到任何用量前失败：失败记录写 "{}"，记忆页没有价格、监控不出 0 的行。
#[tokio::test]
async fn a_failed_dream_without_usage_does_not_invent_a_zero() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_json(serde_json::json!({"error": {"message": "上游拒绝"}})),
        )
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(
        dir.path(),
        "dream-fail",
        "MiniMax-M2.7",
        &server.uri(),
        vec![priced_row("MiniMax-M2.7", 2.0, 3.0)],
    );
    seed_dream(dir.path(), true, 1);
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;
    crate::common::wait_for("启动的做梦检查收尾", || {
        host.dream_checks_settled()
    })
    .await;
    set_background(
        &host,
        None,
        Some(choice("model", "dream-fail", "MiniMax-M2.7", "high")),
    )
    .await;
    assert_eq!(host.dream_now().expect("马上整理"), "开始整理");
    crate::common::wait_for("做梦检查收尾", || host.dream_checks_settled()).await;

    let runs = wait_runs(dir.path(), 1).await;
    let run = runs
        .iter()
        .find(|run| run.outcome != "running")
        .expect("一次做梦");
    assert_eq!(run.outcome, "failed");
    assert_eq!(run.usage_json, "{}", "没有用量不造五项 0");

    let read = host
        .dispatch(Call::MemoryRead(service::MemoryReadRequest::default()))
        .await
        .expect("读记忆页");
    let service::Response::MemoryRead(read) = read else {
        panic!("不是记忆页读");
    };
    let page_run = read
        .dream
        .runs
        .iter()
        .find(|item| item.id == run.id)
        .expect("记忆页有这次失败的做梦");
    assert!(
        page_run.cost_usd.is_none(),
        "没有用量就没有价格：{:?}",
        page_run.cost_usd
    );

    let snapshot = host
        .dispatch(Call::MonitorSnapshot(MonitorSnapshotRequest {
            range: MonitorRange::Today,
            timezone: "Asia/Shanghai".to_owned(),
        }))
        .await
        .expect("监控快照");
    let service::Response::MonitorSnapshot(snapshot) = snapshot else {
        panic!("不是监控快照");
    };
    assert!(
        !snapshot.models.iter().any(|row| row.is_dream),
        "没有用量的失败不装成 0 的一行：{:?}",
        snapshot.models
    );
    host.shutdown().await;
}

/// 主会话的失败尝试已经出站并报过用量：会话统计、每日分组、模型排行和全站环
/// 都按同一笔 50/3 记一次；失败仍是失败，没有用量的失败不造 0。
#[tokio::test]
async fn failed_attempt_usage_lands_in_session_day_model_and_ring_once() {
    let server = MockServer::start().await;
    let empty = sse(&vision_empty_content_sse());
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            // 第一轮：失败一次（厂商已报 50/3）后重试成功（50/3）。
            empty.clone(),
            sse(&crate::common::text_sse("收到")),
            // 第二轮：六次零内容块、每次报 50/3；重试用尽后这一轮照旧失败。
            empty.clone(),
            empty.clone(),
            empty.clone(),
            empty.clone(),
            empty.clone(),
            empty,
            // 第三轮：没有出站成功，也没有任何用量；不添行、不造 0。
            ResponseTemplate::new(401).set_body_json(
                serde_json::json!({"error": {"type": "authentication_error", "message": "没钥匙"}}),
            ),
        ]))
        .expect(9)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    save_connection(
        dir.path(),
        "custom",
        "MiniMax-M3.1-Flash",
        &server.uri(),
        vec![priced_row("MiniMax-M3.1-Flash", 2.0, 3.0)],
    );
    let host = RootHost::open(options(dir.path(), &server.uri()), DEFAULT_CONTEXT_WINDOW).await;
    // 这一轮实际生效的选择写成 durable 事实：状态和监控都从会话日志取同一份。
    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: Some("custom".to_owned()),
        model: Some("MiniMax-M3.1-Flash".to_owned()),
        effort_wanted: Some("medium".to_owned()),
    }))
    .await
    .expect("选模型");

    send(&host, "attempt-usage-1", "第一轮").await;
    crate::common::wait_turns(&host, dir.path(), 1).await;
    send(&host, "attempt-usage-2", "第二轮").await;
    crate::common::wait_turns(&host, dir.path(), 2).await;
    send(&host, "attempt-usage-3", "第三轮").await;
    crate::common::wait_turns(&host, dir.path(), 3).await;

    let events = crate::common::read_root_events(dir.path());
    let attempts: Vec<&session::Event> = events
        .iter()
        .filter(|event| matches!(event.kind, session::EventKind::AssistantAttempt { .. }))
        .collect();
    assert_eq!(attempts.len(), 7, "第一轮 1 次 + 第二轮 6 次");
    for attempt in &attempts {
        let session::EventKind::AssistantAttempt { turn, stream, .. } = &attempt.kind else {
            unreachable!("刚筛过 AssistantAttempt")
        };
        assert!(*turn == 1 || *turn == 2, "失败的尝试都在前两轮：{turn}");
        let reported = stream
            .iter()
            .find_map(|record| match record {
                model::AssistantStreamRecord::Chunk {
                    chunk: model::StreamChunk::Usage { usage },
                    ..
                } => Some(usage.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("每次厂商边界都报了用量：{attempt:?}"));
        assert_eq!(reported.input_tokens, Some(50));
        assert_eq!(reported.output_tokens, Some(3));
    }
    let messages = events
        .iter()
        .filter(|event| matches!(event.kind, session::EventKind::AssistantMessage { .. }))
        .count();
    assert_eq!(messages, 1, "只有第一轮重试成功产出消息");
    let ends: Vec<session::TurnEndReason> = events
        .iter()
        .filter_map(|event| match &event.kind {
            session::EventKind::TurnEnd { reason, .. } => Some(reason.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(ends.len(), 3);
    assert!(matches!(ends[0], session::TurnEndReason::Completed));
    assert!(
        matches!(ends[1], session::TurnEndReason::Error { .. }),
        "重试用尽仍是失败：{:?}",
        ends[1]
    );
    assert!(
        matches!(ends[2], session::TurnEndReason::Error { .. }),
        "没有用量也仍是失败：{:?}",
        ends[2]
    );

    let expected = (400.0 * 2.0 + 24.0 * 3.0) / 1_000_000.0;
    let status = host
        .dispatch(Call::Status(StatusRequest {}))
        .await
        .expect("状态");
    let service::Response::Status(status) = status else {
        panic!("不是状态")
    };
    let stats = status.stats.expect("根会话统计");
    assert_eq!(stats.input_tokens, 400, "第一轮 100 + 第二轮 300");
    assert_eq!(stats.output_tokens, 24);
    assert!(!stats.unpriced);
    assert!(
        (stats.cost_usd.expect("有价") - expected).abs() < 1e-12,
        "会话总额：{:?} != {expected}",
        stats.cost_usd
    );

    let snapshot = host
        .dispatch(Call::MonitorSnapshot(MonitorSnapshotRequest {
            range: MonitorRange::Today,
            timezone: "UTC".to_owned(),
        }))
        .await
        .expect("监控快照");
    let service::Response::MonitorSnapshot(snapshot) = snapshot else {
        panic!("不是监控快照")
    };
    let row = snapshot
        .models
        .iter()
        .find(|row| row.key == "MiniMax-M3.1-Flash" && !row.is_dream)
        .expect("模型排行一行");
    assert_eq!(row.requests, 8, "第一轮 2 次 + 第二轮 6 次；不重复");
    assert_eq!(row.input_tokens, 400);
    assert_eq!(row.output_tokens, 24);
    assert!(!row.unpriced);
    assert!(
        (row.cost_usd.expect("有价") - expected).abs() < 1e-12,
        "模型排行：{:?} != {expected}",
        row.cost_usd
    );
    assert_eq!(
        snapshot.models.len(),
        1,
        "没有用量的失败不添 0 行：{:?}",
        snapshot.models
    );

    let day = snapshot.days.first().expect("今天一根柱");
    assert_eq!(day.requests, 8);
    assert_eq!(day.input_tokens, 400);
    assert_eq!(day.output_tokens, 24);
    assert!(
        (day.cost_usd.expect("有价") - expected).abs() < 1e-12,
        "每日合计：{:?} != {expected}",
        day.cost_usd
    );
    let group = day
        .groups
        .iter()
        .find(|group| group.label == "Kind 对话")
        .expect("Kind 组");
    assert!(
        (group.cost_usd.expect("有价") - expected).abs() < 1e-12,
        "每日分组：{:?} != {expected}",
        group.cost_usd
    );
    assert_eq!(group.unpriced, 0);
    assert_eq!(snapshot.rings.tokens, 424);
    assert!(
        (snapshot.rings.cost_usd.expect("有价") - expected).abs() < 1e-12,
        "全站环金额：{:?} != {expected}",
        snapshot.rings.cost_usd
    );
    host.shutdown().await;
}

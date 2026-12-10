//! T006.16a：载体无关服务宿主的红测试（调用面 / requestId 幂等 / 事件面）。
//!
//! DSH 对照：packages/api/session-controller/src/index.ts 的 prompt/cancel/events/state 方法面；
//! requestId 幂等对应 DSH prompt 的 requestId（:465 起的 prompt 方法，重复受理不重复插入）。

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use agent::{Agent, AgentConfig};
use model::{ContentBlock, DeepSeek, DeepSeekConfig, Effort, UserMessage};
use serde_json::json;
use service::{
    AnswerRequest, CancelRequest, CompactRequest, DeliveryMode, DismissQuestionsRequest,
    EventsRequest, FollowRequest, SendRequest, ServiceAnswer, ServiceEvent, ServiceHost,
    StatusRequest,
};
use session::{SessionId, SessionStore};
use tokio::sync::broadcast;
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

/// 一次 ask_user_question（两个问题：q1 选项、q2 自定义）。
const ASK_TWO_SSE: &str = r#"event: message_start
data: {"type":"message_start","message":{"id":"m_ask","type":"message","role":"assistant","model":"deepseek-flash","content":[],"usage":{"input_tokens":10,"output_tokens":1}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_ask","name":"ask_user_question","input":{}}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"questions\":[{\"id\":\"q1\",\"question\":\"P1?\",\"options\":[{\"label\":\"Yes\"},{\"label\":\"No\"}]},{\"id\":\"q2\",\"question\":\"P2?\"}]}"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":2}}

event: message_stop
data: {"type":"message_stop"}

"#;

fn sse(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body.to_owned())
}

/// 等模型请求真的到了 provider（外部观察；不拿 turn/start 代签在途请求）。
async fn wait_for_model_request(server: &MockServer) {
    // SequenceResponder 收到请求会 poke test_wake；这里等事实变化，不按时间轮询。
    crate::common::wait_for_async("模型请求没有到", || async {
        server
            .received_requests()
            .await
            .is_some_and(|requests| !requests.is_empty())
    })
    .await;
}

async fn mount(server: &MockServer, responses: Vec<ResponseTemplate>, expected: u64) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(responses))
        .expect(expected)
        .mount(server)
        .await;
}

async fn resume(server: &MockServer, data_dir: &std::path::Path, id: &SessionId) -> Agent {
    let store = SessionStore::open(data_dir, id).unwrap();
    let config = AgentConfig {
        instruction_roots: vec![data_dir.join("agents-home")],
        skill_roots: vec![data_dir.join("skills-home")],
        ..AgentConfig::default()
    };
    let model = DeepSeek::with_catalog_resolution(
        DeepSeekConfig {
            provider: "deepseek".to_owned(),
            base_url: server.uri(),
            model: "deepseek-flash".to_owned(),
            max_tokens: 2048,
            context_window: model::DEFAULT_CONTEXT_WINDOW,
            effort: Effort::new("high"),
            tool_update: None,
            supports_images: false,
        },
        crate::common::test_credential(data_dir),
    )
    .unwrap();
    Agent::resume(
        id.clone(),
        config,
        agent::Deps {
            model,
            tools: tools::ToolSet::builtin(),
            store,
        },
    )
    .await
    .unwrap()
}

async fn setup(server: &MockServer) -> (Agent, tempfile::TempDir, SessionId) {
    let data_dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let store = SessionStore::create(data_dir.path(), cwd.path()).unwrap();
    let id = store.id().clone();
    let config = AgentConfig {
        instruction_roots: vec![data_dir.path().join("agents-home")],
        skill_roots: vec![data_dir.path().join("skills-home")],
        ..AgentConfig::default()
    };
    let model = DeepSeek::with_catalog_resolution(
        DeepSeekConfig {
            provider: "deepseek".to_owned(),
            base_url: server.uri(),
            model: "deepseek-flash".to_owned(),
            max_tokens: 2048,
            context_window: model::DEFAULT_CONTEXT_WINDOW,
            effort: Effort::new("high"),
            tool_update: None,
            supports_images: false,
        },
        crate::common::test_credential(data_dir.path()),
    )
    .unwrap();
    let agent = Agent::create(
        config,
        agent::Deps {
            model,
            tools: tools::ToolSet::builtin(),
            store,
        },
    )
    .await
    .unwrap();
    (agent, data_dir, id)
}

fn user_texts(body: &serde_json::Value) -> Vec<String> {
    let mut texts = Vec::new();
    if let Some(messages) = body["messages"].as_array() {
        for message in messages {
            if let Some(content) = message["content"].as_array() {
                for block in content {
                    if block["type"] == "text"
                        && let Some(text) = block["text"].as_str()
                    {
                        texts.push(text.to_owned());
                    }
                }
            }
        }
    }
    texts
}

fn send_request(request_id: &str, text: &str) -> SendRequest {
    SendRequest {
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
    }
}

async fn next_event(events: &mut broadcast::Receiver<ServiceEvent>) -> ServiceEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("服务事件超时")
        .expect("服务事件流不应关闭")
}

/// 收到 turn/end 或超时就返回（不 panic，便于红期做断言）。
async fn wait_for(
    events: &mut broadcast::Receiver<ServiceEvent>,
    event_type: &str,
    count: usize,
) -> Vec<ServiceEvent> {
    let mut seen = Vec::new();
    let mut matching = 0;
    loop {
        let event = next_event(events).await;
        if event.event_type == event_type {
            matching += 1;
        }
        seen.push(event);
        if matching >= count {
            return seen;
        }
    }
}

async fn collect_turn_events(events: &mut broadcast::Receiver<ServiceEvent>) -> Vec<ServiceEvent> {
    let mut collected = Vec::new();
    loop {
        let next = tokio::time::timeout(Duration::from_millis(800), events.recv()).await;
        match next {
            Ok(Ok(event)) => {
                let done = event.event_type == "turn/end";
                collected.push(event);
                if done {
                    break;
                }
            }
            _ => break,
        }
    }
    collected
}

fn turn_ends(data_dir: &std::path::Path, id: &SessionId) -> Vec<session::TurnEndReason> {
    SessionStore::open_read_only(data_dir, id)
        .unwrap()
        .events()
        .iter()
        .filter_map(|event| match &event.kind {
            session::EventKind::TurnEnd { reason, .. } => Some(reason.clone()),
            _ => None,
        })
        .collect()
}

/// 从 FIFO 读一个 pid：读端是独立子进程，deadline 到就杀掉并等 wait 线程回收，
/// 不在测试进程里留阻塞的 spawn_blocking/JoinHandle。
async fn read_fifo_i32_bounded(path: &std::path::Path, deadline: Duration) -> Result<i32, String> {
    let mut child = Command::new("bash")
        .args([
            "-c",
            "IFS= read -r line < \"$1\"; printf %s \"$line\"",
            "aios-fifo-reader",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("起 FIFO 读端失败：{error}"))?;
    let reader_pid = child.id();
    let mut stdout = child.stdout.take().expect("FIFO 读端 stdout");
    let mut stderr = child.stderr.take().expect("FIFO 读端 stderr");
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let waiter = std::thread::spawn(move || {
        let status = child.wait();
        let _ = done_tx.send(status);
    });
    match tokio::time::timeout(deadline, done_rx).await {
        Ok(Ok(Ok(status))) => {
            let _ = waiter.join();
            let mut out = String::new();
            stdout
                .read_to_string(&mut out)
                .map_err(|error| format!("读 FIFO 读端 stdout 失败：{error}"))?;
            let mut err = String::new();
            let _ = stderr.read_to_string(&mut err);
            if !status.success() {
                return Err(format!("FIFO 读端退出失败（{status}）：{}", err.trim()));
            }
            let pid: i32 = out
                .trim()
                .parse()
                .map_err(|_| format!("FIFO 读到的不是 pid：{out:?}"))?;
            if pid <= 0 {
                return Err(format!("FIFO 读到的 pid 不合法：{pid}"));
            }
            Ok(pid)
        }
        Ok(Ok(Err(error))) => {
            let _ = waiter.join();
            Err(format!("等 FIFO 读端退出失败：{error}"))
        }
        _ => {
            // 超时或等待通道丢了：杀读端，等 wait 线程真的回收这个子进程。
            let _ = Command::new("kill")
                .arg("-KILL")
                .arg("--")
                .arg(reader_pid.to_string())
                .status();
            let _ = waiter.join();
            Err(format!(
                "等不到 FIFO 写入（{}，{}ms）：读端 pid={reader_pid} 已杀并回收",
                path.display(),
                deadline.as_millis()
            ))
        }
    }
}

#[tokio::test]
async fn fifo_reader_deadline_reaps_reader_and_writer() {
    let dir = tempfile::tempdir().expect("临时目录");
    let fifo_path = dir.path().join("pid.fifo");
    let made = Command::new("mkfifo")
        .arg(&fifo_path)
        .status()
        .expect("起 mkfifo");
    assert!(made.success(), "mkfifo 应成功：{made:?}");

    // 写端从未打开：读端子进程按 deadline 被杀死并回收。
    let started = std::time::Instant::now();
    let no_writer = read_fifo_i32_bounded(&fifo_path, Duration::from_millis(250)).await;
    let no_writer = no_writer.expect_err("没有写端时必须报 timeout");
    assert!(
        no_writer.contains("等不到 FIFO 写入") && no_writer.contains("已杀并回收"),
        "{no_writer}"
    );
    assert!(started.elapsed() < Duration::from_secs(2), "{started:?}");

    // 写端打开但不写、不关：读端按 deadline 被杀死；对应命令也杀掉并 wait 回收。
    let mut writer = Command::new("bash")
        .args([
            "-c",
            "exec 3>\"$1\"; while :; do :; done",
            "aios-fifo-writer",
        ])
        .arg(&fifo_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("起 FIFO 写端");
    let writer_pid = writer.id();
    let started = std::time::Instant::now();
    let open_no_close = read_fifo_i32_bounded(&fifo_path, Duration::from_millis(250)).await;
    let _ = Command::new("kill")
        .arg("-KILL")
        .arg("--")
        .arg(writer_pid.to_string())
        .status();
    let writer_status = writer.wait().expect("回收 FIFO 写端");
    let open_no_close = open_no_close.expect_err("写端不写不关时必须报 timeout");
    assert!(
        open_no_close.contains("等不到 FIFO 写入") && open_no_close.contains("已杀并回收"),
        "{open_no_close}"
    );
    assert!(!writer_status.success(), "写端已被杀：{writer_status:?}");
    assert!(started.elapsed() < Duration::from_secs(2), "{started:?}");
}

#[tokio::test]
async fn send_with_same_request_id_enters_once() {
    let server = MockServer::start().await;
    mount(&server, vec![sse(FINAL_TEXT_SSE)], 1).await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());

    let first = service.send(send_request("req-1", "你好")).await;
    assert!(first.is_ok(), "第一次 send 应成功：{first:?}");
    let first = first.unwrap();
    assert!(first.accepted, "第一次要受理");
    assert!(!first.duplicate, "第一次不是重复");

    let second = service.send(send_request("req-1", "你好")).await;
    assert!(
        second.is_ok(),
        "重复 requestId 也要返回原始受理：{second:?}"
    );
    let second = second.unwrap();
    assert!(second.duplicate, "同 requestId 第二次要标 duplicate");
    assert!(second.accepted, "重复请求返回原始受理（accepted=true）");

    agent.idle().await;
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "同一个 requestId 只能触发一次模型请求"
    );
    let store = SessionStore::open_read_only(data_dir.path(), &id).unwrap();
    let user_messages = store
        .events()
        .iter()
        .filter(|event| matches!(event.kind, session::EventKind::UserMessage { .. }))
        .count();
    assert_eq!(user_messages, 1, "同 requestId 只进一次会话日志");
}

#[tokio::test]
async fn cancel_interrupts_active_turn() {
    let server = MockServer::start().await;
    // 延迟 10s 的响应：send 之后模型请求停在等待里，用于取消。
    mount(
        &server,
        vec![sse(FINAL_TEXT_SSE).set_delay(Duration::from_secs(10))],
        0,
    )
    .await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();

    let started = service.send(send_request("req-cancel", "跑一轮")).await;
    assert!(started.is_ok(), "send 应成功：{started:?}");
    wait_for(&mut events, "turn/start", 1).await;

    let cancelled = service.cancel(CancelRequest::default()).await;
    assert!(cancelled.is_ok(), "cancel 应成功：{cancelled:?}");
    assert!(cancelled.unwrap().cancelled, "cancel 要报告已请求取消");
    agent.idle().await;
    assert_eq!(
        turn_ends(data_dir.path(), &id),
        vec![session::TurnEndReason::Aborted {
            reason: session::AbortCause::User
        }],
        "取消后这一轮以 aborted 收尾"
    );
}

#[tokio::test]
async fn cancel_returns_a_bound_stopped_receipt() {
    let server = MockServer::start().await;
    mount(
        &server,
        vec![sse(FINAL_TEXT_SSE).set_delay(Duration::from_secs(10))],
        1,
    )
    .await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();

    service
        .send(send_request("req-bound-stop", "跑一轮"))
        .await
        .unwrap();
    wait_for(&mut events, "turn/start", 1).await;
    wait_for_model_request(&server).await;

    let response = service
        .cancel(CancelRequest { turn: Some(1) })
        .await
        .expect("停下这一轮");
    assert!(response.cancelled, "旧布尔仍只表示接纳");
    let stop = response.stop.expect("要带按轮回执");
    assert_eq!(stop.turn, Some(1), "回执绑定接纳点的原轮");
    assert_eq!(stop.settlement, service::TurnStopSettlementView::Stopped);
    assert!(stop.jobs.is_empty(), "这一轮没有在跑的命令");
    assert!(stop.message.contains("已停下这一轮"), "{}", stop.message);
    agent.idle().await;
    assert_eq!(
        turn_ends(data_dir.path(), &id),
        vec![session::TurnEndReason::Aborted {
            reason: session::AbortCause::User
        }]
    );
}

#[tokio::test]
async fn cancel_without_a_turn_reports_no_target() {
    let server = MockServer::start().await;
    mount(&server, Vec::new(), 0).await;
    let (agent, _data_dir, _id) = setup(&server).await;
    let service = ServiceHost::new(agent);

    let response = service
        .cancel(CancelRequest::default())
        .await
        .expect("空会话也能接纳取消");
    assert!(response.cancelled, "旧布尔仍只表示接纳");
    let stop = response.stop.expect("要带按轮回执");
    assert_eq!(stop.turn, None);
    assert_eq!(stop.settlement, service::TurnStopSettlementView::NoTarget);
}

#[tokio::test]
async fn a_late_cancel_for_an_ended_turn_leaves_the_successor_running() {
    let server = MockServer::start().await;
    mount(
        &server,
        vec![
            sse(FINAL_TEXT_SSE),
            sse(FINAL_TEXT_SSE).set_delay(Duration::from_secs(1)),
        ],
        2,
    )
    .await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();

    service
        .send(send_request("req-first", "第一轮"))
        .await
        .unwrap();
    agent.idle().await;
    service
        .send(send_request("req-second", "第二轮"))
        .await
        .unwrap();
    wait_for(&mut events, "turn/start", 2).await;

    let response = service
        .cancel(CancelRequest { turn: Some(1) })
        .await
        .expect("迟到取消");
    let stop = response.stop.expect("要带按轮回执");
    assert_eq!(stop.turn, Some(1));
    assert_eq!(stop.settlement, service::TurnStopSettlementView::TurnEnded);
    assert!(agent.is_running(), "后继轮不能被迟到取消带走");
    agent.idle().await;
    assert_eq!(
        turn_ends(data_dir.path(), &id),
        vec![
            session::TurnEndReason::Completed,
            session::TurnEndReason::Completed
        ],
        "原轮和后继轮都按自己的结局收尾"
    );
}

#[tokio::test]
async fn cancel_reports_unconfirmed_when_the_end_record_cannot_commit() {
    let server = MockServer::start().await;
    mount(
        &server,
        vec![sse(FINAL_TEXT_SSE).set_delay(Duration::from_secs(10))],
        1,
    )
    .await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();
    service
        .send(send_request("req-unconfirmed", "跑一轮"))
        .await
        .unwrap();
    wait_for(&mut events, "turn/start", 1).await;
    wait_for_model_request(&server).await;
    // 会话写者被显式放掉（停服务收尾同一接口）：这一轮的结束记录不可能提交。
    agent.close_session_writer();

    let response = service
        .cancel(CancelRequest { turn: Some(1) })
        .await
        .expect("取消仍要回执");
    assert!(response.cancelled);
    let stop = response.stop.expect("要带按轮回执");
    assert_eq!(
        stop.settlement,
        service::TurnStopSettlementView::Unconfirmed
    );
    assert_eq!(stop.turn, Some(1));
    assert!(
        stop.message.contains("结束记录没有提交"),
        "{}",
        stop.message
    );
    assert!(
        turn_ends(data_dir.path(), &id).is_empty(),
        "没有可核的结束记录"
    );
}

#[tokio::test]
async fn cancel_request_failure_keeps_the_original_error() {
    let server = MockServer::start().await;
    mount(
        &server,
        vec![sse(FINAL_TEXT_SSE).set_delay(Duration::from_secs(10))],
        1,
    )
    .await;
    let (agent, _data_dir, _id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();
    service
        .send(send_request("req-request-fail", "跑一轮"))
        .await
        .unwrap();
    wait_for(&mut events, "turn/start", 1).await;
    wait_for_model_request(&server).await;
    // 排队一条用户消息：清队列必须写 splice，才有可失败的请求写入。
    let queued = service
        .send(send_request("req-request-fail-queued", "排队的一句"))
        .await
        .unwrap();
    assert!(queued.accepted, "排队消息要受理：{queued:?}");
    // 会话写者被显式放掉：停止请求自己的写入失败，原错误要回到调用方。
    agent.close_session_writer();
    let error = service
        .cancel(CancelRequest::default())
        .await
        .expect_err("请求写不进会话时要回原错误");
    assert!(
        matches!(error, service::ServiceError::Agent(_)),
        "原错误要可观察：{error:?}"
    );
}

#[tokio::test]
async fn cancel_stops_the_turns_background_command_and_reports_it() {
    let server = MockServer::start().await;
    let command = serde_json::json!({
        "description": "等停止信号",
        "command": "echo $$ > kind-stop-pid; trap 'echo stopped > kind-stop-done; exit 0' TERM; while :; do :; done",
        "run_in_background": true
    })
    .to_string();
    // 第二个请求可能还没发出就被取消打断：provider 收到 1 或 2 次都合法。
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![
            sse(&crate::common::tool_use_sse(
                1,
                "call-kind-bg",
                "bash",
                &command,
            )),
            sse(FINAL_TEXT_SSE).set_delay(Duration::from_secs(10)),
        ]))
        .expect(1..=2_u64)
        .mount(&server)
        .await;
    let (agent, data_dir, id) = setup(&server).await;
    let cwd = agent.cwd().to_path_buf();
    // setup 的临时 cwd 在装配返回时已经删掉；命令要在一个真实目录里跑。
    std::fs::create_dir_all(&cwd).expect("重建测试 cwd");
    let pid_path = cwd.join("kind-stop-pid");
    // 命令把 shell pid 写进 FIFO：job 登记后读一次，读到即命令已启动，不按间隔查文件。
    let fifo = std::process::Command::new("mkfifo")
        .arg(&pid_path)
        .status()
        .expect("起 mkfifo");
    assert!(fifo.success(), "mkfifo 应成功：{fifo:?}");
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();
    service
        .send(send_request("req-kind-bg", "起一个后台命令"))
        .await
        .unwrap();
    wait_for(&mut events, "job/registered", 1).await;
    let pid = match read_fifo_i32_bounded(&pid_path, Duration::from_secs(5)).await {
        Ok(pid) => pid,
        Err(error) => {
            // 读端已自行回收；对应这一轮的命令用正式 job 生命周期收掉，不等 harness 杀。
            let cleaned = agent.kill_turn(1, "FIFO pid 读取失败：测试清理").await;
            panic!("{error}；清理回执 {cleaned:?}");
        }
    };
    assert!(pid > 0, "后台命令要写出 pid");

    let started = std::time::Instant::now();
    let response = service
        .cancel(CancelRequest { turn: Some(1) })
        .await
        .expect("停下这一轮");
    let stop = response.stop.expect("要带按轮回执");
    assert_eq!(stop.settlement, service::TurnStopSettlementView::Stopped);
    assert_eq!(stop.turn, Some(1));
    assert_eq!(stop.jobs.len(), 1, "{stop:?}");
    assert_eq!(
        stop.jobs[0].outcome,
        service::TurnStopJobOutcomeView::Terminated
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "不能等延迟的模型响应：{:?}",
        started.elapsed()
    );
    assert!(
        !std::process::Command::new("kill")
            .args(["-0", &format!("-{pid}")])
            .status()
            .expect("kill -0")
            .success(),
        "这一轮的命令进程组要退出"
    );
    agent.idle().await;
    assert_eq!(
        turn_ends(data_dir.path(), &id),
        vec![session::TurnEndReason::Aborted {
            reason: session::AbortCause::User
        }]
    );
}

#[tokio::test]
async fn answer_applies_whole_batch_with_selected_and_custom() {
    let server = MockServer::start().await;
    mount(&server, vec![sse(ASK_TWO_SSE), sse(FINAL_TEXT_SSE)], 2).await;
    let (agent, _data_dir, _id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();

    let started = service
        .send(send_request("req-answer", "要问两个问题"))
        .await;
    assert!(started.is_ok(), "send 应成功：{started:?}");
    // 等到两个 question/asked 都已落日志（前面还会有 agent/inbox/spliced 等事件）。
    wait_for(&mut events, "question/asked", 2).await;

    let answered = service
        .answer(AnswerRequest {
            answers: vec![
                ServiceAnswer {
                    question_id: "q1".to_owned(),
                    selected: vec!["Yes".to_owned()],
                    custom: None,
                },
                ServiceAnswer {
                    question_id: "q2".to_owned(),
                    selected: Vec::new(),
                    custom: Some("我自己的答案".to_owned()),
                },
            ],
        })
        .await;
    assert!(answered.is_ok(), "整批回答应成功：{answered:?}");
    assert_eq!(answered.unwrap().applied, 2, "整批两条都要被接受");
    agent.idle().await;

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2, "回答后续上同一轮");
    let second = String::from_utf8(requests[1].body.clone()).unwrap();
    let payload = tool_result_payload(&second, "call_ask");
    assert_eq!(
        payload,
        json!({"answers": [
            {"id": "q1", "selected": ["Yes"]},
            {"id": "q2", "selected": [], "custom": "我自己的答案"}
        ]}),
        "tool/result 要带 T006.13 的 selected/custom 批形状"
    );
}

/// 关掉不答（T006.16c）：等待中的两个问题整批撤掉 → 模型收到 DSH 的 ASK_ABORTED
/// 工具错误、本轮继续（不是整轮取消），question/cancelled 落盘、没有 question/answered；
/// 撤销后答案路径不串（服务回答被拒）。
#[tokio::test]
async fn dismiss_pending_questions_returns_ask_aborted_and_turn_continues() {
    let server = MockServer::start().await;
    mount(&server, vec![sse(ASK_TWO_SSE), sse(FINAL_TEXT_SSE)], 2).await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();

    let started = service
        .send(send_request("req-dismiss", "要问两个问题"))
        .await;
    assert!(started.is_ok(), "send 应成功：{started:?}");
    wait_for(&mut events, "question/asked", 2).await;
    let waiting = service.status(StatusRequest {}).await;
    assert!(waiting.is_ok(), "status 应成功：{waiting:?}");
    assert_eq!(
        waiting.unwrap().pending_questions,
        2,
        "撤销前两个问题都在等"
    );

    let dismissed = service.dismiss_questions(DismissQuestionsRequest {}).await;
    assert!(dismissed.is_ok(), "关掉不答应成功：{dismissed:?}");
    assert!(dismissed.unwrap().dismissed, "有待答问题时要报告确实撤掉了");
    agent.idle().await;

    let quiet = service.status(StatusRequest {}).await;
    assert!(quiet.is_ok(), "撤销后 status 应成功：{quiet:?}");
    let quiet = quiet.unwrap();
    assert_eq!(quiet.pending_questions, 0, "撤销后没有待答问题");
    assert!(!quiet.running, "撤销后本轮照常收尾、服务空闲");

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2, "撤销后这一步继续跑（不是整轮取消）");
    let second = String::from_utf8(requests[1].body.clone()).unwrap();
    assert!(
        second.contains("ask_user_question was aborted before the user answered"),
        "模型收到 DSH 的 ASK_ABORTED 文案（user-questions/src/index.ts:53-59）：{second}"
    );

    let store = SessionStore::open_read_only(data_dir.path(), &id).unwrap();
    let cancelled = store
        .events()
        .iter()
        .filter(|event| matches!(event.kind, session::EventKind::QuestionCancelled { .. }))
        .count();
    assert_eq!(cancelled, 2, "两个问题各写一条 question/cancelled");
    assert!(
        !store
            .events()
            .iter()
            .any(|event| matches!(event.kind, session::EventKind::QuestionAnswered { .. })),
        "没有答案就不写 question/answered"
    );
    assert_eq!(
        turn_ends(data_dir.path(), &id),
        vec![session::TurnEndReason::Completed],
        "撤销问题不是取消整轮（DSH：工具错误、本轮继续）"
    );
    let error_code = store.events().iter().find_map(|event| match &event.kind {
        session::EventKind::ToolResult { message, error, .. }
            if message.tool_call_id.as_deref() == Some("call_ask") =>
        {
            error.as_ref().map(|error| error.code.clone())
        }
        _ => None,
    });
    assert_eq!(
        error_code.as_deref(),
        Some("ASK_ABORTED"),
        "工具结果错误码照 DSH HarnessError code"
    );

    let late = service
        .answer(AnswerRequest {
            answers: vec![ServiceAnswer {
                question_id: "q1".to_owned(),
                selected: vec!["Yes".to_owned()],
                custom: None,
            }],
        })
        .await;
    assert!(
        matches!(&late, Err(service::ServiceError::AnswerRejected(id)) if id == "q1"),
        "撤销后答案路径不串：服务回答要被拒：{late:?}"
    );
}

/// 问题卡等回答时用户直接发送一句话 = 回答整批：不进 inbox、没有 user/message，
/// 工具结果写「用户没有选，直接说了：…」，同一轮继续、本轮 completed。
#[tokio::test]
async fn typing_while_a_question_waits_answers_the_batch_and_continues_the_turn() {
    let server = MockServer::start().await;
    mount(&server, vec![sse(ASK_TWO_SSE), sse(FINAL_TEXT_SSE)], 2).await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();
    let started = service
        .send(send_request("req-typed", "要问两个问题"))
        .await;
    assert!(started.is_ok(), "send 应成功：{started:?}");
    wait_for(&mut events, "question/asked", 2).await;

    let typed = service
        .send(send_request("req-typed-reply", "我直接说一句"))
        .await;
    assert!(typed.is_ok(), "直接回复应受理：{typed:?}");
    assert!(typed.unwrap().accepted);
    agent.idle().await;

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2, "直接回复后同一轮继续发第二次请求");
    let second = String::from_utf8(requests[1].body.clone()).unwrap();
    assert!(
        second.contains("用户没有选，直接说了：我直接说一句"),
        "工具结果带用户原话：{second}"
    );
    assert!(
        !second.contains("ask_user_question was aborted"),
        "不是 ASK_ABORTED 错误：{second}"
    );

    assert!(
        !second.contains("ask_direct_reply"),
        "meta 只落日志、不投给模型：{second}"
    );
    let store = SessionStore::open_read_only(data_dir.path(), &id).unwrap();
    let direct_meta = store.events().iter().find_map(|event| match &event.kind {
        session::EventKind::ToolResult { meta, .. } => meta.clone(),
        _ => None,
    });
    assert_eq!(
        direct_meta,
        Some(serde_json::json!({ "ask_direct_reply": true })),
        "tool/result.meta 原样落盘（N3）"
    );
    let cancelled = store
        .events()
        .iter()
        .filter(|event| matches!(event.kind, session::EventKind::QuestionCancelled { .. }))
        .count();
    assert_eq!(cancelled, 2, "两个问题各写 question/cancelled");
    assert!(
        !store
            .events()
            .iter()
            .any(|event| matches!(event.kind, session::EventKind::QuestionAnswered { .. })),
        "直接回复不写 question/answered"
    );
    // 直接回答记成 user/message（来源=用户），原话核对找得到这句。
    let recorded = store
        .events()
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::UserMessage { message, .. }
                if message
                    .content
                    .iter()
                    .any(|block| block.as_text() == Some("我直接说一句")) =>
            {
                Some(message.clone())
            }
            _ => None,
        })
        .expect("直接回答要记成 user/message");
    assert_eq!(recorded.origin, model::MessageOrigin::User, "来源=用户");
    assert_eq!(
        recorded.source,
        model::MessageSource::User {
            rpc_id: Some("req-typed-reply".to_owned())
        }
    );
    assert_eq!(
        turn_ends(data_dir.path(), &id),
        vec![session::TurnEndReason::Completed],
        "本轮 completed、不是 aborted"
    );
    let quiet = service.status(StatusRequest {}).await.unwrap();
    assert_eq!(quiet.pending_questions, 0, "回答后没有待答问题");
}

/// 带粘贴/附件的发送也当回答——工具结果写 Kind 平时看到的那条消息：
/// 每段粘贴原文、附件名字/字节数/只读副本路径、结果卡一行；不进 inbox、不产生 user/message，
/// 同一轮继续、completed。
#[tokio::test]
async fn typing_with_pastes_and_attachments_while_a_question_waits_answers_with_the_message() {
    let server = MockServer::start().await;
    mount(&server, vec![sse(ASK_TWO_SSE), sse(FINAL_TEXT_SSE)], 2).await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();
    let started = service
        .send(send_request("req-attach", "要问两个问题"))
        .await;
    assert!(started.is_ok(), "send 应成功：{started:?}");
    wait_for(&mut events, "question/asked", 2).await;

    let message = UserMessage::new(vec![
        ContentBlock::text("我直接说一句"),
        ContentBlock::paste("粘贴第一段"),
        ContentBlock::paste("粘贴第二段"),
        ContentBlock::File {
            attachment_id: "att-legacy-1".to_owned(),
            name: "排队附件.txt".to_owned(),
            bytes: 42,
            mime: None,
            path: Some("/tmp/legacy/attachments/att-legacy-1.txt".to_owned()),
        },
        ContentBlock::from_result_card("task-legacy", "结果卡标题", 2),
    ])
    .with_origin(model::MessageOrigin::User);
    let typed = service
        .send_message("req-attach-reply", message, DeliveryMode::FollowUp)
        .await;
    assert!(typed.is_ok(), "带粘贴/附件的直接回复应受理：{typed:?}");
    assert!(typed.unwrap().accepted);
    agent.idle().await;

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2, "直接回复后同一轮继续发第二次请求");
    let second = String::from_utf8(requests[1].body.clone()).unwrap();
    assert!(
        second.contains("用户没有选，直接说了："),
        "工具结果开头是直接回复文案：{second}"
    );
    for expected in [
        "我直接说一句",
        "粘贴第一段",
        "粘贴第二段",
        "附件：排队附件.txt（42 字节，位置 /tmp/legacy/attachments/att-legacy-1.txt）",
        "结果卡：结果卡标题（任务 task-legacy，第 2 版）",
    ] {
        assert!(
            second.contains(expected),
            "工具结果缺「{expected}」：{second}"
        );
    }
    assert!(
        !second.contains("ask_user_question was aborted"),
        "不是 ASK_ABORTED 错误：{second}"
    );

    let store = SessionStore::open_read_only(data_dir.path(), &id).unwrap();
    // 直接回答记成 user/message，粘贴/附件/结果卡块随消息一起留。
    let recorded = store
        .events()
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::UserMessage { message, .. }
                if message
                    .content
                    .iter()
                    .any(|block| block.as_text() == Some("粘贴第一段")) =>
            {
                Some(message.clone())
            }
            _ => None,
        })
        .expect("直接回答要记成 user/message");
    assert_eq!(recorded.origin, model::MessageOrigin::User, "来源=用户");
    assert!(
        recorded.content.iter().any(
            |block| matches!(block, ContentBlock::File { name, .. } if name == "排队附件.txt")
        ),
        "附件块随消息保留：{recorded:?}"
    );
    assert!(
        recorded
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::ResultCard { task_id, .. } if task_id == "task-legacy")),
        "结果卡块随消息保留：{recorded:?}"
    );
    // 不进 inbox：没有任何 spliced 把这条塞进队列。
    assert!(
        !store.events().iter().any(|event| matches!(
            &event.kind,
            session::EventKind::InboxSpliced { inserted, .. }
                if inserted.iter().any(|message| message
                    .content
                    .iter()
                    .any(|block| block.as_text() == Some("粘贴第一段")))
        )),
        "直接回复不进 inbox"
    );
    assert_eq!(
        turn_ends(data_dir.path(), &id),
        vec![session::TurnEndReason::Completed],
        "本轮 completed、不是 aborted"
    );
    let quiet = service.status(StatusRequest {}).await.unwrap();
    assert_eq!(quiet.pending_questions, 0, "回答后没有待答问题");
}

/// 卡片等待时程序注入的 Steer（任务报回/唤醒）不是「用户直接回答」：
/// 卡还等、按原路投递，用户用答案路径答完后本轮继续。
#[tokio::test]
async fn program_steer_while_a_question_waits_is_not_an_answer() {
    let server = MockServer::start().await;
    mount(&server, vec![sse(ASK_TWO_SSE), sse(FINAL_TEXT_SSE)], 2).await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();
    assert!(
        service
            .send(send_request("req-ask", "要问两个问题"))
            .await
            .is_ok()
    );
    wait_for(&mut events, "question/asked", 2).await;

    let steer = service
        .send_message(
            "task-report:task-1:report-1",
            UserMessage::text("任务报回了").as_program("steer"),
            DeliveryMode::Steer,
        )
        .await;
    assert!(steer.is_ok(), "程序消息照原路投递：{steer:?}");
    assert!(steer.unwrap().accepted);
    let still = service.status(StatusRequest {}).await.unwrap();
    assert_eq!(
        still.pending_questions, 2,
        "程序 Steer 不回答卡片（问题还等着）"
    );

    let answered = service
        .answer(AnswerRequest {
            answers: vec![
                ServiceAnswer {
                    question_id: "q1".to_owned(),
                    selected: vec!["Yes".to_owned()],
                    custom: None,
                },
                ServiceAnswer {
                    question_id: "q2".to_owned(),
                    selected: Vec::new(),
                    custom: Some("我自己的答案".to_owned()),
                },
            ],
        })
        .await;
    assert!(answered.is_ok(), "答案路径照常：{answered:?}");
    agent.idle().await;

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2, "答完后同一轮继续");
    let second = String::from_utf8(requests[1].body.clone()).unwrap();
    assert!(
        second.contains("任务报回了"),
        "程序消息照原路进了下一次请求：{second}"
    );
    assert!(
        !second.contains("用户没有选，直接说了"),
        "程序 Steer 不能当成直接回答：{second}"
    );

    let store = SessionStore::open_read_only(data_dir.path(), &id).unwrap();
    let program_message = store
        .events()
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::UserMessage { message, .. }
                if matches!(
                    &message.source,
                    model::MessageSource::User { rpc_id: Some(rpc) }
                        if rpc == "task-report:task-1:report-1"
                ) =>
            {
                Some(message.clone())
            }
            _ => None,
        })
        .expect("程序消息要落日志");
    assert!(
        matches!(program_message.origin, model::MessageOrigin::Program { .. }),
        "程序消息来源=程序：{:?}",
        program_message.origin
    );
}

/// 卡片等待时只发图片/引用/@对象也当回答——工具结果不空，原消息（含这些块）
/// 记成 user/message，原话核对能拿到。
#[tokio::test]
async fn typing_only_media_quotes_and_objects_while_a_question_waits_keeps_them() {
    let server = MockServer::start().await;
    mount(&server, vec![sse(ASK_TWO_SSE), sse(FINAL_TEXT_SSE)], 2).await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();
    assert!(
        service
            .send(send_request("req-media", "要问两个问题"))
            .await
            .is_ok()
    );
    wait_for(&mut events, "question/asked", 2).await;

    let message = UserMessage::new(vec![
        ContentBlock::Image {
            attachment_id: "att-img-1".to_owned(),
            name: "图.png".to_owned(),
            bytes: 123,
            mime: Some("image/png".to_owned()),
            path: Some("/tmp/attachments/att-img-1.png".to_owned()),
            sent_as: None,
        },
        ContentBlock::Quote {
            text: "引用原文".to_owned(),
            source: None,
        },
        ContentBlock::ObjectRef {
            kind: "task".to_owned(),
            id: "task-1".to_owned(),
            title: "查一下".to_owned(),
            version: Some(2),
            task_id: None,
        },
    ])
    .with_origin(model::MessageOrigin::User);
    let typed = service
        .send_message("req-media-reply", message, DeliveryMode::FollowUp)
        .await;
    assert!(typed.is_ok(), "非文字块直接回复应受理：{typed:?}");
    assert!(typed.unwrap().accepted);
    agent.idle().await;

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    let second = String::from_utf8(requests[1].body.clone()).unwrap();
    for expected in [
        "用户没有选，直接说了：",
        "图片：图.png（123 字节，附件 att-img-1）",
        "引用：引用原文",
        "对象：查一下（task task-1 第 2 版）",
    ] {
        assert!(
            second.contains(expected),
            "工具结果缺「{expected}」：{second}"
        );
    }

    let store = SessionStore::open_read_only(data_dir.path(), &id).unwrap();
    let recorded = store
        .events()
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::UserMessage { message, .. }
                if message.content.iter().any(
                    |block| matches!(block, ContentBlock::Image { name, .. } if name == "图.png"),
                ) =>
            {
                Some(message.clone())
            }
            _ => None,
        })
        .expect("直接回答要记成 user/message");
    assert_eq!(recorded.origin, model::MessageOrigin::User, "来源=用户");
    assert!(
        recorded
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::Quote { text, .. } if text == "引用原文")),
        "引用块随消息保留：{recorded:?}"
    );
    assert!(
        recorded
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::ObjectRef { id, .. } if id == "task-1")),
        "对象引用块随消息保留：{recorded:?}"
    );
    assert_eq!(
        turn_ends(data_dir.path(), &id),
        vec![session::TurnEndReason::Completed],
        "本轮 completed"
    );
}

/// 没有待答问题时关掉不答：方法成功、dismissed=false（可辨结果，不报错）。
#[tokio::test]
async fn dismiss_without_pending_questions_reports_nothing() {
    let server = MockServer::start().await;
    mount(&server, vec![sse(FINAL_TEXT_SSE)], 0).await;
    let (agent, _data_dir, _id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());

    let response = service.dismiss_questions(DismissQuestionsRequest {}).await;
    assert!(response.is_ok(), "无待答问题时也要成功：{response:?}");
    assert!(!response.unwrap().dismissed, "无待答问题时 dismissed=false");
}

/// 从请求体里取某个 tool_use_id 的 tool_result 内容（T006.13 形状）。
fn tool_result_payload(body: &str, call_id: &str) -> serde_json::Value {
    let request: serde_json::Value = serde_json::from_str(body).expect("请求体是 JSON");
    for message in request["messages"].as_array().expect("messages") {
        let Some(content) = message["content"].as_array() else {
            continue;
        };
        for block in content {
            if block["type"] == "tool_result" && block["tool_use_id"] == call_id {
                let text = block["content"][0]["text"]
                    .as_str()
                    .expect("tool_result text");
                return serde_json::from_str(text).expect("tool_result 内容是 JSON");
            }
        }
    }
    panic!("找不到 {call_id} 的 tool_result");
}

#[tokio::test]
async fn compact_returns_first_version_shape() {
    let server = MockServer::start().await;
    mount(&server, vec![sse(FINAL_TEXT_SSE)], 0).await;
    let (agent, _data_dir, _id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    // 没有任何可压缩历史：方法要通、结果形状是 Option（None）。
    let response = service.compact(CompactRequest::default()).await;
    assert!(response.is_ok(), "compact 应成功：{response:?}");
    assert!(
        response.unwrap().compacted.is_none(),
        "没有可压缩历史时 compacted=None"
    );
}

#[tokio::test]
async fn status_reports_object_phase_and_pending_questions() {
    let server = MockServer::start().await;
    mount(
        &server,
        vec![sse(FINAL_TEXT_SSE).set_delay(Duration::from_secs(10))],
        0,
    )
    .await;
    let (agent, _data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());

    let idle = service.status(StatusRequest {}).await;
    assert!(idle.is_ok(), "status 应成功：{idle:?}");
    let idle = idle.unwrap();
    assert_eq!(idle.object.session_id, id.as_str());
    assert!(!idle.running, "空闲时 running=false");
    assert_eq!(idle.pending_questions, 0);

    let mut events = service.subscribe_events();
    assert!(service.send(send_request("req-status", "跑")).await.is_ok());
    wait_for(&mut events, "turn/start", 1).await;
    let running = service.status(StatusRequest {}).await;
    assert!(running.is_ok(), "运行中 status 也要成功：{running:?}");
    assert!(running.unwrap().running, "运行中 running=true");
    assert!(service.cancel(CancelRequest::default()).await.is_ok());
    agent.idle().await;
}

#[tokio::test]
async fn events_carry_contiguous_seq_type_and_data() {
    let server = MockServer::start().await;
    mount(&server, vec![sse(FINAL_TEXT_SSE)], 1).await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();

    assert!(
        service
            .send(send_request("req-events", "事件面"))
            .await
            .is_ok()
    );
    agent.idle().await;
    let observed = collect_turn_events(&mut events).await;
    assert!(!observed.is_empty(), "服务事件面要能收到日志事件");

    let types: Vec<&str> = observed
        .iter()
        .map(|event| event.event_type.as_str())
        .collect();
    for expected in ["user/message", "assistant/message", "turn/end"] {
        assert!(types.contains(&expected), "事件面缺 {expected}：{types:?}");
    }
    assert_eq!(observed[0].seq, 1, "服务事件从日志 seq=1 开始");
    let turn_start = observed
        .iter()
        .find(|event| event.event_type == "turn/start")
        .expect("事件面要有 turn/start");
    assert_eq!(
        turn_start.data["turn"], 1,
        "data 是事件字段（不含 type）：{turn_start:?}"
    );
    for pair in observed.windows(2) {
        assert_eq!(pair[1].seq, pair[0].seq + 1, "服务事件 seq 必须连续");
    }

    // 与日志事实逐条对齐（seq/type）。
    let store = SessionStore::open_read_only(data_dir.path(), &id).unwrap();
    let logged: Vec<(u64, &str)> = store
        .events()
        .iter()
        .map(|event| (event.seq, event.kind.type_name()))
        .collect();
    let seen: Vec<(u64, &str)> = observed
        .iter()
        .map(|event| (event.seq, event.event_type.as_str()))
        .collect();
    assert_eq!(seen, logged, "服务事件必须与日志事件一致");
}

/// 消息带来源事实——用户手打=user、程序注入=program（含投递方式），
/// 事件面把同一个字段带给页面；内核程序消息判定读它（旧日志回退见 agent 单测）。
#[tokio::test]
async fn message_origin_is_carried_for_user_and_program_messages() {
    use model::{MessageOrigin, MessageSource};

    let server = MockServer::start().await;
    mount(&server, vec![sse(FINAL_TEXT_SSE), sse(FINAL_TEXT_SSE)], 2).await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();

    // 用户手打。
    assert!(
        service
            .send(send_request("req-origin-user", "用户的话"))
            .await
            .is_ok()
    );
    agent.idle().await;
    let _ = collect_turn_events(&mut events).await;

    // 程序注入（事实与 service 里真实程序注入同一条：origin=program+投递方式）。
    assert!(
        service
            .send_message(
                "task-report:task-1:report-1",
                UserMessage::text(r#"{"kind":"task_report"}"#).as_program("follow-up"),
                DeliveryMode::FollowUp,
            )
            .await
            .is_ok()
    );
    agent.idle().await;
    let observed = collect_turn_events(&mut events).await;

    let store = SessionStore::open_read_only(data_dir.path(), &id).unwrap();
    let mut user_message = None;
    let mut program_message = None;
    for event in store.events() {
        let session::EventKind::UserMessage { message, .. } = &event.kind else {
            continue;
        };
        let rpc = match &message.source {
            MessageSource::User { rpc_id } => rpc_id.clone().unwrap_or_default(),
            _ => continue,
        };
        match rpc.as_str() {
            "req-origin-user" => user_message = Some(message.clone()),
            "task-report:task-1:report-1" => {
                program_message = Some((
                    message.clone(),
                    message.origin.delivery().map(str::to_owned),
                ))
            }
            _ => {}
        }
    }
    let user_message = user_message.expect("用户消息落日志");
    let (program_message, delivery) = program_message.expect("程序消息落日志");
    assert_eq!(user_message.origin, MessageOrigin::User);
    assert_eq!(
        program_message.origin,
        MessageOrigin::program("follow-up"),
        "投递方式细节在：{delivery:?}"
    );
    assert!(
        !agent::is_typed_user_message(&program_message)
            && agent::is_program_message(&program_message),
        "程序注入消息不被当用户话"
    );
    assert!(
        agent::is_typed_user_message(&user_message) && !agent::is_program_message(&user_message),
        "用户消息按用户话判"
    );

    // 事件面把 origin 原样带给页面（页面读这一份，不再按 rpc 前缀猜）。
    let program_event = observed
        .iter()
        .find(|event| {
            event.event_type == "user/message"
                && event.data["message"]["source"]["rpcId"] == "task-report:task-1:report-1"
        })
        .expect("事件面有程序消息");
    assert_eq!(
        program_event.data["message"]["origin"],
        json!({"kind": "program", "delivery": "follow-up"}),
        "事件面 data 带 origin：{program_event:?}"
    );
}

#[tokio::test]
async fn follow_fills_from_last_seq_contiguously() {
    let server = MockServer::start().await;
    mount(&server, vec![sse(FINAL_TEXT_SSE), sse(FINAL_TEXT_SSE)], 2).await;
    let (agent, _data_dir, _id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());

    // 两轮事件。
    assert!(service.send(send_request("req-f1", "一")).await.is_ok());
    agent.idle().await;
    assert!(service.send(send_request("req-f2", "二")).await.is_ok());
    agent.idle().await;
    let all = agent.session_events_from(0);
    assert!(all.len() > 2);

    // 从头补：全部事件、seq 连续、最后序号一致。
    let opening = service.follow(FollowRequest { last_seq: 0 }).await;
    assert!(opening.is_ok(), "follow 应成功：{opening:?}");
    let opening = opening.unwrap();
    assert_eq!(opening.last_seq, agent.last_seq());
    let seqs: Vec<u64> = opening.events.iter().map(|event| event.seq).collect();
    assert_eq!(
        seqs,
        (1..=opening.last_seq).collect::<Vec<_>>(),
        "follow 要连续补齐"
    );
    assert_eq!(opening.events.len(), all.len());

    // 从中途补：只给 lastSeq 之后的事件，不重复。
    let middle = all.len() / 2;
    let middle_seq = all[middle].seq;
    let tail = service
        .follow(FollowRequest {
            last_seq: middle_seq,
        })
        .await
        .unwrap();
    assert_eq!(
        tail.events.first().map(|event| event.seq),
        Some(middle_seq + 1),
        "补齐要从 lastSeq 的下一条开始"
    );
    assert_eq!(tail.events.len(), all.len() - middle - 1);

    // 已是最新：空补齐、序号保持。
    let none = service
        .follow(FollowRequest {
            last_seq: opening.last_seq,
        })
        .await
        .unwrap();
    assert!(none.events.is_empty(), "已经跟到最后没有新事件");
    assert_eq!(none.last_seq, opening.last_seq, "空补齐保持最后序号");
}

#[tokio::test]
async fn events_page_is_turn_aligned_and_budgeted() {
    let server = MockServer::start().await;
    mount(&server, vec![sse(FINAL_TEXT_SSE), sse(FINAL_TEXT_SSE)], 2).await;
    let (agent, _data_dir, _id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());

    for (index, request_id) in ["req-e1", "req-e2"].iter().enumerate() {
        assert!(service.send(send_request(request_id, "页")).await.is_ok());
        agent.idle().await;
        let _ = index;
    }
    let all = agent.session_events_from(0);
    let turn_starts: Vec<u64> = all
        .iter()
        .filter(|event| event.kind.type_name() == "turn/start")
        .map(|event| event.seq)
        .collect();
    assert_eq!(turn_starts.len(), 2, "两轮数据");

    // 默认预算（50/2/500）在只有两轮时：日志耗尽，整段返回、没有更多。
    let whole = service.events(EventsRequest::default()).await;
    assert!(whole.is_ok(), "events 应成功：{whole:?}");
    let whole = whole.unwrap();
    assert_eq!(whole.events.len(), all.len(), "日志耗尽时返回整段");
    assert!(!whole.has_more, "没有更早的页");
    assert_eq!(whole.events[0].seq, 1, "日志耗尽时页首就是日志开头");

    // 收紧轮预算（minMessages=1/minTurns=1）：页首对齐到最近一轮的 turn/start。
    let budget = EventsRequest {
        min_messages: Some(1),
        min_turns: Some(1),
        ..EventsRequest::default()
    };
    let last_turn = service.events(budget.clone()).await;
    assert!(last_turn.is_ok(), "收紧预算的 events 应成功：{last_turn:?}");
    let last_turn = last_turn.unwrap();
    assert!(last_turn.has_more, "只翻最近一轮时还有更早的");
    assert_eq!(
        last_turn.events[0].event_type, "turn/start",
        "页首要落在轮起点"
    );
    assert_eq!(last_turn.events[0].seq, turn_starts[1]);

    // 用 beforeSeq 往回翻（T009.4：beforeSeq 不含本条，传页首 seq）：与上一页首尾相接、不重叠。
    let earlier = service
        .events(EventsRequest {
            before_seq: Some(last_turn.events[0].seq),
            min_messages: Some(1),
            min_turns: Some(1),
            ..EventsRequest::default()
        })
        .await
        .unwrap();
    assert_eq!(
        earlier.events[0].event_type, "turn/start",
        "下一页的页首也是轮起点"
    );
    assert_eq!(
        earlier.events.last().map(|event| event.seq),
        Some(last_turn.events[0].seq - 1),
        "两页首尾相接"
    );
    // 页首之前只剩发送时的 inbox 事件（seq 1），不算额外一轮；hasMore 如实反映。
    assert_eq!(earlier.has_more, earlier.events[0].seq > all[0].seq);

    // maxMessages=1：预算先到，页可能不在轮起点（DSH：预算或耗尽赢过轮对齐）。
    let capped = service
        .events(EventsRequest {
            max_messages: Some(1),
            min_messages: Some(1),
            min_turns: Some(1),
            ..EventsRequest::default()
        })
        .await
        .unwrap();
    assert!(capped.has_more);
    assert_eq!(
        capped
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event.event_type.as_str(),
                    "user/message" | "assistant/message"
                )
            })
            .count(),
        1,
        "maxMessages=1 只允许一条消息"
    );
}

#[tokio::test]
async fn shutdown_cancels_active_turn_and_keeps_log_resumable() {
    let server = MockServer::start().await;
    // 延迟响应：让轮子停在等模型上，用于验证停服务取消。
    mount(
        &server,
        vec![sse(FINAL_TEXT_SSE).set_delay(Duration::from_secs(10))],
        0,
    )
    .await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = Arc::new(ServiceHost::new(agent.clone()));
    let mut events = service.subscribe_events();

    assert!(
        service
            .send(send_request("req-shutdown", "停服务"))
            .await
            .is_ok()
    );
    wait_for(&mut events, "turn/start", 1).await;
    service.shutdown().await;
    agent.idle().await;
    assert_eq!(
        turn_ends(data_dir.path(), &id),
        vec![session::TurnEndReason::Aborted {
            reason: session::AbortCause::User
        }],
        "停服务时正在跑的一轮要按取消收尾"
    );

    // 别处还持着宿主 Arc：shutdown 已显式放锁，返回后立刻能开同一会话。
    let held = Arc::clone(&service);
    assert!(Arc::strong_count(&held) > 1);
    let store = SessionStore::open(data_dir.path(), &id)
        .expect("shutdown 返回后应立刻能重开（写锁已显式释放）");
    drop(held);
    assert!(
        store
            .events()
            .iter()
            .any(|event| matches!(event.kind, session::EventKind::TurnEnd { .. })),
        "日志里要有 turn/end 收尾"
    );
    drop(store);
    drop(service);
    drop(agent);
}

#[tokio::test]
async fn cancel_keeps_queued_program_messages() {
    let server = MockServer::start().await;
    mount(
        &server,
        vec![
            sse(FINAL_TEXT_SSE).set_delay(Duration::from_secs(10)),
            sse(FINAL_TEXT_SSE),
            sse(FINAL_TEXT_SSE),
        ],
        3,
    )
    .await;
    let (agent, data_dir, id) = setup(&server).await;
    let service = ServiceHost::new(agent.clone());
    let mut events = service.subscribe_events();

    service
        .send(send_request("req-run", "跑一轮"))
        .await
        .unwrap();
    wait_for(&mut events, "turn/start", 1).await;
    let queued = service.send(send_request("req-user-a", "用户A")).await;
    assert!(queued.is_ok(), "排队用户消息应受理：{queued:?}");
    assert!(queued.unwrap().accepted, "排队用户消息要 accepted");
    service
        .send_message(
            "task-report:task-1:report-1",
            UserMessage::text("任务报回了").as_program("follow-up"),
            DeliveryMode::FollowUp,
        )
        .await
        .unwrap();

    service.cancel(CancelRequest::default()).await.unwrap();
    service
        .send(send_request("req-after", "取消后新话"))
        .await
        .unwrap();
    agent.idle().await;

    let bodies = server.received_requests().await.unwrap();
    assert_eq!(bodies.len(), 2, "取消 + 新话只发两次模型请求");
    let second: serde_json::Value = serde_json::from_slice(&bodies[1].body).unwrap();
    let texts = user_texts(&second);
    assert!(
        texts.contains(&"任务报回了".to_owned()),
        "程序消息要照旧送到下一轮：{texts:?}"
    );
    assert!(texts.contains(&"取消后新话".to_owned()));
    assert!(
        !texts.contains(&"用户A".to_owned()),
        "用户排队话应被停掉：{texts:?}"
    );

    let store = SessionStore::open_read_only(data_dir.path(), &id).unwrap();
    let canceled = store
        .events()
        .iter()
        .filter(|event| {
            matches!(
                &event.kind,
                session::EventKind::InboxSpliced {
                    outcome: Some(session::InboxOutcome::Canceled),
                    ..
                }
            )
        })
        .count();
    assert!(canceled >= 1, "用户排队话要落 canceled splice");
    assert!(
        !turn_ends(data_dir.path(), &id).is_empty(),
        "取消后这一轮要收尾"
    );

    // 重启恢复后：程序消息已投递的不再重复，用户被清掉的排队话也不出现。
    drop(store);
    drop(service);
    drop(agent);
    let resumed = resume(&server, data_dir.path(), &id).await;
    let service2 = ServiceHost::new(resumed.clone());
    service2
        .send(send_request("req-restart", "重启后新句"))
        .await
        .unwrap();
    resumed.idle().await;
    let bodies = server.received_requests().await.unwrap();
    assert_eq!(bodies.len(), 3, "重启后只多一次模型请求");
    let third: serde_json::Value = serde_json::from_slice(&bodies[2].body).unwrap();
    let third_texts = user_texts(&third);
    // 请求里带的是整段历史；「不重复」看这一轮新追加的那条是重启后新句。
    assert_eq!(third_texts.last().map(String::as_str), Some("重启后新句"));
    assert!(
        !third_texts
            .iter()
            .skip(third_texts.len().saturating_sub(1))
            .any(|text| text == "任务报回了"),
        "程序消息重启后不能作为新消息重复投递：{third_texts:?}"
    );
    assert!(!third_texts.contains(&"用户A".to_owned()));
    let reopened = SessionStore::open_read_only(data_dir.path(), &id).unwrap();
    let program_count = reopened
        .events()
        .iter()
        .filter(|event| {
            matches!(
                &event.kind,
                session::EventKind::UserMessage { message, .. }
                    if message
                        .content
                        .iter()
                        .filter_map(model::ContentBlock::as_text)
                        .collect::<Vec<_>>()
                        .join("")
                        == "任务报回了"
            )
        })
        .count();
    assert_eq!(program_count, 1, "程序消息恰好投递一次");
}

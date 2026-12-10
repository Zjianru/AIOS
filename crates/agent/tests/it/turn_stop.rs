//! 按轮停止：接纳点绑定、已提交的结束记录、原 job owner 的命令结果。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use agent::{
    AgentEvent, Delivery, TurnStopAdmission, TurnStopConclusion, TurnStopJobOutcome, TurnStopMode,
    TurnStopQueue, TurnStopTarget,
};
use model::UserMessage;
use serde_json::json;
use session::SessionStore;
use tools::ToolSet;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer};

use crate::common::{
    FINAL_TEXT_SSE, PARTIAL_TEXT_SSE, ScriptedSseServer, SequenceResponder, SseScript,
    isolated_config, model_config, setup_agent, sse, test_credential, tool_calls_with_inputs_sse,
};

/// 停在指定新轮 TurnStart 提交点的追加钩子。
///
/// session 的 append hook 在日志 fsync 之后、append 返回之前、持有 store 锁时同步调用；
/// 这里只做两件同步事：通知测试已到达提交点，然后在 Condvar 上等放行。钩子内不调用
/// 任何需要该 store 的路径（清队列、结算读日志），否则持锁自锁。测试必须在调
/// `settle_turn_stop`（它会读日志）之前放行；失败时由 `ReleaseGate` 的 Drop 保证界内放行。
struct AppendGate {
    turn: u64,
    armed: AtomicBool,
    entered: tokio::sync::Notify,
    released: Mutex<bool>,
    release_cv: Condvar,
}

impl AppendGate {
    fn new(turn: u64) -> Arc<Self> {
        Arc::new(Self {
            turn,
            armed: AtomicBool::new(true),
            entered: tokio::sync::Notify::new(),
            released: Mutex::new(false),
            release_cv: Condvar::new(),
        })
    }

    fn hook(self: &Arc<Self>) -> session::AppendHook {
        let gate = Arc::clone(self);
        Arc::new(move |events: &[session::Event]| {
            let hit = events.iter().any(|event| {
                matches!(
                    &event.kind,
                    session::EventKind::TurnStart { turn } if *turn == gate.turn
                )
            });
            if !hit || !gate.armed.swap(false, Ordering::SeqCst) {
                return;
            }
            gate.entered.notify_one();
            let mut released = gate.released.lock().expect("append gate 释放锁被毒化");
            while !*released {
                released = gate
                    .release_cv
                    .wait(released)
                    .expect("append gate 释放锁被毒化");
            }
        })
    }

    async fn wait_entered(&self) {
        tokio::time::timeout(Duration::from_secs(10), self.entered.notified())
            .await
            .expect("TurnStart 没有停在提交点");
    }

    fn release(&self) {
        *self.released.lock().expect("append gate 释放锁被毒化") = true;
        self.release_cv.notify_all();
    }
}

/// 测试失败/早退时也放行提交点，避免把钩子连同 store 锁永久卡住。
struct ReleaseGate(Arc<AppendGate>);

impl Drop for ReleaseGate {
    fn drop(&mut self) {
        self.0.release();
    }
}

async fn setup_agent_with_append_hook(
    base_url: &str,
    hook: session::AppendHook,
) -> (
    agent::Agent,
    tempfile::TempDir,
    tempfile::TempDir,
    session::SessionId,
) {
    let data_dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let mut store = session::SessionStore::create(data_dir.path(), cwd.path()).unwrap();
    let id = store.id().clone();
    store.set_append_hook(Some(hook));
    let agent = agent::Agent::create(
        isolated_config(data_dir.path()),
        agent::Deps {
            model: model::DeepSeek::with_catalog_resolution(
                model_config(base_url),
                test_credential(),
            )
            .unwrap(),
            tools: ToolSet::builtin(),
            store,
        },
    )
    .await
    .unwrap();
    (agent, data_dir, cwd, id)
}

fn has_turn_start(events: &[session::Event], turn: u64) -> bool {
    events.iter().any(|event| {
        matches!(
            &event.kind,
            session::EventKind::TurnStart { turn: started } if *started == turn
        )
    })
}

fn message_text(message: &model::Message) -> String {
    message
        .content
        .iter()
        .filter_map(model::ContentBlock::as_text)
        .collect()
}

/// 日志里的用户消息身份：轮号 + 正文。
fn user_messages(events: &[session::Event]) -> Vec<(u64, String)> {
    events
        .iter()
        .filter_map(|event| match &event.kind {
            session::EventKind::UserMessage { turn, message, .. } => {
                Some((*turn, message_text(message)))
            }
            _ => None,
        })
        .collect()
}

fn canceled_user_splices(events: &[session::Event]) -> usize {
    events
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
        .count()
}

fn pgid_alive(pid: i32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &format!("-{pid}")])
        .status()
        .is_ok_and(|status| status.success())
}

fn make_fifo(path: &std::path::Path) {
    let status = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("起 mkfifo");
    assert!(status.success(), "mkfifo 应成功：{status:?}");
}

/// 命令把 pid 写进 FIFO：读到数据就是外部进程已启动的完成信号，不按间隔查文件。
async fn read_fifo_pid(path: &std::path::Path) -> i32 {
    let path = path.to_path_buf();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut raw = String::new();
        let opened = std::fs::File::open(&path)
            .and_then(|mut file| std::io::Read::read_to_string(&mut file, &mut raw));
        let pid = match opened {
            Ok(_) => raw.trim().parse::<i32>().ok(),
            Err(_) => None,
        };
        tx.send(pid).unwrap_or(());
    });
    tokio::time::timeout(Duration::from_secs(20), rx)
        .await
        .expect("等不到命令 pid：FIFO 没有写入")
        .expect("FIFO 读取线程消失")
        .filter(|pid| *pid > 0)
        .expect("命令 pid 读不出来")
}

fn turn_end(events: &[session::Event], turn: u64) -> Option<session::TurnEndReason> {
    events.iter().find_map(|event| match &event.kind {
        session::EventKind::TurnEnd {
            turn: ended,
            reason,
        } if *ended == turn => Some(reason.clone()),
        _ => None,
    })
}

async fn wait_turn_start(agent: &agent::Agent, turn: u64) {
    let mut events = agent.subscribe_session_events();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, events.recv())
            .await
            .expect("等不到 turn/start")
            .expect("会话事件流关闭");
        if matches!(event.kind, session::EventKind::TurnStart { turn: started } if started == turn)
        {
            return;
        }
    }
}

#[tokio::test]
async fn stopping_a_running_turn_settles_the_committed_end_and_its_background_command() {
    let fifo_dir = tempfile::tempdir().expect("fifo 目录");
    let fifo = fifo_dir.path().join("job-pid.fifo");
    make_fifo(&fifo);
    let command = format!(
        "echo $$ > '{}'; trap 'echo stopped > job-stopped; exit 0' TERM; while :; do :; done",
        fifo.display()
    );
    let mut server = ScriptedSseServer::start(vec![
        SseScript {
            frames: tool_calls_with_inputs_sse(&[(
                "call_job",
                "bash",
                json!({
                    "description": "等停止信号",
                    "command": command,
                    "run_in_background": true
                }),
            )]),
            hold: false,
        },
        SseScript {
            frames: PARTIAL_TEXT_SSE.to_owned(),
            hold: true,
        },
    ]);
    let (agent, data_dir, cwd, id) = setup_agent(&server.base_url(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("起一个后台命令"), Delivery::FollowUp)
        .await
        .unwrap();
    // 第二个模型请求已经写出帧并停住：这一轮确实在途。
    server.wait_ready().await;
    let pid = read_fifo_pid(&fifo).await;

    let admission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(1),
            TurnStopQueue::ClearUserMessages,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), Some(1));
    assert!(admission.accepted(), "在跑的轮要接纳这次停止");

    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(result.turn, Some(1));
    assert_eq!(result.conclusion, TurnStopConclusion::Stopped, "{result:?}");
    assert_eq!(result.jobs.len(), 1, "{result:?}");
    assert_eq!(result.jobs[0].outcome, TurnStopJobOutcome::Terminated);
    assert!(
        result.message.contains("已停下这一轮"),
        "{}",
        result.message
    );

    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 1),
        Some(session::TurnEndReason::Aborted {
            reason: session::AbortCause::User
        }),
        "原轮结束记录要成功提交"
    );
    assert!(!pgid_alive(pid), "这一轮的命令进程组要退出");
    assert!(
        cwd.path().join("job-stopped").exists(),
        "命令收到 TERM 后自己收尾"
    );
    server.release();
}

#[tokio::test]
async fn a_late_stop_for_an_ended_turn_leaves_the_successor_running() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![
            sse(FINAL_TEXT_SSE.to_owned()),
            sse(FINAL_TEXT_SSE.to_owned()).set_delay(Duration::from_millis(1_000)),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    let (agent, data_dir, _cwd, id) = setup_agent(&server.uri(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("第一轮"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    agent
        .send(UserMessage::text("第二轮"), Delivery::FollowUp)
        .await
        .unwrap();
    wait_turn_start(&agent, 2).await;

    let admission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(1),
            TurnStopQueue::Keep,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), Some(1));
    assert!(!admission.accepted(), "原轮已结束，这次没有请求取消");
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(result.turn, Some(1));
    assert_eq!(
        result.conclusion,
        TurnStopConclusion::TurnEnded,
        "{result:?}"
    );
    assert!(result.jobs.is_empty(), "原轮没有在跑的命令：{result:?}");
    assert!(result.message.contains("已经结束"), "{}", result.message);

    assert!(agent.is_running(), "后继轮不能被这次停止带走");
    agent.idle().await;
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 2),
        Some(session::TurnEndReason::Completed),
        "后继轮照常完成"
    );
}

/// TurnStart 提交点：迟到的旧轮目标只结算旧轮，不能对后继轮的 abort 置位。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_stop_at_the_turn_start_window_does_not_cancel_the_successor() {
    let server = ScriptedSseServer::start(vec![
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
    ]);
    let gate = AppendGate::new(2);
    let (agent, data_dir, _cwd, id) =
        setup_agent_with_append_hook(&server.base_url(), gate.hook()).await;
    let guard = ReleaseGate(Arc::clone(&gate));

    agent
        .send(UserMessage::text("第一轮"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    agent
        .send(UserMessage::text("第二轮"), Delivery::FollowUp)
        .await
        .unwrap();
    gate.wait_entered().await;

    let admission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(1),
            TurnStopQueue::Keep,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), Some(1));
    assert!(
        !admission.accepted(),
        "原轮已经结束，迟到停止不能取消后继轮"
    );

    gate.release();
    drop(guard);
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(result.turn, Some(1));
    assert_eq!(
        result.conclusion,
        TurnStopConclusion::TurnEnded,
        "{result:?}"
    );
    assert!(result.jobs.is_empty(), "{result:?}");
    assert!(result.message.contains("已经结束"), "{}", result.message);

    agent.idle().await;
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 1),
        Some(session::TurnEndReason::Completed)
    );
    assert!(
        has_turn_start(store.events(), 2),
        "后继轮的 TurnStart 已提交"
    );
    assert_eq!(
        turn_end(store.events(), 2),
        Some(session::TurnEndReason::Completed),
        "迟到旧目标不能把后继轮带走"
    );
    assert_eq!(
        user_messages(store.events()),
        vec![(1u64, "第一轮".to_owned()), (2u64, "第二轮".to_owned()),],
        "后继输入留在它自己的轮"
    );
    assert_eq!(server.request_bodies().len(), 2, "两轮各发一次模型请求");
}

/// 新轮目标在 TurnStart 提交点必须能绑定新轮；abort 在领取输入前生效，
/// 排队输入不被吃掉，之后仍能开出下一轮。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_for_the_new_turn_at_the_turn_start_window_binds_it() {
    let server = ScriptedSseServer::start(vec![
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
    ]);
    let gate = AppendGate::new(2);
    let (agent, data_dir, _cwd, id) =
        setup_agent_with_append_hook(&server.base_url(), gate.hook()).await;
    let guard = ReleaseGate(Arc::clone(&gate));

    agent
        .send(UserMessage::text("第一轮"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    agent
        .send(UserMessage::text("第二轮"), Delivery::FollowUp)
        .await
        .unwrap();
    gate.wait_entered().await;

    let admission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(2),
            TurnStopQueue::Keep,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), Some(2), "TurnStart 已提交的新轮要能绑定");
    assert!(admission.accepted(), "新轮目标要请求取消");

    gate.release();
    drop(guard);
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(result.turn, Some(2));
    assert_eq!(result.conclusion, TurnStopConclusion::Stopped, "{result:?}");
    assert!(result.jobs.is_empty(), "{result:?}");
    assert!(
        result.message.contains("已停下这一轮"),
        "{}",
        result.message
    );

    agent.idle().await;
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 1),
        Some(session::TurnEndReason::Completed)
    );
    assert!(has_turn_start(store.events(), 2));
    assert_eq!(
        turn_end(store.events(), 2),
        Some(session::TurnEndReason::Aborted {
            reason: session::AbortCause::User
        }),
        "新轮目标停在原轮"
    );
    assert_eq!(
        user_messages(store.events()),
        vec![(1u64, "第一轮".to_owned())],
        "第 2 轮在领输入前收轮，第二轮输入仍排队"
    );
    assert_eq!(
        server.request_bodies().len(),
        1,
        "第 2 轮没有领取输入，不发模型请求"
    );

    assert!(agent.claim_pending(), "排队的第二轮输入还在");
    agent.idle().await;
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 3),
        Some(session::TurnEndReason::Completed)
    );
    assert_eq!(
        user_messages(store.events()),
        vec![(1u64, "第一轮".to_owned()), (3u64, "第二轮".to_owned()),],
        "排队输入由第 3 轮领取"
    );
    assert_eq!(
        server.request_bodies().len(),
        2,
        "第 1、3 轮各发一次模型请求"
    );
}

/// 迟到的显式旧目标带着 Kind 的清用户队列参数，也只能结算旧轮：后继轮排队的
/// 用户输入不能被删，仍由后继轮领取。
#[tokio::test]
async fn a_late_old_target_stop_keeps_the_successors_queued_input() {
    let mut server = ScriptedSseServer::start(vec![
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
        SseScript {
            frames: PARTIAL_TEXT_SSE.to_owned(),
            hold: true,
        },
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
    ]);
    let (agent, data_dir, _cwd, id) = setup_agent(&server.base_url(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("第一轮"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    agent
        .send(UserMessage::text("第二轮"), Delivery::FollowUp)
        .await
        .unwrap();
    server.wait_ready().await;
    agent
        .send(UserMessage::text("排队的一句"), Delivery::FollowUp)
        .await
        .unwrap();

    let admission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(1),
            TurnStopQueue::ClearUserMessages,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), Some(1));
    assert!(!admission.accepted(), "原轮已经结束，不请求取消当前轮");
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(
        result.conclusion,
        TurnStopConclusion::TurnEnded,
        "{result:?}"
    );

    // 清队权限属于被停的那一轮：旧目标不得删后继轮排队的输入。
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        canceled_user_splices(store.events()),
        0,
        "迟到旧目标不能清用户队列"
    );
    drop(store);

    agent.cancel_with(session::AbortCause::User);
    server.release();
    agent.idle().await;
    assert!(agent.claim_pending(), "排队的输入还在");
    agent.idle().await;

    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 2),
        Some(session::TurnEndReason::Aborted {
            reason: session::AbortCause::User
        })
    );
    assert_eq!(
        turn_end(store.events(), 3),
        Some(session::TurnEndReason::Completed)
    );
    assert_eq!(
        user_messages(store.events()),
        vec![
            (1u64, "第一轮".to_owned()),
            (2u64, "第二轮".to_owned()),
            (3u64, "排队的一句".to_owned()),
        ],
        "排队输入由后继轮领取"
    );
    assert_eq!(server.request_bodies().len(), 3, "三轮各一次模型请求");
}

/// 当前轮的显式目标带着清用户队列参数时，照既有 DSH clear 清用户排队消息，
/// 控制绑定当前轮。
#[tokio::test]
async fn a_current_target_stop_still_clears_queued_user_messages() {
    let mut server = ScriptedSseServer::start(vec![
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
        SseScript {
            frames: PARTIAL_TEXT_SSE.to_owned(),
            hold: true,
        },
    ]);
    let (agent, data_dir, _cwd, id) = setup_agent(&server.base_url(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("第一轮"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    agent
        .send(UserMessage::text("第二轮"), Delivery::FollowUp)
        .await
        .unwrap();
    server.wait_ready().await;
    agent
        .send(UserMessage::text("排队的一句"), Delivery::FollowUp)
        .await
        .unwrap();

    let admission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(2),
            TurnStopQueue::ClearUserMessages,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), Some(2));
    assert!(admission.accepted(), "当前轮目标要请求取消");
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(result.conclusion, TurnStopConclusion::Stopped, "{result:?}");

    server.release();
    agent.idle().await;
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert!(
        canceled_user_splices(store.events()) >= 1,
        "当前轮的清用户队列要落 canceled splice"
    );
    assert_eq!(
        user_messages(store.events()),
        vec![(1u64, "第一轮".to_owned()), (2u64, "第二轮".to_owned()),],
        "排队的用户消息被清掉，已领取的两轮输入保留"
    );
    assert_eq!(
        turn_end(store.events(), 2),
        Some(session::TurnEndReason::Aborted {
            reason: session::AbortCause::User
        })
    );
}

/// 迟到的显式旧目标带 Keep 时不清队也不偷走后继输入的唤醒：排队输入随后继轮
/// 自动领取，不靠手工 claim_pending。
#[tokio::test]
async fn a_late_old_target_keep_stop_does_not_steal_the_successors_wake() {
    let mut server = ScriptedSseServer::start(vec![
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
        SseScript {
            frames: PARTIAL_TEXT_SSE.to_owned(),
            hold: true,
        },
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
    ]);
    let (agent, data_dir, _cwd, id) = setup_agent(&server.base_url(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("第一轮"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    let mut events = agent.subscribe();
    agent
        .send(UserMessage::text("第二轮"), Delivery::FollowUp)
        .await
        .unwrap();
    server.wait_ready().await;
    agent.cancel_with(session::AbortCause::User);
    loop {
        match events.recv().await {
            Ok(AgentEvent::TurnEnded { turn: 2, .. }) => break,
            Ok(_) => {}
            Err(error) => panic!("事件通道关闭: {error}"),
        }
    }
    // 收尾检查之后还有一次显式让出调度：这里投递的消息会点亮 wake latch，
    // 迟到旧目标不能把它清掉。
    agent
        .send(UserMessage::text("排队的一句"), Delivery::FollowUp)
        .await
        .unwrap();
    let admission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(1),
            TurnStopQueue::Keep,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), Some(1));
    assert!(!admission.accepted(), "迟到的旧轮目标不请求取消");

    server.release();
    agent.idle().await;
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 2),
        Some(session::TurnEndReason::Aborted {
            reason: session::AbortCause::User
        })
    );
    assert_eq!(
        turn_end(store.events(), 3),
        Some(session::TurnEndReason::Completed),
        "后继轮由保留的 latch 自动领走排队输入"
    );
    assert_eq!(
        user_messages(store.events()),
        vec![
            (1u64, "第一轮".to_owned()),
            (2u64, "第二轮".to_owned()),
            (3u64, "排队的一句".to_owned()),
        ],
        "排队输入归第 3 轮"
    );
    assert_eq!(server.request_bodies().len(), 3, "三轮各一次模型请求");
}

/// 启动新轮的窗口里，无目标的立即取消必须保留：`wake_driver` 已装好 phase 的
/// abort/cause，`run_turn` 不能换掉它们。当前线程上 send 返回时 spawn 的 kick
/// 还没有获得运行机会。
#[tokio::test]
async fn a_targetless_cancel_before_the_new_turn_runs_is_not_lost() {
    let server = ScriptedSseServer::start(vec![
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
    ]);
    let (agent, data_dir, _cwd, id) = setup_agent(&server.base_url(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("第一轮"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    agent
        .send(UserMessage::text("第二轮"), Delivery::FollowUp)
        .await
        .unwrap();
    // 当前线程：send 返回后同步取消，spawn 的 kick 还没有被调度。
    agent.cancel_with(session::AbortCause::User);
    agent.idle().await;

    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 1),
        Some(session::TurnEndReason::Completed)
    );
    assert!(has_turn_start(store.events(), 2), "新轮的 TurnStart 已提交");
    assert_eq!(
        turn_end(store.events(), 2),
        Some(session::TurnEndReason::Aborted {
            reason: session::AbortCause::User
        }),
        "启动前送达的取消要作用到新轮"
    );
    assert_eq!(
        user_messages(store.events()),
        vec![(1u64, "第一轮".to_owned())],
        "取消在领取输入前生效，第二轮输入不被领走"
    );
    assert_eq!(server.request_bodies().len(), 1, "第 2 轮没有发模型请求");
}

/// 三轮完整回放：第二轮响应延迟，让排队输入在它运行期间进入 next-turn。
/// 返回时第二轮正在跑、排队消息已受理；随后等它的结束事件即可进入同窗口。
async fn setup_delayed_second_turn() -> (
    MockServer,
    agent::Agent,
    tempfile::TempDir,
    tempfile::TempDir,
    session::SessionId,
    tokio::sync::broadcast::Receiver<AgentEvent>,
) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![
            sse(FINAL_TEXT_SSE.to_owned()),
            sse(FINAL_TEXT_SSE.to_owned()).set_delay(Duration::from_millis(3_000)),
            sse(FINAL_TEXT_SSE.to_owned()),
        ]))
        .expect(3)
        .mount(&server)
        .await;
    let (agent, data_dir, cwd, id) = setup_agent(&server.uri(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("第一轮"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    agent
        .send(UserMessage::text("第二轮"), Delivery::FollowUp)
        .await
        .unwrap();
    wait_turn_start(&agent, 2).await;
    let events = agent.subscribe();
    agent
        .send(UserMessage::text("排队的一句"), Delivery::FollowUp)
        .await
        .unwrap();
    (server, agent, data_dir, cwd, id, events)
}

/// 等到第二轮的结束事件：结束记录已提交，后继轮尚未启动。
async fn wait_for_turn_2_end(events: &mut tokio::sync::broadcast::Receiver<AgentEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, events.recv())
            .await
            .expect("等不到 turn/end 2")
            .expect("事件通道关闭");
        if matches!(event, AgentEvent::TurnEnded { turn: 2, .. }) {
            return;
        }
    }
}

/// C-1/D-1 同窗口：TurnEnd(2) 已提交、第 3 轮还没启动时，显式 Turn(2)+Clear
/// 只结算已经结束的第 2 轮；不清第 3 轮的排队输入，也不把取消落到后继。
#[tokio::test]
async fn a_late_old_target_after_the_end_commit_keeps_the_successors_queued_input() {
    let (server, agent, data_dir, _cwd, id, mut events) = setup_delayed_second_turn().await;
    wait_for_turn_2_end(&mut events).await;

    let admission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(2),
            TurnStopQueue::ClearUserMessages,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), Some(2));
    assert!(!admission.accepted(), "已经结束的当前轮不请求取消");
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(result.turn, Some(2));
    assert_eq!(
        result.conclusion,
        TurnStopConclusion::TurnEnded,
        "{result:?}"
    );

    agent.idle().await;
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        canceled_user_splices(store.events()),
        0,
        "迟到旧目标不能删后继轮的排队输入"
    );
    assert_eq!(
        turn_end(store.events(), 2),
        Some(session::TurnEndReason::Completed)
    );
    assert_eq!(
        turn_end(store.events(), 3),
        Some(session::TurnEndReason::Completed),
        "后继轮照常领走排队输入并完成"
    );
    assert_eq!(
        user_messages(store.events()),
        vec![
            (1u64, "第一轮".to_owned()),
            (2u64, "第二轮".to_owned()),
            (3u64, "排队的一句".to_owned()),
        ],
        "排队输入归第 3 轮"
    );
    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 3, "三轮各一次模型请求");
}

/// D-1 同窗口：TurnEnd(2) 已提交、第 3 轮还没启动时，显式 Turn(2)+Keep
/// 只结算第 2 轮；第 3 轮靠保留的唤醒自动领走排队输入。
#[tokio::test]
async fn a_late_old_target_after_the_end_commit_keeps_the_successors_wake() {
    let (server, agent, data_dir, _cwd, id, mut events) = setup_delayed_second_turn().await;
    wait_for_turn_2_end(&mut events).await;

    let admission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(2),
            TurnStopQueue::Keep,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), Some(2));
    assert!(!admission.accepted(), "已经结束的当前轮不请求取消");
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(
        result.conclusion,
        TurnStopConclusion::TurnEnded,
        "{result:?}"
    );

    agent.idle().await;
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 2),
        Some(session::TurnEndReason::Completed)
    );
    assert_eq!(
        turn_end(store.events(), 3),
        Some(session::TurnEndReason::Completed),
        "后继轮由保留的唤醒自动领走排队输入"
    );
    assert_eq!(
        user_messages(store.events()),
        vec![
            (1u64, "第一轮".to_owned()),
            (2u64, "第二轮".to_owned()),
            (3u64, "排队的一句".to_owned()),
        ],
        "排队输入归第 3 轮"
    );
    let requests = server.received_requests().await.expect("请求记录");
    assert_eq!(requests.len(), 3, "三轮各一次模型请求");
}

/// D-1 同窗口的旧无目标入口：TurnEnd(2) 已提交、后继还没接领时，
/// 只读回第 2 轮收据；不把控制落到复用 Arc 上，后继仍自动领取排队输入。
#[tokio::test]
async fn an_admission_point_after_the_end_commit_does_not_cancel_the_successor() {
    let (_server, agent, data_dir, _cwd, id, mut events) = setup_delayed_second_turn().await;
    wait_for_turn_2_end(&mut events).await;

    let admission = agent
        .request_turn_stop(
            TurnStopTarget::AdmissionPoint,
            TurnStopQueue::Keep,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), Some(2), "无目标读回原轮");
    assert!(!admission.accepted(), "已经结束的轮没有可取消的执行");
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(
        result.conclusion,
        TurnStopConclusion::TurnEnded,
        "{result:?}"
    );

    agent.idle().await;
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 2),
        Some(session::TurnEndReason::Completed)
    );
    assert_eq!(
        turn_end(store.events(), 3),
        Some(session::TurnEndReason::Completed),
        "后继轮不能被旧无目标入口带走"
    );
    assert_eq!(
        user_messages(store.events()),
        vec![
            (1u64, "第一轮".to_owned()),
            (2u64, "第二轮".to_owned()),
            (3u64, "排队的一句".to_owned()),
        ],
        "排队输入归第 3 轮"
    );
}

/// D-1 的接领窗口：send 返回时驱动已接领第 2 轮（TurnStart 还没开始提交），
/// 无目标停止绑定这个真实后继，而不是已经结束的第 1 轮。
#[tokio::test]
async fn an_admission_point_before_the_reserved_turn_starts_binds_it() {
    let server = ScriptedSseServer::start(vec![
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
    ]);
    let (agent, data_dir, _cwd, id) = setup_agent(&server.base_url(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("第一轮"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    agent
        .send(UserMessage::text("第二轮"), Delivery::FollowUp)
        .await
        .unwrap();
    // 当前线程：send 返回时 wake_driver 已同步接领第 2 轮，spawn 的 kick 还没被调度。
    let admission = agent
        .request_turn_stop(
            TurnStopTarget::AdmissionPoint,
            TurnStopQueue::ClearUserMessages,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), Some(2), "无目标要绑定已接领的后继");
    assert!(admission.accepted(), "接领后继的停止要请求动作");
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(result.turn, Some(2), "回执只结算接领的后继：{result:?}");

    agent.idle().await;
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        user_messages(store.events()),
        vec![(1u64, "第一轮".to_owned())],
        "无目标停止保留 CLI 清用户队列语义"
    );
    assert!(
        canceled_user_splices(store.events()) >= 1,
        "CLI 清用户队列要落 canceled splice"
    );
}

/// D-1 的启动前取消：send 返回时驱动已接领第 2 轮；无目标 Keep 停止绑定
/// 这个后继并在它领输入前取消，排队输入仍归后面的轮。
#[tokio::test]
async fn an_admission_point_before_the_reserved_turn_starts_stops_it() {
    let server = ScriptedSseServer::start(vec![
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
    ]);
    let (agent, data_dir, _cwd, id) = setup_agent(&server.base_url(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("第一轮"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    agent
        .send(UserMessage::text("第二轮"), Delivery::FollowUp)
        .await
        .unwrap();
    // 当前线程：send 返回时 wake_driver 已同步接领第 2 轮，spawn 的 kick 还没被调度。
    let admission = agent
        .request_turn_stop(
            TurnStopTarget::AdmissionPoint,
            TurnStopQueue::Keep,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), Some(2), "无目标绑定接领的后继");
    assert!(admission.accepted(), "接领后继要请求取消");
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(result.turn, Some(2), "{result:?}");
    assert_eq!(result.conclusion, TurnStopConclusion::Stopped, "{result:?}");

    agent.idle().await;
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 2),
        Some(session::TurnEndReason::Aborted {
            reason: session::AbortCause::User
        }),
        "取消在领取输入前生效"
    );
    assert_eq!(
        user_messages(store.events()),
        vec![(1u64, "第一轮".to_owned())],
        "第二轮输入没被领走"
    );
    drop(store);

    assert!(agent.claim_pending(), "排队的第二轮输入还在");
    agent.idle().await;
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 3),
        Some(session::TurnEndReason::Completed)
    );
    assert_eq!(
        user_messages(store.events()),
        vec![(1u64, "第一轮".to_owned()), (3u64, "第二轮".to_owned())],
        "排队输入由第 3 轮领取"
    );
    assert_eq!(server.request_bodies().len(), 2, "第 1、3 轮各一次模型请求");
}

/// C6 第二行：TurnStart 还没提交时，显式未来轮号不因驱动已接领而获得控制权。
/// 驱动接领后第 2 轮照常开跑并领走排队输入。
#[tokio::test]
async fn a_seen_future_turn_before_its_start_gets_no_control() {
    let server = ScriptedSseServer::start(vec![
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
    ]);
    let (agent, data_dir, _cwd, id) = setup_agent(&server.base_url(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("第一轮"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    agent
        .send(UserMessage::text("第二轮"), Delivery::FollowUp)
        .await
        .unwrap();
    let admission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(2),
            TurnStopQueue::Keep,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), None, "TurnStart 未提交的显式未来轮不可见");
    assert!(!admission.accepted());
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(
        result.conclusion,
        TurnStopConclusion::NoTarget,
        "{result:?}"
    );

    agent.idle().await;
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 2),
        Some(session::TurnEndReason::Completed),
        "接领的后继照常完成"
    );
    assert_eq!(
        user_messages(store.events()),
        vec![(1u64, "第一轮".to_owned()), (2u64, "第二轮".to_owned())],
        "排队输入归第 2 轮"
    );
    assert_eq!(server.request_bodies().len(), 2, "两轮各一次模型请求");
}

#[tokio::test]
async fn a_stop_whose_end_record_cannot_commit_stays_unconfirmed() {
    let mut server = ScriptedSseServer::start(vec![SseScript {
        frames: PARTIAL_TEXT_SSE.to_owned(),
        hold: true,
    }]);
    let (agent, data_dir, _cwd, id) = setup_agent(&server.base_url(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("开始流"), Delivery::FollowUp)
        .await
        .unwrap();
    server.wait_ready().await;
    // 会话写者被显式放掉（停服务收尾同一接口）：结束记录不可能再提交。
    agent.close_session_writer();

    let admission: TurnStopAdmission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(1),
            TurnStopQueue::Keep,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(result.turn, Some(1));
    assert_eq!(
        result.conclusion,
        TurnStopConclusion::Unconfirmed,
        "{result:?}"
    );
    assert!(
        result.message.contains("结束记录没有提交"),
        "{}",
        result.message
    );
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(turn_end(store.events(), 1), None, "没有可核的结束记录");
    server.release();
}

#[tokio::test]
async fn stopping_without_a_turn_is_no_target() {
    let (agent, _data_dir, _cwd, _id) = setup_agent("http://127.0.0.1:1", ToolSet::empty()).await;
    let admission = agent
        .request_turn_stop(
            TurnStopTarget::AdmissionPoint,
            TurnStopQueue::ClearUserMessages,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    assert_eq!(admission.turn(), None);
    assert!(!admission.accepted());
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(
        result.conclusion,
        TurnStopConclusion::NoTarget,
        "{result:?}"
    );
    assert_eq!(result.turn, None);
    assert!(result.jobs.is_empty());
}

#[tokio::test]
async fn an_ended_turn_with_no_jobs_is_confirmed_by_the_job_owner() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![sse(FINAL_TEXT_SSE.to_owned())]))
        .expect(1)
        .mount(&server)
        .await;
    let (agent, _data_dir, _cwd, _id) = setup_agent(&server.uri(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("没有命令的一轮"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;

    let admission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(1),
            TurnStopQueue::Keep,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(
        result.conclusion,
        TurnStopConclusion::TurnEnded,
        "{result:?}"
    );
    assert!(result.jobs.is_empty(), "{result:?}");
    assert!(
        result.message.contains("没有在跑的命令"),
        "{}",
        result.message
    );
}

#[tokio::test]
async fn a_job_owner_that_cannot_confirm_is_unconfirmed_with_the_committed_end() {
    let fifo_dir = tempfile::tempdir().expect("fifo 目录");
    let fifo = fifo_dir.path().join("escaped.fifo");
    make_fifo(&fifo);
    // 后代在自己的进程组里并继续持有输出管道：组信号收不到它，owner 无法确认结束。
    let command = format!(
        "set -m; (while :; do :; done) & echo $! > '{}'; while :; do :; done",
        fifo.display()
    );
    let mut server = ScriptedSseServer::start(vec![
        SseScript {
            frames: tool_calls_with_inputs_sse(&[(
                "call_escaped",
                "bash",
                json!({
                    "description": "留下收不到的后代",
                    "command": command,
                    "run_in_background": true
                }),
            )]),
            hold: false,
        },
        SseScript {
            frames: PARTIAL_TEXT_SSE.to_owned(),
            hold: true,
        },
    ]);
    let (agent, data_dir, _cwd, id) = setup_agent(&server.base_url(), ToolSet::builtin()).await;
    agent
        .send(
            UserMessage::text("起一个收不干净的命令"),
            Delivery::FollowUp,
        )
        .await
        .unwrap();
    server.wait_ready().await;
    let escaped = read_fifo_pid(&fifo).await;

    let admission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(1),
            TurnStopQueue::Keep,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(result.turn, Some(1));
    assert_eq!(
        result.conclusion,
        TurnStopConclusion::Unconfirmed,
        "{result:?}"
    );
    assert_eq!(result.jobs.len(), 1, "{result:?}");
    assert_eq!(result.jobs[0].outcome, TurnStopJobOutcome::Unconfirmed);
    assert!(
        result.message.contains("1 个命令没有确认结束"),
        "{}",
        result.message
    );

    // 结束记录已提交、命令 owner 未确认：两者都在结果里如实分开。
    let store = SessionStore::open_read_only(data_dir.path(), &id).expect("读回会话");
    assert_eq!(
        turn_end(store.events(), 1),
        Some(session::TurnEndReason::Aborted {
            reason: session::AbortCause::User
        })
    );
    drop(
        std::process::Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{escaped}")])
            .status(),
    );
    server.release();
}

#[tokio::test]
async fn a_stop_request_that_cannot_clear_the_inbox_reports_the_original_error() {
    let mut server = ScriptedSseServer::start(vec![SseScript {
        frames: PARTIAL_TEXT_SSE.to_owned(),
        hold: true,
    }]);
    let (agent, _data_dir, _cwd, _id) = setup_agent(&server.base_url(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("开始流"), Delivery::FollowUp)
        .await
        .unwrap();
    server.wait_ready().await;
    agent
        .send(UserMessage::text("排队的一句"), Delivery::FollowUp)
        .await
        .expect("排队消息要受理");
    // 显式关掉会话写者：清 user 队列要写 splice，请求本身失败。
    agent.close_session_writer();
    agent
        .request_turn_stop(
            TurnStopTarget::AdmissionPoint,
            TurnStopQueue::ClearUserMessages,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect_err("写不进会话时停止请求要报原错误");
    server.release();
}

#[tokio::test]
async fn a_seen_turn_ahead_of_the_session_is_no_target() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![sse(FINAL_TEXT_SSE.to_owned())]))
        .expect(1)
        .mount(&server)
        .await;
    let (agent, _data_dir, _cwd, _id) = setup_agent(&server.uri(), ToolSet::builtin()).await;
    agent
        .send(UserMessage::text("只有一轮"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;

    let admission = agent
        .request_turn_stop(
            TurnStopTarget::Turn(9),
            TurnStopQueue::Keep,
            TurnStopMode::CancelTurn,
        )
        .await
        .expect("接纳停止");
    let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
    assert_eq!(
        result.conclusion,
        TurnStopConclusion::NoTarget,
        "{result:?}"
    );
    assert_eq!(result.turn, None);
}

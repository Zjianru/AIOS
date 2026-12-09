//! 按轮停止：接纳点绑定、已提交的结束记录、原 job owner 的命令结果。

use std::time::Duration;

use agent::{
    Delivery, TurnStopAdmission, TurnStopConclusion, TurnStopJobOutcome, TurnStopMode,
    TurnStopQueue, TurnStopTarget,
};
use model::UserMessage;
use serde_json::json;
use session::SessionStore;
use tools::ToolSet;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer};

use crate::common::{
    FINAL_TEXT_SSE, PARTIAL_TEXT_SSE, ScriptedSseServer, SequenceResponder, SseScript, setup_agent,
    sse, tool_calls_with_inputs_sse,
};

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

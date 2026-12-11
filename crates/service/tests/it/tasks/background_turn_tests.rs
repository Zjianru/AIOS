//! ThinAgent 不等、等后台 30 分钟、到点/停止/换轮。

use super::*;

fn attempt_of(fixture: &Fixture, task: &Task) -> tasks::Attempt {
    tasks_store(fixture.data())
        .task(&task.id)
        .unwrap()
        .unwrap()
        .latest_attempt()
        .cloned()
        .expect("有 Attempt")
}

fn background_limit_pending(fixture: &Fixture, attempt_id: tasks::AttemptId) -> bool {
    tasks_store(fixture.data())
        .effect_pending(
            tasks::EffectKind::BackgroundLimit,
            &format!("bg-limit:{attempt_id}"),
        )
        .unwrap()
}

/// 还没到点的到点效果绑定在哪一轮；后继轮会覆盖同一 Attempt 的行。
fn background_limit_turn(fixture: &Fixture, attempt_id: tasks::AttemptId) -> Option<u64> {
    match tasks_store(fixture.data())
        .pending_effect(
            tasks::EffectKind::BackgroundLimit,
            &format!("bg-limit:{attempt_id}"),
        )
        .ok()
        .flatten()?
    {
        tasks::EffectPayload::BackgroundLimit { turn, .. } => Some(turn),
        _ => None,
    }
}

#[tokio::test]
async fn thin_agent_rejects_sleeping_commands_before_dispatch() {
    let fixture = Fixture::new().await;
    set_bash(&fixture.host, true).await;
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-wait",
            "bash",
            &serde_json::json!({
                "description": "不要等",
                "command": "touch started.txt; sleep 60"
            })
            .to_string(),
        ),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("收工"));
    let task = fixture.accept_args(false, write_task_args(), 1).await;
    wait_until("看不到工具结果", || {
        let attempt = attempt_of(&fixture, &task);
        let Some(conversation) = attempt.conversation else {
            return false;
        };
        let Ok(id) = session::SessionId::parse(conversation.as_str()) else {
            return false;
        };
        session::SessionStore::open_read_only(fixture.data(), &id).is_ok_and(|session| {
            session.events().iter().any(|event| {
                matches!(&event.kind, session::EventKind::ToolResult { .. })
                    && serde_json::to_string(&event.kind)
                        .is_ok_and(|value| value.contains(agent::NO_WAIT))
            })
        })
    })
    .await;
    assert!(
        !fixture.cwd.path().join("started.txt").exists(),
        "被拒绝的命令不能真的起进程"
    );
}

#[tokio::test]
async fn background_limit_fires_kills_and_reports_waiting() {
    let fixture = Fixture::new().await;
    set_bash(&fixture.host, true).await;
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_background_limit_ms(1_500);
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-bg",
            "bash",
            &serde_json::json!({
                "description": "等后台",
                "command": "trap 'echo stopped > killed.txt; exit 0' TERM; while true; do :; done",
                "run_in_background": true
            })
            .to_string(),
        ),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("转后台了"));
    let task = fixture.accept_args(false, write_task_args(), 1).await;
    let attempt = attempt_of(&fixture, &task);
    wait_until("到点效果已排", || {
        background_limit_pending(&fixture, attempt.id)
    })
    .await;
    // 到点之前：不结束 Attempt、不报在等。
    let before = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    assert!(
        before
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_none()),
        "后台还在跑时 Attempt 不能结束"
    );
    assert_eq!(
        fixture.host.task_runtime().unwrap().used_seats(),
        1,
        "后台还在跑时这一轮的席位还占着"
    );
    assert!(before.latest_report().is_none(), "不能先合成在等");
    wait_until("到点杀命令并合成在等", || {
        let task = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
        task.latest_report()
            .is_some_and(|report| report.summary.contains("跑过 30 分钟被停"))
    })
    .await;
    assert!(
        fixture.cwd.path().join("killed.txt").exists(),
        "到点要杀掉后台命令"
    );
    assert!(
        !background_limit_pending(&fixture, attempt.id),
        "到点后效果收掉"
    );
}

#[tokio::test]
async fn a_new_turn_supersedes_the_old_background_limit() {
    let fixture = Fixture::new().await;
    set_bash(&fixture.host, true).await;
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_background_limit_ms(1_500);
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-bg",
            "bash",
            &serde_json::json!({
                "description": "等后台",
                "command": "trap 'echo stopped > killed.txt; exit 0' TERM; while true; do :; done",
                "run_in_background": true
            })
            .to_string(),
        ),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("转后台了"));
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("接着说"));
    let task = fixture.accept_args(false, write_task_args(), 1).await;
    let attempt = attempt_of(&fixture, &task);
    wait_until("旧到点已排", || {
        background_limit_pending(&fixture, attempt.id)
    })
    .await;
    // 用户说话开新一轮：旧到点不能再杀命令/报在等。
    fixture
        .host
        .dispatch(Call::TaskSay(TaskSayRequest {
            task_id: task.id.as_str().to_owned(),
            text: "接着做".to_owned(),
            pastes: Vec::new(),
            attachments: Vec::new(),
            object_refs: Vec::new(),
            quotes: Vec::new(),
        }))
        .await
        .expect("说一句");
    wait_until("新一轮开始", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_none())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !fixture.cwd.path().join("killed.txt").exists(),
        "旧到点不能杀掉新一轮的后台命令"
    );
    let task_now = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    assert!(
        task_now
            .latest_report()
            .is_none_or(|report| !report.summary.contains("跑过 30 分钟被停")),
        "旧到点不能合成在等：{:?}",
        task_now.latest_report()
    );
    // 清掉这一轮遗留的后台命令，别把 while 循环留给测试进程。
    drop(
        fixture
            .host
            .dispatch(Call::TaskStop(TaskStopRequest {
                task_id: task.id.as_str().to_owned(),
                mode: StopMode::Now,
            }))
            .await,
    );
    wait_until("收尾命令被杀", || {
        fixture.cwd.path().join("killed.txt").exists()
    })
    .await;
}

#[tokio::test]
async fn stopping_while_waiting_kills_commands_cancels_deadline_and_does_not_report_waiting() {
    let fixture = Fixture::new().await;
    set_bash(&fixture.host, true).await;
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_background_limit_ms(60_000);
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-bg",
            "bash",
            &serde_json::json!({
                "description": "等后台",
                "command": "trap 'echo stopped > killed.txt; exit 0' TERM; while true; do :; done",
                "run_in_background": true
            })
            .to_string(),
        ),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("转后台了"));
    let task = fixture.accept_args(false, write_task_args(), 1).await;
    let attempt = attempt_of(&fixture, &task);
    wait_until("到点已排", || {
        background_limit_pending(&fixture, attempt.id)
    })
    .await;
    assert_eq!(
        fixture.host.task_runtime().unwrap().used_seats(),
        1,
        "轮已结束、后台还在跑：席位仍归这个 Attempt"
    );

    let response = fixture
        .host
        .dispatch(Call::TaskInterrupt(TaskInterruptRequest {
            task_id: task.id.as_str().to_owned(),
            turn: None,
            attempt: None,
        }))
        .await
        .expect("停这一轮");
    let Response::TaskInterrupt(response) = response else {
        panic!("不是停一轮响应");
    };
    assert!(response.interrupted, "{response:?}");
    // 退出以原 job owner 的正式回执为准，不把 trap 文件或旧布尔当收束证明。
    let stop = response.stop.expect("要带按轮回执");
    assert_eq!(stop.turn, Some(1), "回执绑定原已结束轮：{stop:?}");
    assert_eq!(
        stop.settlement,
        service::TurnStopSettlementView::TurnEnded,
        "原结局保留：{stop:?}"
    );
    assert_eq!(stop.jobs.len(), 1, "本次停掉的原受管命令：{stop:?}");
    assert_eq!(
        stop.jobs[0].outcome,
        service::TurnStopJobOutcomeView::Terminated,
        "原 job owner 正式确认退出：{stop:?}"
    );
    wait_until("后台命令被杀", || {
        fixture.cwd.path().join("killed.txt").exists()
    })
    .await;
    assert!(
        !background_limit_pending(&fixture, attempt.id),
        "停止要撤掉到点"
    );
    assert_eq!(
        fixture.host.task_runtime().unwrap().used_seats(),
        0,
        "等后台时停止要放掉席位"
    );
    let task_now = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    assert!(
        task_now.latest_report().is_none(),
        "等后台时停止不合成在等：{:?}",
        task_now.latest_report()
    );
    let latest = task_now.latest_attempt().expect("原 Attempt 还在");
    assert_eq!(
        latest.id, attempt.id,
        "停一轮不换 Attempt，任务照常用于接着做"
    );
    assert!(
        latest.ended_at.is_none(),
        "停一轮不结束 Attempt，任务照常用于接着做"
    );
    drop(
        fixture
            .host
            .dispatch(Call::TaskStop(TaskStopRequest {
                task_id: task.id.as_str().to_owned(),
                mode: StopMode::Now,
            }))
            .await,
    );
}

#[tokio::test]
async fn a_page_target_stop_of_an_idle_background_turn_releases_its_occupancy() {
    let fixture = Fixture::new().await;
    set_bash(&fixture.host, true).await;
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_background_limit_ms(60_000);
    let fifo = fixture.cwd.path().join("page-stop-pid.fifo");
    make_fifo(&fifo);
    let command = format!(
        "echo $$ > '{}'; trap 'echo stopped > page-stop-done; exit 0' TERM; while :; do :; done",
        fifo.display()
    );
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-page-bg",
            "bash",
            &serde_json::json!({
                "description": "等停止信号",
                "command": command,
                "run_in_background": true
            })
            .to_string(),
        ),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("转后台了"));
    let task = fixture.accept_args(false, write_task_args(), 1).await;
    let attempt = attempt_of(&fixture, &task);
    wait_until("到点已排", || {
        background_limit_pending(&fixture, attempt.id)
    })
    .await;
    let pid = read_fifo_i32(&fifo).await;
    assert_eq!(
        fixture.host.task_runtime().unwrap().used_seats(),
        1,
        "轮已结束、后台还在跑：席位仍归这个 Attempt"
    );

    let response = fixture
        .host
        .dispatch(Call::TaskInterrupt(TaskInterruptRequest {
            task_id: task.id.as_str().to_owned(),
            turn: Some(1),
            attempt: Some(1),
        }))
        .await
        .expect("停这一轮");
    let Response::TaskInterrupt(response) = response else {
        panic!("不是停一轮响应");
    };
    assert!(response.interrupted, "{response:?}");
    let stop = response.stop.expect("要带按轮回执");
    assert_eq!(stop.turn, Some(1));
    assert_eq!(stop.settlement, service::TurnStopSettlementView::TurnEnded);
    assert_eq!(stop.jobs.len(), 1, "{stop:?}");
    assert_eq!(
        stop.jobs[0].outcome,
        service::TurnStopJobOutcomeView::Terminated
    );
    assert_eq!(
        fixture.host.task_runtime().unwrap().used_seats(),
        0,
        "原轮已停：原 Attempt 的席位要放掉"
    );
    assert!(
        !background_limit_pending(&fixture, attempt.id),
        "原轮的 30 分钟到点要撤掉"
    );
    assert!(fixture.cwd.path().join("page-stop-done").exists());
    kill_group(pid);
}

#[tokio::test]
async fn a_successor_turn_during_an_idle_stop_keeps_its_own_occupancy() {
    let fixture = Fixture::new().await;
    set_bash(&fixture.host, true).await;
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_background_limit_ms(60_000);
    let first_fifo = fixture.cwd.path().join("first-stop-pid.fifo");
    let second_fifo = fixture.cwd.path().join("second-stop-pid.fifo");
    let first_term = fixture.cwd.path().join("first-stop-term.fifo");
    let first_release = fixture.cwd.path().join("first-stop-release.fifo");
    make_fifo(&first_fifo);
    make_fifo(&second_fifo);
    make_fifo(&first_term);
    make_fifo(&first_release);
    // 原轮的命令收到 TERM 后先报「已进收尾」，再等测试放行才退出：
    // 后继轮在这个结算窗口里起自己的后台命令，不靠固定睡眠撑开竞态。
    let first = format!(
        "echo $$ > '{}'; trap 'echo $$ > \"{}\"; read -r _ < \"{}\"; exit 0' TERM; while :; do :; done",
        first_fifo.display(),
        first_term.display(),
        first_release.display()
    );
    let second = format!(
        "echo $$ > '{}'; trap 'exit 0' TERM; while :; do :; done",
        second_fifo.display()
    );
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-first-bg",
            "bash",
            &serde_json::json!({
                "description": "原轮后台",
                "command": first,
                "run_in_background": true
            })
            .to_string(),
        ),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("转后台了"));
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-second-bg",
            "bash",
            &serde_json::json!({
                "description": "后继轮后台",
                "command": second,
                "run_in_background": true
            })
            .to_string(),
        ),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("第二轮也转后台"));
    let task = fixture.accept_args(false, write_task_args(), 1).await;
    let attempt = attempt_of(&fixture, &task);
    wait_until("到点已排", || {
        background_limit_pending(&fixture, attempt.id)
    })
    .await;
    let first_pid = read_fifo_i32(&first_fifo).await;
    assert_eq!(
        fixture.host.task_runtime().unwrap().used_seats(),
        1,
        "原轮后台占着席位"
    );

    let stop = fixture
        .host
        .dispatch(Call::TaskInterrupt(TaskInterruptRequest {
            task_id: task.id.as_str().to_owned(),
            turn: Some(1),
            attempt: Some(1),
        }));
    let release = first_release.clone();
    let successor = async {
        // 原停止的 TERM 已进陷阱：结算在等命令收尾，后继轮在这个窗口开跑。
        let _ = read_fifo_i32(&first_term).await;
        let say = fixture
            .host
            .dispatch(Call::TaskSay(TaskSayRequest {
                task_id: task.id.as_str().to_owned(),
                text: "接着做".to_owned(),
                pastes: Vec::new(),
                attachments: Vec::new(),
                object_refs: Vec::new(),
                quotes: Vec::new(),
            }))
            .await;
        wait_until("后继轮的到点已排", || {
            background_limit_turn(&fixture, attempt.id) == Some(2)
        })
        .await;
        tokio::task::spawn_blocking(move || {
            use std::io::Write as _;
            std::fs::OpenOptions::new()
                .write(true)
                .open(&release)
                .and_then(|mut file| file.write_all(b"release\n"))
        })
        .await
        .expect("释放线程")
        .expect("放行原命令收尾");
        say
    };
    let (stop, say) = tokio::join!(stop, successor);
    let say = say.expect("新的一句要受理");
    assert!(matches!(say, Response::TaskSay(_)), "{say:?}");
    let stop = stop.expect("停这一轮");
    let Response::TaskInterrupt(response) = stop else {
        panic!("不是停一轮响应");
    };
    let stop = response.stop.expect("要带按轮回执");
    assert_eq!(stop.turn, Some(1));
    assert_eq!(stop.settlement, service::TurnStopSettlementView::TurnEnded);
    assert_eq!(stop.jobs.len(), 1, "{stop:?}");
    assert_eq!(
        stop.jobs[0].outcome,
        service::TurnStopJobOutcomeView::Terminated
    );

    // 后继轮在原停止结算期间用同一 Attempt 起了自己的后台命令并结束：
    // 它的到点与席位不能被原轮的停止顺手清掉。
    assert_eq!(
        background_limit_turn(&fixture, attempt.id),
        Some(2),
        "后继轮的到点还在"
    );
    assert_eq!(
        fixture.host.task_runtime().unwrap().used_seats(),
        1,
        "后继轮的席位不能被原轮停止清掉"
    );
    let second_pid = read_fifo_i32(&second_fifo).await;
    drop(
        fixture
            .host
            .dispatch(Call::TaskStop(TaskStopRequest {
                task_id: task.id.as_str().to_owned(),
                mode: StopMode::Now,
            }))
            .await,
    );
    kill_group(first_pid);
    kill_group(second_pid);
}

#[tokio::test]
async fn idle_pump_does_not_wake_and_resume_wakes_it_once() {
    let fixture = Fixture::new().await;
    let runtime = fixture.host.task_runtime().expect("runtime");
    runtime.set_pump_paused(true);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let baseline = runtime.pump_wake_count();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        runtime.pump_wake_count(),
        baseline,
        "没到点、没暂停变化时泵不该醒"
    );
    runtime.set_pump_paused(false);
    wait_until("恢复后泵醒一次", || {
        runtime.pump_wake_count() > baseline
    })
    .await;
}

#[tokio::test]
async fn exec_pause_alone_keeps_the_pump_asleep_and_resume_wakes_it() {
    let fixture = Fixture::new().await;
    let runtime = fixture.host.task_runtime().expect("runtime");
    runtime.set_exec_paused_for_test(true);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let baseline = runtime.pump_wake_count();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        runtime.pump_wake_count(),
        baseline,
        "exec_paused=true 时没有到点，泵只该等通知"
    );
    runtime.set_exec_paused_for_test(false);
    wait_until("恢复后泵立刻醒", || {
        runtime.pump_wake_count() > baseline
    })
    .await;
}

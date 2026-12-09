//! 报告后保留宿主、backgroundRunning、停止入口。

use super::*;

fn pgid_alive(path: &std::path::Path) -> bool {
    let pid: i32 = std::fs::read_to_string(path)
        .expect("shell.pid")
        .trim()
        .parse()
        .expect("pid");
    std::process::Command::new("kill")
        .args(["-0", &format!("-{pid}")])
        .status()
        .expect("kill -0")
        .success()
}

async fn task_read(fixture: &Fixture, task: &Task) -> service::TaskReadHeader {
    let response = fixture
        .host
        .dispatch(Call::TaskRead(TaskReadRequest {
            view: None,
            task_id: task.id.as_str().to_owned(),
            before_seq: None,
        }))
        .await
        .expect("task-read");
    let Response::TaskRead(response) = response else {
        panic!("不是 task-read");
    };
    response.task
}

/// 让 ThinAgent 起一个后台命令再报回：命令写 shell.pid，循环到 done 或被杀。
async fn report_with_background(fixture: &Fixture, command: &str) -> (Task, std::path::PathBuf) {
    set_bash(&fixture.host, true).await;
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-bg",
            "bash",
            &serde_json::json!({
                "description": "后台命令",
                "command": command,
                "run_in_background": true
            })
            .to_string(),
        ),
    );
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            2,
            "call-report",
            "task_report",
            r#"{"state":"ready","summary":"先报回，后台还在跑"}"#,
        ),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("报了"));
    let task = fixture.accept_args(false, write_task_args(), 1).await;
    let pid_file = fixture.cwd.path().join("shell.pid");
    wait_until("后台命令写 pid", || pid_file.exists()).await;
    wait_until("报告落库", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().cloned())
            .is_some_and(|report| report.state == ReportState::Ready)
    })
    .await;
    (task, pid_file)
}

#[tokio::test]
async fn report_keeps_the_host_with_background_running() {
    let fixture = Fixture::new_with_actions().await;
    let command = "echo $$ > shell.pid; trap 'exit 0' TERM; while [ ! -f done ]; do :; done";
    let (task, _pid) = report_with_background(&fixture, command).await;
    let header = task_read(&fixture, &task).await;
    assert!(!header.running, "报告后 running 要 false：{header:?}");
    assert!(
        header.background_running,
        "报告后后台命令还在跑：{header:?}"
    );
    assert_eq!(
        fixture.host.task_runtime().unwrap().used_seats(),
        0,
        "retained 不占席位"
    );
    let attempt = tasks_store(fixture.data())
        .task(&task.id)
        .unwrap()
        .unwrap()
        .latest_attempt()
        .cloned()
        .unwrap();
    assert!(
        !tasks_store(fixture.data())
            .effect_pending(
                tasks::EffectKind::BackgroundLimit,
                &format!("bg-limit:{}", attempt.id)
            )
            .unwrap(),
        "报告后 retained 不排 BackgroundLimit"
    );
    // 自然结束：不叫醒模型、宿主移除、发 changed。
    let mut channel = fixture
        .host
        .subscribe_task_changed()
        .expect("根宿主 changed 频道");
    std::fs::write(fixture.cwd.path().join("done"), "").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(55);
    loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !task_read(&fixture, &task).await.background_running {
            break;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => panic!("后台命令自然结束"),
        }
    }
    let header = task_read(&fixture, &task).await;
    assert!(!header.running);
    assert!(!header.background_running);
    let received = tokio::time::timeout(Duration::from_secs(1), channel.recv())
        .await
        .expect("移除宿主要发 changed")
        .expect("changed 频道没关");
    assert_eq!(received, task.id.as_str());
    // 会话锁放掉：能只读打开会话（写锁已放开）。
    let conversation = attempt.conversation.unwrap();
    let id = session::SessionId::parse(conversation.as_str()).unwrap();
    // 宿主移除后会话写锁由运行时异步放开；等一个固定短窗口再验（固定延迟，不按状态轮询）。
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        session::SessionStore::open(fixture.data(), &id).is_ok(),
        "宿主移除后会话锁应当放掉"
    );
}

#[tokio::test]
async fn stop_entries_kill_retained_background_commands() {
    let fixture = Fixture::new_with_actions().await;
    let command = "echo $$ > shell.pid; trap 'exit 0' TERM; while [ ! -f done ]; do :; done";
    let (task, pid) = report_with_background(&fixture, command).await;
    let response = fixture
        .host
        .dispatch(Call::TaskInterrupt(TaskInterruptRequest {
            task_id: task.id.as_str().to_owned(),
            turn: None,
            attempt: None,
        }))
        .await
        .expect("停下来");
    let Response::TaskInterrupt(response) = response else {
        panic!("不是 interrupt");
    };
    assert!(response.interrupted, "{response:?}");
    let stop = response.stop.expect("要带按轮回执");
    assert_eq!(stop.settlement, service::TurnStopSettlementView::TurnEnded);
    assert_eq!(stop.turn, Some(1));
    assert_eq!(stop.jobs.len(), 1, "{stop:?}");
    assert_eq!(
        stop.jobs[0].outcome,
        service::TurnStopJobOutcomeView::Terminated
    );
    wait_until("进程组没了", || !pgid_alive(&pid)).await;
    let header = task_read(&fixture, &task).await;
    assert!(!header.running && !header.background_running);
}

#[tokio::test]
async fn immediate_stop_kills_retained_background_commands() {
    let fixture = Fixture::new_with_actions().await;
    let command = "echo $$ > shell.pid; trap 'exit 0' TERM; while [ ! -f done ]; do :; done";
    let (task, pid) = report_with_background(&fixture, command).await;
    let stopped = stop_task(&fixture, &task, StopMode::Now).await;
    assert!(stopped.stopped, "{stopped:?}");
    wait_until("进程组没了", || !pgid_alive(&pid)).await;
}

struct FifoReleaseOnDrop(std::fs::File);

impl Drop for FifoReleaseOnDrop {
    fn drop(&mut self) {
        use std::io::Write as _;

        #[expect(
            clippy::let_underscore_must_use,
            reason = "尽力释放夹具，读端有独立截止兜底"
        )]
        let _ = self.0.write_all(b"cleanup\n");
    }
}

struct RetainedDeadlineFixture {
    fixture: Fixture,
    task: Task,
    live: service::TaskLive,
    attempt: tasks::Attempt,
    conversation: ConversationId,
    job_id: String,
    registered_seq: u64,
    job_turn: u64,
    pgid: u32,
    known_deadline_at: i64,
    past: String,
    _release: FifoReleaseOnDrop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RetainedDeadlineFault {
    NoFault,
    RequestSave,
    ResultSave,
}

/// 安装一次正式的请求写失败：只拦目标根任务从「没有 paused.requestId」到
/// 「有 paused.requestId」的那次 task.value 更新；改线、其它行和资源订单不拦。
///
/// 这是测试临时库上的 SQLite 条件触发器，不是产品路径，也不碰用户目录。
fn install_red_line_request_abort(fixture: &Fixture, task: &Task) {
    let conn = rusqlite::Connection::open(fixture.data().join(service::TASKS_DB_FILE))
        .expect("打开隔离任务库");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("设置 busy timeout");
    let task_id = task.id.as_str().replace('\'', "''");
    let sql = format!(
        "CREATE TRIGGER red_line_pause_request_abort
         BEFORE UPDATE ON task
         FOR EACH ROW
         WHEN OLD.id = '{task_id}'
           AND json_extract(OLD.value, '$.red_line.paused.requestId') IS NULL
           AND json_extract(NEW.value, '$.red_line.paused.requestId') IS NOT NULL
         BEGIN
             SELECT RAISE(ABORT, 'red_line_pause_request_abort');
         END;"
    );
    conn.execute_batch(&sql).expect("安装请求写失败触发器");
}

/// 只撤本次临时库里的请求写失败触发器；正式数据、其它触发器和旧宿主都不动。
fn remove_red_line_request_abort(fixture: &Fixture) {
    let conn = rusqlite::Connection::open(fixture.data().join(service::TASKS_DB_FILE))
        .expect("打开隔离任务库");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("设置 busy timeout");
    conn.execute_batch("DROP TRIGGER red_line_pause_request_abort;")
        .expect("撤掉请求写失败触发器");
}

/// 安装一次正式的结果写失败：只拦目标根同一已存在的非空 paused.requestId
/// 从「没有 result」到「有 result」的那次 task.value 更新。
fn install_red_line_result_abort(fixture: &Fixture, task: &Task) {
    let conn = rusqlite::Connection::open(fixture.data().join(service::TASKS_DB_FILE))
        .expect("打开隔离任务库");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("设置 busy timeout");
    let task_id = task.id.as_str().replace('\'', "''");
    let sql = format!(
        "CREATE TRIGGER red_line_pause_result_abort
         BEFORE UPDATE ON task
         FOR EACH ROW
         WHEN OLD.id = '{task_id}'
           AND json_extract(OLD.value, '$.red_line.paused.requestId') IS NOT NULL
           AND json_extract(OLD.value, '$.red_line.paused.requestId') <> ''
           AND json_extract(OLD.value, '$.red_line.paused.result') IS NULL
           AND json_extract(NEW.value, '$.red_line.paused.requestId')
               = json_extract(OLD.value, '$.red_line.paused.requestId')
           AND json_extract(NEW.value, '$.red_line.paused.result') IS NOT NULL
         BEGIN
             SELECT RAISE(ABORT, 'red_line_pause_result_abort');
         END;"
    );
    conn.execute_batch(&sql).expect("安装结果写失败触发器");
}

/// 只撤本次临时库里的结果写失败触发器；正式数据、其它触发器和旧宿主都不动。
fn remove_red_line_result_abort(fixture: &Fixture) {
    let conn = rusqlite::Connection::open(fixture.data().join(service::TASKS_DB_FILE))
        .expect("打开隔离任务库");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("设置 busy timeout");
    conn.execute_batch("DROP TRIGGER red_line_pause_result_abort;")
        .expect("撤掉结果写失败触发器");
}

async fn prepare_retained_deadline_fixture(
    fault: RetainedDeadlineFault,
) -> RetainedDeadlineFixture {
    prepare_retained_deadline_fixture_with_command(fault, None).await
}

async fn prepare_retained_deadline_fixture_with_command(
    fault: RetainedDeadlineFault,
    command: Option<&str>,
) -> RetainedDeadlineFixture {
    let fixture = Fixture::new_with_actions().await;
    let fifo = fixture.cwd.path().join("red-line-hold.fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .args(["-m", "600"])
            .arg(&fifo)
            .status()
            .expect("启动 mkfifo")
            .success()
    );
    let release = FifoReleaseOnDrop(
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&fifo)
            .expect("双向打开 FIFO，不等作业端"),
    );
    set_bash(&fixture.host, true).await;
    let mut changed = fixture.host.subscribe_task_changed().expect("任务变化频道");
    let mut args = write_task_args();
    let title = "验证硬期限停止保留后台作业";
    args["title"] = title.into();
    args["cost_limit_usd"] = 100.0.into();
    args["estimate_minutes"] = 30.into();
    let command =
        command.unwrap_or("exec 3<> red-line-hold.fifo || exit 1; IFS= read -r -t 20 -u 3");
    fixture.router.push_thin_for_title(
        title,
        crate::common::tool_use_sse(
            1,
            "deadline-bg",
            "bash",
            &serde_json::json!({
                "description": "有界的后台作业",
                "command": command,
                "run_in_background": true,
            })
            .to_string(),
        ),
    );
    fixture.router.push_thin_for_title(
        title,
        crate::common::tool_use_sse(
            2,
            "deadline-report",
            "task_report",
            r#"{"state":"ready","summary":"先报回，后台还在跑"}"#,
        ),
    );
    fixture
        .router
        .push_thin_for_title(title, crate::common::text_sse("已报回"));
    let task = fixture.accept_args(false, args, 1).await;
    let stream = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let stream = fixture
                .host
                .task_stream(task.id.as_str(), 0)
                .await
                .expect("打开原任务会话的事件流");
            if stream.live.is_some() {
                break stream;
            }
            while changed.recv().await.expect("任务变化频道") != task.id.as_str() {}
        }
    })
    .await
    .expect("等原任务宿主上线");
    let session_id = stream.session_id.clone();
    let mut live = stream.live.expect("原任务可订阅");
    let mut events = stream.follow.events;
    let is_report_result = |event: &service::ServiceEvent| {
        event.event_type == "tool/result"
            && event.data["message"]["toolCallId"] == "deadline-report"
    };
    let reported = tokio::time::timeout(Duration::from_secs(8), async {
        if let Some(event) = events.iter().find(|event| is_report_result(event)) {
            return event.clone();
        }
        loop {
            let event = live.events.recv().await.expect("原会话的事件流");
            if is_report_result(&event) {
                break event;
            }
            events.push(event);
        }
    })
    .await
    .expect("等同一次报告工具完成");
    assert_ne!(reported.data["message"]["isError"], true);
    assert!(
        task_read(&fixture, &task).await.background_running,
        "报告后原保留后台仍在跑"
    );

    let stored = tasks_store(fixture.data())
        .task(&task.id)
        .expect("读取原任务")
        .expect("原任务存在");
    let attempt = stored.latest_attempt().expect("原 Attempt");
    assert!(attempt.ended_at.is_some(), "必须是报告后保留的后台");
    let conversation = attempt.conversation.as_ref().expect("原会话");
    assert_eq!(session_id, conversation.as_str());
    let registered = events
        .iter()
        .find(|event| {
            event.event_type == "job/registered"
                && event.data["toolCall"]["callId"] == "deadline-bg"
        })
        .expect("正式登记应指向这次后台调用");
    let job_id = registered.data["jobId"]
        .as_str()
        .expect("已登记作业的 ID")
        .to_owned();
    let registered_seq = registered.seq;
    let jobs = live.host.agent().running_jobs();
    let job = jobs
        .iter()
        .find(|job| job.id == job_id)
        .expect("该作业仍在跑");
    let job_turn = job.turn;
    let pgid = job.pid;

    // 已知的整秒硬期限：读回按独立时间戳精确核对，不以「在过去」代证。
    let deadline_secs = chrono::Local::now().timestamp() - 60;
    let known_deadline_at = deadline_secs * 1000;
    let past = {
        use chrono::TimeZone as _;
        chrono::Local
            .timestamp_opt(deadline_secs, 0)
            .earliest()
            .expect("已知整秒的本地时刻")
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    };

    match fault {
        RetainedDeadlineFault::NoFault => {}
        RetainedDeadlineFault::RequestSave => install_red_line_request_abort(&fixture, &task),
        RetainedDeadlineFault::ResultSave => install_red_line_result_abort(&fixture, &task),
    }

    RetainedDeadlineFixture {
        fixture,
        task,
        live,
        attempt: attempt.clone(),
        conversation: conversation.clone(),
        job_id,
        registered_seq,
        job_turn,
        pgid,
        known_deadline_at,
        past,
        _release: release,
    }
}

/// E2b/E3a 共用的正式结果写失败准备：只经原 ActionAct 改线，再用已有同步
/// `ExecLinesUpdate` 触发一次正式检查，等原后台作业真实结算并核对同一次暂停。
struct RedLineResultFailureFixture {
    fixture: Fixture,
    task: Task,
    live: service::TaskLive,
    before: Task,
    pause: tasks::RedLinePause,
    known_deadline_at: i64,
    failure_changed: bool,
    _release: FifoReleaseOnDrop,
}

async fn trigger_red_line_result_save_failure() -> RedLineResultFailureFixture {
    let RetainedDeadlineFixture {
        fixture,
        task,
        mut live,
        attempt: _,
        conversation: _,
        job_id,
        registered_seq,
        job_turn: _,
        pgid,
        known_deadline_at,
        past,
        _release,
    } = prepare_retained_deadline_fixture(RetainedDeadlineFault::ResultSave).await;
    let store = tasks_store(fixture.data());
    let before = store.task(&task.id).expect("读原任务").expect("原任务存在");
    let before_attempts: Vec<tasks::Attempt> = before
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter().cloned())
        .collect();
    let before_reports = before.reports.clone();
    assert!(
        before_reports
            .iter()
            .any(|report| report.state == ReportState::Ready),
        "夹具必须已有正式 ready 报告：{before_reports:?}"
    );
    // 让真实泵先停着，后面只用已有同步设置入口做一次可确定的结果事务尝试。
    fixture
        .host
        .task_runtime()
        .expect("任务运行时")
        .set_pump_paused(true);
    let mut changed = fixture.host.subscribe_task_changed().expect("任务变化频道");

    let response = fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "task_red_lines".to_owned(),
            details: serde_json::json!({"task_id": task.id.as_str(), "deadline_local": past}),
        }))
        .await
        .expect("通过正式动作改硬期限");
    assert!(matches!(response, Response::ActionAct(_)));
    // 清掉改线自己的通知，再给结果保存路径留下唯一一个 task-changed 观察点。
    while changed.try_recv().is_ok() {}
    fixture
        .host
        .dispatch(Call::ExecLinesUpdate(service::ExecLinesUpdateRequest {
            yellow_pct: None,
            red_pct: None,
            color: None,
            notify: None,
        }))
        .await
        .expect("同步完成一次红线检查");
    let mut failure_changed = false;
    while let Ok(id) = changed.try_recv() {
        if id == task.id.as_str() {
            failure_changed = true;
        }
    }

    let settled = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = live.events.recv().await.expect("原会话事件流");
            if event.event_type == "job/settled" && event.data["jobId"] == job_id.as_str() {
                break event;
            }
        }
    })
    .await
    .expect("结果写失败后仍必须真实结算原后台作业");
    assert!(settled.seq > registered_seq, "结算必须在同一作业登记之后");
    assert_eq!(settled.data["status"], "killed");
    assert_eq!(settled.data["cause"], "kill");
    assert!(!process_group_alive(pgid), "原后台进程组必须已经结束");

    let read_back = store.task(&task.id).expect("读原任务").expect("原任务存在");
    assert_eq!(
        read_back.red_line.deadline_at,
        Some(known_deadline_at),
        "正式改线必须精确写入原硬期限"
    );
    let pause = read_back
        .red_line
        .paused
        .as_ref()
        .expect("请求已保存，失败的是结果持久化")
        .clone();
    assert_eq!(pause.cause, "deadline");
    assert!(
        pause
            .request_id
            .as_deref()
            .is_some_and(|request_id| !request_id.is_empty()),
        "持久暂停的 requestId 必须保留：{pause:?}"
    );
    assert!(
        pause.result.is_none(),
        "结果写失败不能留下 durable result：{pause:?}"
    );
    assert_eq!(
        read_back
            .runs
            .iter()
            .flat_map(|run| run.attempts.iter().cloned())
            .collect::<Vec<_>>(),
        before_attempts,
        "结果写失败不能替换原 Attempt"
    );
    assert_eq!(
        read_back.reports, before_reports,
        "结果写失败不能替换原报告"
    );

    RedLineResultFailureFixture {
        fixture,
        task,
        live,
        before: read_back,
        pause,
        known_deadline_at,
        failure_changed,
        _release,
    }
}

/// 正式 shutdown 后在同一 data/cwd 上按生产装配重开；旧宿主和原 live 先释放。
/// `open_graph_host` 返回即表示启动复核已经跑完，后续读不再给它补签的机会。
async fn reopen_after_formal_shutdown(fixture: Fixture, live: service::TaskLive) -> Fixture {
    fixture.host.shutdown().await;
    let Fixture {
        _server,
        data,
        cwd,
        router,
        host: old_host,
    } = fixture;
    drop(old_host);
    drop(live);
    // 同一 data/cwd、同一 HTTP 脚本，立即走原图流程的生产装配重开；不 yield 重试。
    let host = open_graph_host(&_server, data.path(), cwd.path()).await;
    assert_eq!(
        host.info().root,
        service::RootState::Ok,
        "同一 data/cwd 必须完成一次真正的启动"
    );
    Fixture {
        _server,
        data,
        cwd,
        router,
        host,
    }
}

async fn work_snapshot_json(fixture: &Fixture) -> Value {
    let response = fixture
        .host
        .dispatch(Call::Work(service::WorkRequest {}))
        .await
        .expect("工作快照");
    serde_json::to_value(response).expect("工作快照 JSON")
}

fn root_control<'a>(work_json: &'a Value, task: &Task) -> &'a Value {
    work_json["controls"]
        .as_array()
        .expect("Work 要带 controls 数组")
        .iter()
        .find(|control| control["rootTaskId"] == task.id.as_str())
        .unwrap_or_else(|| panic!("Work 缺本次根控制摘要：{work_json}"))
}

/// Work 与 Kind 的 wait 投影共用同一条否定断言：只筛同根，不允许出现
/// 「控制结果待确认」或「花费到了上限或到了硬期限，已暂停」；其它正式待决可保留。
fn assert_no_pause_wait_items(wait_json: &Value, task: &Task) {
    let wait = wait_json["wait"].as_array().expect("wait 数组");
    let bad: Vec<&Value> = wait
        .iter()
        .filter(|item| {
            item["taskId"] == task.id.as_str()
                && matches!(
                    item["need"].as_str(),
                    Some("控制结果待确认") | Some("花费到了上限或到了硬期限，已暂停")
                )
        })
        .collect();
    assert!(
        bad.is_empty(),
        "同一根不能出现伪 paused/control wait：{bad:?}；完整 wait：{wait_json}"
    );
}

async fn continue_rejected(
    fixture: &Fixture,
    task: &Task,
    expected_reason: &str,
) -> (tasks::Task, Vec<tasks::Attempt>) {
    let before = tasks_store(fixture.data())
        .task(&task.id)
        .expect("读原任务")
        .expect("原任务存在");
    let attempts_before: Vec<tasks::Attempt> = before
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter().cloned())
        .collect();
    let reason = match fixture
        .host
        .dispatch(Call::TaskContinue(service::TaskContinueRequest {
            task_id: task.id.as_str().to_owned(),
            note: None,
        }))
        .await
    {
        Err(service::ServiceError::TaskUnavailable(reason)) => reason,
        Err(error) => panic!("普通接续必须经正式接缝拒绝：{error:?}"),
        Ok(_) => panic!("到线暂停还在，普通接续必须被拒绝"),
    };
    assert!(
        reason.contains(expected_reason),
        "拒绝原因要包含「{expected_reason}」：{reason}"
    );
    let after = tasks_store(fixture.data())
        .task(&task.id)
        .expect("另一个 Store 读取原任务")
        .expect("原任务存在");
    let attempts_after: Vec<tasks::Attempt> = after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter().cloned())
        .collect();
    assert_eq!(attempts_after, attempts_before, "拒绝接续新增了 Attempt");
    (after, attempts_before)
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn deadline_change_stops_the_same_retained_background_job() {
    let RetainedDeadlineFixture {
        fixture,
        task,
        mut live,
        attempt,
        conversation,
        job_id,
        registered_seq,
        job_turn,
        pgid,
        known_deadline_at,
        past,
        _release,
    } = prepare_retained_deadline_fixture(RetainedDeadlineFault::NoFault).await;
    let mut changed = fixture.host.subscribe_task_changed().expect("任务变化频道");
    let response = fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "task_red_lines".to_owned(),
            details: serde_json::json!({"task_id": task.id.as_str(), "deadline_local": past}),
        }))
        .await
        .expect("通过正式动作改硬期限");
    assert!(matches!(response, Response::ActionAct(_)));

    let settled = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = live.events.recv().await.expect("原会话的事件流");
            if event.event_type == "job/settled" && event.data["jobId"] == job_id.as_str() {
                break event;
            }
        }
    })
    .await
    .expect("改线回执不能代替原作业结算");
    assert!(settled.seq > registered_seq, "结算必须在同一作业登记之后");
    assert_eq!(settled.data["status"], "killed", "不能把自然结束算成停下");
    assert_eq!(settled.data["cause"], "kill");
    let status = std::process::Command::new("/bin/kill")
        .args(["-0", "--", &format!("-{pgid}")])
        .output()
        .expect("核原进程组是否还存在");
    assert!(!status.status.success(), "原进程组 {pgid} 在结算之后仍存活");

    // 同一次请求也要落到原任务这一行：硬期限是刚改到当前以前的那条，请求身份非空，
    // 且请求时刻不早于读回的这条硬期限。
    let read_back = tasks_store(fixture.data())
        .task(&task.id)
        .expect("读取原任务行")
        .expect("原任务存在");
    let deadline_at = read_back
        .red_line
        .deadline_at
        .expect("原任务仍保留改过的硬期限");
    let pause = read_back.red_line.paused.expect("到线暂停请求已保存");
    assert_eq!(pause.cause, "deadline");
    assert!(
        pause
            .request_id
            .as_deref()
            .is_some_and(|request_id| !request_id.is_empty()),
        "到线暂停必须有非空请求身份：{pause:?}"
    );
    assert_eq!(
        deadline_at, known_deadline_at,
        "读回的不是请求里写下的整秒硬期限"
    );
    assert!(
        pause.at >= deadline_at,
        "请求时刻 {} 早于原任务硬期限 {deadline_at}",
        pause.at
    );

    // 同一次暂停还要有正式收束结果：另开 Store 按 JSON 读回。结果必须对得上已有的
    // Attempt、会话与 job/registered 的作业 ID，owner 是真实 Terminated；改线回执、
    // job/settled 或自然结束都不能代替这条记录。结果在作业结算之后才写，订阅在触发前
    // 就开着，用现成的 task-changed 等持久结果，读取新连接，不靠固定延迟。
    let read_pause_result = || {
        let stored = tasks_store(fixture.data())
            .task(&task.id)
            .expect("独立 Store 读原任务")
            .expect("原任务存在");
        serde_json::to_value(&stored).expect("任务行转 JSON")["red_line"]["paused"]["result"]
            .clone()
    };
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let result = read_pause_result();
            if !result.is_null() {
                break result;
            }
            while changed.recv().await.expect("任务变化频道") != task.id.as_str() {}
        }
    })
    .await
    .expect("到线暂停结果要出现在任务行");
    assert!(
        !result.is_null(),
        "同一次到线暂停必须有正式收束结果：{result}"
    );
    assert_eq!(
        result["outcome"], "failedToSettle",
        "本地作业与宿主已确认收束，但外部动作覆盖没有正式来源，不能报已暂停：{result}"
    );
    let result_reason = result["reason"].as_str().unwrap_or_default();
    assert_eq!(
        result_reason,
        "原后台作业已结束；保留后台宿主已确认空闲且关闭写者；已发生执行，但外部动作覆盖没有正式来源，不能确认没有活动效果",
        "公开摘要要保留已核本地 owner 事实并列出具体外部未确认：{result}"
    );
    assert!(
        !result_reason.contains(job_id.as_str()),
        "公开摘要不能泄漏作业身份：{result}"
    );
    let resources = result["resources"]
        .as_array()
        .expect("收束结果要有资源身份数组");
    assert_eq!(resources.len(), 1, "这棵根只有一个保留后台作业：{result}");
    let resource = &resources[0];
    assert_eq!(resource["taskId"], task.id.as_str());
    assert_eq!(resource["attemptId"], attempt.id.0);
    assert_eq!(resource["conversation"], conversation.as_str());
    assert_eq!(resource["turn"], job_turn);
    assert_eq!(resource["jobId"], job_id.as_str());
    assert_eq!(
        resource["ownerResult"], "terminated",
        "必须是原 job owner 的真实 Terminated，而不是 stopped 回执或自然结束"
    );
    // 原保留宿主自身的正式本地收尾：同一 Task/Attempt/会话的空闲、写者关闭与
    // 手动压缩状态必须和原 job 身份一起进这次结果，不能只凭作业结算或空表代签。
    let hosts = result["hosts"]
        .as_array()
        .expect("收束结果要有原宿主观察数组");
    assert_eq!(hosts.len(), 1, "这棵根只有一个保留后台宿主：{result}");
    let host = &hosts[0];
    assert_eq!(host["taskId"], task.id.as_str());
    assert_eq!(host["attemptId"], attempt.id.0);
    assert_eq!(host["conversation"], conversation.as_str());
    assert_eq!(host["idle"], true, "原保留宿主必须确认空闲：{result}");
    assert_eq!(
        host["writerClosed"], true,
        "原会话写者必须确认关闭：{result}"
    );
    assert_eq!(
        host["compaction"], "idle",
        "收尾时手动压缩应确认空闲：{result}"
    );

    // 同一根、同一请求的到线暂停也要从 Work 公共读口的 controls 读到；
    // 旧投影没有 controls 是确定的行为红，用 JSON 断言，不先加 Rust API。
    let work_response = fixture
        .host
        .dispatch(Call::Work(service::WorkRequest {}))
        .await
        .expect("工作快照");
    let work_json = serde_json::to_value(work_response).expect("工作快照 JSON");
    let control = work_json["controls"]
        .as_array()
        .expect("Work 要带 controls 数组")
        .iter()
        .find(|control| control["rootTaskId"] == task.id.as_str())
        .unwrap_or_else(|| panic!("Work 缺本次根控制摘要：{work_json}"));
    assert_eq!(
        control["requestId"],
        pause.request_id.as_deref().expect("暂停请求身份")
    );
    assert_eq!(control["cause"], "deadline");
    assert_eq!(control["at"], pause.at);
    assert_eq!(
        control["state"], "failedToSettle",
        "外部动作覆盖未证时必须显示控制结果待确认，不能写已暂停：{control}"
    );
    assert_eq!(
        control["reason"], result_reason,
        "控制摘要的原因来自同一持久收束结果：{control}"
    );
    let wait_item = work_json["wait"]
        .as_array()
        .expect("wait 数组")
        .iter()
        .find(|item| item["taskId"] == task.id.as_str() && item["kind"] == "control")
        .unwrap_or_else(|| panic!("未确认结果要派生控制等待项：{work_json}"));
    assert_eq!(wait_item["need"], "控制结果待确认");
    assert_eq!(wait_item["body"], control["reason"]);

    // 真实 Kind 读入：先等原报告 relay 消费掉备用回复并收尾，再用正式 Call::Send
    // 让同一根会话先加载随包 aios-guide，再查 aios_query(work)，最后干净收尾。
    let before_kind = crate::common::wait_turns(&fixture.host, fixture.data(), 2).await;
    let turns_before = before_kind
        .iter()
        .filter(|event| matches!(event.kind, session::EventKind::TurnEnd { .. }))
        .count();
    fixture.router.push_kind(crate::common::tool_use_sse(
        10,
        "call-work-skill",
        "skill",
        &serde_json::json!({"name": "aios-guide"}).to_string(),
    ));
    fixture.router.push_kind(crate::common::tool_use_sse(
        11,
        "call-work-query",
        "aios_query",
        &serde_json::json!({"topic": "work"}).to_string(),
    ));
    fixture.router.push_kind(crate::common::text_sse("看过了"));
    fixture
        .host
        .dispatch(Call::Send(send(
            &fixture.host,
            "kind-work-pause",
            "看一下工作页的暂停",
        )))
        .await
        .expect("发送 Kind 查询");
    let kind_events =
        crate::common::wait_turns(&fixture.host, fixture.data(), turns_before + 1).await;
    assert_eq!(
        last_turn_end(&kind_events),
        Some(session::TurnEndReason::Completed),
        "这次 Kind 查询要正常收尾"
    );
    let (content, is_error) = tool_result(&kind_events, "call-work-query");
    assert_ne!(
        is_error,
        Some(true),
        "aios_query(work) 要真实成功：{content}"
    );
    let kind_json: Value = serde_json::from_str(&content).expect("Kind 工作是 JSON");
    let kind_control = kind_json["controls"]
        .as_array()
        .expect("Kind 响应要带 controls 数组")
        .iter()
        .find(|control| control["rootTaskId"] == task.id.as_str())
        .unwrap_or_else(|| panic!("Kind 缺同一根的控制摘要：{kind_json}"));
    assert_eq!(kind_control, control, "Work 与 Kind 必须是同一条控制摘要");
    let kind_wait = kind_json["wait"]
        .as_array()
        .expect("Kind wait 数组")
        .iter()
        .find(|item| item["taskId"] == task.id.as_str() && item["need"] == "控制结果待确认")
        .unwrap_or_else(|| panic!("Kind 缺同一根的控制等待项：{kind_json}"));
    assert_eq!(kind_wait["taskId"], wait_item["taskId"]);
    assert_eq!(kind_wait["need"], wait_item["need"]);
    assert_eq!(kind_wait["reason"], wait_item["body"]);
    assert!(
        fixture.router.state.unexpected.lock().unwrap().is_empty(),
        "这次 Kind 查询不能有意外请求"
    );
    assert!(
        fixture.router.state.kind.lock().unwrap().is_empty(),
        "Kind 脚本应完整消费"
    );

    // 存下暂停时的任务身份、完整 Attempt 列表与暂停事实：普通接续在没有有效红线
    // 接续许可时必须被正式接缝拒绝，不能顺手清掉这次暂停。
    let with_result = tasks_store(fixture.data())
        .task(&task.id)
        .expect("独立 Store 重读原任务")
        .expect("原任务存在");
    let task_id = with_result.id.clone();
    let attempts_before: Vec<tasks::Attempt> = with_result
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter().cloned())
        .collect();
    let pause_before = with_result
        .red_line
        .paused
        .clone()
        .expect("原任务保留到线暂停");
    let reason = match fixture
        .host
        .dispatch(Call::TaskContinue(service::TaskContinueRequest {
            task_id: task_id.as_str().to_owned(),
            note: None,
        }))
        .await
    {
        Err(service::ServiceError::TaskUnavailable(reason)) => reason,
        Err(error) => panic!("普通接续必须经正式接缝拒绝：{error:?}"),
        Ok(_) => panic!("到线暂停还在，普通接续必须被拒绝"),
    };
    assert!(
        reason.contains("到线暂停"),
        "拒绝原因要指明到线暂停：{reason}"
    );

    // 另开一个 Store 重新读取：拒绝不得改任务身份、清暂停或新增 Attempt。
    let after = tasks_store(fixture.data())
        .task(&task_id)
        .expect("另一个 Store 读取原任务")
        .expect("原任务存在");
    assert_eq!(after.id, task_id, "原任务身份变了");
    assert_eq!(
        after.red_line.paused.as_ref(),
        Some(&pause_before),
        "拒绝接续改动了已保存的暂停"
    );
    let attempts_after: Vec<tasks::Attempt> = after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter().cloned())
        .collect();
    assert_eq!(attempts_after, attempts_before, "拒绝接续新增了 Attempt");
}

/// 原正式改线 + 已有隔离保留后台：命令收到 SIGTERM 后写 FIFO 且仍在真实
/// KILL_GRACE 内，测试在收到这个原 owner 信号后才读 Work 和真实 Kind。
/// 暂停时钟并让一个带真实读超时的阻塞任务压住自动推进，Work/Kind 两处读完前
/// 原作业不会被宽限期杀掉；读完显式释放原作业、阻塞任务和时钟。
/// 同一 requestId 在收束中只给 settling 摘要、不生等待项；原作业结算并保存结果后
/// 读回同一请求的终态（本地已核 + 外部覆盖未确认）。
#[cfg(target_os = "macos")]
#[tokio::test]
async fn deadline_change_settling_is_read_back_same_request_before_terminal() {
    struct ResumePauseOnDrop {
        paused: bool,
    }

    impl ResumePauseOnDrop {
        fn resume(mut self) {
            if self.paused {
                tokio::time::resume();
                self.paused = false;
            }
        }
    }

    impl Drop for ResumePauseOnDrop {
        fn drop(&mut self) {
            if self.paused {
                tokio::time::resume();
                self.paused = false;
            }
        }
    }

    struct WriteOnDrop<T: std::io::Write>(T);

    impl<T: std::io::Write> Drop for WriteOnDrop<T> {
        fn drop(&mut self) {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "尽力唤醒夹具线程，阻塞读另有真实截止兜底"
            )]
            let _ = self.0.write_all(b"x");
        }
    }

    let RetainedDeadlineFixture {
        fixture,
        task,
        live: _,
        attempt,
        conversation,
        job_id,
        job_turn,
        pgid,
        past,
        _release,
        ..
    } = prepare_retained_deadline_fixture_with_command(
        RetainedDeadlineFault::NoFault,
        Some(
            "exec 3<> red-line-hold.fifo || exit 1; \
             trap 'printf x > term-signal.fifo; IFS= read -r -t 20 -u 3; exit 0' TERM; \
             IFS= read -r -t 20 -u 3",
        ),
    )
    .await;
    let signal_path = fixture.cwd.path().join("term-signal.fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .args(["-m", "600"])
            .arg(&signal_path)
            .status()
            .expect("启动 mkfifo")
            .success()
    );
    // 原 owner 的真实信号：作业的 TERM trap 写 FIFO。读端是测试自己持有的读写句柄：
    // 打开不等写端，也不会在作业写完关闭后看到 EOF；Drop 时写一个字节中断读线程。
    let mut signal_read = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&signal_path)
        .expect("双向打开 term-signal.fifo");
    let (signal_tx, signal_rx) = std::sync::mpsc::channel();
    let signal_reader = std::thread::spawn(move || {
        use std::io::Read as _;
        let mut byte = [0u8; 1];
        if signal_read.read_exact(&mut byte).is_ok() {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "读线程尽力把真实信号交给等待方；接收端提前结束只发生在失败路径"
            )]
            let _ = signal_tx.send(byte[0]);
        }
    });

    // 冻结时钟期间，这个真实 I/O 阻塞任务让时钟不自动推进；read timeout 是真实截止，
    // 测试失败时也不会把阻塞线程永久留在 runtime 里。
    let (mut hold_read, hold_write) =
        std::os::unix::net::UnixStream::pair().expect("UnixStream 对");
    hold_read
        .set_read_timeout(Some(Duration::from_secs(20)))
        .expect("设置真实读超时");
    let hold = tokio::task::spawn_blocking(move || {
        use std::io::Read as _;
        let mut byte = [0u8; 1];
        hold_read.read_exact(&mut byte)
    });

    tokio::time::pause();
    let pause_guard = ResumePauseOnDrop { paused: true };
    // 这三个释放句柄都声明在暂停守卫之后：unwind 时先放原作业和阻塞线程，最后解除暂停。
    let mut changed = fixture.host.subscribe_task_changed().expect("任务变化频道");
    let job_release = _release;
    let hold_release = WriteOnDrop(hold_write);
    let _signal_interrupt = WriteOnDrop(
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&signal_path)
            .expect("双向打开信号中断端"),
    );

    let response = fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "task_red_lines".to_owned(),
            details: serde_json::json!({"task_id": task.id.as_str(), "deadline_local": past}),
        }))
        .await
        .expect("通过正式动作改硬期限");
    assert!(matches!(response, Response::ActionAct(_)));

    // 原 owner 已收到 TERM：由真实作业的 trap 写 FIFO 触发，不靠固定延时。
    let signal =
        tokio::task::spawn_blocking(move || signal_rx.recv_timeout(Duration::from_secs(6)));
    let signal = signal
        .await
        .expect("信号等待任务不 panic")
        .expect("原 owner 应在真实截止内收到 SIGTERM");
    assert_eq!(signal, b'x');
    signal_reader.join().expect("信号读取线程");

    // 请求在进入收尾前已持久；同一次身份供 Work/Kind 对照。
    let pause = tasks_store(fixture.data())
        .task(&task.id)
        .expect("读取原任务")
        .expect("原任务存在")
        .red_line
        .paused
        .clone()
        .expect("到线暂停请求已保存");
    let request_id = pause
        .request_id
        .clone()
        .filter(|request_id| !request_id.is_empty())
        .expect("到线暂停必须有非空请求身份");

    // Work：同一 requestId、收束中、可读原因、无等待项。
    let Response::Work(work) = fixture
        .host
        .dispatch(Call::Work(service::WorkRequest {}))
        .await
        .expect("工作快照")
    else {
        panic!("工作快照响应");
    };
    let control = work
        .controls
        .iter()
        .find(|control| control.root_task_id == task.id.as_str())
        .unwrap_or_else(|| panic!("Work 缺原根控制摘要：{work:?}"));
    assert_eq!(control.state, "settling");
    assert_eq!(control.request_id.as_deref(), Some(request_id.as_str()));
    assert_eq!(control.cause, "deadline");
    assert_eq!(control.at, pause.at);
    assert_eq!(control.reason, "正在收束本次暂停的在办执行；结果还没保存");
    assert!(
        work.wait.iter().all(|item| {
            item.task_id.as_deref() != Some(task.id.as_str())
                || (item.kind != "paused" && item.kind != "control")
        }),
        "收束中不能生成等待项：{:?}",
        work.wait
    );

    // 真实 Kind 读同一请求：状态、原因、无等待项都与 Work 同源。
    let kind_json = kind_work_snapshot(&fixture.host, fixture.data(), &fixture.router).await;
    let kind_control = kind_json["controls"]
        .as_array()
        .expect("Kind 要带 controls 数组")
        .iter()
        .find(|control| control["rootTaskId"] == task.id.as_str())
        .unwrap_or_else(|| panic!("Kind 缺原根控制摘要：{kind_json}"));
    assert_eq!(kind_control["state"], "settling");
    assert_eq!(
        kind_control["requestId"].as_str(),
        Some(request_id.as_str())
    );
    assert_eq!(kind_control["cause"], "deadline");
    assert_eq!(kind_control["at"].as_i64(), Some(pause.at));
    assert_eq!(
        kind_control["reason"].as_str(),
        Some(control.reason.as_str())
    );
    assert!(
        kind_json["wait"]
            .as_array()
            .expect("Kind 要带 wait 数组")
            .iter()
            .all(|item| {
                item["taskId"] != task.id.as_str()
                    || (item["kind"] != "paused" && item["kind"] != "control")
            }),
        "Kind 收束中不能生成等待项：{kind_json}"
    );

    // 原作业先退出：trap 的 read 得到释放字节后 exit 0。随后放行时钟阻塞任务，
    // 等它真的退出，再解除暂停；后半程的读回按恢复后的真实时间等原 task-changed。
    drop(job_release);
    drop(hold_release);
    hold.await
        .expect("时钟阻塞任务")
        .expect("时钟阻塞任务要读到释放字节");
    pause_guard.resume();

    // 原作业真实结算后，同一请求的正式结果保存；读回原 owner 的终态事实，不再停在
    // settling。原会话可能先关写者，job/settled 不再进会话日志，因此只认正式结果。
    let after = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let current = tasks_store(fixture.data())
                .task(&task.id)
                .expect("读原任务")
                .expect("原任务存在");
            if current
                .red_line
                .paused
                .as_ref()
                .and_then(|pause| pause.result.clone())
                .is_some()
            {
                break current;
            }
            while changed.recv().await.expect("任务变化频道") != task.id.as_str() {}
        }
    })
    .await
    .expect("收束结果应保存");
    let result = after
        .red_line
        .paused
        .as_ref()
        .and_then(|pause| pause.result.clone())
        .expect("收束结果");
    assert_eq!(
        after
            .red_line
            .paused
            .as_ref()
            .and_then(|pause| pause.request_id.clone()),
        Some(request_id.clone()),
        "终态必须绑定同一 requestId"
    );
    assert_eq!(
        result.outcome,
        tasks::RedLinePauseOutcome::FailedToSettle,
        "本地 owner 已核但外部覆盖未证：{result:?}"
    );
    assert!(
        result.reason.contains("外部动作覆盖没有正式来源"),
        "终态要保留具体外部未确认：{result:?}"
    );
    assert_eq!(
        result.resources.len(),
        1,
        "这棵根只有一个保留后台作业：{result:?}"
    );
    let resource = &result.resources[0];
    assert_eq!(resource.task_id, task.id);
    assert_eq!(resource.attempt_id, attempt.id);
    assert_eq!(resource.conversation, conversation.as_str());
    assert_eq!(resource.turn, job_turn);
    assert_eq!(resource.job_id, job_id);
    assert_eq!(
        resource.owner_result,
        tasks::RedLinePauseOwnerResult::Terminated,
        "终态必须绑定原 job owner 的 Terminated，而不是收束中的投影：{result:?}"
    );
    assert!(
        !process_group_alive(pgid),
        "原后台进程组必须在结果保存时真实结束"
    );
    let Response::Work(work) = fixture
        .host
        .dispatch(Call::Work(service::WorkRequest {}))
        .await
        .expect("工作快照")
    else {
        panic!("工作快照响应");
    };
    let control = work
        .controls
        .iter()
        .find(|control| control.root_task_id == task.id.as_str())
        .expect("终态控制摘要");
    assert_eq!(control.state, "failedToSettle");
    assert_eq!(control.request_id.as_deref(), Some(request_id.as_str()));
    assert_eq!(control.reason, result.reason);
    assert!(
        work.wait.iter().any(|item| {
            item.task_id.as_deref() == Some(task.id.as_str())
                && item.kind == "control"
                && item.need == "控制结果待确认"
        }),
        "终态要走原控制等待项：{:?}",
        work.wait
    );
}

/// E2a/E3b 共用的正式请求写失败准备：只经原 ActionAct 改线，用原后台作业的
/// `job/settled` 收尾，再等原 task-changed 后读同一根运行期控制摘要。
struct RedLineRequestFailureFixture {
    fixture: Fixture,
    task: Task,
    live: service::TaskLive,
    before: Task,
    control: Value,
    temporary_request_id: String,
    known_deadline_at: i64,
    _release: FifoReleaseOnDrop,
}

async fn trigger_red_line_request_save_failure() -> RedLineRequestFailureFixture {
    let RetainedDeadlineFixture {
        fixture,
        task,
        mut live,
        attempt,
        conversation: _,
        job_id,
        registered_seq,
        job_turn: _,
        pgid,
        known_deadline_at,
        past,
        _release,
    } = prepare_retained_deadline_fixture(RetainedDeadlineFault::RequestSave).await;
    let store = tasks_store(fixture.data());
    let before = store.task(&task.id).expect("读原任务").expect("原任务存在");
    let before_attempts: Vec<tasks::Attempt> = before
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter().cloned())
        .collect();
    let before_reports = before.reports.clone();
    assert!(
        before_reports
            .iter()
            .any(|report| report.state == ReportState::Ready),
        "夹具必须已有正式 ready 报告：{before_reports:?}"
    );
    let mut changed = fixture.host.subscribe_task_changed().expect("任务变化频道");

    // 正式改硬期限照常提交；只有同一次暂停请求的 paused.requestId 写入被
    // 临时库里的条件 ABORT 拦住。下面不把 ActionAct 回执当暂停结果。
    let response = fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "task_red_lines".to_owned(),
            details: serde_json::json!({"task_id": task.id.as_str(), "deadline_local": past}),
        }))
        .await
        .expect("通过正式动作改硬期限");
    assert!(matches!(response, Response::ActionAct(_)));

    // 请求写失败仍要按原停止路径收掉同一保留后台作业；job/settled 是原 owner 的
    // 真实终态，不是 ActionAct 回执或等待时长。
    let settled = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = live.events.recv().await.expect("原会话事件流");
            if event.event_type == "job/settled" && event.data["jobId"] == job_id.as_str() {
                break event;
            }
        }
    })
    .await
    .expect("请求写失败后仍必须真实结算原后台作业");
    assert!(settled.seq > registered_seq, "结算必须在同一作业登记之后");
    assert_eq!(settled.data["status"], "killed", "不能把自然结束算成停下");
    assert_eq!(settled.data["cause"], "kill");
    assert!(!process_group_alive(pgid), "原后台进程组必须已经结束");

    // 独立原任务读回：新 deadline 精确落库，但请求写失败不能补出一个 persisted
    // paused，也不能替换原 Attempt/原正式报告。
    let read_back = store.task(&task.id).expect("读原任务").expect("原任务存在");
    assert_eq!(
        read_back.red_line.deadline_at,
        Some(known_deadline_at),
        "正式改线必须精确写入原硬期限"
    );
    assert!(
        read_back.red_line.paused.is_none(),
        "请求写失败不能伪造 persisted paused：{:?}",
        read_back.red_line.paused
    );
    assert_eq!(
        read_back
            .runs
            .iter()
            .flat_map(|run| run.attempts.iter().cloned())
            .collect::<Vec<_>>(),
        before_attempts,
        "请求写失败不能替换原 Attempt"
    );
    assert_eq!(
        read_back.reports, before_reports,
        "请求写失败不能替换原报告"
    );
    assert_eq!(
        read_back.latest_attempt().map(|attempt| attempt.id),
        Some(attempt.id),
        "原任务的最新 Attempt 必须仍是同一身份"
    );

    // 失败事实只在运行时内存记录；原 task-changed 触发正式 Work 后，读到同一根、
    // 同一非空 requestId/cause/at 的控制摘要，且原因为「暂停没能持久保存」。
    let work_json = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let work = work_snapshot_json(&fixture).await;
            let found = work["controls"]
                .as_array()
                .and_then(|controls| {
                    controls
                        .iter()
                        .find(|control| control["rootTaskId"] == task.id.as_str())
                })
                .is_some_and(|control| {
                    control["requestId"]
                        .as_str()
                        .is_some_and(|request_id| !request_id.is_empty())
                });
            if found {
                break work;
            }
            while changed.recv().await.expect("任务变化频道") != task.id.as_str() {}
        }
    })
    .await
    .expect("写失败后的原 task-changed 要带来可读的运行时控制摘要");
    let control = root_control(&work_json, &task).clone();
    assert_eq!(control["cause"], "deadline");
    assert_eq!(control["state"], "failedToSettle");
    assert_eq!(
        control["reason"], "暂停没能持久保存",
        "请求写失败必须明确说没持久保存：{control}"
    );
    assert!(
        control["requestId"]
            .as_str()
            .is_some_and(|request_id| !request_id.is_empty()),
        "运行期失败身份必须非空：{control}"
    );
    assert!(
        control["at"]
            .as_i64()
            .is_some_and(|at| at >= known_deadline_at),
        "控制摘要的 at 不应早于这次改后的硬期限：{control}"
    );
    assert_no_pause_wait_items(&work_json, &task);
    let temporary_request_id = control["requestId"]
        .as_str()
        .expect("运行期失败身份必须可读")
        .to_owned();

    RedLineRequestFailureFixture {
        fixture,
        task,
        live,
        before: read_back,
        control,
        temporary_request_id,
        known_deadline_at,
        _release,
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn red_line_request_save_failure_still_stops_the_same_retained_job() {
    let RedLineRequestFailureFixture {
        fixture,
        task,
        live: _,
        before,
        control,
        temporary_request_id: _,
        known_deadline_at,
        _release,
    } = trigger_red_line_request_save_failure().await;

    // 真 Kind 工具链读回同一根同一整条摘要；失败态也不能生成 controlled wait。
    let kind_json = kind_work_snapshot(&fixture.host, fixture.data(), &fixture.router).await;
    let kind_control = root_control(&kind_json, &task);
    assert_eq!(kind_control, &control, "Work 与 Kind 必须是同一条控制摘要");
    assert_no_pause_wait_items(&kind_json, &task);
    assert!(
        fixture.router.state.unexpected.lock().unwrap().is_empty(),
        "这次 Kind 查询不能有意外请求"
    );
    assert!(
        fixture.router.state.kind.lock().unwrap().is_empty(),
        "Kind 脚本应完整消费"
    );

    // 普通接续走正式接缝：运行期失败表会拒绝，两侧 Attempt 列表不变。
    let (after, _attempts_before) = continue_rejected(&fixture, &task, "暂停没能持久保存").await;
    assert!(
        after.red_line.paused.is_none(),
        "接续拒绝不能补出 persisted paused"
    );
    assert_eq!(
        after.red_line.deadline_at,
        Some(known_deadline_at),
        "接续拒绝不能改原硬期限"
    );
    assert_eq!(after.reports, before.reports, "接续拒绝不能改原报告");
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "current_thread")]
async fn restart_checks_current_red_line_before_reopening_admission_after_request_save_failure() {
    let RedLineRequestFailureFixture {
        fixture,
        task,
        live,
        before,
        control: old_control,
        temporary_request_id,
        known_deadline_at,
        _release,
    } = trigger_red_line_request_save_failure().await;
    assert_eq!(old_control["state"], "failedToSettle");
    assert!(
        before.red_line.paused.is_none(),
        "旧运行期失败不能留下 durability 暂停：{:?}",
        before.red_line.paused
    );
    let before_attempts: Vec<tasks::Attempt> = before
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter().cloned())
        .collect();
    let before_reports = before.reports.clone();

    // 只撤这份临时库的请求写失败触发器；旧宿主收尾和重开都是正式路径。
    remove_red_line_request_abort(&fixture);
    fixture.host.shutdown().await;
    let before_thin_requests = fixture.router.bodies(true).len();
    let Fixture {
        _server,
        data,
        cwd,
        router,
        host: old_host,
    } = fixture;
    drop(old_host);
    drop(live);

    // open_graph_host(...).await 返回后到下面同步 exact row 读之间不能再有 await；
    // 若新启动没有在前置完成复核，后台泵不能替它补签。
    let host = open_graph_host(&_server, data.path(), cwd.path()).await;
    assert_eq!(
        router.bodies(true).len(),
        before_thin_requests,
        "启动复核不能开新模型执行"
    );
    let store = tasks_store(data.path());
    let restarted = store.task(&task.id).expect("读原任务").expect("原任务存在");
    assert_eq!(
        restarted.red_line.deadline_at,
        Some(known_deadline_at),
        "启动复核必须保留原当前线"
    );
    let pause = restarted
        .red_line
        .paused
        .as_ref()
        .expect("启动必须为当前已到硬线写一次新的持久暂停请求");
    assert_eq!(pause.cause, "deadline");
    let new_request_id = pause
        .request_id
        .as_deref()
        .expect("新暂停请求必须有非空身份");
    assert!(!new_request_id.is_empty());
    assert_ne!(
        new_request_id, temporary_request_id,
        "启动不能复用上一运行期的临时身份"
    );
    let result = pause
        .result
        .as_ref()
        .expect("新 runtime 没有旧 owner 可代签，必须写 E3a 同等未确认");
    assert_eq!(result.outcome, tasks::RedLinePauseOutcome::FailedToSettle);
    assert_eq!(
        result.reason, "服务重新启动；无法确认原执行的收束结果",
        "启动复核必须明确未确认，不把旧身份或旧结果当历史"
    );
    assert!(
        result.resources.is_empty(),
        "启动复核不能补造 owner 结果：{result:?}"
    );
    assert!(
        result.hosts.is_empty(),
        "启动复核不能补造宿主结果：{result:?}"
    );
    assert!(
        result.gates.is_empty(),
        "启动复核不能补造程序门结果：{result:?}"
    );
    assert!(
        result.milestones.is_empty(),
        "启动复核不能补造里程碑结果：{result:?}"
    );
    assert_eq!(restarted.reports, before_reports, "启动复核不能替换原报告");
    assert_eq!(
        restarted
            .runs
            .iter()
            .flat_map(|run| run.attempts.iter().cloned())
            .collect::<Vec<_>>(),
        before_attempts,
        "启动复核不能补 Attempt 或生成新工作"
    );
    let old_id_leak = serde_json::to_string(&restarted).expect("任务行转 JSON");
    assert!(
        !old_id_leak.contains(&temporary_request_id),
        "旧运行期临时身份不能写进持久任务行"
    );

    let fixture = Fixture {
        _server,
        data,
        cwd,
        router,
        host,
    };

    // 首次正式 Work 读：同一个新请求身份，原线和原工作事实不变，不是旧 ID。
    let work_json = work_snapshot_json(&fixture).await;
    let control = root_control(&work_json, &task).clone();
    assert_eq!(control["requestId"].as_str(), Some(new_request_id));
    assert_eq!(control["cause"], "deadline");
    assert_eq!(control["at"], pause.at);
    assert_eq!(control["state"], "failedToSettle");
    assert_eq!(
        control["reason"], "服务重新启动；无法确认原执行的收束结果",
        "启动复核必须明确未确认，不报已停：{control}"
    );
    assert!(
        !serde_json::to_string(&work_json)
            .expect("Work 转 JSON")
            .contains(&temporary_request_id),
        "旧运行期临时身份不能出现在 Work"
    );
    let wait = work_json["wait"].as_array().expect("wait 数组");
    let wait_item = wait
        .iter()
        .find(|item| item["taskId"] == task.id.as_str() && item["need"] == "控制结果待确认")
        .unwrap_or_else(|| panic!("启动复核的失败必须进原控制等待项：{work_json}"));
    assert_eq!(wait_item["kind"], "control");
    assert_eq!(
        wait_item["body"], "服务重新启动；无法确认原执行的收束结果",
        "等待项正文必须用启动复核的实际原因：{wait_item}"
    );

    let kind_json = kind_work_snapshot(&fixture.host, fixture.data(), &fixture.router).await;
    let kind_control = root_control(&kind_json, &task);
    assert_eq!(kind_control, &control, "Work 与 Kind 必须是同一条控制摘要");
    assert_eq!(
        kind_control["requestId"].as_str(),
        Some(new_request_id),
        "Kind 必须读同一根的新请求身份"
    );
    assert!(
        !serde_json::to_string(&kind_json)
            .expect("Kind 转 JSON")
            .contains(&temporary_request_id),
        "旧运行期临时身份不能出现在 Kind"
    );
    let after_kind = tasks_store(fixture.data())
        .task(&task.id)
        .expect("Kind 后读原任务")
        .expect("原任务存在");
    assert_eq!(
        after_kind
            .runs
            .iter()
            .flat_map(|run| run.attempts.iter().cloned())
            .collect::<Vec<_>>(),
        before_attempts,
        "Kind 读取不能生成新的工作"
    );

    let (after, _attempts_before) = continue_rejected(&fixture, &task, "到线暂停").await;
    assert_eq!(
        after.red_line.paused.as_ref(),
        Some(pause),
        "继续拒绝不能改启动写下的新暂停"
    );
    assert_eq!(
        after.red_line.deadline_at,
        Some(known_deadline_at),
        "继续拒绝不能改原当前线"
    );
    assert_eq!(after.reports, before_reports, "继续拒绝不能改原报告");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn red_line_result_save_failure_keeps_the_same_pause_unconfirmed() {
    let RedLineResultFailureFixture {
        fixture,
        task,
        live: _,
        before,
        pause,
        known_deadline_at,
        failure_changed,
        _release,
    } = trigger_red_line_result_save_failure().await;

    // Work 与 Kind 必须都读同一份结果写失败摘要，不是正常收束/已停/伪等待。
    let work_json = work_snapshot_json(&fixture).await;
    let control = root_control(&work_json, &task).clone();
    assert_eq!(control["requestId"].as_str(), pause.request_id.as_deref());
    assert_eq!(control["cause"], "deadline");
    assert_eq!(control["at"], pause.at);
    assert_eq!(control["state"], "failedToSettle");
    assert_eq!(
        control["reason"], "暂停结果没能持久保存；收束结果待确认",
        "结果写失败要明确未确认：{control}"
    );
    assert_no_pause_wait_items(&work_json, &task);
    assert!(failure_changed, "结果写失败事实可读后必须发原 task-changed");

    let kind_json = kind_work_snapshot(&fixture.host, fixture.data(), &fixture.router).await;
    let kind_control = root_control(&kind_json, &task);
    assert_eq!(kind_control, &control, "Work 与 Kind 必须是同一条控制摘要");
    assert_no_pause_wait_items(&kind_json, &task);
    assert!(
        fixture.router.state.unexpected.lock().unwrap().is_empty(),
        "这次 Kind 查询不能有意外请求"
    );
    assert!(
        fixture.router.state.kind.lock().unwrap().is_empty(),
        "Kind 脚本应完整消费"
    );

    let (after, _attempts_before) = continue_rejected(&fixture, &task, "到线暂停").await;
    assert_eq!(
        after.red_line.paused.as_ref(),
        Some(&pause),
        "继续拒绝不能改已保存的同一暂停"
    );
    assert_eq!(
        after.red_line.deadline_at,
        Some(known_deadline_at),
        "继续拒绝不能改原硬期限"
    );
    assert_eq!(after.reports, before.reports, "继续拒绝不能改原报告");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn restart_rechecks_the_same_durable_red_line_pause_without_a_result() {
    let RedLineResultFailureFixture {
        fixture,
        task,
        live,
        before,
        pause,
        known_deadline_at,
        failure_changed: _,
        _release,
    } = trigger_red_line_result_save_failure().await;
    assert_eq!(
        before.red_line.paused.as_ref(),
        Some(&pause),
        "重启前必须已有同一请求、没有 durable result 的暂停"
    );
    let before_attempts: Vec<tasks::Attempt> = before
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter().cloned())
        .collect();
    let before_reports = before.reports.clone();
    let before_thin_requests = fixture.router.bodies(true).len();

    // 只撤这份临时库的故障触发器；旧宿主的收尾和重开都是正式路径。
    remove_red_line_result_abort(&fixture);
    let fixture = reopen_after_formal_shutdown(fixture, live).await;

    // 首次正式 Work 读：现启动必须已经核过同一已存未结操作，不再停在「收束结果还没保存」。
    let work_json = work_snapshot_json(&fixture).await;
    let control = root_control(&work_json, &task).clone();
    assert_eq!(control["requestId"].as_str(), pause.request_id.as_deref());
    assert_eq!(control["cause"], "deadline");
    assert_eq!(control["at"], pause.at);
    assert_eq!(control["state"], "failedToSettle");
    assert_eq!(
        control["reason"], "服务重新启动；无法确认原执行的收束结果",
        "重启复核必须明确未确认，不沿用旧运行期结果写失败：{control}"
    );
    let wait = work_json["wait"].as_array().expect("wait 数组");
    let wait_item = wait
        .iter()
        .find(|item| item["taskId"] == task.id.as_str() && item["need"] == "控制结果待确认")
        .unwrap_or_else(|| panic!("重启复核的失败必须进原控制等待项：{work_json}"));
    assert_eq!(wait_item["kind"], "control");
    assert_eq!(
        wait_item["body"], "服务重新启动；无法确认原执行的收束结果",
        "等待项正文必须用启动复核的实际原因：{wait_item}"
    );

    let store = tasks_store(fixture.data());
    let stored = store.task(&task.id).expect("读原任务").expect("原任务存在");
    let rechecked = stored
        .red_line
        .paused
        .as_ref()
        .expect("启动复核不能删原暂停要求");
    assert_eq!(rechecked.cause, pause.cause);
    assert_eq!(rechecked.at, pause.at);
    assert_eq!(rechecked.request_id, pause.request_id);
    let result = rechecked
        .result
        .as_ref()
        .expect("启动复核必须把真实缺口持久化");
    assert_eq!(result.outcome, tasks::RedLinePauseOutcome::FailedToSettle);
    assert_eq!(result.reason, "服务重新启动；无法确认原执行的收束结果");
    assert!(
        result.resources.is_empty(),
        "启动复核不能补造 owner 结果：{result:?}"
    );
    assert!(
        result.hosts.is_empty(),
        "启动复核不能补造宿主结果：{result:?}"
    );
    assert!(
        result.gates.is_empty(),
        "启动复核不能补造程序门结果：{result:?}"
    );
    assert!(
        result.milestones.is_empty(),
        "启动复核不能补造里程碑结果：{result:?}"
    );
    assert_eq!(
        stored.red_line.deadline_at,
        Some(known_deadline_at),
        "启动复核不能改当前线"
    );
    assert_eq!(stored.reports, before_reports, "启动复核不能替换原报告");
    assert_eq!(
        stored
            .runs
            .iter()
            .flat_map(|run| run.attempts.iter().cloned())
            .collect::<Vec<_>>(),
        before_attempts,
        "启动复核不能补 Attempt"
    );
    assert_eq!(
        fixture.router.bodies(true).len(),
        before_thin_requests,
        "启动复核不能开新模型执行"
    );

    let kind_json = kind_work_snapshot(&fixture.host, fixture.data(), &fixture.router).await;
    let kind_control = root_control(&kind_json, &task);
    assert_eq!(kind_control, &control, "Work 与 Kind 必须是同一条控制摘要");
    let kind_wait = kind_json["wait"]
        .as_array()
        .expect("Kind wait 数组")
        .iter()
        .find(|item| item["taskId"] == task.id.as_str() && item["need"] == "控制结果待确认")
        .unwrap_or_else(|| panic!("Kind 缺重启复核控制等待项：{kind_json}"));
    assert_eq!(
        kind_wait["reason"], wait_item["body"],
        "Work 与 Kind 的等待原因要同源"
    );
    assert_eq!(
        fixture.router.bodies(true).len(),
        before_thin_requests,
        "Kind 读取不能开任务模型执行"
    );

    let (after, _attempts_before) = continue_rejected(&fixture, &task, "到线暂停").await;
    assert_eq!(
        after.red_line.paused.as_ref(),
        Some(rechecked),
        "继续拒绝不能改启动复核后的同一暂停"
    );
    assert_eq!(
        after.red_line.deadline_at,
        Some(known_deadline_at),
        "继续拒绝不能改当前线"
    );
    assert_eq!(after.reports, before_reports, "继续拒绝不能改原报告");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn restart_result_save_failure_keeps_the_same_pause_unconfirmed() {
    let RedLineResultFailureFixture {
        fixture,
        task,
        live,
        before,
        pause,
        known_deadline_at: _,
        failure_changed: _,
        _release,
    } = trigger_red_line_result_save_failure().await;
    assert_eq!(
        before.red_line.paused.as_ref(),
        Some(&pause),
        "重启前必须已有同一请求、没有 durable result 的暂停"
    );
    let before_attempts: Vec<tasks::Attempt> = before
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter().cloned())
        .collect();
    let before_thin_requests = fixture.router.bodies(true).len();

    // 这份临时库的结果写故障触发器不撤：重开后的启动复核对同一已存请求仍写不进结果。
    let fixture = reopen_after_formal_shutdown(fixture, live).await;

    // 首次正式 Work 读：同一原请求身份必须明确显示结果保存失败，不能回退成「待保存」。
    let work_json = work_snapshot_json(&fixture).await;
    let control = root_control(&work_json, &task).clone();
    assert_eq!(control["requestId"].as_str(), pause.request_id.as_deref());
    assert_eq!(control["cause"], "deadline");
    assert_eq!(control["at"], pause.at);
    assert_eq!(
        control["state"], "failedToSettle",
        "启动复核的结果写失败必须明确未确认：{control}"
    );
    assert_eq!(
        control["reason"], "暂停结果没能持久保存；收束结果待确认",
        "启动复核的结果写失败要读成结果保存失败，不是请求待收束：{control}"
    );
    assert_no_pause_wait_items(&work_json, &task);

    let store = tasks_store(fixture.data());
    let stored = store.task(&task.id).expect("读原任务").expect("原任务存在");
    let rechecked = stored
        .red_line
        .paused
        .as_ref()
        .expect("启动复核不能删原暂停要求");
    assert_eq!(rechecked.cause, pause.cause);
    assert_eq!(rechecked.at, pause.at);
    assert_eq!(rechecked.request_id, pause.request_id);
    assert!(
        rechecked.result.is_none(),
        "结果写失败不能留下 durable result：{rechecked:?}"
    );
    assert_eq!(
        stored
            .runs
            .iter()
            .flat_map(|run| run.attempts.iter().cloned())
            .collect::<Vec<_>>(),
        before_attempts,
        "启动复核不能补 Attempt 或生成新工作"
    );
    assert_eq!(
        fixture.router.bodies(true).len(),
        before_thin_requests,
        "启动复核不能开新模型执行"
    );

    let kind_json = kind_work_snapshot(&fixture.host, fixture.data(), &fixture.router).await;
    let kind_control = root_control(&kind_json, &task);
    assert_eq!(kind_control, &control, "Work 与 Kind 必须是同一条控制摘要");
    assert_no_pause_wait_items(&kind_json, &task);
    assert_eq!(
        fixture.router.bodies(true).len(),
        before_thin_requests,
        "Kind 读取不能开任务模型执行"
    );
}

#[tokio::test]
async fn after_report_stop_retains_and_a_later_immediate_stop_kills() {
    let fixture = Fixture::new_with_actions().await;
    set_bash(&fixture.host, true).await;
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-bg",
            "bash",
            &serde_json::json!({
                "description": "后台命令",
                "command": "echo $$ > shell.pid; trap 'exit 0' TERM; while [ ! -f done ]; do :; done",
                "run_in_background": true
            })
            .to_string(),
        ),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("转后台了"));
    let task = fixture.accept_args(false, write_task_args(), 1).await;
    let pid_file = fixture.cwd.path().join("shell.pid");
    wait_until("后台命令写 pid", || pid_file.exists()).await;
    // 等这一轮真正结束（后台命令还在时会保留 Attempt/席位），收尾停落在空闲会话上，结算确定。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
    loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let header = task_read(&fixture, &task).await;
        if !header.running {
            break;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => panic!("这一轮真正结束：{header:?}"),
        }
    }
    // 收尾停：这一轮还没报、Attempt 未结束，不杀后台命令，转 retained。
    let stopped = stop_task(&fixture, &task, StopMode::AfterReport).await;
    assert!(stopped.stopped, "{stopped:?}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(55);
    let header = loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let header = task_read(&fixture, &task).await;
        if header.background_running {
            break header;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => panic!("收尾停后宿主 retained"),
        }
    };
    assert!(pgid_alive(&pid_file), "收尾停不杀后台命令");
    assert!(
        header.background_running,
        "收尾停后宿主 retained：{header:?}"
    );
    let stopped = stop_task(&fixture, &task, StopMode::Now).await;
    assert!(stopped.stopped, "{stopped:?}");
    wait_until("retained 再立即停杀掉进程组", || {
        !pgid_alive(&pid_file)
    })
    .await;
}

#[tokio::test]
async fn handback_also_retains_the_host_and_stays_stoppable() {
    let fixture = Fixture::new_with_actions().await;
    set_bash(&fixture.host, true).await;
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-bg",
            "bash",
            &serde_json::json!({
                "description": "后台命令",
                "command": "echo $$ > shell.pid; trap 'exit 0' TERM; while [ ! -f done ]; do :; done",
                "run_in_background": true
            })
            .to_string(),
        ),
    );
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            2,
            "call-handback",
            "task_handback",
            r#"{"reason":"做不下去了，先交回"}"#,
        ),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("交回"));
    let task = fixture.accept_args(false, write_task_args(), 1).await;
    let pid_file = fixture.cwd.path().join("shell.pid");
    wait_until("后台命令写 pid", || pid_file.exists()).await;
    wait_until("blocked 报告落库", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().cloned())
            .is_some_and(|report| report.state == ReportState::Blocked)
    })
    .await;
    let header = task_read(&fixture, &task).await;
    assert!(header.background_running, "交回后 retained：{header:?}");
    let stopped = stop_task(&fixture, &task, StopMode::Now).await;
    assert!(stopped.stopped, "{stopped:?}");
    wait_until("交回 retained 也能停掉进程组", || {
        !pgid_alive(&pid_file)
    })
    .await;
}

#[tokio::test]
async fn shutdown_stops_all_running_and_retained_background_commands() {
    let fixture = Fixture::new_with_actions().await;
    set_bash(&fixture.host, true).await;
    let runtime = fixture.host.task_runtime().expect("runtime");
    runtime.set_pump_paused(true);
    let store = tasks_store(fixture.data());
    let mut tasks = Vec::new();
    for (index, title) in ["任务甲", "任务乙"].into_iter().enumerate() {
        let args = serde_json::json!({
            "title": title,
            "quote": "派一个任务",
            "requirement": "等后台命令",
            "dod": "能停掉",
            "write_scope": fixture.cwd.path().join("target.py").to_string_lossy()
        })
        .to_string();
        kind_turn(
            &fixture.host,
            &fixture.router,
            fixture.data(),
            &format!("kind-{index}"),
            &format!(
                "派一个任务 {}",
                fixture.cwd.path().join("target.py").display()
            ),
            index + 1,
            vec![
                crate::common::tool_use_sse(
                    0,
                    &format!("call-accept-{index}"),
                    "task_accept",
                    &args,
                ),
                crate::common::text_sse("已派出"),
            ],
        )
        .await;
        let task = store
            .task_ids()
            .unwrap()
            .into_iter()
            .filter_map(|id| store.task(&id).ok().flatten())
            .find(|task| task.title == title)
            .expect("刚受理的任务");
        tasks.push(task);
    }
    // 任务都受理完再给每个 task id 排 ThinAgent 回复，放泵开跑。
    for (index, (pid_name, task)) in [("pid-a", &tasks[0]), ("pid-b", &tasks[1])]
        .into_iter()
        .enumerate()
    {
        fixture.router.push_thin_for(
            task.id.as_str(),
            crate::common::tool_use_sse(
                1,
                &format!("call-bg-{pid_name}"),
                "bash",
                &serde_json::json!({
                    "description": "长命令",
                    "command": format!("echo $$ > {pid_name}; trap 'exit 0' TERM; while [ ! -f {pid_name}.done ]; do :; done"),
                    "run_in_background": true
                })
                .to_string(),
            ),
        );
        fixture
            .router
            .push_thin_for(task.id.as_str(), crate::common::text_sse("转后台了"));
        let _ = index;
    }
    runtime.set_pump_paused(false);
    let pid_a = fixture.cwd.path().join("pid-a");
    let pid_b = fixture.cwd.path().join("pid-b");
    wait_until("甲 pid 文件", || pid_a.exists()).await;
    wait_until("乙 pid 文件", || pid_b.exists()).await;
    let pid_a: i32 = std::fs::read_to_string(&pid_a)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let pid_b: i32 = std::fs::read_to_string(&pid_b)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(group_alive_at(pid_a) && group_alive_at(pid_b));
    // 生产退出入口：RootHost::shutdown 先停任务命令，再关 Kind。
    fixture.host.shutdown().await;
    wait_until("退出后两个进程组都没了", || {
        !group_alive_at(pid_a) && !group_alive_at(pid_b)
    })
    .await;
    // 不再叫醒：两个会话都只有 1 轮。
    for task in &tasks {
        let attempt = store
            .task(&task.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .cloned()
            .unwrap();
        let conversation = attempt.conversation.unwrap();
        let id = session::SessionId::parse(conversation.as_str()).unwrap();
        let session = session::SessionStore::open_read_only(fixture.data(), &id).unwrap();
        assert_eq!(
            session
                .events()
                .iter()
                .filter(|event| matches!(&event.kind, session::EventKind::TurnStart { .. }))
                .count(),
            1,
            "退出后不能再开新一轮"
        );
    }
}

fn group_alive_at(pid: i32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &format!("-{pid}")])
        .status()
        .expect("kill -0")
        .success()
}

#[tokio::test]
async fn saying_while_retained_stops_commands_then_reopens_a_new_attempt() {
    let fixture = Fixture::new_with_actions().await;
    let command = "echo $$ > shell.pid; trap 'exit 0' TERM; while [ ! -f done ]; do :; done";
    let (task, pid) = report_with_background(&fixture, command).await;
    let old_attempt = tasks_store(fixture.data())
        .task(&task.id)
        .unwrap()
        .unwrap()
        .latest_attempt()
        .cloned()
        .unwrap()
        .id;
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("接着做"));
    let response = fixture
        .host
        .dispatch(Call::TaskSay(TaskSayRequest {
            task_id: task.id.as_str().to_owned(),
            text: "接着改".to_owned(),
            pastes: Vec::new(),
            attachments: Vec::new(),
            object_refs: Vec::new(),
            quotes: Vec::new(),
        }))
        .await
        .expect("说一句");
    let Response::TaskSay(said) = response else {
        panic!("不是 task-say");
    };
    assert!(!said.input_id.is_empty(), "{said:?}");
    wait_until("保留命令先被停掉", || !pgid_alive(&pid)).await;
    wait_until("新 Attempt 开成", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some_and(|attempt| attempt.id != old_attempt)
    })
    .await;
    let header = task_read(&fixture, &task).await;
    assert!(!header.background_running, "{header:?}");
}

#[tokio::test]
async fn kind_continue_while_retained_stops_commands_then_reopens() {
    let fixture = Fixture::new_with_actions().await;
    set_bash(&fixture.host, true).await;
    let title = "改一下判重";
    fixture.router.push_thin_for_title(
        title,
        crate::common::tool_use_sse(
            1,
            "call-bg",
            "bash",
            &serde_json::json!({
                "description": "后台命令",
                "command": "echo $$ > shell.pid; trap 'exit 0' TERM; while [ ! -f done ]; do :; done",
                "run_in_background": true
            })
            .to_string(),
        ),
    );
    fixture.router.push_thin_for_title(
        title,
        crate::common::tool_use_sse(
            2,
            "call-report",
            "task_report",
            r#"{"state":"failed","summary":"先报失败，后台还在跑"}"#,
        ),
    );
    fixture
        .router
        .push_thin_for_title(title, crate::common::text_sse("报了"));
    let task = fixture.accept_args(false, write_task_args(), 1).await;
    let pid_file = fixture.cwd.path().join("shell.pid");
    wait_until("后台命令写 pid", || pid_file.exists()).await;
    wait_until("failed 报告落库", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().cloned())
            .is_some_and(|report| report.state == ReportState::Failed)
    })
    .await;
    let old_attempt = tasks_store(fixture.data())
        .task(&task.id)
        .unwrap()
        .unwrap()
        .latest_attempt()
        .cloned()
        .unwrap()
        .id;
    fixture
        .router
        .push_thin_for_title(title, crate::common::text_sse("接着做"));
    let response = fixture
        .host
        .dispatch(Call::TaskContinue(service::TaskContinueRequest {
            task_id: task.id.as_str().to_owned(),
            note: None,
        }))
        .await
        .expect("接着做");
    let Response::TaskContinue(response) = response else {
        panic!("不是 task-continue");
    };
    assert!(response.attempt_id > 0, "{response:?}");
    wait_until("保留命令先被停掉", || !pgid_alive(&pid_file)).await;
    wait_until("Kind 接续开新 Attempt", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some_and(|attempt| attempt.id != old_attempt)
    })
    .await;
}

#[tokio::test]
async fn changing_requirement_while_retained_stops_commands_then_reopens() {
    let fixture = Fixture::new_with_actions().await;
    let command = "echo $$ > shell.pid; trap 'exit 0' TERM; while [ ! -f done ]; do :; done";
    let (task, pid) = report_with_background(&fixture, command).await;
    let old_attempt = tasks_store(fixture.data())
        .task(&task.id)
        .unwrap()
        .unwrap()
        .latest_attempt()
        .cloned()
        .unwrap()
        .id;
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("按新要求做"));
    let summary = fixture
        .host
        .task_runtime()
        .unwrap()
        .update_requirement_for_test(
            task.id.as_str(),
            "改成按标题判重".to_owned(),
            Some("同一标题只留一条".to_owned()),
            None,
        )
        .await
        .expect("改要求");
    assert!(summary.contains("第 2 版"), "{summary}");
    wait_until("改要求前先停保留命令", || !pgid_alive(&pid)).await;
    wait_until("改要求后新 Attempt 开成", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some_and(|attempt| attempt.id != old_attempt)
    })
    .await;
}

#[tokio::test]
async fn changing_write_scope_while_retained_stops_commands_then_reopens() {
    let fixture = Fixture::new_with_actions().await;
    let command = "echo $$ > shell.pid; trap 'exit 0' TERM; while [ ! -f done ]; do :; done";
    let (task, pid) = report_with_background(&fixture, command).await;
    let old_attempt = tasks_store(fixture.data())
        .task(&task.id)
        .unwrap()
        .unwrap()
        .latest_attempt()
        .cloned()
        .unwrap()
        .id;
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("按新范围做"));
    let summary = fixture
        .host
        .task_runtime()
        .unwrap()
        .update_scope_for_test(task.id.as_str(), "other.py".to_owned())
        .await
        .expect("改写入范围");
    assert!(summary.contains("第 2 版"), "{summary}");
    wait_until("改写集前先停保留命令", || !pgid_alive(&pid)).await;
    wait_until("改写集后新 Attempt 开成", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some_and(|attempt| attempt.id != old_attempt)
    })
    .await;
}

#[tokio::test]
async fn queued_message_while_retained_stops_commands_then_reopens() {
    let fixture = Fixture::new_with_actions().await;
    let command = "echo $$ > shell.pid; trap 'exit 0' TERM; while [ ! -f done ]; do :; done";
    let (task, pid) = report_with_background(&fixture, command).await;
    let old_attempt = tasks_store(fixture.data())
        .task(&task.id)
        .unwrap()
        .unwrap()
        .latest_attempt()
        .cloned()
        .unwrap()
        .id;
    let store = tasks_store(fixture.data());
    store
        .say_input(
            &task.id,
            tasks::NewInput {
                text: "接着说一句".to_owned(),
                pastes: Vec::new(),
                attachments: Vec::new(),
                object_refs: Vec::new(),
                quotes: Vec::new(),
            },
            1_700_000_100_000,
        )
        .expect("记输入");
    fixture.host.task_runtime().unwrap().wake_for_test();
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("收到了"));
    wait_until("消息送到时先停保留命令", || !pgid_alive(&pid)).await;
    wait_until("消息送到后新 Attempt 开成", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some_and(|attempt| attempt.id != old_attempt)
    })
    .await;
}

#[tokio::test]
async fn kind_task_stop_tool_kills_retained_background_commands() {
    use service::TaskStopTool;
    use tools::{Tool, ToolCall, ToolContext, ToolSessionState};

    let fixture = Fixture::new_with_actions().await;
    let command = "echo $$ > shell.pid; trap 'exit 0' TERM; while [ ! -f done ]; do :; done";
    let (task, pid) = report_with_background(&fixture, command).await;
    let context = ToolContext::with_session(
        fixture.cwd.path(),
        Arc::new(ToolSessionState::new(fixture.cwd.path(), "kind")),
    );
    let tool = TaskStopTool::new(Arc::clone(fixture.host.task_runtime().unwrap()));
    let result = tool
        .execute(
            ToolCall {
                id: "call-stop-retained".to_owned(),
                name: "task_stop".to_owned(),
                arguments: serde_json::json!({
                    "task_id": task.id.as_str(),
                    "mode": "now"
                })
                .to_string(),
            },
            &context,
        )
        .await;
    assert!(!result.is_error, "{}", result.content);
    assert!(
        result.content.contains("已停下保留的后台命令"),
        "{}",
        result.content
    );
    wait_until("Kind task_stop 杀 retained 进程组", || {
        !pgid_alive(&pid)
    })
    .await;
}

fn task_attempt_events(fixture: &Fixture, task: &Task) -> Vec<session::Event> {
    let stored = tasks_store(fixture.data())
        .task(&task.id)
        .expect("读原任务")
        .expect("原任务存在");
    let conversation = stored
        .latest_attempt()
        .and_then(|attempt| attempt.conversation.clone())
        .expect("原 Attempt 会话");
    let session_id = session::SessionId::parse(conversation.as_str()).expect("会话 id");
    session::SessionStore::open_read_only(fixture.data(), &session_id)
        .expect("只读打开原 Attempt 会话")
        .events()
        .to_vec()
}

/// 从本次 Attempt 实际持久化的 model 消息里取累计 input/output token。
/// 独立于产品 cost_cents；产品计价是 `session_stats` 的另一条路径。
fn assistant_usage_totals(events: &[session::Event]) -> (u64, u64) {
    let mut input = 0u64;
    let mut output = 0u64;
    let mut seen = false;
    for event in events {
        let session::EventKind::AssistantMessage {
            usage: Some(usage), ..
        } = &event.kind
        else {
            continue;
        };
        seen = true;
        input = input.saturating_add(usage.input_tokens.unwrap_or(0));
        output = output.saturating_add(usage.output_tokens.unwrap_or(0));
    }
    assert!(seen, "原 Attempt 会话里没有已完成的模型用量");
    (input, output)
}

fn process_group_alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", "--", &format!("-{pid}")])
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn priced_cost_below_limit_does_not_pause_and_at_limit_pauses_the_same_job() {
    // 提前失败时放行；即使放行失败，作业端的读也有独立截止。
    struct ReleaseOnDrop(std::fs::File);

    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            use std::io::Write as _;

            #[expect(
                clippy::let_underscore_must_use,
                reason = "尽力释放夹具，读端有独立截止兜底"
            )]
            let _ = self.0.write_all(b"cleanup\n");
        }
    }

    let fixture = Fixture::new_with_actions().await;
    let fifo = fixture.cwd.path().join("red-line-hold.fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .args(["-m", "600"])
            .arg(&fifo)
            .status()
            .expect("启动 mkfifo")
            .success()
    );
    let _release = ReleaseOnDrop(
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&fifo)
            .expect("双向打开 FIFO，不等作业端"),
    );
    set_bash(&fixture.host, true).await;

    const TITLE: &str = "改一下判重";
    let background = crate::common::tool_use_sse(
        1,
        "cost-bg",
        "bash",
        &serde_json::json!({
            "description": "有界的后台作业",
            "command": "exec 3<> red-line-hold.fifo || exit 1; IFS= read -r -t 20 -u 3",
            "run_in_background": true
        })
        .to_string(),
    );
    // 只改这一条报告的 usage：100000 input、50000 output。伴随的 bash 请求默认
    // usage 也逐项计入，总额仍四舍五入为 40 分（见测试里的独立手算）。
    let report = crate::common::tool_use_sse(
        2,
        "cost-report",
        "task_report",
        r#"{"state":"ready","summary":"先报回，后台还在跑"}"#,
    )
    .replace("\"input_tokens\":10", "\"input_tokens\":100000")
    .replace("\"output_tokens\":2", "\"output_tokens\":50000");
    fixture.router.push_thin_for_title(TITLE, background);
    fixture.router.push_thin_for_title(TITLE, report);

    let mut args = write_task_args();
    args["title"] = TITLE.into();
    // 任务创建时还没有用量；给高上限避免派发后先被默认估算线暂停。
    args["cost_limit_usd"] = 100.0.into();
    let task = fixture.accept_args(false, args, 1).await;
    let store = tasks_store(fixture.data());
    let mut changed = fixture.host.subscribe_task_changed().expect("任务变化频道");
    let stream = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let stream = fixture
                .host
                .task_stream(task.id.as_str(), 0)
                .await
                .expect("打开原任务会话流");
            if stream.live.is_some() {
                break stream;
            }
            while changed.recv().await.expect("任务变化频道") != task.id.as_str() {}
        }
    })
    .await
    .expect("等原任务宿主上线");
    let mut live = stream.live.expect("原任务可 live 订阅");
    let mut events = stream.follow.events;
    wait_until("报告落库", || {
        store
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().cloned())
            .is_some_and(|report| report.state == ReportState::Ready)
    })
    .await;
    let registered = tokio::time::timeout(Duration::from_secs(8), async {
        if let Some(event) = events.iter().find(|event| {
            event.event_type == "job/registered" && event.data["toolCall"]["callId"] == "cost-bg"
        }) {
            return event.clone();
        }
        loop {
            let event = live.events.recv().await.expect("原会话的事件流");
            let found = event.event_type == "job/registered"
                && event.data["toolCall"]["callId"] == "cost-bg";
            events.push(event.clone());
            if found {
                break event;
            }
        }
    })
    .await
    .expect("正式登记应指向这次后台调用");
    let job_id = registered.data["jobId"]
        .as_str()
        .expect("已登记作业的 ID")
        .to_owned();
    let job = live
        .host
        .agent()
        .running_jobs()
        .into_iter()
        .find(|job| job.id == job_id)
        .expect("后台作业还在跑");
    let pid = job.pid;

    let before = store.task(&task.id).expect("读原任务").expect("原任务存在");
    let before_attempts: Vec<tasks::Attempt> = before
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter().cloned())
        .collect();
    let before_reports = before.reports.clone();
    let attempt_events = task_attempt_events(&fixture, &task);
    let (input_tokens, output_tokens) = assistant_usage_totals(&attempt_events);
    let assistant_model = attempt_events
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::AssistantMessage { message, .. } => match &message.source {
                model::MessageSource::Model { model, .. } => Some(model.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("原 Attempt 的模型来源");
    let task_row = store.task(&task.id).expect("读原任务").expect("原任务存在");
    assert_eq!(
        assistant_model, task_row.model.model,
        "实际 assistant/message 的模型必须和 Attempt 的冻结选择一致"
    );
    let root_events = crate::common::read_root_events(fixture.data());
    let actual_selection =
        session::last_model_selection(&root_events).expect("根会话的真实模型选择");
    assert_eq!(actual_selection.connection, task_row.model.connection);
    assert_eq!(actual_selection.model, task_row.model.model);

    // 连接和模型取自这次 ThinAgent 的实际 Attempt；用正式 ModelSettingsUpdate 写
    // 该连接该模型的价，不读用户连接、不依赖实时目录价格。
    let keyring = credentials::Keyring::open(
        fixture.data().to_path_buf(),
        Some(&fixture.data().join("identity.txt")),
    )
    .expect("keyring");
    keyring
        .save_connection(credentials::NewConnection {
            id: actual_selection.connection.clone(),
            name: "DeepSeek".to_owned(),
            model: actual_selection.model.clone(),
            endpoint: fixture._server.uri(),
            api_key: "test-key".to_owned(),
            preset: Some("deepseek".to_owned()),
            models: Some(vec![credentials::ModelRow {
                id: actual_selection.model.clone(),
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
        .expect("存隔离连接");

    let Response::ModelSettingsUpdate(price_receipt) = fixture
        .host
        .dispatch(Call::ModelSettingsUpdate(
            service::ModelSettingsUpdateRequest {
                connection: actual_selection.connection.clone(),
                model: actual_selection.model.clone(),
                request_id: "cost-red-line-price".to_owned(),
                changes: std::collections::BTreeMap::from([
                    ("priceInput".to_owned(), serde_json::json!(2.0)),
                    ("priceOutput".to_owned(), serde_json::json!(4.0)),
                ]),
                expected: Default::default(),
                by: None,
            },
        ))
        .await
        .expect("正式写模型价格")
    else {
        panic!("不是 ModelSettingsUpdate 回执");
    };
    assert!(!price_receipt.duplicate, "第一次改价不能是重复回执");
    assert!(price_receipt.failed.is_empty(), "{price_receipt:?}");
    assert!(price_receipt.conflicts.is_empty(), "{price_receipt:?}");
    assert!(
        price_receipt
            .applied
            .iter()
            .any(|field| field == "priceInput"),
        "{price_receipt:?}"
    );
    assert!(
        price_receipt
            .applied
            .iter()
            .any(|field| field == "priceOutput"),
        "{price_receipt:?}"
    );
    assert_eq!(
        price_receipt.resolution.price.input.value,
        Some(2.0),
        "{price_receipt:?}"
    );
    assert_eq!(
        price_receipt.resolution.price.output.value,
        Some(4.0),
        "{price_receipt:?}"
    );

    // 独立手算：100010 input × $2/M + 50002 output × $4/M = $0.400028 -> 40 分。
    assert_eq!((input_tokens, output_tokens), (100_010, 50_002));
    let expected_cents = ((input_tokens as f64 * 2.0 + output_tokens as f64 * 4.0) / 1_000_000.0
        * 100.0)
        .round() as i64;
    assert_eq!(expected_cents, 40);
    let priced = task_read(&fixture, &task).await;
    let usage = priced.usage.as_ref().expect("TaskRead 要带用量");
    assert_eq!(
        usage.cost_cents,
        Some(expected_cents),
        "正式 TaskRead 的已计价费用必须等于夹具手算：{usage:?}"
    );
    assert_eq!(usage.cost_unknown, 0, "{usage:?}");
    assert_eq!(
        usage.tokens,
        input_tokens.saturating_add(output_tokens),
        "正式 TaskRead 的 token 合计：{usage:?}"
    );
    let model_choice = priced
        .model_choice
        .as_ref()
        .expect("TaskRead 要带这次 Attempt 的模型选择");
    assert_eq!(model_choice.connection, actual_selection.connection);
    assert_eq!(model_choice.model, actual_selection.model);
    assert_eq!(model_choice.effort, actual_selection.effort_wanted);

    // 负对照：当前已计价 40 分，硬上限设到 41 分；原期限始终在未来。
    let deadline_before = store
        .task(&task.id)
        .expect("读原任务")
        .expect("原任务存在")
        .red_line
        .deadline_at
        .expect("任务要有硬期限");
    assert!(
        deadline_before > chrono::Local::now().timestamp_millis(),
        "原硬期限必须始终在未来：{deadline_before}"
    );
    let response = fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "task_red_lines".to_owned(),
            details: serde_json::json!({
                "task_id": task.id.as_str(),
                "cost_limit_usd": 0.41
            }),
        }))
        .await
        .expect("正式改花费上限");
    assert!(matches!(response, Response::ActionAct(_)));
    // 已有真实同步入口做完成屏障：ExecLinesUpdate 返回时 check_red_lines_now 已跑完。
    // 全 None 不改任何设置值，只提供同一次红线重算。
    fixture
        .host
        .dispatch(Call::ExecLinesUpdate(service::ExecLinesUpdateRequest {
            yellow_pct: None,
            red_pct: None,
            color: None,
            notify: None,
        }))
        .await
        .expect("同步完成红线重算");
    let negative = store.task(&task.id).expect("读原任务").expect("原任务存在");
    assert_eq!(
        negative.red_line.cost_limit_cents,
        Some(41),
        "41 分必须原样落成硬上限"
    );
    assert_eq!(
        negative.red_line.deadline_at,
        Some(deadline_before),
        "负对照不能改硬期限"
    );
    assert!(
        negative.red_line.paused.is_none(),
        "40 分低于 41 分不能暂停：{:?}",
        negative.red_line.paused
    );
    assert!(
        live.host
            .agent()
            .running_jobs()
            .iter()
            .any(|job| job.id == job_id),
        "负对照后原后台作业必须还在跑"
    );
    assert!(process_group_alive(pid), "原后台进程组必须还活着");
    assert_eq!(negative.reports, before_reports, "负对照不能改写正式报告");
    assert_eq!(
        negative
            .runs
            .iter()
            .flat_map(|run| run.attempts.iter().cloned())
            .collect::<Vec<_>>(),
        before_attempts,
        "负对照不能改原 Attempt"
    );

    // 正式动作把上限设到已知金额 40 分；只靠原改线唤醒和原 task-changed 等同次结果，
    // 不再用 ExecLinesUpdate 代触发。
    let response = fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "task_red_lines".to_owned(),
            details: serde_json::json!({
                "task_id": task.id.as_str(),
                "cost_limit_usd": 0.40
            }),
        }))
        .await
        .expect("正式改到 40 分");
    assert!(matches!(response, Response::ActionAct(_)));

    let settled = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let event = live.events.recv().await.expect("原会话事件流");
            if event.event_type == "job/settled" && event.data["jobId"] == job_id.as_str() {
                break event;
            }
        }
    })
    .await
    .expect("到线必须真实结算原后台作业");
    assert_eq!(settled.data["status"], "killed");
    assert_eq!(settled.data["cause"], "kill");
    assert!(!process_group_alive(pid), "原后台进程组必须已经结束");

    let after = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let current = store.task(&task.id).expect("读原任务").expect("原任务存在");
            if current
                .red_line
                .paused
                .as_ref()
                .and_then(|pause| pause.result.clone())
                .is_some()
            {
                break current;
            }
            while changed.recv().await.expect("任务变化频道") != task.id.as_str() {}
        }
    })
    .await
    .expect("到线暂停结果必须保存");
    let pause = after.red_line.paused.as_ref().expect("到线暂停请求");
    assert_eq!(pause.cause, "cost", "必须由 cost 线触发：{pause:?}");
    assert_eq!(
        after.red_line.cost_limit_cents,
        Some(40),
        "40 分必须原样落成硬上限"
    );
    assert_eq!(
        after.red_line.deadline_at,
        Some(deadline_before),
        "改花费上限不能改硬期限"
    );
    assert!(
        pause
            .request_id
            .as_deref()
            .is_some_and(|request_id| !request_id.is_empty()),
        "暂停请求身份非空：{pause:?}"
    );
    let result = pause.result.as_ref().expect("收束结果");
    assert!(
        !result.reason.contains(job_id.as_str()),
        "公开摘要不能泄漏作业身份：{}",
        result.reason
    );
    assert_eq!(
        after
            .runs
            .iter()
            .flat_map(|run| run.attempts.iter().cloned())
            .collect::<Vec<_>>(),
        before_attempts,
        "到线暂停不能改原 Attempt"
    );
    assert_eq!(after.reports, before_reports, "到线暂停不能改正式报告");

    let Response::Work(work) = fixture
        .host
        .dispatch(Call::Work(service::WorkRequest {}))
        .await
        .expect("工作快照")
    else {
        panic!("工作快照响应");
    };
    let work_json = serde_json::to_value(work).expect("工作快照 JSON");
    let control = work_json["controls"]
        .as_array()
        .expect("Work 要带 controls 数组")
        .iter()
        .find(|control| control["rootTaskId"] == task.id.as_str())
        .unwrap_or_else(|| panic!("Work 缺本次根控制摘要：{work_json}"));
    assert_eq!(
        control["requestId"],
        pause.request_id.as_deref().expect("请求身份")
    );
    assert_eq!(control["cause"], "cost");
    assert_eq!(
        control["state"], "failedToSettle",
        "原宿主收尾时仍未确认空闲，不能报已暂停：{control}"
    );
    let control_reason = control["reason"].as_str().unwrap_or_default();
    assert!(
        control_reason.contains("保留后台宿主本地收尾未确认"),
        "必须列具体未确认事实：{control}"
    );
    assert!(
        control_reason.contains("外部动作覆盖没有正式来源"),
        "必须列外部动作覆盖的具体未确认：{control}"
    );
    assert!(
        !control_reason.contains("覆盖不足"),
        "不能再用泛化覆盖缺口代签：{control}"
    );
    let read_after = task_read(&fixture, &task).await;
    let line = read_after.line.as_ref().expect("任务头线事实");
    assert_eq!(line.cost_limit_cents, Some(40));
    assert_eq!(line.cost_cents, Some(40));
    assert!(!read_after.running, "原任务宿主应已收尾");
    assert!(!read_after.background_running, "原后台作业应已结算");
}

/// 保留后台的 owner 报未确认时保留宿主：下一次停止仍能按原 Attempt 读回，而不是无目标。
#[tokio::test]
async fn an_unconfirmed_retained_stop_keeps_the_owner_for_the_next_readback() {
    let fixture = Fixture::new_with_actions().await;
    // 命令先写后代 pid 再写 shell pid；report_with_background 等 shell.pid，
    // 拿到报告时 escaped.pid 一定已落盘（同一 shell 的先后写），不用按时间扫。
    let command = "set -m; (while :; do :; done) & echo $! > escaped.pid; echo $$ > shell.pid; while :; do :; done";
    let (task, _pid) = report_with_background(&fixture, command).await;
    assert!(
        task_read(&fixture, &task).await.background_running,
        "保留宿主要带后台命令"
    );
    let escaped: i32 = std::fs::read_to_string(fixture.cwd.path().join("escaped.pid"))
        .expect("escaped pid")
        .trim()
        .parse()
        .expect("pid");

    let response = fixture
        .host
        .dispatch(Call::TaskInterrupt(TaskInterruptRequest {
            task_id: task.id.as_str().to_owned(),
            turn: Some(1),
            attempt: Some(1),
        }))
        .await
        .expect("停保留后台");
    let Response::TaskInterrupt(response) = response else {
        panic!("不是停一轮响应");
    };
    let stop = response.stop.expect("要带按轮回执");
    assert_eq!(stop.turn, Some(1));
    assert_eq!(
        stop.settlement,
        service::TurnStopSettlementView::Unconfirmed
    );
    assert_eq!(stop.jobs.len(), 1, "{stop:?}");
    assert_eq!(
        stop.jobs[0].outcome,
        service::TurnStopJobOutcomeView::Unconfirmed
    );

    // 收掉收不到的后代；宿主仍应在，下一次停止不会回无目标。
    kill_group(escaped);
    let again = fixture
        .host
        .dispatch(Call::TaskInterrupt(TaskInterruptRequest {
            task_id: task.id.as_str().to_owned(),
            turn: None,
            attempt: None,
        }))
        .await
        .expect("再停一次");
    let Response::TaskInterrupt(again) = again else {
        panic!("不是停一轮响应");
    };
    let again = again.stop.expect("要带按轮回执");
    assert_eq!(again.turn, Some(1), "保留的宿主仍可按原 Attempt 读回");
    assert_ne!(
        again.settlement,
        service::TurnStopSettlementView::NoTarget,
        "未确认不能把宿主移除成无目标：{again:?}"
    );
}

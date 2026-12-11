//! 其余任务闭环用例。

use super::*;

/// 由真实内核的会话单写者锁等待下游任务第一次报告的正式 Attempt 会话放锁：Python 只打开既有
/// `.lock`，以阻塞 `LOCK_EX` 等到原写者退出；alarm 是有界失败，不是轮询。
const SESSION_WRITER_LOCK_WAIT: &str = r#"
import fcntl
import signal
import sys


def _alarm(_signum, _frame):
    sys.stderr.write("会话锁等待超时\n")
    sys.exit(3)


signal.signal(signal.SIGALRM, _alarm)
signal.alarm(20)
try:
    with open(sys.argv[1], "r+b") as lock_file:
        fcntl.flock(lock_file, fcntl.LOCK_EX)
finally:
    signal.alarm(0)
"#;

async fn wait_for_session_writer_release(data_dir: &Path, conversation: &tasks::ConversationId) {
    let id = session::SessionId::parse(conversation.as_str())
        .expect("下游任务正式 Attempt 会话 id 可解析");
    let snapshot =
        session::SessionStore::open_read_only(data_dir, &id).expect("下游任务会话只读快照");
    let lock_path = snapshot.path().with_extension("lock");
    assert!(
        lock_path.is_file(),
        "下游任务会话锁文件不存在: {}",
        lock_path.display()
    );
    let home = tempfile::tempdir().expect("隔离 HOME");
    let home_path = home.path().to_path_buf();
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new("python3")
            .args(["-I", "-S", "-c", SESSION_WRITER_LOCK_WAIT])
            .arg(&lock_path)
            .env("HOME", &home_path)
            .env_remove("http_proxy")
            .env_remove("https_proxy")
            .env_remove("all_proxy")
            .env_remove("HTTP_PROXY")
            .env_remove("HTTPS_PROXY")
            .env_remove("ALL_PROXY")
            .output()
    })
    .await
    .expect("等待锁定进程完成")
    .expect("启动 python3 锁等待");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "等待下游任务会话写者放锁失败: status={:?}, stdout={stdout:?}, stderr={stderr:?}",
        output.status
    );
}

#[tokio::test]
async fn a_task_frozen_with_the_eight_tool_list_still_launches() {
    let fixture = Fixture::new().await;
    fixture
        .router
        .push_thin(report_sse(1, "call-report", "ready", "旧任务也能跑", None));
    let store = tasks_store(fixture.data());
    let mut tools: Vec<String> = service::THIN_TOOLS.map(str::to_owned).to_vec();
    tools.retain(|name| name != "task_handback" && !name.starts_with("task_ledger_"));
    let draft = tasks::NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: "升级前受理的任务".to_owned(),
        requirement: "找答案".to_owned(),
        dod: "有答案".to_owned(),
        cwd: fixture.data().to_path_buf(),
        conversation: tasks::ConversationId::new("legacy-kind-session"),
        model: tasks::ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools,
        flow: None,
    };
    let task = store.create_task(draft, 1_700_000_000_000).unwrap();
    wait_until("升级前任务开跑", || {
        store.task(&task.id).ok().flatten().is_some_and(|task| {
            !task.missing.is_empty()
                || task.latest_report().map(|report| report.state) == Some(ReportState::Ready)
        })
    })
    .await;
    let task_row = store.task(&task.id).unwrap().unwrap();
    assert!(
        task_row.missing.is_empty(),
        "旧任务冻结的 8 件工具不能算缺项：{:?}",
        task_row.missing
    );
    assert_eq!(
        task_row.latest_report().map(|report| report.state),
        Some(ReportState::Ready)
    );
}

#[tokio::test]
async fn task_stream_is_live_while_the_task_is_running() {
    let server = MockServer::start().await;
    let router = Router::new();
    // ThinAgent 的响应慢一点，让测试能在任务跑着的时候接上 live。
    router.set_thin_delay(Duration::from_millis(800));
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let host = open_host(&server, data.path(), cwd.path()).await;

    let args = serde_json::json!({
        "title": "查一下 hello",
        "quote": "查一下 hello",
        "requirement": "读 hello.txt",
        "dod": "说出内容"
    })
    .to_string();
    router.push_kind(crate::common::tool_use_sse(
        0,
        "call-accept",
        "task_accept",
        &args,
    ));
    router.push_kind(crate::common::text_sse("已派出"));
    router.push_thin(crate::common::tool_use_sse(
        1,
        "call-read",
        "read",
        &serde_json::json!({"file_path": "hello.txt"}).to_string(),
    ));
    router.push_thin(crate::common::text_sse("查完了"));

    host.dispatch(Call::Send(send(&host, "kind-live", "查一下 hello")))
        .await
        .expect("发送");
    let store = tasks_store(data.path());
    wait_until("任务建好", || {
        store.task_ids().map(|ids| ids.len()).unwrap_or(0) == 1
    })
    .await;
    let mut ids = store.task_ids().unwrap();
    let task_id = ids.remove(0);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let (last, mut live) = loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if let Ok(stream) = host.task_stream(task_id.as_str(), 0).await
            && let Some(live) = stream.live
        {
            break (stream.follow.last_seq, live);
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => panic!("任务在跑时要能接上 live 订阅"),
        }
    };

    let event = tokio::time::timeout(Duration::from_secs(5), live.events.recv())
        .await
        .expect("在跑的任务要送来 live 事件")
        .expect("live 订阅还开着");
    assert!(
        event.seq > last,
        "live 事件在打开时的补齐之后：{} <= {last}",
        event.seq
    );
}

/// task_continue 的拒绝项——没有可认的 cause、任务在跑。
#[tokio::test]
async fn task_continue_rejects_without_cause_or_while_running() {
    let server = MockServer::start().await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let router = Router::new();
    mount(&server, &router).await;
    let host = open_graph_host(&server, data.path(), cwd.path()).await;
    let (_root, guarded, _downstream, gate_report) =
        reach_gate_ready(&host, &router, data.path()).await;
    // 用户还没判：没有可认的 cause。
    let error = host
        .dispatch(Call::TaskContinue(service::TaskContinueRequest {
            task_id: guarded.id.as_str().to_owned(),
            note: None,
        }))
        .await
        .expect_err("没有 cause 应拒绝");
    assert!(
        error.to_string().contains("没找到让它接着做的事实"),
        "拒绝原因：{error}"
    );

    // 判需修正并接着做；它还在跑时再 continue 一次要拒绝。
    let store = tasks_store(data.path());
    let gate = store
        .task_ids()
        .unwrap()
        .into_iter()
        .filter_map(|id| store.task(&id).ok().flatten())
        .find(Task::is_gate)
        .expect("门任务");
    host.dispatch(Call::GateJudge(GateJudgeRequest {
        gate_task: gate.id.as_str().to_owned(),
        gate_report: gate_report.as_str().to_owned(),
        conclusion: GateJudgeConclusion::NeedsFix,
        note: Some("再改一版".to_owned()),
    }))
    .await
    .expect("判需修正");
    // 判完等上一轮 Attempt 收尾落库：并发跑测试时 record_report 后的 end 写入可能稍晚。
    wait_until("B 上一轮 Attempt 结束", || {
        tasks_store(data.path())
            .task(&guarded.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().cloned())
            .is_some_and(|attempt| attempt.ended_at.is_some())
    })
    .await;
    router.set_thin_delay(Duration::from_secs(2));
    router.push_thin_for(guarded.id.as_str(), crate::common::text_sse("还在改"));
    // 并发跑整套时执行席位/会话写者可能还没让出来，服务按 Later 回「现在接不上」；
    // 用户再点一次就行，这里也重试到接上（第一次 Attempt 没有副作用，重试安全）。
    let mut continued = false;
    for _ in 0..100 {
        match host
            .dispatch(Call::TaskContinue(service::TaskContinueRequest {
                task_id: guarded.id.as_str().to_owned(),
                note: Some("再改一版".to_owned()),
            }))
            .await
        {
            Ok(_) => {
                continued = true;
                break;
            }
            Err(error) if error.to_string().contains("没有空位或会话还在收尾") => {
                // 席位/收尾是宿主事实，有变化会叫醒等待者；让出一拍再试，不睡固定时长。
                tokio::task::yield_now().await;
            }
            Err(error) => panic!("第一次接着做：{error}"),
        }
    }
    assert!(continued, "第一次接着做一直接不上");
    wait_until("B 在跑", || {
        tasks_store(data.path())
            .task(&guarded.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().cloned())
            .is_some_and(|attempt| attempt.ended_at.is_none())
    })
    .await;
    let error = host
        .dispatch(Call::TaskContinue(service::TaskContinueRequest {
            task_id: guarded.id.as_str().to_owned(),
            note: Some("再改一版".to_owned()),
        }))
        .await
        .expect_err("在跑应拒绝");
    assert!(error.to_string().contains("还在跑"), "拒绝原因：{error}");
}

/// 上游 A 又交新结果 → B 需重评、Kind 收到 relay、阶段不回退 → task_continue 按新结果核对 → 清除。
#[tokio::test]
async fn upstream_new_result_marks_reevaluation_and_continue_checks_again() {
    let server = MockServer::start().await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let router = Router::new();
    mount(&server, &router).await;
    router.enable_graph_kind();
    let host = open_graph_host(&server, data.path(), cwd.path()).await;
    host.dispatch(Call::Send(send(&host, "kind-1", "先查再写")))
        .await
        .expect("发送");
    crate::common::wait_turns(&host, data.path(), 1).await;
    wait_until("建图", || {
        tasks_store(data.path())
            .task_ids()
            .map(|ids| ids.len() == 3)
            .unwrap_or(false)
    })
    .await;
    let store = tasks_store(data.path());
    let root = graph_root(&store);
    let children = store.children(&root.id).expect("子任务");
    let (upstream, downstream) = (children[0].clone(), children[1].clone());
    router.push_thin_for(
        upstream.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-a1-report",
            "task_report",
            r#"{"state":"ready","summary":"A 第一次结果"}"#,
        ),
    );
    router.push_thin_for(upstream.id.as_str(), crate::common::text_sse("好"));
    router.push_thin_for(
        downstream.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-b1-report",
            "task_report",
            r#"{"state":"ready","summary":"B 第一次结果"}"#,
        ),
    );
    router.push_thin_for(downstream.id.as_str(), crate::common::text_sse("好"));
    for _ in 0..12 {
        router.push_kind(crate::common::text_sse("收到"));
    }
    host.dispatch(Call::CardAct(CardActRequest {
        call_id: "call-graph-card".to_owned(),
        verb: CardVerb::Confirm,
        option: Some("confirm".to_owned()),
        note: None,
        report_id: None,
    }))
    .await
    .expect("确认");
    wait_until("B 第一次报回", || {
        tasks_store(data.path())
            .task(&downstream.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().map(|report| report.state))
            == Some(ReportState::Ready)
    })
    .await;
    // 这里只拿到下游任务第一次报告的正式 Attempt 会话 id；报告可见早于会话写者放锁。
    let first_downstream_conversation = tasks_store(data.path())
        .task(&downstream.id)
        .expect("读取 B 任务")
        .expect("B 任务存在")
        .latest_attempt()
        .and_then(|attempt| attempt.conversation.clone())
        .expect("下游任务正式 Attempt 会话 id");
    // A 第二轮：说话接续，再报一份新结果。
    wait_until("A 第一轮结束", || {
        tasks_store(data.path())
            .task(&upstream.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().cloned())
            .is_some_and(|attempt| session_turn_ended(data.path(), &attempt))
    })
    .await;
    router.push_thin_for(
        upstream.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-a2-report",
            "task_report",
            r#"{"state":"ready","summary":"A 第二次结果：5 行"}"#,
        ),
    );
    router.push_thin_for(upstream.id.as_str(), crate::common::text_sse("好"));
    host.dispatch(Call::TaskSay(TaskSayRequest {
        task_id: upstream.id.as_str().to_owned(),
        text: "再查一版".to_owned(),
        pastes: Vec::new(),
        attachments: Vec::new(),
        object_refs: Vec::new(),
        quotes: Vec::new(),
    }))
    .await
    .expect("A 第二轮输入");
    wait_until("A 第二次报回", || {
        tasks_store(data.path())
            .task(&upstream.id)
            .ok()
            .flatten()
            .is_some_and(|task| {
                task.runs
                    .iter()
                    .map(|run| run.attempts.len())
                    .sum::<usize>()
                    == 2
                    && task
                        .latest_report()
                        .is_some_and(|report| report.summary.contains("5 行"))
            })
    })
    .await;
    wait_until("B 需重评", || {
        tasks_store(data.path())
            .needs_reevaluation(&downstream.id)
            .unwrap_or(false)
    })
    .await;
    // 阶段不回退，Kind 收到 upstream_changed relay。
    let store = tasks_store(data.path());
    assert_eq!(store.stage(&downstream.id).unwrap(), Stage::ReadyForReview);
    wait_until("Kind 收到上游变了 relay", || {
        crate::common::read_root_events(data.path())
            .iter()
            .any(|event| {
                let session::EventKind::UserMessage { message, .. } = &event.kind else {
                    return false;
                };
                let text: String = message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        model::ContentBlock::Text { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                text.contains("upstream_changed")
                    && text.contains("5 行")
                    && text.contains("call task_continue once for the downstream task")
            })
    })
    .await;
    let upstream_task = tasks_store(data.path())
        .task(&upstream.id)
        .unwrap()
        .unwrap();
    let latest_upstream = upstream_task.latest_report().cloned().unwrap();
    // Kind 用 task_continue 让 B 按新结果核对。
    router.push_thin_for(
        downstream.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-b2-report",
            "task_report",
            r#"{"state":"ready","summary":"B 按新结果核对完了"}"#,
        ),
    );
    router.push_thin_for(downstream.id.as_str(), crate::common::text_sse("好"));
    // 报告可见不等于会话写者已释放；open_resume 的写者预检会在这里撞 AlreadyOwned。
    // 用原会话的真实排他锁阻塞等待一次，确认写者让出后再走正向 TaskContinue。
    wait_for_session_writer_release(data.path(), &first_downstream_conversation).await;
    let continued = host
        .dispatch(Call::TaskContinue(service::TaskContinueRequest {
            task_id: downstream.id.as_str().to_owned(),
            note: None,
        }))
        .await
        .expect("按新结果核对");
    let Response::TaskContinue(continued) = continued else {
        panic!("task-continue 响应");
    };
    wait_until("B 第二次 Attempt 开跑", || {
        tasks_store(data.path())
            .task(&downstream.id)
            .ok()
            .flatten()
            .is_some_and(|task| {
                task.latest_attempt()
                    .is_some_and(|attempt| attempt.id.0 == continued.attempt_id)
            })
    })
    .await;
    let b = tasks_store(data.path())
        .task(&downstream.id)
        .unwrap()
        .unwrap();
    let attempt = b.latest_attempt().unwrap();
    match &attempt.trigger {
        tasks::AttemptTrigger::KindContinue { cause, .. } => {
            assert!(
                matches!(
                    cause,
                    tasks::ContinueCause::UpstreamChanged { upstream_report }
                        if *upstream_report == latest_upstream.id
                ),
                "cause 是 {cause:?}"
            );
        }
        other => panic!("trigger 是 {other:?}"),
    }
    assert_eq!(
        attempt.handoffs[0].report_id, latest_upstream.id,
        "这次 Attempt 交接的是上游新结果"
    );
    wait_until("B 第二次 ready", || {
        tasks_store(data.path())
            .task(&downstream.id)
            .ok()
            .flatten()
            .is_some_and(|task| {
                task.runs
                    .iter()
                    .map(|run| run.attempts.len())
                    .sum::<usize>()
                    == 2
                    && task
                        .latest_report()
                        .is_some_and(|report| report.summary.contains("核对完"))
            })
    })
    .await;
    assert!(
        !tasks_store(data.path())
            .needs_reevaluation(&downstream.id)
            .unwrap(),
        "新结果报回后需重评清除"
    );
    assert_eq!(
        tasks_store(data.path()).stage(&downstream.id).unwrap(),
        Stage::ReadyForReview
    );
}

/// v1 的 ThinAgent 还有「报告后收尾」的一轮；等它的 TurnEnd 落进会话日志，
/// 再排 v2 脚本/点确认，免得脚本被收尾那轮吃掉（不是按状态轮询，事件到才醒）。
fn thin_turn_ended(fixture: &Fixture, task: &Task) -> bool {
    let Some(attempt) = tasks_store(fixture.data())
        .task(&task.id)
        .ok()
        .flatten()
        .and_then(|stored| stored.latest_attempt().cloned())
    else {
        return false;
    };
    thin_events(fixture.data(), &attempt)
        .iter()
        .any(|event| matches!(event.kind, session::EventKind::TurnEnd { .. }))
}

/// 带结果卡发消息 → 模型看到一行文字 → Kind 出 update_task_requirement 确认卡 →
/// 确认后同一任务开第 2 次 Attempt（RequirementChanged）、版本 2、新结果卡带版本。
#[tokio::test]
async fn update_task_requirement_card_round_trip_opens_a_new_attempt() {
    let fixture = Fixture::new_with_actions().await;
    // v1 的脚本按任务标题排队：不和公共队列混，v2 的脚本就不会被 v1 收尾那轮吃掉。
    fixture.router.push_thin_for_title(
        "查一下",
        report_sse(1, "call-report-v1", "ready", "查好了 v1", None),
    );
    fixture
        .router
        .push_thin_for_title("查一下", crate::common::text_sse("好"));
    let task = fixture.accept(false).await;
    let task_id = task.id.as_str().to_owned();
    let title = task.title.clone();
    let requirement = "找答案；空标题也别丢，用域名加路径当键";
    // 改要求那一轮按请求内容动态回：触发词 → skill；skill 结果 → propose_action。
    // 不排静态队列，relay 轮和这条消息谁先跑都不影响脚本顺序。
    fixture.router.enable_update_kind(
        &task_id,
        vec![(
            "用户要求修改这张结果卡".to_owned(),
            "call-update-skill".to_owned(),
            "call-update-card".to_owned(),
            requirement.to_owned(),
            "空标题也别丢，用域名加路径当键".to_owned(),
        )],
    );
    let (_relay_id, body) = ready_relay(&fixture).await;
    assert_eq!(body["requirement_version"], 1, "{body}");
    // 报告落库和 Attempt 收尾是两个写；Kind 出卡前要求「不在跑」，等收尾落稳再发。
    wait_until("v1 Attempt 结束", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().cloned())
            .is_some_and(|attempt| attempt.ended_at.is_some())
    })
    .await;
    wait_kind_idle(&fixture.host).await;

    fixture
        .host
        .dispatch(Call::Send(SendRequest {
            request_id: "card-send-1".to_owned(),
            content: "空标题也别丢，用域名加路径当键".to_owned(),
            delivery: service::DeliveryMode::FollowUp,
            pastes: Vec::new(),
            attachments: Vec::new(),
            object_refs: Vec::new(),
            quotes: Vec::new(),
            canvas: None,
            result_card: Some(service::SendResultCard {
                task_id: task_id.clone(),
                title: title.clone(),
                version: 1,
            }),
            result_cards: Vec::new(),
            canvases: Vec::new(),
            source: None,
        }))
        .await
        .expect("带结果卡发消息");
    crate::common::wait_for("Kind 提出改要求卡", || {
        crate::common::read_root_events(fixture.data())
            .iter()
            .any(|event| {
                matches!(
                    &event.kind,
                    session::EventKind::ToolResult { message, meta, .. }
                        if message.tool_call_id.as_deref() == Some("call-update-card")
                            && meta.as_ref().is_some_and(|meta| meta.get("card").is_some())
                )
            })
    })
    .await;

    // 模型收到的请求里有那行文字（排在用户文字前面）。
    let expected =
        format!("[用户要求修改这张结果卡：任务 {task_id}「{title}」，第 1 版要求的结果]");
    let bodies = fixture.router.bodies(false);
    let saw_line = bodies
        .iter()
        .any(|body| body.contains(&expected) && body.contains("空标题也别丢，用域名加路径当键"));
    assert!(saw_line, "模型请求里要有结果卡那行文字");
    assert!(
        bodies.iter().any(|body| body.contains("结果卡不是程序消息")
            && body.contains("update_task_requirement")
            && body.contains("直接回答")),
        "结果卡规则只在卡文字里"
    );

    // 先等 v1 的收尾轮把它的脚本（标题队列）走完，再排 v2 的 per-task 脚本；
    // 否则 v1 收尾那轮会按 task id 抢走 v2 的脚本，v2 只剩一段「好」。
    // 先等 v1 的收尾轮把它的脚本（标题队列）走完，再排 v2 的 per-task 脚本；
    // 否则 v1 收尾那轮会按 task id 抢走 v2 的脚本，v2 只剩一段「好」。
    crate::common::wait_for("v1 ThinAgent 收尾", || thin_turn_ended(&fixture, &task)).await;
    // 新 Attempt 的脚本备好，再点确认。
    fixture.router.push_thin_for(
        task_id.as_str(),
        report_sse(1, "call-report-v2", "ready", "查好了 v2", None),
    );
    fixture
        .router
        .push_thin_for(task_id.as_str(), crate::common::text_sse("好"));
    // 收尾这一轮的宿主真正放开会话写锁，卡确认才能接上新 Attempt（最多等 10 秒，
    // 等不到就走下面的「任务对话里说一句」兜底）。
    let lock_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if thin_events(
            fixture.data(),
            &task.latest_attempt().cloned().unwrap_or_else(|| {
                tasks_store(fixture.data())
                    .task(&task.id)
                    .unwrap()
                    .unwrap()
                    .latest_attempt()
                    .unwrap()
                    .clone()
            }),
        )
        .is_empty()
        {
            break;
        }
        let conversation = tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|stored| {
                stored
                    .latest_attempt()
                    .and_then(|attempt| attempt.conversation.clone())
            });
        if let Some(conversation) = conversation
            && let Ok(id) = session::SessionId::parse(conversation.as_str())
            && session::SessionStore::open(fixture.data(), &id).is_ok()
        {
            break;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(lock_deadline) => break,
        }
    }
    // v1 的会话可能还在收尾：卡动作返回 failed 是可重试的（产品原话「稍后再…」），
    // 等下一次宿主变化再点，别拿固定 sleep 赌收尾时间。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let decision = loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let confirmed = fixture
            .host
            .dispatch(Call::CardAct(CardActRequest {
                call_id: "call-update-card".to_owned(),
                verb: CardVerb::Confirm,
                option: Some("confirm".to_owned()),
                note: None,
                report_id: None,
            }))
            .await
            .expect("确认改要求");
        let candidate = serde_json::to_value(confirmed).unwrap()["decision"].clone();
        if candidate["phase"] != "failed" {
            break candidate;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => panic!("确认改要求：{candidate}"),
        }
    };
    // 报告后的收尾窗口有时让卡动作先回 failed/refused（要求已落、会话还没放开）：
    // 照产品提示「稍后再在任务对话里说一句」，用任务对话里的一句把新 Attempt 接上。
    if decision["phase"] != "confirmed" {
        let said = say_in_task_dialog(&fixture.host, &task, "接着做").await;
        assert!(said.new_attempt.is_some(), "接上新 Attempt：{said:?}");
    }

    wait_until("新 Attempt 开跑", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().map(|attempt| attempt.id.0))
            == Some(2)
    })
    .await;
    let store = tasks_store(fixture.data());
    let updated = store.task(&task.id).unwrap().unwrap();
    assert_eq!(updated.requirement_version(), 2);
    assert_eq!(updated.requirement, requirement);
    assert_eq!(
        updated.versions[1].quote.as_deref(),
        Some("空标题也别丢，用域名加路径当键")
    );
    assert!(matches!(
        updated.versions[1].quote_source,
        Some(tasks::QuoteSource::UserMessage { .. })
    ));
    match &updated.latest_attempt().expect("新 Attempt").trigger {
        // 卡确认走 RequirementChanged；会话收尾窗口里用任务对话一句话接上时是 UserMessage。
        tasks::AttemptTrigger::RequirementChanged | tasks::AttemptTrigger::UserMessage => {}
        other => panic!("trigger 是 {other:?}"),
    }
    assert_eq!(
        updated.requirement_of_version(1),
        Some("找答案"),
        "第 1 版文本保留"
    );

    wait_until("第 2 版结果 relay", || {
        relay_messages(&crate::common::read_root_events(fixture.data()))
            .iter()
            .any(|(_, body)| body["requirement_version"] == 2)
    })
    .await;
    let (v2_relay, v2_body) = relay_messages(&crate::common::read_root_events(fixture.data()))
        .into_iter()
        .find(|(_, body)| body["requirement_version"] == 2)
        .expect("第 2 版 relay");
    assert_eq!(v2_body["task"]["id"], task.id.as_str());
    // 接受第 2 版 → 已关闭；旧接受历史里没有第 1 版（这一轮才第一次接受）。
    let accepted = accept_result_card(&fixture.host, &v2_relay).await;
    assert_eq!(accepted["phase"], "confirmed", "{accepted}");
    assert_eq!(store.stage(&task.id).unwrap(), Stage::Closed);
    let closed = store.task(&task.id).unwrap().unwrap();
    assert_eq!(closed.acceptances.len(), 1);
    assert_eq!(closed.acceptances[0].version, 2);
}

/// 在排队仍拒绝；在跑不再拒，卡上写清这一轮就按新要求做。
#[tokio::test]
async fn update_task_requirement_action_allows_running_and_rejects_queued() {
    let fixture = Fixture::new().await;
    let task = fixture.accept(true).await; // pause：launch 还排在队里
    let registry = service::ActionRegistry::settings(fixture.data().to_path_buf(), None);
    let action = registry.get("update_task_requirement").expect("动作登记");
    let events = crate::common::read_root_events(fixture.data());
    let env = service::ActionEnv {
        data_dir: fixture.data(),
        identity: None,
        events: &events,
        conversation: None,
    };
    let queued = action.describe(
        &serde_json::json!({"task_id": task.id.as_str(), "quote": "改一下", "requirement": "新要求"}),
        &env,
    );
    assert!(
        queued
            .as_ref()
            .err()
            .is_some_and(|reason| reason.contains("排队")),
        "{queued:?}"
    );

    // 开闸后任务在跑：拒绝。
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(false);
    wait_until("任务开跑", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().cloned())
            .is_some_and(|attempt| attempt.ended_at.is_none())
    })
    .await;
    let events = crate::common::read_root_events(fixture.data());
    let env = service::ActionEnv {
        data_dir: fixture.data(),
        identity: None,
        events: &events,
        conversation: None,
    };
    let running = action
        .describe(
            &serde_json::json!({"task_id": task.id.as_str(), "quote": "改一下", "requirement": "新要求"}),
            &env,
        )
        .expect("运行中也允许改要求");
    assert!(
        running
            .iter()
            .any(|fact| fact.value.contains("这一轮就按新要求做")),
        "卡上写清不另开 Attempt：{running:?}"
    );
}

/// ⑥：运行中改要求点卡后，Attempt 数不变，下一次请求带新要求。
#[tokio::test]
async fn update_task_requirement_while_running_keeps_the_attempt_and_reaches_the_turn() {
    let fixture = Fixture::new_with_actions().await;
    let title = "改运行中要求";
    fixture.router.push_thin_for_title(
        title,
        crate::common::tool_use_sse(
            1,
            "call-todo",
            "todo_write",
            &serde_json::json!({"todos": [{"content": "查", "status": "in_progress"}]}).to_string(),
        ),
    );
    fixture
        .router
        .push_thin_for_title(title, report_sse(2, "call-report", "ready", "改好了", None));
    fixture
        .router
        .push_thin_for_title(title, crate::common::text_sse("done"));
    let task = fixture
        .accept_args(
            true,
            serde_json::json!({
                "title": title,
                "quote": "改一下",
                "requirement": "查现状",
                "dod": "有结论",
            }),
            0,
        )
        .await;
    fixture.router.set_thin_delay(Duration::from_secs(2));
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(false);
    wait_until("任务第一次请求", || {
        fixture
            .router
            .bodies(true)
            .iter()
            .any(|body| body.contains(title))
    })
    .await;
    let before = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    let attempts_before: u64 = before
        .runs
        .iter()
        .map(|run| run.attempts.len() as u64)
        .sum();
    assert_eq!(attempts_before, 1, "先有一次 Attempt");
    assert!(
        before
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_none()),
        "这一轮在跑"
    );

    let registry = service::ActionRegistry::settings(fixture.data().to_path_buf(), None);
    let action = registry.get("update_task_requirement").expect("动作登记");
    let details = serde_json::json!({
        "task_id": task.id.as_str(),
        "quote": "改一下",
        "requirement": "先读本地缓存，再决定要不要联网",
    });
    let events = crate::common::read_root_events(fixture.data());
    let env = service::ActionEnv {
        data_dir: fixture.data(),
        identity: None,
        events: &events,
        conversation: Some(task.conversation.as_str()),
    };
    let facts = action.describe(&details, &env).expect("运行中能出卡");
    assert!(
        facts
            .iter()
            .any(|fact| fact.value.contains("不开新 Attempt")),
        "{facts:?}"
    );
    let outcome = service::ActionKind::act(action.as_ref(), &details, &fixture.host)
        .await
        .expect("点了改要求");
    assert!(
        outcome.summary.contains("不另开 Attempt"),
        "{}",
        outcome.summary
    );

    let after = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    let attempts_after: u64 = after.runs.iter().map(|run| run.attempts.len() as u64).sum();
    assert_eq!(attempts_after, attempts_before, "不新开 Attempt");
    assert_eq!(
        after.latest_attempt().map(|attempt| attempt.id),
        before.latest_attempt().map(|attempt| attempt.id),
        "还是同一轮"
    );
    assert_eq!(after.requirement, "先读本地缓存，再决定要不要联网");

    wait_until("下一次请求带新要求", || {
        fixture
            .router
            .bodies(true)
            .iter()
            .any(|body| body.contains("先读本地缓存，再决定要不要联网"))
    })
    .await;
    fixture.router.clear_thin_delay();
}

/// 动作的 reconcile 在卡上「改前」已经不符时回固定原因；要求和 DoD 都没变也被拒。
#[tokio::test]
async fn update_task_requirement_reconcile_refuses_after_a_change() {
    let fixture = Fixture::new_with_actions().await;
    fixture
        .router
        .push_thin(report_sse(1, "call-report-v1", "ready", "查好了 v1", None));
    fixture.router.push_thin(crate::common::text_sse("好"));
    let task = fixture.accept(false).await;
    let (relay_id, _) = ready_relay(&fixture).await;
    let _ = relay_id;
    let registry = service::ActionRegistry::settings(fixture.data().to_path_buf(), None);
    let action = registry.get("update_task_requirement").expect("动作登记");
    let events = crate::common::read_root_events(fixture.data());
    let env = service::ActionEnv {
        data_dir: fixture.data(),
        identity: None,
        events: &events,
        conversation: None,
    };
    let task_id = task.id.as_str().to_owned();

    let details = serde_json::json!({
        "task_id": task_id,
        "quote": "改一下",
        "requirement": "第一版之外的第二个要求",
        "dod": "新 DoD",
    });
    let bad_quote = action.describe(
        &serde_json::json!({
            "task_id": task_id,
            "quote": "用户没说过这句",
            "requirement": "第一版之外的第二个要求",
        }),
        &env,
    );
    assert!(
        bad_quote
            .as_ref()
            .err()
            .is_some_and(|reason| reason.contains("派任务要用用户原话")),
        "{bad_quote:?}"
    );
    let facts = action.describe(&details, &env).expect("能出卡");
    assert_eq!(facts.len(), 3, "三行：你这次说的、Kind 的理解、版本");
    assert_eq!(facts[0].name, "你这次说的");
    assert_eq!(facts[0].value, "改一下");
    assert_eq!(facts[1].name, "要求（Kind 的理解）");
    assert!(
        facts[1].value.contains("第一版之外的第二个要求"),
        "{}",
        facts[1].value
    );
    assert!(
        facts[2].value.contains("第 1 版 → 第 2 版"),
        "{}",
        facts[2].value
    );
    // 要求和 DoD 都没变：describe 拒绝。
    let unchanged = action.describe(
        &serde_json::json!({"task_id": task_id, "quote": "改一下", "requirement": "找答案"}),
        &env,
    );
    assert!(
        unchanged
            .as_ref()
            .err()
            .is_some_and(|reason| reason.contains("都没变")),
        "{unchanged:?}"
    );

    // 有人先把要求改成了别的（例如另一张卡先确认）：这张卡再确认要回固定原因。
    let store = tasks_store(fixture.data());
    store
        .update_requirement(&task.id, "别人先改成的第三版要求", None, 9_000)
        .expect("先改要求");
    let refused = action.reconcile(&details, &facts, &env);
    assert_eq!(
        refused.err().as_deref(),
        Some("这个任务的要求已经改过了，这张卡是按改之前写的")
    );
}

/// 审计备注 2：从没开跑的任务改要求——先查后写，回同样的话、任务库不动。
#[tokio::test]
async fn update_task_requirement_act_rejects_a_never_started_task_without_writing() {
    let fixture = Fixture::new().await;
    let store = tasks_store(fixture.data());
    let task = store
        .create_task(
            NewTask {
                quote: None,
                quote_source: None,
                kind_note: None,
                authorized: None,
                project_id: None,
                cwd_source: None,
                title: "没开跑".to_owned(),
                requirement: "原要求".to_owned(),
                dod: "原 DoD".to_owned(),
                cwd: fixture.data().to_path_buf(),
                conversation: ConversationId::new("kind-work"),
                model: ModelChoice {
                    connection: "deepseek".to_owned(),
                    model: "deepseek-flash".to_owned(),
                    effort_wanted: "high".to_owned(),
                },
                tools: vec!["read".to_owned()],
                flow: None,
            },
            1_800_000_000_000,
        )
        .unwrap();
    // 把排队中的 launch 效果收掉但不开始 Attempt：模拟「从没开跑」的任务。
    let claim = store
        .claim_effect(EffectKind::Launch, 1_800_000_001_000)
        .unwrap()
        .expect("launch 在排队");
    store.complete_effect(&claim).unwrap();
    let before = store.task(&task.id).unwrap().unwrap();
    assert!(before.latest_attempt().is_none());

    let registry = service::ActionRegistry::settings(fixture.data().to_path_buf(), None);
    let action = registry.get("update_task_requirement").expect("动作登记");
    let refused = service::ActionKind::act(
        action.as_ref(),
        &serde_json::json!({"task_id": task.id.as_str(), "quote": "改一下", "requirement": "新要求"}),
        &fixture.host,
    )
    .await
    .expect_err("从没开跑不能改");
    assert!(refused.contains("还没开跑"), "{refused}");

    let after = store.task(&task.id).unwrap().unwrap();
    assert_eq!(after.requirement, before.requirement, "不写库");
    assert_eq!(after.dod, before.dod, "不写库");
    assert_eq!(
        after.requirement_version(),
        before.requirement_version(),
        "版本不动"
    );
    assert_eq!(after.versions.len(), before.versions.len(), "版本不动");
}

///.2：改要求动作的 constraints 必须逐字是用户原话；对不上整次拒、不写库。
#[tokio::test]
async fn update_requirement_constraints_must_be_user_words_and_land_on_the_new_version() {
    let fixture = Fixture::new().await;
    fixture
        .router
        .push_thin(report_sse(1, "call-report", "ready", "查好了", None));
    fixture.router.push_thin(crate::common::text_sse("好"));
    let task = fixture.accept(false).await;
    let store = tasks_store(fixture.data());
    wait_until("任务这一轮结束", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().cloned())
            .is_some_and(|attempt| attempt.ended_at.is_some())
    })
    .await;
    // 报告落库后会话可能还在收尾；等写者让出来再改要求，避免 open_resume 撞 AlreadyOwned。
    wait_until("任务会话写者让出", || {
        let task = tasks_store(fixture.data()).task(&task.id).ok().flatten();
        let Some(conversation) = task.and_then(|task| {
            task.latest_attempt()
                .and_then(|attempt| attempt.conversation.clone())
        }) else {
            return false;
        };
        let Ok(id) = session::SessionId::parse(conversation.as_str()) else {
            return false;
        };
        session::SessionStore::open(fixture.data(), &id).is_ok()
    })
    .await;
    let registry = service::ActionRegistry::settings(fixture.data().to_path_buf(), None);
    let action = registry.get("update_task_requirement").expect("动作登记");
    let before = store.task(&task.id).unwrap().unwrap();

    let refused = service::ActionKind::act(
        action.as_ref(),
        &serde_json::json!({
            "task_id": task.id.as_str(),
            "quote": "改一下",
            "requirement": "新要求",
            "constraints": ["用户没说过这句"],
        }),
        &fixture.host,
    )
    .await
    .expect_err("非原话要整次拒");
    assert!(refused.contains("约束要用用户原话"), "{refused}");
    let unchanged = store.task(&task.id).unwrap().unwrap();
    assert_eq!(unchanged.requirement, before.requirement);
    assert_eq!(unchanged.dod, before.dod);
    assert_eq!(
        unchanged.requirement_version(),
        before.requirement_version()
    );
    assert_eq!(unchanged.versions.len(), before.versions.len());
    assert!(unchanged.current_constraints().is_empty());
    assert_eq!(unchanged.versions, before.versions);

    let summary = service::ActionKind::act(
        action.as_ref(),
        &serde_json::json!({
            "task_id": task.id.as_str(),
            "quote": "改一下",
            "requirement": "按用户原话改的新要求",
            "constraints": ["改一下"],
        }),
        &fixture.host,
    )
    .await
    .expect("用户原话约束应成功");
    assert!(summary.summary.contains("第 2 版"), "{}", summary.summary);
    let updated = store.task(&task.id).unwrap().unwrap();
    assert_eq!(updated.requirement, "按用户原话改的新要求");
    assert_eq!(
        updated.requirement_version(),
        before.requirement_version() + 1
    );
    assert_eq!(updated.current_constraints(), ["改一下"]);
    assert_eq!(updated.versions[1].quote.as_deref(), Some("改一下"));
}

///.2：改要求不传 constraints 时沿用上一版。
#[tokio::test]
async fn update_requirement_without_constraints_keeps_the_previous_version() {
    let fixture = Fixture::new().await;
    fixture
        .router
        .push_thin(report_sse(1, "call-report", "ready", "查好了", None));
    fixture.router.push_thin(crate::common::text_sse("好"));
    let task = fixture
        .accept_args(
            false,
            serde_json::json!({
                "title": "沿约束",
                "requirement": "找答案",
                "dod": "有答案",
                "constraints": ["改一下"],
            }),
            0,
        )
        .await;
    let store = tasks_store(fixture.data());
    wait_until("任务这一轮结束", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().cloned())
            .is_some_and(|attempt| attempt.ended_at.is_some())
    })
    .await;
    wait_until("任务会话写者让出", || {
        let task = tasks_store(fixture.data()).task(&task.id).ok().flatten();
        let Some(conversation) = task.and_then(|task| {
            task.latest_attempt()
                .and_then(|attempt| attempt.conversation.clone())
        }) else {
            return false;
        };
        let Ok(id) = session::SessionId::parse(conversation.as_str()) else {
            return false;
        };
        session::SessionStore::open(fixture.data(), &id).is_ok()
    })
    .await;
    let registry = service::ActionRegistry::settings(fixture.data().to_path_buf(), None);
    let action = registry.get("update_task_requirement").expect("动作登记");
    service::ActionKind::act(
        action.as_ref(),
        &serde_json::json!({
            "task_id": task.id.as_str(),
            "quote": "改一下",
            "requirement": "只改要求文字，不传约束",
        }),
        &fixture.host,
    )
    .await
    .expect("改要求成功");
    let updated = store.task(&task.id).unwrap().unwrap();
    assert_eq!(updated.current_constraints(), ["改一下"]);
}

/// 任务会话里真跑一次压缩（手动压缩入口），任务卡和诊断的花费都含这一次，
/// 和同一份会话日志现算的统计一致。
#[tokio::test]
async fn a_task_card_includes_a_compaction_from_its_own_session() {
    let fixture = Fixture::new().await;
    let keyring = credentials::Keyring::open(fixture.data(), None).expect("keyring");
    keyring
        .save_connection(credentials::NewConnection {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: "https://api.deepseek.com/anthropic".to_owned(),
            api_key: "sk-test".to_owned(),
            preset: Some("deepseek".to_owned()),
            models: Some(vec![credentials::ModelRow {
                id: "deepseek-flash".to_owned(),
                name: None,
                context_window: None,
                max_tokens: None,
                price_input: Some(2.0),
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
    let task = first_report_fixture(&fixture, 1).await;
    let store = tasks_store(fixture.data());
    let task_row = store.task(&task.id).unwrap().unwrap();
    let attempt = task_row.latest_attempt().cloned().expect("attempt");
    let session_id =
        session::SessionId::parse(attempt.conversation.as_ref().expect("会话 id").as_str())
            .expect("会话 id");
    // 等任务会话的写者放开；放开后开一个续接 Agent 跑手动压缩。
    let cache = std::sync::Arc::new(service::model_settings_cache::ModelSettingsCache::new());
    let resolver = cache.resolver(fixture.data(), None, "deepseek");
    let mut agent = None;
    for _ in 0..50 {
        match agent::Agent::open(agent::AgentOpenOptions {
            data_dir: fixture.data().to_path_buf(),
            cwd: task_row.cwd.clone(),
            resume: Some(session_id.clone()),
            model: model::DeepSeekConfig {
                provider: "deepseek".to_owned(),
                base_url: fixture._server.uri(),
                model: "deepseek-flash".to_owned(),
                max_tokens: 2_048,
                context_window: DEFAULT_CONTEXT_WINDOW,
                effort: model::Effort::new("high"),
                tool_update: None,
                supports_images: false,
            },
            config: agent::AgentConfig {
                instruction_roots: vec![fixture.data().join("agents-home")],
                skill_roots: vec![fixture.data().join("skills-home")],
                model_resolver: Some(resolver.clone()),
                ..agent::AgentConfig::default()
            },
            credentials: Some(crate::common::test_credential(fixture.data())),
            append_hook_factory: None,
            extra_tools: Vec::new(),
            tool_policy: agent::ToolPolicy::default(),
            policy_prompt: None,
        })
        .await
        {
            Ok(opened) => {
                agent = Some(opened);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
    let agent = agent.expect("任务会话写者放开后能续接");
    // 手动压缩不经过 begin_turn；先醒一轮让模型解析落到这个实例上。
    fixture
        .router
        .push_kind(crate::common::text_sse("会话继续"));
    agent
        .send(
            model::UserMessage::text("压缩前先醒一轮"),
            agent::Delivery::FollowUp,
        )
        .await
        .expect("续接 Agent 发一条");
    agent.idle().await;
    fixture
        .router
        .push_kind(crate::common::text_sse("压缩摘要"));
    // 摘要请求若被假模型路由判成 ThinAgent，也有脚本可吃。
    fixture
        .router
        .push_thin(crate::common::text_sse("压缩摘要"));
    let _compacted = agent
        .compact(None)
        .await
        .expect("手动压缩")
        .expect("任务会话里应有可压缩历史");
    agent.close_session_writer();
    drop(agent);

    let events = session::SessionStore::open_read_only(fixture.data(), &session_id)
        .expect("任务会话")
        .events()
        .to_vec();
    assert!(
        events
            .iter()
            .any(|event| matches!(event.kind, session::EventKind::CompactionSummary { .. })),
        "任务会话里要有一条 compaction/summary"
    );
    let keyring = credentials::Keyring::open_read_only(fixture.data(), None).expect("keyring");
    let connections = keyring.view().connections;
    let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
    let selection = session::ModelSelection {
        connection: task_row.model.connection.clone(),
        model: task_row.model.model.clone(),
        effort_wanted: task_row.model.effort_wanted.clone(),
    };
    let stats = service::stats::session_stats(&events, &connections, &catalog, &selection, 0, 0);
    assert!(stats.cost_usd.unwrap_or_default() > 0.0, "压缩也要有价");
    let response = fixture
        .host
        .dispatch(Call::MonitorSnapshot(service::MonitorSnapshotRequest {
            range: service::MonitorRange::Month,
            timezone: "UTC".to_owned(),
        }))
        .await
        .expect("监控");
    let Response::MonitorSnapshot(snapshot) = response else {
        panic!("不是监控");
    };
    let summary = snapshot
        .tasks
        .iter()
        .find(|summary| summary.task_id == task.id.as_str())
        .expect("任务卡");
    assert!(
        (summary.cost_usd.unwrap_or_default() - stats.cost_usd.unwrap()).abs() < 1e-12,
        "任务卡花费要和会话统计一致：{summary:?} vs {stats:?}"
    );
    let response = fixture
        .host
        .dispatch(Call::MonitorTask(service::MonitorTaskRequest {
            task_id: task.id.as_str().to_owned(),
            attempt_id: Some(attempt.id.0),
        }))
        .await
        .expect("诊断");
    let Response::MonitorTask(diagnosis) = response else {
        panic!("不是诊断");
    };
    let attempt_view = diagnosis
        .attempts
        .iter()
        .find(|view| view.attempt_id == attempt.id.0)
        .expect("诊断里的 attempt");
    assert!(
        (attempt_view.cost_usd.unwrap_or_default() - stats.cost_usd.unwrap()).abs() < 1e-12,
        "诊断花费要和会话统计一致：{attempt_view:?} vs {stats:?}"
    );
}

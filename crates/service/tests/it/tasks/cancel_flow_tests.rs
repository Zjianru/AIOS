//! 总任务取消的真实执行收束：在跑宿主由原 owner 停，未启动成员不开跑，
//! 结算只在原 Attempt 的正式终态和宿主收尾确认后才写。

use super::*;
use tasks::{NewGraph, NewSubtask, NewTask};

fn draft(cwd: &Path, title: &str) -> NewTask {
    NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: title.to_owned(),
        requirement: format!("{title} 的要求"),
        dod: format!("{title} 的 DoD"),
        cwd: cwd.to_path_buf(),
        conversation: ConversationId::new("kind-cancel-flow"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools: service::THIN_TOOLS
            .iter()
            .map(|name| (*name).to_owned())
            .collect(),
        flow: None,
    }
}

fn subtask(cwd: &Path, title: &str, after: Vec<usize>) -> NewSubtask {
    NewSubtask {
        task: draft(cwd, title),
        policy: tasks::TaskPolicy {
            write_scope: None,
            worktree: false,
            bash: false,
        },
        after,
        milestone: false,
        program_gate: Vec::new(),
    }
}

#[tokio::test]
async fn settled_scope_member_notifies_the_cancel_target_again() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let host = open_host_with(&server, data.path(), cwd.path(), |_| {}).await;
    let store = tasks_store(data.path());
    let root = store
        .create_graph(
            NewGraph {
                root: draft(cwd.path(), "总任务"),
                subtasks: vec![
                    subtask(cwd.path(), "在跑", vec![]),
                    subtask(cwd.path(), "排队", vec![0]),
                ],
            },
            1_700_000_000_000,
        )
        .unwrap();
    router.set_thin_delay(Duration::from_secs(10));
    router.push_thin_for_title("在跑", crate::common::text_sse("还在做"));
    store.confirm_graph(&root.id, 1_700_000_000_001).unwrap();
    host.task_runtime().expect("runtime").wake_for_test();
    let running = store
        .children(&root.id)
        .unwrap()
        .into_iter()
        .find(|task| task.title == "在跑")
        .expect("在跑成员");
    wait_until("在跑真的开了会话", || {
        attempt_in_flight(&store, &running.id)
    })
    .await;

    let preview = store
        .cancel_scope_preview(std::slice::from_ref(&root.id))
        .unwrap();
    let confirmed: Vec<tasks::TaskId> = preview.iter().map(|task| task.id.clone()).collect();
    let mut changed = host.subscribe_task_changed().expect("任务变化频道");
    store
        .cancel_with_scope(
            std::slice::from_ref(&root.id),
            &confirmed,
            tasks::CancellationSource::User,
            None,
            1_700_000_000_010,
        )
        .unwrap();
    host.task_runtime().expect("runtime").wake_for_test();
    wait_until("取消效果跑完", || {
        !store
            .effect_pending(EffectKind::Cancel, running.id.as_str())
            .unwrap()
            && !store
                .effect_pending(EffectKind::Cancel, root.id.as_str())
                .unwrap()
    })
    .await;

    let mut target_notices = 0;
    let mut seen_ids = Vec::new();
    loop {
        match changed.try_recv() {
            Ok(id) => {
                if id == root.id.as_str() {
                    target_notices += 1;
                }
                seen_ids.push(id);
            }
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            | Err(tokio::sync::broadcast::error::TryRecvError::Closed) => break,
        }
    }
    assert!(
        target_notices >= 2,
        "成员结算后要再通知一次目标页；目标只收到 {target_notices} 次变化：root={} running={} seen={seen_ids:?}",
        root.id.as_str(),
        running.id.as_str()
    );
}

#[tokio::test]
async fn cancel_effect_settles_a_real_running_member_after_the_owner_stops() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let aborted = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&aborted);
    let hook: session::AppendHookFactory = Arc::new(move |id| {
        let seen = Arc::clone(&seen);
        let session = id.to_string();
        Arc::new(move |events: &[session::Event]| {
            if events.iter().any(|event| {
                matches!(
                    &event.kind,
                    session::EventKind::TurnEnd {
                        reason: session::TurnEndReason::Aborted { .. },
                        ..
                    }
                )
            }) {
                seen.lock().unwrap().push(session.clone());
            }
        })
    });
    let host = open_host_with(&server, data.path(), cwd.path(), |options| {
        options.append_hook_factory = Some(hook);
    })
    .await;
    let store = tasks_store(data.path());
    let root = store
        .create_graph(
            NewGraph {
                root: draft(cwd.path(), "总任务"),
                subtasks: vec![
                    subtask(cwd.path(), "在跑", vec![]),
                    subtask(cwd.path(), "排队", vec![0]),
                ],
            },
            1_700_000_000_000,
        )
        .unwrap();
    router.set_thin_delay(Duration::from_secs(10));
    router.push_thin_for_title("在跑", crate::common::text_sse("还在做"));
    router.push_thin_for_title("排队", crate::common::text_sse("排队也跑了"));
    store.confirm_graph(&root.id, 1_700_000_000_001).unwrap();
    host.task_runtime().expect("runtime").wake_for_test();
    let children = store.children(&root.id).unwrap();
    let running = children
        .iter()
        .find(|task| task.title == "在跑")
        .unwrap()
        .clone();
    let queued = children
        .iter()
        .find(|task| task.title == "排队")
        .unwrap()
        .clone();
    wait_until("在跑真的开了会话", || {
        attempt_in_flight(&store, &running.id)
    })
    .await;
    let running_task = store.task(&running.id).unwrap().unwrap();
    let attempt = running_task.latest_attempt().cloned().unwrap();
    let conversation = attempt.conversation.clone().expect("会话 id 已写回");

    let preview = store
        .cancel_scope_preview(std::slice::from_ref(&root.id))
        .unwrap();
    let confirmed: Vec<tasks::TaskId> = preview.iter().map(|task| task.id.clone()).collect();
    store
        .cancel_with_scope(
            std::slice::from_ref(&root.id),
            &confirmed,
            tasks::CancellationSource::User,
            None,
            1_700_000_000_010,
        )
        .unwrap();
    host.task_runtime().expect("runtime").wake_for_test();
    wait_until("取消效果跑完", || {
        !store
            .effect_pending(EffectKind::Cancel, running.id.as_str())
            .unwrap()
    })
    .await;

    let stored = store.task(&running.id).unwrap().unwrap();
    let settlement = stored
        .cancelled
        .as_ref()
        .and_then(|cancelled| cancelled.settlement.clone())
        .expect("取消结算要持久保存");
    assert_eq!(
        settlement.state,
        tasks::CancellationSettlementState::Cancelled,
        "原 owner 停完才能报已取消；实际结算：{settlement:?}"
    );
    let attempt_now = stored.latest_attempt().expect("原 Attempt 还在");
    assert_eq!(attempt_now.id, attempt.id, "收束只认原 Attempt");
    assert_eq!(
        attempt_now.end,
        Some(AttemptEnd::Stopped),
        "原 Attempt 要写一次正式停止终态"
    );
    assert!(attempt_now.ended_at.is_some());
    assert_eq!(
        settlement.attempt_id,
        Some(attempt.id),
        "结算绑定原 Attempt"
    );
    assert!(
        aborted
            .lock()
            .unwrap()
            .iter()
            .any(|id| id == conversation.as_str()),
        "原执行真的收到取消并写下了 aborted 轮结束：{:?}",
        aborted.lock().unwrap()
    );
    assert!(
        !attempt_in_flight(&store, &queued.id)
            && store
                .task(&queued.id)
                .unwrap()
                .unwrap()
                .runs
                .iter()
                .flat_map(|run| run.attempts.iter())
                .count()
                == 0,
        "可启动未启动的成员取消后再不开 Attempt"
    );
}

fn pgid_alive(path: &std::path::Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(pid) = text.trim().parse::<i32>() else {
        return false;
    };
    std::process::Command::new("kill")
        .args(["-0", &format!("-{pid}")])
        .status()
        .expect("kill -0")
        .success()
}

/// 已上报、Attempt 已结束但受管后台还在跑：取消必须落到原宿主和原 job owner，
/// 确认后台进程与宿主都收尾后才读回已取消；不能拿 Attempt 已结束当停止证明。
#[tokio::test]
async fn cancel_settles_reported_member_with_retained_background() {
    let fixture = Fixture::new_with_actions().await;
    set_bash(&fixture.host, true).await;
    let store = tasks_store(fixture.data());
    let cwd = fixture.cwd.path().to_path_buf();
    let command = "echo $$ > bg-shell.pid; trap 'exit 0' TERM; while [ ! -f bg-done ]; do :; done";
    fixture.router.push_thin_for_title(
        "后台",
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
        "后台",
        crate::common::tool_use_sse(
            2,
            "call-report",
            "task_report",
            r#"{"state":"ready","summary":"先报回，后台还在跑"}"#,
        ),
    );
    fixture
        .router
        .push_thin_for_title("后台", crate::common::text_sse("报了"));
    fixture.router.push_thin_for_title(
        "旁支",
        crate::common::tool_use_sse(
            1,
            "call-side-report",
            "task_report",
            r#"{"state":"ready","summary":"旁支先交"}"#,
        ),
    );
    fixture
        .router
        .push_thin_for_title("旁支", crate::common::text_sse("交好了"));

    let mut member = draft(&cwd, "后台");
    member.tools = service::THIN_WRITE_BASH_TOOLS
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    let root = store
        .create_graph(
            NewGraph {
                root: draft(&cwd, "总任务"),
                subtasks: vec![
                    NewSubtask {
                        task: member,
                        policy: tasks::TaskPolicy {
                            write_scope: Some("bg-shell.pid".to_owned()),
                            worktree: false,
                            bash: true,
                        },
                        after: Vec::new(),
                        milestone: false,
                        program_gate: Vec::new(),
                    },
                    subtask(&cwd, "旁支", Vec::new()),
                ],
            },
            1_700_000_000_000,
        )
        .unwrap();
    store.confirm_graph(&root.id, 1_700_000_000_001).unwrap();
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .wake_for_test();
    let members = store.children(&root.id).unwrap();
    let member = members
        .iter()
        .find(|task| task.title == "后台")
        .expect("按落库标题选中后台成员")
        .clone();
    let side = members
        .iter()
        .find(|task| task.title == "旁支")
        .expect("按落库标题选中旁支成员")
        .clone();
    assert_ne!(member.id, side.id, "两个成员是不同任务");
    let pid = cwd.join("bg-shell.pid");
    wait_until("后台命令写 pid", || pid.exists()).await;
    wait_until("报告落库", || reported_ready(&store, &member.id)).await;
    crate::common::wait_for_async("报告后保留后台", || {
        let host = &fixture.host;
        let id = member.id.clone();
        async move { task_read_header(host, &id).await.background_running }
    })
    .await;
    assert!(pgid_alive(&pid), "取消前后台命令应在跑");
    let before = task_read_header(&fixture.host, &member.id).await;
    assert!(!before.running, "已上报的成员不再占在跑轮");
    assert!(before.background_running, "报告后后台命令还在跑");

    // 真确认入口：预览带回范围身份，执行时事务内按同一范围重核。
    let described = fixture
        .host
        .dispatch(Call::ActionDescribe(service::ActionDescribeRequest {
            action: "cancel_tasks".to_owned(),
            details: serde_json::json!({
                "task_ids": [root.id.as_str()],
                "preview": true
            }),
        }))
        .await
        .expect("action-describe");
    let Response::ActionDescribe(described) = described else {
        panic!("不是 action-describe");
    };
    let details = described.details.expect("预览要带回可执行的身份");
    let acted = fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "cancel_tasks".to_owned(),
            details,
        }))
        .await
        .expect("action-act");
    let Response::ActionAct(outcome) = acted else {
        panic!("不是 action-act");
    };
    assert!(
        outcome.data["cancelled"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .any(|id| id == member.id.as_str()),
        "取消范围要含这个成员：{}",
        outcome.data
    );

    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .wake_for_test();
    wait_until("取消效果跑完", || {
        !store
            .effect_pending(EffectKind::Cancel, root.id.as_str())
            .unwrap()
            && !store
                .effect_pending(EffectKind::Cancel, member.id.as_str())
                .unwrap()
    })
    .await;

    // 效果跑完不等于工作停了：原 job owner 要真的停掉进程组，读面才能报已取消。
    assert!(
        !pgid_alive(&pid),
        "取消后后台进程组还在跑：pid={}",
        std::fs::read_to_string(&pid).unwrap_or_default()
    );
    let after = task_read_header(&fixture.host, &member.id).await;
    assert!(!after.background_running, "取消后不能还报后台在跑");
    let cancellation = after.cancellation.expect("取消结果要读回");
    assert_eq!(cancellation.state, "cancelled", "{}", cancellation.message);
    assert!(
        cancellation.message.contains("已确认取消"),
        "{}",
        cancellation.message
    );
    let stored = store.task(&member.id).unwrap().unwrap();
    let settlement = stored
        .cancelled
        .as_ref()
        .and_then(|cancelled| cancelled.settlement.clone())
        .expect("取消结算要持久保存");
    assert_eq!(
        settlement.state,
        tasks::CancellationSettlementState::Cancelled,
        "原 owner 确认停完才能报已取消：{settlement:?}"
    );
    assert_eq!(
        settlement.attempt_id,
        stored.latest_attempt().map(|attempt| attempt.id),
        "结算绑定原 Attempt"
    );
    assert!(
        stored
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_some()),
        "原 Attempt 已有正式终态"
    );
    // 原 job owner 的正式收束也落在原会话：登记过的后台作业都要有终态结算。
    let conversation = stored
        .latest_attempt()
        .and_then(|attempt| attempt.conversation.clone())
        .expect("原 Attempt 有会话");
    let session_id = session::SessionId::parse(conversation.as_str()).expect("会话 id");
    let session_store =
        session::SessionStore::open_read_only(fixture.data(), &session_id).expect("读原会话");
    let mut registered = Vec::new();
    let mut settled = Vec::new();
    for event in session_store.events() {
        match &event.kind {
            session::EventKind::JobRegistered { job_id, .. } => {
                registered.push(job_id.clone());
            }
            session::EventKind::JobSettled { job_id, status, .. } => {
                settled.push((job_id.clone(), status.clone()));
            }
            _ => {}
        }
    }
    assert!(!registered.is_empty(), "后台命令要在原会话登记");
    for job in &registered {
        assert!(
            settled
                .iter()
                .any(|(id, status)| id == job && status != "running"),
            "原 job owner 要结算每个登记过的作业：{job} / {settled:?}"
        );
    }
}

/// 有资格的独立成员在席位处等、还没开跑：真取消后不得再开 Attempt、不得留 Launch。
/// 用真实席位准入（不暂停效果泵），取消前确认另一个成员确实在跑。
#[tokio::test]
async fn cancel_keeps_a_startable_member_from_opening_an_attempt() {
    let fixture = Fixture::new_with_actions().await;
    let store = tasks_store(fixture.data());
    let cwd = fixture.cwd.path().to_path_buf();
    fixture.host.set_exec_seats(1).expect("席位改成 1");
    for title in ["甲", "乙"] {
        fixture
            .router
            .push_thin_for_title(title, crate::common::text_sse("还在做"));
    }
    fixture.router.set_thin_delay(Duration::from_secs(10));
    let root = store
        .create_graph(
            NewGraph {
                root: draft(&cwd, "总任务"),
                subtasks: vec![
                    subtask(&cwd, "甲", Vec::new()),
                    subtask(&cwd, "乙", Vec::new()),
                ],
            },
            1_700_000_000_000,
        )
        .unwrap();
    store.confirm_graph(&root.id, 1_700_000_000_001).unwrap();
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .wake_for_test();
    let members = store.children(&root.id).unwrap();
    let first = members
        .iter()
        .find(|task| task.title == "甲")
        .expect("按落库标题选中甲")
        .clone();
    let second = members
        .iter()
        .find(|task| task.title == "乙")
        .expect("按落库标题选中乙")
        .clone();
    wait_until("一个成员在跑、一个在席位处等", || {
        attempt_in_flight(&store, &first.id) ^ attempt_in_flight(&store, &second.id)
    })
    .await;
    let (running, queued) = if attempt_in_flight(&store, &first.id) {
        (first, second)
    } else {
        (second, first)
    };
    assert!(
        !attempt_in_flight(&store, &queued.id)
            && attempt_count(&store.task(&queued.id).unwrap().unwrap()) == 0,
        "等待中的成员还没有 Attempt"
    );
    assert!(
        store
            .effect_pending(EffectKind::Launch, queued.id.as_str())
            .unwrap(),
        "席位满时这个成员的 Launch 还在真实队列里"
    );

    let described = fixture
        .host
        .dispatch(Call::ActionDescribe(service::ActionDescribeRequest {
            action: "cancel_tasks".to_owned(),
            details: serde_json::json!({
                "task_ids": [root.id.as_str()],
                "preview": true
            }),
        }))
        .await
        .expect("action-describe");
    let Response::ActionDescribe(described) = described else {
        panic!("不是 action-describe");
    };
    let details = described.details.expect("预览要带回可执行的身份");
    let acted = fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "cancel_tasks".to_owned(),
            details,
        }))
        .await
        .expect("action-act");
    let Response::ActionAct(outcome) = acted else {
        panic!("不是 action-act");
    };
    let cancelled: Vec<&str> = outcome.data["cancelled"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(cancelled.contains(&root.id.as_str()));
    assert!(cancelled.contains(&running.id.as_str()));
    assert!(cancelled.contains(&queued.id.as_str()));

    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .wake_for_test();
    wait_until("取消效果都跑完", || {
        [root.id.as_str(), running.id.as_str(), queued.id.as_str()]
            .iter()
            .all(|id| !store.effect_pending(EffectKind::Cancel, id).unwrap())
    })
    .await;
    // 再叫醒一次效果泵：队列里已没有这个成员的 Launch，准入也不能新开 Attempt。
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .wake_for_test();
    let queued_now = store.task(&queued.id).unwrap().unwrap();
    assert_eq!(
        attempt_count(&queued_now),
        0,
        "可启动未启动的成员取消后不再开 Attempt"
    );
    assert!(
        !store
            .effect_pending(EffectKind::Launch, queued.id.as_str())
            .unwrap(),
        "取消后不能留着可开跑的 Launch"
    );
    assert_eq!(
        queued_now
            .cancelled
            .unwrap()
            .settlement
            .map(|settlement| settlement.state),
        Some(tasks::CancellationSettlementState::Cancelled),
        "没启动的成员没有要停的执行"
    );

    assert!(!attempt_in_flight(&store, &running.id));
    let running_now = store.task(&running.id).unwrap().unwrap();
    assert_eq!(
        running_now.latest_attempt().and_then(|attempt| attempt.end),
        Some(AttemptEnd::Stopped),
        "在跑的成员要写正式停止终态"
    );
    assert_eq!(
        running_now
            .cancelled
            .unwrap()
            .settlement
            .map(|settlement| settlement.state),
        Some(tasks::CancellationSettlementState::Cancelled),
        "在跑成员由原 owner 停完才报已取消"
    );
}

/// 建一张两成员都已报告、宿主和席位都已放掉的图；返回（库、根、甲、乙）。
/// 走真实 launch 与 task_report，不暂停效果泵，也不手填 Attempt 结果。
async fn reported_graph_without_host(fixture: &Fixture) -> (Store, Task, Task, Task) {
    let store = tasks_store(fixture.data());
    let cwd = fixture.cwd.path().to_path_buf();
    for title in ["甲", "乙"] {
        fixture.router.push_thin_for_title(
            title,
            crate::common::tool_use_sse(
                1,
                &format!("call-report-{title}"),
                "task_report",
                r#"{"state":"ready","summary":"交了"}"#,
            ),
        );
        fixture
            .router
            .push_thin_for_title(title, crate::common::text_sse("交好了"));
    }
    let root = store
        .create_graph(
            NewGraph {
                root: draft(&cwd, "总任务"),
                subtasks: vec![
                    subtask(&cwd, "甲", Vec::new()),
                    subtask(&cwd, "乙", Vec::new()),
                ],
            },
            1_700_000_000_000,
        )
        .unwrap();
    store.confirm_graph(&root.id, 1_700_000_000_001).unwrap();
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .wake_for_test();
    let members = store.children(&root.id).unwrap();
    let first = members
        .iter()
        .find(|task| task.title == "甲")
        .expect("按落库标题选中甲")
        .clone();
    let second = members
        .iter()
        .find(|task| task.title == "乙")
        .expect("按落库标题选中乙")
        .clone();
    wait_until("两个成员都报告", || {
        reported_ready(&store, &first.id) && reported_ready(&store, &second.id)
    })
    .await;
    wait_until("报告后宿主和席位都放掉", || {
        fixture.host.task_runtime().expect("runtime").used_seats() == 0
            && !attempt_in_flight(&store, &first.id)
            && !attempt_in_flight(&store, &second.id)
    })
    .await;
    for member in [&first, &second] {
        let header = task_read_header(&fixture.host, &member.id).await;
        assert!(
            !header.running && !header.background_running,
            "报告后没有后台，宿主应已放掉"
        );
    }
    (store, root, first, second)
}

fn settlement_state(
    store: &Store,
    id: &tasks::TaskId,
) -> Option<tasks::CancellationSettlementState> {
    store
        .task(id)
        .unwrap()
        .unwrap()
        .cancelled
        .and_then(|cancelled| cancelled.settlement)
        .map(|settlement| settlement.state)
}

/// 预确认 + 执行取消同一范围，等所有取消效果跑完；不暂停泵、不收效果。
async fn cancel_graph_scope(fixture: &Fixture, store: &Store, root: &Task, members: &[&Task]) {
    let described = fixture
        .host
        .dispatch(Call::ActionDescribe(service::ActionDescribeRequest {
            action: "cancel_tasks".to_owned(),
            details: serde_json::json!({
                "task_ids": [root.id.as_str()],
                "preview": true
            }),
        }))
        .await
        .expect("action-describe");
    let Response::ActionDescribe(described) = described else {
        panic!("不是 action-describe");
    };
    let details = described.details.expect("预览要带回可执行的身份");
    let acted = fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "cancel_tasks".to_owned(),
            details,
        }))
        .await
        .expect("action-act");
    let Response::ActionAct(outcome) = acted else {
        panic!("不是 action-act");
    };
    let cancelled: Vec<&str> = outcome.data["cancelled"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(cancelled.contains(&root.id.as_str()));
    for member in members {
        assert!(
            cancelled.contains(&member.id.as_str()),
            "取消范围要含 {}：{}",
            member.title,
            outcome.data
        );
    }
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .wake_for_test();
    let ids: Vec<&str> = std::iter::once(root.id.as_str())
        .chain(members.iter().map(|member| member.id.as_str()))
        .collect();
    wait_until("取消效果都跑完", || {
        ids.iter()
            .all(|id| !store.effect_pending(EffectKind::Cancel, id).unwrap())
    })
    .await;
}

/// 已报告、宿主已放掉的执行：缺原宿主/门时没有同一执行的正式收束结果，
/// 不能拿 Settling 或空的历史作业差集补签已取消。
#[tokio::test]
async fn cancel_without_owner_does_not_sign_a_reported_execution_as_cancelled() {
    let fixture = Fixture::new_with_actions().await;
    let (store, root, first, second) = reported_graph_without_host(&fixture).await;
    cancel_graph_scope(&fixture, &store, &root, &[&first, &second]).await;

    let stored = store.task(&first.id).unwrap().unwrap();
    let settlement = stored
        .cancelled
        .as_ref()
        .and_then(|cancelled| cancelled.settlement.clone())
        .expect("取消结算要持久保存");
    assert_eq!(
        settlement.state,
        tasks::CancellationSettlementState::Unconfirmed,
        "缺原宿主和同一执行的正式收束结果时必须未确认：{settlement:?}"
    );
    let header = task_read_header(&fixture.host, &first.id).await;
    let cancellation = header.cancellation.expect("成员要读回取消结算");
    assert_eq!(cancellation.state, "unconfirmed");
    assert!(
        !cancellation.message.contains("已确认取消"),
        "{}",
        cancellation.message
    );
    let root_header = task_read_header(&fixture.host, &root.id).await;
    assert_eq!(
        root_header.cancellation.expect("根要读回范围汇总").state,
        "unconfirmed",
        "范围汇总不能替成员签已取消"
    );
}

/// 日志不可用 + 重放同一取消效果：未确认不能因为 Attempt 已结束被补签，
/// 也不能因为读不到原会话就被当成已取消。
#[tokio::test]
async fn cancel_unconfirmed_is_not_backfilled_by_attempt_end_or_missing_log() {
    let fixture = Fixture::new_with_actions().await;
    let (store, root, first, second) = reported_graph_without_host(&fixture).await;
    let conversation = store
        .task(&first.id)
        .unwrap()
        .unwrap()
        .latest_attempt()
        .and_then(|attempt| attempt.conversation.clone())
        .expect("原 Attempt 有会话");
    let log = fixture
        .data()
        .join("sessions")
        .join(format!("{}.jsonl", conversation.as_str()));
    assert!(log.exists(), "先确认原会话日志在：{}", log.display());
    std::fs::remove_file(&log).expect("删掉原会话日志，做不可用接缝");

    cancel_graph_scope(&fixture, &store, &root, &[&first, &second]).await;
    assert_eq!(
        settlement_state(&store, &first.id),
        Some(tasks::CancellationSettlementState::Unconfirmed),
        "日志不可用不能补签已取消"
    );

    // 重放同一份正式取消效果（同任务同载荷），未确认仍不能借 Attempt 已结束升级。
    store
        .enqueue_effect(
            tasks::EffectPayload::Cancel {
                task_id: first.id.clone(),
            },
            1_700_000_000_900,
        )
        .unwrap();
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .wake_for_test();
    wait_until("重放的取消效果跑完", || {
        !store
            .effect_pending(EffectKind::Cancel, first.id.as_str())
            .unwrap()
    })
    .await;
    assert_eq!(
        settlement_state(&store, &first.id),
        Some(tasks::CancellationSettlementState::Unconfirmed),
        "重放也不能把未确认补签为已取消"
    );
}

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
        "可启动未启动的成员取消后不开 Attempt"
    );
}

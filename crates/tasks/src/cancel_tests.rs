//! T077.3：取消单项事实、阶段、事务效果和写入口守卫。

use std::path::PathBuf;

use super::*;

const T0: i64 = 1_700_000_000_000;

fn open() -> (tempfile::TempDir, Store) {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    (directory, store)
}

fn draft() -> NewTask {
    NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: "查一下取消".to_owned(),
        requirement: "读文档".to_owned(),
        dod: "给出例子".to_owned(),
        cwd: PathBuf::from("/tmp/cancel-cwd"),
        conversation: ConversationId::new("kind-session"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-chat".to_owned(),
            effort_wanted: "default".to_owned(),
        },
        tools: vec!["read".to_owned()],
        flow: None,
    }
}

fn task(store: &Store) -> Task {
    let task = store.create_task(draft(), T0).unwrap();
    // 清掉建任务排的 launch，后面好断言取消效果。
    let _ = store.claim_effect(EffectKind::Launch, T0).unwrap();
    task
}

#[test]
fn cancel_is_the_first_stage_fact_and_enqueues_cancel_effect_in_one_transaction() {
    let (_directory, store) = open();
    let task = task(&store);
    let cancelled = store
        .cancel(&task.id, CancellationSource::User, None, T0 + 10)
        .unwrap();
    assert_eq!(cancelled.at, T0 + 10);
    let stored = store.task(&task.id).unwrap().unwrap();
    assert_eq!(stored.cancelled, Some(cancelled));
    assert_eq!(store.stage(&task.id).unwrap(), Stage::Closed);
    assert_eq!(store.closed_at(&task.id).unwrap(), Some(T0 + 10));
    let claim = store.claim_effect(EffectKind::Cancel, T0 + 10).unwrap();
    assert_eq!(
        claim.map(|claim| claim.payload),
        Some(EffectPayload::Cancel {
            task_id: task.id.clone()
        })
    );
}

#[test]
fn cancelled_task_rejects_every_write_entry_with_the_same_sentence() {
    let (_directory, store) = open();
    let task = task(&store);
    let attempt = store.begin_attempt(&task.id, T0 + 1).unwrap();
    store
        .end_attempt(&task.id, attempt, T0 + 2, AttemptEnd::Interrupted)
        .unwrap();
    store
        .cancel(&task.id, CancellationSource::Kind, None, T0 + 10)
        .unwrap();
    let message = CANCELLED_MESSAGE;
    assert_eq!(
        store
            .begin_attempt(&task.id, T0 + 20)
            .unwrap_err()
            .to_string(),
        message
    );
    assert_eq!(
        store
            .say(&task.id, "再说一句", T0 + 20)
            .unwrap_err()
            .to_string(),
        message
    );
    assert_eq!(
        store
            .update_requirement(&task.id, "新要求", None, T0 + 20)
            .unwrap_err()
            .to_string(),
        message
    );
    assert_eq!(
        store
            .update_write_scope(&task.id, "notes", T0 + 20)
            .unwrap_err()
            .to_string(),
        message
    );
    let report = NewReport {
        state: ReportState::Ready,
        origin: ReportOrigin::Agent,
        summary: "做完了".to_owned(),
        question: None,
        outside: Vec::new(),
    };
    let _ = report;
    assert_eq!(
        store
            .accept(&task.id, &ReportId::from("missing"), T0 + 20)
            .unwrap_err()
            .to_string(),
        message
    );
}

#[test]
fn late_report_is_kept_in_history_but_does_not_change_cancelled_stage() {
    let (_directory, store) = open();
    let task = task(&store);
    let attempt = store.begin_attempt(&task.id, T0 + 1).unwrap();
    store
        .cancel(&task.id, CancellationSource::User, None, T0 + 10)
        .unwrap();
    store
        .record_report(
            &task.id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "取消后迟到报告".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 20,
        )
        .unwrap();
    let stored = store.task(&task.id).unwrap().unwrap();
    assert_eq!(stored.reports.len(), 1);
    assert_eq!(stored.latest_report().unwrap().summary, "取消后迟到报告");
    assert_eq!(store.stage(&task.id).unwrap(), Stage::Closed);
}

#[test]
fn group_accept_refuses_a_cancelled_task_without_accepting_others_silently() {
    let (_directory, store) = open();
    let task = task(&store);
    let attempt = store.begin_attempt(&task.id, T0 + 1).unwrap();
    let report = store
        .record_report(
            &task.id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "先交结果".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 2,
        )
        .unwrap();
    store
        .cancel(&task.id, CancellationSource::User, None, T0 + 10)
        .unwrap();
    let batch = store
        .accept_many(&[(task.id.clone(), report)], T0 + 20)
        .unwrap();
    assert_eq!(batch.outcomes.len(), 1);
    assert_eq!(
        batch.outcomes[0].refused.as_deref(),
        Some(CANCELLED_MESSAGE)
    );
}

fn graph_draft(cwd: &std::path::Path, title: &str) -> NewTask {
    let mut task = draft();
    task.title = title.to_owned();
    task.requirement = format!("{title} 的要求");
    task.dod = format!("{title} 的 DoD");
    task.cwd = cwd.to_path_buf();
    task
}

fn subtask(cwd: &std::path::Path, title: &str, after: Vec<usize>, gate: bool) -> NewSubtask {
    NewSubtask {
        task: graph_draft(cwd, title),
        policy: TaskPolicy {
            write_scope: (!gate).then(|| "out.txt".to_owned()),
            worktree: false,
            bash: false,
        },
        after,
        milestone: gate,
        program_gate: Vec::new(),
    }
}

#[test]
fn cancel_scope_includes_unclosed_descendants_and_keeps_delivered_members() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    let cwd = PathBuf::from("/tmp/root-scope-cwd");
    let graph = NewGraph {
        root: graph_draft(&cwd, "总任务"),
        subtasks: vec![
            subtask(&cwd, "已交付", vec![], false),
            {
                let mut queued = subtask(&cwd, "排队", vec![], false);
                queued.policy.write_scope = None;
                queued
            },
            subtask(&cwd, "等交付", vec![0], false),
        ],
    };
    let root = store.create_graph(graph, T0).unwrap();
    store.confirm_graph(&root.id, T0 + 1).unwrap();
    let children = store.children(&root.id).unwrap();
    let delivered = children
        .iter()
        .find(|task| task.title == "已交付")
        .unwrap()
        .clone();
    let attempt = store.begin_attempt(&delivered.id, T0 + 2).unwrap();
    let report = store
        .record_report(
            &delivered.id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "交好了".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 3,
        )
        .unwrap();
    store.accept(&delivered.id, &report, T0 + 4).unwrap();

    let scope = store
        .cancel_scope_preview(std::slice::from_ref(&root.id))
        .unwrap();
    let titles: Vec<&str> = scope.iter().map(|task| task.title.as_str()).collect();
    assert!(titles.contains(&"总任务"), "目标是范围的第一项：{titles:?}");
    assert!(
        titles.contains(&"排队"),
        "未关闭的后代要一起取消：{titles:?}"
    );
    assert!(
        titles.contains(&"等交付"),
        "已交付结果的下游还没关闭，也在取消范围里：{titles:?}"
    );
    assert!(
        !titles.contains(&"已交付"),
        "已经交付关闭的成员保留，不进取消范围：{titles:?}"
    );
}

#[test]
fn cancel_with_confirmed_scope_records_binding_scope_and_initial_settlement() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    let cwd = PathBuf::from("/tmp/root-settle-cwd");
    let graph = NewGraph {
        root: graph_draft(&cwd, "总任务"),
        subtasks: vec![
            subtask(&cwd, "已交付", vec![], false),
            subtask(&cwd, "在跑", vec![0], false),
            {
                let mut queued = subtask(&cwd, "排队", vec![], false);
                queued.policy.write_scope = None;
                queued
            },
        ],
    };
    let root = store.create_graph(graph, T0).unwrap();
    store.confirm_graph(&root.id, T0 + 1).unwrap();
    let children = store.children(&root.id).unwrap();
    let delivered = children
        .iter()
        .find(|task| task.title == "已交付")
        .unwrap()
        .clone();
    let attempt = store.begin_attempt(&delivered.id, T0 + 2).unwrap();
    let report = store
        .record_report(
            &delivered.id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "交好了".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 3,
        )
        .unwrap();
    store.accept(&delivered.id, &report, T0 + 4).unwrap();
    let running = children
        .iter()
        .find(|task| task.title == "在跑")
        .unwrap()
        .clone();
    let running_attempt = store.begin_attempt(&running.id, T0 + 5).unwrap();
    let unrelated = store.create_task(draft(), T0 + 6).unwrap();

    let preview = store
        .cancel_scope_preview(std::slice::from_ref(&root.id))
        .unwrap();
    let preview_ids: Vec<String> = preview
        .iter()
        .map(|task| task.id.as_str().to_owned())
        .collect();
    assert!(
        !preview_ids.contains(&unrelated.id.as_str().to_owned()),
        "无关任务不进取消范围：{preview_ids:?}"
    );
    let targets = vec![root.id.clone()];
    let confirmed: Vec<TaskId> = preview.iter().map(|task| task.id.clone()).collect();
    let cancelled = store
        .cancel_with_scope(
            &targets,
            &confirmed,
            CancellationSource::Kind,
            None,
            T0 + 10,
        )
        .unwrap();
    let cancelled_ids: Vec<&str> = cancelled.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(cancelled_ids, preview_ids, "执行范围和确认范围同源");

    let stored_root = store.task(&root.id).unwrap().unwrap();
    let root_cancelled = stored_root.cancelled.unwrap();
    assert_eq!(
        root_cancelled.scope.as_ref().map(|scope| {
            scope
                .iter()
                .map(|id| id.as_str().to_owned())
                .collect::<Vec<_>>()
        }),
        Some(preview_ids),
        "总任务记下这次确认的范围身份集合"
    );
    let stored_running = store.task(&running.id).unwrap().unwrap();
    let running_cancelled = stored_running.cancelled.unwrap();
    assert_eq!(
        running_cancelled
            .settlement
            .as_ref()
            .map(|settlement| settlement.state),
        Some(CancellationSettlementState::Settling),
        "在跑的成员先记收束中"
    );
    assert_eq!(
        running_cancelled
            .settlement
            .as_ref()
            .and_then(|settlement| settlement.attempt_id),
        Some(running_attempt),
        "收束绑定取消时还在跑的原 Attempt"
    );
    let queued = children
        .iter()
        .find(|task| task.title == "排队")
        .unwrap()
        .clone();
    let stored_queued = store.task(&queued.id).unwrap().unwrap();
    assert_eq!(
        stored_queued
            .cancelled
            .unwrap()
            .settlement
            .map(|settlement| settlement.state),
        Some(CancellationSettlementState::Cancelled),
        "没启动的成员没有要停的执行，直接算已取消"
    );
    assert_eq!(
        store.task(&delivered.id).unwrap().unwrap().cancelled,
        None,
        "已交付成员保留"
    );
    let stored_unrelated = store.task(&unrelated.id).unwrap().unwrap();
    assert_eq!(stored_unrelated.cancelled, None, "无关任务不跟着这一轮取消");
    assert!(
        store
            .effect_pending(EffectKind::Launch, unrelated.id.as_str())
            .unwrap(),
        "无关任务的启动效果保留"
    );
}

#[test]
fn cancel_of_a_reported_attempt_still_starts_settling() {
    let (_directory, store) = open();
    let task = task(&store);
    let attempt = store.begin_attempt(&task.id, T0 + 1).unwrap();
    store
        .end_attempt(&task.id, attempt, T0 + 2, AttemptEnd::Reported)
        .unwrap();
    let cancelled = store
        .cancel(&task.id, CancellationSource::User, None, T0 + 10)
        .unwrap();
    let settlement = cancelled.settlement.expect("新取消记录要有结算");
    assert_eq!(
        settlement.state,
        CancellationSettlementState::Settling,
        "报告后仍可能有保留的后台命令；store 不能先按 Attempt 已结束签已取消"
    );
    assert_eq!(
        settlement.attempt_id,
        Some(attempt),
        "收束绑定这次原 Attempt"
    );
}

#[test]
fn cancellation_settlement_only_accepts_the_bound_attempt_and_keeps_cancelled_terminal() {
    let (_directory, store) = open();
    let task = task(&store);
    let attempt = store.begin_attempt(&task.id, T0 + 1).unwrap();
    let cancelled = store
        .cancel(&task.id, CancellationSource::User, None, T0 + 10)
        .unwrap();
    assert_eq!(
        cancelled
            .settlement
            .as_ref()
            .and_then(|settlement| settlement.attempt_id),
        Some(attempt)
    );

    // 后来别的 Attempt 不能借这次取消签收。
    let later = AttemptId(attempt.0 + 1);
    assert!(
        !store
            .settle_cancellation(
                &task.id,
                cancelled.at,
                later,
                CancellationSettlementState::Cancelled,
                Some("别的 Attempt".to_owned()),
                T0 + 11,
            )
            .unwrap(),
        "不认别的 Attempt 覆写这次取消"
    );
    let stored = store.task(&task.id).unwrap().unwrap();
    assert_eq!(
        stored
            .cancelled
            .unwrap()
            .settlement
            .map(|settlement| settlement.state),
        Some(CancellationSettlementState::Settling),
        "拒绝后仍是收束中"
    );

    // 原 Attempt 确认停下才升级为已取消；已取消是终态，后来的未确认/收束中都不能覆写。
    assert!(
        store
            .settle_cancellation(
                &task.id,
                cancelled.at,
                attempt,
                CancellationSettlementState::Cancelled,
                None,
                T0 + 12,
            )
            .unwrap()
    );
    for state in [
        CancellationSettlementState::Unconfirmed,
        CancellationSettlementState::Settling,
    ] {
        assert!(
            !store
                .settle_cancellation(
                    &task.id,
                    cancelled.at,
                    attempt,
                    state,
                    Some("迟到的结算".to_owned()),
                    T0 + 13,
                )
                .unwrap(),
            "已取消不能再被 {state:?} 覆写"
        );
    }
    let stored = store.task(&task.id).unwrap().unwrap();
    assert_eq!(
        stored
            .cancelled
            .unwrap()
            .settlement
            .map(|settlement| settlement.state),
        Some(CancellationSettlementState::Cancelled)
    );
}

#[test]
fn cancel_with_confirmed_scope_refuses_a_changed_scope_without_writing() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    let cwd = PathBuf::from("/tmp/root-recheck-cwd");
    let graph = NewGraph {
        root: graph_draft(&cwd, "总任务"),
        subtasks: vec![
            subtask(&cwd, "甲", vec![], false),
            subtask(&cwd, "乙", vec![0], false),
        ],
    };
    let root = store.create_graph(graph, T0).unwrap();
    store.confirm_graph(&root.id, T0 + 1).unwrap();
    let children = store.children(&root.id).unwrap();
    let first = children
        .iter()
        .find(|task| task.title == "甲")
        .unwrap()
        .clone();
    let preview = store
        .cancel_scope_preview(std::slice::from_ref(&root.id))
        .unwrap();
    let confirmed: Vec<TaskId> = preview.iter().map(|task| task.id.clone()).collect();

    // 确认之后甲交付关闭：实际范围变了，不能再按旧身份执行。
    let attempt = store.begin_attempt(&first.id, T0 + 2).unwrap();
    let report = store
        .record_report(
            &first.id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "交好了".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 3,
        )
        .unwrap();
    store.accept(&first.id, &report, T0 + 4).unwrap();

    let error = store
        .cancel_with_scope(
            std::slice::from_ref(&root.id),
            &confirmed,
            CancellationSource::Kind,
            None,
            T0 + 10,
        )
        .unwrap_err();
    assert!(
        matches!(error, TaskError::CancelScopeChanged),
        "范围变了要拒绝：{error}"
    );
    for task in [root.clone(), first.clone()] {
        assert_eq!(
            store.task(&task.id).unwrap().unwrap().cancelled,
            None,
            "拒绝时一条都不写：{}",
            task.title
        );
        assert!(
            !store
                .effect_pending(EffectKind::Cancel, task.id.as_str())
                .unwrap(),
            "拒绝时不排取消效果：{}",
            task.title
        );
    }
}

#[test]
fn cancelled_ancestor_closes_admission_for_preserved_delivered_member() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    let cwd = PathBuf::from("/tmp/ancestor-cancel-cwd");
    let graph = NewGraph {
        root: graph_draft(&cwd, "总任务"),
        subtasks: vec![
            subtask(&cwd, "已交付", vec![], false),
            subtask(&cwd, "在跑", vec![0], false),
        ],
    };
    let root = store.create_graph(graph, T0).unwrap();
    store.confirm_graph(&root.id, T0 + 1).unwrap();
    let children = store.children(&root.id).unwrap();
    let delivered = children
        .iter()
        .find(|task| task.title == "已交付")
        .unwrap()
        .clone();
    let attempt = store.begin_attempt(&delivered.id, T0 + 2).unwrap();
    let report = store
        .record_report(
            &delivered.id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "交好了".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 3,
        )
        .unwrap();
    store.accept(&delivered.id, &report, T0 + 4).unwrap();
    store
        .end_attempt(&delivered.id, attempt, T0 + 5, AttemptEnd::Reported)
        .unwrap();
    let preview = store
        .cancel_scope_preview(std::slice::from_ref(&root.id))
        .unwrap();
    let confirmed: Vec<TaskId> = preview.iter().map(|task| task.id.clone()).collect();
    store
        .cancel_with_scope(
            std::slice::from_ref(&root.id),
            &confirmed,
            CancellationSource::User,
            None,
            T0 + 10,
        )
        .unwrap();

    let message = CANCELLED_MESSAGE;
    assert_eq!(
        store
            .begin_attempt(&delivered.id, T0 + 20)
            .unwrap_err()
            .to_string(),
        message,
        "已取消祖先下不再开新 Attempt，即使这个成员自己保留着"
    );
    assert_eq!(
        store
            .say_input(
                &delivered.id,
                NewInput {
                    text: "接着做".to_owned(),
                    ..NewInput::default()
                },
                T0 + 21,
            )
            .unwrap_err()
            .to_string(),
        message
    );
    assert_eq!(
        store
            .accept(&delivered.id, &report, T0 + 22)
            .unwrap_err()
            .to_string(),
        message
    );
}

#[test]
fn cancelled_upstream_keeps_late_ready_as_history_without_releasing_downstream() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    let cwd = PathBuf::from("/tmp/late-cancel-cwd");
    let graph = NewGraph {
        root: graph_draft(&cwd, "总任务"),
        subtasks: vec![
            subtask(&cwd, "上游", vec![], false),
            subtask(&cwd, "下游", vec![0], false),
        ],
    };
    let root = store.create_graph(graph, T0).unwrap();
    store.confirm_graph(&root.id, T0 + 1).unwrap();
    let children = store.children(&root.id).unwrap();
    let upstream = children
        .iter()
        .find(|task| task.title == "上游")
        .unwrap()
        .clone();
    let downstream = children
        .iter()
        .find(|task| task.title == "下游")
        .unwrap()
        .clone();
    let attempt = store.begin_attempt(&upstream.id, T0 + 2).unwrap();
    store
        .cancel(&upstream.id, CancellationSource::User, None, T0 + 3)
        .unwrap();

    store
        .record_report(
            &upstream.id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "取消后才交的 ready".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 4,
        )
        .unwrap();
    let stored = store.task(&upstream.id).unwrap().unwrap();
    assert_eq!(
        stored.latest_report().map(|report| report.summary.as_str()),
        Some("取消后才交的 ready"),
        "迟到报告留在原历史里"
    );
    assert_eq!(store.stage(&upstream.id).unwrap(), Stage::Closed);
    assert!(
        !store
            .effect_pending(EffectKind::Launch, downstream.id.as_str())
            .unwrap(),
        "取消后的 ready 不算新交出，不放下游"
    );
    assert_eq!(
        store.task(&downstream.id).unwrap().unwrap().cancelled,
        None,
        "单个成员取消不往上/横扫：只动它自己"
    );
}

#[test]
fn cascade_cancels_downstream_recursively_and_their_gates_but_not_the_root_fact() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    let cwd = PathBuf::from("/tmp/cascade-cwd");
    let graph = NewGraph {
        root: graph_draft(&cwd, "总任务"),
        subtasks: vec![
            subtask(&cwd, "甲", vec![], false),
            subtask(&cwd, "乙", vec![0], false),
            subtask(&cwd, "丙", vec![1], false),
            subtask(&cwd, "甲的门", vec![0], true),
        ],
    };
    let root = store.create_graph(graph, T0).unwrap();
    let children = store.children(&root.id).unwrap();
    let by_title = |title: &str| {
        children
            .iter()
            .find(|task| task.title == title)
            .unwrap()
            .clone()
    };
    let first = by_title("甲");
    let second = by_title("乙");
    let third = by_title("丙");
    let gate = by_title("甲的门");
    // 下游乙正在跑：取消要交给效果泵去立即停。
    let attempt = store.begin_attempt(&second.id, T0 + 1).unwrap();

    let cancelled = store
        .cancel_with_downstream(&first.id, CancellationSource::User, None, T0 + 10)
        .unwrap();
    assert_eq!(cancelled.len(), 4, "目标+乙+丙+门");
    let cancelled_ids: Vec<&str> = cancelled.iter().map(|(id, _)| id.as_str()).collect();
    for expected in [&first.id, &second.id, &third.id, &gate.id] {
        assert!(cancelled_ids.contains(&expected.as_str()));
    }
    for task in [&first, &second, &third, &gate] {
        let stored = store.task(&task.id).unwrap().unwrap();
        assert!(stored.cancelled.is_some(), "{} 应被连带取消", task.title);
        assert_eq!(store.stage(&task.id).unwrap(), Stage::Closed);
    }
    assert_eq!(
        store
            .task(&second.id)
            .unwrap()
            .unwrap()
            .cancelled
            .unwrap()
            .from,
        Some(first.id.clone())
    );
    assert_eq!(
        store
            .task(&gate.id)
            .unwrap()
            .unwrap()
            .cancelled
            .unwrap()
            .from,
        Some(first.id.clone())
    );
    assert_eq!(store.task(&root.id).unwrap().unwrap().cancelled, None);
    assert_eq!(
        store
            .task(&second.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .unwrap()
            .id,
        attempt,
        "在跑下游的 Attempt 行还在，停止由效果泵做"
    );
    for task in [&first, &second, &third, &gate] {
        assert!(
            store
                .effect_pending(EffectKind::Cancel, task.id.as_str())
                .unwrap(),
            "{} 要排 cancel 效果",
            task.title
        );
    }
    let claimed = store.claim_effect(EffectKind::Cancel, T0 + 20).unwrap();
    assert!(matches!(
        claimed.map(|claim| claim.payload),
        Some(EffectPayload::Cancel { .. })
    ));
}

#[test]
fn cancelled_program_gate_rejects_command_updates_and_keeps_the_version() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    let cwd = PathBuf::from("/tmp/gate-cancel-cwd");
    let mut gate = subtask(&cwd, "程序门", vec![0], true);
    gate.program_gate = vec![GateCommand {
        command: "true".to_owned(),
        timeout_ms: None,
    }];
    let graph = NewGraph {
        root: graph_draft(&cwd, "总任务"),
        subtasks: vec![subtask(&cwd, "被把关", vec![], false), gate],
    };
    let root = store.create_graph(graph, T0).unwrap();
    let gate = store.children(&root.id).unwrap()[1].clone();
    assert!(gate.is_program_gate());
    let before = gate.clone();
    store
        .cancel(&gate.id, CancellationSource::User, None, T0 + 10)
        .unwrap();
    let error = store
        .update_gate_commands(
            &gate.id,
            vec![GateCommand {
                command: "false".to_owned(),
                timeout_ms: None,
            }],
            T0 + 20,
        )
        .unwrap_err();
    assert_eq!(error.to_string(), CANCELLED_MESSAGE);
    let after = store.task(&gate.id).unwrap().unwrap();
    assert_eq!(after.commands_version(), before.commands_version());
    assert_eq!(after.gate_commands(), before.gate_commands());
    assert_eq!(after.reports.len(), before.reports.len());
    assert_eq!(after.verdicts.len(), before.verdicts.len());
}

#[test]
fn closed_task_cannot_be_cancelled_and_writes_nothing() {
    let (_directory, store) = open();
    let task = task(&store);
    let attempt = store.begin_attempt(&task.id, T0 + 1).unwrap();
    let report = store
        .record_report(
            &task.id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "已完成".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 2,
        )
        .unwrap();
    store.accept(&task.id, &report, T0 + 3).unwrap();
    assert_eq!(store.stage(&task.id).unwrap(), Stage::Closed);
    let before = store.closed_at(&task.id).unwrap();
    let error = store
        .cancel(&task.id, CancellationSource::User, None, T0 + 10)
        .unwrap_err();
    assert!(matches!(error, TaskError::AlreadyClosed));
    let after = store.task(&task.id).unwrap().unwrap();
    assert_eq!(after.cancelled, None);
    assert_eq!(store.closed_at(&task.id).unwrap(), before);
    assert!(
        !store
            .effect_pending(EffectKind::Cancel, task.id.as_str())
            .unwrap(),
        "拒绝时不能排停效果"
    );
}

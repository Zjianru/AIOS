//! 检查事实/版本链/校验。

use std::path::PathBuf;

use crate::{
    ConversationId, GateCheckItem, GateCheckKind, Handoff, ModelChoice, NewGraph, NewSubtask,
    NewTask, ReportId, Store, TaskError, TaskPolicy,
};

const T0: i64 = 1_700_000_000_000;

fn draft(title: &str) -> NewTask {
    NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: title.to_owned(),
        requirement: "把事做完".to_owned(),
        dod: "有结果".to_owned(),
        cwd: PathBuf::from("/tmp/kind-cwd"),
        conversation: ConversationId::new("kind-session-1"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-chat".to_owned(),
            effort_wanted: "default".to_owned(),
        },
        tools: vec!["read".to_owned()],
        flow: None,
    }
}

fn sub(title: &str, after: Vec<usize>, milestone: bool) -> NewSubtask {
    NewSubtask {
        task: draft(title),
        policy: TaskPolicy {
            write_scope: None,
            worktree: false,
            bash: false,
        },
        after,
        milestone,
        program_gate: Vec::new(),
    }
}

fn open_store() -> (tempfile::TempDir, Store) {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    (directory, store)
}

/// 建一张带里程碑的图：第 0 项是被把关任务，第 1 项是里程碑。
fn store_with_gate() -> (tempfile::TempDir, Store, crate::TaskId) {
    let (directory, store) = open_store();
    let graph = store
        .create_graph(
            NewGraph {
                root: draft("总任务"),
                subtasks: vec![sub("干活", Vec::new(), false), sub("核一下", vec![0], true)],
            },
            T0,
        )
        .unwrap();
    let gate = store
        .children(&graph.id)
        .unwrap()
        .into_iter()
        .find(|task| task.is_gate())
        .expect("有里程碑子任务");
    (directory, store, gate.id)
}

fn items(texts: &[(&str, Option<&str>)]) -> Vec<GateCheckItem> {
    texts
        .iter()
        .map(|(text, command)| GateCheckItem {
            kind: if command.is_some() {
                GateCheckKind::Executable
            } else {
                GateCheckKind::Criteria
            },
            text: (*text).to_owned(),
            command: command.map(str::to_owned),
        })
        .collect()
}

#[test]
fn validation_checks_kind_text_command_and_limits() {
    assert!(matches!(
        crate::validate_gate_check_items(&[]),
        Err(TaskError::EmptyGateCheck)
    ));
    assert!(matches!(
        crate::validate_gate_check_items(&items(&[(" ", None)])),
        Err(TaskError::EmptyGateCheck)
    ));
    let executable_without_command = vec![GateCheckItem {
        kind: GateCheckKind::Executable,
        text: "跑测试".to_owned(),
        command: None,
    }];
    assert!(matches!(
        crate::validate_gate_check_items(&executable_without_command),
        Err(TaskError::ExecutableGateCheckNeedsCommand(_))
    ));
    let criteria_with_command = vec![GateCheckItem {
        kind: GateCheckKind::Criteria,
        text: "看交付".to_owned(),
        command: Some("echo hi".to_owned()),
    }];
    assert!(matches!(
        crate::validate_gate_check_items(&criteria_with_command),
        Err(TaskError::CriteriaGateCheckHasCommand(_))
    ));
    // 合法：一条可执行 + 一条判据。
    crate::validate_gate_check_items(&items(&[
        ("跑测试", Some("cargo test")),
        ("交付里有 README", None),
    ]))
    .unwrap();
}

#[test]
fn first_version_binds_requirement_and_rewrite_keeps_old_versions() {
    let (_directory, store, gate_id) = store_with_gate();
    let v1 = items(&[("跑测试", Some("cargo test")), ("交付里有 README", None)]);
    let gate = store
        .write_gate_checks(&gate_id, 1, v1.clone(), "", T0 + 10)
        .unwrap();
    let checks = gate.gate_checks().expect("有检查");
    assert_eq!(checks.version, 1);
    assert_eq!(checks.requirement_version, 1);
    assert_eq!(checks.frozen_at, T0 + 10);
    assert_eq!(checks.versions.len(), 1);
    assert_eq!(checks.current().items, v1);
    assert!(checks.current().reason.is_empty());

    // 改一版：必须写理由；版本加一，旧版留着。
    assert!(matches!(
        store.write_gate_checks(&gate_id, 1, items(&[("换一条", None)]), "  ", T0 + 20),
        Err(TaskError::EmptyGateCheckReason)
    ));
    let v2 = items(&[("换一条", None), ("交付里有 README", None)]);
    let gate = store
        .write_gate_checks(&gate_id, 1, v2.clone(), "第一版太宽", T0 + 20)
        .unwrap();
    let checks = gate.gate_checks().expect("有检查");
    assert_eq!(checks.version, 2);
    assert_eq!(checks.versions.len(), 2);
    assert_eq!(checks.versions[0].items, v1, "旧版留着");
    assert_eq!(checks.versions[1].items, v2);
    assert_eq!(checks.versions[1].reason, "第一版太宽");
    assert_eq!(checks.current().version, 2);
}

#[test]
fn checks_bind_the_guarded_requirement_version_and_freeze_before_verification() {
    let (_directory, store, gate_id) = store_with_gate();
    // 写错要求版本要拒绝：被把关任务当前是第 1 版。
    assert!(matches!(
        store.write_gate_checks(
            &gate_id,
            2,
            items(&[("跑测试", Some("cargo test"))]),
            "",
            T0 + 10
        ),
        Err(TaskError::GateChecksRequirementStale {
            wrote: 2,
            current: 1
        })
    ));
    store
        .write_gate_checks(
            &gate_id,
            1,
            items(&[("跑测试", Some("cargo test"))]),
            "",
            T0 + 10,
        )
        .unwrap();
    // 核验 Attempt（带候选 handoff）开始后，检查不许再改。
    store
        .begin_attempt_with(
            &gate_id,
            T0 + 20,
            crate::AttemptTrigger::GateRecheck {
                candidate: crate::GateCandidate {
                    report_id: ReportId::from("report-1"),
                    requirement_version: 1,
                },
            },
            vec![Handoff {
                report_id: ReportId::from("report-1"),
                requirement_version: 1,
                summary: "候选".to_owned(),
            }],
        )
        .unwrap();
    assert!(matches!(
        store.write_gate_checks(&gate_id, 1, items(&[("换一条", None)]), "想改", T0 + 30),
        Err(TaskError::GateChecksInVerification)
    ));
}

#[test]
fn kind_rewrite_keeps_old_versions_and_refuses_while_verifying() {
    let (_directory, store, gate_id) = store_with_gate();
    // 还没有第一版：Kind 不能直接改版。
    assert!(matches!(
        store.rewrite_gate_checks(
            &gate_id,
            1,
            items(&[("跑测试", Some("cargo test"))]),
            "用户说要改",
            T0 + 10
        ),
        Err(TaskError::GateChecksMissing)
    ));
    store
        .write_gate_checks(
            &gate_id,
            1,
            items(&[("跑测试", Some("cargo test"))]),
            "",
            T0 + 10,
        )
        .unwrap();
    // 改版必须写理由。
    assert!(matches!(
        store.rewrite_gate_checks(&gate_id, 1, items(&[("换一条", None)]), " ", T0 + 20),
        Err(TaskError::EmptyGateCheckReason)
    ));
    let v2 = items(&[("跑测试", Some("cargo test")), ("交付里有 README", None)]);
    let gate = store
        .rewrite_gate_checks(&gate_id, 1, v2.clone(), "用户说漏了 README", T0 + 20)
        .unwrap();
    let checks = gate.gate_checks().expect("有检查");
    assert_eq!(checks.version, 2);
    assert_eq!(checks.versions.len(), 2);
    assert_eq!(
        checks.versions[0].items,
        items(&[("跑测试", Some("cargo test"))])
    );
    assert_eq!(checks.versions[1].items, v2);
    assert_eq!(checks.versions[1].reason, "用户说漏了 README");

    // 核验 Attempt（带候选）在跑时，Kind 改版也拒。
    store
        .begin_attempt_with(
            &gate_id,
            T0 + 30,
            crate::AttemptTrigger::GateRecheck {
                candidate: crate::GateCandidate {
                    report_id: ReportId::from("report-2"),
                    requirement_version: 1,
                },
            },
            vec![Handoff {
                report_id: ReportId::from("report-2"),
                requirement_version: 1,
                summary: "候选".to_owned(),
            }],
        )
        .unwrap();
    assert!(matches!(
        store.rewrite_gate_checks(&gate_id, 1, items(&[("换一条", None)]), "再改", T0 + 40),
        Err(TaskError::GateWhileRunning)
    ));
}

#[test]
fn suggested_gates_can_be_dropped_before_confirm() {
    let (_directory, store, _gate_id) = store_with_gate();
    let root = store
        .task_ids()
        .unwrap()
        .into_iter()
        .filter_map(|id| store.task(&id).ok().flatten())
        .find(|task| task.is_graph_root())
        .expect("总任务");
    assert_eq!(store.drop_graph_gates(&root.id).unwrap(), 1);
    assert_eq!(store.children(&root.id).unwrap().len(), 1, "门整项删掉");
    assert_eq!(store.drop_graph_gates(&root.id).unwrap(), 0, "再删是空操作");
    store.confirm_graph(&root.id, T0 + 100).unwrap();
    assert!(matches!(
        store.drop_graph_gates(&root.id),
        Err(TaskError::GraphAlreadyConfirmed)
    ));
}

#[test]
fn confirm_without_gates_drops_gates_and_confirms_in_one_transaction() {
    let (_directory, store, _gate_id) = store_with_gate();
    let root = store
        .task_ids()
        .unwrap()
        .into_iter()
        .filter_map(|id| store.task(&id).ok().flatten())
        .find(|task| task.is_graph_root())
        .expect("总任务");
    let (dropped, launched) = store
        .confirm_graph_without_gates(&root.id, T0 + 100)
        .unwrap();
    assert_eq!(dropped, 1);
    assert_eq!(launched, 1, "门删掉后只放没有 needs 的干活子任务");
    assert_eq!(store.children(&root.id).unwrap().len(), 1, "门整项删掉");
    assert!(matches!(
        store.drop_graph_gates(&root.id),
        Err(TaskError::GraphAlreadyConfirmed)
    ));
    assert!(matches!(
        store.confirm_graph(&root.id, T0 + 101),
        Err(TaskError::GraphAlreadyConfirmed)
    ));
}

#[test]
fn confirm_without_gates_keeps_gates_when_confirm_is_refused() {
    let (_directory, store, _gate_id) = store_with_gate();
    let root = store
        .task_ids()
        .unwrap()
        .into_iter()
        .filter_map(|id| store.task(&id).ok().flatten())
        .find(|task| task.is_graph_root())
        .expect("总任务");
    store.confirm_graph(&root.id, T0 + 10).unwrap();
    assert_eq!(store.children(&root.id).unwrap().len(), 2);
    assert!(matches!(
        store.confirm_graph_without_gates(&root.id, T0 + 11),
        Err(TaskError::GraphAlreadyConfirmed)
    ));
    assert_eq!(
        store.children(&root.id).unwrap().len(),
        2,
        "确认被拒就不能删门（同一事务不提交）"
    );
}

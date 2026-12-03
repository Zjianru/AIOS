//! 流程库：版本链、过期拒绝、幂等、归档/恢复、草稿标记。

use crate::model::{
    DecidedBy, FlowEdge, FlowGraph, FlowLine, FlowNode, FlowNodeKind, FlowSourceKind, FlowUpdate,
    NewFlow,
};
use crate::store::FlowStore;
use crate::{FLOWS_DB_FILE, FlowError};

fn sample_graph(name: &str) -> FlowGraph {
    let mut start = FlowNode {
        id: "start".to_owned(),
        kind: FlowNodeKind::Start,
        name: "起点".to_owned(),
        lines: vec!["s1".to_owned()],
        position: None,
        who: Vec::new(),
        skills: Vec::new(),
        recv: String::new(),
        give: String::new(),
        dod: Vec::new(),
        fan: String::new(),
        limit: None,
        rhythm: String::new(),
        note: String::new(),
        user: false,
        ext: false,
        loop_: None,
        members: Vec::new(),
        rule: String::new(),
        fail: String::new(),
        join: None,
        start: Some(crate::model::FlowStartMode::Manual),
        ins: Vec::new(),
        outs: Vec::new(),
        outcomes: Vec::new(),
        ask: None,
        over: None,
        on_fail: None,
        goal: name.to_owned(),
        goal_by: None,
        schedule: None,
        vars: Vec::new(),
        result: Vec::new(),
        auto: None,
    };
    start.goal_by = Some("kind".to_owned());
    let mut step = FlowNode {
        id: "a".to_owned(),
        kind: FlowNodeKind::Station,
        name: "一站".to_owned(),
        lines: vec!["s1".to_owned()],
        position: None,
        who: vec!["Kind".to_owned()],
        skills: Vec::new(),
        recv: String::new(),
        give: "结果".to_owned(),
        dod: Vec::new(),
        fan: String::new(),
        limit: None,
        rhythm: String::new(),
        note: String::new(),
        user: false,
        ext: false,
        loop_: None,
        members: Vec::new(),
        rule: String::new(),
        fail: String::new(),
        join: None,
        start: None,
        ins: Vec::new(),
        outs: Vec::new(),
        outcomes: Vec::new(),
        ask: None,
        over: None,
        on_fail: None,
        goal: String::new(),
        goal_by: None,
        schedule: None,
        vars: Vec::new(),
        result: Vec::new(),
        auto: None,
    };
    step.lines = vec!["s1".to_owned()];
    let end = FlowNode {
        id: "end".to_owned(),
        kind: FlowNodeKind::End,
        name: "终点".to_owned(),
        lines: vec!["s1".to_owned()],
        position: None,
        who: Vec::new(),
        skills: Vec::new(),
        recv: String::new(),
        give: String::new(),
        dod: Vec::new(),
        fan: String::new(),
        limit: None,
        rhythm: String::new(),
        note: String::new(),
        user: false,
        ext: false,
        loop_: None,
        members: Vec::new(),
        rule: String::new(),
        fail: String::new(),
        join: None,
        start: None,
        ins: Vec::new(),
        outs: Vec::new(),
        outcomes: Vec::new(),
        ask: None,
        over: None,
        on_fail: None,
        goal: String::new(),
        goal_by: None,
        schedule: None,
        vars: Vec::new(),
        result: Vec::new(),
        auto: None,
    };
    FlowGraph {
        lines: vec![FlowLine {
            id: "s1".to_owned(),
            index: 1,
            name: name.to_owned(),
            what: String::new(),
            color: "#1AA3BA".to_owned(),
        }],
        nodes: vec![start, step, end],
        edges: vec![
            FlowEdge {
                id: "e1".to_owned(),
                source: "start".to_owned(),
                target: "a".to_owned(),
                line_id: "s1".to_owned(),
                line_ids: None,
                outcome: None,
            },
            FlowEdge {
                id: "e2".to_owned(),
                source: "a".to_owned(),
                target: "end".to_owned(),
                line_id: "s1".to_owned(),
                line_ids: None,
                outcome: None,
            },
        ],
    }
}

fn store() -> (tempfile::TempDir, FlowStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = FlowStore::open(dir.path().join(FLOWS_DB_FILE)).unwrap();
    (dir, store)
}

fn create(store: &FlowStore, request: &str, name: &str) -> crate::WriteReceipt {
    store
        .create(
            request,
            NewFlow {
                name: name.to_owned(),
                source_kind: FlowSourceKind::User,
                source: "你建的".to_owned(),
                graph: sample_graph(name),
            },
            1_000,
        )
        .unwrap()
}

#[test]
fn create_writes_first_version_as_draft() {
    let (_dir, store) = store();
    let receipt = create(&store, "req-1", "定价流程");
    assert_eq!(receipt.version, 1);
    let flow = store.get(&receipt.flow_id).unwrap().unwrap();
    assert!(flow.draft);
    assert!(!flow.archived);
    assert_eq!(flow.name, "定价流程");
    assert_eq!(flow.source_kind, FlowSourceKind::User);
    let versions = store.versions(&receipt.flow_id).unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].note, "新建");
    assert_eq!(versions[0].graph, sample_graph("定价流程"));
}

#[test]
fn save_writes_next_version_and_clears_draft() {
    let (_dir, store) = store();
    let receipt = create(&store, "req-1", "定价流程");
    let saved = store
        .save(
            "req-2",
            &receipt.flow_id,
            1,
            FlowUpdate {
                name: Some("定价流程 v2".to_owned()),
                graph: sample_graph("定价流程"),
                note: "加了一步".to_owned(),
                decided_by: DecidedBy::User,
            },
            2_000,
        )
        .unwrap();
    assert_eq!(saved.version, 2);
    let flow = store.get(&receipt.flow_id).unwrap().unwrap();
    assert!(!flow.draft);
    assert_eq!(flow.name, "定价流程 v2");
    assert_eq!(flow.current_version, 2);
    assert_eq!(store.versions(&receipt.flow_id).unwrap().len(), 2);
    assert_eq!(
        store
            .current_version(&receipt.flow_id)
            .unwrap()
            .unwrap()
            .version,
        2
    );
}

#[test]
fn stale_save_is_rejected_and_current_version_stays() {
    let (_dir, store) = store();
    let receipt = create(&store, "req-1", "定价流程");
    store
        .save(
            "req-2",
            &receipt.flow_id,
            1,
            FlowUpdate {
                name: None,
                graph: sample_graph("定价流程"),
                note: "第二版".to_owned(),
                decided_by: DecidedBy::User,
            },
            2_000,
        )
        .unwrap();
    let error = store
        .save(
            "req-3",
            &receipt.flow_id,
            1,
            FlowUpdate {
                name: None,
                graph: sample_graph("定价流程"),
                note: "过期的写入".to_owned(),
                decided_by: DecidedBy::User,
            },
            3_000,
        )
        .unwrap_err();
    assert!(matches!(
        error,
        FlowError::StaleVersion {
            expected: 1,
            current: 2
        }
    ));
    assert_eq!(
        store
            .current_version(&receipt.flow_id)
            .unwrap()
            .unwrap()
            .version,
        2
    );
}

#[test]
fn same_request_is_idempotent_and_different_payload_conflicts() {
    let (_dir, store) = store();
    let first = create(&store, "req-1", "定价流程");
    let second = create(&store, "req-1", "定价流程");
    assert_eq!(first, second);
    let error = store
        .create(
            "req-1",
            NewFlow {
                name: "另一个名字".to_owned(),
                source_kind: FlowSourceKind::User,
                source: "你建的".to_owned(),
                graph: sample_graph("另一个名字"),
            },
            1_000,
        )
        .unwrap_err();
    assert!(matches!(error, FlowError::RequestConflict(_)));
    assert_eq!(store.list().unwrap().len(), 1);
}

#[test]
fn archive_and_restore_toggle_header_without_new_version() {
    let (_dir, store) = store();
    let receipt = create(&store, "req-1", "定价流程");
    store
        .set_archived("req-2", &receipt.flow_id, true, 2_000)
        .unwrap();
    assert!(store.get(&receipt.flow_id).unwrap().unwrap().archived);
    store
        .set_archived("req-2", &receipt.flow_id, true, 2_000)
        .unwrap();
    assert_eq!(store.versions(&receipt.flow_id).unwrap().len(), 1);
    store
        .set_archived("req-3", &receipt.flow_id, false, 3_000)
        .unwrap();
    assert!(!store.get(&receipt.flow_id).unwrap().unwrap().archived);
}

#[test]
fn archived_flow_refuses_save() {
    let (_dir, store) = store();
    let receipt = create(&store, "req-1", "定价流程");
    store
        .set_archived("req-2", &receipt.flow_id, true, 2_000)
        .unwrap();
    let error = store
        .save(
            "req-3",
            &receipt.flow_id,
            1,
            FlowUpdate {
                name: None,
                graph: sample_graph("定价流程"),
                note: "归档后保存".to_owned(),
                decided_by: DecidedBy::User,
            },
            3_000,
        )
        .unwrap_err();
    assert!(error.to_string().contains("归档"));
}

#[test]
fn save_rejects_unknown_flow_and_empty_note() {
    let (_dir, store) = store();
    let error = store
        .save(
            "req-1",
            "flow-missing",
            1,
            FlowUpdate {
                name: None,
                graph: sample_graph("x"),
                note: "一版".to_owned(),
                decided_by: DecidedBy::User,
            },
            1_000,
        )
        .unwrap_err();
    assert!(matches!(error, FlowError::NotFound(_)));
    let receipt = create(&store, "req-2", "定价流程");
    let error = store
        .save(
            "req-3",
            &receipt.flow_id,
            1,
            FlowUpdate {
                name: None,
                graph: sample_graph("定价流程"),
                note: "  ".to_owned(),
                decided_by: DecidedBy::User,
            },
            2_000,
        )
        .unwrap_err();
    assert!(error.to_string().contains("改了什么"));
}

#[test]
fn version_chain_keeps_each_graph() {
    let (_dir, store) = store();
    let receipt = create(&store, "req-1", "定价流程");
    let mut next = sample_graph("定价流程");
    next.nodes[1].name = "改过的一站".to_owned();
    store
        .save(
            "req-2",
            &receipt.flow_id,
            1,
            FlowUpdate {
                name: None,
                graph: next.clone(),
                note: "改站名".to_owned(),
                decided_by: DecidedBy::KindApproved,
            },
            2_000,
        )
        .unwrap();
    let versions = store.versions(&receipt.flow_id).unwrap();
    assert_eq!(versions[0].graph.nodes[1].name, "一站");
    assert_eq!(versions[1].graph.nodes[1].name, "改过的一站");
    assert_eq!(versions[1].decided_by, DecidedBy::KindApproved);
    assert_eq!(
        store.version(&receipt.flow_id, 1).unwrap().unwrap().note,
        "新建"
    );
}

#[test]
fn text_mentions_are_not_mistaken_for_delete() {
    // 回归：删掉的流程照 id 显示，不报错；列表和当前版都为空时不 panic。
    let (_dir, store) = store();
    assert!(store.list().unwrap().is_empty());
    assert!(store.get("flow-missing").unwrap().is_none());
    assert!(store.versions("flow-missing").unwrap().is_empty());
    assert!(store.current_version("flow-missing").unwrap().is_none());
}
#[test]
fn delete_removes_flow_and_versions() {
    let (_dir, store) = store();
    let receipt = create(&store, "req-delete", "定价流程");
    store.delete(&receipt.flow_id).expect("删流程");
    assert!(store.get(&receipt.flow_id).unwrap().is_none());
    assert!(store.versions(&receipt.flow_id).unwrap().is_empty());
}

#[test]
fn revert_to_an_old_version_keeps_both_versions() {
    let (_dir, store) = store();
    let receipt = create(&store, "req-revert", "定价流程");
    store
        .save(
            "req-revert-v2",
            &receipt.flow_id,
            1,
            FlowUpdate {
                name: Some("定价流程 v2".to_owned()),
                graph: sample_graph("定价流程"),
                note: "导入的新版本".to_owned(),
                decided_by: DecidedBy::User,
            },
            2_000,
        )
        .unwrap();
    store
        .revert_to(&receipt.flow_id, 1, 3_000)
        .expect("退回旧版");
    let flow = store.get(&receipt.flow_id).unwrap().unwrap();
    assert_eq!(flow.current_version, 1);
    assert_eq!(flow.name, "定价流程 v2", "名字是流程头的，不跟着版本退");
    assert_eq!(store.versions(&receipt.flow_id).unwrap().len(), 2);
}

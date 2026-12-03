//! 任务上的流程来源（流程 id@版本 › 步骤 id）和步骤结果（只存不判）。

use std::path::PathBuf;

use crate::{
    ConversationId, FlowSource, ModelChoice, NewGraph, NewSubtask, NewTask, TaskError, TaskPolicy,
};

const T0: i64 = 1_700_000_000_000;

fn draft(title: &str, flow: Option<FlowSource>) -> NewTask {
    NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: title.to_owned(),
        requirement: "按要求做".to_owned(),
        dod: "做完".to_owned(),
        cwd: PathBuf::from("/tmp/flow-use-cwd"),
        conversation: ConversationId::new("kind-flow-use"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-chat".to_owned(),
            effort_wanted: "default".to_owned(),
        },
        tools: vec!["read".to_owned()],
        flow,
    }
}

fn store() -> (tempfile::TempDir, crate::Store) {
    let directory = tempfile::tempdir().unwrap();
    let store = crate::Store::open(directory.path().join("tasks.sqlite")).unwrap();
    (directory, store)
}

fn graph(flow_id: &str, version: u32) -> NewGraph {
    let root = FlowSource {
        flow_id: flow_id.to_owned(),
        version,
        step_id: None,
    };
    let step = |id: &str| FlowSource {
        flow_id: flow_id.to_owned(),
        version,
        step_id: Some(id.to_owned()),
    };
    NewGraph {
        root: draft("内容运营 · 试用项目", Some(root)),
        subtasks: vec![
            NewSubtask {
                task: draft("收集", Some(step("collect"))),
                policy: TaskPolicy::default(),
                after: Vec::new(),
                milestone: false,
                program_gate: Vec::new(),
            },
            NewSubtask {
                task: draft("复核", Some(step("review"))),
                policy: TaskPolicy::default(),
                after: vec![0],
                milestone: false,
                program_gate: Vec::new(),
            },
        ],
    }
}

#[test]
fn graph_records_the_flow_version_and_each_step() {
    let (_directory, store) = store();
    let (root, created) = store
        .create_graph_once_with_roles(graph("flow-content", 3), Vec::new(), &[], "graph-1", T0)
        .unwrap();
    assert!(created);
    assert_eq!(
        root.flow,
        Some(FlowSource {
            flow_id: "flow-content".to_owned(),
            version: 3,
            step_id: None,
        })
    );
    assert_eq!(root.flow.as_ref().unwrap().label(), "flow-content@3");
    let children = store.children(&root.id).unwrap();
    assert_eq!(children.len(), 2);
    assert_eq!(
        children[0].flow.as_ref().unwrap().step_id.as_deref(),
        Some("collect")
    );
    assert_eq!(
        children[0].flow.as_ref().unwrap().label(),
        "flow-content@3 › collect"
    );
    assert_eq!(
        children[1].flow.as_ref().unwrap().step_id.as_deref(),
        Some("review")
    );
    // 读回同一份（整行 JSON 落库）。
    let reread = store.task(&children[0].id).unwrap().unwrap();
    assert_eq!(reread.flow, children[0].flow);
}

#[test]
fn old_task_rows_without_flow_read_as_none() {
    let (_directory, store) = store();
    let task = store.create_task(draft("老任务", None), T0).unwrap();
    let value = serde_json::to_value(&task).unwrap();
    assert!(value.get("flow").is_none(), "没流程来源不写字段：{value}");
    assert!(value.get("flowResult").is_none());
    let reread = store.task(&task.id).unwrap().unwrap();
    assert_eq!(reread.flow, None);
    assert_eq!(reread.flow_result, None);
}

#[test]
fn write_flow_result_records_once_and_rejects_non_step_tasks() {
    let (_directory, store) = store();
    let (root, _) = store
        .create_graph_once_with_roles(graph("flow-content", 3), Vec::new(), &[], "graph-2", T0)
        .unwrap();
    let children = store.children(&root.id).unwrap();
    let step = &children[0];

    let (written, created) = store
        .write_flow_result(&step.id, "选题通过", "三家来源都核过", "call-1", T0 + 10)
        .unwrap();
    assert!(created);
    let result = written.flow_result.as_ref().unwrap();
    assert_eq!(result.outcome, "选题通过");
    assert_eq!(result.reason, "三家来源都核过");
    assert_eq!(result.at, T0 + 10);

    // 同一个 request id 重试只生效一次，读回第一次那份。
    let (again, created) = store
        .write_flow_result(&step.id, "换个说法", "不该覆盖", "call-1", T0 + 20)
        .unwrap();
    assert!(!created);
    assert_eq!(
        again.flow_result.as_ref().unwrap().outcome,
        "选题通过",
        "重试不覆盖第一次的结果"
    );

    // 总任务不是流程的某一步，不能记。
    assert!(matches!(
        store.write_flow_result(&root.id, "通过", "理由", "call-2", T0),
        Err(TaskError::NotAFlowStepTask)
    ));
    // 哪种和理由都必须写。
    assert!(matches!(
        store.write_flow_result(&step.id, " ", "理由", "call-3", T0),
        Err(TaskError::EmptyFlowResultOutcome)
    ));
    assert!(matches!(
        store.write_flow_result(&step.id, "通过", "  ", "call-4", T0),
        Err(TaskError::EmptyFlowResultReason)
    ));
}

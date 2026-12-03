//! 任务上的角色来源（id@版本 / 试岗快照）和旧行读回。

use std::path::PathBuf;

use crate::{ConversationId, ModelChoice, NewGraph, NewSubtask, NewTask, TaskPolicy, TaskRole};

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
        requirement: "按要求做".to_owned(),
        dod: "做完".to_owned(),
        cwd: PathBuf::from("/tmp/role-assembly-cwd"),
        conversation: ConversationId::new("kind-role-assembly"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-chat".to_owned(),
            effort_wanted: "default".to_owned(),
        },
        tools: vec!["read".to_owned()],
        flow: None,
    }
}

fn store() -> (tempfile::TempDir, crate::Store) {
    let directory = tempfile::tempdir().unwrap();
    let store = crate::Store::open(directory.path().join("tasks.sqlite")).unwrap();
    (directory, store)
}

#[test]
fn task_role_records_the_role_id_and_an_explicit_pinned_version() {
    let (_directory, store) = store();
    let role = TaskRole {
        role_id: "role-xiaohe".to_owned(),
        version: Some(2),
        pinned: true,
        name: "小禾".to_owned(),
        snapshot: None,
    };
    let (task, created) = store
        .create_task_once_with_role(
            draft("看一个页面"),
            TaskPolicy::default(),
            Vec::new(),
            Some(role.clone()),
            "accept-role-1",
            T0,
        )
        .unwrap();
    assert!(created);
    assert_eq!(task.role, Some(role.clone()));
    // 固定选版仍写第 N 版；普通派活没有版本时只写名字。
    assert_eq!(task.role.as_ref().unwrap().label(), "小禾 第 2 版");
    assert_eq!(task.role.as_ref().unwrap().label_with(None), "小禾 第 2 版");
    assert_eq!(
        task.role.as_ref().unwrap().label_with(Some(5)),
        "小禾 第 5 版"
    );
    assert_eq!(store.task(&task.id).unwrap().unwrap().role, Some(role));

    // 同一个受理键重试：读回同一行，角色不丢。
    let (again, created) = store
        .create_task_once_with_role(
            draft("看一个页面"),
            TaskPolicy::default(),
            Vec::new(),
            None,
            "accept-role-1",
            T0,
        )
        .unwrap();
    assert!(!created);
    assert_eq!(again.id, task.id);
    assert!(again.role.is_some());
}

#[test]
fn probation_task_keeps_the_draft_snapshot_and_label() {
    let (_directory, store) = store();
    let role = TaskRole {
        role_id: "role-draft".to_owned(),
        version: None,
        pinned: false,
        name: "小禾".to_owned(),
        snapshot: Some(serde_json::json!({
            "name": "小禾",
            "responsible": "核对资料",
            "how": "先找一手来源",
            "selfCheck": "每条有出处",
            "notDo": "不编造",
            "skills": [],
            "writeFiles": false,
            "runCommands": false
        })),
    };
    let task = store.create_task(draft("试一件小事"), T0).unwrap();
    assert_eq!(task.role, None, "旧路径不指派角色");

    let (draft_task, _) = store
        .create_task_once_with_role(
            draft("试一件小事"),
            TaskPolicy {
                write_scope: None,
                worktree: false,
                bash: false,
            },
            Vec::new(),
            Some(role.clone()),
            "accept-probation-1",
            T0,
        )
        .unwrap();
    assert_eq!(
        draft_task.role.as_ref().unwrap().label(),
        "小禾（试岗草稿）"
    );
    assert_eq!(
        draft_task.role.as_ref().unwrap().snapshot.as_ref().unwrap()["responsible"],
        "核对资料"
    );
    assert_eq!(draft_task.role.as_ref().unwrap().version, None);
}

#[test]
fn old_task_rows_without_role_read_as_none() {
    let (_directory, store) = store();
    let task = store.create_task(draft("旧任务"), T0).unwrap();
    let mut value = serde_json::to_value(&task).unwrap();
    value.as_object_mut().unwrap().remove("role");
    let read: crate::Task = serde_json::from_value(value).unwrap();
    assert_eq!(read.role, None);
}

#[test]
fn attempt_records_the_role_version_it_resolved() {
    let (_directory, store) = store();
    let role = TaskRole {
        role_id: "role-xiaohe".to_owned(),
        version: None,
        pinned: false,
        name: "小禾".to_owned(),
        snapshot: None,
    };
    let (task, _) = store
        .create_task_once_with_role(
            draft("看一个页面"),
            TaskPolicy::default(),
            Vec::new(),
            Some(role),
            "accept-role-attempt",
            T0,
        )
        .unwrap();
    assert_eq!(task.role.as_ref().unwrap().version, None);
    assert_eq!(task.role_label().as_deref(), Some("小禾"));

    let attempt = store.begin_attempt(&task.id, T0 + 1).unwrap();
    assert_eq!(
        store.task(&task.id).unwrap().unwrap().role_version_in_use(),
        None
    );
    store
        .set_attempt_role(
            &task.id,
            attempt,
            Some(crate::AttemptRole {
                role_id: "role-xiaohe".to_owned(),
                version: Some(2),
                draft: false,
            }),
        )
        .unwrap();
    let stored = store.task(&task.id).unwrap().unwrap();
    assert_eq!(stored.role_version_in_use(), Some(2));
    assert_eq!(stored.role_label().as_deref(), Some("小禾 第 2 版"));
    assert_eq!(
        stored
            .latest_attempt()
            .and_then(|attempt| attempt.role.as_ref())
            .and_then(|role| role.version),
        Some(2)
    );
}

#[test]
fn graph_freezes_a_role_per_subtask() {
    let (_directory, store) = store();
    let sub = |title: &str| NewSubtask {
        task: draft(title),
        policy: TaskPolicy::default(),
        after: Vec::new(),
        milestone: false,
        program_gate: Vec::new(),
    };
    let graph = NewGraph {
        root: draft("整件事"),
        subtasks: vec![sub("第一步"), sub("第二步")],
    };
    let roles = vec![
        Some(TaskRole {
            role_id: "role-a".to_owned(),
            version: Some(1),
            pinned: true,
            name: "小禾".to_owned(),
            snapshot: None,
        }),
        Some(TaskRole {
            role_id: "role-b".to_owned(),
            version: Some(3),
            pinned: true,
            name: "阿木".to_owned(),
            snapshot: None,
        }),
    ];
    let (root, created) = store
        .create_graph_once_with_roles(graph, Vec::new(), &roles, "graph-roles-1", T0)
        .unwrap();
    assert!(created);
    let children = store.children(&root.id).unwrap();
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].role.as_ref().unwrap().label(), "小禾 第 1 版");
    assert_eq!(children[1].role.as_ref().unwrap().label(), "阿木 第 3 版");
    assert_eq!(root.role, None, "总任务不是执行者");
}

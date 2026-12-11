//! 任务库的存储边界：建任务和 launch 同一事务、回滚、重开、schema、WAL。

use std::path::PathBuf;

use rusqlite::{Connection, params};

use super::{SCHEMA_KEY, Store};
use crate::{
    AttemptEnd, AttemptId, AttemptTrigger, ConversationId, EffectKind, EffectPayload, ModelChoice,
    ModelSource, ModelSources, NewGraph, NewSubtask, NewTask, RedLinePause, RedLinePauseOutcome,
    RedLinePauseOwnerResult, RedLinePauseResource, RedLinePauseResult, Task, TaskError, TaskId,
    TaskPolicy,
};

const T0: i64 = 1_700_000_000_000;

fn open_store() -> (tempfile::TempDir, Store) {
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
        title: "查一下 exa 怎么用".to_owned(),
        requirement: "读官方文档，给出能操作的例子".to_owned(),
        dod: "给出例子和出处".to_owned(),
        cwd: PathBuf::from("/tmp/kind-cwd"),
        conversation: ConversationId::new("kind-session-1"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-chat".to_owned(),
            effort_wanted: "default".to_owned(),
        },
        tools: vec!["read".to_owned(), "grep".to_owned()],
        flow: None,
    }
}

#[test]
fn creates_a_task_and_queues_launch_together() {
    let (_directory, store) = open_store();
    let task = store.create_task(draft(), T0).unwrap();

    assert_eq!(task.title, "查一下 exa 怎么用");
    assert_eq!(task.created_at, T0);
    assert_eq!(task.conversation.as_str(), "kind-session-1");
    assert_eq!(task.model.model, "deepseek-chat");
    assert!(task.writes.is_empty());
    assert!(!task.code_mode);
    assert_eq!(store.task(&task.id).unwrap(), Some(task.clone()));

    let launch = store.claim_effect(EffectKind::Launch, T0).unwrap();
    assert_eq!(
        launch.map(|claim| claim.payload),
        Some(EffectPayload::Launch {
            task_id: task.id.clone()
        })
    );
}

#[test]
fn creates_distinct_task_ids() {
    let (_directory, store) = open_store();
    let first = store.create_task(draft(), T0).unwrap();
    let second = store.create_task(draft(), T0).unwrap();

    assert!(!first.id.as_str().is_empty());
    assert_ne!(first.id, second.id);
}

#[test]
fn rolls_back_the_task_when_its_launch_effect_cannot_be_written() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("tasks.sqlite");
    let store = Store::open(&path).unwrap();
    let other = Connection::open(&path).unwrap();
    other
        .execute_batch(
            "CREATE TRIGGER fail_effect BEFORE INSERT ON effect
             BEGIN SELECT RAISE(ABORT, 'effect write failed'); END;",
        )
        .unwrap();

    let result = store.create_task(draft(), T0);
    assert!(
        matches!(result, Err(TaskError::Sqlite(_))),
        "effect 写失败要让建任务一起回滚: {result:?}"
    );
    let tasks: i64 = store
        .conn
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM task", [], |row| row.get(0))
        .unwrap();
    assert_eq!(tasks, 0);
    assert_eq!(store.claim_effect(EffectKind::Launch, T0).unwrap(), None);
}

#[test]
fn reopens_with_the_task_and_queued_launch() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("tasks.sqlite");
    let task = {
        let store = Store::open(&path).unwrap();
        store.create_task(draft(), T0).unwrap()
    };

    let store = Store::open(&path).unwrap();
    assert_eq!(store.task(&task.id).unwrap(), Some(task.clone()));
    assert_eq!(
        store
            .claim_effect(EffectKind::Launch, T0)
            .unwrap()
            .map(|claim| claim.payload),
        Some(EffectPayload::Launch { task_id: task.id })
    );
}

#[test]
fn refuses_a_database_written_by_a_newer_schema() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("tasks.sqlite");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch("CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);")
        .unwrap();
    connection
        .execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2)",
            [SCHEMA_KEY, "3"],
        )
        .unwrap();
    drop(connection);

    assert!(matches!(
        Store::open(&path),
        Err(TaskError::SchemaTooNew {
            found: 3,
            supported: 2
        })
    ));
}

#[test]
fn uses_wal_and_full_synchronous() {
    let (_directory, store) = open_store();
    let connection = store.conn.lock().unwrap();
    let journal: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    let synchronous: i64 = connection
        .query_row("PRAGMA synchronous", [], |row| row.get(0))
        .unwrap();

    assert_eq!(journal.to_ascii_lowercase(), "wal");
    assert_eq!(synchronous, 2, "2 = FULL");
}

#[test]
fn rejects_a_title_outside_one_to_two_hundred_chars() {
    let (_directory, store) = open_store();
    let mut blank = draft();
    blank.title = String::new();
    assert!(matches!(
        store.create_task(blank, T0),
        Err(TaskError::InvalidTitle(0))
    ));

    let mut at_limit = draft();
    at_limit.title = "字".repeat(200);
    assert!(store.create_task(at_limit, T0).is_ok());

    let mut too_long = draft();
    too_long.title = "字".repeat(201);
    assert!(matches!(
        store.create_task(too_long, T0),
        Err(TaskError::InvalidTitle(201))
    ));
}

#[test]
fn every_task_write_goes_through_one_changed_exit() {
    let (_directory, store) = open_store();
    let changed = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = std::sync::Arc::clone(&changed);
    store.set_on_changed(std::sync::Arc::new(move |task_id: &str| {
        sink.lock().unwrap().push(task_id.to_owned());
    }));
    let task = store.create_task(draft(), T0).unwrap();
    assert_eq!(changed.lock().unwrap().len(), 1, "建任务发一次");
    assert_eq!(changed.lock().unwrap()[0], task.id.as_str());

    let attempt = store.begin_attempt(&task.id, T0 + 1).unwrap();
    assert_eq!(changed.lock().unwrap().len(), 2, "开 Attempt 发一次");

    let stopped = store.stop_attempt(&task.id, attempt, T0 + 2).unwrap();
    assert_eq!(stopped, super::StopAttempt::Stopped);
    assert_eq!(changed.lock().unwrap().len(), 3, "结束 Attempt 发一次");
    assert!(
        changed
            .lock()
            .unwrap()
            .iter()
            .all(|id| id == task.id.as_str())
    );
}

#[test]
fn store_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Store>();
}

#[test]
fn rejects_empty_requirement_dod_and_conversation() {
    let (_directory, store) = open_store();
    let mut requirement = draft();
    requirement.requirement = "  ".to_owned();
    assert!(matches!(
        store.create_task(requirement, T0),
        Err(TaskError::EmptyRequirement)
    ));

    let mut dod = draft();
    dod.dod = String::new();
    assert!(matches!(
        store.create_task(dod, T0),
        Err(TaskError::EmptyDod)
    ));

    let mut conversation = draft();
    conversation.conversation = ConversationId::new("");
    assert!(matches!(
        store.create_task(conversation, T0),
        Err(TaskError::EmptyConversation)
    ));
}

#[test]
fn task_id_is_stable_across_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("tasks.sqlite");
    let id: TaskId = {
        let store = Store::open(&path).unwrap();
        store.create_task(draft(), T0).unwrap().id
    };
    let store = Store::open(&path).unwrap();
    let loaded: Option<Task> = store.task(&id).unwrap();
    assert!(loaded.is_some());
}

#[test]
fn accepts_a_tool_call_key_once_and_returns_the_same_task() {
    let (_directory, store) = open_store();
    let (first, created) = store
        .create_task_once(draft(), "kind-session-1:call-1", T0)
        .unwrap();
    assert!(created, "第一次受理要建任务");
    let (again, created) = store
        .create_task_once(draft(), "kind-session-1:call-1", T0 + 5)
        .unwrap();
    assert!(!created, "同一个键再来不建新任务");
    assert_eq!(again.id, first.id);

    // 只排了一条 launch：幂等受理不能重排效果。
    let launch = store
        .claim_effect(EffectKind::Launch, T0 + 5)
        .unwrap()
        .expect("launch");
    assert_eq!(
        launch.payload,
        EffectPayload::Launch {
            task_id: first.id.clone()
        }
    );
    assert!(store.complete_effect(&launch).unwrap());
    assert_eq!(
        store.claim_effect(EffectKind::Launch, T0 + 5).unwrap(),
        None
    );
    // 不同的调用键是另一个任务。
    let (other, created) = store
        .create_task_once(draft(), "kind-session-1:call-2", T0 + 6)
        .unwrap();
    assert!(created);
    assert_ne!(other.id, first.id);
}

#[test]
fn refuses_an_empty_accept_key() {
    let (_directory, store) = open_store();
    assert!(matches!(
        store.create_task_once(draft(), "  ", T0),
        Err(TaskError::EmptyAcceptKey)
    ));
}

#[test]
fn attempt_meta_records_rules_version_and_old_attempts_are_none() {
    let (_directory, store) = open_store();
    let task = store.create_task(draft(), T0).unwrap();
    let attempt = store.begin_attempt(&task.id, T0 + 1).unwrap();
    let loaded = store.task(&task.id).unwrap().unwrap();
    assert!(
        loaded.latest_attempt().unwrap().meta.is_none(),
        "旧 Attempt 未记录为 None"
    );
    store
        .set_attempt_meta(
            &task.id,
            attempt,
            Some(crate::AttemptMeta {
                rules_version: 7,
                rules: vec!["r1@2".to_owned(), "r2@1".to_owned()],
            }),
        )
        .unwrap();
    let loaded = store.task(&task.id).unwrap().unwrap();
    let meta = loaded.latest_attempt().unwrap().meta.as_ref().unwrap();
    assert_eq!(meta.rules_version, 7);
    assert_eq!(meta.rules, vec!["r1@2".to_owned(), "r2@1".to_owned()]);
}

#[test]
fn note_is_written_read_back_and_idempotent_by_request_id() {
    let (_directory, store) = open_store();
    let task = store.create_task(draft(), T0).unwrap();
    assert!(task.note.is_none(), "旧/新任务默认没有说明");

    let first = store
        .write_note(&task.id, "  加了密码，打不开  ", "req-1", T0 + 10)
        .unwrap();
    assert!(first.created);
    assert_eq!(first.task.note.as_ref().unwrap().text, "加了密码，打不开");
    assert_eq!(first.task.note.as_ref().unwrap().written_at, T0 + 10);

    // 同一个 request id 再来一次：不覆盖、不再写一份。
    let again = store
        .write_note(&task.id, "换一句", "req-1", T0 + 20)
        .unwrap();
    assert!(!again.created);
    assert_eq!(again.task.note.as_ref().unwrap().text, "加了密码，打不开");
    assert_eq!(again.task.note.as_ref().unwrap().written_at, T0 + 10);

    // 新 request id 才覆盖。
    let second = store
        .write_note(&task.id, "等你确认文件在哪", "req-2", T0 + 30)
        .unwrap();
    assert!(second.created);
    assert_eq!(second.task.note.as_ref().unwrap().text, "等你确认文件在哪");

    // 重开库还在（事实落库）。
    drop(store);
    let store = Store::open(_directory.path().join("tasks.sqlite")).unwrap();
    let read = store.task(&task.id).unwrap().unwrap();
    assert_eq!(read.note.as_ref().unwrap().text, "等你确认文件在哪");
}

#[test]
fn empty_text_clears_the_note_and_empty_request_id_is_rejected() {
    let (_directory, store) = open_store();
    let task = store.create_task(draft(), T0).unwrap();
    let written = store
        .write_note(&task.id, "旧说明", "req-1", T0 + 1)
        .unwrap();
    assert!(written.task.note.is_some());
    // 空文字=清掉说明，不是错误。
    let cleared = store.write_note(&task.id, "   ", "req-2", T0 + 2).unwrap();
    assert!(cleared.created);
    assert!(cleared.task.note.is_none(), "空文字清掉说明");
    assert!(matches!(
        store.write_note(&task.id, "说明", "  ", T0 + 1),
        Err(TaskError::EmptyNoteRequestId)
    ));
    assert!(matches!(
        store.write_note(&TaskId::from("missing"), "说明", "req-9", T0 + 1),
        Err(TaskError::TaskNotFound(_))
    ));
}

#[test]
fn model_sources_round_trip_and_are_written_only_once() {
    let (_directory, store) = open_store();
    let task = store.create_task(draft(), T0).unwrap();
    assert!(task.model_sources.is_none(), "新任务先没有来源，由派工处写");
    let sources = ModelSources {
        connection: ModelSource::Specified,
        model: ModelSource::Role,
        effort: ModelSource::Kind,
    };
    store
        .set_model_sources_if_absent(&task.id, &sources)
        .unwrap();
    let read = store.task(&task.id).unwrap().unwrap();
    assert_eq!(read.model_sources, Some(sources.clone()));

    // 同一个受理 key 重试不改已经写下的来源。
    let other = ModelSources {
        connection: ModelSource::Kind,
        model: ModelSource::Kind,
        effort: ModelSource::Kind,
    };
    store.set_model_sources_if_absent(&task.id, &other).unwrap();
    assert_eq!(
        store.task(&task.id).unwrap().unwrap().model_sources,
        Some(sources)
    );

    // 重开库还在（事实落库）。
    drop(store);
    let store = Store::open(_directory.path().join("tasks.sqlite")).unwrap();
    assert_eq!(
        store.task(&task.id).unwrap().unwrap().model_sources,
        Some(ModelSources {
            connection: ModelSource::Specified,
            model: ModelSource::Role,
            effort: ModelSource::Kind,
        })
    );
}

#[test]
fn an_old_task_row_without_model_sources_reads_as_none() {
    let (directory, store) = open_store();
    let task = store.create_task(draft(), T0).unwrap();
    // 旧行：JSON 里根本没有 modelSources。
    let value: String = store
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT value FROM task WHERE id = ?1",
            [task.id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let mut json: serde_json::Value = serde_json::from_str(&value).unwrap();
    json.as_object_mut().unwrap().remove("modelSources");
    store
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE task SET value = ?2 WHERE id = ?1",
            [task.id.as_str(), &json.to_string()],
        )
        .unwrap();
    drop(store);
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    let read = store.task(&task.id).unwrap().unwrap();
    assert!(read.model_sources.is_none());
    assert_eq!(read.model.model, "deepseek-chat");
}

#[test]
fn pause_request_keeps_first_identity_without_backfilling_old_rows() {
    let (directory, store) = open_store();
    let path = directory.path().join("tasks.sqlite");

    let graph = NewGraph {
        root: draft(),
        subtasks: vec![
            NewSubtask {
                task: draft(),
                policy: TaskPolicy {
                    write_scope: None,
                    worktree: false,
                    bash: false,
                },
                after: Vec::new(),
                milestone: false,
                program_gate: Vec::new(),
            },
            NewSubtask {
                task: draft(),
                policy: TaskPolicy {
                    write_scope: None,
                    worktree: false,
                    bash: false,
                },
                after: vec![0],
                milestone: false,
                program_gate: Vec::new(),
            },
        ],
    };
    let root = store.create_graph(graph, T0).unwrap();
    let cost_limit = Some(500);
    let deadline = Some(T0 + 60_000);
    store
        .update_red_line(&root.id, |line| {
            line.cost_limit_cents = cost_limit;
            line.deadline_at = deadline;
        })
        .unwrap();

    // 旧的 cause/at 行没有操作 ID：重存后也不补签。
    let old = store.create_task(draft(), T0).unwrap();
    store
        .update_red_line(&old.id, |line| {
            line.paused = Some(RedLinePause {
                cause: "cost".to_owned(),
                at: T0 + 1,
                request_id: None,
                result: None,
            });
        })
        .unwrap();
    store
        .update_red_line(&old.id, |line| {
            line.notified.push("cost:yellow".to_owned());
        })
        .unwrap();

    let other = Connection::open(&path).unwrap();
    let row = |id: &TaskId| -> String {
        other
            .query_row(
                "SELECT value FROM task WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )
            .unwrap()
    };
    let old_json = row(&old.id);
    assert!(
        !old_json.contains("requestId"),
        "旧行没有被补签操作 ID: {old_json}"
    );
    assert!(
        !old_json.contains("\"result\""),
        "旧行没有被补签收束结果: {old_json}"
    );
    let old_read: Task = serde_json::from_str(&old_json).unwrap();
    let old_pause = old_read.red_line.paused.unwrap();
    assert_eq!(old_pause.request_id, None);
    assert!(old_pause.result.is_none(), "旧行按 None 读收束结果");
    // 旧行没有请求身份，同一 Store 也不能补签结果。
    let backfilled = store
        .record_red_line_pause_result(
            &old.id,
            "pause-request-for-old-row",
            RedLinePauseResult {
                outcome: RedLinePauseOutcome::Paused,
                reason: "不应写入".to_owned(),
                resources: Vec::new(),
                hosts: Vec::new(),
                gates: Vec::new(),
                milestones: Vec::new(),
            },
        )
        .unwrap();
    assert!(backfilled.is_none(), "旧行不得补签收束结果");

    // 有父的图成员不是红线根：同样的线也不得创建请求、不得落库。
    let mut members = store.children(&root.id).unwrap();
    let member = members.remove(0);
    store
        .update_red_line(&member.id, |line| {
            line.cost_limit_cents = cost_limit;
            line.deadline_at = deadline;
        })
        .unwrap();
    let member_pause = store
        .request_red_line_pause(
            &member.id,
            "deadline",
            cost_limit,
            deadline,
            "pause-request-member-1",
            T0 + 20_000,
        )
        .unwrap();
    assert!(member_pause.is_none(), "有父的图成员不得创建暂停请求");
    let member_stored = store.task(&member.id).unwrap().unwrap();
    assert!(
        member_stored.red_line.paused.is_none(),
        "成员行不得写入暂停"
    );

    // 通知只在 commit 之后发：回调里从另一条真实连接同步读这次写入。
    let seen = std::sync::Arc::new(std::sync::Mutex::new(
        Vec::<(String, Option<RedLinePause>)>::new(),
    ));
    let sink = std::sync::Arc::clone(&seen);
    let watch_path = path.clone();
    store.set_on_changed(std::sync::Arc::new(move |task_id: &str| {
        let connection = Connection::open(&watch_path).unwrap();
        let value: String = connection
            .query_row(
                "SELECT value FROM task WHERE id = ?1",
                params![task_id],
                |row| row.get(0),
            )
            .unwrap();
        let task: Task = serde_json::from_str(&value).unwrap();
        sink.lock()
            .unwrap()
            .push((task_id.to_owned(), task.red_line.paused));
    }));

    let request_at = T0 + 20_000;
    let pause = store
        .request_red_line_pause(
            &root.id,
            "deadline",
            cost_limit,
            deadline,
            "pause-request-1",
            request_at,
        )
        .unwrap()
        .expect("第一次暂停请求应当写入");
    assert_eq!(pause.cause, "deadline");
    assert_eq!(pause.at, request_at);
    assert_eq!(pause.request_id.as_deref(), Some("pause-request-1"));

    // 写入的请求身份经另一条真实连接读回。
    let stored: Task = serde_json::from_str(&row(&root.id)).unwrap();
    assert_eq!(
        stored
            .red_line
            .paused
            .as_ref()
            .and_then(|pause| pause.request_id.as_deref()),
        Some("pause-request-1")
    );
    assert_eq!(
        stored
            .red_line
            .paused
            .as_ref()
            .map(|pause| (pause.cause.as_str(), pause.at)),
        Some(("deadline", request_at))
    );

    let notified = seen.lock().unwrap();
    assert_eq!(notified.len(), 1, "写入只发一次 task-changed");
    assert_eq!(notified[0].0, root.id.as_str());
    assert_eq!(
        notified[0]
            .1
            .as_ref()
            .and_then(|pause| pause.request_id.as_deref()),
        Some("pause-request-1")
    );
    drop(notified);

    // 同根重复请求保留第一次；已存在分支不发变更。
    let again = store
        .request_red_line_pause(
            &root.id,
            "cost",
            cost_limit,
            deadline,
            "pause-request-2",
            T0 + 30_000,
        )
        .unwrap();
    assert!(again.is_none(), "已暂停的根不再创建请求");
    assert_eq!(seen.lock().unwrap().len(), 1, "已存在分支不发 task-changed");
    let stored: Task = serde_json::from_str(&row(&root.id)).unwrap();
    assert_eq!(
        stored.red_line.paused.and_then(|pause| pause.request_id),
        Some("pause-request-1".to_owned()),
        "保留第一次的操作身份"
    );
}

#[test]
fn pause_request_is_created_for_a_parentless_single_dispatch() {
    let (directory, store) = open_store();
    let path = directory.path().join("tasks.sqlite");
    let task = store.create_task(draft(), T0).unwrap();
    let cost_limit = Some(500);
    let deadline = Some(T0 - 1);
    store
        .update_red_line(&task.id, |line| {
            line.cost_limit_cents = cost_limit;
            line.deadline_at = deadline;
        })
        .unwrap();

    let request_at = T0 + 20_000;
    let pause = store
        .request_red_line_pause(
            &task.id,
            "deadline",
            cost_limit,
            deadline,
            "pause-request-single-1",
            request_at,
        )
        .unwrap()
        .expect("无父的单派任务应当创建到线暂停请求");

    assert_eq!(pause.cause, "deadline");
    assert_eq!(pause.at, request_at);
    assert_eq!(pause.request_id.as_deref(), Some("pause-request-single-1"));

    // 另一条 Store 连接读回同一身份：事实已落库。
    let other = Store::open(&path).unwrap();
    let stored = other.task(&task.id).unwrap().unwrap();
    assert_eq!(stored.red_line.paused, Some(pause));
}

#[test]
fn pause_result_without_hosts_reads_as_empty() {
    let old = serde_json::json!({
        "outcome": "failedToSettle",
        "reason": "旧结果没有在办宿主事实",
        "resources": []
    });
    let result: RedLinePauseResult = serde_json::from_value(old).expect("旧结果可读");
    assert!(result.resources.is_empty());
    assert!(result.hosts.is_empty(), "旧结果没有 hosts 按空读");
    assert!(result.gates.is_empty(), "旧结果没有 gates 按空读");
    assert!(result.milestones.is_empty(), "旧结果没有 milestones 按空读");
}

#[test]
fn pause_result_is_saved_only_for_the_same_request_once() {
    let (directory, store) = open_store();
    let path = directory.path().join("tasks.sqlite");
    let task = store.create_task(draft(), T0).unwrap();
    let deadline = Some(T0);
    store
        .update_red_line(&task.id, |line| {
            line.deadline_at = deadline;
        })
        .unwrap();
    store
        .request_red_line_pause(
            &task.id,
            "deadline",
            None,
            deadline,
            "pause-request-result-1",
            T0 + 1,
        )
        .unwrap()
        .expect("暂停请求应当写入");

    let result = RedLinePauseResult {
        outcome: RedLinePauseOutcome::FailedToSettle,
        reason: "已核到保留后台作业 job-1；其余受管执行尚未纳入同一暂停结果".to_owned(),
        resources: vec![RedLinePauseResource {
            task_id: task.id.clone(),
            attempt_id: AttemptId(1),
            conversation: "conversation-1".to_owned(),
            turn: 3,
            job_id: "job-1".to_owned(),
            owner_result: RedLinePauseOwnerResult::Terminated,
        }],
        hosts: Vec::new(),
        gates: Vec::new(),
        milestones: Vec::new(),
    };

    // 不同请求 ID 不写，也不改原暂停。
    let wrong = store
        .record_red_line_pause_result(&task.id, "pause-request-other", result.clone())
        .unwrap();
    assert!(wrong.is_none(), "不同请求不得写结果");
    let unchanged = store.task(&task.id).unwrap().unwrap();
    assert!(
        unchanged.red_line.paused.unwrap().result.is_none(),
        "不同请求改动了原暂停"
    );

    // 同一请求 ID 写入；另一条真实连接读回同一结果。
    let saved = store
        .record_red_line_pause_result(&task.id, "pause-request-result-1", result.clone())
        .unwrap()
        .expect("同一请求应当写入结果");
    assert_eq!(saved.result, Some(result.clone()));
    let other = Store::open(&path).unwrap();
    assert_eq!(
        other.task(&task.id).unwrap().unwrap().red_line.paused,
        Some(saved)
    );

    // 同一请求重复写不覆盖第一份结果。
    let duplicate = RedLinePauseResult {
        outcome: RedLinePauseOutcome::Paused,
        reason: "重复结果".to_owned(),
        resources: Vec::new(),
        hosts: Vec::new(),
        gates: Vec::new(),
        milestones: Vec::new(),
    };
    let overwritten = store
        .record_red_line_pause_result(&task.id, "pause-request-result-1", duplicate)
        .unwrap();
    assert!(overwritten.is_none(), "重复结果不得覆盖第一份");
    assert_eq!(
        other
            .task(&task.id)
            .unwrap()
            .unwrap()
            .red_line
            .paused
            .unwrap()
            .result,
        Some(result)
    );
}

#[test]
fn pause_result_does_not_replace_a_later_pause_request() {
    let (_directory, store) = open_store();
    let task = store.create_task(draft(), T0).unwrap();
    let deadline = Some(T0);
    store
        .update_red_line(&task.id, |line| {
            line.deadline_at = deadline;
        })
        .unwrap();
    store
        .request_red_line_pause(
            &task.id,
            "deadline",
            None,
            deadline,
            "pause-request-before-later",
            T0 + 1,
        )
        .unwrap()
        .expect("第一笔暂停请求应当写入");
    // 模拟用户接续后又到线：后来的暂停有新的请求身份。
    store
        .update_red_line(&task.id, |line| {
            line.paused = None;
            line.resumed_at = None;
        })
        .unwrap();
    let later = store
        .request_red_line_pause(
            &task.id,
            "cost",
            None,
            deadline,
            "pause-request-later",
            T0 + 2,
        )
        .unwrap()
        .expect("后来的暂停请求应当写入");
    assert_eq!(later.request_id.as_deref(), Some("pause-request-later"));

    let stale = store
        .record_red_line_pause_result(
            &task.id,
            "pause-request-before-later",
            RedLinePauseResult {
                outcome: RedLinePauseOutcome::Paused,
                reason: "晚到的旧结果".to_owned(),
                resources: Vec::new(),
                hosts: Vec::new(),
                gates: Vec::new(),
                milestones: Vec::new(),
            },
        )
        .unwrap();
    assert!(stale.is_none(), "晚到结果不得写进后来的暂停");
    let stored = store.task(&task.id).unwrap().unwrap();
    let stored_pause = stored.red_line.paused.expect("后来的暂停还在");
    assert_eq!(
        stored_pause.request_id.as_deref(),
        Some("pause-request-later")
    );
    assert!(stored_pause.result.is_none(), "后来的暂停被旧结果污染");
}

#[test]
fn red_line_pause_blocks_attempt_admission_for_graph_members() {
    let (directory, store) = open_store();
    let path = directory.path().join("tasks.sqlite");

    let graph = NewGraph {
        root: draft(),
        subtasks: vec![
            NewSubtask {
                task: draft(),
                policy: TaskPolicy {
                    write_scope: None,
                    worktree: false,
                    bash: false,
                },
                after: Vec::new(),
                milestone: false,
                program_gate: Vec::new(),
            },
            NewSubtask {
                task: draft(),
                policy: TaskPolicy {
                    write_scope: None,
                    worktree: false,
                    bash: false,
                },
                after: Vec::new(),
                milestone: false,
                program_gate: Vec::new(),
            },
        ],
    };
    let graph_root = store.create_graph(graph, T0).unwrap();
    let mut members = store.children(&graph_root.id).unwrap();
    assert_eq!(members.len(), 2, "图里有两个真实子任务");
    let continuing = members.remove(0);
    let pending = members.remove(0);

    // 一个成员已开过 Attempt，并结束成现有允许接续的状态；另一个还没开过。
    let previous = store.begin_attempt(&continuing.id, T0 + 1).unwrap();
    store
        .end_attempt(&continuing.id, previous, T0 + 2, AttemptEnd::Interrupted)
        .unwrap();

    // 图根的硬期限已到，同一请求把暂停保存到根这一行。
    let deadline = Some(T0 + 10_000);
    store
        .update_red_line(&graph_root.id, |line| {
            line.deadline_at = deadline;
        })
        .unwrap();
    let pause = store
        .request_red_line_pause(
            &graph_root.id,
            "deadline",
            None,
            deadline,
            "pause-request-graph-admission",
            T0 + 20_000,
        )
        .unwrap()
        .expect("图根已到硬期限，暂停请求应当写入");

    let pending_before = store.task(&pending.id).unwrap().unwrap();
    let continuing_before = store.task(&continuing.id).unwrap().unwrap();

    // 两个真实 Attempt 写入点都明确拒绝同一根暂停，并带出根 ID。
    let pending_error = store.begin_attempt(&pending.id, T0 + 30_000).unwrap_err();
    assert!(
        matches!(
            &pending_error,
            TaskError::RedLineAdmissionClosed { root } if root.as_str() == graph_root.id.as_str()
        ),
        "待开成员要明确拒绝同一根暂停: {pending_error:?}"
    );
    let followup_error = store
        .begin_followup_with_handoffs(
            &continuing.id,
            AttemptTrigger::UserMessage,
            Vec::new(),
            T0 + 30_000,
        )
        .unwrap_err();
    assert!(
        matches!(
            &followup_error,
            TaskError::RedLineAdmissionClosed { root } if root.as_str() == graph_root.id.as_str()
        ),
        "可接续成员要明确拒绝同一根暂停: {followup_error:?}"
    );

    // 无关的无父单派不受这张图的暂停影响，仍能开自己的 Attempt。
    let unrelated = store.create_task(draft(), T0 + 3).unwrap();
    store.begin_attempt(&unrelated.id, T0 + 30_000).unwrap();

    // 另一条 Store 连接读回：两个成员的 Attempts 和根的原暂停都没被拒绝路径改写。
    let other = Store::open(&path).unwrap();
    assert_eq!(
        other.task(&pending.id).unwrap().unwrap().runs,
        pending_before.runs,
        "待开成员的原 Attempts 不变"
    );
    assert_eq!(
        other.task(&continuing.id).unwrap().unwrap().runs,
        continuing_before.runs,
        "可接续成员的原 Attempts 不变"
    );
    let stored_root = other.task(&graph_root.id).unwrap().unwrap();
    assert_eq!(stored_root.red_line.paused, Some(pause), "图根的原暂停不变");
    assert_eq!(stored_root.red_line.deadline_at, deadline);
}

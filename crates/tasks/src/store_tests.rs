//! 任务库的存储边界：建任务和 launch 同一事务、回滚、重开、schema、WAL。

use std::path::PathBuf;

use rusqlite::Connection;

use super::{SCHEMA_KEY, Store};
use crate::{
    ConversationId, EffectKind, EffectPayload, ModelChoice, ModelSource, ModelSources, NewTask,
    Task, TaskError, TaskId,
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

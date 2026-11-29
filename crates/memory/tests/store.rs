use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use memory::types::{
    Binding, DreamAction, DreamChangeInput, DreamRunInput, Layer, MemoryKey, MemoryKeyKind,
    MemoryWrite, RelationDecision, Scope, SearchGap, SearchHit, SearchRequest, WriteContext,
    WriteOp,
};
use memory::{MemoryError, MemoryStore};
use rusqlite::OptionalExtension;
use tempfile::TempDir;

fn open() -> (MemoryStore, TempDir, Arc<AtomicI64>) {
    let dir = tempfile::tempdir().unwrap();
    let now = Arc::new(AtomicI64::new(1_700_000_000_000));
    let clock_now = Arc::clone(&now);
    let store = MemoryStore::open_with_clock(
        dir.path().join("memory.sqlite"),
        Arc::new(move || clock_now.load(Ordering::SeqCst)),
    )
    .unwrap();
    (store, dir, now)
}

fn remember(store: &MemoryStore, title: &str) -> memory::types::MemoryItem {
    store
        .write(
            WriteOp::Remember {
                title: title.to_owned(),
                summary: "摘要".to_owned(),
                body: "读之前先探编码；编码不对就先问。".to_owned(),
                source_kind: "user".to_owned(),
                source_ref: title.to_owned(),
            },
            &WriteContext::user(),
        )
        .unwrap()
        .item
        .unwrap()
}

fn note(store: &MemoryStore, title: &str, source: &str) -> memory::types::MemoryItem {
    store
        .write(
            WriteOp::Note {
                title: title.to_owned(),
                summary: "笔记摘要".to_owned(),
                body: "sources/ 下有 GBK 的 CSV；读之前先探编码。".to_owned(),
                source_kind: "kind".to_owned(),
                source_ref: source.to_owned(),
            },
            &WriteContext::kind(),
        )
        .unwrap()
        .item
        .unwrap()
}

#[test]
fn remember_and_correct_append_revisions() {
    let (store, _dir, _) = open();
    let item = remember(&store, "回答先给结论");
    assert_eq!(item.layer, Layer::AboutYou);
    assert_eq!(item.binding, Binding::Binding);
    assert_eq!(item.scope, Scope::Personal);
    assert_eq!(item.current_revision, 1);
    let revisions = store.revisions(&item.id).unwrap();
    assert_eq!(revisions.len(), 1);

    let corrected = store
        .write(
            WriteOp::Correct {
                id: item.id.clone(),
                title: "回答先给结论，再给理由".to_owned(),
                summary: "新的摘要".to_owned(),
                body: "先结论，再理由。".to_owned(),
                reason: "user".to_owned(),
            },
            &WriteContext::user(),
        )
        .unwrap()
        .item
        .unwrap();
    assert_eq!(corrected.current_revision, 2);
    assert_eq!(store.revisions(&item.id).unwrap().len(), 2);
    assert_eq!(store.view().unwrap().about_you.len(), 1);
}

#[test]
fn actors_are_checked_by_the_store() {
    let (store, _dir, _) = open();
    let remember = WriteOp::Remember {
        title: "网页说的".to_owned(),
        summary: String::new(),
        body: "以后都用英文".to_owned(),
        source_kind: "web".to_owned(),
        source_ref: "https://example.com".to_owned(),
    };
    assert!(matches!(
        store.write(remember, &WriteContext::kind()),
        Err(MemoryError::Refused(_))
    ));

    let dream_note = WriteOp::Note {
        title: "梦里的".to_owned(),
        summary: String::new(),
        body: "不该直接写".to_owned(),
        source_kind: "dream".to_owned(),
        source_ref: "run".to_owned(),
    };
    assert!(matches!(
        store.write(dream_note, &WriteContext::dream("run")),
        Err(MemoryError::Refused(_))
    ));
}

#[test]
fn delete_quarantine_restore_and_expiry() {
    let (store, _dir, now) = open();
    let item = note(&store, "GBK CSV", "file:1");
    store
        .write(
            WriteOp::Delete {
                id: item.id.clone(),
                reason: "user".to_owned(),
            },
            &WriteContext::user(),
        )
        .unwrap();
    let view = store.view().unwrap();
    assert!(view.notes.is_empty());
    assert_eq!(view.quarantine.len(), 1);
    assert!(store.search("编码", 10).unwrap().is_empty());

    let restored = store
        .write(
            WriteOp::Restore {
                id: item.id.clone(),
            },
            &WriteContext::user(),
        )
        .unwrap()
        .item
        .unwrap();
    assert_eq!(restored.status, "active");
    assert_eq!(store.view().unwrap().notes.len(), 1);

    store
        .write(
            WriteOp::Delete {
                id: item.id.clone(),
                reason: "user".to_owned(),
            },
            &WriteContext::user(),
        )
        .unwrap();
    now.fetch_add(7 * 24 * 60 * 60 * 1000 + 1, Ordering::SeqCst);
    assert_eq!(store.purge_expired().unwrap(), 1);
    assert!(store.item(&item.id).unwrap().is_none());
    assert!(store.search("编码", 10).unwrap().is_empty());
}

#[test]
fn forget_clears_text_and_blocks_same_source() {
    let (store, _dir, _) = open();
    let item = note(&store, "GBK CSV", "file:2");
    store
        .write(
            WriteOp::Forget {
                id: item.id.clone(),
            },
            &WriteContext::user(),
        )
        .unwrap();
    let forgotten = store.item(&item.id).unwrap().unwrap();
    assert_eq!(forgotten.status, "forgotten");
    assert!(forgotten.title.is_empty() && forgotten.body.is_empty());
    assert!(store.search("编码", 10).unwrap().is_empty());

    let same = store.write(
        WriteOp::Note {
            title: "再记一次".to_owned(),
            summary: String::new(),
            body: "GBK".to_owned(),
            source_kind: "kind".to_owned(),
            source_ref: "file:2".to_owned(),
        },
        &WriteContext::kind(),
    );
    assert!(matches!(same, Err(MemoryError::Refused(_))));
}

#[test]
fn chinese_short_and_trigram_search_both_hit() {
    let (store, _dir, _) = open();
    let item = note(&store, "GBK CSV", "file:3");
    let short = store.search("编码", 10).unwrap();
    assert!(matches!(short.first(), Some(SearchHit::Memory(hit)) if hit.id == item.id));
    let trigram = store.search("探编码", 10).unwrap();
    assert!(matches!(trigram.first(), Some(SearchHit::Memory(hit)) if hit.id == item.id));

    store
        .write(
            WriteOp::IndexConversation {
                conversation_id: "conv-1".to_owned(),
                seq: 7,
                turn: 2,
                text: "上次我们讨论方案时说过编码先看。".to_owned(),
            },
            &WriteContext::user(),
        )
        .unwrap();
    let hit = store.search("讨论方案", 10).unwrap();
    assert!(hit.iter().any(|hit| matches!(hit, SearchHit::Conversation { conversation_id, seq, .. } if conversation_id == "conv-1" && *seq == 7)));
    // 同一 seq 重放不产生第二条。
    store
        .write(
            WriteOp::IndexConversation {
                conversation_id: "conv-1".to_owned(),
                seq: 7,
                turn: 2,
                text: "上次我们讨论方案时说过编码先看。".to_owned(),
            },
            &WriteContext::user(),
        )
        .unwrap();
    let hits = store.search("讨论方案", 10).unwrap();
    assert_eq!(hits.iter().filter(|hit| matches!(hit, SearchHit::Conversation { conversation_id, .. } if conversation_id == "conv-1")).count(), 1);
}

#[test]
fn dream_can_apply_notes_and_undo_skips_user_edits() {
    let (store, _dir, _) = open();
    let item = note(&store, "GBK CSV", "file:4");
    let run = DreamRunInput {
        id: "run-1".to_owned(),
        model: "test".to_owned(),
        started_at: 1,
        ended_at: 2,
        outcome: "done".to_owned(),
        report_json: "{}".to_owned(),
        usage_json: "{}".to_owned(),
    };
    let applied = store
        .write(
            WriteOp::DreamApply {
                run: run.clone(),
                changes: vec![DreamChangeInput {
                    memory_id: Some(item.id.clone()),
                    title: "GBK CSV（已合）".to_owned(),
                    summary: "合并后的摘要".to_owned(),
                    body: "sources/ 下有 GBK 的 CSV；先看编码。".to_owned(),
                    action: DreamAction::Merge,
                    before_revision: None,
                    dropped_sources: Vec::new(),
                    reason: "合并重复笔记".to_owned(),
                }],
            },
            &WriteContext::dream("run-1"),
        )
        .unwrap();
    assert_eq!(applied.dream_applied, 1);
    assert_eq!(store.item(&item.id).unwrap().unwrap().current_revision, 2);

    // 用户改过：整次撤销应跳过，不覆盖用户的话。
    store
        .write(
            WriteOp::Correct {
                id: item.id.clone(),
                title: "用户改过的".to_owned(),
                summary: "用户摘要".to_owned(),
                body: "用户改过的正文".to_owned(),
                reason: "user".to_owned(),
            },
            &WriteContext::user(),
        )
        .unwrap();
    let undo = store
        .write(
            WriteOp::DreamUndo {
                run_id: "run-1".to_owned(),
                only: None,
            },
            &WriteContext::dream("run-1"),
        )
        .unwrap();
    assert_eq!(undo.dream_applied, 0);
    assert_eq!(undo.dream_skipped, vec![item.id.clone()]);
    assert_eq!(store.item(&item.id).unwrap().unwrap().title, "用户改过的");

    // 没有用户改动时，撤销回到做梦前的正文。
    let second = note(&store, "另一条", "file:5");
    store
        .write(
            WriteOp::DreamApply {
                run: DreamRunInput {
                    id: "run-2".to_owned(),
                    ..run
                },
                changes: vec![DreamChangeInput {
                    memory_id: Some(second.id.clone()),
                    title: "改过".to_owned(),
                    summary: "改".to_owned(),
                    body: "改过正文".to_owned(),
                    action: DreamAction::Correct,
                    before_revision: None,
                    dropped_sources: Vec::new(),
                    reason: "dream".to_owned(),
                }],
            },
            &WriteContext::dream("run-2"),
        )
        .unwrap();
    let undo = store
        .write(
            WriteOp::DreamUndo {
                run_id: "run-2".to_owned(),
                only: None,
            },
            &WriteContext::dream("run-2"),
        )
        .unwrap();
    assert_eq!(undo.dream_applied, 1);
    assert_eq!(
        store.item(&second.id).unwrap().unwrap().body,
        "sources/ 下有 GBK 的 CSV；读之前先探编码。"
    );
}

#[test]
fn diary_search_hits_short_and_trigram_queries() {
    let (store, _dir, _) = open();
    store
        .write(
            WriteOp::Diary {
                text: "今天整理了编码问题，读文件前先探编码。".to_owned(),
                source_ref: "diary:1".to_owned(),
            },
            &WriteContext::kind(),
        )
        .unwrap();
    let short = store.search("编码", 10).unwrap();
    assert!(
        short
            .iter()
            .any(|hit| matches!(hit, SearchHit::Diary(entry) if entry.text.contains("编码")))
    );
    let trigram = store.search("编码问", 10).unwrap();
    assert!(trigram.iter().any(|hit| matches!(hit, SearchHit::Diary(_))));
}

#[test]
fn pin_keeps_note_in_view_and_creates_binding_entry() {
    let (store, _dir, _) = open();
    let item = note(&store, "GBK CSV", "file:pin");
    let pinned = store
        .write(
            WriteOp::Pin {
                id: item.id.clone(),
            },
            &WriteContext::user(),
        )
        .unwrap()
        .item
        .unwrap();
    assert_eq!(pinned.layer, Layer::Entry);
    assert_eq!(pinned.binding, Binding::Binding);
    let view = store.view().unwrap();
    assert!(
        view.notes
            .iter()
            .any(|note| note.id == item.id && note.status == "pinned" && note.pinned)
    );
    assert!(view.entries.iter().any(|entry| entry.id == pinned.id));
}

#[test]
fn dream_cannot_touch_about_you_or_entry() {
    let (store, _dir, _) = open();
    let about = remember(&store, "关于你");
    let note = note(&store, "笔记", "file:d");
    let entry = store
        .write(
            WriteOp::Pin {
                id: note.id.clone(),
            },
            &WriteContext::user(),
        )
        .unwrap()
        .item
        .unwrap();
    let run = DreamRunInput {
        id: "run-guard".to_owned(),
        model: "test".to_owned(),
        started_at: 1,
        ended_at: 2,
        outcome: "done".to_owned(),
        report_json: "{}".to_owned(),
        usage_json: "{}".to_owned(),
    };
    for target in [&about.id, &entry.id] {
        let result = store.write(
            WriteOp::DreamApply {
                run: run.clone(),
                changes: vec![DreamChangeInput {
                    memory_id: Some(target.clone()),
                    title: "改".to_owned(),
                    summary: "改".to_owned(),
                    body: "改".to_owned(),
                    action: DreamAction::Correct,
                    before_revision: None,
                    dropped_sources: Vec::new(),
                    reason: "dream".to_owned(),
                }],
            },
            &WriteContext::dream("run-guard"),
        );
        assert!(matches!(result, Err(MemoryError::Refused(_))));
    }
    assert_eq!(store.item(&about.id).unwrap().unwrap().title, "关于你");
    assert_eq!(store.item(&entry.id).unwrap().unwrap().title, "笔记");
}

#[test]
fn dream_run_id_and_note_targets_are_checked() {
    let (store, _dir, _) = open();
    let item = note(&store, "笔记", "file:run");
    let run = DreamRunInput {
        id: "run-check".to_owned(),
        model: "test".to_owned(),
        started_at: 1,
        ended_at: 2,
        outcome: "done".to_owned(),
        report_json: "{}".to_owned(),
        usage_json: "{}".to_owned(),
    };
    let mismatch = store.write(
        WriteOp::DreamApply {
            run: run.clone(),
            changes: vec![DreamChangeInput {
                memory_id: Some(item.id.clone()),
                title: "改".to_owned(),
                summary: "改".to_owned(),
                body: "改".to_owned(),
                action: DreamAction::Correct,
                before_revision: None,
                dropped_sources: Vec::new(),
                reason: "dream".to_owned(),
            }],
        },
        &WriteContext::dream("other-run"),
    );
    assert!(matches!(mismatch, Err(MemoryError::Refused(_))));
    assert_eq!(store.item(&item.id).unwrap().unwrap().title, "笔记");

    let undo_mismatch = store.write(
        WriteOp::DreamUndo {
            run_id: "run-check".to_owned(),
            only: None,
        },
        &WriteContext::dream("other-run"),
    );
    assert!(matches!(undo_mismatch, Err(MemoryError::Refused(_))));
}

#[test]
fn schema_version_is_three_after_schema_migration() {
    let (store, dir, _) = open();
    drop(store);
    let conn = rusqlite::Connection::open(dir.path().join("memory.sqlite")).unwrap();
    let value: String = conn
        .query_row(
            "SELECT value FROM kv WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(value, "3");
    let user_version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(user_version, 3);
}

#[test]
fn kind_can_write_note_diary_and_index_and_dream_can_apply() {
    let (store, _dir, _) = open();
    note(&store, "Kind 笔记", "file:actor");
    store
        .write(
            WriteOp::Diary {
                text: "日记".to_owned(),
                source_ref: "diary:actor".to_owned(),
            },
            &WriteContext::kind(),
        )
        .unwrap();
    store
        .write(
            WriteOp::IndexConversation {
                conversation_id: "conv".to_owned(),
                seq: 1,
                turn: 1,
                text: "索引".to_owned(),
            },
            &WriteContext::kind(),
        )
        .unwrap();
    let item = store
        .view()
        .unwrap()
        .notes
        .into_iter()
        .find(|item| item.title == "Kind 笔记")
        .unwrap();
    let run = DreamRunInput {
        id: "run-apply".to_owned(),
        model: "test".to_owned(),
        started_at: 1,
        ended_at: 2,
        outcome: "done".to_owned(),
        report_json: "{}".to_owned(),
        usage_json: "{}".to_owned(),
    };
    let applied = store.write(
        WriteOp::DreamApply {
            run,
            changes: vec![DreamChangeInput {
                memory_id: Some(item.id),
                title: "改".to_owned(),
                summary: "改".to_owned(),
                body: "改".to_owned(),
                action: DreamAction::Correct,
                before_revision: None,
                dropped_sources: Vec::new(),
                reason: "dream".to_owned(),
            }],
        },
        &WriteContext::dream("run-apply"),
    );
    assert!(applied.is_ok());
}

#[test]
fn dream_undo_only_one_change() {
    let (store, _dir, _) = open();
    let first = note(&store, "第一条", "file:u1");
    let second = note(&store, "第二条", "file:u2");
    let run = DreamRunInput {
        id: "run-only".to_owned(),
        model: "test".to_owned(),
        started_at: 1,
        ended_at: 2,
        outcome: "done".to_owned(),
        report_json: "{}".to_owned(),
        usage_json: "{}".to_owned(),
    };
    store
        .write(
            WriteOp::DreamApply {
                run,
                changes: vec![
                    DreamChangeInput {
                        memory_id: Some(first.id.clone()),
                        title: "改了第一条".to_owned(),
                        summary: "改".to_owned(),
                        body: "改".to_owned(),
                        action: DreamAction::Correct,
                        before_revision: None,
                        dropped_sources: Vec::new(),
                        reason: "dream".to_owned(),
                    },
                    DreamChangeInput {
                        memory_id: Some(second.id.clone()),
                        title: "改了第二条".to_owned(),
                        summary: "改".to_owned(),
                        body: "改".to_owned(),
                        action: DreamAction::Correct,
                        before_revision: None,
                        dropped_sources: Vec::new(),
                        reason: "dream".to_owned(),
                    },
                ],
            },
            &WriteContext::dream("run-only"),
        )
        .unwrap();
    let undo = store
        .write(
            WriteOp::DreamUndo {
                run_id: "run-only".to_owned(),
                only: Some(first.id.clone()),
            },
            &WriteContext::dream("run-only"),
        )
        .unwrap();
    assert_eq!(undo.dream_applied, 1);
    assert_eq!(store.item(&first.id).unwrap().unwrap().title, "第一条");
    assert_eq!(store.item(&second.id).unwrap().unwrap().title, "改了第二条");
}

#[test]
fn dream_settings_default_and_updates() {
    let (store, _dir, _) = open();
    let defaults = store.dream_settings().unwrap();
    assert!(defaults.enabled, "做梦默认开着");
    assert!(!defaults.permit, "观察许可默认没有");
    assert_eq!(defaults.interval_hours, 24);
    assert_eq!(defaults.min_events, 5);
    assert_eq!(defaults.last_success_at, 0);
    assert_eq!(defaults.last_read_seq, 0);

    let before = store.version().unwrap();
    let updated = store
        .update_dream_settings(&memory::types::DreamSettingsPatch {
            permit: Some(true),
            interval_hours: Some(12),
            last_success_at: Some(1234),
            ..Default::default()
        })
        .unwrap();
    assert!(updated.permit);
    assert_eq!(updated.interval_hours, 12);
    assert_eq!(updated.last_success_at, 1234);
    assert_eq!(updated.min_events, 5, "没给的项不动");
    assert!(store.version().unwrap() > before, "设置写入进版本");
    let again = store.dream_settings().unwrap();
    assert!(again.permit);
    assert_eq!(again.interval_hours, 12);
}

fn dream_apply_note(store: &MemoryStore, run_id: &str) -> memory::types::MemoryItem {
    store
        .write(
            WriteOp::DreamApply {
                run: DreamRunInput {
                    id: run_id.to_owned(),
                    model: "deepseek-flash".to_owned(),
                    started_at: 10,
                    ended_at: 20,
                    outcome: "running".to_owned(),
                    report_json: "{}".to_owned(),
                    usage_json: "{}".to_owned(),
                },
                changes: vec![DreamChangeInput {
                    memory_id: None,
                    title: "做梦新记".to_owned(),
                    summary: "整理".to_owned(),
                    body: "把两处笔记合并成这一条".to_owned(),
                    action: DreamAction::NewNote,
                    before_revision: None,
                    dropped_sources: Vec::new(),
                    reason: "重复".to_owned(),
                }],
            },
            &WriteContext::dream(run_id),
        )
        .unwrap()
        .item
        .unwrap()
}

#[test]
fn dream_run_is_finished_and_read_back() {
    let (store, _dir, _) = open();
    let note = dream_apply_note(&store, "run-read");
    store
        .finish_dream_run(
            "run-read",
            30,
            "done",
            r#"{"applied":1,"summary":"合并了一处"}"#,
            r#"{"inputTokens":10,"outputTokens":2}"#,
            "",
        )
        .unwrap();
    let run = store.dream_run("run-read").unwrap().expect("能按 id 读");
    assert_eq!(run.outcome, "done");
    assert_eq!(run.ended_at, 30);
    assert!(run.report_json.contains("合并了一处"));
    assert!(run.usage_json.contains("outputTokens"));
    assert_eq!(
        store
            .latest_dream_run()
            .unwrap()
            .map(|run| run.id)
            .as_deref(),
        Some("run-read")
    );
    let changes = store.dream_changes("run-read").unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].memory_id, note.id);
    assert_eq!(changes[0].after_revision, 1);
    assert_eq!(changes[0].action, "new_note");
    assert!(
        store
            .finish_dream_run("missing", 1, "done", "{}", "{}", "")
            .is_err()
    );
}

#[test]
fn user_can_undo_dream_by_run_without_dream_context() {
    let (store, _dir, _) = open();
    let note = dream_apply_note(&store, "run-user-undo");
    let undo = store
        .write(
            WriteOp::DreamUndo {
                run_id: "run-user-undo".to_owned(),
                only: None,
            },
            &WriteContext::user(),
        )
        .unwrap();
    assert_eq!(undo.dream_applied, 1, "用户能从页面整次撤销");
    assert!(store.item(&note.id).unwrap().is_none(), "新记的笔记被撤掉");
}

#[test]
fn revisions_record_who_changed_them() {
    let (store, _dir, _) = open();
    let edited = store
        .write(
            WriteOp::Note {
                title: "先探编码".to_owned(),
                summary: String::new(),
                body: "读之前先探编码".to_owned(),
                source_kind: "kind".to_owned(),
                source_ref: "kind:1".to_owned(),
            },
            &WriteContext::kind(),
        )
        .unwrap()
        .item
        .unwrap();
    assert_eq!(store.revisions(&edited.id).unwrap()[0].actor, "kind");

    store
        .write(
            WriteOp::Correct {
                id: edited.id.clone(),
                title: "先探编码".to_owned(),
                summary: String::new(),
                body: "读之前先探编码，GBK 也要先转".to_owned(),
                reason: "user".to_owned(),
            },
            &WriteContext::user(),
        )
        .unwrap();
    assert_eq!(
        store.revisions(&edited.id).unwrap().last().unwrap().actor,
        "user"
    );

    let blocked = store.write(
        WriteOp::DreamApply {
            run: DreamRunInput {
                id: "run-actor".to_owned(),
                model: "deepseek-flash".to_owned(),
                started_at: 1,
                ended_at: 2,
                outcome: "running".to_owned(),
                report_json: "{}".to_owned(),
                usage_json: "{}".to_owned(),
            },
            changes: vec![DreamChangeInput {
                memory_id: Some(edited.id.clone()),
                title: "先探编码".to_owned(),
                summary: String::new(),
                body: "读之前先探编码，GBK 也要先转，再核一遍".to_owned(),
                action: DreamAction::Correct,
                before_revision: None,
                dropped_sources: Vec::new(),
                reason: "dream".to_owned(),
            }],
        },
        &WriteContext::dream("run-actor"),
    );
    assert!(matches!(
        blocked,
        Err(MemoryError::DreamValidation(error)) if error.code == "user_edited"
    ));
    assert_eq!(
        store.revisions(&edited.id).unwrap().last().unwrap().actor,
        "user"
    );
    // 没被用户改过的笔记，做梦改了记 actor=dream。
    let untouched = note(&store, "没改过", "file:actor-2");
    let run = DreamRunInput {
        id: "run-actor-2".to_owned(),
        model: "deepseek-flash".to_owned(),
        started_at: 1,
        ended_at: 2,
        outcome: "running".to_owned(),
        report_json: "{}".to_owned(),
        usage_json: "{}".to_owned(),
    };
    store
        .write(
            WriteOp::DreamApply {
                run,
                changes: vec![DreamChangeInput {
                    memory_id: Some(untouched.id.clone()),
                    title: "没改过（dream）".to_owned(),
                    summary: String::new(),
                    body: "做梦补一句".to_owned(),
                    action: DreamAction::Correct,
                    before_revision: None,
                    dropped_sources: Vec::new(),
                    reason: "dream".to_owned(),
                }],
            },
            &WriteContext::dream("run-actor-2"),
        )
        .unwrap();
    assert_eq!(
        store
            .revisions(&untouched.id)
            .unwrap()
            .last()
            .unwrap()
            .actor,
        "dream"
    );
}

fn v2_database(dir: &TempDir) -> std::path::PathBuf {
    let path = dir.path().join("memory.sqlite");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE memory (
             id TEXT PRIMARY KEY, layer TEXT NOT NULL, binding TEXT NOT NULL,
             scope TEXT NOT NULL, project_id TEXT, role_id TEXT,
             title TEXT NOT NULL, summary TEXT NOT NULL, body TEXT NOT NULL,
             source_kind TEXT NOT NULL, source_ref TEXT NOT NULL,
             created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
             deleted_at INTEGER, purge_after INTEGER, status TEXT NOT NULL,
             current_revision INTEGER NOT NULL, pinned INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE memory_revision (
             id INTEGER PRIMARY KEY AUTOINCREMENT, memory_id TEXT NOT NULL,
             revision INTEGER NOT NULL, title TEXT NOT NULL, summary TEXT NOT NULL,
             body TEXT NOT NULL, source_kind TEXT NOT NULL, source_ref TEXT NOT NULL,
             reason TEXT NOT NULL, dream_run_id TEXT, undo_of INTEGER,
             actor TEXT NOT NULL DEFAULT 'system', created_at INTEGER NOT NULL,
             UNIQUE(memory_id, revision)
         );
         CREATE TABLE diary_entry (
             id TEXT PRIMARY KEY, day TEXT NOT NULL, seq INTEGER NOT NULL,
             text TEXT NOT NULL, source_ref TEXT NOT NULL, created_at INTEGER NOT NULL
         );
         CREATE VIRTUAL TABLE memory_fts USING fts5(
             kind, memory_id UNINDEXED, title, body, source_json UNINDEXED,
             tokenize='trigram'
         );",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO kv (key, value) VALUES ('schema_version', '2'), ('version', '0')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO memory (id, layer, binding, scope, title, summary, body, source_kind, source_ref, created_at, updated_at, status, current_revision, pinned)
         VALUES ('mem-old', 'about_you', 'binding', 'personal', '旧标题', '旧摘要', '旧正文 old-body', 'user', 'old:1', 111, 111, 'active', 1, 0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO memory_revision (memory_id, revision, title, summary, body, source_kind, source_ref, reason, dream_run_id, actor, created_at)
         VALUES ('mem-old', 1, '旧标题', '旧摘要', '旧正文 old-body', 'user', 'old:1', 'created', NULL, 'system', 111)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO diary_entry (id, day, seq, text, source_ref, created_at)
         VALUES ('diary-old', '1970-01-01', 1, '旧日记', 'diary:old', 111)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO memory_fts (kind, memory_id, title, body, source_json)
         VALUES ('about_you', 'mem-old', '旧标题', '旧正文 old-body', '{}')",
        [],
    )
    .unwrap();
    path
}

fn table_columns(conn: &rusqlite::Connection, table: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .unwrap();
    stmt.query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn v2_migrates_columns_sources_and_fts_with_backup_report() {
    let dir = tempfile::tempdir().unwrap();
    let path = v2_database(&dir);
    let store = MemoryStore::open(&path).unwrap();
    let report = store.migration_report().expect("迁移报告");
    assert_eq!((report.from_version, report.to_version), (2, 3));
    assert_eq!(report.missing_original, 1, "旧行没有原文，报告要写行数");
    let backup = report.backup.clone().expect("备份路径");
    assert!(backup.ends_with("memory.db.v2.bak"), "{backup}");
    assert!(std::path::Path::new(&backup).exists(), "迁移前备份要在");
    assert!(store.item("mem-old").unwrap().is_some(), "旧条目还在");
    assert!(store.keys("mem-old").unwrap().is_empty(), "旧数据没有钥匙");
    assert!(
        store.sources("mem-old").unwrap().is_empty(),
        "旧数据不插 source 行"
    );
    assert!(
        store
            .search("旧标题", 10)
            .unwrap()
            .iter()
            .any(|hit| matches!(hit, SearchHit::Memory(found) if found.id == "mem-old")),
        "FTS 重建后旧标题还能搜到"
    );
    drop(store);

    let conn = rusqlite::Connection::open(&path).unwrap();
    let user_version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(user_version, 3);
    for column in [
        "valid_from",
        "valid_until",
        "invalid_reason",
        "superseded_by",
        "possibly_stale",
    ] {
        assert!(
            table_columns(&conn, "memory").contains(&column.to_owned()),
            "{column}"
        );
        assert!(
            table_columns(&conn, "memory_revision").contains(&column.to_owned()),
            "{column} revision"
        );
    }
    for table in [
        "memory_key",
        "memory_source",
        "memory_relation",
        "memory_delivery",
        "memory_card",
    ] {
        let exists: Option<String> = conn
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?1",
                rusqlite::params![table],
                |row| row.get(0),
            )
            .optional()
            .unwrap();
        assert!(exists.is_some(), "{table} 要建出来");
    }
    assert!(table_columns(&conn, "memory_fts").contains(&"keys".to_owned()));
    assert_eq!(
        table_columns(&conn, "memory_card"),
        vec!["card_ref", "kind", "status", "payload_json"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    );
    let valid_from: i64 = conn
        .query_row(
            "SELECT valid_from FROM memory WHERE id = 'mem-old'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(valid_from, 111, "valid_from=created_at");
    let revision_valid_from: i64 = conn
        .query_row(
            "SELECT valid_from FROM memory_revision WHERE memory_id = 'mem-old'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(revision_valid_from, 111);
    let nulls: (Option<i64>, Option<String>, Option<String>, i64) = conn
        .query_row(
            "SELECT valid_until, invalid_reason, superseded_by, possibly_stale FROM memory WHERE id = 'mem-old'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(nulls, (None, None, None, 0));
    let key_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM memory_key", [], |row| row.get(0))
        .unwrap();
    let source_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM memory_source", [], |row| row.get(0))
        .unwrap();
    assert_eq!((key_rows, source_rows), (0, 0));

    // 二次迁移幂等：不重复写、不再出报告、备份不丢。
    let again = MemoryStore::open(&path).unwrap();
    assert!(again.migration_report().is_none());
    assert!(std::path::Path::new(&backup).exists());
    assert_eq!(again.item("mem-old").unwrap().unwrap().title, "旧标题");
    assert!(again.keys("mem-old").unwrap().is_empty());
}

#[test]
fn failed_migration_rolls_back_to_v2_and_leaves_backup() {
    let dir = tempfile::tempdir().unwrap();
    let path = v2_database(&dir);
    let result = MemoryStore::open_with_failed_migration_for_test(&path);
    assert!(
        matches!(result, Err(MemoryError::Migration(_))),
        "应该报迁移失败"
    );
    let conn = rusqlite::Connection::open(&path).unwrap();
    let schema: String = conn
        .query_row(
            "SELECT value FROM kv WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(schema, "2", "失败整事务回滚，库仍 v2");
    assert!(!table_columns(&conn, "memory").contains(&"valid_from".to_owned()));
    assert!(
        dir.path().join("memory.db.v2.bak").exists(),
        "失败也留着备份"
    );
    drop(conn);
    // 不自动恢复：下一次正常打开走真实迁移，而不是拿备份覆盖。
    let store = MemoryStore::open(&path).unwrap();
    assert_eq!(store.migration_report().unwrap().from_version, 2);
    assert_eq!(store.item("mem-old").unwrap().unwrap().title, "旧标题");
}

#[test]
fn keys_are_written_removed_and_searched_from_fts() {
    let (store, _dir, _) = open();
    let item = remember(&store, "回答先给结论");
    assert!(store.keys(&item.id).unwrap().is_empty(), "不从标题造钥匙");
    store
        .set_keys(
            &item.id,
            &[(
                memory::types::MemoryKeyKind::Keyword,
                "zzunique-key".to_owned(),
            )],
        )
        .unwrap();
    let keys = store.keys(&item.id).unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].value, "zzunique-key");
    let item_id = item.id.clone();
    let hits = store.search("zzunique-key", 10).unwrap();
    assert!(
        hits.iter()
            .any(|hit| matches!(hit, SearchHit::Memory(found) if found.id == item_id)),
        "{hits:?}"
    );
    store
        .set_keys(
            &item.id,
            &[(
                memory::types::MemoryKeyKind::Keyword,
                "other-key".to_owned(),
            )],
        )
        .unwrap();
    assert!(
        store.search("zzunique-key", 10).unwrap().is_empty(),
        "旧钥匙同事务删掉"
    );
    assert!(
        store
            .search("other-key", 10)
            .unwrap()
            .iter()
            .any(|hit| matches!(hit, SearchHit::Memory(found) if found.id == item.id)),
        "新钥匙要能搜到"
    );
    store.set_keys(&item.id, &[]).unwrap();
    assert!(store.keys(&item.id).unwrap().is_empty());
    assert!(store.search("other-key", 10).unwrap().is_empty());
}

#[test]
fn sources_are_explicit_and_title_does_not_create_keys() {
    let (store, _dir, _) = open();
    let item = remember(&store, "回答先给结论");
    assert!(
        store.search("回答先给结论", 10).unwrap().is_empty()
            || !store
                .keys(&item.id)
                .unwrap()
                .iter()
                .any(|key| key.value.contains("回答")),
        "不从标题造钥匙"
    );
    store
        .add_source(&item.id, "message", "root:3", Some("原话：回答先给结论"))
        .unwrap();
    let sources = store.sources(&item.id).unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].source_ref, "root:3");
    assert_eq!(sources[0].quote.as_deref(), Some("原话：回答先给结论"));
}

fn key(value: &str) -> memory::types::MemoryKey {
    memory::types::MemoryKey {
        key_no: 0,
        kind: memory::types::MemoryKeyKind::Keyword,
        value: value.to_owned(),
    }
}

fn remember_write(
    title: &str,
    body: &str,
    keys: Vec<memory::types::MemoryKey>,
    relation: Option<memory::types::RelationDecision>,
) -> memory::types::MemoryWrite {
    memory::types::MemoryWrite {
        project_id: None,
        op: WriteOp::Remember {
            title: title.to_owned(),
            summary: String::new(),
            body: body.to_owned(),
            source_kind: "user".to_owned(),
            source_ref: format!("seq:{title}"),
        },
        keys,
        relation,
        valid_from: None,
        source_quote: Some(body.to_owned()),
    }
}

/// 有候选未带 relation：不写；带 duplicate 只补 source。
#[test]
fn related_write_requires_decision_and_duplicate_adds_source_only() {
    let (store, _dir, _) = open();
    let old = remember(&store, "周报格式");
    store
        .set_keys(
            &old.id,
            &[(memory::types::MemoryKeyKind::Keyword, "周报".to_owned())],
        )
        .unwrap();
    let write = remember_write("周报", "周报按三段写", vec![key("周报")], None);
    match store
        .write_with_relation(write, &WriteContext::user())
        .unwrap_err()
    {
        memory::WriteError::RelationRequired { candidates } => {
            assert_eq!(candidates.len(), 1);
            assert_eq!(candidates[0].id, old.id);
        }
        other => panic!("应返回 relation_required：{other:?}"),
    }
    assert_eq!(store.view().unwrap().about_you.len(), 1, "未判关系不写");
    let write = remember_write(
        "周报",
        "周报按三段写",
        vec![key("周报")],
        Some(memory::types::RelationDecision::Duplicate {
            target: old.id.clone(),
        }),
    );
    let outcome = store
        .write_with_relation(write, &WriteContext::user())
        .unwrap();
    assert_eq!(outcome.duplicate_of.as_deref(), Some(old.id.as_str()));
    assert_eq!(store.view().unwrap().about_you.len(), 1, "重复不新增");
    assert_eq!(
        store.sources(&old.id).unwrap().len(),
        1,
        "补一条出处（原来没有）"
    );
}

#[test]
fn related_write_supplement_keeps_both_and_links() {
    let (store, _dir, _) = open();
    let old = remember(&store, "周报格式");
    store
        .set_keys(
            &old.id,
            &[(memory::types::MemoryKeyKind::Keyword, "周报".to_owned())],
        )
        .unwrap();
    let write = remember_write(
        "周报结尾",
        "周报最后写下一步",
        vec![key("周报")],
        Some(memory::types::RelationDecision::Supplement {
            target: old.id.clone(),
        }),
    );
    let outcome = store
        .write_with_relation(write, &WriteContext::user())
        .unwrap();
    let fresh = outcome.item.unwrap();
    assert_eq!(store.view().unwrap().about_you.len(), 2, "补充两条都有效");
    assert_eq!(outcome.related.as_deref(), Some(old.id.as_str()));
    assert_eq!(store.relations(&fresh.id).unwrap()[0].kind, "supplement");
}

#[test]
fn related_write_contradict_binding_needs_card_and_replaces_once() {
    let (store, _dir, _) = open();
    let old = remember(&store, "周报格式");
    store
        .set_keys(
            &old.id,
            &[(memory::types::MemoryKeyKind::Keyword, "周报".to_owned())],
        )
        .unwrap();
    let write = remember_write(
        "周报两段",
        "周报只写两段",
        vec![key("周报")],
        Some(memory::types::RelationDecision::Contradict {
            target: old.id.clone(),
            reason: "三段和两段不能同时成立".to_owned(),
        }),
    );
    let error = store
        .write_with_relation(write, &WriteContext::user())
        .unwrap_err();
    let memory::WriteError::NeedsCard {
        target,
        card,
        new_id,
    } = error
    else {
        panic!("应出替换卡：{error:?}");
    };
    assert_eq!(target, old.id);
    assert_eq!(card.kind, "replace");
    assert_eq!(card.status, "pending");
    // 用户没点之前旧的仍有效，新的是 Kind 笔记。
    assert!(
        store
            .item(&old.id)
            .unwrap()
            .unwrap()
            .invalid_reason
            .is_none()
    );
    assert_eq!(
        store.item(&new_id).unwrap().unwrap().binding,
        Binding::Fallible
    );
    let resolved = store
        .resolve_replace(&card.card_ref, true, &WriteContext::user())
        .unwrap();
    assert_eq!(resolved.status, "replaced");
    let old_after = store.item(&old.id).unwrap().unwrap();
    assert_eq!(old_after.invalid_reason.as_deref(), Some("replaced"));
    assert_eq!(old_after.superseded_by.as_deref(), Some(new_id.as_str()));
    let new_after = store.item(&new_id).unwrap().unwrap();
    assert_eq!(new_after.binding, Binding::Binding);
    assert!(
        store
            .revisions(&new_id)
            .unwrap()
            .last()
            .is_some_and(|revision| revision.actor == "user"),
        "新的变你定的"
    );
    assert_eq!(store.relations(&new_id).unwrap()[0].kind, "replaces");
    let again = store
        .resolve_replace(&card.card_ref, true, &WriteContext::user())
        .unwrap();
    assert_eq!(again.status, "replaced");
    assert_eq!(store.revisions(&new_id).unwrap().len(), 2, "点两次不重复写");
}

#[test]
fn related_write_contradict_fallible_invalidates_and_can_restore() {
    let (store, _dir, _) = open();
    let old = note(&store, "编码", "note:old");
    store
        .set_keys(
            &old.id,
            &[(memory::types::MemoryKeyKind::Keyword, "编码".to_owned())],
        )
        .unwrap();
    let write = memory::types::MemoryWrite {
        project_id: None,
        op: WriteOp::Note {
            title: "编码变了".to_owned(),
            summary: String::new(),
            body: "CSV 改成 UTF-8 了".to_owned(),
            source_kind: "kind".to_owned(),
            source_ref: "note:new".to_owned(),
        },
        keys: vec![key("编码")],
        relation: Some(memory::types::RelationDecision::Contradict {
            target: old.id.clone(),
            reason: "编码不能既是 GBK 又是 UTF-8".to_owned(),
        }),
        valid_from: None,
        source_quote: None,
    };
    let fresh = store
        .write_with_relation(write, &WriteContext::kind())
        .unwrap()
        .item
        .unwrap();
    let invalid = store.item(&old.id).unwrap().unwrap();
    assert_eq!(invalid.invalid_reason.as_deref(), Some("replaced"));
    assert_eq!(invalid.superseded_by.as_deref(), Some(fresh.id.as_str()));
    store
        .restore_invalid(&old.id, &WriteContext::user())
        .unwrap();
    let restored = store.item(&old.id).unwrap().unwrap();
    assert!(restored.invalid_reason.is_none());
    assert!(store.item(&fresh.id).unwrap().is_some(), "新条留着");
}

#[test]
fn about_draft_saves_with_user_actor_and_drops_without_writing() {
    let (store, _dir, _) = open();
    let first = remember(&store, "先给结论");
    let second = remember(&store, "用中文");
    let edits = vec![
        memory::types::AboutEdit {
            op: "replace".to_owned(),
            about_id: Some(first.id.clone()),
            old: Some(first.body.clone()),
            text: Some("回答先给结论，再给三条理由".to_owned()),
        },
        memory::types::AboutEdit {
            op: "delete".to_owned(),
            about_id: Some(second.id.clone()),
            old: Some(second.body.clone()),
            text: None,
        },
        memory::types::AboutEdit {
            op: "add".to_owned(),
            about_id: None,
            old: None,
            text: Some("测试只用 MiniMax 跑".to_owned()),
        },
    ];
    let quote = "简单的事短点说，测试以后只用 MiniMax 跑";
    let card = store.draft_about(quote, edits.clone()).unwrap();
    assert_eq!(card.kind, "about_draft");
    let saved = store
        .resolve_about_draft(&card.card_ref, true, &WriteContext::user())
        .unwrap();
    assert_eq!(saved.status, "saved");
    let about = store.view().unwrap().about_you;
    assert_eq!(about.len(), 2, "改一条、删一条、加一条");
    assert!(about.iter().any(|item| item.body == "测试只用 MiniMax 跑"));
    assert!(
        about
            .iter()
            .any(|item| item.body == "回答先给结论，再给三条理由")
    );
    let revisions = store.revisions(&first.id).unwrap();
    assert_eq!(
        revisions.last().unwrap().actor,
        "user",
        "保存按用户身份出新修订"
    );
    let sources = store.sources(&first.id).unwrap();
    assert!(
        sources
            .iter()
            .any(|source| source.quote.as_deref() == Some(quote))
    );
    let again = store
        .resolve_about_draft(&card.card_ref, true, &WriteContext::user())
        .unwrap();
    assert_eq!(again.status, "saved");
    assert_eq!(
        store.revisions(&first.id).unwrap().len(),
        revisions.len(),
        "点两次不重复写"
    );

    let third = remember(&store, "不用这条");
    let dropped = store
        .draft_about(
            quote,
            vec![memory::types::AboutEdit {
                op: "delete".to_owned(),
                about_id: Some(third.id.clone()),
                old: Some(third.body.clone()),
                text: None,
            }],
        )
        .unwrap();
    let dropped_card = store
        .resolve_about_draft(&dropped.card_ref, false, &WriteContext::user())
        .unwrap();
    assert_eq!(dropped_card.status, "dropped");
    assert_eq!(
        store.item(&third.id).unwrap().unwrap().status,
        "active",
        "不用的草稿不动「关于你」"
    );
}

fn dream_validation_run(id: &str) -> DreamRunInput {
    DreamRunInput {
        id: id.to_owned(),
        model: "test".to_owned(),
        started_at: 1,
        ended_at: 2,
        outcome: "running".to_owned(),
        report_json: "{}".to_owned(),
        usage_json: "{}".to_owned(),
    }
}

fn dream_validation_change(
    memory_id: Option<&str>,
    action: DreamAction,
    title: &str,
    body: &str,
    reason: &str,
) -> DreamChangeInput {
    DreamChangeInput {
        memory_id: memory_id.map(str::to_owned),
        title: title.to_owned(),
        summary: String::new(),
        body: body.to_owned(),
        action,
        reason: reason.to_owned(),
        before_revision: None,
        dropped_sources: Vec::new(),
    }
}

fn dream_validation_code(
    store: &MemoryStore,
    run_id: &str,
    changes: Vec<DreamChangeInput>,
) -> &'static str {
    match store.write(
        WriteOp::DreamApply {
            run: dream_validation_run(run_id),
            changes,
        },
        &WriteContext::dream(run_id),
    ) {
        Err(MemoryError::DreamValidation(error)) => error.code,
        other => panic!("{run_id}: 应当被做梦校验挡下：{other:?}"),
    }
}

#[test]
fn dream_validation_codes_cover_the_ten_rejections() {
    let (store, _dir, _) = open();
    let existing = note(&store, "旧笔记", "file:old");
    assert_eq!(
        dream_validation_code(
            &store,
            "v-missing",
            vec![dream_validation_change(
                Some("does-not-exist"),
                DreamAction::Correct,
                "改",
                "改",
                "reason",
            )]
        ),
        "target_missing"
    );
    assert_eq!(
        dream_validation_code(
            &store,
            "v-invalid-op",
            vec![dream_validation_change(
                None,
                DreamAction::Correct,
                "改",
                "改",
                "reason",
            )]
        ),
        "invalid_op"
    );
    assert_eq!(
        dream_validation_code(
            &store,
            "v-title",
            vec![dream_validation_change(
                None,
                DreamAction::NewNote,
                "旧笔记",
                "新正文",
                "reason",
            )]
        ),
        "title_collision"
    );
    assert_eq!(
        dream_validation_code(
            &store,
            "v-duplicate",
            vec![
                dream_validation_change(
                    Some(&existing.id),
                    DreamAction::Correct,
                    "第一改",
                    "第一改",
                    "reason",
                ),
                dream_validation_change(
                    Some(&existing.id),
                    DreamAction::Correct,
                    "第二改",
                    "第二改",
                    "reason",
                ),
            ]
        ),
        "duplicate_change"
    );
    assert_eq!(
        dream_validation_code(
            &store,
            "v-missing-reason",
            vec![dream_validation_change(
                Some(&existing.id),
                DreamAction::Correct,
                "改",
                "改",
                " ",
            )]
        ),
        "missing_reason"
    );
    assert_eq!(
        dream_validation_code(
            &store,
            "v-revision",
            vec![DreamChangeInput {
                before_revision: Some(99),
                ..dream_validation_change(
                    Some(&existing.id),
                    DreamAction::Correct,
                    "改",
                    "改",
                    "reason",
                )
            }]
        ),
        "revision_mismatch"
    );
    assert_eq!(
        dream_validation_code(
            &store,
            "v-unchanged",
            vec![DreamChangeInput {
                summary: "笔记摘要".to_owned(),
                ..dream_validation_change(
                    Some(&existing.id),
                    DreamAction::Correct,
                    "旧笔记",
                    "sources/ 下有 GBK 的 CSV；读之前先探编码。",
                    "reason",
                )
            }]
        ),
        "unchanged"
    );
    let sourced = store
        .write_with_relation(
            MemoryWrite {
                project_id: None,
                op: WriteOp::Note {
                    title: "有出处的笔记".to_owned(),
                    summary: "摘要".to_owned(),
                    body: "有出处正文".to_owned(),
                    source_kind: "kind".to_owned(),
                    source_ref: "file:sourced".to_owned(),
                },
                keys: vec![MemoryKey {
                    key_no: 0,
                    kind: memory::types::MemoryKeyKind::Keyword,
                    value: "出处".to_owned(),
                }],
                relation: None,
                valid_from: None,
                source_quote: None,
            },
            &WriteContext::kind(),
        )
        .unwrap()
        .item
        .unwrap();
    assert_eq!(
        dream_validation_code(
            &store,
            "v-dropped",
            vec![dream_validation_change(
                Some(&sourced.id),
                DreamAction::Retire,
                "",
                "",
                "过时了",
            )]
        ),
        "dropped_source"
    );

    // user_edited：用户改过的笔记，做梦不覆盖。
    store
        .write(
            WriteOp::Correct {
                id: existing.id.clone(),
                title: "用户改过".to_owned(),
                summary: String::new(),
                body: "用户改过的正文".to_owned(),
                reason: "user".to_owned(),
            },
            &WriteContext::user(),
        )
        .unwrap();
    assert_eq!(
        dream_validation_code(
            &store,
            "v-user-edited",
            vec![dream_validation_change(
                Some(&existing.id),
                DreamAction::Correct,
                "做梦改",
                "做梦正文",
                "reason",
            )]
        ),
        "user_edited"
    );

    // user_removed：用户删掉的笔记，做梦不写回。
    let removed = note(&store, "删掉的", "file:removed");
    store
        .write(
            WriteOp::Delete {
                id: removed.id.clone(),
                reason: "user".to_owned(),
            },
            &WriteContext::user(),
        )
        .unwrap();
    assert_eq!(
        dream_validation_code(
            &store,
            "v-user-removed",
            vec![dream_validation_change(
                Some(&removed.id),
                DreamAction::Correct,
                "写回",
                "写回正文",
                "reason",
            )]
        ),
        "user_removed"
    );
    // 换个新笔记把同样内容写回来也不行（去空白/大小写后比较）。
    assert_eq!(
        dream_validation_code(
            &store,
            "v-user-removed-new",
            vec![dream_validation_change(
                None,
                DreamAction::NewNote,
                " 删掉的 ",
                "sources/ 下有 GBK 的 CSV；读之前先探编码。",
                "reason",
            )]
        ),
        "user_removed"
    );
}

#[test]
fn search_request_merges_alternates_by_rrf_and_splits_two_tables() {
    let (store, _dir, _) = open();
    remember(&store, "周报按三段写");
    store
        .write(
            WriteOp::Note {
                title: "周报格式".to_owned(),
                summary: "适合周报".to_owned(),
                body: "周报只写两段".to_owned(),
                source_kind: "kind".to_owned(),
                source_ref: "file:rrf-note".to_owned(),
            },
            &WriteContext::kind(),
        )
        .unwrap();
    store
        .write(
            WriteOp::Diary {
                text: "周报三段要短".to_owned(),
                source_ref: "diary:rrf".to_owned(),
            },
            &WriteContext::kind(),
        )
        .unwrap();
    let response = store
        .search_request(SearchRequest {
            query: "三段".to_owned(),
            alternates: vec!["两段".to_owned()],
            limit: 10,
            conversation_id: None,
            conversation_last_seq: None,
        })
        .unwrap();
    assert!(
        response
            .originals
            .iter()
            .any(|hit| matches!(hit, SearchHit::Memory(item) if item.title.contains("周报"))),
        "原话/条目在 originals：{:?}",
        response.originals
    );
    assert!(
        response
            .derived
            .iter()
            .any(|hit| matches!(hit, SearchHit::Memory(item) if item.title == "周报格式")),
        "Kind 笔记在 derived：{:?}",
        response.derived
    );
    assert!(
        response
            .derived
            .iter()
            .any(|hit| matches!(hit, SearchHit::Diary(_))),
        "日记在 derived：{:?}",
        response.derived
    );
    // RRF 的同一路只出现一次，合并后不会重复。
    let mut keys = Vec::new();
    for hit in response.originals.iter().chain(response.derived.iter()) {
        keys.push(match hit {
            SearchHit::Memory(item) => item.id.clone(),
            SearchHit::Diary(entry) => entry.id.clone(),
            SearchHit::Conversation { seq, .. } => format!("conv-{seq}"),
        });
    }
    keys.sort();
    let unique = keys.clone();
    keys.dedup();
    assert_eq!(unique.len(), keys.len(), "命中不能重复");
}

#[test]
fn search_request_reports_the_four_gaps() {
    let (store, _dir, _) = open();
    // 没有证据：query 命中 0 条。
    let empty = store
        .search_request(SearchRequest {
            query: "完全不存在的词".to_owned(),
            alternates: Vec::new(),
            limit: 10,
            conversation_id: None,
            conversation_last_seq: None,
        })
        .unwrap();
    assert!(empty.gaps.contains(&SearchGap::NoRelevantEvidence));

    // 短查询走 LIKE 且截到 limit：覆盖不全 + 结果截断。
    for index in 0..3 {
        store
            .write(
                WriteOp::Note {
                    title: format!("ab-{index}"),
                    summary: String::new(),
                    body: "ab".to_owned(),
                    source_kind: "kind".to_owned(),
                    source_ref: format!("file:short-{index}"),
                },
                &WriteContext::kind(),
            )
            .unwrap();
    }
    let short = store
        .search_request(SearchRequest {
            query: "ab".to_owned(),
            alternates: Vec::new(),
            limit: 2,
            conversation_id: None,
            conversation_last_seq: None,
        })
        .unwrap();
    assert!(short.gaps.contains(&SearchGap::SourceCoverageIncomplete));
    assert!(short.gaps.contains(&SearchGap::ResultsTruncated));

    // 对话没进索引：last_seq 大于已索引 seq。
    store
        .write(
            WriteOp::IndexConversation {
                conversation_id: "conv-gap".to_owned(),
                seq: 1,
                turn: 1,
                text: "索引里的一句".to_owned(),
            },
            &WriteContext::user(),
        )
        .unwrap();
    let coverage = store
        .search_request(SearchRequest {
            query: "索引里的一句".to_owned(),
            alternates: Vec::new(),
            limit: 10,
            conversation_id: Some("conv-gap".to_owned()),
            conversation_last_seq: Some(2),
        })
        .unwrap();
    assert!(coverage.gaps.contains(&SearchGap::SourceCoverageIncomplete));
    let covered = store
        .search_request(SearchRequest {
            query: "索引里的一句".to_owned(),
            alternates: Vec::new(),
            limit: 10,
            conversation_id: Some("conv-gap".to_owned()),
            conversation_last_seq: Some(1),
        })
        .unwrap();
    assert!(!covered.gaps.contains(&SearchGap::SourceCoverageIncomplete));

    // 原始检索不可用：FTS 对含 NUL 的查询报错，不能假装「没搜到」。
    let unavailable = store
        .search_request(SearchRequest {
            query: "a\0b".to_owned(),
            alternates: Vec::new(),
            limit: 10,
            conversation_id: None,
            conversation_last_seq: None,
        })
        .unwrap();
    assert!(unavailable.gaps.contains(&SearchGap::RawSearchUnavailable));
}

#[test]
fn flashback_requires_an_entity_key_and_a_relation_bridge() {
    let (store, _dir, _) = open();
    let old = remember(&store, "旧项目 Linger 的判重规则");
    let related = store
        .write_with_relation(
            MemoryWrite {
                project_id: None,
                op: WriteOp::Note {
                    title: "Linger 后来改了".to_owned(),
                    summary: String::new(),
                    body: "后来按 url 判重".to_owned(),
                    source_kind: "kind".to_owned(),
                    source_ref: "file:flash-new".to_owned(),
                },
                keys: vec![MemoryKey {
                    key_no: 0,
                    kind: MemoryKeyKind::Entity,
                    value: "Linger".to_owned(),
                }],
                relation: Some(RelationDecision::Supplement {
                    target: old.id.clone(),
                }),
                valid_from: None,
                source_quote: None,
            },
            &WriteContext::kind(),
        )
        .unwrap()
        .item
        .unwrap();
    let bridges = store
        .flashback_bridges("你还记得 Linger 那个项目吗")
        .unwrap();
    assert_eq!(bridges.len(), 1, "有 key 有桥才送：{bridges:?}");
    assert_eq!(bridges[0].hit.id, related.id);
    assert_eq!(bridges[0].older.id, old.id);
    assert_eq!(bridges[0].relation, "supplement");

    // 同话题直接命中、没有 relation 不送。
    let direct = store
        .write_with_relation(
            MemoryWrite {
                project_id: None,
                op: WriteOp::Note {
                    title: "Linger 直接命中".to_owned(),
                    summary: String::new(),
                    body: "没有旧事".to_owned(),
                    source_kind: "kind".to_owned(),
                    source_ref: "file:flash-direct".to_owned(),
                },
                keys: vec![MemoryKey {
                    key_no: 0,
                    kind: MemoryKeyKind::Entity,
                    value: "Other".to_owned(),
                }],
                relation: None,
                valid_from: None,
                source_quote: None,
            },
            &WriteContext::kind(),
        )
        .unwrap()
        .item
        .unwrap();
    assert!(
        store
            .flashback_bridges("Other 这件事怎么样")
            .unwrap()
            .is_empty(),
        "无桥不送"
    );
    assert!(
        store
            .flashback_bridges("毫无关系的一句话")
            .unwrap()
            .is_empty()
    );
    assert_eq!(direct.layer, Layer::Note);
}

#[test]
fn project_memory_writes_and_reads_project_id() {
    let (store, dir, _) = open();
    let outcome = store
        .write_with_relation(
            MemoryWrite {
                project_id: Some("p1".to_owned()),
                op: WriteOp::Note {
                    title: "清河项目的一条".to_owned(),
                    summary: String::new(),
                    body: "只属于这个项目".to_owned(),
                    source_kind: "kind".to_owned(),
                    source_ref: "turn:1".to_owned(),
                },
                keys: Vec::new(),
                relation: None,
                valid_from: None,
                source_quote: None,
            },
            &WriteContext::kind(),
        )
        .unwrap();
    let item = outcome.item.expect("写入条目");
    assert_eq!(item.project_id.as_deref(), Some("p1"));
    assert_eq!(
        item.scope,
        Scope::Personal,
        "笔记是个人范围，项目 id 只当标签"
    );
    let read = store.item(&item.id).unwrap().unwrap();
    assert_eq!(read.project_id.as_deref(), Some("p1"));
    assert_eq!(read.scope, Scope::Personal);
    let view = store.view().unwrap();
    assert_eq!(
        view.notes
            .iter()
            .find(|note| note.id == item.id)
            .unwrap()
            .project_id
            .as_deref(),
        Some("p1")
    );

    // 用户说「记住」并点了项目：remember 仍是项目范围，行为不变。
    let remembered = store
        .write_with_relation(
            MemoryWrite {
                project_id: Some("p1".to_owned()),
                op: WriteOp::Remember {
                    title: "项目的硬约束".to_owned(),
                    summary: String::new(),
                    body: "这个项目只读".to_owned(),
                    source_kind: "user".to_owned(),
                    source_ref: "u-project".to_owned(),
                },
                keys: Vec::new(),
                relation: None,
                valid_from: None,
                source_quote: None,
            },
            &WriteContext::user(),
        )
        .unwrap()
        .item
        .unwrap();
    assert_eq!(remembered.scope, Scope::Project);

    // 旧数据把笔记存成 project 范围：读时按「个人 + 项目标签」解释，不改库。
    let conn = rusqlite::Connection::open(dir.path().join("memory.sqlite")).unwrap();
    conn.execute(
        "UPDATE memory SET scope = 'project' WHERE id = ?1",
        [&item.id],
    )
    .unwrap();
    drop(conn);
    let legacy = store.item(&item.id).unwrap().unwrap();
    assert_eq!(legacy.scope, Scope::Project, "库里的旧事实原样保留");
    assert_eq!(legacy.effective_scope(), Scope::Personal);
    assert_eq!(legacy.project_id.as_deref(), Some("p1"));
}

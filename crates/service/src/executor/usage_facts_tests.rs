//! 压缩/总结的用量落盘后如何叫醒任务头部：只按持久事实，不凭回执。

use super::*;
use model::Usage;
use session::{SessionStore, ShadowedRange};

fn runtime() -> (tempfile::TempDir, Arc<TaskRuntime>) {
    let directory = tempfile::tempdir().unwrap();
    let options = RootSessionOptions {
        projects: None,
        data_dir: directory.path().to_path_buf(),
        cwd: directory.path().to_path_buf(),
        model: model::DeepSeekConfig {
            provider: "deepseek".to_owned(),
            base_url: "http://127.0.0.1:1".to_owned(),
            model: "deepseek-flash".to_owned(),
            max_tokens: 2048,
            context_window: model::DEFAULT_CONTEXT_WINDOW,
            effort: model::Effort::new("high"),
            tool_update: None,
            supports_images: false,
        },
        config: agent::AgentConfig::default(),
        credentials: None,
        identity: None,
        model_factory: None,
        append_hook_factory: None,
        keyring_changed: None,
        actions: Arc::new(crate::actions::ActionRegistry::empty()),
        exa_base_url: None,
        web_listen: None,
        task_runtime: None,
    };
    let runtime = TaskRuntime::new(
        &options,
        Arc::new(crate::model_settings_cache::ModelSettingsCache::new()),
        Arc::new(Mutex::new(None)),
        Weak::new(),
        None,
    )
    .unwrap();
    (directory, Arc::new(runtime))
}

fn draft(cwd: PathBuf) -> NewTask {
    NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: "压缩用量".to_owned(),
        requirement: "做".to_owned(),
        dod: "做完".to_owned(),
        cwd,
        conversation: ConversationId::new("kind-usage-notice"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools: Vec::new(),
        flow: None,
    }
}

fn summary(compaction_id: &str, usage: Option<Usage>) -> session::EventKind {
    session::EventKind::CompactionSummary {
        compaction_id: compaction_id.to_owned(),
        source_command_id: None,
        summary: vec![ContentBlock::text("摘要")],
        raw_output: vec![ContentBlock::text("摘要")],
        llm_stream_call: true,
        shadowed_range: ShadowedRange { start: 0, end: 0 },
        shadowed_seqs: Vec::new(),
        shadowed_token_count: 0,
        provider: "deepseek".to_owned(),
        model: "deepseek-flash".to_owned(),
        connection: None,
        max_tokens: None,
        usage,
        context: None,
    }
}

fn compaction_start(compaction_id: &str) -> session::EventKind {
    session::EventKind::CompactionStart {
        compaction_id: compaction_id.to_owned(),
        source_command_id: None,
        turn: None,
    }
}

fn compaction_end(compaction_id: &str) -> session::EventKind {
    session::EventKind::CompactionEnd {
        compaction_id: compaction_id.to_owned(),
        source_command_id: None,
        turn: None,
        error: None,
    }
}

fn usage() -> Usage {
    Usage {
        input_tokens: Some(10),
        output_tokens: Some(2),
        reasoning_tokens: None,
        cache_read_input_tokens: None,
        cache_creation_input_tokens: None,
    }
}

fn window(compaction_id: &str, start_seq: u64, end_seq: u64) -> CompactionWindow {
    CompactionWindow {
        compaction_id: compaction_id.to_owned(),
        start_seq,
        end_seq,
    }
}

/// 带用量的摘要落盘才叫醒；没有用量的（失败/没写）不动已显示的价格。
/// 用量要落在同一 compaction_id 这次事务固定的区间里，别的压缩的用量不算。
#[test]
fn only_a_persisted_summary_with_usage_wakes_the_task() {
    let (directory, runtime) = runtime();
    let task = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), 1_800_000_000_000)
        .expect("建任务");
    let mut session = SessionStore::create(directory.path(), directory.path()).expect("建会话");
    let session_id = session.id().clone();
    session
        .append(&[
            compaction_start("compaction-no-usage"),
            summary("compaction-no-usage", None),
            compaction_end("compaction-no-usage"),
        ])
        .expect("写无用量摘要");
    let mut changed = runtime.subscribe_task_changed();

    runtime.notify_compaction_usage_window(
        &task.id,
        &session_id,
        &window("compaction-no-usage", 1, 3),
    );
    assert!(
        changed.try_recv().is_err(),
        "没有用量的摘要不改已显示的价格"
    );

    session
        .append(&[
            compaction_start("compaction-ok"),
            summary("compaction-ok", Some(usage())),
            compaction_end("compaction-ok"),
        ])
        .expect("写摘要");

    runtime.notify_compaction_usage_window(
        &task.id,
        &session_id,
        &window("compaction-no-usage", 1, 3),
    );
    assert!(
        changed.try_recv().is_err(),
        "另一次压缩的用量不能算到这次头上"
    );

    runtime.notify_compaction_usage_window(&task.id, &session_id, &window("compaction-ok", 4, 6));
    assert_eq!(
        changed.try_recv().expect("摘要有用量，要叫醒"),
        task.id.as_str()
    );
    assert!(changed.try_recv().is_err(), "同一笔用量只叫醒一次，不连发");
}

fn background_usage() -> session::EventKind {
    session::EventKind::BackgroundUsage {
        purpose: "compaction".to_owned(),
        connection: "deepseek".to_owned(),
        model: "deepseek-flash".to_owned(),
        effort: None,
        usage: usage(),
    }
}

fn compaction_end_error(compaction_id: &str) -> session::EventKind {
    session::EventKind::CompactionEnd {
        compaction_id: compaction_id.to_owned(),
        source_command_id: None,
        turn: None,
        error: Some("替换被拒".to_owned()),
    }
}

/// 失败的压缩也走同一事务区间：摘要请求失败前的后台用量已在区间里，就按它叫醒一次；
/// 区间之外的用量不算（这里那条写在 start 之前）。
#[test]
fn failed_compaction_still_wakes_once_for_usage_inside_its_range() {
    let (directory, runtime) = runtime();
    let task = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), 1_800_000_000_000)
        .expect("建任务");
    let mut session = SessionStore::create(directory.path(), directory.path()).expect("建会话");
    let session_id = session.id().clone();
    session
        .append(&[background_usage()])
        .expect("先写一条区间外的用量");
    session
        .append(&[
            compaction_start("compaction-failed"),
            background_usage(),
            compaction_end_error("compaction-failed"),
        ])
        .expect("写失败压缩");
    let mut changed = runtime.subscribe_task_changed();

    runtime.notify_compaction_usage_window(
        &task.id,
        &session_id,
        &window("compaction-failed", 2, 4),
    );
    assert_eq!(
        changed.try_recv().expect("失败前已入账的用量要叫醒"),
        task.id.as_str()
    );
    assert!(changed.try_recv().is_err(), "只发一次");
}

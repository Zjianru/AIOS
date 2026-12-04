//! 用量等待只读事实和席位满时的泵睡眠。

use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};

use super::*;
use crate::root::RootSessionOptions;
use model::{DEFAULT_CONTEXT_WINDOW, Effort};

const T0: i64 = 1_800_000_000_000;

fn runtime() -> (tempfile::TempDir, Arc<TaskRuntime>) {
    let (directory, runtime, _events) = runtime_with_events(None);
    (directory, runtime)
}

/// 带「红线提醒事件」发送端的运行时（测试里订阅合成事件用）。
fn runtime_with_events(
    events: Option<tokio::sync::broadcast::Sender<ServiceEvent>>,
) -> (
    tempfile::TempDir,
    Arc<TaskRuntime>,
    Option<tokio::sync::broadcast::Receiver<ServiceEvent>>,
) {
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
            context_window: DEFAULT_CONTEXT_WINDOW,
            effort: Effort::new("high"),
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
    let receiver = events
        .as_ref()
        .map(tokio::sync::broadcast::Sender::subscribe);
    let runtime = TaskRuntime::new(
        &options,
        Arc::new(crate::model_settings_cache::ModelSettingsCache::new()),
        Arc::new(Mutex::new(None)),
        Weak::new(),
        events,
    )
    .unwrap();
    (directory, Arc::new(runtime), receiver)
}

fn draft(cwd: PathBuf) -> NewTask {
    NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: "用量等待".to_owned(),
        requirement: "等恢复".to_owned(),
        dod: "接着做".to_owned(),
        cwd,
        conversation: ConversationId::new("kind-usage-wait"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools: Vec::new(),
        flow: None,
    }
}

#[test]
fn wait_fact_lives_while_the_resume_effect_is_pending() {
    let (directory, runtime) = runtime();
    let task = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), T0)
        .unwrap();
    let launch = runtime
        .store
        .claim_effect(EffectKind::Launch, T0)
        .unwrap()
        .unwrap();
    runtime.store.complete_effect(&launch).unwrap();
    let attempt = runtime.store.begin_attempt(&task.id, T0 + 1).unwrap();
    let resume_at = T0 + 40_000;
    runtime
        .store
        .begin_usage_wait(&task.id, attempt, resume_at, "deepseek", T0 + 2)
        .unwrap();
    let stored = runtime.store.task(&task.id).unwrap().unwrap();
    assert_eq!(
        runtime.task_usage_wait(&stored),
        Some(crate::protocol::TaskReadUsageWait {
            resume_at,
            connection: "deepseek".to_owned(),
        })
    );
    let stored = runtime.store.task(&task.id).unwrap().unwrap();
    assert_eq!(stored.reports.len(), 1, "保留一条 waiting 报告");
    assert_eq!(stored.reports[0].state, ReportState::Waiting);
}

#[test]
fn full_seats_keep_the_usage_due_out_of_the_sleep_time() {
    let (directory, runtime) = runtime();
    let task = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), T0)
        .unwrap();
    let launch = runtime
        .store
        .claim_effect(EffectKind::Launch, T0)
        .unwrap()
        .unwrap();
    runtime.store.complete_effect(&launch).unwrap();
    let attempt = runtime.store.begin_attempt(&task.id, T0 + 1).unwrap();
    let resume_at = T0 + 40_000;
    runtime
        .store
        .begin_usage_wait(&task.id, attempt, resume_at, "deepseek", T0 + 2)
        .unwrap();

    runtime.set_exec_seats(1);
    assert_eq!(runtime.next_wake_at(), Some(resume_at));
    runtime.set_exec_seats(0);
    assert_eq!(
        runtime.next_wake_at(),
        None,
        "席位满时不能把 UsageResume 的 due 当可醒时间，否则会空转"
    );
    runtime.set_exec_seats(1);
    assert_eq!(runtime.next_wake_at(), Some(resume_at));
    runtime.set_exec_paused(true);
    assert_eq!(runtime.next_wake_at(), None, "全局暂停时不醒");
    runtime.set_exec_paused(false);
    assert_eq!(runtime.next_wake_at(), Some(resume_at));
}

#[test]
fn turn_ended_with_long_429_creates_the_wait_without_relay_or_host() {
    let (directory, runtime) = runtime();
    let task = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), T0)
        .unwrap();
    let launch = runtime
        .store
        .claim_effect(EffectKind::Launch, T0)
        .unwrap()
        .unwrap();
    runtime.store.complete_effect(&launch).unwrap();
    let attempt = runtime.store.begin_attempt(&task.id, T0 + 1).unwrap();
    let resume_at = T0 + 40_000;
    let conversation = session::SessionId::generate();
    let outcome = agent::TurnOutcome::Error {
        code: "RATE_LIMIT".to_owned(),
        message: "限流".to_owned(),
        resume_at_ms: Some(resume_at),
    };
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        runtime
            .turn_ended(&task.id, attempt, &conversation, outcome)
            .await;
    });
    let stored = runtime.store.task(&task.id).unwrap().unwrap();
    assert_eq!(
        stored.latest_attempt().and_then(|attempt| attempt.end),
        Some(AttemptEnd::Deferred)
    );
    assert_eq!(stored.reports.len(), 1, "保留一条 waiting 报告");
    assert_eq!(stored.reports[0].state, ReportState::Waiting);
    assert_eq!(
        runtime.task_usage_wait(&stored),
        Some(crate::protocol::TaskReadUsageWait {
            resume_at,
            connection: "deepseek".to_owned(),
        })
    );
    assert_eq!(
        runtime.store.next_effect_due_of(EffectKind::Relay).unwrap(),
        None,
        "等待事实不能排 relay"
    );
}

#[tokio::test]
async fn due_resume_without_a_session_completes_the_effect_and_keeps_the_wait_facts() {
    let (directory, runtime) = runtime();
    let task = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), T0)
        .unwrap();
    let launch = runtime
        .store
        .claim_effect(EffectKind::Launch, T0)
        .unwrap()
        .unwrap();
    runtime.store.complete_effect(&launch).unwrap();
    let attempt = runtime.store.begin_attempt(&task.id, T0 + 1).unwrap();
    let resume_at = T0 + 40_000;
    runtime
        .store
        .begin_usage_wait(&task.id, attempt, resume_at, "deepseek", T0 + 2)
        .unwrap();
    let claim = runtime
        .store
        .claim_effect(EffectKind::UsageResume, resume_at)
        .unwrap()
        .expect("到点效果");
    runtime.deliver_usage_resume(claim).await;
    let stored = runtime.store.task(&task.id).unwrap().unwrap();
    assert_eq!(
        stored.latest_attempt().and_then(|attempt| attempt.end),
        Some(AttemptEnd::Deferred),
        "接不上会话不改写 Deferred"
    );
    assert_eq!(stored.reports.len(), 1, "等待报告还在");
    let key = format!("usage-resume:{}:{}", task.id, attempt.0);
    assert!(
        runtime
            .store
            .pending_effect(EffectKind::UsageResume, &key)
            .unwrap()
            .is_none(),
        "NoSession 后效果收掉，不无限重试"
    );
}

#[tokio::test]
async fn due_resume_with_a_missing_package_ends_the_new_attempt_and_completes_the_effect() {
    let (directory, runtime) = runtime();
    let task = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), T0)
        .unwrap();
    let launch = runtime
        .store
        .claim_effect(EffectKind::Launch, T0)
        .unwrap()
        .unwrap();
    runtime.store.complete_effect(&launch).unwrap();
    let conversation = session::SessionId::generate();
    let attempt = runtime
        .store
        .begin_attempt_with(&task.id, T0 + 1, AttemptTrigger::Launch, Vec::new())
        .unwrap();
    runtime
        .store
        .attach_session(
            &task.id,
            attempt,
            ConversationId::new(conversation.as_str()),
        )
        .unwrap();
    let resume_at = T0 + 40_000;
    runtime
        .store
        .begin_usage_wait(&task.id, attempt, resume_at, "deepseek", T0 + 2)
        .unwrap();
    runtime
        .store
        .record_package_check(&task.id, vec![MissingItem::new("缺执行目录").unwrap()])
        .unwrap();
    let claim = runtime
        .store
        .claim_effect(EffectKind::UsageResume, resume_at)
        .unwrap()
        .expect("到点效果");
    runtime.deliver_usage_resume(claim).await;
    let stored = runtime.store.task(&task.id).unwrap().unwrap();
    let latest = stored.latest_attempt().unwrap();
    assert_eq!(
        latest.end,
        Some(AttemptEnd::NotOpened),
        "缺项的新 Attempt 要收尾"
    );
    assert!(!stored.missing.is_empty());
    let key = format!("usage-resume:{}:{}", task.id, attempt.0);
    assert!(
        runtime
            .store
            .pending_effect(EffectKind::UsageResume, &key)
            .unwrap()
            .is_none(),
        "PackageMissing 后效果收掉"
    );
}

/// 建一张两层图：根任务有硬期限（已过），子任务按数量给；返回根和子任务。
fn red_line_graph(
    runtime: &Arc<TaskRuntime>,
    cwd: &std::path::Path,
    children: usize,
) -> (tasks::Task, Vec<tasks::Task>) {
    // 建图至少要两项；只想用第一个子任务也给两项。
    let subtasks = (0..children.max(2))
        .map(|_| tasks::NewSubtask {
            task: draft(cwd.to_path_buf()),
            policy: tasks::TaskPolicy {
                write_scope: None,
                worktree: false,
                bash: false,
            },
            after: Vec::new(),
            milestone: false,
            program_gate: Vec::new(),
        })
        .collect();
    let root = runtime
        .store
        .create_graph(
            tasks::NewGraph {
                root: draft(cwd.to_path_buf()),
                subtasks,
            },
            T0,
        )
        .unwrap();
    runtime
        .store
        .update_red_line(&root.id, |line| line.deadline_at = Some(T0 + 1_000))
        .unwrap();
    let children = runtime.store.children(&root.id).unwrap();
    (runtime.store.task(&root.id).unwrap().unwrap(), children)
}

fn waiting_child(runtime: &Arc<TaskRuntime>, child: &tasks::Task) -> tasks::AttemptId {
    let attempt = runtime.store.begin_attempt(&child.id, T0 + 1).unwrap();
    runtime
        .store
        .begin_usage_wait(&child.id, attempt, T0 + 40_000, "deepseek", T0 + 2)
        .unwrap();
    attempt
}

/// 子任务真在等用量时，总任务的线照常暂停；等着的那个不被误停、效果留着。
#[tokio::test]
async fn red_line_pauses_while_a_member_truly_waits_for_usage() {
    let (directory, runtime) = runtime();
    let (root, children) = red_line_graph(&runtime, directory.path(), 1);
    let child = &children[0];
    let attempt = waiting_child(&runtime, child);
    let waiting = runtime.store.task(&child.id).unwrap().unwrap();
    assert!(
        runtime.task_usage_wait(&waiting).is_some(),
        "等待事实读得回"
    );

    runtime.check_red_lines_for_test(T0 + 5_000).await;

    let root = runtime.store.task(&root.id).unwrap().unwrap();
    assert_eq!(
        root.red_line
            .paused
            .as_ref()
            .map(|pause| pause.cause.as_str()),
        Some("deadline"),
        "真在等用量的成员不能挡住总任务的时间线"
    );
    let child = runtime.store.task(&child.id).unwrap().unwrap();
    let latest = child.latest_attempt().unwrap();
    assert_eq!(
        latest.end,
        Some(AttemptEnd::Deferred),
        "Deferred 事实不改写"
    );
    assert!(latest.stops.is_empty(), "真在等的成员不被误停");
    let key = format!("usage-resume:{}:{}", child.id, attempt.0);
    assert!(
        runtime
            .store
            .pending_effect(EffectKind::UsageResume, &key)
            .unwrap()
            .is_some(),
        "等待效果留着，到点照常续跑"
    );
}

/// 只跳过真在等的那个成员：组里另一个成员照常进「要停」名单。
#[tokio::test]
async fn only_the_truly_waiting_member_is_skipped_when_the_line_pauses() {
    let (directory, runtime) = runtime();
    let (root, children) = red_line_graph(&runtime, directory.path(), 2);
    let (waiting, running) = (&children[0], &children[1]);
    waiting_child(&runtime, waiting);
    runtime.store.begin_attempt(&running.id, T0 + 1).unwrap();
    let waiting = runtime.store.task(&waiting.id).unwrap().unwrap();
    let running = runtime.store.task(&running.id).unwrap().unwrap();
    let members = vec![&waiting, &running];
    let to_stop = runtime.members_to_stop(&members);
    assert_eq!(to_stop.len(), 1, "只跳过一个");
    assert_eq!(to_stop[0].id, running.id, "真在等的跳过，其余照常停");
    drop(root);
}

/// 用户停了（stops + 效果删掉）或效果已经删掉：都不算在等，线照常暂停、usageWait 也不再报。
#[tokio::test]
async fn stopped_or_cleared_usage_wait_no_longer_blocks_the_line() {
    let (directory, first_runtime) = runtime();
    let (root, children) = red_line_graph(&first_runtime, directory.path(), 1);
    let child = &children[0];
    let attempt = waiting_child(&first_runtime, child);
    first_runtime
        .store
        .stop_usage_wait(&child.id, attempt, T0 + 3)
        .unwrap();
    let stopped = first_runtime.store.task(&child.id).unwrap().unwrap();
    assert!(!stopped.is_usage_waiting(), "stops 之后不在等");
    assert!(
        first_runtime.task_usage_wait(&stopped).is_none(),
        "usageWait 事实收掉"
    );

    first_runtime.check_red_lines_for_test(T0 + 5_000).await;
    let root = first_runtime.store.task(&root.id).unwrap().unwrap();
    assert!(
        root.red_line.paused.is_some(),
        "被停掉的等待不再挡住总任务的线"
    );

    // 另一种：效果被提前继续删掉，但 stops 还没写。
    let (directory2, runtime2) = runtime();
    let (root2, children2) = red_line_graph(&runtime2, directory2.path(), 1);
    waiting_child(&runtime2, &children2[0]);
    runtime2.store.clear_usage_wait(&children2[0].id).unwrap();
    runtime2.check_red_lines_for_test(T0 + 5_000).await;
    let root2 = runtime2.store.task(&root2.id).unwrap().unwrap();
    assert!(
        root2.red_line.paused.is_some(),
        "效果已删的等待不再挡住总任务的线"
    );
}

/// D156：越过阈值只发一次「只要知道」，且只有总任务开了提醒才发。
#[tokio::test]
async fn red_line_notice_fires_once_only_when_notify_is_on() {
    let (directory, runtime, mut events) =
        runtime_with_events(Some(tokio::sync::broadcast::channel(16).0));
    let mut events = events.take().expect("订阅红线提醒事件");

    // 没开提醒：越过阈值什么都不发。
    let quiet = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), T0)
        .unwrap();
    runtime
        .store
        .update_red_line(&quiet.id, |line| line.deadline_at = Some(T0 + 20_000))
        .unwrap();
    runtime.check_red_lines_for_test(T0 + 5_000).await;
    assert!(
        events.try_recv().is_err(),
        "总任务没开提醒时越过阈值不发提醒"
    );

    // 开了提醒：越过黄点发一条；同一次越过再检查也不重复发。
    let notify = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), T0)
        .unwrap();
    runtime
        .store
        .update_red_line(&notify.id, |line| {
            line.deadline_at = Some(T0 + 20_000);
            line.yellow_pct = Some(1);
            line.red_pct = Some(99);
            line.notify = Some(true);
        })
        .unwrap();
    runtime.check_red_lines_for_test(T0 + 5_000).await;
    let event = events.try_recv().expect("开提醒后要有提醒事件");
    assert_eq!(event.event_type, "task/red-line-notice");
    assert_eq!(event.data["taskId"], notify.id.as_str());
    assert!(
        event.data["text"]
            .as_str()
            .is_some_and(|text| text.contains("越过黄点")),
        "{:?}",
        event.data
    );
    runtime.check_red_lines_for_test(T0 + 6_000).await;
    assert!(events.try_recv().is_err(), "同一次越过只发一条，不重复");
}

/// 提前接着做打不开（这里用没有席位）时，用量等待必须原样留着；不能先删效果再报接不上。
#[tokio::test]
async fn early_continue_that_cannot_open_keeps_the_usage_wait() {
    let (directory, runtime) = runtime();
    let task = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), T0)
        .unwrap();
    let launch = runtime
        .store
        .claim_effect(EffectKind::Launch, T0)
        .unwrap()
        .unwrap();
    runtime.store.complete_effect(&launch).unwrap();
    let conversation = session::SessionId::generate();
    let attempt = runtime
        .store
        .begin_attempt_with(&task.id, T0 + 1, AttemptTrigger::Launch, Vec::new())
        .unwrap();
    runtime
        .store
        .attach_session(
            &task.id,
            attempt,
            ConversationId::new(conversation.as_str()),
        )
        .unwrap();
    runtime
        .store
        .begin_usage_wait(&task.id, attempt, T0 + 40_000, "deepseek", T0 + 2)
        .unwrap();
    runtime.set_exec_seats(0);
    // 占掉 person 多出来的那 1 个席，提前接着做就落到 Later（不走到开会话）。
    runtime
        .slots
        .lock()
        .expect("席位表锁被毒化")
        .reserve("other", SlotKind::Person, &[], 0)
        .expect("占掉额外席");

    let error = runtime
        .continue_task(
            TaskContinueRequest {
                task_id: task.id.as_str().to_owned(),
                note: None,
            },
            false,
        )
        .await
        .expect_err("席位满时接不上");
    assert!(error.contains("没有空位"), "{error}");

    let stored = runtime.store.task(&task.id).unwrap().unwrap();
    assert!(stored.is_usage_waiting(), "等待事实还在");
    assert!(
        runtime.task_usage_wait(&stored).is_some(),
        "卡上那行等待不能消失"
    );
    let key = format!("usage-resume:{}:{}", task.id, attempt.0);
    assert!(
        runtime
            .store
            .pending_effect(EffectKind::UsageResume, &key)
            .unwrap()
            .is_some(),
        "UsageResume 效果留着，腾出席位还能到点续跑"
    );
}

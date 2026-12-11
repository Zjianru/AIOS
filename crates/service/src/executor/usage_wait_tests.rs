//! 用量等待只读事实和席位满时的泵睡眠。

use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};

use super::*;
use crate::root::RootSessionOptions;
use model::{DEFAULT_CONTEXT_WINDOW, Effort};

const T0: i64 = 1_800_000_000_000;

/// 测试凭证：只过 admit，不真的取 key；本文件的拒绝用例在出站之前就停。
struct TestCredential;

impl model::CredentialSource for TestCredential {
    fn issue(
        &self,
        _purpose: &str,
        _context: &model::CredentialContext,
    ) -> Result<String, model::ModelError> {
        Ok("test-key".to_owned())
    }

    fn admit(&self, _model: &str) -> Result<(), model::ModelError> {
        Ok(())
    }
}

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
    runtime_with_options(events, None)
}

/// 带原会话重开 hook 的运行时；其它装配与 `runtime_with_events` 相同。
fn runtime_with_append_hook(
    append_hook_factory: session::AppendHookFactory,
) -> (tempfile::TempDir, Arc<TaskRuntime>) {
    let (directory, runtime, _events) = runtime_with_options(None, Some(append_hook_factory));
    (directory, runtime)
}

fn runtime_with_options(
    events: Option<tokio::sync::broadcast::Sender<ServiceEvent>>,
    append_hook_factory: Option<session::AppendHookFactory>,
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
        credentials: Some(Arc::new(TestCredential)),
        identity: None,
        model_factory: None,
        append_hook_factory,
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
        tools: THIN_TOOLS.iter().map(|name| (*name).to_owned()).collect(),
        flow: None,
    }
}

fn pending_input(text: &str) -> NewInput {
    NewInput {
        text: text.to_owned(),
        pastes: Vec::new(),
        attachments: Vec::new(),
        object_refs: Vec::new(),
        quotes: Vec::new(),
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
fn paused_line_keeps_the_launch_out_of_pick_and_wake() {
    let (directory, runtime) = runtime();
    runtime.set_exec_seats(1);
    let (root, children) = red_line_graph(&runtime, directory.path(), 2);
    // 确认图后两个无依赖子任务各排一条 Launch；只留第一条，保持单个到期 Launch。
    runtime.store.confirm_graph(&root.id, T0 + 1).unwrap();
    runtime
        .store
        .remove_effect(EffectKind::Launch, children[1].id.as_str())
        .unwrap();
    let paused = runtime
        .store
        .request_red_line_pause(
            &root.id,
            "deadline",
            None,
            Some(T0 + 1_000),
            "test-paused-launch",
            T0 + 2_000,
        )
        .unwrap();
    assert!(paused.is_some(), "根写硬限暂停");
    let original = runtime
        .store
        .due_effects(EffectKind::Launch, T0 + 3_000)
        .unwrap();
    assert_eq!(original.len(), 1, "只剩一条到期 Launch");
    assert_eq!(original[0].key, children[0].id.as_str());

    assert_eq!(
        runtime.pick_launch(T0 + 3_000).unwrap(),
        None,
        "暂停根下的 Launch 不能被挑出"
    );
    assert_eq!(
        runtime.next_wake_at(),
        None,
        "暂停的 Launch due 不能当可醒时间"
    );
    let unchanged = runtime
        .store
        .due_effects(EffectKind::Launch, T0 + 3_000)
        .unwrap();
    assert_eq!(unchanged, original, "原效果行完整不动，不 defer 不删");

    let unrelated = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), T0 + 3_000)
        .unwrap();
    let picked = runtime
        .pick_launch(T0 + 3_000)
        .unwrap()
        .expect("无关任务照常挑出");
    assert_eq!(picked.key, unrelated.id.as_str(), "挑的是无关可开任务");
    assert_eq!(
        runtime.next_wake_at(),
        Some(T0 + 3_000),
        "唤醒只取无关任务的到点"
    );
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

/// 已暂停根下的用量到点：不接续、不完成原效果、不把被挡行当唤醒或候选；无关项照常。
///
/// 这里只用无会话的 Deferred 成员，直接核 `deliver_usage_resume` 的准入保留与候选筛选；
/// 不把本用例说成真实会话/派送。
#[tokio::test]
async fn paused_root_keeps_the_usage_resume_effect_due_and_out_of_wake_and_pick() {
    let (directory, runtime) = runtime();
    runtime.set_exec_seats(1);
    let (root, children) = red_line_graph(&runtime, directory.path(), 2);
    let member = &children[0];
    let attempt = runtime.store.begin_attempt(&member.id, T0 + 1).unwrap();
    let resume_at = T0 + 20_000;
    runtime
        .store
        .begin_usage_wait(&member.id, attempt, resume_at, "deepseek", T0 + 2)
        .unwrap();
    let paused = runtime
        .store
        .request_red_line_pause(
            &root.id,
            "deadline",
            None,
            Some(T0 + 1_000),
            "test-paused-usage",
            T0 + 2_000,
        )
        .unwrap();
    assert!(paused.is_some(), "根写硬限暂停");

    let key = format!("usage-resume:{}:{}", member.id, attempt.0);
    let blocked_before = runtime
        .store
        .due_effects(EffectKind::UsageResume, resume_at)
        .unwrap()
        .into_iter()
        .find(|claim| claim.key == key)
        .expect("被挡的用量效果");
    let before = runtime.store.task(&member.id).unwrap().unwrap();
    let before_attempt = before.latest_attempt().unwrap().clone();
    assert_eq!(before_attempt.end, Some(AttemptEnd::Deferred));
    let before_attempts: usize = before.runs.iter().map(|run| run.attempts.len()).sum();
    let before_reports = before.reports.len();

    // 另一条无关的用量到点：顺序在后、due 更晚；被挡的早行不能把它饿死。
    let unrelated = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), T0 + 3_000)
        .unwrap();
    let unrelated_launch = runtime
        .store
        .claim_effect(EffectKind::Launch, T0 + 3_000)
        .unwrap()
        .unwrap();
    runtime.store.complete_effect(&unrelated_launch).unwrap();
    let unrelated_attempt = runtime
        .store
        .begin_attempt(&unrelated.id, T0 + 3_001)
        .unwrap();
    let unrelated_resume_at = T0 + 40_000;
    runtime
        .store
        .begin_usage_wait(
            &unrelated.id,
            unrelated_attempt,
            unrelated_resume_at,
            "deepseek",
            T0 + 3_002,
        )
        .unwrap();
    let unrelated_key = format!("usage-resume:{}:{}", unrelated.id, unrelated_attempt.0);

    assert!(
        runtime
            .usage_resume_candidates(resume_at)
            .unwrap()
            .is_empty(),
        "被挡行在自己的到点时刻也不进候选"
    );
    let picked = runtime
        .usage_resume_candidates(unrelated_resume_at)
        .unwrap();
    assert_eq!(picked.len(), 1, "只挑到无关的那条");
    assert_eq!(picked[0].key, unrelated_key, "被挡的早行不挡住无关候选");
    assert_eq!(
        runtime.next_wake_at(),
        Some(unrelated_resume_at),
        "唤醒只看无关到点，被挡的早行不参与"
    );

    // 直接走生产 deliver：旧 NoSession 路径会收掉效果，新的准入必须先保留原行。
    runtime.deliver_usage_resume(blocked_before.clone()).await;

    let blocked_after = runtime
        .store
        .due_effects(EffectKind::UsageResume, unrelated_resume_at)
        .unwrap()
        .into_iter()
        .find(|claim| claim.key == key)
        .expect("被挡的用量效果还在");
    assert_eq!(
        blocked_after, blocked_before,
        "原 due/generation/payload/seq 完整不动"
    );
    let after = runtime.store.task(&member.id).unwrap().unwrap();
    let after_attempt = after.latest_attempt().unwrap();
    assert_eq!(after_attempt.id, before_attempt.id, "没有开新 Attempt");
    assert_eq!(
        after_attempt.end,
        Some(AttemptEnd::Deferred),
        "Deferred 不改写"
    );
    assert!(after_attempt.stops.is_empty(), "没有被写成停止");
    assert_eq!(
        after
            .runs
            .iter()
            .map(|run| run.attempts.len())
            .sum::<usize>(),
        before_attempts,
        "Attempt 数不变"
    );
    assert_eq!(after.reports.len(), before_reports, "等待报告不变");
    assert_eq!(
        runtime.next_wake_at(),
        Some(unrelated_resume_at),
        "deliver 后仍只看无关到点"
    );
}

/// 已暂停根下投递：生产入口先过同一红线准入，效果行、待交输入和原 Attempt 都不动；
/// 无关投递以第一条准入 seq 为队头，队头没到点不越过它，被挡行不挡其它根。
#[tokio::test]
async fn paused_root_keeps_the_delivery_row_and_the_first_admitted_seq_drives_wake() {
    let (directory, runtime) = runtime();
    runtime.set_exec_seats(1);
    let (root, children) = red_line_graph(&runtime, directory.path(), 2);
    let member = &children[0];
    let attempt = runtime.store.begin_attempt(&member.id, T0 + 1).unwrap();
    runtime
        .store
        .say_input(&member.id, pending_input("接着说"), T0 + 2_000)
        .unwrap();
    let paused = runtime
        .store
        .request_red_line_pause(
            &root.id,
            "deadline",
            None,
            Some(T0 + 1_000),
            "test-paused-delivery",
            T0 + 2_500,
        )
        .unwrap();
    assert!(paused.is_some(), "根写硬限暂停");

    let member_key = member.id.to_string();
    let delivery_before = runtime
        .store
        .due_effects(EffectKind::Delivery, i64::MAX)
        .unwrap()
        .into_iter()
        .find(|claim| claim.key == member_key)
        .expect("被挡的投递效果");
    let member_before = runtime.store.task(&member.id).unwrap().unwrap();
    assert_eq!(member_before.inputs.len(), 1, "待交输入已保存");
    let attempt_before = member_before.latest_attempt().unwrap().clone();
    assert_eq!(attempt_before.id, attempt);
    let attempts_before: usize = member_before
        .runs
        .iter()
        .map(|run| run.attempts.len())
        .sum();
    let reports_before = member_before.reports.len();

    // 生产投递入口：准入先于停旧宿主/发送，拒绝时原样留行。
    runtime.deliver_delivery(delivery_before.clone()).await;

    let delivery_after = runtime
        .store
        .due_effects(EffectKind::Delivery, i64::MAX)
        .unwrap()
        .into_iter()
        .find(|claim| claim.key == member_key)
        .expect("被挡的投递效果还在");
    assert_eq!(
        delivery_after, delivery_before,
        "原 due/seq/generation 完整不动"
    );
    let member_after = runtime.store.task(&member.id).unwrap().unwrap();
    assert_eq!(member_after.inputs, member_before.inputs, "待交输入不动");
    let attempt_after = member_after.latest_attempt().unwrap();
    assert_eq!(attempt_after.id, attempt_before.id, "没有开新 Attempt");
    assert_eq!(attempt_after.end, None, "原 Attempt 未被收尾");
    assert!(attempt_after.stops.is_empty(), "没有被写成停止");
    assert_eq!(
        member_after
            .runs
            .iter()
            .map(|run| run.attempts.len())
            .sum::<usize>(),
        attempts_before,
        "Attempt 数不变"
    );
    assert_eq!(member_after.reports.len(), reports_before, "报告不变");

    // 两条无关投递：先来的 seq 更早但 due 在未来，后来的已经到点。
    let first = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), T0 + 3_000)
        .unwrap();
    let first_launch = runtime
        .store
        .claim_effect(EffectKind::Launch, T0 + 3_000)
        .unwrap()
        .unwrap();
    runtime.store.complete_effect(&first_launch).unwrap();
    runtime
        .store
        .say_input(&first.id, pending_input("第一句"), T0 + 3_001)
        .unwrap();
    let first_key = first.id.to_string();
    runtime
        .store
        .reschedule_effect(EffectKind::Delivery, &first_key, T0 + 60_000)
        .unwrap();
    let second = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), T0 + 4_000)
        .unwrap();
    let second_launch = runtime
        .store
        .claim_effect(EffectKind::Launch, T0 + 4_000)
        .unwrap()
        .unwrap();
    runtime.store.complete_effect(&second_launch).unwrap();
    runtime
        .store
        .say_input(&second.id, pending_input("第二句"), T0 + 4_001)
        .unwrap();
    let second_key = second.id.to_string();

    // Notice 走原公开队列接口收掉，别让它的 due 掩盖 Delivery 计时。
    while let Some(notice) = runtime
        .store
        .claim_effect(EffectKind::Notice, T0 + 10_000)
        .unwrap()
    {
        runtime.store.complete_effect(&notice).unwrap();
    }

    let head = runtime
        .delivery_head()
        .unwrap()
        .expect("无关投递有过准入的队头");
    assert_eq!(
        head.key, first_key,
        "队头是第一条准入 seq，不越到已到点的后行"
    );
    assert_eq!(head.due, T0 + 60_000, "队头的 due 照原样保留");
    assert!(
        runtime.claim_delivery(T0 + 10_000).unwrap().is_none(),
        "队头没到点时不领后面的"
    );
    assert_eq!(
        runtime.next_wake_at(),
        Some(T0 + 60_000),
        "唤醒只取同一队头的 due，不拿最小 due 破坏 ordered"
    );
    let ready = runtime
        .claim_delivery(T0 + 60_000)
        .unwrap()
        .expect("到点才领");
    assert_eq!(ready.key, first_key);
    // 被挡行与后行都原样留库，选择不改队列。
    let remaining = runtime
        .store
        .due_effects(EffectKind::Delivery, i64::MAX)
        .unwrap();
    assert!(remaining.iter().any(|claim| claim.key == member_key));
    assert!(remaining.iter().any(|claim| claim.key == second_key));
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

/// 到点用量恢复的真实首送：原会话重开成功后、真实同步提交前落红线暂停，
/// 拒绝只收本次新宿主和预约；原 Deferred、报告和 UsageResume 行原样保留。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn usage_resume_admission_rejection_keeps_deferred_attempt_and_effect_row() {
    let target = Arc::new(Mutex::new(None::<session::SessionId>));
    let entered = Arc::new(tokio::sync::Notify::new());
    let blocked = Arc::new(Mutex::new(false));
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release = ReleaseHookOnDrop(Some(release_tx));
    let release_rx = Arc::new(Mutex::new(release_rx));
    let hook_target = Arc::clone(&target);
    let hook_entered = Arc::clone(&entered);
    let hook_blocked = Arc::clone(&blocked);
    let factory: session::AppendHookFactory = Arc::new(move |id: &session::SessionId| {
        let should_block = {
            let mut blocked = hook_blocked.lock().expect("重开 hook 标记锁被毒化");
            if !*blocked && hook_target.lock().expect("原会话标记锁被毒化").as_ref() == Some(id)
            {
                *blocked = true;
                true
            } else {
                false
            }
        };
        if should_block {
            hook_entered.notify_one();
            let receiver = release_rx.lock().expect("重开 hook 释放锁被毒化");
            match receiver.recv() {
                Ok(()) | Err(_) => {}
            }
        }
        Arc::new(|_events: &[session::Event]| {}) as session::AppendHook
    });
    let (directory, runtime) = runtime_with_append_hook(factory);

    let original_session =
        session::SessionStore::create(directory.path(), directory.path()).expect("建原会话");
    let original_id = original_session.id().clone();
    *target.lock().expect("原会话标记锁被毒化") = Some(original_id.clone());
    drop(original_session);

    let (root, children) = red_line_graph(&runtime, directory.path(), 2);
    let member = &children[0];
    let attempt = runtime.store.begin_attempt(&member.id, T0 + 1).unwrap();
    runtime
        .store
        .attach_session(
            &member.id,
            attempt,
            ConversationId::new(original_id.as_str()),
        )
        .unwrap();
    let resume_at = T0 + 20_000;
    runtime
        .store
        .begin_usage_wait(&member.id, attempt, resume_at, "deepseek", T0 + 2)
        .unwrap();

    let key = format!("usage-resume:{}:{}", member.id, attempt.0);
    let effect_before = runtime
        .store
        .due_effects(EffectKind::UsageResume, i64::MAX)
        .unwrap()
        .into_iter()
        .find(|claim| claim.key == key)
        .expect("原用量效果行");
    assert_eq!(
        effect_before.payload,
        tasks::EffectPayload::UsageResume {
            task_id: member.id.clone(),
            attempt_id: attempt,
            resume_at,
            connection: "deepseek".to_owned(),
        },
        "原效果行必须是这条用量续跑"
    );
    let before = runtime.store.task(&member.id).unwrap().unwrap();
    let before_attempt = before.latest_attempt().unwrap().clone();
    assert_eq!(before_attempt.end, Some(AttemptEnd::Deferred));
    let before_attempts: usize = before.runs.iter().map(|run| run.attempts.len()).sum();
    let before_reports = before.reports.clone();
    let before_session =
        session::SessionStore::open_read_only(directory.path(), &original_id).expect("读原会话");
    let before_events = before_session.events().to_vec();

    let claim = runtime
        .store
        .claim_effect(EffectKind::UsageResume, resume_at)
        .unwrap()
        .expect("到点用量效果");
    let deliver_runtime = Arc::clone(&runtime);
    let deliver = tokio::spawn(async move { deliver_runtime.deliver_usage_resume(claim).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .expect("真实重开必须经过原会话 append hook");
    runtime
        .store
        .request_red_line_pause(
            &root.id,
            "deadline",
            None,
            Some(T0 + 1_000),
            "usage-resume-reject",
            T0 + 2_000,
        )
        .unwrap()
        .expect("原根应写暂停");
    release.release();
    tokio::time::timeout(std::time::Duration::from_secs(5), deliver)
        .await
        .expect("deliver_usage_resume 要有界结束")
        .expect("deliver_usage_resume 不 panic");

    let after = runtime.store.task(&member.id).unwrap().unwrap();
    let after_attempts: usize = after.runs.iter().map(|run| run.attempts.len()).sum();
    assert_eq!(
        after_attempts,
        before_attempts + 1,
        "暂停前已开的新 Attempt 只能有一条"
    );
    let original_after = after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .find(|candidate| candidate.id == attempt)
        .expect("原 Deferred Attempt 还在");
    assert_eq!(
        original_after, &before_attempt,
        "原 Deferred Attempt 必须完整相等"
    );
    let opened = after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .find(|candidate| candidate.id != attempt)
        .expect("暂停前开的新 Attempt");
    assert_eq!(opened.trigger, AttemptTrigger::UsageResume);
    assert_eq!(opened.end, Some(AttemptEnd::NotOpened));
    assert_eq!(
        opened.conversation.as_ref().map(ConversationId::as_str),
        Some(original_id.as_str()),
        "新 Attempt 必须绑原会话"
    );
    assert_eq!(after.reports, before_reports, "原报告必须完整相等");
    let effect_after = runtime
        .store
        .due_effects(EffectKind::UsageResume, i64::MAX)
        .unwrap()
        .into_iter()
        .find(|claim| claim.key == key)
        .expect("被拒绝的用量效果行还在");
    assert_eq!(
        effect_after, effect_before,
        "原效果行必须保留包含 time/seq/generation/payload 的整行"
    );
    let after_session =
        session::SessionStore::open_read_only(directory.path(), &original_id).expect("读原会话");
    assert_eq!(
        after_session.events(),
        before_events.as_slice(),
        "原会话事件序号和内容必须原样，不能有本次恢复的 splice/输入"
    );
    assert!(
        !runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .contains_key(original_id.as_str()),
        "拒绝后不能留下本次新宿主"
    );
    assert_eq!(runtime.used_seats(), 0, "拒绝后本次新预约必须释放");
    drop(
        session::SessionStore::open(directory.path(), &original_id)
            .expect("拒绝后原会话写锁必须已释放"),
    );
}

/// 测试失败或超时也释放重开 hook，避免等它的线程一直卡着。
struct ReleaseHookOnDrop(Option<std::sync::mpsc::Sender<()>>);

impl ReleaseHookOnDrop {
    fn release(mut self) {
        if let Some(tx) = self.0.take() {
            tx.send(()).expect("释放重开 hook");
        }
    }
}

impl Drop for ReleaseHookOnDrop {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            match tx.send(()) {
                Ok(()) | Err(_) => {}
            }
        }
    }
}

/// 原会话打开时拦一次：暂停在开完新 Attempt、真正受管发送之前落下。
fn blocking_session_open(
    target: Arc<Mutex<Option<session::SessionId>>>,
) -> (
    Arc<tokio::sync::Notify>,
    ReleaseHookOnDrop,
    session::AppendHookFactory,
) {
    let entered = Arc::new(tokio::sync::Notify::new());
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release = ReleaseHookOnDrop(Some(release_tx));
    let release_rx = Arc::new(Mutex::new(release_rx));
    let blocked = Arc::new(Mutex::new(false));
    let hook_entered = Arc::clone(&entered);
    let factory: session::AppendHookFactory = Arc::new(move |id: &session::SessionId| {
        let should_block = {
            let mut blocked = blocked.lock().expect("开会话 hook 标记锁被毒化");
            if !*blocked && target.lock().expect("原会话标记锁被毒化").as_ref() == Some(id)
            {
                *blocked = true;
                true
            } else {
                false
            }
        };
        if should_block {
            hook_entered.notify_one();
            let receiver = release_rx.lock().expect("开会话 hook 释放锁被毒化");
            match receiver.recv() {
                Ok(()) | Err(_) => {}
            }
        }
        Arc::new(|_events: &[session::Event]| {}) as session::AppendHook
    });
    (entered, release, factory)
}

/// 新建原会话并把一次 Attempt 接上去；收尾原因由用例给。
fn attempt_on_new_session(
    runtime: &Arc<TaskRuntime>,
    directory: &std::path::Path,
    task: &tasks::Task,
    end: Option<AttemptEnd>,
) -> (AttemptId, session::SessionId) {
    let original = session::SessionStore::create(directory, directory).expect("建原会话");
    let session_id = original.id().clone();
    drop(original);
    let attempt = runtime.store.begin_attempt(&task.id, T0 + 1).unwrap();
    runtime
        .store
        .attach_session(&task.id, attempt, ConversationId::new(session_id.as_str()))
        .unwrap();
    if let Some(end) = end {
        runtime
            .store
            .end_attempt(&task.id, attempt, T0 + 2, end)
            .unwrap();
    }
    (attempt, session_id)
}

/// 继续被同步准入拒绝：只收本次新 Attempt、宿主和预约；原 Deferred、用量等待和
/// 用量效果行原样保留，错误如实说没送、不冒充已暂停。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn continue_admission_rejection_keeps_usage_wait_and_original_attempt() {
    let target = Arc::new(Mutex::new(None::<session::SessionId>));
    let (entered, release, factory) = blocking_session_open(Arc::clone(&target));
    let (directory, runtime) = runtime_with_append_hook(factory);
    let (root, children) = red_line_graph(&runtime, directory.path(), 2);
    let member = &children[0];
    let (attempt, session_id) = attempt_on_new_session(&runtime, directory.path(), member, None);
    *target.lock().expect("原会话标记锁被毒化") = Some(session_id.clone());
    let resume_at = T0 + 20_000;
    runtime
        .store
        .begin_usage_wait(&member.id, attempt, resume_at, "deepseek", T0 + 2)
        .unwrap();

    let key = format!("usage-resume:{}:{}", member.id, attempt.0);
    let effect_before = runtime
        .store
        .due_effects(EffectKind::UsageResume, i64::MAX)
        .unwrap()
        .into_iter()
        .find(|claim| claim.key == key)
        .expect("原用量效果行");
    let before = runtime.store.task(&member.id).unwrap().unwrap();
    let before_attempt = before.latest_attempt().unwrap().clone();
    assert_eq!(before_attempt.end, Some(AttemptEnd::Deferred));
    let before_reports = before.reports.clone();
    let before_events = session::SessionStore::open_read_only(directory.path(), &session_id)
        .expect("读原会话")
        .events()
        .to_vec();

    let continue_runtime = Arc::clone(&runtime);
    let task_id = member.id.as_str().to_owned();
    let continuing = tokio::spawn(async move {
        continue_runtime
            .continue_task(
                TaskContinueRequest {
                    task_id,
                    note: None,
                },
                false,
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .expect("原会话重开必须经过开会话 hook");
    runtime
        .store
        .request_red_line_pause(
            &root.id,
            "deadline",
            None,
            Some(T0 + 1_000),
            "continue-reject",
            T0 + 2_000,
        )
        .unwrap()
        .expect("原根应写暂停");
    release.release();
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), continuing)
        .await
        .expect("continue_task 要有界结束")
        .expect("continue_task 不 panic")
        .expect_err("暂停后不能继续");
    assert!(error.contains("接着做的说明没送进任务会话"), "{error}");
    assert!(error.contains("收到到线暂停要求"), "{error}");
    assert!(!error.contains("已暂停"), "{error}");

    let after = runtime.store.task(&member.id).unwrap().unwrap();
    let original_after = after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .find(|candidate| candidate.id == attempt)
        .expect("原 Deferred Attempt 还在");
    assert_eq!(
        original_after, &before_attempt,
        "原 Deferred Attempt 必须完整相等"
    );
    assert_eq!(after.reports, before_reports, "原等待报告必须完整相等");
    let opened = after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .find(|candidate| candidate.id != attempt)
        .expect("暂停前开的新 Attempt");
    assert_eq!(opened.end, Some(AttemptEnd::NotOpened));
    assert_eq!(
        opened.conversation.as_ref().map(ConversationId::as_str),
        Some(session_id.as_str()),
        "新 Attempt 必须绑原会话"
    );
    let effect_after = runtime
        .store
        .due_effects(EffectKind::UsageResume, i64::MAX)
        .unwrap()
        .into_iter()
        .find(|claim| claim.key == key)
        .expect("被拒绝的用量效果行还在");
    assert_eq!(effect_after, effect_before, "原效果行必须完整保留");
    assert_eq!(
        session::SessionStore::open_read_only(directory.path(), &session_id)
            .expect("读原会话")
            .events(),
        before_events.as_slice(),
        "原会话不能出现本次说明"
    );
    assert!(
        !runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .contains_key(session_id.as_str()),
        "拒绝后不能留下本次新宿主"
    );
    assert_eq!(runtime.used_seats(), 0, "拒绝后本次预约必须释放");
    drop(
        session::SessionStore::open(directory.path(), &session_id)
            .expect("拒绝后原会话写锁必须已释放"),
    );
}

/// 改写入范围被同步准入拒绝：已经写下的新版本保留，只收本次新 Attempt、宿主和预约。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_scope_admission_rejection_keeps_the_new_version_and_clears_new_attempt() {
    let target = Arc::new(Mutex::new(None::<session::SessionId>));
    let (entered, release, factory) = blocking_session_open(Arc::clone(&target));
    let (directory, runtime) = runtime_with_append_hook(factory);
    let first_scope = directory.path().join("work-one");
    let mut writable = draft(directory.path().to_path_buf());
    writable.tools = THIN_WRITE_TOOLS
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    let task = runtime
        .store
        .create_task_with(
            writable,
            tasks::TaskPolicy {
                write_scope: Some(first_scope.to_str().unwrap().to_owned()),
                worktree: false,
                bash: false,
            },
            T0,
        )
        .unwrap();
    let member = &task;
    runtime
        .store
        .update_red_line(&task.id, |line| line.deadline_at = Some(T0 + 1_000))
        .unwrap();
    let (attempt, session_id) = attempt_on_new_session(
        &runtime,
        directory.path(),
        &task,
        Some(AttemptEnd::Reported),
    );
    *target.lock().expect("原会话标记锁被毒化") = Some(session_id.clone());

    let before = runtime.store.task(&member.id).unwrap().unwrap();
    let before_attempt = before.latest_attempt().unwrap().clone();
    let before_reports = before.reports.clone();
    let before_events = session::SessionStore::open_read_only(directory.path(), &session_id)
        .expect("读原会话")
        .events()
        .to_vec();

    let update_runtime = Arc::clone(&runtime);
    let task_id = member.id.as_str().to_owned();
    let update_scope = directory
        .path()
        .join("work-two")
        .to_str()
        .unwrap()
        .to_owned();
    let updating = tokio::spawn(async move {
        update_runtime
            .update_scope_for_test(&task_id, update_scope)
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .expect("原会话重开必须经过开会话 hook");
    runtime
        .store
        .request_red_line_pause(
            &member.id,
            "deadline",
            None,
            Some(T0 + 1_000),
            "scope-reject",
            T0 + 2_000,
        )
        .unwrap()
        .expect("原根应写暂停");
    release.release();
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), updating)
        .await
        .expect("update_scope 要有界结束")
        .expect("update_scope 不 panic")
        .expect_err("暂停后不能再开新 Attempt");
    assert!(error.contains("写入范围已改成"), "{error}");
    assert!(error.contains("收到到线暂停要求"), "{error}");
    assert!(!error.contains("已暂停"), "{error}");

    let after = runtime.store.task(&member.id).unwrap().unwrap();
    assert_eq!(after.requirement_version(), 2, "改范围的新版本已经写下");
    assert_ne!(after.write_scope, before.write_scope, "新写入范围保留");
    let original_after = after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .find(|candidate| candidate.id == attempt)
        .expect("原 Attempt 还在");
    assert_eq!(original_after, &before_attempt, "原 Attempt 必须完整相等");
    assert_eq!(after.reports, before_reports, "原报告必须完整相等");
    let opened = after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .find(|candidate| candidate.id != attempt)
        .expect("暂停前开的新 Attempt");
    assert_eq!(opened.end, Some(AttemptEnd::NotOpened));
    assert_eq!(
        opened.conversation.as_ref().map(ConversationId::as_str),
        Some(session_id.as_str()),
        "新 Attempt 必须绑原会话"
    );
    assert_eq!(
        session::SessionStore::open_read_only(directory.path(), &session_id)
            .expect("读原会话")
            .events(),
        before_events.as_slice(),
        "原会话不能出现本次说明"
    );
    assert!(
        !runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .contains_key(session_id.as_str()),
        "拒绝后不能留下本次新宿主"
    );
    assert_eq!(runtime.used_seats(), 0, "拒绝后本次预约必须释放");
    drop(
        session::SessionStore::open(directory.path(), &session_id)
            .expect("拒绝后原会话写锁必须已释放"),
    );
}

/// 确认改要求被同步准入拒绝：新要求版本保留，只收本次新 Attempt、宿主和预约。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_requirement_admission_rejection_keeps_the_new_version_and_clears_new_attempt() {
    let target = Arc::new(Mutex::new(None::<session::SessionId>));
    let (entered, release, factory) = blocking_session_open(Arc::clone(&target));
    let (directory, runtime) = runtime_with_append_hook(factory);
    let (root, children) = red_line_graph(&runtime, directory.path(), 2);
    let member = &children[0];
    let (attempt, session_id) = attempt_on_new_session(
        &runtime,
        directory.path(),
        member,
        Some(AttemptEnd::Reported),
    );
    *target.lock().expect("原会话标记锁被毒化") = Some(session_id.clone());

    let before = runtime.store.task(&member.id).unwrap().unwrap();
    let before_attempt = before.latest_attempt().unwrap().clone();
    let before_reports = before.reports.clone();
    let before_events = session::SessionStore::open_read_only(directory.path(), &session_id)
        .expect("读原会话")
        .events()
        .to_vec();

    let update_runtime = Arc::clone(&runtime);
    let task_id = member.id.as_str().to_owned();
    let requirement = "改成新的要求".to_owned();
    let updating = tokio::spawn(async move {
        update_runtime
            .update_requirement_for_test(&task_id, requirement, None, None)
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .expect("原会话重开必须经过开会话 hook");
    runtime
        .store
        .request_red_line_pause(
            &root.id,
            "deadline",
            None,
            Some(T0 + 1_000),
            "requirement-reject",
            T0 + 2_000,
        )
        .unwrap()
        .expect("原根应写暂停");
    release.release();
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), updating)
        .await
        .expect("update_requirement 要有界结束")
        .expect("update_requirement 不 panic")
        .expect_err("暂停后不能再开新 Attempt");
    assert!(error.contains("要求已改成第 2 版"), "{error}");
    assert!(error.contains("收到到线暂停要求"), "{error}");
    assert!(!error.contains("已暂停"), "{error}");

    let after = runtime.store.task(&member.id).unwrap().unwrap();
    assert_eq!(after.requirement_version(), 2, "新要求版本已经写下");
    assert_eq!(after.requirement, "改成新的要求");
    let original_after = after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .find(|candidate| candidate.id == attempt)
        .expect("原 Attempt 还在");
    assert_eq!(original_after, &before_attempt, "原 Attempt 必须完整相等");
    assert_eq!(after.reports, before_reports, "原报告必须完整相等");
    let opened = after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .find(|candidate| candidate.id != attempt)
        .expect("暂停前开的新 Attempt");
    assert_eq!(opened.end, Some(AttemptEnd::NotOpened));
    assert_eq!(
        opened.conversation.as_ref().map(ConversationId::as_str),
        Some(session_id.as_str()),
        "新 Attempt 必须绑原会话"
    );
    assert_eq!(
        session::SessionStore::open_read_only(directory.path(), &session_id)
            .expect("读原会话")
            .events(),
        before_events.as_slice(),
        "原会话不能出现本次说明"
    );
    assert!(
        !runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .contains_key(session_id.as_str()),
        "拒绝后不能留下本次新宿主"
    );
    assert_eq!(runtime.used_seats(), 0, "拒绝后本次预约必须释放");
    drop(
        session::SessionStore::open(directory.path(), &session_id)
            .expect("拒绝后原会话写锁必须已释放"),
    );
}

/// 暂停下来问状态：正式读面照常给阶段和最近报告；要报告的 Steer 没送成就如实说没送。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_request_under_pause_still_reads_report_and_says_it_was_not_sent() {
    let (directory, runtime) = runtime();
    let task = runtime
        .store
        .create_task(draft(directory.path().to_path_buf()), T0)
        .unwrap();
    let (_, session_id) = attempt_on_new_session(
        &runtime,
        directory.path(),
        &task,
        Some(AttemptEnd::Reported),
    );
    runtime
        .store
        .update_red_line(&task.id, |line| line.deadline_at = Some(T0 + 1_000))
        .unwrap();
    let before = runtime.store.task(&task.id).unwrap().unwrap();
    let before_attempt = before.latest_attempt().unwrap().clone();
    let opened = match runtime
        .open_resume(
            &before,
            &before_attempt,
            AttemptTrigger::Resume,
            SlotKind::Wake,
            Vec::new(),
        )
        .await
    {
        Ok(opened) => opened,
        Err(_) => panic!("开回原会话"),
    };
    runtime
        .store
        .record_report(
            &task.id,
            opened.attempt_id,
            NewReport {
                state: ReportState::Waiting,
                origin: ReportOrigin::Executor,
                summary: "在等一个决定".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 3,
        )
        .unwrap();
    let before_events = session::SessionStore::open_read_only(directory.path(), &session_id)
        .expect("读原会话")
        .events()
        .to_vec();
    runtime
        .store
        .request_red_line_pause(
            &task.id,
            "deadline",
            None,
            Some(T0 + 1_000),
            "status-reject",
            T0 + 2_000,
        )
        .unwrap()
        .expect("任务应写暂停");

    let text = runtime
        .status_text(task.id.as_str())
        .await
        .expect("正式读面仍能读");
    assert!(text.contains("在等一个决定"), "{text}");
    assert!(text.contains("要状态没送进去"), "{text}");
    assert!(text.contains("收到到线暂停要求"), "{text}");
    assert!(!text.contains("已向 ThinAgent 要了一次报告"), "{text}");
    assert_eq!(
        session::SessionStore::open_read_only(directory.path(), &session_id)
            .expect("读原会话")
            .events(),
        before_events.as_slice(),
        "拒绝后原会话不能出现要报告的输入"
    );
    assert!(
        runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .contains_key(session_id.as_str()),
        "状态拒绝不清理正在跑的宿主"
    );
    opened.host.shutdown().await;
}

/// 建一张根任务硬期限已过的两层图：A → B，B 的接续会带上 A 的上游结果。
fn red_line_chain(
    runtime: &Arc<TaskRuntime>,
    cwd: &std::path::Path,
) -> (tasks::Task, tasks::Task, tasks::Task) {
    let subtasks = [Vec::new(), vec![0]]
        .into_iter()
        .map(|after| tasks::NewSubtask {
            task: draft(cwd.to_path_buf()),
            policy: tasks::TaskPolicy {
                write_scope: None,
                worktree: false,
                bash: false,
            },
            after,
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
    (
        runtime.store.task(&root.id).unwrap().unwrap(),
        children[0].clone(),
        children[1].clone(),
    )
}

/// 在上游说明第一次真实同步提交时拦一次：主测试据此在恢复说明发送前落红线暂停。
fn blocking_upstream_append() -> (
    Arc<tokio::sync::Notify>,
    ReleaseHookOnDrop,
    session::AppendHookFactory,
) {
    let entered = Arc::new(tokio::sync::Notify::new());
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release = ReleaseHookOnDrop(Some(release_tx));
    let release_rx = Arc::new(Mutex::new(release_rx));
    let blocked = Arc::new(Mutex::new(false));
    let hook_entered = Arc::clone(&entered);
    let factory: session::AppendHookFactory = Arc::new(move |_id: &session::SessionId| {
        let entered = Arc::clone(&hook_entered);
        let blocked = Arc::clone(&blocked);
        let release_rx = Arc::clone(&release_rx);
        Arc::new(move |events: &[session::Event]| {
            let has_upstream = events.iter().any(|event| {
                let inserted: &[model::Message] = match &event.kind {
                    session::EventKind::InboxSpliced { inserted, .. } => inserted,
                    session::EventKind::UserMessage { message, .. } => {
                        std::slice::from_ref(message)
                    }
                    _ => return false,
                };
                inserted.iter().any(|message| {
                    matches!(
                        &message.source,
                        model::MessageSource::User { rpc_id: Some(id) }
                            if id.starts_with("upstream:")
                    )
                })
            });
            if !has_upstream {
                return;
            }
            let should_block = {
                let mut blocked = blocked.lock().expect("上游提交 hook 标记锁被毒化");
                if *blocked {
                    false
                } else {
                    *blocked = true;
                    true
                }
            };
            if should_block {
                entered.notify_one();
                let receiver = release_rx.lock().expect("上游提交 hook 释放锁被毒化");
                match receiver.recv() {
                    Ok(()) | Err(_) => {}
                }
            }
        }) as session::AppendHook
    });
    (entered, release, factory)
}

/// 已经合法接收的上游说明留在原会话后，部分接续按同一 Attempt 走正式停止：
/// 原会话写者释放，停止事实落库，原 Attempt、原报告和上游输入都保持。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_resume_settles_received_upstream_work_on_the_same_attempt() {
    let (directory, runtime) = runtime();
    let (_root, upstream, downstream) = red_line_chain(&runtime, directory.path());
    let upstream_attempt = runtime.store.begin_attempt(&upstream.id, T0 + 1).unwrap();
    runtime
        .store
        .record_report(
            &upstream.id,
            upstream_attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Executor,
                summary: "上游结果已交".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 2,
        )
        .unwrap();
    let (attempt, session_id) = attempt_on_new_session(
        &runtime,
        directory.path(),
        &downstream,
        Some(AttemptEnd::Interrupted),
    );

    let before = runtime.store.task(&downstream.id).unwrap().unwrap();
    let before_attempt = before.latest_attempt().unwrap().clone();
    assert_eq!(before_attempt.end, Some(AttemptEnd::Interrupted));
    let before_reports = before.reports.clone();
    let upstream_before = runtime.store.task(&upstream.id).unwrap().unwrap();

    let opened = match runtime
        .open_resume(
            &before,
            &before_attempt,
            AttemptTrigger::Resume,
            SlotKind::Wake,
            Vec::new(),
        )
        .await
    {
        Ok(opened) => opened,
        Err(_) => panic!("合法接续应能开新 Attempt"),
    };
    let upstream_sent = runtime
        .send_upstream_note_guarded(&opened.host, &before, opened.attempt_id)
        .await
        .expect("上游说明应合法提交");
    assert!(upstream_sent, "有上游报告时必须真发一条");

    let settled = runtime
        .settle_partial_resume_delivery(&downstream.id, opened.attempt_id, &opened.host)
        .await;
    assert_eq!(settled, Ok(None), "同 Attempt 的停止和原宿主收尾应确认");

    let after = runtime.store.task(&downstream.id).unwrap().unwrap();
    let original_after = after.attempt(attempt).expect("原被打断的 Attempt 还在");
    assert_eq!(
        original_after, &before_attempt,
        "原被打断的 Attempt 必须完整相等"
    );
    let opened_after = after.attempt(opened.attempt_id).expect("接续新 Attempt");
    assert_eq!(opened_after.trigger, AttemptTrigger::Resume);
    assert_eq!(opened_after.end, Some(AttemptEnd::Stopped));
    assert!(opened_after.ended_at.is_some(), "停止时间必须持久保存");
    assert_eq!(
        opened_after
            .conversation
            .as_ref()
            .map(ConversationId::as_str),
        Some(session_id.as_str()),
        "新 Attempt 必须绑原会话"
    );
    assert_eq!(
        &after.reports[..before_reports.len()],
        before_reports.as_slice(),
        "已有报告必须原样保留"
    );
    let upstream_after = runtime.store.task(&upstream.id).unwrap().unwrap();
    assert_eq!(
        upstream_after.reports, upstream_before.reports,
        "上游报告必须原样保留"
    );

    let stop_key = format!("stop:{}:{}", downstream.id, opened.attempt_id.0);
    assert!(
        runtime
            .store
            .effect_pending(EffectKind::Relay, &stop_key)
            .unwrap(),
        "正式停止必须排原停止 relay"
    );

    let session_after =
        session::SessionStore::open_read_only(directory.path(), &session_id).expect("读原会话");
    let messages: Vec<&model::Message> = session_after
        .events()
        .iter()
        .flat_map(|event| match &event.kind {
            session::EventKind::InboxSpliced { inserted, .. } => {
                inserted.iter().collect::<Vec<_>>()
            }
            session::EventKind::UserMessage { message, .. } => vec![message],
            _ => Vec::new(),
        })
        .collect();
    let upstream_request = format!("upstream:{}:{}", downstream.id, opened.attempt_id.0);
    assert!(
        messages.iter().any(|message| matches!(
            &message.source,
            model::MessageSource::User { rpc_id: Some(id) } if id == &upstream_request
        )),
        "已经合法接收的上游说明必须原样留在会话里"
    );

    assert!(
        !runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .contains_key(session_id.as_str()),
        "确认收尾后原宿主必须移出登记"
    );
    assert_eq!(runtime.used_seats(), 0, "停止和收尾确认后必须释放预约");
    drop(session::SessionStore::open(directory.path(), &session_id).expect("原会话写者必须已释放"));
}

/// 上游说明已真实提交、恢复说明被红线拒绝：同一 Attempt 走正式停止和原宿主有界收尾，
/// 上游输入原样保留，没送成的恢复说明不进会话。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_resume_after_upstream_commit_stops_the_same_attempt_and_closes_the_host() {
    let (entered, release, factory) = blocking_upstream_append();
    let (directory, runtime) = runtime_with_append_hook(factory);
    let (root, upstream, downstream) = red_line_chain(&runtime, directory.path());

    let upstream_attempt = runtime.store.begin_attempt(&upstream.id, T0 + 1).unwrap();
    runtime
        .store
        .record_report(
            &upstream.id,
            upstream_attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Executor,
                summary: "上游结果已交".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 2,
        )
        .unwrap();
    let (attempt, session_id) = attempt_on_new_session(
        &runtime,
        directory.path(),
        &downstream,
        Some(AttemptEnd::Interrupted),
    );

    let before = runtime.store.task(&downstream.id).unwrap().unwrap();
    let before_attempt = before.latest_attempt().unwrap().clone();
    assert_eq!(before_attempt.end, Some(AttemptEnd::Interrupted));
    let before_reports = before.reports.clone();
    let upstream_before = runtime.store.task(&upstream.id).unwrap().unwrap();

    let resume_runtime = Arc::clone(&runtime);
    let task_id = downstream.id.clone();
    let resuming = tokio::spawn(async move { resume_runtime.resume_task(&task_id).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .expect("上游说明必须经过真实同步提交");
    runtime
        .store
        .request_red_line_pause(
            &root.id,
            "deadline",
            None,
            Some(T0 + 1_000),
            "partial-resume-reject",
            T0 + 2_000,
        )
        .unwrap()
        .expect("原根应写暂停");
    release.release();
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), resuming)
        .await
        .expect("resume_task 要有界结束")
        .expect("resume_task 不 panic")
        .expect_err("恢复说明没送成");
    assert!(error.contains("恢复说明没送进任务会话"), "{error}");
    assert!(error.contains("收到到线暂停要求"), "{error}");
    assert!(!error.contains("已暂停"), "{error}");

    let after = runtime.store.task(&downstream.id).unwrap().unwrap();
    let original_after = after.attempt(attempt).expect("原被打断的 Attempt 还在");
    assert_eq!(
        original_after, &before_attempt,
        "原被打断的 Attempt 必须完整相等"
    );
    let opened = after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .find(|candidate| candidate.id != attempt)
        .expect("接续新 Attempt");
    assert_eq!(opened.trigger, AttemptTrigger::Resume);
    assert_eq!(
        opened.end,
        Some(AttemptEnd::Stopped),
        "上游说明已提交时必须留下正式停止终点"
    );
    assert!(opened.ended_at.is_some(), "停止时间必须持久保存");
    assert_eq!(
        opened.conversation.as_ref().map(ConversationId::as_str),
        Some(session_id.as_str()),
        "新 Attempt 必须绑原会话"
    );
    assert_eq!(
        &after.reports[..before_reports.len()],
        before_reports.as_slice(),
        "已有报告必须原样保留"
    );
    let upstream_after = runtime.store.task(&upstream.id).unwrap().unwrap();
    assert_eq!(
        upstream_after.reports, upstream_before.reports,
        "上游报告必须原样保留"
    );

    let stop_key = format!("stop:{}:{}", downstream.id, opened.id.0);
    assert!(
        runtime
            .store
            .effect_pending(EffectKind::Relay, &stop_key)
            .unwrap(),
        "正式停止必须排原停止 relay"
    );

    let session_after =
        session::SessionStore::open_read_only(directory.path(), &session_id).expect("读原会话");
    let messages: Vec<&model::Message> = session_after
        .events()
        .iter()
        .flat_map(|event| match &event.kind {
            session::EventKind::InboxSpliced { inserted, .. } => {
                inserted.iter().collect::<Vec<_>>()
            }
            session::EventKind::UserMessage { message, .. } => vec![message],
            _ => Vec::new(),
        })
        .collect();
    let upstream_request = format!("upstream:{}:{}", downstream.id, opened.id.0);
    assert!(
        messages.iter().any(|message| matches!(
            &message.source,
            model::MessageSource::User { rpc_id: Some(id) } if id == &upstream_request
        )),
        "上游说明必须按原判重键留在会话里"
    );
    assert!(
        !messages.iter().any(|message| matches!(
            &message.source,
            model::MessageSource::User { rpc_id: Some(id) } if id.starts_with("resume:")
        )),
        "没送成的恢复说明不能进会话"
    );

    assert!(
        !runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .contains_key(session_id.as_str()),
        "确认收尾后原宿主必须移出登记"
    );
    assert_eq!(runtime.used_seats(), 0, "停止和收尾确认后必须释放预约");
    drop(session::SessionStore::open(directory.path(), &session_id).expect("原会话写者必须已释放"));
}

/// 确认接续被同步准入拒绝：只收本次新 Attempt、宿主和预约；原被打断的 Attempt
/// 原样保留，错误如实说恢复说明没送。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_admission_rejection_clears_only_the_new_attempt() {
    let target = Arc::new(Mutex::new(None::<session::SessionId>));
    let (entered, release, factory) = blocking_session_open(Arc::clone(&target));
    let (directory, runtime) = runtime_with_append_hook(factory);
    let (root, children) = red_line_graph(&runtime, directory.path(), 2);
    let member = &children[0];
    let (attempt, session_id) = attempt_on_new_session(
        &runtime,
        directory.path(),
        member,
        Some(AttemptEnd::Interrupted),
    );
    *target.lock().expect("原会话标记锁被毒化") = Some(session_id.clone());

    let before = runtime.store.task(&member.id).unwrap().unwrap();
    let before_attempt = before.latest_attempt().unwrap().clone();
    assert_eq!(before_attempt.end, Some(AttemptEnd::Interrupted));
    let before_reports = before.reports.clone();
    let before_events = session::SessionStore::open_read_only(directory.path(), &session_id)
        .expect("读原会话")
        .events()
        .to_vec();

    let resume_runtime = Arc::clone(&runtime);
    let task_id = member.id.clone();
    let resuming = tokio::spawn(async move { resume_runtime.resume_task(&task_id).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .expect("原会话重开必须经过开会话 hook");
    runtime
        .store
        .request_red_line_pause(
            &root.id,
            "deadline",
            None,
            Some(T0 + 1_000),
            "resume-reject",
            T0 + 2_000,
        )
        .unwrap()
        .expect("原根应写暂停");
    release.release();
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), resuming)
        .await
        .expect("resume_task 要有界结束")
        .expect("resume_task 不 panic")
        .expect_err("暂停后不能接续");
    assert!(error.contains("恢复说明没送进任务会话"), "{error}");
    assert!(error.contains("收到到线暂停要求"), "{error}");
    assert!(!error.contains("已暂停"), "{error}");

    let after = runtime.store.task(&member.id).unwrap().unwrap();
    let original_after = after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .find(|candidate| candidate.id == attempt)
        .expect("原被打断的 Attempt 还在");
    assert_eq!(
        original_after, &before_attempt,
        "原被打断的 Attempt 必须完整相等"
    );
    assert_eq!(after.reports, before_reports, "原报告必须完整相等");
    let opened = after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .find(|candidate| candidate.id != attempt)
        .expect("暂停前开的新 Attempt");
    assert_eq!(opened.end, Some(AttemptEnd::NotOpened));
    assert_eq!(
        opened.conversation.as_ref().map(ConversationId::as_str),
        Some(session_id.as_str()),
        "新 Attempt 必须绑原会话"
    );
    assert_eq!(
        session::SessionStore::open_read_only(directory.path(), &session_id)
            .expect("读原会话")
            .events(),
        before_events.as_slice(),
        "原会话不能出现本次说明"
    );
    assert!(
        !runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .contains_key(session_id.as_str()),
        "拒绝后不能留下本次新宿主"
    );
    assert_eq!(runtime.used_seats(), 0, "拒绝后本次预约必须释放");
    drop(
        session::SessionStore::open(directory.path(), &session_id)
            .expect("拒绝后原会话写锁必须已释放"),
    );
}

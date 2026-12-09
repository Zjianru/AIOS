use std::sync::{Arc, Mutex, Weak};

use model::{DEFAULT_CONTEXT_WINDOW, Effort};
use tasks::{
    AttemptTrigger, ConversationId, GateCandidate, GateCheckOutcome, GateCommand, GateConclusion,
    MilestoneGate, ModelChoice, NewGraph, NewReport, NewSubtask, NewTask, ReportOrigin,
    ReportState, TaskPolicy, VerdictSource,
};

use super::*;
use crate::root::RootSessionOptions;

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

pub(super) fn open_runtime(data_dir: &std::path::Path) -> Arc<TaskRuntime> {
    let options = RootSessionOptions {
        projects: None,
        data_dir: data_dir.to_path_buf(),
        cwd: data_dir.to_path_buf(),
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
        append_hook_factory: None,
        keyring_changed: None,
        actions: Arc::new(crate::actions::ActionRegistry::empty()),
        exa_base_url: None,
        web_listen: None,
        task_runtime: None,
    };
    Arc::new(
        TaskRuntime::new(
            &options,
            Arc::new(crate::model_settings_cache::ModelSettingsCache::new()),
            Arc::new(Mutex::new(None)),
            Weak::new(),
            None,
        )
        .unwrap(),
    )
}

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
        cwd: std::path::PathBuf::from("/tmp"),
        conversation: ConversationId::new("kind-1"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools: THIN_TOOLS.iter().map(|name| (*name).to_owned()).collect(),
        flow: None,
    }
}

struct GateFixture {
    _directory: tempfile::TempDir,
    runtime: Arc<TaskRuntime>,
    gate_id: TaskId,
    attempt_id: AttemptId,
}

struct LaunchFixture {
    _directory: tempfile::TempDir,
    runtime: Arc<TaskRuntime>,
    gate_id: TaskId,
}

async fn gate_launch_fixture(commands: Vec<GateCommand>) -> LaunchFixture {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().join(TASKS_DB_FILE)).unwrap();
    let graph = NewGraph {
        root: draft("总任务"),
        subtasks: vec![
            NewSubtask {
                program_gate: Vec::new(),
                task: draft("被把关"),
                policy: TaskPolicy::default(),
                after: Vec::new(),
                milestone: false,
            },
            NewSubtask {
                program_gate: commands,
                task: draft("程序门"),
                policy: TaskPolicy::default(),
                after: vec![0],
                milestone: true,
            },
        ],
    };
    let root = store.create_graph(graph, 1_700_000_000_000).unwrap();
    store.confirm_graph(&root.id, 1_700_000_000_001).unwrap();
    let children = store.children(&root.id).unwrap();
    let guarded = children[0].clone();
    let gate = children[1].clone();
    let guarded_attempt = store.begin_attempt(&guarded.id, 1_700_000_000_002).unwrap();
    store
        .record_report(
            &guarded.id,
            guarded_attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "改好了".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            1_700_000_000_003,
        )
        .unwrap();
    let runtime = open_runtime(directory.path());
    LaunchFixture {
        _directory: directory,
        runtime,
        gate_id: gate.id,
    }
}

async fn gate_fixture(commands: Vec<GateCommand>) -> GateFixture {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().join(TASKS_DB_FILE)).unwrap();
    let graph = NewGraph {
        root: draft("总任务"),
        subtasks: vec![
            NewSubtask {
                task: draft("被把关"),
                policy: TaskPolicy::default(),
                after: Vec::new(),
                milestone: false,
                program_gate: Vec::new(),
            },
            NewSubtask {
                task: draft("程序门"),
                policy: TaskPolicy::default(),
                after: vec![0],
                milestone: true,
                program_gate: commands,
            },
        ],
    };
    let root = store.create_graph(graph, 1_700_000_000_000).unwrap();
    store.confirm_graph(&root.id, 1_700_000_000_001).unwrap();
    let children = store.children(&root.id).unwrap();
    let guarded = children[0].clone();
    let gate = children[1].clone();
    assert!(gate.is_program_gate());
    assert!(!gate.gate_commands().is_empty());
    assert_eq!(gate.commands_version(), 1);
    let guarded_attempt = store.begin_attempt(&guarded.id, 1_700_000_000_002).unwrap();
    store
        .record_report(
            &guarded.id,
            guarded_attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "改好了".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            1_700_000_000_003,
        )
        .unwrap();
    let gate = store.task(&gate.id).unwrap().unwrap();
    let handoff = gate.needs[0].handoff.clone().expect("候选已交接");
    let candidate = GateCandidate {
        report_id: handoff.report_id.clone(),
        requirement_version: handoff.requirement_version,
    };
    let attempt_id = store
        .begin_attempt_with(
            &gate.id,
            1_700_000_000_004,
            AttemptTrigger::GateRecheck { candidate },
            vec![handoff],
        )
        .unwrap();
    let runtime = open_runtime(directory.path());
    GateFixture {
        _directory: directory,
        runtime,
        gate_id: gate.id,
        attempt_id,
    }
}

async fn run(fixture: &GateFixture) -> (Task, Vec<GateCheck>) {
    let store = fixture.runtime.store();
    let root = fixture
        .runtime
        .data_dir
        .join("gate-checks")
        .join(format!("{}-{}", fixture.gate_id, fixture.attempt_id.0));
    let registry = Arc::new(TaskRegistry::detached(root));
    let running = Arc::new(RunningGate::new(fixture.attempt_id, Arc::clone(&registry)));
    fixture
        .runtime
        .clone()
        .run_program_gate(
            fixture.gate_id.clone(),
            fixture.attempt_id,
            registry,
            running,
        )
        .await;
    let gate = store.task(&fixture.gate_id).unwrap().unwrap();
    let report = gate.latest_report().expect("程序门报告");
    assert_eq!(report.origin, ReportOrigin::Program);
    (gate.clone(), report.checks.clone())
}

#[tokio::test]
async fn all_green_is_program_pass_with_checks_in_the_report() {
    let fixture = gate_fixture(vec![
        GateCommand {
            command: "true".to_owned(),
            timeout_ms: None,
        },
        GateCommand {
            command: "printf ok".to_owned(),
            timeout_ms: None,
        },
    ])
    .await;
    let (gate, checks) = run(&fixture).await;
    assert_eq!(checks.len(), 2);
    assert!(
        checks
            .iter()
            .all(|check| check.outcome == GateCheckOutcome::Ran)
    );
    assert!(checks.iter().all(|check| check.exit_code == Some(0)));
    let verdict = gate.latest_verdict().expect("判定");
    assert_eq!(verdict.conclusion, GateConclusion::Pass);
    assert_eq!(verdict.judged_by, VerdictSource::Program);
    assert_eq!(verdict.commands_version, 1);
    let candidate = gate.latest_attempt().unwrap().handoffs[0].report_id.clone();
    assert!(gate.passed(&candidate));
}

#[tokio::test]
async fn one_nonzero_keeps_running_and_program_needs_fix() {
    let fixture = gate_fixture(vec![
        GateCommand {
            command: "true".to_owned(),
            timeout_ms: None,
        },
        GateCommand {
            command: "exit 3".to_owned(),
            timeout_ms: None,
        },
    ])
    .await;
    let (gate, checks) = run(&fixture).await;
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[1].exit_code, Some(3));
    let verdict = gate.latest_verdict().expect("判定");
    assert_eq!(verdict.conclusion, GateConclusion::NeedsFix);
    let candidate = gate.latest_attempt().unwrap().handoffs[0].report_id.clone();
    assert!(!gate.passed(&candidate));
    assert!(gate.needs_fix(&candidate).is_some());
}

#[tokio::test]
async fn timeout_is_undetermined_and_later_commands_are_skipped() {
    let fixture = gate_fixture(vec![
        GateCommand {
            command: "sleep 5".to_owned(),
            timeout_ms: Some(200),
        },
        GateCommand {
            command: "true".to_owned(),
            timeout_ms: None,
        },
    ])
    .await;
    let (gate, checks) = run(&fixture).await;
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0].outcome, GateCheckOutcome::TimedOut);
    assert_eq!(checks[1].outcome, GateCheckOutcome::Skipped);
    let verdict = gate.latest_verdict().expect("判定");
    assert_eq!(verdict.conclusion, GateConclusion::Undetermined);
    let candidate = gate.latest_attempt().unwrap().handoffs[0].report_id.clone();
    assert!(!gate.passed(&candidate));
    assert!(gate.needs_fix(&candidate).is_none());
}

#[tokio::test]
async fn command_env_has_no_aios_or_secret_names() {
    let fixture = gate_fixture(vec![
        GateCommand {
            command: "env".to_owned(),
            timeout_ms: None,
        },
        GateCommand {
            command: "true".to_owned(),
            timeout_ms: None,
        },
    ])
    .await;
    let (_gate, checks) = run(&fixture).await;
    let tail = &checks[0].tail;
    assert!(!tail.contains("AIOS_"), "{tail}");
    assert!(!tail.contains("TOKEN="), "{tail}");
    assert!(!tail.contains("KEY="), "{tail}");
}

#[test]
fn program_gate_serializes_commands_and_version() {
    let gate = MilestoneGate {
        commands: vec![GateCommand {
            command: "cargo test".to_owned(),
            timeout_ms: Some(5_000),
        }],
        commands_version: 2,
        checks: None,
    };
    let json = serde_json::to_string(&gate).unwrap();
    assert!(json.contains("commands_version"));
    let old: MilestoneGate = serde_json::from_str("{}").unwrap();
    assert!(!old.is_program_gate());
    assert_eq!(old.commands_version, 0);
}

#[tokio::test]
async fn program_gate_launch_effect_spawns_runner_without_a_session() {
    let fixture = gate_launch_fixture(vec![
        GateCommand {
            command: "true".to_owned(),
            timeout_ms: None,
        },
        GateCommand {
            command: "test -d .".to_owned(),
            timeout_ms: None,
        },
    ])
    .await;
    let store = fixture.runtime.store();
    store
        .enqueue_effect(
            EffectPayload::Launch {
                task_id: fixture.gate_id.clone(),
            },
            1_700_000_000_010,
        )
        .unwrap();
    let mut launched = 0;
    while let Ok(Some(claim)) = store.claim_effect(EffectKind::Launch, 1_700_000_000_011) {
        let gate_id = match &claim.payload {
            EffectPayload::Launch { task_id } => task_id.clone(),
            _ => unreachable!(),
        };
        if gate_id == fixture.gate_id {
            let _ = fixture.runtime.launch(claim).await;
            launched += 1;
            break;
        }
        store.complete_effect(&claim).unwrap();
    }
    assert_eq!(launched, 1);
    let mut report = None;
    for _ in 0..100 {
        let gate = store.task(&fixture.gate_id).unwrap().unwrap();
        if let Some(latest) = gate
            .reports
            .iter()
            .find(|report| report.origin == ReportOrigin::Program)
        {
            report = Some(latest.clone());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let report = report.expect("launch 入口应跑出程序门报告");
    assert_eq!(report.checks.len(), 2);
    assert_eq!(
        store
            .task(&fixture.gate_id)
            .unwrap()
            .unwrap()
            .latest_verdict()
            .unwrap()
            .conclusion,
        GateConclusion::Pass
    );
}

#[tokio::test]
async fn update_commands_bumps_version_and_old_verdict_does_not_match() {
    let fixture = gate_fixture(vec![GateCommand {
        command: "true".to_owned(),
        timeout_ms: None,
    }])
    .await;
    let (gate, _) = run(&fixture).await;
    let candidate = gate.latest_attempt().unwrap().handoffs[0].report_id.clone();
    assert!(gate.passed(&candidate));
    let store = fixture.runtime.store();
    let updated = store
        .update_gate_commands(
            &fixture.gate_id,
            vec![GateCommand {
                command: "false".to_owned(),
                timeout_ms: None,
            }],
            1_700_000_000_020,
        )
        .unwrap();
    assert_eq!(updated.commands_version(), 2);
    assert_eq!(updated.gate_commands()[0].command, "false");
    // 旧判定绑的是第 1 版，不再算这道门的通过。
    assert!(!updated.passed(&candidate));
    assert!(updated.needs_fix(&candidate).is_none());
    // 跑着的时候不许改。
    let gate_now = store.task(&fixture.gate_id).unwrap().unwrap();
    let handoff = gate_now.needs[0].handoff.clone().unwrap();
    store
        .begin_attempt_with(
            &fixture.gate_id,
            1_700_000_000_021,
            AttemptTrigger::GateRecheck {
                candidate: GateCandidate {
                    report_id: handoff.report_id.clone(),
                    requirement_version: handoff.requirement_version,
                },
            },
            vec![handoff],
        )
        .unwrap();
    assert!(matches!(
        store.update_gate_commands(
            &fixture.gate_id,
            vec![GateCommand {
                command: "true".to_owned(),
                timeout_ms: None,
            }],
            1_700_000_000_022,
        ),
        Err(TaskError::GateWhileRunning)
    ));
}

#[tokio::test]
async fn red_line_stop_settles_the_original_program_gate_command_and_report() {
    let fixture = gate_fixture(vec![GateCommand {
        command: "sleep 30".to_owned(),
        timeout_ms: Some(60_000),
    }])
    .await;
    let store = fixture.runtime.store();
    let gate = store.task(&fixture.gate_id).unwrap().unwrap();
    let root_id = gate.parent.clone().expect("门是图根的成员");
    let guarded_id = gate.needs[0].from.clone();
    let candidate = gate.needs[0].handoff.clone().expect("候选已交接");
    let before_gate = gate.clone();
    let before_guarded = store.task(&guarded_id).unwrap().unwrap();
    let before_guarded_stage = store.stage(&guarded_id).unwrap();

    let root = fixture
        .runtime
        .data_dir
        .join("gate-checks")
        .join(format!("{}-{}", fixture.gate_id, fixture.attempt_id.0));
    let registry = Arc::new(TaskRegistry::detached(root));
    let (registered_tx, mut registered_rx) =
        tokio::sync::mpsc::unbounded_channel::<tools::JobRegistered>();
    registry.set_on_registered(Arc::new(move |job| {
        drop(registered_tx.send(job.clone()));
    }));
    let running = Arc::new(RunningGate::new(fixture.attempt_id, Arc::clone(&registry)));
    fixture
        .runtime
        .gate_jobs
        .lock()
        .expect("程序门表锁被毒化")
        .insert(fixture.gate_id.as_str().to_owned(), Arc::clone(&running));
    let runner = {
        let runtime = fixture.runtime.clone();
        let gate_id = fixture.gate_id.clone();
        let attempt_id = fixture.attempt_id;
        let registry = Arc::clone(&registry);
        let running = Arc::clone(&running);
        tokio::spawn(async move {
            runtime
                .run_program_gate(gate_id, attempt_id, registry, running)
                .await;
        })
    };

    // 命令真实登记后才触发红线；通知来自原 TaskRegistry，不靠固定等待。
    let registered = tokio::time::timeout(Duration::from_secs(5), registered_rx.recv())
        .await
        .expect("命令登记通知应在有界时间内到达")
        .expect("命令登记通知");
    assert_eq!(registered.label, "sleep 30");
    assert!(!registered.id.is_empty());

    store
        .update_red_line(&root_id, |line| line.deadline_at = Some(1_699_999_999_999))
        .unwrap();
    fixture
        .runtime
        .clone()
        .check_red_lines_now(1_700_000_000_100)
        .await;
    tokio::time::timeout(Duration::from_secs(10), runner)
        .await
        .expect("runner 应在有界时间内交回")
        .expect("runner 任务");

    let gate_after = store.task(&fixture.gate_id).unwrap().unwrap();
    let report = gate_after.latest_report().expect("程序门正式报告");
    assert_eq!(report.attempt_id, fixture.attempt_id);
    assert_eq!(report.origin, ReportOrigin::Program);
    assert_eq!(report.checks[0].outcome, GateCheckOutcome::Stopped);
    assert_eq!(
        gate_after.latest_attempt().map(|attempt| attempt.id),
        Some(fixture.attempt_id),
        "不能被后来 Attempt 代替"
    );
    let verdict = gate_after.latest_verdict().expect("程序门判定");
    assert_eq!(verdict.conclusion, GateConclusion::Undetermined);
    assert_eq!(verdict.gate_report, report.id);
    assert_eq!(verdict.candidate.report_id, candidate.report_id);
    assert_eq!(
        verdict.candidate.requirement_version,
        candidate.requirement_version
    );
    assert!(!gate_after.passed(&candidate.report_id), "未确定不能放行");
    assert!(
        gate_after.needs_fix(&candidate.report_id).is_none(),
        "未确定不是需修正"
    );
    assert_eq!(
        store.stage(&fixture.gate_id).unwrap(),
        Stage::NeedsConditions
    );
    assert_eq!(
        store.stage(&guarded_id).unwrap(),
        before_guarded_stage,
        "程序门未确定不能放行候选"
    );
    assert_eq!(
        store.task(&guarded_id).unwrap().unwrap().reports,
        before_guarded.reports,
        "被把关任务的正式结果不能变"
    );

    let root_after = store.task(&root_id).unwrap().unwrap();
    let pause = root_after.red_line.paused.as_ref().expect("红线暂停请求");
    let result = pause.result.as_ref().expect("红线暂停结果");
    assert_eq!(result.outcome, RedLinePauseOutcome::FailedToSettle);
    assert_eq!(result.gates.len(), 1, "必须保存原程序门观察");
    let gate_fact = &result.gates[0];
    assert_eq!(gate_fact.task_id, fixture.gate_id);
    assert_eq!(gate_fact.attempt_id, fixture.attempt_id);
    assert_eq!(gate_fact.job_id.as_deref(), Some(registered.id.as_str()));
    assert_eq!(gate_fact.command, tasks::RedLinePauseGateCommand::Stopped);
    assert_eq!(gate_fact.runner, tasks::RedLinePauseGateRunner::Confirmed);
    assert_eq!(gate_fact.report_id.as_ref(), Some(&report.id));
    assert_eq!(gate_fact.conclusion, Some(GateConclusion::Undetermined));
    assert!(
        result.reason.contains("程序门检查已交回正式结果"),
        "摘要要说明程序门正式结果：{}",
        result.reason
    );
    assert!(
        !result.reason.contains(fixture.gate_id.as_str())
            && !result.reason.contains(registered.id.as_str()),
        "摘要不能透出程序门身份：{}",
        result.reason
    );
    let read = registry.output(&registered.id).expect("原命令还在登记表");
    assert!(
        read.view.status.is_terminal(),
        "原命令必须真实结束：{read:?}"
    );
    assert_eq!(
        gate_after.reports.len(),
        before_gate.reports.len() + 1,
        "只追加程序门正式报告"
    );
}

#[tokio::test]
async fn red_line_gate_stop_reads_a_normal_program_result_without_overwriting() {
    let fixture = gate_fixture(vec![GateCommand {
        command: "true".to_owned(),
        timeout_ms: None,
    }])
    .await;
    let (before, _) = run(&fixture).await;
    let report = before.latest_report().expect("正常程序门报告").clone();
    let verdict = before.latest_verdict().expect("正常程序门判定").clone();
    let registry = Arc::new(TaskRegistry::detached(
        fixture.runtime.data_dir().join("gate-settle-completion"),
    ));
    let running = Arc::new(RunningGate::new(fixture.attempt_id, registry));
    let completion_before_subscribe = GateRunCompletion {
        attempt_id: fixture.attempt_id,
        report_id: Some(tasks::ReportId::from("report-before-subscribe")),
        conclusion: Some(GateConclusion::Pass),
        attempt_end: None,
        confirmed: true,
    };
    // 先交回、后订阅：watch 必须保留这个值，不能被 SQLite 里同 Attempt 的正常报告掩盖。
    running.complete(completion_before_subscribe.clone());
    fixture
        .runtime
        .gate_jobs
        .lock()
        .expect("程序门表锁被毒化")
        .insert(fixture.gate_id.as_str().to_owned(), Arc::clone(&running));
    let stop = fixture
        .runtime
        .stop_program_gate_for_red_line(&fixture.gate_id, fixture.attempt_id, || {})
        .await;
    assert_eq!(stop.outcome, GateStopOutcome::Preparing);
    assert_eq!(
        stop.completion,
        Some(completion_before_subscribe),
        "完成值必须在订阅前已保存，不能靠 SQLite fallback"
    );
    let after = fixture
        .runtime
        .store()
        .task(&fixture.gate_id)
        .unwrap()
        .unwrap();
    assert_eq!(after.reports, before.reports, "正常报告不能被覆盖");
    assert_eq!(after.verdicts, before.verdicts, "正常判定不能被改写");
    assert_eq!(verdict.conclusion, GateConclusion::Pass);
    assert_eq!(report.id, before.latest_report().unwrap().id);
}

#[tokio::test]
async fn stopping_a_program_gate_is_undetermined_not_pass() {
    let fixture = gate_launch_fixture(vec![GateCommand {
        command: "sleep 5".to_owned(),
        timeout_ms: None,
    }])
    .await;
    let store = fixture.runtime.store();
    // 跳过被把关任务的 launch 效果，手动替门排一次 launch 并走 runtime.launch 入口。
    let mut launched = false;
    loop {
        let claim = store
            .claim_effect(EffectKind::Launch, 1_700_000_000_010)
            .unwrap();
        let Some(claim) = claim else { break };
        if matches!(&claim.payload, EffectPayload::Launch { task_id } if *task_id == fixture.gate_id)
        {
            let _ = fixture.runtime.launch(claim).await;
            launched = true;
            break;
        }
        store.complete_effect(&claim).unwrap();
    }
    assert!(launched);
    for _ in 0..100 {
        if store
            .task(&fixture.gate_id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_none())
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let response = fixture
        .runtime
        .stop_task(fixture.gate_id.as_str(), StopMode::Now)
        .await
        .unwrap();
    assert!(response.stopped);
    let mut gate = None;
    for _ in 0..200 {
        let loaded = store.task(&fixture.gate_id).unwrap().unwrap();
        if loaded
            .reports
            .iter()
            .any(|report| report.origin == ReportOrigin::Program)
        {
            gate = Some(loaded);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let gate = gate.expect("停止后应有未确定报告");
    let report = gate.latest_report().unwrap();
    assert_eq!(report.checks[0].outcome, GateCheckOutcome::Stopped);
    assert_eq!(
        gate.latest_verdict().unwrap().conclusion,
        GateConclusion::Undetermined
    );
    assert_eq!(
        store.stage(&fixture.gate_id).unwrap(),
        Stage::NeedsConditions
    );
    assert!(!gate.passed(&gate.latest_attempt().unwrap().handoffs[0].report_id));
}

/// 红线在门已准备、命令尚未 start 时关闭：一条命令也不起，程序门仍写未确定，
/// 不把准入拒绝算成起不来或通过。
#[tokio::test]
async fn red_line_closed_program_gate_starts_no_command_and_is_undetermined() {
    // 命令目标放在另建的临时目录：有产物就是「命令被启动过」的判据。
    let markers = tempfile::tempdir().unwrap();
    let first = markers.path().join("first-command-ran");
    let second = markers.path().join("second-command-ran");
    let fixture = gate_fixture(vec![
        GateCommand {
            command: format!("printf ran > '{}'", first.display()),
            timeout_ms: None,
        },
        GateCommand {
            command: format!("printf ran > '{}'", second.display()),
            timeout_ms: None,
        },
    ])
    .await;
    let store = fixture.runtime.store();
    let gate = store.task(&fixture.gate_id).unwrap().unwrap();
    let root_id = gate.parent.clone().expect("门是图根的成员");
    // 根从门的父链找；硬期限已到，先写上线再按观察值保存到线暂停。
    let deadline = 1_699_999_999_999;
    store
        .update_red_line(&root_id, |line| line.deadline_at = Some(deadline))
        .unwrap();
    let paused = store
        .request_red_line_pause(
            &root_id,
            "deadline",
            None,
            Some(deadline),
            "test-gate-command-admission",
            1_700_000_000_100,
        )
        .unwrap();
    assert!(paused.is_some(), "根应保存到线暂停请求");

    // 只走修后的生产 run_program_gate，等它的正式返回；不靠 sleep 或旧行为重现。
    let (gate, checks) = run(&fixture).await;

    assert!(!first.exists(), "首命令没启动");
    assert!(!second.exists(), "后续命令没跑");
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0].outcome, GateCheckOutcome::Skipped);
    assert_eq!(checks[1].outcome, GateCheckOutcome::Skipped);
    assert_eq!(checks[0].exit_code, None);
    assert!(
        checks[0].tail.contains(root_id.as_str()),
        "首条要留下原准入理由：{}",
        checks[0].tail
    );
    let report = gate.latest_report().expect("程序门报告");
    assert_eq!(report.origin, ReportOrigin::Program);
    assert_eq!(report.attempt_id, fixture.attempt_id);
    assert!(
        report.summary.contains("准入关闭"),
        "报告要说明准入关闭：{}",
        report.summary
    );
    let verdict = gate.latest_verdict().expect("判定");
    assert_eq!(verdict.conclusion, GateConclusion::Undetermined);
    assert_eq!(verdict.judged_by, VerdictSource::Program);
    let attempt = gate.latest_attempt().expect("原 Attempt");
    assert_eq!(attempt.id, fixture.attempt_id);
    assert!(attempt.ended_at.is_some());
    let candidate = attempt.handoffs[0].report_id.clone();
    assert!(!gate.passed(&candidate));
    assert!(gate.needs_fix(&candidate).is_none());
}

#[tokio::test]
async fn boot_scan_marks_an_open_program_gate_interrupted_with_restart() {
    let fixture = gate_launch_fixture(vec![GateCommand {
        command: "true".to_owned(),
        timeout_ms: None,
    }])
    .await;
    let store = fixture.runtime.store();
    let gate = store.task(&fixture.gate_id).unwrap().unwrap();
    let handoff = gate.needs[0].handoff.clone().unwrap();
    store
        .begin_attempt_with(
            &fixture.gate_id,
            1_700_000_000_010,
            AttemptTrigger::GateRecheck {
                candidate: GateCandidate {
                    report_id: handoff.report_id.clone(),
                    requirement_version: handoff.requirement_version,
                },
            },
            vec![handoff],
        )
        .unwrap();
    let boot = BootId::from("boot-t057");
    let scan = store.scan_at_boot(&boot, 1_700_000_000_011).unwrap();
    assert!(scan.interrupted.contains(&fixture.gate_id));
    let gate = store.task(&fixture.gate_id).unwrap().unwrap();
    assert_eq!(
        gate.latest_attempt().unwrap().end,
        Some(AttemptEnd::Interrupted)
    );
    assert!(
        store
            .effect_pending(EffectKind::Restart, boot.as_str())
            .unwrap()
    );
}

#[tokio::test]
async fn gate_check_again_queues_launch_only_after_undetermined() {
    let fixture = gate_fixture(vec![GateCommand {
        command: "sleep 5".to_owned(),
        timeout_ms: Some(100),
    }])
    .await;
    let _ = run(&fixture).await;
    let store = fixture.runtime.store();
    fixture
        .runtime
        .gate_check_again(&fixture.gate_id)
        .expect("未确定后可以重跑");
    assert!(
        store
            .effect_pending(EffectKind::Launch, fixture.gate_id.as_str())
            .unwrap()
    );
}

#[tokio::test]
async fn gate_check_again_refuses_four_other_states() {
    let fixture = gate_fixture(vec![
        GateCommand {
            command: "true".to_owned(),
            timeout_ms: None,
        },
        GateCommand {
            command: "printf ok".to_owned(),
            timeout_ms: None,
        },
    ])
    .await;
    let _ = run(&fixture).await;
    let store = fixture.runtime.store();
    let error = fixture
        .runtime
        .gate_check_again(&fixture.gate_id)
        .expect_err("通过后不再重跑");
    assert!(error.contains("不是未确定/被打断"), "{error}");

    // 候选变了：被把关任务又交一份 ready 结果。
    let gate = store.task(&fixture.gate_id).unwrap().unwrap();
    let guarded = store.task(&gate.needs[0].from).unwrap().unwrap();
    if let Some(open) = guarded
        .latest_attempt()
        .filter(|attempt| attempt.ended_at.is_none())
    {
        store
            .end_attempt(
                &guarded.id,
                open.id,
                1_700_000_000_030,
                AttemptEnd::Reported,
            )
            .ok();
    }
    let attempt = store.begin_attempt(&guarded.id, 1_700_000_000_031).unwrap();
    store
        .record_report(
            &guarded.id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "又改了一版".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            1_700_000_000_032,
        )
        .unwrap();
    let error = fixture
        .runtime
        .gate_check_again(&fixture.gate_id)
        .expect_err("候选变了不重跑");
    assert!(error.contains("候选"), "{error}");

    // 普通任务不是门。
    let task = store
        .create_task(
            NewTask {
                quote: None,
                quote_source: None,
                kind_note: None,
                authorized: None,
                project_id: None,
                cwd_source: None,
                title: "普通任务".to_owned(),
                requirement: "做".to_owned(),
                dod: "好".to_owned(),
                cwd: std::path::PathBuf::from("/tmp"),
                conversation: ConversationId::new("kind-1"),
                model: ModelChoice {
                    connection: "deepseek".to_owned(),
                    model: "deepseek-flash".to_owned(),
                    effort_wanted: "high".to_owned(),
                },
                tools: THIN_TOOLS.iter().map(|name| (*name).to_owned()).collect(),
                flow: None,
            },
            1_700_000_000_033,
        )
        .unwrap();
    let error = fixture
        .runtime
        .gate_check_again(&task.id)
        .expect_err("普通任务不是门");
    assert!(error.contains("不是门"), "{error}");
}

#[tokio::test]
async fn interrupted_program_gate_can_be_rerun_but_not_resumed() {
    let fixture = gate_launch_fixture(vec![GateCommand {
        command: "true".to_owned(),
        timeout_ms: None,
    }])
    .await;
    let store = fixture.runtime.store();
    let gate = store.task(&fixture.gate_id).unwrap().unwrap();
    let handoff = gate.needs[0].handoff.clone().unwrap();
    store
        .begin_attempt_with(
            &fixture.gate_id,
            1_700_000_000_040,
            AttemptTrigger::GateRecheck {
                candidate: GateCandidate {
                    report_id: handoff.report_id.clone(),
                    requirement_version: handoff.requirement_version,
                },
            },
            vec![handoff],
        )
        .unwrap();
    let boot = BootId::from("boot-t057-resume");
    store.scan_at_boot(&boot, 1_700_000_000_041).unwrap();
    let error = fixture
        .runtime
        .resume_task(&fixture.gate_id)
        .await
        .expect_err("程序门没有会话可接");
    assert!(error.contains("gate_check_again"), "{error}");
    fixture
        .runtime
        .gate_check_again(&fixture.gate_id)
        .expect("被打断后可以重跑");
    assert!(
        store
            .effect_pending(EffectKind::Launch, fixture.gate_id.as_str())
            .unwrap()
    );
}

#[tokio::test]
async fn gate_check_again_refuses_changed_commands_version() {
    let fixture = gate_fixture(vec![GateCommand {
        command: "true".to_owned(),
        timeout_ms: None,
    }])
    .await;
    let _ = run(&fixture).await;
    fixture
        .runtime
        .store()
        .update_gate_commands(
            &fixture.gate_id,
            vec![GateCommand {
                command: "false".to_owned(),
                timeout_ms: None,
            }],
            1_700_000_000_030,
        )
        .unwrap();
    let error = fixture
        .runtime
        .gate_check_again(&fixture.gate_id)
        .expect_err("命令版本变了不重跑");
    assert!(error.contains("命令已经改过"), "{error}");
}

#[tokio::test]
async fn candidate_changes_while_gate_runs_then_new_candidate_gets_verdict() {
    let fixture = gate_launch_fixture(vec![
        GateCommand {
            command: "sleep 3".to_owned(),
            timeout_ms: None,
        },
        GateCommand {
            command: "true".to_owned(),
            timeout_ms: None,
        },
    ])
    .await;
    let store = fixture.runtime.store();
    let id = fixture.gate_id.as_str();
    let mut launched = false;
    while let Some(claim) = store
        .claim_effect(EffectKind::Launch, 1_700_000_000_010)
        .unwrap()
    {
        let task_id = match &claim.payload {
            EffectPayload::Launch { task_id } => task_id.clone(),
            _ => unreachable!(),
        };
        if task_id == fixture.gate_id {
            let _ = fixture.runtime.launch(claim).await;
            launched = true;
            break;
        }
        store.complete_effect(&claim).unwrap();
    }
    assert!(launched, "门 launch 效果应能领到");
    let mut running = false;
    for _ in 0..300 {
        let gate = store.task(&fixture.gate_id).unwrap().unwrap();
        if gate
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_none())
        {
            running = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(running, "门应先在跑 sleep 3");
    let gate = store.task(&fixture.gate_id).unwrap().unwrap();
    let guarded_id = gate.needs[0].from.clone();
    let guarded = store.task(&guarded_id).unwrap().unwrap();
    if let Some(open) = guarded
        .latest_attempt()
        .filter(|attempt| attempt.ended_at.is_none())
    {
        store
            .end_attempt(
                &guarded_id,
                open.id,
                1_700_000_000_020,
                AttemptEnd::Reported,
            )
            .unwrap();
    }
    let attempt = store.begin_attempt(&guarded_id, 1_700_000_000_021).unwrap();
    let new_report = store
        .record_report(
            &guarded_id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "第二份".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            1_700_000_000_022,
        )
        .unwrap();
    let _ = id;
    // 第一次门跑完后，F1 会排一次 launch；测试里没有常驻效果泵，手动领并开第二轮。
    for _ in 0..200 {
        let gate = store.task(&fixture.gate_id).unwrap().unwrap();
        if gate
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_some())
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let mut second = false;
    for _ in 0..300 {
        if let Some(claim) = store
            .claim_effect(EffectKind::Launch, i64::MAX / 2)
            .unwrap()
        {
            let task_id = match &claim.payload {
                EffectPayload::Launch { task_id } => task_id.clone(),
                _ => unreachable!(),
            };
            if task_id == fixture.gate_id {
                let _ = fixture.runtime.launch(claim).await;
                second = true;
                break;
            }
            store.complete_effect(&claim).unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(second, "F1 应对最新候选排第二次 launch");
    let mut seen = false;
    for _ in 0..500 {
        let gate = store.task(&fixture.gate_id).unwrap().unwrap();
        let reports = gate
            .reports
            .iter()
            .filter(|report| report.origin == ReportOrigin::Program)
            .count();
        if reports >= 2
            && gate
                .latest_verdict()
                .is_some_and(|verdict| verdict.candidate.report_id == new_report)
        {
            seen = true;
            assert_eq!(
                gate.latest_verdict().unwrap().conclusion,
                GateConclusion::Pass
            );
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    if !seen {
        let gate = store.task(&fixture.gate_id).unwrap().unwrap();
        eprintln!(
            "F1 DEBUG attempts={:?} reports={} verdicts={:?} handoff={:?} launch_pending={}",
            gate.latest_attempt()
                .map(|attempt| (attempt.id, attempt.ended_at, attempt.end)),
            gate.reports.len(),
            gate.verdicts
                .iter()
                .map(|verdict| (verdict.candidate.report_id.clone(), verdict.conclusion))
                .collect::<Vec<_>>(),
            gate.needs[0]
                .handoff
                .as_ref()
                .map(|handoff| handoff.report_id.clone()),
            store
                .effect_pending(EffectKind::Launch, gate.id.as_str())
                .unwrap()
        );
    }
    assert!(seen, "门跑完后应自动对最新候选再跑并出判定");
}

fn insert_gate(
    runtime: &Arc<TaskRuntime>,
    id: &TaskId,
    attempt_id: AttemptId,
    registry: &Arc<TaskRegistry>,
    job_id: Option<String>,
) {
    let running = Arc::new(RunningGate::new(attempt_id, Arc::clone(registry)));
    *running.job_id.lock().expect("程序门 job 锁被毒化") = job_id;
    runtime
        .gate_jobs
        .lock()
        .expect("程序门表锁被毒化")
        .insert(id.as_str().to_owned(), running);
}

#[tokio::test]
async fn stop_gate_reports_not_running_for_another_attempt() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = open_runtime(directory.path());
    let id = TaskId::from("gate-stop-attempt");
    let registry = Arc::new(TaskRegistry::detached(directory.path().join("jobs")));
    insert_gate(&runtime, &id, AttemptId(7), &registry, None);
    let outcome = runtime
        .stop_gate_commands(&id, AttemptId(8), "测试停")
        .await;
    assert_eq!(outcome, GateStopOutcome::NotRunning);
}

#[tokio::test]
async fn stop_gate_reports_preparing_before_command_registration() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = open_runtime(directory.path());
    let id = TaskId::from("gate-stop-preparing");
    let registry = Arc::new(TaskRegistry::detached(directory.path().join("jobs")));
    insert_gate(&runtime, &id, AttemptId(7), &registry, None);
    let outcome = runtime
        .stop_gate_commands(&id, AttemptId(7), "测试停")
        .await;
    assert_eq!(outcome, GateStopOutcome::Preparing);
}

#[tokio::test]
async fn stop_gate_reports_unconfirmed_for_missing_command_record() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = open_runtime(directory.path());
    let id = TaskId::from("gate-stop-missing");
    let registry = Arc::new(TaskRegistry::detached(directory.path().join("jobs")));
    insert_gate(
        &runtime,
        &id,
        AttemptId(7),
        &registry,
        Some("bash-missing".to_owned()),
    );
    let outcome = runtime
        .stop_gate_commands(&id, AttemptId(7), "测试停")
        .await;
    assert_eq!(outcome, GateStopOutcome::Unconfirmed);
}

#[tokio::test]
async fn stop_gate_reports_stopped_after_real_command_terminates() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = open_runtime(directory.path());
    let id = TaskId::from("gate-stop-real");
    let registry = Arc::new(TaskRegistry::detached(directory.path().join("jobs")));
    let job_id = registry
        .start(
            tools::JobSpec {
                command: "sleep 30".to_owned(),
                cwd: directory.path().to_path_buf(),
                env: Vec::new(),
                label: "sleep 30".to_owned(),
                tool_call: None,
                turn: 0,
                sandbox: None,
            },
            true,
        )
        .expect("起检查命令");
    insert_gate(&runtime, &id, AttemptId(7), &registry, Some(job_id.clone()));
    let outcome = runtime
        .stop_gate_commands(&id, AttemptId(7), "测试停")
        .await;
    assert_eq!(outcome, GateStopOutcome::Stopped, "真实收束应报已停");
    let read = registry.output(&job_id).expect("job 还在表里");
    assert!(
        read.view.status.is_terminal(),
        "停后命令必须真的到终态：{read:?}"
    );
}

/// 测试失败或超时也要放开控制屏障，避免阻塞线程一直卡着。
struct ReleaseOnDrop(Option<std::sync::mpsc::Sender<()>>);

impl ReleaseOnDrop {
    fn release(mut self) {
        if let Some(tx) = self.0.take() {
            tx.send(()).expect("放开 running 表锁");
        }
    }
}

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            match tx.send(()) {
                Ok(()) | Err(_) => {}
            }
        }
    }
}

/// 同步准入拒绝只收本次新开的宿主/会话写者：同一个已建但没派送的 Attempt 记
/// NotOpened，不写普通失败报告、不留 running 项、不碰原 Launch 效果行。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn launch_admission_rejection_keeps_the_same_attempt_not_opened_and_launch_row() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = open_runtime(directory.path());
    let store = runtime.store();
    let task = store
        .create_task(draft("准入拒绝"), 1_700_000_000_000)
        .expect("建任务");
    store
        .update_red_line(&task.id, |line| {
            line.deadline_at = Some(1_699_999_999_000);
        })
        .expect("写硬期限");
    store
        .enqueue_effect(
            EffectPayload::Launch {
                task_id: task.id.clone(),
            },
            1_700_000_000_000,
        )
        .expect("原 Launch 效果");
    let claim = store
        .claim_effect(EffectKind::Launch, 1_700_000_000_001)
        .expect("领 Launch 效果")
        .expect("原 Launch 行");
    let effect_before = store
        .due_effects(EffectKind::Launch, i64::MAX)
        .expect("读 Launch 效果")
        .into_iter()
        .find(|claim| claim.key == task.id.as_str())
        .expect("原 Launch 行");

    // 用生产 running 表锁卡住 open_attempt 的登记点：launch 先落 Attempt，随后在
    // 登记 running 前停住；此时落正式到线暂停，再放锁让真实发送许可拒绝。
    // 锁由单独的阻塞线程持有，避免测试 future 在 await 上握着 std 锁。
    let (holding_tx, holding_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release = ReleaseOnDrop(Some(release_tx));
    let blocker_runtime = Arc::clone(&runtime);
    let blocker = std::thread::spawn(move || {
        let _running = blocker_runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化");
        holding_tx.send(()).expect("通知已持锁");
        match release_rx.recv() {
            Ok(()) | Err(_) => {}
        }
    });
    holding_rx.recv().expect("等 running 表锁被持住");
    // begin_attempt 在提交事务时经 save_task 发原 task-changed；同 Store 读到时
    // 事务已经提交。用它等 Attempt 落库，不另加生产钩子，也不轮询。
    let mut changed = runtime.subscribe_task_changed();
    let launch_runtime = Arc::clone(&runtime);
    let launch = tokio::spawn(async move { launch_runtime.launch(claim).await });
    let attempt_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match changed.recv().await {
                Ok(changed_id) if changed_id == task.id.as_str() => {
                    if let Some(attempt) = store
                        .task(&task.id)
                        .expect("读任务")
                        .and_then(|task| task.latest_attempt().map(|attempt| attempt.id))
                    {
                        break attempt;
                    }
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    panic!("task-changed 通道关闭")
                }
            }
        }
    })
    .await
    .expect("等到同一个 Attempt 落库");
    store
        .request_red_line_pause(
            &task.id,
            "deadline",
            None,
            Some(1_699_999_999_000),
            "open-attempt-reject",
            1_700_000_000_002,
        )
        .expect("暂停写库")
        .expect("条件成立应写暂停");
    release.release();
    blocker.join().expect("锁线程结束");

    let opened = tokio::time::timeout(Duration::from_secs(5), launch)
        .await
        .expect("launch 要结束")
        .expect("launch 不 panic");
    assert!(!opened, "同步准入拒绝不能算已派发");

    let stored = store.task(&task.id).expect("读任务").expect("任务还在");
    assert_eq!(
        stored
            .runs
            .iter()
            .map(|run| run.attempts.len())
            .sum::<usize>(),
        1,
        "原 Attempt 列表只能有这一条"
    );
    let attempt = stored.latest_attempt().expect("同一 Attempt");
    assert_eq!(attempt.id, attempt_id, "不能制造新的 Attempt");
    assert_eq!(
        attempt.end,
        Some(AttemptEnd::NotOpened),
        "确认没有派送的同一次 Attempt 记 NotOpened"
    );
    assert!(stored.reports.is_empty(), "真拒绝不能写普通失败报告");
    assert!(
        !runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .values()
            .any(|entry| entry.task_id == task.id && entry.attempt_id == attempt_id),
        "拒绝后不能留下这次新开的 running 项"
    );
    let conversation = attempt.conversation.as_ref().expect("已 attach 的会话写者");
    let session = session::SessionStore::open_read_only(
        runtime.data_dir(),
        &SessionId::parse(conversation.as_str()).expect("会话 id"),
    )
    .expect("读会话日志");
    assert!(
        !session
            .events()
            .iter()
            .any(|event| matches!(event.kind, session::EventKind::InboxSpliced { .. })),
        "同步拒绝不能在真实会话里留下 inbox splice"
    );
    let effect_after = store
        .due_effects(EffectKind::Launch, i64::MAX)
        .expect("读 Launch 效果")
        .into_iter()
        .find(|claim| claim.key == task.id.as_str())
        .expect("原 Launch 行还在");
    assert_eq!(
        effect_after, effect_before,
        "原 Launch 的 key/due/seq/generation/payload 必须原样保留"
    );
}

/// 普通里程碑写检查的首次任务书：原 Attempt 已建、真实同步提交前落原根暂停，
/// 拒绝只收本次新宿主和同一个未派送 Attempt；原 Launch、报告和检查版本不动。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn write_check_admission_rejection_keeps_launch_row_and_same_attempt_not_opened() {
    let fixture = gate_launch_fixture(Vec::new()).await;
    let store = fixture.runtime.store();
    let gate = store.task(&fixture.gate_id).unwrap().unwrap();
    let root_id = gate.parent.clone().expect("图根");
    let deadline = 1_700_000_000_100;
    store
        .update_red_line(&root_id, |line| line.deadline_at = Some(deadline))
        .unwrap();

    // 图里可能还有别的 Launch；先完成它们，留下本次写检查门的原 Launch。
    let mut claim = None;
    while let Ok(Some(candidate)) = store.claim_effect(EffectKind::Launch, 1_700_000_000_101) {
        if matches!(
            &candidate.payload,
            EffectPayload::Launch { task_id } if *task_id == fixture.gate_id
        ) {
            claim = Some(candidate);
            break;
        }
        store.complete_effect(&candidate).unwrap();
    }
    let claim = claim.expect("写检查门的原 Launch");
    let launch_before = store
        .due_effects(EffectKind::Launch, i64::MAX)
        .expect("读 Launch 效果")
        .into_iter()
        .find(|candidate| candidate.key == fixture.gate_id.as_str())
        .expect("原 Launch 行");
    assert_eq!(launch_before, claim, "领到的就是原 Launch 行");
    let gate_before = store.task(&fixture.gate_id).unwrap().unwrap();
    assert!(gate_before.runs.is_empty(), "起跑前没有写检查 Attempt");
    assert!(gate_before.gate_checks().is_none(), "起跑前没有检查版本");
    let reports_before = gate_before.reports.clone();
    assert!(
        fixture.runtime.reserve_launch(fixture.gate_id.as_str()),
        "测试先按真实调用方占起跑预约"
    );

    // 用生产 running 表锁卡住 attach 之后的登记点：写检查 Attempt 已落库，
    // 还没到真正的 send。锁由单独阻塞线程持有，测试 future 不在 await 上持锁。
    let (holding_tx, holding_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release = ReleaseOnDrop(Some(release_tx));
    let blocker_runtime = Arc::clone(&fixture.runtime);
    let blocker = std::thread::spawn(move || {
        let _running = blocker_runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化");
        holding_tx.send(()).expect("通知已持锁");
        match release_rx.recv() {
            Ok(()) | Err(_) => {}
        }
    });
    holding_rx.recv().expect("等 running 表锁被持住");
    // begin_attempt 经 save_task 发原 task-changed；同 Store 读到时事务已提交。
    let mut changed = fixture.runtime.subscribe_task_changed();
    let launch_runtime = Arc::clone(&fixture.runtime);
    let launch = tokio::spawn(async move { launch_runtime.launch(claim).await });
    let attempt_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match changed.recv().await {
                Ok(changed_id) if changed_id == fixture.gate_id.as_str() => {
                    if let Some(attempt) = store
                        .task(&fixture.gate_id)
                        .expect("读任务")
                        .and_then(|task| task.latest_attempt().map(|attempt| attempt.id))
                    {
                        break attempt;
                    }
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    panic!("task-changed 通道关闭")
                }
            }
        }
    })
    .await
    .expect("等到写检查 Attempt 落库");
    store
        .request_red_line_pause(
            &root_id,
            "deadline",
            None,
            Some(deadline),
            "write-check-reject",
            1_700_000_000_102,
        )
        .unwrap()
        .expect("原根应写暂停");
    release.release();
    blocker.join().expect("锁线程结束");

    let opened = tokio::time::timeout(Duration::from_secs(5), launch)
        .await
        .expect("launch 要结束")
        .expect("launch 不 panic");
    assert!(!opened, "写检查同步拒绝不能算已派发");
    // 真实 launch 调用者在 false 后释放预约；这里按同一条调用路径收尾。
    fixture.runtime.release_seat(fixture.gate_id.as_str());
    assert_eq!(fixture.runtime.used_seats(), 0, "调用者应释放起跑预约");

    let gate_after = store.task(&fixture.gate_id).unwrap().unwrap();
    let attempts: Vec<_> = gate_after
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .collect();
    assert_eq!(attempts.len(), 1, "只能有写检查这一条 Attempt");
    assert_eq!(attempts[0].id, attempt_id, "不能制造另一条 Attempt");
    assert_eq!(attempts[0].end, Some(AttemptEnd::NotOpened));
    assert_eq!(gate_after.reports, reports_before, "不能新增普通失败报告");
    assert!(gate_after.gate_checks().is_none(), "不能写检查版本");
    let launch_after = store
        .due_effects(EffectKind::Launch, i64::MAX)
        .expect("读 Launch 效果")
        .into_iter()
        .find(|candidate| candidate.key == fixture.gate_id.as_str())
        .expect("原 Launch 行还在");
    assert_eq!(
        launch_after, launch_before,
        "原 Launch 的 key/due/seq/generation/payload 必须原样保留"
    );

    let conversation = attempts[0]
        .conversation
        .as_ref()
        .expect("写检查 Attempt 已 attach 会话");
    let session = session::SessionStore::open_read_only(
        fixture.runtime.data_dir(),
        &SessionId::parse(conversation.as_str()).expect("会话 id"),
    )
    .expect("读写检查会话");
    assert!(
        !session
            .events()
            .iter()
            .any(|event| matches!(event.kind, session::EventKind::InboxSpliced { .. })),
        "同步拒绝不能在写检查会话留下 inbox splice"
    );
    assert!(
        !session
            .events()
            .iter()
            .any(|event| matches!(event.kind, session::EventKind::UserMessage { .. })),
        "同步拒绝不能留下写检查任务书"
    );
    assert!(
        !fixture
            .runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .values()
            .any(|entry| entry.task_id == fixture.gate_id && entry.attempt_id == attempt_id),
        "拒绝后不能留下写检查 running 项"
    );
    drop(
        session::SessionStore::open(
            fixture.runtime.data_dir(),
            &SessionId::parse(conversation.as_str()).expect("会话 id"),
        )
        .expect("拒绝后写检查会话写锁必须已释放"),
    );
}

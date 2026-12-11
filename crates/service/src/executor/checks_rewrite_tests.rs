//! 里程碑检查改版的 Kind 工具入口：按用户要求改一版、记理由、旧版留着。

use std::sync::{Arc, Mutex, Weak};

use model::{DEFAULT_CONTEXT_WINDOW, Effort};
use tasks::{
    AttemptEnd, AttemptTrigger, ConversationId, EffectKind, EffectPayload, GateCandidate,
    GateCheckItem, GateCheckKind, Handoff, ModelChoice, NewGraph, NewSubtask, NewTask, ReportId,
    ReportOrigin, ReportState, Store, TaskPolicy,
};

use super::*;
use crate::root::RootSessionOptions;

/// 测试凭证：只过 admit，不真的取 key（这个用例在开核验会话之前就停了）。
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

fn open_runtime(data_dir: &std::path::Path) -> Arc<TaskRuntime> {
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

/// 建一张门图，给门写好第 1 版检查（一条判据），返回门任务。
fn gate_with_first_checks() -> (tempfile::TempDir, Arc<TaskRuntime>, Task) {
    gate_with_checks(vec![GateCheckItem {
        kind: GateCheckKind::Criteria,
        text: "交付里有证据".to_owned(),
        command: None,
    }])
}

/// 建一张门图，给门写好第 1 版检查（给定条目），返回门任务。
fn gate_with_checks(items: Vec<GateCheckItem>) -> (tempfile::TempDir, Arc<TaskRuntime>, Task) {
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
                program_gate: Vec::new(),
                task: draft("独立核查"),
                policy: TaskPolicy::default(),
                after: vec![0],
                milestone: true,
            },
        ],
    };
    let root = store.create_graph(graph, 1).unwrap();
    store.confirm_graph(&root.id, 2).unwrap();
    let children = store.children(&root.id).unwrap();
    let guarded = children[0].clone();
    let gate = children[1].clone();
    let guarded_attempt = store.begin_attempt(&guarded.id, 3).unwrap();
    store
        .record_report(
            &guarded.id,
            guarded_attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "做完了".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            4,
        )
        .unwrap();
    let gate_attempt = store
        .begin_attempt_with(&gate.id, 5, AttemptTrigger::GateCheckWrite, Vec::new())
        .unwrap();
    store.write_gate_checks(&gate.id, 1, items, "", 6).unwrap();
    store
        .end_attempt(&gate.id, gate_attempt, 7, AttemptEnd::Reported)
        .unwrap();
    let runtime = open_runtime(directory.path());
    let gate = runtime.store().task(&gate.id).unwrap().unwrap();
    (directory, runtime, gate)
}

fn rewrite_call(args: serde_json::Value) -> ToolCall {
    ToolCall {
        id: "call-rewrite".to_owned(),
        name: "gate_checks_rewrite".to_owned(),
        arguments: args.to_string(),
    }
}

#[tokio::test]
async fn kind_tool_rewrites_checks_with_reason_and_keeps_old_version() {
    let (_directory, runtime, gate) = gate_with_first_checks();
    let tool = GateChecksRewriteTool::new(Arc::clone(&runtime));
    let context = ToolContext::with_session(
        runtime.data_dir(),
        Arc::new(tools::ToolSessionState::new(
            runtime.data_dir(),
            "gate-rewrite",
        )),
    );
    let call = rewrite_call(serde_json::json!({
        "task_id": gate.id.as_str(),
        "reason": "用户说检查里要加一条交付检查",
        "items": [
            {"kind": "criteria", "text": "交付里有证据"},
            {"kind": "criteria", "text": "交付里有 README"}
        ]
    }));
    let result = tool.execute(call, &context).await;
    assert!(!result.is_error, "{}", result.content);
    assert!(result.content.contains("第 2 版"), "{}", result.content);
    let gate_now = runtime.store().task(&gate.id).unwrap().unwrap();
    let checks = gate_now.gate_checks().expect("检查");
    assert_eq!(checks.version, 2);
    assert_eq!(checks.versions.len(), 2);
    assert_eq!(checks.versions[0].items.len(), 1, "旧版还留着");
    assert_eq!(checks.current().items.len(), 2);
    assert_eq!(checks.current().reason, "用户说检查里要加一条交付检查");
    assert_eq!(checks.current().items[1].text, "交付里有 README".to_owned());

    // 核验 Attempt 在跑时改版被拒。
    runtime
        .store()
        .begin_attempt_with(
            &gate.id,
            8,
            AttemptTrigger::GateRecheck {
                candidate: GateCandidate {
                    report_id: ReportId::from("report-8"),
                    requirement_version: 1,
                },
            },
            vec![Handoff {
                report_id: ReportId::from("report-8"),
                requirement_version: 1,
                summary: "候选".to_owned(),
            }],
        )
        .unwrap();
    let refused = tool
        .execute(
            rewrite_call(serde_json::json!({
                "task_id": gate.id.as_str(),
                "reason": "再改一版",
                "items": [{"kind": "criteria", "text": "换一条"}]
            })),
            &context,
        )
        .await;
    assert!(refused.is_error, "核验 Attempt 在跑时不该改版");
    let gate_after = runtime.store().task(&gate.id).unwrap().unwrap();
    assert_eq!(
        gate_after.gate_checks().unwrap().version,
        2,
        "被拒时不加版本"
    );
}

/// 检查命令跑着时点立即停：结束命令、Attempt 记 stopped、不开核验会话。
#[tokio::test]
async fn stopping_milestone_checks_stops_the_command_and_keeps_the_verifier_closed() {
    let (_directory, runtime, gate) = gate_with_checks(vec![GateCheckItem {
        kind: GateCheckKind::Executable,
        text: "跑一个长命令".to_owned(),
        command: Some("sleep 5".to_owned()),
    }]);
    let store = runtime.store();
    let mut launched = false;
    loop {
        let claim = store
            .claim_effect(EffectKind::Launch, 1_700_000_000_000)
            .unwrap();
        let Some(claim) = claim else { break };
        if matches!(&claim.payload, EffectPayload::Launch { task_id } if *task_id == gate.id) {
            let _ = runtime.launch(claim).await;
            launched = true;
            break;
        }
        store.complete_effect(&claim).unwrap();
    }
    assert!(launched, "门应被排进 launch");
    // 等检查命令真的跑起来（job 已登记）。
    let mut running = false;
    for _ in 0..300 {
        let started = runtime
            .gate_jobs
            .lock()
            .expect("程序门表锁被毒化")
            .get(gate.id.as_str())
            .is_some_and(|running| {
                running
                    .job_id
                    .lock()
                    .expect("程序门 job 锁被毒化")
                    .is_some()
            });
        if started {
            running = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(running, "检查命令应该已经跑起来");
    let response = runtime
        .stop_task(gate.id.as_str(), StopMode::Now)
        .await
        .unwrap();
    assert!(response.stopped, "{}", response.message);
    assert!(
        response.message.contains("已立即停"),
        "{}",
        response.message
    );
    let mut stopped = None;
    for _ in 0..300 {
        let task = store.task(&gate.id).unwrap().unwrap();
        if let Some(attempt) = task.latest_attempt() {
            if attempt.end == Some(AttemptEnd::Stopped) {
                stopped = Some(attempt.clone());
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let attempt = stopped.expect("被停的检查 Attempt 应记 stopped");
    assert!(attempt.conversation.is_none(), "被停的检查不开核验会话");
    let task = store.task(&gate.id).unwrap().unwrap();
    assert!(task.reports.is_empty(), "被停的检查不写核验报告");
}

/// 红线在里程碑可执行检查的命令在途时收束：原命令真实结束、同一 Attempt 记 stopped，
/// 不写核验报告、不开核验宿主、不伪造候选放行。
#[tokio::test]
async fn red_line_stop_settles_milestone_check_before_verifier_handoff() {
    let (_directory, runtime, gate) = gate_with_checks(vec![GateCheckItem {
        kind: GateCheckKind::Executable,
        text: "跑一个长命令".to_owned(),
        command: Some("sleep 30".to_owned()),
    }]);
    let store = runtime.store();
    let root_id = gate.parent.clone().expect("门是图根的成员");
    let handoff = gate.needs[0].handoff.clone().expect("候选已交接");
    let candidate = GateCandidate {
        report_id: handoff.report_id.clone(),
        requirement_version: handoff.requirement_version,
    };
    let attempt_id = store
        .begin_attempt_with(
            &gate.id,
            1_700_000_000_010,
            AttemptTrigger::GateRecheck {
                candidate: candidate.clone(),
            },
            vec![handoff],
        )
        .unwrap();
    let before_gate = store.task(&gate.id).unwrap().unwrap();
    let before_checks = before_gate.gate_checks().expect("检查").clone();
    let before_attempt = before_gate.latest_attempt().expect("核验 Attempt").clone();
    let before_guarded = store.task(&gate.needs[0].from).unwrap().unwrap();
    let before_guarded_stage = store.stage(&gate.needs[0].from).unwrap();
    let prepared = runtime
        .prepare(&before_gate, None, PrepareMode::NeedsModel)
        .expect("核验任务包");
    let root = runtime
        .data_dir()
        .join("gate-checks")
        .join(format!("{}-{}", gate.id, attempt_id.0));
    let registry = Arc::new(TaskRegistry::detached(root));
    let (registered_tx, mut registered_rx) =
        tokio::sync::mpsc::unbounded_channel::<tools::JobRegistered>();
    registry.set_on_registered(Arc::new(move |job| {
        drop(registered_tx.send(job.clone()));
    }));
    let running = Arc::new(RunningGate::new(attempt_id, Arc::clone(&registry)));
    runtime
        .gate_jobs
        .lock()
        .expect("程序门表锁被毒化")
        .insert(gate.id.as_str().to_owned(), Arc::clone(&running));
    let runner = {
        let runtime = runtime.clone();
        let gate_id = gate.id.clone();
        let registry = Arc::clone(&registry);
        let running = Arc::clone(&running);
        tokio::spawn(async move {
            runtime
                .run_milestone_checks(gate_id, attempt_id, prepared, registry, running)
                .await;
        })
    };

    let registered = tokio::time::timeout(std::time::Duration::from_secs(5), registered_rx.recv())
        .await
        .expect("检查命令登记通知应在有界时间内到达")
        .expect("检查命令登记通知");
    assert_eq!(registered.label, "sleep 30");

    store
        .update_red_line(&root_id, |line| line.deadline_at = Some(1_699_999_999_999))
        .unwrap();
    runtime.clone().check_red_lines_now(1_700_000_000_100).await;
    tokio::time::timeout(std::time::Duration::from_secs(10), runner)
        .await
        .expect("里程碑 runner 应在有界时间内交回")
        .expect("里程碑 runner 任务");

    let gate_after = store.task(&gate.id).unwrap().unwrap();
    let attempt = gate_after.latest_attempt().expect("原核验 Attempt");
    assert_eq!(attempt.id, attempt_id, "不能被后来 Attempt 代替");
    assert_eq!(attempt.end, Some(AttemptEnd::Stopped));
    assert!(attempt.conversation.is_none(), "红线停止不能留下核验会话");
    assert_eq!(
        gate_after
            .latest_attempt()
            .expect("原核验 Attempt")
            .handoffs,
        before_attempt.handoffs,
        "原候选 reportId/version 不能变"
    );
    assert_eq!(
        gate_after.gate_checks(),
        Some(&before_checks),
        "冻结检查版本不能变"
    );
    assert_eq!(gate_after.reports, before_gate.reports, "不能新增核验报告");
    assert_eq!(
        store.stage(&gate.needs[0].from).unwrap(),
        before_guarded_stage,
        "不能放行原候选"
    );
    assert_eq!(
        store.task(&gate.needs[0].from).unwrap().unwrap().reports,
        before_guarded.reports,
        "被把关任务的正式结果不能变"
    );
    assert!(
        !runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .values()
            .any(|entry| entry.task_id == gate.id),
        "不能开核验宿主"
    );
    let root_after = store.task(&root_id).unwrap().unwrap();
    let pause = root_after.red_line.paused.as_ref().expect("红线暂停请求");
    let result = pause.result.as_ref().expect("红线暂停结果");
    assert_eq!(result.outcome, RedLinePauseOutcome::FailedToSettle);
    assert!(result.gates.is_empty(), "里程碑事实不能伪装成程序门报告");
    assert_eq!(result.milestones.len(), 1, "必须保存原里程碑观察");
    let fact = &result.milestones[0];
    assert_eq!(fact.task_id, gate.id);
    assert_eq!(fact.attempt_id, attempt_id);
    assert_eq!(fact.job_id.as_deref(), Some(registered.id.as_str()));
    assert_eq!(fact.command, tasks::RedLinePauseGateCommand::Stopped);
    assert_eq!(fact.attempt_end, Some(AttemptEnd::Stopped));
    assert!(
        result.reason.contains("里程碑检查 Attempt 已停止"),
        "摘要要说明里程碑停止：{}",
        result.reason
    );
    assert!(
        !result.reason.contains(gate.id.as_str())
            && !result.reason.contains(registered.id.as_str()),
        "摘要不能透出检查身份：{}",
        result.reason
    );
    let read = registry.output(&registered.id).expect("原命令还在登记表");
    assert!(
        read.view.status.is_terminal(),
        "原命令必须真实结束：{read:?}"
    );
}

/// 检查 runner 已无命令作业、同一 Attempt 的核验宿主已登记：红线停 runner 时必须
/// 按原 Attempt 重读正式会话绑定，把原核验宿主 Arc 交给既有有界收束；不能因为
/// 命令结果是「准备阶段未确认」或停后表被 runner 清掉，就只签命令终态。
#[tokio::test]
async fn red_line_stop_settles_the_registered_milestone_verifier_same_attempt() {
    let (_directory, runtime, gate) = gate_with_checks(vec![GateCheckItem {
        kind: GateCheckKind::Executable,
        text: "跑一个可执行检查".to_owned(),
        command: Some("printf ok".to_owned()),
    }]);
    let store = runtime.store();
    let root_id = gate.parent.clone().expect("门是图根的成员");
    let handoff = gate.needs[0].handoff.clone().expect("候选已交接");
    let candidate = GateCandidate {
        report_id: handoff.report_id.clone(),
        requirement_version: handoff.requirement_version,
    };
    let attempt_id = store
        .begin_attempt_with(
            &gate.id,
            1_700_000_000_010,
            AttemptTrigger::GateRecheck {
                candidate: candidate.clone(),
            },
            vec![handoff],
        )
        .unwrap();
    // 这个夹具就是交接窗口：门表项还在、原命令作业已结算（job_id 为空，停时只能
    // 报 Preparing），而同一 Attempt 的核验宿主已经按正式会话绑定登记。
    let before_gate = store.task(&gate.id).unwrap().unwrap();
    let prepared = runtime
        .prepare(&before_gate, None, PrepareMode::NeedsModel)
        .expect("核验任务包");
    let host = Arc::new(
        runtime
            .open_thin(&before_gate, attempt_id, prepared, None)
            .await
            .expect("核验宿主应能打开"),
    );
    let conversation = host.agent().id().clone();
    store
        .attach_session(
            &gate.id,
            attempt_id,
            ConversationId::new(conversation.as_str()),
        )
        .unwrap();
    runtime
        .running
        .lock()
        .expect("thinagent 表锁被毒化")
        .insert(
            conversation.as_str().to_owned(),
            RunningThin {
                host: Arc::clone(&host),
                task_id: gate.id.clone(),
                attempt_id,
                retained: false,
            },
        );
    let gate_root = runtime
        .data_dir()
        .join("gate-checks")
        .join(format!("{}-{}", gate.id, attempt_id.0));
    let running = Arc::new(RunningGate::new(
        attempt_id,
        Arc::new(TaskRegistry::detached(gate_root)),
    ));
    runtime
        .gate_jobs
        .lock()
        .expect("程序门表锁被毒化")
        .insert(gate.id.as_str().to_owned(), Arc::clone(&running));

    store
        .update_red_line(&root_id, |line| line.deadline_at = Some(1_699_999_999_999))
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        runtime.clone().check_red_lines_now(1_700_000_000_100),
    )
    .await
    .expect("红线检查应在有界时间内交回");

    let gate_after = store.task(&gate.id).unwrap().unwrap();
    let attempt = gate_after.latest_attempt().expect("原核验 Attempt");
    assert_eq!(attempt.id, attempt_id, "不能被后来 Attempt 代替");
    assert_eq!(attempt.end, Some(AttemptEnd::Stopped));
    assert_eq!(
        attempt.conversation.as_ref().map(ConversationId::as_str),
        Some(conversation.as_str()),
        "原核验会话绑定不能变"
    );
    assert_eq!(
        gate_after.reports, before_gate.reports,
        "停核验宿主不能新增或改写报告"
    );
    assert!(
        !runtime
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .values()
            .any(|entry| entry.task_id == gate.id),
        "原核验宿主要离开在跑表"
    );
    // 原会话写者必须真的放下：能立刻重新打开写句柄。
    drop(
        session::SessionStore::open(runtime.data_dir(), &conversation)
            .expect("原核验会话写者应已释放"),
    );

    let root_after = store.task(&root_id).unwrap().unwrap();
    let result = root_after
        .red_line
        .paused
        .as_ref()
        .and_then(|pause| pause.result.as_ref())
        .expect("红线暂停结果");
    assert_eq!(result.outcome, RedLinePauseOutcome::FailedToSettle);
    assert_eq!(result.milestones.len(), 1, "原里程碑观察仍单独保留");
    assert_eq!(
        result.milestones[0].command,
        tasks::RedLinePauseGateCommand::Preparing
    );
    assert_eq!(result.hosts.len(), 1, "原核验宿主必须单独有本地收尾事实");
    let fact = &result.hosts[0];
    assert_eq!(fact.task_id, gate.id);
    assert_eq!(fact.attempt_id, attempt_id);
    assert_eq!(fact.conversation, conversation.as_str());
    assert_eq!(fact.idle, Some(true), "原核验宿主必须确认空闲");
    assert_eq!(fact.writer_closed, Some(true), "原会话写者必须确认关闭");
    assert_eq!(
        fact.compaction,
        Some(tasks::RedLinePauseHostCompaction::Idle),
        "原手动压缩状态应确认空闲"
    );
    assert!(
        result.reason.contains("在办宿主已确认空闲且关闭写者"),
        "结果要明确核验宿主的本地收尾：{}",
        result.reason
    );
    assert!(
        result.reason.contains("里程碑检查收尾未确认"),
        "命令结果与核验宿主结果分别保留：{}",
        result.reason
    );
}

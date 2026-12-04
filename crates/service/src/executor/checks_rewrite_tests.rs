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

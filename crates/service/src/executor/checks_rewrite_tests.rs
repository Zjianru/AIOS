//! 里程碑检查改版的 Kind 工具入口：按用户要求改一版、记理由、旧版留着。

use std::sync::{Arc, Mutex, Weak};

use model::{DEFAULT_CONTEXT_WINDOW, Effort};
use tasks::{
    AttemptEnd, AttemptTrigger, ConversationId, GateCandidate, GateCheckItem, GateCheckKind,
    Handoff, ModelChoice, NewGraph, NewSubtask, NewTask, ReportId, ReportOrigin, ReportState,
    Store, TaskPolicy,
};

use super::*;
use crate::root::RootSessionOptions;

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
    Arc::new(TaskRuntime::new(&options, Arc::new(Mutex::new(None)), Weak::new(), None).unwrap())
}

fn draft(title: &str) -> NewTask {
    NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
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
    }
}

/// 建一张门图，给门写好第 1 版检查（一条判据），返回门任务。
fn gate_with_first_checks() -> (tempfile::TempDir, Arc<TaskRuntime>, Task) {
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
            },
            4,
        )
        .unwrap();
    let gate_attempt = store
        .begin_attempt_with(&gate.id, 5, AttemptTrigger::GateCheckWrite, Vec::new())
        .unwrap();
    store
        .write_gate_checks(
            &gate.id,
            1,
            vec![GateCheckItem {
                kind: GateCheckKind::Criteria,
                text: "交付里有证据".to_owned(),
                command: None,
            }],
            "",
            6,
        )
        .unwrap();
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

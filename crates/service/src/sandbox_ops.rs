//! `aios.sandbox.*` 运维事件（T132.9）：写被拒（进程内）、快照失败、收不掉的进程。
//!
//! 三条都带 T131 的 trace 上下文（trace_id、span_id、parent_span_id）和 aios.task.id；
//! 只记路径、原因、结果、进程 pid + 命令，不记文件正文、命令输出或差异内容。

use std::path::Path;

use monitor::{Severity, TraceFields};
use serde_json::{Value, json};
use tools::{OrphanSweep, ToolCall, ToolResult};

/// 进程内写类工具被拒（WRITE_OUT_OF_SCOPE）：工具名 + 目标路径，不带文件内容。
pub(crate) fn on_tool_result(
    task_id: &str,
    session_id: &str,
    turn: u64,
    call: &ToolCall,
    result: &ToolResult,
) {
    if result.error_code.as_deref() != Some("WRITE_OUT_OF_SCOPE") {
        return;
    }
    let Some(path) = path_argument(&call.arguments) else {
        return;
    };
    let fields = monitor::trace::tool_fields(session_id, turn, &call.id);
    emit(
        "aios.sandbox.write_denied",
        Severity::Warn,
        &fields,
        Some(task_id),
        vec![
            ("aios.tool.name".to_owned(), json!(call.name)),
            ("aios.sandbox.path".to_owned(), json!(path)),
        ],
        json!({"cause": "写类工具的目标在任务的世界外面", "result": "拒绝，没有写"}),
    );
}

fn path_argument(arguments: &str) -> Option<String> {
    let value: Value = serde_json::from_str(arguments).ok()?;
    for key in ["file_path", "path"] {
        if let Some(path) = value.get(key).and_then(Value::as_str) {
            if !path.trim().is_empty() {
                return Some(path.to_owned());
            }
        }
    }
    None
}

/// 快照失败：phase = begin / touch；错误原文照实带（git 的报错，不含文件正文）。
pub(crate) fn snapshot_failed(task_id: &str, fields: &TraceFields, phase: &str, error: &str) {
    emit(
        "aios.sandbox.snapshot_failed",
        Severity::Warn,
        fields,
        Some(task_id),
        vec![("aios.sandbox.phase".to_owned(), json!(phase))],
        json!({
            "cause": "任务快照没拍成",
            "result": "照实记，不假装有快照",
            "error": error
        }),
    );
}

/// begin 失败发生在会话开出来之前：用 Attempt 的 trace 链接 + 一个快照 span。
pub(crate) fn snapshot_failed_at_attempt(
    task_id: &tasks::TaskId,
    attempt_id: tasks::AttemptId,
    link: &tasks::TraceLink,
    phase: &str,
    error: &str,
) {
    let fields = TraceFields {
        trace_id: link.trace_id.clone(),
        span_id: monitor::span_id_for_call(&format!(
            "sandbox-snapshot:{}:{}:{phase}",
            task_id.as_str(),
            attempt_id.0
        )),
        parent_span_id: link
            .dispatch_call_id
            .as_deref()
            .map(monitor::span_id_for_call),
        task_id: Some(task_id.as_str().to_owned()),
        origin_trace_id: link.origin_trace_id.clone(),
    };
    snapshot_failed(task_id.as_str(), &fields, phase, error);
}

/// touch 失败：会话已经开出来，挂在这一轮的 turn span 下；没有会话就退回 Attempt trace。
pub(crate) fn snapshot_failed_for_turn(
    task_id: &str,
    session_id: Option<&str>,
    turn: u64,
    attempt_id: tasks::AttemptId,
    phase: &str,
    error: &str,
) {
    let fields = match session_id {
        Some(session) => monitor::trace::tool_fields(
            session,
            turn,
            &format!("sandbox-snapshot:{task_id}:{turn}:{phase}"),
        ),
        None => TraceFields {
            trace_id: monitor::trace_id_for_attempt(task_id, attempt_id.0),
            span_id: monitor::span_id_for_call(&format!(
                "sandbox-snapshot:{task_id}:{}:{phase}",
                attempt_id.0
            )),
            parent_span_id: None,
            task_id: Some(task_id.to_owned()),
            origin_trace_id: None,
        },
    };
    snapshot_failed(task_id, &fields, phase, error);
}

/// 收不掉的进程：和 T132.7 的交付事实同一份（pid + 命令）；不带文件内容。
pub(crate) fn orphans_left(task_id: &str, fields: &TraceFields, sweep: &OrphanSweep) {
    if sweep.leftovers.is_empty() {
        return;
    }
    let processes: Vec<Value> = sweep
        .leftovers
        .iter()
        .map(|process| json!({"pid": process.pid, "command": process.command}))
        .collect();
    emit(
        "aios.sandbox.orphans_left",
        Severity::Warn,
        fields,
        Some(task_id),
        vec![(
            "aios.sandbox.count".to_owned(),
            json!(sweep.leftovers.len()),
        )],
        json!({
            "cause": "任务结束时收不掉的进程",
            "result": "记进交付事实和运维日志",
            "processes": processes
        }),
    );
}

/// 服务入口写 ops：三条事件共同的字段形状。
fn emit(
    op: &str,
    severity: Severity,
    fields: &TraceFields,
    task_id: Option<&str>,
    attributes: Vec<(String, Value)>,
    body: Value,
) {
    let mut all = vec![
        ("trace_id".to_owned(), json!(fields.trace_id)),
        ("span_id".to_owned(), json!(fields.span_id)),
        ("parent_span_id".to_owned(), json!(fields.parent_span_id)),
    ];
    if let Some(task_id) = task_id {
        all.push(("aios.task.id".to_owned(), json!(task_id)));
    }
    all.extend(attributes);
    let _ = monitor::emit_ops(op, severity, all, body);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tools::{OrphanProcess, OrphanSweep};

    fn records(dir: &Path) -> Vec<Value> {
        let mut rows = Vec::new();
        for entry in std::fs::read_dir(dir.join("monitor")).expect("监控目录") {
            let path = entry.expect("目录项").path();
            if path
                .extension()
                .is_none_or(|extension| extension != "jsonl")
            {
                continue;
            }
            for line in std::fs::read_to_string(path).expect("监控文件").lines() {
                rows.push(serde_json::from_str(line).expect("监控行"));
            }
        }
        rows
    }

    fn ops<'a>(rows: &'a [Value], op: &str) -> Vec<&'a Value> {
        rows.iter()
            .filter(|row| row["attributes"]["telemetry.op"] == op)
            .collect()
    }

    #[test]
    fn sandbox_events_carry_trace_context_and_no_file_content() {
        let dir = tempfile::tempdir().unwrap();
        let monitor = monitor::Monitor::open(dir.path()).expect("监控");
        let task_id = "task-1";
        let fields = monitor::trace::tool_fields("session-1", 2, "call-1");

        let call = ToolCall {
            id: "call-1".to_owned(),
            name: "write".to_owned(),
            arguments: json!({"file_path": "/outside/secret.txt", "content": "CANARY-CONTENT"})
                .to_string(),
        };
        let result = ToolResult {
            call_id: "call-1".to_owned(),
            content: "写不了：这个路径在任务的世界外面。".to_owned(),
            is_error: true,
            error_code: Some("WRITE_OUT_OF_SCOPE".to_owned()),
            meta: None,
        };
        on_tool_result(task_id, "session-1", 2, &call, &result);

        let link = tasks::TraceLink {
            trace_id: "trace-attempt".to_owned(),
            origin_trace_id: Some("trace-origin".to_owned()),
            dispatch_call_id: Some("call-accept".to_owned()),
        };
        snapshot_failed_at_attempt(
            &tasks::TaskId::from(task_id),
            tasks::AttemptId(3),
            &link,
            "begin",
            "git init failed: /data/tasks/task-1/snapshot",
        );
        snapshot_failed_for_turn(
            "task-1",
            Some("session-1"),
            2,
            tasks::AttemptId(3),
            "touch",
            "index locked",
        );
        orphans_left(
            task_id,
            &fields,
            &OrphanSweep {
                killed: Vec::new(),
                leftovers: vec![OrphanProcess {
                    pid: 4321,
                    command: "sleep 600".to_owned(),
                }],
            },
        );

        monitor.shutdown();
        let rows = records(dir.path());
        // 证据出口（只测试用）：把这次写的监控行留一份给 T132.9 的查询证据。
        if let Ok(target) = std::env::var("AIOS_SANDBOX_OPS_EVIDENCE") {
            let text = rows
                .iter()
                .map(|row| row.to_string())
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
            std::fs::write(target, text).expect("写证据文件");
        }
        let denied = ops(&rows, "aios.sandbox.write_denied");
        assert_eq!(denied.len(), 1, "{rows:?}");
        let denied = denied[0];
        assert_eq!(denied["attributes"]["trace_id"], fields.trace_id);
        assert_eq!(
            denied["attributes"]["span_id"],
            monitor::span_id_for_call("call-1")
        );
        assert_eq!(
            denied["attributes"]["parent_span_id"],
            monitor::span_id_for_turn("session-1", 2)
        );
        assert_eq!(denied["attributes"]["aios.task.id"], task_id);
        assert_eq!(
            denied["attributes"]["aios.sandbox.path"],
            "/outside/secret.txt"
        );
        assert!(
            !denied.to_string().contains("CANARY-CONTENT"),
            "不记文件正文：{denied}"
        );

        let failed = ops(&rows, "aios.sandbox.snapshot_failed");
        assert_eq!(failed.len(), 2, "{rows:?}");
        for row in &failed {
            assert!(
                row["attributes"]["trace_id"]
                    .as_str()
                    .is_some_and(|text| !text.is_empty())
            );
            assert!(
                row["attributes"]["span_id"]
                    .as_str()
                    .is_some_and(|text| !text.is_empty())
            );
            assert!(row["attributes"].get("parent_span_id").is_some());
        }
        assert!(
            failed
                .iter()
                .any(|row| row["attributes"]["aios.sandbox.phase"] == "begin"
                    && row["attributes"]["trace_id"] == "trace-attempt"),
            "{failed:?}"
        );

        let orphans = ops(&rows, "aios.sandbox.orphans_left");
        assert_eq!(orphans.len(), 1, "{rows:?}");
        assert_eq!(orphans[0]["attributes"]["aios.sandbox.count"], 1);
        assert_eq!(orphans[0]["body"]["processes"][0]["pid"], 4321);
        assert_eq!(orphans[0]["body"]["processes"][0]["command"], "sleep 600");
        assert!(
            !orphans[0].to_string().contains("CANARY-CONTENT"),
            "不记文件正文"
        );
    }

    #[test]
    fn a_write_result_without_the_refusal_code_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let monitor = monitor::Monitor::open(dir.path()).expect("监控");
        let call = ToolCall {
            id: "call-ok".to_owned(),
            name: "write".to_owned(),
            arguments: json!({"file_path": "inside.txt"}).to_string(),
        };
        let result = ToolResult {
            call_id: "call-ok".to_owned(),
            content: "写好了".to_owned(),
            is_error: false,
            error_code: None,
            meta: None,
        };
        on_tool_result("task-1", "session-1", 1, &call, &result);
        monitor.shutdown();
        assert!(ops(&records(dir.path()), "aios.sandbox.write_denied").is_empty());
    }
}

//! 技能用量：只从真实执行路径记（任务 Attempt 的 skill 工具成功加载、门/用户判需修正）。
//!
//! 记的是实际读到的路径落在原件还是哪一份复制版、哪一版；同一个 Attempt 同一版只算一次
//! （去重在 skillstore 的 `skill_use` 唯一键上）。Kind 对话不经过这条钩子，不算用量。
//! 写失败不吞：挂到这次 Attempt 的 trace 进运维日志。

use std::path::Path;

use monitor::Severity;
use serde_json::json;
use skillstore::{JudgedBy, SkillStore};
use tasks::{AttemptId, ReportState, TaskId};
use tools::{ToolCall, ToolResult};

/// 用量的 Attempt 身份：任务 id + 任务内 Attempt 号（AttemptId 每个任务从 1 起，必须带任务）。
pub(crate) fn attempt_key(task_id: &str, attempt: AttemptId) -> String {
    format!("{task_id}#{}", attempt.0)
}

/// skill 工具成功加载后记一次 loaded；路径不认识（项目 .agents、配置根、自带）就不记。
pub(crate) fn on_tool_result(
    data_dir: &Path,
    task_id: &str,
    attempt: AttemptId,
    call: &ToolCall,
    result: &ToolResult,
) {
    if call.name != "skill" || result.is_error {
        return;
    }
    let Some(path) = result
        .meta
        .as_ref()
        .and_then(|meta| meta.get("skill"))
        .and_then(|skill| skill.get("path"))
        .and_then(serde_json::Value::as_str)
    else {
        return;
    };
    let store = match crate::skill_read::open_skill_store(data_dir) {
        Ok(store) => store,
        Err(error) => {
            record_failure(data_dir, task_id, attempt, "load_open", &error.to_string());
            return;
        }
    };
    let target = match store.usage_target_for_path(Path::new(path)) {
        Ok(target) => target,
        Err(error) => {
            record_failure(
                data_dir,
                task_id,
                attempt,
                "load_target",
                &error.to_string(),
            );
            return;
        }
    };
    let Some(target) = target else {
        return;
    };
    if let Err(error) = store.record_loaded(
        &target,
        &attempt_key(task_id, attempt),
        Some(task_id),
        now_ms(),
    ) {
        record_failure(data_dir, task_id, attempt, "load_write", &error.to_string());
    }
}

/// 一个 Attempt 的候选被门/用户判需修正：记这个 Attempt 加载过的每一版各一次打回。
pub(crate) fn record_returned_for_attempt(
    data_dir: &Path,
    task_id: &str,
    attempt: AttemptId,
    judged_by: JudgedBy,
) {
    let store = match SkillStore::open(data_dir) {
        Ok(store) => store,
        Err(error) => {
            record_failure(
                data_dir,
                task_id,
                attempt,
                "returned_open",
                &error.to_string(),
            );
            return;
        }
    };
    if let Err(error) = store.record_returned(&attempt_key(task_id, attempt), judged_by, now_ms()) {
        record_failure(
            data_dir,
            task_id,
            attempt,
            "returned_write",
            &error.to_string(),
        );
    }
}

/// 按被把关任务的一份报告找它所属的 Attempt，再记打回（门判定用）。
pub(crate) fn record_returned_for_report(
    data_dir: &Path,
    task_id: &str,
    report_id: &str,
    judged_by: JudgedBy,
) {
    let Ok(store) = tasks::Store::open(data_dir.join(crate::TASKS_DB_FILE)) else {
        return;
    };
    let Ok(Some(task)) = store.task(&TaskId::from(task_id)) else {
        return;
    };
    let Some(report) = task
        .reports
        .iter()
        .find(|report| report.id.as_str() == report_id)
    else {
        return;
    };
    record_returned_for_attempt(data_dir, task_id, report.attempt_id, judged_by);
}

/// 用户把一张结果卡带进输入框（「要求修改」）：按卡上那一版找它那次 ready 报告所属的
/// Attempt；旧卡没有版本、或按版本找不到报告，才退回最近一次 Attempt。
///
/// 同一 Attempt 只记一次；重复发送同一张卡不会加数。
pub(crate) fn record_returned_for_card(
    data_dir: &Path,
    task_id: &str,
    version: u32,
    judged_by: JudgedBy,
) {
    let Ok(store) = tasks::Store::open(data_dir.join(crate::TASKS_DB_FILE)) else {
        return;
    };
    let Ok(Some(task)) = store.task(&TaskId::from(task_id)) else {
        return;
    };
    let attempt = task
        .reports
        .iter()
        .rev()
        .find(|report| {
            version > 0 && report.version == version && report.state == ReportState::Ready
        })
        .map(|report| report.attempt_id)
        .or_else(|| task.latest_attempt().map(|attempt| attempt.id));
    let Some(attempt) = attempt else {
        return;
    };
    record_returned_for_attempt(data_dir, task_id, attempt, judged_by);
}

/// 用量没记成：挂到这次 Attempt 的 trace 进运维日志（D193）；监控没开时出口自己丢弃。
fn record_failure(data_dir: &Path, task_id: &str, attempt: AttemptId, phase: &str, error: &str) {
    let link = tasks::Store::open(data_dir.join(crate::TASKS_DB_FILE))
        .ok()
        .and_then(|store| {
            store
                .attempt_trace(&TaskId::from(task_id), attempt)
                .ok()
                .flatten()
        });
    let span = format!("skill-usage:{task_id}:{}:{phase}", attempt.0);
    let fields = match link {
        Some(link) => monitor::TraceFields {
            trace_id: link.trace_id,
            span_id: monitor::span_id_for_call(&span),
            parent_span_id: link
                .dispatch_call_id
                .as_deref()
                .map(monitor::span_id_for_call),
            task_id: Some(task_id.to_owned()),
            origin_trace_id: link.origin_trace_id,
        },
        None => monitor::TraceFields {
            trace_id: monitor::trace_id_for_attempt(task_id, attempt.0),
            span_id: monitor::span_id_for_call(&span),
            parent_span_id: None,
            task_id: Some(task_id.to_owned()),
            origin_trace_id: None,
        },
    };
    let attributes = vec![
        ("trace_id".to_owned(), json!(fields.trace_id)),
        ("span_id".to_owned(), json!(fields.span_id)),
        ("parent_span_id".to_owned(), json!(fields.parent_span_id)),
        ("aios.task.id".to_owned(), json!(task_id)),
        ("aios.skill.phase".to_owned(), json!(phase)),
    ];
    let _ = monitor::emit_ops(
        "aios.skill.usage_failed",
        Severity::Warn,
        attributes,
        json!({
            "cause": "技能用量没记成",
            "result": "照实记，不假装记上了",
            "error": error
        }),
    );
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::Value;
    use tasks::{ConversationId, ModelChoice, NewTask};

    use super::*;

    fn task_with_attempt(data: &Path) -> (TaskId, AttemptId) {
        let store = tasks::Store::open(data.join(crate::TASKS_DB_FILE)).expect("任务库");
        let task = store
            .create_task(
                NewTask {
                    title: "用量写失败".to_owned(),
                    requirement: "加载技能".to_owned(),
                    dod: "读到正文".to_owned(),
                    cwd: data.join("cwd"),
                    conversation: ConversationId::new("kind-session-usage"),
                    model: ModelChoice {
                        connection: "deepseek".to_owned(),
                        model: "deepseek-chat".to_owned(),
                        effort_wanted: "default".to_owned(),
                    },
                    tools: vec!["read".to_owned()],
                    authorized: None,
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    project_id: None,
                    cwd_source: None,
                    flow: None,
                },
                1_000,
            )
            .expect("建任务");
        let attempt = store.begin_attempt(&task.id, 1_010).expect("开 Attempt");
        store
            .set_attempt_trace(
                &task.id,
                attempt,
                &tasks::TraceLink {
                    trace_id: "trace-usage".to_owned(),
                    origin_trace_id: Some("trace-origin".to_owned()),
                    dispatch_call_id: Some("call-dispatch".to_owned()),
                },
            )
            .expect("Attempt 的 trace");
        (task.id, attempt)
    }

    /// 技能库打不开：让 skills.sqlite 变成一个目录。
    fn break_skill_store(data: &Path) {
        std::fs::create_dir_all(data.join("skills.sqlite")).expect("占住技能库路径");
    }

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
            for line in std::fs::read_to_string(&path).expect("监控文件").lines() {
                rows.push(serde_json::from_str(line).expect("监控行"));
            }
        }
        rows
    }

    fn usage_failure<'a>(rows: &'a [Value], phase: &str) -> &'a Value {
        rows.iter()
            .find(|row| {
                row["attributes"]["telemetry.op"] == "aios.skill.usage_failed"
                    && row["attributes"]["aios.skill.phase"] == phase
            })
            .unwrap_or_else(|| panic!("没有 {phase} 的用量失败事件：{rows:?}"))
    }

    #[test]
    fn a_failed_skill_load_is_recorded_on_the_attempt_trace() {
        let dir = tempfile::tempdir().unwrap();
        let monitor = monitor::Monitor::open(dir.path()).expect("监控");
        let (task_id, attempt) = task_with_attempt(dir.path());
        break_skill_store(dir.path());
        let call = ToolCall {
            id: "call-skill".to_owned(),
            name: "skill".to_owned(),
            arguments: "{}".to_owned(),
        };
        let result = ToolResult {
            call_id: "call-skill".to_owned(),
            content: "技能正文".to_owned(),
            is_error: false,
            error_code: None,
            meta: Some(json!({"skill": {"path": dir.path().join("skills/probe/SKILL.md")}})),
        };
        on_tool_result(dir.path(), task_id.as_str(), attempt, &call, &result);
        monitor.shutdown();

        let rows = records(dir.path());
        let row = usage_failure(&rows, "load_open");
        assert_eq!(row["attributes"]["trace_id"], "trace-usage");
        assert_eq!(
            row["attributes"]["parent_span_id"],
            monitor::span_id_for_call("call-dispatch")
        );
        assert_eq!(row["attributes"]["aios.task.id"], task_id.as_str());
        assert_eq!(row["body"]["cause"], "技能用量没记成");
        assert!(
            row["body"]["error"]
                .as_str()
                .is_some_and(|error| !error.is_empty()),
            "错误原文照实带：{row}"
        );
    }

    #[test]
    fn a_failed_return_record_is_recorded_on_the_attempt_trace() {
        let dir = tempfile::tempdir().unwrap();
        let monitor = monitor::Monitor::open(dir.path()).expect("监控");
        let (task_id, attempt) = task_with_attempt(dir.path());
        break_skill_store(dir.path());
        record_returned_for_attempt(dir.path(), task_id.as_str(), attempt, JudgedBy::User);
        monitor.shutdown();

        let rows = records(dir.path());
        let row = usage_failure(&rows, "returned_open");
        assert_eq!(row["attributes"]["trace_id"], "trace-usage");
        assert_eq!(row["attributes"]["aios.task.id"], task_id.as_str());
        assert_eq!(row["body"]["result"], "照实记，不假装记上了");
    }
}

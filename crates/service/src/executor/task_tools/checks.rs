//! T120：写检查 Attempt 的 gate_checks_write：写一版检查、冻住、结束这次 Attempt。

use super::super::*;
use super::*;

/// T120：里程碑检查的写入工具（只有写检查 Attempt 的工具名单里有它）。
pub(crate) struct GateChecksWriteTool {
    runtime: Arc<TaskRuntime>,
    task_id: TaskId,
    attempt_id: AttemptId,
    parameters: Value,
}

impl GateChecksWriteTool {
    pub(crate) fn new(runtime: Arc<TaskRuntime>, task_id: TaskId, attempt_id: AttemptId) -> Self {
        Self {
            runtime,
            task_id,
            attempt_id,
            parameters: json!({
                "type": "object",
                "properties": {
                    "reason": {
                        "type": "string",
                        "description": "Only when rewriting an existing version: the rewrite_reason given in the assignment, one sentence. Omit when writing the first version."
                    },
                    "items": {
                        "type": "array",
                        "description": "The checks for this milestone gate, in judging order. Write them from the guarded task's requirement and DoD exactly: do not weaken them and do not add requirements the user did not ask for.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": {"type": "string", "enum": ["executable", "criteria"], "description": "executable: the program runs command and checks the exit code; criteria: a reviewer reads the candidate against text."},
                                "text": {"type": "string", "description": "What this item checks, in one sentence."},
                                "command": {"type": "string", "description": "For executable items only: the command the program will run. Omit for criteria items."}
                            },
                            "required": ["kind", "text"]
                        }
                    }
                },
                "required": ["items"]
            }),
        }
    }
}

impl Tool for GateChecksWriteTool {
    fn name(&self) -> &str {
        "gate_checks_write"
    }

    fn description(&self) -> &str {
        "Write and freeze the checks for this milestone gate. Call it exactly once with the full list, then stop: do not call other tools afterwards. The candidate and its output are not loaded in this attempt; write the checks only from the guarded task's requirement and DoD."
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn condition(&self) -> ToolCondition {
        ToolCondition::Always
    }

    fn execute<'a>(
        &'a self,
        call: ToolCall,
        _context: &'a ToolContext,
    ) -> ToolFuture<'a, ToolResult> {
        Box::pin(async move {
            let args = match parse_object(&call.arguments) {
                Ok(args) => args,
                Err(failure) => return ToolResult::error(call.id, failure),
            };
            let Some(items) = args.get("items").and_then(Value::as_array) else {
                return ToolResult::error(call.id, ToolFailure::plain("items 不能为空"));
            };
            if items.is_empty() {
                return ToolResult::error(call.id, ToolFailure::plain("items 不能为空"));
            }
            let mut checks = Vec::with_capacity(items.len());
            for item in items {
                let Some(kind) = item.get("kind").and_then(Value::as_str) else {
                    return ToolResult::error(call.id, ToolFailure::plain("每一项都要 kind"));
                };
                let Some(text) = item.get("text").and_then(Value::as_str) else {
                    return ToolResult::error(call.id, ToolFailure::plain("每一项都要 text"));
                };
                let command = item
                    .get("command")
                    .and_then(Value::as_str)
                    .filter(|command| !command.trim().is_empty())
                    .map(str::to_owned);
                let kind = match kind {
                    "executable" => tasks::GateCheckKind::Executable,
                    "criteria" => tasks::GateCheckKind::Criteria,
                    _ => {
                        return ToolResult::error(
                            call.id,
                            ToolFailure::plain("kind 只能是 executable 或 criteria"),
                        );
                    }
                };
                checks.push(tasks::GateCheckItem {
                    kind,
                    text: text.to_owned(),
                    command,
                });
            }
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            match self.runtime.write_checks_from_tool(
                &self.task_id,
                self.attempt_id,
                checks,
                reason,
            ) {
                Ok((readback, version)) => {
                    ToolResult::success(call.id, format!("{readback}（检查第 {version} 版）"))
                }
                Err(failure) => ToolResult::error(call.id, failure),
            }
        })
    }
}

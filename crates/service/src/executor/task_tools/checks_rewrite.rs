//! T120：Kind 的 gate_checks_rewrite：按用户要求改一版里程碑检查（记理由、旧版留着）。

use super::super::*;
use super::*;

/// Kind 的 gate_checks_rewrite：用户说检查写得不对/要加一条时直接改一版，不出卡。
pub(crate) struct GateChecksRewriteTool {
    runtime: Arc<TaskRuntime>,
    parameters: Value,
}

impl GateChecksRewriteTool {
    pub(crate) fn new(runtime: Arc<TaskRuntime>) -> Self {
        Self {
            runtime,
            parameters: json!({
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "The milestone gate task id (the read-only check step in the task graph)."},
                    "reason": {"type": "string", "description": "Why the checks change, from the user's words: one sentence. Cannot be empty."},
                    "items": {
                        "type": "array",
                        "description": "The full new check list in judging order, not a diff. Copy it from the guarded task's current requirement and DoD; do not weaken checks to let a candidate pass and do not add requirements the user did not ask for.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": {"type": "string", "enum": ["executable", "criteria"], "description": "executable: the program runs the command and checks the exit code; criteria: a read-only reviewer reads the candidate against the text."},
                                "text": {"type": "string", "description": "What this item checks, in one sentence."},
                                "command": {"type": "string", "description": "For executable items only: the command the program will run."}
                            },
                            "required": ["kind", "text"]
                        }
                    }
                },
                "required": ["task_id", "reason", "items"]
            }),
        }
    }
}

impl Tool for GateChecksRewriteTool {
    fn name(&self) -> &str {
        "gate_checks_rewrite"
    }

    fn description(&self) -> &str {
        "Rewrite a milestone gate's frozen checks after the user says the current checks are wrong or incomplete. Pass the full new list and the user's reason. Version + 1 with the old versions kept; does not show a confirmation card. Only the read-only milestone gate of a task graph; asks no question when the user did not say to change checks, and never weakens checks so a candidate passes."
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
            let Some(task_id) = args.get("task_id").and_then(Value::as_str) else {
                return ToolResult::error(call.id, ToolFailure::plain("task_id 不能为空"));
            };
            let Some(reason) = args
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .map(str::to_owned)
            else {
                return ToolResult::error(call.id, ToolFailure::plain("reason 不能为空"));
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
            match self.runtime.rewrite_gate_checks_from_tool(
                &TaskId::from(task_id),
                checks,
                &reason,
            ) {
                Ok(text) => ToolResult::success(call.id, text),
                Err(failure) => ToolResult::error(call.id, failure),
            }
        })
    }
}

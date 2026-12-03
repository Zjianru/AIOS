//! Kind 的 flow_step_result：把「这一步走了哪种结果、为什么」写在任务上。

use super::super::*;
use super::*;

/// Kind 的 flow_step_result：只存不判。
pub(crate) struct FlowStepResultTool {
    runtime: Arc<TaskRuntime>,
    parameters: Value,
}

impl FlowStepResultTool {
    pub(crate) fn new(runtime: Arc<TaskRuntime>) -> Self {
        Self {
            runtime,
            parameters: json!({
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "The step task id (a subtask created from a flow step)."},
                    "outcome": {"type": "string", "description": "Which outcome this step took, in the flow's own words (one of the step's 结果分几种, or \"other\" when none fits). Required."},
                    "reason": {"type": "string", "description": "Why this outcome, in one short factual sentence. Required; the program stores it and never judges it."}
                },
                "required": ["task_id", "outcome", "reason"]
            }),
        }
    }
}

impl Tool for FlowStepResultTool {
    fn name(&self) -> &str {
        "flow_step_result"
    }

    fn description(&self) -> &str {
        "Record which outcome a flow step task took and why, on that step's task. Use it after the step reports its result and you judge which branch of the flow it is (the flow's step lists 结果分几种). The program only stores what you write; it never judges the branch and has no runner. If none of the step's outcomes fit (\"other\"), or no edge leads out of that outcome, or a loop/expand limit was reached, do not guess: stop and ask the user, and write nothing until they decide. Do not use it on a graph root or on a task that did not come from a flow step."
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
            let Some(outcome) = args.get("outcome").and_then(Value::as_str) else {
                return ToolResult::error(call.id, ToolFailure::plain("outcome 不能为空"));
            };
            let Some(reason) = args.get("reason").and_then(Value::as_str) else {
                return ToolResult::error(call.id, ToolFailure::plain("reason 不能为空"));
            };
            match self.runtime.record_flow_result(
                &TaskId::from(task_id.trim()),
                outcome,
                reason,
                &call.id,
            ) {
                Ok((task, true)) => {
                    let result = task.flow_result.as_ref().expect("刚写完的步骤结果");
                    ToolResult::success(
                        call.id,
                        format!(
                            "已把这一步记成「{}」：{}（任务 {}）",
                            result.outcome, result.reason, task.id
                        ),
                    )
                }
                Ok((task, false)) => ToolResult::success(
                    call.id,
                    format!(
                        "这个调用已经处理过（同一个调用不重复写）；任务 {} 现在记的是「{}」：{}",
                        task.id,
                        task.flow_result
                            .as_ref()
                            .map(|result| result.outcome.as_str())
                            .unwrap_or("无"),
                        task.flow_result
                            .as_ref()
                            .map(|result| result.reason.as_str())
                            .unwrap_or("无")
                    ),
                ),
                Err(failure) => ToolResult::error(call.id, failure),
            }
        })
    }
}

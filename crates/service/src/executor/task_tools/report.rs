//! ThinAgent 的 task_report：一次报最终状态。

use super::super::*;
use super::*;

/// ThinAgent 的 task_report：一次调用写一条报告并排一条 relay。
pub(crate) struct TaskReportTool {
    runtime: Arc<TaskRuntime>,
    task_id: TaskId,
    attempt_id: AttemptId,
    parameters: Value,
}

impl TaskReportTool {
    pub(crate) fn new(runtime: Arc<TaskRuntime>, task_id: TaskId, attempt_id: AttemptId) -> Self {
        Self {
            runtime,
            task_id,
            attempt_id,
            parameters: json!({
                "type": "object",
                "properties": {
                    "state": {"type": "string", "enum": ["ready", "blocked", "failed"], "description": "ready: the DoD is met; blocked: cannot continue without the user or a missing condition; failed: the work cannot produce the result."},
                    "summary": {"type": "string", "description": "The answer or the reason, with the evidence it rests on."},
                    "question": {"type": "string", "description": "One concrete question for the user, only with state=blocked and only when the user must answer it (at most 1000 characters)."},
                    "outside": {
                        "type": "array",
                        "description": "Paths outside the task's world that the task wanted to change but could not write, each with one suggestion. At most 20 entries; path at most 1024 characters, suggestion at most 500.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": {"type": "string", "description": "The path outside the task's world."},
                                "suggestion": {"type": "string", "description": "One sentence saying how to change it."}
                            },
                            "required": ["path", "suggestion"]
                        }
                    },
                    "check_results": {
                        "type": "array",
                        "description": "Only on a milestone gate review report (state=ready): one entry per criteria item in checks.items. Executable items were already run by the program; do not include them.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "index": {"type": "integer", "description": "The item's index in checks.items."},
                                "passed": {"type": "boolean", "description": "Whether the candidate meets this criteria item."},
                                "evidence": {"type": "string", "description": "What you read in the candidate that proves it; cannot be empty."}
                            },
                            "required": ["index", "passed", "evidence"]
                        }
                    }
                },
                "required": ["state", "summary"]
            }),
        }
    }
}

impl Tool for TaskReportTool {
    fn name(&self) -> &str {
        "task_report"
    }

    fn description(&self) -> &str {
        "Report the task's final state once: ready with the result, blocked with what is missing and what the user must do, or failed with what failed. Do not report progress. The user sees it as a card and the Kind conversation receives it as a message. Put paths outside the task's world that needed a change in outside (path + one suggestion); writing outside is not a reason to report blocked. On a milestone gate review, pass check_results with one entry per criteria item (executable items are already run by the program)."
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
        context: &'a ToolContext,
    ) -> ToolFuture<'a, ToolResult> {
        Box::pin(async move {
            let args = match parse_object(&call.arguments) {
                Ok(args) => args,
                Err(failure) => return ToolResult::error(call.id, failure),
            };
            let state = match args.get("state").and_then(Value::as_str) {
                Some("ready") => ReportState::Ready,
                Some("blocked") => ReportState::Blocked,
                Some("failed") => ReportState::Failed,
                _ => {
                    return ToolResult::error(
                        call.id,
                        ToolFailure::plain("state 必须是 ready、blocked 或 failed"),
                    );
                }
            };
            let Some(summary) = args
                .get("summary")
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                return ToolResult::error(call.id, ToolFailure::plain("summary 不能为空"));
            };
            let question = args
                .get("question")
                .and_then(Value::as_str)
                .filter(|question| !question.trim().is_empty())
                .map(str::to_owned);
            let outside = match args.get("outside") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) => {
                    let mut changes = Vec::with_capacity(items.len());
                    for item in items {
                        let Some(path) = item.get("path").and_then(Value::as_str) else {
                            return ToolResult::error(
                                call.id,
                                ToolFailure::plain("outside 的每一条都要 path"),
                            );
                        };
                        let Some(suggestion) = item.get("suggestion").and_then(Value::as_str)
                        else {
                            return ToolResult::error(
                                call.id,
                                ToolFailure::plain("outside 的每一条都要 suggestion"),
                            );
                        };
                        changes.push(tasks::OutsideChange {
                            path: path.to_owned(),
                            suggestion: suggestion.to_owned(),
                        });
                    }
                    changes
                }
                Some(_) => {
                    return ToolResult::error(call.id, ToolFailure::plain("outside 必须是数组"));
                }
            };
            let check_results = match args.get("check_results") {
                None | Some(Value::Null) => None,
                Some(Value::Array(items)) => {
                    let mut results = Vec::with_capacity(items.len());
                    for item in items {
                        let Some(index) = item.get("index").and_then(Value::as_u64) else {
                            return ToolResult::error(
                                call.id,
                                ToolFailure::plain("check_results 的每一项都要 index"),
                            );
                        };
                        let Some(passed) = item.get("passed").and_then(Value::as_bool) else {
                            return ToolResult::error(
                                call.id,
                                ToolFailure::plain("check_results 的每一项都要 passed"),
                            );
                        };
                        let Some(evidence) = item.get("evidence").and_then(Value::as_str) else {
                            return ToolResult::error(
                                call.id,
                                ToolFailure::plain("check_results 的每一项都要 evidence"),
                            );
                        };
                        results.push(GateCriteriaResult {
                            index: usize::try_from(index).unwrap_or(usize::MAX),
                            passed,
                            evidence: evidence.to_owned(),
                        });
                    }
                    Some(results)
                }
                Some(_) => {
                    return ToolResult::error(
                        call.id,
                        ToolFailure::plain("check_results 必须是数组"),
                    );
                }
            };
            let conversation = context.session_id().unwrap_or_default().to_owned();
            let report = NewReport {
                state,
                origin: ReportOrigin::Agent,
                summary,
                question,
                outside,
            };
            match self.runtime.report_from_tool(
                &self.task_id,
                self.attempt_id,
                &conversation,
                report,
                check_results,
            ) {
                Ok(text) => ToolResult::success(call.id, text),
                Err(failure) => ToolResult::error(call.id, failure),
            }
        })
    }
}

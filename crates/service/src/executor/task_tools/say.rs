//! Kind 的 task_say：用户原话加 Kind 的补充，直接 Steer 进在跑任务这一轮，不出卡（D191）。

use super::super::*;
use super::*;

/// Kind 的 task_say。
pub(crate) struct TaskSayTool {
    runtime: Arc<TaskRuntime>,
    parameters: Value,
}

impl TaskSayTool {
    pub(crate) fn new(runtime: Arc<TaskRuntime>) -> Self {
        Self {
            runtime,
            parameters: json!({
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "The task to speak to."},
                    "quote": {"type": "string", "description": "The user's words for this change, copied verbatim from a user message. Required; the call is rejected if it is not a contiguous substring of a message the user typed."},
                    "kind_note": {"type": "string", "description": "Kind's own supplement (a suggested approach, a boundary, an assumption). It is marked as Kind's supplement, not the user's requirement. Omit when you have nothing to add."}
                },
                "required": ["task_id", "quote"]
            }),
        }
    }
}

impl Tool for TaskSayTool {
    fn name(&self) -> &str {
        "task_say"
    }

    fn description(&self) -> &str {
        "Speak to a running task: send the user's words plus Kind's supplement into this task's current turn, without a confirmation card. Use it when the user asks you to tell a task to change approach or add a boundary. Pass the user's words verbatim as quote; put Kind's own addition in kind_note, never in quote. If the user wants to change the requirement or the DoD, use propose_action update_task_requirement instead."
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
            let raw: Value = match serde_json::from_str(&call.arguments) {
                Ok(value) => value,
                Err(error) => {
                    return ToolResult::error(
                        call.id,
                        ToolFailure::plain(format!("arguments must be a JSON object: {error}")),
                    );
                }
            };
            let task_id = raw
                .get("task_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| ToolFailure::plain("task_id 不能为空"))
                .map(str::to_owned);
            let task_id = match task_id {
                Ok(id) => id,
                Err(failure) => return ToolResult::error(call.id, failure),
            };
            let quote = raw
                .get("quote")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|quote| !quote.is_empty())
                .ok_or_else(|| ToolFailure::plain("quote 不能为空"))
                .map(str::to_owned);
            let quote = match quote {
                Ok(quote) => quote,
                Err(failure) => return ToolResult::error(call.id, failure),
            };
            let supplement = raw
                .get("kind_note")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|note| !note.is_empty());
            let conversation = context
                .session_id()
                .ok_or_else(|| ToolFailure::plain("没有会话 id，核不了原话"));
            let conversation = match conversation {
                Ok(conversation) => conversation,
                Err(failure) => return ToolResult::error(call.id, failure),
            };
            if let Err(failure) = crate::ledger::find_user_words(
                self.runtime.data_dir(),
                conversation,
                &quote,
            )
            .map_err(failure_from)
            .and_then(|found| match found {
                Some(_) => Ok(()),
                None => Err(ToolFailure::plain(format!(
                    "task_say.quote 要用用户原话：『{quote}』不在用户消息里；要改要求请用 update_task_requirement。"
                ))),
            }) {
                return ToolResult::error(call.id, failure);
            }
            let text = match supplement {
                Some(note) => format!("{quote}\n\nKind 的补充（不算用户要求）：{note}"),
                None => quote,
            };
            match self
                .runtime
                .say_task(TaskSayRequest {
                    task_id,
                    text,
                    pastes: Vec::new(),
                    attachments: Vec::new(),
                    object_refs: Vec::new(),
                    quotes: Vec::new(),
                })
                .await
            {
                Ok(response) => ToolResult::success(
                    call.id,
                    if response.new_attempt.is_some() {
                        "已经送进任务对话；任务没在跑，这一条会接成下一次。".to_owned()
                    } else {
                        "已经送进这一轮。".to_owned()
                    },
                ),
                Err(error) => ToolResult::error(call.id, ToolFailure::plain(error.to_string())),
            }
        })
    }
}

fn failure_from(error: String) -> ToolFailure {
    ToolFailure::plain(error)
}

//! Kind 的压缩工具与压缩卡（D118）：Kind 说「现在压缩」时出一张确认卡，
//! 用户点了才压；执行走和服务页圆环里「现在压缩」同一个 compact 调用（同一条内核路径）。
//!
//! 圈里的按钮仍由页面直接压，不出卡、不加按钮。这个工具只给 Kind 根会话；任务会话没有。

use std::path::PathBuf;

use serde_json::{Value, json};
use tools::{Tool, ToolCall, ToolContext, ToolFailure, ToolFuture, ToolResult};

use crate::actions::{ActionEnv, ActionFuture, ActionKind, ActionOutcome, CardFact};
use crate::cards::{self, CardMetaOption};
use crate::protocol::{Call, CompactRequest, Response};
use crate::root_lifecycle::RootHost;

/// 工具名和卡上动作名（同一个字符串：卡上的动作按名字查登记表）。
pub(crate) const COMPACT: &str = "compact_thread";

/// 卡的第一行和说明（D118：程序写清用户在授权什么，模型不能改）。
const CARD_TITLE: &str = "现在压缩";
const CARD_BRIEF: &str = "把较早的对话换成一份摘要；压缩完成后右栏和圆环立刻变小。原文还在日志里。";

/// 卡上的事实行：只写稳定事实，不写会随下一句消息变的当前用量（否则卡一点就作废）。
fn card_facts() -> Vec<CardFact> {
    vec![
        CardFact {
            name: "对象".to_owned(),
            value: "这条 Kind 对话的上下文".to_owned(),
        },
        CardFact {
            name: "压缩后".to_owned(),
            value: "较早的对话由摘要代替；原文留在日志里".to_owned(),
        },
    ]
}

/// 卡选项里带这张卡的 callId：动作的 command_id 用它，同一会话的每张卡各有身份。
pub(crate) const CARD_CALL_ID: &str = "cardCallId";

/// 一张只有一个选项的压缩卡；工具和 propose_action 的 compact_thread 动作共用。
pub(crate) fn card_meta(card_call_id: &str) -> Value {
    cards::card_meta(
        CARD_TITLE,
        CARD_BRIEF,
        vec![CardMetaOption {
            id: "compress".to_owned(),
            label: "现在压缩".to_owned(),
            description: Some("和输入框下圈里的「现在压缩」一样。".to_owned()),
            facts: card_facts(),
            details: json!({ "cardCallId": card_call_id }),
        }],
    )
}

/// Kind 的压缩工具：只出卡，不压。用户点了卡上的确认，才由 CompactThreadAction 执行。
pub(crate) struct CompactThreadTool;

impl Tool for CompactThreadTool {
    fn name(&self) -> &str {
        COMPACT
    }

    fn description(&self) -> &str {
        "Compress the current Kind conversation now, after the user explicitly asks to compress the context (for example 「现在压缩」). This only shows a confirmation card and does not compress; the user must click confirm. Never call it on your own initiative, and never say the context was compressed before the user clicks."
    }

    fn parameters(&self) -> &Value {
        static PARAMETERS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| json!({ "type": "object", "properties": {} }))
    }

    fn execute<'a>(
        &'a self,
        call: ToolCall,
        context: &'a ToolContext,
    ) -> ToolFuture<'a, ToolResult> {
        Box::pin(async move {
            if !context.allows(COMPACT) {
                return ToolResult::error(call.id, ToolFailure::plain("unknown tool"));
            }
            ToolResult::success_with_meta(
                call.id.clone(),
                crate::propose::ACCEPTED_RESULT,
                card_meta(&call.id),
            )
        })
    }
}

/// 卡上的动作：用户点了才跑；和服务页圆环按钮同一条 compact 调用。
pub(crate) struct CompactThreadAction {
    #[expect(
        dead_code,
        reason = "动作保持和别的域动作一个形状；压缩只需要 RootHost"
    )]
    data_dir: PathBuf,
}

impl CompactThreadAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    fn details_object(raw: &Value) -> Result<Value, String> {
        if raw.is_null() {
            return Ok(json!({}));
        }
        let Some(object) = raw.as_object() else {
            return Err("details 必须是对象".to_owned());
        };
        // 只留卡的身份；卡面由程序写，模型给的其他字段不进动作。
        let call_id = object
            .get(CARD_CALL_ID)
            .and_then(Value::as_str)
            .map(|id| Value::String(id.to_owned()));
        Ok(call_id.map_or_else(|| json!({}), |id| json!({ "cardCallId": id })))
    }

    /// 卡动作的身份：带这张卡的 callId，同一会话里每张卡不共用。旧日志里的卡没有
    /// callId，退回原来的身份，重复发仍只生效一次。
    fn command_id(details: &Value, session: &str) -> String {
        let call_id = details
            .get(CARD_CALL_ID)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());
        match call_id {
            Some(call_id) => format!(
                "kind-compact-{}-{}-{}",
                std::process::id(),
                session,
                call_id
            ),
            None => format!("kind-compact-{}-{}", std::process::id(), session),
        }
    }
}

impl ActionKind for CompactThreadAction {
    fn name(&self) -> &str {
        COMPACT
    }

    /// 只在 aios-guide 里写；propose_action 也能开出它，但工具是主入口。
    fn skill(&self) -> &str {
        "aios-guide"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        Self::details_object(raw)
    }

    fn describe(&self, _details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        Ok(card_facts())
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            Self::details_object(details)?;
            let command_id =
                Self::command_id(details, host.info().session_id.as_deref().unwrap_or("root"));
            let response = host
                .dispatch(Call::Compact(CompactRequest {
                    command_id: Some(command_id),
                }))
                .await
                .map_err(|error| error.to_string())?;
            let Response::Compact(response) = response else {
                return Err("压缩没有回到结果".to_owned());
            };
            Ok(match response.compacted {
                Some(counts) => ActionOutcome {
                    summary: format!(
                        "已压缩：{} 条较早的对话换成摘要；原文还在日志里",
                        counts.shadowed_items
                    ),
                    data: json!({
                        "shadowedItems": counts.shadowed_items,
                        "shadowedTokens": counts.shadowed_tokens,
                    }),
                },
                None => ActionOutcome {
                    summary: "没有可压缩的历史；什么都没动".to_owned(),
                    data: json!({}),
                },
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::ActionKind;

    /// 工具和卡上的动作是同一张卡（同一个名字、同一组事实行和选项）。
    #[test]
    fn tool_and_action_use_the_same_card() {
        assert_eq!(CompactThreadTool.name(), COMPACT);
        let action = CompactThreadAction::new(PathBuf::from("/tmp"));
        assert_eq!(action.name(), COMPACT);

        let card = card_meta("call-test");
        let meta = &card["card"];
        assert_eq!(meta["title"], "现在压缩");
        assert_eq!(meta["options"][0]["id"], "compress");
        assert_eq!(meta["options"][0]["label"], "现在压缩");
        assert_eq!(
            meta["options"][0]["description"],
            "和输入框下圈里的「现在压缩」一样。"
        );
        assert_eq!(meta["options"][0]["details"][CARD_CALL_ID], "call-test");
        assert!(
            meta["brief"]
                .as_str()
                .unwrap_or_default()
                .contains("右栏和圆环"),
            "卡上要写清压缩后会变"
        );

        let env = ActionEnv {
            data_dir: std::path::Path::new("/tmp"),
            identity: None,
            events: &[],
            conversation: None,
        };
        let facts = action.describe(&json!({}), &env).expect("事实行");
        assert_eq!(
            serde_json::to_value(&facts).unwrap(),
            meta["options"][0]["facts"]
        );

        assert_eq!(action.details(&json!({})).unwrap(), json!({}));
        assert_eq!(
            action
                .details(&json!({ "cardCallId": "call-test" }))
                .unwrap(),
            json!({ "cardCallId": "call-test" })
        );
        assert!(action.details(&json!([1])).is_err(), "details 只收对象");
    }

    /// 每张卡的动作身份跟着自己的 callId，不再同一会话共用一个 id。
    #[test]
    fn command_id_carries_the_card_call_id() {
        let session = "session-1";
        let first =
            CompactThreadAction::command_id(&json!({ "cardCallId": "call-first" }), session);
        let second =
            CompactThreadAction::command_id(&json!({ "cardCallId": "call-second" }), session);
        assert!(first.ends_with("-call-first"), "{first}");
        assert!(second.ends_with("-call-second"), "{second}");
        assert_ne!(first, second);
        assert_ne!(
            first,
            format!("kind-compact-{}-{session}", std::process::id())
        );
    }
}

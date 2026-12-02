use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use model::{AssistantStreamAccumulator, BlockType, ContentBlock, Message, Usage};
use session::EventKind;
use tools::ToolSet;

use crate::AgentEvent;
use crate::error::AgentError;

use super::*;

/// 一条助手消息：source 是本次产出它的模型路由（DSH AssistantMessage 的 source=model）。
pub(super) fn assistant_message(inner: &Arc<Inner>, content: Vec<ContentBlock>) -> Message {
    Message::assistant(content, inner.model.provider(), inner.model.current_model())
}

pub(super) fn emit_usage(inner: &Arc<Inner>, usage: &Option<Usage>) {
    if let Some(usage) = usage {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "用量事件只作展示；订阅端未连接时丢弃"
        )]
        let _ = inner.events.send(AgentEvent::UsageReported {
            usage: usage.clone(),
        });
    }
}

/// 一次模型尝试的请求事实（时刻 + 上下文估算），参数打包免得中断路径参数过多。
#[derive(Debug, Clone)]
pub(super) struct RequestFacts {
    pub request_at: u64,
    pub context_parts: session::ContextParts,
}

/// 响应 usage 到手后补上这次请求的实际占用；上下文估算本身在发请求前算好。
pub(super) fn context_parts_with_used(
    parts: &session::ContextParts,
    usage: &Option<Usage>,
) -> session::ContextParts {
    let mut parts = parts.clone();
    if let Some(usage) = usage {
        parts.used = Some(
            usage.input_tokens.unwrap_or(0)
                + usage.cache_read_input_tokens.unwrap_or(0)
                + usage.cache_creation_input_tokens.unwrap_or(0),
        );
    }
    parts
}

/// 取消时收尾一次已开始的尝试（DSH agent.ts:499-533）：有可见前缀写 interrupted 的
/// assistant/message；没有可见内容写 assistant/attempt（帧保留，不留空消息）。
#[allow(clippy::too_many_arguments)]
pub(super) async fn interrupted_step(
    inner: &Arc<Inner>,
    turn: u64,
    step: u64,
    blocks: &BTreeMap<usize, ContentBlock>,
    open: &BTreeMap<usize, (BlockType, String)>,
    usage: &Option<Usage>,
    stream: &AssistantStreamAccumulator,
    facts: &RequestFacts,
) -> Result<StepEnd, AgentError> {
    let content = interrupted_content(blocks, open);
    if content.is_empty() {
        append_attempt(inner, turn, step, stream, facts).await?;
    } else {
        let message = assistant_message(inner, content);
        let (effort_wanted, effort) = inner.model.effort_state();
        inner
            .append(&[EventKind::AssistantMessage {
                effort: Some(effort),
                effort_wanted: Some(effort_wanted),
                turn,
                step,
                message,
                stream: stream.snapshot(),
                usage: usage.clone(),
                interrupted: Some(true),
                request_at: Some(facts.request_at),
                context_parts: Some(context_parts_with_used(&facts.context_parts, usage)),
            }])
            .await?;
        emit_usage(inner, usage);
    }
    Ok(StepEnd::Aborted)
}

/// 把一次没有产出可见消息的尝试落成 assistant/attempt（DSH agent.ts:567-580）。
pub(super) async fn append_attempt(
    inner: &Arc<Inner>,
    turn: u64,
    step: u64,
    stream: &AssistantStreamAccumulator,
    facts: &RequestFacts,
) -> Result<(), AgentError> {
    inner
        .append(&[EventKind::AssistantAttempt {
            turn,
            step,
            stream: stream.snapshot(),
            request_at: Some(facts.request_at),
            context_parts: Some(facts.context_parts.clone()),
        }])
        .await
}

/// 当前 Unix 毫秒时间（会话事件/流帧共用；系统时钟倒退时取 0）。
pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// 取消时保留的可安全收尾前缀（照 DSH assembler.interruptedBlocks）：
/// 已关闭/打开中的 text 和 reasoning 块、去空白非空、按流顺序；tool-call 丢弃。
/// interrupted 的 thinking 不写 signature（照 DSH，handback 记）。
pub(super) fn interrupted_content(
    blocks: &BTreeMap<usize, ContentBlock>,
    open: &BTreeMap<usize, (BlockType, String)>,
) -> Vec<ContentBlock> {
    let mut indexes: Vec<usize> = blocks.keys().chain(open.keys()).copied().collect();
    indexes.sort_unstable();
    indexes.dedup();
    let mut content = Vec::new();
    for index in indexes {
        let block = blocks.get(&index).cloned().or_else(|| {
            open.get(&index).map(|(block_type, text)| match block_type {
                BlockType::Text => ContentBlock::Text {
                    text: text.clone(),
                    paste: false,
                    canvas: None,
                    page_context: None,
                },
                BlockType::Reasoning => ContentBlock::Reasoning {
                    text: text.clone(),
                    signature: None,
                },
                BlockType::ToolCall => ContentBlock::Text {
                    text: text.clone(),
                    paste: false,
                    canvas: None,
                    page_context: None,
                },
            })
        });
        match block {
            Some(ContentBlock::Text { text, .. }) if !text.trim().is_empty() => {
                content.push(ContentBlock::Text {
                    text,
                    paste: false,
                    canvas: None,
                    page_context: None,
                });
            }
            Some(ContentBlock::Reasoning { text, .. }) if !text.trim().is_empty() => {
                content.push(ContentBlock::Reasoning {
                    text,
                    signature: None,
                });
            }
            _ => {}
        }
    }
    content
}

/// 系统提示：固定文字 + 会话的工作目录；按可见工具补指导句（照 DSH 的 tool-fs 各工具
/// 系统提示段，插件名换成 AIOS 的规则表述）。
/// T013.3：@ 文件提示（DSH `context/file-reference/src/index.ts` 的 FILE_REFERENCE_PROMPT，
/// 去掉讲目录的那半句：AIOS 的 @ 候选不列目录）。
pub(crate) const FILE_REFERENCE_PROMPT: &str = "Tokens prefixed with @ are paths the user explicitly referenced. Relative paths resolve from the workspace root; absolute paths identify files or directories on the host. Anything else is a file: use the read tool when its contents are needed, and do not claim to have inspected it before reading. @\"...\" quotes a path containing spaces.";

/// 无工作区的 Kind：@ 路径是用户点名的绝对路径，没有 workspace root 可解析。
pub(crate) const ABSOLUTE_FILE_REFERENCE_PROMPT: &str = "Tokens prefixed with @ are paths the user explicitly referenced. Use the read tool when their contents are needed, and do not claim to have inspected one before reading. @\"...\" quotes a path containing spaces.";

pub(super) fn system_prompt(
    cwd: &Path,
    tools: &ToolSet,
    policy_prompt: Option<&str>,
    identity_prompt: Option<&str>,
    include_workspace: bool,
    absolute_paths_only: bool,
) -> String {
    let identity = identity_prompt.unwrap_or("You are AIOS, a coding agent.");
    // 无工作区的 Kind：只有身份和产品规则；不写目录、不带编程助手的读/写/命令说明。
    if !include_workspace {
        let mut prompt = identity.to_owned();
        if let Some(policy) = policy_prompt
            && !policy.trim().is_empty()
        {
            prompt.push_str(
                "

",
            );
            prompt.push_str(policy);
        }
        if absolute_paths_only && tools.get("read").is_some() {
            prompt.push_str("\n\n");
            prompt.push_str(ABSOLUTE_FILE_REFERENCE_PROMPT);
        }
        return prompt;
    }
    let mut prompt = format!("{identity} Your working directory is {}.", cwd.display());
    if tools.get("read").is_some() {
        prompt.push_str(
            "\n\nUse the read tool — not shell commands like cat — to inspect text files. Use offset and limit to continue reading large files.",
        );
        prompt.push_str("\n\n");
        prompt.push_str(FILE_REFERENCE_PROMPT);
    }
    if tools.get("bash").is_some() {
        prompt.push_str(
            "\n\nCheck the [exit code: N] marker on every bash result; investigate failures before moving on.",
        );
    }
    if tools.get("job_output").is_some() {
        prompt.push_str(
            "\n\nTrack every background job id you start. You are notified in-session when a job finishes — do not busy-poll or sleep on one; keep working on independent steps and do not duplicate a running job's work. Before giving a final answer, collect every still-relevant job with job_output (set wait: true only when you are genuinely blocked on it), and job_kill jobs that stopped mattering.",
        );
    }
    if tools.get("write").is_some() {
        prompt.push_str("\n\nRead an existing file before overwriting it with write");
        if tools.get("edit").is_some() {
            prompt.push_str("; prefer edit for targeted changes");
        }
        prompt.push('.');
    }
    if tools.get("edit").is_some() {
        prompt.push_str(
            "\n\nRead a file before editing it, unless you just created or edited it in this session.",
        );
    }
    if tools.get("apply_patch").is_some() {
        prompt.push_str(
            "\n\nPrefer apply_patch over separate edit calls for changes across files or separated regions. Read a file before updating, deleting, or moving it, unless you just created or edited it in this session. The whole patch is checked first and a rejected patch changes nothing; once applying starts, operations run in order, stop at the first failure, and are not rolled back, so re-read affected files before retrying when needed.",
        );
    }
    // 产品规则照 DSH systemPrompt.section 放在最后（order 9999）：工具指导句之后，
    // 不塞进固定文字里；None/空白不追加。
    if let Some(policy) = policy_prompt
        && !policy.trim().is_empty()
    {
        prompt.push_str("\n\n");
        prompt.push_str(policy);
    }
    prompt
}

#[cfg(test)]
mod file_reference_prompt_tests {
    use super::*;

    fn prompt_with(tools: &ToolSet) -> String {
        system_prompt(
            std::path::Path::new("/tmp/workspace"),
            tools,
            None,
            None,
            true,
            false,
        )
    }

    #[test]
    fn file_reference_prompt_is_present_only_with_the_read_tool() {
        let with_read = prompt_with(&ToolSet::builtin());
        assert!(
            with_read.contains(FILE_REFERENCE_PROMPT),
            "有 read 工具时要有 @ 那句"
        );
        assert!(
            !with_read.contains("A trailing slash marks a directory"),
            "AIOS 的候选不列目录：讲目录的半句要去掉"
        );
        let without_read = prompt_with(&ToolSet::empty());
        assert!(
            !without_read.contains(FILE_REFERENCE_PROMPT),
            "没有 read 工具时不要 @ 那句"
        );
    }

    #[test]
    fn kind_without_workspace_uses_the_absolute_file_reference_prompt() {
        let prompt = system_prompt(
            std::path::Path::new("/tmp/workspace"),
            &ToolSet::builtin(),
            None,
            Some("Kind"),
            false,
            true,
        );
        assert!(prompt.contains(ABSOLUTE_FILE_REFERENCE_PROMPT), "{prompt}");
        assert!(!prompt.contains("workspace root"), "{prompt}");
        assert!(!prompt.contains("Relative paths resolve"), "{prompt}");
    }
}

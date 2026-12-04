//! provider 无关的消息、用量和流事件。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 一条消息的稳定 id（DSH MessageId：uuid v4 字符串）。
///
/// 新建时生成；写进会话日志后，序列化、续接、派生都保持同一个值。
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MessageId(String);

impl MessageId {
    /// 新建消息的 id：uuid v4（照 DSH createMessage 的 randomUUID）。
    pub fn generate() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn parse(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }
}

impl Default for MessageSource {
    fn default() -> Self {
        Self::User { rpc_id: None }
    }
}

impl From<&str> for MessageId {
    fn from(raw: &str) -> Self {
        Self(raw.to_owned())
    }
}

/// 一条消息的来源（DSH MessageSourceMap 的四个 kind）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MessageSource {
    /// 用户输入或注入的上下文。rpcId 是调用方的请求 id（T006.16b：重启后仍可按 id 去重）。
    User {
        #[serde(rename = "rpcId", default, skip_serializing_if = "Option::is_none")]
        rpc_id: Option<String>,
    },
    /// 模型产出；provider/model 是产出该消息的路由，replayState 是 adapter 回放用的原生状态。
    Model {
        provider: String,
        model: String,
        #[serde(
            rename = "replayState",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        replay_state: Option<Value>,
    },
    /// 工具结果；callId 指向对应的工具调用。
    Tool {
        #[serde(rename = "callId")]
        call_id: String,
    },
    /// 渲染后的系统提示。
    SystemPrompt,
    /// 压缩 checkpoint 的 user 消息（DSH compaction 的 compact-checkpoint 来源）。
    CompactCheckpoint {
        #[serde(rename = "compactionId")]
        compaction_id: String,
        #[serde(
            rename = "sourceCommandId",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        source_command_id: Option<String>,
    },
    /// 记忆注入的 user 消息：只在回合开始/压缩后出现，surface 替换旧的那条；页面不画成用户气泡。
    /// count 是这次整份注入里的记忆条数；旧日志没有。
    MemoryContext {
        identity: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        count: Option<u64>,
    },
    /// 工作区指令注入的 user 消息（DSH agent-instructions 的来源，T006.10）：带类型来源、
    /// 完整基线 identity 与逐 scope 的 set/replace/remove 变更对象（内容不进 source）。
    AgentInstructions {
        form: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        baseline: bool,
        #[serde(
            rename = "baselineIdentity",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        baseline_identity: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        changes: Vec<InstructionChange>,
    },
    /// 重启后回答已恢复问题的 user 消息（DSH user-questions 的 user-question-reply 来源，
    /// T006.13）：callId 指向那次 ask_user_question 调用。关闭不答不落回复，所以没有别的 outcome。
    UserQuestionReply {
        #[serde(rename = "callId")]
        call_id: String,
    },
    /// skill 目录注入的 user 消息（DSH tool-skill 的 skill-catalog 来源，T006.11）：
    /// 带类型目录（entries 是消息实际发布的摘要条目）；update=true 表示替换目录。
    SkillCatalog {
        form: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        update: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        incomplete: bool,
        entries: Vec<SkillCatalogEntry>,
    },
    /// 用户显式 /name 调用注入的 user 消息（DSH tool-skill 的 skill-invocation 来源，T006.11b）：
    /// name 是用户点名的 skill，form 照 DSH 固定是 instructions。
    SkillInvocation { name: String, form: String },
    /// 程序注入的固定块（页面清单/输出规则等）；identity 是正文哈希，重开时按它认版本。
    FixedBlock { identity: String },
    /// 动态固定块（项目清单）；identity 是正文哈希。
    DynamicBlock { identity: String },
    /// 确认卡状态回执（system 消息）：内容是已经发生的决定，不是让模型重开的请求。
    CardReceipt,
}

/// skill 目录消息的一条持久条目（DSH SkillCatalogSource.entries 的 AIOS 形状）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillCatalogEntry {
    pub name: String,
    pub description: String,
}

/// 指令状态的变更动作（DSH AgentInstructionChange.action）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstructionChangeAction {
    /// 新加载的文件（基线或更深目录）。
    Set,
    /// 文件内容变化后的替换。
    Replace,
    /// 文件消失/不再适用后的移除。
    Remove,
}

/// 一条指令变更对象（DSH AgentInstructionChange）：逻辑 scope + 展示路径 + 内容 digest。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionChange {
    pub action: InstructionChangeAction,
    pub scope: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

/// 一条消息的角色（五种角色照 DSH MessageRoleMap）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    Developer,
    User,
    Assistant,
    /// 工具结果消息（wire 上是 user 角色 + tool_result 块）。
    Tool,
}

/// T015.4：「来自画布」——这个文字块是画布里的按钮放进输入框的那一句，块上带画布身份。
///
/// 页面上画成「来自画布」标记（id 用来认是哪个画布，标题用来显示），投给模型时就是块里的文本
/// （「（来自画布「标题」）」，照原型 app-v14 a938d2e 的 composeForModel）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasSource {
    pub id: String,
    pub title: String,
}

impl CanvasSource {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
        }
    }
}

/// 引用块的来源（身份+版本；和 @ 对象片同形；阅读页文件 kind=file）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteSource {
    pub kind: String,
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    #[serde(default, rename = "taskId", skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

/// 程序替页面加的一句来源标记；模型看到一行文字，页面不用它画用户气泡。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageContextSource {
    pub path: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// 从项目页来的那一轮附带的项目规则（只进这一轮；别的轮和别的页面没有）。只增可选字段。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<String>,
}

/// 消息内容块。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ContentBlock {
    Text {
        text: String,
        /// T013.4：这段文字是用户的一段粘贴（页面按粘贴块画；投给模型时照原文）。
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        paste: bool,
        /// T015.4：画布放进来的那一句带画布身份；普通文字块没有（只增可选字段，旧日志原样读）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        canvas: Option<CanvasSource>,
        /// 页面 Kind 的来源标记（path/title/group）；只进模型和日志，页面不画成用户气泡。
        #[serde(
            default,
            rename = "pageContext",
            skip_serializing_if = "Option::is_none"
        )]
        page_context: Option<PageContextSource>,
    },
    /// 用户消息里的图片块（附件仓库里的原图；投给模型时按当前模型输入模态转 image 或占位行）。
    Image {
        #[serde(rename = "attachmentId")]
        attachment_id: String,
        name: String,
        bytes: u64,
        /// 原类型（旧日志没有；按扩展名兜底）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        /// 只读副本的绝对路径（序列化图片请求时读它拿原始字节）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        /// UI 记录：发出那一刻的转述状态（omitted / paraphrased:<model>）。
        #[serde(rename = "sentAs", default, skip_serializing_if = "Option::is_none")]
        sent_as: Option<String>,
    },
    /// 用户引用了一个 AIOS 对象（任务/报告/项目）；投给模型时换成一行身份+版本。
    ObjectRef {
        /// task / report / project。
        kind: String,
        id: String,
        title: String,
        /// 任务/报告的要求版本；项目没有。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<u32>,
        /// 报告所属任务；任务/项目没有。
        #[serde(default, rename = "taskId", skip_serializing_if = "Option::is_none")]
        task_id: Option<String>,
    },
    /// 用户选中一段文字引用进对话；source 是来源对象（任务/报告/阅读页文件）。
    Quote {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<QuoteSource>,
    },
    /// T013.4：用户消息里的一个文件块（投给模型时换成 fileHandleText）。
    File {
        #[serde(rename = "attachmentId")]
        attachment_id: String,
        name: String,
        bytes: u64,
        /// 只读副本的绝对路径（服务发消息时解析；模型适配层用它拼 fileHandleText）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        /// 原类型（旧日志没有；页面按扩展名兜底）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
    },
    /// T054.2：用户把一张任务结果卡放进输入框（点「要求修改」）；投给模型时换成一行文字。
    ResultCard {
        #[serde(rename = "taskId")]
        task_id: String,
        title: String,
        version: u32,
    },
    /// 模型的思考内容（thinking）；signature 是回放用的原生元数据（块级，照 DSH）。
    Reasoning {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    /// 模型请求的一次工具调用；arguments 是模型给出的原始 JSON 字符串。
    ToolCall {
        id: String,
        name: String,
        arguments: String,
    },
}

impl ContentBlock {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            paste: false,
            canvas: None,
            page_context: None,
        }
    }

    /// T013.4：一段粘贴（paste=true）。
    pub fn paste(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            paste: true,
            canvas: None,
            page_context: None,
        }
    }

    /// T015.4：画布放进输入框的那一句。块上带画布身份，给模型看到的就是这句话。
    pub fn from_canvas(canvas: CanvasSource) -> Self {
        Self::Text {
            text: format!("（来自画布「{}」）", canvas.title),
            paste: false,
            canvas: Some(canvas),
            page_context: None,
        }
    }

    /// 页面 Kind 的来源行；模型看到一行文字，页面按 pageContext 跳过。
    ///
    /// 从项目页来的那一轮后面再跟一段这个项目的规则（只这一轮；普通轮没有）。
    pub fn page_context(source: PageContextSource) -> Self {
        let mut line = format!("[page-context {}] {}", source.path, source.title);
        if let Some(rules) = source.rules.as_deref().filter(|rules| !rules.is_empty()) {
            line.push_str("\n\n<project-rules ");
            line.push_str(&source.path);
            line.push_str(">\n");
            line.push_str(rules);
            line.push_str("</project-rules>");
        }
        Self::Text {
            text: line,
            paste: false,
            canvas: None,
            page_context: Some(source),
        }
    }

    /// T054.2：结果卡放进输入框的那一块；页面上画成卡，模型看到一行文字。
    pub fn from_result_card(
        task_id: impl Into<String>,
        title: impl Into<String>,
        version: u32,
    ) -> Self {
        Self::ResultCard {
            task_id: task_id.into(),
            title: title.into(),
            version,
        }
    }

    /// T054.2：结果卡块投给模型的那一行文字（照 spec 原文）。
    pub fn result_card_text(task_id: &str, title: &str, version: u32) -> String {
        format!(
            "[用户要求修改这张结果卡：任务 {task_id}「{title}」，第 {version} 版要求的结果]\n结果卡不是程序消息。用户要求改时，把用户这次说的原话放进 propose_action action update_task_requirement 的 quote；Kind 的理解放进 requirement，不是用户原话；其他不动。要扩大写入范围走 task_update。如果用户只是在问这张卡的结果，直接回答，不再出卡。结果只能由用户在卡上接受，不要替用户接受或宣布已接受。"
        )
    }

    /// 对象引用块投给模型的一行身份/版本（规则只在 Kind 固定说明一处）。
    pub fn object_ref_text(
        kind: &str,
        id: &str,
        title: &str,
        version: Option<u32>,
        task_id: Option<&str>,
    ) -> String {
        match kind {
            "task" => format!(
                "[引用任务：{title}（{id}，第 {} 版要求）]",
                version.unwrap_or(1)
            ),
            "report" => format!(
                "[引用报告：{title}（报告 {id}，任务 {}，第 {} 版要求的结果）]",
                task_id.unwrap_or(""),
                version.unwrap_or(1)
            ),
            "project" => format!("[引用项目：{title}（{id}）]"),
            "file" => format!(
                "[引用阅读页文件：{title}（{id}，版本 {}）]",
                version.unwrap_or(1)
            ),
            _ => format!("[引用了 {kind}：{title}（{id}）]"),
        }
    }

    /// 引用块投给模型的内容：来源行 + 原文；没有来源就只给原文。
    pub fn quote_text(text: &str, source: Option<&QuoteSource>) -> String {
        let quoted = text
            .lines()
            .map(|line| format!("> {line}"))
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        match source {
            Some(source) => format!(
                "{}
{quoted}",
                ContentBlock::object_ref_text(
                    &source.kind,
                    &source.id,
                    &source.title,
                    source.version,
                    source.task_id.as_deref(),
                )
            ),
            None => quoted,
        }
    }

    /// 文本块的内容；非文本块返回 None。
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text, .. } => Some(text),
            Self::Reasoning { .. }
            | Self::ToolCall { .. }
            | Self::File { .. }
            | Self::Image { .. }
            | Self::Quote { .. }
            | Self::ObjectRef { .. }
            | Self::ResultCard { .. } => None,
        }
    }

    /// 工具调用块的 (id, name, arguments)；非工具调用块返回 None。
    pub fn as_tool_call(&self) -> Option<(&str, &str, &str)> {
        match self {
            Self::ToolCall {
                id,
                name,
                arguments,
            } => Some((id, name, arguments)),
            Self::Text { .. }
            | Self::Reasoning { .. }
            | Self::File { .. }
            | Self::Image { .. }
            | Self::Quote { .. }
            | Self::ObjectRef { .. }
            | Self::ResultCard { .. } => None,
        }
    }
}

/// 一条消息的来源（D181 唯一事实）：用户自己打的 / Kind 模型产出 / 程序注入。
///
/// 旧会话日志没有这个字段，读出来是 `Unknown`；消费方只在 agent 的
/// `program_messages` 一处做旧日志回退（rpcId 前缀/冒号），别处不再推断。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MessageOrigin {
    /// 旧日志没有来源字段（只读回退用；新消息不写这个值）。
    #[default]
    Unknown,
    /// 用户自己打的字（含用户在页面上直接回答提问卡）。
    User,
    /// Kind/模型产出。
    Kind,
    /// 程序注入的消息；delivery 是投递方式（steer/follow-up/inject/direct）。
    Program {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        delivery: String,
    },
}

impl MessageOrigin {
    /// 程序注入；delivery 是投递方式细节（steer/follow-up/inject/direct）。
    pub fn program(delivery: impl Into<String>) -> Self {
        Self::Program {
            delivery: delivery.into(),
        }
    }

    /// 旧日志/缺省读出来的未知来源。
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown)
    }

    /// 程序注入的投递方式（非程序或未知时 None）。
    pub fn delivery(&self) -> Option<&str> {
        match self {
            Self::Program { delivery } if !delivery.is_empty() => Some(delivery),
            _ => None,
        }
    }
}

/// 一条 provider 无关的消息（DSH MessageBase + 角色字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// 稳定 id；序列化/续接/派生都保持不变。
    pub id: MessageId,
    pub role: Role,
    pub content: Vec<ContentBlock>,
    /// 生产者声明的来源。
    pub source: MessageSource,
    /// 这条消息是谁产的（D181 唯一事实）；旧日志缺省为 Unknown。
    #[serde(default, skip_serializing_if = "MessageOrigin::is_unknown")]
    pub origin: MessageOrigin,
    /// 仅 tool 角色：这条结果回答的调用 id（DSH ToolResultMessage.toolCallId）。
    #[serde(
        rename = "toolCallId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_call_id: Option<String>,
    /// 仅 tool 角色：工具调用是否失败（DSH isError，缺省 false）。
    #[serde(rename = "isError", default, skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}

/// 按 source 推断来源类别：模型产出=kind，工具结果=program；
/// 用户消息**不在这里自动判**——用户手打和程序注入都是 User source，必须由写入方显式声明
/// （session_host/input/task-say 标 User，service 程序注入标 program）。
/// 其余（系统提示/压缩点/记忆与技能注入/恢复问答）沿用各自 source kind，
/// 来源留 Unknown（消费方只在 program_messages 一处做旧日志回退，行为与旧日志一致）。
fn origin_for_source(source: &MessageSource) -> MessageOrigin {
    match source {
        MessageSource::Model { .. } => MessageOrigin::Kind,
        MessageSource::Tool { .. }
        | MessageSource::FixedBlock { .. }
        | MessageSource::DynamicBlock { .. }
        | MessageSource::CardReceipt => MessageOrigin::program("direct"),
        _ => MessageOrigin::Unknown,
    }
}

impl Message {
    /// 通用构造（新消息；id/source 由具体构造器给）。
    pub fn with_source(
        id: MessageId,
        role: Role,
        content: Vec<ContentBlock>,
        source: MessageSource,
    ) -> Self {
        let origin = origin_for_source(&source);
        Self {
            id,
            role,
            content,
            source,
            origin,
            tool_call_id: None,
            is_error: None,
        }
    }

    /// 覆盖来源类别（程序注入的用户消息、直接回答提问卡等用）。
    pub fn with_origin(mut self, origin: MessageOrigin) -> Self {
        self.origin = origin;
        self
    }

    /// 通用构造（测试/派生用）：生成新 id，source 按角色推断；
    /// 生产消息用下面的角色构造器（assistant 要带真实路由）。
    pub fn new(role: Role, content: Vec<ContentBlock>) -> Self {
        let source = match role {
            Role::System => MessageSource::SystemPrompt,
            Role::Developer | Role::User => MessageSource::User { rpc_id: None },
            Role::Assistant => MessageSource::Model {
                provider: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                replay_state: None,
            },
            Role::Tool => MessageSource::Tool {
                call_id: String::new(),
            },
        };
        Self::with_source(MessageId::generate(), role, content, source)
    }

    pub fn text(role: Role, text: impl Into<String>) -> Self {
        Self::new(role, vec![ContentBlock::text(text)])
    }

    /// 系统提示消息（source=system-prompt；空文本表示没有系统提示）。
    pub fn system_prompt(text: impl Into<String>) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::System,
            vec![ContentBlock::text(text)],
            MessageSource::SystemPrompt,
        )
    }

    /// 用户消息（source=user；注入类上下文也走这里，AIOS 暂无插件来源种类）。
    pub fn user(content: Vec<ContentBlock>) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::User,
            content,
            MessageSource::User { rpc_id: None },
        )
    }

    /// T013.4：带 requestId 的块状用户消息。
    pub fn user_with_request_id(content: Vec<ContentBlock>, request_id: impl Into<String>) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::User,
            content,
            MessageSource::User {
                rpc_id: Some(request_id.into()),
            },
        )
    }

    pub fn user_text(text: impl Into<String>) -> Self {
        Self::user(vec![ContentBlock::text(text)])
    }

    /// 带调用方请求 id 的用户消息（T006.16b 的 durable rpcId）。
    pub fn user_text_with_request_id(
        text: impl Into<String>,
        request_id: impl Into<String>,
    ) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::User,
            vec![ContentBlock::text(text)],
            MessageSource::User {
                rpc_id: Some(request_id.into()),
            },
        )
    }

    /// skill 目录注入消息（source=skill-catalog，T006.11 照 DSH tool-skill）。
    pub fn skill_catalog(
        text: impl Into<String>,
        update: bool,
        incomplete: bool,
        entries: Vec<SkillCatalogEntry>,
    ) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::User,
            vec![ContentBlock::text(text)],
            MessageSource::SkillCatalog {
                form: "catalog".to_owned(),
                update,
                incomplete,
                entries,
            },
        )
    }

    /// 用户显式 /name 调用注入的 skill 全文消息（source=skill-invocation，T006.11b 照 DSH
    /// tool-skill：claimed user 消息里的 /name 命中 user-invocable skill 时注入）。
    pub fn skill_invocation(text: impl Into<String>, name: String) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::User,
            vec![ContentBlock::text(text)],
            MessageSource::SkillInvocation {
                name,
                form: "instructions".to_owned(),
            },
        )
    }

    /// 重启后续答已恢复问题的 user 消息（source=user-question-reply，T006.13 照 DSH
    /// user-questions）：内容是一批答案的 JSON，callId 指向那次 ask_user_question 调用。
    pub fn user_question_reply(text: impl Into<String>, call_id: String) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::User,
            vec![ContentBlock::text(text)],
            MessageSource::UserQuestionReply { call_id },
        )
    }

    /// 工作区指令注入消息（source=agent-instructions，T006.10 照 DSH）。
    pub fn agent_instructions(
        text: impl Into<String>,
        baseline: bool,
        baseline_identity: Option<String>,
        changes: Vec<InstructionChange>,
    ) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::User,
            vec![ContentBlock::text(text)],
            MessageSource::AgentInstructions {
                form: "instructions".to_owned(),
                baseline,
                baseline_identity,
                changes,
            },
        )
    }

    /// 记忆上下文注入消息（source=memory-context）；份数未知时用 None。
    pub fn memory_context(text: impl Into<String>, identity: impl Into<String>) -> Self {
        Self::memory_context_with_count(text, identity, None)
    }

    /// 带实际份数的记忆注入消息：count 是这次整份注入里的记忆条数。
    pub fn memory_context_with_count(
        text: impl Into<String>,
        identity: impl Into<String>,
        count: Option<u64>,
    ) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::User,
            vec![ContentBlock::text(text)],
            MessageSource::MemoryContext {
                identity: identity.into(),
                count,
            },
        )
    }

    /// 固定块注入消息（source=fixed-block）；identity 是正文哈希。
    pub fn fixed_block(text: impl Into<String>, identity: impl Into<String>) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::User,
            vec![ContentBlock::text(text)],
            MessageSource::FixedBlock {
                identity: identity.into(),
            },
        )
    }

    /// 动态固定块注入消息（source=dynamic-block）；identity 是正文哈希。
    pub fn dynamic_block(text: impl Into<String>, identity: impl Into<String>) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::User,
            vec![ContentBlock::text(text)],
            MessageSource::DynamicBlock {
                identity: identity.into(),
            },
        )
    }

    /// 确认卡状态回执（source=card-receipt，system 角色）。
    pub fn card_receipt(text: impl Into<String>) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::System,
            vec![ContentBlock::text(text)],
            MessageSource::CardReceipt,
        )
    }

    /// developer 消息（log-only 的工具增删记录；AIOS 还没有生产者）。
    pub fn developer(content: Vec<ContentBlock>) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::Developer,
            content,
            MessageSource::User { rpc_id: None },
        )
    }

    /// 助手消息（source=model，provider/model 是产出路由）。
    pub fn assistant(
        content: Vec<ContentBlock>,
        provider: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self::with_source(
            MessageId::generate(),
            Role::Assistant,
            content,
            MessageSource::Model {
                provider: provider.into(),
                model: model.into(),
                replay_state: None,
            },
        )
    }

    /// 一条工具结果消息（DSH ToolResultMessage：callId/isError 在消息级，content 是结果块）。
    pub fn tool_result(
        tool_use_id: impl Into<String>,
        content: impl Into<String>,
        is_error: bool,
    ) -> Self {
        Self::tool_result_with_id(MessageId::generate(), tool_use_id, content, is_error)
    }

    /// 带指定 id 的工具结果消息（修复/日志回放用；id 必须由调用方确定）。
    pub fn tool_result_with_id(
        id: MessageId,
        tool_use_id: impl Into<String>,
        content: impl Into<String>,
        is_error: bool,
    ) -> Self {
        let tool_use_id = tool_use_id.into();
        Self {
            id,
            role: Role::Tool,
            content: vec![ContentBlock::text(content)],
            source: MessageSource::Tool {
                call_id: tool_use_id.clone(),
            },
            origin: MessageOrigin::program("direct"),
            tool_call_id: Some(tool_use_id),
            is_error: if is_error { Some(true) } else { None },
        }
    }

    pub fn is_empty(&self) -> bool {
        self.content.is_empty()
    }
}

/// 用户消息：角色固定在 Role::User 的消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserMessage(Message);

impl UserMessage {
    pub fn text(text: impl Into<String>) -> Self {
        Self(Message::user_text(text))
    }

    /// 带 requestId 的用户消息（T006.16b：服务发消息的 durable rpcId）。
    pub fn text_with_request_id(text: impl Into<String>, request_id: impl Into<String>) -> Self {
        Self(Message::user_text_with_request_id(text, request_id))
    }

    pub fn new(content: Vec<ContentBlock>) -> Self {
        Self(Message::user(content))
    }

    /// T013.4：带 requestId 的块状用户消息（服务发消息的 durable rpcId）。
    pub fn with_request_id(content: Vec<ContentBlock>, request_id: impl Into<String>) -> Self {
        Self(Message::user_with_request_id(content, request_id))
    }

    pub fn as_message(&self) -> &Message {
        &self.0
    }

    /// 标成程序注入（投递方式细节写进来；服务端程序消息用）。
    pub fn as_program(self, delivery: impl Into<String>) -> Self {
        Self(self.0.with_origin(MessageOrigin::program(delivery)))
    }

    /// 覆盖来源类别（直接回答提问卡记为用户消息等）。
    pub fn with_origin(self, origin: MessageOrigin) -> Self {
        Self(self.0.with_origin(origin))
    }

    pub fn into_message(self) -> Message {
        self.0
    }
}

/// 一次请求可用的工具定义（模型可见的 schema）。会话日志的加载记录也存它。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    /// 声明了能力的路由上，加载出来的工具带这个标记（先只报名字与 schema，历史里的
    /// `tool_addition` 才让它可用）。只增可选字段：没声明能力的路由和旧日志都是 false。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub defer_loading: bool,
}

/// 一次请求的用量；厂商没给的项保持 None（显示为「未知」，不是 0）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    // 字段名照 DSH TokenUsage（packages/llm/llm/src/types.ts:182-196）。
    #[serde(rename = "inputTokens", skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(rename = "outputTokens", skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    /// 厂商单独报的思考 token；没单列就是 None，不拿输出 token 减回答倒推。
    /// 两个协议各自的字段：OpenAI 兼容的 `completion_tokens_details.reasoning_tokens`、
    /// Anthropic Messages 的 `output_tokens_details.thinking_tokens`。
    #[serde(rename = "reasoningTokens", skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    #[serde(rename = "cacheReadTokens", skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(rename = "cacheWriteTokens", skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens: Option<u64>,
}

impl Usage {
    /// 一个字段都没拿到（厂商什么都没给）。
    pub fn is_empty(&self) -> bool {
        self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.reasoning_tokens.is_none()
            && self.cache_read_input_tokens.is_none()
            && self.cache_creation_input_tokens.is_none()
    }

    /// 这次请求占用的输入 token（input + 缓存读写）。
    ///
    /// 页面「已用」和压缩触发量都按这一个口径，别处不再各加一遍。
    pub fn context_tokens(&self) -> u64 {
        self.input_tokens.unwrap_or(0)
            + self.cache_read_input_tokens.unwrap_or(0)
            + self.cache_creation_input_tokens.unwrap_or(0)
    }

    /// 给人看的单行用量；厂商没给的项写「未知」，不写 0。
    pub fn summary(&self) -> String {
        let render = |label: &str, value: Option<u64>| match value {
            Some(tokens) => format!("{label} {tokens}"),
            None => format!("{label} 未知"),
        };
        [
            render("输入", self.input_tokens),
            render("输出", self.output_tokens),
            render("缓存读", self.cache_read_input_tokens),
            render("缓存写", self.cache_creation_input_tokens),
        ]
        .join(" · ")
    }
}

/// 流的结束原因；JSON 照 DSH FinishReasonMap（`{"kind":"stop"}` 等，types.ts:159-172）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum FinishReason {
    /// 模型正常说完（end_turn / stop_sequence）。
    Stop,
    /// 模型要调工具。
    ToolCalls,
    /// 撞上输出上限。
    MaxTokens,
}

/// 内容块类型（流事件里只带类型，不带内容）；JSON 是 DSH 的块类型名（`tool-call`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlockType {
    Text,
    Reasoning,
    ToolCall,
}

/// provider 无关的流事件；JSON 照 DSH StreamChunk（types.ts:496-508）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum StreamChunk {
    BlockStart {
        index: usize,
        #[serde(rename = "blockType")]
        block_type: BlockType,
    },
    TextDelta {
        index: usize,
        text: String,
    },
    ReasoningDelta {
        index: usize,
        text: String,
    },
    /// 工具调用参数的增量（DSH tool-call-delta：block-start 时带 id/name、
    /// argumentsDelta 为空，之后每个 input_json_delta 一帧；translate.ts:82-85,130）。
    ToolCallDelta {
        index: usize,
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(rename = "argumentsDelta")]
        arguments_delta: String,
    },
    BlockEnd {
        index: usize,
        block: ContentBlock,
    },
    Usage {
        usage: Usage,
    },
    Finish {
        reason: FinishReason,
    },
}

// 测试直接展开在 ir 模块里：票面 C5 的测试名是 model::ir::<test>（不加 tests 子模块）。
#[cfg(test)]
include!("ir_tests.rs");

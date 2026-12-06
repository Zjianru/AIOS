//! 会话事件与 header。

use model::{AssistantStreamRecord, ContentBlock, Message, ToolSchema, Usage};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::SessionId;

/// 会话日志的格式版本；读到不认识的版本就拒绝，不做迁移。
///
/// v2：事件记录照 DSH 的 SessionEvent：`{type, seq, time, data}`，事件自己的字段放进
/// data（DSH `packages/core/session/src/index.ts:826-836`、
/// `packages/session/session-format-v1-to-v2/src/codec.ts:21`）。
/// v3：消息 IR 照 DSH（T006.5c1）：每条消息带必填 `id`（uuid）与 `source`；tool 角色的
/// 消息改成 DSH ToolResultMessage 形状（`toolCallId`/`isError` 在消息级，content 是结果
/// 内容块）。
/// v4：assistant/message 带必填 `stream`（精确帧记录），新增 `assistant/attempt` 事件。
/// v5：compaction/* 事件改 DSH 形状（start/end 的 turn 可为 null、summary 带内容块/调用事实/
/// shadowed 区间与 seqs），压缩替换写成带 envelope `surfaceOp`/`sourceEventSeqs` 的日志消息。
/// v6：`compaction/prune` 改 DSH shadow-price 形状（shadowedRange/shadowedSeqs/
/// shadowedTokenCount，T006.4），修剪替换改写成带 surfaceOp replace 的 tool/result；
/// v5 的 prune 字段（callId/content）读不回来，直接拒绝（spec：旧版本不迁移）。
/// v7：新增 job/registered、job/settled 生命周期事件（DSH jobs 的 durable session 记录，
/// 形状照 docs/subsystems/jobs.zh.md 的 JobRegisteredData/JobSettledData）。旧版本读不了新事件，
/// 按 spec 升版本、旧版本仍然拒绝（不迁移）。
/// v8：message source 新增 agent-instructions（T006.10 照 DSH：带类型来源、baseline identity、
/// set/replace/remove 变更对象）；旧版本读不了新 source，按 spec 升版本、旧版本仍拒绝。
/// v9：message source 新增 skill-catalog（T006.11 照 DSH tool-skill：form=catalog、
/// update/incomplete 标记与 entries 持久目录）；旧版本读不了新 source，旧版本仍拒绝。
/// v10：提问照 DSH 改回（T006.13）——question/asked 带 callId（一次 ask_user_question 调用的
/// 稳定身份）、question/cancelled 同；新增 question/answered（答案项 {id, selected[], custom?}）；
/// message source 新增 user-question-reply（重启后续答的迟到回答）。旧版本读不了新事件/新
/// source/新字段，按 spec 升版本、旧版本仍拒绝（不迁移）。
/// v11：assistant stream 帧新增 tool-call-delta，紧凑记录新增 tool-call-chunks（T006.14 照
/// DSH llm/types.ts:496-508 与 assistant-stream.ts:20-46）；旧版本读不了新帧/新记录，按 spec
/// 升版本、旧版本仍拒绝（不迁移）。
/// v12：message source 新增 user.rpcId（T006.16b 照 DSH types.ts:397/589 的 durable rpcId：
/// 发消息的 requestId 写进 user/message source，重启后仍能判重）；旧版本读不了一条带 rpcId 的
/// user/message（unit variant 不认新字段），按 spec 升版本、旧版本仍拒绝（不迁移）。
/// v13：message source 新增 skill-invocation（T006.11b 照 DSH tool-skill 的用户显式 /name
/// 注入：source {kind, name, form: instructions}）；旧版本读不了新 source，按 spec 升版本、
/// 旧版本仍拒绝（不迁移）。
/// v14：新增 session/model 事件（T012.7：连接、模型、想要的档；会话选择的 durable 事实，从
/// 下一轮开始生效，重开会话从日志恢复）；旧版本读不了新事件，按 spec 升版本、旧版本仍拒绝。
/// v15：tool/result 可选 meta（T013.1：diff 卡片等展示用；只增可选字段，旧日志原样读）。
/// v16：turn/end 的 aborted 原因新增 hook（设置里屏蔽了正在跑的模型时由服务触发；
/// reason 是稳定的钩子名）；旧版本读不了一条带 hook 原因的 turn/end，按 spec 升版本、
/// 旧版本仍拒绝（不迁移）。
/// v17：新增 tool/registry 事件（工具加载记录：本步新开出的工具和它们的完整定义）和
/// card/decision 事件（确认卡的决定；replaced 由日志推导，不写事件）；
/// 旧版本读不了这条事件，按 spec 升版本、旧版本仍拒绝（不迁移）。旧日志照读。
/// v18：新增 memory/card 会话事件（程序给 Kind 对话加的记忆小卡）和 memory-context 消息来源
/// （记忆注入）；旧版本读不了这样的日志，按 spec 升版本、旧版本仍拒绝（不迁移）。旧日志照读。
/// v19：请求事实进日志（requestAt/contextParts 只增可选字段，监控展示用；
/// 旧日志原样读，旧版本读不了带新字段的日志，按 spec 升版本）。
/// v20：新增 conversation/rewound 会话事件（外壳 surfaceOp replace 圈恢复区间）与
/// File 块的 mime 可选字段；旧日志原样读，旧版本读不了新事件，按 spec 升版本、旧版本仍拒绝。
/// v21：conversation/rewound 进日志。
/// v22：新增 background/usage（看图自动描述的实际连接/模型/档/用量，D220）；
/// 旧日志原样读，旧版本读不了新事件，按 spec 升版本、旧版本仍拒绝（不迁移）。
/// v23：compaction/summary 新增可选 connection（压缩实际用的连接 id，指定压缩模型时记；
/// 旧日志没有，算价退回这一轮对话连接）；旧日志原样读，旧版本读不了带新字段的日志，
/// 按 spec 升版本、旧版本仍拒绝（不迁移）。
/// v24：Usage 新增可选 reasoningTokens（厂商单独报的思考 token；旧日志没有、原样读，
/// 旧版本读不了带新字段的日志，按 spec 升版本、旧版本仍拒绝（不迁移））。
pub const FORMAT_VERSION: u64 = 24;

/// 读取器最早能读的版本。14–24 版日志原样读、续写时 header 留原版本；
/// 13 及以下、25 及以上拒绝（文件一字不改）。
pub const MIN_READ_VERSION: u64 = 14;

/// JSONL 第一行的会话 header。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHeader {
    #[serde(rename = "type")]
    kind: String,
    pub version: u64,
    pub id: SessionId,
    #[serde(rename = "createdAt")]
    pub created_at: u64,
    pub cwd: String,
}

impl SessionHeader {
    pub(crate) fn new(id: SessionId, cwd: String, created_at: u64) -> Self {
        Self {
            kind: "session".to_owned(),
            version: FORMAT_VERSION,
            id,
            created_at,
            cwd,
        }
    }

    /// 校验 header 的 type 标记。
    pub(crate) fn validate(&self) -> Result<(), crate::SessionError> {
        if self.kind == "session" {
            Ok(())
        } else {
            Err(crate::SessionError::CorruptHeader(format!(
                "第一行的 type 是 {}，不是 session",
                self.kind
            )))
        }
    }
}

/// 一轮被取消的原因（DSH 的 TurnEndCancelCause 子集）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum AbortCause {
    /// 用户/调用方取消。
    User,
    /// 内核钩子取消；reason 是稳定的钩子名（例如 model-disabled），页面按它分类。
    Hook { reason: String },
}

/// turn/end 的 error 原因（DSH 的 LlmFailure 子集：AIOS 只记 message 和 code）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmFailure {
    pub message: String,
    pub code: String,
    /// 服务端给的绝对恢复时刻（unix 毫秒）；只有达到任务级等待条件才填。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_at_ms: Option<i64>,
}

/// 一轮结束的原因（DSH TurnEndReasonMap 的子集：只列 AIOS 会产生的几类）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TurnEndReason {
    Completed,
    MaxTokens,
    /// 调用方/用户取消。
    Aborted {
        reason: AbortCause,
    },
    /// 崩溃/被杀后由续接修复补的收尾（照 DSH repair.ts:96）。
    Interrupted,
    /// 一轮以错误收尾；error 是 DSH LlmFailure 的子集。
    Error {
        error: LlmFailure,
    },
}

/// 一次工具失败的身份（DSH 的 tool/result.error：name + code）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolError {
    pub name: String,
    pub code: String,
}

/// 输入队列的两条待领取列表（wire 名照 DSH：next-turn / next-step）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InboxTarget {
    NextTurn,
    NextStep,
}

impl InboxTarget {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NextTurn => "next-turn",
            Self::NextStep => "next-step",
        }
    }
}

/// 普通删除（不是领取）的 outcome；DSH 用 `canceled`（agent-loop/src/inbox.ts:214-221）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InboxOutcome {
    Canceled,
}

/// todo 条目的状态（wire 名照 DSH：pending / in_progress / completed）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

impl TodoStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            _ => None,
        }
    }
}

/// 一个 todo 条目（整表替换的最小形状，照 DSH todo_write：content + 三态 status）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub content: String,
    pub status: TodoStatus,
}

/// 一次重试链的稳定 id（DSH RetryId brand，llm-retry/src/brand.ts：同一 step 的多次
/// 重试共用一个 id；step/start 与 turn/end 之后重新生成）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RetryId(String);

impl RetryId {
    pub fn generate() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for RetryId {
    fn from(raw: &str) -> Self {
        Self(raw.to_owned())
    }
}

/// 重试策略模式（DSH llm-retry 的 normal / always；AIOS 只有 normal 固定策略）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RetryMode {
    Normal,
}

impl RetryMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
        }
    }
}

/// 被替换的 surface 区间（DSH shadowedRange：闭区间 surface 位置 seq）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowedRange {
    pub start: u64,
    pub end: u64,
}

/// 一条消息在 surface 上的放置方式（DSH SurfaceOp 的 AIOS 子集：缺省=append）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum SurfaceOp {
    /// 用它自己替换 [startSeq, endSeq] 区间内的 surface 节点（T006.3 压缩 checkpoint 用）。
    Replace {
        #[serde(rename = "startSeq")]
        start_seq: u64,
        #[serde(rename = "endSeq")]
        end_seq: u64,
    },
}

/// 创建 job 的工具调用（DSH JobToolCall；嵌套调用保留根调用 id）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobToolCallData {
    #[serde(rename = "callId")]
    pub call_id: String,
    #[serde(rename = "rootCallId")]
    pub root_call_id: String,
}

/// 一块上下文里的一条逐项说明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextBlockItem {
    pub label: String,
    /// 这一项估算的 token；口径和块 token 相同。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// 一块上下文的逐项清单。key 决定前端颜色和块名，顺序由内核给。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextBlock {
    pub key: String,
    pub tokens: u64,
    /// 这一块里实际有几条（回执/记忆份数/消息条数等）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// 逐项；有上限，条目 token 之和等于块 token。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<ContextBlockItem>,
}

/// 一次请求的八块上下文估算（token；只给页面/监控展示，不进模型请求）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ContextBlocks {
    pub basic: u64,
    pub capability: u64,
    pub role: u64,
    pub memory: u64,
    pub material: u64,
    pub annotations: u64,
    pub history: u64,
    pub tool_results: u64,
}

/// 一次请求的上下文估算（token；只给监控展示，不进模型请求）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ContextParts {
    #[serde(rename = "fixedBlock")]
    pub fixed_block: u64,
    #[serde(rename = "toolDefinitions")]
    pub tool_definitions: u64,
    #[serde(rename = "taskBookMessages")]
    pub task_book_messages: u64,
    #[serde(rename = "modelReplies")]
    pub model_replies: u64,
    #[serde(rename = "toolResults")]
    pub tool_results: u64,
    /// 八块；旧日志没有时 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocks: Option<ContextBlocks>,
    /// 八块的逐项清单；旧日志没有时 None，页面只显示八个总数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<ContextBlock>>,
    /// 这次请求实际用了多少输入 token（input + 缓存读写）；旧日志/中断没采到时 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<u64>,
    /// 请求时的模型窗口；旧日志没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
    /// 压缩点（内核预算算的阈值）；旧日志没有。
    #[serde(rename = "compactAt", default, skip_serializing_if = "Option::is_none")]
    pub compact_at: Option<u64>,
    /// 输出预留上限（模型配置）；旧日志没有。
    #[serde(rename = "maxOutput", default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u64>,
    /// 八块合计；旧日志没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated: Option<u64>,
}

/// 会话事件。类型集合照 spec「实现决定·会话日志」。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum EventKind {
    #[serde(rename = "turn/start")]
    TurnStart { turn: u64 },
    #[serde(rename = "turn/end")]
    TurnEnd { turn: u64, reason: TurnEndReason },
    #[serde(rename = "step/start")]
    StepStart { turn: u64, step: u64 },
    #[serde(rename = "step/end")]
    StepEnd { turn: u64, step: u64 },
    #[serde(rename = "system/message")]
    SystemMessage {
        turn: u64,
        step: u64,
        message: Message,
    },
    #[serde(rename = "user/message")]
    UserMessage {
        turn: u64,
        step: u64,
        message: Message,
    },
    /// 程序给 Kind 对话加的一张记忆卡（许可/整理完/没跑成）；只带 id/kind/ref。
    #[serde(rename = "memory/card")]
    MemoryCard {
        id: String,
        kind: String,
        #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
        reference: Option<String>,
    },
    /// 模型向用户提问（T005.10；派生请求不出现，只用于日志回放/CLI 展示）。
    ///
    /// T006.13 起带 callId：一次 ask_user_question 调用（一批问题）的稳定身份，
    /// 供重启后折叠待答问题、以及迟到回答消息的 source 指向。
    #[serde(rename = "question/asked")]
    QuestionAsked {
        turn: u64,
        step: u64,
        call_id: String,
        question_id: String,
        question: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        header: Option<String>,
        options: Vec<String>,
        multi_select: bool,
    },
    /// 用户回答了一条问题（T006.13；答案形状照 DSH tool-ask-user 的
    /// AskUserQuestionAnswerItem：selected 是选项标签，custom 是自由文本）。
    #[serde(rename = "question/answered")]
    QuestionAnswered {
        turn: u64,
        step: u64,
        call_id: String,
        question_id: String,
        selected: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        custom: Option<String>,
    },
    /// 恢复对话：外壳 surfaceOp replace 圈起「选中那句到恢复前最后一条」的区间；
    /// 事件本身不带消息，只让 derive/页面历史/待办/画布按区间隐藏（不改 derive 规则）。
    #[serde(rename = "conversation/rewound")]
    ConversationRewound {},
    /// 后台任务注册（T006.9；DSH job/registered 的 durable session 记录）。
    #[serde(rename = "job/registered")]
    JobRegistered {
        #[serde(rename = "jobId")]
        job_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        owner: Option<String>,
        kind: String,
        label: String,
        #[serde(rename = "startedAt")]
        started_at: u64,
        #[serde(rename = "toolCall", skip_serializing_if = "Option::is_none")]
        tool_call: Option<JobToolCallData>,
    },
    /// 后台任务结算（T006.9；DSH job/settled）。
    #[serde(rename = "job/settled")]
    JobSettled {
        #[serde(rename = "jobId")]
        job_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        owner: Option<String>,
        kind: String,
        label: String,
        #[serde(rename = "startedAt")]
        started_at: u64,
        #[serde(rename = "toolCall", skip_serializing_if = "Option::is_none")]
        tool_call: Option<JobToolCallData>,
        #[serde(rename = "finishedAt")]
        finished_at: u64,
        status: String,
        cause: String,
        #[serde(rename = "producerReported")]
        producer_reported: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// 等待中被取消，问题撤销（T005.10；T006.13 起带 callId，同一次调用的身份）。
    #[serde(rename = "question/cancelled")]
    QuestionCancelled {
        turn: u64,
        step: u64,
        call_id: String,
        question_id: String,
    },
    /// 输入队列的一次规范化变更（DSH agent/inbox/spliced，agent-loop/src/inbox.ts:215-223）。
    ///
    /// 插入、领取、取消都写成同一种 splice 坐标；没删东西时 removedCount 省略，
    /// outcome=canceled 只用于普通删除（取消），领取不带 outcome。
    #[serde(rename = "agent/inbox/spliced")]
    InboxSpliced {
        target: InboxTarget,
        start: u64,
        #[serde(rename = "removedCount", skip_serializing_if = "Option::is_none")]
        removed_count: Option<u64>,
        inserted: Vec<Message>,
        #[serde(skip_serializing_if = "Option::is_none")]
        outcome: Option<InboxOutcome>,
    },
    /// 一个 step 组装出来的助手消息（派生历史用它）。usage 是这次调用报的用量；
    /// 取消中途收尾时记被保留的 text/reasoning 前缀并带 interrupted=true；
    /// stream 是这次尝试的精确流记录（DSH assistant-stream 的紧凑形状，逐帧边界不合并）。
    #[serde(rename = "assistant/message")]
    AssistantMessage {
        turn: u64,
        step: u64,
        message: Message,
        stream: Vec<AssistantStreamRecord>,
        #[serde(skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
        #[serde(skip_serializing_if = "Option::is_none")]
        interrupted: Option<bool>,
        /// T012.3：这一轮实际发的档（要的档见 effort_wanted）。
        #[serde(skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        /// T012.3：用户要的档；换到不能调的模型时和实际发的不同。
        #[serde(skip_serializing_if = "Option::is_none")]
        effort_wanted: Option<String>,
        /// 请求发出时刻（Unix 毫秒）；旧日志没有。
        #[serde(rename = "requestAt", skip_serializing_if = "Option::is_none")]
        request_at: Option<u64>,
        /// 这次请求的上下文五块估算；旧日志没有。
        #[serde(rename = "contextParts", skip_serializing_if = "Option::is_none")]
        context_parts: Option<ContextParts>,
    },
    /// 一次没有产出可见消息的模型尝试（重试/取消/流错误）。stream 保留帧，不进派生历史。
    #[serde(rename = "assistant/attempt")]
    AssistantAttempt {
        turn: u64,
        step: u64,
        stream: Vec<AssistantStreamRecord>,
        #[serde(rename = "requestAt", skip_serializing_if = "Option::is_none")]
        request_at: Option<u64>,
        #[serde(rename = "contextParts", skip_serializing_if = "Option::is_none")]
        context_parts: Option<ContextParts>,
    },
    /// 一次已排定的重试（log-only；DSH llm/retry，durable before the cancellable wait）。
    #[serde(rename = "llm/retry")]
    LlmRetry {
        #[serde(rename = "retryId")]
        retry_id: RetryId,
        turn: u64,
        step: u64,
        provider: String,
        mode: RetryMode,
        #[serde(rename = "policyKey")]
        policy_key: String,
        retry: u32,
        #[serde(rename = "maxRetries", skip_serializing_if = "Option::is_none")]
        max_retries: Option<u32>,
        #[serde(rename = "delayMs")]
        delay_ms: u64,
        failure: LlmFailure,
    },
    /// 重试等待结束、下一次请求尝试开始前的持久转移（DSH llm/retry-started）。
    #[serde(rename = "llm/retry-started")]
    LlmRetryStarted {
        #[serde(rename = "retryId")]
        retry_id: RetryId,
        turn: u64,
        step: u64,
        retry: u32,
    },
    /// 模型请求的一次工具调用（持久化事实；assistant/message 里也有同一调用块）。
    #[serde(rename = "tool/call")]
    ToolCall {
        turn: u64,
        step: u64,
        #[serde(rename = "callId")]
        call_id: String,
        name: String,
        arguments: String,
    },
    /// 一次工具调用的结果，按模型给出的顺序提交。error 照 DSH：失败身份在模型可见内容之外。
    #[serde(rename = "tool/result")]
    ToolResult {
        turn: u64,
        step: u64,
        message: Message,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<ToolError>,
        /// T013.1：工具结果的展示用元信息（如 diff）；可选、原样落盘、不投给模型。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        meta: Option<serde_json::Value>,
    },
    /// 本步新开出的工具（加载记录）：按名字和上一步比，有新增才记一条，带完整定义。
    ///
    /// 照 DSH agent-loop 的 tool-registry（`agent-loop-agent.ts:696-702`）。DSH 记的是名字，
    /// 完整定义在 `request/header` 里；AIOS 不记请求头，所以这里直接带完整定义，恢复时
    /// 从记录重建工具表。只加不减，没有移除记录。
    #[serde(rename = "tool/registry")]
    ToolRegistry {
        turn: u64,
        step: u64,
        additions: Vec<ToolSchema>,
    },
    /// 一个旧工具结果被修剪的 shadow-price 事件（T006.4，照 DSH
    /// compaction-tool-result-pruner/src/index.ts:164-169）：记录被替换节点的区间/seq 与
    /// 估算 token；真正的替换是紧随其后、带 envelope surfaceOp replace 的 tool/result 事件。
    #[serde(rename = "compaction/prune")]
    CompactionPrune {
        #[serde(rename = "shadowedRange")]
        shadowed_range: ShadowedRange,
        #[serde(rename = "shadowedSeqs")]
        shadowed_seqs: Vec<u64>,
        #[serde(rename = "shadowedTokenCount")]
        shadowed_token_count: u64,
    },
    /// 模型提交的整份 todo 列表快照；回放时后写覆盖先写（T005.7，类型名照 DSH todo/write）。
    #[serde(rename = "todo/write")]
    TodoWrite { todos: Vec<TodoItem> },
    /// 一次压缩开始（T006.3：字段照 DSH compaction/start，types.ts:24）。log-only，持有压缩锁；
    /// `turn` 为 None 表示两次 turn 之间的独立手动压缩（DSH turn: number|null）。
    #[serde(rename = "compaction/start")]
    CompactionStart {
        #[serde(rename = "compactionId")]
        compaction_id: String,
        #[serde(rename = "sourceCommandId", skip_serializing_if = "Option::is_none")]
        source_command_id: Option<String>,
        turn: Option<u64>,
    },
    /// 一次压缩完成：摘要内容、调用事实（provider/model/maxTokens/usage/rawOutput）、
    /// 被替换的 surface 区间与逐节点 seq（TSH compaction/summary，compaction/types.ts:34-70）。
    /// 真正的替换由紧随其后、带 surfaceOp replace 的 user/message 完成。
    #[serde(rename = "compaction/summary")]
    CompactionSummary {
        #[serde(rename = "compactionId")]
        compaction_id: String,
        #[serde(rename = "sourceCommandId", skip_serializing_if = "Option::is_none")]
        source_command_id: Option<String>,
        summary: Vec<ContentBlock>,
        #[serde(rename = "rawOutput")]
        raw_output: Vec<ContentBlock>,
        #[serde(rename = "llmStreamCall")]
        llm_stream_call: bool,
        #[serde(rename = "shadowedRange")]
        shadowed_range: ShadowedRange,
        #[serde(rename = "shadowedSeqs")]
        shadowed_seqs: Vec<u64>,
        #[serde(rename = "shadowedTokenCount")]
        shadowed_token_count: u64,
        provider: String,
        model: String,
        /// 这次摘要实际用的连接 id（压缩指定了别的连接时）；旧日志/跟对话没有，
        /// 算价退回这一轮对话的连接。只增可选字段。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connection: Option<String>,
        #[serde(rename = "maxTokens", skip_serializing_if = "Option::is_none")]
        max_tokens: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
        /// 压缩完成后的下一轮上下文事实：used/window/压缩点/八块逐项。
        /// 只增可选字段；旧日志没有时页面等压缩后第一条 assistant/message。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<ContextParts>,
    },
    /// 一次后台调用（D220）：看图自动描述、压缩前日记这类没有自己会话的请求，
    /// 把实际用量记在触发它的会话里，会话统计/任务卡从同一份日志读。
    /// 压缩摘要另有 compaction/summary；做梦没有触发会话，记在 dream_run。
    #[serde(rename = "background/usage")]
    BackgroundUsage {
        /// 用途：vision（看图自动描述）、compaction（压缩前日记；摘要成功在
        /// compaction/summary，摘要已收到用量但随后失败也记这里，做梦在自己的记录里）。
        purpose: String,
        /// 实际请求用的连接 id。
        connection: String,
        model: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        usage: Usage,
    },
    /// 一次压缩结束；error 为 Some 表示失败（日志仍只追加；DSH compaction/end）。
    #[serde(rename = "compaction/end")]
    CompactionEnd {
        #[serde(rename = "compactionId")]
        compaction_id: String,
        #[serde(rename = "sourceCommandId", skip_serializing_if = "Option::is_none")]
        source_command_id: Option<String>,
        turn: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// 会话的模型选择（T012.7）：连接、模型、想要的档。是用户选择的 durable 事实
    /// （从下一轮开始生效，D26）；重开会话从日志恢复，新会话用上一次的选择（settings.json）。
    /// 每轮实际发的档不在这里，在 assistant/message 的 effort。
    #[serde(rename = "session/model")]
    SessionModel {
        connection: String,
        model: String,
        #[serde(rename = "effortWanted")]
        effort_wanted: String,
    },
    /// 用户在确认卡上点了一个按钮之后留下的决定。卡片的提议本身是 propose_action 的
    /// tool/call + tool/result（结果 meta 里带展示数据）；这里只记之后的事实，重开页面
    /// 从同一条日志恢复回执。replaced 不是记下来的，是从「后面又有新卡」推导的。
    #[serde(rename = "card/decision")]
    CardDecision {
        #[serde(rename = "callId")]
        call_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        option: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        phase: CardDecisionPhase,
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<serde_json::Value>,
    },
}

/// 确认卡决定的阶段。replaced 不在这里：它由「更新的卡已经出现」推导，不写日志。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum CardDecisionPhase {
    Confirmed,
    Dismissed,
    Refused,
    Failed,
}

impl CardDecisionPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Dismissed => "dismissed",
            Self::Refused => "refused",
            Self::Failed => "failed",
        }
    }
}

/// 一条确认卡决定的内容（写日志与通知模型共用的形状）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CardDecision {
    #[serde(rename = "callId")]
    pub call_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub option: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub action: Option<String>,
    pub phase: CardDecisionPhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "Record<string, unknown>")]
    pub data: Option<serde_json::Value>,
}

impl CardDecision {
    /// 写成一条日志事件（决定只由卡片动作记录，不允许记推导出来的 replaced）。
    pub fn event(&self) -> EventKind {
        EventKind::CardDecision {
            call_id: self.call_id.clone(),
            option: self.option.clone(),
            action: self.action.clone(),
            phase: self.phase,
            data: self.data.clone(),
        }
    }

    /// 从一条日志事件读回（不是 card/decision 返回 None）。
    pub fn from_event(kind: &EventKind) -> Option<Self> {
        let EventKind::CardDecision {
            call_id,
            option,
            action,
            phase,
            data,
        } = kind
        else {
            return None;
        };
        Some(Self {
            call_id: call_id.clone(),
            option: option.clone(),
            action: action.clone(),
            phase: *phase,
            data: data.clone(),
        })
    }
}

/// 会话的模型选择（session/model 事件的内容；T012.7）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelection {
    pub connection: String,
    pub model: String,
    #[serde(rename = "effortWanted")]
    pub effort_wanted: String,
}

/// 从日志回放当前的模型选择：最近一条 session/model 胜出（T012.7 续接恢复用）。
pub fn last_model_selection(events: &[Event]) -> Option<ModelSelection> {
    events.iter().rev().find_map(|event| match &event.kind {
        EventKind::SessionModel {
            connection,
            model,
            effort_wanted,
        } => Some(ModelSelection {
            connection: connection.clone(),
            model: model.clone(),
            effort_wanted: effort_wanted.clone(),
        }),
        _ => None,
    })
}

/// 按日志顺序推进「一轮的选型」：`session/model` 先挂起，到下一个 `turn/start` 才生效。
///
/// 轮内冻结只有这一份推进：当前轮读、会话统计、监控的范围起点与范围回放都走它。
/// 起点之前已经生效的选择用 `with_base` 带上；还没有 `turn/start` 时，最新一次选择
/// 就是下一次请求会用的那份。
#[derive(Debug, Clone, Default)]
pub struct RoundSelection {
    /// 已经生效的选择；`with_base` 之前没有值。
    active: Option<ModelSelection>,
    /// 最近一条还没被 `turn/start` 应用的 `session/model`（原样事件，范围切片要接回去）。
    pending: Option<Event>,
    /// 是否已经出现过 `turn/start`。
    turned: bool,
}

impl RoundSelection {
    /// 从日志开头读，没有已知的起点。
    pub fn new() -> Self {
        Self::default()
    }

    /// 从一条已经生效的选择开始推进（会话统计、监控回放）。
    pub fn with_base(base: ModelSelection) -> Self {
        Self {
            active: Some(base),
            ..Self::default()
        }
    }

    /// 推进一条事件；只认 `turn/start` 和 `session/model`，其余事件不改变状态。
    pub fn advance(&mut self, event: &Event) {
        match &event.kind {
            EventKind::TurnStart { .. } => {
                self.turned = true;
                let pending = self.pending.take();
                if let Some(selection) = pending.as_ref().and_then(selection_of) {
                    self.active = Some(selection);
                }
            }
            EventKind::SessionModel { .. } => self.pending = Some(event.clone()),
            _ => {}
        }
    }

    /// 已经生效的选择；用 `with_base` 构造时一定有值。
    pub fn active(&self) -> Option<&ModelSelection> {
        self.active.as_ref()
    }

    /// 最近一条还没生效的 `session/model`（原样事件，给范围切片接回去用）。
    pub fn pending(&self) -> Option<&Event> {
        self.pending.as_ref()
    }

    /// 日志读到这一刻的生效选择：开过轮取轮内生效值；还没开轮取最新一次选择。
    pub fn effective(&self) -> Option<ModelSelection> {
        if self.turned {
            self.active.clone()
        } else {
            self.pending.as_ref().and_then(selection_of)
        }
    }
}

/// `session/model` 事件里的选择；别的类型返回 None。
fn selection_of(event: &Event) -> Option<ModelSelection> {
    let EventKind::SessionModel {
        connection,
        model,
        effort_wanted,
    } = &event.kind
    else {
        return None;
    };
    Some(ModelSelection {
        connection: connection.clone(),
        model: model.clone(),
        effort_wanted: effort_wanted.clone(),
    })
}

/// 日志里当前这一轮实际生效的模型选择。
///
/// session/model 只在下一次 turn/start 生效（轮中切换是给下一轮用的，本轮请求仍按冻结值）；
/// 还没有任何 turn/start 时，最新一次选择就是下一次请求会用的那份。
pub fn active_model_selection(events: &[Event]) -> Option<ModelSelection> {
    let mut round = RoundSelection::new();
    for event in events {
        round.advance(event);
    }
    round.effective()
}

impl EventKind {
    /// 事件的 wire 类型名（测试与日志诊断用）。
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::TurnStart { .. } => "turn/start",
            Self::TurnEnd { .. } => "turn/end",
            Self::StepStart { .. } => "step/start",
            Self::StepEnd { .. } => "step/end",
            Self::SystemMessage { .. } => "system/message",
            Self::UserMessage { .. } => "user/message",
            Self::MemoryCard { .. } => "memory/card",
            Self::QuestionAsked { .. } => "question/asked",
            Self::QuestionAnswered { .. } => "question/answered",
            Self::QuestionCancelled { .. } => "question/cancelled",
            Self::InboxSpliced { .. } => "agent/inbox/spliced",
            Self::AssistantMessage { .. } => "assistant/message",
            Self::AssistantAttempt { .. } => "assistant/attempt",
            Self::LlmRetry { .. } => "llm/retry",
            Self::LlmRetryStarted { .. } => "llm/retry-started",
            Self::ToolCall { .. } => "tool/call",
            Self::ToolResult { .. } => "tool/result",
            Self::ToolRegistry { .. } => "tool/registry",
            Self::CompactionPrune { .. } => "compaction/prune",
            Self::TodoWrite { .. } => "todo/write",
            Self::CompactionStart { .. } => "compaction/start",
            Self::CompactionSummary { .. } => "compaction/summary",
            Self::CompactionEnd { .. } => "compaction/end",
            Self::BackgroundUsage { .. } => "background/usage",
            Self::JobRegistered { .. } => "job/registered",
            Self::JobSettled { .. } => "job/settled",
            Self::SessionModel { .. } => "session/model",
            Self::CardDecision { .. } => "card/decision",
            Self::ConversationRewound { .. } => "conversation/rewound",
        }
    }
}

/// 恢复对话的区间：只取 conversation/rewound 事件外壳上的 replace 区间。
///
/// 这是恢复区间的唯一来源：页面历史/分页/待办/画布都调它；压缩的 replace 不在这里，
/// 所以「已总结」的段页面照旧显示、待办照旧算。
pub fn rewound_ranges(events: &[Event]) -> Vec<(u64, u64)> {
    events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::ConversationRewound { .. }))
        .filter_map(|event| match event.surface_op {
            Some(SurfaceOp::Replace { start_seq, end_seq }) => Some((start_seq, end_seq)),
            None => None,
        })
        .collect()
}

/// seq 是否落在恢复区间里。
pub fn is_rewound(seq: u64, ranges: &[(u64, u64)]) -> bool {
    ranges
        .iter()
        .any(|(start, end)| seq >= *start && seq <= *end)
}

/// 从日志回放当前 todo 列表：最近一次 todo/write 胜出（T005.7 续接恢复用）。
///
/// 恢复区间里的 todo/write 不算（「恢复藏的段待办不算」）。
pub fn last_todos(events: &[Event]) -> Option<Vec<TodoItem>> {
    let rewound = rewound_ranges(events);
    events
        .iter()
        .rev()
        .filter(|event| !is_rewound(event.seq, &rewound))
        .find_map(|event| match &event.kind {
            EventKind::TodoWrite { todos } => Some(todos.clone()),
            _ => None,
        })
}

/// 日志里的一条事件：`{type, seq, time, data}`（照 DSH 的 SessionEvent）。
///
/// seq 从 1 开始连续，time 是 unix 毫秒；事件自己的字段放在 data 里。
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub seq: u64,
    pub time: u64,
    pub kind: EventKind,
    /// 只在 message-producing surface 事件上出现（DSH SessionEvent.surfaceOp）。
    pub surface_op: Option<SurfaceOp>,
    /// 这次 surface 变更引用的源事件 seq（DSH sourceEventSeqs）。
    pub source_event_seqs: Option<Vec<u64>>,
}

impl Event {
    /// 普通 append 的事件（没有 surface 替换信息）。
    pub fn new(seq: u64, time: u64, kind: EventKind) -> Self {
        Self {
            seq,
            time,
            kind,
            surface_op: None,
            source_event_seqs: None,
        }
    }
}

impl Serialize for Event {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::{Error as _, SerializeMap as _};
        let serde_json::Value::Object(mut data) =
            serde_json::to_value(&self.kind).map_err(S::Error::custom)?
        else {
            return Err(S::Error::custom("事件字段不是 JSON 对象"));
        };
        let kind = data
            .remove("type")
            .ok_or_else(|| S::Error::custom("事件字段缺少 type"))?;
        let mut map = serializer.serialize_map(Some(6))?;
        map.serialize_entry("type", &kind)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("time", &self.time)?;
        map.serialize_entry("data", &serde_json::Value::Object(data))?;
        if let Some(surface_op) = &self.surface_op {
            map.serialize_entry("surfaceOp", surface_op)?;
        }
        if let Some(source_event_seqs) = &self.source_event_seqs {
            map.serialize_entry("sourceEventSeqs", source_event_seqs)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Event {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::Error as _;
        #[derive(Deserialize)]
        struct WireEvent {
            #[serde(rename = "type")]
            kind: String,
            seq: u64,
            time: u64,
            data: serde_json::Value,
            #[serde(rename = "surfaceOp", default)]
            surface_op: Option<SurfaceOp>,
            #[serde(rename = "sourceEventSeqs", default)]
            source_event_seqs: Option<Vec<u64>>,
        }
        let wire = WireEvent::deserialize(deserializer)?;
        let serde_json::Value::Object(mut data) = wire.data else {
            return Err(D::Error::custom("事件的 data 必须是 JSON 对象"));
        };
        data.insert("type".to_owned(), serde_json::Value::String(wire.kind));
        let kind =
            serde_json::from_value(serde_json::Value::Object(data)).map_err(D::Error::custom)?;
        Ok(Self {
            seq: wire.seq,
            time: wire.time,
            kind,
            surface_op: wire.surface_op,
            source_event_seqs: wire.source_event_seqs,
        })
    }
}

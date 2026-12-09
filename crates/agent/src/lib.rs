//! agent loop：一轮多步的驱动、收件箱，和 Agent 的 6 个入口。
//!
//! 机制照 DSH 的 packages/core/agent-loop（strategy 第 1 节）。

mod action_cards;
mod ask_capability;
mod assembly;
mod capabilities;
mod compaction;
mod compaction_capability;
mod driver;
mod dynamic_block;
mod error;
mod fixed_block;
mod inbox;
mod instructions;
mod instructions_capability;
mod jobs_capability;
mod memory_capability;
mod program_messages;
mod prune_capability;
mod reminder_capability;
mod skill_capability;
mod skill_catalog;
mod spill_capability;
mod todo_capability;
mod tool_gate;
mod tool_pairing;
mod tool_policy;
mod warn;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use model::{DeepSeek, Message, Usage, UserMessage};
use session::{SessionId, SessionStore, TurnEndReason};
use tools::ToolSet;

pub use assembly::{AgentOpenOptions, ToolPolicy};
pub use error::{AgentError, ManualCompactionErrorCode};
pub use inbox::Delivery;
pub use instructions::{MAX_CHAIN_BYTES, MAX_SOURCE_BYTES};
pub use program_messages::{
    is_kind_message, is_program_message, is_program_rpc, is_task_relay_rpc, is_typed_user_message,
    resolved_origin,
};
pub use tool_gate::loaded_skills;
pub use tool_policy::{DEFAULT_WAIT, NO_WAIT, STOP_AFTER_REPORT};
pub use warn::{WarningHook, set_warning_hook};

/// 停止哪一轮：由原停止入口在接纳点绑定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStopTarget {
    /// 页面没带目标：绑定接纳点当前在跑的一轮；没在跑就是最后一轮。
    AdmissionPoint,
    /// 页面带了它看到的那一轮。
    Turn(u64),
}

/// 停这一轮时怎么处理还没送到的用户排队消息。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStopQueue {
    /// 照 DSH clear：清掉用户自己排队的消息，程序消息留着。
    ClearUserMessages,
    /// 不动排队消息（任务对话停轮）。
    Keep,
}

/// 停这一轮的动作范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStopMode {
    /// 原轮还在跑就取消它，再收束它名下的命令。
    CancelTurn,
    /// 只收束原轮名下的命令，不取消还在跑的这一轮（报告后保留后台的既有路径）。
    JobsOnly,
}

/// 一次按轮停止的结论类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStopConclusion {
    /// 原轮结束记录已提交，本次取消让它以 aborted 收尾，范围内命令都确认结束。
    Stopped,
    /// 原轮在本次停止送达前已自行结束；原结局保留。
    TurnEnded,
    /// 结算未确认：结束记录未提交、命令未确认或观察缺失。
    Unconfirmed,
    /// 没有可停的目标。
    NoTarget,
}

/// 一个受管命令的正式收束分类（原 job owner 给出的结果）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStopJobOutcome {
    /// 原 job owner 从成功 wait 确认进程已结束。
    Terminated,
    /// 未确认：记录读不出、仍在活动或观察失败。
    Unconfirmed,
}

/// 一次停止里一个受管命令的身份与结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnStopJobResult {
    pub id: String,
    pub outcome: TurnStopJobOutcome,
}

/// 一次按轮停止的正式结果；页面、任务对话和 CLI 用同一份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnStopResult {
    /// 接纳点绑定的原轮；没有可停目标时为空。
    pub turn: Option<u64>,
    pub conclusion: TurnStopConclusion,
    /// 本次停止涉及的受管命令；没有命令时为空，由结论说明是否正面确认。
    pub jobs: Vec<TurnStopJobResult>,
    /// 本次是否请求了停止动作（取消原轮或停它名下的命令）；旧布尔只表示这个接纳。
    pub accepted: bool,
    /// 给页面/终端的固定说明。
    pub message: String,
}

/// 接纳点的绑定结果；只由 `request_turn_stop` 产生，交回 `settle_turn_stop` 结算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnStopAdmission {
    pub(crate) turn: Option<u64>,
    pub(crate) accepted: bool,
    pub(crate) cancelling: bool,
    pub(crate) running_at_admission: bool,
}

impl TurnStopAdmission {
    /// 接纳点绑定的原轮；没有可停目标时为空。
    pub fn turn(&self) -> Option<u64> {
        self.turn
    }

    /// 本次是否请求了停止动作；旧布尔只表示这个接纳。
    pub fn accepted(&self) -> bool {
        self.accepted
    }
}

/// 按 provider/model 覆盖压缩策略（DSH compaction-basic 的 modelPolicies；只覆盖显式给出的字段）。
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionModelPolicy {
    pub provider: String,
    pub model: String,
    pub threshold_ratio: Option<f64>,
    pub retain_ratio: Option<f64>,
    pub headroom_tokens: Option<u64>,
    /// 摘要输出上限（DSH policy maxTokens）。
    pub summary_max_tokens: Option<u32>,
    /// 仍超阈值时最多再压几次（DSH compactionRetries）。
    pub compaction_retries: Option<u32>,
    /// 上下文溢出恢复最多重试几次（DSH maxOverflowRetries）。
    pub max_overflow_retries: Option<u32>,
}

/// 一次记忆注入的内容：只在回合开始/压缩后追加，新注入在 surface 上替换旧的那条。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryContext {
    pub identity: String,
    pub text: String,
    /// 这次整份注入里出现的记忆 id；TurnEnd succeeded 时记 delivery 用。
    pub ids: Vec<String>,
}

/// 每步问一次记忆；返回 None 表示这一会话没有记忆注入。
pub type MemoryContextProvider =
    std::sync::Arc<dyn Fn() -> Result<Option<MemoryContext>, String> + Send + Sync>;

/// 一次联想回忆的注入内容；ids 是这次送给模型、可用于记 used 的旧记忆 id。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryFlashback {
    pub text: String,
    pub ids: Vec<String>,
}

/// 一次请求的上下文预算事实：窗口、压缩点、输出预留。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextBudget {
    pub window: u64,
    pub compact_at: u64,
    pub max_output: u64,
}

/// T077.2：固定块正文；内容变化靠正文哈希识别，不手写版本号。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixedBlock {
    pub text: String,
    /// T077.6：每轮真实用户消息后追加「现在」；Kind 根会话开，别的 agent 默认关。
    pub now_message: bool,
}

/// 动态固定块来源：返回当前完整正文；None = 这次没有内容。
pub use dynamic_block::{DynamicBlock, DynamicBlockSource};

/// 当前用户消息命中钥匙且有桥时才返回回忆；None = 这次不送。
pub type MemoryFlashbackProvider =
    std::sync::Arc<dyn Fn(&str) -> Result<Option<MemoryFlashback>, String> + Send + Sync>;

/// 压缩时要在摘要前重铺的固定块（指令/skill/记忆/任务书账本）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactionFixedBlock {
    pub kind: String,
    pub identity: String,
    pub text: String,
}

/// 压缩用的角色模板：Kind 七样；ThinAgent 沿用编码模板。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CompactionProfile {
    Kind,
    #[default]
    Thin,
}

/// 压缩固定块的额外来源；service 给 ThinAgent 提供任务书+账本。
pub type CompactionFixedBlockSource =
    std::sync::Arc<dyn Fn() -> Option<CompactionFixedBlock> + Send + Sync>;

/// 一次送达日志事件；真正落账由服务回调写 memory_delivery。
#[derive(Clone, Debug)]
pub struct MemoryDelivery {
    pub conversation: session::SessionId,
    pub ids: Vec<String>,
    pub turn: u64,
}

/// 本轮成功才调用：把这次注入的记忆标记为 sent。
pub type MemoryDeliveryHook = std::sync::Arc<dyn Fn(MemoryDelivery) + Send + Sync>;

/// agent 写完的压缩前日记，交给服务回调落库。
#[derive(Clone, Debug)]
pub struct PreCompactionDiary {
    pub compaction_id: String,
    pub conversation: session::SessionId,
    pub text: String,
}

pub type PreCompactionFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>;
pub type PreCompactionHook =
    std::sync::Arc<dyn Fn(PreCompactionDiary) -> PreCompactionFuture + Send + Sync>;

/// 压缩指定的模型客户端和它的连接 id：算价要按实际用的连接查，不能借对话连接。
pub struct CompactionModel {
    pub client: model::DeepSeek,
    pub connection: String,
}

/// 压缩请求用的模型来源：装着后台设置时每次压缩前调一次。
///
/// `Ok(None)` = 跟这段对话（默认）；`Ok(Some)` = 设置指定了别的连接/模型/档；
/// `Err(reason)` = 指定的用不了，压缩停下并照实报原因，不悄悄换回对话模型。
pub type CompactionModelFactory =
    std::sync::Arc<dyn Fn() -> Result<Option<CompactionModel>, String> + Send + Sync>;

/// 压缩请求实际发出去之前报一次（模型、档）：服务用它写用途=compaction 的运维日志。
pub type CompactionRequestObserver = std::sync::Arc<dyn Fn(&str, &str) + Send + Sync>;

/// 每步求值的授权工具名单；`None` = 这个会话不按能力授权收紧。
///
/// `Err` = 当前任务的授权读不出来/不能确认；这不是「没有授权」，不能退回基础工具表。
pub type AuthorizedTools =
    Arc<dyn Fn() -> Result<BTreeSet<String>, AuthorizationUnavailable> + Send + Sync>;

/// 任务授权不可确认。只表示「这次没读到」，不携带底层错误或路径。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthorizationUnavailable;

/// 一次工具结果交给服务记运维事件（写被拒）：会话 id、轮号、调用、结果。
pub type ToolResultHook =
    Arc<dyn Fn(&str, u64, &tools::ToolCall, &tools::ToolResult) + Send + Sync>;

/// agent 的运行配置。默认值照 DSH 默认组合：agent-loop 的并发上限、
/// compaction-basic 的阈值/保留/预留 token、bundle/base 的 spill 预算。
#[derive(Clone)]
pub struct AgentConfig {
    /// 插件开关；None = 按 data-dir 取共享开关（产品装配显式传入，低层测试可注入隔离）。
    pub plugin_switches: Option<tools::PluginSwitches>,
    /// 每轮 begin_turn 的模型解析（服务注入）；None = 沿用装配时的窗口。
    pub model_resolver: Option<model::resolve::ModelResolver>,
    /// 这段会话的模型请求记在哪个连接上（后台用量归账用；服务按根选择/任务冻结的连接
    /// 填）。None = 不知道：退回会话日志里的选择，不猜一个连接。
    pub model_connection: Option<String>,
    /// 一次 step 里并行安全工具调用的并发上限；设成 1 就是串行。DSH 默认 10。
    pub max_parallel_tool_calls: usize,
    /// 上下文占用到窗口的这个比例时触发自动压缩；DSH 默认 0.8（compaction-basic: thresholdRatio）。
    pub compaction_threshold_ratio: f64,
    /// 压缩后保留的近期上下文比例，必须小于阈值；DSH 默认 0.16（retainRatio）。
    pub compaction_retain_ratio: f64,
    /// 压缩阈值公式里的预留输出 token；DSH 默认 65536（headroomTokens）。
    pub compaction_headroom_tokens: u64,
    /// 摘要输出的 token 上限；None 时照 DSH 取 headroomTokens。
    pub compaction_summary_max_tokens: Option<u32>,
    /// 首次压缩后仍超阈值时最多再压几次；DSH 默认 1（compactionRetries）。
    pub compaction_retries: u32,
    /// 上下文溢出恢复最多重试几次；DSH 默认 1（maxOverflowRetries）。
    pub compaction_max_overflow_retries: u32,
    /// 按 provider/model 的压缩策略覆盖表（DSH modelPolicies；重复 target 非法）。
    pub compaction_model_policies: Vec<CompactionModelPolicy>,
    /// 单个工具结果内联进上下文的 token 预算；0 表示禁用 spill（DSH 省略 maxInlineTokens 即禁用）。
    /// DSH 默认组合是 12500（bundle/base 的 spill-policy: maxInlineTokens）。
    pub spill_max_inline_tokens: usize,
    /// 启动时清理多少天前的 spill 文件（照 DSH spill-local 的 cleanupPeriodDays；默认 30，0 = 不清理）。
    pub spill_cleanup_period_days: u64,
    /// 用户级指令文件根目录；Agent 还会固定加入 <data-dir>。默认 ~/.agents（DSH 的 agents home）。
    pub instruction_roots: Vec<PathBuf>,
    /// 指令文件发现的上界；Some 时项目根探测不越过这里，观察到的路径也只在界内补目录。
    /// None = 照 DSH 从 cwd 向上找项目根。个人任务用任务自己的目录当界，根外的 AGENTS.md 不进。
    pub instruction_boundary: Option<PathBuf>,
    /// 用户级 skill 根目录；Agent 还会固定加入 <data-dir>/skills。默认 ~/.agents/skills。
    pub skill_roots: Vec<PathBuf>,
    /// 这次运行按哪个 place 读技能。None = 旧默认（项目 .agents/skills + data-dir + 配置根）；
    /// Some(Personal) = 个人复制版 + 原件；Some(Project) = 项目根 + 项目复制版 + 原件 + 配置根。
    /// 服务按任务项目填；CLI/低层测试不填。
    pub skill_place: Option<tools::SkillPlace>,
    /// 这一步允许的工具名（任务授权 ∩ 基础工具表）；None = 不按授权收紧（Kind/CLI）。
    /// 每步求值一次：任务授权在运行中变了，下一步就按新名单拼工具表和技能目录（D191）。
    pub authorized_tools: Option<AuthorizedTools>,
    /// 程序自带的 skill（正文编在二进制里，排在用户根后面）。
    ///
    /// 默认空：自带什么由产品装配决定（`Agent::open` 填入 `tools::bundled_skills()`）；
    /// 低层构造不替调用方猜产品资产。
    pub bundled_skills: Vec<tools::BundledSkill>,
    /// 只让这次装配看得见/加载得出的 skill 名字（角色配的那一版）。
    /// None = 不按名字收窄（默认角色/CLI）；Some(空) = 一个都不给。
    pub skill_filter: Option<Vec<String>>,
    /// 宿主现在已存的工具凭证（自带 skill 与工具的条件每步求值一次）。
    ///
    /// 默认空：低层构造不假设任何凭证；产品的服务装配在打开根会话时接上 Keyring。
    pub tool_keys: tools::ToolKeySource,
    /// todo_write 是否允许多个 in_progress（照 DSH tool-todo 的 allowParallelInProgress；
    /// DSH bundle/base 设为 true）。false 时工具描述改成「只留一个」，多于一个 in_progress 的
    /// 调用被拒。Agent 在 create/resume 时用它替换内置 todo_write。
    pub allow_parallel_in_progress: bool,
    /// 是否拒绝会等待的工具调用（照 DSH noWait）：命中的调用先记 tool/call，再回错误
    /// tool/result，不执行。默认 false（CLI、现有测试不变）；Agent::open 从
    /// `tool_policy.no_wait` 填入。
    pub no_wait: bool,
    /// 追加在系统提示末尾的产品规则（照 DSH systemPrompt.section）；None = 不追加。
    /// 只在会话第一次请求建系统提示时生效；续接沿用日志里的系统提示。
    pub policy_prompt: Option<String>,
    /// T077.2：页面清单这类固定块正文。旧会话没有当前版本时，下一次请求前补一条程序消息；
    /// 压缩时也作为固定块重铺。None = 不装。
    pub fixed_block: Option<FixedBlock>,
    /// 可动态更新的固定块来源；内容变化时追加一条程序消息，压缩时也重铺。
    pub dynamic_block: Option<DynamicBlockSource>,
    /// 工具写入范围（D85）：写类工具只允许写这个前缀下的路径；None = 不限。
    /// 服务给写任务的 ThinAgent 填；Kind、CLI 不填。
    pub write_scope: Option<PathBuf>,
    /// 第二个受控写入根（Office library）；None = 没有。
    pub extra_write_scope: Option<PathBuf>,
    /// 命令沙箱（D197）：Some = 这个会话起的命令只写这些根；None = 不套（Kind、CLI）。
    pub command_sandbox: Option<tools::CommandSandbox>,
    /// 写前补拍快照；None = 不拍（Kind、CLI、测试）。
    pub before_write_snapshot: Option<tools::BeforeWriteSnapshot>,
    /// 工具结果回调；None = 不记（Kind、CLI、测试）。服务用它记 aios.sandbox.write_denied。
    pub tool_result_hook: Option<ToolResultHook>,
    /// 每步向服务要记忆上下文；None = 这个会话不注入。
    pub memory_context: Option<MemoryContextProvider>,
    /// 记忆送达落账回调；None = 不记（CLI/测试）。
    pub memory_delivery: Option<MemoryDeliveryHook>,
    /// 联想回忆提供者；None = 这个会话不送回忆（ThinAgent/CLI）。
    pub memory_flashback: Option<MemoryFlashbackProvider>,
    /// 身份第一句；None = 默认 "You are AIOS, a coding agent."。
    pub identity_prompt: Option<String>,
    /// Kind 只需要项目规则路径（不整份注入 AGENTS.md）；ThinAgent 全文。
    pub project_instructions_path_only: bool,
    /// 是否把会话工作目录当工作区：系统提示带目录/读法，指令按 cwd 发现。
    /// false = 无工作区的 Kind（D117）；ThinAgent/CLI 默认 true。
    pub workspace_context: bool,
    /// 无工作区会话恢复旧日志时，工具上下文用的 cwd；None = 仍用日志头。
    /// Kind 的旧会话可能带着旧仓库 cwd，恢复时用它盖掉。
    pub cwd_override: Option<PathBuf>,
    /// Kind 的读/搜工具只接受绝对路径（/ 或 ~/）；写类工具和 ThinAgent 不受影响。
    pub absolute_paths_only: bool,
    /// 压缩模板：Kind 七样 / ThinAgent 编码模板。
    pub compaction_profile: CompactionProfile,
    /// 压缩时要额外重铺的固定块（ThinAgent 的任务书+账本）。
    pub compaction_fixed_block: Option<CompactionFixedBlockSource>,
    /// 压缩请求用的模型；None = 跟这段对话（默认）。服务装后台设置时注入。
    pub compaction_model: Option<CompactionModelFactory>,
    /// 压缩请求发出去前报实际模型/档；None = 不报。
    pub compaction_request_observer: Option<CompactionRequestObserver>,
    /// 压缩前记一笔；None = 不记。只给 Kind 根会话配。
    pub pre_compaction: Option<PreCompactionHook>,
    /// 压缩前记一笔的说明文字；与摘要请求同一前缀。
    pub pre_compaction_instruction: Option<String>,
}

impl std::fmt::Debug for AgentConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentConfig")
            .field("max_parallel_tool_calls", &self.max_parallel_tool_calls)
            .field(
                "model_resolver",
                &self.model_resolver.as_ref().map(|_| "<resolver>"),
            )
            .field("model_connection", &self.model_connection)
            .field(
                "compaction_threshold_ratio",
                &self.compaction_threshold_ratio,
            )
            .field("compaction_retain_ratio", &self.compaction_retain_ratio)
            .field("compaction_retries", &self.compaction_retries)
            .field("write_scope", &self.write_scope)
            .field("authorized_tools", &self.authorized_tools.is_some())
            .field("memory_context", &self.memory_context.is_some())
            .field("compaction_model", &self.compaction_model.is_some())
            .field(
                "compaction_request_observer",
                &self.compaction_request_observer.is_some(),
            )
            .field("pre_compaction", &self.pre_compaction.is_some())
            .field(
                "pre_compaction_instruction",
                &self.pre_compaction_instruction.is_some(),
            )
            .finish_non_exhaustive()
    }
}

impl Default for AgentConfig {
    fn default() -> Self {
        // 没有 HOME（或不是绝对路径）时用户级根为空：不能把相对路径交给 validate。
        let home = home_dir().map(|home| home.join(".agents"));
        Self {
            plugin_switches: None,
            model_resolver: None,
            model_connection: None,
            max_parallel_tool_calls: 10,
            compaction_threshold_ratio: 0.8,
            compaction_retain_ratio: 0.16,
            compaction_headroom_tokens: 65_536,
            compaction_summary_max_tokens: None,
            compaction_retries: 1,
            compaction_max_overflow_retries: 1,
            compaction_model_policies: Vec::new(),
            spill_max_inline_tokens: 12_500,
            spill_cleanup_period_days: 30,
            skill_roots: home
                .as_ref()
                .map(|home| vec![home.join("skills")])
                .unwrap_or_default(),
            skill_place: None,
            authorized_tools: None,
            bundled_skills: Vec::new(),
            skill_filter: None,
            tool_keys: tools::ToolKeySource::none(),
            instruction_roots: home.map(|home| vec![home]).unwrap_or_default(),
            instruction_boundary: None,
            allow_parallel_in_progress: true,
            no_wait: false,
            policy_prompt: None,
            fixed_block: None,
            dynamic_block: None,
            write_scope: None,
            extra_write_scope: None,
            command_sandbox: None,
            before_write_snapshot: None,
            tool_result_hook: None,
            memory_context: None,
            memory_delivery: None,
            memory_flashback: None,
            identity_prompt: None,
            project_instructions_path_only: false,
            workspace_context: true,
            cwd_override: None,
            absolute_paths_only: false,
            compaction_profile: CompactionProfile::Thin,
            compaction_fixed_block: None,
            compaction_model: None,
            compaction_request_observer: None,
            pre_compaction: None,
            pre_compaction_instruction: None,
        }
    }
}

impl AgentConfig {
    /// 建 agent 时校验一次：非法值返回 AgentError::InvalidConfig，不等到驱动任务里 panic。
    pub(crate) fn validate(&self) -> Result<(), AgentError> {
        if self.max_parallel_tool_calls == 0 {
            return Err(AgentError::InvalidConfig {
                field: "max_parallel_tool_calls",
                message: "必须是正整数".to_owned(),
            });
        }
        if !self.compaction_threshold_ratio.is_finite()
            || self.compaction_threshold_ratio <= 0.0
            || self.compaction_threshold_ratio > 1.0
        {
            return Err(AgentError::InvalidConfig {
                field: "compaction_threshold_ratio",
                message: "必须在 (0, 1] 之间".to_owned(),
            });
        }
        if !self.compaction_retain_ratio.is_finite()
            || self.compaction_retain_ratio < 0.0
            || self.compaction_retain_ratio >= self.compaction_threshold_ratio
        {
            return Err(AgentError::InvalidConfig {
                field: "compaction_retain_ratio",
                message: "必须 >= 0 且小于 compaction_threshold_ratio".to_owned(),
            });
        }
        if self.compaction_headroom_tokens == 0 {
            return Err(AgentError::InvalidConfig {
                field: "compaction_headroom_tokens",
                message: "必须是正整数".to_owned(),
            });
        }
        if let Some(max_tokens) = self.compaction_summary_max_tokens
            && max_tokens == 0
        {
            return Err(AgentError::InvalidConfig {
                field: "compaction_summary_max_tokens",
                message: "必须是正整数".to_owned(),
            });
        }
        for (index, policy) in self.compaction_model_policies.iter().enumerate() {
            if policy.provider.trim().is_empty() || policy.model.trim().is_empty() {
                return Err(AgentError::InvalidConfig {
                    field: "compaction_model_policies",
                    message: format!("第 {index} 项 provider/model 不能为空"),
                });
            }
            if self.compaction_model_policies[..index]
                .iter()
                .any(|existing| {
                    existing.provider == policy.provider && existing.model == policy.model
                })
            {
                return Err(AgentError::InvalidConfig {
                    field: "compaction_model_policies",
                    message: format!(
                        "重复的 provider/model：{}/{}",
                        policy.provider, policy.model
                    ),
                });
            }
            if let Some(ratio) = policy.threshold_ratio
                && (!ratio.is_finite() || ratio <= 0.0 || ratio > 1.0)
            {
                return Err(AgentError::InvalidConfig {
                    field: "compaction_model_policies",
                    message: format!("第 {index} 项 threshold_ratio 必须在 (0, 1] 之间"),
                });
            }
            if let Some(max_tokens) = policy.summary_max_tokens
                && max_tokens == 0
            {
                return Err(AgentError::InvalidConfig {
                    field: "compaction_model_policies",
                    message: format!("第 {index} 项 summary_max_tokens 必须是正整数"),
                });
            }
            let threshold = policy
                .threshold_ratio
                .unwrap_or(self.compaction_threshold_ratio);
            let retain = policy.retain_ratio.unwrap_or(self.compaction_retain_ratio);
            if !retain.is_finite() || retain < 0.0 || retain >= threshold {
                return Err(AgentError::InvalidConfig {
                    field: "compaction_model_policies",
                    message: format!("第 {index} 项 retain_ratio 必须 >= 0 且小于 threshold_ratio"),
                });
            }
        }
        validate_roots("instruction_roots", &self.instruction_roots)?;
        validate_roots("skill_roots", &self.skill_roots)?;
        if let Some(boundary) = &self.instruction_boundary {
            validate_roots("instruction_boundary", std::slice::from_ref(boundary))?;
        }
        Ok(())
    }
}

/// 用户级根目录必须是绝对路径：相对路径会随进程 cwd 漂移。
fn validate_roots(field: &'static str, roots: &[PathBuf]) -> Result<(), AgentError> {
    for root in roots {
        if !root.is_absolute() || root.as_os_str().is_empty() {
            return Err(AgentError::InvalidConfig {
                field,
                message: "根目录必须是绝对路径".to_owned(),
            });
        }
    }
    Ok(())
}

/// 用户主目录；没有 HOME 或它不是绝对路径时返回 None（默认配置退化为空根）。
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
}

/// 一轮的结束结果（订阅者看到的形式）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnOutcome {
    Completed,
    MaxTokens,
    Aborted,
    Error {
        code: String,
        message: String,
        /// 服务端给的绝对恢复时刻（unix 毫秒）；只在本轮够得上任务级等待时填。
        resume_at_ms: Option<i64>,
    },
}

impl From<&TurnEndReason> for TurnOutcome {
    fn from(reason: &TurnEndReason) -> Self {
        match reason {
            TurnEndReason::Completed => Self::Completed,
            TurnEndReason::MaxTokens => Self::MaxTokens,
            TurnEndReason::Aborted { .. } => Self::Aborted,
            // 续接修复补的收尾不是一次实时跑完的轮次，订阅者事件里没有它。
            TurnEndReason::Interrupted => Self::Aborted,
            TurnEndReason::Error { error } => Self::Error {
                code: error.code.clone(),
                message: error.message.clone(),
                resume_at_ms: error.resume_at_ms,
            },
        }
    }
}

/// ask_user_question 的一条可选项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    pub description: Option<String>,
}

/// 需要用户回答的一条问题；id 与 answer 入口的 question_id 绑定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub id: String,
    pub question: String,
    pub header: Option<String>,
    pub options: Vec<QuestionOption>,
    pub multi_select: bool,
}

/// 压缩的触发方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionTrigger {
    /// 越过阈值/上下文溢出触发的自动压缩。
    Auto,
    /// chat 的 /compact 或 compact() 入口触发。
    Manual,
}

/// 后台任务的结束状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Completed,
    Failed,
    Killed,
}

/// 一次成功压缩的可观察结果（DSH command-compact 的 CompactionResult 计数部分）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionOutcome {
    /// 被替换的 surface 节点数（DSH shadowedSeqs.length）。
    pub shadowed_items: usize,
    /// 被替换内容的估算 token 数（DSH shadowedTokenCount）。
    pub shadowed_tokens: u64,
}

/// 一次恢复/总结写进日志的结果（apply 回执）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindOutcome {
    /// restore 写 conversation/rewound 的 seq；两种总结写 checkpoint 消息的 seq。
    pub event_seq: u64,
    /// 总结时 checkpoint 消息的 seq（restore 为 None）。
    pub checkpoint_seq: Option<u64>,
    pub start_seq: u64,
    pub end_seq: u64,
    pub shadowed_items: usize,
    pub shadowed_tokens: u64,
}

/// 订阅者收到的 agent 事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// 一段模型流出的文本（CLI 据此显示）。
    AssistantTextDelta { text: String },
    /// 工具调用参数的增量（照 DSH tool-call-delta）：只给订阅者，不落日志。
    /// 同一 callId 的后续帧沿用首帧的 name（模型流里的 name 只在起始帧给）。
    ToolCallDelta {
        call_id: String,
        name: String,
        arguments_delta: String,
    },
    /// 一次请求失败后准备重试（CLI 显示「正在重试」；重试不写日志）。
    Retrying {
        attempt: u32,
        max_attempts: u32,
        delay_ms: u64,
        code: String,
    },
    /// 一次回答的用量（厂商没给的项是 None，显示「未知」）。
    UsageReported { usage: Usage },
    /// 模型需要用户回答一组问题（引入，起携带全部问题；CLI 逐个问）。
    QuestionAsked { questions: Vec<Question> },
    /// 一次压缩开始（发）。
    CompactionStarted {
        compaction_id: String,
        trigger: CompactionTrigger,
    },
    /// 一次压缩结束；error 为 Some 表示失败。
    ///
    /// `start_seq`/`end_seq` 是这次事务固定的起始与终止界限：end 落盘时就是 end 的 seq，
    /// end 写失败时是失败前最后一条已落盘事件。消费侧只按这份固定事实读本次已落盘的用量，
    /// 不要求持久 end 存在（写者发事件时还握着会话，这个界限之后不会再有本次事务的事件）。
    CompactionEnded {
        compaction_id: String,
        start_seq: u64,
        end_seq: u64,
        error: Option<String>,
    },
    /// 一个后台任务完成（发；完成通知另外以下一步输入送达）。
    JobCompleted {
        job_id: String,
        status: JobStatus,
        detail: Option<String>,
    },
    /// 输入队列：一条消息被插进待处理列表（DSH agent/inbox/inserted；只是通知，不落日志）。
    InboxInserted { message: Message },
    /// 输入队列：一条消息被领进某一步（DSH agent/inbox/claimed；只是通知，不落日志）。
    InboxClaimed { message: Message, turn: u64 },
    /// 输入队列：一条待处理消息被取消丢掉（DSH agent/inbox/discarded；只是通知，不落日志）。
    InboxDiscarded { message: Message },
    /// 一轮结束；idle() 返回之前一定已经发出。
    TurnEnded { turn: u64, outcome: TurnOutcome },
}

/// agent 运行的依赖，都是具体类型（策略稿 5.A）。
pub struct Deps {
    pub model: DeepSeek,
    pub tools: ToolSet,
    pub store: SessionStore,
}

/// Agent 启动时照 DSH spill-local 的 cleanupPeriodDays 一次性清理过期 spill 文件。
/// best-effort（DSH 也是启动时异步 sweep、失败只 warn）：不阻塞/不打断会话启动。
fn cleanup_spill_files(store: &SessionStore, period_days: u64) {
    if period_days == 0 {
        return;
    }
    let Some(data_dir) = store.path().parent().and_then(std::path::Path::parent) else {
        return;
    };
    let cutoff = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(
            period_days.saturating_mul(86_400),
        ))
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    let _ = tools::spill::sweep_spill_root(&data_dir.join("spill"), cutoff);
}

/// 带 requestId 的发送受理结果（durable rpcId 幂等）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendAdmission {
    /// 新消息已进收件箱并唤醒（或排队）。
    Admitted,
    /// 同一个 requestId 已经受理过（inbox 或日志里已有），没有重复插入。
    Duplicate,
}

/// 的 agent。产品组装入口是 Agent::open（crates/agent/src/assembly.rs）；
/// create/resume 是 deps 注入的低层构造，留给测试/定制工具集或已有 Store 的调用方。
#[derive(Clone)]
pub struct Agent {
    inner: Arc<driver::Inner>,
}

impl Agent {
    /// 选模型（下一轮请求生效；正在跑的请求不受影响，D26）。
    pub fn select_model(&self, model: String) {
        self.inner.model.set_model(model);
    }

    /// 换模型的上下文窗口（下一轮生效）：压缩阈值按它算，不按装配时的旧模型。
    pub fn set_context_window(&self, window: u64) {
        self.inner.model.set_context_window(window);
    }

    /// 下一轮请求的上下文预算（窗口/压缩点/输出预留），用和压缩同一条公式。
    pub fn context_budget(&self) -> ContextBudget {
        self.inner.context_budget()
    }

    /// 日志里最近一次请求的上下文事实：used 和逐项估算（重开页面恢复右栏用）。
    pub fn last_request_context(&self) -> Option<(u64, session::ContextParts)> {
        self.inner.last_request_context()
    }

    /// 日志里最近的上下文事实：助手消息，或压缩完成后的 summary.context（重开恢复右栏用）。
    pub fn latest_context(&self) -> Option<(u64, session::ContextParts)> {
        self.inner.latest_context()
    }

    /// 记一条确认卡决定（用户点了按钮之后的事实）。决定落日志，下一次请求前由
    /// action-cards 能力通知模型；重开页面从同一条日志恢复回执。
    pub async fn record_card_decision(
        &self,
        decision: &session::CardDecision,
    ) -> Result<(), AgentError> {
        self.inner.append(&[decision.event()]).await
    }

    /// 用户选择连接/模型/档（下一轮生效，D26）。选择是 durable 事实：写
    /// session/model 事件（重开会话从日志恢复）；本轮已冻结的 model/effort 不受影响。
    pub async fn select(&self, selection: &session::ModelSelection) -> Result<(), AgentError> {
        self.inner
            .append(&[session::EventKind::SessionModel {
                connection: selection.connection.clone(),
                model: selection.model.clone(),
                effort_wanted: selection.effort_wanted.clone(),
            }])
            .await?;
        self.inner.model.set_model(selection.model.clone());
        self.inner
            .model
            .set_effort(model::Effort::new(selection.effort_wanted.clone()));
        Ok(())
    }

    /// 运行时刷新当前模型的看图能力（设置页改输入模态后，下一轮生效）。
    pub fn set_supports_images(&self, supports: bool) {
        self.inner.model.set_supports_images(supports);
    }

    /// 当前主模型能不能看图（装配/运行时覆盖后的值）。
    pub fn supports_images(&self) -> bool {
        self.inner.model.supports_images()
    }

    /// 设置/清空本轮图片投影的会话旁注；服务在发消息前按会话旁注文件准备。
    pub fn set_image_notes(&self, notes: Option<std::collections::BTreeMap<String, String>>) {
        *self.inner.image_notes.lock().expect("看图旁注锁被毒化") = notes;
    }

    /// 新会话上启动 agent（会话日志由 store 建好，尚无事件）。
    ///
    /// 配置非法时在建之前返回 Err（不清理 spill、不动工具集、不留下驱动任务）。
    pub async fn create(config: AgentConfig, mut deps: Deps) -> Result<Self, AgentError> {
        config.validate()?;
        cleanup_spill_files(&deps.store, config.spill_cleanup_period_days);
        deps.tools
            .set_todo_parallel(config.allow_parallel_in_progress);
        Ok(Self {
            inner: driver::Inner::start(config, deps, 0)?,
        })
    }

    /// 在已有会话上报文续接；从日志里最后一个 turn 编号之后继续。
    pub async fn resume(
        id: SessionId,
        config: AgentConfig,
        mut deps: Deps,
    ) -> Result<Self, AgentError> {
        if deps.store.id() != &id {
            return Err(AgentError::ResumeIdMismatch {
                requested: id.as_str().to_owned(),
                store: deps.store.id().as_str().to_owned(),
            });
        }
        // 配置校验先于任何副作用（spill 清理/修复 append）。
        config.validate()?;
        cleanup_spill_files(&deps.store, config.spill_cleanup_period_days);
        deps.tools
            .set_todo_parallel(config.allow_parallel_in_progress);
        // 续接先修复：给最后一个没收尾的 turn 补收尾（照 DSH 的 core/session/repair.ts）。
        // 只读日志扫描 + 一次批 append（seq 连续、fsync、失败回滚由 store 负责）；不重跑工具。
        if let Some(closers) = session::interrupted_turn_closers(deps.store.events()) {
            deps.store.append_with_time(&closers.events, closers.time)?;
        }
        let last_turn = deps
            .store
            .events()
            .iter()
            .filter_map(|event| match &event.kind {
                session::EventKind::TurnStart { turn } => Some(*turn),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        Ok(Self {
            inner: driver::Inner::start(config, deps, last_turn)?,
        })
    }

    /// 投递一条用户消息。delivery 决定它进入下一轮还是下一步。
    /// 返回时消息已经写进会话日志（重启后队列还在）。
    pub async fn send(&self, message: UserMessage, delivery: Delivery) -> Result<(), AgentError> {
        self.inner.send(message, delivery).await
    }

    /// 带调用方 requestId 的发送（DSH prompt 的 requestId；durable 幂等）。
    /// 同一个 id 已进 inbox 或已落日志时返回 Duplicate，不再插入、不再唤醒。
    pub async fn send_with_request_id(
        &self,
        request_id: &str,
        message: UserMessage,
        delivery: Delivery,
    ) -> Result<SendAdmission, AgentError> {
        self.inner
            .send_with_request_id(request_id, message, delivery)
            .await
    }

    /// 受管发送：在现有 inbox 异步串行锁内、真实同步持久追加之前调用 `acquire`
    /// 取短同步许可；许可只在同步提交栈上活到 `SessionStore::append` 完成，
    /// 不跨 broadcast、SessionEvent hooks 或任何 await。
    ///
    /// 许可未获时返回 `SendAdmissionClosed`，不写队列、不发布、不唤醒；同一个
    /// requestId 已受理仍返回 `Duplicate`，不因本次闭锁变成新投递。
    pub async fn send_with_request_id_guarded<G>(
        &self,
        request_id: &str,
        message: UserMessage,
        delivery: Delivery,
        acquire: impl FnOnce() -> Result<G, AgentError> + Send,
    ) -> Result<SendAdmission, AgentError> {
        self.inner
            .send_with_request_id_guarded(request_id, message, delivery, acquire)
            .await
    }

    /// 追加一条只属于会话日志的事件（程序写的记忆小卡等）：不投给模型，只落日志/广播。
    pub async fn append_event(&self, kind: session::EventKind) -> Result<(), AgentError> {
        self.inner.append(&[kind]).await
    }

    /// 插件关掉的固定通知（SystemMessage；打开时不发）。只落日志/广播，等下一条请求带上。
    pub async fn append_plugin_notice(&self, text: impl Into<String>) -> Result<(), AgentError> {
        let turn = self.inner.current_or_last_turn().max(1);
        self.append_event(session::EventKind::SystemMessage {
            turn,
            step: 1,
            message: Message::system_prompt(text),
        })
        .await
    }

    /// 重启后领取 pending inbox（有排队输入就开一轮）；返回是否领取了东西。
    /// 只由重启路径显式调用（2a 的 resume 只恢复、不唤醒）。
    pub fn claim_pending(&self) -> bool {
        self.inner.claim_pending()
    }

    /// follow/events 的日志读面（seq > after_seq，按日志顺序）。
    pub fn session_events_from(&self, after_seq: u64) -> Vec<session::Event> {
        self.inner.session_events_from(after_seq)
    }

    /// 日志最后一条事件的 seq（空日志为 0）。
    pub fn last_seq(&self) -> u64 {
        self.inner.last_seq()
    }

    /// 取消：清空收件箱并中止正在跑的一轮；清空也写进会话日志。
    pub async fn cancel(&self) -> Result<(), AgentError> {
        self.inner.cancel().await
    }

    /// 接纳点绑定原轮、按需清掉用户排队消息并请求取消；结算交回 `settle_turn_stop`。
    ///
    /// 页面带了看到的轮次时，原轮已变就不拿后继轮顶替。
    pub async fn request_turn_stop(
        &self,
        target: TurnStopTarget,
        queue: TurnStopQueue,
        mode: TurnStopMode,
    ) -> Result<TurnStopAdmission, AgentError> {
        self.inner.request_turn_stop(target, queue, mode).await
    }

    /// 有界等原轮结束记录和命令 owner 的正式结果；同一个结论给页面、任务对话和 CLI。
    pub async fn settle_turn_stop(
        &self,
        admission: TurnStopAdmission,
        jobs_reason: &str,
    ) -> TurnStopResult {
        self.inner.settle_turn_stop(admission, jobs_reason).await
    }

    /// 取消当前一轮，但保留输入队列：队列里的消息还在，下一轮照常领取。
    ///
    /// `cause` 写进 turn/end 的 aborted 原因（例如内核钩子 model-disabled）。
    pub fn cancel_with(&self, cause: session::AbortCause) {
        self.inner.cancel_with_and_kill(cause, "停止这一轮");
    }

    /// 某轮还有后台命令在跑时返回轮号（任务页 running / 空闲停止用）。
    pub fn background_turn(&self) -> Option<u64> {
        self.inner.background_turn()
    }

    /// 某一轮还在跑的后台命令标签。
    pub fn background_labels(&self, turn: u64) -> Vec<String> {
        self.inner.background_labels(turn)
    }

    /// 杀掉某一轮起的后台命令；返回每个已选 job 的身份与正式收束结果。
    pub async fn kill_turn(&self, turn: u64, reason: &str) -> Vec<(String, tools::JobStopOutcome)> {
        self.inner.kill_turn(turn, reason).await
    }

    /// 报告后保留宿主，命令结束不叫醒模型。
    pub fn set_background_only(&self) {
        self.inner.set_background_only();
    }

    /// 宿主是不是处于「只等后台命令收尾」。
    pub fn is_background_only(&self) -> bool {
        self.inner.is_background_only()
    }

    /// 停掉这个会话还在跑的后台任务：立即停任务时连后台命令一起停（D85）。
    ///
    /// 请求取消后等进程退出（SIGTERM → 宽限期 → SIGKILL）；结算不再投完成通知。
    /// 返回每个已选 job 的身份与正式收束结果；单个停不下来的留一条警告，不挡住其余任务。
    pub async fn stop_background_jobs(&self, reason: &str) -> Vec<(String, tools::JobStopOutcome)> {
        self.inner.stop_background_jobs(reason).await
    }

    /// 任务结束/停下时收进程组漏掉的 setsid 后代（照 Bun 的跟踪）。
    ///
    /// Settled 只收已结束的 job；All 连还在跑的后台任务一起收（停下、退出）。
    pub fn reap_background_processes(&self, scope: tools::OrphanScope) -> tools::OrphanSweep {
        self.inner.reap_background_processes(scope)
    }

    /// 运维事件接点：有收不掉的进程时回调（ops 接线用，参数带 pid 和命令）。
    pub fn set_on_orphans(&self, callback: tools::OrphanCallback) {
        self.inner.set_on_orphans(callback);
    }

    /// 收尾停：给这个会话打收尾标记，下一次工具调用只放行 task_report。
    ///
    /// 标记只活这个 Agent 实例（一次 Attempt）；下一次 Attempt 开的是新会话，不带标记。
    pub fn stop_after_report(&self) {
        self.inner.set_stop_after_report();
    }

    /// 这个会话有没有收尾停标记。
    pub fn stop_after_report_requested(&self) -> bool {
        self.inner.stop_after_report_requested()
    }

    /// 本轮冻结的模型（适配器在 begin_turn 时确定）；没有正在跑的一轮时为 None。
    pub fn frozen_model(&self) -> Option<String> {
        self.inner.model.frozen_model()
    }

    /// 回答问题。question_id 必须是当前等待的问题；返回是否送达。
    /// 起答案照 DSH 形状：selected 是选中的选项标签（可多个），custom 是自由文本
    /// （K14；DSH `tool-ask-user/src/index.ts:111-116`）。
    pub async fn answer(
        &self,
        question_id: &str,
        selected: Vec<String>,
        custom: Option<String>,
    ) -> bool {
        self.inner.answer(question_id, selected, custom).await
    }

    /// 撤销一条待答问题（提问服务路径）。等待中的问题让这一批以 DSH 的
    /// ASK_ABORTED 工具错误收尾、本轮继续；重启恢复的问题写 question/cancelled 后移除。
    /// 返回是否确实撤销了待答问题。
    pub async fn cancel_question(&self, question_id: &str) -> bool {
        self.inner.cancel_question(question_id).await
    }

    /// 问题卡等回答时，用户直接发送（文字/粘贴/附件）当作回答整批；
    /// 未答问题记 dismissed，工具结果「用户没有选，直接说了：<原话>」，Kind 本轮继续。
    pub fn reply_questions_with_text(&self, text: String) -> bool {
        // 兼容旧入口：没有原消息，不记 user/message。
        self.inner.reply_questions_direct(text, None)
    }

    /// 问题卡等待时用户直接发送的一条消息 = 回答整批；原消息记成 user/message（来源=用户）。
    pub fn reply_questions_with_message(&self, text: String, message: model::Message) -> bool {
        self.inner.reply_questions_direct(text, Some(message))
    }

    /// 当前待答问题（等待中 + 重启恢复）；界面服务 从这里接。
    pub fn pending_questions(&self) -> Vec<Question> {
        self.inner.pending_questions()
    }

    /// 订阅 agent 事件。
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<AgentEvent> {
        self.inner.subscribe()
    }

    /// 日志事件的 live 订阅（服务事件面）：每条带日志 seq/type/data，
    /// 由服务宿主转发给载体；容量兜底用 Lagged（重新跟随在）。
    pub fn subscribe_session_events(&self) -> tokio::sync::broadcast::Receiver<session::Event> {
        self.inner.subscribe_session_events()
    }

    /// 被动状态用的运行态（有一轮在跑）。
    pub fn is_running(&self) -> bool {
        self.inner.is_running()
    }

    /// 当前在飞模型请求的 requestAt（Unix 毫秒）；空闲时 None。
    pub fn in_flight_request_at(&self) -> Option<u64> {
        self.inner.in_flight_request_at()
    }

    /// ops state：ops state 用的最近一轮/一步（只读会话日志里已有的事件）。
    pub fn current_step(&self) -> Option<(u64, u64)> {
        let store = self.inner.store.lock().ok()?;
        let mut turn = 0;
        let mut step = 0;
        for event in store.events() {
            match &event.kind {
                session::EventKind::TurnStart { turn: value } => turn = *value,
                session::EventKind::StepStart { step: value, .. } => step = *value,
                _ => {}
            }
        }
        (turn > 0).then_some((turn, step))
    }

    /// ops state：这个会话现在还在跑的子进程（ops state 只读快照）。
    pub fn running_jobs(&self) -> Vec<tools::RunningJob> {
        self.inner.job_session().tasks().running_jobs()
    }

    /// 等到 agent 空闲（没有正在跑的轮次，也没有会唤醒它的排队输入）。
    pub async fn idle(&self) {
        self.inner.idle().await;
    }

    /// 停服务收尾：显式放下这个会话的单写者锁；本方法返回后锁已释放。
    pub fn close_session_writer(&self) {
        self.inner
            .store
            .lock()
            .expect("会话 store 锁被毒化")
            .close_writer();
    }

    /// 停服务收尾后检查：单写者锁是否已经显式放下（收尾结果的一部分）。
    pub fn session_writer_closed(&self) -> bool {
        self.inner
            .store
            .lock()
            .expect("会话 store 锁被毒化")
            .writer_closed()
    }

    /// 手动压缩是否在飞（收尾结果的一部分；只读原生命周期状态，不等待）。
    pub fn manual_compaction_in_flight(&self) -> bool {
        self.inner.manual_compaction_in_flight()
    }

    /// 手动压缩（chat 的 /compact，照 DSH command-compact）：空闲时立刻执行，运行中排到
    /// 当前轮之后；`source_command_id` 会写进 compaction/* 事件。返回压缩结果计数，
    /// 没有可压缩历史时返回 None。
    pub async fn compact(
        &self,
        source_command_id: Option<String>,
    ) -> Result<Option<CompactionOutcome>, AgentError> {
        self.inner.compact_manual(source_command_id).await
    }

    /// 没有普通轮的一次性宿主（恢复总结的临时宿主）先冻结一份设置解析。
    ///
    /// 摘要请求和普通请求共用发送路径，要读本轮解析；临时宿主不走 turn，begin_turn
    /// 不会跑。这里按服务注入的同一个解析器取一份，落进这次请求要用的窗口/输出上限/
    /// 推理取值，不填 turn_model——这不是一回合，只是这次摘要请求的解析。模型和档仍是
    /// 装配时的会话选择；没有解析器时不写任何值，摘要照旧明确报错，恢复不受影响。
    pub fn freeze_oneshot_resolution(&self) {
        self.inner.refresh_step_resolution();
    }

    /// 恢复对话（写 conversation/rewound + 外壳 replace 区间）。
    pub async fn rewind_restore(&self, from_seq: u64) -> Result<RewindOutcome, AgentError> {
        compaction::rewind_restore(self.inner.as_ref(), from_seq).await
    }

    /// 从这里起总结（from_seq 到末尾）。
    pub async fn rewind_summarize_from(&self, from_seq: u64) -> Result<RewindOutcome, AgentError> {
        compaction::rewind_summarize_from(self.inner.as_ref(), from_seq).await
    }

    /// 总结到这里为止（上次 checkpoint 之后到 to_seq 之前）。
    pub async fn rewind_summarize_up_to(&self, to_seq: u64) -> Result<RewindOutcome, AgentError> {
        compaction::rewind_summarize_up_to(self.inner.as_ref(), to_seq).await
    }

    pub fn id(&self) -> &SessionId {
        self.inner.id()
    }

    pub fn log_path(&self) -> &Path {
        self.inner.log_path()
    }

    /// 会话的工作目录（规范化后的；工具的路径相对它解析，页面用它显示相对路径）。
    pub fn cwd(&self) -> &Path {
        self.inner.cwd()
    }
}

//! Task 聚合：任务、Run、Attempt、报告和执行者写入的缺项。

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};

use crate::TaskError;
use crate::id::{AttemptId, ConversationId, InputId, ReportId, RunId, TaskId};

/// 任务指派的角色：只记稳定的角色 id；试岗草稿另记一份快照（不占正式版本）。
///
/// 正式员工用哪一版在每次 Attempt 开跑时解析，记在 Attempt 上（D26、04 篇 8.2）；
/// 这里只保留用户明确点名某一版时的固定选版（04 篇 8.2「固定选了版本的引用保持原选择」）。
///
/// tasks 域只存形状，不解释档案内容；profile 的种类归服务/团队域。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRole {
    pub role_id: String,
    /// 用户明确固定选的版本；普通派活不写（下一次接手按当前版解析）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    /// 这个版本是用户明确固定选的；旧任务行里自动冻的 version 没有这个标记，
    /// 解析时按当前有效版本走（D26）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// 派活那一刻的名字（显示用；改名不追旧任务）。
    pub name: String,
    /// 试岗草稿的完整档案快照（JSON）；正式版本为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<serde_json::Value>,
}

impl TaskRole {
    /// 任务卡/页头的一句「谁做」：version 传最近一次接手实际用的那一版。
    ///
    /// 还没开跑（没有 Attempt）时传 None：只写名字；固定选版仍写第 N 版。
    pub fn label_with(&self, version: Option<u32>) -> String {
        if self.snapshot.is_some() {
            return format!("{}（试岗草稿）", self.name);
        }
        let pinned = if self.pinned { self.version } else { None };
        match version.or(pinned) {
            Some(version) => format!("{} 第 {} 版", self.name, version),
            None => self.name.clone(),
        }
    }

    /// 没有接手记录时的「谁做」：试岗草稿写「试岗草稿」，固定选版写第 N 版，其余只写名字。
    pub fn label(&self) -> String {
        self.label_with(None)
    }
}

/// 这张任务从哪个流程的哪一步来（只记 id 和版本，名字在流程库里现读）。
///
/// 总任务只有流程 id@版本（实例来源）；子任务另记步骤 id。旧任务行没有这个字段按 None 读。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowSource {
    pub flow_id: String,
    /// 建这张图时用的流程版本；实例固定在这一版，换新版由 Kind 停掉旧的、重建。
    pub version: u32,
    /// 对应的流程步骤（节点 id）；总任务为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
}

impl FlowSource {
    /// 「流程 id@版本 › 步骤 id」；总任务只到版本。
    pub fn label(&self) -> String {
        match &self.step_id {
            Some(step) => format!("{}@{} › {}", self.flow_id, self.version, step),
            None => format!("{}@{}", self.flow_id, self.version),
        }
    }
}

/// 一步做完，Kind 判走了哪种结果、为什么（只存不判）。
///
/// 程序不解释 outcome；「其他」、没接线、超了上限由 Kind 停下来问用户。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowStepResult {
    /// 哪种结果（流程结果 id，或 Kind 写的词）；原样存。
    pub outcome: String,
    /// 为什么走这条；原样存。
    pub reason: String,
    pub at: i64,
}

/// 步骤结果「哪种」最多几个字。
pub const FLOW_RESULT_OUTCOME_MAX_CHARS: usize = 200;
/// 步骤结果的理由最多几个字。
pub const FLOW_RESULT_REASON_MAX_CHARS: usize = 1000;

/// 创建任务时冻结的模型选择；之后改默认模型不影响这个任务。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    pub connection: String,
    pub model: String,
    pub effort_wanted: String,
}

/// 这一项模型选择是从哪来的：派工时写明的、角色带的，或派的那一刻 Kind 的选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSource {
    /// 派工时参数里写明的（task_accept / task_graph_propose 子任务 / 约定）。
    Specified,
    /// 角色那一版带的模型。
    Role,
    /// 派的那一刻 Kind 对话的选择。
    Kind,
}

impl ModelSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Specified => "specified",
            Self::Role => "role",
            Self::Kind => "kind",
        }
    }
}

/// 连接、模型、档三项各自的来源；旧任务行没有这一份。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSources {
    pub connection: ModelSource,
    pub model: ModelSource,
    pub effort: ModelSource,
}

/// T052：任务图里一个子任务等的一个兄弟子任务；开跑那一刻解析出交接。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Need {
    /// 上游兄弟任务。
    pub from: TaskId,
    /// 开跑时解析的上游 ready 报告事实；还没解析就是 None（旧任务行按 None 读）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<Handoff>,
}

/// T052：上游交给下游的「上游结果」事实（04 篇 3.5、3.6）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    pub report_id: ReportId,
    pub requirement_version: u32,
    pub summary: String,
}

/// T053：里程碑门（空标记）：一个只读核查子任务；把关谁 = 它唯一的 needs。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MilestoneGate {
    /// T057：程序门要按顺序跑的命令；空 = 用户判（T053 老行为）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<GateCommand>,
    /// T057：命令版本；改命令 +1，判定要绑它。
    #[serde(default)]
    pub commands_version: u32,
    /// 先写检查、冻住再核的检查事实；None = 旧门/程序门/纯用户判门，没有这套。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<GateChecks>,
}

/// T057：程序门的一条命令。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateCommand {
    pub command: String,
    /// 用户明说了时长才填；没填默认 120 秒，上限 600 秒。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// 里程碑的检查事实：绑被把关任务的要求版本、带版本号、逐条项。
///
/// 第一版由写检查 Attempt 写（程序隔离，候选不载入）；版本链照资料版本链的形状，
/// 每版都留着，能看两版差异和改的理由（资料版本链建好后再并过去）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateChecks {
    /// 当前版号（1 起）；等于 versions 最后一版的 version。
    pub version: u32,
    /// 当前版绑的要求版本（被把关任务的 requirement_version）。
    pub requirement_version: u32,
    /// 当前版冻住的时刻（毫秒）。
    pub frozen_at: i64,
    /// 每一版，按版本升序；最后一项就是当前版。
    pub versions: Vec<GateCheckVersion>,
}

impl GateChecks {
    /// 当前版（写检查时保证 versions 非空）。
    pub fn current(&self) -> &GateCheckVersion {
        self.versions.last().expect("GateChecks 至少有一版")
    }
}

/// 检查的一版：逐条项 + 绑的要求版本 + 为什么改。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateCheckVersion {
    /// 版本号，1 起，逐次加一。
    pub version: u32,
    /// 这一版绑的要求版本。
    pub requirement_version: u32,
    /// 逐条检查项。
    pub items: Vec<GateCheckItem>,
    /// 为什么写/改这一版（第一版写初始值）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// 写/改的时刻（毫秒）。
    pub at: i64,
}

/// 检查项的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateCheckKind {
    /// 可执行：程序按 D98 的跑法跑 command，看退出码。
    Executable,
    /// 判据：文字判据，由只读 ThinAgent 核。
    Criteria,
}

/// 一条检查项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateCheckItem {
    pub kind: GateCheckKind,
    /// 检查文本：可执行项写这一条检查什么，判据项写判据本身。
    pub text: String,
    /// 可执行项的命令；判据项为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// 检查项的条数/文本/命令上限（照程序门命令口径）。
pub const GATE_CHECK_ITEMS_MAX: usize = 50;
pub const GATE_CHECK_TEXT_MAX_CHARS: usize = 500;

/// 写检查/改检查共用的一处校验。
pub fn validate_gate_check_items(items: &[GateCheckItem]) -> Result<(), TaskError> {
    if items.is_empty() {
        return Err(TaskError::EmptyGateCheck);
    }
    if items.len() > GATE_CHECK_ITEMS_MAX {
        return Err(TaskError::TooManyGateChecks(items.len()));
    }
    for item in items {
        let text = item.text.trim();
        if text.is_empty() {
            return Err(TaskError::EmptyGateCheck);
        }
        if text.chars().count() > GATE_CHECK_TEXT_MAX_CHARS {
            return Err(TaskError::GateCheckTextTooLong(text.chars().count()));
        }
        match item.kind {
            GateCheckKind::Executable => {
                let Some(command) = item.command.as_deref() else {
                    return Err(TaskError::ExecutableGateCheckNeedsCommand(text.to_owned()));
                };
                let command = command.trim();
                if command.is_empty() {
                    return Err(TaskError::ExecutableGateCheckNeedsCommand(text.to_owned()));
                }
                if command.chars().count() > GATE_COMMAND_MAX_CHARS {
                    return Err(TaskError::GateCommandTooLong(command.chars().count()));
                }
            }
            GateCheckKind::Criteria => {
                if item
                    .command
                    .as_deref()
                    .is_some_and(|command| !command.trim().is_empty())
                {
                    return Err(TaskError::CriteriaGateCheckHasCommand(text.to_owned()));
                }
            }
        }
    }
    Ok(())
}

/// T057：程序门一次检查里一条命令的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateCheck {
    pub index: usize,
    /// 程序门命令原文；判据项为空（看 text）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    /// 检查项种类；程序门结果没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<GateCheckKind>,
    /// 检查项文本；程序门结果没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 这一条过没过；可执行项按退出码，判据项由 ThinAgent 给；旧行/程序门结果没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub outcome: GateCheckOutcome,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spill: Option<String>,
}

/// T057：一条命令的结局。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateCheckOutcome {
    Ran,
    TimedOut,
    SpawnFailed,
    Stopped,
    Skipped,
}

impl MilestoneGate {
    pub fn is_program_gate(&self) -> bool {
        !self.commands.is_empty()
    }
}

/// T057：程序门超时默认/上限（照 bash 工具）。
pub const GATE_TIMEOUT_DEFAULT_MS: u64 = 120_000;
pub const GATE_TIMEOUT_MAX_MS: u64 = 600_000;
/// T057：确认卡要整条列出命令，单条最多 500 字。
pub const GATE_COMMAND_MAX_CHARS: usize = 500;

impl GateCommand {
    /// 这条命令实际用的超时（毫秒）。
    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
            .unwrap_or(GATE_TIMEOUT_DEFAULT_MS)
            .min(GATE_TIMEOUT_MAX_MS)
    }
}

/// T057：一次程序门检查事务的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramGateOutcome {
    pub report_id: ReportId,
    /// 候选没变时才有判定；门在跑时候选变了只记报告和 checks，判定留到下一轮。
    pub verdict: Option<GateVerdict>,
    pub released: Vec<String>,
}

/// T057：建图和改命令共用的一处校验。
pub fn validate_gate_commands(commands: &[GateCommand]) -> Result<(), TaskError> {
    let mut seen = std::collections::HashSet::new();
    for command in commands {
        let text = command.command.trim();
        if text.is_empty() {
            return Err(TaskError::EmptyGateCommand);
        }
        let length = text.chars().count();
        if length > GATE_COMMAND_MAX_CHARS {
            return Err(TaskError::GateCommandTooLong(length));
        }
        if !seen.insert(text.to_owned()) {
            return Err(TaskError::DuplicateGateCommand(text.to_owned()));
        }
        if let Some(timeout) = command.timeout_ms
            && (timeout == 0 || timeout > GATE_TIMEOUT_MAX_MS)
        {
            return Err(TaskError::GateCommandTimeoutInvalid(timeout));
        }
    }
    Ok(())
}

/// T053：门判定的候选 = 被把关任务当前最新 ready 报告里的一份。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateCandidate {
    pub report_id: ReportId,
    pub requirement_version: u32,
}

/// T053：用户判定结论。只有用户在门结果卡上点。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateConclusion {
    Pass,
    NeedsFix,
    /// T057：程序门没跑完（超时/起不来/被停/被打断），不算通过也不算需修正。
    Undetermined,
}

/// T057：判定是谁做的；旧判定没有这个字段时按用户判读。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VerdictSource {
    #[default]
    User,
    Program,
}

/// T053：一条判定记录，按时间追加（旧记录留历史，04 篇 6.1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateVerdict {
    /// 门的那份 ready 报告（判定作用在报告上）。
    pub gate_report: ReportId,
    /// 被把关任务被判的那份候选。
    pub candidate: GateCandidate,
    pub conclusion: GateConclusion,
    /// 用户原话（需修正时；原样存，不截断不改写）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// T057：用户判还是程序判；旧行按 User。
    #[serde(default)]
    pub judged_by: VerdictSource,
    /// T057：判定绑的命令版本；用户判/旧行按 0。
    #[serde(default)]
    pub commands_version: u32,
    pub at: i64,
}

/// T053：task_continue 的原因，由服务按事实认。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinueCause {
    /// 当前候选被判「需修正」。
    GateNeedsFix {
        gate_report: ReportId,
        candidate: GateCandidate,
    },
    /// 上游有新结果，下游要按新结果核对（D95）。
    UpstreamChanged { upstream_report: ReportId },
    /// 最近报告卡住、失败、等报告（重跑门也走这条）。
    AfterReport { report: ReportId },
    /// 循环约定到点叫的这一轮（报回后由日历起）。
    CycleDue { appointment_id: String, run_id: i64 },
}

/// T053：图被取消的原因（D95）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancellationReason {
    /// 用户在确认卡上点了「暂不」。
    Dismissed,
    /// 这张图被 Kind 的新卡替换。
    Replaced,
    /// Kind 这一轮提了图却没上卡。
    NoCard,
}

/// T053：一次取消：时间和原因（取消的图不进 launch）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cancellation {
    pub at: i64,
    pub reason: CancellationReason,
}

/// T077：任务被取消的事实。取消只落这一条，不改事件日志。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCancellation {
    /// 取消时间（Unix 毫秒）。
    pub at: i64,
    /// 谁取消的：任务页菜单 / Kind 确认卡。
    pub source: CancellationSource,
    /// 连带自哪个任务（.3 单项还没用；.4 下游连带填）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<TaskId>,
    /// 这次确认的范围身份集合（目标 + 未关闭后代 + 依赖下游 + 适用门）；
    /// 只有用户确认过的取消动作写。旧记录按 None 读，不事后补签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<Vec<TaskId>>,
    /// 本任务这次取消的收束结果；旧记录按 None 读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement: Option<CancellationSettlement>,
}

/// 一次取消的收束结果：只由取消 owner 按原 Attempt/会话/资源的事实写一次。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancellationSettlement {
    pub state: CancellationSettlementState,
    pub at: i64,
    /// 未确认/收束中时的原因；已取消且顺利时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 取消时还在跑的原 Attempt；没有在跑为空。收束只认这一次 Attempt。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<AttemptId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancellationSettlementState {
    /// 已发停止，原执行还没给正式收束。
    Settling,
    /// 受影响的工作已确认不再推进（未启动，或原执行已正式结束）。
    Cancelled,
    /// 原执行或资源收束不能确认；不能报已取消。
    Unconfirmed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancellationSource {
    /// 任务页菜单。
    User,
    /// Kind 的确认卡。
    Kind,
}

/// 总任务上的安排记录：用图版本固定用户确认的是哪一版，避免后续图变化后误认。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arrangement {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<Confirmation>,
    /// T053：取消记录；旧任务行按 None 读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<Cancellation>,
}

/// T052：用户的确认记录（只由确认卡上的 card-act 写）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confirmation {
    pub version: u32,
    pub at: i64,
}

/// T052：Kind 提的一张任务图：总任务 + 至少两个子任务 + 先后边。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewGraph {
    pub root: NewTask,
    pub subtasks: Vec<NewSubtask>,
}

/// T052：图里的一个子任务；after 是同一提议里其他子任务的下标（0 起）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSubtask {
    pub task: NewTask,
    pub policy: TaskPolicy,
    pub after: Vec<usize>,
    /// T053：里程碑（只读核查门）；after 恰好一项，指向它把关的任务。
    pub milestone: bool,
    /// T057：程序门命令；空 = 用户判（milestone 必须为 true 才建门）。
    pub program_gate: Vec<GateCommand>,
}

/// 任务来源。只有约定到点这一种；旧任务行没有 origin（普通任务）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppointmentOrigin {
    pub appointment_id: String,
    pub run_id: i64,
    pub role: AppointmentRole,
}

/// 这条触发任务/派出的任务在约定流程里的角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppointmentRole {
    /// 约定到点建的那条任务（只在日历上）。
    Trigger,
    /// 触发任务那一轮里 Kind 派出的任务（照常上看板）。
    Dispatched,
}

/// 触发任务那一轮已经结束的事实；有它即已关闭，不另开 Attempt。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundEnd {
    pub turn: u64,
    pub at: i64,
}

/// 总任务的两条红线。只存自己改过的项，None = 跟设置默认。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RedLineSettings {
    pub cost_limit_cents: Option<i64>,
    pub deadline_at: Option<i64>,
    pub yellow_pct: Option<u8>,
    pub red_pct: Option<u8>,
    pub color: Option<bool>,
    pub notify: Option<bool>,
    pub settled: Option<RedLineSettlement>,
    /// 到硬期限或花费到上限，程序经正常控制路径暂停了这一件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<RedLinePause>,
    /// 暂停后用户又让接着做；在改线之前同一条线不再第二次暂停。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_at: Option<i64>,
    /// 已经发过「只要知道」通知的越线点（time:yellow / cost:red …）；来回抖动不再发。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notified: Vec<String>,
}

/// 到线暂停的事实（原因 + 时刻 + 请求身份 + 同一操作的收束结果）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedLinePause {
    /// deadline（硬期限到点）/ cost（花费到上限）。
    pub cause: String,
    pub at: i64,
    /// 稳定操作 ID：新写必须非空；旧的 cause/at 行没有这个字段，按 None 读，不补签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// 同一操作收束结果；旧行/尚未收束时没有这个字段，按 None 读，不补签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<RedLinePauseResult>,
}

/// 到线暂停的同一操作收束结果：控制层只存分类、原因和最小工作身份，不复制资源输出。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedLinePauseResult {
    /// 本次控制操作的收束分类；Paused 只有全部受管执行都确认没有活动效果才成立。
    pub outcome: RedLinePauseOutcome,
    /// 分类的实际依据（含实际缺口），给人读；不写与观察无关的固定提示。
    pub reason: String,
    /// 已绑定原工作身份的 owner 结果；最小引用，不含 stdout、命令或执行日志。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<RedLinePauseResource>,
    /// 本次实际观察到的在办宿主；取不到的事实用 null/Unknown，不写假的 false。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<RedLinePauseHost>,
    /// 本次实际观察到的程序门检查；没有程序门时为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gates: Vec<RedLinePauseGate>,
    /// 本次实际观察到的里程碑检查；没有里程碑检查时为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub milestones: Vec<RedLinePauseMilestone>,
}

/// 一个在办宿主的本地收尾观察；只记录原工作身份和本地 owner 事实。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedLinePauseHost {
    pub task_id: TaskId,
    pub attempt_id: AttemptId,
    /// 实际会话 id；不复制会话日志。
    pub conversation: String,
    /// 原宿主是否已确认空闲；未知为 null。
    #[serde(default)]
    pub idle: Option<bool>,
    /// 原会话写者是否已确认关闭；未知为 null。
    #[serde(default)]
    pub writer_closed: Option<bool>,
    /// 收尾时手动压缩状态；取不到时写 Unknown（旧结果没有该字段时为 None）。
    #[serde(default)]
    pub compaction: Option<RedLinePauseHostCompaction>,
}

/// 在办宿主收尾时能看到的手动压缩状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RedLinePauseHostCompaction {
    Idle,
    Active,
    Unknown,
}

/// 一个程序门检查的最小收束观察；只记录原工作身份和正式报告身份。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedLinePauseGate {
    pub task_id: TaskId,
    pub attempt_id: AttemptId,
    /// 原检查命令登记时的 job id；准备中/没找到时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    /// 原命令的观察分类；`Preparing` 不等于已停。
    pub command: RedLinePauseGateCommand,
    /// 原 runner 正式交回的 report id；没有可核报告时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_id: Option<ReportId>,
    /// 原 runner 有正式判定时才有；候选变了只报告无判定。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<GateConclusion>,
    /// 原 runner 交回结果的确认分类。
    pub runner: RedLinePauseGateRunner,
}

/// 原程序门检查命令在本次红线暂停里的观察分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RedLinePauseGateCommand {
    /// 没有找到同一 Attempt 的原检查登记。
    NotRunning,
    /// 找到原检查，但命令作业尚未登记；不能确认已停。
    Preparing,
    /// 命令作业已登记，但收束未确认。
    Unconfirmed,
    /// 命令作业已由原 job owner 确认终止。
    Stopped,
}

/// 原 runner 正式检查结果的确认分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RedLinePauseGateRunner {
    /// 同一 Attempt 的正式 report 已交回并读回。
    Confirmed,
    /// 观察到了原 runner，但正式结果未确认。
    Unconfirmed,
    /// 没有取得原 runner 的完成记忆。
    NotObserved,
}

/// 一条里程碑检查的最小收束观察；没有 reportId/判定，只保留原 Attempt 的实际终态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedLinePauseMilestone {
    pub task_id: TaskId,
    pub attempt_id: AttemptId,
    /// 原检查命令登记时的 job id；准备中/没找到时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    /// 原检查命令的观察分类；`Preparing` 不等于已停。
    pub command: RedLinePauseGateCommand,
    /// 原 Attempt 实际持久化的终态；没有可核写入时为空，不造 stopped。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_end: Option<AttemptEnd>,
}

/// 到线暂停的收束分类（03 篇 5.3 的子集；本阶段只写已发生的分类）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RedLinePauseOutcome {
    /// 所有受管执行都确认没有活动效果，必要状态已保存。
    Paused,
    /// 自动准入已关闭，但有外部动作没有确认终态。
    PausedWithUnresolvedEffects,
    /// 终止或观察失败，可能仍在活动。
    FailedToSettle,
}

/// 一个受管作业的最小工作身份与 owner 收束结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedLinePauseResource {
    pub task_id: TaskId,
    pub attempt_id: AttemptId,
    /// 实际会话 id；不复制会话日志。
    pub conversation: String,
    /// 作业所属轮次。
    pub turn: u64,
    /// 原 job owner 的作业键。
    pub job_id: String,
    /// 原 job owner 的正式收束结果。
    pub owner_result: RedLinePauseOwnerResult,
}

/// 原 job owner 对本次停止的正式结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RedLinePauseOwnerResult {
    /// 原 job owner 从成功的 wait 确认进程已结束。
    Terminated,
    /// 未确认：记录读不出、仍在活动或观察失败。
    Unconfirmed,
}

impl RedLineSettings {
    /// 两条线里至少填了一条才算这个总任务有线。
    pub fn has_line(&self) -> bool {
        self.cost_limit_cents.is_some() || self.deadline_at.is_some()
    }
}

/// 对象说明（D182）：Kind 按实际情况写的一句人话，加写的时间。
///
/// 说明是对象自己的属性，不是独立集合；旧行没有按 None 读。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectNote {
    pub text: String,
    #[serde(rename = "writtenAt")]
    pub written_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedLineSettlement {
    pub estimated_cost_cents: Option<i64>,
    pub actual_cost_cents: Option<i64>,
    pub estimated_seconds: Option<i64>,
    pub actual_seconds: Option<i64>,
}

/// 一个 Task 的完整聚合，整行存在 task 表。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub title: String,
    pub requirement: String,
    pub dod: String,
    pub cwd: PathBuf,
    /// 发起任务的 Kind 会话。
    pub conversation: ConversationId,
    pub model: ModelChoice,
    /// 连接/模型/档各自的来源（写了的/角色/派时 Kind）。
    /// None = 旧任务行，接手时仍按旧口径（角色模型优先，否则任务冻结值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_sources: Option<ModelSources>,
    /// 允许这个任务用的工具名单。
    pub tools: Vec<String>,
    /// 授权这项任务用的能力（按名字，如 web）；None = 旧任务/未指定，照旧全开。
    /// 能用的能力 = 这里 ∩ 就绪（D191）；工具和技能目录每一步按它重算。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorized: Option<Vec<String>>,
    /// 派给哪个角色；旧任务行按 None 读（默认角色执行）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<TaskRole>,
    /// 当前写入范围（已按 cwd 解析的绝对路径）；None = 只读调查任务（D85）。
    #[serde(default)]
    pub write_scope: Option<PathBuf>,
    /// 创建时冻结的 bash 开关；旧任务行按 false 读（D85）。
    #[serde(default)]
    pub bash: bool,
    /// 是否在新 git 工作树里做；旧任务行按 false 读（D86）。
    #[serde(default)]
    pub worktree: bool,
    /// 第一次 Attempt 起跑前开出来的工作树；之后每个 Attempt 都用它。旧任务行按 None 读。
    #[serde(default)]
    pub worktree_state: Option<Worktree>,
    /// 写集；只读任务固定为空。旧任务行没有这个字段时按空读。
    #[serde(default)]
    pub writes: Vec<String>,
    /// T024 不允许 CodeMode；字段随聚合保存，给后面的票用。
    pub code_mode: bool,
    pub runs: Vec<Run>,
    pub reports: Vec<Report>,
    /// 用户在任务对话里说过的话；旧任务行没有这个字段时按空读。
    #[serde(default)]
    pub inputs: Vec<Input>,
    /// 要求版本；建任务时记第一条，task_update 追加。旧任务行按空读。
    #[serde(default)]
    pub versions: Vec<RequirementVersion>,
    /// 用户接受历史（T054）；旧任务行的单条 `acceptance` 读成第一项。
    #[serde(
        default,
        alias = "acceptance",
        deserialize_with = "acceptances_from_json",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub acceptances: Vec<Acceptance>,
    /// T077：取消事实；阶段派生最先看它，不进事件日志。旧任务行按 None 读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<TaskCancellation>,
    /// T052：任务图里这个子任务的总任务；单派任务和总任务为 None。旧任务行按 None 读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<TaskId>,
    /// 所属项目；空 = 个人。旧任务行按 None 读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// 这次任务的目录从哪来（user/project/conversation）；旧任务行按 None 读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd_source: Option<String>,
    /// T052：这个子任务等哪些兄弟子任务（开跑时把交接解析进每项）。旧任务行按空读。
    #[serde(default)]
    pub needs: Vec<Need>,
    /// T052：总任务上的安排（图版本 + 用户确认）；子任务和单派任务为 None。旧任务行按 None 读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrangement: Option<Arrangement>,
    /// T053：里程碑门（空标记）；只有门任务有。旧任务行按 None 读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<MilestoneGate>,
    /// T053：用户判定记录（只有门任务会追加）。旧任务行按空读。
    #[serde(default)]
    pub verdicts: Vec<GateVerdict>,
    /// 执行者在起跑前查到的缺项；空表示任务包齐。
    pub missing: Vec<MissingItem>,
    pub created_at: i64,
    /// 任务来源；旧任务行没有这个字段时按 None（普通任务）读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<AppointmentOrigin>,
    /// 约定到点那一轮结束的事实（只对 origin.role=trigger 有意义）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_end: Option<RoundEnd>,
    #[serde(default)]
    pub red_line: RedLineSettings,
    /// 这个任务的说明（Kind 写）；旧任务行按 None 读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<ObjectNote>,
    /// 总任务记实例来源（流程 id@版本），子任务记来自哪一步；旧任务行按 None 读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<FlowSource>,
    /// 这一步走哪种结果和理由（Kind 写在这个任务上）；旧任务行按 None 读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_result: Option<FlowStepResult>,
}

/// 一次任务开出来的 git 工作树：第一次 Attempt 前落下，之后沿用，不自动合并/清理（D86）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    /// 工作树根（绝对、canonical）：<数据目录>/worktrees/<taskId>。
    pub root: PathBuf,
    /// 原仓库根（绝对、canonical）；写入范围按仓库内的相对位置换算。
    pub repo: PathBuf,
    /// ThinAgent 的 cwd（绝对、canonical）：工作树里和原 cwd 对应的子目录。
    pub cwd: PathBuf,
}

/// 建任务时冻结的执行策略：写入范围、bash 开关、工作树（D85、D86）。
///
/// 写入范围和工作树来自 `task_accept` 的参数；bash 由服务在创建时从设置读出
/// 冻结，不是 `task_accept` 的字段。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskPolicy {
    /// 写入范围原文：相对路径按任务 cwd 解析；None 或空白 = 只读调查任务。
    pub write_scope: Option<String>,
    /// 用户明说要工作树才开（D86）。
    pub worktree: bool,
    /// 创建时冻结的 bash 开关；默认关（D85）。
    pub bash: bool,
}

/// 解析并冻结后的建任务策略：写入范围已按 cwd 解析成绝对路径。
pub(crate) struct FrozenPolicy {
    pub(crate) write_scope: Option<PathBuf>,
    pub(crate) bash: bool,
    pub(crate) worktree: bool,
}

impl TaskPolicy {
    /// 按 cwd 解析写入范围。空白当没有范围；根目录、用户主目录本身拒绝。
    pub(crate) fn freeze(&self, cwd: &Path) -> Result<FrozenPolicy, TaskError> {
        Ok(FrozenPolicy {
            write_scope: resolve_write_scope(cwd, self.write_scope.as_deref())?,
            bash: self.bash,
            worktree: self.worktree,
        })
    }
}

/// 写入范围解析：相对路径按 cwd；存在的前缀 canonicalize，缺失的后缀原样接上
/// （范围可以指向还不存在的文件或目录）。空白等于没有范围。
///
/// 根目录和用户主目录本身拒绝：那是整台机器或整个家目录，不是一项任务该拿到的授权。
pub(crate) fn resolve_write_scope(
    cwd: &Path,
    raw: Option<&str>,
) -> Result<Option<PathBuf>, TaskError> {
    let Some(raw) = raw.filter(|raw| !raw.trim().is_empty()) else {
        return Ok(None);
    };
    let path = Path::new(raw);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let resolved = canonicalize_existing_prefix(&absolute)?;
    if resolved.parent().is_none() {
        return Err(TaskError::WriteScopeIsRoot);
    }
    // 旧 e2e 把 HOME 指到工作目录本身；只在 debug 构建的显式测试环境里跳过 home 校验。
    if !e2e_legacy_mode() && home_directory().as_deref() == Some(resolved.as_path()) {
        return Err(TaskError::WriteScopeIsHome);
    }
    Ok(Some(resolved))
}

#[cfg(debug_assertions)]
fn e2e_legacy_mode() -> bool {
    std::env::var_os("AIOS_E2E_LEGACY").is_some()
}

#[cfg(not(debug_assertions))]
fn e2e_legacy_mode() -> bool {
    false
}

#[cfg(all(test, not(debug_assertions)))]
mod release_legacy_env_tests {
    #[test]
    fn legacy_env_variable_is_ignored_in_release_builds() {
        let exe = std::env::current_exe().expect("测试二进制");
        let output = std::process::Command::new(exe)
            .arg("--exact")
            .arg("task::release_legacy_env_tests::legacy_env_probe")
            .arg("--test-threads=1")
            .env("AIOS_RELEASE_LEGACY_PROBE", "1")
            .env("AIOS_E2E_LEGACY", "1")
            .output()
            .expect("跑 release 子进程");
        assert!(
            output.status.success(),
            "release 子进程失败：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "release 子进程没跑到探针：{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }

    #[test]
    fn legacy_env_probe() {
        if std::env::var_os("AIOS_RELEASE_LEGACY_PROBE").is_none() {
            return;
        }
        assert!(!super::e2e_legacy_mode());
    }
}

/// 用户主目录；取不到 HOME 时不做这一项校验。
fn home_directory() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    Some(fs::canonicalize(&home).unwrap_or(home))
}

/// 存在的前缀 canonicalize，缺失的后缀接回去；和 tools 的 resolve 同语义。
fn canonicalize_existing_prefix(path: &Path) -> Result<PathBuf, TaskError> {
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        match fs::canonicalize(&current) {
            Ok(mut real) => {
                for part in missing.iter().rev() {
                    real.push(part);
                }
                return Ok(real);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = current.file_name().map(std::ffi::OsStr::to_os_string) else {
                    return Err(TaskError::WriteScopeUnresolvable(
                        path.display().to_string(),
                    ));
                };
                missing.push(name);
                let Some(parent) = current.parent().map(Path::to_path_buf) else {
                    return Err(TaskError::WriteScopeUnresolvable(
                        path.display().to_string(),
                    ));
                };
                current = parent;
            }
            Err(error) => {
                return Err(TaskError::WriteScopeUnresolvable(format!(
                    "{}: {error}",
                    current.display()
                )));
            }
        }
    }
}

/// 一条要求版本：写入范围、时间、来源（D16）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequirementVersion {
    pub write_scope: Option<PathBuf>,
    pub at: i64,
    pub source: VersionSource,
    /// 这一版对应的用户原话；每版只存那一次，旧行按 None 读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    /// 原话出处：用户消息（会话+seq）或到点约定；页面不显示，诊断可查。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote_source: Option<QuoteSource>,
    /// Kind 的补充；不算用户要求。旧行/没有补充为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind_note: Option<String>,
    /// T054.2：这一版要求（及 DoD）的全文；旧任务行按 None 读，第一次改要求时回填。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dod: Option<String>,
    /// T056.2：用户原话里的硬要求（跟着要求版本；旧行按空）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<String>,
}

/// 用户原话的出处。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuoteSource {
    /// 发起 Kind 会话里的用户消息。
    UserMessage { conversation: String, seq: u64 },
    /// 到点约定创建时存的原话。
    Appointment { appointment_id: String },
}

/// 一条要求版本是怎么来的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionSource {
    /// 任务受理（task_accept）时定下的第一条要求。
    TaskAccept,
    /// 用户在 Kind 对话里同意扩大写入范围（task_update）。
    UserAgreed,
}

/// 用户对某份结果的接受：绑所看的要求版本和报告（03 篇 5.4）。
///
/// 接受不是 Task 阶段，记下来不改阶段；同一报告同版本重复接受幂等。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acceptance {
    /// 接受时看的要求版本号（1 起）；旧任务行没有版本记录，记 0。
    pub version: u32,
    pub report_id: ReportId,
    pub at: i64,
}

/// T055.2：组接受里一项的结果；refused 是直接给页面看的原话（和 T054 结果卡接受一致）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptOutcome {
    pub task_id: TaskId,
    pub title: String,
    pub refused: Option<String>,
}

/// T055.2：一次组接受的结果；通过的一起记，时间取同一批的 now。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptBatch {
    pub accepted_at: i64,
    pub outcomes: Vec<AcceptOutcome>,
}

/// T054：accepances 从旧行读：旧字段是一条对象，新字段是数组（别名让两种键都能读）。
fn acceptances_from_json<'de, D>(deserializer: D) -> Result<Vec<Acceptance>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(Acceptance),
        Many(Vec<Acceptance>),
    }
    Ok(match Option::<OneOrMany>::deserialize(deserializer)? {
        None => Vec::new(),
        Some(OneOrMany::One(acceptance)) => vec![acceptance],
        Some(OneOrMany::Many(acceptances)) => acceptances,
    })
}

/// 一次执行推进；首个 Attempt 会开出第一个 Run。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: RunId,
    pub started_at: i64,
    pub attempts: Vec<Attempt>,
}

/// 一次执行或恢复尝试；会话 id 在会话真的开出来之后才写回。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    pub id: AttemptId,
    pub conversation: Option<ConversationId>,
    /// 这次 Attempt 是怎么开始的；旧任务行没有这个字段时按派发读。
    #[serde(default)]
    pub trigger: AttemptTrigger,
    /// T053：开跑时实际拿到的上游报告，顺序和 Task.needs 一一对应；旧任务行按空读。
    #[serde(default)]
    pub handoffs: Vec<Handoff>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub end: Option<AttemptEnd>,
    /// 用量等待中的停止标记：只追加，不改 end/时间/会话。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stops: Vec<AttemptStop>,
    /// 开跑时记下的规则版本与规则 id@rev；旧行 None（未记录）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<AttemptMeta>,
    /// 开跑时解析到的角色用版；旧行 None（未记录，按任务来源继续解析）。
    /// 同一个 Attempt 只认这一份：请求前缀和角色块都按它。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<AttemptRole>,
}

/// 一次 Attempt 实际用的角色：只记 id、版本和是不是试岗草稿。
///
/// 正式员工的版本在开跑时解析（D26、04 篇 8.2），不写回任务；试岗草稿没有正式版本，
/// 档案快照仍在任务行上。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptRole {
    pub role_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    /// 这次用的是试岗草稿（version 为空）。
    #[serde(default)]
    pub draft: bool,
}

/// 一次运行开始时的规则事实：只记版本和 id@rev，不复制全文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptMeta {
    pub rules_version: u64,
    #[serde(default)]
    pub rules: Vec<String>,
}

/// 一次 Attempt 是怎么开始的。
///
/// T053 起不再 Copy：门重检和 Kind 接续带候选/原因事实。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptTrigger {
    /// 任务派发（launch）。
    #[default]
    Launch,
    /// 用户在任务对话里说话，接着做。
    UserMessage,
    /// 重启打断后，用户确认接续。
    Resume,
    /// 用户在 Kind 对话里同意改要求（task_update）：原会话开新 Attempt。
    RequirementChanged,
    /// 服务层面放门：被把关任务有新 ready 候选，门自动重检。
    GateRecheck { candidate: GateCandidate },
    /// 里程碑第一次开跑，程序单独开的写检查 Attempt（候选还不载入）。
    GateCheckWrite,
    /// Kind 用 task_continue 让任务在原要求里接着做。
    KindContinue {
        cause: ContinueCause,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// 模型用量到上限后的到点自动接续。
    UsageResume,
}

/// 一条用户输入；来源目前只有用户本人。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Input {
    pub id: InputId,
    pub at: i64,
    pub source: InputSource,
    pub text: String,
    /// 和这句话一起发来的粘贴段（照原文）；旧任务行没有这个字段时按空读。
    #[serde(default)]
    pub pastes: Vec<String>,
    /// 和这句话一起发来的附件；旧任务行没有这个字段时按空读。
    ///
    /// 只记附件仓库里的 id、名字和字节数；投递时再按 id 解析只读副本路径。
    #[serde(default)]
    pub attachments: Vec<InputAttachment>,
    /// @ 选中的任务/报告/项目引用片；旧任务行没有这个字段时按空读。
    #[serde(default)]
    pub object_refs: Vec<InputObjectRef>,
    /// 选中的文字引用；旧任务行没有这个字段时按空读。
    #[serde(default)]
    pub quotes: Vec<InputQuote>,
}

/// 任务输入里引用的一个 AIOS 对象（身份和版本；投递时换一行文字给模型）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputObjectRef {
    pub kind: String,
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    #[serde(default, rename = "taskId", skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

/// 任务输入里的一段选中引用（文字 + 来源身份/版本）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputQuote {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<InputObjectRef>,
}

/// 用户在任务对话里说的一句话：文字、粘贴段、附件至少有一项。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewInput {
    pub text: String,
    pub pastes: Vec<String>,
    pub attachments: Vec<InputAttachment>,
    pub object_refs: Vec<InputObjectRef>,
    pub quotes: Vec<InputQuote>,
}

/// 一条输入里引用的附件（规则和 Kind 对话一样）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputAttachment {
    pub id: String,
    pub name: String,
    pub bytes: u64,
}

/// 输入是谁说的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputSource {
    User,
}

/// 说一句的结果：记下的输入，和没在跑时叫醒的新 Attempt。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SayOutcome {
    pub input_id: InputId,
    /// 上一 Attempt 已结束时新开的 Attempt；还在跑或从没开跑时为 None。
    pub new_attempt: Option<AttemptId>,
}

/// Attempt 的结束原因。时间由调用方传入，库内不读时钟。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptEnd {
    /// ThinAgent 报过终态，Attempt 随报告结束。
    /// 兼容 T024 落库的 `ended`：只读旧值，新值写 `reported`。
    #[serde(alias = "ended")]
    Reported,
    /// 立即停；停了之后这次 Attempt 不再接受报告。
    Stopped,
    /// 重启打断，留给恢复链收尾。
    Interrupted,
    /// 崩溃留下的、没开成会话的 Attempt 被收尾。
    NotOpened,
    /// 这次 Attempt 让给等模型恢复时间；到点由 UsageResume 效果开新 Attempt。
    Deferred,
}

/// 用量等待中用户停止的控制标记；只追加，不参与 AttemptEnd。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AttemptStop {
    pub at: i64,
    pub reason: String,
}

/// ThinAgent 报的终态；`Waiting` 是执行者在 turn 结束时合成的，不是模型报的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReportState {
    Ready,
    Blocked,
    Failed,
    Waiting,
}

impl ReportState {
    /// 终态是 ThinAgent 报的三种；`Waiting` 是执行者 turn 结束合成的，不是终态。
    pub(crate) fn is_terminal(self) -> bool {
        matches!(self, Self::Ready | Self::Blocked | Self::Failed)
    }
}

/// 报告是谁写的：缺项报告由执行者按任务包检查的事实写，终态来自 ThinAgent 的
/// task_report，waiting 和开会话、派发失败由执行者合成。relay 用它区分「没开跑」
/// 和「卡住了」，不让卡片去读摘要文字。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportOrigin {
    Package,
    Agent,
    Executor,
    /// T057：程序门执行者写的报告。
    Program,
}

/// 一份任务报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub id: ReportId,
    pub attempt_id: AttemptId,
    pub state: ReportState,
    pub origin: ReportOrigin,
    pub summary: String,
    pub question: Option<String>,
    pub at: i64,
    /// 这份报告答复的要求版本（1 起）；旧任务行没有这个字段时按 0 读。
    /// 接受只接受当前版本的报告。
    #[serde(default)]
    pub version: u32,
    /// T057：程序门检查的逐条结果；只有程序门报告非空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<GateCheck>,
    /// 这份报告那个 Attempt 改了几个文件；旧报告/没算为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_count: Option<u32>,
    /// 任务想改但写不了的世界外路径；交付时逐条给用户看。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outside: Vec<OutsideChange>,
    /// 任务结束时没收掉的后台进程；空 = 没有记录到。只进交付事实，不出提醒行。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leftover_processes: Vec<LeftoverProcess>,
}

/// 任务结束时没收掉的一个进程：pid + 命令原文（尽力而为，交付里照实说）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftoverProcess {
    pub pid: u32,
    pub command: String,
}

/// 一份报告最多记几条没收掉的进程。
pub const MAX_LEFTOVER_PROCESSES: usize = 20;
/// 每条没收掉的进程命令最多几个字符。
pub const MAX_LEFTOVER_COMMAND_CHARS: usize = 300;

/// 校验要写进交付的没收进程清单；上限和空值在这里定，写入口只有 store。
pub(crate) fn validate_leftover_processes(processes: &[LeftoverProcess]) -> Result<(), TaskError> {
    if processes.len() > MAX_LEFTOVER_PROCESSES {
        return Err(TaskError::LeftoverTooMany(processes.len()));
    }
    for (index, process) in processes.iter().enumerate() {
        if process.pid == 0 {
            return Err(TaskError::LeftoverEmptyPid(index + 1));
        }
        if process.command.trim().is_empty() {
            return Err(TaskError::LeftoverEmptyCommand(index + 1));
        }
        let chars = process.command.chars().count();
        if chars > MAX_LEFTOVER_COMMAND_CHARS {
            return Err(TaskError::LeftoverCommandTooLong(index + 1, chars));
        }
    }
    Ok(())
}

/// 任务想改、但在任务的世界外面写不了的一条：路径 + 一句建议。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutsideChange {
    pub path: String,
    pub suggestion: String,
}

/// outside 最多几条。
pub const MAX_OUTSIDE_ITEMS: usize = 20;
/// outside 每条路径最多几个字符。
pub const MAX_OUTSIDE_PATH_CHARS: usize = 1024;
/// outside 每条建议最多几个字符。
pub const MAX_OUTSIDE_SUGGESTION_CHARS: usize = 500;

/// 任务包缺的一项；执行者写什么，store 就存什么，不改写成卡片状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MissingItem(String);

impl MissingItem {
    pub fn new(text: impl Into<String>) -> Result<Self, TaskError> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(TaskError::EmptyMissing);
        }
        Ok(Self(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// 任务能力：一项能力对应一组工具和技能，授权和就绪两样都在运行中会变（D191）。
pub const CAPABILITIES: [&str; 1] = ["web"];

/// 建任务需要的字段；写集和 CodeMode 在 T024 固定为空/否。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTask {
    pub title: String,
    pub requirement: String,
    pub dod: String,
    pub cwd: PathBuf,
    pub conversation: ConversationId,
    pub model: ModelChoice,
    pub tools: Vec<String>,
    /// 授权这项任务用的能力（按名字，如 web）；None = 旧路径，照旧全开。
    pub authorized: Option<Vec<String>>,
    /// 第一版要求的用户原话；由 task_accept/task_graph_propose 必填并校验。
    pub quote: Option<String>,
    /// 原话出处；旧任务/到点任务可能没有。
    pub quote_source: Option<QuoteSource>,
    /// Kind 的补充；不算用户要求。
    pub kind_note: Option<String>,
    /// 所属项目；建任务时和 cwd_source 同一次写入。
    pub project_id: Option<String>,
    /// 目录来源：user / project / conversation。
    pub cwd_source: Option<String>,
    /// 从流程的哪一步来（总任务只记流程 id@版本）；普通任务为 None。
    pub flow: Option<FlowSource>,
}

impl NewTask {
    pub fn validate(&self) -> Result<(), TaskError> {
        if let Some(capabilities) = &self.authorized {
            for capability in capabilities {
                if !CAPABILITIES.contains(&capability.as_str()) {
                    return Err(TaskError::UnknownCapability(capability.clone()));
                }
            }
        }
        let title_length = self.title.chars().count();
        if !(1..=200).contains(&title_length) {
            return Err(TaskError::InvalidTitle(title_length));
        }
        if self.requirement.trim().is_empty() {
            return Err(TaskError::EmptyRequirement);
        }
        if self.dod.trim().is_empty() {
            return Err(TaskError::EmptyDod);
        }
        if self.cwd.as_os_str().is_empty() {
            return Err(TaskError::EmptyCwd);
        }
        if self.conversation.as_str().trim().is_empty() {
            return Err(TaskError::EmptyConversation);
        }
        if self.model.connection.trim().is_empty() {
            return Err(TaskError::IncompleteModel("connection"));
        }
        if self.model.model.trim().is_empty() {
            return Err(TaskError::IncompleteModel("model"));
        }
        Ok(())
    }
}

/// 写一份报告需要的字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewReport {
    pub state: ReportState,
    pub origin: ReportOrigin,
    pub summary: String,
    pub question: Option<String>,
    pub outside: Vec<OutsideChange>,
}

impl NewReport {
    pub fn validate(&self) -> Result<(), TaskError> {
        if self.summary.trim().is_empty() {
            return Err(TaskError::EmptySummary);
        }
        if let Some(question) = &self.question {
            if question.trim().is_empty() {
                return Err(TaskError::EmptyQuestion);
            }
            let length = question.chars().count();
            if length > 1000 {
                return Err(TaskError::QuestionTooLong(length));
            }
        }
        if self.outside.len() > MAX_OUTSIDE_ITEMS {
            return Err(TaskError::OutsideTooMany(self.outside.len()));
        }
        for (index, item) in self.outside.iter().enumerate() {
            let number = index + 1;
            if item.path.trim().is_empty() {
                return Err(TaskError::OutsideEmptyPath(number));
            }
            let path_length = item.path.chars().count();
            if path_length > MAX_OUTSIDE_PATH_CHARS {
                return Err(TaskError::OutsidePathTooLong(number, path_length));
            }
            if item.suggestion.trim().is_empty() {
                return Err(TaskError::OutsideEmptySuggestion(number));
            }
            let suggestion_length = item.suggestion.chars().count();
            if suggestion_length > MAX_OUTSIDE_SUGGESTION_CHARS {
                return Err(TaskError::OutsideSuggestionTooLong(
                    number,
                    suggestion_length,
                ));
            }
        }
        Ok(())
    }
}

/// T077：已取消任务的统一拒绝原话（任务页/输入框/所有守卫共用）。
pub const CANCELLED_MESSAGE: &str = "这个任务已经取消了；要再做，让 Kind 新派一个。";

impl Task {
    pub fn cancelled_message(&self) -> Option<&'static str> {
        self.cancelled.as_ref().map(|_| CANCELLED_MESSAGE)
    }

    /// 当前要求版本号（1 起）；旧任务行没有版本记录时为 0。
    pub fn requirement_version(&self) -> u32 {
        u32::try_from(self.versions.len()).unwrap_or(u32::MAX)
    }

    pub fn has_attempt(&self) -> bool {
        self.runs.iter().any(|run| !run.attempts.is_empty())
    }

    /// T054：某份报告是不是被用户接受过（同一报告同版本重复接受幂等）。
    /// T054.2：按版本号读这一版的要求全文（旧行没文本时 None）。
    pub fn requirement_of_version(&self, version: u32) -> Option<&str> {
        self.versions
            .get(version.saturating_sub(1) as usize)
            .and_then(|version| version.requirement.as_deref())
    }

    /// T054.2：按版本号读这一版的 DoD 全文（旧行没文本时 None）。
    pub fn dod_of_version(&self, version: u32) -> Option<&str> {
        self.versions
            .get(version.saturating_sub(1) as usize)
            .and_then(|version| version.dod.as_deref())
    }

    pub fn acceptance_for(&self, report_id: &ReportId) -> Option<&Acceptance> {
        self.acceptances
            .iter()
            .rev()
            .find(|acceptance| &acceptance.report_id == report_id)
    }

    /// T054：当前要求版本的最新 ready 报告被接受了吗（还没算门的通过条件）。
    pub fn current_report_accepted(&self) -> bool {
        self.latest_report().is_some_and(|report| {
            report.state == ReportState::Ready
                && report.version == self.requirement_version()
                && self.acceptance_for(&report.id).is_some()
        })
    }

    /// ThinAgent 实际使用的工作目录：开了工作树的用工作树里对应的子目录。
    pub fn effective_cwd(&self) -> &Path {
        match &self.worktree_state {
            Some(worktree) => &worktree.cwd,
            None => &self.cwd,
        }
    }

    /// 这次执行真正生效的写入范围：开着工作树时按仓库内的相对位置换算。
    ///
    /// 范围不在原仓库里时保持原样：它不是从原 cwd 换出来的，工作树里也没有对应位置。
    pub fn effective_write_scope(&self) -> Option<PathBuf> {
        let scope = self.write_scope.as_deref()?;
        let Some(worktree) = &self.worktree_state else {
            return Some(scope.to_path_buf());
        };
        match scope.strip_prefix(&worktree.repo) {
            Ok(relative) => Some(worktree.root.join(relative)),
            Err(_) => Some(scope.to_path_buf()),
        }
    }

    /// T056.2：当前要求版本上的约束（用户原话）；旧任务行为空。
    pub fn current_constraints(&self) -> &[String] {
        self.versions
            .last()
            .map(|version| version.constraints.as_slice())
            .unwrap_or(&[])
    }

    /// T052：总任务（有安排记录、不跑执行）。
    pub fn is_graph_root(&self) -> bool {
        self.arrangement.is_some()
    }

    /// T053：里程碑门任务（只读核查，结果由用户判）。
    pub fn is_gate(&self) -> bool {
        self.gate.is_some()
    }

    /// T053：门对某份门报告已有的判定（重复点同一张卡返回已有判定）。
    pub fn verdict_for_gate_report(&self, report_id: &ReportId) -> Option<&GateVerdict> {
        self.verdicts
            .iter()
            .rev()
            .find(|verdict| &verdict.gate_report == report_id)
    }

    /// T053：某份候选报告是否被本门判过「通过」。
    pub fn passed(&self, report_id: &ReportId) -> bool {
        self.verdicts
            .iter()
            .rev()
            .any(|verdict| self.verdict_matches(report_id, verdict, GateConclusion::Pass))
    }

    /// T053：某份候选报告最近一次判定是不是「需修正」。
    pub fn needs_fix(&self, report_id: &ReportId) -> Option<&GateVerdict> {
        self.verdicts
            .iter()
            .rev()
            .find(|verdict| self.verdict_matches(report_id, verdict, GateConclusion::NeedsFix))
    }

    /// T057：程序门要求判定绑的是当前命令版本；用户判/老门不看命令版本。
    fn verdict_matches(
        &self,
        report_id: &ReportId,
        verdict: &GateVerdict,
        conclusion: GateConclusion,
    ) -> bool {
        if &verdict.candidate.report_id != report_id || verdict.conclusion != conclusion {
            return false;
        }
        if self.is_program_gate() {
            return verdict.commands_version == self.commands_version();
        }
        true
    }

    /// T057：这条判定还适用于这份候选吗（候选没变、程序门命令版本还是当前版）。
    /// 交付记录派生与 passed/needs_fix 共用这一处，不另抄判断。
    pub fn verdict_applies(&self, report_id: &ReportId, verdict: &GateVerdict) -> bool {
        self.verdict_matches(report_id, verdict, verdict.conclusion)
    }

    /// T057：最近一条判定（UI/测试读）。
    pub fn latest_verdict(&self) -> Option<&GateVerdict> {
        self.verdicts.last()
    }

    /// T057：这道门是不是程序门（有命令）。
    pub fn is_program_gate(&self) -> bool {
        self.gate
            .as_ref()
            .is_some_and(MilestoneGate::is_program_gate)
    }

    /// T057：当前命令版本；用户判门为 0。
    pub fn commands_version(&self) -> u32 {
        self.gate
            .as_ref()
            .map(|gate| gate.commands_version)
            .unwrap_or(0)
    }

    /// T057：门上的命令列表（用户判门为空）。
    pub fn gate_commands(&self) -> &[GateCommand] {
        self.gate
            .as_ref()
            .map(|gate| gate.commands.as_slice())
            .unwrap_or(&[])
    }

    /// 这道门的检查事实（写检查后才有）。
    pub fn gate_checks(&self) -> Option<&GateChecks> {
        self.gate.as_ref().and_then(|gate| gate.checks.as_ref())
    }

    /// 检查是否已经写好并冻住。
    pub fn has_gate_checks(&self) -> bool {
        self.gate_checks().is_some()
    }

    pub fn latest_attempt(&self) -> Option<&Attempt> {
        self.runs
            .iter()
            .rev()
            .flat_map(|run| run.attempts.iter().rev())
            .next()
    }

    /// 最近一次真的开过会话的 Attempt：模型晚一步用不了时，最新的
    /// Attempt 只记了缺项没收尾（会话 id 是从上一条抄来的，不代表开成过）；改好以后
    /// 续接要用更早那条真开成的会话，不是重新派。
    pub fn latest_conversation_attempt(&self) -> Option<&Attempt> {
        self.runs
            .iter()
            .rev()
            .flat_map(|run| run.attempts.iter().rev())
            .find(|attempt| {
                attempt.conversation.is_some() && attempt.end != Some(AttemptEnd::NotOpened)
            })
    }

    /// 任务卡「谁做：小禾 第 N 版」用的版本：最近一次接手实际用的那一版。
    ///
    /// 还没开跑时退回用户固定选的版本（固定选版），普通任务为空（只写名字）。
    pub fn role_version_in_use(&self) -> Option<u32> {
        self.latest_attempt()
            .and_then(|attempt| attempt.role.as_ref())
            .and_then(|role| role.version)
            .or_else(|| {
                self.role
                    .as_ref()
                    .filter(|role| role.pinned)
                    .and_then(|role| role.version)
            })
    }

    /// 任务卡的一句「谁做」；没指派角色为空。
    pub fn role_label(&self) -> Option<String> {
        self.role
            .as_ref()
            .map(|role| role.label_with(self.role_version_in_use()))
    }

    /// 最近一份报告只从最新的 Attempt 取：旧 Attempt 的迟到报告只当历史。
    pub fn latest_report(&self) -> Option<&Report> {
        let attempt = self.latest_attempt()?;
        self.reports
            .iter()
            .rev()
            .find(|report| report.attempt_id == attempt.id)
    }

    pub fn attempt(&self, id: AttemptId) -> Option<&Attempt> {
        self.runs
            .iter()
            .flat_map(|run| run.attempts.iter())
            .find(|attempt| attempt.id == id)
    }

    /// 任务现在的「停了没有」唯一判断：最新 Attempt 以 stopped 结束，或有 stops 标记。
    pub fn is_stopped(&self) -> bool {
        self.latest_attempt().is_some_and(|attempt| {
            attempt.end == Some(AttemptEnd::Stopped) || !attempt.stops.is_empty()
        })
    }

    /// 「真在等用量」的任务侧判断（D119/D155）：最新 Attempt 以 Deferred 结束、没有被用户
    /// 停掉（stops）。到点续跑的 UsageResume 效果还在不在是任务库效果表的事实，调用方用
    /// store.pending_effect 一起判；红线和 usageWait 都只认这一个判断（审查意图差 2）。
    pub fn is_usage_waiting(&self) -> bool {
        self.latest_attempt().is_some_and(|attempt| {
            attempt.end == Some(AttemptEnd::Deferred) && attempt.stops.is_empty()
        })
    }

    /// 最近的 Attempt 以 interrupted 结束、之后没有新的 Attempt：任务「被打断了」。
    pub fn is_interrupted(&self) -> bool {
        self.latest_attempt()
            .is_some_and(|attempt| attempt.end == Some(AttemptEnd::Interrupted))
    }

    /// 任务曾经被打断过：任意一次 Attempt 以 interrupted 结束。
    pub fn was_interrupted(&self) -> bool {
        self.runs
            .iter()
            .flat_map(|run| run.attempts.iter())
            .any(|attempt| attempt.end == Some(AttemptEnd::Interrupted))
    }
}

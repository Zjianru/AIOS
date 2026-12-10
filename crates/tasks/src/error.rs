//! 任务存储的错误。

use thiserror::Error;

use crate::task::{ReportState, Task};

/// tasks crate 的错误；一个失败只有一个 owner。
#[derive(Debug, Error)]
pub enum TaskError {
    #[error("任务数据目录或文件不可用: {0}")]
    Io(#[from] std::io::Error),
    #[error("SQLite 错误: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("任务数据 JSON 错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("任务库 schema 版本 {found} 比本机 {supported} 新，拒绝打开")]
    SchemaTooNew { found: u64, supported: u64 },
    #[error("任务库 schema 版本 {found} 不受支持（本机 {supported}）")]
    SchemaUnsupported { found: u64, supported: u64 },
    #[error("任务库 schema 版本记录损坏: {0}")]
    CorruptSchema(String),
    #[error("SQLite 没进入 WAL/FULL 持久化模式: {0}")]
    StorageConfig(String),
    #[error("任务库连接锁已中毒")]
    Poisoned,
    #[error("任务不存在: {0}")]
    TaskNotFound(String),
    #[error("任务 {task} 的 Attempt {attempt} 不存在")]
    AttemptNotFound { task: String, attempt: u64 },
    #[error("这次 Attempt 已结束（任务 {task} 的第 {attempt} 次）")]
    AttemptEnded { task: String, attempt: u64 },
    #[error("任务 {task} 还有没结束的 Attempt {attempt}，不能开新的")]
    AttemptStillOpen { task: String, attempt: u64 },
    #[error("Attempt {attempt} 已经绑定了会话 {existing}，不能再改成 {requested}")]
    AttemptSessionConflict {
        attempt: u64,
        existing: String,
        requested: String,
    },
    #[error("标题长度必须在 1–200 字之间，实际 {0} 字")]
    InvalidTitle(usize),
    #[error("任务要求不能为空")]
    EmptyRequirement,
    #[error("不认识的能力：{0}")]
    UnknownCapability(String),
    #[error("DoD 不能为空")]
    EmptyDod,
    #[error("工作目录不能为空")]
    EmptyCwd,
    #[error("会话 id 不能为空")]
    EmptyConversation,
    #[error("受理幂等键不能为空")]
    EmptyAcceptKey,
    #[error("启动 id 不能为空")]
    EmptyBootId,
    #[error("模型选择缺 {0}")]
    IncompleteModel(&'static str),
    #[error("任务包缺项描述不能为空")]
    EmptyMissing,
    #[error("任务对话里的输入不能为空")]
    EmptyInput,
    #[error("报告摘要不能为空")]
    EmptySummary,
    #[error("报告问题不能为空（没有问题时留空）")]
    EmptyQuestion,
    #[error("报告问题超过 1000 字，实际 {0} 字")]
    QuestionTooLong(usize),
    #[error("outside 最多 20 条，实际 {0} 条")]
    OutsideTooMany(usize),
    #[error("outside 第 {0} 条：路径不能为空")]
    OutsideEmptyPath(usize),
    #[error("outside 第 {0} 条：路径超过 1024 字，实际 {1} 字")]
    OutsidePathTooLong(usize, usize),
    #[error("outside 第 {0} 条：建议不能为空")]
    OutsideEmptySuggestion(usize),
    #[error("outside 第 {0} 条：建议超过 500 字，实际 {1} 字")]
    OutsideSuggestionTooLong(usize, usize),
    #[error("没收掉的进程最多 20 条，实际 {0} 条")]
    LeftoverTooMany(usize),
    #[error("没收掉的进程第 {0} 条：pid 不能是 0")]
    LeftoverEmptyPid(usize),
    #[error("没收掉的进程第 {0} 条：命令不能为空")]
    LeftoverEmptyCommand(usize),
    #[error("没收掉的进程第 {0} 条：命令超过 300 字，实际 {1} 字")]
    LeftoverCommandTooLong(usize, usize),
    #[error("报告不存在: {0}")]
    ReportNotFound(String),
    #[error("Attempt {attempt} 已经报过 {existing:?}，不能再报 {requested:?}")]
    ReportConflict {
        attempt: u64,
        existing: ReportState,
        requested: ReportState,
    },
    #[error("effect 行内容与键不一致: {kind}/{key}")]
    CorruptEffect { kind: &'static str, key: String },
    #[error("写入范围不能是文件系统根目录")]
    WriteScopeIsRoot,
    #[error("写入范围不能是用户主目录本身")]
    WriteScopeIsHome,
    #[error("写入范围解析不了：{0}")]
    WriteScopeUnresolvable(String),
    #[error("task_update 的写入范围不能为空")]
    EmptyWriteScope,
    #[error("写入范围不在工作树对应的仓库里：{0}")]
    WriteScopeOutsideWorktree(String),
    /// T077：已取消任务的所有写入口统一拒绝这句话。
    #[error("这个任务已经取消了；要再做，让 Kind 新派一个。")]
    Cancelled,
    /// 红线根暂停后，这棵树（含后代）的新 Attempt 准入关闭；根 ID 供上层分流。
    #[error("红线根 {root} 已暂停，新的 Attempt 准入关闭")]
    RedLineAdmissionClosed { root: String },
    /// 真实父链成环是数据错误；准入守卫不兜底成「没有暂停」。
    #[error("任务 {task} 的真实父链成环（数据错误）")]
    ParentChainCycle { task: String },
    #[error("这个任务已经关闭了，不能再取消")]
    AlreadyClosed,
    /// 用户确认后要取消的范围变了：整笔拒绝，不写取消，请重新确认。
    #[error("要取消的范围已经变了；请重新确认。")]
    CancelScopeChanged,
    #[error("任务还没有可以接受的结果报告")]
    NoReportToAccept,
    #[error("要求改过了：这份是第 {report} 版要求的结果，没有记接受")]
    ReportNotCurrentVersion { report: u32, current: u32 },
    /// T054：找不这份报告，或它不是 ready。
    #[error("这份结果不能接受：它不是 ready 报告")]
    ReportNotReady,
    /// T054：同一任务后面又交了新结果。
    #[error("已经变了：这不是它最新交的结果，没有记接受")]
    ReportNotLatest,
    /// T054：门任务自己不能接受。
    #[error("这是门任务：核查结果由你在门卡上判，不接受")]
    GateTaskCannotAccept,
    /// T054：有门任务的门还没对这份报告判通过。
    #[error("核查还没判通过，没有记接受")]
    GateNotPassed,
    /// T056.2：账本叙述条的文字不能为空。
    #[error("账本条目文字不能为空")]
    EmptyLedgerText,
    /// T056.2：账本叙述条每条最多 400 字。
    #[error("账本条目文字太长：{0} 字，上限 400")]
    LedgerTextTooLong(usize),
    /// T056.2：账本叙述条主题不能为空。
    #[error("账本条目主题不能为空")]
    EmptyLedgerTopic,
    /// T056.2：只有这一轮还在跑时能记账本。
    #[error("任务 {task} 的 Attempt {attempt} 已经结束，不能再记账本")]
    LedgerAttemptEnded { task: String, attempt: u64 },
    /// T056.2：门任务不写账本。
    #[error("门任务不写账本")]
    LedgerOnGateTask,
    /// T057：程序门命令不能为空。
    #[error("程序门命令不能为空")]
    EmptyGateCommand,
    /// T057：程序门单条命令最长 500 字。
    #[error("程序门命令太长：{0} 字，上限 500")]
    GateCommandTooLong(usize),
    /// T057：同一次程序门里命令不能重复。
    #[error("程序门命令重复：{0}")]
    DuplicateGateCommand(String),
    /// T057：程序门超时必须在 1..=600000 毫秒。
    #[error("程序门超时必须在 1 到 600000 毫秒之间，实际 {0}")]
    GateCommandTimeoutInvalid(u64),
    /// T057：程序门必须是任务图里的里程碑门。
    #[error("任务图第 {subtask} 项带程序门命令，但 milestone 不是 true")]
    GraphProgramGateNotMilestone { subtask: usize },
    /// T057：这不是程序门。
    #[error("这不是程序门")]
    NotProgramGate,
    /// T057：程序门不能由用户判。
    #[error("程序门由程序判，用户不能在门结果卡上判")]
    ProgramGateCannotBeJudgedByUser,
    /// T057：门这一轮还在跑，不能换命令。
    #[error("门这一轮还在跑，先停再改命令")]
    GateWhileRunning,
    /// T057：命令列表没变，不用换版本。
    #[error("程序门命令没有变化")]
    GateCommandsUnchanged,
    #[error("任务图至少要两个子任务，实际 {0} 个")]
    GraphTooFewSubtasks(usize),
    #[error("任务图第 {subtask} 项的 after 指向本次提议之外的子任务：{after}")]
    GraphAfterOutOfRange { subtask: usize, after: usize },
    #[error("任务图的先后关系有环")]
    GraphHasCycle,
    #[error("任务图里没有先后的第 {a} 项和第 {b} 项写入范围重叠：{scope_a} 与 {scope_b}")]
    GraphWriteScopeOverlap {
        a: usize,
        b: usize,
        scope_a: String,
        scope_b: String,
    },
    #[error("总任务不跑执行，不能开 Attempt")]
    GraphRootCannotRun,
    #[error("这个任务不是任务图的总任务")]
    NotGraphRoot,
    #[error("这张任务图已经确认过了")]
    GraphAlreadyConfirmed,
    #[error("任务图第 {subtask} 项是里程碑，必须是只读（不能有写入范围）")]
    GraphMilestoneHasWriteScope { subtask: usize },
    #[error("任务图第 {subtask} 项是里程碑，不能开工作树")]
    GraphMilestoneHasWorktree { subtask: usize },
    #[error("任务图第 {subtask} 项是里程碑，after 必须恰好一项（把关的那个任务），实际 {count} 项")]
    GraphMilestoneAfterNotOne { subtask: usize, count: usize },
    #[error("任务图第 {subtask} 项是里程碑，不能把关另一个里程碑（不能有门链）")]
    GraphMilestoneAfterIsMilestone { subtask: usize },
    #[error("任务图第 {subtask} 项的 after 指向了里程碑（里程碑只能由被它把关的任务单独等）")]
    GraphMilestoneCannotBeDependency { subtask: usize },
    #[error("任务图第 {first} 项和第 {second} 项都想给同一个任务当里程碑；一个任务最多一个门")]
    GraphTwoMilestonesForGuarded { first: usize, second: usize },
    #[error("这个任务不是里程碑门")]
    NotMilestoneGate,
    /// 检查至少要一条。
    #[error("检查至少要一条")]
    EmptyGateCheck,
    /// 检查条数上限。
    #[error("检查条太多了：{0} 条，上限 50")]
    TooManyGateChecks(usize),
    /// 检查文本上限。
    #[error("检查文本太长：{0} 字，上限 500")]
    GateCheckTextTooLong(usize),
    /// 可执行检查项必须有命令。
    #[error("可执行检查没有命令：{0}")]
    ExecutableGateCheckNeedsCommand(String),
    /// 判据项不能带命令。
    #[error("判据检查不该有命令：{0}")]
    CriteriaGateCheckHasCommand(String),
    /// 检查已经冻住；核验 Attempt 不能再写。
    #[error("检查已经冻住；核验 Attempt 不能改检查")]
    GateChecksFrozen,
    /// 改检查必须写理由。
    #[error("改检查要写理由")]
    EmptyGateCheckReason,
    /// 改检查必须先有第一版。
    #[error("还没有检查；先写第一版")]
    GateChecksMissing,
    /// 程序门不写检查（程序门走命令，不走检查链）。
    #[error("程序门不写检查")]
    ProgramGateHasNoChecks,
    /// 检查绑定的要求版本必须是被把关任务的当前版本。
    #[error("检查绑的要求版本不对：写的是第 {wrote} 版，被把关任务当前是第 {current} 版")]
    GateChecksRequirementStale { wrote: u32, current: u32 },
    /// 检查已经进入核验（Attempt 带候选），不能再改。
    #[error("检查已经进入核验，不能再改")]
    GateChecksInVerification,
    #[error("这张任务图已经取消了")]
    GraphCancelled,
    /// T054.2：这一轮还在跑，不能改要求。
    #[error("任务这一轮还在跑；等它结束再改要求")]
    RequirementWhileRunning,
    /// T054.2：任务还在排队（launch 还没起跑），不能改要求。
    #[error("任务还在排队；等它开跑或停下再改要求")]
    RequirementWhileQueued,
    /// T054.2：新要求和 DoD 都没变。
    #[error("要求和 DoD 都没变，不用改")]
    RequirementUnchanged,
    #[error("门的最近报告不是这份，或者候选已经变了")]
    GateReportChanged,
    /// D182：写说明的 request id 不能为空。
    #[error("写说明的 request id 不能为空")]
    EmptyNoteRequestId,
    /// 写步骤结果的 request id 不能为空。
    #[error("写步骤结果的 request id 不能为空")]
    EmptyFlowResultRequestId,
    /// 步骤结果要写走了哪种。
    #[error("步骤结果要写走了哪种结果")]
    EmptyFlowResultOutcome,
    /// 步骤结果要写理由。
    #[error("步骤结果要写理由")]
    EmptyFlowResultReason,
    /// 只有从流程某一步派出来的子任务才能记结果。
    #[error("这个任务不是流程里的某一步，不能记步骤结果")]
    NotAFlowStepTask,
    /// 步骤结果的「哪种」太长。
    #[error("步骤结果的「哪种」太长：{0} 个字")]
    FlowResultOutcomeTooLong(usize),
    /// 步骤结果的理由太长。
    #[error("步骤结果的理由太长：{0} 个字")]
    FlowResultReasonTooLong(usize),
}

/// 写对象说明的结果：写没写（同一个 request id 重复发时 false）和写后的任务。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteWritten {
    pub task: Task,
    pub created: bool,
}

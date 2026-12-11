//! T024.3：任务执行者（launch）、ThinAgent 的 task_report、上报 relay，以及 Kind 的两个任务工具。
//!
//! 事实边界：任务聚合和效果表在 tasks；这里把效果泵成真实动作（开 ThinAgent 会话、
//! 把报告 Steer 回发起的 Kind 会话），不自己保存任务状态。

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent::{
    AgentEvent, AgentOpenOptions, ToolPolicy, TurnStopConclusion, TurnStopJobOutcome, TurnStopMode,
    TurnStopQueue, TurnStopResult, TurnStopTarget,
};
use model::{ContentBlock, Effort, UserMessage};
use serde_json::{Value, json};
use session::SessionId;
use tasks::{
    Acceptance, AppointmentOrigin, AppointmentRole, Attempt, AttemptEnd, AttemptId, AttemptTrigger,
    BootId, BootScan, Cancellation, CancellationReason, ContinueCause, ConversationId, EffectClaim,
    EffectKind, EffectPayload, GateCandidate, GateCheck, GateCheckOutcome, GateCommand,
    GateConclusion, Handoff, Input, InputAttachment, MissingItem, ModelChoice, NewGraph, NewInput,
    NewReport, NewSubtask, NewTask, RedLinePauseHost, RedLinePauseHostCompaction,
    RedLinePauseOutcome, RedLinePauseOwnerResult, RedLinePauseResource, RedLinePauseResult, Report,
    ReportId, ReportOrigin, ReportState, RoundEnd, SlotKind, Stage, StopAttempt, Store, Task,
    TaskError, TaskId, TaskPolicy, WorkerSlots,
};
use tokio::sync::broadcast;
use tools::{
    JobRead, JobSpec, MAX_OUTPUT_BYTES, TaskRegistry, Tool, ToolCall, ToolCondition, ToolContext,
    ToolFailure, ToolFuture, ToolResult,
};

use crate::error::ServiceError;
use crate::events::{page_events, service_event};
use crate::input::attachment_error;
use crate::protocol::{
    DeliveryMode, FollowRequest, FollowResponse, GateJudgeConclusion as ProtocolGateConclusion,
    GateJudgeRequest, GateJudgeResponse, GateVerdictView, ServiceEvent, StopMode,
    TaskContinueRequest, TaskContinueResponse, TaskInterruptRequest, TaskInterruptResponse,
    TaskReadHeader, TaskReadReport, TaskReadReportOrigin, TaskReadReportState, TaskReadRequest,
    TaskReadResponse, TaskReadUsageWait, TaskReadView, TaskSayRequest, TaskSayResponse,
    TaskStopResponse, TurnStopReceiptView, TurnStopSettlementView,
};
use crate::root::RootSessionOptions;
use crate::session_host::{
    CompactionShutdown, CompactionWindow, HostShutdown, ServiceHost, turn_stop_receipt,
};

mod calendar_api;
mod calendar_cycle;
mod calendar_tools;
pub use calendar_tools::AppointmentCancelTool;
mod calendar_watch;
mod task_tools;
#[doc(hidden)]
pub use task_tools::TaskStopTool;
mod object_note;
pub(crate) use object_note::ObjectNoteTool;
pub(crate) use task_tools::*;

mod delivery;
mod gating;
mod ledger;
mod report;
use gating::*;
use report::*;

#[cfg(test)]
mod checks_rewrite_tests;
#[cfg(test)]
mod ledger_tests;
#[cfg(test)]
mod missing_tool_policy_tests;
#[cfg(test)]
mod program_gate_tests;
#[cfg(test)]
mod title_limit_tests;
#[cfg(test)]
mod usage_facts_tests;
#[cfg(test)]
mod usage_wait_tests;

/// 任务库文件名（数据目录下）。
pub const TASKS_DB_FILE: &str = "tasks.sqlite";

/// 一组工具名单：当前名单 + 历史名单（旧任务续接/起跑时也算合法）。
///
/// 历史变体：去掉 task_ledger_*；只读任务再去掉 task_handback；以及  之前没有
/// office_* 的同一批变体。当前名单必须精确匹配，历史名单只用来放过旧任务。
fn expected_tool_lists(
    write_scope: bool,
    bash: bool,
) -> (BTreeSet<&'static str>, Vec<BTreeSet<&'static str>>) {
    let (base, read_only): (&[&'static str], bool) = match (write_scope, bash) {
        (true, true) => (&THIN_WRITE_BASH_TOOLS, false),
        (true, false) => (&THIN_WRITE_TOOLS, false),
        (false, _) => (&THIN_TOOLS, true),
    };
    let expected: BTreeSet<&'static str> = base.iter().copied().collect();
    let mut legacy = Vec::new();
    for without_office in [false, true] {
        for without_ledger in [false, true] {
            for without_handback in [false, true] {
                if without_handback && !read_only {
                    continue;
                }
                let names: BTreeSet<&'static str> = base
                    .iter()
                    .copied()
                    .filter(|name| !(without_office && name.starts_with("office_")))
                    .filter(|name| !(without_ledger && name.starts_with("task_ledger_")))
                    .filter(|name| !(without_handback && *name == "task_handback"))
                    .collect();
                legacy.push(names);
            }
        }
    }
    (expected, legacy)
}

/// ThinAgent 的只读工具名单（构造期 only 过滤；顺序就是名单顺序）。
/// 核心 10 件 = read/glob/grep/skill/todo_write/web_search_sources/web_search/
/// web_fetch/task_report/task_handback；office/账本/看图按插件、账本、D134 另加，不计在 10 里。
pub const THIN_TOOLS: [&str; 27] = [
    "read",
    "glob",
    "grep",
    "office_read",
    "skill",
    "todo_write",
    "web_search_sources",
    "web_search",
    "web_fetch",
    "task_report",
    "task_handback",
    "task_ledger_note",
    "task_ledger_history",
    "vision_describe",
    "vision_bootstrap",
    "vision_ground",
    "vision_detect",
    "vision_crop",
    "vision_pixel_diff",
    "vision_colors",
    "vision_ocr",
    "vision_long_screenshot_ocr",
    "vision_trace",
    "vision_extract_foreground",
    "vision_html_screenshot",
    "vision_screenshot",
    "vision_present",
];

/// 写任务的 ThinAgent 工具名单：核心 12 件 = 只读 10 件加 write、edit（D85）；
/// office_create、vision_materialize 等按插件/看图另加，不计在 12 里。
pub const THIN_WRITE_TOOLS: [&str; 31] = [
    "read",
    "glob",
    "grep",
    "office_read",
    "office_create",
    "write",
    "edit",
    "skill",
    "todo_write",
    "web_search_sources",
    "web_search",
    "web_fetch",
    "task_report",
    "task_handback",
    "task_ledger_note",
    "task_ledger_history",
    "vision_describe",
    "vision_bootstrap",
    "vision_ground",
    "vision_detect",
    "vision_crop",
    "vision_pixel_diff",
    "vision_colors",
    "vision_ocr",
    "vision_long_screenshot_ocr",
    "vision_trace",
    "vision_extract_foreground",
    "vision_html_screenshot",
    "vision_screenshot",
    "vision_present",
    "vision_materialize",
];

/// 开了 bash 的写任务：核心 16 件 = 写任务 12 件加 bash 和后台任务三件（D85）；
/// office/账本/看图仍按各自规则另加，不计在 16 里。
pub const THIN_WRITE_BASH_TOOLS: [&str; 35] = [
    "read",
    "glob",
    "grep",
    "office_read",
    "office_create",
    "write",
    "edit",
    "bash",
    "job_output",
    "job_list",
    "job_kill",
    "skill",
    "todo_write",
    "web_search_sources",
    "web_search",
    "web_fetch",
    "task_report",
    "task_handback",
    "task_ledger_note",
    "task_ledger_history",
    "vision_describe",
    "vision_bootstrap",
    "vision_ground",
    "vision_detect",
    "vision_crop",
    "vision_pixel_diff",
    "vision_colors",
    "vision_ocr",
    "vision_long_screenshot_ocr",
    "vision_trace",
    "vision_extract_foreground",
    "vision_html_screenshot",
    "vision_screenshot",
    "vision_present",
    "vision_materialize",
];

/// 默认角色的规则（ThinAgent 的 policy_prompt，追加在系统提示末尾；Kind 不装）。
///
/// bash 开关决定 shell/后台那一段的说法（D85）：关着时没有跑命令的手段；开着时
/// 明说 bash 和后台任务在，且命令也只写得到任务的世界（D197）。
fn thin_policy(bash: bool, role_write: bool, role_run: bool) -> String {
    let shell = if bash && role_run {
        "You also have bash and the background job tools; they can read anything but can only write inside the task's world, the same paths as write and edit. If a command is blocked from writing outside it, put the path and your suggestion in task_report's outside instead of trying to get around it; the program does not parse the sandbox's violation log, so only what you write there reaches the user. Use them only for this task. You cannot delegate or ask a person a question directly."
    } else if bash {
        "This role's version does not allow running commands: you have no bash or background job tools in this attempt even though the task allows them. If the task cannot be done without running a command, report blocked with exactly what is missing; do not work around it."
    } else {
        "You cannot run shell commands, start background work, delegate, or ask a person a question directly."
    };
    let writing = if role_write {
        "When the assignment has a write_scope, you also have write and edit, and they only work inside that scope; if what the user asks needs a path outside it, put the path and your suggestion in task_report's outside instead of trying to get around it."
    } else {
        "This role's version does not allow writing files: you have no write or edit tools in this attempt even if the task has a write_scope. If the task cannot be done without writing, report blocked with exactly what is missing; do not work around it."
    };
    format!(
        "You are a ThinAgent: the execution carrier for one task. \
The task's requirement and DoD are the whole scope; work inside them and inside the task's working directory.
Work only inside this task's working directory and the paths its requirement names; never treat Kind's note as permission to read another path. Do not read other software's configuration, the keychain, key files, or AIOS's own source.
When a tool refuses (no network, a blocked address, a missing capability), report blocked on the first step; do not reach the same thing another way through a different protocol, port, local service, relay, or the user's browser. A write refused because the path is outside the task's world is not that kind of refusal: put the path and your suggestion in task_report's outside and keep going with the rest.
If the user says something outside this task's scope, asks for a different task, or asks to change the requirement or the DoD, call task_handback once with one sentence saying what exceeded the task; do not do that work yourself.
If the user only thanks you or acknowledges the result, do not reply.
You can read, search, load skills, keep a todo list, read the web, and call task_report or task_handback. \
{writing}
{shell}
Your ledger tools keep durable notes for a later attempt: task_ledger_note records a rejected approach with its reason, or what the next attempt should do when you stop or hand back; task_ledger_history reads all lines. Use a short topic; a new line with the same kind and topic replaces the old one. Record progress only through task_report, never in the ledger. \
When the requirement, the DoD, or Kind's note names a specific tool, command, or approach (for example, \"take the date with the date command\"), that approach is part of the task scope: if this task does not have that tool or permission (for example bash is off), report blocked on the first step with exactly what is missing and what the user should do, and put that direct question in question when the user must decide; do not substitute another tool, do not simulate its output, and do not wait until the ready report to mention it. \
Do not investigate or read AIOS's own source; if the task needs to know how AIOS works, say so in your report and Kind will check. \
Do not report progress, and do not claim work you did not do."
    )
}

/// 写检查 Attempt 的工具名单（D183：只给写检查本身和载入技能；没有读文件、搜索、
/// 跑命令，也读不到候选路径）。
const CHECK_WRITER_TOOLS: [&str; 3] = ["skill", "task_report", "gate_checks_write"];

/// 写检查 Attempt 的固定说明（D183：候选与候选产物不载入）。
const CHECK_WRITER_POLICY: &str = "You are AIOS's check-writer for one milestone gate. The guarded task's requirement and DoD are the whole scope; write the checks that will judge future candidates against them. The candidate and everything it produced are NOT loaded in this attempt and you must not look for them or reconstruct them. For each check: if a command can test it, make it executable and give the command the program will run; otherwise write a criteria text a separate read-only reviewer will check. Copy the checks from the requirement and DoD exactly: do not weaken them, do not add requirements the user did not ask for, and do not infer hidden tests. Call gate_checks_write exactly once with the full list. After it succeeds, stop immediately: do not call other tools, do not report, do not continue working.";

/// 写检查 Attempt 任务书里的那句要求（只放要求和 DoD，不放候选）。
const CHECK_WRITER_INSTRUCTION: &str = "Write the milestone checks from the guarded task's requirement and DoD below, then call gate_checks_write once. The candidate and its output are not loaded here.";

/// 要求改了重写检查 Attempt 的固定说明：在新要求上重写全量检查，理由照抄。
const CHECK_REWRITE_INSTRUCTION: &str = "The guarded task's requirement is now a new version. Rewrite the milestone checks for the current requirement and DoD: keep the checks that still apply, drop what the requirement no longer asks, add what it now asks, and call gate_checks_write once with the full new list. Set reason to the given rewrite_reason. The candidate and its output are not loaded here.";

/// 核验 Attempt 的固定说明：可执行结果已由程序跑完定死，只核文字判据。
const CHECK_VERIFIER_INSTRUCTION: &str = "This milestone gate's executable checks were already run by the program; the check_results below are final and you must not change or re-run them. Read the candidate in cwd and judge every criteria item in checks.items against the guarded task's requirement and DoD. Report once with task_report. For every criteria item put a check_results entry with its checks.items index, passed, and the evidence you read in the candidate (evidence cannot be empty). Do not include executable items: the program already ran them. If any check did not pass, say in the summary that this candidate needs fixes and name exactly which items failed; if all checks passed, say the candidate passed every check. Do not run commands and do not write files; the user decides pass or needs fix on the result card.";

/// 向 ThinAgent 要状态时的输入（照 DSH STATUS_REQUEST）。
const STATUS_REQUEST: &str = "Report the current task status with task_report. This is a status-only request: do not resume implementation or perform external actions.";

/// 一轮结束但 ThinAgent 什么都没说时的 relay 摘要（照 spec 的提示）。
const WAITING_FALLBACK: &str = "ThinAgent 没上报，用 task_status 去问";

/// 任务没在跑时的固定原因；页面和 Kind 工具用同一句话。
const NOT_RUNNING: &str = "这个任务没在跑";

/// 任务库里到第几次 Attempt（跨 Run 合计）；页面看到的 attempts 是同一个数。
fn attempt_count(task: &Task) -> u64 {
    task.runs.iter().map(|run| run.attempts.len() as u64).sum()
}

/// 第 number 次 Attempt（1 起，跨 Run）。
fn attempt_at(task: &Task, number: u64) -> Option<&Attempt> {
    let mut seen = 0_u64;
    for run in &task.runs {
        for attempt in &run.attempts {
            seen += 1;
            if seen == number {
                return Some(attempt);
            }
        }
    }
    None
}

/// 没有可停目标：旧布尔和旧说明不变，附加回执说没有目标。
fn no_target_task_stop() -> TaskInterruptResponse {
    TaskInterruptResponse {
        interrupted: false,
        message: NOT_RUNNING.to_owned(),
        stop: Some(TurnStopReceiptView {
            turn: None,
            settlement: TurnStopSettlementView::NoTarget,
            message: "没有可停的一轮。".to_owned(),
            jobs: Vec::new(),
        }),
    }
}

/// 原轮变了或原命令 owner 观察不到：回执如实说未确认，不补成功。
fn unconfirmed_task_stop(turn: Option<u64>, reason: &str) -> TaskInterruptResponse {
    let message = match turn {
        Some(turn) => format!("停下未确认（第 {turn} 轮）：{reason}。"),
        None => format!("停下未确认：{reason}。"),
    };
    TaskInterruptResponse {
        interrupted: false,
        message: NOT_RUNNING.to_owned(),
        stop: Some(TurnStopReceiptView {
            turn,
            settlement: TurnStopSettlementView::Unconfirmed,
            message,
            jobs: Vec::new(),
        }),
    }
}

/// 原 Attempt 已结束、也没有保留宿主：命令结果不可观察，不判已确认或无可停目标。
fn ended_task_stop_without_owner(seen_turn: Option<u64>) -> TaskInterruptResponse {
    match seen_turn {
        Some(_) => unconfirmed_task_stop(seen_turn, "原 Attempt 已经结束，命令结果无法确认"),
        None => no_target_task_stop(),
    }
}

/// 任务对话停这一轮的旧回执字段保持原义；完整结论只在附加回执里。
fn task_interrupt_response(
    interrupted: bool,
    message: &str,
    result: TurnStopResult,
) -> TaskInterruptResponse {
    TaskInterruptResponse {
        interrupted,
        message: if interrupted {
            message.to_owned()
        } else {
            NOT_RUNNING.to_owned()
        },
        stop: Some(turn_stop_receipt(result)),
    }
}

/// 收尾停插进 ThinAgent 会话的固定说明（spec v1:44）；request id 是 task-stop:<taskId>:<attemptId>。
const AFTER_REPORT_STOP: &str =
    "用户要求收尾停：做完手上这一步，用 task_report 报一次当前结果，然后结束。不再调其他工具。";

/// 交回时程序写死的唯一问题（spec v1 T028.4）；Kind 收到 relay 后怎么问由 Kind 自己说。
const HANDBACK_QUESTION: &str = "这超出了任务范围，要不要改任务？";

/// 开了 bash 的写任务，结果卡上的固定说明（spec 故事 7；原文进卡数据，由结果卡渲染）。
const BASH_NOTE: &str = "这个任务开了 bash：命令的改动也算在差异里";

/// cwd 不是 git 仓库时开不了工作树的固定说明（卡上照实写）。
const WORKTREE_NOT_A_REPO: &str = "这个目录不是 git 仓库，开不了工作树";

/// 立即停任务时写给后台命令的取消原因（进 job 的 detail，给人和日志看）。
const STOPPED_JOB_REASON: &str = "任务被立即停了";
/// ThinAgent 一轮结束后等后台命令的上限；不进设置。
const BACKGROUND_LIMIT_MS: i64 = 30 * 60 * 1000;
/// 红线等在办宿主本地 idle/写者收尾的上限；超时只记未知，不关闭仍在写的宿主。
const ACTIVE_HOST_SETTLE_TIMEOUT: Duration = Duration::from_secs(5);
/// 启动复核到线暂停时没有旧 owner 可代签的公开原因；与 E3a 的读回共用。
const STARTUP_RED_LINE_UNCONFIRMED_REASON: &str = "服务重新启动；无法确认原执行的收束结果";
const BACKGROUND_STOPPED_NOTE: &str = "这些命令跑过 30 分钟被停了";

/// 确认接续后给 ThinAgent 的第一条输入（照 DSH RECOVERY_NOTE，换成 AIOS 的话；spec v1）。
const RESUME_NOTE: &str = "AIOS 在这个任务进行中重启了。先看当前的文件和状态再继续；已经做完的外部动作不要再做一遍。把原来的任务做完，然后用 task_report 上报。";
/// 模型用量到点自动续跑的第一条输入（D82/05 篇第 10 节）。
const USAGE_RESUME_NOTE: &str = "上一轮因为临时原因中断，从断处继续。";

/// 重启汇报里一份最近报告最多带多少字（spec v1：last_report ≤ 300）。
const RESTART_REPORT_CHARS: usize = 300;

/// 执行者的一个已开会话；task_status 向 waiting 的 ThinAgent 要报告时用它。
struct RunningThin {
    host: Arc<ServiceHost>,
    task_id: TaskId,
    attempt_id: AttemptId,
    /// 报告后还有后台命令，宿主保留着只为停/等最后一条命令。
    retained: bool,
}

/// `open_attempt` 的三种真实结局：调用方不能把准入闭锁混进普通启动失败。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenAttemptOutcome {
    /// assignment 已经真实提交进新会话。
    Dispatched,
    /// 普通启动失败：已按既有路径写失败报告并把 Attempt 收尾。
    StartupFailed,
    /// 同步发送准入闭锁（包括无法确认）：输入没有提交；只收本次新开的宿主/会话写者，
    /// 同一未派送 Attempt 按既有 NotOpened 收尾，不写普通失败报告，也不结算 Launch。
    AdmissionRejected,
}

/// 一次任务发送的短同步许可：核过真实 Task/Attempt/在跑宿主后，持有失败表和
/// 在跑表两把原同步锁到 `SessionStore::append` 返回；只在同步提交栈上使用。
pub(crate) struct TaskSendPermit<'a> {
    _failures: std::sync::MutexGuard<'a, std::collections::HashMap<String, RedLinePauseFailure>>,
    _running: std::sync::MutexGuard<'a, std::collections::HashMap<String, RunningThin>>,
}

/// 一次保留后台停止拿到的原工作身份与 owner 结果，供红线暂停按同一操作汇总。
struct RetainedBackgroundStop {
    task_id: TaskId,
    attempt_id: AttemptId,
    conversation: String,
    turn: u64,
    /// 停之前从原宿主看到的同轮作业 ID；只是最低核对集合，不当作完整覆盖。
    observed_jobs: Vec<String>,
    /// 原 `kill_turn` 的作业键与正式收束结果；可能多于观察集合，不能漏掉。
    outcomes: Vec<(String, tools::JobStopOutcome)>,
    /// 原宿主句柄，供红线检查 shutdown/reap；普通停止不用。
    host: Arc<ServiceHost>,
    /// 红线对原宿主做的有界本地收尾观察；普通停止不填，保持既有合同。
    host_shutdown: Option<HostShutdown>,
}

/// 一次在办宿主的红线收束：原 Attempt stop 事实、取消后的原 job owner 结果，
/// 以及有界等待得到的本地宿主观察；超时或缺证时 `host_shutdown` 为 None。
struct ActiveHostStop {
    task_id: TaskId,
    attempt_id: AttemptId,
    conversation: String,
    active_turn: Option<u64>,
    observed_jobs: Vec<(String, u64)>,
    outcomes: Vec<(String, tools::JobStopOutcome)>,
    stop_write_error: Option<String>,
    host: Arc<ServiceHost>,
    host_shutdown: Option<HostShutdown>,
    /// 有界本地收尾之后唯一一次孤儿检查的结果；结果汇总只读这一笔。
    orphans_remain: bool,
}

/// 这次准备是去调模型，还是只把原会话接回来退文件。
///
/// 恢复（D125/D197）只读会话日志和文件快照，不发模型请求；连接/模型行被删
/// 不该挡住它。开跑和两种总结按这一刻的可用事实核选择，缺了照实拒绝。
#[derive(Clone, Copy, PartialEq, Eq)]
enum PrepareMode {
    NeedsModel,
    RecoveryOnly,
}

/// 只给不调模型的恢复宿主用的凭证来源：装配要一个来源，但它永远签不出钥匙。
///
/// 万一有人把恢复宿主拿去出站，会在这里失败，而不是用别的模型或别的钥匙发出去。
struct RecoveryOnlyCredential;

impl model::CredentialSource for RecoveryOnlyCredential {
    fn issue(
        &self,
        _purpose: &str,
        _context: &model::CredentialContext,
    ) -> Result<String, model::ModelError> {
        Err(model::ModelError::new(
            model::ErrorCode::MissingCredential,
            "恢复宿主不调用模型".to_owned(),
        ))
    }
}

/// 起跑前解析好的执行装配（角色、工具、模型）；缺项在 prepare 里就拒绝开跑。
pub(crate) struct PreparedAttempt {
    model: model::DeepSeekConfig,
    /// 这次装配实际选中的连接/模型/档：解析器、记账连接和会话日志都只认这一份，
    /// 不再拿任务/门行上的值另算一次（旧任务按角色优先时两处会分叉）。
    selection: session::ModelSelection,
    /// 这次装配会调模型：只有这种 Attempt 才把实际选择写进会话日志（纯恢复不写）。
    record_selection: bool,
    credentials: Arc<dyn model::CredentialSource>,
    role: Option<crate::role_assembly::ResolvedRole>,
    /// 这次 Attempt 记下的角色事实（id/用版/试岗草稿）；默认角色为空。
    role_ref: Option<tasks::AttemptRole>,
    /// 任务工具 ∩ 角色开关；只收窄，不增加。
    tools: Vec<String>,
}

/// 接上原会话的结果：新 Attempt 和它的宿主；第一条消息由调用方送。
struct OpenedResume {
    host: Arc<ServiceHost>,
    attempt_id: AttemptId,
    /// 重开前那个真在等用量的旧 Attempt；合法提交后才删它的 UsageResume 效果。
    waiting_usage: Option<AttemptId>,
}

/// Kind 的 task_accept 解析后的参数：建任务并冻结执行策略需要的全部字段。
pub(crate) struct TaskAcceptArgs {
    title: String,
    quote: String,
    requirement: String,
    dod: String,
    kind_note: Option<String>,
    /// 这项任务授权的能力（如 web）；空 = 不给联网工具和技能。
    capabilities: Vec<String>,
    cwd: Option<String>,
    project: Option<String>,
    write_scope: Option<String>,
    worktree: bool,
    constraints: Vec<String>,
    /// Kind 估的同类正常花费（美元）；程序按 50% 规则 ×1.5 填花费上限。
    estimate_cost_usd: Option<f64>,
    /// Kind 估的正常时长（分钟）；程序 ×1.5 折算成硬期限（本地时刻）。
    estimate_minutes: Option<f64>,
    /// 用户直给的花费上限（分）：原样写，不乘 1.5。
    cost_limit_cents: Option<i64>,
    /// 用户直给的硬期限（Unix 毫秒）：原样写，不乘 1.5。
    deadline_at: Option<i64>,
    /// 派给哪个角色（稳定 id）；None = 默认角色。
    role: Option<String>,
    /// 明确指定的角色版本；None = 用当前版。
    role_version: Option<u32>,
    /// 派工时可选写明的连接/模型/档；空这一项就按角色，再按 Kind。
    model_spec: crate::model_choice::ModelSpec,
}

/// T052：task_graph_propose 的一个子任务参数。
#[derive(Debug)]
struct GraphSubtaskArgs {
    title: String,
    requirement: String,
    dod: String,
    write_scope: Option<String>,
    worktree: bool,
    /// 本提议里其他子任务的下标（0 起）。
    after: Vec<usize>,
    /// T053：里程碑（只读核查门）；after 恰好一项，指向它把关的任务。
    milestone: bool,
    /// T057：程序门命令（与 milestone 二选一，milestone 必须 true）。
    program_gate: Vec<GateCommand>,
    /// 这一步派给哪个角色、哪一版（可选）。
    role: Option<String>,
    role_version: Option<u32>,
    /// 这一步可选写明的连接/模型/档。
    model_spec: crate::model_choice::ModelSpec,
    /// 这一步对应流程里的哪个步骤（节点 id）；普通任务图为空。
    step: Option<String>,
}

/// T052：task_graph_propose 的参数：总任务 + 至少两个子任务。
#[derive(Debug)]
struct TaskGraphArgs {
    title: String,
    quote: String,
    requirement: String,
    dod: String,
    kind_note: Option<String>,
    /// 整张图授权的能力（如 web）；子任务沿用同一份。
    capabilities: Vec<String>,
    cwd: Option<String>,
    project: Option<String>,
    /// 这张图照着哪个流程哪一版建；普通任务图都为空。
    flow_id: Option<String>,
    flow_version: Option<u32>,
    subtasks: Vec<GraphSubtaskArgs>,
    constraints: Vec<String>,
    /// Kind 对整张图估的正常花费（美元）和时长（分钟）；程序按 50% 规则给总任务填线。
    estimate_cost_usd: Option<f64>,
    estimate_minutes: Option<f64>,
    /// 用户直给的花费上限（分）/硬期限（Unix 毫秒）：原样写，不乘 1.5。
    cost_limit_cents: Option<i64>,
    deadline_at: Option<i64>,
}

/// 任务没在跑时接着开一次的方式：普通说话，或重启打断后的接续。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResumeMode {
    /// 停/结束之后的普通说话：trigger user_message，person 席位。
    Say,
    /// 重启打断后的说话：trigger resume，wake 席位，第一条输入先放恢复说明。
    Interrupted,
}

/// 接不上原会话的原因；说话接续和确认卡接续按各自的方式处理。
enum ResumeBlock {
    /// 现在接不上，晚点再来（会话写者没让出、没席位、正在关机）。
    Later,
    /// 另一个 Attempt 已经先接上了。
    AlreadyStarted,
    /// 没有可续的会话；原因给用户看。
    NoSession(String),
    /// 所属总任务已收到到线暂停要求，或本次运行里暂停没能持久保存：不接新工作。
    /// 与 `Later`/`NoSession` 不同，自动路径不完成、不退避效果，原因给用户看。
    AdmissionClosed(String),
    /// 任务包缺项；缺项报告已经写好。
    PackageMissing,
}

/// 任务事件流的打开结果：当前 Attempt 的会话 id、打开时要补的日志事件，
/// 以及任务还在跑时的 live 订阅面（不在跑就只补，不出 live 帧）。
pub struct TaskStream {
    pub session_id: String,
    pub follow: FollowResponse,
    pub live: Option<TaskLive>,
    /// T058：任务事实变化（门判定/命令版本/接受）的轻量广播；不落日志。
    pub changed: broadcast::Receiver<String>,
}

/// 在跑任务的 live 订阅面。
///
/// 宿主句柄也放在这里：拿到流之后即使执行者已经把这个 Attempt 从「在跑」表里摘掉，
/// 事件仍会从同一个宿主送到连接关闭；不会因为收尾而把半轮事件截断。
pub struct TaskLive {
    pub host: Arc<ServiceHost>,
    pub events: broadcast::Receiver<ServiceEvent>,
    pub agent_events: broadcast::Receiver<AgentEvent>,
}

/// 监控 WS 的一个在跑任务：补齐快照 + live 事件接收端。
pub struct MonitorLiveTask {
    pub task_id: String,
    pub attempt_id: u64,
    pub follow: FollowResponse,
    pub events: broadcast::Receiver<ServiceEvent>,
}

/// 监控 WS 打开面：各在跑任务的事件 + 任务事实变化广播。
pub struct MonitorLive {
    pub tasks: Vec<MonitorLiveTask>,
    pub changed: broadcast::Receiver<String>,
}

/// 任务执行者：效果泵、ThinAgent 会话和任务工具的共享状态。
/// 停止入口对 agent 状态的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgentInterrupt {
    /// 正在跑：按接纳点取消当前一轮（这一轮的命令由同一次结算收束）。
    Cancel,
    /// 一轮已结束但后台命令还在跑：结算那一轮名下的命令。
    KillTurn(u64),
}

/// 到线暂停失败的两类事实：请求没写进库，或请求已存但结果没写进库。
/// 只在本次运行内保留，按根归属同一次暂停请求，不伪造任务行。
struct RedLinePauseFailure {
    kind: crate::work::RedLinePauseFailureKind,
    cause: String,
    at: i64,
    request_id: String,
}

/// 本次到线暂停的完整受管范围形状；只在成功写请求后从原 Store 重读与席位快照得出。
enum RedLinePauseScopeShape {
    /// 完整范围从未建立任何 Attempt，也没有起跑准备。
    NeverStarted(String),
    /// 完整范围里的 Attempt 都只证明从未开成会话（NotOpened）；没有实际派送执行。
    NeverDispatched(String),
    /// 范围读不回、外部覆盖不可证，或存在只证明自身结局的历史/中断/未收束事实；
    /// 逐条列出具体未确认。
    Incomplete(Vec<String>),
}

/// 已发生执行时，外部动作没有正式归属来源的固定未确认句。
///
/// 只说明覆盖不足，不推断外部效果有或无；本地 owner 的已核结果另保留在结果里。
const RED_LINE_EXTERNAL_COVERAGE_GAP: &str =
    "已发生执行，但外部动作覆盖没有正式来源，不能确认没有活动效果";

/// 红线控制停的会话原因前缀；`AbortCause::Hook` 的既有开放字符串，
/// 后接实际触发原因（deadline/cost），供轮次与任务对话按程序控制停分类。
pub(crate) const RED_LINE_ABORT_REASON_PREFIX: &str = "red-line-pause:";

/// 一次到线暂停的真实收束生命周期。
///
/// 只在 `check_red_lines` 已持有原 Attempt 的在办宿主、保留后台或检查并实际进入
/// 原 owner 收尾时登记；完成、结果写失败或异常退出时只清同一根、同一 requestId。
/// 不是账本、状态机或持久事实：不跨请求、不跨重启，读面只在同一已存请求且无结论时
/// 把它读成 `settling`。
struct RedLineSettlingGuard<'a> {
    runtime: &'a TaskRuntime,
    root: String,
    request_id: String,
}

impl Drop for RedLineSettlingGuard<'_> {
    fn drop(&mut self) {
        let mut settling = self
            .runtime
            .red_line_settling
            .lock()
            .expect("到线收束表锁被毒化");
        if settling
            .get(&self.root)
            .is_some_and(|request_id| request_id == &self.request_id)
        {
            settling.remove(&self.root);
        }
    }
}

pub struct TaskRuntime {
    data_dir: PathBuf,
    store: Arc<Store>,
    options: RootSessionOptions,
    /// 任务每一轮也读同一份模型设置（按任务冻结的连接解析）。
    model_settings: Arc<crate::model_settings_cache::ModelSettingsCache>,
    /// 根会话当前的选择；task_accept 在这一刻冻结它（D26、D74）。
    selection: Arc<Mutex<Option<session::ModelSelection>>>,
    /// 根宿主的会话槽：relay 只走它，不拿卡锁。弱引用，免得任务工具和它成环；
    /// 根宿主没了就升级失败，relay 留到下次启动。
    inner: Weak<tokio::sync::Mutex<Option<ServiceHost>>>,
    notify: Arc<tokio::sync::Notify>,
    shutting_down: Arc<AtomicBool>,
    /// 测试钩子：暂停整个效果泵（launch/relay 都不跑）。
    pump_paused: AtomicBool,
    /// 等后台的到点时窗；生产固定 30 分钟，测试调短不用真等。
    background_limit_ms: AtomicI64,
    /// 全局暂停（settings.json 的 `exec.paused`）：只挡 launch 准入，relay 照送。
    exec_paused: AtomicBool,
    /// 席位上限（settings.json 的 `exec.seats`），默认 3；改小只影响之后的准入。
    exec_seats: AtomicUsize,
    /// 默认角色的 bash 开关（settings.json 的 `exec.bash`），默认关；任务受理时读它冻结。
    exec_bash: AtomicBool,
    /// 起跑预约，按任务 id 和在跑集合合并计数；launch 成功前占住席位。
    slots: Mutex<WorkerSlots>,
    /// 还活着的 ThinAgent（按会话 id）；终态报告后移除，释放会话写锁。
    running: Mutex<std::collections::HashMap<String, RunningThin>>,
    /// 有宿主移出在跑表时通知续接等锁的人。
    session_relinquished: tokio::sync::Notify,
    /// 测试钩子：效果泵醒来的次数。
    pump_wakes: AtomicUsize,
    /// T057：正在跑的程序门检查（按任务 id）；进程组停任务用。
    gate_jobs: Mutex<std::collections::HashMap<String, Arc<RunningGate>>>,
    /// 里程碑核验 Attempt 里程序跑出的可执行检查结果（按任务 id）。
    ///
    /// 只在那个 Attempt 的生命期内有效：报告写入时合并进 checks；重启丢了就重跑检查。
    gate_check_results: Mutex<std::collections::HashMap<String, (AttemptId, Vec<GateCheck>)>>,
    /// T058：任务事实变化（门判定/命令版本/接受）广播；任务 WS 用它在页面开着时重读。
    changed: broadcast::Sender<String>,
    /// 根宿主已打开的项目库；建任务解析归属/目录共用这一份，不每步重开。
    projects: Option<Arc<tasks::ProjectStore>>,
    /// 测试钩子：下一次 relay 在 Kind append 前「崩掉」——留下效果行，泵退出。
    crash_before_relay: AtomicBool,
    /// 日历库；打不开就没有日历能力。
    calendar: Option<Arc<calendar::CalendarStore>>,
    /// calendar/changed 的推送端（由根宿主注入）。
    calendar_events: Option<broadcast::Sender<ServiceEvent>>,
    /// 测试钩子：下一次日历唤醒在送进 Kind 前失败一次，留下效果行等退避重试。
    crash_before_wake: AtomicBool,
    /// 全局暂停开始的毫秒时间；漏掉的多次触发落在暂停期间还是服务没在跑，用它分辨。
    global_pause_since: AtomicI64,
    /// 由约定到点开的那些 Kind 轮：key=(根会话,turn)，值=那次的约定/运行。
    /// task_accept/task_graph_propose 用它给新建任务标 dispatched，不靠模型参数。
    trigger_turns: Mutex<std::collections::HashMap<(String, u64), AppointmentOrigin>>,
    /// 测试钩子：盯变化的 URL 抓取用这个出站环境（wiremock 代理）。
    watch_http: std::sync::Mutex<Option<model::http::HttpEnv>>,
    /// 上一次检查红线（到线暂停/越线提醒）的时刻；生产里节流，测试钩子直接调。
    red_line_checked_at: AtomicI64,
    /// 改线保存成功后请求立刻重算红线的待处理标记；由效果泵取走，绕过 5 秒检查节流。
    red_line_recompute: AtomicBool,
    /// 到线暂停请求写入失败时按根保留的临时身份；只在本次运行有效，正常已保存的暂停不复制。
    red_line_pause_failures: Mutex<std::collections::HashMap<String, RedLinePauseFailure>>,
    /// 正在真实收束的到线暂停：根 id → 同次 request id。只在本次运行有效，
    /// 不跨请求/重启；读面按同一已存请求匹配，不作为持久事实。
    red_line_settling: Mutex<std::collections::HashMap<String, String>>,
}

/// 任务 trace：会话开出来后，把 Attempt 的 trace 登记给监控写线程。
fn register_attempt_session(
    store: &tasks::Store,
    task: &Task,
    attempt_id: tasks::AttemptId,
    session_id: &str,
) {
    let Ok(Some(link)) = store.attempt_trace(&task.id, attempt_id) else {
        return;
    };
    monitor::register_session_trace(
        session_id,
        monitor::SessionTrace {
            trace_id: link.trace_id,
            parent_span_id: link
                .dispatch_call_id
                .as_deref()
                .map(monitor::span_id_for_call),
            task_id: Some(task.id.as_str().to_owned()),
            origin_trace_id: link.origin_trace_id,
        },
    );
}

/// 任务模型选择的整体来源词：写了的 > 角色 > 派时 Kind（逐项另有来源）。
fn model_source_word(sources: &tasks::ModelSources) -> &'static str {
    let all = [sources.connection, sources.model, sources.effort];
    if all.contains(&tasks::ModelSource::Specified) {
        "specified"
    } else if all.contains(&tasks::ModelSource::Role) {
        "role"
    } else {
        "kind"
    }
}

/// 任务头/状态里给人看的来源词。
fn model_source_label(source: tasks::ModelSource) -> &'static str {
    match source {
        tasks::ModelSource::Specified => "写明的",
        tasks::ModelSource::Role => "角色",
        tasks::ModelSource::Kind => "派时 Kind",
    }
}

/// 调度事件的起因词：Attempt 是怎么开始的。
fn trigger_word(trigger: &tasks::AttemptTrigger) -> &'static str {
    use tasks::AttemptTrigger as T;
    match trigger {
        T::Launch => "dispatch",
        T::UserMessage => "user-message",
        T::Resume => "resume",
        T::RequirementChanged => "requirement-changed",
        T::GateRecheck { .. } => "gate-recheck",
        T::GateCheckWrite => "gate-check-write",
        T::KindContinue { .. } => "kind-continue",
        T::UsageResume => "usage-resume",
    }
}

fn quote_source_text(source: &tasks::QuoteSource) -> String {
    match source {
        tasks::QuoteSource::UserMessage { conversation, seq } => {
            format!("用户消息 {conversation} seq {seq}")
        }
        tasks::QuoteSource::Appointment { appointment_id } => {
            format!("约定 {appointment_id}")
        }
    }
}

impl TaskRuntime {
    /// 运行开始时把当时的规则版本/id 写进 Attempt.meta（旧行为 None）。
    fn record_attempt_rules(&self, task_id: &tasks::TaskId, attempt_id: tasks::AttemptId) {
        let meta = crate::rules::attempt_meta(&self.data_dir);
        if let Err(error) = self.store.set_attempt_meta(task_id, attempt_id, Some(meta)) {
            eprintln!("任务 {task_id} 的规则版本没写进 Attempt：{error}");
        }
    }

    /// 开跑时把这次解析到的角色用版写进 Attempt；失败只记日志，不挡开跑。
    fn record_attempt_role(
        &self,
        task_id: &tasks::TaskId,
        attempt_id: tasks::AttemptId,
        role: Option<tasks::AttemptRole>,
    ) {
        if let Err(error) = self.store.set_attempt_role(task_id, attempt_id, role) {
            eprintln!("任务 {task_id} 的角色用版没写进 Attempt：{error}");
        }
    }

    /// 任务 trace：一次 Attempt 的 trace。Kind 直接派出的第一次 Attempt 沿用派工那条 trace，
    /// 父 span 是派工 callId；其余（续跑/门/任务对话）开新 trace，并指回任务原 trace。
    fn record_attempt_trace(
        &self,
        task: &Task,
        attempt_id: tasks::AttemptId,
        trigger: &tasks::AttemptTrigger,
    ) -> tasks::TraceLink {
        let task_trace = self
            .store
            .task_trace(&task.id)
            .ok()
            .flatten()
            .unwrap_or_default();
        let direct = matches!(trigger, tasks::AttemptTrigger::Launch)
            && task_trace.dispatch_call_id.is_some();
        let link = if direct {
            tasks::TraceLink {
                trace_id: task_trace.trace_id.clone(),
                origin_trace_id: None,
                dispatch_call_id: task_trace.dispatch_call_id.clone(),
            }
        } else {
            tasks::TraceLink {
                trace_id: monitor::trace_id_for_attempt(task.id.as_str(), attempt_id.0),
                origin_trace_id: (!task_trace.trace_id.is_empty())
                    .then(|| task_trace.trace_id.clone()),
                dispatch_call_id: None,
            }
        };
        if let Err(error) = self.store.set_attempt_trace(&task.id, attempt_id, &link) {
            eprintln!("任务 {} 的 Attempt trace 没写进库：{error}", task.id);
        }
        self.emit_schedule(
            "start",
            task.id.as_str(),
            trigger_word(trigger),
            Some(&link),
        );
        link
    }

    /// 判断事件：调度事实（派出/排队/续跑/门触发）一个类名 aios.schedule。
    fn emit_schedule(
        &self,
        action: &str,
        task_id: &str,
        cause: &str,
        trace: Option<&tasks::TraceLink>,
    ) {
        let mut attributes = vec![
            ("aios.schedule.action".to_owned(), serde_json::json!(action)),
            ("aios.task.id".to_owned(), serde_json::json!(task_id)),
            ("aios.schedule.cause".to_owned(), serde_json::json!(cause)),
        ];
        if let Some(trace) = trace {
            // 这是判断事件，不是新的 span：只带 trace 上下文；派工那条事件在 accept 里
            // 自己带 tool span 和 turn 父 span。
            attributes.push(("trace_id".to_owned(), serde_json::json!(trace.trace_id)));
        }
        monitor::emit_ops(
            "aios.schedule",
            monitor::Severity::Info,
            attributes,
            serde_json::json!({"cause": cause, "result": action}),
        );
    }

    /// D182：Kind 给一个任务写说明（对象自己的 note 属性）；写完通知任务页重读。
    pub(crate) fn record_object_note(
        &self,
        task_id: &tasks::TaskId,
        text: &str,
        request_id: &str,
    ) -> Result<(Option<tasks::ObjectNote>, bool), tools::ToolFailure> {
        let written = self
            .store
            .write_note(task_id, text, request_id, Self::now())
            .map_err(|error| tools::ToolFailure::plain(error.to_string()))?;
        self.notify_changed(task_id);
        Ok((written.task.note.clone(), written.created))
    }

    /// Kind 在一步任务上记走哪种结果、为什么；只存不判，写完通知页面重读。
    pub(crate) fn record_flow_result(
        &self,
        task_id: &tasks::TaskId,
        outcome: &str,
        reason: &str,
        request_id: &str,
    ) -> Result<(tasks::Task, bool), tools::ToolFailure> {
        self.store
            .write_flow_result(task_id, outcome, reason, request_id, Self::now())
            .map_err(|error| tools::ToolFailure::plain(error.to_string()))
    }

    /// D182：Kind 给一个项目写说明（对象自己的 note 属性）；写完通知项目页重读。
    /// 返回写后的说明、这次写没写（同 request id 重复发时 false）和项目名字。
    pub(crate) fn record_project_note(
        &self,
        project_id: &str,
        text: &str,
        request_id: &str,
    ) -> Result<(Option<tasks::ObjectNote>, bool, String), tools::ToolFailure> {
        let store = self
            .projects
            .as_ref()
            .ok_or_else(|| tools::ToolFailure::plain("项目库没打开"))?;
        let written = store
            .write_note(project_id, text, request_id, Self::now())
            .map_err(|error| tools::ToolFailure::plain(error.to_string()))?;
        self.notify_projects_changed();
        Ok((
            written.project.note.clone(),
            written.created,
            written.project.name,
        ))
    }

    /// 退出收尾：先挡新 Attempt，再停所有在跑/保留宿主的命令，关宿主，清表。
    pub(crate) async fn shutdown_all(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let hosts: Vec<Arc<ServiceHost>> = {
            let mut running = self.running.lock().expect("thinagent 表锁被毒化");
            running.drain().map(|(_, entry)| entry.host).collect()
        };
        for host in hosts {
            let agent = host.agent();
            agent.cancel_with(session::AbortCause::User);
            agent
                .stop_background_jobs("AIOS 退出，后台命令一起停")
                .await;
            let _ = agent.reap_background_processes(tools::OrphanScope::All);
            host.shutdown().await;
        }
        self.session_relinquished.notify_waiters();
        self.wake();
    }

    pub(crate) fn new(
        options: &RootSessionOptions,
        model_settings: Arc<crate::model_settings_cache::ModelSettingsCache>,
        selection: Arc<Mutex<Option<session::ModelSelection>>>,
        inner: Weak<tokio::sync::Mutex<Option<ServiceHost>>>,
        calendar_events: Option<broadcast::Sender<ServiceEvent>>,
    ) -> Result<Self, TaskError> {
        let store = Store::open(options.data_dir.join(TASKS_DB_FILE))?;
        let changed = broadcast::channel(64).0;
        {
            let sender = changed.clone();
            store.set_on_changed(Arc::new(move |task_id: &str| {
                drop(sender.send(task_id.to_owned()));
            }));
        }
        // 重启后暂停和席位还在：启动时读一次设置文件，缺了按默认。
        let exec = crate::settings::load(&options.data_dir).exec;
        let exec_paused = exec.paused;
        let exec_seats = exec.seat_limit();
        let exec_bash = exec.bash;
        Ok(Self {
            data_dir: options.data_dir.clone(),
            store: Arc::new(store),
            options: options.clone(),
            model_settings,
            selection,
            inner,
            notify: Arc::new(tokio::sync::Notify::new()),
            shutting_down: Arc::new(AtomicBool::new(false)),
            pump_paused: AtomicBool::new(false),
            background_limit_ms: AtomicI64::new(BACKGROUND_LIMIT_MS),
            exec_paused: AtomicBool::new(exec_paused),
            exec_seats: AtomicUsize::new(exec_seats),
            exec_bash: AtomicBool::new(exec_bash),
            slots: Mutex::new(WorkerSlots::new()),
            running: Mutex::new(std::collections::HashMap::new()),
            session_relinquished: tokio::sync::Notify::new(),
            pump_wakes: AtomicUsize::new(0),
            gate_jobs: Mutex::new(std::collections::HashMap::new()),
            gate_check_results: Mutex::new(std::collections::HashMap::new()),
            changed,
            projects: options.projects.clone(),
            crash_before_relay: AtomicBool::new(false),
            calendar: calendar::CalendarStore::open(options.data_dir.join("calendar.sqlite"))
                .ok()
                .map(Arc::new),
            calendar_events,
            crash_before_wake: AtomicBool::new(false),
            watch_http: std::sync::Mutex::new(None),
            global_pause_since: AtomicI64::new(0),
            trigger_turns: Mutex::new(std::collections::HashMap::new()),
            red_line_checked_at: AtomicI64::new(0),
            red_line_recompute: AtomicBool::new(false),
            red_line_pause_failures: Mutex::new(std::collections::HashMap::new()),
            red_line_settling: Mutex::new(std::collections::HashMap::new()),
        })
    }

    /// 根 WS 转发 task-changed 用。
    pub(crate) fn subscribe_task_changed(&self) -> broadcast::Receiver<String> {
        self.changed.subscribe()
    }

    /// 项目库变了也走 task-changed，让页面重读项目 store；空 id 表示不是某个任务。
    pub(crate) fn notify_projects_changed(&self) {
        drop(self.changed.send(String::new()));
    }

    /// 执行默认（变黄/变红阈值、变色、提醒开关）改了：给受影响的总任务发 task-changed，
    /// 现在页/工作页右栏/图页头部/任务对话头部/Kind 任务卡一起跟着变（D175）。
    /// 受影响 = 总任务有线、没取消/没关闭，且至少一项没被这一件单独改过。
    pub(crate) fn notify_exec_defaults_changed(&self, keys: &[&str]) {
        let Ok(all) = self.store.all_tasks() else {
            return;
        };
        for root in all.iter().filter(|task| {
            task.parent.is_none() && task.red_line.has_line() && task.cancelled.is_none()
        }) {
            let line = &root.red_line;
            let affected = keys.iter().any(|key| match *key {
                "yellowPct" => line.yellow_pct.is_none(),
                "redPct" => line.red_pct.is_none(),
                "color" => line.color.is_none(),
                "notify" => line.notify.is_none(),
                _ => false,
            });
            if !affected {
                continue;
            }
            if self
                .store
                .stage(&root.id)
                .is_ok_and(|stage| stage == tasks::Stage::Closed)
            {
                continue;
            }
            self.notify_changed(&root.id);
        }
    }

    /// 任务库（测试和诊断读同一份事实）。
    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    /// 在任务对话里说一句：记输入、排 delivery 和 notice，然后叫醒效果泵。
    pub(crate) async fn say_task(
        &self,
        request: TaskSayRequest,
    ) -> Result<TaskSayResponse, ServiceError> {
        // 附件和 Kind 对话共用仓库与校验：先按 id 读回只读副本，错就按同一套错误码返回。
        let mut attachments = Vec::with_capacity(request.attachments.len());
        for attachment in &request.attachments {
            tools::attachments::read(&self.data_dir, &attachment.id).map_err(attachment_error)?;
            attachments.push(InputAttachment {
                id: attachment.id.clone(),
                name: attachment.name.clone(),
                bytes: attachment.bytes,
            });
        }
        let id = TaskId::from(request.task_id);
        let outcome = self
            .store
            .say_input(
                &id,
                NewInput {
                    text: request.text,
                    pastes: request.pastes,
                    attachments,
                    object_refs: request
                        .object_refs
                        .into_iter()
                        .map(|object| tasks::InputObjectRef {
                            kind: object.kind,
                            id: object.id,
                            title: object.title,
                            version: object.version,
                            task_id: object.task_id,
                        })
                        .collect(),
                    quotes: request
                        .quotes
                        .into_iter()
                        .map(|quote| tasks::InputQuote {
                            text: quote.text,
                            source: quote.source.map(|source| tasks::InputObjectRef {
                                kind: source.kind,
                                id: source.id,
                                title: source.title,
                                version: source.version,
                                task_id: source.task_id,
                            }),
                        })
                        .collect(),
                },
                Self::now(),
            )
            .map_err(|error| match error {
                TaskError::EmptyInput => ServiceError::MessageEmpty,
                TaskError::Cancelled => {
                    ServiceError::TaskUnavailable(tasks::CANCELLED_MESSAGE.to_owned())
                }
                other => ServiceError::TaskUnavailable(format!("这句话没记进任务库：{other}")),
            })?;
        self.wake();
        Ok(TaskSayResponse {
            input_id: outcome.input_id.as_str().to_owned(),
            new_attempt: outcome.new_attempt.map(|attempt| attempt.0),
        })
    }

    /// 用户接受一张结果卡：只接受这张卡指向的、当前要求版本的 ready 报告。
    ///
    /// 返回接受记录；重复接受由 store 保证返回同一条。错误文字直接给卡片看。
    pub(crate) fn accept_result(
        &self,
        task_id: &str,
        report_id: &str,
    ) -> Result<Acceptance, String> {
        let id = TaskId::from(task_id);
        let report = ReportId::from(report_id);
        // 校验顺序、回原因和幂等都由 store 一个事务做（T054）：
        // 找不到/非 ready、门任务、不是最新、版本旧、门没判通过各回各的原因。
        let acceptance = self
            .store
            .accept(&id, &report, Self::now())
            .map_err(|error| error.to_string())?;
        Ok(acceptance)
    }

    /// 接续入口的红线守卫：所属总任务仍在到线暂停时，没有有效接续许可就不开新工作。
    ///
    /// 只沿任务库里的实际父链找根；父链读失败、不存在或成环都拒绝，不拿展示用的根兜底。
    /// 本次运行里写失败的同一次暂停请求按根归属，和已保存的暂停一样挡接续。
    fn red_line_continue_rejection(&self, task: &tasks::Task) -> Result<(), String> {
        // 与开新 Attempt 同一条共享准入：真实父链任一行暂停或本轮写失败都拒绝；
        // 失败表锁在返回前已释放，再按既有口径读原因。
        match self.admission_root(&task.id) {
            Ok(_) => Ok(()),
            Err(TaskError::RedLineAdmissionClosed { root }) => {
                Err(self.red_line_admission_reason(&TaskId::from(root)))
            }
            Err(TaskError::ParentChainCycle { .. }) => {
                Err("任务所属总任务的父链成环，不能接着做".to_owned())
            }
            Err(TaskError::TaskNotFound(_)) => Err("任务所属总任务读不出来，不能接着做".to_owned()),
            Err(error) => Err(format!("任务所属总任务读不出来，不能接着做：{error}")),
        }
    }

    /// T053：Kind 让任务在原要求里接着做（用户判了需修正 / 最近报告卡住失败等）。
    ///
    /// 同一 Task、原会话、新 Attempt；不改要求、不改写集、不开 bash。
    pub(crate) async fn continue_task(
        self: &Arc<Self>,
        request: TaskContinueRequest,
        note_from_user: bool,
    ) -> Result<TaskContinueResponse, String> {
        let task_id = TaskId::from(request.task_id.as_str());
        let task = self
            .store
            .task(&task_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("找不到这个任务：{}", request.task_id))?;
        if let Some(reason) = task.cancelled_message() {
            return Err(reason.to_owned());
        }
        if let Some(reason) = Self::trigger_task_rejection(&task) {
            return Err(reason);
        }
        if task.is_graph_root() {
            return Err("总任务没有执行承载，不能接着做".to_owned());
        }
        self.red_line_continue_rejection(&task)?;
        if task
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_none())
        {
            return Err("这个任务还在跑；等这一轮结束再让它接着做".to_owned());
        }
        let cause = if let Some(cycle) = self.calendar_cycle_continue_cause(&task)? {
            cycle
        } else {
            self.continue_cause(&task)?
        };
        let package =
            self.continue_package(&task, &cause, request.note.as_deref(), note_from_user)?;
        let Some(attempt) = task.latest_attempt().cloned() else {
            return Err("这个任务还没开跑，不能接着做".to_owned());
        };
        // 指定模型晚一步用不了时，最新 Attempt 只记了缺项、没开成会话；
        // 改好后接着做要回到更早那条原会话，不要求重新派发。
        let resume_attempt = if attempt.end == Some(AttemptEnd::NotOpened) {
            match task.latest_conversation_attempt().cloned() {
                Some(earlier) => earlier,
                None => {
                    return Err("上一次 Attempt 没开成会话，接不上；任务要重新派发".to_owned());
                }
            }
        } else {
            attempt.clone()
        };
        // 真在等用量时，效果留到会话/席位确认打开之后再删：打不开就原样等着。
        let waiting_usage = self.truly_waiting_usage(&task).then_some(attempt.id);
        // T053：按上游当前可放行报告交接（需重评时拿到的是新结果）。
        let handoffs = self
            .store
            .current_handoffs(&task)
            .map_err(|error| error.to_string())?;
        let trigger = AttemptTrigger::KindContinue {
            cause,
            note: request.note.clone(),
        };
        let opened = match self
            .open_resume(&task, &resume_attempt, trigger, SlotKind::Person, handoffs)
            .await
        {
            Ok(opened) => opened,
            Err(ResumeBlock::Later) => {
                return Err("现在接不上这个任务（没有空位或会话还在收尾），稍后再试一次".to_owned());
            }
            Err(ResumeBlock::AlreadyStarted) => return Err("已经接着做了".to_owned()),
            Err(ResumeBlock::AdmissionClosed(reason)) => return Err(reason),
            Err(ResumeBlock::PackageMissing) => {
                return Err("任务包缺了东西，接不上；看任务里的缺项".to_owned());
            }
            Err(ResumeBlock::NoSession(reason)) => return Err(reason),
        };
        let request_id = format!("continue:{}:{}", task.id, opened.attempt_id);
        let sent = opened
            .host
            .send_message_guarded(
                &request_id,
                UserMessage::text(package).as_program("follow-up"),
                DeliveryMode::FollowUp,
                || self.task_send_permit(&task.id, opened.attempt_id, &opened.host),
            )
            .await;
        if let Err(error) = &sent
            && matches!(
                error,
                ServiceError::Agent(agent::AgentError::SendAdmissionClosed { .. })
            )
        {
            // 真同步准入拒绝：说明没有提交；只收本次新开、还没派送的 Attempt/宿主/预约，
            // 原 Deferred 和用量效果留给撤销暂停后的原路径。
            self.discard_send_rejected_attempt(&task.id, &opened.host, opened.attempt_id)
                .await;
            return Err(format!(
                "接着做的说明没送进任务会话：{}",
                self.send_admission_reason(&task.id, error)
            ));
        }
        // 普通成功与 I/O 失败照旧在会话/席位确认打开后再删提前继续的用量效果。
        if let Some(attempt_id) = waiting_usage {
            best_effort(
                "提前继续后删用量效果",
                self.store.clear_usage_wait_for(&task.id, attempt_id),
            );
        }
        if let Err(error) = sent {
            opened.host.shutdown().await;
            self.forget_running(opened.host.agent().id().as_str());
            best_effort(
                "接着做的 Attempt 没收尾",
                self.store.end_attempt(
                    &task.id,
                    opened.attempt_id,
                    Self::now(),
                    AttemptEnd::NotOpened,
                ),
            );
            self.release_seat(task.id.as_str());
            return Err(format!("接着做的说明没送进任务会话：{error}"));
        }
        self.wake();
        Ok(TaskContinueResponse {
            attempt_id: opened.attempt_id.0,
        })
    }

    /// T053：认 task_continue 的原因（当前候选需修正 → 最近报告卡住/失败/等报告）。
    fn continue_cause(&self, task: &Task) -> Result<ContinueCause, String> {
        if let Some(gate) = self
            .store
            .guarding_gate(&task.id)
            .map_err(|error| error.to_string())?
            && let Some(latest) = task.latest_report()
            && let Some(verdict) = gate.verdicts.iter().rev().find(|verdict| {
                verdict.candidate.report_id == latest.id
                    && verdict.conclusion == GateConclusion::NeedsFix
            })
        {
            return Ok(ContinueCause::GateNeedsFix {
                gate_report: verdict.gate_report.clone(),
                candidate: verdict.candidate.clone(),
            });
        }
        // T053：上游有新可放行结果 → 需重评（D95）。
        if self
            .store
            .needs_reevaluation(&task.id)
            .map_err(|error| error.to_string())?
            && let Some(upstream_report) = self.reevaluation_report(task)?
        {
            return Ok(ContinueCause::UpstreamChanged { upstream_report });
        }
        if let Some(report) = task.latest_report()
            && matches!(
                report.state,
                ReportState::Blocked | ReportState::Failed | ReportState::Waiting
            )
        {
            return Ok(ContinueCause::AfterReport {
                report: report.id.clone(),
            });
        }
        Err("没找到让它接着做的事实：用户还没判需修正，最近报告也不是卡住/失败/等报告，上游也没有新结果".to_owned())
    }

    /// T053：需重评时，第一条和当前可放行报告不一致的上游报告 id。
    fn reevaluation_report(&self, task: &Task) -> Result<Option<ReportId>, String> {
        let Some(attempt) = task.latest_attempt() else {
            return Ok(None);
        };
        for (index, need) in task.needs.iter().enumerate() {
            let Some(current) = self
                .store
                .releasable_report(&need.from)
                .map_err(|error| error.to_string())?
            else {
                continue;
            };
            match attempt.handoffs.get(index) {
                Some(handoff) if handoff.report_id == current.id => {}
                _ => return Ok(Some(current.id)),
            }
        }
        Ok(None)
    }

    /// T053：接着做的任务包说明（需修正时带用户原话和核查发现）。
    fn continue_package(
        &self,
        task: &Task,
        cause: &ContinueCause,
        note: Option<&str>,
        note_from_user: bool,
    ) -> Result<String, String> {
        // 页面「接着改」带来的 note 是用户原话；Kind 的 task_continue 工具带的是它自己的转述。
        let note_label = if note_from_user {
            "用户原话"
        } else {
            "Kind 的说明"
        };
        let mut lines = self.version_quote_lines(task);
        let has_quotes = !lines.is_empty();
        if has_quotes {
            lines.push(String::new());
        }
        let requirement_label = if has_quotes {
            "Kind 的理解（不是用户原话）"
        } else {
            "原要求不变"
        };
        match cause {
            ContinueCause::GateNeedsFix { gate_report, .. } => {
                lines.push("你要按这个改。".to_owned());
                lines.push(format!("{requirement_label}：{}", task.requirement));
                if let Some(note) = self.latest_kind_note(task) {
                    lines.push(format!("Kind 的补充（不算用户要求）：{note}"));
                }
                if let Some(note) = note.filter(|note| !note.trim().is_empty()) {
                    lines.push(format!("{note_label}：{note}"));
                }
                if let Some(gate) = self
                    .store
                    .guarding_gate(&task.id)
                    .map_err(|error| error.to_string())?
                    && let Some(report) =
                        gate.reports.iter().find(|report| &report.id == gate_report)
                {
                    lines.push(format!("核查发现：{}", report.summary));
                }
                match task.effective_write_scope() {
                    Some(scope) => lines.push(format!("写集不变：{}", scope.display())),
                    None => lines.push("写集不变：只读".to_owned()),
                }
                lines
                    .push("改完用 task_report 上报；核查会自动重跑，结果仍然由用户判。".to_owned());
            }
            ContinueCause::UpstreamChanged { upstream_report } => {
                lines.push("上游有新结果，按新结果核对。".to_owned());
                lines.push(format!("{requirement_label}：{}", task.requirement));
                if let Some(note) = self.latest_kind_note(task) {
                    lines.push(format!("Kind 的补充（不算用户要求）：{note}"));
                }
                for need in &task.needs {
                    let Ok(Some(upstream)) = self.store.task(&need.from) else {
                        continue;
                    };
                    let Ok(Some(current)) = self.store.releasable_report(&need.from) else {
                        continue;
                    };
                    if &current.id == upstream_report {
                        lines.push(format!(
                            "上游结果（{}）：{}",
                            upstream.title, current.summary
                        ));
                        break;
                    }
                }
                match task.effective_write_scope() {
                    Some(scope) => lines.push(format!("写集不变：{}", scope.display())),
                    None => lines.push("写集不变：只读".to_owned()),
                }
                lines.push("核对完用 task_report 上报。".to_owned());
            }
            ContinueCause::CycleDue { appointment_id, .. } => {
                lines.push("循环约定到点：这一轮报回是约定叫的，接着做下一轮。".to_owned());
                lines.push(format!("{requirement_label}：{}", task.requirement));
                if let Some(note) = self.latest_kind_note(task) {
                    lines.push(format!("Kind 的补充（不算用户要求）：{note}"));
                }
                if let Some(note) = note.filter(|note| !note.trim().is_empty()) {
                    lines.push(format!("{note_label}：{note}"));
                }
                if let Some(report) = task.latest_report() {
                    lines.push(format!("上一轮报告：{}", report.summary));
                }
                lines.push(format!("约定：{appointment_id}"));
                match task.effective_write_scope() {
                    Some(scope) => lines.push(format!("写集不变：{}", scope.display())),
                    None => lines.push("写集不变：只读".to_owned()),
                }
                lines.push("做完用 task_report 上报。".to_owned());
            }
            ContinueCause::AfterReport { report } => {
                let (state, summary) = task
                    .reports
                    .iter()
                    .find(|report_now| &report_now.id == report)
                    .map(|report_now| {
                        (
                            report_state_key(report_now.state).to_owned(),
                            report_now.summary.clone(),
                        )
                    })
                    .unwrap_or_else(|| ("unknown".to_owned(), String::new()));
                lines.push("接着做：上一次没交出可用的结果。".to_owned());
                if let Some(note) = note.filter(|note| !note.trim().is_empty()) {
                    lines.push(format!("{note_label}：{note}"));
                }
                lines.push(format!("上一次报告（{state}）：{summary}"));
                match task.effective_write_scope() {
                    Some(scope) => lines.push(format!("写集不变：{}", scope.display())),
                    None => lines.push("写集不变：只读".to_owned()),
                }
                lines.push("做完用 task_report 上报。".to_owned());
            }
        }
        let ledger = self.ledger_section(task);
        if !ledger.is_empty() {
            lines.push(String::new());
            lines.push(ledger);
        }
        Ok(lines.join(
            "
",
        ))
    }

    pub(crate) async fn task_read(
        &self,
        request: TaskReadRequest,
    ) -> Result<TaskReadResponse, ServiceError> {
        let task = self.task(&request.task_id)?;
        let header_only = request.view == Some(TaskReadView::Header);
        if header_only && request.before_seq.is_some() {
            return Err(ServiceError::TaskUnavailable(
                "头部投影不翻页：beforeSeq 只在完整读里有意义；去掉 beforeSeq 或去掉 view"
                    .to_owned(),
            ));
        }
        // 事件只从有会话的最近 Attempt 取；页头的报告/在跑/用版看真正的最近 Attempt
        // （没开成会话的缺项 Attempt 也要能把「待安排」和原因显示出来）。
        let latest_attempt = task.latest_attempt().cloned();
        let attempt = latest_attempt
            .clone()
            .filter(|attempt| attempt.conversation.is_some());
        let (all, selected, last_seq) = match &attempt {
            Some(attempt) => {
                let conversation = attempt.conversation.clone().expect("上面筛过");
                let session_id = SessionId::parse(conversation.as_str()).map_err(|error| {
                    ServiceError::TaskUnavailable(format!("任务对话的会话 id 不合法：{error}"))
                })?;
                let snapshot = session::SessionStore::open_read_only(&self.data_dir, &session_id)
                    .map_err(|error| {
                    ServiceError::TaskUnavailable(format!("任务对话打不开：{error}"))
                })?;
                // 头部投影只取真实末序号；事件页和统计在这一形态不组装/不传输。
                let last_seq = snapshot.events().last().map(|event| event.seq).unwrap_or(0);
                if header_only {
                    (Vec::new(), Vec::new(), last_seq)
                } else {
                    let all = snapshot.events().to_vec();
                    let (selected, _) = page_events(&all, request.before_seq, 500, None, None);
                    let events: Vec<ServiceEvent> =
                        selected.iter().map(|event| service_event(event)).collect();
                    (all, events, last_seq)
                }
            }
            None => (Vec::new(), Vec::new(), 0),
        };
        // T051：统计由服务端算（和 Kind status 同一个 session_stats），用任务冻结的模型；
        // 对当前 Attempt 会话的全部事件算，不受分页影响。上下文窗口按冻结连接/模型查，
        // 查不到给 0（页面照旧隐藏占比）。头部投影不组装这份会话统计。
        let stats = if header_only {
            None
        } else {
            // 读面和装配同一份来源：会话日志里这次 Attempt 实际选中的连接/模型
            // （旧任务按角色模型、没有事件时退回任务行）。计价的起点仍用任务行，
            // 让 session_stats 按日志里的 session/model 在对应轮切换；显示用实际值。
            let actual =
                session::last_model_selection(&all).unwrap_or_else(|| session::ModelSelection {
                    connection: task.model.connection.clone(),
                    model: task.model.model.clone(),
                    effort_wanted: task.model.effort_wanted.clone(),
                });
            let stats_from = session::ModelSelection {
                connection: task.model.connection.clone(),
                model: task.model.model.clone(),
                effort_wanted: task.model.effort_wanted.clone(),
            };
            let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
            let context_window = crate::session_select::model_context_window(
                &self.data_dir,
                self.options.identity.as_deref(),
                &actual,
                &self.model_settings,
            )
            .unwrap_or(0);
            let resolution = self.model_settings.resolve_from_keyring(
                &self.data_dir,
                self.options.identity.as_deref(),
                &actual.connection,
                &actual.model,
            );
            let context_used = Self::context_used_of(&all);
            Some(
                match credentials::Keyring::open_read_only(
                    self.data_dir.clone(),
                    self.options.identity.as_deref(),
                )
                .ok()
                {
                    Some(keyring) => {
                        let view = keyring.view();
                        let mut stats = crate::stats::session_stats(
                            &all,
                            &view.connections,
                            &catalog,
                            &stats_from,
                            context_used,
                            context_window,
                        );
                        stats.connection = actual.connection.clone();
                        stats.model = actual.model.clone();
                        stats.effort_wanted = actual.effort_wanted.clone();
                        stats.effort_actual = crate::stats::actual_effort_of(
                            &resolution.reasoning,
                            &actual.effort_wanted,
                        );
                        stats
                    }
                    None => crate::stats::SessionStats {
                        context_used,
                        context_window,
                        connection: actual.connection.clone(),
                        model: actual.model.clone(),
                        effort_wanted: actual.effort_wanted.clone(),
                        ..crate::stats::SessionStats::default()
                    },
                },
            )
        };
        let attempt_id = latest_attempt.as_ref().map(|attempt| attempt.id);
        let latest_report = attempt_id.and_then(|attempt_id| {
            task.reports
                .iter()
                .rev()
                .find(|report| report.attempt_id == attempt_id)
        });
        let report = latest_report.map(|report| TaskReadReport {
            state: task_read_report_state(report.state),
            origin: task_read_report_origin(report.origin),
            summary: report.summary.clone(),
            question: report.question.clone(),
            attempt: report.attempt_id.0,
            checks: report
                .checks
                .iter()
                .map(|check| crate::protocol::TaskReadGateCheck {
                    index: check.index,
                    command: check.command.clone(),
                    kind: check.kind.map(gate_check_kind_key).map(str::to_owned),
                    text: check.text.clone(),
                    passed: check.passed,
                    exit_code: check.exit_code,
                    outcome: gate_check_outcome_key(check.outcome).to_owned(),
                    duration_ms: check.duration_ms,
                    tail: check.tail.clone(),
                    spill: check.spill.clone(),
                })
                .collect(),
        });
        let review = latest_report.is_some_and(|report| is_review_report(&task, report));
        let accepted = latest_report.is_some_and(|report| {
            report.version == task.requirement_version()
                && task.acceptance_for(&report.id).is_some()
        });
        // retained 宿主只表示 backgroundRunning；running 语义不变。
        let background_running =
            attempt_id.is_some_and(|attempt_id| self.background_running(&task.id, attempt_id));
        let running = attempt_id.is_some_and(|attempt_id| {
            self.running_for(&task.id, attempt_id)
                .is_some_and(|running| !running.retained && running.host.agent().is_running())
        });
        let guard_target = task
            .needs
            .first()
            .and_then(|need| self.store.task(&need.from).ok().flatten());
        let gate_view = task.gate.as_ref().map(|gate| {
            let verdict = task
                .latest_report()
                .and_then(|report| task.verdict_for_gate_report(&report.id));
            let verdicts = task
                .verdicts
                .iter()
                .rev()
                .map(|verdict| crate::protocol::TaskReadGateVerdict {
                    candidate_ordinal: guard_target.as_ref().and_then(|guarded| {
                        ready_report_ordinal(guarded, &verdict.candidate.report_id)
                    }),
                    conclusion: match verdict.conclusion {
                        GateConclusion::Pass => "pass",
                        GateConclusion::NeedsFix => "needs_fix",
                        GateConclusion::Undetermined => "undetermined",
                    }
                    .to_owned(),
                    note: verdict.note.clone(),
                    at: verdict.at,
                    judged_by: match verdict.judged_by {
                        tasks::VerdictSource::User => "user",
                        tasks::VerdictSource::Program => "program",
                    }
                    .to_owned(),
                })
                .collect();
            let attempts = task
                .reports
                .iter()
                .rev()
                .map(|report| crate::protocol::TaskReadGateAttempt {
                    attempt: report.attempt_id.0,
                    at: report.at,
                    summary: report.summary.clone(),
                })
                .collect();
            crate::protocol::TaskReadGate {
                commands: gate
                    .commands
                    .iter()
                    .map(|command| crate::protocol::TaskReadGateCommand {
                        command: command.command.clone(),
                        timeout_ms: command.timeout_ms,
                    })
                    .collect(),
                commands_version: gate.commands_version,
                checks: gate.checks.as_ref().map(|checks| {
                    crate::protocol::TaskReadGateChecksView {
                        version: checks.version,
                        requirement_version: checks.requirement_version,
                        frozen_at: checks.frozen_at,
                        versions: checks
                            .versions
                            .iter()
                            .map(|version| crate::protocol::TaskReadGateCheckVersion {
                                version: version.version,
                                requirement_version: version.requirement_version,
                                items: version
                                    .items
                                    .iter()
                                    .map(|item| crate::protocol::TaskReadGateCheckItem {
                                        kind: gate_check_kind_key(item.kind).to_owned(),
                                        text: item.text.clone(),
                                        command: item.command.clone(),
                                    })
                                    .collect(),
                                reason: version.reason.clone(),
                                at: version.at,
                            })
                            .collect(),
                    }
                }),
                judged_by: verdict.map(|verdict| match verdict.judged_by {
                    tasks::VerdictSource::User => "user".to_owned(),
                    tasks::VerdictSource::Program => "program".to_owned(),
                }),
                conclusion: verdict.map(|verdict| match verdict.conclusion {
                    GateConclusion::Pass => "pass".to_owned(),
                    GateConclusion::NeedsFix => "needs_fix".to_owned(),
                    GateConclusion::Undetermined => "undetermined".to_owned(),
                }),
                runs: task
                    .reports
                    .iter()
                    .filter(|report| report.origin == ReportOrigin::Program)
                    .rev()
                    .map(|report| {
                        let verdict = task.verdict_for_gate_report(&report.id);
                        crate::protocol::TaskReadGateRun {
                            attempt: report.attempt_id.0,
                            commands_version: verdict.map_or(0, |verdict| verdict.commands_version),
                            conclusion: match verdict.map(|verdict| verdict.conclusion) {
                                Some(GateConclusion::Pass) => "pass",
                                Some(GateConclusion::NeedsFix) => "needs_fix",
                                Some(GateConclusion::Undetermined) | None => "undetermined",
                            }
                            .to_owned(),
                            at: report.at,
                            checks: task_read_gate_checks(&report.checks),
                        }
                    })
                    .collect(),
                verdicts,
                attempts,
            }
        });

        let (program_running, program_index) = self
            .gate_jobs
            .lock()
            .expect("程序门表锁被毒化")
            .get(task.id.as_str())
            .map(|running| {
                (
                    true,
                    *running
                        .current_index
                        .lock()
                        .expect("程序门当前命令锁被毒化"),
                )
            })
            .unwrap_or((false, None));
        // 头部投影不读账本：空形状表示「这次没请求」，不是「任务没有账本」。
        let ledger = if header_only {
            crate::protocol::TaskReadLedger::default()
        } else {
            let ledger_view = crate::ledger::ledger_for(&self.store, &task)
                .map_err(ServiceError::TaskUnavailable)?;
            crate::protocol::TaskReadLedger {
                constraints: ledger_view
                    .constraints
                    .iter()
                    .map(|constraint| crate::protocol::TaskReadLedgerConstraint {
                        text: constraint.text.clone(),
                        from: constraint.from.clone(),
                    })
                    .collect(),
                notes: ledger_view
                    .rejected
                    .iter()
                    .chain(ledger_view.next.iter())
                    .map(|note| crate::protocol::TaskReadLedgerNote {
                        id: note.id.clone(),
                        kind: match note.kind {
                            tasks::LedgerNoteKind::Rejected => "rejected".to_owned(),
                            tasks::LedgerNoteKind::Next => "next".to_owned(),
                        },
                        text: note.text.clone(),
                        attempt: note.attempt,
                    })
                    .collect(),
                history: ledger_view
                    .history
                    .iter()
                    .map(|note| crate::protocol::TaskReadLedgerHistory {
                        id: note.id.clone(),
                        kind: match note.kind {
                            tasks::LedgerNoteKind::Rejected => "rejected".to_owned(),
                            tasks::LedgerNoteKind::Next => "next".to_owned(),
                        },
                        text: note.text.clone(),
                        attempt: note.attempt,
                        closed_at: note.closed_at,
                        closed_why: note.closed_why.clone(),
                    })
                    .collect(),
            }
        };
        let guarding_gate = if task.is_gate() {
            None
        } else {
            self.store
                .guarding_gate(&task.id)
                .ok()
                .flatten()
                .map(|gate| {
                    let verdict = gate
                        .latest_report()
                        .and_then(|report| gate.verdict_for_gate_report(&report.id));
                    crate::protocol::TaskReadGuardingGate {
                        id: gate.id.as_str().to_owned(),
                        title: gate.title.clone(),
                        program: gate.is_program_gate(),
                        conclusion: verdict.map(|verdict| match verdict.conclusion {
                            GateConclusion::Pass => "pass".to_owned(),
                            GateConclusion::NeedsFix => "needs_fix".to_owned(),
                            GateConclusion::Undetermined => "undetermined".to_owned(),
                        }),
                        commands_version: gate.commands_version(),
                        at: verdict.map(|verdict| verdict.at),
                    }
                })
        };
        // 线、进度、用量都由内核算；子任务只给指回总任务和它自己那份用量。
        let all = self
            .store
            .all_tasks()
            .map_err(|error| ServiceError::TaskUnavailable(error.to_string()))?;
        let settings = crate::settings::load(&self.data_dir);
        let usage_source = crate::red_line::DiskUsage::new(&self.data_dir);
        let root = crate::red_line::root_of(&task, &all);
        let member_refs: Vec<&tasks::Task> = all
            .iter()
            .filter(|candidate| crate::red_line::is_under(candidate, &all, root.id.as_str()))
            .collect();
        let is_line_root = crate::red_line::is_line_root(&task, &all);
        let now = Self::now();
        let progress = if is_line_root {
            crate::red_line::graph_progress(&all, task.id.as_str()).map(|value| {
                crate::protocol::TaskProgressView {
                    done: value.done,
                    total: value.total,
                }
            })
        } else {
            None
        };
        // 已确认且没取消的图在工作页总有一份线事实（没单独设线时给默认值）；
        // 任务对话头部要和工作页同一份表面，不能因为没设线就少这一项。
        let graph_has_line = task.is_graph_root()
            && task.arrangement.as_ref().is_some_and(|arrangement| {
                arrangement.confirmed.is_some() && arrangement.cancelled.is_none()
            });
        let line = (is_line_root && (task.red_line.has_line() || graph_has_line)).then(|| {
            crate::red_line::line_fact(&task, &member_refs, &all, &settings, &usage_source, now)
        });
        let usage_view = crate::red_line::task_usage_view(&task, &member_refs, &all, &usage_source);
        Ok(TaskReadResponse {
            task: TaskReadHeader {
                progress,
                line,
                parent_id: task.parent.as_ref().map(|id| id.as_str().to_owned()),
                parent_title: task
                    .parent
                    .as_ref()
                    .and_then(|id| self.store.task(id).ok().flatten())
                    .map(|parent| parent.title),
                usage: Some(usage_view),
                note: task
                    .note
                    .as_ref()
                    .map(|note| crate::protocol::ObjectNoteView {
                        text: note.text.clone(),
                        written_at: note.written_at,
                    }),
                id: task.id.as_str().to_owned(),
                title: task.title.clone(),
                requirement: task.requirement.clone(),
                requirement_versions: self.requirement_version_views(&task),
                dod: task.dod.clone(),
                cwd: task.cwd.to_string_lossy().into_owned(),
                write_scope: crate::result_cards::write_scope_display(&task),
                bash: task.bash,
                missing: task
                    .missing
                    .iter()
                    .map(|item| item.as_str().to_owned())
                    .collect(),
                rules_version: task
                    .latest_attempt()
                    .and_then(|attempt| attempt.meta.as_ref())
                    .map(|meta| meta.rules_version),
                cancelled_at: task.cancelled.as_ref().map(|cancelled| cancelled.at),
                cancellation: crate::cancellation::view(&task, &all).map(|view| {
                    crate::protocol::TaskCancellationView {
                        state: crate::cancellation::state_key(view.state).to_owned(),
                        message: view.message,
                    }
                }),
                project_id: task.project_id.clone(),
                cwd_source: task.cwd_source.clone(),
                graph_root: task.is_graph_root(),
                graph_member: task.is_graph_root() || task.parent.is_some(),
                role: task
                    .role
                    .as_ref()
                    .map(|role| crate::protocol::TaskRoleView {
                        id: role.role_id.clone(),
                        name: role.name.clone(),
                        // 最近一次接手实际用的那一版；还没开跑时看固定选版。
                        version: task.role_version_in_use(),
                        draft: role.snapshot.is_some(),
                    }),
                flow: task
                    .flow
                    .as_ref()
                    .map(|source| crate::flow_surface::task_flow_view(&self.data_dir, source)),
                flow_result: task.flow_result.as_ref().map(|result| {
                    crate::protocol::TaskFlowResultView {
                        outcome: result.outcome.clone(),
                        reason: result.reason.clone(),
                        at: result.at,
                    }
                }),
                model: task.model.model.clone(),
                model_choice: task.model_sources.as_ref().map(|sources| {
                    crate::protocol::TaskModelChoiceView {
                        connection: task.model.connection.clone(),
                        model: task.model.model.clone(),
                        effort: task.model.effort_wanted.clone(),
                        connection_source: sources.connection.as_str().to_owned(),
                        model_source: sources.model.as_str().to_owned(),
                        effort_source: sources.effort.as_str().to_owned(),
                    }
                }),
                sees_images: {
                    let connection = credentials::Keyring::open_read_only(
                        self.data_dir.clone(),
                        self.options.identity.as_deref(),
                    )
                    .ok()
                    .and_then(|keyring| {
                        keyring
                            .view()
                            .connections
                            .into_iter()
                            .find(|connection| connection.id == task.model.connection)
                    });
                    connection.is_some_and(|connection| {
                        crate::models::supports_images(
                            &self.data_dir,
                            &connection,
                            &task.model.model,
                            &self.model_settings,
                        )
                    })
                },
                tools: self.effective_tool_names(&task),
                attempts: task.runs.iter().map(|run| run.attempts.len() as u64).sum(),
                running,
                background_running,
                stopped: task.is_stopped(),
                interrupted: task.is_interrupted(),
                restart_pending: task.is_interrupted()
                    && self.store.restart_pending(&task.id).map_err(|error| {
                        ServiceError::TaskUnavailable(format!("重启汇报的状态读不出来：{error}"))
                    })?,
                usage_wait: self.task_usage_wait(&task),
                reported_at: latest_report
                    .filter(|report| {
                        matches!(
                            report.state,
                            ReportState::Ready | ReportState::Blocked | ReportState::Failed
                        )
                    })
                    .map(|report| report.at),
                report,
                review,
                accepted,
                gate: gate_view,
                program_running,
                program_index,
                guarding_gate,
            },
            events: selected,
            last_seq,
            stats,
            ledger,
            view: request.view,
        })
    }

    /// 「真在等用量」的唯一判断（审查意图差 2）：任务侧 Deferred 且没被 stops 停掉，
    /// 任务库里到点续跑的 UsageResume 效果还在。红线、usageWait、提前继续都只认它。
    fn truly_waiting_usage(&self, task: &Task) -> bool {
        if !task.is_usage_waiting() {
            return false;
        }
        task.latest_attempt().is_some_and(|attempt| {
            let key = format!("usage-resume:{}:{}", task.id, attempt.id.0);
            matches!(
                self.store
                    .pending_effect(tasks::EffectKind::UsageResume, &key),
                Ok(Some(_))
            )
        })
    }

    /// 到线暂停时要停的成员：真在等用量的那个跳过（D119 不误伤），其余照常停。
    /// 抽出来是为了让「只跳过真等的成员」能单独测（没有真在跑宿主也能验）。
    fn members_to_stop<'a>(&self, members: &[&'a Task]) -> Vec<&'a Task> {
        members
            .iter()
            .copied()
            .filter(|member| !self.truly_waiting_usage(member))
            .collect()
    }

    /// 当前用量等待的只读事实；真在等（见 truly_waiting_usage）且效果载荷读得回才算。
    fn task_usage_wait(&self, task: &Task) -> Option<TaskReadUsageWait> {
        if !self.truly_waiting_usage(task) {
            return None;
        }
        let attempt = task.latest_attempt()?;
        let key = format!("usage-resume:{}:{}", task.id, attempt.id.0);
        match self
            .store
            .pending_effect(tasks::EffectKind::UsageResume, &key)
            .ok()
            .flatten()?
        {
            tasks::EffectPayload::UsageResume {
                resume_at,
                connection,
                ..
            } => Some(TaskReadUsageWait {
                resume_at,
                connection,
            }),
            _ => None,
        }
    }

    /// 任务要求版本给页面的只读视图；子任务/门/里程碑标继承来源=总任务标题。
    fn requirement_version_views(
        &self,
        task: &Task,
    ) -> Vec<crate::protocol::RequirementVersionView> {
        let inherited_from = task.parent.as_ref().and_then(|parent| {
            self.store
                .task(parent)
                .ok()
                .flatten()
                .map(|root| root.title)
        });
        task.versions
            .iter()
            .enumerate()
            .map(|(index, version)| crate::protocol::RequirementVersionView {
                version: u32::try_from(index + 1).unwrap_or(u32::MAX),
                quote: version.quote.clone(),
                kind_note: version.kind_note.clone(),
                inherited_from: inherited_from.clone(),
                quote_source: version.quote_source.as_ref().map(quote_source_text),
            })
            .collect()
    }

    /// 任务聚合：读任务库；找不到/读不出来都带可读原因。
    fn task(&self, task_id: &str) -> Result<Task, ServiceError> {
        self.store
            .task(&TaskId::from(task_id))
            .map_err(|error| ServiceError::TaskUnavailable(format!("任务读不出来：{error}")))?
            .ok_or_else(|| ServiceError::TaskUnavailable(format!("找不到这个任务：{task_id}")))
    }

    /// T051：上下文占用 = 当前 Attempt 日志末尾最近一次 assistant/message 的 prompt 用量
    /// （输入 + 缓存读写）；还没有请求就是 0。
    fn context_used_of(events: &[session::Event]) -> u64 {
        for event in events.iter().rev() {
            if let session::EventKind::AssistantMessage {
                usage: Some(usage), ..
            } = &event.kind
            {
                return usage.input_tokens.unwrap_or(0)
                    + usage.cache_read_input_tokens.unwrap_or(0)
                    + usage.cache_creation_input_tokens.unwrap_or(0);
            }
        }
        0
    }

    /// 监控 WS 打开面：给每个在跑任务一份补齐 + live 订阅；任务事实变化另走 changed。
    /// 掉帧由连接层按任务发 task-changed 让页面重读。
    pub async fn monitor_live(&self, last_seq: u64) -> Result<MonitorLive, ServiceError> {
        let running: Vec<(String, u64, Arc<ServiceHost>)> = self
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .values()
            .filter(|entry| !entry.retained)
            .map(|entry| {
                (
                    entry.task_id.as_str().to_owned(),
                    entry.attempt_id.0,
                    Arc::clone(&entry.host),
                )
            })
            .collect();
        let mut tasks = Vec::with_capacity(running.len());
        for (task_id, attempt_id, host) in running {
            let events = host.subscribe_events();
            let follow = host.follow(FollowRequest { last_seq }).await?;
            tasks.push(MonitorLiveTask {
                task_id,
                attempt_id,
                follow,
                events,
            });
        }
        Ok(MonitorLive {
            tasks,
            changed: self.changed.subscribe(),
        })
    }

    /// 监控消耗快照：按用户时区口径现算全部任务（不缓存，先不建账本）。
    pub(crate) fn monitor_snapshot(
        &self,
        request: crate::protocol::MonitorSnapshotRequest,
        kind_events: &[session::Event],
    ) -> Result<crate::protocol::MonitorSnapshotResponse, ServiceError> {
        let project_labels = self
            .projects
            .as_ref()
            .and_then(|store| store.list().ok())
            .map(|projects| {
                projects
                    .into_iter()
                    .map(|project| (project.id, project.name))
                    .collect()
            })
            .unwrap_or_default();
        crate::monitor_facts::snapshot(
            &self.store,
            &self.data_dir,
            request.range,
            &request.timezone,
            &project_labels,
            &self.running_tasks(),
            &self.running_request_times(),
            self.exec_seats.load(Ordering::SeqCst) as u64,
            kind_events,
            &self.model_settings,
        )
    }

    /// 监控诊断：一个任务的 Attempt/五块/todo/事件。
    pub(crate) fn monitor_task(
        &self,
        request: crate::protocol::MonitorTaskRequest,
    ) -> Result<crate::protocol::MonitorTaskResponse, ServiceError> {
        let running = {
            let task_id = request.task_id.clone();
            self.running_tasks().iter().any(|id| id == &task_id)
        };
        crate::monitor_facts::task(&self.store, &self.data_dir, request, running)
    }

    /// ops state：ops state 的任务段——只读现有内存状态，不新加追踪。
    pub(crate) fn ops_state(&self) -> serde_json::Value {
        let mut running_tasks = Vec::new();
        let mut processes = Vec::new();
        let mut running_keys = Vec::new();
        {
            let running = self.running.lock().expect("thinagent 表锁被毒化");
            for entry in running.values() {
                running_keys.push(entry.task_id.as_str().to_owned());
                let task = self.store.task(&entry.task_id).ok().flatten();
                let attempt = task
                    .as_ref()
                    .and_then(|task| task.attempt(entry.attempt_id));
                let step = entry.host.agent().current_step();
                running_tasks.push(serde_json::json!({
                    "taskId": entry.task_id.as_str(),
                    "title": task.as_ref().map(|task| task.title.clone()),
                    "attemptId": entry.attempt_id.0,
                    "sessionId": entry.host.agent().id().as_str(),
                    "startedAt": attempt.map(|attempt| attempt.started_at),
                    "currentTurn": step.map(|(turn, _)| turn),
                    "currentStep": step.map(|(_, step)| step),
                    "running": entry.host.agent().is_running(),
                    "retained": entry.retained,
                }));
                for job in entry.host.agent().running_jobs() {
                    processes.push(serde_json::json!({
                        "kind": job.kind,
                        "jobId": job.id,
                        "pid": job.pid,
                        "command": job.command,
                        "startedAt": job.started_at,
                        "taskId": entry.task_id.as_str(),
                        "sessionId": entry.host.agent().id().as_str(),
                    }));
                }
            }
        }
        running_tasks.sort_by_key(|task| task["startedAt"].as_i64());
        processes.sort_by_key(|process| process["startedAt"].as_i64());
        let (used, starting) = {
            let slots = self.slots.lock().expect("席位表锁被毒化");
            (slots.used(&running_keys), slots.starting())
        };
        let next_wake = self
            .calendar
            .as_ref()
            .and_then(|calendar| calendar.next_wake_at().ok().flatten());
        serde_json::json!({
            "runningTasks": running_tasks,
            "seats": {
                "used": used,
                "max": self.exec_seats.load(Ordering::SeqCst),
                "starting": starting.clone(),
            },
            "queue": starting,
            "timers": {
                "calendarNextWakeAt": next_wake,
                "redLineNextDeadlineAt": self.next_red_line_deadline(),
            },
            "processes": processes,
        })
    }

    /// `/ws?task=` 的打开面：补齐 `lastSeq` 之后的日志；任务还在跑时带上 live 订阅。
    ///
    /// 先订阅、再 follow：补齐和 live 之间不留缝；同一段事件由调用方按 seq 去重。
    /// 任务不在「在跑」表里（终态收尾 / 未开跑）时只读补齐，不出 live 帧。
    pub async fn task_stream(
        &self,
        task_id: &str,
        last_seq: u64,
    ) -> Result<TaskStream, ServiceError> {
        let task = self.task(task_id)?;
        // T051：还没开跑的任务没有会话：只回空补齐、不出 live 帧。
        let empty = || TaskStream {
            session_id: String::new(),
            follow: FollowResponse {
                events: Vec::new(),
                last_seq,
            },
            live: None,
            changed: self.changed.subscribe(),
        };
        let Some(attempt) = task.latest_attempt() else {
            return Ok(empty());
        };
        let Some(conversation) = attempt.conversation.clone() else {
            return Ok(empty());
        };
        let attempt = attempt.id;
        let session_id = SessionId::parse(conversation.as_str()).map_err(|error| {
            ServiceError::TaskUnavailable(format!("任务对话的会话 id 不合法：{error}"))
        })?;
        if let Some(running) = self.running_for(&task.id, attempt) {
            let host = running.host;
            let events = host.subscribe_events();
            let agent_events = host.subscribe_agent_events();
            let follow = host.follow(FollowRequest { last_seq }).await?;
            return Ok(TaskStream {
                session_id: conversation.as_str().to_owned(),
                follow,
                live: Some(TaskLive {
                    host,
                    events,
                    agent_events,
                }),
                changed: self.changed.subscribe(),
            });
        }
        let snapshot = session::SessionStore::open_read_only(&self.data_dir, &session_id)
            .map_err(|error| ServiceError::TaskUnavailable(format!("任务对话打不开：{error}")))?;
        let events: Vec<ServiceEvent> = snapshot
            .events()
            .iter()
            .filter(|event| event.seq > last_seq)
            .map(service_event)
            .collect();
        let end = events.last().map(|event| event.seq).unwrap_or(last_seq);
        Ok(TaskStream {
            session_id: conversation.as_str().to_owned(),
            follow: FollowResponse {
                events,
                last_seq: end,
            },
            live: None,
            changed: self.changed.subscribe(),
        })
    }

    /// 启动扫描：效果循环开始之前收掉上次启动留下的 Attempt，并排 restart（T029）。
    pub(crate) fn scan_at_boot(&self, boot_id: &BootId) -> Result<BootScan, TaskError> {
        self.store.scan_at_boot(boot_id, Self::now())
    }

    /// 启动复核：先按 E3a 把已持久、带非空 requestId、尚无 result 的无父红根暂停
    /// 记为未确认；再按当前生效硬线和真实用量补一次当前到线请求。只读现存的根任务行，
    /// 不补造 owner 结果，也不把启动扫描或活表当终态。
    ///
    /// 已存结果和旧的无 requestId 行跳过；这里不重试旧执行，也不另发暂停操作。新请求
    /// 提交后没有旧 owner 可代签，按 E3a 同一原因写未确认；请求或结果本身落库失败时只
    /// 保留原要求和诊断，读面仍按对应运行期失败事实显示未确认，不打开准入。
    pub(crate) fn recheck_red_line_pauses_at_startup(&self) {
        let all = match self.store.all_tasks() {
            Ok(tasks) => tasks,
            Err(error) => {
                eprintln!("服务启动复核到线暂停读任务库失败：{error}");
                return;
            }
        };
        let settings = crate::settings::load(&self.data_dir);
        let usage = crate::red_line::DiskUsage::new(&self.data_dir);
        let now = Self::now();
        for task in all
            .iter()
            .filter(|task| task.parent.is_none() && task.cancelled.is_none())
        {
            if let Some(pause) = task.red_line.paused.as_ref() {
                let Some(request_id) = pause
                    .request_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|request_id| !request_id.is_empty())
                else {
                    continue;
                };
                if pause.result.is_some() {
                    continue;
                }
                self.save_red_line_pause_result(
                    &task.id,
                    request_id,
                    &pause.cause,
                    pause.at,
                    Self::startup_red_line_unconfirmed_result(),
                );
                continue;
            }
            if !task.red_line.has_line() || task.red_line.resumed_at.is_some() {
                continue;
            }
            if self
                .store
                .stage(&task.id)
                .is_ok_and(|stage| stage == tasks::Stage::Closed)
            {
                continue;
            }
            let members: Vec<&tasks::Task> = all
                .iter()
                .filter(|candidate| crate::red_line::is_under(candidate, &all, task.id.as_str()))
                .collect();
            let line = crate::red_line::effective_line(task, &settings);
            let used = crate::red_line::root_usage(&members, &usage);
            let Some(cause) = crate::red_line::pause_cause(&line, used, now) else {
                continue;
            };
            let request_id = uuid::Uuid::new_v4().to_string();
            let request_blocked = {
                let failures = self
                    .red_line_pause_failures
                    .lock()
                    .expect("到线暂停失败表锁被毒化");
                failures.get(task.id.as_str()).is_some_and(|failure| {
                    failure.kind == crate::work::RedLinePauseFailureKind::RequestWrite
                })
            };
            if request_blocked {
                continue;
            }
            match self.store.request_red_line_pause(
                &task.id,
                cause,
                line.cost_limit_cents,
                line.deadline_at,
                &request_id,
                now,
            ) {
                Ok(Some(pause)) => {
                    let Some(request_id) = pause
                        .request_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|request_id| !request_id.is_empty())
                    else {
                        continue;
                    };
                    self.save_red_line_pause_result(
                        &task.id,
                        request_id,
                        &pause.cause,
                        pause.at,
                        Self::startup_red_line_unconfirmed_result(),
                    );
                }
                Ok(None) => {}
                Err(error) => {
                    let failure = RedLinePauseFailure {
                        kind: crate::work::RedLinePauseFailureKind::RequestWrite,
                        cause: cause.to_owned(),
                        at: now,
                        request_id,
                    };
                    let message = format!(
                        "到线暂停请求没写进任务库：原因 {}，时刻 {}，请求 {}，错误 {error}",
                        failure.cause, failure.at, failure.request_id
                    );
                    eprintln!("{message}");
                    self.red_line_pause_failures
                        .lock()
                        .expect("到线暂停失败表锁被毒化")
                        .insert(task.id.as_str().to_owned(), failure);
                    self.notify_changed(&task.id);
                }
            }
        }
    }

    /// 到线暂停结果的唯一写入收口：沿用 Store 的 requestId 条件写。
    ///
    /// 只有 `Ok(Some(_))` 表示这次结果已落库，Store 已发原 task-changed；
    /// `Ok(None)` 只表示同次条件未命中（请求已变或已有结果），不是成功落库，
    /// 不补结果也不补通知。写失败按原请求 id/cause/at 发布本次运行的失败事实，
    /// 供 Work/Kind 读到同一未确认，再走原通知通道；失败表锁只在发布时短拿，
    /// 不跨 Store 写，也不在锁里 await。
    fn save_red_line_pause_result(
        &self,
        root: &TaskId,
        request_id: &str,
        cause: &str,
        at: i64,
        result: RedLinePauseResult,
    ) {
        match self
            .store
            .record_red_line_pause_result(root, request_id, result)
        {
            Ok(Some(_)) => {}
            Ok(None) => {}
            Err(error) => {
                eprintln!("到线暂停结果没写进任务库：根 {root}，请求 {request_id}，错误 {error}");
                let failure = RedLinePauseFailure {
                    kind: crate::work::RedLinePauseFailureKind::ResultWrite,
                    cause: cause.to_owned(),
                    at,
                    request_id: request_id.to_owned(),
                };
                self.red_line_pause_failures
                    .lock()
                    .expect("到线暂停失败表锁被毒化")
                    .insert(root.as_str().to_owned(), failure);
                self.notify_changed(root);
            }
        }
    }

    /// 进入原 owner 收尾时登记本次请求的短生命周期 settling，并走既有 task-changed。
    ///
    /// 只有 `check_red_lines` 在确实持有原 Attempt 的在办宿主/保留后台/检查、即将调用
    /// 原停止入口时才调用；只写请求、只走通用停止入口或从未启动都不登记。guard 在
    /// 本次根处理结束（完成、结果写失败或异常退出）时只清同一 requestId。
    fn begin_red_line_settling(&self, root: &TaskId, request_id: &str) -> RedLineSettlingGuard<'_> {
        self.red_line_settling
            .lock()
            .expect("到线收束表锁被毒化")
            .insert(root.as_str().to_owned(), request_id.to_owned());
        self.notify_changed(root);
        RedLineSettlingGuard {
            runtime: self,
            root: root.as_str().to_owned(),
            request_id: request_id.to_owned(),
        }
    }

    /// 原资源 owner 已拿住并即将进入原停止入口时，为同一请求登记一次收束生命周期。
    ///
    /// 同一根只留一个 guard：第一次实际持有原 Arc 的停止入口负责登记，后面的原 owner
    /// 不再替换 guard（替换会先 Drop 掉同一 requestId 的旧 guard，把登记清掉）。
    fn note_red_line_settling<'a>(
        &'a self,
        settling: &mut Option<RedLineSettlingGuard<'a>>,
        root: &TaskId,
        request_id: Option<&str>,
    ) {
        if settling.is_none()
            && let Some(request_id) = request_id
        {
            *settling = Some(self.begin_red_line_settling(root, request_id));
        }
    }

    /// 启动复核到已存/新写的未结暂停时，当前 runtime 看不到旧 owner 的正式结果。
    fn startup_red_line_unconfirmed_result() -> RedLinePauseResult {
        RedLinePauseResult {
            outcome: RedLinePauseOutcome::FailedToSettle,
            reason: STARTUP_RED_LINE_UNCONFIRMED_REASON.to_owned(),
            resources: Vec::new(),
            hosts: Vec::new(),
            gates: Vec::new(),
            milestones: Vec::new(),
        }
    }

    /// 测试用：暂停整个效果泵（launch/relay 都不跑）。
    #[doc(hidden)]
    pub fn set_pump_paused(&self, paused: bool) {
        self.pump_paused.store(paused, Ordering::SeqCst);
        self.wake();
    }

    /// T057：给程序门排一次 launch（已授权过，不再出卡）。
    pub(crate) fn queue_launch(&self, task_id: &TaskId) -> Result<(), String> {
        self.store
            .enqueue_effect(
                EffectPayload::Launch {
                    task_id: task_id.clone(),
                },
                Self::now(),
            )
            .map_err(|error| error.to_string())?;
        self.wake();
        Ok(())
    }

    /// 当前全局暂停（D64）；做梦的自动时机据此让路。
    pub(crate) fn exec_paused(&self) -> bool {
        self.exec_paused.load(Ordering::SeqCst)
    }

    /// 全局暂停的闸门：RootHost 先写设置文件，再改这里的内存值。
    ///
    /// 只挡 launch 准入；relay/notice 照送。排队的效果留在库里，开闸后按原顺序领取。
    /// 到点送 Kind 前，幂等建一条只读触发任务（不排 launch、不开 Attempt）。
    fn trigger_task_for_run(
        &self,
        appointment: &calendar::Appointment,
        run: &calendar::Run,
        conversation: &str,
    ) -> Result<Task, String> {
        let selection = self
            .selection
            .lock()
            .expect("selection 锁被毒化")
            .clone()
            .ok_or_else(|| "还没有可用的模型选择，不能建触发任务".to_owned())?;
        // 约定写明了触发任务用哪个模型就照那一份（不换回 Kind）；没写才用
        // 派的那一刻 Kind 的选择。
        let (model, model_sources) = match appointment.model.as_ref() {
            Some(model) => (
                ModelChoice {
                    connection: model.connection.clone(),
                    model: model.model.clone(),
                    effort_wanted: model
                        .effort
                        .clone()
                        .unwrap_or_else(|| selection.effort_wanted.clone()),
                },
                tasks::ModelSources {
                    connection: tasks::ModelSource::Specified,
                    model: tasks::ModelSource::Specified,
                    effort: if model.effort.is_some() {
                        tasks::ModelSource::Specified
                    } else {
                        tasks::ModelSource::Kind
                    },
                },
            ),
            None => (
                ModelChoice {
                    connection: selection.connection,
                    model: selection.model,
                    effort_wanted: selection.effort_wanted,
                },
                tasks::ModelSources {
                    connection: tasks::ModelSource::Kind,
                    model: tasks::ModelSource::Kind,
                    effort: tasks::ModelSource::Kind,
                },
            ),
        };
        let draft = NewTask {
            project_id: None,
            cwd_source: None,
            quote: None,
            quote_source: None,
            kind_note: None,
            authorized: None,
            title: appointment.title.clone(),
            requirement: appointment.condition.clone(),
            dod: "到点办完".to_owned(),
            cwd: self.options.cwd.clone(),
            conversation: ConversationId::new(conversation),
            model,
            tools: Vec::new(),
            flow: None,
        };
        let key = format!("appointment-run:{}", run.id);
        let (task, _created) = self
            .store
            .create_trigger_task_once(draft, &key, Self::now())
            .map_err(|error| error.to_string())?;
        if let Err(error) = self
            .store
            .set_model_sources_if_absent(&task.id, &model_sources)
        {
            eprintln!("触发任务 {} 的模型来源没写进库：{error}", task.id);
        }
        let origin = AppointmentOrigin {
            appointment_id: appointment.id.clone(),
            run_id: run.id,
            role: AppointmentRole::Trigger,
        };
        self.store
            .set_origin(&task.id, origin)
            .map_err(|error| error.to_string())?;
        Ok(task)
    }

    /// 记住这次 wake 落在根会话的哪一轮；dispatched 只按这条记录认。
    fn remember_trigger_turn(
        &self,
        conversation: &str,
        turn: u64,
        appointment_id: &str,
        run_id: i64,
    ) {
        self.trigger_turns
            .lock()
            .expect("trigger turns 锁被毒化")
            .insert(
                (conversation.to_owned(), turn),
                AppointmentOrigin {
                    appointment_id: appointment_id.to_owned(),
                    run_id,
                    role: AppointmentRole::Trigger,
                },
            );
    }

    /// 当前根会话最新的轮号（会话日志事实；没有就给 None）。
    fn current_root_turn(&self, conversation: &str) -> Option<u64> {
        let session_id = SessionId::parse(conversation).ok()?;
        let snapshot = session::SessionStore::open_read_only(&self.data_dir, &session_id).ok()?;
        snapshot
            .events()
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                session::EventKind::TurnStart { turn } => Some(*turn),
                _ => None,
            })
    }

    /// 当前这一轮若由 appointment-wake 开，返回那次的约定/运行来源。
    fn dispatched_origin(&self, conversation: &str) -> Option<AppointmentOrigin> {
        let turn = self.current_root_turn(conversation)?;
        self.trigger_turns
            .lock()
            .expect("trigger turns 锁被毒化")
            .get(&(conversation.to_owned(), turn))
            .cloned()
            .map(|origin| AppointmentOrigin {
                role: AppointmentRole::Dispatched,
                ..origin
            })
    }

    /// 把新派出/建图的任务标成 dispatched（图的根和子任务都带）。
    fn mark_dispatched(&self, conversation: &str, task: &Task) {
        let Some(origin) = self.dispatched_origin(conversation) else {
            return;
        };
        best_effort(
            "派出的任务没写来源",
            self.store.set_origin(&task.id, origin.clone()),
        );
        if let Ok(tasks) = self.store.all_tasks() {
            for child in tasks
                .into_iter()
                .filter(|child| child.parent.as_ref() == Some(&task.id) && child.origin.is_none())
            {
                best_effort(
                    "图子任务没写来源",
                    self.store.set_origin(&child.id, origin.clone()),
                );
            }
        }
    }

    /// 触发任务不能被当成普通任务接着做/改/停/交回。
    fn trigger_task_rejection(task: &Task) -> Option<String> {
        (task.origin.as_ref().map(|origin| origin.role) == Some(AppointmentRole::Trigger))
            .then(|| "这是约定到点的任务，不能接着做".to_owned())
    }

    /// 根会话 turn/end 钩子：这一轮是约定到点开的，就给触发任务写 round_end。
    pub(crate) fn calendar_on_turn_end(&self, conversation: &str, turn: u64, at: i64) {
        let Some(origin) = self
            .trigger_turns
            .lock()
            .expect("trigger turns 锁被毒化")
            .get(&(conversation.to_owned(), turn))
            .cloned()
        else {
            return;
        };
        let Ok(tasks) = self.store.all_tasks() else {
            return;
        };
        for task in tasks {
            let Some(task_origin) = &task.origin else {
                continue;
            };
            if task_origin.appointment_id == origin.appointment_id
                && task_origin.run_id == origin.run_id
                && task_origin.role == AppointmentRole::Trigger
            {
                best_effort(
                    "触发任务没写回合结束",
                    self.store.set_round_end(&task.id, RoundEnd { turn, at }),
                );
            }
        }
    }

    /// 启动补结束轮——触发任务的 round_end 没写、但那一轮日志里已有 turn/end。
    pub(crate) fn calendar_close_finished_turns(&self, conversation: &str) {
        let Some(calendar) = self.calendar.as_ref() else {
            return;
        };
        let Ok(tasks) = self.store.all_tasks() else {
            return;
        };
        for task in tasks {
            if task.conversation.as_str() != conversation
                || task.round_end.is_some()
                || task.origin.as_ref().map(|origin| origin.role) != Some(AppointmentRole::Trigger)
            {
                continue;
            }
            let Some(origin) = &task.origin else {
                continue;
            };
            let Ok(runs) = calendar.runs(&origin.appointment_id) else {
                continue;
            };
            let Some(sent_turn) = runs
                .iter()
                .find(|run| run.id == origin.run_id)
                .and_then(|run| run.sent_turn)
                .and_then(|turn| u64::try_from(turn).ok())
            else {
                continue;
            };
            let Ok(session_id) = SessionId::parse(conversation) else {
                continue;
            };
            let Ok(snapshot) = session::SessionStore::open_read_only(&self.data_dir, &session_id)
            else {
                continue;
            };
            if let Some(end) = snapshot
                .events()
                .iter()
                .find_map(|event| match &event.kind {
                    session::EventKind::TurnEnd { turn, .. } if *turn == sent_turn => {
                        Some(event.time)
                    }
                    _ => None,
                })
            {
                best_effort(
                    "启动补写触发任务回合结束",
                    self.store.set_round_end(
                        &task.id,
                        RoundEnd {
                            turn: sent_turn,
                            at: i64::try_from(end).unwrap_or(i64::MAX),
                        },
                    ),
                );
            }
        }
    }

    pub(crate) fn set_exec_paused(&self, paused: bool) {
        self.exec_paused.store(paused, Ordering::SeqCst);
        if paused {
            self.global_pause_since.store(Self::now(), Ordering::SeqCst);
        }
        self.wake();
    }

    /// 席位上限的闸门：RootHost 先写设置文件，再改这里的内存值。
    ///
    /// 只改之后的准入：已经在跑的任务不掐断；改大后排着的 launch 立刻再试。
    pub(crate) fn set_exec_seats(&self, seats: u8) {
        self.exec_seats.store(usize::from(seats), Ordering::SeqCst);
        self.wake();
    }

    /// bash 开关：RootHost 先写设置文件，再改这里的内存值。
    ///
    /// 只在受理任务时读：已经派出去的任务冻结了自己的值，不跟着开关变。
    pub(crate) fn set_exec_bash(&self, bash: bool) {
        self.exec_bash.store(bash, Ordering::SeqCst);
    }

    /// 在飞请求的起点（task_id -> requestAt）；只给监控在飞异常用。
    fn running_request_times(&self) -> std::collections::HashMap<String, u64> {
        self.running
            .lock()
            .expect("thinagent 表锁被毒化")
            .values()
            .filter(|entry| !entry.retained)
            .filter_map(|entry| {
                entry
                    .host
                    .agent()
                    .in_flight_request_at()
                    .map(|at| (entry.task_id.as_str().to_owned(), at))
            })
            .collect()
    }

    /// 正在跑一轮的任务（按任务 id）。turn 结束的不算——席位在轮次结束时释放。
    fn running_tasks(&self) -> Vec<String> {
        self.running
            .lock()
            .expect("thinagent 表锁被毒化")
            .values()
            .filter(|entry| !entry.retained && entry.host.agent().is_running())
            .map(|entry| entry.task_id.as_str().to_owned())
            .collect()
    }

    /// 测试钩子：改要求走生产入口。
    #[doc(hidden)]
    pub async fn update_requirement_for_test(
        self: &Arc<Self>,
        task_id: &str,
        requirement: String,
        dod: Option<String>,
        constraints: Option<Vec<String>>,
    ) -> Result<String, String> {
        self.update_requirement(task_id, requirement, dod, constraints, None, None, None)
            .await
    }

    /// 测试钩子：改写入范围走生产入口。
    #[doc(hidden)]
    pub async fn update_scope_for_test(
        self: &Arc<Self>,
        task_id: &str,
        write_scope: String,
    ) -> Result<String, String> {
        self.update_scope(task_id, write_scope)
            .await
            .map_err(|error| error.message)
    }

    /// 测试钩子：叫醒效果泵（直接排队 delivery 时用）。
    #[doc(hidden)]
    pub fn wake_for_test(&self) {
        self.wake();
    }

    /// 测试钩子：效果泵醒来的次数。
    #[doc(hidden)]
    pub fn pump_wake_count(&self) -> usize {
        self.pump_wakes.load(Ordering::SeqCst)
    }

    /// 测试钩子：走生产的 set_exec_paused（全局暂停只等通知）。
    #[doc(hidden)]
    pub fn set_exec_paused_for_test(&self, paused: bool) {
        self.set_exec_paused(paused);
    }

    /// 测试钩子：当前占用席位数（在跑 + 起跑预约）。
    #[doc(hidden)]
    pub fn used_seats(&self) -> usize {
        let running = self.running_tasks();
        self.slots.lock().expect("席位表锁被毒化").used(&running)
    }

    /// 现在还能不能再起一个 launch：在跑 + 起跑预约（person 可多占 1 个）没占满。
    fn has_launch_room(&self) -> bool {
        let running = self.running_tasks();
        let used = self.slots.lock().expect("席位表锁被毒化").used(&running);
        used < self.exec_seats.load(Ordering::SeqCst)
    }

    /// 起跑前的同一红线准入判定：真实父链根 + 本次运行里写失败的同一次暂停请求。
    ///
    /// 失败表与到线暂停写入共用一把锁；读失败不兜底成允许，按原 `TaskError` 返回。
    fn admission_root(&self, task_id: &TaskId) -> Result<TaskId, TaskError> {
        let failures = self
            .red_line_pause_failures
            .lock()
            .expect("到线暂停失败表锁被毒化");
        self.admission_root_locked(task_id, &failures)
    }

    /// 已持有失败表锁时的同一条判定；调用方在同一锁内继续写 Attempt。
    fn admission_root_locked(
        &self,
        task_id: &TaskId,
        failures: &std::collections::HashMap<String, RedLinePauseFailure>,
    ) -> Result<TaskId, TaskError> {
        let root = self.store.red_line_admission_root(task_id)?;
        if failures.get(root.as_str()).is_some_and(|failure| {
            failure.kind == crate::work::RedLinePauseFailureKind::RequestWrite
        }) {
            return Err(TaskError::RedLineAdmissionClosed {
                root: root.to_string(),
            });
        }
        Ok(root)
    }

    /// 构造一次任务发送的短同步许可：在失败表原锁内走同一准入，再核真实 Task 的
    /// 当前 Attempt/会话和 running 表里的同一 Task/Attempt/宿主 Arc，任一不符即闭锁。
    ///
    /// 锁顺序固定为 failures → running → Store；方法本身不 await，许可只由调用方
    /// 放进真实同步 append 的栈上，写完即释放。
    pub(crate) fn task_send_permit(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        host: &Arc<ServiceHost>,
    ) -> Result<TaskSendPermit<'_>, agent::AgentError> {
        let closed = |reason: String| agent::AgentError::SendAdmissionClosed { reason };
        let failures = self
            .red_line_pause_failures
            .lock()
            .expect("到线暂停失败表锁被毒化");
        let running = self.running.lock().expect("thinagent 表锁被毒化");
        let Some(entry) = running
            .values()
            .find(|entry| entry.task_id == *task_id && entry.attempt_id == attempt_id)
        else {
            return Err(closed("任务对话当前没有同一 Attempt 的执行宿主".to_owned()));
        };
        if entry.retained {
            return Err(closed("任务对话当前只有保留宿主，不能发送".to_owned()));
        }
        if !Arc::ptr_eq(&entry.host, host) {
            return Err(closed(
                "任务对话的执行宿主已经变化，不能按旧宿主发送".to_owned(),
            ));
        }
        let Some(task) = self
            .store
            .task(task_id)
            .map_err(|error| closed(format!("任务读不出来：{error}")))?
        else {
            return Err(closed("任务不存在".to_owned()));
        };
        if task.cancelled.is_some() {
            return Err(closed("任务已经取消".to_owned()));
        }
        if task.latest_attempt().map(|attempt| attempt.id) != Some(attempt_id) {
            return Err(closed("任务当前 Attempt 已经变化".to_owned()));
        }
        let Some(attempt) = task.latest_attempt() else {
            return Err(closed("任务没有当前 Attempt".to_owned()));
        };
        if attempt.ended_at.is_some() || attempt.end.is_some() || !attempt.stops.is_empty() {
            return Err(closed("任务当前 Attempt 已经终结或停止".to_owned()));
        }
        let Some(conversation) = attempt.conversation.as_ref() else {
            return Err(closed("任务当前 Attempt 没有绑定会话".to_owned()));
        };
        if conversation.as_str() != host.agent().id().as_str() {
            return Err(closed("任务当前 Attempt 的会话和执行宿主不一致".to_owned()));
        }
        self.admission_root_locked(task_id, &failures)
            .map_err(|error| closed(format!("任务发送准入不可用：{error}")))?;
        Ok(TaskSendPermit {
            _failures: failures,
            _running: running,
        })
    }

    /// 接续被红线拒绝时的诚实原因：持久写成功的只报收到暂停要求；仅本次运行失败表命中
    /// 明确「暂停没能持久保存」，都不说「已暂停」。
    fn red_line_admission_reason(&self, root: &TaskId) -> String {
        let paused_cause = match self.store.task(root) {
            Ok(Some(task)) => task
                .red_line
                .paused
                .as_ref()
                .map(|pause| pause.cause.clone()),
            Ok(None) => None,
            Err(error) => return format!("任务所属总任务读不出来，不能接着做：{error}"),
        };
        if let Some(cause) = paused_cause {
            return format!(
                "总任务收到到线暂停要求（原因 {cause}），没有有效的红线接续，不能接着做"
            );
        }
        let failure_cause = self
            .red_line_pause_failures
            .lock()
            .expect("到线暂停失败表锁被毒化")
            .get(root.as_str())
            .filter(|failure| failure.kind == crate::work::RedLinePauseFailureKind::RequestWrite)
            .map(|failure| failure.cause.clone());
        if let Some(cause) = failure_cause {
            return format!(
                "总任务暂停没能持久保存（原因 {cause}），没有有效的红线接续，不能接着做"
            );
        }
        "任务所属总任务读不出来，不能接着做".to_owned()
    }

    /// 同步准入拒绝的可读原因：红线暂停用既有诚实口径；其它闭锁保留原错误。
    ///
    /// 调用时发送许可已经释放，失败表锁不在这条读原因的路径上。
    fn send_admission_reason(&self, task_id: &TaskId, error: &ServiceError) -> String {
        if matches!(
            error,
            ServiceError::Agent(agent::AgentError::SendAdmissionClosed { .. })
        ) && let Err(TaskError::RedLineAdmissionClosed { root }) = self.admission_root(task_id)
        {
            return self.red_line_admission_reason(&TaskId::from(root));
        }
        error.to_string()
    }

    /// 接续前的同一红线准入判定；目标本身缺失按原 NoSession 清理，其它拒绝带诚实原因。
    fn resume_admission(&self, task_id: &TaskId) -> Result<TaskId, ResumeBlock> {
        match self.admission_root(task_id) {
            Ok(root) => Ok(root),
            Err(TaskError::RedLineAdmissionClosed { root }) => Err(ResumeBlock::AdmissionClosed(
                self.red_line_admission_reason(&TaskId::from(root)),
            )),
            Err(TaskError::TaskNotFound(missing)) if missing == task_id.as_str() => {
                Err(ResumeBlock::NoSession(format!("任务不存在：{task_id}")))
            }
            Err(TaskError::TaskNotFound(missing)) => Err(ResumeBlock::AdmissionClosed(format!(
                "任务所属总任务读不出来（缺 {missing}），不能接着做"
            ))),
            Err(error) => Err(ResumeBlock::AdmissionClosed(format!(
                "任务所属总任务的准入读不出来，不能接着做：{error}"
            ))),
        }
    }

    /// 在红线准入锁内检查真实父链与本次运行写失败表，再写同一个 Attempt；不跨 await。
    fn begin_attempt_admitted(
        &self,
        id: &TaskId,
        now: i64,
        trigger: AttemptTrigger,
        handoffs: Vec<Handoff>,
    ) -> Result<AttemptId, TaskError> {
        let failures = self
            .red_line_pause_failures
            .lock()
            .expect("到线暂停失败表锁被毒化");
        self.admission_root_locked(id, &failures)?;
        self.store.begin_attempt_with(id, now, trigger, handoffs)
    }

    /// 在红线准入锁内检查真实父链与本次运行写失败表，再写同一次接续 Attempt；不跨 await。
    fn begin_followup_admitted(
        &self,
        id: &TaskId,
        trigger: AttemptTrigger,
        handoffs: Vec<Handoff>,
        after_not_opened: bool,
    ) -> Result<Option<AttemptId>, TaskError> {
        let failures = self
            .red_line_pause_failures
            .lock()
            .expect("到线暂停失败表锁被毒化");
        self.admission_root_locked(id, &failures)?;
        if after_not_opened {
            self.store.begin_followup_with_handoffs_after_not_opened(
                id,
                trigger,
                handoffs,
                Self::now(),
            )
        } else {
            self.store
                .begin_followup_with_handoffs(id, trigger, handoffs, Self::now())
        }
    }

    /// （D160 第二条）：席位空出来时按线的紧度挑一个到期 launch，而不是按进队先后。
    ///
    /// 红的先，同色里越过黄点多的先，再按总任务开跑早晚；新开的总任务排在已开跑的后面；
    /// 关了变色的按 rank 0 照排；到线暂停的 Launch 不执行、不推迟，等外层处理。
    fn pick_launch(&self, now: i64) -> Result<Option<tasks::EffectClaim>, tasks::TaskError> {
        let claims = self.store.due_effects(EffectKind::Launch, now)?;
        if claims.is_empty() {
            return Ok(None);
        }
        let all = self.store.all_tasks()?;
        let settings = crate::settings::load(&self.data_dir);
        let usage = crate::red_line::DiskUsage::new(&self.data_dir);
        let mut best: Option<((u8, i64, u8, i64, String), tasks::EffectClaim)> = None;
        for claim in claims {
            let tasks::EffectPayload::Launch { task_id } = &claim.payload else {
                continue;
            };
            let Some(task) = all.iter().find(|task| task.id == *task_id) else {
                // 目标已经不存在：交给原有 launch 入口把效果行收掉，不按暂停或祖先缺失处理。
                return Ok(Some(claim));
            };
            // 同一启动判定：Store 的真实父链 + 本次运行写失败表；任何失败都不执行，
            // 也不把暂停的 Launch 写回 due（不空转）。
            match self.admission_root(task_id) {
                Ok(_) => {}
                Err(TaskError::TaskNotFound(missing)) if missing == task_id.as_str() => {
                    // 加载全表后目标刚被删掉：保留原有清理路径。
                    return Ok(Some(claim));
                }
                Err(TaskError::RedLineAdmissionClosed { .. }) => continue,
                Err(error) => {
                    eprintln!("任务 {task_id} 的启动准入读失败：{error}");
                    continue;
                }
            }
            let root = crate::red_line::root_of(task, &all);
            let members: Vec<&tasks::Task> = all
                .iter()
                .filter(|candidate| crate::red_line::is_under(candidate, &all, root.id.as_str()))
                .collect();
            let order = crate::red_line::launch_order(root, &members, &all, &settings, &usage, now);
            let order = (order.0, order.1, order.2, order.3, claim.key.clone());
            if best.as_ref().is_none_or(|(current, _)| order > *current) {
                best = Some((order, claim));
            }
        }
        Ok(best.map(|(_, claim)| claim))
    }

    /// 红线检查——到硬期限/花费到上限就经正常控制路径暂停，越过黄/红各发一次「只要知道」。
    ///
    /// 生产里节流 5 秒一次；测试钩子直接调。等模型用量恢复的 Attempt（Deferred）不误暂停。
    async fn red_line_tick(self: &Arc<Self>, now: i64) {
        let last = self.red_line_checked_at.load(Ordering::SeqCst);
        if last != 0 && now.saturating_sub(last) < 5_000 {
            return;
        }
        self.red_line_checked_at.store(now, Ordering::SeqCst);
        self.check_red_lines(now).await;
    }

    /// 测试钩子：不等节流，立刻检查一遍红线。
    #[doc(hidden)]
    pub async fn check_red_lines_for_test(self: &Arc<Self>, now: i64) {
        self.check_red_lines(now).await;
    }

    /// 改执行默认后立刻按新阈值检查一遍（不等 5 秒节流）：越过阈值该发的提醒当场发。
    pub(crate) async fn check_red_lines_now(self: &Arc<Self>, now: i64) {
        self.red_line_checked_at.store(now, Ordering::SeqCst);
        self.check_red_lines(now).await;
    }

    async fn check_red_lines(self: &Arc<Self>, now: i64) {
        let Ok(all) = self.store.all_tasks() else {
            return;
        };
        let settings = crate::settings::load(&self.data_dir);
        let usage = crate::red_line::DiskUsage::new(&self.data_dir);
        for root in all.iter().filter(|task| {
            task.parent.is_none() && task.red_line.has_line() && task.cancelled.is_none()
        }) {
            if self
                .store
                .stage(&root.id)
                .is_ok_and(|stage| stage == tasks::Stage::Closed)
            {
                continue;
            }
            let members: Vec<&tasks::Task> = all
                .iter()
                .filter(|candidate| crate::red_line::is_under(candidate, &all, root.id.as_str()))
                .collect();
            let line = crate::red_line::effective_line(root, &settings);
            let progress = crate::red_line::graph_progress(&all, root.id.as_str());
            let done = progress
                .map(|value| {
                    if value.total == 0 {
                        0.0
                    } else {
                        f64::from(value.done) / f64::from(value.total)
                    }
                })
                .unwrap_or(0.0);
            let used = crate::red_line::root_usage(&members, &usage);
            let time_pct = crate::red_line::time_used_pct(root, line.deadline_at, now);
            let cost_pct = crate::red_line::cost_used_pct(line.cost_limit_cents, used);
            // 越过阈值：每条线、每个阈值只发一次「只要知道」（之后来回抖动不再发）。
            for (key, at) in crate::red_line::crossed_notices(
                &root.red_line.notified,
                &line,
                time_pct,
                cost_pct,
                done,
            ) {
                let (name, threshold) = key.split_once(':').unwrap_or((key.as_str(), "yellow"));
                let name = name.to_owned();
                let threshold = threshold.to_owned();
                let _ = self.store.update_red_line(&root.id, |line| {
                    if !line.notified.contains(&key) {
                        line.notified.push(key.clone());
                    }
                });
                let text = Self::red_line_notice_text(root, &name, &threshold, at);
                self.emit_red_line_notice(root, &name, &threshold, &text);
                // D156：提醒进「只要知道」并记进根会话历史（不唤醒 Kind、不发系统通知）。
                self.record_red_line_notice(root, &key, &text).await;
            }
            // 到线暂停：硬期限按时刻、花费按上限；已经暂停/用户让接着做过的（没改线）不重复。
            if root.red_line.paused.is_some() || root.red_line.resumed_at.is_some() {
                continue;
            }
            let Some(cause) = crate::red_line::pause_cause(&line, used, now) else {
                continue;
            };
            let pause = {
                let mut failures = self
                    .red_line_pause_failures
                    .lock()
                    .expect("到线暂停失败表锁被毒化");
                // 同一根这次运行里已经写失败过：不重复发新请求身份，也不按旧观察再收束一轮。
                if failures.get(root.id.as_str()).is_some_and(|failure| {
                    failure.kind == crate::work::RedLinePauseFailureKind::RequestWrite
                }) {
                    continue;
                }
                let request_id = uuid::Uuid::new_v4().to_string();
                // 失败记录与 Store 写结果在同一短锁里串起来；写成功的暂停由 Store 自己
                // 在提交后发原 task-changed（executor.rs:816 的回调只广播，不回头拿这把锁），
                // 这里不复制正常持久状态。
                match self.store.request_red_line_pause(
                    &root.id,
                    cause,
                    line.cost_limit_cents,
                    line.deadline_at,
                    &request_id,
                    now,
                ) {
                    Ok(result) => Ok(result),
                    Err(error) => {
                        let failure = RedLinePauseFailure {
                            kind: crate::work::RedLinePauseFailureKind::RequestWrite,
                            cause: cause.to_owned(),
                            at: now,
                            request_id,
                        };
                        let message = format!(
                            "到线暂停请求没写进任务库：原因 {}，时刻 {}，请求 {}，错误 {error}",
                            failure.cause, failure.at, failure.request_id
                        );
                        failures.insert(root.id.as_str().to_owned(), failure);
                        Err(message)
                    }
                }
            };
            let request_id = match pause {
                // Store 提交后已经发过原 task-changed；不重发。
                Ok(Some(pause)) => pause.request_id.clone().filter(|id| !id.is_empty()),
                // 根已变/已有暂停/不合条件：不按旧观察再杀一轮。
                Ok(None) => continue,
                // 不伪造任务行或成功；发原广播与诊断，仍走下面的尽力收束。
                Err(message) => {
                    eprintln!("{message}");
                    self.notify_changed(&root.id);
                    None
                }
            };
            // 只有实际进入原 owner 收尾才登记 settling；只写请求或只走通用停止入口不算。
            let mut settling: Option<RedLineSettlingGuard<'_>> = None;
            // 经正常控制路径暂停：在跑的成员 Attempt 全部立即停（留接续点，转「等你决定」）。
            // 已报回但还保留后台命令的成员也要收束：同一 Attempt 沿原停止入口停它的作业。
            // 唯一例外是真在等用量的那个成员（D119）：它没有在跑宿主，不误停；其余成员照常停。
            let mut retained_stops = Vec::new();
            let mut active_stops = Vec::new();
            let mut gate_stops = Vec::new();
            let mut milestone_stops = Vec::new();
            let mut gaps = Vec::new();
            for member in self.members_to_stop(&members) {
                let Some(attempt) = member.latest_attempt().cloned() else {
                    continue;
                };
                let gate_is_running = self
                    .gate_jobs
                    .lock()
                    .expect("程序门表锁被毒化")
                    .get(member.id.as_str())
                    .is_some_and(|running| running.attempt_id == attempt.id);
                if member.is_program_gate() && (attempt.ended_at.is_none() || gate_is_running) {
                    // 登记由原 owner 入口在真的拿到同 Attempt 的 RunningGate、订阅同一
                    // runner 之后、停命令之前完成；门表没在跑的 NotRunning 不登记。
                    gate_stops.push(
                        self.stop_program_gate_for_red_line(&member.id, attempt.id, || {
                            self.note_red_line_settling(
                                &mut settling,
                                &root.id,
                                request_id.as_deref(),
                            );
                        })
                        .await,
                    );
                    continue;
                }
                if member.is_gate() && member.has_gate_checks() && gate_is_running {
                    // 原检查在跑，即将停 runner/命令；runner 和核验宿主是同一 Attempt
                    // 的两个原 owner，登记从原 runner 的实际持有处开始。停 runner 前
                    // 先持住此刻仍以该 Attempt 登记的核验宿主 Arc；runner 的停止分支
                    // 可能取消并移出登记，不能只凭停后的在跑表为空代签。
                    let verifier = self
                        .running_for(&member.id, attempt.id)
                        .filter(|running| !running.retained);
                    let milestone_stop = self
                        .stop_milestone_checks_for_red_line(&member.id, attempt.id, || {
                            self.note_red_line_settling(
                                &mut settling,
                                &root.id,
                                request_id.as_deref(),
                            );
                        })
                        .await;
                    milestone_stops.push(milestone_stop);
                    // 停后按原 Attempt 重读正式会话绑定（扫描前的 Attempt 快照可能还
                    // 没写入核验会话）；原 Arc 或停后仍登记的原宿主交给同一 Attempt
                    // 的既有有界收束，门/命令终态与核验宿主结果分别保留。
                    let verifier = verifier.or_else(|| {
                        self.running_for(&member.id, attempt.id)
                            .filter(|running| !running.retained)
                    });
                    if let Some(running) = verifier {
                        match self.original_attempt(&member.id, attempt.id) {
                            Some(attempt_now) => {
                                let conversation_matches = attempt_now
                                    .conversation
                                    .as_ref()
                                    .is_some_and(|conversation| {
                                        conversation.as_str() == running.host.agent().id().as_str()
                                    });
                                if conversation_matches {
                                    active_stops.push(
                                        self.stop_active_host(
                                            &member.id,
                                            &attempt_now,
                                            &running,
                                            Some(cause),
                                            || {
                                                self.note_red_line_settling(
                                                    &mut settling,
                                                    &root.id,
                                                    request_id.as_deref(),
                                                );
                                            },
                                        )
                                        .await,
                                    );
                                } else {
                                    gaps.push(
                                        "核验宿主与 Attempt 会话不一致，未用后来身份补签"
                                            .to_owned(),
                                    );
                                }
                            }
                            None => {
                                gaps.push("任务的原 Attempt 已变化，未用后来身份补签".to_owned())
                            }
                        }
                    }
                    continue;
                }
                let retained_running = self.background_running(&member.id, attempt.id);
                if attempt.ended_at.is_none() || retained_running {
                    // 保留后台的登记在共用停止入口里、拿到原 RunningThin 并实际观察到
                    // 同轮作业之后、kill_turn 之前完成；看不到原作业时不登记。
                    if let Some(stop) = self
                        .kill_retained_background(&member.id, attempt.id, "到线暂停", || {
                            self.note_red_line_settling(
                                &mut settling,
                                &root.id,
                                request_id.as_deref(),
                            );
                        })
                        .await
                    {
                        retained_stops.push(stop);
                        continue;
                    }
                    // 在办非 retained 宿主先持住原 Arc，按任务库重读原 Attempt 的
                    // 正式会话绑定；不调用只会重查最新 Attempt 的 stop_task 代签。
                    if let Some(running) = self.running_for(&member.id, attempt.id)
                        && !running.retained
                    {
                        match self.original_attempt(&member.id, attempt.id) {
                            Some(attempt_now) => {
                                let conversation_matches = attempt_now
                                    .conversation
                                    .as_ref()
                                    .is_some_and(|conversation| {
                                        conversation.as_str() == running.host.agent().id().as_str()
                                    });
                                if conversation_matches {
                                    // 原 Arc、原会话都对上，即将沿原停止入口收束；登记
                                    // 在 stop_active_host 里拿住原 Arc 和会话匹配处完成。
                                    active_stops.push(
                                        self.stop_active_host(
                                            &member.id,
                                            &attempt_now,
                                            &running,
                                            Some(cause),
                                            || {
                                                self.note_red_line_settling(
                                                    &mut settling,
                                                    &root.id,
                                                    request_id.as_deref(),
                                                );
                                            },
                                        )
                                        .await,
                                    );
                                } else {
                                    gaps.push(
                                        "在办宿主与 Attempt 会话不一致，未用后来身份补签"
                                            .to_owned(),
                                    );
                                }
                            }
                            None => {
                                gaps.push("任务的原 Attempt 已变化，未用后来身份补签".to_owned())
                            }
                        }
                        continue;
                    }
                    // 其它资源仍按原停止入口尽力收；原 Attempt 已切换时不能用后来身份补签。
                    let latest_is_original = self
                        .store
                        .task(&member.id)
                        .ok()
                        .flatten()
                        .and_then(|task| task.latest_attempt().map(|attempt| attempt.id))
                        == Some(attempt.id);
                    if !latest_is_original {
                        gaps.push("任务的原 Attempt 已变化，未用后来身份补签".to_owned());
                        continue;
                    }
                    if let Err(error) = self.stop_task(member.id.as_str(), StopMode::Now).await {
                        eprintln!("任务 {} 的原停止入口失败：{error:?}", member.id);
                    }
                    gaps.push("有成员的原执行未取得原 owner 正式收束结果".to_owned());
                }
            }
            // 保留后台的红线收尾也走同一有界本地 close：原 Arc、原会话，不取消已受理
            // 输入；超时只留 None，结果汇总随后按未确认处理。
            for stop in &mut retained_stops {
                stop.host_shutdown = Self::settle_host_bounded(&stop.host).await;
            }
            // 在办宿主在各自有界收尾之后只再做一次孤儿检查：晚到的本地资源在这里收，
            // 交付报告与暂停结果共用这一笔；请求写失败时也保留原交付记录。
            for stop in &mut active_stops {
                let sweep = stop
                    .host
                    .agent()
                    .reap_background_processes(tools::OrphanScope::All);
                self.record_leftovers_on_delivery(&stop.task_id, &sweep);
                stop.orphans_remain = !sweep.leftovers.is_empty();
            }
            if let Some(request_id) = request_id {
                // 本次已实际观察/收束的原资源身份；范围完整性只把这些资源当作已覆盖，
                // 其余成员按原 Store 重读的 Attempt/宿主/检查登记逐类核。
                let covered: Vec<(TaskId, AttemptId)> = retained_stops
                    .iter()
                    .map(|stop| (stop.task_id.clone(), stop.attempt_id))
                    .chain(
                        active_stops
                            .iter()
                            .map(|stop| (stop.task_id.clone(), stop.attempt_id)),
                    )
                    .chain(
                        gate_stops
                            .iter()
                            .map(|stop| (stop.task_id.clone(), stop.attempt_id)),
                    )
                    .chain(
                        milestone_stops
                            .iter()
                            .map(|stop| (stop.task_id.clone(), stop.attempt_id)),
                    )
                    .collect();
                // 宿主覆盖单独按原会话核：门/里程碑 stop 不能替在办宿主签字。
                let covered_hosts: Vec<(TaskId, AttemptId, String)> = retained_stops
                    .iter()
                    .map(|stop| {
                        (
                            stop.task_id.clone(),
                            stop.attempt_id,
                            stop.conversation.clone(),
                        )
                    })
                    .chain(active_stops.iter().map(|stop| {
                        (
                            stop.task_id.clone(),
                            stop.attempt_id,
                            stop.conversation.clone(),
                        )
                    }))
                    .collect();
                let scope =
                    self.red_line_scope_shape(&root.id, &request_id, &covered, &covered_hosts);
                let result = self
                    .red_line_pause_result(
                        &retained_stops,
                        &active_stops,
                        &gate_stops,
                        &milestone_stops,
                        gaps,
                        scope,
                    )
                    .await;
                self.save_red_line_pause_result(&root.id, &request_id, cause, now, result);
            }
            for stop in retained_stops {
                self.finish_red_line_host(
                    &stop.task_id,
                    stop.attempt_id,
                    &stop.conversation,
                    &stop.host,
                    stop.host_shutdown,
                );
            }
            for stop in active_stops {
                self.finish_red_line_host(
                    &stop.task_id,
                    stop.attempt_id,
                    &stop.conversation,
                    &stop.host,
                    stop.host_shutdown,
                );
            }
            // 本次根的收束生命周期到这里结束；guard 只清同一 requestId。
            drop(settling);
        }
    }

    /// 成功保存请求后的完整受管范围形状。重读原 Store，把每个 `is_under` 成员分成：
    /// 本次 stop 已实际观察的原资源（`covered`，其终态由结果逐项确认）、真在等用量
    /// 的已核成员（D119 不误停），以及已有 Attempt 均正式收尾且没有仍登记宿主/检查/
    /// 起跑准备的成员；其余逐条列具体缺口。
    ///
    /// 只用同一请求身份下的持久事实与同步 `WorkerSlots::starting()` 快照；提交前的
    /// members、空 running、排队效果或缺失回执都不作判据。范围读不回也列缺口，不把
    /// 读不到写成没有活动执行。
    fn red_line_scope_shape(
        &self,
        root_id: &TaskId,
        request_id: &str,
        covered: &[(TaskId, AttemptId)],
        covered_hosts: &[(TaskId, AttemptId, String)],
    ) -> RedLinePauseScopeShape {
        let all = match self.store.all_tasks() {
            Ok(tasks) => tasks,
            Err(_) => {
                return RedLinePauseScopeShape::Incomplete(vec![
                    "本次暂停范围的完整形状读不回".to_owned(),
                ]);
            }
        };
        let Some(root) = all.iter().find(|task| task.id == *root_id) else {
            return RedLinePauseScopeShape::Incomplete(vec![
                "原总任务已不可读，收束结果未确认".to_owned(),
            ]);
        };
        if root.cancelled.is_some() {
            return RedLinePauseScopeShape::Incomplete(vec![
                "原总任务已取消，收束结果未确认".to_owned(),
            ]);
        }
        let Some(pause) = root.red_line.paused.as_ref() else {
            return RedLinePauseScopeShape::Incomplete(vec![
                "原暂停要求已不可读，收束结果未确认".to_owned(),
            ]);
        };
        if pause.result.is_some() || pause.request_id.as_deref() != Some(request_id) {
            return RedLinePauseScopeShape::Incomplete(vec![
                "原暂停要求已变化，本次收束结果未确认".to_owned(),
            ]);
        }
        // 只短拿席位锁取一次快照，随即释放；不与 Store 锁嵌套，也不等待 IO。
        let starting = self.slots.lock().expect("席位表锁被毒化").starting();
        let members: Vec<&Task> = all
            .iter()
            .filter(|candidate| crate::red_line::is_under(candidate, &all, root_id.as_str()))
            .collect();
        if members.is_empty() {
            return RedLinePauseScopeShape::Incomplete(vec![
                "本次暂停范围为空，收束结果未确认".to_owned(),
            ]);
        }
        let covered_attempt = |task_id: &TaskId, attempt_id: AttemptId| {
            covered
                .iter()
                .any(|(task, attempt)| task == task_id && *attempt == attempt_id)
        };
        let mut gaps = Vec::new();
        let mut any_attempt = false;
        let mut execution_seen = false;
        for member in members {
            if starting.iter().any(|task_id| task_id == member.id.as_str()) {
                gaps.push("本次暂停范围内仍有起跑准备在途".to_owned());
                continue;
            }
            // 原检查登记按任务 id 查；同一 Attempt 已被本次 stop 观察过才算覆盖。
            let gate_live = self
                .gate_jobs
                .lock()
                .expect("程序门表锁被毒化")
                .get(member.id.as_str())
                .map(|running| running.attempt_id);
            if gate_live.is_some() {
                execution_seen = true;
            }
            if let Some(gate_attempt) = gate_live
                && !covered_attempt(&member.id, gate_attempt)
            {
                gaps.push("有成员的原检查登记未覆盖，收束未确认".to_owned());
            }
            // 同任务仍在登记的原宿主/保留后台按原会话核：本次 stop 已观察到的会话
            // 才算覆盖；门/里程碑身份不能代替宿主收束。
            let live_hosts: Vec<(AttemptId, String)> = {
                let running = self.running.lock().expect("thinagent 表锁被毒化");
                running
                    .values()
                    .filter(|entry| entry.task_id == member.id)
                    .map(|entry| {
                        (
                            entry.attempt_id,
                            entry.host.agent().id().as_str().to_owned(),
                        )
                    })
                    .collect()
            };
            if !live_hosts.is_empty() {
                execution_seen = true;
            }
            if live_hosts.iter().any(|(attempt_id, conversation)| {
                !covered_hosts
                    .iter()
                    .any(|(task_id, covered_attempt_id, covered_conversation)| {
                        task_id == &member.id
                            && covered_attempt_id == attempt_id
                            && covered_conversation == conversation
                    })
            }) {
                gaps.push("有成员的原宿主仍未按原 owner 收束".to_owned());
            }
            // 同一任务的全部 Run/Attempt 都属于这次暂停的历史范围；不能只看 latest。
            // 一个更早的真执行 Attempt 仍可能留下没有正式归属的外部效果，除非它已被
            // 本次 stop 按原身份观察（covered），否则不能由后来的 NotOpened 代签。
            for attempt in member.runs.iter().flat_map(|run| run.attempts.iter()) {
                any_attempt = true;
                if covered_attempt(&member.id, attempt.id) {
                    continue;
                }
                // 本次 stop 没观察到的 Attempt：按结束原因核它实际证明的事实，不把
                // 「有结局/有时间戳/空活表」当成原执行或外部资源已终态。
                match attempt.end {
                    Some(AttemptEnd::NotOpened) => {}
                    Some(AttemptEnd::Interrupted) => {
                        execution_seen = true;
                        gaps.push(
                            "有成员被启动扫描记为 Interrupted，等待恢复链收尾；原执行/外部资源终态未确认"
                                .to_owned(),
                        );
                    }
                    Some(AttemptEnd::Deferred) => {
                        execution_seen = true;
                        gaps.push(
                            "有成员的用量等待只证明等待状态，未取得本次暂停同请求的原执行/外部终态"
                                .to_owned(),
                        );
                    }
                    Some(AttemptEnd::Reported | AttemptEnd::Stopped) => {
                        execution_seen = true;
                        gaps.push(
                            "有成员的旧 Attempt 只有结束原因自身，未取得本次暂停同请求的原 owner 收束"
                                .to_owned(),
                        );
                    }
                    None => {
                        execution_seen = true;
                        gaps.push(
                            "有成员的 Attempt 没有可核结束原因，未取得原 owner 收束".to_owned(),
                        );
                    }
                }
            }
        }
        if execution_seen {
            gaps.push(RED_LINE_EXTERNAL_COVERAGE_GAP.to_owned());
        }
        gaps.sort();
        gaps.dedup();
        if !gaps.is_empty() {
            return RedLinePauseScopeShape::Incomplete(gaps);
        }
        if any_attempt {
            RedLinePauseScopeShape::NeverDispatched(
                "本次暂停范围内已有 Attempt 都未开成会话，没有实际派送执行".to_owned(),
            )
        } else {
            RedLinePauseScopeShape::NeverStarted(
                "本次暂停前完整范围内没有任务开始执行，也没有起跑准备在途".to_owned(),
            )
        }
    }

    /// 汇总本次到线暂停能核到的原 owner 结果，并按可证矩阵给出唯一结论。
    ///
    /// - Paused：完整受管范围从未建立可执行的 Attempt（从未启动，或仅有 NotOpened 的
    ///   未派送 Attempt），没有起跑准备、没有原资源观察与缺口，结果成功落库。
    /// - PausedWithUnresolvedEffects：只用于能确实归到同一原操作的外部动作终态未知。
    ///   本切片没有这种归属的正式 owner 来源；不新增外部效果台账，也不从工具事件、
    ///   本地关停回执或空记录推断外部效果有无，因此这里不生产该分类。
    /// - FailedToSettle：本地观察失败、历史/中断 Attempt 只证明自身结局、范围不完整，
    ///   或已发生执行但外部动作覆盖没有正式来源；逐条写具体未确认。已核的本地
    ///   owner 结果（作业/宿主/门/里程碑）保留在结果与 reason 里，不泛作外部已停。
    ///
    /// 结果只保存最小工作身份（Task/Attempt/会话/turn/job）和 owner 分类，不复制
    /// stdout、命令或执行日志。保留后台之外没有同一操作终态的资源由调用方列入 gaps。
    async fn red_line_pause_result(
        &self,
        stops: &[RetainedBackgroundStop],
        active_stops: &[ActiveHostStop],
        gate_stops: &[RedLineGateStop],
        milestone_stops: &[RedLineMilestoneStop],
        mut gaps: Vec<String>,
        scope: RedLinePauseScopeShape,
    ) -> RedLinePauseResult {
        // 宿主本地收尾的分类检查：确认返回 true；未确认时按原 owner 类别写原 gap 文案。
        fn host_shutdown_confirmed(
            owner: &str,
            shutdown: Option<HostShutdown>,
            gaps: &mut Vec<String>,
        ) -> bool {
            match shutdown {
                Some(shutdown) if !shutdown.is_confirmed() => {
                    if shutdown.idle
                        && shutdown.writer_closed
                        && matches!(shutdown.compaction, CompactionShutdown::Active)
                    {
                        gaps.push(format!("{owner}已空闲并关闭写者，手动压缩仍未确认"));
                    } else {
                        gaps.push(format!("{owner}本地收尾未确认"));
                    }
                    false
                }
                None => {
                    gaps.push(format!("{owner}本地收尾未确认"));
                    false
                }
                Some(_) => true,
            }
        }
        // 两类宿主共用同一份观察投影；取不到关停结果时 idle/writerClosed 为 None，
        // 压缩为 Unknown。
        fn red_line_host(
            task_id: &TaskId,
            attempt_id: AttemptId,
            conversation: &str,
            shutdown: Option<HostShutdown>,
        ) -> RedLinePauseHost {
            match shutdown {
                Some(shutdown) => RedLinePauseHost {
                    task_id: task_id.clone(),
                    attempt_id,
                    conversation: conversation.to_owned(),
                    idle: Some(shutdown.idle),
                    writer_closed: Some(shutdown.writer_closed),
                    compaction: Some(match shutdown.compaction {
                        CompactionShutdown::Idle => RedLinePauseHostCompaction::Idle,
                        CompactionShutdown::Active => RedLinePauseHostCompaction::Active,
                    }),
                },
                None => RedLinePauseHost {
                    task_id: task_id.clone(),
                    attempt_id,
                    conversation: conversation.to_owned(),
                    idle: None,
                    writer_closed: None,
                    compaction: Some(RedLinePauseHostCompaction::Unknown),
                },
            }
        }
        let mut resources = Vec::new();
        let mut hosts = Vec::new();
        let mut gates = Vec::new();
        let mut milestones = Vec::new();
        let mut background_confirmed = true;
        let mut retained_hosts_confirmed = true;
        let mut active_hosts_confirmed = true;
        let mut gates_confirmed = true;
        let mut milestones_confirmed = true;
        for stop in stops {
            if stop.observed_jobs.is_empty() {
                gaps.push("原后台作业没有取到收束结果".to_owned());
                background_confirmed = false;
            }
            for (job_id, outcome) in &stop.outcomes {
                if *outcome != tools::JobStopOutcome::Terminated {
                    gaps.push("原后台作业未能确认结束".to_owned());
                    background_confirmed = false;
                }
                resources.push(RedLinePauseResource {
                    task_id: stop.task_id.clone(),
                    attempt_id: stop.attempt_id,
                    conversation: stop.conversation.clone(),
                    turn: stop.turn,
                    job_id: job_id.clone(),
                    owner_result: match outcome {
                        tools::JobStopOutcome::Terminated => RedLinePauseOwnerResult::Terminated,
                        tools::JobStopOutcome::Unconfirmed => RedLinePauseOwnerResult::Unconfirmed,
                    },
                });
            }
            for observed in &stop.observed_jobs {
                if !stop.outcomes.iter().any(|(job_id, _)| job_id == observed) {
                    gaps.push("原后台作业没有取到收束结果".to_owned());
                    background_confirmed = false;
                }
            }
            hosts.push(red_line_host(
                &stop.task_id,
                stop.attempt_id,
                &stop.conversation,
                stop.host_shutdown,
            ));
            if !host_shutdown_confirmed("保留后台宿主", stop.host_shutdown, &mut gaps) {
                retained_hosts_confirmed = false;
            }
            // 有界 close 之后的唯一一次孤儿检查：晚到的本地资源在这里收，结果也只算这一笔。
            let sweep = stop
                .host
                .agent()
                .reap_background_processes(tools::OrphanScope::All);
            if !sweep.leftovers.is_empty() {
                gaps.push("保留后台宿主仍有未收束进程".to_owned());
                retained_hosts_confirmed = false;
            }
        }
        for stop in active_stops {
            if let Some(error) = &stop.stop_write_error {
                gaps.push(error.clone());
            }
            let turn_for = |job_id: &str| {
                stop.observed_jobs
                    .iter()
                    .find(|(observed_id, _)| observed_id == job_id)
                    .map(|(_, turn)| *turn)
                    .or(stop.active_turn)
                    .unwrap_or(0)
            };
            for (job_id, outcome) in &stop.outcomes {
                if *outcome != tools::JobStopOutcome::Terminated {
                    gaps.push("原后台作业未能确认结束".to_owned());
                    background_confirmed = false;
                }
                resources.push(RedLinePauseResource {
                    task_id: stop.task_id.clone(),
                    attempt_id: stop.attempt_id,
                    conversation: stop.conversation.clone(),
                    turn: turn_for(job_id),
                    job_id: job_id.clone(),
                    owner_result: match outcome {
                        tools::JobStopOutcome::Terminated => RedLinePauseOwnerResult::Terminated,
                        tools::JobStopOutcome::Unconfirmed => RedLinePauseOwnerResult::Unconfirmed,
                    },
                });
            }
            for (observed_id, observed_turn) in &stop.observed_jobs {
                if !stop
                    .outcomes
                    .iter()
                    .any(|(job_id, _)| job_id == observed_id)
                {
                    gaps.push("原后台作业没有取到收束结果".to_owned());
                    background_confirmed = false;
                    resources.push(RedLinePauseResource {
                        task_id: stop.task_id.clone(),
                        attempt_id: stop.attempt_id,
                        conversation: stop.conversation.clone(),
                        turn: *observed_turn,
                        job_id: observed_id.clone(),
                        owner_result: RedLinePauseOwnerResult::Unconfirmed,
                    });
                }
            }
            hosts.push(red_line_host(
                &stop.task_id,
                stop.attempt_id,
                &stop.conversation,
                stop.host_shutdown,
            ));
            if !host_shutdown_confirmed("在办宿主", stop.host_shutdown, &mut gaps) {
                active_hosts_confirmed = false;
            }
            // 有界本地收尾之后的唯一一次孤儿检查已在汇总前记进结果；这里只读那一笔。
            if stop.orphans_remain {
                gaps.push("在办宿主仍有未收束进程".to_owned());
                active_hosts_confirmed = false;
            }
        }
        for stop in gate_stops {
            let completion = stop.completion.as_ref();
            let runner = match completion {
                Some(completion) if completion.confirmed => {
                    tasks::RedLinePauseGateRunner::Confirmed
                }
                Some(_) => tasks::RedLinePauseGateRunner::Unconfirmed,
                None if stop.outcome == GateStopOutcome::NotRunning => {
                    tasks::RedLinePauseGateRunner::NotObserved
                }
                None => tasks::RedLinePauseGateRunner::Unconfirmed,
            };
            if stop.outcome == GateStopOutcome::NotRunning && completion.is_none() {
                gaps.push("程序门原检查登记没找到，未确认".to_owned());
                gates_confirmed = false;
            }
            if stop.outcome == GateStopOutcome::Preparing && completion.is_none() {
                gaps.push("程序门准备阶段未确认".to_owned());
                gates_confirmed = false;
            }
            if stop.outcome == GateStopOutcome::Unconfirmed {
                gaps.push("程序门原命令收束未确认".to_owned());
                gates_confirmed = false;
            }
            if stop.outcome == GateStopOutcome::Stopped && completion.is_none() {
                gaps.push("程序门正式检查结果未确认".to_owned());
                gates_confirmed = false;
            }
            if completion.is_some_and(|completion| !completion.confirmed) {
                gaps.push("程序门正式检查结果未确认".to_owned());
                gates_confirmed = false;
            }
            gates.push(tasks::RedLinePauseGate {
                task_id: stop.task_id.clone(),
                attempt_id: stop.attempt_id,
                job_id: stop.job_id.clone(),
                command: match stop.outcome {
                    GateStopOutcome::NotRunning => tasks::RedLinePauseGateCommand::NotRunning,
                    GateStopOutcome::Preparing => tasks::RedLinePauseGateCommand::Preparing,
                    GateStopOutcome::Unconfirmed => tasks::RedLinePauseGateCommand::Unconfirmed,
                    GateStopOutcome::Stopped => tasks::RedLinePauseGateCommand::Stopped,
                },
                report_id: completion.and_then(|completion| completion.report_id.clone()),
                conclusion: completion.and_then(|completion| completion.conclusion),
                runner,
            });
        }
        for stop in milestone_stops {
            let completion = stop.completion.as_ref();
            if stop.outcome == GateStopOutcome::NotRunning && completion.is_none() {
                gaps.push("里程碑检查原登记没找到，未确认".to_owned());
            }
            if stop.outcome == GateStopOutcome::Preparing && completion.is_none() {
                gaps.push("里程碑检查准备阶段未确认".to_owned());
            }
            if stop.outcome == GateStopOutcome::Unconfirmed {
                gaps.push("里程碑检查原命令收束未确认".to_owned());
            }
            if !completion.is_some_and(|completion| {
                completion.confirmed && completion.attempt_end == Some(AttemptEnd::Stopped)
            }) {
                gaps.push("里程碑检查 Attempt 收尾未确认".to_owned());
                milestones_confirmed = false;
            }
            milestones.push(tasks::RedLinePauseMilestone {
                task_id: stop.task_id.clone(),
                attempt_id: stop.attempt_id,
                job_id: stop.job_id.clone(),
                command: match stop.outcome {
                    GateStopOutcome::NotRunning => tasks::RedLinePauseGateCommand::NotRunning,
                    GateStopOutcome::Preparing => tasks::RedLinePauseGateCommand::Preparing,
                    GateStopOutcome::Unconfirmed => tasks::RedLinePauseGateCommand::Unconfirmed,
                    GateStopOutcome::Stopped => tasks::RedLinePauseGateCommand::Stopped,
                },
                attempt_end: completion.and_then(|completion| completion.attempt_end),
            });
        }
        // 本地 owner 的终态保留在 resources/hosts/gates/milestones 与 parts 里；它
        // 只证明本地事实，不代替外部动作终态。外部覆盖没有正式来源时另列具体缺口。
        let mut parts = Vec::new();
        if !resources.is_empty() && background_confirmed {
            parts.push("原后台作业已结束".to_owned());
        }
        if !milestone_stops.is_empty() {
            parts.push(
                if milestones_confirmed {
                    "里程碑检查 Attempt 已停止"
                } else {
                    "里程碑检查收尾未确认"
                }
                .to_owned(),
            );
        }
        if !gate_stops.is_empty() {
            parts.push(
                if gates_confirmed {
                    "程序门检查已交回正式结果"
                } else {
                    "程序门检查结果未确认"
                }
                .to_owned(),
            );
        }
        if !active_stops.is_empty() {
            parts.push(
                if active_hosts_confirmed {
                    "在办宿主已确认空闲且关闭写者"
                } else {
                    "在办宿主本地收尾未确认"
                }
                .to_owned(),
            );
        }
        if !stops.is_empty() {
            parts.push(
                if retained_hosts_confirmed {
                    "保留后台宿主已确认空闲且关闭写者"
                } else {
                    "保留后台宿主本地收尾未确认"
                }
                .to_owned(),
            );
        }
        let never_reason = match &scope {
            RedLinePauseScopeShape::NeverStarted(reason)
            | RedLinePauseScopeShape::NeverDispatched(reason) => Some(reason.clone()),
            RedLinePauseScopeShape::Incomplete(_) => None,
        };
        if let RedLinePauseScopeShape::Incomplete(scope_gaps) = scope {
            gaps.extend(scope_gaps);
        } else if (!resources.is_empty()
            || !hosts.is_empty()
            || !gates.is_empty()
            || !milestones.is_empty())
            && !gaps.iter().any(|gap| gap == RED_LINE_EXTERNAL_COVERAGE_GAP)
        {
            // 有实际 owner 观察时仍不能把本地关停回执泛作外部已停。
            gaps.push(RED_LINE_EXTERNAL_COVERAGE_GAP.to_owned());
        }
        gaps.sort();
        gaps.dedup();
        if gaps.is_empty() {
            // 只有从未启动/未派送的完整范围、且没有原资源观察时才能签已暂停。
            if let Some(reason) = never_reason {
                return RedLinePauseResult {
                    outcome: RedLinePauseOutcome::Paused,
                    reason,
                    resources,
                    hosts,
                    gates,
                    milestones,
                };
            }
            return RedLinePauseResult {
                outcome: RedLinePauseOutcome::FailedToSettle,
                reason: "本次暂停范围内没有取到可核的原 owner 结果".to_owned(),
                resources,
                hosts,
                gates,
                milestones,
            };
        }
        parts.extend(gaps);
        // 分类摘要与具体缺口可能说同一句（例如宿主本地收尾未确认）；按首次出现去重，
        // 保留本地已核事实的顺序，再接具体未确认。
        let mut seen = std::collections::HashSet::new();
        parts.retain(|part| seen.insert(part.clone()));
        RedLinePauseResult {
            outcome: RedLinePauseOutcome::FailedToSettle,
            reason: parts.join("；"),
            resources,
            hosts,
            gates,
            milestones,
        }
    }

    fn red_line_notice_text(root: &tasks::Task, name: &str, threshold: &str, at: f64) -> String {
        let which = if name == "time" {
            "时间线"
        } else {
            "花费"
        };
        let word = if threshold == "red" { "红" } else { "黄" };
        format!(
            "「{}」{}越过{}点（{}%）",
            root.title,
            which,
            word,
            at.round() as i64
        )
    }

    fn emit_red_line_notice(&self, root: &tasks::Task, name: &str, threshold: &str, text: &str) {
        let Some(sender) = self.calendar_events.as_ref() else {
            return;
        };
        let event = ServiceEvent {
            seq: 0,
            time: Self::now() as u64,
            event_type: "task/red-line-notice".to_owned(),
            data: serde_json::json!({
                "taskId": root.id.as_str(),
                "title": root.title,
                "line": name,
                "threshold": threshold,
                "text": text,
            }),
            cause: None,
        };
        let _delivered = sender.send(event).unwrap_or(0);
    }

    /// D156：把提醒记进发起这个总任务的根 Kind 会话（「只要知道」，Inject 不唤醒）。
    /// 根会话不是当前根宿主时记不上（例如用户在别的根会话），只留页面事件；这是本进程的限制。
    async fn record_red_line_notice(&self, root: &tasks::Task, key: &str, text: &str) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let guard = inner.lock().await;
        let Some(host) = guard.as_ref() else {
            return;
        };
        if host.agent().id().as_str() != root.conversation.as_str() {
            return;
        }
        let body = serde_json::json!({
            "kind": "red_line_notice",
            "taskId": root.id.as_str(),
            "title": root.title,
            "key": key,
            "text": text,
        });
        let request_id = format!("red-line-notice:{}:{}", root.id, key);
        let _sent = host
            .send_message(
                &request_id,
                UserMessage::text(body.to_string()).as_program("inject"),
                DeliveryMode::Inject,
            )
            .await;
    }

    /// 最近一个还没处理的总任务硬期限（效果泵的定时器到点也看它）。
    fn next_red_line_deadline(&self) -> Option<i64> {
        let all = self.store.all_tasks().ok()?;
        let failures = self
            .red_line_pause_failures
            .lock()
            .expect("到线暂停失败表锁被毒化");
        all.iter()
            .filter(|task| {
                task.parent.is_none()
                    && task.cancelled.is_none()
                    && task.red_line.paused.is_none()
                    && task.red_line.resumed_at.is_none()
                    // 这次运行里请求已经写失败：不再拿过期硬期限把泵叫醒自旋。
                    && !failures.get(task.id.as_str()).is_some_and(|failure| {
                        failure.kind == crate::work::RedLinePauseFailureKind::RequestWrite
                    })
            })
            .filter_map(|task| task.red_line.deadline_at)
            .min()
    }

    /// 占一个起跑席位；同键重试幂等。占不到返回 false，调用方按 Later 处理，不计失败。
    fn reserve_launch(&self, task_id: &str) -> bool {
        let running = self.running_tasks();
        let max = self.exec_seats.load(Ordering::SeqCst);
        let reserved = self
            .slots
            .lock()
            .expect("席位表锁被毒化")
            .reserve(task_id, SlotKind::Launch, &running, max)
            .is_ok();
        if !reserved {
            self.emit_schedule("queued", task_id, "seats-full", None);
        }
        reserved
    }

    /// 释放一个任务的起跑席位，并叫醒效果泵去领下一条排队的效果。
    fn release_seat(&self, task_id: &str) {
        self.slots.lock().expect("席位表锁被毒化").free(task_id);
        self.wake();
    }

    /// 测试用：下一次 relay 在 Kind 收到之前「崩掉」（留下效果行，泵退出）。
    #[doc(hidden)]
    pub fn crash_before_next_relay(&self) {
        self.crash_before_relay.store(true, Ordering::SeqCst);
        self.wake();
    }

    /// 测试用：下一次日历唤醒在送进 Kind 前失败一次（留效果行等退避重试）。
    #[doc(hidden)]
    pub fn crash_before_next_wake(&self) {
        self.crash_before_wake.store(true, Ordering::SeqCst);
        self.wake();
    }

    /// 测试用：模拟进程退出——丢掉还开着的 ThinAgent（放开会话写锁），效果泵不再领取。
    ///
    /// 生产里进程退出由操作系统回收；测试要复现「重启后会话写者已经放开」。
    pub fn crash(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let hosts: Vec<_> = self
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .drain()
            .map(|(_, running)| running.host)
            .collect();
        // 模拟进程退出：会话写者也要立刻放锁，不能让还在收尾的 Agent 拖住重启接续。
        for host in hosts {
            host.agent().close_session_writer();
        }
        self.wake();
    }

    /// 测试钩子：把用量等待的 due 拨到现在，测泵到点续跑（不新增生产定时器）。
    #[doc(hidden)]
    pub fn reschedule_usage_wait_for_test(&self, task_id: &str) -> Result<(), String> {
        let task = self
            .store
            .task(&TaskId::from(task_id.to_owned()))
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "找不到任务".to_owned())?;
        let attempt = task
            .latest_attempt()
            .ok_or_else(|| "任务没有 Attempt".to_owned())?;
        if !task.is_usage_waiting() {
            return Err("任务不在用量等待".to_owned());
        }
        let key = format!("usage-resume:{}:{}", task.id, attempt.id.0);
        self.store
            .reschedule_effect(EffectKind::UsageResume, &key, Self::now())
            .map_err(|error| error.to_string())?;
        self.wake();
        Ok(())
    }

    /// 测试钩子：把等后台的上限调短；生产恒为 30 分钟。
    #[doc(hidden)]
    pub fn set_background_limit_ms(&self, millis: i64) {
        self.background_limit_ms
            .store(millis.max(1), Ordering::SeqCst);
    }

    /// 本进程数据目录（工具模块核对原话用）。
    pub(crate) fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    /// T055：工作快照读任务库（只读；同 crate 用）。
    pub(crate) fn tasks_store(&self) -> &Store {
        &self.store
    }

    /// 页面与 Kind 共用的工作快照装配：同一 Store、设置、用量、日历合并和运行期写失败摘要。
    ///
    /// 两个调用方只各自提供根会话已有的事件与待答事实，不另开库、不另算一遍。
    pub(crate) fn work_snapshot(
        &self,
        events: &[session::Event],
        pending_questions: &[agent::Question],
    ) -> Result<crate::protocol::WorkResponse, TaskError> {
        let settings = crate::settings::load(&self.data_dir);
        let now = Self::now();
        let usage = crate::red_line::DiskUsage::new(&self.data_dir);
        let pause_failures = {
            let failures = self
                .red_line_pause_failures
                .lock()
                .expect("到线暂停失败表锁被毒化");
            failures
                .iter()
                .map(|(root, failure)| {
                    (
                        root.clone(),
                        crate::work::RedLinePauseFailureFact {
                            kind: failure.kind,
                            cause: failure.cause.clone(),
                            at: failure.at,
                            request_id: failure.request_id.clone(),
                        },
                    )
                })
                .collect::<std::collections::HashMap<_, _>>()
        };
        // 同一根只有一条正在收束的请求；读面按已存 requestId 精确匹配。
        let settling = self
            .red_line_settling
            .lock()
            .expect("到线收束表锁被毒化")
            .clone();
        let mut response = crate::work::snapshot_with_usage_and_controls(
            &self.store,
            events,
            pending_questions,
            now,
            &settings,
            &usage,
            &crate::work::RedLineRuntimeControls {
                pause_failures: &pause_failures,
                settling: &settling,
            },
        )?;
        if let Ok(waits) = self.calendar_pause_waits() {
            crate::work::merge_waits(&mut response, waits, &self.store, &settings, &usage, now)?;
        }
        Ok(response)
    }

    pub(crate) fn wake(&self) {
        crate::notify_test_waiters();
        self.notify.notify_one();
    }

    /// 改线保存成功后请求原运行时立刻重算一次红线；多次请求合并成一次。
    ///
    /// 只置标记并叫醒效果泵；不在动作回执的调用栈上等重算。
    pub(crate) fn request_red_line_recompute(&self) {
        self.red_line_recompute.store(true, Ordering::SeqCst);
        self.wake();
    }

    pub(crate) fn now() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or_default()
    }

    /// 按同一启动判定找第一条未被挡的 Launch due；读失败或被挡都不算可醒时间。
    fn next_launch_due(&self) -> Option<i64> {
        let candidates = match self.store.launch_effect_due_candidates() {
            Ok(candidates) => candidates,
            Err(error) => {
                eprintln!("启动唤醒读 Launch 效果失败：{error}");
                return None;
            }
        };
        for (key, due) in candidates {
            let task_id = TaskId::from(key);
            match self.admission_root(&task_id) {
                Ok(_) => return Some(due),
                // 目标本身已经不在了：留给原有 launch 清理路径，到点把它收掉。
                Err(TaskError::TaskNotFound(missing)) if missing == task_id.as_str() => {
                    return Some(due);
                }
                Err(TaskError::RedLineAdmissionClosed { .. }) => {}
                Err(error) => {
                    eprintln!("启动唤醒查任务 {task_id} 的红线准入失败：{error}");
                }
            }
        }
        None
    }

    /// UsageResume 与 Delivery 共用的候选过滤：按载荷里的真实任务 id 过同一红线准入。
    ///
    /// 红线拒绝、读失败都不进候选（原行留库，不改写 due）；目标本身缺失保留旧清理路径，
    /// 缺祖先不当作缺目标。
    fn admitted_effect_candidates(
        &self,
        claims: Vec<tasks::EffectClaim>,
    ) -> Vec<tasks::EffectClaim> {
        let mut admitted = Vec::new();
        for claim in claims {
            let task_id = match &claim.payload {
                EffectPayload::UsageResume { task_id, .. }
                | EffectPayload::Delivery { task_id } => task_id,
                _ => continue,
            };
            match self.admission_root(task_id) {
                Ok(_) => admitted.push(claim),
                // 目标本身已经不在了：留给原有入口的清理路径，到点把它收掉。
                Err(TaskError::TaskNotFound(missing)) if missing == task_id.as_str() => {
                    admitted.push(claim);
                }
                Err(TaskError::RedLineAdmissionClosed { .. }) => {}
                Err(error) => {
                    eprintln!(
                        "{:?} 效果的目标 {task_id} 准入读失败：{error}",
                        claim.payload.kind()
                    );
                }
            }
        }
        admitted
    }

    /// 用量到点的同一候选判定：只放行准入允许的行，被挡的行不当作到点唤醒。
    fn usage_resume_candidates(&self, until: i64) -> Result<Vec<tasks::EffectClaim>, TaskError> {
        Ok(
            self.admitted_effect_candidates(
                self.store.due_effects(EffectKind::UsageResume, until)?,
            ),
        )
    }

    /// Delivery 的队头：按 seq 的第一条准入放行行；更早的被挡行跳过、原样留库。
    fn delivery_head(&self) -> Result<Option<tasks::EffectClaim>, TaskError> {
        Ok(self
            .admitted_effect_candidates(self.store.due_effects(EffectKind::Delivery, i64::MAX)?)
            .into_iter()
            .next())
    }

    /// 按 ordered 队列领一条可投递的 Delivery：只有队头到期才领；
    /// 队头没到点就整队不动，不越过它领后面的。
    fn claim_delivery(&self, now: i64) -> Result<Option<tasks::EffectClaim>, TaskError> {
        Ok(self.delivery_head()?.filter(|claim| claim.due <= now))
    }

    /// 下一次用量到点：从全部存量里取可准入候选的最早 due；被挡的旧行不挡住无关项。
    fn next_usage_resume_due(&self) -> Option<i64> {
        match self.usage_resume_candidates(i64::MAX) {
            Ok(candidates) => candidates.iter().map(|claim| claim.due).min(),
            Err(error) => {
                eprintln!("用量等待唤醒读效果失败：{error}");
                None
            }
        }
    }

    /// 下一次该醒来的时刻：日历下次到点和效果最近到期的较早者；暂停时没有到点。
    fn next_wake_at(&self) -> Option<i64> {
        if self.exec_paused.load(Ordering::SeqCst) {
            return None;
        }
        let calendar_due = self
            .calendar
            .as_ref()
            .and_then(|store| store.next_wake_at().ok().flatten());
        let other_effect_due = self
            .store
            .next_effect_due_excluding_launch_usage_and_delivery()
            .ok()
            .flatten();
        let has_launch_room = self.has_launch_room();
        // 席位满时不把 UsageResume 的 due 当可醒时间：效果留库，等 release_seat 叫醒。
        // 到点的行还要过同一红线准入；被挡的早行不占唤醒，未来候选也覆盖。
        let usage_due = has_launch_room
            .then(|| self.next_usage_resume_due())
            .flatten();
        // Launch 同样只在有席位时看，并且要过同一启动准入；被挡的 due 不叫醒。
        let launch_due = has_launch_room.then(|| self.next_launch_due()).flatten();
        // Delivery 只看队头的 due：队头没到点不越过它，被挡的早行不占唤醒。
        let delivery_due = match self.delivery_head() {
            Ok(head) => head.map(|claim| claim.due),
            Err(error) => {
                eprintln!("投递唤醒读 Delivery 效果失败：{error}");
                None
            }
        };
        let effect_due = [other_effect_due, delivery_due, usage_due, launch_due]
            .into_iter()
            .flatten()
            .min();
        let red_line_due = self.next_red_line_deadline();
        let due = match (calendar_due, effect_due) {
            (Some(left), Some(right)) => Some(left.min(right)),
            (Some(at), None) | (None, Some(at)) => Some(at),
            (None, None) => None,
        };
        match (due, red_line_due) {
            (Some(left), Some(right)) => Some(left.min(right)),
            (Some(at), None) | (None, Some(at)) => Some(at),
            (None, None) => None,
        }
    }

    /// 开效果泵；一个泵顺序处理，relay 的 ordered/独占就是这一条循环。
    pub(crate) fn start_pump(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let runtime = Arc::clone(self);
        tokio::spawn(async move { runtime.pump().await })
    }

    async fn pump(self: Arc<Self>) {
        loop {
            if self.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            if !self.pump_paused.load(Ordering::SeqCst) {
                // 日历计时器与效果泵同一条循环：醒来先补到期的约定，再处理效果。
                self.calendar_tick(Self::now()).await;
                if self.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                // 改线请求：泵取走标记后立刻按新线重算，5 秒节流不能把这次请求吞掉；
                // 其余时候照常到硬期限/花费到上限就暂停，越过黄红各发一次提醒（生产里节流 5 秒）。
                if self.red_line_recompute.swap(false, Ordering::SeqCst) {
                    self.check_red_lines_now(Self::now()).await;
                } else {
                    self.red_line_tick(Self::now()).await;
                }
                if self.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                let mut worked = false;
                // 取消停效果优先于 relay：取消后立即掐断在跑的宿主，不等 Kind 投递。
                match self
                    .store
                    .claim_effect_ordered(EffectKind::Cancel, Self::now())
                {
                    Ok(Some(claim)) => {
                        worked = true;
                        self.deliver_cancel(claim).await;
                    }
                    Ok(None) => {}
                    Err(error) => eprintln!("任务取消领取失败：{error}"),
                }
                if self.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                match self
                    .store
                    .claim_effect_ordered(EffectKind::Relay, Self::now())
                {
                    Ok(Some(claim)) => {
                        worked = true;
                        self.deliver_relay(claim).await;
                    }
                    Ok(None) => {}
                    Err(error) => eprintln!("任务 relay 领取失败：{error}"),
                }
                if self.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                // restart 汇报要叫模型，受全局暂停管：暂停时不领，开闸后按 seq 再领。
                if !self.exec_paused.load(Ordering::SeqCst) {
                    match self
                        .store
                        .claim_effect_ordered(EffectKind::Restart, Self::now())
                    {
                        Ok(Some(claim)) => {
                            worked = true;
                            self.deliver_restart(claim).await;
                        }
                        Ok(None) => {}
                        Err(error) => eprintln!("任务 restart 领取失败：{error}"),
                    }
                }
                if self.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                // 抄送 Kind 不受全局暂停影响：notice 照送，不唤醒。
                match self
                    .store
                    .claim_effect_ordered(EffectKind::Notice, Self::now())
                {
                    Ok(Some(claim)) => {
                        worked = true;
                        self.deliver_notice(claim).await;
                    }
                    Ok(None) => {}
                    Err(error) => eprintln!("任务 notice 领取失败：{error}"),
                }
                if self.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                // delivery 受全局暂停管：暂停时上限 0，效果留在库里，开闸后按 seq 再领。
                // 被红线挡的行跳过、不挡其它根；队头没到点不越过它。
                if !self.exec_paused.load(Ordering::SeqCst) {
                    match self.claim_delivery(Self::now()) {
                        Ok(Some(claim)) => {
                            worked = true;
                            self.deliver_delivery(claim).await;
                        }
                        Ok(None) => {}
                        Err(error) => eprintln!("任务 delivery 领取失败：{error}"),
                    }
                }
                if self.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                // 日历到点唤醒：全局暂停时先不送，开闸后再领；根会话不在就 Later，退避重试。
                if !self.exec_paused.load(Ordering::SeqCst) {
                    match self
                        .store
                        .claim_effect_ordered(EffectKind::AppointmentWake, Self::now())
                    {
                        Ok(Some(claim)) => {
                            worked = true;
                            self.deliver_appointment_wake(claim).await;
                        }
                        Ok(None) => {}
                        Err(error) => eprintln!("日历唤醒领取失败：{error}"),
                    }
                }
                if self.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                // 用量到点：席位满不领，等 release_seat 叫醒；全局暂停不领。
                // 只领真实父链与本次运行失败表允许的候选，被挡的行原样留着、不占泵。
                if !self.exec_paused.load(Ordering::SeqCst) && self.has_launch_room() {
                    match self.usage_resume_candidates(Self::now()) {
                        Ok(candidates) => {
                            if let Some(claim) = candidates.into_iter().next() {
                                worked = true;
                                self.deliver_usage_resume(claim).await;
                            }
                        }
                        Err(error) => eprintln!("用量等待到点领取失败：{error}"),
                    }
                }
                if self.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                // 等后台的 30 分钟到点；到点杀命令、投说明、再合成等待。
                match self
                    .store
                    .claim_effect(EffectKind::BackgroundLimit, Self::now())
                {
                    Ok(Some(claim)) => {
                        worked = true;
                        self.deliver_background_limit(claim).await;
                    }
                    Ok(None) => {}
                    Err(error) => eprintln!("背景等待到点领取失败：{error}"),
                }
                if self.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                // 全局暂停只关 launch 这一道闸门：relay 已经送完了，队里的 launch 不领。
                // 席位满时也不领：效果原样留在库里（Later，不算失败），释放后按 seq 再领。
                if !self.exec_paused.load(Ordering::SeqCst) && self.has_launch_room() {
                    let now = Self::now();
                    match self.pick_launch(now) {
                        Ok(Some(claim)) => {
                            let task_id = claim.key.clone();
                            if self.reserve_launch(&task_id) {
                                worked = true;
                                // 开了会话就留到轮次结束/终态报告，补上「已开好、轮还没开始」
                                // 的窗口；没开成（缺项、任务没了、派发失败）当场释放预约。
                                if !self.launch(claim).await {
                                    self.release_seat(&task_id);
                                }
                            } else {
                                // 检查之后、预约之前席位被改小：按 Later 处理，不算失败。
                                self.later(&claim);
                            }
                        }
                        Ok(None) => {}
                        Err(error) => eprintln!("任务 launch 领取失败：{error}"),
                    }
                }
                if worked {
                    continue;
                }
            }
            // 只等最近一次到点，没有到点就只等通知；暂停只等通知。
            let now = Self::now();
            match self.next_wake_at() {
                Some(at) => {
                    let wait =
                        Duration::from_millis(u64::try_from((at - now).max(0)).unwrap_or(u64::MAX));
                    tokio::select! {
                        _ = self.notify.notified() => {}
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
                None => {
                    tokio::select! {
                        _ = self.notify.notified() => {}
                        _ = std::future::pending::<()>() => {}
                    }
                }
            }
            self.pump_wakes.fetch_add(1, Ordering::SeqCst);
            // 计数改完再叫醒：等泵次数的测试醒来看到的是已经加过的数。
            crate::notify_test_waiters();
        }
    }

    /// 用量到点后走现有 open_resume 开新 Attempt；席位/会话没让出就留效果等叫醒。
    async fn deliver_usage_resume(self: &Arc<Self>, claim: EffectClaim) {
        let EffectPayload::UsageResume {
            task_id,
            attempt_id,
            ..
        } = &claim.payload
        else {
            self.finish_or_fail(&claim, Err("usage-resume 载荷不是 usage-resume".to_owned()));
            return;
        };
        let task_id = task_id.clone();
        let attempt_id = *attempt_id;
        let task = match self.store.task(&task_id) {
            Ok(Some(task)) => task,
            Ok(None) => {
                self.finish_or_fail(&claim, Ok(()));
                return;
            }
            Err(error) => {
                self.finish_or_fail(&claim, Err(error.to_string()));
                return;
            }
        };
        if task.cancelled_message().is_some() || task.is_stopped() {
            self.finish_or_fail(&claim, Ok(()));
            return;
        }
        let Some(attempt) = task.latest_attempt().cloned() else {
            self.finish_or_fail(&claim, Ok(()));
            return;
        };
        if attempt.id != attempt_id || !self.truly_waiting_usage(&task) {
            self.finish_or_fail(&claim, Ok(()));
            return;
        }
        // 选择与真正接续之间再同步查一次红线准入；暂停或读不出来都保留原效果。
        match self.admission_root(&task_id) {
            Ok(_) => {}
            Err(TaskError::RedLineAdmissionClosed { .. }) => return,
            Err(TaskError::TaskNotFound(missing)) if missing == task_id.as_str() => {
                self.finish_or_fail(&claim, Ok(()));
                return;
            }
            Err(error) => {
                eprintln!("用量等待到点重验任务 {task_id} 的红线准入失败：{error}");
                return;
            }
        }
        if self.shutting_down.load(Ordering::SeqCst) || !self.has_launch_room() {
            return;
        }
        let opened = match self
            .open_resume(
                &task,
                &attempt,
                AttemptTrigger::UsageResume,
                SlotKind::Wake,
                Vec::new(),
            )
            .await
        {
            Ok(opened) => opened,
            Err(ResumeBlock::Later) => return,
            Err(ResumeBlock::AlreadyStarted) => {
                self.finish_or_fail(&claim, Ok(()));
                return;
            }
            Err(ResumeBlock::AdmissionClosed(_)) => {
                // 红线拒绝不算失败：原效果与 Deferred 都留着，暂停解除后再由原路径接。
                return;
            }
            Err(ResumeBlock::PackageMissing) | Err(ResumeBlock::NoSession(_)) => {
                // 会话/任务包接不上：效果收掉，任务交给现有缺项/失败事实；不无限重试。
                self.finish_or_fail(&claim, Ok(()));
                return;
            }
        };
        let request_id = format!("usage-resume:{task_id}:{}", opened.attempt_id.0);
        let sent = opened
            .host
            .send_message_guarded(
                &request_id,
                UserMessage::text(USAGE_RESUME_NOTE).as_program("steer"),
                DeliveryMode::Steer,
                || self.task_send_permit(&task_id, opened.attempt_id, &opened.host),
            )
            .await;
        if let Err(error) = sent {
            // 真同步准入拒绝：输入没有提交，原效果和原 Deferred 都留着；不能走普通
            // I/O 失败收尾，也不结算这条效果。
            if matches!(
                &error,
                ServiceError::Agent(agent::AgentError::SendAdmissionClosed { .. })
            ) {
                opened.host.shutdown().await;
                let conversation = opened.host.agent().id().as_str().to_owned();
                self.forget_running_if_same(&conversation, &opened.host);
                self.end_admission_rejected_attempt(&task_id, opened.attempt_id);
                // 只释放本次新 Attempt 仍是最新 Attempt 时的预约；后来宿主接手后
                // 同键预约不属于这次拒绝收尾。
                let owns_latest_attempt =
                    self.store
                        .task(&task_id)
                        .ok()
                        .flatten()
                        .is_some_and(|task| {
                            task.latest_attempt()
                                .is_some_and(|attempt| attempt.id == opened.attempt_id)
                        });
                if owns_latest_attempt {
                    self.release_seat(task_id.as_str());
                }
                self.notify_changed(&task_id);
                return;
            }
            opened.host.shutdown().await;
            self.forget_running(opened.host.agent().id().as_str());
            best_effort(
                "用量续跑说明没送出去的 Attempt 没收尾",
                self.store.end_attempt(
                    &task_id,
                    opened.attempt_id,
                    Self::now(),
                    AttemptEnd::NotOpened,
                ),
            );
            self.release_seat(task_id.as_str());
            self.finish_or_fail(&claim, Err(format!("用量续跑说明没送进任务会话：{error}")));
            return;
        }
        self.finish_or_fail(&claim, Ok(()));
        self.notify_changed(&task_id);
        self.wake();
    }

    /// 把一条 restart Steer 进 Kind 根会话：汇报这次启动打断、还没接续的任务，出接续卡。
    ///
    /// 根会话不可用（模型/凭证没接上）时 Later：效果留在库里，根会话好了再送。
    async fn deliver_restart(self: &Arc<Self>, claim: EffectClaim) {
        let EffectPayload::Restart { boot_id, task_ids } = &claim.payload else {
            self.finish_or_fail(&claim, Err("restart 载荷不是 restart".to_owned()));
            return;
        };
        let tasks = match self.interrupted_facts(task_ids) {
            Ok(tasks) => tasks,
            Err(error) => {
                self.finish_or_fail(&claim, Err(error));
                return;
            }
        };
        // 送之前已经被接续的任务不再报；没有要报的就收掉这条效果。
        if tasks.is_empty() {
            self.finish_or_fail(&claim, Ok(()));
            return;
        }
        let Some(inner) = self.inner.upgrade() else {
            self.later(&claim);
            return;
        };
        let guard = inner.lock().await;
        let Some(host) = guard.as_ref() else {
            drop(guard);
            self.later(&claim);
            return;
        };
        let body = json!({ "kind": "tasks_interrupted", "tasks": tasks });
        let sent = host
            .send_message(
                &format!("restart:{boot_id}"),
                UserMessage::text(body.to_string()).as_program("steer"),
                DeliveryMode::Steer,
            )
            .await;
        drop(guard);
        match sent {
            Ok(_) => best_effort(
                "restart 完成没写进任务库",
                self.store.complete_effect(&claim),
            ),
            Err(error) => best_effort(
                "restart 失败没写进任务库",
                self.store
                    .fail_effect(&claim, &error.to_string(), Self::now()),
            ),
        }
    }

    /// 这次启动扫描打断、此刻还「被打断了」的任务事实，按扫描顺序；只给 Kind 事实，不给判断。
    ///
    /// 只认载荷里的任务：上次启动问过、用户暂不的任务不再上卡。旧库里没带任务 id 的
    /// restart 载荷退回「全部还被打断的」——不能因为缺字段把那次汇报吞掉。
    fn interrupted_facts(&self, task_ids: &[TaskId]) -> Result<Vec<Value>, String> {
        let ids = if task_ids.is_empty() {
            self.store.task_ids().map_err(|error| error.to_string())?
        } else {
            task_ids.to_vec()
        };
        let mut facts = Vec::new();
        for task_id in ids {
            let Some(task) = self
                .store
                .task(&task_id)
                .map_err(|error| error.to_string())?
            else {
                continue;
            };
            if !task.is_interrupted() {
                continue;
            }
            let mut entry = json!({
                "id": task.id.as_str(),
                "title": task.title,
                "attempts": task
                    .runs
                    .iter()
                    .map(|run| run.attempts.len() as u64)
                    .sum::<u64>(),
            });
            if let Some(report) = task.latest_report() {
                let summary: String = report.summary.chars().take(RESTART_REPORT_CHARS).collect();
                entry["last_report"] = json!(summary);
            }
            facts.push(entry);
        }
        Ok(facts)
    }

    /// 一条任务输入发给 ThinAgent 的消息：文字、粘贴段、附件，照 Kind 对话的拼法。
    ///
    /// 附件路径在投递时从附件仓库解析（和 Kind 对话一样是只读副本）；空输入在记库阶段
    /// 就拒了，这里不会拼出空消息。
    fn say_message(&self, input: &Input) -> Result<UserMessage, String> {
        let mut blocks = Vec::new();
        if !input.text.is_empty() {
            blocks.push(model::ContentBlock::text(input.text.clone()));
        }
        for paste in &input.pastes {
            if !paste.is_empty() {
                blocks.push(model::ContentBlock::paste(paste.clone()));
            }
        }
        for quote in &input.quotes {
            blocks.push(model::ContentBlock::Quote {
                text: quote.text.clone(),
                source: quote.source.as_ref().map(|source| model::QuoteSource {
                    kind: source.kind.clone(),
                    id: source.id.clone(),
                    title: source.title.clone(),
                    version: source.version,
                    task_id: source.task_id.clone(),
                }),
            });
        }
        for object in &input.object_refs {
            blocks.push(model::ContentBlock::ObjectRef {
                kind: object.kind.clone(),
                id: object.id.clone(),
                title: object.title.clone(),
                version: object.version,
                task_id: object.task_id.clone(),
            });
        }
        for attachment in &input.attachments {
            let stored = tools::attachments::read(&self.data_dir, &attachment.id)
                .map_err(|error| error.to_string())?;
            blocks.push(model::ContentBlock::File {
                attachment_id: attachment.id.clone(),
                name: attachment.name.clone(),
                bytes: attachment.bytes,
                path: Some(stored.path.to_string_lossy().into_owned()),
                mime: None,
            });
        }
        Ok(UserMessage::new(blocks).with_origin(model::MessageOrigin::User))
    }

    /// 停/结束之后有人说话：按 mode 占席位，在原会话里接着开一次 Attempt，把输入送进去。
    ///
    /// 返回 Some(opened)：会话已开好、登记在跑表里，调用方负责 Steer 输入并收效果行。
    /// 返回 None：已经推迟/失败/完成，调用方直接返回。
    async fn resume_for_delivery(
        self: &Arc<Self>,
        claim: &EffectClaim,
        task: &Task,
        attempt: &Attempt,
        mode: ResumeMode,
    ) -> Option<OpenedResume> {
        if task.cancelled_message().is_some() {
            self.finish_or_fail(claim, Ok(()));
            return None;
        }
        // 和 Kind 的提前继续同一顺序：先开会话/占席位，成功后再按旧 Attempt 删效果。
        let waiting_usage = self.truly_waiting_usage(task).then_some(attempt.id);
        let (trigger, slot) = match mode {
            ResumeMode::Say => (AttemptTrigger::UserMessage, SlotKind::Person),
            ResumeMode::Interrupted => (AttemptTrigger::Resume, SlotKind::Wake),
        };
        match self
            .open_resume(task, attempt, trigger, slot, Vec::new())
            .await
        {
            Ok(mut opened) => {
                // 旧 UsageResume 等实际输入合法提交后再删；这里只把旧 Attempt 带出去。
                opened.waiting_usage = waiting_usage;
                Some(opened)
            }
            Err(ResumeBlock::Later | ResumeBlock::AlreadyStarted) => {
                self.later(claim);
                None
            }
            Err(ResumeBlock::AdmissionClosed(_)) => {
                // 红线拒绝不完成、不按失败退避，也不改原 due；原效果留库，暂停解除后再送。
                None
            }
            Err(ResumeBlock::PackageMissing) => {
                self.finish_or_fail(claim, Ok(()));
                None
            }
            Err(ResumeBlock::NoSession(reason)) => {
                self.finish_or_fail(claim, Err(reason));
                None
            }
        }
    }

    /// 确认卡「接续」：在原会话开一次新 Attempt（trigger resume），第一条输入是恢复说明。
    ///
    /// 返回新 Attempt 的编号；接不上时返回给用户看的原因。
    pub(crate) async fn resume_task(
        self: &Arc<Self>,
        task_id: &TaskId,
    ) -> Result<AttemptId, String> {
        let Some(task) = self
            .store
            .task(task_id)
            .map_err(|error| error.to_string())?
        else {
            return Err(format!("找不到这个任务：{task_id}"));
        };
        if let Some(reason) = task.cancelled_message() {
            return Err(reason.to_owned());
        }
        if task.is_program_gate() {
            return Err(
                "程序门没有会话可接续；要重跑用 gate_check_again，要换命令回 Kind 对话说"
                    .to_owned(),
            );
        }
        let Some(attempt) = task.latest_attempt().cloned() else {
            return Err("这个任务还没开跑，没有可接的会话".to_owned());
        };
        if !task.is_interrupted() {
            return Err(if task.was_interrupted() {
                "已经接着做了".to_owned()
            } else {
                "这个任务现在不是被打断了".to_owned()
            });
        }
        let opened = match self
            .open_resume(
                &task,
                &attempt,
                AttemptTrigger::Resume,
                SlotKind::Wake,
                Vec::new(),
            )
            .await
        {
            Ok(opened) => opened,
            Err(ResumeBlock::Later) => {
                return Err("现在接不上这个任务（没有空位或会话还在收尾），稍后再点一次".to_owned());
            }
            Err(ResumeBlock::AlreadyStarted) => return Err("已经接着做了".to_owned()),
            Err(ResumeBlock::AdmissionClosed(reason)) => return Err(reason),
            Err(ResumeBlock::PackageMissing) => {
                return Err("任务包缺了东西，接不上；看任务里的缺项".to_owned());
            }
            Err(ResumeBlock::NoSession(reason)) => return Err(reason),
        };
        // T052：接续前先把最新的上游结果交进会话（图子任务才有一段）。
        let upstream_sent = match self
            .send_upstream_note_guarded(&opened.host, &task, opened.attempt_id)
            .await
        {
            Ok(sent) => sent,
            Err(error)
                if matches!(
                    &error,
                    ServiceError::Agent(agent::AgentError::SendAdmissionClosed { .. })
                ) =>
            {
                // 上游结果没有提交：这次接续的输入一条都没进会话，按未派送收尾。
                self.discard_send_rejected_attempt(task_id, &opened.host, opened.attempt_id)
                    .await;
                return Err(format!(
                    "上游结果没送进任务会话：{}",
                    self.send_admission_reason(task_id, &error)
                ));
            }
            Err(error) => {
                // 普通发送失败照旧只记日志：恢复说明仍按原路送。
                eprintln!("上游结果没送进任务会话：{error}");
                false
            }
        };
        let request_id = format!("resume:{task_id}:{}", opened.attempt_id);
        let sent = opened
            .host
            .send_message_guarded(
                &request_id,
                UserMessage::text(self.resume_note(&task)).as_program("steer"),
                DeliveryMode::Steer,
                || self.task_send_permit(task_id, opened.attempt_id, &opened.host),
            )
            .await;
        if let Err(error) = sent {
            let admission_closed = matches!(
                &error,
                ServiceError::Agent(agent::AgentError::SendAdmissionClosed { .. })
            );
            if upstream_sent {
                // 上游结果已经真实提交：这个 Attempt 不能记成「没开成会话」。
                // 按同一 Task/Attempt 记正式停止，再对原宿主做有界本地收尾；确认不了
                // 就明确未确认，原宿主留在在跑表里交给正在处理同一批资源的红线/原 owner。
                let reason = if admission_closed {
                    self.send_admission_reason(task_id, &error)
                } else {
                    error.to_string()
                };
                let settled = self
                    .settle_partial_resume_delivery(task_id, opened.attempt_id, &opened.host)
                    .await;
                return Err(match settled {
                    Ok(None) => format!(
                        "恢复说明没送进任务会话：{reason}；上游结果已经送进这个 Attempt，原 Attempt 停止事实已保存，原宿主已确认空闲并关闭会话写者"
                    ),
                    Ok(Some(note)) => format!(
                        "恢复说明没送进任务会话：{reason}；上游结果已经送进这个 Attempt，原 Attempt 停止事实已保存，原宿主已确认空闲并关闭会话写者；{note}"
                    ),
                    Err(gap) => format!(
                        "恢复说明没送进任务会话：{reason}；上游结果已经送进这个 Attempt，停止事实或原宿主收尾还没确认：{gap}"
                    ),
                });
            }
            if admission_closed {
                self.discard_send_rejected_attempt(task_id, &opened.host, opened.attempt_id)
                    .await;
                return Err(format!(
                    "恢复说明没送进任务会话：{}",
                    self.send_admission_reason(task_id, &error)
                ));
            }
            // 恢复说明没送出去：别留一个没人做的空 Attempt。
            opened.host.shutdown().await;
            self.forget_running(opened.host.agent().id().as_str());
            best_effort(
                "接续说明没送出去的 Attempt 没收尾",
                self.store.end_attempt(
                    task_id,
                    opened.attempt_id,
                    Self::now(),
                    AttemptEnd::NotOpened,
                ),
            );
            self.release_seat(task_id.as_str());
            return Err(format!("恢复说明没送进任务会话：{error}"));
        }
        self.wake();
        Ok(opened.attempt_id)
    }

    /// 上游说明已提交、恢复说明没送成的正式终点。
    ///
    /// 沿原 `Store::stop_attempt` 先记停止，再按 `stop_active_host` 的有界本地收尾处理
    /// 同一宿主。只有原 Task/Attempt、正式会话绑定和原宿主 Arc 都对上、停止事实写成功
    /// 且原宿主确认空闲并关闭会话写者时才移出登记和放席位；任何一步不能确认都保留原
    /// 工作（宿主留在在跑表里），交正在处理同一批资源的红线或原 owner。已持久终态原样，
    /// 不用停止前的探测或 shutdown 返回代签，也不改后来身份。
    ///
    /// `Ok(None)`：停止事实、宿主空闲和写者关闭都确认，观察到的后台作业与手动压缩也都
    /// 有收束结果；`Ok(Some(note))`：这三项确认，但 note 列的本地资源还不能确认；
    /// `Err(gap)`：停止事实或原宿主收尾不能确认，调用方保留原工作。
    async fn settle_partial_resume_delivery(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        host: &Arc<ServiceHost>,
    ) -> Result<Option<String>, String> {
        let Some(attempt) = self.original_attempt(task_id, attempt_id) else {
            return Err("原 Attempt 已不在任务库，停止事实没有按原身份写入".to_owned());
        };
        if attempt.conversation.as_ref().map(ConversationId::as_str)
            != Some(host.agent().id().as_str())
        {
            return Err("原宿主与原 Attempt 的正式会话不一致，未用后来身份补签".to_owned());
        }
        if attempt.ended_at.is_some() {
            return Err("原 Attempt 已有正式终态，本次未改动；本地收尾由原执行处理".to_owned());
        }
        let Some(running) = self
            .running_for(task_id, attempt_id)
            .filter(|running| !running.retained && Arc::ptr_eq(&running.host, host))
        else {
            return Err("原宿主已不在原 Attempt 的登记里，本地收尾未确认".to_owned());
        };
        let stop = self
            .stop_active_host(task_id, &attempt, &running, None, || {})
            .await;
        // 以停止写后的实际持久状态为准；停止前的快照和 shutdown 返回都不能单独代签。
        let shutdown = stop.host_shutdown;
        let persisted_terminal = self
            .original_attempt(task_id, attempt_id)
            .is_some_and(|attempt| attempt.ended_at.is_some());
        let host_confirmed =
            shutdown.is_some_and(|shutdown| shutdown.idle && shutdown.writer_closed);
        if stop.stop_write_error.is_none() && persisted_terminal && host_confirmed {
            self.finish_red_line_host(
                &stop.task_id,
                stop.attempt_id,
                &stop.conversation,
                &stop.host,
                stop.host_shutdown,
            );
            let mut unconfirmed = Vec::new();
            if shutdown.is_some_and(|shutdown| shutdown.compaction != CompactionShutdown::Idle) {
                unconfirmed.push("原宿主的手动压缩还没确认");
            }
            if stop
                .outcomes
                .iter()
                .any(|(_, outcome)| *outcome != tools::JobStopOutcome::Terminated)
            {
                unconfirmed.push("原后台作业没有确认全部结束");
            }
            if stop.observed_jobs.iter().any(|(job_id, _)| {
                !stop
                    .outcomes
                    .iter()
                    .any(|(stopped_id, _)| stopped_id == job_id)
            }) {
                unconfirmed.push("原后台作业没有取到收束结果");
            }
            return if unconfirmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(unconfirmed.join("；")))
            };
        }
        // 停止写不成或原宿主还没确认：不移出登记、不放席位，正在处理的红线仍能拿到原宿主。
        self.notify_changed(task_id);
        Err(match stop.stop_write_error {
            Some(error) => error,
            None if !persisted_terminal => "停止事实写后仍读不到正式终态".to_owned(),
            None => "原宿主没有确认空闲并关闭会话写者".to_owned(),
        })
    }

    /// 重开同一会话前，如果这个会话的宿主是保留状态（报告后后台还在跑），
    /// 先停命令、关宿主（shutdown 显式放掉会话写锁）、移除，再 notify/open。
    async fn stop_retained_for_reopen(&self, task_id: &TaskId, conversation: &str) {
        let host = {
            let running = self.running.lock().expect("thinagent 表锁被毒化");
            running.get(conversation).and_then(|entry| {
                if entry.retained {
                    Some(Arc::clone(&entry.host))
                } else {
                    None
                }
            })
        };
        let Some(host) = host else {
            return;
        };
        host.agent()
            .stop_background_jobs("重开任务会话前停掉保留的后台命令")
            .await;
        host.shutdown().await;
        drop(host);
        let removed = self
            .running
            .lock()
            .expect("thinagent 表锁被毒化")
            .remove(conversation);
        drop(removed);
        self.session_relinquished.notify_waiters();
        self.notify_changed(task_id);
    }

    /// 在原会话里接一次 Attempt（T028 的说话接续和确认卡接续共用）。
    ///
    /// 只做「占席位、落 Attempt、开回原会话、登记在跑表」；第一条消息由调用方送。
    /// 先占席位再落 Attempt：席位不够按 Later 处理，不能留下没有会话的空 Attempt。
    async fn open_resume(
        self: &Arc<Self>,
        task: &Task,
        attempt: &Attempt,
        trigger: AttemptTrigger,
        slot: SlotKind,
        handoffs: Vec<Handoff>,
    ) -> Result<OpenedResume, ResumeBlock> {
        // 崩溃/重启留下的、还没收尾的 Attempt 不在这里抢（留给恢复链）。
        if attempt.ended_at.is_none() {
            return Err(ResumeBlock::Later);
        }
        // 没开成会话的 Attempt 没有历史可续：说明了再失败，别一直压着。
        if attempt.end == Some(AttemptEnd::NotOpened) {
            return Err(ResumeBlock::NoSession(
                "上一次 Attempt 没开成会话，接不上；任务要重新派发".to_owned(),
            ));
        }
        let Some(conversation) = attempt.conversation.clone() else {
            return Err(ResumeBlock::NoSession(
                "这个任务没有可接着做的会话".to_owned(),
            ));
        };
        // 会话 id 先解析：续接入口要的是 SessionId，不是不透明字符串。
        let Ok(resume) = SessionId::parse(conversation.as_str()) else {
            return Err(ResumeBlock::NoSession(format!(
                "原会话 id 不合法：{conversation}"
            )));
        };
        // 红线准入预验：必须在停保留宿主、占席位等副作用之前；暂停或读不出来都不接新工作。
        self.resume_admission(&task.id)?;
        // 同一会话的 5 条重开路径都在这里汇合：先停掉保留宿主里的后台命令、
        // 关宿主，再走现有的锁通知，避免报「会话写锁没让出来」。
        self.stop_retained_for_reopen(&task.id, conversation.as_str())
            .await;
        // 终态报告在工具调用里落库，那一轮可能还在写最后一段回答：会话写者没让出来
        // 之前不落新 Attempt（T028.5 e2e：报完立刻说「接着做」会撞上收尾）。
        // 效果留到下一次泵再领，攒够 2s 退避也不丢；不能在这里记一份「没开成」的失败报告。
        if let Err(session::SessionError::AlreadyOwned { .. }) =
            session::SessionStore::open(&self.data_dir, &resume)
        {
            return Err(ResumeBlock::Later);
        }
        let key = task.id.as_str().to_owned();
        let running = self.running_tasks();
        let max = self.exec_seats.load(Ordering::SeqCst);
        if self
            .slots
            .lock()
            .expect("席位表锁被毒化")
            .reserve(&key, slot, &running, max)
            .is_err()
        {
            // 席位满（说话接续含 person 多占的那 1 个）：效果留在库里，腾出来再领。
            self.emit_schedule("queued", task.id.as_str(), "seats-full", None);
            return Err(ResumeBlock::Later);
        }
        let after_not_opened = task
            .latest_attempt()
            .is_some_and(|latest| latest.end == Some(AttemptEnd::NotOpened));
        let begun =
            self.begin_followup_admitted(&task.id, trigger.clone(), handoffs, after_not_opened);
        let attempt_id = match begun {
            Ok(Some(attempt_id)) => {
                self.record_attempt_trace(task, attempt_id, &trigger);
                attempt_id
            }
            Ok(None) => {
                self.release_seat(&key);
                return Err(ResumeBlock::AlreadyStarted);
            }
            Err(TaskError::RedLineAdmissionClosed { root }) => {
                self.release_seat(&key);
                return Err(ResumeBlock::AdmissionClosed(
                    self.red_line_admission_reason(&TaskId::from(root)),
                ));
            }
            Err(error) => {
                self.release_seat(&key);
                return Err(ResumeBlock::NoSession(format!(
                    "接着做没写进任务库：{error}"
                )));
            }
        };
        let prepared = match self.prepare(task, None, PrepareMode::NeedsModel) {
            Ok(prepared) => prepared,
            Err(missing) => {
                // 这次接续的 Attempt 已经落了：缺项写在它上面再收尾，不另开一条。
                self.record_missing_on(task, missing, attempt_id);
                self.release_seat(&key);
                return Err(ResumeBlock::PackageMissing);
            }
        };
        self.record_attempt_role(&task.id, attempt_id, prepared.role_ref.clone());
        if self.shutting_down.load(Ordering::SeqCst) {
            best_effort(
                "关机时没开的 Attempt 没收尾",
                self.store
                    .end_attempt(&task.id, attempt_id, Self::now(), AttemptEnd::NotOpened),
            );
            self.release_seat(&key);
            return Err(ResumeBlock::Later);
        }
        // 上一轮可能还在收尾。先挂上「宿主移出在跑表」的通知，再查锁；
        // 等到通知后只 open 一次，还占着就报错，不循环重试。
        let relinquished = self.session_relinquished.notified();
        tokio::pin!(relinquished);
        relinquished.as_mut().enable();
        if matches!(
            session::SessionStore::open(&self.data_dir, &resume),
            Err(session::SessionError::AlreadyOwned { .. })
        ) {
            if tokio::time::timeout(Duration::from_secs(5), relinquished)
                .await
                .is_err()
            {
                return Err(ResumeBlock::NoSession(
                    "上一轮还在收尾，会话写锁没让出来".to_owned(),
                ));
            }
            if matches!(
                session::SessionStore::open(&self.data_dir, &resume),
                Err(session::SessionError::AlreadyOwned { .. })
            ) {
                return Err(ResumeBlock::NoSession(
                    "上一轮还在收尾，会话写锁没让出来".to_owned(),
                ));
            }
        }
        let host = match self
            .open_thin(task, attempt_id, prepared, Some(resume))
            .await
        {
            Ok(host) => Arc::new(host),
            Err(error) => {
                best_effort(
                    "接着做的会话没开成的失败报告没写进去",
                    self.store.record_report(
                        &task.id,
                        attempt_id,
                        NewReport {
                            state: ReportState::Failed,
                            origin: ReportOrigin::Executor,
                            summary: format!("接着做时任务会话没开成：{error}"),
                            question: None,
                            outside: Vec::new(),
                        },
                        Self::now(),
                    ),
                );
                best_effort(
                    "接着做没开成的 Attempt 没收尾",
                    self.store.end_attempt(
                        &task.id,
                        attempt_id,
                        Self::now(),
                        AttemptEnd::NotOpened,
                    ),
                );
                self.release_seat(&key);
                return Err(ResumeBlock::NoSession(format!(
                    "接着做时会话没开成：{error}"
                )));
            }
        };
        // 每次 await 之后重查：没在关机、任务还在、这次仍是最新的 Attempt。
        let current = !self.shutting_down.load(Ordering::SeqCst)
            && self
                .store
                .task(&task.id)
                .ok()
                .flatten()
                .and_then(|stored| stored.latest_attempt().map(|attempt| attempt.id))
                == Some(attempt_id);
        if !current {
            host.shutdown().await;
            best_effort(
                "重查后失效的 Attempt 没收尾",
                self.store
                    .end_attempt(&task.id, attempt_id, Self::now(), AttemptEnd::NotOpened),
            );
            self.release_seat(&key);
            return Err(ResumeBlock::Later);
        }
        let conversation = host.agent().id().clone();
        if let Err(error) = self.store.attach_session(
            &task.id,
            attempt_id,
            ConversationId::new(conversation.as_str()),
        ) {
            host.shutdown().await;
            best_effort(
                "会话没接上的 Attempt 没收尾",
                self.store
                    .end_attempt(&task.id, attempt_id, Self::now(), AttemptEnd::NotOpened),
            );
            self.release_seat(&key);
            return Err(ResumeBlock::NoSession(format!("会话没接上：{error}")));
        }
        // 先订阅、登记、再交给调用方发：和 launch 一样，终态报告赶在第一条消息之前也不会漏。
        let events = host.agent().subscribe();
        self.running.lock().expect("thinagent 表锁被毒化").insert(
            conversation.as_str().to_owned(),
            RunningThin {
                host: Arc::clone(&host),
                task_id: task.id.clone(),
                attempt_id,
                retained: false,
            },
        );
        self.monitor(task.id.clone(), attempt_id, conversation, events);
        self.notify_changed(&task.id);
        Ok(OpenedResume {
            host,
            attempt_id,
            waiting_usage: None,
        })
    }

    /// 抄送 Kind：Inject 进发起任务的 Kind 会话，不唤醒；不在当前根会话时 Later。
    async fn deliver_notice(self: &Arc<Self>, claim: EffectClaim) {
        let EffectPayload::Notice { task_id, input_id } = &claim.payload else {
            self.finish_or_fail(&claim, Err("notice 载荷不是 notice".to_owned()));
            return;
        };
        let task = match self.store.task(task_id) {
            Ok(Some(task)) => task,
            Ok(None) => {
                self.finish_or_fail(&claim, Ok(()));
                return;
            }
            Err(error) => {
                self.finish_or_fail(&claim, Err(error.to_string()));
                return;
            }
        };
        let Some(input) = task
            .inputs
            .iter()
            .find(|input| input.id.as_str() == input_id.as_str())
        else {
            self.finish_or_fail(&claim, Ok(()));
            return;
        };
        let (text, chars) = relay_summary(&input.text);
        let mut body = json!({
            "kind": "task_cc",
            "task": {"id": task.id.as_str(), "title": task.title},
            "text": text,
        });
        if let Some(chars) = chars {
            body["chars"] = json!(chars);
        }
        let request_id = format!("task-cc:{}", input.id.as_str());
        let target = task.conversation.as_str();
        let Some(inner) = self.inner.upgrade() else {
            self.later(&claim);
            return;
        };
        let guard = inner.lock().await;
        let Some(host) = guard.as_ref() else {
            drop(guard);
            self.later(&claim);
            return;
        };
        if host.agent().id().as_str() != target {
            drop(guard);
            self.later(&claim);
            return;
        }
        let sent = host
            .send_message(
                &request_id,
                UserMessage::text(body.to_string()).as_program("inject"),
                DeliveryMode::Inject,
            )
            .await;
        drop(guard);
        match sent {
            Ok(_) => best_effort(
                "notice 完成没写进任务库",
                self.store.complete_effect(&claim),
            ),
            Err(error) => best_effort(
                "notice 失败没写进任务库",
                self.store
                    .fail_effect(&claim, &error.to_string(), Self::now()),
            ),
        }
    }

    fn later(&self, claim: &EffectClaim) {
        best_effort(
            "relay 推迟没写进任务库",
            self.store.defer_effect(claim, Self::now()),
        );
    }

    fn finish_or_fail(&self, claim: &EffectClaim, result: Result<(), String>) {
        match result {
            Ok(()) => best_effort("效果完成没写进任务库", self.store.complete_effect(claim)),
            Err(error) => best_effort(
                "效果失败没写进任务库",
                self.store.fail_effect(claim, &error, Self::now()),
            ),
        }
    }

    /// 执行一次 launch：重查、查任务包、开 ThinAgent、写回会话 id、发 assignment。
    ///
    /// 返回 true 表示开了会话并把 assignment 送进去了（席位留到轮次结束）；普通启动
    /// 失败写失败报告并结算原 Launch，同步准入拒绝只释放本次新开的宿主/会话写者，
    /// 原 Launch 留着等下一次，两者都返回 false。其余 false 由调用方释放起跑预约。
    async fn launch(self: &Arc<Self>, claim: EffectClaim) -> bool {
        let EffectPayload::Launch { task_id } = &claim.payload else {
            self.finish_or_fail(&claim, Err("launch 载荷不是 launch".to_owned()));
            return false;
        };
        if self.shutting_down.load(Ordering::SeqCst) {
            return false;
        }
        let mut task = match self.store.task(task_id) {
            Ok(Some(task)) => task,
            Ok(None) => {
                self.finish_or_fail(&claim, Ok(()));
                return false;
            }
            Err(error) => {
                self.finish_or_fail(&claim, Err(error.to_string()));
                return false;
            }
        };
        // 选择与真正执行之间再同步查一次红线准入；暂停或读失败都不能开 Attempt。
        match self.admission_root(task_id) {
            Ok(_) => {}
            Err(TaskError::RedLineAdmissionClosed { .. }) => return false,
            Err(TaskError::TaskNotFound(missing)) if missing == task_id.as_str() => {
                self.finish_or_fail(&claim, Ok(()));
                return false;
            }
            Err(error) => {
                self.finish_or_fail(&claim, Err(error.to_string()));
                return false;
            }
        }
        // T052：总任务不跑；图没确认、或上游还没全有 ready 结果的子任务不跑。
        // 重启扫描、开闸、崩溃重放都走这个入口，所以只挡这一处。
        if task.is_graph_root() {
            self.finish_or_fail(&claim, Ok(()));
            return false;
        }
        if let Some(parent) = task.parent.clone() {
            let arrangement = self
                .store
                .task(&parent)
                .ok()
                .flatten()
                .and_then(|root| root.arrangement);
            // T053：取消的图一项都不跑（确认过再取消不可能，这里只挡事实）。
            if arrangement
                .as_ref()
                .is_some_and(|arrangement| arrangement.cancelled.is_some())
            {
                self.finish_or_fail(&claim, Ok(()));
                return false;
            }
            let confirmed = arrangement
                .and_then(|arrangement| arrangement.confirmed)
                .is_some();
            let ready = match self.store.needs_ready(&task) {
                Ok(ready) => ready,
                Err(error) => {
                    self.finish_or_fail(&claim, Err(error.to_string()));
                    return false;
                }
            };
            if !confirmed || !ready {
                self.finish_or_fail(&claim, Ok(()));
                return false;
            }
        }
        // T053：门的重检是新 Attempt，允许同任务之前开过会话；别的任务重跑效果只把行收掉。
        // 只认真正开过会话的 Attempt：同步准入拒绝留下的同一 Attempt 可能已 attach
        // 会话 id，但确认没有派送（NotOpened），不能让它把原 Launch 当成「已有会话」收掉。
        if !task.is_gate() && task.latest_conversation_attempt().is_some() {
            self.finish_or_fail(&claim, Ok(()));
            return false;
        }
        // T053：门任务的准入——候选必须已经交接；同一候选不重复核；门还在跑就推迟。
        // 里程碑第一次开跑先写检查（D183）：这次 Attempt 不载入候选，也不需要 handoff。
        let mut gate_candidate = None;
        let mut write_checks = false;
        let mut rewrite_reason: Option<String> = None;
        if task.is_gate() {
            if !task.is_program_gate() && !task.has_gate_checks() {
                write_checks = true;
            } else if !task.is_program_gate()
                && let Some(guarded) = task
                    .needs
                    .first()
                    .and_then(|need| self.store.task(&need.from).ok().flatten())
                && task.gate_checks().is_some_and(|checks| {
                    checks.requirement_version != guarded.requirement_version()
                })
            {
                // 被把关任务的要求改了：检查绑的版本旧了，先按新要求重写一版（D183）。
                if task
                    .latest_attempt()
                    .is_some_and(|attempt| attempt.ended_at.is_none())
                {
                    self.later(&claim);
                    return false;
                }
                write_checks = true;
                rewrite_reason = Some(format!(
                    "被把关任务的要求改成第 {} 版，检查按新要求重写",
                    guarded.requirement_version()
                ));
            } else {
                let Some(need) = task.needs.first() else {
                    self.finish_or_fail(&claim, Ok(()));
                    return false;
                };
                let Some(handoff) = need.handoff.clone() else {
                    self.finish_or_fail(&claim, Ok(()));
                    return false;
                };
                if let Some(latest) = task.latest_attempt() {
                    if latest.ended_at.is_none() {
                        self.later(&claim);
                        return false;
                    }
                    let rerun_after_undetermined = task.is_program_gate()
                        && (latest.end == Some(AttemptEnd::Interrupted)
                            || task.latest_report().is_none()
                            || task
                                .latest_report()
                                .and_then(|report| task.verdict_for_gate_report(&report.id))
                                .is_some_and(|verdict| {
                                    verdict.conclusion == GateConclusion::Undetermined
                                        || verdict.commands_version != task.commands_version()
                                }));
                    if latest
                        .handoffs
                        .first()
                        .is_some_and(|checked| checked.report_id == handoff.report_id)
                        && !rerun_after_undetermined
                    {
                        self.finish_or_fail(&claim, Ok(()));
                        return false;
                    }
                }
                gate_candidate = Some(GateCandidate {
                    report_id: handoff.report_id.clone(),
                    requirement_version: handoff.requirement_version,
                });
            }
        }
        // 第一次开跑（或要求改了重写）先单独开写检查 Attempt；候选与候选产物不载入。
        if write_checks {
            return self.start_write_check(&claim, &task, rewrite_reason).await;
        }
        // 崩溃留下的、没有会话 id 的 Attempt 先收尾，再开新的。
        if let Err(error) = self.store.close_unopened_attempts(&task.id, Self::now()) {
            self.finish_or_fail(&claim, Err(error.to_string()));
            return false;
        }
        if let Ok(Some(reloaded)) = self.store.task(&task.id) {
            task = reloaded;
        }

        // T057：程序门不开 ThinAgent、不占席位；拿到候选后直接排一次异步检查。
        if task.is_program_gate() {
            let Some(candidate) = gate_candidate.clone() else {
                self.finish_or_fail(&claim, Ok(()));
                return false;
            };
            let handoffs: Vec<Handoff> = task
                .needs
                .iter()
                .filter_map(|need| need.handoff.clone())
                .collect();
            let trigger = AttemptTrigger::GateRecheck {
                candidate: candidate.clone(),
            };
            let attempt_id =
                match self.begin_attempt_admitted(&task.id, Self::now(), trigger.clone(), handoffs)
                {
                    Ok(attempt_id) => attempt_id,
                    Err(TaskError::RedLineAdmissionClosed { .. }) => return false,
                    Err(error) => {
                        self.finish_or_fail(&claim, Err(error.to_string()));
                        return false;
                    }
                };
            self.record_attempt_trace(&task, attempt_id, &trigger);
            self.record_attempt_rules(&task.id, attempt_id);
            // 检查/门任务不派角色（只读检查不许指派）；这里明确记空，和任务记录一致。
            self.record_attempt_role(&task.id, attempt_id, None);
            let root = self
                .data_dir
                .join("gate-checks")
                .join(format!("{}-{}", task.id, attempt_id.0));
            let registry = Arc::new(TaskRegistry::detached(root));
            let running = Arc::new(RunningGate::new(attempt_id, Arc::clone(&registry)));
            self.gate_jobs
                .lock()
                .expect("程序门表锁被毒化")
                .insert(task.id.as_str().to_owned(), Arc::clone(&running));
            let runtime = Arc::clone(self);
            let gate_id = task.id.clone();
            tokio::spawn(async move {
                runtime
                    .run_program_gate(gate_id, attempt_id, registry, running)
                    .await;
            });
            self.finish_or_fail(&claim, Ok(()));
            return false;
        }
        // 检查已冻住的里程碑——程序先按冻结版跑可执行项（不经过模型、不堵效果泵），
        // 跑完再开只读 ThinAgent 核文字判据；结果逐条进报告（D183/D186）。
        if task.is_gate() && task.has_gate_checks() {
            let Some(candidate) = gate_candidate.clone() else {
                self.finish_or_fail(&claim, Ok(()));
                return false;
            };
            let prepared = match self.prepare(&task, None, PrepareMode::NeedsModel) {
                Ok(prepared) => prepared,
                Err(missing) => {
                    if !self.record_missing(&task, missing) {
                        return false;
                    }
                    self.finish_or_fail(&claim, Ok(()));
                    return false;
                }
            };
            if let Err(error) = self.store.record_package_check(&task.id, Vec::new()) {
                self.finish_or_fail(&claim, Err(error.to_string()));
                return false;
            }
            if self.shutting_down.load(Ordering::SeqCst) {
                return false;
            }
            let handoffs: Vec<Handoff> = task
                .needs
                .iter()
                .filter_map(|need| need.handoff.clone())
                .collect();
            let trigger = AttemptTrigger::GateRecheck {
                candidate: candidate.clone(),
            };
            let attempt_id =
                match self.begin_attempt_admitted(&task.id, Self::now(), trigger.clone(), handoffs)
                {
                    Ok(attempt_id) => attempt_id,
                    Err(TaskError::RedLineAdmissionClosed { .. }) => return false,
                    Err(error) => {
                        self.finish_or_fail(&claim, Err(error.to_string()));
                        return false;
                    }
                };
            self.record_attempt_trace(&task, attempt_id, &trigger);
            self.record_attempt_rules(&task.id, attempt_id);
            // 检查/门任务不派角色（只读检查不许指派）；这里明确记空，和任务记录一致。
            self.record_attempt_role(&task.id, attempt_id, None);
            let root = self
                .data_dir
                .join("gate-checks")
                .join(format!("{}-{}", task.id, attempt_id.0));
            let registry = Arc::new(TaskRegistry::detached(root));
            let running = Arc::new(RunningGate::new(attempt_id, Arc::clone(&registry)));
            // 检查命令阶段登记进 gate_jobs：运行中点立即停能结束进程组（D183/D186）。
            self.gate_jobs
                .lock()
                .expect("程序门表锁被毒化")
                .insert(task.id.as_str().to_owned(), Arc::clone(&running));
            let runtime = Arc::clone(self);
            let gate_id = task.id.clone();
            tokio::spawn(async move {
                runtime
                    .run_milestone_checks(gate_id, attempt_id, prepared, registry, running)
                    .await;
            });
            self.finish_or_fail(&claim, Ok(()));
            // 席位留到核验会话结束（报告/轮次结束释放）；检查跑完但开不出会话时由 runner 释放。
            return true;
        }
        let prepared = match self.prepare(&task, None, PrepareMode::NeedsModel) {
            Ok(prepared) => prepared,
            Err(missing) => {
                if !self.record_missing(&task, missing) {
                    return false;
                }
                self.finish_or_fail(&claim, Ok(()));
                return false;
            }
        };
        if self.shutting_down.load(Ordering::SeqCst) {
            return false;
        }
        // 工作树只在第一次 Attempt 起跑前开一次；之后每个 Attempt 都用任务行里记下的
        // 那一份，不再 git worktree add。
        if task.worktree && task.worktree_state.is_none() {
            match crate::worktree::create_for(&task, &self.data_dir).await {
                Ok(worktree) => match self.store.attach_worktree(&task.id, worktree) {
                    Ok(updated) => task = updated,
                    Err(error) => {
                        self.finish_or_fail(&claim, Err(error.to_string()));
                        return false;
                    }
                },
                Err(crate::worktree::WorktreeIssue::NotRepository) => {
                    if !self.record_missing(&task, vec![missing_item(WORKTREE_NOT_A_REPO)]) {
                        return false;
                    }
                    self.finish_or_fail(&claim, Ok(()));
                    return false;
                }
                Err(crate::worktree::WorktreeIssue::Failed(message)) => {
                    if !self.record_missing(&task, vec![missing_item(message)]) {
                        return false;
                    }
                    self.finish_or_fail(&claim, Ok(()));
                    return false;
                }
            }
        }
        if self.shutting_down.load(Ordering::SeqCst) {
            return false;
        }
        if let Err(error) = self.store.record_package_check(&task.id, Vec::new()) {
            self.finish_or_fail(&claim, Err(error.to_string()));
            return false;
        }
        // T053：记下开跑时实际拿到的上游报告；门重检带候选事实。
        let handoffs: Vec<Handoff> = task
            .needs
            .iter()
            .filter_map(|need| need.handoff.clone())
            .collect();
        let trigger = match gate_candidate {
            Some(candidate) => AttemptTrigger::GateRecheck { candidate },
            None => AttemptTrigger::Launch,
        };
        let attempt_id =
            match self.begin_attempt_admitted(&task.id, Self::now(), trigger.clone(), handoffs) {
                Ok(attempt_id) => attempt_id,
                Err(TaskError::RedLineAdmissionClosed { .. }) => return false,
                Err(error) => {
                    self.finish_or_fail(&claim, Err(error.to_string()));
                    return false;
                }
            };
        let attempt_trace = self.record_attempt_trace(&task, attempt_id, &trigger);
        self.record_attempt_rules(&task.id, attempt_id);
        self.record_attempt_role(&task.id, attempt_id, prepared.role_ref.clone());
        // 任务开始拍一次影子快照（只读任务没有根，返回空）；失败照实记，不挡开跑。
        if let Err(error) = crate::snapshot::begin(&self.data_dir, &task) {
            eprintln!("任务 {} 的开始快照没拍成：{error}", task.id);
            crate::sandbox_ops::snapshot_failed_at_attempt(
                &task.id,
                attempt_id,
                &attempt_trace,
                "begin",
                &error,
            );
        }
        let assignment = self.assignment_text(&task, false);
        let outcome = self
            .open_attempt(&task, attempt_id, prepared, assignment)
            .await;
        match outcome {
            // 同步准入拒绝：输入没有提交，原 Launch 的 key/due/seq/generation/payload
            // 一律原样留在效果表里，等暂停解除后同一行再试；这里不结算、不写失败。
            OpenAttemptOutcome::AdmissionRejected => false,
            // 已派发和普通启动失败都按原路径结算 Launch；普通失败报告由 open_attempt 写。
            OpenAttemptOutcome::Dispatched | OpenAttemptOutcome::StartupFailed => {
                self.finish_or_fail(&claim, Ok(()));
                matches!(outcome, OpenAttemptOutcome::Dispatched)
            }
        }
    }

    /// 开一个已经开好的 Attempt 的 ThinAgent：重查还是最新、接上会话、登记在跑表、送任务书。
    ///
    /// 起跑（launch）与「里程碑可执行检查跑完」共用这一段；普通失败时照统一口径写失败报告
    /// 并收尾。同步发送准入拒绝时输入没有提交，只收本次新开的宿主/会话写者，并把同一个
    /// 未派送 Attempt 按 NotOpened 收尾，交调用方保住原 Launch/席位。
    async fn open_attempt(
        self: &Arc<Self>,
        task: &Task,
        attempt_id: AttemptId,
        prepared: PreparedAttempt,
        assignment: String,
    ) -> OpenAttemptOutcome {
        let host = match self.open_thin(task, attempt_id, prepared, None).await {
            Ok(host) => Arc::new(host),
            Err(error) => {
                best_effort(
                    "任务会话没开成的失败报告没写进去",
                    self.store.record_report(
                        &task.id,
                        attempt_id,
                        NewReport {
                            state: ReportState::Failed,
                            origin: ReportOrigin::Executor,
                            summary: format!("任务会话没开成：{error}"),
                            question: None,
                            outside: Vec::new(),
                        },
                        Self::now(),
                    ),
                );
                best_effort(
                    "没开成的 Attempt 没收尾",
                    self.store.end_attempt(
                        &task.id,
                        attempt_id,
                        Self::now(),
                        AttemptEnd::NotOpened,
                    ),
                );
                return OpenAttemptOutcome::StartupFailed;
            }
        };
        // 每次 await 之后重查：没在关机、任务还在、这次仍是最新的 Attempt。
        let current = !self.shutting_down.load(Ordering::SeqCst)
            && self
                .store
                .task(&task.id)
                .ok()
                .flatten()
                .and_then(|stored| stored.latest_attempt().map(|attempt| attempt.id))
                == Some(attempt_id);
        if !current {
            host.shutdown().await;
            best_effort(
                "重查后失效的 Attempt 没收尾",
                self.store
                    .end_attempt(&task.id, attempt_id, Self::now(), AttemptEnd::NotOpened),
            );
            return OpenAttemptOutcome::StartupFailed;
        }
        let conversation = host.agent().id().clone();
        if let Err(error) = self.store.attach_session(
            &task.id,
            attempt_id,
            ConversationId::new(conversation.as_str()),
        ) {
            host.shutdown().await;
            best_effort(
                "会话没接上的 Attempt 没收尾",
                self.store
                    .end_attempt(&task.id, attempt_id, Self::now(), AttemptEnd::NotOpened),
            );
            eprintln!("任务 {} 的会话没接上：{error}", task.id);
            return OpenAttemptOutcome::StartupFailed;
        }
        // 先订阅、登记、再发：turn 结束的事实和「会话还开着」都在第一条消息之前就位，
        // 免得报得比登记快的终态报告留下一个永远不释放的会话。
        let events = host.agent().subscribe();
        self.running.lock().expect("thinagent 表锁被毒化").insert(
            conversation.as_str().to_owned(),
            RunningThin {
                host: Arc::clone(&host),
                task_id: task.id.clone(),
                attempt_id,
                retained: false,
            },
        );
        self.monitor(task.id.clone(), attempt_id, conversation.clone(), events);
        self.notify_changed(&task.id);
        let sent = host
            .send_message_guarded(
                &format!("assignment:{}", task.id),
                UserMessage::text(assignment).as_program("follow-up"),
                DeliveryMode::FollowUp,
                || self.task_send_permit(&task.id, attempt_id, &host),
            )
            .await;
        if let Err(error) = sent {
            // 真同步准入拒绝：真实同步 append 之前就闭锁，输入没有提交，也不触发模型请求。
            // 不能走普通派发失败：那会写失败报告、把原 Attempt 记 Reported 并结算 Launch。
            if matches!(
                &error,
                ServiceError::Agent(agent::AgentError::SendAdmissionClosed { .. })
            ) {
                self.forget_running_if_same(conversation.as_str(), &host);
                host.shutdown().await;
                self.end_admission_rejected_attempt(&task.id, attempt_id);
                self.notify_changed(&task.id);
                return OpenAttemptOutcome::AdmissionRejected;
            }
            self.forget_running(conversation.as_str());
            best_effort(
                "派发失败的失败报告没写进去",
                self.store.record_report(
                    &task.id,
                    attempt_id,
                    NewReport {
                        state: ReportState::Failed,
                        origin: ReportOrigin::Executor,
                        summary: format!("任务派发没送进 ThinAgent：{error}"),
                        question: None,
                        outside: Vec::new(),
                    },
                    Self::now(),
                ),
            );
            best_effort(
                "派发失败的 Attempt 没收尾",
                self.store
                    .end_attempt(&task.id, attempt_id, Self::now(), AttemptEnd::Reported),
            );
            return OpenAttemptOutcome::StartupFailed;
        }
        OpenAttemptOutcome::Dispatched
    }

    /// 只移除本次 `open_attempt` 自己登记的那个宿主：同一会话如果已被后来宿主接管，
    /// 后续宿主留在表里，不能被这次拒绝顺手清掉。返回是否真的移除了本次 Arc。
    fn forget_running_if_same(&self, conversation: &str, host: &Arc<ServiceHost>) -> bool {
        let removed = {
            let mut running = self.running.lock().expect("thinagent 表锁被毒化");
            let same = running
                .get(conversation)
                .is_some_and(|entry| Arc::ptr_eq(&entry.host, host));
            if same {
                running.remove(conversation);
            }
            same
        };
        if removed {
            self.session_relinquished.notify_waiters();
            crate::notify_test_waiters();
        }
        removed
    }

    /// 同步准入拒绝只表达「已建、已确认没有派送」的同一个 Attempt。
    ///
    /// 别的路径已经正式写过 stop/report（`ended_at` 已填）就保持原样；最新 Attempt
    /// 已不是它也不动。`Store::end_attempt` 本身是幂等只写第一次，不会覆盖终态。
    fn end_admission_rejected_attempt(&self, task_id: &TaskId, attempt_id: AttemptId) {
        let still_current = self.store.task(task_id).ok().flatten().is_some_and(|task| {
            task.latest_attempt()
                .is_some_and(|attempt| attempt.id == attempt_id && attempt.ended_at.is_none())
        });
        if still_current {
            best_effort(
                "准入拒绝的 Attempt 没收尾",
                self.store
                    .end_attempt(task_id, attempt_id, Self::now(), AttemptEnd::NotOpened),
            );
        }
    }

    /// 同步准入拒绝的收尾：只清本次新开、还没派送的 Attempt、宿主和预约。
    ///
    /// 同宿主 Arc 才移出在跑表；最新 Attempt 已换成别的 owner 时不覆盖、也不释放
    /// 它那次的预约。已经正式写下的终态由 `end_attempt` 的第一次写保护。
    async fn discard_send_rejected_attempt(
        &self,
        task_id: &TaskId,
        host: &Arc<ServiceHost>,
        attempt_id: AttemptId,
    ) {
        host.shutdown().await;
        let conversation = host.agent().id().as_str().to_owned();
        self.forget_running_if_same(&conversation, host);
        self.end_admission_rejected_attempt(task_id, attempt_id);
        let owns_latest_attempt = self.store.task(task_id).ok().flatten().is_some_and(|task| {
            task.latest_attempt()
                .is_some_and(|attempt| attempt.id == attempt_id)
        });
        if owns_latest_attempt {
            self.release_seat(task_id.as_str());
        }
        self.notify_changed(task_id);
    }

    /// 任务包缺项先记事实、再按程序事实写一张 blocked 报告并排 relay；不开任务会话。
    ///
    /// 返回 false 表示红线准入已关闭：缺项不落库、原效果保留，由调用方释放预约。
    fn record_missing(&self, task: &Task, missing: Vec<MissingItem>) -> bool {
        let attempt = match self.begin_attempt_admitted(
            &task.id,
            Self::now(),
            AttemptTrigger::Launch,
            Vec::new(),
        ) {
            Ok(attempt) => attempt,
            Err(TaskError::RedLineAdmissionClosed { .. }) => return false,
            Err(error) => {
                eprintln!("任务 {} 记缺项 Attempt 失败：{error}", task.id);
                return true;
            }
        };
        self.record_attempt_trace(&task, attempt, &tasks::AttemptTrigger::Launch);
        self.record_attempt_rules(&task.id, attempt);
        self.record_missing_on(task, missing, attempt);
        true
    }

    /// 已经有一个开着的 Attempt 时记缺项：在它上面写 blocked 报告再收尾。
    ///
    /// 接续路径先落了 Attempt 才发现模型/角色用不了，不能另开一条（会撞「还有没结束的
    /// Attempt」），也不能让任务只停在 eprintln；卡片原因要写在这条 Attempt 上。
    fn record_missing_on(&self, task: &Task, missing: Vec<MissingItem>, attempt: AttemptId) {
        let summary = format!(
            "任务包缺：{}",
            missing
                .iter()
                .map(MissingItem::as_str)
                .collect::<Vec<_>>()
                .join("；")
        );
        if let Err(error) = self.store.record_package_check(&task.id, missing) {
            eprintln!("任务 {} 的任务包缺项没写进去：{error}", task.id);
            return;
        }
        best_effort(
            "任务包缺项报告没写进去",
            self.store.record_report(
                &task.id,
                attempt,
                NewReport {
                    state: ReportState::Blocked,
                    origin: ReportOrigin::Package,
                    summary,
                    question: None,
                    outside: Vec::new(),
                },
                Self::now(),
            ),
        );
        best_effort(
            "任务包缺项的 Attempt 没收尾",
            self.store
                .end_attempt(&task.id, attempt, Self::now(), AttemptEnd::NotOpened),
        );
    }

    /// T052：任务包里「上游结果」一段——按库里上游最新的 ready 报告现查（不只看 needs 上的交接），
    /// launch 和接续 Attempt 共用同一段构造。
    fn upstream_results_for(&self, task: &Task) -> Vec<Value> {
        let mut results = Vec::new();
        for need in &task.needs {
            let Ok(Some(upstream)) = self.store.task(&need.from) else {
                continue;
            };
            let Some(report) = upstream
                .reports
                .iter()
                .rev()
                .find(|report| report.state == ReportState::Ready)
            else {
                continue;
            };
            results.push(json!({
                "task_id": need.from.as_str(),
                "title": upstream.title,
                "report_id": report.id.as_str(),
                "requirement_version": report.version,
                "summary": report.summary,
            }));
        }
        results
    }

    fn upstream_note_text(&self, task: &Task) -> Option<String> {
        let results = self.upstream_results_for(task);
        if results.is_empty() {
            return None;
        }
        let mut lines = vec!["上游结果（最新）：".to_owned()];
        for item in results {
            lines.push(format!(
                "- {}（要求第 {} 版）：{}",
                item["title"].as_str().unwrap_or_default(),
                item["requirement_version"],
                item["summary"].as_str().unwrap_or_default()
            ));
        }
        Some(lines.join("\n"))
    }

    /// T056.2：接续说明（RESUME_NOTE）连同当前账本；空账本只发说明。
    fn resume_note(&self, task: &Task) -> String {
        let ledger = self.ledger_section(task);
        if ledger.is_empty() {
            RESUME_NOTE.to_owned()
        } else {
            format!(
                "{RESUME_NOTE}

{ledger}"
            )
        }
    }

    /// 起跑前的任务包检查：解析这次接手的角色用版、收紧工具、算出模型；缺项时返回缺的每一项。
    ///
    /// 新 Attempt 传 None：按当前有效版本（或用户固定选版）解析；同一个 Attempt 的
    /// 后续调用传它的 Attempt：只按记下的那一版，不再看当前版（D26）。`mode` 区分
    /// 要调模型的动作和不调模型的恢复：恢复只读会话日志和文件快照，不核模型可用性。
    fn prepare(
        &self,
        task: &Task,
        attempt: Option<&Attempt>,
        mode: PrepareMode,
    ) -> Result<PreparedAttempt, Vec<MissingItem>> {
        // 默认角色的 skill、规则和账本（写「无」）是编进本 crate 的常量：缺了是产品装配
        // 错误，不是任务事实，这里不拿常量自证。下面查的是任务本身和凭证的事实。
        let mut missing = Vec::new();
        // 先解析这次接手用的角色版本；停用/版本没了/草稿丢了就停在这里，
        // 写成缺项让任务待安排，不换人。
        let role = match crate::role_assembly::resolve(&self.data_dir, task, attempt) {
            Ok(role) => role,
            Err(reason) => {
                // 流程里的这一步写明是哪一轮哪一步，页面/Kind 找得到。
                let reason = match task.flow.as_ref().filter(|flow| flow.step_id.is_some()) {
                    Some(source) => {
                        crate::flow_surface::step_reason(&self.data_dir, source, &reason)
                    }
                    None => reason,
                };
                return Err(vec![missing_item(reason)]);
            }
        };
        let role_ref = role
            .as_ref()
            .map(crate::role_assembly::ResolvedRole::attempt_role);
        if task.requirement.trim().is_empty() {
            missing.push(missing_item("任务要求"));
        }
        if task.dod.trim().is_empty() {
            missing.push(missing_item("DoD"));
        }
        // 开了工作树的任务看工作树里那个 cwd；第一次起跑前工作树还没开，看到的是原 cwd。
        if !task.effective_cwd().is_dir() {
            missing.push(missing_item(format!(
                "工作目录不存在：{}",
                task.effective_cwd().display()
            )));
        }
        if !task.writes.is_empty() {
            missing.push(missing_item("写集（只读任务必须为空）"));
        }
        if task.code_mode {
            missing.push(missing_item("CodeMode（只读任务必须为否）"));
        }
        // 工具名单跟着任务的写入范围和 bash 开关走；旧任务冻结的旧名单仍要能接着做：
        // 账本两件/task_handback 之前各一版，以及 office_* 之前各一版。
        let (expected, legacy) = expected_tool_lists(task.write_scope.is_some(), task.bash);
        let actual: BTreeSet<&str> = task.tools.iter().map(String::as_str).collect();
        if actual != expected && !legacy.iter().any(|legacy| legacy == &actual) {
            missing.push(missing_item("工具名单（和写入范围不符）"));
        }
        if task.model.connection.trim().is_empty()
            || task.model.model.trim().is_empty()
            || task.model.effort_wanted.trim().is_empty()
        {
            missing.push(missing_item("模型选择"));
        }
        // 工具表 = 任务给的 ∩ 角色开关；角色没开写文件/跑命令就不给那几件。
        let tools = role.as_ref().map_or_else(
            || task.tools.clone(),
            |role| crate::role_assembly::effective_tools(&task.tools, &role.profile),
        );
        if let Some(role) = role.as_ref() {
            if role.profile.model.as_ref().is_some_and(|model| {
                model.connection.trim().is_empty() || model.model.trim().is_empty()
            }) {
                missing.push(missing_item("角色模型选择"));
            }
            let tool_keys = crate::root::tool_key_source(&self.options).present();
            for problem in crate::role_assembly::skill_problems(
                &self.data_dir,
                task.project_id.as_deref(),
                task.effective_cwd(),
                role,
                &tools,
                &tool_keys,
                self.projects.as_deref(),
            ) {
                missing.push(missing_item(problem));
            }
        }
        match crate::ledger::ledger_for(&self.store, task) {
            Ok(view) => {
                let chars = view.section().chars().count();
                if chars > 6000 {
                    missing.push(missing_item(format!(
                        "账本超出上限（{chars} 字，上限 6000）：任务太大，请拆任务"
                    )));
                }
            }
            Err(error) => missing.push(missing_item(format!("账本（读不出来：{error}）"))),
        }
        if !missing.is_empty() {
            return Err(missing);
        }

        // 新任务（有来源）在派工时已经解析并冻结，接手续跑也只认这一份，不再看角色当前
        // 模型；旧任务行没有来源，照旧按角色优先、否则任务冻结值（D26）。
        let selection = match task.model_sources {
            Some(_) => session::ModelSelection {
                connection: task.model.connection.clone(),
                model: task.model.model.clone(),
                effort_wanted: task.model.effort_wanted.clone(),
            },
            None => match role.as_ref().and_then(|role| role.profile.model.as_ref()) {
                Some(model) => session::ModelSelection {
                    connection: model.connection.clone(),
                    model: model.model.clone(),
                    effort_wanted: model
                        .effort
                        .clone()
                        .unwrap_or_else(|| task.model.effort_wanted.clone()),
                },
                None => session::ModelSelection {
                    connection: task.model.connection.clone(),
                    model: task.model.model.clone(),
                    effort_wanted: task.model.effort_wanted.clone(),
                },
            },
        };
        let mut config = self.options.model.clone();
        config.model = selection.model.clone();
        config.effort = Effort::new(selection.effort_wanted.clone());
        let credentials: Arc<dyn model::CredentialSource> = match mode {
            PrepareMode::RecoveryOnly => {
                // 恢复不调模型：模型行、连接和钥匙都不是它的输入，不在这里拦。
                // 宿主装配仍要一个凭证来源，给它一个永远签不出来的；真正的恢复
                // 只读会话日志、退文件快照。
                Arc::new(RecoveryOnlyCredential)
            }
            PrepareMode::NeedsModel => {
                let credentials = if let Some(factory) = &self.options.model_factory {
                    // 开跑前按这一刻的连接/模型可用事实核任务冻结的（或角色继承的）选择：
                    // 连接被删、模型从连接里移除时不出站，把原因写回任务卡，不回退到 Kind/别的模型。
                    // 根会话打开/重开不走这一段，保留它原有的恢复语义。
                    if let Err(reason) = crate::model_choice::validate(
                        &self.data_dir,
                        self.options.identity.as_deref(),
                        &self.model_settings,
                        &selection.connection,
                        &selection.model,
                        None,
                    ) {
                        return Err(vec![missing_item(format!("模型连接：{reason}"))]);
                    }
                    match factory(Some(&selection)) {
                        Ok((connection, resolved, credentials)) => {
                            if connection != selection.connection
                                || resolved.model != selection.model
                            {
                                return Err(vec![missing_item(format!(
                                    "模型连接：任务指定的是 {}/{}，生产装配实际解析成 {}/{}；不替它换模型",
                                    selection.connection,
                                    selection.model,
                                    connection,
                                    resolved.model
                                ))]);
                            }
                            config = resolved;
                            credentials
                        }
                        Err(message) => {
                            return Err(vec![missing_item(format!("模型连接：{message}"))]);
                        }
                    }
                } else {
                    self.options.credentials.clone()
                };
                let Some(credentials) = credentials else {
                    return Err(vec![missing_item(format!("{} 的凭证", selection.model))]);
                };
                if let Err(error) = credentials.admit(&selection.model) {
                    return Err(vec![missing_item(format!(
                        "{} 的凭证（{}）",
                        selection.model, error
                    ))]);
                }
                credentials
            }
        };
        Ok(PreparedAttempt {
            model: config,
            selection,
            record_selection: matches!(mode, PrepareMode::NeedsModel),
            credentials,
            role,
            role_ref,
            tools,
        })
    }

    /// 用冻结的模型选择、任务 cwd、冻结的工具名单和角色规则开一个 ThinAgent。
    ///
    /// 开了工作树的任务用工作树里对应的子目录；写类工具拿换算后的写入范围，
    /// 在 resolve 之后用它核目标。
    /// `resume` 是接着做的原会话；会话 id 不变，日志里的历史照常进这次请求。
    async fn open_thin(
        self: &Arc<Self>,
        task: &Task,
        attempt_id: AttemptId,
        prepared: PreparedAttempt,
        resume: Option<SessionId>,
    ) -> Result<ServiceHost, String> {
        let PreparedAttempt {
            model: model_config,
            selection,
            record_selection,
            credentials,
            role,
            role_ref: _,
            tools: effective_tools,
        } = prepared;
        let mut extra_tools =
            crate::root::web_extra_tools(&self.options, self.calendar_events.clone());
        extra_tools.push(std::sync::Arc::new(office::OfficeReadTool));
        let mut create_tool =
            office::OfficeCreateTool::new(self.data_dir.clone(), task.id.as_str())
                .with_sees_images(model_config.supports_images);
        if let Some(package_root) =
            crate::installer::installed_dir(&self.data_dir, "office-preview")
        {
            create_tool = create_tool.with_preview_package(package_root);
        }
        extra_tools.push(std::sync::Arc::new(create_tool));
        extra_tools.push(Arc::new(TaskReportTool::new(
            Arc::clone(self),
            task.id.clone(),
            attempt_id,
        )));
        extra_tools.push(Arc::new(TaskHandbackTool::new(
            Arc::clone(self),
            task.id.clone(),
            attempt_id,
        )));
        extra_tools.push(Arc::new(TaskLedgerNoteTool::new(
            Arc::clone(self),
            task.id.clone(),
            attempt_id,
        )));
        extra_tools.push(Arc::new(TaskLedgerHistoryTool::new(
            Arc::clone(self),
            task.id.clone(),
        )));
        extra_tools.extend(
            crate::vision_tools::VisionTools::new(
                self.data_dir.clone(),
                Arc::new(crate::vision_runtime::VisionRuntime::with_model_settings(
                    self.data_dir.clone(),
                    self.options.identity.clone(),
                    Arc::clone(&self.model_settings),
                )),
                Arc::new(crate::vision_tools::SystemScreenPermission),
            )
            .writable(),
        );
        let mut agent_config = self.options.config.clone();
        // 根宿主的解析器绑定根连接；任务按这次装配实际选中的连接每轮重新解析（
        // 改设置后任务下一轮也用新值，不重开 Attempt）。旧任务行没有 model_sources 时
        // 角色模型优先，这里必须跟 prepare 的选型同一份，不能拿任务行的连接另算。
        agent_config.model_resolver = Some(self.model_settings.resolver(
            &self.data_dir,
            self.options.identity.as_deref(),
            &selection.connection,
        ));
        // 这个 Attempt 的请求记在实际选中的连接上：摘要/失败用量都用同一个连接定价。
        agent_config.model_connection = Some(selection.connection.clone());
        agent_config.plugin_switches = Some(tools::plugins::switches_for(&self.data_dir));
        agent_config.tool_keys = crate::root::tool_key_source(&self.options);
        agent_config.write_scope = task.effective_write_scope();
        agent_config.extra_write_scope = Some(
            self.data_dir
                .join("library")
                .join("office")
                .join(task.id.as_str()),
        );
        // 命令沙箱的世界 = 任务自己的工作目录 + 写集 + Office 第二个根（D197）。
        // 只读任务没有写根：命令也没有写的地方（这些任务本来就没有 bash）。
        let mut sandbox_roots = Vec::new();
        let mut task_temp_dir = None;
        if let Some(scope) = agent_config.write_scope.clone() {
            sandbox_roots.push(task.effective_cwd().to_path_buf());
            sandbox_roots.push(scope);
            if let Some(extra) = agent_config.extra_write_scope.clone() {
                sandbox_roots.push(extra);
            }
            // D199：每件任务一个临时目录（任务数据目录下）；TMPDIR 和包缓存指过去，
            // 写只多放这一个；它不在快照的根里，所以不进快照/交付差异。
            let temp = self
                .data_dir
                .join("tasks")
                .join(task.id.as_str())
                .join("tmp");
            if let Err(error) = std::fs::create_dir_all(&temp) {
                eprintln!("任务 {} 的临时目录没建成：{error}", task.id);
            }
            sandbox_roots.push(temp.clone());
            task_temp_dir = Some(temp);
        }
        let mut sandbox = tools::CommandSandbox::new(sandbox_roots);
        if let Some(temp) = task_temp_dir {
            sandbox = sandbox.with_temp_dir(temp);
        }
        agent_config.command_sandbox = Some(sandbox);
        // 写类工具/bash/起后台 job 之前补拍一次快照；失败只记日志和 ops，不挡执行。
        // 会话 id 在 Agent::open 之后填进来：ops 的 trace 要挂到这次 Attempt 的会话树上。
        let session_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        {
            let data_dir = self.data_dir.clone();
            let snapshot_task = task.clone();
            let lock = std::sync::Arc::new(std::sync::Mutex::new(()));
            let session_slot = Arc::clone(&session_slot);
            agent_config.before_write_snapshot = Some(std::sync::Arc::new(move |turn| {
                let guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Err(error) = crate::snapshot::touch(&data_dir, &snapshot_task, turn) {
                    eprintln!("任务 {} 的写前快照没拍成：{error}", snapshot_task.id);
                    let session = session_slot
                        .lock()
                        .map(|slot| slot.clone())
                        .unwrap_or_default();
                    crate::sandbox_ops::snapshot_failed_for_turn(
                        snapshot_task.id.as_str(),
                        session.as_deref(),
                        turn,
                        attempt_id,
                        "touch",
                        &error,
                    );
                }
                drop(guard);
            }));
        }
        // 工具结果的两个事实：写被拒 → aios.sandbox.write_denied；skill 加载成功 → 用量。
        {
            let task_id = task.id.clone();
            let data_dir = self.data_dir.clone();
            let attempt = attempt_id;
            agent_config.tool_result_hook =
                Some(std::sync::Arc::new(move |session, turn, call, result| {
                    crate::sandbox_ops::on_tool_result(
                        task_id.as_str(),
                        session,
                        turn,
                        call,
                        result,
                    );
                    crate::skill_usage::on_tool_result(
                        &data_dir,
                        task_id.as_str(),
                        attempt,
                        call,
                        result,
                    );
                }));
        }
        // 角色块作为可动态更新的固定块：系统提示按会话冻结不能改，角色却要在下一次
        // 接手时用新版；内容变了就由动态块在末尾补一条（前面那版不再用）。
        agent_config.identity_prompt = Some(
            "You are AIOS's executor: you investigate and implement the task Kind hands you."
                .to_owned(),
        );
        if let Some(role) = role.as_ref() {
            let text = crate::role_assembly::role_block(role);
            agent_config.dynamic_block = Some(Arc::new(move || {
                Some(agent::DynamicBlock {
                    title: "AIOS 角色配置（当前生效；同一个 Attempt 不换版）：".to_owned(),
                    kind: "role".to_owned(),
                    text: text.clone(),
                })
            }));
        }
        // 角色配的技能就是这次会话能看/能加载的全部；默认角色（None）照旧。
        agent_config.skill_filter = role.as_ref().map(|role| role.profile.skills.clone());
        // 授权 ∩ 就绪：任务记录里的能力名单是上限，工具自己的 key/插件条件是就绪。
        // 每步读一次任务记录，运行中加能力（确认卡）下一次请求就按新名单拼表和目录。
        // 读不出来（或任务不在了）返回不可确认：本步不做模型请求/工具动作，
        // 不拿基础工具表当退路，也不缓存上一份名单。
        {
            let data_dir = self.data_dir.clone();
            let base_tools = effective_tools.clone();
            let task_id = task.id.clone();
            agent_config.authorized_tools = Some(std::sync::Arc::new(move || {
                let store = match tasks::Store::open(data_dir.join(crate::TASKS_DB_FILE)) {
                    Ok(store) => store,
                    Err(error) => {
                        eprintln!("任务 {} 的授权读不出来：{error}", task_id);
                        return Err(agent::AuthorizationUnavailable);
                    }
                };
                match store.task(&task_id) {
                    Ok(Some(task)) => Ok(tools::capabilities::authorized_tool_names(
                        &base_tools,
                        task.authorized.as_deref(),
                    )),
                    Ok(None) => {
                        eprintln!("任务 {task_id} 不在了，授权不能确认");
                        Err(agent::AuthorizationUnavailable)
                    }
                    Err(error) => {
                        eprintln!("任务 {task_id} 的授权读不出来：{error}");
                        Err(agent::AuthorizationUnavailable)
                    }
                }
            }));
        }
        agent_config.project_instructions_path_only = false;
        // 任务挂在项目上：把该项目作用域的规则文件追加成这个 Attempt 的又一个
        // instruction root。全局规则（data-dir/rules/AGENTS.md）在前、项目规则在后；
        // 没挂项目的任务只读全局那份。
        if let Some(project_id) = task.project_id.as_deref() {
            agent_config
                .instruction_roots
                .push(crate::rules::project_rules_root(&self.data_dir, project_id));
            // 项目任务读项目自己的 .agents/skills、项目复制版、原件、配置根；
            // 复制版同名遮住原件。项目根优先用项目记录的目录，没有才从任务 cwd 找。
            let root = self
                .projects
                .as_ref()
                .and_then(|store| store.get(project_id).ok().flatten())
                .and_then(|project| project.dir)
                .or_else(|| tools::project_root(task.effective_cwd()));
            agent_config.skill_place = Some(tools::SkillPlace::Project {
                id: project_id.to_owned(),
                root,
            });
        } else {
            // 个人任务不读用户的 ~/.agents（D191，和 Kind 两侧同一口径）；指令发现也只
            // 到任务自己的目录为止，工作根外的 AGENTS.md 不进。
            agent_config.skill_roots = Vec::new();
            agent_config.skill_place = Some(tools::SkillPlace::Personal);
            agent_config.instruction_boundary = Some(task.effective_cwd().to_path_buf());
        }
        if let Ok(memory) = crate::memory::MemoryRuntime::open(&self.data_dir) {
            let memory = std::sync::Arc::new(memory);
            agent_config.memory_context = Some(memory.thin_provider(task.project_id.clone()));
            agent_config.memory_delivery = Some(memory.delivery_hook());
        }
        let fixed_runtime = Arc::clone(self);
        let fixed_task = task.id.clone();
        agent_config.compaction_fixed_block = Some(std::sync::Arc::new(move || {
            fixed_runtime.compaction_task_block(&fixed_task, attempt_id)
        }));
        let mut policy = thin_policy(
            task.bash,
            role.as_ref().is_none_or(|role| role.profile.write_files),
            role.as_ref().is_none_or(|role| role.profile.run_commands),
        );
        if task.tools.iter().any(|name| name == "office_create")
            && tools::plugins::switches_for(&self.data_dir).is_on(tools::PluginId::Office)
        {
            policy.push_str(
                "\nOffice plugin is on: you also have office_create for new xlsx files. It writes under the AIOS library/office/<taskId>/ area; after it succeeds, read the file back before reporting. When the preview package is installed it also renders pages for a visual self-check; the receipt itself says 出图看过 N 页 or 未做视觉自检 — repeat what the receipt says. Never claim a visual check the receipt does not say.",
            );
        }
        let agent = agent::Agent::open(AgentOpenOptions {
            data_dir: self.data_dir.clone(),
            cwd: task.effective_cwd().to_path_buf(),
            resume,
            model: model_config,
            config: agent_config,
            credentials: Some(credentials),
            append_hook_factory: self.options.append_hook_factory.clone(),
            extra_tools,
            tool_policy: ToolPolicy {
                only: Some(effective_tools.clone()),
                // ThinAgent 不等命令、不盯后台输出；要等就转后台，结果会叫醒它。
                no_wait: true,
            },
            policy_prompt: Some(policy),
        })
        .await
        .map_err(|error| error.to_string())?;
        // 旧任务行没有 model_sources 时，角色选型只在 prepare 里算过一次；把这次实际
        // 选择写成会话日志的 durable 事实，任务卡/监控/用量等待从同一条日志按轮定价，
        // 不再拿任务行上的连接另算一份。选择没变就不重复写。
        let selection_differs = selection.connection != task.model.connection
            || selection.model != task.model.model
            || selection.effort_wanted != task.model.effort_wanted;
        if record_selection
            && selection_differs
            && session::last_model_selection(&agent.session_events_from(0)).as_ref()
                != Some(&selection)
        {
            agent
                .select(&selection)
                .await
                .map_err(|error| format!("这次实际选中的模型没写进会话：{error}"))?;
        }
        register_attempt_session(&self.store, task, attempt_id, agent.id().as_str());
        if let Ok(mut slot) = session_slot.lock() {
            *slot = Some(agent.id().as_str().to_owned());
        }
        // 任务对话的恢复连文件一起退（按这之前每一拍的快照）。
        let data_dir = self.data_dir.clone();
        let rewind_task = task.clone();
        Ok(
            ServiceHost::new(agent).with_file_rewind(std::sync::Arc::new(move |turn| {
                crate::snapshot::restore_before_turn(&data_dir, &rewind_task, turn)
            })),
        )
    }

    /// 开写检查 Attempt 的会话：空目录、只读工具 + gate_checks_write、固定说明。
    async fn open_check_writer(
        self: &Arc<Self>,
        gate: &Task,
        attempt_id: AttemptId,
        prepared: PreparedAttempt,
        scratch: &std::path::Path,
    ) -> Result<ServiceHost, String> {
        let PreparedAttempt {
            model: model_config,
            selection,
            record_selection,
            credentials,
            ..
        } = prepared;
        let mut extra_tools: Vec<Arc<dyn Tool>> = Vec::new();
        extra_tools.push(Arc::new(GateChecksWriteTool::new(
            Arc::clone(self),
            gate.id.clone(),
            attempt_id,
        )));
        extra_tools.push(Arc::new(TaskReportTool::new(
            Arc::clone(self),
            gate.id.clone(),
            attempt_id,
        )));
        let mut agent_config = self.options.config.clone();
        // 检查/门用的模型也按这次装配实际选中的连接每轮解析（和任务同一个接缝）：
        // 旧门行没有 model_sources 时角色模型优先，不能拿门行连接另算。
        agent_config.model_resolver = Some(self.model_settings.resolver(
            &self.data_dir,
            self.options.identity.as_deref(),
            &selection.connection,
        ));
        agent_config.model_connection = Some(selection.connection.clone());
        agent_config.extra_write_scope = None;
        agent_config.write_scope = None;
        agent_config.tool_keys = crate::root::tool_key_source(&self.options);
        agent_config.identity_prompt = Some(
            "You are AIOS's check-writer: you write the frozen checks a milestone gate uses to judge candidates."
                .to_owned(),
        );
        agent_config.project_instructions_path_only = false;
        let tools_list: Vec<String> = CHECK_WRITER_TOOLS
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let agent = agent::Agent::open(AgentOpenOptions {
            data_dir: self.data_dir.clone(),
            cwd: scratch.to_path_buf(),
            resume: None,
            model: model_config,
            config: agent_config,
            credentials: Some(credentials),
            append_hook_factory: self.options.append_hook_factory.clone(),
            extra_tools,
            tool_policy: ToolPolicy {
                only: Some(tools_list),
                no_wait: true,
            },
            policy_prompt: Some(CHECK_WRITER_POLICY.to_owned()),
        })
        .await
        .map_err(|error| error.to_string())?;
        // 和任务 Attempt 同一条：检查写者这次实际选中的模型也写进会话日志。
        let selection_differs = selection.connection != gate.model.connection
            || selection.model != gate.model.model
            || selection.effort_wanted != gate.model.effort_wanted;
        if record_selection
            && selection_differs
            && session::last_model_selection(&agent.session_events_from(0)).as_ref()
                != Some(&selection)
        {
            agent
                .select(&selection)
                .await
                .map_err(|error| format!("检查写者实际选中的模型没写进会话：{error}"))?;
        }
        register_attempt_session(&self.store, gate, attempt_id, agent.id().as_str());
        Ok(ServiceHost::new(agent))
    }

    /// 任务当前 Attempt 的宿主还开着时给出来（任务对话的双 Esc 恢复要用）。
    pub fn running_host_for_task(&self, task_id: &str) -> Option<Arc<ServiceHost>> {
        let task = self.task(task_id).ok()?;
        let attempt = task.latest_attempt()?;
        self.running_for(&task.id, attempt.id)
            .map(|running| running.host)
    }

    /// 任务对话的双 Esc 恢复：有宿主用宿主；结束了/停了的任务照 D82 接回原会话的那条路
    /// 临时拉一个宿主，只退，不开新的一轮——不建 Attempt、任务状态不变。
    ///
    /// 菜单（List）只读会话日志，不用为看一眼菜单去开宿主。
    pub(crate) async fn rewind_task(
        self: &Arc<Self>,
        request: crate::protocol::RewindRequest,
    ) -> Result<crate::protocol::RewindResponse, ServiceError> {
        let task_id = request
            .task_id
            .clone()
            .ok_or_else(|| ServiceError::TaskUnavailable("没有指定任务".to_owned()))?;
        if let Some(host) = self.running_host_for_task(&task_id) {
            return host.rewind(request).await;
        }
        let task = self.task(&task_id)?;
        let attempt = task
            .latest_attempt()
            .filter(|attempt| attempt.conversation.is_some())
            .cloned()
            .ok_or_else(|| {
                ServiceError::TaskUnavailable(
                    "这个任务没在跑，也没有可退的会话；文件也一起退不了".to_owned(),
                )
            })?;
        if attempt.ended_at.is_none() {
            return Err(ServiceError::TaskUnavailable(
                "这个任务还在收尾，等它结束再退".to_owned(),
            ));
        }
        if request.action == crate::protocol::RewindAction::List {
            let events = self.attempt_session_events(&attempt)?;
            return Ok(crate::protocol::RewindResponse {
                messages: crate::rewind::candidates(&events),
                applied: None,
            });
        }
        // 总结会多写一次摘要请求的用量。恢复不写用量，不用这条。
        let summarize = matches!(
            request.action,
            crate::protocol::RewindAction::SummarizeFrom
                | crate::protocol::RewindAction::SummarizeUpTo
        );
        let conversation = if summarize {
            let conversation = attempt.conversation.as_ref().expect("上面筛过");
            Some(SessionId::parse(conversation.as_str()).map_err(|error| {
                ServiceError::TaskUnavailable(format!("任务对话的会话 id 不合法：{error}"))
            })?)
        } else {
            None
        };
        let mode = if summarize {
            PrepareMode::NeedsModel
        } else {
            PrepareMode::RecoveryOnly
        };
        let host = self.open_rewind_host(&task, &attempt, mode).await?;
        // 这个宿主只用来恢复/总结，不走 turn；两种总结都是摘要请求，和普通请求共用
        // 发送路径，要读本轮解析。开好就按任务连接/模型冻结一份（模型和档仍是任务
        // 冻结的选择，不恢复按目录猜），请求、运维日志和回执才用同一份。
        // 恢复不动模型，不必读设置。
        if summarize {
            host.agent().freeze_oneshot_resolution();
        }
        // 写者已经在这个临时宿主手里：现在记日志末端，总结写的段只会出现在它之后。
        let before_seq = host.agent().last_seq();
        let response = host.rewind(request).await;
        // 放写锁前固定本次事务自己的区间；之后不再按日志另找一段。
        // 被拒也要取：摘要已经落盘、随后替换被拒时，用量事实已经变了。
        let usage_window = if summarize {
            host.compaction_window_since(before_seq)
        } else {
            None
        };
        host.shutdown().await;
        if let (Some(conversation), Some(window)) = (conversation.as_ref(), usage_window.as_ref()) {
            self.notify_compaction_usage_window(&task.id, conversation, window);
        }
        response
    }

    /// 读一个已结束 Attempt 的会话日志（只读，不抢写锁）。
    fn attempt_session_events(
        &self,
        attempt: &Attempt,
    ) -> Result<Vec<session::Event>, ServiceError> {
        let conversation = attempt
            .conversation
            .as_ref()
            .ok_or_else(|| ServiceError::TaskUnavailable("这个任务没有可退的会话".to_owned()))?;
        let session_id = SessionId::parse(conversation.as_str()).map_err(|error| {
            ServiceError::TaskUnavailable(format!("任务对话的会话 id 不合法：{error}"))
        })?;
        let snapshot = session::SessionStore::open_read_only(&self.data_dir, &session_id)
            .map_err(|error| ServiceError::TaskUnavailable(format!("任务对话打不开：{error}")))?;
        Ok(snapshot.events().to_vec())
    }

    /// 用已完成 Attempt 的会话开一个只用来恢复的宿主：走 open_thin 的原会话接回路径，
    /// 不建 Attempt，也不进在跑表。`mode` 跟着动作走。
    async fn open_rewind_host(
        self: &Arc<Self>,
        task: &Task,
        attempt: &Attempt,
        mode: PrepareMode,
    ) -> Result<Arc<ServiceHost>, ServiceError> {
        let conversation = attempt
            .conversation
            .as_ref()
            .map(|id| id.as_str())
            .unwrap_or_default();
        let resume = SessionId::parse(conversation).map_err(|error| {
            ServiceError::TaskUnavailable(format!("任务对话的会话 id 不合法：{error}"))
        })?;
        // 刚结束的任务可能还在收尾：上一轮的宿主没让出会话写锁。轮询等它让出来，
        // 最多 5 秒；还不让就照实说，别把「正在收尾」说成「退不了」。
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match session::SessionStore::open(&self.data_dir, &resume) {
                Err(session::SessionError::AlreadyOwned { .. })
                    if std::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(session::SessionError::AlreadyOwned { .. }) => {
                    return Err(ServiceError::TaskUnavailable(
                        "任务刚结束，原会话还在收尾；等它收完再退".to_owned(),
                    ));
                }
                _ => break,
            }
        }
        let prepared = self.prepare(task, Some(attempt), mode).map_err(|missing| {
            let detail = missing
                .iter()
                .map(|item| item.as_str().to_owned())
                .collect::<Vec<_>>()
                .join("；");
            ServiceError::TaskUnavailable(format!("原会话现在打不开：{detail}"))
        })?;
        let host = self
            .open_thin(task, attempt.id, prepared, Some(resume))
            .await
            .map_err(|error| {
                ServiceError::TaskUnavailable(format!("原会话没打开，退不了：{error}"))
            })?;
        Ok(Arc::new(host))
    }

    /// 一个 Attempt 的会话在本进程里还开着（task_status 要状态用）。
    fn running_for(&self, task_id: &TaskId, attempt_id: AttemptId) -> Option<RunningThin> {
        let running = self.running.lock().expect("thinagent 表锁被毒化");
        running
            .values()
            .find(|entry| entry.task_id == *task_id && entry.attempt_id == attempt_id)
            .map(|entry| RunningThin {
                host: Arc::clone(&entry.host),
                task_id: entry.task_id.clone(),
                attempt_id: entry.attempt_id,
                retained: entry.retained,
            })
    }

    /// 按任务库重读原 Attempt 的正式记录；核验会话绑定可能在扫描快照之后才写入，
    /// 不能用进入扫描前的 Task 快照认宿主，也不能把后来 Attempt 的会话算给原工作。
    fn original_attempt(&self, task_id: &TaskId, attempt_id: AttemptId) -> Option<Attempt> {
        self.store
            .task(task_id)
            .ok()
            .flatten()
            .and_then(|task| task.attempt(attempt_id).cloned())
    }

    /// 宿主移出在跑表；叫醒等会话锁的续接。
    fn forget_running(&self, conversation: &str) {
        self.running
            .lock()
            .expect("thinagent 表锁被毒化")
            .remove(conversation);
        self.session_relinquished.notify_waiters();
        // 宿主移除是测试等的「会话写锁放开」事实：等完再叫醒，避免醒来又睡死。
        crate::notify_test_waiters();
    }

    /// 报告/交回后若还有后台命令，把宿主标 retained（不移除、不占席位）。
    fn retain_after_report(&self, conversation: &str) -> bool {
        let mut running = self.running.lock().expect("thinagent 表锁被毒化");
        let Some(entry) = running.get_mut(conversation) else {
            return false;
        };
        if entry.host.agent().background_turn().is_none() {
            return false;
        }
        entry.host.agent().set_background_only();
        entry.retained = true;
        true
    }

    /// 某个任务当前保留着的后台命令轮号（停止入口用）。
    fn retained_background(&self, task_id: &TaskId) -> Option<(String, u64)> {
        let running = self.running.lock().expect("thinagent 表锁被毒化");
        running.values().find_map(|entry| {
            if entry.task_id != *task_id || !entry.retained {
                return None;
            }
            entry
                .host
                .agent()
                .background_turn()
                .map(|turn| (entry.host.agent().id().as_str().to_owned(), turn))
        })
    }

    /// 停下某个 Attempt 的保留后台命令，交回原作业键与 owner 收束结果。
    ///
    /// 先持住原宿主 Arc 和实际会话/轮次，并记录停前看到的同轮作业 ID；再等原
    /// `kill_turn` 的键控结果。普通停止入口和红线共用这条执行路径。
    ///
    /// `on_owner_held` 只在原 Attempt 的保留宿主、原轮次和至少一个同轮作业都已实际
    /// 观察到时、调用原 `kill_turn` 之前调用一次；没取到原宿主或没观察到同轮作业
    /// （包括早退的 None）都不调用。
    async fn kill_retained_background(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        reason: &str,
        on_owner_held: impl FnOnce(),
    ) -> Option<RetainedBackgroundStop> {
        let running = self.running_for(task_id, attempt_id)?;
        if !running.retained {
            return None;
        }
        let turn = running.host.agent().background_turn()?;
        let conversation = running.host.agent().id().as_str().to_owned();
        let observed_jobs: Vec<String> = running
            .host
            .agent()
            .running_jobs()
            .into_iter()
            .filter(|job| job.turn == turn)
            .map(|job| job.id)
            .collect();
        if !observed_jobs.is_empty() {
            on_owner_held();
        }
        let outcomes = running.host.agent().kill_turn(turn, reason).await;
        Some(RetainedBackgroundStop {
            task_id: task_id.clone(),
            attempt_id,
            conversation,
            turn,
            observed_jobs,
            outcomes,
            host: Arc::clone(&running.host),
            host_shutdown: None,
        })
    }

    /// 红线对原宿主的本地收尾：等原驱动空闲、显式关原会话写者、读原手动压缩状态。
    /// 原 Arc 不动已受理输入；超时只返回 None，由汇总保持未确认。
    async fn settle_host_bounded(host: &ServiceHost) -> Option<HostShutdown> {
        tokio::time::timeout(
            ACTIVE_HOST_SETTLE_TIMEOUT,
            host.finish_after_cancel_requested(),
        )
        .await
        .ok()
    }

    /// 红线对已登记的 active（非 retained）宿主：先按原 Attempt 写 stop，再取消、
    /// 停原后台作业并做有界本地收尾。返回原 Arc 和观察，不重查后来的 Attempt。
    ///
    /// `on_owner_held` 只在原宿主 Arc 与原 Attempt 的正式会话绑定匹配、即将写停止
    /// 事实之前调用一次；普通停止传空操作。
    ///
    /// `red_line_cause` 是本次红线暂停的实际触发原因；红线控制停用既有
    /// `AbortCause::Hook` 带该原因收尾，普通停止/部分接续传 None 保持 User。
    async fn stop_active_host(
        &self,
        task_id: &TaskId,
        attempt: &Attempt,
        running: &RunningThin,
        red_line_cause: Option<&str>,
        on_owner_held: impl FnOnce(),
    ) -> ActiveHostStop {
        let conversation = running.host.agent().id().as_str().to_owned();
        if attempt
            .conversation
            .as_ref()
            .is_some_and(|bound| bound.as_str() == conversation)
        {
            on_owner_held();
        }
        let stop_write_error = match self.store.stop_attempt(task_id, attempt.id, Self::now()) {
            Ok(_) => None,
            Err(error) => Some(format!("原 Attempt 停止事实没写进任务库：{error}")),
        };
        let active_turn = running.host.agent().current_step().map(|(turn, _)| turn);
        let observed_jobs = running
            .host
            .agent()
            .running_jobs()
            .into_iter()
            .map(|job| (job.id, job.turn))
            .collect();
        let agent = running.host.agent();
        let abort = match red_line_cause {
            Some(cause) => session::AbortCause::Hook {
                reason: format!("{RED_LINE_ABORT_REASON_PREFIX}{cause}"),
            },
            None => session::AbortCause::User,
        };
        agent.cancel_with(abort);
        let outcomes = agent.stop_background_jobs(STOPPED_JOB_REASON).await;
        self.cancel_background_limit(attempt.id);
        let host_shutdown = Self::settle_host_bounded(&running.host).await;
        ActiveHostStop {
            task_id: task_id.clone(),
            attempt_id: attempt.id,
            conversation,
            active_turn,
            observed_jobs,
            outcomes,
            stop_write_error,
            host: Arc::clone(&running.host),
            host_shutdown,
            orphans_remain: false,
        }
    }

    /// 保留后台停止的共用收尾：移出在跑表、发 task-changed、放席位。
    fn finish_retained_background(&self, stop: &RetainedBackgroundStop) {
        self.forget_running(&stop.conversation);
        self.notify_changed(&stop.task_id);
        self.release_seat(stop.task_id.as_str());
    }

    /// 红线宿主收尾的共用本地清理：只有原 Arc 仍登记、原宿主已确认空闲并放会话写者时
    /// 才移出；席位只在原 Attempt 仍是最新时释放。手动压缩是否确认只进暂停结果的
    /// 分类，不参与这里的可移除条件；普通保留后台立即停仍走 `finish_retained_background`。
    fn finish_red_line_host(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        conversation: &str,
        host: &Arc<ServiceHost>,
        shutdown: Option<HostShutdown>,
    ) {
        let Some(shutdown) = shutdown else {
            return;
        };
        if !shutdown.idle || !shutdown.writer_closed {
            return;
        }
        if !self.forget_running_if_same(conversation, host) {
            return;
        }
        // 席位是任务级的：只有原 Attempt 仍是最新才释放，避免替后来宿主或 Attempt 签名。
        let latest_is_original = self
            .store
            .task(task_id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().map(|attempt| attempt.id))
            == Some(attempt_id);
        if latest_is_original {
            self.release_seat(task_id.as_str());
        }
        self.notify_changed(task_id);
    }

    /// 保留的后台命令还在跑（TaskReadHeader.backgroundRunning）。
    fn background_running(&self, task_id: &TaskId, attempt_id: AttemptId) -> bool {
        self.running
            .lock()
            .expect("thinagent 表锁被毒化")
            .values()
            .any(|entry| {
                entry.task_id == *task_id
                    && entry.attempt_id == attempt_id
                    && entry.retained
                    && entry.host.agent().background_turn().is_some()
            })
    }

    /// 保留宿主的最后一个后台命令结算了：移除宿主、放会话锁、通知页面。
    fn finish_retained_if_idle(&self, conversation: &str) {
        let task_id = {
            let running = self.running.lock().expect("thinagent 表锁被毒化");
            let Some(entry) = running.get(conversation) else {
                return;
            };
            if !entry.retained || entry.host.agent().background_turn().is_some() {
                return;
            }
            entry.task_id.clone()
        };
        self.forget_running(conversation);
        self.notify_changed(&task_id);
    }

    /// 宿主移除后通知页面重读页头。
    fn notify_changed(&self, task_id: &TaskId) {
        crate::notify_test_waiters();
        drop(self.changed.send(task_id.as_str().to_owned()));
    }

    /// 压缩用量已落盘时让头部重读：这次压缩的摘要带用量，或摘要收到用量后失败时
    /// 写的既有后台用量事实。只认这次事务自己固定的区间（compaction_id + start + 终止
    /// 界限）：同会话前后两次压缩各有 id，后一次用量不能算到前一次头上；终止界限由事务
    /// 收尾时固定（end 写失败时是失败前最后一条已落盘事件），不要求持久 end 存在。
    /// 运行中的监视循环和临时宿主总结都走这一条读法。没有用量不动价格。
    fn notify_compaction_usage_window(
        &self,
        task_id: &TaskId,
        conversation: &SessionId,
        window: &CompactionWindow,
    ) {
        let Ok(store) = session::SessionStore::open_read_only(&self.data_dir, conversation) else {
            return;
        };
        if compaction_usage_in_window(
            store.events(),
            &window.compaction_id,
            window.start_seq,
            window.end_seq,
        ) {
            self.notify_usage_changed(task_id);
        }
    }

    /// 任务用量变了：叫醒这个任务；计入总任务汇总时再带上总任务的 id。
    /// 只发受影响的任务，不广播整库。
    fn notify_usage_changed(&self, task_id: &TaskId) {
        self.notify_changed(task_id);
        let Ok(Some(task)) = self.store.task(task_id) else {
            return;
        };
        let Ok(all) = self.store.all_tasks() else {
            return;
        };
        let root = crate::red_line::root_of(&task, &all);
        if root.id != *task_id {
            self.notify_changed(&root.id);
        }
    }

    fn monitor(
        self: &Arc<Self>,
        task_id: TaskId,
        attempt_id: AttemptId,
        conversation: SessionId,
        mut events: tokio::sync::broadcast::Receiver<AgentEvent>,
    ) {
        let runtime = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(AgentEvent::TurnEnded { outcome, .. }) => {
                        runtime
                            .turn_ended(&task_id, attempt_id, &conversation, outcome)
                            .await;
                        // 收尾的宿主/会话事实都落完再叫醒，等待者醒来看到的是新状态。
                        crate::notify_test_waiters();
                        runtime.watch_turn_settles(conversation.as_str());
                    }
                    Ok(AgentEvent::JobCompleted { .. }) => {
                        runtime.finish_retained_if_idle(conversation.as_str());
                        crate::notify_test_waiters();
                    }
                    Ok(AgentEvent::CompactionEnded {
                        compaction_id,
                        start_seq,
                        end_seq,
                        ..
                    }) => {
                        // 任务书+账本随压缩固定块在同一次 Replace 里重铺，不再单独 Steer。
                        // 摘要用量已落盘的要让头部重读；历史替换/end 写失败的那两条也算，
                        // 因为用量在替换之前就写进日志了。区间是这次事务收尾时固定的。
                        runtime.notify_compaction_usage_window(
                            &task_id,
                            &conversation,
                            &CompactionWindow {
                                compaction_id,
                                start_seq,
                                end_seq,
                            },
                        );
                        crate::notify_test_waiters();
                    }
                    Ok(_) => {
                        // ThinAgent 会话变了对测试也是「有变化」：等 assignment/会话事件的
                        // 测试靠它唤醒重查（根宿主转发只覆盖 Kind 会话）。
                        crate::notify_test_waiters();
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }

    /// 回合结束后宿主相位可能比 TurnEnded 事件晚一拍落定；测试里的「不在跑」等待
    /// 靠这个补一次叫醒（只影响测试/调试构建，release 不排这个任务）。
    #[cfg(any(test, debug_assertions))]
    fn watch_turn_settles(&self, conversation: &str) {
        let host = {
            let running = self.running.lock().expect("thinagent 表锁被毒化");
            running
                .get(conversation)
                .map(|entry| Arc::clone(&entry.host))
        };
        let Some(host) = host else {
            return;
        };
        tokio::spawn(async move {
            for _ in 0..100_000 {
                if !host.agent().is_running() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            crate::notify_test_waiters();
        });
    }

    /// 写范围：先按用户写的原样核原话，核过再展开 ~；确认卡确认的路径不再要求出现在原话里。
    fn prepare_write_scope(
        &self,
        conversation: &str,
        raw: &str,
        confirmed: bool,
    ) -> Result<PathBuf, ToolFailure> {
        // 兼容旧 e2e 回放脚本：它们的 task_accept 还写相对范围。只在 e2e 进程环境里
        // 展开成根会话目录；生产/真 key 路径没有这个变量，仍拒绝相对路径。
        if crate::e2e_legacy_write_scope() {
            let scope = raw.trim();
            if !scope.starts_with('/') && !scope.starts_with("~/") {
                return Ok(self.options.cwd.join(scope));
            }
        }
        crate::write_scope::validate(raw).map_err(ToolFailure::plain)?;
        if !confirmed
            && crate::ledger::find_user_words(&self.data_dir, conversation, raw.trim())
                .map_err(ToolFailure::plain)?
                .is_none()
        {
            return Err(ToolFailure::plain(format!(
                "write_scope 不在用户原话里：{raw}。路径要照用户原话抄，以 / 或 ~/ 开头；用户没给路径就不要派，也不要用 ask_user_question 代替。先加载 aios-tasks skill，再调用 propose_action，action=confirm_write_scope，details={{\"write_scope\":\"{raw}\",\"task\":{{…task_accept 的完整参数（含 title/quote/requirement/dod）…}}}}，让用户确认写到哪。"
            )));
        }
        crate::write_scope::expand(raw).map_err(ToolFailure::plain)
    }

    /// 任务归属与起点：项目 id、用户点名起点都先校验；项目默认目录不存在就报错，
    /// 不偷偷退回对话目录。只读任务的起点按 用户路径（文件取父目录）→ 项目默认 → $HOME；
    /// 写任务：用户路径（文件取父目录）→ 写范围所在目录。返回 (cwd, 项目 id, 来源)。
    /// 没给起点的任务自己的空目录；键 = 受理幂等键，同一个键重试还是同一处。
    ///
    /// 目录第一次用时建出来，之后不清理、不换位置；它不在用户按名字点的路径里，
    /// 所以也不会冒充项目目录。
    fn task_home(&self, placement_key: &str) -> Result<PathBuf, ToolFailure> {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in placement_key.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let path = self.data_dir.join("tasks").join(format!("{hash:016x}"));
        std::fs::create_dir_all(&path)
            .map_err(|error| ToolFailure::plain(format!("任务目录建不出来：{error}")))?;
        Ok(path)
    }

    fn resolve_placement(
        &self,
        context: &ToolContext,
        placement_key: &str,
        cwd: Option<String>,
        project: Option<String>,
        read_only: bool,
        write_start: Option<PathBuf>,
    ) -> Result<(PathBuf, Option<String>, Option<String>), ToolFailure> {
        let project = match project {
            None => None,
            Some(project_id) => {
                let store = self
                    .projects
                    .as_ref()
                    .ok_or_else(|| ToolFailure::plain("项目库没开，不能给任务挂项目"))?;
                let project = store
                    .get(&project_id)
                    .map_err(|error| ToolFailure::plain(format!("项目读不出来：{error}")))?
                    .ok_or_else(|| ToolFailure::plain(format!("项目不存在：{project_id}")))?;
                Some(project)
            }
        };
        if let Some(raw) = cwd {
            let raw = raw.trim();
            let path = if raw == "~" {
                std::env::var_os("HOME")
                    .filter(|home| !home.is_empty())
                    .map(PathBuf::from)
                    .filter(|home| home.is_absolute())
                    .ok_or_else(|| ToolFailure::plain("找不到主目录，不能展开 ~"))?
            } else if raw.starts_with("~/") {
                crate::write_scope::expand(raw).map_err(ToolFailure::plain)?
            } else {
                PathBuf::from(raw)
            };
            let path = if path.is_absolute() {
                path
            } else {
                context.cwd.join(path)
            };
            if !path.exists() {
                return Err(ToolFailure::plain(format!(
                    "用户点的起点不存在：{}",
                    path.display()
                )));
            }
            let path = if path.is_file() {
                path.parent()
                    .map(std::path::Path::to_path_buf)
                    .unwrap_or(path)
            } else {
                path
            };
            if !path.is_dir() {
                return Err(ToolFailure::plain(format!(
                    "用户点的起点不是目录：{}",
                    path.display()
                )));
            }
            let path = std::fs::canonicalize(&path).unwrap_or(path);
            return Ok((
                path,
                project.map(|project| project.id),
                Some("user".to_owned()),
            ));
        }
        if let Some(start) = write_start {
            if !start.is_dir() {
                return Err(ToolFailure::plain(format!(
                    "写入范围的起点目录不存在：{}",
                    start.display()
                )));
            }
            let path = std::fs::canonicalize(&start).unwrap_or(start);
            return Ok((
                path,
                project.map(|project| project.id),
                Some("write_scope".to_owned()),
            ));
        }
        if let Some(dir) = project.as_ref().and_then(|project| project.dir.as_ref()) {
            if !dir.is_dir() {
                return Err(ToolFailure::plain(format!(
                    "项目默认目录 {} 不存在；告诉用户，问怎么办",
                    dir.display()
                )));
            }
            let path = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone());
            return Ok((
                path,
                project.as_ref().map(|project| project.id.clone()),
                Some("project".to_owned()),
            ));
        }
        // 只读调查没有目录也不问：用户没点、项目没默认目录，就给它自己一个空目录（D191），
        // 不再落到 Kind 的主目录。目录名由受理幂等键定，重试拿到同一个。
        if read_only {
            let path = self.task_home(placement_key)?;
            return Ok((
                path,
                project.map(|project| project.id),
                Some("task".to_owned()),
            ));
        }
        Err(ToolFailure::plain(
            "写任务没有可用的起点：给 cwd，或让 write_scope 可定位",
        ))
    }

    /// 核对任务原话；到点轮的核对范围还包括这条约定存下的原文（当前为 condition）。
    fn verify_dispatch_quote(
        &self,
        conversation: &str,
        quote: &str,
    ) -> Result<tasks::QuoteSource, String> {
        match crate::ledger::verify_task_quote(&self.data_dir, conversation, quote) {
            Ok(source) => Ok(source),
            Err(error) => {
                let Some(origin) = self.dispatched_origin(conversation) else {
                    return Err(error);
                };
                let Some(calendar) = self.calendar.as_ref() else {
                    return Err(error);
                };
                let Ok(Some(appointment)) = calendar.appointment(&origin.appointment_id) else {
                    return Err(error);
                };
                if appointment.condition.trim().contains(quote.trim()) {
                    Ok(tasks::QuoteSource::Appointment {
                        appointment_id: origin.appointment_id,
                    })
                } else {
                    Err(error)
                }
            }
        }
    }

    /// Kind 的 task_accept：冻结模型选择与执行策略、落任务和 launch、回任务 id。
    ///
    /// 写入范围为空 = 只读调查（9 件工具）；有范围 = 写任务（加 write、edit）。
    /// bash 开关不在 task_accept 字段里，由服务在创建时按设置冻结：只读任务不给；
    /// 写任务打开时再加 bash 和后台任务三件（15 件）。
    fn accept(
        &self,
        context: &ToolContext,
        call_id: &str,
        args: TaskAcceptArgs,
        confirmed_scope: bool,
    ) -> Result<(Task, bool), ToolFailure> {
        let TaskAcceptArgs {
            title,
            quote,
            requirement,
            dod,
            kind_note,
            capabilities,
            cwd,
            project,
            write_scope,
            worktree,
            constraints,
            estimate_cost_usd,
            estimate_minutes,
            cost_limit_cents,
            deadline_at,
            role,
            role_version,
            model_spec,
        } = args;
        let conversation = context
            .session_id()
            .ok_or_else(|| ToolFailure::plain("没有会话 id，不能受理任务"))?
            .to_owned();
        crate::ledger::verify_user_words(&self.data_dir, &conversation, &constraints)
            .map_err(ToolFailure::plain)?;
        let quote_source = self
            .verify_dispatch_quote(&conversation, &quote)
            .map_err(ToolFailure::plain)?;
        let raw_scope = write_scope
            .as_deref()
            .map(str::trim)
            .filter(|scope| !scope.is_empty())
            .map(str::to_owned);
        let writing = raw_scope.is_some();
        let write_path = raw_scope
            .as_deref()
            .map(|raw| self.prepare_write_scope(&conversation, raw, confirmed_scope))
            .transpose()?;
        let write_start = raw_scope
            .as_deref()
            .zip(write_path.as_deref())
            .map(|(raw, path)| crate::write_scope::start_dir(raw, path));
        let write_scope = write_path.map(|path| path.to_string_lossy().into_owned());
        let placement_key = format!("{conversation}:{call_id}");
        let (cwd, project, cwd_source) =
            self.resolve_placement(context, &placement_key, cwd, project, !writing, write_start)?;
        let selection = self
            .selection
            .lock()
            .expect("selection 锁被毒化")
            .clone()
            .ok_or_else(|| ToolFailure::plain("还没有可用的模型选择，不能派出任务"))?;
        // 派活那一刻把角色和版本冻结在任务行上；停用的角色不接新活。
        let frozen_role = role
            .as_deref()
            .map(|role_id| crate::role_assembly::freeze(&self.data_dir, role_id, role_version))
            .transpose()
            .map_err(ToolFailure::plain)?;
        // 顺序：写了的 → 角色 → 派的那一刻 Kind 的选择；写了才核对，不对当场拒、不建任务。
        let resolved = crate::model_choice::resolve(
            &selection,
            frozen_role.as_ref().and_then(|role| role.model.as_ref()),
            &model_spec,
        );
        crate::model_choice::validate_if_specified(
            &self.data_dir,
            self.options.identity.as_deref(),
            &self.model_settings,
            &model_spec,
            &resolved.choice,
        )
        .map_err(ToolFailure::plain)?;
        let role = frozen_role.map(|role| role.task_role);
        // 只读任务不给写的手段，也不给 bash：开关只对写任务生效。
        let bash = writing && self.exec_bash.load(Ordering::SeqCst);
        let tools = match (writing, bash) {
            (true, true) => THIN_WRITE_BASH_TOOLS
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            (true, false) => THIN_WRITE_TOOLS
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            (false, _) => THIN_TOOLS.iter().map(|name| (*name).to_owned()).collect(),
        };
        let draft = NewTask {
            title,
            requirement,
            dod,
            cwd,
            conversation: ConversationId::new(conversation.as_str()),
            model: resolved.choice.clone(),
            tools,
            quote: Some(quote),
            quote_source: Some(quote_source),
            kind_note,
            authorized: Some(capabilities),
            project_id: project.clone(),
            cwd_source: cwd_source.clone(),
            flow: None,
        };
        let policy = TaskPolicy {
            write_scope,
            worktree,
            bash,
        };
        let key = format!("{conversation}:{call_id}");
        let (task, created) = self
            .store
            .create_task_once_with_role(draft, policy, constraints, role, &key, Self::now())
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        if let Err(error) = self
            .store
            .set_model_sources_if_absent(&task.id, &resolved.sources)
        {
            eprintln!("任务 {} 的模型来源没写进库：{error}", task.id);
        }
        if created
            && let Some(project_id) = task.project_id.as_deref()
            && let Some(projects) = &self.projects
        {
            if let Err(error) = projects.touch(project_id, Self::now()) {
                eprintln!("项目 {project_id} 的最近动过没记进库：{error}");
            }
            self.notify_projects_changed();
        }
        self.mark_dispatched(&conversation, &task);
        if created {
            // 任务 trace：任务记下发起 trace 和派工 callId；派工那条 execute_tool 在 ledger 里
            // 带 gen_ai.transfer.mode=pass_control（monitor 按工具名补）。
            let trace_id = monitor::trace_id_for_turn(&conversation, context.turn());
            let link = tasks::TraceLink {
                trace_id: trace_id.clone(),
                origin_trace_id: None,
                dispatch_call_id: Some(call_id.to_owned()),
            };
            if let Err(error) = self.store.set_task_trace(&task.id, &link) {
                eprintln!("任务 {} 的派工 trace 没写进库：{error}", task.id);
            }
            monitor::emit_ops(
                "aios.schedule",
                monitor::Severity::Info,
                vec![
                    (
                        "aios.schedule.action".to_owned(),
                        serde_json::json!("dispatch"),
                    ),
                    (
                        "aios.task.id".to_owned(),
                        serde_json::json!(task.id.as_str()),
                    ),
                    ("trace_id".to_owned(), serde_json::json!(trace_id)),
                    (
                        "span_id".to_owned(),
                        serde_json::json!(monitor::span_id_for_call(call_id)),
                    ),
                    (
                        "parent_span_id".to_owned(),
                        serde_json::json!(monitor::span_id_for_turn(&conversation, context.turn())),
                    ),
                ],
                serde_json::json!({"cause": "Kind 的 task_accept", "result": "dispatch"}),
            );
            // 判断事件：Kind 派工时冻结的模型和档，来源记 kind。
            monitor::emit_ops(
                "aios.model.select",
                monitor::Severity::Info,
                vec![
                    (
                        "aios.model.source".to_owned(),
                        serde_json::json!(model_source_word(&resolved.sources)),
                    ),
                    (
                        "aios.model.connection.source".to_owned(),
                        serde_json::json!(resolved.sources.connection.as_str()),
                    ),
                    (
                        "aios.model.name.source".to_owned(),
                        serde_json::json!(resolved.sources.model.as_str()),
                    ),
                    (
                        "aios.model.effort.source".to_owned(),
                        serde_json::json!(resolved.sources.effort.as_str()),
                    ),
                    (
                        "aios.model.connection".to_owned(),
                        serde_json::json!(task.model.connection),
                    ),
                    (
                        "aios.model.name".to_owned(),
                        serde_json::json!(task.model.model),
                    ),
                    (
                        "aios.model.effort".to_owned(),
                        serde_json::json!(task.model.effort_wanted),
                    ),
                    (
                        "aios.task.id".to_owned(),
                        serde_json::json!(task.id.as_str()),
                    ),
                    ("trace_id".to_owned(), serde_json::json!(trace_id)),
                    (
                        "span_id".to_owned(),
                        serde_json::json!(monitor::span_id_for_call(call_id)),
                    ),
                    (
                        "parent_span_id".to_owned(),
                        serde_json::json!(monitor::span_id_for_turn(&conversation, context.turn())),
                    ),
                ],
                serde_json::json!({"cause": "Kind 派工时冻结选择", "result": "任务用这个模型跑"}),
            );
        }
        self.fill_red_line(
            &task,
            estimate_cost_usd,
            estimate_minutes,
            cost_limit_cents,
            deadline_at,
        );
        self.wake();
        Ok((task, created))
    }

    /// Kind 估的正常花费/时长 → 两条线（线 = 估计 × 1.5，D160 第一条）。
    ///
    /// 只在建任务时填一次；之后改线走确认卡（D118），程序不重算。硬期限只到程序，不进任务包。
    fn fill_red_line(
        &self,
        task: &Task,
        estimate_cost_usd: Option<f64>,
        estimate_minutes: Option<f64>,
        direct_cost_cents: Option<i64>,
        direct_deadline: Option<i64>,
    ) {
        if estimate_cost_usd.is_none()
            && estimate_minutes.is_none()
            && direct_cost_cents.is_none()
            && direct_deadline.is_none()
        {
            return;
        }
        let applied = std::cell::Cell::new(false);
        if let Err(error) = self.store.update_red_line(&task.id, |line| {
            if let Some(cents) = direct_cost_cents {
                line.cost_limit_cents = Some(cents);
                applied.set(true);
            }
            if let Some(at) = direct_deadline {
                line.deadline_at = Some(at);
                applied.set(true);
            }
            if let Some(usd) = estimate_cost_usd {
                let cents = (usd * 1.5 * 100.0).round() as i64;
                if cents > 0 {
                    line.cost_limit_cents = Some(cents);
                    applied.set(true);
                }
            }
            if let Some(minutes) = estimate_minutes {
                let ms = (minutes * 1.5 * 60_000.0).round() as i64;
                if ms > 0 {
                    line.deadline_at = Some(task.created_at.saturating_add(ms));
                    applied.set(true);
                }
            }
        }) {
            eprintln!("两条红线没写进任务库：{error}");
        }
        if applied.get() {
            self.notify_changed(&task.id);
        }
    }

    /// 确认卡确认「扩大/改写到哪」后改已有任务的写入范围。
    pub(crate) async fn update_scope_from_card(
        self: &Arc<Self>,
        task_id: &str,
        write_scope: &str,
    ) -> Result<String, ToolFailure> {
        self.update_scope(task_id, write_scope.to_owned()).await
    }

    /// 确认卡确认「写到哪」后走与 task_accept 同一条建任务路径。
    pub(crate) fn accept_from_card(
        &self,
        context: &ToolContext,
        call_id: &str,
        raw: &Value,
    ) -> Result<(Task, bool), ToolFailure> {
        let args = self::task_tools::accept::parse_accept_args(raw)?;
        self.accept(context, call_id, args, true)
    }

    /// T052：Kind 的 task_graph_propose：冻结每个子任务的策略、校验并建图；这一步不启动。
    fn propose_graph(
        &self,
        context: &ToolContext,
        call_id: &str,
        args: TaskGraphArgs,
    ) -> Result<(Task, usize), ToolFailure> {
        let TaskGraphArgs {
            title,
            quote,
            requirement,
            dod,
            kind_note,
            capabilities,
            cwd,
            project,
            flow_id,
            flow_version,
            subtasks,
            constraints,
            estimate_cost_usd,
            estimate_minutes,
            cost_limit_cents,
            deadline_at,
        } = args;
        let conversation = context
            .session_id()
            .ok_or_else(|| ToolFailure::plain("没有会话 id，不能建任务图"))?
            .to_owned();
        // 照流程建图先过服务端检查：流程在、不是草稿/归档、版本是当前版、
        // 检查全过、角色还在、每一步对得上。程序只记来源，不跑流程也不判分支。
        if let (Some(flow_id), Some(version)) = (flow_id.as_deref(), flow_version) {
            let mapped: Vec<(String, Option<String>)> = subtasks
                .iter()
                .map(|item| (item.step.clone().unwrap_or_default(), item.role.clone()))
                .collect();
            crate::flow_surface::validate_use(&self.data_dir, flow_id, version, &mapped)
                .map_err(ToolFailure::plain)?;
        }
        let flow_source = |step: Option<String>| {
            flow_id
                .as_deref()
                .zip(flow_version)
                .map(|(id, version)| tasks::FlowSource {
                    flow_id: id.to_owned(),
                    version,
                    step_id: step,
                })
        };
        crate::ledger::verify_user_words(&self.data_dir, &conversation, &constraints)
            .map_err(ToolFailure::plain)?;
        let quote_source = self
            .verify_dispatch_quote(&conversation, &quote)
            .map_err(ToolFailure::plain)?;
        let read_only = subtasks.iter().all(|item| {
            item.write_scope
                .as_deref()
                .is_none_or(|scope| scope.trim().is_empty())
        });
        // 图里的写范围也必须是原话里的绝对/~ 路径；不在原话就不建图。
        let mut expanded_scopes: Vec<Option<String>> = Vec::with_capacity(subtasks.len());
        for (index, item) in subtasks.iter().enumerate() {
            let Some(raw) = item
                .write_scope
                .as_deref()
                .map(str::trim)
                .filter(|scope| !scope.is_empty())
            else {
                expanded_scopes.push(None);
                continue;
            };
            let path = if crate::e2e_legacy_write_scope()
                && !raw.starts_with('/')
                && !raw.starts_with("~/")
            {
                self.options.cwd.join(raw)
            } else {
                crate::write_scope::validate(raw).map_err(ToolFailure::plain)?;
                if crate::ledger::find_user_words(&self.data_dir, &conversation, raw)
                    .map_err(ToolFailure::plain)?
                    .is_none()
                {
                    return Err(ToolFailure::plain(format!(
                        "第 {} 步的 write_scope 不在用户原话里：{raw}。不要建图；先加载 aios-tasks skill，让用户说完整路径，或逐项用 confirm_write_scope 确认写范围。",
                        index + 1
                    )));
                }
                crate::write_scope::expand(raw).map_err(ToolFailure::plain)?
            };
            expanded_scopes.push(Some(path.to_string_lossy().into_owned()));
        }
        let graph_write_start = if read_only {
            None
        } else {
            subtasks
                .iter()
                .zip(expanded_scopes.iter())
                .find_map(|(item, scope)| {
                    let raw = item
                        .write_scope
                        .as_deref()
                        .map(str::trim)
                        .filter(|raw| !raw.is_empty())?;
                    let scope = scope.as_deref().map(std::path::Path::new)?;
                    Some(crate::write_scope::start_dir(raw, scope))
                })
        };
        let placement_key = format!("{conversation}:{call_id}");
        let (cwd, project, cwd_source) = self.resolve_placement(
            context,
            &placement_key,
            cwd,
            project,
            read_only,
            graph_write_start,
        )?;
        let selection = self
            .selection
            .lock()
            .expect("selection 锁被毒化")
            .clone()
            .ok_or_else(|| ToolFailure::plain("还没有可用的模型选择，不能建任务图"))?;
        // 总任务不跑，只记这一份 Kind 派工时的选择；子任务各自解析 。
        let root_model = crate::model_choice::resolve(
            &selection,
            None,
            &crate::model_choice::ModelSpec::default(),
        );
        let count = subtasks.len();
        let mut frozen_subtasks = Vec::with_capacity(count);
        let mut frozen_roles: Vec<Option<tasks::TaskRole>> = Vec::with_capacity(count);
        let mut frozen_sources: Vec<tasks::ModelSources> = Vec::with_capacity(count);
        for (item, expanded_scope) in subtasks.into_iter().zip(expanded_scopes) {
            let flow_step = item.step.clone();
            let frozen_role = item
                .role
                .as_deref()
                .map(|role_id| {
                    crate::role_assembly::freeze(&self.data_dir, role_id, item.role_version)
                })
                .transpose()
                .map_err(ToolFailure::plain)?;
            let resolved = crate::model_choice::resolve(
                &selection,
                frozen_role.as_ref().and_then(|role| role.model.as_ref()),
                &item.model_spec,
            );
            crate::model_choice::validate_if_specified(
                &self.data_dir,
                self.options.identity.as_deref(),
                &self.model_settings,
                &item.model_spec,
                &resolved.choice,
            )
            .map_err(ToolFailure::plain)?;
            frozen_sources.push(resolved.sources.clone());
            frozen_roles.push(frozen_role.map(|role| role.task_role));
            let writing = expanded_scope.is_some();
            let bash = writing && self.exec_bash.load(Ordering::SeqCst);
            let tools = match (writing, bash) {
                (true, true) => THIN_WRITE_BASH_TOOLS
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
                (true, false) => THIN_WRITE_TOOLS
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
                (false, _) => THIN_TOOLS.iter().map(|name| (*name).to_owned()).collect(),
            };
            frozen_subtasks.push(NewSubtask {
                task: NewTask {
                    quote: Some(quote.clone()),
                    quote_source: Some(quote_source.clone()),
                    kind_note: kind_note.clone(),
                    authorized: Some(capabilities.clone()),
                    title: item.title,
                    requirement: item.requirement,
                    dod: item.dod,
                    cwd: cwd.clone(),
                    conversation: ConversationId::new(conversation.as_str()),
                    model: resolved.choice.clone(),
                    tools,
                    project_id: project.clone(),
                    cwd_source: cwd_source.clone(),
                    flow: flow_source(flow_step),
                },
                policy: TaskPolicy {
                    write_scope: expanded_scope,
                    worktree: item.worktree,
                    bash,
                },
                after: item.after,
                milestone: item.milestone,
                program_gate: item.program_gate,
            });
        }
        let graph = NewGraph {
            root: NewTask {
                title,
                requirement,
                dod,
                cwd,
                conversation: ConversationId::new(conversation.as_str()),
                model: root_model.choice.clone(),
                tools: Vec::new(),
                quote: Some(quote),
                quote_source: Some(quote_source),
                kind_note,
                authorized: Some(capabilities.clone()),
                project_id: project.clone(),
                cwd_source: cwd_source.clone(),
                flow: flow_source(None),
            },
            subtasks: frozen_subtasks,
        };
        // T053：同一个 call id 重试返回同一张图，不建第二张。
        let (root, created) = self
            .store
            .create_graph_once_with_roles(graph, constraints, &frozen_roles, call_id, Self::now())
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        if created
            && let Some(project_id) = root.project_id.as_deref()
            && let Some(projects) = &self.projects
        {
            if let Err(error) = projects.touch(project_id, Self::now()) {
                eprintln!("项目 {project_id} 的最近动过没记进库：{error}");
            }
            self.notify_projects_changed();
        }
        self.mark_dispatched(&conversation, &root);
        if created {
            if let Err(error) = self
                .store
                .set_model_sources_if_absent(&root.id, &root_model.sources)
            {
                eprintln!("任务图 {} 的模型来源没写进库：{error}", root.id);
            }
            if let Ok(children) = self.store.children(&root.id) {
                for (child, sources) in children.iter().zip(frozen_sources.iter()) {
                    if let Err(error) = self.store.set_model_sources_if_absent(&child.id, sources) {
                        eprintln!("子任务 {} 的模型来源没写进库：{error}", child.id);
                    }
                }
            }
            // 任务 trace：图根和每个子任务都记下同一个派工 trace/callId（同一次 execute_tool）。
            let trace_id = monitor::trace_id_for_turn(&conversation, context.turn());
            let link = tasks::TraceLink {
                trace_id: trace_id.clone(),
                origin_trace_id: None,
                dispatch_call_id: Some(call_id.to_owned()),
            };
            let mut ids = vec![root.id.clone()];
            if let Ok(children) = self.store.children(&root.id) {
                ids.extend(children.into_iter().map(|child| child.id));
            }
            for id in &ids {
                if let Err(error) = self.store.set_task_trace(id, &link) {
                    eprintln!("任务 {id} 的派工 trace 没写进库：{error}");
                }
            }
            monitor::emit_ops(
                "aios.schedule",
                monitor::Severity::Info,
                vec![
                    (
                        "aios.schedule.action".to_owned(),
                        serde_json::json!("dispatch"),
                    ),
                    (
                        "aios.task.id".to_owned(),
                        serde_json::json!(root.id.as_str()),
                    ),
                    (
                        "aios.schedule.tasks".to_owned(),
                        serde_json::json!(ids.len()),
                    ),
                    ("trace_id".to_owned(), serde_json::json!(trace_id)),
                    (
                        "span_id".to_owned(),
                        serde_json::json!(monitor::span_id_for_call(call_id)),
                    ),
                    (
                        "parent_span_id".to_owned(),
                        serde_json::json!(monitor::span_id_for_turn(&conversation, context.turn())),
                    ),
                ],
                serde_json::json!({"cause": "Kind 的 task_graph_propose", "result": "dispatch"}),
            );
        }
        self.fill_red_line(
            &root,
            estimate_cost_usd,
            estimate_minutes,
            cost_limit_cents,
            deadline_at,
        );
        self.wake();
        Ok((root, count))
    }

    /// T052：确认任务图：同一个事务里记确认并把没有 needs 的子任务放进 launch。
    pub(crate) fn confirm_graph(&self, root: &TaskId) -> Result<usize, String> {
        let launched = self
            .store
            .confirm_graph(root, Self::now())
            .map_err(|error| error.to_string())?;
        self.wake();
        Ok(launched)
    }

    /// D184：用户选「不要检查里程碑」——同一个事务里删掉建议门再确认图。
    pub(crate) fn confirm_graph_without_gates(
        &self,
        root: &TaskId,
    ) -> Result<(usize, usize), String> {
        let (dropped, launched) = self
            .store
            .confirm_graph_without_gates(root, Self::now())
            .map_err(|error| error.to_string())?;
        self.wake();
        Ok((dropped, launched))
    }

    /// T053：取消一张任务图（暂不 / 被新卡替换 / 本轮没上卡）。
    pub(crate) fn cancel_graph(
        &self,
        root: &TaskId,
        reason: CancellationReason,
    ) -> Result<Cancellation, String> {
        let cancellation = self
            .store
            .cancel_graph(root, reason, Self::now())
            .map_err(|error| error.to_string())?;
        self.wake();
        Ok(cancellation)
    }

    /// T053：还没确认也没取消的图（NoCard 收尾扫用）。
    pub(crate) fn unconfirmed_graph_roots(&self) -> Result<Vec<Task>, String> {
        let mut roots = Vec::new();
        for id in self.store.task_ids().map_err(|error| error.to_string())? {
            let Some(task) = self.store.task(&id).map_err(|error| error.to_string())? else {
                continue;
            };
            if task.arrangement.as_ref().is_some_and(|arrangement| {
                arrangement.confirmed.is_none() && arrangement.cancelled.is_none()
            }) {
                roots.push(task);
            }
        }
        Ok(roots)
    }

    /// Kind 的 task_update：换写入范围、追加要求版本，然后在原会话开新 Attempt。
    ///
    /// 只在用户于 Kind 对话里同意扩大范围后用；这里只改写入范围（D83）。
    async fn update_scope(
        self: &Arc<Self>,
        task_id: &str,
        write_scope: String,
    ) -> Result<String, ToolFailure> {
        let id = TaskId::from(task_id);
        let task = self
            .store
            .task(&id)
            .map_err(|error| ToolFailure::plain(error.to_string()))?
            .ok_or_else(|| ToolFailure::plain(format!("任务不存在：{task_id}")))?;
        if let Some(reason) = task.cancelled_message() {
            return Err(ToolFailure::plain(reason));
        }
        if let Some(reason) = Self::trigger_task_rejection(&task) {
            return Err(ToolFailure::plain(reason));
        }
        if task.write_scope.is_none() {
            return Err(ToolFailure::plain(
                "这个任务是只读调查，没有写入范围；要让它写文件，请重新派一个带写入范围的写任务",
            ));
        }
        let Some(attempt) = task.latest_attempt().cloned() else {
            return Err(ToolFailure::plain(
                "这个任务还没开跑，没有可接着做的会话；请重新派任务",
            ));
        };
        if attempt.ended_at.is_none() {
            return Err(ToolFailure::plain(
                "这个任务这一轮还在跑；等它结束（或先停下）再改写入范围",
            ));
        }
        let updated = self
            .store
            .update_write_scope(&id, &write_scope, Self::now())
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        let scope = updated
            .write_scope
            .clone()
            .expect("update_write_scope 不接受空范围");
        // 给 ThinAgent 的说明用换算进工作树的范围；给 Kind 的回执仍用用户同意的原路径。
        let note_scope = updated
            .effective_write_scope()
            .unwrap_or_else(|| scope.clone());
        let version = updated.requirement_version();
        let opened = match self
            .open_resume(
                &updated,
                &attempt,
                AttemptTrigger::RequirementChanged,
                SlotKind::Wake,
                Vec::new(),
            )
            .await
        {
            Ok(opened) => opened,
            Err(ResumeBlock::Later) => {
                return Err(ToolFailure::plain(format!(
                    "写入范围已改成 {}（要求第 {version} 版），但任务现在接不上（会话在收尾或没有空位）；稍后再在任务对话里说一句就能接着做",
                    scope.display()
                )));
            }
            Err(ResumeBlock::AlreadyStarted) => {
                return Err(ToolFailure::plain(format!(
                    "写入范围已改成 {}（要求第 {version} 版）；任务已经接着开了新的 Attempt",
                    scope.display()
                )));
            }
            Err(ResumeBlock::AdmissionClosed(reason)) => {
                return Err(ToolFailure::plain(format!(
                    "写入范围已改成 {}（要求第 {version} 版），但{reason}",
                    scope.display()
                )));
            }
            Err(ResumeBlock::PackageMissing) => {
                return Err(ToolFailure::plain(
                    "写入范围已更新，但任务包缺东西，接不上；看任务里的缺项",
                ));
            }
            Err(ResumeBlock::NoSession(reason)) => {
                return Err(ToolFailure::plain(format!(
                    "写入范围已改成 {}（要求第 {version} 版），但接不上原会话：{reason}",
                    scope.display()
                )));
            }
        };
        // 第一条输入写明新范围：新 Attempt 的模型从这条消息知道现在能写哪里。
        let mut note = format!(
            "AIOS：用户在 Kind 对话里同意把写入范围改成 {}（要求第 {version} 版）。先看当前的文件再继续；只在这个范围里写，范围外的写进 task_report 的 outside。",
            note_scope.display()
        );
        let ledger = self.ledger_section(&updated);
        if !ledger.is_empty() {
            note.push_str(
                "

",
            );
            note.push_str(&ledger);
        }
        let request_id = format!("task-update:{id}:{}", opened.attempt_id);
        let sent = opened
            .host
            .send_message_guarded(
                &request_id,
                UserMessage::text(note).as_program("steer"),
                DeliveryMode::Steer,
                || self.task_send_permit(&id, opened.attempt_id, &opened.host),
            )
            .await;
        if let Err(error) = &sent
            && matches!(
                error,
                ServiceError::Agent(agent::AgentError::SendAdmissionClosed { .. })
            )
        {
            // 真同步准入拒绝：新范围已经写下，说明没有提交；只收本次新 Attempt。
            self.discard_send_rejected_attempt(&id, &opened.host, opened.attempt_id)
                .await;
            return Err(ToolFailure::plain(format!(
                "写入范围已改成 {}（要求第 {version} 版），但新 Attempt 的说明没送进去：{}",
                scope.display(),
                self.send_admission_reason(&id, error)
            )));
        }
        if let Err(error) = sent {
            // 说明没送出去：别留一个没人做的空 Attempt。
            opened.host.shutdown().await;
            self.forget_running(opened.host.agent().id().as_str());
            best_effort(
                "改范围后的说明没送出去的 Attempt 没收尾",
                self.store
                    .end_attempt(&id, opened.attempt_id, Self::now(), AttemptEnd::NotOpened),
            );
            self.release_seat(id.as_str());
            return Err(ToolFailure::plain(format!(
                "写入范围已改成 {}（要求第 {version} 版），但新 Attempt 的说明没送进去：{error}",
                scope.display()
            )));
        }
        self.wake();
        Ok(format!(
            "写入范围已改成 {}（要求第 {version} 版）；已在原会话开新的 Attempt，第一条输入写明新范围。",
            scope.display()
        ))
    }

    /// 改要求后送进新 Attempt 的说明：原话按版本全列在最前，再接 Kind 的理解。
    pub(crate) fn requirement_change_note(
        &self,
        task: &Task,
        requirement: &str,
        version: u32,
    ) -> String {
        let mut note = self.version_quote_lines(task).join("\n");
        if !note.is_empty() {
            note.push_str("\n\n");
        }
        note.push_str(&format!(
            "AIOS：用户在 Kind 对话里把任务要求改成第 {version} 版：\nKind 的理解（不是用户原话）：{requirement}\nDoD：{}",
            task.dod
        ));
        if let Some(note_text) = self.latest_kind_note(task) {
            note.push_str(&format!(
                "
Kind 的补充（不算用户要求）：{note_text}"
            ));
        }
        note.push_str(
            "
写集不变；先按新要求在原来的范围里继续；要改写入范围仍走 task_update。",
        );
        note
    }

    /// 运行中改要求：改任务记录、把新要求 Steer 进当前这一轮，不开新 Attempt（D191）。
    ///
    /// 任务刚好收尾了就只改记录，下一轮自然接上；不为了「送进这一轮」硬开一次 Attempt。
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn update_requirement_in_place(
        self: &Arc<Self>,
        task_id: &str,
        requirement: String,
        dod: Option<String>,
        constraints: Option<Vec<String>>,
        quote: Option<String>,
        quote_source: Option<tasks::QuoteSource>,
        kind_note: Option<String>,
    ) -> Result<String, String> {
        let id = TaskId::from(task_id);
        let updated = self
            .store
            .update_requirement_while_running_with_quote(
                &id,
                &requirement,
                dod.as_deref(),
                constraints,
                quote.as_deref(),
                quote_source,
                kind_note.as_deref(),
                Self::now(),
            )
            .map_err(|error| error.to_string())?;
        let version = updated.requirement_version();
        let Some(attempt) = updated.latest_attempt().cloned() else {
            return Err("要求已经改了，但这个任务还没有可接着做的会话".to_owned());
        };
        if attempt.ended_at.is_some() {
            self.notify_changed(&id);
            return Ok(format!(
                "要求已改成第 {version} 版；这一轮已经结束，下一轮接上。"
            ));
        }
        let Some(running) = self.running_for(&id, attempt.id) else {
            self.notify_changed(&id);
            return Ok(format!(
                "要求已改成第 {version} 版；这一轮没接上宿主，下一轮接上。"
            ));
        };
        let mut note = self.requirement_change_note(&updated, &requirement, version);
        note.push_str("\n\n这一轮就按新要求做，不另开 Attempt。");
        let request_id = format!("task-requirement:{id}:{}:{version}", attempt.id.0);
        if let Err(error) = running
            .host
            .send_message_guarded(
                &request_id,
                UserMessage::text(note).as_program("steer"),
                DeliveryMode::Steer,
                || self.task_send_permit(&id, attempt.id, &running.host),
            )
            .await
        {
            return Err(format!(
                "要求已改成第 {version} 版，但没送进这一轮：{}",
                self.send_admission_reason(&id, &error)
            ));
        }
        self.notify_changed(&id);
        Ok(format!(
            "要求已改成第 {version} 版；已送进这一轮，不另开 Attempt。"
        ))
    }

    /// T054.2：Kind 确认改要求后：同一事务改要求并追加版本，然后在原会话开新 Attempt。
    pub(crate) async fn update_requirement(
        self: &Arc<Self>,
        task_id: &str,
        requirement: String,
        dod: Option<String>,
        constraints: Option<Vec<String>>,
        quote: Option<String>,
        quote_source: Option<tasks::QuoteSource>,
        kind_note: Option<String>,
    ) -> Result<String, String> {
        let id = TaskId::from(task_id);
        let updated = self
            .store
            .update_requirement_with_quote(
                &id,
                &requirement,
                dod.as_deref(),
                constraints,
                quote.as_deref(),
                quote_source,
                kind_note.as_deref(),
                Self::now(),
            )
            .map_err(|error| error.to_string())?;
        let Some(attempt) = updated.latest_attempt().cloned() else {
            return Err(
                "要求已经改了，但这个任务还没开跑过，没有可接着做的会话；请重新派任务".to_owned(),
            );
        };
        let version = updated.requirement_version();
        let handoffs = self
            .store
            .current_handoffs(&updated)
            .map_err(|error| error.to_string())?;
        let opened = match self
            .open_resume(
                &updated,
                &attempt,
                AttemptTrigger::RequirementChanged,
                SlotKind::Wake,
                handoffs,
            )
            .await
        {
            Ok(opened) => opened,
            Err(ResumeBlock::Later) => {
                return Err(format!(
                    "要求已改成第 {version} 版，但任务现在接不上（会话在收尾或没有空位）；稍后再在任务对话里说一句就能接着做"
                ));
            }
            Err(ResumeBlock::AlreadyStarted) => {
                return Err(format!(
                    "要求已改成第 {version} 版；任务已经接着开了新的 Attempt"
                ));
            }
            Err(ResumeBlock::AdmissionClosed(reason)) => {
                return Err(format!("要求已改成第 {version} 版，但{reason}"));
            }
            Err(ResumeBlock::PackageMissing) => {
                return Err("要求已改，但任务包缺东西，接不上；看任务里的缺项".to_owned());
            }
            Err(ResumeBlock::NoSession(reason)) => {
                return Err(format!(
                    "要求已改成第 {version} 版，但接不上原会话：{reason}"
                ));
            }
        };
        let note = self.requirement_change_note(&updated, &requirement, version);
        let request_id = format!("task-requirement:{id}:{}", opened.attempt_id);
        let sent = opened
            .host
            .send_message_guarded(
                &request_id,
                UserMessage::text(note).as_program("steer"),
                DeliveryMode::Steer,
                || self.task_send_permit(&id, opened.attempt_id, &opened.host),
            )
            .await;
        if let Err(error) = &sent
            && matches!(
                error,
                ServiceError::Agent(agent::AgentError::SendAdmissionClosed { .. })
            )
        {
            // 真同步准入拒绝：新要求版本已经写下，说明没有提交；只收本次新 Attempt。
            self.discard_send_rejected_attempt(&id, &opened.host, opened.attempt_id)
                .await;
            return Err(format!(
                "要求已改成第 {version} 版，但新 Attempt 的说明没送进去：{}",
                self.send_admission_reason(&id, error)
            ));
        }
        if let Err(error) = sent {
            opened.host.shutdown().await;
            self.forget_running(opened.host.agent().id().as_str());
            best_effort(
                "改要求后的说明没送出去的 Attempt 没收尾",
                self.store
                    .end_attempt(&id, opened.attempt_id, Self::now(), AttemptEnd::NotOpened),
            );
            self.release_seat(id.as_str());
            return Err(format!(
                "要求已改成第 {version} 版，但新 Attempt 的说明没送进去：{error}"
            ));
        }
        self.wake();
        Ok(format!(
            "要求已改成第 {version} 版；已在原会话开新的 Attempt，第一条输入写明新要求和 DoD。"
        ))
    }

    /// 一次工具调用里给 Kind 看的对象：路径、模式、命令、名字等第一个字符串。
    fn tool_target(arguments: &str) -> Option<String> {
        let value: Value = serde_json::from_str(arguments).ok()?;
        let object = value.as_object()?;
        for key in [
            "path", "pattern", "command", "name", "url", "task_id", "query", "title", "workdir",
        ] {
            if let Some(text) = object.get(key).and_then(Value::as_str) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.chars().take(120).collect());
                }
            }
        }
        object.values().find_map(|value| {
            let text = value.as_str()?.trim();
            (!text.is_empty()).then(|| text.chars().take(120).collect())
        })
    }

    /// 一项能力现在是否就绪；不认识的按没就绪。
    fn capability_ready(&self, capability: &str) -> bool {
        if capability == tools::capabilities::WEB {
            return crate::web_search::ready_for(&self.data_dir, self.options.identity.as_deref());
        }
        false
    }

    /// 这件任务授权了、但还没就绪的能力；回执里提醒 Kind 去设置页说清楚。
    pub(crate) fn unready_capabilities(&self, task: &tasks::Task) -> Vec<String> {
        let Some(capabilities) = task.authorized.as_deref() else {
            return Vec::new();
        };
        capabilities
            .iter()
            .filter(|capability| {
                if capability.as_str() == tools::capabilities::WEB {
                    return !crate::web_search::ready_for(
                        &self.data_dir,
                        self.options.identity.as_deref(),
                    );
                }
                true
            })
            .cloned()
            .collect()
    }

    /// 这件任务当前能用的工具（授权 ∩ 就绪）：授权看任务记录，就绪看 key/插件。
    /// 任务卡和 task_status 读同一份，不另开读口（D181）。
    pub(crate) fn effective_tool_names(&self, task: &tasks::Task) -> Vec<String> {
        let web_ready =
            crate::web_search::ready_for(&self.data_dir, self.options.identity.as_deref());
        let office_on = tools::plugins::switches_for(&self.data_dir).is_on(tools::PluginId::Office);
        let mut names: Vec<String> =
            tools::capabilities::authorized_tool_names(&task.tools, task.authorized.as_deref())
                .into_iter()
                .filter(|name| {
                    if tools::capabilities::tools_for(tools::capabilities::WEB)
                        .contains(&name.as_str())
                    {
                        return web_ready;
                    }
                    if name.starts_with("office_") {
                        return office_on;
                    }
                    true
                })
                .collect();
        names.sort();
        names
    }

    /// 最近几步 ThinAgent 实际调了什么：工具名 + 对象，从任务会话日志读（D181）。
    fn recent_action_lines(&self, task: &tasks::Task) -> Vec<String> {
        let Some(attempt) = task.latest_attempt() else {
            return vec!["最近动作：还没开跑".to_owned()];
        };
        let Some(conversation) = attempt.conversation.as_ref() else {
            return vec!["最近动作：会话还没接上".to_owned()];
        };
        let Ok(session_id) = session::SessionId::parse(conversation.as_str()) else {
            return vec!["最近动作：会话 id 读不出来".to_owned()];
        };
        let Ok(store) = session::SessionStore::open_read_only(&self.data_dir, &session_id) else {
            return vec!["最近动作：会话日志打不开".to_owned()];
        };
        let mut actions: Vec<String> = Vec::new();
        for event in store.events().iter().rev() {
            let session::EventKind::ToolCall {
                name, arguments, ..
            } = &event.kind
            else {
                continue;
            };
            let target = Self::tool_target(arguments);
            actions.push(match target {
                Some(target) => format!("{name}：{target}"),
                None => name.clone(),
            });
            if actions.len() == 5 {
                break;
            }
        }
        if actions.is_empty() {
            return vec!["最近动作：还没有工具调用".to_owned()];
        }
        vec![format!("最近动作（最新在前）：{}", actions.join("；"))]
    }

    async fn status_text(&self, task_id: &str) -> Result<String, ToolFailure> {
        let id = TaskId::from(task_id);
        let task = self
            .store
            .task(&id)
            .map_err(|error| ToolFailure::plain(error.to_string()))?
            .ok_or_else(|| ToolFailure::plain(format!("任务不存在：{task_id}")))?;
        // T052：总任务没有执行承载，只报汇总阶段和每个子任务的事实。
        if task.is_graph_root() {
            let stage = self
                .store
                .stage(&id)
                .map_err(|error| ToolFailure::plain(error.to_string()))?;
            let children = self
                .store
                .children(&id)
                .map_err(|error| ToolFailure::plain(error.to_string()))?;
            let mut lines = vec![
                format!("任务 {}（任务图）：{}", task.id, task.title),
                format!("阶段：{}", stage_label(stage)),
                format!("子任务数：{}", children.len()),
            ];
            for (index, version) in task.versions.iter().enumerate() {
                if let Some(quote) = version.quote.as_deref() {
                    lines.push(format!("用户原话（第 {} 版）：{quote}", index + 1));
                }
            }
            for (index, child) in children.iter().enumerate() {
                let child_stage = self
                    .store
                    .stage(&child.id)
                    .map_err(|error| ToolFailure::plain(error.to_string()))?;
                let report = child
                    .latest_report()
                    .map(|report| report_state_key(report.state))
                    .unwrap_or("无");
                lines.push(format!(
                    "{}. {}：{}；最近报告：{}",
                    index + 1,
                    child.title,
                    stage_label(child_stage),
                    report
                ));
            }
            return Ok(lines.join("\n"));
        }
        let stage = self
            .store
            .stage(&id)
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        let attempts = task
            .runs
            .iter()
            .map(|run| run.attempts.len())
            .sum::<usize>();
        let latest = task.latest_report().cloned();
        let mut lines = vec![
            format!("任务 {}：{}", task.id, task.title),
            format!("阶段：{}", stage_label(stage)),
            format!("Attempt 数：{attempts}"),
            format!(
                "可用工具（{} 件）：{}",
                self.effective_tool_names(&task).len(),
                self.effective_tool_names(&task).join(", ")
            ),
        ];
        if let Some(sources) = task.model_sources.as_ref() {
            lines.push(format!(
                "模型：{}/{} · 档 {}（连接 {}，模型 {}，档 {}）",
                task.model.connection,
                task.model.model,
                task.model.effort_wanted,
                model_source_label(sources.connection),
                model_source_label(sources.model),
                model_source_label(sources.effort),
            ));
        }
        lines.extend(self.recent_action_lines(&task));
        for (index, version) in task.versions.iter().enumerate() {
            if let Some(quote) = version.quote.as_deref() {
                lines.push(format!("用户原话（第 {} 版）：{quote}", index + 1));
            }
        }
        if let Some(report) = &latest {
            lines.push(format!("最近报告（{}）：", report_state_key(report.state)));
            lines.push(report.summary.clone());
            if let Some(question) = &report.question {
                lines.push(format!("问题：{question}"));
            }
        } else {
            lines.push("最近报告：无".to_owned());
        }
        if latest
            .as_ref()
            .is_some_and(|report| report.state == ReportState::Waiting)
            && let Some(attempt) = task.latest_attempt()
        {
            let request_id = format!("status:{}:{}", task.id, attempt.id);
            if let Some(running) = self.running_for(&task.id, attempt.id) {
                match running
                    .host
                    .send_message_guarded(
                        &request_id,
                        UserMessage::text(STATUS_REQUEST).as_program("steer"),
                        DeliveryMode::Steer,
                        || self.task_send_permit(&task.id, attempt.id, &running.host),
                    )
                    .await
                {
                    Ok(response) if response.duplicate => {
                        lines.push("已经向这个 Attempt 要过一次报告".to_owned());
                    }
                    Ok(_) => lines.push("已向 ThinAgent 要了一次报告".to_owned()),
                    Err(error) => lines.push(format!(
                        "要状态没送进去：{}",
                        self.send_admission_reason(&task.id, &error)
                    )),
                }
            } else {
                lines.push("任务会话没在跑，没要到报告".to_owned());
            }
        }
        Ok(lines.join("\n"))
    }

    /// 按 agent 状态决定怎么停；空闲但后台命令还在跑时杀最后一轮。
    fn interrupt_action(is_running: bool, background_turn: Option<u64>) -> Option<AgentInterrupt> {
        if is_running {
            Some(AgentInterrupt::Cancel)
        } else {
            background_turn.map(AgentInterrupt::KillTurn)
        }
    }

    /// 停下任务当前这一轮：只取消会话这一轮，不写 Attempt 结束、不排 relay。
    ///
    /// 下一句话进来时任务库还看到同一个未结束的 Attempt，投递会 Steer 进原会话接着做。
    /// 页面带来的 Attempt/轮次在接纳点绑定；原 Attempt 已经变了就不碰后来的轮。
    pub(crate) async fn interrupt_task(
        &self,
        request: TaskInterruptRequest,
    ) -> Result<TaskInterruptResponse, ServiceError> {
        let task_id = request.task_id.as_str();
        let id = TaskId::from(task_id);
        let task = self
            .store
            .task(&id)
            .map_err(|error| ServiceError::TaskUnavailable(format!("任务读不出来：{error}")))?
            .ok_or_else(|| ServiceError::TaskUnavailable(format!("找不到这个任务：{task_id}")))?;
        let Some(attempt) = task.latest_attempt().cloned() else {
            return Ok(no_target_task_stop());
        };
        if let Some(seen_attempt) = request.attempt
            && seen_attempt != attempt_count(&task)
        {
            return self
                .settle_stale_task_stop(&id, &task, seen_attempt, request.turn)
                .await;
        }
        if attempt.ended_at.is_some() {
            return self
                .settle_ended_task_stop(&id, &attempt, request.turn)
                .await;
        }
        let Some(running) = self.running_for(&id, attempt.id) else {
            // 页面带了看到的目标、但原会话宿主不在了：不能判无目标，回未确认。
            return Ok(match (request.turn, request.attempt) {
                (None, None) => no_target_task_stop(),
                _ => unconfirmed_task_stop(request.turn, "原会话宿主不在了，命令结果无法确认"),
            });
        };
        let agent = running.host.agent();
        // 停之前先记下「空闲且同一轮的受管命令还在」：结算后 background_turn 已经清掉，
        // 不能再拿它判断席位/到点是否归这次停止。
        let idle_background = if agent.is_running() {
            None
        } else {
            agent.background_turn()
        };
        let target = match request.turn {
            Some(turn) => TurnStopTarget::Turn(turn),
            None => match Self::interrupt_action(agent.is_running(), agent.background_turn()) {
                // 旧调用按接纳点选目标：在跑的一轮，或空闲时还在跑的那一轮命令。
                Some(AgentInterrupt::Cancel) | None => TurnStopTarget::AdmissionPoint,
                Some(AgentInterrupt::KillTurn(turn)) => TurnStopTarget::Turn(turn),
            },
        };
        let admission = agent
            .request_turn_stop(target, TurnStopQueue::Keep, TurnStopMode::CancelTurn)
            .await
            .map_err(|error| {
                ServiceError::TaskUnavailable(format!("停下这一轮没写进会话：{error}"))
            })?;
        let result = agent.settle_turn_stop(admission, "用户停下这一轮").await;
        let interrupted = admission.accepted() || result.accepted;
        // 旧调用送达时宿主 phase 可能还停在 Running、原轮却已经结束：接纳点不请求
        // 取消，idle_background 也因 is_running 取 None，两个旧前提都不给清理凭据。
        // 若这次结算正面确认的正是原已结束轮（TurnEnded），且原 job owner 对非空
        // 受管命令都给出 Terminated，才把这份实际收束结果作为额外依据；空 jobs、
        // Unconfirmed、NoTarget 仍不清理，后继轮/宿主/Attempt 变化继续由下面的
        // occupancy 检查挡住。
        let settled_ended_turn_cleanup = result.conclusion == TurnStopConclusion::TurnEnded
            && !result.jobs.is_empty()
            && result
                .jobs
                .iter()
                .all(|job| job.outcome == TurnStopJobOutcome::Terminated);
        // 只有这次停止真正请求了动作、且席位/到点仍归原 Attempt/原轮时才清：
        // 结算期间同 Attempt 可能已开了后继轮并换了占用。
        if (admission.accepted() || idle_background.is_some() || settled_ended_turn_cleanup)
            && self.stop_still_owns_occupancy(&id, &attempt, &running, result.turn, request.turn)
        {
            self.cancel_background_limit(attempt.id);
            self.release_seat(task_id);
        }
        Ok(task_interrupt_response(interrupted, "已停下这一轮", result))
    }

    /// 本次停止清掉的席位/到点是否仍归原 Attempt、原轮：同 Attempt 的后继轮、
    /// 后继宿主或新 Attempt 的占用一律不动。
    fn stop_still_owns_occupancy(
        &self,
        id: &TaskId,
        attempt: &Attempt,
        running: &RunningThin,
        turn: Option<u64>,
        seen_turn: Option<u64>,
    ) -> bool {
        let Some(turn) = turn else {
            return false;
        };
        if seen_turn.is_some_and(|seen| seen != turn) {
            return false;
        }
        let still_latest = self.store.task(id).ok().flatten().is_some_and(|task| {
            task.latest_attempt()
                .is_some_and(|latest| latest.id == attempt.id && latest.ended_at.is_none())
        });
        if !still_latest {
            return false;
        }
        let same_host = self
            .running_for(id, attempt.id)
            .is_some_and(|now| Arc::ptr_eq(&now.host, &running.host));
        if !same_host {
            return false;
        }
        let agent = running.host.agent();
        if agent.is_running() {
            return false;
        }
        let Some(conversation) = attempt.conversation.as_ref() else {
            return false;
        };
        let Ok(conversation) = session::SessionId::parse(conversation.as_str()) else {
            return false;
        };
        // 同 report.rs 的到点判断：原轮之后已经开过新轮，旧到点/席位不属于这次停止。
        self.session_last_turn(&conversation) <= Some(turn)
    }

    /// 报告后保留的宿主还在：按原宿主、原轮结算，只停那一轮名下的命令。
    async fn settle_ended_task_stop(
        &self,
        id: &TaskId,
        attempt: &Attempt,
        seen_turn: Option<u64>,
    ) -> Result<TaskInterruptResponse, ServiceError> {
        let Some(running) = self
            .running_for(id, attempt.id)
            .filter(|running| running.retained)
        else {
            return Ok(ended_task_stop_without_owner(seen_turn));
        };
        self.settle_retained_task_stop(id, seen_turn, &running)
            .await
    }

    /// 页面看到的 Attempt 已经不是任务库当前 Attempt：只按原 Attempt 的可证事实读回。
    async fn settle_stale_task_stop(
        &self,
        id: &TaskId,
        task: &Task,
        seen_attempt: u64,
        seen_turn: Option<u64>,
    ) -> Result<TaskInterruptResponse, ServiceError> {
        let Some(original) = attempt_at(task, seen_attempt) else {
            return Ok(no_target_task_stop());
        };
        if original.ended_at.is_none() {
            return Ok(unconfirmed_task_stop(
                seen_turn,
                "原 Attempt 和任务库对不上",
            ));
        }
        let Some(running) = self
            .running_for(id, original.id)
            .filter(|running| running.retained)
        else {
            return Ok(match seen_turn {
                Some(_) => {
                    unconfirmed_task_stop(seen_turn, "原 Attempt 已经结束，命令结果无法确认")
                }
                None => no_target_task_stop(),
            });
        };
        self.settle_retained_task_stop(id, seen_turn, &running)
            .await
    }

    /// 保留宿主按原宿主、原轮结算；只有确认收束且目标仍是那一轮时才移除宿主。
    async fn settle_retained_task_stop(
        &self,
        id: &TaskId,
        seen_turn: Option<u64>,
        running: &RunningThin,
    ) -> Result<TaskInterruptResponse, ServiceError> {
        let agent = running.host.agent();
        let retained_turn = agent.background_turn();
        let target = match seen_turn {
            Some(turn) => TurnStopTarget::Turn(turn),
            None => retained_turn.map_or(TurnStopTarget::AdmissionPoint, TurnStopTarget::Turn),
        };
        let conversation = agent.id().as_str().to_owned();
        let admission = agent
            .request_turn_stop(target, TurnStopQueue::Keep, TurnStopMode::JobsOnly)
            .await
            .map_err(|error| {
                ServiceError::TaskUnavailable(format!("停下这一轮没写进会话：{error}"))
            })?;
        let result = agent
            .settle_turn_stop(admission, "用户停下保留的后台命令")
            .await;
        // 未确认时命令可能还在，保留实际 owner 供下一次按原 Attempt 读回；
        // 只移除本次确认收束、且目标就是保留后台那一轮（或旧调用按接纳点）的宿主。
        let confirmed = matches!(
            result.conclusion,
            agent::TurnStopConclusion::Stopped | agent::TurnStopConclusion::TurnEnded
        );
        if confirmed && (seen_turn.is_none() || seen_turn == retained_turn) {
            self.forget_running_if_same(&conversation, &running.host);
            self.notify_changed(id);
        }
        let interrupted = seen_turn.is_none() || result.accepted;
        Ok(task_interrupt_response(
            interrupted,
            "已停下保留的后台命令",
            result,
        ))
    }

    /// 改任务归属（任务图整张）；只写 Task 字段，不动要求版本和目录。
    pub(crate) fn set_task_project(
        &self,
        task_id: &str,
        project_id: Option<&str>,
    ) -> Result<Vec<String>, tasks::TaskError> {
        let changed = self.store.set_project(&TaskId::from(task_id), project_id)?;
        for id in &changed {
            self.notify_changed(id);
        }
        Ok(changed
            .into_iter()
            .map(|id| id.as_str().to_owned())
            .collect())
    }

    /// 任务页/Kind 卡共用；沿用运行时的任务库与变化通知。
    pub(crate) fn cancel_with_downstream(
        &self,
        task_id: &TaskId,
        source: tasks::CancellationSource,
        from: Option<TaskId>,
        now: i64,
    ) -> Result<Vec<(TaskId, tasks::TaskCancellation)>, tasks::TaskError> {
        let result = self
            .store
            .cancel_with_downstream(task_id, source, from, now);
        if result.is_ok() {
            self.notify_changed(task_id);
            self.wake();
        }
        result
    }

    /// 用户确认过范围后执行取消：同一事务重核，范围变了整笔拒绝；成功后通知受影响任务。
    pub(crate) fn cancel_with_scope(
        &self,
        targets: &[TaskId],
        scope: &[TaskId],
        source: tasks::CancellationSource,
        from: Option<TaskId>,
        now: i64,
    ) -> Result<Vec<(TaskId, tasks::TaskCancellation)>, tasks::TaskError> {
        let result = self
            .store
            .cancel_with_scope(targets, scope, source, from, now);
        if let Ok(cancelled) = &result {
            for (id, _) in cancelled {
                self.notify_changed(id);
            }
            self.wake();
        }
        result
    }

    pub(crate) async fn stop_task(
        self: &Arc<Self>,
        task_id: &str,
        mode: StopMode,
    ) -> Result<TaskStopResponse, ServiceError> {
        let id = TaskId::from(task_id);
        let task = self
            .store
            .task(&id)
            .map_err(|error| ServiceError::TaskUnavailable(format!("任务读不出来：{error}")))?
            .ok_or_else(|| ServiceError::TaskUnavailable(format!("找不到这个任务：{task_id}")))?;
        if let Some(reason) = Self::trigger_task_rejection(&task) {
            return Err(ServiceError::TaskUnavailable(reason));
        }
        let stage = self
            .store
            .stage(&id)
            .map_err(|error| ServiceError::TaskUnavailable(format!("阶段读不出来：{error}")))?;
        let not_running = || TaskStopResponse {
            stopped: false,
            stage: stage_key(stage).to_owned(),
            message: NOT_RUNNING.to_owned(),
        };
        let Some(attempt) = task.latest_attempt() else {
            return Ok(not_running());
        };
        if self.truly_waiting_usage(&task) {
            // 用量等待没有在跑宿主：追加 stops、删到点效果；Deferred 本身不改写。
            match self.store.stop_usage_wait(&id, attempt.id, Self::now()) {
                Ok(true) => {
                    self.notify_changed(&id);
                    self.wake();
                    let stage = self.store.stage(&id).map_err(|error| {
                        ServiceError::TaskUnavailable(format!("阶段读不出来：{error}"))
                    })?;
                    return Ok(TaskStopResponse {
                        stopped: true,
                        stage: stage_key(stage).to_owned(),
                        message: format!(
                            "已立即停：任务 {task_id}（阶段：{}）。",
                            stage_label(stage)
                        ),
                    });
                }
                Ok(false) => return Ok(not_running()),
                Err(error) => {
                    return Err(ServiceError::TaskUnavailable(format!(
                        "停止没写进任务库：{error}"
                    )));
                }
            }
        }
        if attempt.ended_at.is_some() {
            // 报告后保留的后台命令，立即停/Kind task_stop 都能停。
            if let Some(stop) = self
                .kill_retained_background(&id, attempt.id, "用户停下保留的后台命令", || {})
                .await
            {
                self.finish_retained_background(&stop);
                return Ok(TaskStopResponse {
                    stopped: true,
                    stage: stage_key(stage).to_owned(),
                    message: format!("已停下保留的后台命令：任务 {task_id}。"),
                });
            }
            return Ok(not_running());
        }
        // T057：程序门没有 ThinAgent 会话；立即停（含收尾停）都结束进程组、记未确定。
        if task.is_program_gate() {
            return self
                .stop_program_gate(task_id, &id, attempt.id, "被停")
                .await;
        }
        // D183/D184：里程碑可执行检查在跑时也走立即停；跑完开核验会话后走下面的会话停。
        if task.is_gate()
            && self
                .gate_jobs
                .lock()
                .expect("程序门表锁被毒化")
                .get(id.as_str())
                .is_some_and(|running| running.attempt_id == attempt.id)
        {
            return self.stop_milestone_checks(task_id, &id, attempt.id).await;
        }
        let Some(running) = self.running_for(&id, attempt.id) else {
            return Ok(not_running());
        };
        let attempt_id = attempt.id;
        if mode == StopMode::AfterReport {
            let conversation = running.host.agent().id().clone();
            let request_id = format!("task-stop:{id}:{attempt_id}");
            running
                .host
                .send_message(
                    &request_id,
                    UserMessage::text(AFTER_REPORT_STOP).as_program("inject"),
                    DeliveryMode::Inject,
                )
                .await
                .map_err(|error| {
                    ServiceError::TaskUnavailable(format!("收尾停没插进会话：{error}"))
                })?;
            running.host.agent().stop_after_report();
            // 这一轮已经结束、没有下一步可等：照「turn 结束还没报」当场记 waiting + stopped。
            let idle = !running.host.agent().is_running();
            if idle {
                self.settle_after_report(&id, attempt_id, &conversation);
            }
            // 停止落在刚收尾的那一轮上时，is_running 可能还没翻成 false，而那次 turn 结束早已
            // 走过 turn_ended：等会话空闲后再收一次。settle 幂等，重复调用什么都不改。
            let runtime = Arc::clone(self);
            let agent = running.host.agent().clone();
            let task = id.clone();
            let settled_conversation = conversation.clone();
            tokio::spawn(async move {
                agent.idle().await;
                runtime.settle_after_report(&task, attempt_id, &settled_conversation);
            });
            let stage = self
                .store
                .stage(&id)
                .map_err(|error| ServiceError::TaskUnavailable(format!("阶段读不出来：{error}")))?;
            let how = if idle {
                "这一轮已经结束且还没报结果，任务已停"
            } else {
                "做完手上这一步、用 task_report 报一次就结束"
            };
            return Ok(TaskStopResponse {
                stopped: true,
                stage: stage_key(stage).to_owned(),
                message: format!(
                    "已收尾停：{how}（任务 {task_id}，阶段：{}）。",
                    stage_label(stage)
                ),
            });
        }
        let outcome = self
            .store
            .stop_attempt(&id, attempt_id, Self::now())
            .map_err(|error| ServiceError::TaskUnavailable(format!("停止没写进任务库：{error}")))?;
        match outcome {
            StopAttempt::Stopped => {}
            StopAttempt::AlreadyStopped | StopAttempt::AlreadyEnded => return Ok(not_running()),
        }
        // 06 篇 4.2 第 1 步：先持久保存停止要求，再掐断会话。让出一次，使取消之前提交的
        // 停止事实对效果泵和日志观察者可见；先后顺序因此能被分辨，而不是同一 poll 里两件事。
        tokio::task::yield_now().await;
        let agent = running.host.agent();
        agent.cancel_with(session::AbortCause::User);
        // 开了 bash 的任务：后台命令也一起停，收到 SIGTERM 而不是留到任务结束之后（D85）。
        agent.stop_background_jobs(STOPPED_JOB_REASON).await;
        // 进程组收不到的 setsid 后代再按跟踪收一遍；收不掉的挂到最近一份交付报告上。
        let sweep = agent.reap_background_processes(tools::OrphanScope::All);
        self.record_leftovers_on_delivery(&id, &sweep);
        self.cancel_background_limit(attempt_id);
        self.forget_running(running.host.agent().id().as_str());
        self.release_seat(task_id);
        self.wake();
        let stage = self
            .store
            .stage(&id)
            .map_err(|error| ServiceError::TaskUnavailable(format!("阶段读不出来：{error}")))?;
        Ok(TaskStopResponse {
            stopped: true,
            stage: stage_key(stage).to_owned(),
            message: format!("已立即停：任务 {task_id}（阶段：{}）。", stage_label(stage)),
        })
    }
}

impl Drop for TaskRuntime {
    fn drop(&mut self) {
        self.shutting_down.store(true, Ordering::SeqCst);
    }
}

/// 记一条不该打断效果泵的失败：留信号，不把主流程吞掉。
fn best_effort<T>(what: &str, result: Result<T, TaskError>) {
    if let Err(error) = result {
        eprintln!("{what}：{error}");
    }
}

fn missing_item(text: impl Into<String>) -> MissingItem {
    MissingItem::new(text).expect("缺项描述非空")
}

fn stage_key(stage: Stage) -> &'static str {
    match stage {
        Stage::NeedsConditions => "needs_conditions",
        Stage::Pending => "pending",
        Stage::Running => "running",
        Stage::ReadyForReview => "ready_for_review",
        Stage::RequirementMet => "requirement_met",
        Stage::Closed => "closed",
    }
}

fn stage_label(stage: Stage) -> &'static str {
    match stage {
        Stage::NeedsConditions => "待补足条件",
        Stage::Pending => "待执行",
        Stage::Running => "执行中",
        Stage::ReadyForReview => "待检查",
        Stage::RequirementMet => "任务要求已满足",
        Stage::Closed => "已关闭",
    }
}

/// 一次压缩事务自己固定的区间里有没有带用量的事实。
///
/// 只认这个 compaction_id 的 start（缺 id 或对不上就不认，不找别段）；用量必须落在
/// 区间里。没有 end 时 `end_seq` 是事务终止时固定的界限，不是放锁后的日志末端。
fn compaction_usage_in_window(
    events: &[session::Event],
    compaction_id: &str,
    start_seq: u64,
    end_seq: u64,
) -> bool {
    let started = events.iter().any(|event| {
        event.seq == start_seq
            && matches!(
                &event.kind,
                session::EventKind::CompactionStart { compaction_id: id, .. } if id == compaction_id
            )
    });
    if !started {
        return false;
    }
    compaction_usage_between(events, compaction_id, start_seq, end_seq)
}

/// 这条压缩自己的区间 (start, end] 里有没有带用量的事实。
fn compaction_usage_between(
    events: &[session::Event],
    compaction_id: &str,
    start_seq: u64,
    end_seq: u64,
) -> bool {
    events.iter().any(|event| {
        event.seq > start_seq
            && event.seq <= end_seq
            && match &event.kind {
                session::EventKind::CompactionSummary {
                    compaction_id: id,
                    usage: Some(_),
                    ..
                } => id == compaction_id,
                session::EventKind::BackgroundUsage { purpose, usage, .. } => {
                    purpose == "compaction" && !usage.is_empty()
                }
                _ => false,
            }
    })
}

#[cfg(test)]
mod compaction_usage_binding_tests {
    use super::*;
    use model::Usage;
    use session::{Event, EventKind, ShadowedRange};

    fn event(seq: u64, kind: EventKind) -> Event {
        Event {
            seq,
            time: seq,
            kind,
            surface_op: None,
            source_event_seqs: None,
        }
    }

    fn start(seq: u64, id: &str) -> Event {
        event(
            seq,
            EventKind::CompactionStart {
                compaction_id: id.to_owned(),
                source_command_id: None,
                turn: None,
            },
        )
    }

    fn end(seq: u64, id: &str) -> Event {
        event(
            seq,
            EventKind::CompactionEnd {
                compaction_id: id.to_owned(),
                source_command_id: None,
                turn: None,
                error: None,
            },
        )
    }

    fn end_error(seq: u64, id: &str) -> Event {
        event(
            seq,
            EventKind::CompactionEnd {
                compaction_id: id.to_owned(),
                source_command_id: None,
                turn: None,
                error: Some("失败".to_owned()),
            },
        )
    }

    fn usage(seq: u64) -> Event {
        event(
            seq,
            EventKind::BackgroundUsage {
                purpose: "compaction".to_owned(),
                connection: "conn".to_owned(),
                model: "model".to_owned(),
                effort: None,
                usage: Usage {
                    input_tokens: Some(10),
                    output_tokens: Some(2),
                    ..Usage::default()
                },
            },
        )
    }

    fn summary(seq: u64, id: &str) -> Event {
        event(
            seq,
            EventKind::CompactionSummary {
                compaction_id: id.to_owned(),
                source_command_id: None,
                summary: Vec::new(),
                raw_output: Vec::new(),
                llm_stream_call: false,
                shadowed_range: ShadowedRange { start: 0, end: 0 },
                shadowed_seqs: Vec::new(),
                shadowed_token_count: 0,
                provider: "provider".to_owned(),
                model: "model".to_owned(),
                connection: None,
                max_tokens: None,
                usage: Some(Usage {
                    input_tokens: Some(10),
                    output_tokens: Some(2),
                    ..Usage::default()
                }),
                context: None,
            },
        )
    }

    #[test]
    fn window_counts_usage_for_its_own_id_inside_the_fixed_range() {
        let events = vec![start(1, "a"), summary(2, "a"), end(3, "a")];
        assert!(compaction_usage_in_window(&events, "a", 1, 2));
        assert!(compaction_usage_in_window(&events, "a", 1, 3));
        assert!(
            !compaction_usage_in_window(&events, "a", 1, 1),
            "start 自己不是用量"
        );
    }

    #[test]
    fn window_without_end_counts_usage_up_to_the_transaction_bound() {
        // 替换写失败：日志里只有 start 与 summary；界限由事务终止时固定。
        let events = vec![start(1, "a"), summary(2, "a")];
        assert!(
            compaction_usage_in_window(&events, "a", 1, 2),
            "无 end 时也要认区间内的用量"
        );
        assert!(!compaction_usage_in_window(&events, "a", 1, 1));
    }

    #[test]
    fn window_rejects_usage_from_another_compaction() {
        let events = vec![start(1, "a"), start(2, "b"), summary(3, "b"), end(4, "b")];
        assert!(
            !compaction_usage_in_window(&events, "a", 1, 3),
            "B 的用量不能算到 A 头上"
        );
        assert!(compaction_usage_in_window(&events, "b", 2, 4));
    }

    #[test]
    fn window_rejects_usage_after_the_fixed_bound() {
        let events = vec![start(1, "a"), end(2, "a"), usage(3), start(4, "b")];
        assert!(
            !compaction_usage_in_window(&events, "a", 1, 2),
            "界限之后的用量不算"
        );
    }

    #[test]
    fn window_rejects_a_missing_or_mismatched_start() {
        let events = vec![summary(2, "a"), end(3, "a")];
        assert!(
            !compaction_usage_in_window(&events, "a", 1, 3),
            "缺 id 的校验拒绝，不找别段"
        );
        let events = vec![start(1, "b"), summary(2, "b"), end(3, "b")];
        assert!(
            !compaction_usage_in_window(&events, "a", 1, 3),
            "start 的 id 对不上不认"
        );
    }

    #[test]
    fn failed_end_still_binds_usage_inside_its_range() {
        let events = vec![start(1, "a"), usage(2), end_error(3, "a")];
        assert!(compaction_usage_in_window(&events, "a", 1, 3));
    }
}

#[cfg(test)]
mod trigger_guard_tests {
    use super::*;

    fn draft(cwd: &std::path::Path, title: &str) -> NewTask {
        NewTask {
            quote: None,
            quote_source: None,
            kind_note: None,
            authorized: None,
            project_id: None,
            cwd_source: None,
            title: title.to_owned(),
            requirement: "到点做事".to_owned(),
            dod: "做完".to_owned(),
            cwd: cwd.to_path_buf(),
            conversation: ConversationId::new("kind-trigger-guard"),
            model: ModelChoice {
                connection: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                effort_wanted: "high".to_owned(),
            },
            tools: Vec::new(),
            flow: None,
        }
    }

    #[test]
    fn four_tools_share_the_same_trigger_rejection() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
        let task = store
            .create_task(draft(directory.path(), "触发"), 1_800_000_000_000)
            .unwrap();
        assert!(TaskRuntime::trigger_task_rejection(&task).is_none());
        store
            .set_origin(
                &task.id,
                AppointmentOrigin {
                    appointment_id: "appointment".to_owned(),
                    run_id: 1,
                    role: AppointmentRole::Trigger,
                },
            )
            .unwrap();
        let task = store.task(&task.id).unwrap().unwrap();
        assert_eq!(
            TaskRuntime::trigger_task_rejection(&task).as_deref(),
            Some("这是约定到点的任务，不能接着做"),
            "task_continue/task_update/task_stop/task_handback 都走这一句"
        );
    }
}

#[cfg(test)]
mod trigger_tool_tests {
    use std::sync::{Arc, Mutex, Weak};

    use model::{DEFAULT_CONTEXT_WINDOW, Effort};
    use tools::{Tool, ToolContext, ToolSessionState};

    use super::*;
    use crate::executor::task_tools::{
        TaskContinueTool, TaskHandbackTool, TaskStopTool, TaskUpdateTool,
    };
    use crate::root::RootSessionOptions;

    fn runtime() -> (tempfile::TempDir, Arc<TaskRuntime>) {
        let directory = tempfile::tempdir().unwrap();
        let options = RootSessionOptions {
            projects: None,
            data_dir: directory.path().to_path_buf(),
            cwd: directory.path().to_path_buf(),
            model: model::DeepSeekConfig {
                provider: "deepseek".to_owned(),
                base_url: "http://127.0.0.1:1".to_owned(),
                model: "deepseek-flash".to_owned(),
                max_tokens: 2048,
                context_window: DEFAULT_CONTEXT_WINDOW,
                effort: Effort::new("high"),
                tool_update: None,
                supports_images: false,
            },
            config: agent::AgentConfig::default(),
            credentials: None,
            identity: None,
            model_factory: None,
            append_hook_factory: None,
            keyring_changed: None,
            actions: Arc::new(crate::actions::ActionRegistry::empty()),
            exa_base_url: None,
            web_listen: None,
            task_runtime: None,
        };
        let runtime = TaskRuntime::new(
            &options,
            Arc::new(crate::model_settings_cache::ModelSettingsCache::new()),
            Arc::new(Mutex::new(None)),
            Weak::new(),
            None,
        )
        .unwrap();
        (directory, Arc::new(runtime))
    }

    fn trigger_task(directory: &std::path::Path, runtime: &TaskRuntime) -> Task {
        let draft = NewTask {
            quote: None,
            quote_source: None,
            kind_note: None,
            authorized: None,
            project_id: None,
            cwd_source: None,
            title: "到点任务".to_owned(),
            requirement: "到点办完".to_owned(),
            dod: "办完".to_owned(),
            cwd: directory.to_path_buf(),
            conversation: ConversationId::new("kind-trigger-tool"),
            model: ModelChoice {
                connection: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                effort_wanted: "high".to_owned(),
            },
            tools: Vec::new(),
            flow: None,
        };
        let task = runtime
            .store
            .create_trigger_task_once(draft, "tool-reject", TaskRuntime::now())
            .unwrap()
            .0;
        runtime
            .store
            .set_origin(
                &task.id,
                AppointmentOrigin {
                    appointment_id: "appointment".to_owned(),
                    run_id: 1,
                    role: AppointmentRole::Trigger,
                },
            )
            .unwrap();
        runtime.store.task(&task.id).unwrap().unwrap()
    }

    async fn error_of(tool: &dyn Tool, arguments: Value) -> String {
        let directory = tempfile::tempdir().unwrap();
        let context = ToolContext::with_session(
            directory.path(),
            Arc::new(ToolSessionState::new(directory.path(), "kind-trigger-tool")),
        );
        let result = tool
            .execute(
                ToolCall {
                    id: "call".to_owned(),
                    name: tool.name().to_owned(),
                    arguments: arguments.to_string(),
                },
                &context,
            )
            .await;
        assert!(result.is_error, "应当拒绝：{result:?}");
        result.content
    }

    #[tokio::test]
    async fn trigger_tasks_stay_out_of_interrupt_unconfirmed_graph_and_dream_lists() {
        let (directory, runtime) = runtime();
        let task = trigger_task(directory.path(), &runtime);
        assert!(
            !task.is_interrupted(),
            "触发任务没有 Attempt，不会进打断事实"
        );
        assert!(
            runtime.unconfirmed_graph_roots().unwrap().is_empty(),
            "触发任务不是图根，不会进未确认图"
        );
        let dream = crate::memory::task_facts(&runtime, 0).unwrap();
        assert!(
            dream.iter().all(|fact| fact.task_id != task.id.as_str()),
            "触发任务不进做梦事实：{dream:?}"
        );
    }

    #[tokio::test]
    async fn update_and_handback_reject_trigger_tasks() {
        let (directory, runtime) = runtime();
        let task = trigger_task(directory.path(), &runtime);
        let update = TaskUpdateTool::new(runtime.clone());
        let text = error_of(
            &update,
            json!({"task_id": task.id.as_str(), "write_scope": "a.txt"}),
        )
        .await;
        assert!(text.contains("这是约定到点的任务，不能接着做"), "{text}");

        let handback = TaskHandbackTool::new(runtime.clone(), task.id.clone(), AttemptId(1));
        let context = ToolContext::with_session(
            directory.path(),
            Arc::new(ToolSessionState::new(directory.path(), "thin")),
        );
        let result = handback
            .execute(
                ToolCall {
                    id: "call".to_owned(),
                    name: "task_handback".to_owned(),
                    arguments: json!({"reason": "超出范围"}).to_string(),
                },
                &context,
            )
            .await;
        assert!(result.is_error);
        assert!(
            result.content.contains("这是约定到点的任务，不能接着做"),
            "{}",
            result.content
        );
    }

    #[tokio::test]
    async fn continue_and_stop_tools_reject_trigger_tasks() {
        let (directory, runtime) = runtime();
        let task = trigger_task(directory.path(), &runtime);
        let context = ToolContext::with_session(
            directory.path(),
            Arc::new(ToolSessionState::new(directory.path(), "kind")),
        );
        let continue_tool = TaskContinueTool::new(runtime.clone());
        let result = continue_tool
            .execute(
                ToolCall {
                    id: "call".to_owned(),
                    name: "task_continue".to_owned(),
                    arguments: json!({"task_id": task.id.as_str()}).to_string(),
                },
                &context,
            )
            .await;
        assert!(result.is_error);
        assert!(
            result.content.contains("这是约定到点的任务，不能接着做"),
            "{}",
            result.content
        );

        let stop_tool = TaskStopTool::new(runtime.clone());
        let result = stop_tool
            .execute(
                ToolCall {
                    id: "call".to_owned(),
                    name: "task_stop".to_owned(),
                    arguments: json!({"task_id": task.id.as_str(), "mode": "now"}).to_string(),
                },
                &context,
            )
            .await;
        assert!(result.is_error);
        assert!(
            result.content.contains("这是约定到点的任务，不能接着做"),
            "{}",
            result.content
        );
    }
}

#[cfg(test)]
mod interrupt_decision_tests {
    use super::*;

    #[test]
    fn idle_agent_with_background_turns_interrupts_the_last_turn() {
        assert_eq!(
            TaskRuntime::interrupt_action(false, Some(7)),
            Some(AgentInterrupt::KillTurn(7))
        );
        assert_eq!(
            TaskRuntime::interrupt_action(true, Some(7)),
            Some(AgentInterrupt::Cancel)
        );
        assert_eq!(TaskRuntime::interrupt_action(false, None), None);
    }
}

#[cfg(test)]
mod tool_list_tolerance_tests {
    use super::*;

    ///  之前冻结的三种旧名单（只读 11 / 写 13 / 写+bash 17）仍要能起跑/续接；
    /// 当前名单也认；任意缺一件的名单不认。
    #[test]
    fn old_and_current_tool_lists_are_accepted() {
        for (write_scope, bash) in [(false, false), (true, false), (true, true)] {
            let (expected, legacy) = expected_tool_lists(write_scope, bash);
            assert!(legacy.contains(&expected), "当前名单必须在可接受集合里");
            let old: BTreeSet<&'static str> = expected
                .iter()
                .copied()
                .filter(|name| !name.starts_with("office_"))
                .collect();
            assert!(legacy.contains(&old), " 之前的旧名单必须被接受：{old:?}");
            let office_count = expected
                .iter()
                .filter(|name| name.starts_with("office_"))
                .count();
            assert_eq!(old.len() + office_count, expected.len());
        }
        let (_, legacy) = expected_tool_lists(false, false);
        let mut missing = THIN_TOOLS
            .iter()
            .copied()
            .filter(|name| *name != "read")
            .collect::<BTreeSet<_>>();
        assert!(!legacy.contains(&missing), "缺工具要拒绝：{missing:?}");
        missing.insert("read");
        assert!(legacy.contains(&missing), "完整旧名单要接受");
    }
}

#[cfg(test)]
mod tool_surface_core_tests {
    use super::{THIN_TOOLS, THIN_WRITE_BASH_TOOLS, THIN_WRITE_TOOLS};

    fn core<'a>(names: &'a [&'a str]) -> Vec<&'a str> {
        names
            .iter()
            .copied()
            .filter(|name| {
                !name.starts_with("office_")
                    && !name.starts_with("task_ledger_")
                    && !name.starts_with("vision_")
            })
            .collect()
    }

    #[test]
    fn d152_core_tool_surface_is_ten_twelve_sixteen() {
        assert_eq!(core(&THIN_TOOLS).len(), 10);
        assert_eq!(core(&THIN_WRITE_TOOLS).len(), 12);
        assert_eq!(core(&THIN_WRITE_BASH_TOOLS).len(), 16);
        for name in [
            "web_search_sources",
            "web_search",
            "web_fetch",
            "task_report",
            "task_handback",
        ] {
            assert!(THIN_TOOLS.contains(&name), "{name}");
        }
        assert!(THIN_WRITE_TOOLS.contains(&"write"));
        assert!(THIN_WRITE_TOOLS.contains(&"edit"));
        assert!(!THIN_TOOLS.contains(&"write"));
        assert!(!THIN_WRITE_TOOLS.contains(&"bash"));
        assert!(THIN_WRITE_BASH_TOOLS.contains(&"bash"));
    }
}

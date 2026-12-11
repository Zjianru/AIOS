//! agent 的驱动循环与共享状态。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use model::{DeepSeek, Message, UserMessage};
use session::{AbortCause, EventKind, InboxTarget, SessionId, SessionStore};
use tokio::sync::Notify;
use tokio::sync::broadcast;
use tools::{ToolSessionState, ToolSet};

use crate::capabilities::{
    BoxedFuture, CapabilityRegistry, CompactionPolicy, HookEvent, LoopAccess,
};
use crate::error::AgentError;
use crate::inbox::{Delivery, Inbox};
use crate::warn::warn;
use crate::{AgentConfig, AgentEvent, CompactionTrigger, Deps};

const EVENT_CHANNEL_CAPACITY: usize = 256;
/// 服务事件面：会话事件的 live 广播；容量照订阅者可能落后的距离取 1024。
const SESSION_EVENT_CHANNEL_CAPACITY: usize = 1024;
/// 按轮停止等原轮结束记录成功提交的上界；超时或观察不到都按未确认，不代签完成。
const TURN_STOP_END_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// 驱动阶段。
///
/// `Running.turn` 是驱动已接领的轮号：可能等于 `last_turn`（TurnStart 已提交的
/// 当前轮，或 TurnEnd 已提交的结束轮），也可能大于 `last_turn`（已接领、尚未
/// 提交 TurnStart 的后继）。轮次归属由这三个事实（phase.turn、last_turn、
/// ended_turn）共同确定，不再靠替换或复用 abort/cause Arc 猜。
enum Phase {
    Idle,
    Running {
        abort: Arc<AtomicBool>,
        /// 中断原因：钩子/用户只在跑的一轮上写一次，收尾时取走。
        cause: Arc<Mutex<Option<AbortCause>>>,
        turn: u64,
    },
}

struct RunState {
    phase: Phase,
    wake_requested: bool,
    /// 已成功提交 TurnStart 的最高轮。预留到 phase.turn、但还没开始提交的轮
    /// 不推进它；结算也不再按 phase 回写。
    last_turn: u64,
    /// 已离开活轮状态的轮：TurnEnd 已成功提交；续接打开的空闲末轮也按此标记，
    /// 避免预留失败回滚后把上一轮误认成活轮。是否真的结束仍只从日志读。
    ended_turn: Option<u64>,
}

/// 一次停止请求的只读判定。
///
/// 清用户队列必须和接纳判定同属一个 owner：判定先算出目标轮、是否真的要取消、
/// 是否有该轮的清队权限；清队是异步的，落控制前按判定时预留的轮号 + Arc 复核，
/// phase 已经换了就不再置 abort，也不把停止滑到后继轮。
struct TurnStopPlan {
    turn: Option<u64>,
    /// 判定时要取消当前轮（Apply 后仍要复核）。
    requested_cancel: bool,
    running_at_admission: bool,
    clear_user_messages: bool,
    /// 判定时 phase 里的控制句柄；复核仍指向同一 Arc 才落 abort。
    abort: Option<Arc<AtomicBool>>,
    cause: Option<Arc<Mutex<Option<AbortCause>>>>,
    expected_turn: Option<u64>,
}

/// 只读判定：目标轮、清队权限、要落控制时的 phase 身份。
fn plan_turn_stop(
    state: &RunState,
    committed_turn: u64,
    target: crate::TurnStopTarget,
    mode: crate::TurnStopMode,
) -> TurnStopPlan {
    let cancel_turn = matches!(mode, crate::TurnStopMode::CancelTurn);
    let mut plan = TurnStopPlan {
        turn: None,
        requested_cancel: false,
        running_at_admission: false,
        clear_user_messages: false,
        abort: None,
        cause: None,
        expected_turn: None,
    };
    match (&state.phase, target) {
        // 已接领的后继（TurnStart 可能还没提交）或活轮：无目标停止绑定这个执行，
        // 照原入口清用户队列并请求取消。
        (Phase::Running { turn, abort, cause }, crate::TurnStopTarget::AdmissionPoint)
            if *turn > 0 && state.ended_turn != Some(*turn) =>
        {
            plan.running_at_admission = true;
            plan.turn = Some(*turn);
            plan.clear_user_messages = true;
            plan.requested_cancel = cancel_turn;
            plan.abort = Some(Arc::clone(abort));
            plan.cause = Some(Arc::clone(cause));
            plan.expected_turn = Some(*turn);
        }
        // 显式目标只有在 TurnStart 真实提交成功且 TurnEnd 未提交时才算活轮：
        // store 内同步成功点由原 owner 用原子发布（监控钩子之前的已提交身份），
        // 或同步提交返回后 last_turn 已追平。预留、开始尝试、写入/同步尚未
        // 成功的轮号都不可见，不因预测轮号获得控制权；提交失败只回滚，不落控制。
        (Phase::Running { turn, abort, cause }, crate::TurnStopTarget::Turn(seen))
            if seen == *turn
                && *turn > 0
                && state.ended_turn != Some(*turn)
                && (state.last_turn == *turn || committed_turn == *turn) =>
        {
            plan.running_at_admission = true;
            plan.turn = Some(*turn);
            plan.clear_user_messages = true;
            plan.requested_cancel = cancel_turn;
            plan.abort = Some(Arc::clone(abort));
            plan.cause = Some(Arc::clone(cause));
            plan.expected_turn = Some(*turn);
        }
        // 当前 phase 的轮已结束（或已不可见/更旧）：显式目标只按日志结算它，
        // 不清后继队列、不对后继落控制。比 phase.turn 新的未来轮没有目标。
        (Phase::Running { turn, .. }, crate::TurnStopTarget::Turn(seen)) => {
            plan.turn = if seen == *turn {
                (*turn > 0 && state.ended_turn == Some(*turn)).then_some(*turn)
            } else {
                (seen > 0 && seen < *turn).then_some(seen)
            };
        }
        // 当前轮已结束、后继还没被驱动接领：旧无目标入口读原轮收据，
        // 保留 CLI/兼容入口原有的清用户队列操作，但不请求取消。
        (Phase::Running { turn, .. }, crate::TurnStopTarget::AdmissionPoint) => {
            plan.turn = (*turn > 0).then_some(*turn);
            plan.clear_user_messages = true;
        }
        // 空闲接纳点保留既有 CLI Ctrl-C/旧调用的清用户队列语义；不取消任何轮。
        (Phase::Idle, crate::TurnStopTarget::AdmissionPoint) => {
            plan.turn = (state.last_turn > 0).then_some(state.last_turn);
            plan.clear_user_messages = true;
        }
        // 空闲的显式旧目标是迟到请求：只结算看到的那一轮，不动队列。
        (Phase::Idle, crate::TurnStopTarget::Turn(seen)) => {
            plan.turn = (seen > 0 && seen <= state.last_turn).then_some(seen);
        }
    }
    plan
}

/// 在同一把状态锁里落判定：只有判定要取消、且 phase 仍是判定时的同一轮同一 Arc、
/// 这一轮也还没结束才置位并清唤醒 latch。异步清队后轮已自然结束就拒落控制；
/// 停止不滑到后继轮。
fn apply_turn_stop(state: &mut RunState, plan: &TurnStopPlan) -> bool {
    if !plan.requested_cancel {
        return false;
    }
    let matched = match &state.phase {
        Phase::Running { turn, abort, .. } => {
            *turn > 0
                && state.ended_turn != Some(*turn)
                && plan.expected_turn == Some(*turn)
                && plan
                    .abort
                    .as_ref()
                    .is_some_and(|planned| Arc::ptr_eq(planned, abort))
        }
        Phase::Idle => false,
    };
    if !matched {
        return false;
    }
    if let Phase::Running { abort, cause, .. } = &state.phase {
        *cause.lock().expect("agent 中断原因锁被毒化") = Some(AbortCause::User);
        abort.store(true, Ordering::SeqCst);
    }
    state.wake_requested = false;
    true
}

/// 按轮停止里原 job owner 观察到的范围结果。
enum TurnObservedJobs {
    /// 原 job owner 正面确认这一轮没有在跑的作业。
    NoJobs,
    /// 本次停止的作业结果全由原 owner 确认。
    Stopped(Vec<crate::TurnStopJobResult>),
    /// 有无法确认的作业结果。
    Unconfirmed(Vec<crate::TurnStopJobResult>),
}

impl TurnObservedJobs {
    fn problematic(&self) -> bool {
        matches!(self, Self::Unconfirmed(_))
    }

    fn attempted(&self) -> bool {
        !matches!(self, Self::NoJobs)
    }

    fn into_results(self) -> Vec<crate::TurnStopJobResult> {
        match self {
            Self::NoJobs => Vec::new(),
            Self::Stopped(results) | Self::Unconfirmed(results) => results,
        }
    }

    fn result_count(&self) -> usize {
        match self {
            Self::NoJobs => 0,
            Self::Stopped(results) | Self::Unconfirmed(results) => results.len(),
        }
    }

    fn unconfirmed_count(&self) -> usize {
        match self {
            Self::NoJobs | Self::Stopped(_) => 0,
            Self::Unconfirmed(results) => results
                .iter()
                .filter(|job| job.outcome == crate::TurnStopJobOutcome::Unconfirmed)
                .count(),
        }
    }
}

fn job_result(id: String, outcome: tools::JobStopOutcome) -> crate::TurnStopJobResult {
    let outcome = match outcome {
        tools::JobStopOutcome::Terminated => crate::TurnStopJobOutcome::Terminated,
        tools::JobStopOutcome::Unconfirmed => crate::TurnStopJobOutcome::Unconfirmed,
    };
    crate::TurnStopJobResult { id, outcome }
}

fn unconfirmed_job(id: String) -> crate::TurnStopJobResult {
    crate::TurnStopJobResult {
        id,
        outcome: crate::TurnStopJobOutcome::Unconfirmed,
    }
}

/// 原轮以用户取消收尾；只有这一种结局能说是本次停止把它停下的。
fn is_user_abort(reason: &session::TurnEndReason) -> bool {
    matches!(
        reason,
        session::TurnEndReason::Aborted {
            reason: AbortCause::User
        }
    )
}

/// 按轮停止给页面和终端的固定说明；不替未确认的结果补成功。
fn turn_stop_message(
    turn: u64,
    conclusion: crate::TurnStopConclusion,
    jobs: &TurnObservedJobs,
    end_committed: bool,
) -> String {
    let label = format!("（第 {turn} 轮）");
    match conclusion {
        crate::TurnStopConclusion::NoTarget => "没有可停的一轮。".to_owned(),
        crate::TurnStopConclusion::Unconfirmed => {
            if !end_committed && jobs.problematic() {
                format!("停下未确认{label}：原轮结束记录没有提交，命令结果也没有全部确认。")
            } else if !end_committed {
                format!("停下未确认{label}：原轮结束记录没有提交。")
            } else {
                format!(
                    "停下未确认{label}：{} 个命令没有确认结束。",
                    jobs.unconfirmed_count()
                )
            }
        }
        crate::TurnStopConclusion::Stopped => {
            if matches!(jobs, TurnObservedJobs::NoJobs) {
                format!("已停下这一轮{label}：原轮结束记录已提交，没有在跑的命令。")
            } else {
                format!(
                    "已停下这一轮{label}：原轮结束记录已提交，{} 个命令已确认结束。",
                    jobs.result_count()
                )
            }
        }
        crate::TurnStopConclusion::TurnEnded => {
            if matches!(jobs, TurnObservedJobs::NoJobs) {
                format!("这一轮{label}已经结束；原结局保留，没有在跑的命令。")
            } else {
                format!(
                    "这一轮{label}已经结束；原结局保留，停掉了它留下的 {} 个命令。",
                    jobs.result_count()
                )
            }
        }
    }
}

/// 一个 step 的结束方式。
enum StepEnd {
    /// 这一步执行了工具，turn 还没结束；继续开下一步。
    Continue,
    Completed,
    MaxTokens,
    Aborted,
}

/// agent 的共享状态；驱动任务和 6 个入口方法都通过它交互。
pub(crate) struct Inner {
    id: SessionId,
    log_path: PathBuf,
    cwd: PathBuf,
    /// 会话数据目录；也是固定的用户级指令根。
    data_dir: PathBuf,
    /// 现在已存的工具凭证（产品装配注入；每步求值一次）。
    tool_keys: tools::ToolKeySource,
    /// 这一步允许的工具名（任务授权）；None = 不按授权收紧。
    authorized_tools: Option<crate::AuthorizedTools>,
    /// 追加在系统提示末尾的产品规则；只在建系统提示那一次用到。
    policy_prompt: Option<String>,
    /// 压缩请求用的模型来源；None = 跟这段对话。
    compaction_model: Option<crate::CompactionModelFactory>,
    compaction_request_observer: Option<crate::CompactionRequestObserver>,
    /// 压缩前记一笔的钩子；只给 Kind 根会话配。
    pre_compaction: Option<crate::PreCompactionHook>,
    pre_compaction_instruction: Option<String>,
    /// 统一工具入口是否拒绝会等待的调用（Kind 用；默认关）。
    no_wait: bool,
    /// 工具写入范围（D85）；None = 不限。
    write_scope: Option<PathBuf>,
    /// 第二个受控写入根（Office library）；None = 没有。
    extra_write_scope: Option<PathBuf>,
    /// 命令沙箱（D197）；None = 不起沙箱。
    command_sandbox: Option<tools::CommandSandbox>,
    /// 写前补拍快照；None = 不拍。
    before_write_snapshot: Option<tools::BeforeWriteSnapshot>,
    /// 工具结果回调；None = 不记（服务用它记 aios.sandbox.write_denied）。
    tool_result_hook: Option<crate::ToolResultHook>,
    /// 收尾停标记：统一工具入口除 task_report 外全拒。只活这个 Agent 实例（一次 Attempt）。
    stop_after_report: AtomicBool,
    /// 报告后保留宿主；命令结束只落事件，不投 inbox、不唤醒。
    background_only: AtomicBool,
    /// TurnStart 的同步提交成功点（append 内、监控钩子之前）由原 owner 用原子发布；
    /// 停止接纳只读它判断显式未来轮是否已真实提交，不取 state/store 锁、不重播。
    committed_turn: AtomicU64,
    compaction_profile: crate::CompactionProfile,
    compaction_fixed_blocks: Vec<crate::CompactionFixedBlockSource>,
    identity_prompt: Option<String>,
    /// 是否把 cwd 当工作区（Kind 为 false：系统提示无目录、指令不按 cwd）。
    workspace_context: bool,

    pub(crate) model: DeepSeek,
    /// 服务注入的每轮解析；None = 沿用装配配置的窗口。
    model_resolver: Option<model::resolve::ModelResolver>,
    /// 这段会话记账的连接（服务按根选择/任务冻结的连接填）；None = 退回日志里的选择。
    model_connection: Option<String>,
    /// 本轮冻结的解析；输出上限按它算，begin_turn 时换掉。
    turn_resolution: Mutex<Option<model::resolve::ModelResolution>>,
    pub(crate) tools: ToolSet,
    /// 本轮图片投影用的会话旁注（attachmentId → 冻结文字）；None = 不投影。
    pub(crate) image_notes: Mutex<Option<std::collections::BTreeMap<String, String>>>,
    /// 加载记录的状态（已经记过的工具名）；续接时从日志重建。
    pub(crate) tool_gate: Mutex<crate::tool_gate::ToolRegistryState>,
    /// 会话级工具状态（观察表/spill/任务注册表）；续接时新建，不继承上一次。
    tool_session: Arc<ToolSessionState>,
    max_parallel_tool_calls: usize,
    /// 压缩阈值比例。
    pub(crate) compaction_threshold_ratio: f64,
    /// 压缩后保留的近期上下文比例。
    pub(crate) compaction_retain_ratio: f64,
    /// 压缩阈值公式里的预留输出 token。
    pub(crate) compaction_headroom_tokens: u64,
    /// 摘要输出 token 上限；None 时按 DSH 默认取 headroom。
    compaction_summary_max_tokens: Option<u32>,
    /// 仍超阈值时最多再压几次（DSH compactionRetries）。
    compaction_retries: u32,
    /// 上下文溢出恢复最多重试几次（DSH maxOverflowRetries）。
    compaction_max_overflow_retries: u32,
    /// 按 provider/model 覆盖压缩策略（DSH modelPolicies）。
    compaction_model_policies: Vec<crate::CompactionModelPolicy>,
    /// 固定挂点与功能注册表（能力状态 per-Agent 在能力里）。
    pub(crate) capabilities: CapabilityRegistry,
    pub(crate) store: Mutex<SessionStore>,
    inbox: Mutex<Inbox>,
    /// 串行化 inbox 变更：保证日志里的 splice 顺序 = 内存队列的应用顺序。
    inbox_mutations: tokio::sync::Mutex<()>,
    state: Mutex<RunState>,
    /// 当前在飞模型请求的 requestAt；请求结束/重试用 Drop guard 清掉。
    in_flight_request_at: Mutex<Option<u64>>,
    pub(crate) events: broadcast::Sender<AgentEvent>,
    /// 日志事件的 live 广播（服务事件面；seq/type/data 直接来自日志事实）。
    session_events: broadcast::Sender<session::Event>,
    /// 自引用（迟到回答的 durable 投递需要唤醒驱动）。
    self_ref: std::sync::OnceLock<std::sync::Weak<Inner>>,
    idle_notify: Notify,
    /// turn/end 追加尝试结束和转向空闲时唤醒按轮停止的等待者；结束事实仍从会话日志读。
    turn_settled: Notify,
    /// 取消时唤醒正在等模型流的 step（让流读取立刻停下）。
    cancel_notify: Arc<Notify>,
    /// 仅测试可见：settle_idle 预检之后、最终临界区之前的同步缝（边界单测）。
    #[cfg(test)]
    settle_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl LoopAccess for Inner {
    fn session(&self) -> &Mutex<SessionStore> {
        &self.store
    }
    fn events(&self) -> &broadcast::Sender<AgentEvent> {
        &self.events
    }
    fn tools(&self) -> &ToolSet {
        &self.tools
    }
    fn tool_session(&self) -> &Arc<ToolSessionState> {
        &self.tool_session
    }
    fn model(&self) -> &DeepSeek {
        &self.model
    }
    fn conversation_id(&self) -> &session::SessionId {
        &self.id
    }
    fn cwd(&self) -> &Path {
        &self.cwd
    }
    fn model_connection(&self) -> Option<&str> {
        self.model_connection.as_deref()
    }
    fn compaction_profile(&self) -> crate::CompactionProfile {
        self.compaction_profile
    }
    fn compaction_fixed_blocks(&self) -> Vec<crate::CompactionFixedBlock> {
        let mut blocks: Vec<crate::CompactionFixedBlock> = self
            .compaction_fixed_blocks
            .iter()
            .filter_map(|source| source())
            .collect();
        blocks.sort_by_key(|block| match block.kind.as_str() {
            "instructions" => 0,
            "skills" => 1,
            "task" => 2,
            "memory" => 3,
            _ => 4,
        });
        blocks
    }

    fn data_dir(&self) -> &Path {
        &self.data_dir
    }
    fn identity_prompt(&self) -> Option<&str> {
        self.identity_prompt.as_deref()
    }
    fn tool_keys(&self) -> std::collections::BTreeSet<tools::ToolKey> {
        self.tool_keys.present()
    }
    fn compaction_policy(&self) -> CompactionPolicy {
        let provider = self.model.provider();
        let model = self.model.config().model.as_str();
        let override_policy = self
            .compaction_model_policies
            .iter()
            .find(|policy| policy.provider == provider && policy.model == model);
        let threshold_ratio = override_policy
            .and_then(|policy| policy.threshold_ratio)
            .unwrap_or(self.compaction_threshold_ratio);
        let retain_ratio = override_policy
            .and_then(|policy| policy.retain_ratio)
            .unwrap_or(self.compaction_retain_ratio);
        let headroom_tokens = override_policy
            .and_then(|policy| policy.headroom_tokens)
            .unwrap_or(self.compaction_headroom_tokens);
        let summary_max_tokens = override_policy
            .and_then(|policy| policy.summary_max_tokens)
            .or(self.compaction_summary_max_tokens)
            .unwrap_or(u32::try_from(headroom_tokens).unwrap_or(u32::MAX));
        CompactionPolicy {
            threshold_ratio,
            retain_ratio,
            headroom_tokens,
            summary_max_tokens,
            compaction_retries: override_policy
                .and_then(|policy| policy.compaction_retries)
                .unwrap_or(self.compaction_retries),
            max_overflow_retries: override_policy
                .and_then(|policy| policy.max_overflow_retries)
                .unwrap_or(self.compaction_max_overflow_retries),
        }
    }
    fn append<'a>(&'a self, kinds: &'a [EventKind]) -> crate::capabilities::HookFuture<'a> {
        Box::pin(async move {
            Inner::append(self, kinds)
                .await
                .map(|()| crate::capabilities::HookOutcome::Continue)
        })
    }
    fn append_with_seqs<'a>(
        &'a self,
        kinds: &'a [EventKind],
    ) -> crate::capabilities::BoxedFuture<'a, Vec<u64>> {
        Box::pin(async move {
            let (seqs, before) = {
                let mut store = self.store.lock().expect("agent 会话锁被毒化");
                let before = store.events().len();
                let seqs = store.append(kinds)?;
                (seqs, before)
            };
            self.publish_appended_session_events(before);
            for kind in kinds {
                self.capabilities
                    .dispatch(&HookEvent::SessionEvent {
                        host: self,
                        event: kind,
                    })
                    .await?;
            }
            Ok(seqs)
        })
    }
    fn append_surface<'a>(
        &'a self,
        kind: EventKind,
        surface_op: session::SurfaceOp,
        source_event_seqs: Vec<u64>,
    ) -> crate::capabilities::HookFuture<'a> {
        Box::pin(async move {
            let dispatch_kind = kind.clone();
            let before = {
                let mut store = self.store.lock().expect("agent 会话锁被毒化");
                let before = store.events().len();
                store.append_surface(kind, surface_op, source_event_seqs)?;
                before
            };
            self.publish_appended_session_events(before);
            self.capabilities
                .dispatch(&HookEvent::SessionEvent {
                    host: self,
                    event: &dispatch_kind,
                })
                .await?;
            Ok(crate::capabilities::HookOutcome::Continue)
        })
    }
    fn dispatch_compaction<'a>(
        &'a self,
        turn: u64,
        step: u64,
        trigger: CompactionTrigger,
    ) -> crate::capabilities::HookFuture<'a> {
        Box::pin(async move {
            self.capabilities
                .dispatch(&HookEvent::Compaction {
                    turn,
                    step,
                    host: self,
                    trigger,
                })
                .await
                .map(|_| crate::capabilities::HookOutcome::Continue)
        })
    }

    fn current_abort(&self) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        let state = self.state.lock().expect("agent 状态锁被毒化");
        match &state.phase {
            Phase::Running { abort, .. } => Some(Arc::clone(abort)),
            Phase::Idle => None,
        }
    }
    fn enqueue_context<'a>(&'a self, text: String) -> BoxedFuture<'a, ()> {
        Box::pin(async move {
            let target = {
                let state = self.state.lock().expect("agent 状态锁被毒化");
                match state.phase {
                    Phase::Idle => InboxTarget::NextTurn,
                    Phase::Running { .. } => InboxTarget::NextStep,
                }
            };
            // 程序注入的上下文：来源=程序，不当成用户气泡/用户原话。
            let message = UserMessage::text(text).as_program("inject").into_message();
            self.inbox_mutation(target, i64::MAX, 0, vec![message], false)
                .await?;
            Ok(())
        })
    }

    fn compaction_model(&self) -> Result<Option<crate::CompactionModel>, String> {
        match self.compaction_model.as_ref() {
            Some(source) => source(),
            None => Ok(None),
        }
    }

    fn compaction_request_started(&self, model: &str, effort: &str) {
        if let Some(observer) = self.compaction_request_observer.as_ref() {
            observer(model, effort);
        }
    }

    fn manual_compaction_model(&self) -> Option<model::DeepSeek> {
        let resolution = self.resolve_turn_resolution();
        Some(self.model.one_shot(
            self.model.planned_model(),
            self.model.planned_effort(),
            resolution,
        ))
    }

    fn pre_compaction(&self) -> Option<&crate::PreCompactionHook> {
        self.pre_compaction.as_ref()
    }

    fn pre_compaction_instruction(&self) -> Option<&str> {
        self.pre_compaction_instruction.as_deref()
    }

    fn is_running(&self) -> bool {
        matches!(
            self.state.lock().expect("agent 状态锁被毒化").phase,
            Phase::Running { .. }
        )
    }

    fn last_turn(&self) -> u64 {
        self.state.lock().expect("agent 状态锁被毒化").last_turn
    }

    fn enqueue_message<'a>(&'a self, message: Message) -> BoxedFuture<'a, bool> {
        Box::pin(async move {
            if self
                .inbox_mutation(InboxTarget::NextStep, i64::MAX, 0, vec![message], false)
                .await
                .is_err()
            {
                return Ok(false);
            }
            if let Some(inner) = self.self_ref.get().and_then(std::sync::Weak::upgrade) {
                inner.wake_driver();
            }
            Ok(true)
        })
    }
}

impl Inner {
    pub(crate) fn start(
        config: AgentConfig,
        deps: Deps,
        last_turn: u64,
    ) -> Result<Arc<Self>, AgentError> {
        // 协调线加账：非法配置要在建 agent 时返回错误，不能等到驱动任务里 panic。
        config.validate()?;
        let Deps {
            model,
            tools,
            store,
        } = deps;
        let id = store.id().clone();
        let log_path = store.path().to_path_buf();
        let cwd = effective_cwd(&config, Path::new(store.cwd()));
        // 日志路径固定是 <data-dir>/sessions/<id>.jsonl；spill 根按会话分目录。
        let data_dir = log_path
            .parent()
            .and_then(Path::parent)
            .map_or_else(|| cwd.clone(), Path::to_path_buf);
        let tool_session = Arc::new(ToolSessionState::new(&data_dir, id.as_str()));
        let plugin_switches = tools.plugin_switches();
        tool_session.set_plugin_switches(plugin_switches.clone());
        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let (session_events, _) = broadcast::channel(SESSION_EVENT_CHANNEL_CAPACITY);
        let instruction_roots = config.instruction_roots.clone();
        // 运行时根按 place 一次算好：项目 = 项目根 + 项目复制版 + 原件 + 配置根；
        // 个人/Kind = 个人复制版 + 原件。没有 place 的旧调用方保持原默认。
        let skill_roots = match config.skill_place.as_ref() {
            Some(place) => tools::skill_roots_for_place(place, &data_dir, &config.skill_roots),
            None => tools::skill_roots(&cwd, &data_dir, &config.skill_roots),
        };
        let tool_keys = config.tool_keys.clone();
        let policy_prompt = config.policy_prompt.clone();
        let spill_max_inline_tokens = config.spill_max_inline_tokens;
        let workspace_context = config.workspace_context;
        let absolute_paths_only = config.absolute_paths_only;
        tool_session.set_skill_roots(skill_roots.clone());
        tool_session.set_skill_filter(config.skill_filter.clone());
        tool_session.set_absolute_paths_only(absolute_paths_only);
        tool_session.set_workspace_context(config.workspace_context);
        tool_session.set_bundled_skills(config.bundled_skills.clone());
        tool_session.set_tool_keys(tool_keys.clone());
        // 能力状态由能力模块装载/持有；driver 只做装配。
        let (instruction_state, instruction_roots) =
            crate::instructions_capability::InstructionsCapability::load(
                &store,
                instruction_roots,
                config.project_instructions_path_only,
                config.workspace_context,
                config.instruction_boundary.clone(),
            );
        let (memory_identity, memory_context, memory_delivery) =
            crate::memory_capability::MemoryCapability::load(
                &store,
                config.memory_context.clone(),
                config.memory_delivery.clone(),
            );
        let bundled_skills = config.bundled_skills.clone();
        let (skill_catalog, skill_roots, bundled_skills, plugin_switches) =
            crate::skill_capability::SkillCapability::load(
                &store,
                skill_roots,
                bundled_skills.clone(),
                plugin_switches,
            );
        let fixed_block_state = config.fixed_block.clone().map(|block| {
            crate::fixed_block::FixedBlockState::load(&store, block.text, block.now_message)
        });
        let dynamic_block_state = config
            .dynamic_block
            .clone()
            .map(|source| crate::dynamic_block::DynamicBlockState::load(&store, source));
        // 固定块从 owner 的当前完整版本取：指令/skill/记忆/任务书各一个 source。
        // 不从 derive_messages 捡，否则第二次压缩前这些消息已被上次 Replace 藏掉。
        let mut fixed_block_sources: Vec<crate::CompactionFixedBlockSource> = Vec::new();
        {
            let state = instruction_state
                .try_lock()
                .expect("初始化期间指令状态无人持有")
                .current_full_handle();
            fixed_block_sources.push(Arc::new(move || {
                let text = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()?;
                Some(crate::CompactionFixedBlock {
                    kind: "instructions".to_owned(),
                    identity: "instructions".to_owned(),
                    text,
                })
            }));
        }
        if let Some(block) = &config.fixed_block {
            let text = block.text.clone();
            fixed_block_sources.push(Arc::new(move || {
                Some(crate::CompactionFixedBlock {
                    kind: "guide".to_owned(),
                    identity: "guide".to_owned(),
                    text: text.clone(),
                })
            }));
        }
        if let Some(source) = config.dynamic_block.clone() {
            fixed_block_sources.push(Arc::new(move || {
                let block = source()?;
                Some(crate::CompactionFixedBlock {
                    kind: block.kind.clone(),
                    identity: block.kind,
                    text: block.text,
                })
            }));
        }
        {
            let state = Arc::clone(&skill_catalog);
            fixed_block_sources.push(Arc::new(move || {
                let text = state.lock().ok()?.current_text()?;
                Some(crate::CompactionFixedBlock {
                    kind: "skills".to_owned(),
                    identity: "skills".to_owned(),
                    text,
                })
            }));
        }
        if let Some(provider) = &config.memory_context {
            let provider = Arc::clone(provider);
            fixed_block_sources.push(Arc::new(move || {
                let context = provider().ok()??;
                (!context.text.trim().is_empty()).then_some(crate::CompactionFixedBlock {
                    kind: "memory".to_owned(),
                    identity: context.identity,
                    text: context.text,
                })
            }));
        }
        if let Some(task) = config.compaction_fixed_block.clone() {
            fixed_block_sources.push(task);
        }
        crate::todo_capability::TodoCapability::rehydrate(&tool_session, store.events());
        // 画布状态从日志折叠；重开会话后 canvas 工具接着改同一个画布。
        tool_session.set_canvases(session::canvases(store.events()));
        let reminder_chain: Arc<Mutex<Option<(String, usize)>>> = Arc::new(Mutex::new(None));
        let ask_state = crate::ask_capability::new_state();
        // （D45）：从中断修复后的日志折出仍待答的问题；回答走 Agent::answer 的迟到回答。
        crate::ask_capability::rehydrate(&ask_state, store.events());
        // 续接/新建时从日志折叠输入队列；坏掉的 splice 让 resume 报错，不静默丢。
        let inbox = Inbox::restore(store.events())?;
        // 加载记录从日志恢复：续接以后不再重复记，工具表照旧。
        let tool_gate = Mutex::new(crate::tool_gate::ToolRegistryState::rehydrate(
            store.events(),
        ));
        let inner = Arc::new(Self {
            id,
            log_path,
            cwd,
            data_dir,
            tool_keys,
            authorized_tools: config.authorized_tools.clone(),
            policy_prompt,
            compaction_model: config.compaction_model.clone(),
            compaction_request_observer: config.compaction_request_observer.clone(),
            pre_compaction: config.pre_compaction.clone(),
            pre_compaction_instruction: config.pre_compaction_instruction.clone(),
            background_only: std::sync::atomic::AtomicBool::new(false),
            compaction_profile: config.compaction_profile,
            compaction_fixed_blocks: fixed_block_sources,
            identity_prompt: config.identity_prompt.clone(),
            workspace_context,
            no_wait: config.no_wait,
            write_scope: config.write_scope.clone(),
            extra_write_scope: config.extra_write_scope.clone(),
            command_sandbox: config.command_sandbox.clone(),
            before_write_snapshot: config.before_write_snapshot.clone(),
            tool_result_hook: config.tool_result_hook.clone(),
            stop_after_report: AtomicBool::new(false),
            committed_turn: AtomicU64::new(0),
            model,
            model_resolver: config.model_resolver.clone(),
            model_connection: config.model_connection.clone(),
            turn_resolution: Mutex::new(None),
            tools,
            image_notes: Mutex::new(None),
            tool_gate,
            tool_session,
            max_parallel_tool_calls: config.max_parallel_tool_calls,
            compaction_threshold_ratio: config.compaction_threshold_ratio,
            compaction_retain_ratio: config.compaction_retain_ratio,
            compaction_headroom_tokens: config.compaction_headroom_tokens,
            compaction_summary_max_tokens: config.compaction_summary_max_tokens,
            compaction_retries: config.compaction_retries,
            compaction_max_overflow_retries: config.compaction_max_overflow_retries,
            compaction_model_policies: config.compaction_model_policies.clone(),
            store: Mutex::new(store),
            inbox: Mutex::new(inbox),
            inbox_mutations: tokio::sync::Mutex::new(()),
            state: Mutex::new(RunState {
                phase: Phase::Idle,
                wake_requested: false,
                last_turn,
                // 续接前已用 interrupted_turn_closers 收尾；打开时空闲的末轮不是
                // 活轮控制目标。真结束记录仍由结算从日志读，缺记录只报未确认。
                ended_turn: (last_turn > 0).then_some(last_turn),
            }),
            in_flight_request_at: Mutex::new(None),
            events,
            session_events,
            self_ref: std::sync::OnceLock::new(),
            idle_notify: Notify::new(),
            turn_settled: Notify::new(),
            cancel_notify: Arc::new(Notify::new()),
            capabilities: CapabilityRegistry::production(crate::capabilities::CapabilityStates {
                ask: Arc::clone(&ask_state),
                instructions: Arc::clone(&instruction_state),
                skill_catalog: Arc::clone(&skill_catalog),
                reminder_chain: Arc::clone(&reminder_chain),
                instruction_roots,
                skill_roots,
                bundled_skills,
                skill_filter: config.skill_filter.clone(),
                plugin_switches,
                fixed_block: fixed_block_state,
                dynamic_block: dynamic_block_state,
                spill_max_inline_tokens,
                memory_identity,
                memory_context,
                memory_delivery,
                memory_flashback: config.memory_flashback.clone(),
            }),
            #[cfg(test)]
            settle_hook: Mutex::new(None),
        });
        // 迟到回答投递要唤醒驱动，先记下自引用。
        #[expect(
            clippy::let_underscore_must_use,
            reason = "自引用只设置一次；重复构造保留第一个弱引用"
        )]
        let _ = inner.self_ref.set(Arc::downgrade(&inner));
        // 结算回调与完成通知投递移入 jobs_capability 模块。
        crate::jobs_capability::install(&inner);
        Ok(inner)
    }

    pub(crate) fn id(&self) -> &SessionId {
        &self.id
    }

    pub(crate) fn log_path(&self) -> &Path {
        &self.log_path
    }

    pub(crate) fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<AgentEvent> {
        self.events.subscribe()
    }

    /// 投递一条消息到输入队列（先落日志：发送返回即已收下）。
    pub(crate) async fn send(
        self: &Arc<Self>,
        message: UserMessage,
        delivery: Delivery,
    ) -> Result<(), AgentError> {
        // Agent::send 是「用户发一句」的入口（CLI 等）：没标来源的按用户话记。
        // 程序注入走 send_with_request_id，调用方给 origin=program。
        let mut message = message.into_message();
        if message.origin.is_unknown() {
            message.origin = model::MessageOrigin::User;
        }
        self.send_message(message, delivery).await
    }

    /// 带 requestId 的发送；durable rpcId 幂等（inbox 或日志里已有同 id 就不再进）。
    pub(crate) async fn send_with_request_id(
        self: &Arc<Self>,
        request_id: &str,
        message: UserMessage,
        delivery: Delivery,
    ) -> Result<crate::SendAdmission, AgentError> {
        if self.has_request_id(request_id) {
            return Ok(crate::SendAdmission::Duplicate);
        }
        let mut message = message.into_message();
        message.source = model::MessageSource::User {
            rpc_id: Some(request_id.to_owned()),
        };
        self.send_message(message, delivery).await?;
        Ok(crate::SendAdmission::Admitted)
    }

    /// 受管发送：在同一个 `inbox_mutations` 异步锁内、真实同步 append 前取短许可。
    pub(crate) async fn send_with_request_id_guarded<G>(
        self: &Arc<Self>,
        request_id: &str,
        message: UserMessage,
        delivery: Delivery,
        acquire: impl FnOnce() -> Result<G, AgentError> + Send,
    ) -> Result<crate::SendAdmission, AgentError> {
        if self.has_request_id(request_id) {
            return Ok(crate::SendAdmission::Duplicate);
        }
        let mut message = message.into_message();
        message.source = model::MessageSource::User {
            rpc_id: Some(request_id.to_owned()),
        };
        self.send_message_guarded(message, delivery, acquire)
            .await?;
        Ok(crate::SendAdmission::Admitted)
    }

    /// inbox 或已落日志的 user/message 里有没有这个 rpcId（DSH hasPromptRequest）。
    fn has_request_id(&self, request_id: &str) -> bool {
        if self
            .inbox
            .lock()
            .expect("agent 收件箱锁被毒化")
            .pending_has_rpc_id(request_id)
        {
            return true;
        }
        let store = self.store.lock().expect("agent 会话锁被毒化");
        store.events().iter().any(|event| {
            matches!(
                &event.kind,
                EventKind::UserMessage { message, .. }
                    if matches!(
                        &message.source,
                        model::MessageSource::User { rpc_id: Some(id) } if id == request_id
                    )
            )
        })
    }

    /// 重启后领取 pending inbox（把排队的输入转成 turn）；返回是否领取了东西。
    pub(crate) fn claim_pending(self: &Arc<Self>) -> bool {
        let pending = self
            .inbox
            .lock()
            .expect("agent 收件箱锁被毒化")
            .has_pending();
        if pending {
            self.wake_driver();
        }
        pending
    }

    /// follow/events 的日志读面（seq > after_seq，按日志顺序）。
    pub(crate) fn session_events_from(&self, after_seq: u64) -> Vec<session::Event> {
        self.store
            .lock()
            .expect("agent 会话锁被毒化")
            .events()
            .iter()
            .filter(|event| event.seq > after_seq)
            .cloned()
            .collect()
    }

    /// 日志最后一条事件的 seq（空日志为 0）。
    pub(crate) fn last_seq(&self) -> u64 {
        self.store
            .lock()
            .expect("agent 会话锁被毒化")
            .events()
            .last()
            .map(|event| event.seq)
            .unwrap_or(0)
    }

    /// 下一轮请求的上下文预算；换模型后、还没开跑时也能读。
    pub(crate) fn context_budget(&self) -> crate::ContextBudget {
        let window = self.model.planned_context_window();
        let max_output = self.model.max_output_tokens();
        let budget =
            crate::compaction::Budget::resolve_for(window, max_output, self.compaction_policy());
        crate::ContextBudget {
            window,
            compact_at: budget.threshold_tokens,
            max_output,
        }
    }

    /// 压缩完成后的下一轮上下文估算：复用每步请求的同一份估算器。
    pub(crate) fn estimate_context_parts_for_compaction(
        messages: &[Message],
        tool_request: &model::ToolRequest,
        identity_prompt: Option<&str>,
        budget: crate::ContextBudget,
    ) -> session::ContextParts {
        step::estimate_context_parts(messages, tool_request, identity_prompt, budget)
    }

    /// 日志里最近一次请求的上下文事实：先看助手消息，再看压缩完成后的 context。
    /// 压缩 summary 只有配上成功的 compaction/end 才算数，失败/未收尾的不拿来缩页面。
    pub(crate) fn latest_context(&self) -> Option<(u64, session::ContextParts)> {
        let store = self.store.lock().expect("agent 会话锁被毒化");
        let events = store.events();
        for (index, event) in events.iter().enumerate().rev() {
            match &event.kind {
                EventKind::AssistantMessage {
                    usage,
                    context_parts: Some(parts),
                    ..
                } => {
                    let used = usage.as_ref().map_or(0, model::Usage::context_tokens);
                    return Some((used, parts.clone()));
                }
                EventKind::CompactionSummary {
                    compaction_id,
                    context: Some(parts),
                    ..
                } => {
                    let ended = events[index + 1..].iter().any(|later| {
                        matches!(
                            &later.kind,
                            EventKind::CompactionEnd {
                                compaction_id: id,
                                error: None,
                                ..
                            } if id == compaction_id
                        )
                    });
                    if ended {
                        return Some((parts.used.unwrap_or(0), parts.clone()));
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// 最近一次请求的 used + 上下文估算；重开页面恢复 ready 的上下文占用。
    pub(crate) fn last_request_context(&self) -> Option<(u64, session::ContextParts)> {
        let store = self.store.lock().expect("agent 会话锁被毒化");
        store.events().iter().rev().find_map(|event| {
            let EventKind::AssistantMessage {
                usage,
                context_parts: Some(parts),
                ..
            } = &event.kind
            else {
                return None;
            };
            let used = usage.as_ref().map_or(0, model::Usage::context_tokens);
            Some((used, parts.clone()))
        })
    }

    /// 真正落日志的发送路径（先写 splice 再唤醒）。
    async fn send_message(
        self: &Arc<Self>,
        message: model::Message,
        delivery: Delivery,
    ) -> Result<(), AgentError> {
        self.capabilities.reset_repeat_chain();
        let target = self.send_target(delivery);
        self.inbox_mutation(target, i64::MAX, 0, vec![message], false)
            .await?;
        if delivery.wakes() {
            self.wake_driver();
        }
        Ok(())
    }

    /// 受管发送的真实写点：`inbox_mutations` 锁内完成同步 append，唤醒在锁释放后。
    async fn send_message_guarded<G>(
        self: &Arc<Self>,
        message: model::Message,
        delivery: Delivery,
        acquire: impl FnOnce() -> Result<G, AgentError> + Send,
    ) -> Result<(), AgentError> {
        self.capabilities.reset_repeat_chain();
        let target = self.send_target(delivery);
        self.inbox_mutation_guarded(target, i64::MAX, 0, vec![message], false, acquire)
            .await?;
        if delivery.wakes() {
            self.wake_driver();
        }
        Ok(())
    }

    fn send_target(&self, delivery: Delivery) -> InboxTarget {
        let state = self.state.lock().expect("agent 状态锁被毒化");
        let aborting = match &state.phase {
            Phase::Running { abort, .. } => abort.load(Ordering::SeqCst),
            Phase::Idle => false,
        };
        // 已经取消的活动收不下会唤醒的输入：改投下一轮（照 DSH 的 send）。
        if aborting && delivery.wakes() {
            InboxTarget::NextTurn
        } else {
            delivery.target()
        }
    }

    /// 领取一个 step 的输入（从日志恢复的队列上领取，领取也落日志）。
    ///
    /// 照 DSH claim（inbox.ts:108-113）：先领全部 next-step，target=next-turn 时再领
    /// 一条 next-turn；claimed 通知带 owning turn。
    pub(crate) async fn claim_input(
        &self,
        target: InboxTarget,
        turn: u64,
    ) -> Result<Vec<Message>, AgentError> {
        let _gate = self.inbox_mutations.lock().await;
        let mut claimed = self
            .inbox_splice(InboxTarget::NextStep, 0, i64::MAX, Vec::new(), false)
            .await?;
        if target == InboxTarget::NextTurn {
            claimed.extend(
                self.inbox_splice(InboxTarget::NextTurn, 0, 1, Vec::new(), false)
                    .await?,
            );
        }
        for message in &claimed {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "事件订阅端未连接时丢弃副本；入队事实已落盘"
            )]
            let _ = self.events.send(AgentEvent::InboxClaimed {
                message: message.clone(),
                turn,
            });
        }
        Ok(claimed)
    }

    /// 取消：照 DSH clear 清空两侧还没领的队列（先 next-step、再 next-turn），
    /// 删除都落日志（removedCount + outcome=canceled）。页面读这条 splice 把被清的
    /// 字放回输入框；「保留 next-turn」的临时语义已撤回。
    pub(crate) async fn cancel(&self) -> Result<(), AgentError> {
        self.clear_user_inbox().await?;
        self.cancel_with(AbortCause::User);
        Ok(())
    }

    /// 照 DSH clear：只清用户自己发的排队消息；程序消息（任务报回、固定块等）留在队列，
    /// 之后照旧送到。连续区段各落一条 InboxSpliced（outcome=canceled）；从后往前删，
    /// 前面的下标不受影响。
    async fn clear_user_inbox(&self) -> Result<(), AgentError> {
        let _gate = self.inbox_mutations.lock().await;
        self.clear_user_inbox_locked().await
    }

    /// 调用方必须持有 `inbox_mutations`：判定和清队期间用户输入不能入队或领取。
    async fn clear_user_inbox_locked(&self) -> Result<(), AgentError> {
        for target in [InboxTarget::NextTurn, InboxTarget::NextStep] {
            let runs = {
                let inbox = self.inbox.lock().expect("agent 收件箱锁被毒化");
                inbox.user_message_runs(target)
            };
            for (start, len) in runs.into_iter().rev() {
                self.inbox_splice(target, start as i64, len as i64, Vec::new(), true)
                    .await?;
            }
        }
        Ok(())
    }

    /// 报告后保留宿主：后台命令结束只落事件，不投完成通知、不唤醒。
    pub(crate) fn set_background_only(&self) {
        self.background_only.store(true, Ordering::SeqCst);
    }

    pub(crate) fn is_background_only(&self) -> bool {
        self.background_only.load(Ordering::SeqCst)
    }

    /// 打收尾停标记：统一工具入口之后只放行 task_report。
    pub(crate) fn set_stop_after_report(&self) {
        self.stop_after_report.store(true, Ordering::SeqCst);
    }

    /// 这个会话有没有收尾停标记（服务在 turn 收尾时据此记 stopped）。
    pub(crate) fn stop_after_report_requested(&self) -> bool {
        self.stop_after_report.load(Ordering::SeqCst)
    }

    /// 取消当前一轮，不动输入队列（钩子取消用）；cause 写进 turn/end。
    pub(crate) fn cancel_with(&self, cause: AbortCause) {
        let mut state = self.state.lock().expect("agent 状态锁被毒化");
        state.wake_requested = false;
        if let Phase::Running {
            abort, cause: slot, ..
        } = &state.phase
        {
            *slot.lock().expect("agent 中断原因锁被毒化") = Some(cause);
            abort.store(true, Ordering::SeqCst);
            self.cancel_notify.notify_waiters();
            self.capabilities.cancel_questions();
        }
    }

    /// 取消当前一轮并杀掉这一轮起的命令；给同步入口用（不阻塞调用方）。
    pub(crate) fn cancel_with_and_kill(self: &Arc<Self>, cause: AbortCause, reason: &str) {
        let turn = self.current_or_last_turn();
        self.cancel_with(cause);
        let inner = Arc::clone(self);
        let reason = reason.to_owned();
        tokio::spawn(async move {
            inner.kill_turn(turn, &reason).await;
        });
    }

    /// 规范化 + 落日志 + 应用 + 发通知；调用方必须持有 `inbox_mutations` 锁。
    async fn inbox_splice(
        &self,
        target: InboxTarget,
        start: i64,
        delete_count: i64,
        inserted: Vec<Message>,
        discard_removed: bool,
    ) -> Result<Vec<Message>, AgentError> {
        let Some(splice) =
            self.prepare_inbox_splice(target, start, delete_count, inserted, discard_removed)?
        else {
            return Ok(Vec::new());
        };
        let before = self.append_committed(&[splice.event_kind()])?;
        self.finish_inbox_splice(splice, before).await
    }

    /// 受管发送的 splice：同步 append 前在同一个 `inbox_mutations` 锁内取得短许可。
    async fn inbox_splice_guarded<G>(
        &self,
        target: InboxTarget,
        start: i64,
        delete_count: i64,
        inserted: Vec<Message>,
        discard_removed: bool,
        acquire: impl FnOnce() -> Result<G, AgentError> + Send,
    ) -> Result<Vec<Message>, AgentError> {
        let Some(splice) =
            self.prepare_inbox_splice(target, start, delete_count, inserted, discard_removed)?
        else {
            return Ok(Vec::new());
        };
        let before = self.append_committed_guarded(&[splice.event_kind()], acquire)?;
        self.finish_inbox_splice(splice, before).await
    }

    fn prepare_inbox_splice(
        &self,
        target: InboxTarget,
        start: i64,
        delete_count: i64,
        inserted: Vec<Message>,
        discard_removed: bool,
    ) -> Result<Option<crate::inbox::Splice>, AgentError> {
        let splice = {
            let inbox = self.inbox.lock().expect("agent 收件箱锁被毒化");
            inbox.splice(target, start, delete_count, inserted, discard_removed)
        };
        if splice.is_empty() {
            return Ok(None);
        }
        // 重复 MessageId 的 splice 不落盘、不改内存（DSH inbox.ts:41-48；live 路径共用
        // resume 的同一查重逻辑，防止损坏的调用方把同一条消息插两遍）。
        self.inbox
            .lock()
            .expect("agent 收件箱锁被毒化")
            .validate(&splice)?;
        Ok(Some(splice))
    }

    async fn finish_inbox_splice(
        &self,
        splice: crate::inbox::Splice,
        before: usize,
    ) -> Result<Vec<Message>, AgentError> {
        let event = splice.event_kind();
        self.after_append(before, std::slice::from_ref(&event))
            .await?;
        self.apply_inbox_splice(&splice);
        Ok(splice.removed().to_vec())
    }

    fn apply_inbox_splice(&self, splice: &crate::inbox::Splice) {
        self.inbox
            .lock()
            .expect("agent 收件箱锁被毒化")
            .apply(splice);
        if splice.discard_removed() {
            for message in splice.removed() {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "事件订阅端未连接时丢弃副本；入队事实已落盘"
                )]
                let _ = self.events.send(AgentEvent::InboxDiscarded {
                    message: message.clone(),
                });
            }
        }
        for message in splice.inserted() {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "事件订阅端未连接时丢弃副本；入队事实已落盘"
            )]
            let _ = self.events.send(AgentEvent::InboxInserted {
                message: message.clone(),
            });
        }
    }

    /// inbox 变更入口：持 `inbox_mutations` 锁串行化（send / cancel / enqueue_context）。
    async fn inbox_mutation(
        &self,
        target: InboxTarget,
        start: i64,
        delete_count: i64,
        inserted: Vec<Message>,
        discard_removed: bool,
    ) -> Result<Vec<Message>, AgentError> {
        let _gate = self.inbox_mutations.lock().await;
        self.inbox_splice(target, start, delete_count, inserted, discard_removed)
            .await
    }

    /// 受管发送的 inbox 变更入口：先拿原 `inbox_mutations` 锁，再在同步提交栈上取许可。
    async fn inbox_mutation_guarded<G>(
        &self,
        target: InboxTarget,
        start: i64,
        delete_count: i64,
        inserted: Vec<Message>,
        discard_removed: bool,
        acquire: impl FnOnce() -> Result<G, AgentError> + Send,
    ) -> Result<Vec<Message>, AgentError> {
        let _gate = self.inbox_mutations.lock().await;
        self.inbox_splice_guarded(
            target,
            start,
            delete_count,
            inserted,
            discard_removed,
            acquire,
        )
        .await
    }

    /// 一次 step 的工具批之后推进重复链，命中阈值（3/5/8，照 DSH）返回一条提醒文本。
    /// todo_write 不跟踪（DSH 基础组合包默认排除）；每步最多一条提醒。
    /// 回答问题；question_id 必须匹配当前等待的问题且未答过。
    /// 答案照 DSH 形状（selected 选项标签 + 可选 custom 文本）。等待中的批由 hook
    /// 收尾；重启恢复的批整批答完后写 question/answered 并投递 DSH 的迟到回答消息。
    pub(crate) async fn answer(
        self: &Arc<Self>,
        question_id: &str,
        selected: Vec<String>,
        custom: Option<String>,
    ) -> bool {
        self.capabilities
            .answer(self.as_ref(), question_id, selected, custom)
            .await
    }

    /// 撤销一条待答问题（提问服务路径；恢复批的事件编排在 ask 能力里）。
    pub(crate) async fn cancel_question(&self, question_id: &str) -> bool {
        self.capabilities.cancel_question(self, question_id).await
    }

    /// 当前待答问题（含重启恢复）。
    pub(crate) fn pending_questions(&self) -> Vec<crate::Question> {
        self.capabilities.pending_questions()
    }

    /// 问题卡等待时用户直接发送 = 回答整批；返回是否确有等待中的批。
    /// message 是那条原消息（记成 user/message；旧入口传 None）。
    pub(crate) fn reply_questions_direct(
        &self,
        text: String,
        message: Option<model::Message>,
    ) -> bool {
        self.capabilities.reply_questions_direct(text, message)
    }

    /// jobs_capability 安装结算回调用（任务注册表在 tools 层）。
    pub(crate) fn job_session(&self) -> &Arc<ToolSessionState> {
        &self.tool_session
    }

    /// 停掉这个会话所有还在跑的后台任务（立即停照 DSH stop：连后台命令一起停）。
    ///
    /// 每个任务先请求取消再等进程退出；请求时打上 killedByModel 标记，结算不再投
    /// 完成通知——已经停下的会话不该因为收后台任务再开一轮。单个任务停不下来留警告，
    /// 不挡住其余任务。
    /// 驱动当前接领的轮号（可能是已接领、还没提交 TurnStart 的后继）；
    /// 空闲时是已提交 TurnStart 的最高轮。
    pub(crate) fn current_or_last_turn(&self) -> u64 {
        let state = self.state.lock().expect("agent 状态锁被毒化");
        match &state.phase {
            Phase::Running { turn, .. } => *turn,
            Phase::Idle => state.last_turn,
        }
    }

    /// 接纳点绑定原轮、按需清用户排队消息并请求取消；结算交回 `settle_turn_stop`。
    ///
    /// 清用户队列和接纳判定属于同一个 owner：先占住 inbox 变更口，再按 phase 的真实
    /// 当前轮判定；判定与清队期间新用户输入不能入队或领取，异步等待不会把清队切到
    /// 后继轮的输入上。控制最后才落（清理失败仍回原错误，且不会先置 abort）。
    pub(crate) async fn request_turn_stop(
        &self,
        target: crate::TurnStopTarget,
        queue: crate::TurnStopQueue,
        mode: crate::TurnStopMode,
    ) -> Result<crate::TurnStopAdmission, AgentError> {
        if !matches!(queue, crate::TurnStopQueue::ClearUserMessages) {
            return Ok(self.bind_turn_stop(target, mode));
        }
        let gate = self.inbox_mutations.lock().await;
        let plan = {
            let state = self.state.lock().expect("agent 状态锁被毒化");
            // 判定与状态快照同取：通知只做无锁原子发布，不在这里取 state 锁。
            let committed_turn = self.committed_turn.load(Ordering::SeqCst);
            plan_turn_stop(&state, committed_turn, target, mode)
        };
        if plan.clear_user_messages {
            self.clear_user_inbox_locked().await?;
        }
        let admission = {
            let mut state = self.state.lock().expect("agent 状态锁被毒化");
            let cancelling = apply_turn_stop(&mut state, &plan);
            crate::TurnStopAdmission {
                turn: plan.turn,
                accepted: cancelling,
                cancelling,
                running_at_admission: plan.running_at_admission,
            }
        };
        drop(gate);
        if admission.cancelling {
            self.cancel_notify.notify_waiters();
            self.capabilities.cancel_questions();
        }
        Ok(admission)
    }

    /// 在同一把状态锁里绑定目标并请求取消：页面带来的原轮已经变了就不拿后继轮顶替。
    fn bind_turn_stop(
        &self,
        target: crate::TurnStopTarget,
        mode: crate::TurnStopMode,
    ) -> crate::TurnStopAdmission {
        let mut state = self.state.lock().expect("agent 状态锁被毒化");
        let committed_turn = self.committed_turn.load(Ordering::SeqCst);
        let plan = plan_turn_stop(&state, committed_turn, target, mode);
        let cancelling = apply_turn_stop(&mut state, &plan);
        let admission = crate::TurnStopAdmission {
            turn: plan.turn,
            accepted: cancelling,
            cancelling,
            running_at_admission: plan.running_at_admission,
        };
        drop(state);
        if cancelling {
            self.cancel_notify.notify_waiters();
            self.capabilities.cancel_questions();
        }
        admission
    }

    /// 有界等原轮结束记录和命令 owner 的正式结果。
    pub(crate) async fn settle_turn_stop(
        &self,
        admission: crate::TurnStopAdmission,
        jobs_reason: &str,
    ) -> crate::TurnStopResult {
        let Some(turn) = admission.turn else {
            return crate::TurnStopResult {
                turn: None,
                conclusion: crate::TurnStopConclusion::NoTarget,
                jobs: Vec::new(),
                accepted: false,
                message: "没有可停的一轮。".to_owned(),
            };
        };
        let (end, jobs) = if admission.running_at_admission && !admission.cancelling {
            // 报告后保留后台：只停命令，不取消还在跑的这一轮；命令照旧立即发控制。
            tokio::join!(
                self.observed_turn_end(turn, admission.running_at_admission),
                self.stop_turn_jobs(turn, jobs_reason)
            )
        } else {
            let end = self
                .observed_turn_end(turn, admission.running_at_admission)
                .await;
            let jobs = self.stop_turn_jobs(turn, jobs_reason).await;
            (end, jobs)
        };
        let end_committed = end.is_some();
        let conclusion = if !end_committed || jobs.problematic() {
            crate::TurnStopConclusion::Unconfirmed
        } else if admission.cancelling && end.as_ref().is_some_and(is_user_abort) {
            crate::TurnStopConclusion::Stopped
        } else {
            crate::TurnStopConclusion::TurnEnded
        };
        let message = turn_stop_message(turn, conclusion, &jobs, end_committed);
        let accepted = admission.cancelling || jobs.attempted();
        crate::TurnStopResult {
            turn: Some(turn),
            conclusion,
            jobs: jobs.into_results(),
            accepted,
            message,
        }
    }

    /// 原轮结束记录是否已成功提交；事实只从会话日志读。
    fn committed_turn_end(&self, turn: u64) -> Option<session::TurnEndReason> {
        let store = self.store.lock().expect("agent 会话锁被毒化");
        store
            .events()
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                session::EventKind::TurnEnd {
                    turn: ended,
                    reason,
                } if *ended == turn => Some(reason.clone()),
                _ => None,
            })
    }

    /// 有界等原轮结束记录提交；结束靠提交完成通知和日志事实，不按间隔查。
    async fn observed_turn_end(
        &self,
        turn: u64,
        running_at_admission: bool,
    ) -> Option<session::TurnEndReason> {
        if let Some(reason) = self.committed_turn_end(turn) {
            return Some(reason);
        }
        if !running_at_admission {
            return None;
        }
        let deadline = tokio::time::Instant::now() + TURN_STOP_END_TIMEOUT;
        loop {
            let notified = self.turn_settled.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(reason) = self.committed_turn_end(turn) {
                return Some(reason);
            }
            let current = {
                let state = self.state.lock().expect("agent 状态锁被毒化");
                match &state.phase {
                    Phase::Running { turn: current, .. } => Some(*current),
                    Phase::Idle => None,
                }
            };
            // 后继轮已接领/开跑，或驱动已空闲：原轮的结束追加已经返回；日志里
            // 没有就是没提交。空闲时不会再出现原轮的结束记录（预留在 phase.turn
            // 上的轮要么已开始，要么在 Idle 前撤回了接领）。
            let done = current.is_none_or(|current| current > turn);
            if done {
                return None;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return None;
            }
        }
    }

    /// 原 job owner 观察并停止这一轮的作业；范围只用原 owner 的正面观察。
    async fn stop_turn_jobs(&self, turn: u64, reason: &str) -> TurnObservedJobs {
        let tasks = self.tool_session.tasks();
        match tasks.turn_job_scope(turn) {
            tools::TurnJobScope::NoRunning => TurnObservedJobs::NoJobs,
            tools::TurnJobScope::Running(ids) => {
                let mut results = Vec::with_capacity(ids.len());
                let mut confirmed = true;
                for id in ids {
                    match tasks.request_kill(&id, Some(reason.to_owned()), true) {
                        Ok(true) => match tasks.await_termination(&id, tools::KILL_GRACE).await {
                            Ok(termination) => {
                                let outcome = termination.stop_outcome();
                                if outcome != tools::JobStopOutcome::Terminated {
                                    confirmed = false;
                                }
                                results.push(job_result(id, outcome));
                            }
                            Err(_) => {
                                confirmed = false;
                                results.push(unconfirmed_job(id));
                            }
                        },
                        // 请求前已经结算：读同一作业的原 owner 正式结果，不另存副本。
                        Ok(false) => match tasks.job_termination(&id) {
                            Ok(termination) => {
                                let outcome = termination.stop_outcome();
                                if outcome != tools::JobStopOutcome::Terminated {
                                    confirmed = false;
                                }
                                results.push(job_result(id, outcome));
                            }
                            Err(_) => {
                                confirmed = false;
                                results.push(unconfirmed_job(id));
                            }
                        },
                        Err(_) => {
                            confirmed = false;
                            results.push(unconfirmed_job(id));
                        }
                    }
                }
                // 原 owner 再核一次：还有在跑的同轮作业就不能算确认。
                // 这些作业是 owner 在最终范围里正面看到的，未确认数和 jobs 要对上；
                // 先前已记结果的同 id 也按 owner 的最终观察改成未确认。
                if let tools::TurnJobScope::Running(remain) = tasks.turn_job_scope(turn) {
                    for id in remain {
                        match results.iter_mut().find(|result| result.id == id) {
                            Some(result) => {
                                result.outcome = crate::TurnStopJobOutcome::Unconfirmed;
                            }
                            None => results.push(unconfirmed_job(id)),
                        }
                    }
                    confirmed = false;
                }
                if confirmed {
                    TurnObservedJobs::Stopped(results)
                } else {
                    TurnObservedJobs::Unconfirmed(results)
                }
            }
        }
    }

    /// 某轮还有后台命令在跑时返回它的轮号。
    pub(crate) fn background_turn(&self) -> Option<u64> {
        self.tool_session.tasks().running_turn()
    }

    /// 某一轮还在跑的后台命令标签。
    pub(crate) fn background_labels(&self, turn: u64) -> Vec<String> {
        self.tool_session.tasks().running_labels(turn)
    }

    /// 杀掉某一轮起的后台命令（含进程组），标记 killedByModel 抑制完成通知。
    /// 返回每个已选 job 的身份与正式收束结果。
    pub(crate) async fn kill_turn(
        &self,
        turn: u64,
        reason: &str,
    ) -> Vec<(String, tools::JobStopOutcome)> {
        self.tool_session
            .tasks()
            .kill_turn(turn, Some(reason.to_owned()))
            .await
    }

    /// 任务结束/停下时收进程组漏掉的 Setsid 后代（照 Bun 的跟踪）；返回收掉的和没收掉的。
    pub(crate) fn reap_background_processes(
        &self,
        scope: tools::OrphanScope,
    ) -> tools::OrphanSweep {
        self.job_session().tasks().reap_orphans(scope)
    }

    /// 运维事件接点：有收不掉的进程时回调（ops 在那里写事件）。
    pub(crate) fn set_on_orphans(&self, callback: tools::OrphanCallback) {
        self.job_session().tasks().set_on_orphans(callback);
    }

    pub(crate) async fn stop_background_jobs(
        &self,
        reason: &str,
    ) -> Vec<(String, tools::JobStopOutcome)> {
        let tasks = self.job_session().tasks();
        let running: Vec<String> = tasks
            .list()
            .into_iter()
            .filter(|job| !job.status.is_terminal())
            .map(|job| job.id)
            .collect();
        let mut outcomes = Vec::new();
        for id in running {
            let outcome = match tasks.request_kill(&id, Some(reason.to_owned()), true) {
                Ok(_) => match tasks.await_termination(&id, tools::KILL_GRACE).await {
                    Ok(termination) => termination.stop_outcome(),
                    Err(error) => {
                        warn(format!(
                            "[jobs] failed to stop background job {id}: {}",
                            error.message
                        ));
                        tools::JobStopOutcome::Unconfirmed
                    }
                },
                Err(error) => {
                    warn(format!(
                        "[jobs] failed to request stop for job {id}: {}",
                        error.message
                    ));
                    tools::JobStopOutcome::Unconfirmed
                }
            };
            outcomes.push((id, outcome));
        }
        outcomes
    }

    /// 结算回调回到 runtime 上下文后唤醒驱动。
    pub(crate) fn wake(self: &Arc<Self>) {
        self.wake_driver();
    }
    /// 这一轮开始前按当前目录+覆盖解析；读 Keyring 在拿状态锁之前做。
    ///
    /// 窗口、输出上限、推理类型和档位表都在这里定；发送侧只读冻结的那一份。
    pub(crate) fn resolve_turn_resolution(&self) -> Option<model::resolve::ModelResolution> {
        self.model_resolver
            .as_ref()
            .map(|resolver| resolver(&self.model.planned_model()))
    }

    /// 冻结本轮模型/档/窗口/解析；调用方先 resolve_turn_resolution，再在状态锁里调它。
    pub(crate) fn freeze_turn(&self, resolution: Option<model::resolve::ModelResolution>) {
        if let Some(resolution) = resolution.as_ref() {
            self.model
                .set_context_window(resolution.context_window.value);
        }
        self.model.set_turn_resolution(resolution.clone());
        if let Ok(mut current) = self.turn_resolution.lock() {
            *current = resolution;
        }
        self.model.begin_turn();
    }

    /// 下一步请求前重读设置解析；换模型/换档仍等下一轮（D26）。
    pub(crate) fn refresh_step_resolution(&self) {
        let Some(resolver) = self.model_resolver.as_ref() else {
            return;
        };
        let resolution = resolver(&self.model.current_model());
        self.model.refresh_step_resolution(resolution.clone());
        if let Ok(mut current) = self.turn_resolution.lock() {
            *current = Some(resolution);
        }
    }

    /// 本轮冻结的解析；输出上限按它算（没有注入解析时为空）。
    pub(crate) fn turn_resolution(&self) -> Option<model::resolve::ModelResolution> {
        self.turn_resolution
            .lock()
            .ok()
            .and_then(|current| current.clone())
    }

    /// 在已提交的最高轮之后接领下一轮；调用方持有 state 锁。
    ///
    /// 只预留轮号和新的 abort/cause，不推进 last_turn：TurnStart 提交成功后
    /// 才把 last_turn 追平。预留窗口里的无目标取消仍落在这一份 Arc 上。
    /// 先冻结模型让外面看到 running 时有值；真正的窗口解析在 run_turn 里做一次。
    fn reserve_next_turn(&self, state: &mut RunState) {
        let turn = state.last_turn + 1;
        self.freeze_turn(None);
        state.phase = Phase::Running {
            abort: Arc::new(AtomicBool::new(false)),
            cause: Arc::new(Mutex::new(None)),
            turn,
        };
    }

    /// 起驱动或在 Running 时置 latch。
    ///
    /// 审计 known-weakness 3：收尾检查与 settle 快照之间来的 FollowUp/Steer
    /// 过去会被丢掉。Running 时无条件 latch，settle 看到 wake && pending 会重开驱动。
    fn wake_driver(self: &Arc<Self>) {
        let mut state = self.state.lock().expect("agent 状态锁被毒化");
        if matches!(&state.phase, Phase::Idle) {
            self.reserve_next_turn(&mut state);
            drop(state);
            tokio::spawn(kick(Arc::clone(self)));
        } else {
            state.wake_requested = true;
        }
    }

    pub(crate) async fn idle(&self) {
        loop {
            let notified = self.idle_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if matches!(
                &self.state.lock().expect("agent 状态锁被毒化").phase,
                Phase::Idle
            ) {
                return;
            }
            notified.await;
        }
    }

    /// 写日志并派发 SessionEvent 挂点（日志先落盘，钩子随后执行；
    /// 钩子返回 Err 时日志已提交，调用方按错误收尾）。
    pub(crate) async fn append(&self, kinds: &[EventKind]) -> Result<(), AgentError> {
        let before = self.append_committed(kinds)?;
        self.after_append(before, kinds).await
    }

    /// 同步提交一段日志，返回提交前的事件数量；不广播、不跑钩子。
    fn append_committed(&self, kinds: &[EventKind]) -> Result<usize, AgentError> {
        let mut store = self.store.lock().expect("agent 会话锁被毒化");
        let before = store.events().len();
        store.append(kinds)?;
        Ok(before)
    }

    /// 同步提交一段日志，写入并 `sync_data` 成功之后、既有监控钩子之前，
    /// 调用本次调用显式传入的一次性通知；空追加和写/同步失败都不通知。
    ///
    /// 通知在 store 锁内执行，只能做无锁发布：不重入 store/state，不取其它锁，
    /// 不发广播。提交前的事件数量照旧返回给调用方的广播路径。
    fn append_committed_with_notice(
        &self,
        kinds: &[EventKind],
        notice: &dyn Fn(&[session::Event]),
    ) -> Result<usize, AgentError> {
        let mut store = self.store.lock().expect("agent 会话锁被毒化");
        let before = store.events().len();
        store.append_with_commit_notice(kinds, notice)?;
        Ok(before)
    }

    /// 受管发送的同步提交：短同步许可只活在这段栈上，`store.append` 返回后才释放。
    ///
    /// 不广播、不跑钩子；调用方必须已经在 `inbox_mutations` 异步锁内。
    fn append_committed_guarded<G>(
        &self,
        kinds: &[EventKind],
        acquire: impl FnOnce() -> Result<G, AgentError>,
    ) -> Result<usize, AgentError> {
        let permit = acquire()?;
        let before = {
            let mut store = self.store.lock().expect("agent 会话锁被毒化");
            let before = store.events().len();
            store.append(kinds)?;
            before
        };
        drop(permit);
        Ok(before)
    }

    /// 日志已同步提交后：先发布原广播，再按原顺序跑已有 SessionEvent hooks。
    async fn after_append(&self, before: usize, kinds: &[EventKind]) -> Result<(), AgentError> {
        self.publish_appended_session_events(before);
        for kind in kinds {
            self.capabilities
                .dispatch(&HookEvent::SessionEvent {
                    host: self,
                    event: kind,
                })
                .await?;
        }
        Ok(())
    }

    /// 把 [before] 之后新落的日志事件广播到服务事件面（seq/type/data 都来自日志事实）。
    ///
    /// 订阅者落后由容量兜底（Lagged 时按 DSH 的 follow 语义重新跟随，见服务事件面的跟随语义。
    fn publish_appended_session_events(&self, before: usize) {
        let store = self.store.lock().expect("agent 会话锁被毒化");
        let events = store.events();
        for event in events.iter().skip(before.min(events.len())) {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "服务事件面没有订阅者时广播失败；日志事实已持久化"
            )]
            let _ = self.session_events.send(event.clone());
        }
    }

    /// 服务事件面的订阅端（服务宿主转发给载体）。
    pub(crate) fn subscribe_session_events(&self) -> broadcast::Receiver<session::Event> {
        self.session_events.subscribe()
    }

    /// 被动状态用的运行态（有正在跑的轮次）。
    pub(crate) fn is_running(&self) -> bool {
        matches!(
            self.state.lock().expect("agent 状态锁被毒化").phase,
            Phase::Running { .. }
        )
    }

    /// 在飞请求起点；只在模型请求发出到这一 Attempt 结束之间是 Some。
    pub(crate) fn in_flight_request_at(&self) -> Option<u64> {
        *self.in_flight_request_at.lock().expect("在飞请求锁被毒化")
    }

    pub(crate) fn set_in_flight_request_at(&self, at: u64) {
        *self.in_flight_request_at.lock().expect("在飞请求锁被毒化") = Some(at);
    }

    pub(crate) fn clear_in_flight_request_at(&self) {
        *self.in_flight_request_at.lock().expect("在飞请求锁被毒化") = None;
    }

    /// 手动压缩是否在飞（收尾结果读原生命周期状态，不等待）。
    pub(crate) fn manual_compaction_in_flight(&self) -> bool {
        self.capabilities.manual_compaction_in_flight()
    }

    /// 手动 /compact：入口在 compaction 能力，driver 只派发（DoD1）。
    pub(crate) async fn compact_manual(
        self: &Arc<Self>,
        source_command_id: Option<String>,
    ) -> Result<Option<crate::CompactionOutcome>, AgentError> {
        self.capabilities
            .compact_manual(self.as_ref(), source_command_id)
            .await
    }
}

/// 页面「已用」和压缩触发共用的一个量：最近一次请求的 provider 输入 token；
/// 压缩成功后取 compaction/summary 里压缩后的 context.used（只认成功的 end）。
/// 没有可用用量时 None——压缩触发退回字符估算（照 DSH token meter：用量和请求
/// 对得上就用用量，否则重估）。
pub(crate) fn latest_context_used(events: &[session::Event]) -> Option<u64> {
    for (index, event) in events.iter().enumerate().rev() {
        match &event.kind {
            EventKind::AssistantMessage { usage, .. } => {
                return usage.as_ref().map(model::Usage::context_tokens);
            }
            EventKind::CompactionSummary {
                compaction_id,
                context: Some(parts),
                ..
            } => {
                let ended = events[index + 1..].iter().any(|later| {
                    matches!(
                        &later.kind,
                        EventKind::CompactionEnd {
                            compaction_id: id,
                            error: None,
                            ..
                        } if id == compaction_id
                    )
                });
                if ended {
                    return parts.used;
                }
            }
            _ => {}
        }
    }
    None
}

/// 工具上下文使用的 cwd：无工作区 Kind 用配置里的中性 cwd，
/// 不继承旧会话日志里的仓库 cwd。
fn effective_cwd(config: &AgentConfig, store_cwd: &Path) -> PathBuf {
    if config.workspace_context {
        return store_cwd.to_path_buf();
    }
    config
        .cwd_override
        .clone()
        .unwrap_or_else(|| store_cwd.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::effective_cwd;
    use super::{Phase, RunState, TurnStopPlan, apply_turn_stop};
    use crate::AgentConfig;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    #[test]
    fn kind_ignores_legacy_repo_cwd() {
        let home = PathBuf::from("/tmp/kind-home");
        let repo = Path::new("/tmp/old-repo");
        let config = AgentConfig {
            workspace_context: false,
            cwd_override: Some(home.clone()),
            ..AgentConfig::default()
        };
        assert_eq!(effective_cwd(&config, repo), home);
    }

    #[test]
    fn task_agent_keeps_session_cwd() {
        let repo = Path::new("/tmp/task-worktree");
        let config = AgentConfig {
            workspace_context: true,
            cwd_override: Some(PathBuf::from("/tmp/kind-home")),
            ..AgentConfig::default()
        };
        assert_eq!(effective_cwd(&config, repo), repo);
    }

    /// 接纳判定后、异步清队完成前轮自然结束：clear 已按接纳时授权发生，
    /// apply 不能再把 abort 落到已结束的轮，也不能清掉后继的唤醒 latch。
    #[test]
    fn turn_stop_apply_rejects_a_turn_finished_during_async_clear() {
        let abort = Arc::new(AtomicBool::new(false));
        let cause = Arc::new(Mutex::new(None));
        let mut state = RunState {
            phase: Phase::Running {
                abort: Arc::clone(&abort),
                cause: Arc::clone(&cause),
                turn: 2,
            },
            wake_requested: true,
            last_turn: 2,
            ended_turn: Some(2),
        };
        let plan = TurnStopPlan {
            turn: Some(2),
            requested_cancel: true,
            running_at_admission: true,
            clear_user_messages: true,
            abort: Some(Arc::clone(&abort)),
            cause: Some(Arc::clone(&cause)),
            expected_turn: Some(2),
        };
        assert!(!apply_turn_stop(&mut state, &plan), "结束后的轮不再落控制");
        assert!(!abort.load(Ordering::SeqCst), "不置 abort");
        assert!(state.wake_requested, "不清后继唤醒 latch");
    }
}

/// 驱动任务：连续跑若干轮，直到收件箱里没有会唤醒的输入。
mod helpers;
mod retry;
mod step;
mod turn;

use turn::*;

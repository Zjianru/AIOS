//! 后台任务注册表：进程内、按会话隔离（照 DSH jobs/jobs-local 与 jobs/tool-jobs 的最小语义）。
//!
//! 每个任务是独立的 bash 子进程：stdout/stderr 由线程流式收集（内存保留尾部 + 完整流落
//! <data-dir>/jobs/session-<id>/<job>.{out,err}）。照 DSH
//! - id 是 `<kind>-<16 位小写十六进制 uuid>`（jobs/jobs/README.zh.md:32）；
//! - 注册/结算各通知一次生命周期回调（agent 写 job/registered、job/settled 会话事件）；
//! - 模型读输出按游标推进（DSH registry read），重复读不重复返回；
//! - 结算额外通知一次"完成通知"回调（await/first-delivery 语义，DSH tool-jobs 的 settled 投递）。

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::CommandSandbox;
use crate::ToolContext;
use crate::ToolFailure;
use crate::orphans::{OrphanCallback, OrphanRegistry, OrphanScope, OrphanSweep};
use crate::session::SpillStore;
use crate::spill::SpillFile;
use tokio::sync::Notify;

/// 同一会话同时运行的后台任务上限（照 DSH jobs-local 的并发约束；AIOS 先取 10）。
pub const MAX_RUNNING_JOBS: usize = 10;
/// 每个流在内存在保留的尾部字节数（照 DSH jobs-local retainBytes 默认 262,144）。
pub const RETAIN_BYTES: usize = 262_144;
/// 结算后每个流保留的尾部字节数（照 DSH jobs-local settledRetainBytes 默认 16,384）；
/// 模型游标尚未消费的字节优先保留，首次终态读之后才裁到这个上限。
pub const SETTLED_RETAIN_BYTES: usize = 16 * 1024;
/// job_output/job_kill 等待结算的上限（毫秒）。
pub const MAX_WAIT_MS: u64 = 600_000;
/// 前台流式 spill 的单流上限（照 DSH bash-local maxSpillBytes 64 MiB）。
pub const MAX_SPILL_BYTES: usize = 64 * 1024 * 1024;
/// 结束任务的 SIGTERM→SIGKILL grace（照 DSH bash-local graceMs 默认 3s）。
pub const KILL_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

/// 任务状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Completed,
    Failed,
    Killed,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Killed => "killed",
        }
    }

    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
    }
}

/// 收束动作的正式结果：绑定同一工作身份（job id）的终态或明确未确认。
#[derive(Debug, Clone)]
pub enum JobTermination {
    /// 真实结束：结算线程从 `child.wait()` 得到退出状态，`status` 是终态。
    Terminated(JobRead),
    /// 未确认：仍在活动、`reaped` 未结算，或结算观察失败（wait 出错）；不能证明真正结束。
    Unconfirmed(JobRead),
}

impl JobTermination {
    pub fn read(&self) -> &JobRead {
        match self {
            Self::Terminated(read) | Self::Unconfirmed(read) => read,
        }
    }

    pub fn into_read(self) -> JobRead {
        match self {
            Self::Terminated(read) | Self::Unconfirmed(read) => read,
        }
    }

    pub fn is_terminated(&self) -> bool {
        matches!(self, Self::Terminated(_))
    }

    /// 归到停止结果的分类；不携带输出快照，由调用方保留 job id。
    pub fn stop_outcome(self) -> JobStopOutcome {
        match self {
            Self::Terminated(_) => JobStopOutcome::Terminated,
            Self::Unconfirmed(_) => JobStopOutcome::Unconfirmed,
        }
    }
}

/// 一次停止请求后，一个已选 job 的正式结果；job id 由调用方的结果键保留。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStopOutcome {
    /// 原 job owner 从成功 wait 确认进程已结束。
    Terminated,
    /// 未确认：记录读不出、仍在活动或观察失败。
    Unconfirmed,
}

/// 一轮停止时原 job owner 的范围观察。
///
/// 只有 `NoRunning` 是正面确认「这一轮没有在跑的作业」；调用方不能把空的作业列表
/// 或空的在跑表当成同一件事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnJobScope {
    /// 原 job owner 在同一把登记表锁里正面读到这一轮没有在跑的作业。
    NoRunning,
    /// 这一轮还有这些在跑的作业（原 job 键）。
    Running(Vec<String>),
}

/// 注册回调（agent 用它写 job/registered 会话事件；照 DSH jobs-local 的 recordSessionEvent）。
pub type JobRegisteredCallback = Arc<dyn Fn(&JobRegistered) + Send + Sync>;
/// 结算回调（agent 用它写 job/settled 会话事件；每次结算恰一次，与 await/通知无关）。
pub type JobSettledCallback = Arc<dyn Fn(&JobSettled) + Send + Sync>;
/// 完成通知回调（模型可见投递；照 DSH tool-jobs 的 settled 投递：awaited / 已送过的不再发）。
pub type JobNotifyCallback = Arc<dyn Fn(&JobSettled) + Send + Sync>;

/// 任务对外投影。
#[derive(Debug, Clone)]
pub struct JobView {
    pub id: String,
    pub kind: &'static str,
    pub label: String,
    pub status: JobStatus,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub started_at: u64,
    pub finished_at: Option<u64>,
    pub detail: Option<String>,
}

/// ops state：ops state 用的在跑子进程（只读内存快照）。
#[derive(Debug, Clone)]
pub struct RunningJob {
    pub id: String,
    pub kind: &'static str,
    /// 命令首行（job label）。
    pub command: String,
    /// 进程组 id。
    pub pid: u32,
    pub started_at: u64,
    pub turn: u64,
}

/// 读一次任务输出（非消耗式快照）。
#[derive(Debug, Clone)]
pub struct JobRead {
    pub view: JobView,
    pub stdout: String,
    pub stderr: String,
    pub stdout_dropped: bool,
    pub stderr_dropped: bool,
    pub stdout_path: PathBuf,
    pub stderr_path: PathBuf,
    pub stdout_spill: Option<PathBuf>,
    pub stderr_spill: Option<PathBuf>,
}

/// 创建 job 的工具调用（DSH jobs 的 JobToolCall：嵌套调用保留根调用 id）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobToolCall {
    pub call_id: String,
    pub root_call_id: String,
}

/// 启动一个后台任务的输入。
pub struct JobSpec {
    pub command: String,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub label: String,
    /// 通过工具创建时带上（DSH job/registered 的 toolCall）。
    pub tool_call: Option<JobToolCall>,
    /// 这条命令是哪一轮起的；停止时按轮杀。
    pub turn: u64,
    /// 命令沙箱（D197）；None = 不套（Kind、CLI、测试）。
    pub sandbox: Option<CommandSandbox>,
}

/// job 注册时刻的生命周期记录（DSH job/registered 的 data）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRegistered {
    pub id: String,
    pub owner: Option<String>,
    pub kind: &'static str,
    pub label: String,
    pub started_at: u64,
    pub tool_call: Option<JobToolCall>,
}

/// 结算原因（DSH JobSettleCause）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobCause {
    Producer,
    Kill,
    Teardown,
}

impl JobCause {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Producer => "producer",
            Self::Kill => "kill",
            Self::Teardown => "teardown",
        }
    }
}

/// job 结算时刻的生命周期记录（DSH job/settled 的 data）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobSettled {
    pub id: String,
    pub owner: Option<String>,
    pub kind: &'static str,
    pub label: String,
    pub started_at: u64,
    pub tool_call: Option<JobToolCall>,
    pub finished_at: u64,
    pub status: JobStatus,
    pub cause: JobCause,
    pub producer_reported: bool,
    pub detail: Option<String>,
}

/// 模型游标读的结果（DSH registry read：只返回上次读之后的新输出）。
#[derive(Debug, Clone)]
pub struct JobOutputRead {
    pub view: JobView,
    pub stdout: String,
    pub stderr: String,
    pub lossy: bool,
    pub stdout_path: PathBuf,
    pub stderr_path: PathBuf,
    /// 输出文件建不出或写失败的原因；有值时模型可见的正文里会带一行提示。
    pub stdout_error: Option<String>,
    pub stderr_error: Option<String>,
}

/// 前台 bash 的流式 spill 目标（照 DSH subprocess spill：完整流边收边写）。
pub struct JobSpill {
    pub store: SpillStore,
    pub stdout_name: String,
    pub stderr_name: String,
}

struct JobState {
    status: JobStatus,
    exit_code: Option<i32>,
    signal: Option<i32>,
    started_at: u64,
    finished_at: Option<u64>,
    detail: Option<String>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_dropped: bool,
    stderr_dropped: bool,
    /// 输出文件建不出或写失败的原因；读线程只标记，读时进 JobOutputRead。
    stdout_error: Option<String>,
    stderr_error: Option<String>,
    kill_requested: bool,
    /// 结算线程已收走子进程；kill 看到它就不再发信号（防 pid 复用）。
    reaped: bool,
    /// 结算线程从 `child.wait()` 拿到退出状态；wait 出错时结算的 Failed 不算结束证据。
    end_observed: bool,
    /// 前台 bash 在 start 时标记：结算时不再发完成通知（照 DSH awaited）。
    awaited: bool,
    /// 完成通知已发出（或已补发）；保证最多一次。
    notified: bool,
    /// 前台 spill 文件的 locator（未开 spill 或超过整流体上限时为 None）。
    stdout_spill: Option<PathBuf>,
    stderr_spill: Option<PathBuf>,
    /// 绝对总字节数与模型游标（DSH read 语义：只返回上次读之后的新输出）。
    stdout_total: usize,
    stderr_total: usize,
    read_stdout: usize,
    read_stderr: usize,
}

/// 原 job 生命周期里可等待的事实；都从同一 `JobState` 派生，不另存副本或事件。
#[derive(Clone, Copy)]
enum LifecycleFact {
    /// 结算线程已从 `child.wait()` 拿到结果；成功与否仍由结算后的 `end_observed` 区分。
    WaitRecorded,
    /// 两个输出流已收完，状态已写成终态。
    Settled,
}

fn lifecycle_holds(state: &JobState, fact: LifecycleFact) -> bool {
    match fact {
        LifecycleFact::WaitRecorded => state.reaped,
        LifecycleFact::Settled => state.status.is_terminal(),
    }
}

struct JobRecord {
    id: String,
    kind: &'static str,
    label: String,
    turn: u64,
    /// 进程组 id；启动时存下，信号不拿 child 锁。
    pid: u32,
    /// 结算线程拿走 Child 阻塞 wait；这里之后只剩 None。
    child: Mutex<Option<Child>>,
    /// 测试可观察的信号次数（Drop 兜底是否真的发了 SIGKILL）。
    kill_signals: Arc<std::sync::atomic::AtomicUsize>,
    state: Mutex<JobState>,
    cond: Condvar,
    /// 创建 job 的工具调用（job/registered、job/settled 用）。
    tool_call: Option<JobToolCall>,
    /// settle 线程唤醒异步等待者（wait_async 不阻塞 runtime）。
    notify: Notify,
    stdout_path: PathBuf,
    stderr_path: PathBuf,
}

/// 会话级后台任务注册表。
pub struct TaskRegistry {
    jobs: Mutex<HashMap<String, Arc<JobRecord>>>,
    root: Option<PathBuf>,
    session_id: Option<String>,
    on_registered: Mutex<Option<JobRegisteredCallback>>,
    on_settled: Mutex<Option<JobSettledCallback>>,
    on_notify: Mutex<Option<JobNotifyCallback>>,
    /// 注册时同步入队的 job/registered（driver 在 tool/result 提交前取走并落日志，
    /// 照 DSH registry.start 在工具执行内同步 session.append 的提交时点）。
    registered_pending: Mutex<Vec<JobRegistered>>,
    /// DSH tool-jobs 的 killedByModel 集合（跨层共享；判定在通知投递方，不进 session 事件）。
    killed_by_model: Mutex<HashSet<String>>,
    /// 每个 job 的子进程树（进程组之外的后代也记着）；任务结束/停下时收。
    orphans: OrphanRegistry,
}

impl std::fmt::Debug for TaskRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TaskRegistry")
            .finish_non_exhaustive()
    }
}

/// 进程退出/会话丢掉时的兜底：没收的子进程直接 SIGKILL 进程组，不等结算。
impl Drop for TaskRegistry {
    fn drop(&mut self) {
        let jobs = match self.jobs.lock() {
            Ok(jobs) => jobs,
            Err(poisoned) => poisoned.into_inner(),
        };
        for record in jobs.values() {
            let state = match record.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            if state.reaped {
                continue;
            }
            drop(state);
            Self::signal_group(record, "-KILL");
        }
        drop(jobs);
        // 进程组收不到的 setsid 后代再按跟踪收一遍；会话结束前全部收掉。
        let _ = self.orphans.reap_all();
    }
}

impl TaskRegistry {
    pub fn new(data_dir: &Path, session_id: &str) -> Self {
        let root = data_dir.join("jobs").join(format!("session-{session_id}"));
        // 旧 data-dir 里的 jobs 目录/文件可能是 0755/0644：启动时修正权限；
        // 旧输出文件保留为历史归档（新 job id 唯一，不会 append 到它们）。
        prepare_jobs_root(&root);
        Self {
            jobs: Mutex::new(HashMap::new()),
            root: Some(root),
            session_id: Some(session_id.to_owned()),
            on_registered: Mutex::new(None),
            on_settled: Mutex::new(None),
            on_notify: Mutex::new(None),
            registered_pending: Mutex::new(Vec::new()),
            killed_by_model: Mutex::new(HashSet::new()),
            orphans: OrphanRegistry::new(),
        }
    }

    /// T057：程序门不需要 ToolContext；root 直接作为 jobs/spill 目录。
    pub fn detached(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        prepare_jobs_root(&root);
        Self {
            jobs: Mutex::new(HashMap::new()),
            root: Some(root),
            session_id: None,
            on_registered: Mutex::new(None),
            on_settled: Mutex::new(None),
            on_notify: Mutex::new(None),
            registered_pending: Mutex::new(Vec::new()),
            killed_by_model: Mutex::new(HashSet::new()),
            orphans: OrphanRegistry::new(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.root.is_some()
    }

    /// ops state：现在还在跑的子进程（只读，不新加追踪）。
    pub fn running_jobs(&self) -> Vec<RunningJob> {
        let jobs = self.jobs.lock().expect("jobs 表锁被毒化");
        let mut running = Vec::new();
        for record in jobs.values() {
            let state = record.state.lock().expect("job 状态锁被毒化");
            if state.status != JobStatus::Running {
                continue;
            }
            running.push(RunningJob {
                id: record.id.clone(),
                kind: record.kind,
                command: record.label.clone(),
                pid: record.pid,
                started_at: state.started_at,
                turn: record.turn,
            });
        }
        running.sort_by_key(|job| job.started_at);
        running
    }

    pub fn set_on_registered(&self, callback: JobRegisteredCallback) {
        *self.on_registered.lock().expect("jobs 回调锁被毒化") = Some(callback);
    }

    pub fn set_on_settled(&self, callback: JobSettledCallback) {
        *self.on_settled.lock().expect("jobs 回调锁被毒化") = Some(callback);
    }

    pub fn set_on_notify(&self, callback: JobNotifyCallback) {
        *self.on_notify.lock().expect("jobs 回调锁被毒化") = Some(callback);
    }

    /// 任务结束/停下时收进程组漏掉的后代：Settled 只收已结束的 job（报告收尾），
    /// All 连还在跑的一起收（停下、退出）。收不掉的进 OrphanSweep 的 leftovers。
    pub fn reap_orphans(&self, scope: OrphanScope) -> OrphanSweep {
        let active: HashSet<String> = {
            let jobs = self.jobs.lock().expect("jobs 表锁被毒化");
            jobs.iter()
                .filter(|(_, record)| {
                    !record
                        .state
                        .lock()
                        .expect("job 状态锁被毒化")
                        .status
                        .is_terminal()
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        self.orphans.reap(scope, &active)
    }

    /// 运维事件接点：收进程的扫描结果交给回调（ops 接线用）。
    pub fn set_on_orphans(&self, callback: OrphanCallback) {
        self.orphans.set_on_orphans(callback);
    }

    /// 取走并清除标记（DSH 在结算事件处理时 `killedByModel.delete(id)`）。
    pub fn take_killed_by_model(&self, id: &str) -> bool {
        self.killed_by_model
            .lock()
            .expect("jobs killedByModel 锁被毒化")
            .remove(id)
    }

    /// 取走工具执行期间同步登记的 job/registered（driver 在提交 tool/result 前落日志）。
    pub fn take_registered_pending(&self) -> Vec<JobRegistered> {
        std::mem::take(
            &mut *self
                .registered_pending
                .lock()
                .expect("jobs registered 队列锁被毒化"),
        )
    }

    fn settled_callback(&self) -> Option<JobSettledCallback> {
        self.on_settled.lock().expect("jobs 回调锁被毒化").clone()
    }

    fn notify_callback(&self) -> Option<JobNotifyCallback> {
        self.on_notify.lock().expect("jobs 回调锁被毒化").clone()
    }

    fn registered_callback(&self) -> Option<JobRegisteredCallback> {
        self.on_registered
            .lock()
            .expect("jobs 回调锁被毒化")
            .clone()
    }

    /// 起一个后台任务，返回 job id。
    pub fn start(&self, spec: JobSpec, foreground: bool) -> Result<String, ToolFailure> {
        self.start_inner(spec, foreground, None, RETAIN_BYTES)
    }

    /// 前台 bash 用流式 spill。每个流内存只留 retain_bytes 尾部，完整流边收边写进
    /// <data-dir>/spill/session-<hash>/ 的 spill 文件（照 DSH subprocess collect + bash-local）。
    pub fn start_with_spill(
        &self,
        spec: JobSpec,
        foreground: bool,
        spill: JobSpill,
        retain_bytes: usize,
    ) -> Result<String, ToolFailure> {
        self.start_inner(spec, foreground, Some(spill), retain_bytes)
    }

    fn start_inner(
        &self,
        spec: JobSpec,
        foreground: bool,
        spill: Option<JobSpill>,
        retain_bytes: usize,
    ) -> Result<String, ToolFailure> {
        let Some(root) = &self.root else {
            return Err(ToolFailure::plain(
                "background jobs are unavailable in this tool context",
            ));
        };
        let running = self
            .jobs
            .lock()
            .expect("jobs 表锁被毒化")
            .values()
            .filter(|job| {
                !job.state
                    .lock()
                    .expect("job 状态锁被毒化")
                    .status
                    .is_terminal()
            })
            .count();
        if running >= MAX_RUNNING_JOBS {
            return Err(ToolFailure::plain(format!(
                "cannot start background job: {MAX_RUNNING_JOBS} jobs already running"
            )));
        }
        crate::spill::create_private_dir(root).map_err(|error| {
            ToolFailure::plain(format!(
                "cannot create jobs directory {}: {error}",
                root.display()
            ))
        })?;
        let id = format!("bash-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
        let stdout_path = root.join(format!("{id}.out"));
        let stderr_path = root.join(format!("{id}.err"));
        let mut process = match &spec.sandbox {
            Some(sandbox) => sandbox.command("/bin/bash"),
            None => Command::new("bash"),
        };
        process
            .arg("-c")
            .arg(&spec.command)
            .current_dir(&spec.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // 子进程自成一个进程组，SIGTERM/SIGKILL 能连子孙一起收（照 DSH subprocess 的 range kill）。
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            process.process_group(0);
        }
        process.env_clear();
        for (key, value) in &spec.env {
            process.env(key, value);
        }
        // D199：TMPDIR 和包缓存指进任务自己的临时目录。
        if let Some(sandbox) = &spec.sandbox {
            sandbox.prepare(&mut process);
        }
        let mut child = process.spawn().map_err(|error| {
            ToolFailure::plain(format!(
                "cannot run bash in {}: {error}",
                spec.cwd.display()
            ))
        })?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let (stdout_spill, stderr_spill) = match &spill {
            Some(target) => (
                SpillFile::create(&target.store, &target.stdout_name, MAX_SPILL_BYTES).ok(),
                SpillFile::create(&target.store, &target.stderr_name, MAX_SPILL_BYTES).ok(),
            ),
            None => (None, None),
        };
        let child_pid = child.id();
        let record = Arc::new(JobRecord {
            id: id.clone(),
            kind: "bash",
            label: spec.label,
            turn: spec.turn,
            pid: child_pid,
            child: Mutex::new(Some(child)),
            kill_signals: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            state: Mutex::new(JobState {
                status: JobStatus::Running,
                exit_code: None,
                signal: None,
                started_at: now_millis(),
                finished_at: None,
                detail: None,
                stdout: Vec::new(),
                stderr: Vec::new(),
                stdout_dropped: false,
                stderr_dropped: false,
                stdout_error: None,
                stderr_error: None,
                kill_requested: false,
                reaped: false,
                end_observed: false,
                awaited: foreground,
                notified: false,
                stdout_spill: None,
                stderr_spill: None,
                stdout_total: 0,
                stderr_total: 0,
                read_stdout: 0,
                read_stderr: 0,
            }),
            cond: Condvar::new(),
            tool_call: spec.tool_call.clone(),
            notify: Notify::new(),
            stdout_path: stdout_path.clone(),
            stderr_path: stderr_path.clone(),
        });
        self.jobs
            .lock()
            .expect("jobs 表锁被毒化")
            .insert(id.clone(), Arc::clone(&record));
        // 跟踪紧跟 spawn：要在根退出前读到它的 uniqueid，才能把 setsid 出去的后代也找回来。
        self.orphans.register(&id, child_pid);
        let registered = {
            let state = record.state.lock().expect("job 状态锁被毒化");
            JobRegistered {
                id: id.clone(),
                owner: self.session_id.clone(),
                kind: record.kind,
                label: record.label.clone(),
                started_at: state.started_at,
                tool_call: spec.tool_call.clone(),
            }
        };
        // 先同步入队（driver 在 tool/result 提交前取走落日志，照 DSH
        // registry.start 在工具执行内同步 session.append 的时点），再通知订阅回调。
        self.registered_pending
            .lock()
            .expect("jobs registered 队列锁被毒化")
            .push(registered.clone());
        if let Some(callback) = self.registered_callback() {
            callback(&registered);
        }

        let (sender, receiver) = std::sync::mpsc::channel::<ReaderDone>();
        spawn_reader(
            stdout,
            Arc::clone(&record),
            true,
            sender.clone(),
            stdout_spill,
            retain_bytes,
        );
        spawn_reader(
            stderr,
            Arc::clone(&record),
            false,
            sender,
            stderr_spill,
            retain_bytes,
        );
        let settled_callback = self.settled_callback();
        let notify_callback = self.notify_callback();
        let owner = self.session_id.clone();
        let tool_call = spec.tool_call.clone();
        let monitored = Arc::clone(&record);
        std::thread::spawn(move || {
            // Child 由结算线程独占，阻塞 wait 一次拿到退出；不拿锁、不 5ms 轮询。
            let mut child = monitored
                .child
                .lock()
                .expect("job 子进程锁被毒化")
                .take()
                .expect("结算线程只起一次");
            let waited = child.wait();
            let end_observed = waited.is_ok();
            // 先在同一把状态锁里标「已收」，kill 看到这个标记就不再发信号（防 pid 复用）。
            {
                monitored.state.lock().expect("job 状态锁被毒化").reaped = true;
            }
            // 发布原状态变化：wait 已有结果，但输出与结算仍可能未完成；
            // 订阅者仍在同一状态锁里复查，通知只作唤醒。
            monitored.notify.notify_waiters();
            // 两个读线程都结束（完整流已落盘/spill）后再结算。
            let mut spills: [Option<PathBuf>; 2] = [None, None];
            for _ in 0..2 {
                match receiver.recv() {
                    Ok(done) => {
                        spills[usize::from(!done.is_stdout)] =
                            done.spill.map(|saved| saved.locator);
                    }
                    Err(_) => break,
                }
            }
            let (mut status, mut exit_code, mut signal) = (JobStatus::Failed, None, None);
            if let Ok(exit) = waited {
                let classified = classify(exit);
                status = classified.0;
                exit_code = classified.1;
                signal = classified.2;
            }
            let (settled, should_notify) = {
                let mut state = monitored.state.lock().expect("job 状态锁被毒化");
                state.status = status;
                state.exit_code = exit_code;
                state.signal = signal;
                state.finished_at = Some(now_millis());
                state.end_observed = end_observed;
                state.stdout_spill = spills[0].take();
                state.stderr_spill = spills[1].take();
                // DSH jobs-local settle：producer 事实在前（exit code / signal），killed 结算再追加
                // kill reason；已结算出正常状态的任务保留 producer 事实（reason 描述的是没落地的 kill）。
                let producer_detail = if status == JobStatus::Killed {
                    signal.map_or_else(
                        || "killed before exit".to_owned(),
                        |signal| format!("signal: {}", signal_name(signal)),
                    )
                } else {
                    format!("exit code: {}", exit_code.unwrap_or(0))
                };
                let detail = match (status, state.detail.take()) {
                    (JobStatus::Killed, Some(reason)) => {
                        format!("{producer_detail}; {reason}")
                    }
                    _ => producer_detail,
                };
                state.detail = Some(detail.clone());
                trim_settled_streams(&mut state);
                let settled = JobSettled {
                    id: monitored.id.clone(),
                    owner: owner.clone(),
                    kind: monitored.kind,
                    label: monitored.label.clone(),
                    started_at: state.started_at,
                    tool_call: tool_call.clone(),
                    finished_at: state.finished_at.unwrap_or_else(now_millis),
                    status,
                    // DSH jobs-local：settleCause 由 kill 请求置位，结算时照抄（请求后自然完成仍是 kill）。
                    cause: if state.kill_requested {
                        JobCause::Kill
                    } else {
                        JobCause::Producer
                    },
                    producer_reported: true,
                    detail: Some(detail),
                };
                let should_notify = !state.awaited && !state.notified;
                if should_notify {
                    state.notified = true;
                }
                (settled, should_notify)
            };
            monitored.cond.notify_all();
            monitored.notify.notify_waiters();
            if let Some(callback) = &settled_callback {
                callback(&settled);
            }
            if should_notify && let Some(callback) = &notify_callback {
                callback(&settled);
            }
        });
        Ok(id)
    }

    /// 读一次输出快照；任务不存在返回错误。
    pub fn output(&self, id: &str) -> Result<JobRead, ToolFailure> {
        let record = self.record(id)?;
        Ok(read_of(&record))
    }

    /// 本会话全部任务，按启动时间排序。
    pub fn list(&self) -> Vec<JobView> {
        let jobs = self.jobs.lock().expect("jobs 表锁被毒化");
        let mut views: Vec<JobView> = jobs.values().map(|record| view_of(record)).collect();
        views.sort_by(|left, right| {
            left.started_at
                .cmp(&right.started_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        views
    }

    /// 等任务结算（最多 timeout）；到时未结算返回当前快照。
    pub fn wait(&self, id: &str, timeout: Duration) -> Result<JobRead, ToolFailure> {
        let record = self.record(id)?;
        let deadline = Instant::now() + timeout;
        let mut state = record.state.lock().expect("job 状态锁被毒化");
        while !state.status.is_terminal() {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let (next, _) = record
                .cond
                .wait_timeout(state, deadline - now)
                .expect("job 条件变量等待失败");
            state = next;
        }
        drop(state);
        Ok(read_of(&record))
    }

    /// 异步等结算（tokio Notify；不阻塞 runtime）。
    /// 与停止后的等待共用同一私有观察；只在已结算或原截止时间返回。
    pub async fn wait_async(&self, id: &str, timeout: Duration) -> Result<JobRead, ToolFailure> {
        let record = self.record(id)?;
        let deadline = tokio::time::Instant::now() + timeout;
        let _settled = Self::observe_lifecycle(&record, deadline, LifecycleFact::Settled).await;
        Ok(read_of(&record))
    }

    /// 私有生命周期观察：先登记原 `Notify`，再在同一状态锁读事实；
    /// 只在事实成立或到达原截止时间返回。普通异步等待与停止后的等待共用。
    /// 通知只作唤醒，事实始终从原 `JobState` 派生，不另存副本。
    async fn observe_lifecycle(
        record: &Arc<JobRecord>,
        deadline: tokio::time::Instant,
        fact: LifecycleFact,
    ) -> bool {
        loop {
            let notified = record.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let state = record.state.lock().expect("job 状态锁被毒化");
                if lifecycle_holds(&state, fact) {
                    return true;
                }
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return false;
            }
        }
    }

    /// 停止前同一快照：已结算或 owner 已记录 wait，都能直接回读正式结果（不再发信号）。
    fn lifecycle_direct_read(record: &Arc<JobRecord>) -> bool {
        let state = record.state.lock().expect("job 状态锁被毒化");
        lifecycle_holds(&state, LifecycleFact::Settled)
            || lifecycle_holds(&state, LifecycleFact::WaitRecorded)
    }

    /// 请求取消（DSH registry.kill 的同步前半）：已终态返回 false（already-finished），
    /// 否则置 kill_requested/detail 并返回 true（requested）。`by_model` 时在**同一个 state 锁内**
    /// 置 killedByModel 标记（DSH tool-jobs 在 `result === requested` 后 add）：标记必须早于
    /// 任何可能的结算回调可见，否则“请求后立刻自然完成”的窗口里会漏掉抑制。
    pub fn request_kill(
        &self,
        id: &str,
        reason: Option<String>,
        by_model: bool,
    ) -> Result<bool, ToolFailure> {
        let record = self.record(id)?;
        let mut state = record.state.lock().expect("job 状态锁被毒化");
        if state.status.is_terminal() {
            return Ok(false);
        }
        state.kill_requested = true;
        if let Some(reason) = reason {
            state.detail = Some(reason);
        }
        // 锁顺序固定 state → killed_by_model；settle 线程先拿 state 锁，故标记一定先于结算可见。
        if by_model {
            self.killed_by_model
                .lock()
                .expect("jobs killedByModel 锁被毒化")
                .insert(id.to_owned());
        }
        Ok(true)
    }

    /// 等任务结束（DSH kill 的异步后半）：先 SIGTERM，等 grace（默认 3s）仍不退再 SIGKILL；
    /// grace 期间读线程继续收输出，退出信号按进程实际终止信号记录。
    pub async fn await_termination(
        &self,
        id: &str,
        grace: Duration,
    ) -> Result<JobTermination, ToolFailure> {
        let record = self.record(id)?;
        if Self::lifecycle_direct_read(&record) {
            return Ok(termination_of(&record));
        }
        Self::signal_group(&record, "-TERM");
        if !Self::wait_terminal(&record, grace).await {
            Self::signal_group(&record, "-KILL");
            let _ = Self::wait_terminal(&record, Duration::from_secs(5)).await;
        }
        Ok(termination_of(&record))
    }

    /// 结束任务（请求取消 + 等终止的组合；旧入口保留，行为不变）。
    /// grace 期间读线程继续收输出，退出信号按进程实际终止信号记录。
    pub async fn terminate(
        &self,
        id: &str,
        reason: Option<String>,
        grace: Duration,
    ) -> Result<JobRead, ToolFailure> {
        if !self.request_kill(id, reason, false)? {
            let record = self.record(id)?;
            return Ok(read_of(&record));
        }
        Ok(self.await_termination(id, grace).await?.into_read())
    }

    /// 这个会话有没有还在跑的后台命令；有就返回它起的轮号。
    pub fn running_turn(&self) -> Option<u64> {
        let jobs = self.jobs.lock().expect("jobs 表锁被毒化");
        jobs.values()
            .filter(|record| {
                !record
                    .state
                    .lock()
                    .expect("job 状态锁被毒化")
                    .status
                    .is_terminal()
            })
            .map(|record| record.turn)
            .max()
    }

    /// 一轮停止的范围观察：在同一把登记表锁里读这一轮还在跑的作业。
    ///
    /// 返回 `NoRunning` 才是原 owner 对「0 个可停作业」的正面确认；只拿空的作业列表
    /// 或活动表推断不算。
    pub fn turn_job_scope(&self, turn: u64) -> TurnJobScope {
        let jobs = self.jobs.lock().expect("jobs 表锁被毒化");
        let ids: Vec<String> = jobs
            .values()
            .filter(|record| record.turn == turn)
            .filter(|record| {
                !record
                    .state
                    .lock()
                    .expect("job 状态锁被毒化")
                    .status
                    .is_terminal()
            })
            .map(|record| record.id.clone())
            .collect();
        if ids.is_empty() {
            TurnJobScope::NoRunning
        } else {
            TurnJobScope::Running(ids)
        }
    }

    /// 一个已登记作业的正式收束结果；只从原 `JobState` 读，不另存副本。
    pub fn job_termination(&self, id: &str) -> Result<JobTermination, ToolFailure> {
        let record = self.record(id)?;
        Ok(termination_of(&record))
    }

    /// 测试钩子：这个 job 收到的信号次数（Drop 兜底可观察）。
    #[doc(hidden)]
    pub fn kill_signal_counter(
        &self,
        id: &str,
    ) -> Result<Arc<std::sync::atomic::AtomicUsize>, ToolFailure> {
        Ok(Arc::clone(&self.record(id)?.kill_signals))
    }

    /// 测试钩子：结算线程是否已收走子进程（kill 不再发信号）。
    #[doc(hidden)]
    pub fn is_reaped(&self, id: &str) -> Result<bool, ToolFailure> {
        let record = self.record(id)?;
        Ok(record.state.lock().expect("job 状态锁被毒化").reaped)
    }

    /// 某一轮还在跑的后台命令标签（给「被停」说明用）。
    pub fn running_labels(&self, turn: u64) -> Vec<String> {
        let jobs = self.jobs.lock().expect("jobs 表锁被毒化");
        jobs.values()
            .filter(|record| record.turn == turn)
            .filter(|record| {
                !record
                    .state
                    .lock()
                    .expect("job 状态锁被毒化")
                    .status
                    .is_terminal()
            })
            .map(|record| record.label.clone())
            .collect()
    }

    /// 杀掉某一轮起的全部还在跑的后台命令；已收的不发信号。
    /// 返回每个已选 job 的身份与正式收束结果；找不到或等不到记录的 job 明确未确认。
    pub async fn kill_turn(
        &self,
        turn: u64,
        reason: Option<String>,
    ) -> Vec<(String, JobStopOutcome)> {
        let ids: Vec<String> = {
            let jobs = self.jobs.lock().expect("jobs 表锁被毒化");
            jobs.values()
                .filter(|record| record.turn == turn)
                .filter(|record| {
                    !record
                        .state
                        .lock()
                        .expect("job 状态锁被毒化")
                        .status
                        .is_terminal()
                })
                .map(|record| record.id.clone())
                .collect()
        };
        let mut outcomes = Vec::new();
        for id in ids {
            let outcome = match self.request_kill(&id, reason.clone(), true) {
                Ok(_) => match self.await_termination(&id, KILL_GRACE).await {
                    Ok(termination) => termination.stop_outcome(),
                    Err(_) => JobStopOutcome::Unconfirmed,
                },
                Err(_) => JobStopOutcome::Unconfirmed,
            };
            outcomes.push((id, outcome));
        }
        outcomes
    }

    /// 前台 bash 超时转后台：原子地清掉 awaited；若在超时与这里之间已经结算且还没通知，
    /// 立即补发一次完成通知（生命周期事件在结算时已写过，这里不再重复写）。
    pub fn promote(&self, id: &str) {
        let Ok(record) = self.record(id) else {
            return;
        };
        let notify_callback = self.notify_callback();
        let settled = {
            let mut state = record.state.lock().expect("job 状态锁被毒化");
            state.awaited = false;
            if state.status.is_terminal() && !state.notified {
                state.notified = true;
                Some(JobSettled {
                    id: record.id.clone(),
                    owner: self.session_id.clone(),
                    kind: record.kind,
                    label: record.label.clone(),
                    started_at: state.started_at,
                    tool_call: record.tool_call.clone(),
                    finished_at: state.finished_at.unwrap_or_else(now_millis),
                    status: state.status,
                    cause: if state.kill_requested {
                        JobCause::Kill
                    } else {
                        JobCause::Producer
                    },
                    producer_reported: true,
                    detail: state.detail.clone(),
                })
            } else {
                None
            }
        };
        if let (Some(settled), Some(callback)) = (settled, notify_callback) {
            callback(&settled);
        }
    }

    /// 前台已收走结果的任务从表里删掉（不再出现在 job_list），并清掉输出文件；
    /// 同时清 killedByModel 标记（DSH 的 removed 事件里 delete）。
    pub fn remove(&self, id: &str) {
        let _ = self.take_killed_by_model(id);
        let removed = self.jobs.lock().expect("jobs 表锁被毒化").remove(id);
        if let Some(record) = removed {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "任务已从表里移除；输出文件清不掉只是残留"
            )]
            let _ = std::fs::remove_file(&record.stdout_path);
            #[expect(
                clippy::let_underscore_must_use,
                reason = "任务已从表里移除；输出文件清不掉只是残留"
            )]
            let _ = std::fs::remove_file(&record.stderr_path);
        }
    }

    /// 等任务进入终态（返回 true=已终态）。
    /// 与原异步等待同一观察：先登记再复查，只在结算或截止时间返回。
    async fn wait_terminal(record: &Arc<JobRecord>, timeout: Duration) -> bool {
        Self::observe_lifecycle(
            record,
            tokio::time::Instant::now() + timeout,
            LifecycleFact::Settled,
        )
        .await
    }

    /// 给整个进程组发信号（/bin/kill 的负 pid；子进程 start 时 process_group(0)）。
    #[cfg(unix)]
    fn signal_group(record: &Arc<JobRecord>, signal: &str) {
        record
            .kill_signals
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let pid = record.pid;
        #[expect(
            clippy::let_underscore_must_use,
            reason = "进程可能已退出，kill 失败是预期；结算以 wait 结果为准"
        )]
        let _ = std::process::Command::new("/bin/kill")
            .args([signal, "--", &format!("-{pid}")])
            .status();
    }

    #[cfg(not(unix))]
    fn signal_group(_record: &Arc<JobRecord>, _signal: &str) {}

    /// 模型游标读（DSH registry read）：只返回上次读之后的新输出并推进游标；落后于环形保留
    /// 窗口时标记 lossy（调用方提示完整流文件），重复读不会重复返回。
    pub fn read_output(&self, id: &str) -> Result<JobOutputRead, ToolFailure> {
        let record = self.record(id)?;
        let mut state = record.state.lock().expect("job 状态锁被毒化");
        let read = cursor_read(&record, &state);
        state.read_stdout = state.stdout_total;
        state.read_stderr = state.stderr_total;
        // 照 DSH jobs-local readJob：终态读是结算流裁到 settledRetainBytes 的时点；
        // 游标已经推到末尾，这之后不再需要为模型保留更多字节。
        if state.status.is_terminal() {
            trim_terminal_streams(&mut state);
        }
        Ok(read)
    }

    /// 同 `read_output` 但不推进游标：完成通知先看装不装得下，装得下才消耗这次读
    /// （DSH tool-jobs 的 held read：不内联就不吃掉 job_output 要读的数据）。
    pub fn peek_output(&self, id: &str) -> Result<JobOutputRead, ToolFailure> {
        let record = self.record(id)?;
        let state = record.state.lock().expect("job 状态锁被毒化");
        Ok(cursor_read(&record, &state))
    }

    fn record(&self, id: &str) -> Result<Arc<JobRecord>, ToolFailure> {
        self.jobs
            .lock()
            .expect("jobs 表锁被毒化")
            .get(id)
            .cloned()
            .ok_or_else(|| ToolFailure::plain(format!("job not found: {id}")))
    }
}

/// 建/修 jobs 目录：目录 0700、文件 0600；旧文件只修权限不删（归档策略）。
fn prepare_jobs_root(root: &Path) {
    if crate::spill::create_private_dir(root).is_err() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if metadata.is_dir() { 0o700 } else { 0o600 };
            #[expect(
                clippy::let_underscore_must_use,
                reason = "旧文件权限只做尽力加固；单个失败不挡目录准备"
            )]
            let _ = std::fs::set_permissions(entry.path(), std::fs::Permissions::from_mode(mode));
        }
        #[cfg(not(unix))]
        let _ = metadata;
    }
}

/// 读线程结束时的 spill 结果。
struct ReaderDone {
    is_stdout: bool,
    spill: Option<crate::spill::SpillRef>,
}

fn spawn_reader(
    mut reader: impl Read + Send + 'static,
    record: Arc<JobRecord>,
    is_stdout: bool,
    done: std::sync::mpsc::Sender<ReaderDone>,
    mut spill: Option<SpillFile>,
    retain_bytes: usize,
) {
    std::thread::spawn(move || {
        let path = if is_stdout {
            record.stdout_path.clone()
        } else {
            record.stderr_path.clone()
        };
        // 每个 job 的输出文件唯一：create/truncate + 0600，绝不 append 旧文件。
        let mut file = match open_output(&path) {
            Ok(file) => Some(file),
            Err(error) => {
                let mut state = record.state.lock().expect("job 状态锁被毒化");
                if is_stdout {
                    state.stdout_error = Some(error);
                } else {
                    state.stderr_error = Some(error);
                }
                None
            }
        };
        let mut buffer = [0_u8; 8192];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    let write_error = file.as_mut().and_then(|target| {
                        target
                            .write_all(&buffer[..read])
                            .err()
                            .map(|error| format!("写输出文件 {} 失败：{error}", path.display()))
                    });
                    // 后面再写也只会继续失败；停在这里，内存窗口照常保留。
                    if write_error.is_some() {
                        file = None;
                    }
                    if let Some(spill) = spill.as_mut() {
                        spill.write(&buffer[..read]);
                    }
                    let mut state = record.state.lock().expect("job 状态锁被毒化");
                    if let Some(error) = write_error {
                        if is_stdout {
                            state.stdout_error = Some(error);
                        } else {
                            state.stderr_error = Some(error);
                        }
                    }
                    if is_stdout {
                        state.stdout_total += read;
                    } else {
                        state.stderr_total += read;
                    }
                    let target = if is_stdout {
                        &mut state.stdout
                    } else {
                        &mut state.stderr
                    };
                    target.extend_from_slice(&buffer[..read]);
                    if target.len() > retain_bytes {
                        let overflow = target.len() - retain_bytes;
                        target.drain(..overflow);
                        if is_stdout {
                            state.stdout_dropped = true;
                        } else {
                            state.stderr_dropped = true;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        let spill = spill.and_then(SpillFile::finish);
        #[expect(
            clippy::let_underscore_must_use,
            reason = "收尾线程的接收端可能已退出；ReaderDone 只用于拼 spill"
        )]
        let _ = done.send(ReaderDone { is_stdout, spill });
    });
}

/// 建一个 job 的输出文件：create/truncate + 0600，绝不 append 旧文件。
///
/// 失败原因要能回到读输出的人眼前，不能像以前那样被 open().ok() 吞掉。
fn open_output(path: &Path) -> Result<std::fs::File, String> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(path)
        .map_err(|error| format!("建不出输出文件 {}：{error}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        #[expect(
            clippy::let_underscore_must_use,
            reason = "创建时已带 0600；再钉一次失败不改变已写内容"
        )]
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

/// bash 结算照 DSH shell/tool-bash background.ts 的 processOutcome：只有 killed 与 completed 两类
/// （命令跑了非零退出仍是 completed，退出码进 detail）；没有退出码也没有信号才是基础设施失败。
/// 子进程信号名（DSH jobs-local 的 producer 事实写成 `signal: SIGTERM`，不是数字）。
pub fn signal_name(signal: i32) -> String {
    let name = match signal {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        14 => "SIGALRM",
        15 => "SIGTERM",
        17 => "SIGCHLD",
        18 => "SIGCONT",
        19 => "SIGSTOP",
        20 => "SIGTSTP",
        21 => "SIGTTIN",
        22 => "SIGTTOU",
        23 => "SIGURG",
        24 => "SIGXCPU",
        25 => "SIGXFSZ",
        26 => "SIGVTALRM",
        27 => "SIGPROF",
        28 => "SIGWINCH",
        29 => "SIGIO",
        #[cfg(target_os = "macos")]
        7 => "SIGEMT",
        #[cfg(target_os = "macos")]
        8 => "SIGFPE",
        #[cfg(target_os = "macos")]
        10 => "SIGBUS",
        #[cfg(target_os = "macos")]
        12 => "SIGSYS",
        #[cfg(target_os = "macos")]
        30 => "SIGUSR1",
        #[cfg(target_os = "macos")]
        31 => "SIGUSR2",
        #[cfg(target_os = "linux")]
        7 => "SIGBUS",
        #[cfg(target_os = "linux")]
        8 => "SIGFPE",
        #[cfg(target_os = "linux")]
        10 => "SIGUSR1",
        #[cfg(target_os = "linux")]
        12 => "SIGUSR2",
        #[cfg(target_os = "linux")]
        16 => "SIGSTKFLT",
        #[cfg(target_os = "linux")]
        31 => "SIGSYS",
        _ => return format!("signal {signal}"),
    };
    name.to_owned()
}

fn classify(exit: ExitStatus) -> (JobStatus, Option<i32>, Option<i32>) {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = exit.signal() {
            return (JobStatus::Killed, None, Some(signal));
        }
    }
    match exit.code() {
        Some(code) => (JobStatus::Completed, Some(code), None),
        None => (JobStatus::Failed, None, None),
    }
}

/// 结算裁剪（照 DSH jobs-local settle）：保留 `max(settledRetainBytes, 游标未消费字节)`，
/// 在模型首次终态读之前不丢它还没读到的内容。
fn trim_settled_streams(state: &mut JobState) {
    let stdout_keep =
        SETTLED_RETAIN_BYTES.max(state.stdout_total.saturating_sub(state.read_stdout));
    let stderr_keep =
        SETTLED_RETAIN_BYTES.max(state.stderr_total.saturating_sub(state.read_stderr));
    trim_stream(&mut state.stdout, stdout_keep, &mut state.stdout_dropped);
    trim_stream(&mut state.stderr, stderr_keep, &mut state.stderr_dropped);
}

/// 终态读之后：游标已到末尾，两个流都裁到结算保留量。
fn trim_terminal_streams(state: &mut JobState) {
    trim_stream(
        &mut state.stdout,
        SETTLED_RETAIN_BYTES,
        &mut state.stdout_dropped,
    );
    trim_stream(
        &mut state.stderr,
        SETTLED_RETAIN_BYTES,
        &mut state.stderr_dropped,
    );
}

fn trim_stream(stream: &mut Vec<u8>, keep: usize, dropped: &mut bool) {
    if stream.len() <= keep {
        return;
    }
    let overflow = stream.len() - keep;
    stream.drain(..overflow);
    *dropped = true;
}

fn view_of(record: &JobRecord) -> JobView {
    let state = record.state.lock().expect("job 状态锁被毒化");
    view_locked(record, &state)
}

fn view_locked(record: &JobRecord, state: &JobState) -> JobView {
    JobView {
        id: record.id.clone(),
        kind: record.kind,
        label: record.label.clone(),
        status: state.status,
        exit_code: state.exit_code,
        signal: state.signal,
        started_at: state.started_at,
        finished_at: state.finished_at,
        detail: state.detail.clone(),
    }
}

/// 从模型游标取一次增量（不推进游标；`read_output` 负责推进，`peek_output` 只看）。
fn cursor_read(record: &JobRecord, state: &JobState) -> JobOutputRead {
    let stdout_start = state.stdout_total.saturating_sub(state.stdout.len());
    let stderr_start = state.stderr_total.saturating_sub(state.stderr.len());
    // 游标落后于内存保留窗口：前面的字节已被淘汰，这次读从窗口起点开始并标记 lossy。
    let lossy = state.read_stdout < stdout_start || state.read_stderr < stderr_start;
    let stdout_from = state.read_stdout.max(stdout_start);
    let stderr_from = state.read_stderr.max(stderr_start);
    let stdout = String::from_utf8_lossy(
        &state.stdout[stdout_from - stdout_start..state.stdout_total - stdout_start],
    )
    .into_owned();
    let stderr = String::from_utf8_lossy(
        &state.stderr[stderr_from - stderr_start..state.stderr_total - stderr_start],
    )
    .into_owned();
    JobOutputRead {
        view: view_locked(record, state),
        stdout,
        stderr,
        lossy,
        stdout_path: record.stdout_path.clone(),
        stderr_path: record.stderr_path.clone(),
        stdout_error: state.stdout_error.clone(),
        stderr_error: state.stderr_error.clone(),
    }
}

/// 把一次游标读渲染成模型可见增量（照 DSH tool-jobs renderModelDelta）：stdout 与无标记块按序，
/// 然后 stderr 收进一个 `[stderr]` 段；游标落后被淘汰时以丢输出提示收尾并给出完整流文件。
pub fn render_model_delta(read: &JobOutputRead) -> String {
    let mut body = read.stdout.clone();
    if !read.stderr.is_empty() {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str("[stderr]\n");
        body.push_str(&read.stderr);
    }
    if read.lossy {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str(&format!(
            "[some output was dropped from memory; full output: {}, {}]",
            read.stdout_path.display(),
            read.stderr_path.display()
        ));
    }
    for error in [&read.stdout_error, &read.stderr_error]
        .into_iter()
        .flatten()
    {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str(&format!("[output file error: {error}]"));
    }
    body
}

/// 收束动作的正式分类：只有结算线程从成功 wait 拿到退出状态的终态才算结束。
fn owner_confirmed_end(status: JobStatus, end_observed: bool) -> bool {
    status.is_terminal() && end_observed
}

fn termination_of(record: &JobRecord) -> JobTermination {
    let state = record.state.lock().expect("job 状态锁被毒化");
    let read = read_of_locked(record, &state);
    if owner_confirmed_end(state.status, state.end_observed) {
        JobTermination::Terminated(read)
    } else {
        JobTermination::Unconfirmed(read)
    }
}

fn read_of(record: &JobRecord) -> JobRead {
    let state = record.state.lock().expect("job 状态锁被毒化");
    read_of_locked(record, &state)
}

fn read_of_locked(record: &JobRecord, state: &JobState) -> JobRead {
    JobRead {
        view: view_locked(record, state),
        stdout: String::from_utf8_lossy(&state.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&state.stderr).into_owned(),
        stdout_dropped: state.stdout_dropped,
        stderr_dropped: state.stderr_dropped,
        stdout_path: record.stdout_path.clone(),
        stderr_path: record.stderr_path.clone(),
        stdout_spill: state.stdout_spill.clone(),
        stderr_spill: state.stderr_spill.clone(),
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

/// 父环境里哪些变量不能隐式传给模型 shell（照 DSH subprocess scrubbedParentEnv）。
fn is_sensitive_env_var(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.starts_with("DSH_")
        || ["KEY", "PASSWORD", "SECRET", "TOKEN"]
            .iter()
            .any(|pattern| upper.contains(pattern))
}

/// T057：程序门命令的环境；过滤和终端覆盖同 child_env，不带 AIOS_*，不注入 shell profile。
pub fn command_env() -> Vec<(String, String)> {
    base_env()
}

fn base_env() -> Vec<(String, String)> {
    let mut variables: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.into_string().ok()?;
            if key.starts_with("AIOS_") || is_sensitive_env_var(&key) {
                return None;
            }
            Some((key, value.to_string_lossy().into_owned()))
        })
        .collect();
    for (key, value) in [
        ("NO_COLOR", "1"),
        ("TERM", "dumb"),
        ("PAGER", "cat"),
        ("GIT_PAGER", "cat"),
    ] {
        variables.push((key.to_owned(), value.to_owned()));
    }
    variables
}

/// 子进程环境：命令环境 + 受管 AIOS_* 变量（bash 工具用）。
pub fn child_env(context: &ToolContext) -> Vec<(String, String)> {
    let mut variables = base_env();
    variables.push(("AIOS_SHELL".to_owned(), "1".to_owned()));
    if let Some(session_id) = context.session().session_id() {
        variables.push(("AIOS_SESSION_ID".to_owned(), session_id.to_owned()));
    }
    if let Some(data_dir) = context.session().data_dir() {
        variables.push(("AIOS_HOME".to_owned(), data_dir.display().to_string()));
    }
    variables
}
#[cfg(test)]
mod tests {
    use super::{JobStatus, is_sensitive_env_var, open_output, owner_confirmed_end};

    /// 收束分类的两个条件缺一不可：仍在跑（含 `reaped` 未结算）不能报终态，
    /// 结算线程没从成功 wait 拿到退出状态时，即使标了 Failed 也不能当结束证据。
    #[test]
    fn stop_requires_terminal_status_and_waited_child() {
        assert!(
            !owner_confirmed_end(JobStatus::Running, false),
            "仍在跑不能报终态"
        );
        assert!(
            !owner_confirmed_end(JobStatus::Completed, false),
            "wait 没拿到退出状态不能报终态"
        );
        assert!(owner_confirmed_end(JobStatus::Completed, true));
        assert!(owner_confirmed_end(JobStatus::Killed, true));
    }

    /// F1 夹具的有界失败出口：起作业前先持有 FIFO 双向端（`O_RDWR` 的 open 立即返回，
    /// 不做阻塞开握手）。提前 panic 时 `Drop` 主动写入放行 token；作业端的读取另有
    /// 独立截止，所以即使本守卫未执行或写失败，普通子进程也不会无限挂住。
    #[cfg(unix)]
    struct ReleaseGuard {
        file: std::fs::File,
        released: bool,
    }

    #[cfg(unix)]
    impl ReleaseGuard {
        fn open(path: &std::path::Path) -> Self {
            Self {
                file: std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(path)
                    .expect("起作业前打开发布口"),
                released: false,
            }
        }

        fn release(&mut self) {
            use std::io::Write as _;

            self.file.write_all(b"release\n").expect("写发布口");
            self.released = true;
        }
    }

    #[cfg(unix)]
    impl Drop for ReleaseGuard {
        fn drop(&mut self) {
            use std::io::Write as _;

            if !self.released {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "失败出口尽力放行；作业端读取的独立截止仍是兜底"
                )]
                let _ = self.file.write_all(b"release\n");
            }
        }
    }

    /// 真实本地作业：owner 已记录 wait、输出仍被正常 IO 持住时，原停止接口必须报同 ID 未确认；
    /// 释放 IO、原结算完成后，同一 ID 必须报正式终态。
    ///
    /// 夹具两段有界：提前 panic 由 `ReleaseGuard::drop` 放行，持输出的作业端由自己的
    /// `read -t 1` 独立截止收尾；成功路径必须读到显式释放后的标记，自然截止不能冒充成功。
    #[cfg(unix)]
    #[tokio::test]
    async fn termination_reports_unconfirmed_while_settlement_pending_then_terminated() {
        use std::time::Duration;

        use super::{JobSpec, JobTermination, KILL_GRACE, LifecycleFact, TaskRegistry};

        let directory = tempfile::tempdir().unwrap();
        let fifo = directory.path().join("release.fifo");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("起 mkfifo");
        assert!(made.success(), "mkfifo 应成功：{made:?}");

        let registry = TaskRegistry::detached(directory.path().join("jobs"));
        // 起作业前先持有双向端；守卫在作用域退出/提前 panic 时都会放行。
        let mut release = ReleaseGuard::open(&fifo);
        let job_id = registry
            .start(
                JobSpec {
                    // 后台子 shell 自持 fd3 读 FIFO：open 不阻塞；`-t 1` 是作业端独立截止。
                    command: "( exec 3<> release.fifo; IFS= read -r -t 1 -u 3 line; printf 'released:%s\\n' \"$line\" ) &".to_owned(),
                    cwd: directory.path().to_path_buf(),
                    env: Vec::new(),
                    label: "read release.fifo with deadline".to_owned(),
                    tool_call: None,
                    turn: 0,
                    sandbox: None,
                },
                false,
            )
            .expect("起正常本地作业");
        let record = registry.record(&job_id).expect("job 在表里");

        // 先订阅原 Notify，再在同一状态锁读事实：owner 已从 child.wait 拿到结果。
        let recorded = TaskRegistry::observe_lifecycle(
            &record,
            tokio::time::Instant::now() + Duration::from_secs(10),
            LifecycleFact::WaitRecorded,
        )
        .await;
        assert!(recorded, "owner 应在截止前记录 wait");

        let unconfirmed = registry
            .await_termination(&job_id, KILL_GRACE)
            .await
            .expect("收束结果读得出");
        assert_eq!(
            unconfirmed.read().view.id,
            job_id,
            "停止结果必须绑定同一 job id"
        );
        assert!(
            matches!(unconfirmed, JobTermination::Unconfirmed(_)),
            "owner 已记录 wait 但输出未收完时不能报已终止：{unconfirmed:?}"
        );

        // 主动放行：写明确 token，守卫保持打开到断言后，FIFO 数据不会被提前丢弃。
        release.release();

        let settled = registry
            .wait_async(&job_id, Duration::from_secs(10))
            .await
            .expect("等原结算");
        assert!(
            settled.view.status.is_terminal(),
            "释放后必须由原 owner 结算：{settled:?}"
        );
        assert!(
            settled.stdout.contains("released:release"),
            "必须读出显式释放后的独立输出，自然截止不能冒充成功：{settled:?}"
        );
        let terminated = registry
            .await_termination(&job_id, KILL_GRACE)
            .await
            .expect("再收束");
        assert_eq!(terminated.read().view.id, job_id, "终态必须绑定同一 job id");
        assert!(
            matches!(terminated, JobTermination::Terminated(_)),
            "同 id 结算后应报正式终态：{terminated:?}"
        );
    }

    #[test]
    fn output_file_open_failures_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        // 目录不能当输出文件打开：以前 open().ok() 把原因吞成 None，现在要留下原因。
        let error = open_output(dir.path()).expect_err("目录当输出文件应失败");
        assert!(error.contains("建不出输出文件"), "{error}");
    }

    #[test]
    fn credential_names_are_sensitive() {
        for name in [
            "DEEPSEEK_API_KEY",
            "deepseek_api_key",
            "GITHUB_TOKEN",
            "db_password",
            "MY_SECRET",
            "DSH_HOME",
            "HOMEBREW_GITHUB_API_TOKEN",
        ] {
            assert!(is_sensitive_env_var(name), "{name} 应被 scrub");
        }
    }

    #[test]
    fn normal_names_are_kept() {
        for name in [
            "PATH",
            "HOME",
            "HTTPS_PROXY",
            "NO_PROXY",
            "NO_COLOR",
            "TERM",
            "PAGER",
            "GIT_PAGER",
            "LANG",
        ] {
            assert!(!is_sensitive_env_var(name), "{name} 不应被 scrub");
        }
    }
}

/// 红测试：job 结算 detail 的 signal 用名字（DSH jobs-local `signal: SIGTERM`）。
#[cfg(test)]
mod signal_tests {
    use super::*;

    #[test]
    fn signal_names_follow_dsh_producer_detail() {
        assert_eq!(signal_name(9), "SIGKILL");
        assert_eq!(signal_name(15), "SIGTERM");
        assert_eq!(signal_name(2), "SIGINT");
        assert_eq!(signal_name(9999), "signal 9999");
    }
}

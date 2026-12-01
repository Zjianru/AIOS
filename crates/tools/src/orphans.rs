//! 任务结束收进程：每个后台 job 一棵被跟踪的子树，进程组收不到的 setsid 后代由这里补收。
//!
//! 跟踪本身在 procwatch crate（kqueue + p_puniqueid 扫表）；这里管生命周期：
//! 注册、按范围收（只收已结束的 job，或连在跑的一起收）、把收不掉的交给回调（运维事件接点）。

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use procwatch::Tracker;

/// 收进程的范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrphanScope {
    /// 只收已经结束（或已从表里移除）的 job 的子树；还在跑的后台任务不动。
    Settled,
    /// 连还在跑的后台任务一起收（停下、退出时）。
    All,
}

/// 一个被收的进程：pid + 命令原文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanProcess {
    pub pid: u32,
    pub command: String,
}

impl From<procwatch::TrackedProcess> for OrphanProcess {
    fn from(process: procwatch::TrackedProcess) -> Self {
        Self {
            pid: process.pid,
            command: process.command,
        }
    }
}

/// 一次收进程的结果：杀掉的、没收掉的（收不掉的进交付事实和运维事件）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrphanSweep {
    pub killed: Vec<OrphanProcess>,
    pub leftovers: Vec<OrphanProcess>,
}

impl OrphanSweep {
    pub fn is_empty(&self) -> bool {
        self.killed.is_empty() && self.leftovers.is_empty()
    }
}

/// 运维事件接点：收到扫描结果就调；没有 callback 时什么都不做。
pub type OrphanCallback = Arc<dyn Fn(&OrphanSweep) + Send + Sync>;

struct TrackedJob {
    job_id: String,
    tracker: Tracker,
}

/// 会话里的被跟踪子树。挂在 TaskRegistry 上，跟会话同生共死。
pub(crate) struct OrphanRegistry {
    tracked: Mutex<Vec<TrackedJob>>,
    on_orphans: Mutex<Option<OrphanCallback>>,
}

impl std::fmt::Debug for OrphanRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OrphanRegistry")
            .finish_non_exhaustive()
    }
}

impl OrphanRegistry {
    pub(crate) fn new() -> Self {
        Self {
            tracked: Mutex::new(Vec::new()),
            on_orphans: Mutex::new(None),
        }
    }

    pub(crate) fn set_on_orphans(&self, callback: OrphanCallback) {
        *self.on_orphans.lock().expect("orphans 回调锁被毒化") = Some(callback);
    }

    /// 起了一个 job 的进程组根：读得到 uniqueid 才跟踪（读不到说明根已经退出）。
    pub(crate) fn register(&self, job_id: &str, root: u32) {
        let Some(tracker) = Tracker::begin(root) else {
            return;
        };
        let mut tracked = self.tracked.lock().expect("orphans 表锁被毒化");
        // 已经收完的旧子树顺手清掉；它们的进程都不在了。
        tracked.retain(|entry| !entry.tracker.is_finished());
        tracked.push(TrackedJob {
            job_id: job_id.to_owned(),
            tracker,
        });
    }

    /// 按范围收；active 是现在还在跑的 job id。
    pub(crate) fn reap(&self, scope: OrphanScope, active: &HashSet<String>) -> OrphanSweep {
        let mut tracked = self.tracked.lock().expect("orphans 表锁被毒化");
        let mut sweep = OrphanSweep::default();
        let mut keep = Vec::new();
        for entry in tracked.drain(..) {
            if scope == OrphanScope::Settled && active.contains(&entry.job_id) {
                keep.push(entry);
                continue;
            }
            let report = entry.tracker.reap();
            sweep
                .killed
                .extend(report.killed.into_iter().map(OrphanProcess::from));
            sweep
                .leftovers
                .extend(report.leftovers.into_iter().map(OrphanProcess::from));
            if !entry.tracker.is_finished() {
                keep.push(entry);
            }
        }
        *tracked = keep;
        drop(tracked);
        if !sweep.leftovers.is_empty() {
            let callback = self
                .on_orphans
                .lock()
                .expect("orphans 回调锁被毒化")
                .clone();
            if let Some(callback) = callback {
                callback(&sweep);
            }
        }
        sweep
    }

    /// 会话结束：全部收掉。
    pub(crate) fn reap_all(&self) -> OrphanSweep {
        self.reap(OrphanScope::All, &HashSet::new())
    }
}

impl Drop for OrphanRegistry {
    fn drop(&mut self) {
        let _ = self.reap_all();
    }
}

//! macOS 后代进程跟踪：kqueue NOTE_FORK 加 p_puniqueid 定点扫表，照 Bun 的 no-orphans
//! （commit fcd764b，src/bun.js/bindings/NoOrphansTracker.cpp）。
//!
//! 这是 workspace 里唯一允许 unsafe 的 crate：kqueue 和 libproc 在 Rust 里没有安全封装。
//! FFI 全在私有的 sys 模块，公开接口都是安全函数。

#![deny(unsafe_code)]

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::{ReapReport, TrackedProcess, Tracker};

#[cfg(not(target_os = "macos"))]
mod other {
    /// 非 macOS 不跟踪；任务收进程只在 macOS 上做（D197 只做 macOS）。
    #[derive(Debug, Default)]
    pub struct Tracker;

    impl Tracker {
        pub fn begin(_root: u32) -> Option<Tracker> {
            None
        }

        pub fn reap(&self) -> ReapReport {
            ReapReport::default()
        }

        pub fn is_finished(&self) -> bool {
            true
        }
    }

    /// 一个被跟踪的进程。
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct TrackedProcess {
        pub pid: u32,
        pub command: String,
    }

    /// 一次收进程的结果。
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct ReapReport {
        pub killed: Vec<TrackedProcess>,
        pub leftovers: Vec<TrackedProcess>,
    }
}

#[cfg(not(target_os = "macos"))]
pub use other::{ReapReport, TrackedProcess, Tracker};

//! 日历库：约定、版本、运行记录、规则计算和复核纯逻辑。
//!
//! 只依赖 rusqlite/serde/rrule/chrono/chrono-tz；不依赖 service/agent/tasks/session/memory。
//! 库文件是 <data-dir>/calendar.sqlite，schema 版本、迁移、单写者、事务都在 store。

/// 循环约定被程序暂停时写进版本历史的固定前缀；写入和解析共用。
pub const CYCLE_PAUSE_PREFIX: &str = "循环约定暂停：";

pub mod error;
pub mod review;
pub mod schedule;
pub mod store;
pub mod types;

pub use error::CalendarError;
pub use review::{merge_missed, merged_reason_global_pause, merged_reason_missed, review};
pub use store::{CalendarStore, SCHEMA_VERSION};
pub use types::{
    Appointment, AppointmentModel, AppointmentPatch, AppointmentStatus, AppointmentVersion,
    Binding, BoundTaskFacts, Clock, CycleSpec, Missed, NewAppointment, NewRun, ProgressSignature,
    Review, ReviewFacts, Run, RunResult, Schedule, TriggerKind, WatchOutcome, WatchSource,
    WatchState,
};

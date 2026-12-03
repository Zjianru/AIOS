//! 流程域：流程定义、整图版本链、草稿/归档/来源、写入回执，
//! 以及从图上算出的「能做成的事」和用流程前的十三条检查。
//!
//! 唯一存储是数据目录下的 flows.sqlite；schema 版本、事务和期望版本校验都在 store。
//! 边界：只依赖 rusqlite/serde/uuid/chrono/chrono-tz/croner；时间由调用方传入。图上的计算是纯函数，不碰库。

mod error;
mod graph;
mod model;
mod schedule;
mod store;

#[cfg(test)]
#[path = "graph_tests.rs"]
mod graph_tests;
#[cfg(test)]
#[path = "schedule_tests.rs"]
mod schedule_tests;
#[cfg(test)]
#[path = "store_tests.rs"]
mod store_tests;

pub use error::FlowError;
pub use graph::{
    FlowCheck, FlowFix, FlowIssue, FlowIssueKind, FlowValue, checks, derive_values, fix_all,
    fix_issue, normalized_graph, starter_graph,
};
pub use model::{
    DecidedBy, FLOW_SCHEMA_VERSION, FLOWS_DB_FILE, Flow, FlowAsk, FlowDod, FlowEdge, FlowFreq,
    FlowGraph, FlowIn, FlowJoinMode, FlowLimit, FlowLine, FlowLoop, FlowNode, FlowNodeKind,
    FlowOnFail, FlowOut, FlowOutcome, FlowRef, FlowSchedule, FlowSourceKind, FlowStartMode,
    FlowUpdate, FlowVar, FlowVersion, NewFlow, WriteReceipt,
};
pub use schedule::{NEXT_RUNS, NextRun, next_runs};
pub use store::{FlowStore, SCHEMA_VERSION};

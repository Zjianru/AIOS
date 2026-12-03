//! 角色域：员工档案的稳定身份、状态、项目归属、版本链和写入回执。
//!
//! 唯一存储是数据目录下的 team.sqlite；schema 版本、事务和期望版本校验都在 store。
//! 边界：只依赖 rusqlite/serde/uuid，不依赖 service/agent/tasks/session；时间由调用方传入。

#[cfg(test)]
#[path = "store_tests.rs"]
mod store_tests;

mod error;
mod model;
mod store;

pub use error::TeamError;
pub use model::{
    ChangeRecord, DecidedBy, ExperienceRef, KnowledgeMode, KnowledgeRef, NewRole,
    ROLE_SCHEMA_VERSION, Role, RoleDraft, RoleModel, RoleProfile, RoleStatus, RoleUpdate,
    RoleVersion, TEAM_DB_FILE, WriteReceipt, palette_color,
};
pub use store::{RoleStore, SCHEMA_VERSION};

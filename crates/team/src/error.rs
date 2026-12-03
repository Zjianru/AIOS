//! 角色域的失败：库、字段、并发版本和重复请求。

#[derive(Debug, thiserror::Error)]
pub enum TeamError {
    #[error("角色库打不开：{0}")]
    Store(#[from] rusqlite::Error),
    #[error("角色库里的内容读不出来：{0}")]
    Corrupt(String),
    #[error("角色不存在：{0}")]
    NotFound(String),
    #[error("角色现在是第 {current} 版，这张写入基于第 {expected} 版；草稿没保存")]
    StaleVersion { expected: u32, current: u32 },
    #[error("同一个请求号已经用在不同内容上：{0}")]
    RequestConflict(String),
    #[error("角色字段不合法：{0}")]
    Invalid(String),
    #[error("角色库版本 {found} 比这版 AIOS 支持的 {supported} 新")]
    SchemaTooNew { found: u64, supported: u64 },
    #[error("角色库锁被毒化")]
    Poisoned,
}

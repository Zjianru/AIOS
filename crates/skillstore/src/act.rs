//! 「它会让 Kind 做什么」：一条条带原文引用的动作，挂在原件或复制版的一版上。
//!
//! 引用必须能在那一版内容里逐字找到；核对不上就不显示，另记一行 reject。动作不进
//! 技能文件夹，也不改原件。

use std::path::PathBuf;

/// 动作挂在哪一版：原件的一版，或某份复制版的一版。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActOwner {
    Origin(String),
    Copy(String),
}

impl ActOwner {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Origin(_) => "origin",
            Self::Copy(_) => "copy",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Origin(id) | Self::Copy(id) => id,
        }
    }
}

/// 写进来的一条动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActInput {
    /// 动作类型：run / read / write / web / ask 等，Kind 自己写。
    pub kind: String,
    pub what: String,
    pub when_text: Option<String>,
    /// 引用所在的文件，相对这一版的根。
    pub file: PathBuf,
    /// 必须能逐字找到的原文，至少 8 个字符。
    pub quote: String,
    /// 实际会跑的命令/会访问的 URL/会写的路径。
    pub runs: Vec<String>,
}

/// 一条核过的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Act {
    pub id: i64,
    pub version: u32,
    pub kind: String,
    pub what: String,
    pub when_text: Option<String>,
    pub file: PathBuf,
    pub quote: String,
    pub runs: Vec<String>,
    pub model: Option<String>,
    /// 复制版改动碰到这条引用的文件后置 1；Kind 下次打开补。
    pub stale: bool,
}

/// 一条没通过核对的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActRejection {
    pub file: PathBuf,
    pub quote: String,
    pub reason: String,
}

/// 一次写入的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaveActs {
    pub accepted: usize,
    pub rejected: Vec<ActRejection>,
}

/// 读一版动作的结果；rejected_count 是页面上「另有 N 条没列出来」的数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActList {
    pub acts: Vec<Act>,
    pub rejected_count: u64,
}

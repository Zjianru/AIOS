//! 技能存储的公开数据形状。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::tree::FileMeta;

/// 复制版放在哪：个人一份，或某个项目的一份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Personal,
    Project(String),
}

impl Place {
    /// 个人份。
    pub fn personal() -> Self {
        Self::Personal
    }

    /// 项目份；项目 id 由项目库给，技能存储只拿它拼目录。
    pub fn project(id: impl Into<String>) -> Self {
        Self::Project(id.into())
    }

    pub fn is_personal(&self) -> bool {
        matches!(self, Self::Personal)
    }

    /// 错误消息里用的说法。
    pub fn label(&self) -> String {
        match self {
            Self::Personal => "个人份".to_owned(),
            Self::Project(id) => format!("项目 {id} "),
        }
    }
}

/// 原件来源。GitHub 的四种细分与内置/插件/本地/Kind 写的并列，都由这一个字段表达。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    GithubRelease,
    Tag,
    Branch,
    Commit,
    Bundled,
    Plugin,
    Local,
    KindWritten,
}

impl SourceKind {
    /// 需要定期看上游的来源；固定提交、本地登记和 Kind 自己写的没有「新版」。
    pub const fn needs_upstream_check(self) -> bool {
        matches!(
            self,
            Self::GithubRelease | Self::Tag | Self::Branch | Self::Bundled | Self::Plugin
        )
    }

    /// GitHub 的三种来源，查新版走 release/tag/branch 的解析。
    pub const fn is_github(self) -> bool {
        matches!(self, Self::GithubRelease | Self::Tag | Self::Branch)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GithubRelease => "github_release",
            Self::Tag => "tag",
            Self::Branch => "branch",
            Self::Commit => "commit",
            Self::Bundled => "bundled",
            Self::Plugin => "plugin",
            Self::Local => "local",
            Self::KindWritten => "kind_written",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "github_release" => Some(Self::GithubRelease),
            "tag" => Some(Self::Tag),
            "branch" => Some(Self::Branch),
            "commit" => Some(Self::Commit),
            "bundled" => Some(Self::Bundled),
            "plugin" => Some(Self::Plugin),
            "local" => Some(Self::Local),
            "kind_written" => Some(Self::KindWritten),
            _ => None,
        }
    }
}

/// 对象说明（D182）：Kind 按实际情况写的一句人话，加写的时间。
///
/// 技能说明挂在自己的原件上，不另建一张说明表；形状和任务/项目的 ObjectNote 一致。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectNote {
    pub text: String,
    pub written_at: i64,
}

/// 一个技能原件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// 目录名，也是技能 id（kebab-case）。
    pub id: String,
    /// 内容所在的真路径：`<数据目录>/skills/<id>`，或注册进来的外部只读路径。
    pub content_path: PathBuf,
    pub source_kind: SourceKind,
    /// 当前版本；第一次登记为 1。
    pub version: u32,
    /// 版本来源标签：本地登记是 `local`，上游以后会写 release/tag/commit。
    pub version_label: String,
    /// 整份 sha256（排序清单），见 `tree`。
    pub whole_hash: String,
    /// true = 内容在 `<数据目录>/skills`（AIOS 管）；false = 外部只读登记。
    pub managed: bool,
    pub note: Option<ObjectNote>,
    pub registered_at: i64,
    /// 导入的非标准形状：正文入口文件（相对原件根）；标准 SKILL.md 是 Some("SKILL.md")。
    pub entry_file: Option<String>,
    /// 导入时 Kind 补的「什么时候用」；标准 SKILL.md 也可以从 frontmatter 读。
    pub when_text: Option<String>,
}

/// 原件的一个版本记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginVersion {
    pub origin_id: String,
    pub version: u32,
    pub whole_hash: String,
    pub version_label: String,
    pub created_at: i64,
}

/// 复制版的一个版本记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyVersion {
    pub copy_id: String,
    pub version: u32,
    pub whole_hash: String,
    pub base_origin_version: u32,
    pub created_at: i64,
}

/// 一份复制版。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    /// `personal:<slug>` 或 `project:<p-hex>:<slug>`。
    pub id: String,
    pub origin_id: String,
    pub slug: String,
    pub place: Place,
    pub content_path: PathBuf,
    pub version: u32,
    /// 下一次改动用的版本号；撤销不回退它，免得把两段不同内容记成同一个版本。
    pub next_version: u32,
    /// 复制版 v1 是从原件的哪一版复制的。
    pub base_origin_version: u32,
    pub created_at: i64,
}

/// 改动是谁提的：用户说的，还是 Kind 问过用户、用户同意。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeFrom {
    UserSaid,
    KindAsked,
}

impl ChangeFrom {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UserSaid => "user_said",
            Self::KindAsked => "kind_asked",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "user_said" => Some(Self::UserSaid),
            "kind_asked" => Some(Self::KindAsked),
            _ => None,
        }
    }
}

/// 记一次改动时的输入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeInput {
    pub what: String,
    pub why: String,
    pub from: ChangeFrom,
    /// 判定/任务 id；Kind 问过用户同意的改动必须带。
    pub reference: Option<String>,
}

impl ChangeInput {
    /// 校验并去掉首尾空白。
    pub fn validated(self) -> Result<Self, crate::SkillStoreError> {
        let what = self.what.trim().to_owned();
        let why = self.why.trim().to_owned();
        if what.is_empty() {
            return Err(crate::SkillStoreError::InvalidChange("缺 what".to_owned()));
        }
        if why.is_empty() {
            return Err(crate::SkillStoreError::InvalidChange("缺 why".to_owned()));
        }
        let reference = self
            .reference
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if self.from == ChangeFrom::KindAsked && reference.is_none() {
            return Err(crate::SkillStoreError::InvalidChange(
                "Kind 问过用户同意的改动要记判定或任务 id".to_owned(),
            ));
        }
        Ok(Self {
            what,
            why,
            from: self.from,
            reference,
        })
    }
}

/// 一个文件在改动前后之一的样子。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: PathBuf,
    pub action: ChangeAction,
    pub before: Option<FileMeta>,
    pub after: Option<FileMeta>,
}

/// 改动种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeAction {
    Added,
    Modified,
    Deleted,
    Permission,
}

impl ChangeAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Modified => "modified",
            Self::Deleted => "deleted",
            Self::Permission => "permission",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "added" => Some(Self::Added),
            "modified" => Some(Self::Modified),
            "deleted" => Some(Self::Deleted),
            "permission" => Some(Self::Permission),
            _ => None,
        }
    }
}

/// 一次记下来的改动：一行改动 + 每个文件一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub id: i64,
    pub copy_id: String,
    /// 这次改动产生的版本。
    pub version: u32,
    pub previous_version: u32,
    pub what: String,
    pub why: String,
    pub from: ChangeFrom,
    pub reference: Option<String>,
    pub at: i64,
    pub files: Vec<FileChange>,
}

/// 撤销的结果；撤到没有改动时复制版被删掉。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoOutcome {
    pub copy_id: String,
    pub change_id: i64,
    pub from_version: u32,
    pub to_version: u32,
    pub copy_removed: bool,
    pub at: i64,
}

/// 撤销的审计行：可见的改动行删掉了，这里留下撤的是什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoRecord {
    pub id: i64,
    pub copy_id: String,
    pub change_id: i64,
    pub what: String,
    pub why: String,
    pub from: ChangeFrom,
    pub reference: Option<String>,
    pub from_version: u32,
    pub to_version: u32,
    pub at: i64,
}

/// 一次加载/打回计数落在哪一版。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageTarget {
    Origin { id: String, version: u32 },
    Copy { id: String, version: u32 },
}

impl UsageTarget {
    pub fn origin(id: impl Into<String>, version: u32) -> Self {
        Self::Origin {
            id: id.into(),
            version,
        }
    }

    pub fn copy(id: impl Into<String>, version: u32) -> Self {
        Self::Copy {
            id: id.into(),
            version,
        }
    }

    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Origin { .. } => "origin",
            Self::Copy { .. } => "copy",
        }
    }

    pub(crate) fn id(&self) -> &str {
        match self {
            Self::Origin { id, .. } | Self::Copy { id, .. } => id,
        }
    }

    pub(crate) fn version(&self) -> u32 {
        match self {
            Self::Origin { version, .. } | Self::Copy { version, .. } => *version,
        }
    }
}

/// 打回是谁判的：门判定，还是用户判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JudgedBy {
    Gate,
    User,
}

impl JudgedBy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gate => "gate",
            Self::User => "user",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "gate" => Some(Self::Gate),
            "user" => Some(Self::User),
            _ => None,
        }
    }
}

/// 一条使用流水（最近用到）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillUse {
    pub at: i64,
    pub attempt_id: String,
    pub task_id: Option<String>,
    pub target_kind: String,
    pub target_id: String,
    pub version: u32,
    pub event: String,
    pub judged_by: Option<String>,
}

/// 一版技能被用的次数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageStats {
    pub uses: u64,
    pub returned: u64,
}

/// 一个要登记的本地技能根。外部只读根用 `managed = false`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalRoot {
    pub path: PathBuf,
    pub managed: bool,
}

impl LocalRoot {
    pub fn new(path: impl Into<PathBuf>, managed: bool) -> Self {
        Self {
            path: path.into(),
            managed,
        }
    }
}

/// 登记一个根的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Registration {
    /// 这次新登记的原件数。
    pub registered: usize,
    /// 已经在库里的数（同名先到先得）。
    pub existing: usize,
    /// 不是技能、或被跳过的东西。
    pub skipped: Vec<PathBuf>,
    /// 读不了/名字不合法之类的失败；路径 + 原因。
    pub errors: Vec<(PathBuf, String)>,
}

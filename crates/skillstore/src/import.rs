//! 导入与预览：识别包里的技能、列文件、收 Kind 的补全草稿、装进原件。
//!
//! 只做本地包；联网取包在服务层（Kind 工具）完成后再交给这里。预览上限 256KiB，
//! 二进制/符号链接/超大文件不回正文；文件数/大小照磁盘。

use std::path::PathBuf;

use crate::upstream::SourceSpec;

/// 预览正文的上限；超过就只给大小，不给正文。
pub const MAX_IMPORT_PREVIEW: usize = 256 * 1024;

/// 一个候选入口的形状。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportEntryKind {
    /// 标准 SKILL.md。
    SkillMd,
    /// 没有 SKILL.md，正文是 README.md。
    Readme,
    /// 没有 SKILL.md/README.md，正文是唯一的 .md/.mdc。
    Markdown,
}

impl ImportEntryKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SkillMd => "skill_md",
            Self::Readme => "readme",
            Self::Markdown => "markdown",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "skill_md" => Some(Self::SkillMd),
            "readme" => Some(Self::Readme),
            "markdown" => Some(Self::Markdown),
            _ => None,
        }
    }
}

/// 预览里的一个文件；正文按需再读。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportFile {
    pub path: PathBuf,
    pub size: u64,
    pub executable: bool,
    pub binary: bool,
    pub symlink: bool,
    /// 大小 ≤ 256KiB 且不是二进制/链接，才给正文。
    pub previewable: bool,
}

/// 一个候选技能的预览。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSkill {
    pub id: i64,
    /// 相对包根的内容范围；技能安装时整份复制这个范围。
    pub scope_path: PathBuf,
    /// 正文入口，相对 scope_path。
    pub entry_file: PathBuf,
    pub kind: ImportEntryKind,
    /// 从目录名/文件名猜的名字；最终以 Kind 草稿为准。
    pub suggested_name: Option<String>,
    pub files: Vec<ImportFile>,
    pub total_bytes: u64,
    pub draft: Option<ImportDraft>,
}

/// Kind 补的名字/什么时候用 + 其余草稿 JSON（acts/notes/refs/added）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportDraft {
    pub name: Option<String>,
    pub when_text: Option<String>,
    /// 其余字段的 JSON 原文；这里不解释，.5 再读 acts。
    pub json: String,
}

/// 一次导入预览。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPreview {
    pub id: i64,
    pub source: SourceSpec,
    /// 包被复制到数据目录后的绝对路径。
    pub package_path: PathBuf,
    pub created_at: i64,
    pub installed: bool,
    pub skills: Vec<ImportSkill>,
}

/// 一个文件按需读出来的正文/元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportFilePreview {
    pub path: PathBuf,
    pub size: u64,
    pub executable: bool,
    pub binary: bool,
    pub symlink: bool,
    pub previewable: bool,
    /// 不能预览时是 None。
    pub text: Option<String>,
}

/// 装的时候怎么处理同名。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportChoice {
    /// 新原件。
    New,
    /// 另存一份：新原件 + 个人复制版。
    SaveAs,
    /// 作为已有原件的新版本；进待决定。
    NewVersion,
}

impl ImportChoice {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::SaveAs => "save_as",
            Self::NewVersion => "new_version",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "new" => Some(Self::New),
            "save_as" => Some(Self::SaveAs),
            "new_version" => Some(Self::NewVersion),
            _ => None,
        }
    }
}

/// 装一个候选的选择；只有选了才需要给。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSelection {
    pub skill_id: i64,
    pub choice: ImportChoice,
    /// 另存一份的新名字；作为新版本时也可以空着。
    pub final_name: Option<String>,
}

/// 装完一个候选的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledImport {
    pub origin_id: String,
    pub version: u32,
    pub choice: ImportChoice,
    /// 另存一份时建的个人复制版 id。
    pub copy_id: Option<String>,
    /// 作为新版本时记下的待决定上游 id；原件还没换。
    pub pending_upstream_id: Option<i64>,
}

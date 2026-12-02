//! 技能存储：原件、复制版、版本快照、改动与撤销、使用计数。
//!
//! `SkillStore` 是技能元数据的唯一 owner：元数据在 `<数据目录>/skills.sqlite`，内容是真文件夹。
//! 路径：
//! - 原件：`<数据目录>/skills/<slug>/`
//! - 复制版：`<数据目录>/skill-copies/{personal,projects/p-<hex>}/<slug>/`
//! - 版本快照：`<数据目录>/skill-records/{origin|copy}/<id>/<v>/`
//!
//! 边界：不依赖 service/agent/tools/session；`skill_roots` 按 place 给出运行时根，
//! 但不把 `~/.agents/skills` 变成 Kind 的运行时根。外部只读原件只登记路径和整份
//! hash，不复制内容、不搬家。
//!
//! 整份 hash 的清单格式见 `tree`：按路径原始字节排序，每项带类型、可执行位、
//! 大小和文件 sha256（符号链接只记目标，`.git` 不进）。

mod error;
mod model;
mod store;

pub mod act;
pub mod import;

pub mod merge;
pub mod tree;
pub mod upstream;

pub use act::{Act, ActInput, ActList, ActOwner, ActRejection, SaveActs};
pub use error::SkillStoreError;
pub use import::{
    ImportChoice, ImportDraft, ImportEntryKind, ImportFile, ImportFilePreview, ImportPreview,
    ImportSelection, ImportSkill, InstalledImport, MAX_IMPORT_PREVIEW,
};
pub use merge::{
    HunkChoice, MAX_MERGE_BYTES, MergeConflict, MergeConflictReason, MergeContent, MergeFile,
    MergeHunk, MergePlan, MergeResolution, MergeWrite, apply_hunk_choices,
};
pub use model::{
    Change, ChangeAction, ChangeFrom, ChangeInput, Copy, CopyVersion, FileChange, JudgedBy,
    LocalRoot, ObjectNote, Origin, OriginVersion, Place, Registration, SkillUse, SourceKind,
    UndoOutcome, UndoRecord, UsageStats, UsageTarget,
};
pub use store::{
    COPY_RECORDS_DIR, MergeSource, ORIGIN_RECORDS_DIR, SCHEMA_VERSION, SKILL_COPIES_DIR,
    SKILL_FILE, SKILL_RECORDS_DIR, SKILLS_DB_FILE, SKILLS_DIR, SkillStore, copy_root,
    is_skill_slug, origins_root, personal_copies_root, project_copies_root, project_folder,
    skill_roots,
};
pub use upstream::{
    CheckReport, FetchedContent, FixtureSource, GitHubApi, GitHubCommit, GitHubRelease,
    GitHubRepository, GitHubSource, GitHubTag, ResolvedUpstream, SourceSpec, StoredSource,
    UpstreamApplied, UpstreamApply, UpstreamCheck, UpstreamChoice, UpstreamDecision,
    UpstreamDecisionState, UpstreamFile, UpstreamPlace, UpstreamRecord, UpstreamSource,
    UpstreamStatus, UpstreamTouch,
};

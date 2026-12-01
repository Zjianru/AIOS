//! 技能存储的错误。一个类型一个 owner，调用方只按类别处理。

use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum SkillStoreError {
    #[error("技能存储的 IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("技能存储的 SQLite 错误: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("技能库版本是 {found}，这个程序只认到 {supported}；不要用旧程序打开新库")]
    SchemaTooNew { found: i64, supported: i64 },
    #[error("技能名不合法: {0}")]
    InvalidSlug(String),
    #[error("技能原件不存在: {0}")]
    OriginNotFound(String),
    #[error("技能复制版不存在: {0}")]
    CopyNotFound(String),
    #[error("技能「{origin}」在{place}已经有复制版")]
    CopyExists { origin: String, place: String },
    #[error("复制版的数据对不上了: {0}")]
    CorruptData(String),
    #[error("复制版 v{version} 的快照不存在: {path}")]
    MissingSnapshot { version: u32, path: PathBuf },
    #[error("改动记录不完整: {0}")]
    InvalidChange(String),
    #[error("合并稿还有 {0} 处没解决")]
    UnresolvedMerge(usize),
    #[error("合并没有给这一处回填: {0}")]
    MissingMergeResolution(PathBuf),
    #[error("合并回填多了一个路径: {0}")]
    UnexpectedMergeResolution(PathBuf),
    #[error("合并后的文件里还有冲突标记: {0}")]
    ConflictMarkersLeft(PathBuf),
    #[error("合并路径不在技能文件夹里: {0}")]
    UnsafeMergePath(PathBuf),
    #[error("复制版没有可撤销的改动")]
    NothingToUndo,
    #[error("复制版当前内容和上一版一样，没有改动可记")]
    NoChange,
    #[error("外部只读技能「{0}」不能建个人复制版；要改就给它建项目复制版")]
    ExternalPersonalCopy(String),
    #[error("复制版必须属于个人或一个项目，项目 id 不能为空")]
    InvalidPlace,
    #[error("技能路径不是文件夹: {0}")]
    NotDirectory(PathBuf),
    #[error("技能路径不是合法 UTF-8: {0}")]
    NonUtf8Path(PathBuf),
    #[error("技能来源配置不对: {0}")]
    InvalidSource(String),
    #[error("这个包里没找到 SKILL.md、README.md 或唯一的 .md/.mdc: {0}")]
    NoSkillEntry(PathBuf),
    #[error("导入预览不存在: {0}")]
    ImportNotFound(i64),
    #[error("导入预览里没有这个技能: {0}")]
    ImportSkillNotFound(i64),
    #[error("导入预览已经装过了: {0}")]
    ImportInstalled(i64),
    #[error("技能 {0} 的补全信息不完整: {1}")]
    ImportDraftIncomplete(i64, String),
    #[error("技能名「{0}」已经有原件了；请选另存一份或作为新版本")]
    ImportNameTaken(String),
    #[error("导入文件不在预览里: {0}")]
    ImportFileNotFound(PathBuf),
    #[error("上游新版本不存在: {0}")]
    UpstreamNotFound(i64),
    #[error("这一处不能这样选: {0}")]
    InvalidDecision(String),
    #[error("技能原件版本不存在: {origin} v{version}")]
    OriginVersionNotFound { origin: String, version: u32 },
    #[error("复制版版本不存在: {copy} v{version}")]
    CopyVersionNotFound { copy: String, version: u32 },
    #[error("使用记录里的 Attempt 不能为空")]
    EmptyAttempt,
}

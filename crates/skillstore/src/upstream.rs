//! 上游来源与查新版：来源坐标、GitHub release→tag→head 的解析、录制和包内容适配器。
//!
//! 这个模块不发网络请求：'GitHubApi' 是 HTTP 的接缝，服务层实现真实请求；测试用
//! 'RecordedGitHubApi' 或 'FixtureSource' 回放。查新版的节奏由调用方决定（启动
//! 一次 + Kind 按需一次），这里没有定时器，也没有 24 小时间隔。

use std::any::Any;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::model::{Place, SourceKind};

/// 一个原件的上游坐标。GitHub 来源记 repo/path/ref/commit/license；包来源不用 repo。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSpec {
    pub kind: SourceKind,
    pub repo: Option<String>,
    /// 仓库里的路径；空 = 仓库根。
    pub path: Option<String>,
    /// 导入时指定的 tag/分支；GitHub release 来源可为空。
    pub git_ref: Option<String>,
    /// 当前原件对应的 commit；包来源为空。
    pub commit: Option<String>,
    pub license: Option<String>,
}

impl SourceSpec {
    pub fn github(kind: SourceKind, repo: impl Into<String>) -> Self {
        Self {
            kind,
            repo: Some(repo.into()),
            path: None,
            git_ref: None,
            commit: None,
            license: None,
        }
    }
}

/// 库里存的来源：坐标 + 上次看到的 commit + 上次检查时间/错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSource {
    pub spec: SourceSpec,
    pub seen_commit: Option<String>,
    pub checked_at: Option<i64>,
    pub last_error: Option<String>,
}

/// 一次解析出来的上游版本；真正下载由 'UpstreamSource::fetch' 做。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedUpstream {
    /// release / tag / branch / bundled / plugin。
    pub version_label: String,
    pub release: Option<String>,
    pub tag: Option<String>,
    pub title: String,
    pub notes: String,
    /// GitHub 来源是新 commit；包来源为空。
    pub commit: Option<String>,
}

/// 取回来的内容目录。'keep' 里放临时目录之类的所有权，路径用完才释放。
#[derive(Clone)]
pub struct FetchedContent {
    path: PathBuf,
    keep: Option<Arc<dyn Any + Send + Sync>>,
}

impl FetchedContent {
    pub fn new(path: impl Into<PathBuf>, keep: Option<Arc<dyn Any + Send + Sync>>) -> Self {
        Self {
            path: path.into(),
            keep,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn with_path(self, path: PathBuf) -> Self {
        Self {
            path,
            keep: self.keep,
        }
    }
}

impl fmt::Debug for FetchedContent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FetchedContent")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// 上游来源的接缝：解析「现在最新是什么」和「把内容取到本地」。两个适配器：
/// GitHub（HTTP 在 'GitHubApi' 后面）和 'FixtureSource'（录制回放）。
pub trait UpstreamSource {
    fn resolve(&self, source: &StoredSource) -> Result<ResolvedUpstream, String>;
    fn fetch(
        &self,
        source: &StoredSource,
        resolved: &ResolvedUpstream,
    ) -> Result<FetchedContent, String>;
}

/// 回放用的来源：解析结果和内容都预先给好。
pub struct FixtureSource {
    pub resolved: ResolvedUpstream,
    pub content: FetchedContent,
}

impl FixtureSource {
    pub fn new(resolved: ResolvedUpstream, content: FetchedContent) -> Self {
        Self { resolved, content }
    }
}

impl UpstreamSource for FixtureSource {
    fn resolve(&self, _source: &StoredSource) -> Result<ResolvedUpstream, String> {
        Ok(self.resolved.clone())
    }

    fn fetch(
        &self,
        _source: &StoredSource,
        _resolved: &ResolvedUpstream,
    ) -> Result<FetchedContent, String> {
        Ok(self.content.clone())
    }
}

/// GitHub HTTP 的接缝。真实实现按 URL 发请求；测试实现按录制数据回放。
pub trait GitHubApi {
    fn latest_release(&self, repo: &str) -> Result<Option<GitHubRelease>, String>;
    fn tags(&self, repo: &str) -> Result<Vec<GitHubTag>, String>;
    fn repository(&self, repo: &str) -> Result<GitHubRepository, String>;
    fn commit(&self, repo: &str, reference: &str) -> Result<GitHubCommit, String>;
    /// 下载某个 commit 的归档并解到临时目录，返回归档根目录。
    fn archive(&self, repo: &str, commit: &str) -> Result<FetchedContent, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubRelease {
    pub tag: String,
    pub name: String,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubTag {
    pub name: String,
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubRepository {
    pub default_branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubCommit {
    pub sha: String,
    pub message: String,
}

/// GitHub 来源适配器：按来源种类解析最新版本。
pub struct GitHubSource<A> {
    api: A,
}

impl<A: GitHubApi> GitHubSource<A> {
    pub fn new(api: A) -> Self {
        Self { api }
    }
}

impl<A: GitHubApi> UpstreamSource for GitHubSource<A> {
    fn resolve(&self, source: &StoredSource) -> Result<ResolvedUpstream, String> {
        let spec = &source.spec;
        let repo = repo_of(spec)?;
        match spec.kind {
            SourceKind::GithubRelease => {
                if let Some(release) = self.api.latest_release(repo)? {
                    let commit = self.api.commit(repo, &release.tag)?;
                    return Ok(ResolvedUpstream {
                        version_label: "release".to_owned(),
                        release: Some(release.tag.clone()),
                        tag: Some(release.tag.clone()),
                        title: if release.name.trim().is_empty() {
                            release.tag
                        } else {
                            release.name
                        },
                        notes: release.notes,
                        commit: Some(commit.sha),
                    });
                }
                let tags = self.api.tags(repo)?;
                if let Some(tag) = latest_semver_tag(&tags) {
                    return Ok(ResolvedUpstream {
                        version_label: "tag".to_owned(),
                        release: None,
                        tag: Some(tag.name.clone()),
                        title: tag.name.clone(),
                        notes: String::new(),
                        commit: Some(tag.commit.clone()),
                    });
                }
                let repository = self.api.repository(repo)?;
                let commit = self.api.commit(repo, &repository.default_branch)?;
                Ok(ResolvedUpstream {
                    version_label: "branch".to_owned(),
                    release: None,
                    tag: None,
                    title: format!("默认分支 {}", repository.default_branch),
                    notes: commit.message,
                    commit: Some(commit.sha),
                })
            }
            SourceKind::Tag => {
                let reference = spec
                    .git_ref
                    .as_deref()
                    .or(spec.commit.as_deref())
                    .ok_or_else(|| "标签来源缺 tag".to_owned())?;
                let commit = self.api.commit(repo, reference)?;
                Ok(ResolvedUpstream {
                    version_label: "tag".to_owned(),
                    release: None,
                    tag: Some(reference.to_owned()),
                    title: format!("标签 {reference}"),
                    notes: commit.message,
                    commit: Some(commit.sha),
                })
            }
            SourceKind::Branch => {
                let branch = match spec.git_ref.clone() {
                    Some(branch) => branch,
                    None => self.api.repository(repo)?.default_branch,
                };
                let commit = self.api.commit(repo, &branch)?;
                Ok(ResolvedUpstream {
                    version_label: "branch".to_owned(),
                    release: None,
                    tag: None,
                    title: format!("分支 {branch}"),
                    notes: commit.message,
                    commit: Some(commit.sha),
                })
            }
            SourceKind::Commit => {
                let reference = spec
                    .commit
                    .as_deref()
                    .or(spec.git_ref.as_deref())
                    .ok_or_else(|| "固定提交来源缺 commit".to_owned())?;
                let commit = self.api.commit(repo, reference)?;
                Ok(ResolvedUpstream {
                    version_label: "commit".to_owned(),
                    release: None,
                    tag: None,
                    title: format!("提交 {reference}"),
                    notes: commit.message,
                    commit: Some(commit.sha),
                })
            }
            SourceKind::Bundled
            | SourceKind::Plugin
            | SourceKind::Local
            | SourceKind::KindWritten => Err("不是 GitHub 来源".to_owned()),
        }
    }

    fn fetch(
        &self,
        source: &StoredSource,
        resolved: &ResolvedUpstream,
    ) -> Result<FetchedContent, String> {
        let repo = repo_of(&source.spec)?;
        let commit = resolved
            .commit
            .as_deref()
            .ok_or_else(|| "解析结果缺 commit".to_owned())?;
        let archive = self.api.archive(repo, commit)?;
        let path = repo_path(&source.spec.path)?;
        let content = archive.path().join(path);
        Ok(archive.with_path(content))
    }
}

fn repo_of(spec: &SourceSpec) -> Result<&str, String> {
    spec.repo
        .as_deref()
        .map(str::trim)
        .filter(|repo| !repo.is_empty())
        .ok_or_else(|| "GitHub 来源缺 repo".to_owned())
}

fn repo_path(path: &Option<String>) -> Result<PathBuf, String> {
    let Some(text) = path
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    else {
        return Ok(PathBuf::new());
    };
    let text = text.trim_start_matches('/');
    let path = Path::new(text);
    if path.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Err(format!("仓库路径不在仓库里: {text}"));
    }
    Ok(path.to_path_buf())
}

fn latest_semver_tag(tags: &[GitHubTag]) -> Option<&GitHubTag> {
    tags.iter()
        .filter_map(|tag| semver_key(&tag.name).map(|key| (key, tag)))
        .max_by(|left, right| left.0.cmp(&right.0))
        .map(|(_, tag)| tag)
}

fn semver_key(text: &str) -> Option<(u64, u64, u64, u8)> {
    let text = text.strip_prefix('v').unwrap_or(text);
    let (core, suffix) = match text.find(['-', '+']) {
        Some(index) => (&text[..index], Some(&text[index + 1..])),
        None => (text, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let stable = u8::from(suffix.is_none());
    Some((major, minor, patch, stable))
}

/// 一次查新版的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckReport {
    /// 这个来源不需要查（本地/Kind 写的/固定提交）。
    Skipped,
    /// commit 没变，没有下载。
    Unchanged,
    /// commit 变了但整份 hash 没变，只更新 seen_commit。
    SameContent,
    /// 有新版，已记一条 pending 上游。
    NewVersion(Box<UpstreamRecord>),
    /// 解析或取包失败，已记一行，不挡页面。
    Failed(String),
}

/// 上游新版本的状态；撤销/决定在后面的票里接。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamStatus {
    Pending,
    Superseded,
    Accepted,
    Rejected,
}

impl UpstreamStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Superseded => "superseded",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "pending" => Some(Self::Pending),
            "superseded" => Some(Self::Superseded),
            "accepted" => Some(Self::Accepted),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }
}

/// 上游改的一个文件。前后 hash/大小/权限与复制版改动同一套形状。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamFile {
    pub path: PathBuf,
    pub action: crate::model::ChangeAction,
    pub before: Option<crate::tree::FileMeta>,
    pub after: Option<crate::tree::FileMeta>,
    /// 可执行位或脚本类扩展名；机械判据，不是语义判断。
    pub risky: bool,
}

/// 上游改的文件也在这份复制版里改过的「一处」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamTouch {
    pub copy_id: String,
    pub place: Place,
    pub path: PathBuf,
}

/// 一次新版本：from/to 版本、release/tag/commit、说明、改动、touches、风险数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamRecord {
    pub id: i64,
    pub origin_id: String,
    pub from_version: u32,
    pub to_version: u32,
    pub from_commit: Option<String>,
    pub to_commit: Option<String>,
    pub version_label: String,
    pub release: Option<String>,
    pub tag: Option<String>,
    pub title: String,
    pub notes: String,
    /// 新版内容的整份 sha256，后面采用时按这个校验。
    pub to_hash: String,
    pub risky: u32,
    pub status: UpstreamStatus,
    pub checked_at: i64,
    pub files: Vec<UpstreamFile>,
    pub touches: Vec<UpstreamTouch>,
}

/// 新版本要决定的「一处」：直接用原件，或个人份，或某个项目份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamPlace {
    Origin,
    Personal,
    Project(String),
}

impl UpstreamPlace {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Origin => "origin",
            Self::Personal => "personal",
            Self::Project(_) => "project",
        }
    }

    pub fn project_id(&self) -> &str {
        match self {
            Self::Project(project) => project,
            Self::Origin | Self::Personal => "",
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Origin => "直接用原件".to_owned(),
            Self::Personal => "个人份".to_owned(),
            Self::Project(project) => format!("项目 {project}"),
        }
    }
}

/// 四选一；直接用原件处没有「更新保留改动」（没有复制版可合）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamChoice {
    UpdateKeep,
    Replace,
    Skip,
    Never,
}

impl UpstreamChoice {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UpdateKeep => "update_keep",
            Self::Replace => "replace",
            Self::Skip => "skip",
            Self::Never => "never",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "update_keep" => Some(Self::UpdateKeep),
            "replace" => Some(Self::Replace),
            "skip" => Some(Self::Skip),
            "never" => Some(Self::Never),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamDecision {
    pub place: UpstreamPlace,
    pub choice: UpstreamChoice,
    pub at: i64,
}

/// 一处新版本的当前决定状态；all places 都有决定才 resolved。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamDecisionState {
    pub upstream_id: i64,
    pub origin_id: String,
    pub places: Vec<UpstreamPlace>,
    pub decisions: Vec<UpstreamDecision>,
    pub never: Vec<UpstreamPlace>,
    pub resolved: bool,
}

/// 一次决议执行的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamApplied {
    pub upstream_id: i64,
    pub origin_id: String,
    /// 有 replace 时原件换到的版本；全是 skip/never 就还是旧版。
    pub origin_version: u32,
    pub replaced: Vec<UpstreamPlace>,
    pub skipped: Vec<UpstreamPlace>,
    pub never: Vec<UpstreamPlace>,
}

/// apply 的结果：还差合并的稿、或几处选择不一致要先钉旧版时，先不写。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamApply {
    Applied(UpstreamApplied),
    NeedsMerge(Vec<UpstreamPlace>),
    /// 一处要新版、一处这次不更新：先让 Kind 把留旧版的那处钉住，原件才换。
    NeedsPin(Vec<UpstreamPlace>),
}

/// 一次检查的流水（成功也记，失败必记一行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamCheck {
    pub id: i64,
    pub origin_id: String,
    pub checked_at: i64,
    pub ok: bool,
    pub outcome: String,
    pub error: Option<String>,
    pub seen_commit: Option<String>,
}

#[cfg(test)]
#[path = "upstream_tests.rs"]
mod tests;

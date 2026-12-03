//! 真实 GitHub 上游服务层：REST 查询、tarball 下载解包、启动检查与 Kind 按需检查。
//!
//! 'skillstore' 里的 'GitHubApi' 是 HTTP 接缝；这里实现真实请求。节奏照 Hermes/
//! OpenClaw：服务启动查一次，Kind 用 'skill_upstream_check' 工具按需查一次，没有
//! 定时器，也没有 24 小时间隔。失败只在库里记一行，不挡页面。

use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use skillstore::{
    CheckReport, FetchedContent, GitHubApi, GitHubCommit, GitHubRelease, GitHubRepository,
    GitHubSource, GitHubTag, SkillStore,
};
use tools::{Tool, ToolCall, ToolCondition, ToolContext, ToolFailure, ToolFuture, ToolResult};

const USER_AGENT: &str = "aios-skillstore";
const DEFAULT_API_BASE: &str = "https://api.github.com";
const DEFAULT_ARCHIVE_BASE: &str = "https://codeload.github.com";

/// 真实 GitHub HTTP 实现；基地址可换，测试指向本地 mock。
pub(crate) struct HttpGitHubApi {
    client: reqwest::blocking::Client,
    api_base: String,
    archive_base: String,
}

impl Default for HttpGitHubApi {
    fn default() -> Self {
        Self::with_bases(DEFAULT_API_BASE, DEFAULT_ARCHIVE_BASE)
            .expect("默认 GitHub 客户端建不起来")
    }
}

impl HttpGitHubApi {
    pub(crate) fn with_bases(api_base: &str, archive_base: &str) -> Result<Self, String> {
        let client = reqwest::blocking::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|error| format!("建 GitHub HTTP 客户端失败：{error}"))?;
        Ok(Self {
            client,
            api_base: api_base.trim_end_matches('/').to_owned(),
            archive_base: archive_base.trim_end_matches('/').to_owned(),
        })
    }

    fn get(&self, url: &str, accept: &str) -> Result<reqwest::blocking::Response, String> {
        self.client
            .get(url)
            .header("Accept", accept)
            .send()
            .map_err(|error| format!("请求 GitHub 失败：{error}"))
    }

    fn json(&self, url: &str) -> Result<Value, String> {
        let response = self.get(url, "application/vnd.github+json")?;
        let status = response.status();
        if !status.is_success() {
            return Err(github_status_error(status.as_u16(), url));
        }
        response
            .json::<Value>()
            .map_err(|error| format!("读 GitHub 响应失败：{error}"))
    }
}

impl GitHubApi for HttpGitHubApi {
    fn latest_release(&self, repo: &str) -> Result<Option<GitHubRelease>, String> {
        let repo = validate_repo(repo)?;
        let url = format!("{}/repos/{repo}/releases/latest", self.api_base);
        let response = self.get(&url, "application/vnd.github+json")?;
        if response.status().as_u16() == 404 {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(github_status_error(response.status().as_u16(), &url));
        }
        let value = response
            .json::<Value>()
            .map_err(|error| format!("读 GitHub release 失败：{error}"))?;
        let tag = value
            .get("tag_name")
            .and_then(Value::as_str)
            .ok_or_else(|| "GitHub release 没给 tag_name".to_owned())?;
        Ok(Some(GitHubRelease {
            tag: tag.to_owned(),
            name: value
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            notes: value
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        }))
    }

    fn tags(&self, repo: &str) -> Result<Vec<GitHubTag>, String> {
        let repo = validate_repo(repo)?;
        let url = format!("{}/repos/{repo}/tags?per_page=100", self.api_base);
        let value = self.json(&url)?;
        let tags = value
            .as_array()
            .ok_or_else(|| "GitHub tags 返回的不是数组".to_owned())?;
        let mut result = Vec::with_capacity(tags.len());
        for tag in tags {
            let Some(name) = tag.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(commit) = tag
                .get("commit")
                .and_then(|commit| commit.get("sha"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            result.push(GitHubTag {
                name: name.to_owned(),
                commit: commit.to_owned(),
            });
        }
        Ok(result)
    }

    fn repository(&self, repo: &str) -> Result<GitHubRepository, String> {
        let repo = validate_repo(repo)?;
        let value = self.json(&format!("{}/repos/{repo}", self.api_base))?;
        let branch = value
            .get("default_branch")
            .and_then(Value::as_str)
            .filter(|branch| !branch.is_empty())
            .ok_or_else(|| "GitHub 没给默认分支".to_owned())?;
        Ok(GitHubRepository {
            default_branch: branch.to_owned(),
        })
    }

    fn commit(&self, repo: &str, reference: &str) -> Result<GitHubCommit, String> {
        let repo = validate_repo(repo)?;
        let encoded = encode_ref(reference);
        let url = format!("{}/repos/{repo}/commits/{encoded}", self.api_base);
        let value = self.json(&url)?;
        let sha = value
            .get("sha")
            .and_then(Value::as_str)
            .filter(|sha| !sha.is_empty())
            .ok_or_else(|| format!("GitHub 没给 {reference} 的 commit"))?;
        let message = value
            .get("commit")
            .and_then(|commit| commit.get("message"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        Ok(GitHubCommit {
            sha: sha.to_owned(),
            message,
        })
    }

    fn archive(&self, repo: &str, commit: &str) -> Result<FetchedContent, String> {
        let repo = validate_repo(repo)?;
        if !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(format!("commit 不是十六进制: {commit}"));
        }
        let url = format!("{}/{repo}/tar.gz/{commit}", self.archive_base);
        let response = self.get(&url, "application/octet-stream")?;
        let status = response.status();
        if !status.is_success() {
            return Err(github_status_error(status.as_u16(), &url));
        }
        let bytes = response
            .bytes()
            .map_err(|error| format!("下载 GitHub tarball 失败：{error}"))?;
        let directory = extract_tarball(&bytes)?;
        let root = archive_root(directory.path())?;
        Ok(FetchedContent::new(
            root,
            Some(std::sync::Arc::new(directory)),
        ))
    }
}

fn validate_repo(repo: &str) -> Result<&str, String> {
    let mut parts = repo.split('/');
    let owner = parts.next().unwrap_or_default();
    let name = parts.next().unwrap_or_default();
    if owner.is_empty()
        || name.is_empty()
        || parts.next().is_some()
        || !owner
            .bytes()
            .chain(name.bytes())
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(format!("GitHub repo 不是 owner/name: {repo}"));
    }
    Ok(repo)
}

fn encode_ref(reference: &str) -> String {
    let mut encoded = String::with_capacity(reference.len());
    for byte in reference.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn github_status_error(status: u16, url: &str) -> String {
    if status == 403 || status == 429 {
        return format!("GitHub 限流或拒绝（HTTP {status}）：{url}");
    }
    format!("GitHub 返回 HTTP {status}：{url}")
}

fn extract_tarball(bytes: &[u8]) -> Result<tempfile::TempDir, String> {
    let directory = tempfile::tempdir().map_err(|error| format!("建临时目录失败：{error}"))?;
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|error| format!("tarball 打不开：{error}"))?;
    let mut root: Option<PathBuf> = None;
    for entry in entries {
        let mut entry = entry.map_err(|error| format!("读 tarball 项失败：{error}"))?;
        let archive_type = entry.header().entry_type();
        if archive_type.is_pax_global_extensions()
            || archive_type.is_pax_local_extensions()
            || archive_type.is_gnu_longname()
            || archive_type.is_gnu_longlink()
            || archive_type.is_gnu_sparse()
        {
            continue;
        }
        let path = entry
            .path()
            .map_err(|error| format!("读 tarball 路径失败：{error}"))?
            .into_owned();
        let relative = strip_archive_root(&path, &mut root)?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        let root_dir = root
            .as_ref()
            .ok_or_else(|| "tarball 没有根目录".to_owned())?;
        let target = directory.path().join(root_dir).join(&relative);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        if kind.is_file() {
            let mut file = std::fs::File::create(&target).map_err(|error| error.to_string())?;
            std::io::copy(&mut entry, &mut file).map_err(|error| error.to_string())?;
            let mode = entry.header().mode().unwrap_or(0o644) & 0o777;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode))
                .map_err(|error| error.to_string())?;
        } else if kind.is_symlink() {
            let link = entry
                .link_name()
                .map_err(|error| format!("读符号链接失败：{error}"))?
                .ok_or_else(|| "tarball 的符号链接没有目标".to_owned())?;
            if link.is_absolute()
                || link
                    .components()
                    .any(|component| matches!(component, Component::ParentDir | Component::RootDir))
            {
                return Err(format!("tarball 的符号链接指到包外：{}", link.display()));
            }
            std::os::unix::fs::symlink(link, &target).map_err(|error| error.to_string())?;
        } else {
            return Err(format!("tarball 有不支持的项类型：{}", path.display()));
        }
    }
    Ok(directory)
}

fn archive_root(directory: &Path) -> Result<PathBuf, String> {
    let mut entries = std::fs::read_dir(directory)
        .map_err(|error| format!("读解包目录失败：{error}"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    match entries.as_slice() {
        [only] if only.path().is_dir() => Ok(only.path()),
        _ => Err(format!(
            "GitHub tarball 不是单个根目录: {:?}",
            entries
                .iter()
                .map(std::fs::DirEntry::file_name)
                .collect::<Vec<_>>()
        )),
    }
}

fn strip_archive_root(path: &Path, root: &mut Option<PathBuf>) -> Result<PathBuf, String> {
    let mut components = path.components();
    let Some(Component::Normal(first)) = components.next() else {
        return Err(format!("tarball 路径不合法：{}", path.display()));
    };
    if let Some(root) = root {
        if root.as_os_str() != first {
            return Err(format!("tarball 有多个根目录：{}", path.display()));
        }
    } else {
        *root = Some(PathBuf::from(first));
    }
    let rest = components.as_path().to_path_buf();
    if rest.is_absolute()
        || rest
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::RootDir))
    {
        return Err(format!("tarball 路径不在根目录里：{}", path.display()));
    }
    Ok(rest)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn github_source() -> GitHubSource<HttpGitHubApi> {
    GitHubSource::new(HttpGitHubApi::default())
}

/// 查所有配了 GitHub 来源的原件；本地/固定提交/内置/插件不在这里查。
pub(crate) fn check_github_origins(
    data_dir: &Path,
    at: i64,
) -> Result<Vec<(String, CheckReport)>, String> {
    if !data_dir.join(skillstore::SKILLS_DB_FILE).is_file() {
        return Ok(Vec::new());
    }
    let store = SkillStore::open(data_dir).map_err(|error| format!("技能库打不开：{error}"))?;
    let mut source = None;
    let mut reports = Vec::new();
    for origin in store.list_origins().map_err(|error| error.to_string())? {
        let Some(stored) = store
            .source(&origin.id)
            .map_err(|error| error.to_string())?
        else {
            continue;
        };
        if !stored.spec.kind.is_github() {
            continue;
        }
        let source = source.get_or_insert_with(github_source);
        match store.check_origin(source, &origin.id, at) {
            Ok(report) => {
                if let CheckReport::Failed(error) = &report {
                    eprintln!("技能 {} 查新版失败（记了一行）：{error}", origin.id);
                }
                reports.push((origin.id, report));
            }
            Err(error) => {
                let message = format!("查新版落库失败：{error}");
                eprintln!("技能 {} 查新版失败：{message}", origin.id);
                reports.push((origin.id, CheckReport::Failed(message)));
            }
        }
    }
    Ok(reports)
}

/// 查一个原件的 GitHub 来源；没配来源或不是 GitHub 时返回 Skipped。
pub(crate) fn check_github_origin(
    data_dir: &Path,
    origin_id: &str,
    at: i64,
) -> Result<CheckReport, String> {
    let store = SkillStore::open(data_dir).map_err(|error| format!("技能库打不开：{error}"))?;
    let origin = store
        .origin(origin_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("技能不存在: {origin_id}"))?;
    let Some(stored) = store
        .source(&origin.id)
        .map_err(|error| error.to_string())?
    else {
        return Ok(CheckReport::Skipped);
    };
    if !stored.spec.kind.is_github() {
        return Ok(CheckReport::Skipped);
    }
    store
        .check_origin(&github_source(), &origin.id, at)
        .map_err(|error| error.to_string())
}

/// 服务启动时在后台查一次；不挡根会话打开，也不在 e2e 回放里发真请求。
pub(crate) fn spawn_startup_check(
    data_dir: PathBuf,
    events: tokio::sync::broadcast::Sender<crate::protocol::ServiceEvent>,
) {
    if crate::e2e_legacy_mode() {
        return;
    }
    // 还没有技能库就没有配过来源；连后台任务都不开，别在无技能的数据目录里建库。
    if !data_dir.join(skillstore::SKILLS_DB_FILE).is_file() {
        return;
    }
    tokio::spawn(async move {
        let check_dir = data_dir.clone();
        let joined =
            tokio::task::spawn_blocking(move || check_github_origins(&check_dir, now_ms())).await;
        match joined {
            Ok(Ok(reports)) => {
                for (origin_id, report) in reports {
                    if matches!(report, CheckReport::NewVersion(_)) {
                        // 上游有新版也是能力变化：只发 abilities/changed（和 RootHost 同名），现在页按它重读。
                        let event = crate::protocol::ServiceEvent {
                            seq: 0,
                            time: 0,
                            event_type: "abilities/changed".to_owned(),
                            data: json!({ "skillId": origin_id }),
                            cause: None,
                        };
                        let _delivered = events.send(event).unwrap_or(0);
                    }
                }
            }
            Ok(Err(error)) => eprintln!("启动查技能新版失败：{error}"),
            Err(error) => eprintln!("启动查技能新版的任务没跑完：{error}"),
        }
    });
}

fn report_json(origin_id: &str, report: &CheckReport) -> Value {
    match report {
        CheckReport::Skipped => json!({
            "skillId": origin_id,
            "outcome": "skipped",
            "reason": "这个来源不在网上查新版（本地、固定提交、内置或插件来源）",
        }),
        CheckReport::Unchanged => json!({
            "skillId": origin_id,
            "outcome": "unchanged",
            "reason": "commit 没变，没有下载",
        }),
        CheckReport::SameContent => json!({
            "skillId": origin_id,
            "outcome": "same_content",
            "reason": "commit 变了，但整份 hash 没变；只更新了 seen_commit",
        }),
        CheckReport::NewVersion(record) => json!({
            "skillId": origin_id,
            "outcome": "new_version",
            "upstreamId": record.id,
            "title": record.title,
            "fromVersion": record.from_version,
            "toVersion": record.to_version,
            "fromCommit": record.from_commit,
            "toCommit": record.to_commit,
            "changed": record.files.len(),
            "touches": record.touches.len(),
            "risky": record.risky,
        }),
        CheckReport::Failed(error) => json!({
            "skillId": origin_id,
            "outcome": "failed",
            "reason": error,
        }),
    }
}

/// Kind 按需查新版；不自定间隔，没有定时器。
pub(crate) struct SkillUpstreamCheckTool {
    data_dir: PathBuf,
}

impl SkillUpstreamCheckTool {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl Tool for SkillUpstreamCheckTool {
    fn name(&self) -> &str {
        "skill_upstream_check"
    }

    fn description(&self) -> &str {
        "Check GitHub-backed skill origins for a newer release/tag/head right now. Pass skillId to check one skill, or omit it to check all. Only compares commits first and downloads the archive only when the commit changed. Failures are stored as one check row and never block the ability page. There is no timer or 24h interval: call this when the user asks whether a skill has a new version."
    }

    fn parameters(&self) -> &Value {
        static PARAMETERS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| {
            json!({
                "type": "object",
                "properties": {
                    "skillId": {
                        "type": "string",
                        "description": "Kebab-case skill id from the ability page or aios_query skill topic. Omit to check every GitHub-backed origin."
                    }
                }
            })
        })
    }

    fn condition(&self) -> ToolCondition {
        ToolCondition::Always
    }

    fn execute<'a>(
        &'a self,
        call: ToolCall,
        _context: &'a ToolContext,
    ) -> ToolFuture<'a, ToolResult> {
        Box::pin(async move {
            let args = match serde_json::from_str::<Value>(&call.arguments) {
                Ok(value) => value,
                Err(error) => {
                    return ToolResult::error(
                        call.id,
                        ToolFailure::plain(format!("arguments must be a JSON object: {error}")),
                    );
                }
            };
            let skill_id = args
                .get("skillId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            let data_dir = self.data_dir.clone();
            let joined = tokio::task::spawn_blocking(move || {
                let at = now_ms();
                match skill_id {
                    Some(skill_id) => check_github_origin(&data_dir, &skill_id, at)
                        .map(|report| vec![(skill_id, report)]),
                    None => check_github_origins(&data_dir, at),
                }
            })
            .await;
            match joined {
                Ok(Ok(reports)) => {
                    let checked: Vec<Value> = reports
                        .iter()
                        .map(|(origin_id, report)| report_json(origin_id, report))
                        .collect();
                    ToolResult::success(
                        call.id,
                        serde_json::to_string_pretty(&json!({
                            "checked": checked,
                            "next": "If outcome is new_version, the ability page now shows it under 现在 › 等你决定. Do not choose for the user; the four choices are theirs."
                        }))
                        .unwrap_or_else(|_| "查完了，但结果序列化失败".to_owned()),
                    )
                }
                Ok(Err(error)) => ToolResult::error(call.id, ToolFailure::plain(error)),
                Err(error) => ToolResult::error(
                    call.id,
                    ToolFailure::plain(format!("查新版的任务没跑完：{error}")),
                ),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skillstore::{SourceKind, SourceSpec, StoredSource, UpstreamSource};

    fn tar_gz(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        {
            let mut builder = tar::Builder::new(&mut encoder);
            for (path, bytes, mode) in files {
                let mut header = tar::Header::new_gnu();
                header.set_size(bytes.len() as u64);
                header.set_mode(*mode);
                header.set_cksum();
                builder
                    .append_data(&mut header, format!("owner-repo-abc/{path}"), *bytes)
                    .unwrap();
            }
            builder.finish().unwrap();
        }
        encoder.finish().unwrap()
    }

    #[test]
    fn tarball_extracts_root_and_keeps_executable_bit() {
        let bytes = tar_gz(&[
            ("SKILL.md", b"body\n", 0o644),
            ("run.sh", b"#!/bin/sh\n", 0o755),
        ]);
        let directory = extract_tarball(&bytes).unwrap();
        let root = archive_root(directory.path()).unwrap();
        assert_eq!(std::fs::read(root.join("SKILL.md")).unwrap(), b"body\n");
        let mode = std::fs::metadata(root.join("run.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    #[test]
    fn tarball_refuses_paths_outside_its_root() {
        let mut root = None;
        let error = strip_archive_root(Path::new("root/../../escape"), &mut root).unwrap_err();
        assert!(error.contains("不在根目录里"), "{error}");
        let mut root = Some(PathBuf::from("one"));
        let error = strip_archive_root(Path::new("two/SKILL.md"), &mut root).unwrap_err();
        assert!(error.contains("多个根目录"), "{error}");
    }

    #[test]
    fn non_github_sources_are_skipped_without_network() {
        let data = tempfile::tempdir().unwrap();
        let skills = data.path().join("skills");
        std::fs::create_dir_all(skills.join("foo")).unwrap();
        std::fs::write(skills.join("foo/SKILL.md"), b"body").unwrap();
        let store = SkillStore::open(data.path()).unwrap();
        store
            .register_local_origins(&[skillstore::LocalRoot::new(skills, true)], 1_000)
            .unwrap();
        let reports = check_github_origins(data.path(), 2_000).unwrap();
        assert!(reports.is_empty());
        let report = check_github_origin(data.path(), "foo", 2_000).unwrap();
        assert_eq!(report, CheckReport::Skipped);
    }

    #[test]
    fn http_api_follows_release_tags_head_and_reads_the_archive() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let server = runtime.block_on(wiremock::MockServer::start());
        let archive = tar_gz(&[("skills/foo/SKILL.md", b"hello\n", 0o644)]);
        runtime.block_on(async {
            use wiremock::matchers::{method, path};
            use wiremock::{Mock, ResponseTemplate};
            Mock::given(method("GET"))
                .and(path("/repos/owner/repo/releases/latest"))
                .respond_with(ResponseTemplate::new(404))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/repos/owner/repo/tags"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/repos/owner/repo"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "default_branch": "main"
                })))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/repos/owner/repo/commits/main"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "sha": "abc123",
                    "commit": {"message": "head move"}
                })))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/owner/repo/tar.gz/abc123"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(archive.clone()))
                .mount(&server)
                .await;
        });
        let api = HttpGitHubApi::with_bases(&server.uri(), &server.uri()).unwrap();
        let source = GitHubSource::new(api);
        let stored = StoredSource {
            spec: SourceSpec {
                kind: SourceKind::GithubRelease,
                repo: Some("owner/repo".to_owned()),
                path: Some("skills/foo".to_owned()),
                git_ref: None,
                commit: None,
                license: None,
            },
            seen_commit: None,
            checked_at: None,
            last_error: None,
        };
        let resolved = source.resolve(&stored).unwrap();
        assert_eq!(resolved.version_label, "branch");
        assert_eq!(resolved.commit.as_deref(), Some("abc123"));
        let fetched = source.fetch(&stored, &resolved).unwrap();
        assert_eq!(
            std::fs::read(fetched.path().join("SKILL.md")).unwrap(),
            b"hello\n"
        );
    }

    #[tokio::test]
    async fn startup_check_without_a_skill_store_does_nothing() {
        let data = tempfile::tempdir().unwrap();
        let (events, _receiver) = tokio::sync::broadcast::channel(1);
        spawn_startup_check(data.path().to_path_buf(), events);
        tokio::task::yield_now().await;
        let reports = check_github_origins(data.path(), 1_000).unwrap();
        assert!(reports.is_empty());
        assert!(
            !data.path().join(skillstore::SKILLS_DB_FILE).exists(),
            "没有技能库时不要建库"
        );
    }

    /// 真网络：只有显式设 AIOS_REAL_GITHUB=1 才跑；证据里要贴这一条的输出。
    #[test]
    fn real_github_checks_a_public_skill_repository() {
        if std::env::var("AIOS_REAL_GITHUB").as_deref() != Ok("1") {
            eprintln!("skip: set AIOS_REAL_GITHUB=1 to hit github.com");
            return;
        }
        let data = tempfile::tempdir().unwrap();
        let skills = data.path().join("skills");
        std::fs::create_dir_all(skills.join("skill-creator")).unwrap();
        std::fs::write(
            skills.join("skill-creator/SKILL.md"),
            "---\nname: skill-creator\ndescription: local fixture\n---\n",
        )
        .unwrap();
        let store = SkillStore::open(data.path()).unwrap();
        store
            .register_local_origins(&[skillstore::LocalRoot::new(skills, true)], 1_000)
            .unwrap();
        store
            .set_source(
                "skill-creator",
                SourceSpec {
                    kind: SourceKind::GithubRelease,
                    repo: Some("anthropics/skills".to_owned()),
                    path: Some("skills/skill-creator".to_owned()),
                    git_ref: None,
                    commit: Some("0000000000000000000000000000000000000000".to_owned()),
                    license: None,
                },
                1_100,
            )
            .unwrap();
        let reports = check_github_origins(data.path(), 2_000).unwrap();
        let Some((_, CheckReport::NewVersion(record))) = reports
            .iter()
            .find(|(origin_id, _)| origin_id == "skill-creator")
        else {
            panic!("公开仓库应该解析出一个版本: {reports:?}");
        };
        let record = record.clone();
        assert!(record.to_commit.as_ref().is_some_and(|c| c.len() == 40));
        assert!(record.to_hash.len() == 64);
        assert!(!record.files.is_empty());
        assert_eq!(
            record.from_commit.as_deref(),
            Some("0000000000000000000000000000000000000000"),
            "from 是配置里记录的旧 commit"
        );
        eprintln!(
            "real github: repo=anthropics/skills path=skills/skill-creator label={} commit={} hash={} files={} risky={}",
            record.version_label,
            record.to_commit.as_deref().unwrap_or("?"),
            record.to_hash,
            record.files.len(),
            record.risky
        );
        let second = check_github_origin(data.path(), "skill-creator", 3_000).unwrap();
        assert_eq!(second, CheckReport::Unchanged, "commit 没变不再下载");
    }
}

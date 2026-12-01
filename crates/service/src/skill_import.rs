//! Kind 的导入工具：取包到预览、保存补全草稿。安装本身要用户在确认卡上点，不在工具里。
//!
//! 取包支持 GitHub 地址和本机文件夹；GitHub 用 codeload 的 zip 包（服务已有 zip/reqwest），
//! 解到临时目录后交给 skillstore 复制进数据目录。工具只给 Kind 根会话。

use std::fs;
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use skillstore::{ImportDraft, ImportPreview, SkillStore, SourceKind, SourceSpec};
use tools::{Tool, ToolCall, ToolCondition, ToolContext, ToolFailure, ToolFuture, ToolResult};

pub(crate) struct SkillImportFetchTool {
    data_dir: PathBuf,
}

impl SkillImportFetchTool {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl Tool for SkillImportFetchTool {
    fn name(&self) -> &str {
        "skill_import_fetch"
    }

    fn description(&self) -> &str {
        "Fetch a skill package into AIOS's import preview. Use this when the user asks to install a skill and gives a GitHub URL (repo, tree or blob) or a local folder. Returns importId, the absolute packagePath and the candidate skills with their file lists. After this, read the UTF-8 files you need with read in 50KB/2000-line chunks (say clearly which files you did not finish), then call skill_import_draft for each skill the user wants. Do not install by yourself; the user confirms the install card."
    }

    fn parameters(&self) -> &Value {
        static PARAMETERS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| {
            json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "GitHub https URL: repo root, /tree/<ref>/<path>, or /blob/<ref>/<file>."},
                    "path": {"type": "string", "description": "Absolute local folder (or ~/...) that contains the skill package. Exactly one of url/path."}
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
            let url = args.get("url").and_then(Value::as_str).map(str::trim);
            let path = args.get("path").and_then(Value::as_str).map(str::trim);
            let preview = match (url, path) {
                (Some(url), None) => match fetch_github(url, &self.data_dir).await {
                    Ok(preview) => preview,
                    Err(error) => {
                        return ToolResult::error(call.id, ToolFailure::plain(error));
                    }
                },
                (None, Some(path)) => {
                    let path = match absolute_path(path) {
                        Ok(path) => path,
                        Err(error) => {
                            return ToolResult::error(call.id, ToolFailure::plain(error));
                        }
                    };
                    if !path.is_dir() {
                        return ToolResult::error(
                            call.id,
                            ToolFailure::plain(format!("本地包不是文件夹: {}", path.display())),
                        );
                    }
                    let store = match SkillStore::open(&self.data_dir) {
                        Ok(store) => store,
                        Err(error) => {
                            return ToolResult::error(
                                call.id,
                                ToolFailure::plain(format!("技能库打不开：{error}")),
                            );
                        }
                    };
                    let source = SourceSpec {
                        kind: SourceKind::Local,
                        repo: None,
                        path: None,
                        git_ref: None,
                        commit: None,
                        license: None,
                    };
                    match store.start_import(source, &path, now_ms()) {
                        Ok(preview) => preview,
                        Err(error) => {
                            return ToolResult::error(
                                call.id,
                                ToolFailure::plain(format!("取本地包失败：{error}")),
                            );
                        }
                    }
                }
                _ => {
                    return ToolResult::error(
                        call.id,
                        ToolFailure::plain("url 和 path 二选一，不能都给或都不给"),
                    );
                }
            };
            ToolResult::success(
                call.id,
                serde_json::to_string_pretty(&preview_json(&preview))
                    .unwrap_or_else(|_| "预览生成了，但序列化失败".to_owned()),
            )
        })
    }
}

pub(crate) struct SkillImportDraftTool {
    data_dir: PathBuf,
}

impl SkillImportDraftTool {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl Tool for SkillImportDraftTool {
    fn name(&self) -> &str {
        "skill_import_draft"
    }

    fn description(&self) -> &str {
        "Save the completion for one imported skill: name, when to use it, and the rest of the draft (acts/notes/refs/entry/added). Write these from the files you actually read; mark every field you supplied in added, with where it came from. A skill with no when cannot be selected for install. This only saves the draft; the user still confirms the install card. Do not install by yourself."
    }

    fn parameters(&self) -> &Value {
        static PARAMETERS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| {
            json!({
                "type": "object",
                "properties": {
                    "importId": {"type": "integer", "description": "importId from skill_import_fetch."},
                    "skillId": {"type": "integer", "description": "skillId from skill_import_fetch."},
                    "name": {"type": "string", "description": "Kebab-case skill name."},
                    "when": {"type": "string", "description": "One sentence: when the skill should be used. Missing when means it cannot be installed."},
                    "acts": {"type": "array", "description": "What loading this skill will make Kind do, each with kind/what/when/file/quote/runs."},
                    "notes": {"type": "array", "description": "Facts the user should see, with where they came from."},
                    "refs": {"type": "array", "description": "Referenced files or URLs."},
                    "entry": {"type": "string", "description": "The file that is the body entry, if it is not SKILL.md."},
                    "added": {"type": "array", "description": "Fields you filled, each with where it came from."}
                },
                "required": ["importId", "skillId", "name", "when"]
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
            let Some(import_id) = args.get("importId").and_then(Value::as_i64) else {
                return ToolResult::error(call.id, ToolFailure::plain("importId 必须是整数"));
            };
            let Some(skill_id) = args.get("skillId").and_then(Value::as_i64) else {
                return ToolResult::error(call.id, ToolFailure::plain("skillId 必须是整数"));
            };
            let Some(name) = args.get("name").and_then(Value::as_str) else {
                return ToolResult::error(call.id, ToolFailure::plain("name 不能为空"));
            };
            let Some(when) = args.get("when").and_then(Value::as_str) else {
                return ToolResult::error(call.id, ToolFailure::plain("when 不能为空"));
            };
            let body = json!({
                "acts": args.get("acts").cloned().unwrap_or_else(|| json!([])),
                "notes": args.get("notes").cloned().unwrap_or_else(|| json!([])),
                "refs": args.get("refs").cloned().unwrap_or_else(|| json!([])),
                "entry": args.get("entry").cloned().unwrap_or(Value::Null),
                "added": args.get("added").cloned().unwrap_or_else(|| json!([])),
            });
            let store = match SkillStore::open(&self.data_dir) {
                Ok(store) => store,
                Err(error) => {
                    return ToolResult::error(
                        call.id,
                        ToolFailure::plain(format!("技能库打不开：{error}")),
                    );
                }
            };
            let draft = ImportDraft {
                name: Some(name.trim().to_owned()),
                when_text: Some(when.trim().to_owned()),
                json: body.to_string(),
            };
            match store.save_import_draft(import_id, skill_id, draft, now_ms()) {
                Ok(()) => ToolResult::success(
                    call.id,
                    serde_json::to_string_pretty(&json!({
                        "saved": true,
                        "importId": import_id,
                        "skillId": skill_id,
                        "name": name.trim(),
                        "when": when.trim(),
                    }))
                    .unwrap_or_else(|_| "草稿已保存".to_owned()),
                ),
                Err(error) => {
                    ToolResult::error(call.id, ToolFailure::plain(format!("草稿没保存：{error}")))
                }
            }
        })
    }
}

fn preview_json(preview: &ImportPreview) -> Value {
    let skills: Vec<Value> = preview
        .skills
        .iter()
        .map(|skill| {
            let files: Vec<Value> = skill
                .files
                .iter()
                .map(|file| {
                    json!({
                        "path": file.path.display().to_string(),
                        "size": file.size,
                        "executable": file.executable,
                        "binary": file.binary,
                        "symlink": file.symlink,
                        "previewable": file.previewable,
                    })
                })
                .collect();
            json!({
                "skillId": skill.id,
                "scopePath": skill.scope_path.display().to_string(),
                "entryFile": skill.entry_file.display().to_string(),
                "entryKind": skill.kind.as_str(),
                "suggestedName": skill.suggested_name,
                "totalBytes": skill.total_bytes,
                "files": files,
            })
        })
        .collect();
    json!({
        "importId": preview.id,
        "packagePath": preview.package_path.display().to_string(),
        "source": {
            "kind": preview.source.kind.as_str(),
            "repo": preview.source.repo,
            "path": preview.source.path,
            "gitRef": preview.source.git_ref,
            "commit": preview.source.commit,
            "license": preview.source.license,
        },
        "skills": skills,
        "next": "Read the UTF-8 files you need, then call skill_import_draft for each skill the user wants. The files are under packagePath/scopePath. Do not install by yourself."
    })
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn absolute_path(input: &str) -> Result<PathBuf, String> {
    let path = if let Some(rest) = input.strip_prefix("~/") {
        match std::env::var_os("HOME") {
            Some(home) => PathBuf::from(home).join(rest),
            None => return Err("找不到 HOME，~/ 展开不了".to_owned()),
        }
    } else {
        PathBuf::from(input)
    };
    if !path.is_absolute() {
        return Err(format!("路径要写全（以 / 或 ~/ 开头）: {input}"));
    }
    Ok(path)
}

struct GitHubTarget {
    repo: String,
    git_ref: Option<String>,
    path: Option<String>,
}

fn parse_github_url(url: &str) -> Result<GitHubTarget, String> {
    let url = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .trim_end_matches('/');
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
        .ok_or_else(|| format!("只认 github.com 的地址: {url}"))?;
    let parts: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
    if parts.len() < 2 {
        return Err(format!("GitHub 地址缺 owner/repo: {url}"));
    }
    let repo = format!("{}/{}", parts[0], parts[1]);
    if parts.len() == 2 {
        return Ok(GitHubTarget {
            repo,
            git_ref: None,
            path: None,
        });
    }
    let kind = parts[2];
    let reference = parts
        .get(3)
        .filter(|reference| !reference.is_empty())
        .ok_or_else(|| format!("GitHub 地址缺 ref: {url}"))?;
    let path = parts[4..].join("/");
    match kind {
        "tree" | "blob" => Ok(GitHubTarget {
            repo,
            git_ref: Some((*reference).to_owned()),
            path: (!path.is_empty()).then_some(path),
        }),
        _ => Err(format!("GitHub 地址只认仓库根、/tree 或 /blob: {url}")),
    }
}

async fn fetch_github(url: &str, data_dir: &Path) -> Result<ImportPreview, String> {
    let target = parse_github_url(url)?;
    let client = reqwest::Client::builder()
        .user_agent("aios-skillstore")
        .build()
        .map_err(|error| format!("建 HTTP 客户端失败：{error}"))?;
    let (git_ref, commit) = match target.git_ref.clone() {
        Some(reference) => {
            let commit = github_commit(&client, &target.repo, &reference).await?;
            (reference, commit)
        }
        None => {
            let repo = github_json(
                &client,
                &format!("https://api.github.com/repos/{}", target.repo),
            )
            .await?;
            let branch = repo
                .get("default_branch")
                .and_then(Value::as_str)
                .ok_or_else(|| "GitHub 没给默认分支".to_owned())?
                .to_owned();
            let commit = github_commit(&client, &target.repo, &branch).await?;
            (branch, commit)
        }
    };
    let zip_url = format!("https://codeload.github.com/{}/zip/{}", target.repo, commit);
    let response = client
        .get(&zip_url)
        .send()
        .await
        .map_err(|error| format!("下载 zip 失败：{error}"))?;
    if !response.status().is_success() {
        return Err(format!("下载 zip 返回 {}", response.status()));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| format!("读 zip 失败：{error}"))?;
    let temporary = tempfile::tempdir().map_err(|error| format!("建临时目录失败：{error}"))?;
    extract_zip(&bytes, temporary.path())?;
    let package = match target.path.as_deref().filter(|path| !path.is_empty()) {
        Some(path) => temporary.path().join(path),
        None => temporary.path().to_path_buf(),
    };
    let package = if package.is_file() {
        let directory = temporary.path().join("blob-package");
        fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let name = package
            .file_name()
            .ok_or_else(|| "blob 没有文件名".to_owned())?;
        fs::copy(&package, directory.join(name)).map_err(|error| error.to_string())?;
        directory
    } else if package.is_dir() {
        package
    } else {
        return Err(format!("GitHub 包里没有这个路径: {}", package.display()));
    };
    let source = SourceSpec {
        kind: SourceKind::Branch,
        repo: Some(target.repo),
        path: target.path,
        git_ref: Some(git_ref),
        commit: Some(commit),
        license: None,
    };
    let store = SkillStore::open(data_dir).map_err(|error| format!("技能库打不开：{error}"))?;
    store
        .start_import(source, &package, now_ms())
        .map_err(|error| format!("取 GitHub 包失败：{error}"))
}

async fn github_commit(
    client: &reqwest::Client,
    repo: &str,
    reference: &str,
) -> Result<String, String> {
    let reference = reference.replace('/', "%2F");
    let value = github_json(
        client,
        &format!("https://api.github.com/repos/{repo}/commits/{reference}"),
    )
    .await?;
    value
        .get("sha")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("GitHub 没给 {reference} 的 commit"))
}

async fn github_json(client: &reqwest::Client, url: &str) -> Result<Value, String> {
    let response = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|error| format!("请求 GitHub 失败：{error}"))?;
    if !response.status().is_success() {
        return Err(format!("GitHub 返回 {}: {url}", response.status()));
    }
    response
        .json::<Value>()
        .await
        .map_err(|error| format!("读 GitHub 响应失败：{error}"))
}

fn extract_zip(bytes: &[u8], destination: &Path) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes.to_vec()))
        .map_err(|error| format!("zip 打不开：{error}"))?;
    let root = archive
        .by_index(0)
        .ok()
        .and_then(|entry| entry.enclosed_name())
        .and_then(|name| {
            name.components()
                .next()
                .map(|component| component.as_os_str().to_owned())
        })
        .ok_or_else(|| "zip 是空的".to_owned())?;
    let root = PathBuf::from(root);
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| format!("读 zip 第 {index} 项失败：{error}"))?;
        let Some(name) = entry.enclosed_name() else {
            continue;
        };
        let relative = name.strip_prefix(&root).unwrap_or(&name);
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .next()
                .is_some_and(|component| component.as_os_str() == "__MACOSX")
        {
            continue;
        }
        let target = destination.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let mut file = fs::File::create(&target).map_err(|error| error.to_string())?;
        std::io::copy(&mut entry, &mut file).map_err(|error| error.to_string())?;

        if let Some(mode) = entry.unix_mode() {
            fs::set_permissions(&target, fs::Permissions::from_mode(mode & 0o777))
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use tools::ToolSessionState;

    fn context(data_dir: &Path) -> ToolContext {
        ToolContext::with_session(
            data_dir.to_path_buf(),
            Arc::new(ToolSessionState::new(data_dir, "s")),
        )
    }

    #[test]
    fn github_urls_parse_repo_tree_and_blob() {
        let repo = parse_github_url("https://github.com/owner/repo").unwrap();
        assert_eq!(repo.repo, "owner/repo");
        assert!(repo.git_ref.is_none());
        assert!(repo.path.is_none());

        let tree = parse_github_url("https://github.com/owner/repo/tree/main/skills/foo").unwrap();
        assert_eq!(tree.git_ref.as_deref(), Some("main"));
        assert_eq!(tree.path.as_deref(), Some("skills/foo"));

        let blob =
            parse_github_url("https://github.com/owner/repo/blob/v1/tools/onboard.md").unwrap();
        assert_eq!(blob.git_ref.as_deref(), Some("v1"));
        assert_eq!(blob.path.as_deref(), Some("tools/onboard.md"));

        assert!(parse_github_url("https://example.com/owner/repo").is_err());
        assert!(parse_github_url("https://github.com/owner/repo/issues").is_err());
    }

    #[tokio::test]
    async fn local_fetch_and_draft_go_through_the_store() {
        let data = tempfile::tempdir().unwrap();
        let package = tempfile::tempdir().unwrap();
        fs::create_dir_all(package.path().join("foo")).unwrap();
        fs::write(package.path().join("foo/SKILL.md"), b"body").unwrap();
        let fetch = SkillImportFetchTool::new(data.path().to_path_buf());
        let call = ToolCall {
            id: "fetch-1".to_owned(),
            name: "skill_import_fetch".to_owned(),
            arguments: json!({"path": package.path().display().to_string()}).to_string(),
        };
        let result = fetch.execute(call, &context(data.path())).await;
        assert!(!result.is_error, "{}", result.content);
        let preview: Value = serde_json::from_str(&result.content).unwrap();
        let import_id = preview["importId"].as_i64().unwrap();
        let skill_id = preview["skills"][0]["skillId"].as_i64().unwrap();
        assert_eq!(preview["skills"][0]["suggestedName"], "foo");

        let draft = SkillImportDraftTool::new(data.path().to_path_buf());
        let call = ToolCall {
            id: "draft-1".to_owned(),
            name: "skill_import_draft".to_owned(),
            arguments: json!({
                "importId": import_id,
                "skillId": skill_id,
                "name": "foo",
                "when": "演示",
                "added": ["name", "when"]
            })
            .to_string(),
        };
        let result = draft.execute(call, &context(data.path())).await;
        assert!(!result.is_error, "{}", result.content);
        let store = SkillStore::open(data.path()).unwrap();
        let preview = store.import_preview(import_id).unwrap().unwrap();
        let saved = preview.skills[0].draft.as_ref().unwrap();
        assert_eq!(saved.name.as_deref(), Some("foo"));
        assert_eq!(saved.when_text.as_deref(), Some("演示"));
    }

    #[tokio::test]
    async fn a_relative_local_path_is_refused() {
        let data = tempfile::tempdir().unwrap();
        let tool = SkillImportFetchTool::new(data.path().to_path_buf());
        let call = ToolCall {
            id: "fetch-2".to_owned(),
            name: "skill_import_fetch".to_owned(),
            arguments: json!({"path": "relative/folder"}).to_string(),
        };
        let result = tool.execute(call, &context(data.path())).await;
        assert!(result.is_error);
        assert!(result.content.contains("路径要写全"), "{}", result.content);
    }
}

//! 能力页的读口：SkillList / SkillRead / SkillFileRead 都从这里出，页面只存一份。

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use skillstore::{
    ActOwner, Copy, LocalRoot, Origin, Place, SKILL_FILE, SKILL_RECORDS_DIR, SkillStore,
    UpstreamApply, UpstreamChoice, UpstreamDecisionState, UpstreamPlace, UsageTarget,
    project_folder, tree,
};

use crate::error::ServiceError;
use crate::protocol::{
    ObjectNoteView, SkillActView, SkillChangeView, SkillCopyVersionUsageView, SkillCopyView,
    SkillFileEntryView, SkillFileReadRequest, SkillFileReadResponse, SkillFileReadView,
    SkillListRequest, SkillListResponse, SkillReadRequest, SkillReadResponse, SkillReadView,
    SkillRowView, SkillStatsView, SkillUpstreamDecideRequest, SkillUpstreamDecisionResponse,
    SkillUpstreamDecisionView, SkillUpstreamFileView, SkillUpstreamPlaceView,
    SkillUpstreamTouchView, SkillUpstreamView, SkillVersionUsageView,
};
use crate::root_lifecycle::RootHost;

const PREVIEW_LIMIT: u64 = 256 * 1024;

/// 能力「谁在用」里的 heldBy：Kind 自带的 aios-* 技能、默认角色带的 investigator。
/// 不另存，和能力库同一份（D129）；步骤候选和「给角色配上」要按它排除。
pub(crate) fn held_by(skill_id: &str) -> Option<String> {
    if skill_id == "investigator" {
        return Some("默认角色".to_owned());
    }
    let bundled = tools::bundled_skills()
        .iter()
        .any(|skill| skill.name == skill_id);
    if bundled && skill_id.starts_with("aios-") {
        return Some("Kind".to_owned());
    }
    None
}

impl RootHost {
    pub(crate) fn skill_list(
        &self,
        _request: SkillListRequest,
    ) -> Result<SkillListResponse, ServiceError> {
        let store = self.skill_store()?;
        let used_by = crate::skill_used_by::index(&self.options.data_dir)?;
        let mut skills = Vec::new();
        for origin in store.list_origins()? {
            let copies = u32::try_from(store.list_copies(&origin.id)?.len()).unwrap_or(u32::MAX);
            let usage = store.skill_usage(&origin.id)?;
            skills.push(SkillRowView {
                id: origin.id.clone(),
                name: origin.id.clone(),
                when_text: when_of(&origin, &origin.content_path),
                source_kind: origin.source_kind.as_str().to_owned(),
                managed: origin.managed,
                copies,
                uses: usage.uses,
                returned: usage.returned,
                has_upstream: store.pending_upstream(&origin.id)?.is_some(),
                held_by: held_by(&origin.id),
                used_by: used_by.get(&origin.id),
            });
        }
        Ok(SkillListResponse { skills })
    }

    pub(crate) fn skill_read(
        &self,
        request: SkillReadRequest,
    ) -> Result<SkillReadResponse, ServiceError> {
        let store = self.skill_store()?;
        let origin = store.origin(&request.skill_id)?.ok_or_else(|| {
            ServiceError::SkillUnavailable(format!("技能不存在: {}", request.skill_id))
        })?;
        let place = request.place.unwrap_or_else(|| "origin".to_owned());
        let (content, version, owner, _copy) = self.skill_place(&store, &origin, &place)?;
        let files = file_entries(&content).map_err(skill_error)?;
        let entry = origin.entry_file.as_deref().unwrap_or(SKILL_FILE);
        let (missing, outside) = referenced_paths(&content, entry);
        let usage = store.skill_usage(&origin.id)?;
        let copies = store.list_copies(&origin.id)?;
        let copy_views = copies
            .iter()
            .map(|copy| copy_view(&store, copy))
            .collect::<Result<Vec<_>, _>>()?;
        let original_versions = store
            .origin_versions(&origin.id)?
            .into_iter()
            .map(|version| {
                let stats =
                    store.usage(&UsageTarget::origin(origin.id.clone(), version.version))?;
                Ok(SkillVersionUsageView {
                    version: version.version,
                    whole_hash: version.whole_hash,
                    version_label: version.version_label,
                    created_at: version.created_at,
                    uses: stats.uses,
                    returned: stats.returned,
                })
            })
            .collect::<Result<Vec<_>, ServiceError>>()?;
        let upstream_record = store.pending_upstream(&origin.id)?;
        let upstream_decision = match &upstream_record {
            Some(record) => Some(decision_view(&store.upstream_decisions(record.id)?)),
            None => None,
        };
        let upstream = upstream_record.map(|record| SkillUpstreamView {
            id: record.id,
            from_version: record.from_version,
            to_version: record.to_version,
            from_commit: record.from_commit.clone(),
            to_commit: record.to_commit.clone(),
            version_label: record.version_label.clone(),
            release: record.release.clone(),
            tag: record.tag.clone(),
            title: record.title.clone(),
            notes: record.notes.clone(),
            to_hash: record.to_hash.clone(),
            risky: record.risky,
            files: record
                .files
                .iter()
                .map(|file| SkillUpstreamFileView {
                    path: file.path.display().to_string(),
                    action: file.action.as_str().to_owned(),
                    before_hash: file.before.as_ref().map(|meta| meta.digest.clone()),
                    after_hash: file.after.as_ref().map(|meta| meta.digest.clone()),
                    risky: file.risky,
                })
                .collect(),
            touches: record
                .touches
                .iter()
                .map(|touch| SkillUpstreamTouchView {
                    copy_id: touch.copy_id.clone(),
                    place: place_label(&touch.place),
                    path: touch.path.display().to_string(),
                })
                .collect(),
        });
        let used_by = crate::skill_used_by::index(&self.options.data_dir)?;
        let acts = store.acts(&owner, version)?;
        // 角色名每次从角色库现查（改名显示新名）；库文件不在就照 id，不影响能力页。
        let team_db = self.options.data_dir.join(team::TEAM_DB_FILE);
        let roles = team_db
            .exists()
            .then(|| team::RoleStore::open(&team_db).ok())
            .flatten();
        let recent_uses = match self.task_runtime() {
            Some(runtime) => crate::skill_recent::recent_uses(
                &store,
                runtime.store(),
                self.projects().map(std::convert::AsRef::as_ref),
                roles.as_ref(),
                &origin.id,
            )?,
            None => Vec::new(),
        };
        let opens = tools::bundled_skills()
            .iter()
            .find(|skill| skill.name == origin.id)
            .map(|skill| skill.tools.iter().map(|tool| (*tool).to_owned()).collect())
            .unwrap_or_default();
        Ok(SkillReadResponse {
            skill: SkillReadView {
                id: origin.id.clone(),
                name: origin.id.clone(),
                place,
                version,
                version_label: origin.version_label.clone(),
                source_kind: origin.source_kind.as_str().to_owned(),
                managed: origin.managed,
                whole_hash: origin.whole_hash.clone(),
                entry_file: origin.entry_file.clone(),
                when_text: when_of(&origin, &content),
                note: origin.note.as_ref().map(|note| ObjectNoteView {
                    text: note.text.clone(),
                    written_at: note.written_at,
                }),
                stats: SkillStatsView {
                    uses: usage.uses,
                    returned: usage.returned,
                    copies: u32::try_from(copies.len()).unwrap_or(u32::MAX),
                },
                opens,
                files,
                missing,
                outside,
                copies: copy_views,
                origin_versions: original_versions,
                upstream,
                upstream_decision,
                acts: acts
                    .acts
                    .iter()
                    .map(|act| SkillActView {
                        kind: act.kind.clone(),
                        what: act.what.clone(),
                        when_text: act.when_text.clone(),
                        file: act.file.display().to_string(),
                        quote: act.quote.clone(),
                        runs: act.runs.clone(),
                        stale: act.stale,
                    })
                    .collect(),
                rejected_acts: acts.rejected_count,
                recent_uses,
                held_by: held_by(&origin.id),
                used_by: used_by.get(&origin.id),
            },
        })
    }

    pub(crate) fn skill_file_read(
        &self,
        request: SkillFileReadRequest,
    ) -> Result<SkillFileReadResponse, ServiceError> {
        let store = self.skill_store()?;
        let origin = store.origin(&request.skill_id)?.ok_or_else(|| {
            ServiceError::SkillUnavailable(format!("技能不存在: {}", request.skill_id))
        })?;
        let place = request.place.unwrap_or_else(|| "origin".to_owned());
        let (current_root, current_version, _owner, copy) =
            self.skill_place(&store, &origin, &place)?;
        let version = request.version.unwrap_or(current_version);
        let root = if version == current_version {
            current_root
        } else if let Some(copy) = copy {
            store
                .data_dir()
                .join(SKILL_RECORDS_DIR)
                .join("copy")
                .join(&copy.id)
                .join(version.to_string())
        } else {
            store
                .data_dir()
                .join(SKILL_RECORDS_DIR)
                .join("origin")
                .join(&origin.id)
                .join(version.to_string())
        };
        let relative = Path::new(&request.path);
        if relative.is_absolute()
            || relative.components().any(|component| {
                matches!(
                    component,
                    std::path::Component::CurDir
                        | std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            return Err(ServiceError::InvalidPath(request.path));
        }
        let full = root.join(relative);
        let metadata = fs::metadata(&full)
            .map_err(|error| ServiceError::SkillUnavailable(format!("文件读不出来：{error}")))?;
        if !metadata.is_file() {
            return Err(ServiceError::SkillUnavailable(format!(
                "不是文件: {}",
                full.display()
            )));
        }
        let size = metadata.len();
        let binary = if size <= PREVIEW_LIMIT {
            fs::read(&full)
                .map(|bytes| is_binary(&bytes))
                .unwrap_or(true)
        } else {
            false
        };
        let previewable = !binary && size <= PREVIEW_LIMIT;
        let text = if previewable {
            fs::read_to_string(&full).ok()
        } else {
            None
        };
        Ok(SkillFileReadResponse {
            file: SkillFileReadView {
                path: request.path,
                size,
                executable: metadata.permissions().mode() & 0o111 != 0,
                binary,
                previewable,
                text,
            },
        })
    }

    pub(crate) async fn skill_upstream_decide(
        &self,
        request: SkillUpstreamDecideRequest,
    ) -> Result<SkillUpstreamDecisionResponse, ServiceError> {
        let store = self.skill_store()?;
        let request_id = request
            .request_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(request_id) = request_id
            && let Some(raw) = store
                .write_response(request_id)
                .map_err(|error| ServiceError::SkillUnavailable(error.to_string()))?
        {
            return serde_json::from_str::<SkillUpstreamDecisionResponse>(&raw).map_err(|error| {
                ServiceError::SkillUnavailable(format!("写命令的旧结果读不出来：{error}"))
            });
        }
        let place = parse_upstream_place(&request.place)?;
        let choice = UpstreamChoice::parse(&request.choice).ok_or_else(|| {
            ServiceError::SkillUnavailable(format!("不认识的选项: {}", request.choice))
        })?;
        let state = store.decide_upstream(request.upstream_id, place, choice, now_ms())?;
        let mut outcome = "waiting".to_owned();
        let mut origin_version = None;
        let mut needs_merge = Vec::new();
        let mut needs_pin = Vec::new();
        if state.resolved {
            match store.apply_upstream(request.upstream_id, now_ms())? {
                UpstreamApply::Applied(applied) => {
                    outcome = if applied.replaced.is_empty() {
                        "skipped".to_owned()
                    } else {
                        "applied".to_owned()
                    };
                    origin_version = Some(applied.origin_version);
                }
                UpstreamApply::NeedsMerge(places) => {
                    outcome = "needs_merge".to_owned();
                    needs_merge = places.iter().map(upstream_place_text).collect();
                    let labels: Vec<String> = places.iter().map(UpstreamPlace::label).collect();
                    let text = format!(
                        "技能 {} 的新版有 {} 处冲突（{}），还没写任何东西。先用 skill_merge_resolve 工具（upstreamId {}）读出 base/ours/theirs 和冲突区间，按用户看过的选择回填；再用 propose_action 出 skill_merge_resolve 卡，details 带 upstreamId、what、resolutions。卡确认前什么都不写。",
                        state.origin_id,
                        places.len(),
                        labels.join("、"),
                        request.upstream_id
                    );
                    if let Err(error) = self.append_program_message("skill-merge", &text).await {
                        eprintln!("技能合并冲突的程序消息没送出去：{error}");
                    }
                }
                UpstreamApply::NeedsPin(places) => {
                    outcome = "needs_pin".to_owned();
                    needs_pin = places.iter().map(upstream_place_text).collect();
                    let labels: Vec<String> = places
                        .iter()
                        .map(skillstore::UpstreamPlace::label)
                        .collect();
                    let text = format!(
                        "技能 {} 的新版决定不一致：{} 要留旧版，别处要新版。要给这些处留旧版，用 propose_action 的 skill_copy_pin 卡（details 里有 upstreamId {}、place、version、reason）；钉完之前原件不换，「等你」不撤。",
                        state.origin_id,
                        labels.join("、"),
                        request.upstream_id
                    );
                    if let Err(error) = self.append_program_message("skill-pin", &text).await {
                        eprintln!("技能钉旧版的程序消息没送出去：{error}");
                    }
                }
            }
        }
        let response = SkillUpstreamDecisionResponse {
            state: decision_view(&state),
            outcome,
            origin_version,
            needs_merge,
            needs_pin,
        };
        if let Some(request_id) = request_id {
            let json = serde_json::to_string(&response)
                .map_err(|error| ServiceError::SkillUnavailable(error.to_string()))?;
            store
                .remember_write(request_id, "skill-upstream-decide", &json, now_ms())
                .map_err(|error| ServiceError::SkillUnavailable(error.to_string()))?;
        }
        self.emit_ability_changed(&state.origin_id);
        Ok(response)
    }

    pub(crate) fn skill_store(&self) -> Result<SkillStore, ServiceError> {
        open_skill_store(&self.options.data_dir)
    }

    fn skill_place(
        &self,
        store: &SkillStore,
        origin: &Origin,
        place: &str,
    ) -> Result<(PathBuf, u32, ActOwner, Option<Copy>), ServiceError> {
        match place {
            "origin" => Ok((
                origin.content_path.clone(),
                origin.version,
                ActOwner::Origin(origin.id.clone()),
                None,
            )),
            "personal" => {
                let id = format!("personal:{}", origin.id);
                let copy = store
                    .copy(&id)?
                    .ok_or_else(|| ServiceError::SkillUnavailable("个人复制版不存在".to_owned()))?;
                Ok((
                    copy.content_path.clone(),
                    copy.version,
                    ActOwner::Copy(copy.id.clone()),
                    Some(copy),
                ))
            }
            value if value.starts_with("project:") => {
                let project = value.trim_start_matches("project:");
                let id = format!("project:{}:{}", project_folder(project), origin.id);
                let copy = store
                    .copy(&id)?
                    .ok_or_else(|| ServiceError::SkillUnavailable("项目复制版不存在".to_owned()))?;
                Ok((
                    copy.content_path.clone(),
                    copy.version,
                    ActOwner::Copy(copy.id.clone()),
                    Some(copy),
                ))
            }
            _ => Err(ServiceError::SkillUnavailable(format!(
                "不认识的 place: {place}"
            ))),
        }
    }
}

/// 打开技能库并登记现有原件：`<data-dir>/skills` 是 AIOS 管的；`~/.agents/skills`
/// 是外部只读，只给项目角色用，Kind 的运行时根仍不包含它。页面读口和确认卡动作共用。
pub(crate) fn open_skill_store(data_dir: &Path) -> Result<SkillStore, ServiceError> {
    let store = SkillStore::open(data_dir)
        .map_err(|error| ServiceError::SkillUnavailable(error.to_string()))?;
    let mut roots = vec![LocalRoot::new(data_dir.join("skills"), true)];
    if let Some(home) = std::env::var_os("HOME") {
        let external = PathBuf::from(home).join(".agents/skills");
        if external.is_dir() {
            roots.push(LocalRoot::new(external, false));
        }
    }
    store
        .register_local_origins(&roots, now_ms())
        .map_err(skill_error)?;
    Ok(store)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn skill_error(error: skillstore::SkillStoreError) -> ServiceError {
    ServiceError::SkillUnavailable(error.to_string())
}

fn decision_view(state: &UpstreamDecisionState) -> SkillUpstreamDecisionView {
    let places = state
        .places
        .iter()
        .map(|place| {
            let choice = state
                .decisions
                .iter()
                .find(|decision| &decision.place == place)
                .map(|decision| decision.choice.as_str().to_owned())
                .or_else(|| state.never.contains(place).then(|| "never".to_owned()));
            SkillUpstreamPlaceView {
                place: upstream_place_text(place),
                label: place.label(),
                choice,
            }
        })
        .collect();
    SkillUpstreamDecisionView {
        upstream_id: state.upstream_id,
        origin_id: state.origin_id.clone(),
        places,
        never: state.never.iter().map(upstream_place_text).collect(),
        resolved: state.resolved,
    }
}

fn parse_upstream_place(text: &str) -> Result<UpstreamPlace, ServiceError> {
    match text {
        "origin" => Ok(UpstreamPlace::Origin),
        "personal" => Ok(UpstreamPlace::Personal),
        value if value.starts_with("project:") => {
            let project = value.trim_start_matches("project:");
            if project.is_empty() {
                Err(ServiceError::SkillUnavailable("项目 id 是空的".to_owned()))
            } else {
                Ok(UpstreamPlace::Project(project.to_owned()))
            }
        }
        _ => Err(ServiceError::SkillUnavailable(format!(
            "不认识的地方: {text}"
        ))),
    }
}

fn upstream_place_text(place: &UpstreamPlace) -> String {
    match place {
        UpstreamPlace::Origin => "origin".to_owned(),
        UpstreamPlace::Personal => "personal".to_owned(),
        UpstreamPlace::Project(project) => format!("project:{project}"),
    }
}

fn place_label(place: &Place) -> String {
    match place {
        Place::Personal => "personal".to_owned(),
        Place::Project(project) => format!("project:{project}"),
    }
}

fn when_of(origin: &Origin, root: &Path) -> String {
    if let Some(when) = origin.when_text.as_deref()
        && !when.trim().is_empty()
    {
        return when.to_owned();
    }
    let entry = origin.entry_file.as_deref().unwrap_or(SKILL_FILE);
    let Ok(raw) = fs::read_to_string(root.join(entry)) else {
        return String::new();
    };
    tools::parse_skill_frontmatter(&raw)
        .map(|frontmatter| frontmatter.description)
        .unwrap_or_default()
}

fn copy_view(store: &SkillStore, copy: &Copy) -> Result<SkillCopyView, ServiceError> {
    let versions = store.copy_versions(&copy.id)?;
    let mut version_views = Vec::new();
    for version in &versions {
        let stats = store.usage(&UsageTarget::copy(copy.id.clone(), version.version))?;
        version_views.push(SkillCopyVersionUsageView {
            version: version.version,
            whole_hash: version.whole_hash.clone(),
            base_origin_version: version.base_origin_version,
            created_at: version.created_at,
            uses: stats.uses,
            returned: stats.returned,
        });
    }
    let changes = store
        .changes(&copy.id)?
        .into_iter()
        .map(|change| SkillChangeView {
            version: change.version,
            previous_version: change.previous_version,
            what: change.what,
            why: change.why,
            from: change.from.as_str().to_owned(),
            reference: change.reference,
            at: change.at,
            files: change
                .files
                .iter()
                .map(|file| file.path.display().to_string())
                .collect(),
        })
        .collect();
    Ok(SkillCopyView {
        id: copy.id.clone(),
        place: place_label(&copy.place),
        version: copy.version,
        base_origin_version: copy.base_origin_version,
        whole_hash: tree::tree_hash(&copy.content_path).unwrap_or_default(),
        changes,
        versions: version_views,
    })
}

fn file_entries(root: &Path) -> Result<Vec<SkillFileEntryView>, skillstore::SkillStoreError> {
    Ok(tree::tree_manifest(root)?
        .entries
        .into_iter()
        .map(|entry| {
            let (size, executable, symlink) = match &entry.kind {
                tree::TreeEntryKind::File {
                    executable, size, ..
                } => (*size, *executable, false),
                tree::TreeEntryKind::Symlink { .. } => (0, false, true),
            };
            let binary = !symlink
                && size <= PREVIEW_LIMIT
                && fs::read(root.join(&entry.path))
                    .map(|bytes| is_binary(&bytes))
                    .unwrap_or(true);
            let previewable = !binary && !symlink && size <= PREVIEW_LIMIT;
            SkillFileEntryView {
                path: entry.path.display().to_string(),
                size,
                executable,
                binary,
                previewable,
            }
        })
        .collect())
}

fn referenced_paths(root: &Path, entry: &str) -> (Vec<String>, Vec<String>) {
    let Ok(text) = fs::read_to_string(root.join(entry)) else {
        return (Vec::new(), Vec::new());
    };
    let mut tokens = BTreeSet::new();
    let tick = '\u{60}';
    let mut in_fence = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("\u{60}\u{60}\u{60}") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find(tick) {
            rest = &rest[start + 1..];
            let Some(end) = rest.find(tick) else {
                break;
            };
            tokens.insert(rest[..end].trim().to_owned());
            rest = &rest[end + 1..];
        }
        let mut rest = line;
        while let Some(start) = rest.find("](") {
            rest = &rest[start + 2..];
            let Some(end) = rest.find(')') else {
                break;
            };
            tokens.insert(rest[..end].trim().to_owned());
            rest = &rest[end + 1..];
        }
    }
    let mut missing = BTreeSet::new();
    let mut outside = BTreeSet::new();
    for token in tokens {
        let token = token.trim_matches(|character: char| {
            character.is_whitespace()
                || matches!(character, '"' | '\'' | ',' | ';' | ':' | '(' | ')')
        });
        if token.is_empty()
            || token.chars().any(char::is_whitespace)
            || token.starts_with('@')
            || token.starts_with('~')
            || token.starts_with("http://")
            || token.starts_with("https://")
            || token.starts_with('#')
            || token.contains(['{', '}', '<', '>', '$', '*', '|'])
        {
            continue;
        }
        let path = Path::new(token);
        if path.is_absolute() {
            if !looks_like_file(token) {
                continue;
            }
            outside.insert(token.to_owned());
            continue;
        }
        if path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            outside.insert(token.to_owned());
            continue;
        }
        if !token.contains('/') && !looks_like_file(token) {
            continue;
        }
        if !root.join(path).exists() {
            missing.insert(token.to_owned());
        }
    }
    (missing.into_iter().collect(), outside.into_iter().collect())
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0) || std::str::from_utf8(bytes).is_err()
}

fn looks_like_file(token: &str) -> bool {
    matches!(
        Path::new(token)
            .extension()
            .and_then(|extension| extension.to_str()),
        Some(
            "md" | "mdc"
                | "sh"
                | "py"
                | "js"
                | "ts"
                | "json"
                | "txt"
                | "csv"
                | "mjs"
                | "cjs"
                | "toml"
                | "yaml"
                | "yml"
        )
    )
}

#[cfg(test)]
mod tests {
    use super::referenced_paths;
    use std::path::Path;

    #[test]
    fn the_missing_ref_sample_reports_parent_links_as_outside() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../skillstore/tests/fixtures/skill-samples/missing-ref");
        let (missing, outside) = referenced_paths(&root, "SKILL.md");
        assert!(missing.is_empty(), "夹内文件都在: {missing:?}");
        assert_eq!(outside.len(), 4, "四个 ../ 链接: {outside:?}");
        assert!(outside.iter().all(|path| path.starts_with("../")));
    }

    #[test]
    fn held_by_marks_kind_and_default_roles_bundled_skills() {
        assert_eq!(super::held_by("aios-guide").as_deref(), Some("Kind"));
        assert_eq!(super::held_by("aios-flows").as_deref(), Some("Kind"));
        assert_eq!(super::held_by("investigator").as_deref(), Some("默认角色"));
        assert!(super::held_by("web").is_none(), "web 可以配给角色");
        assert!(super::held_by("demo").is_none(), "用户装的技能可以配给角色");
    }

    #[test]
    fn the_oversized_sample_reports_its_absent_report_and_score_files() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../skillstore/tests/fixtures/skill-samples/oversized-or-nonutf8");
        let (missing, _outside) = referenced_paths(&root, "SKILL.md");
        assert!(
            missing
                .iter()
                .any(|path| path.ends_with("build-report.mjs")),
            "build-report.mjs 应该标没有: {missing:?}"
        );
        assert!(
            missing.iter().any(|path| path.ends_with("scores.tsv")),
            "scores.tsv 应该标没有: {missing:?}"
        );
    }
}

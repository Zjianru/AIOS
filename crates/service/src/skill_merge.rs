//! 合并冲突的读口和确认卡动作：Kind 先读冲突区间，再按区间选，用户点卡后才写。
//!
//! 这里不自己决定语义：文本冲突把 base/ours/theirs 三段和 diff3 区间给 Kind；
//! 二进制/超大/删改只给事实。Kind 的每个选择在卡确认前只计算、不落盘；只要还有
//! 一处没回填，'apply_upstream_with_resolutions' 就一处都不写。

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use skillstore::{
    HunkChoice, MAX_MERGE_BYTES, MergeConflict, MergeContent, MergeResolution, MergeSource,
    SkillStore, UpstreamPlace, UpstreamStatus, apply_hunk_choices,
};
use tools::{Tool, ToolCall, ToolCondition, ToolContext, ToolFailure, ToolFuture, ToolResult};

/// 读口给 Kind 的整份文本上限：两边都放全文时，最多各 64KiB；超过只给冲突区间。
const MAX_FULL_TEXT: usize = 64 * 1024;

/// 一处冲突的回填：整份选一边/删除/自己写，或按冲突区间逐段选。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResolutionChoice {
    Ours,
    Theirs,
    Delete,
    Text(String),
    Hunks(Vec<HunkChoice>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolutionSpec {
    pub path: String,
    pub choice: ResolutionChoice,
}

/// 一个位置和它要回填的冲突。
pub(crate) type PlaceResolutions = (UpstreamPlace, Vec<ResolutionSpec>);

fn text(value: &Value, field: &str) -> Result<String, String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("缺 {field}"))
}

fn safe_path(path: &str) -> Result<PathBuf, String> {
    let relative = Path::new(path);
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative.components().any(|component| {
            matches!(
                component,
                Component::CurDir
                    | Component::ParentDir
                    | Component::RootDir
                    | Component::Prefix(_)
            )
        })
    {
        return Err(format!("文件路径要在技能文件夹里: {path}"));
    }
    Ok(relative.to_path_buf())
}

fn parse_place(value: &Value) -> Result<UpstreamPlace, String> {
    let place = text(value, "place")?;
    match place.as_str() {
        "personal" => Ok(UpstreamPlace::Personal),
        value if value.starts_with("project:") => {
            let project = value.trim_start_matches("project:");
            if project.is_empty() {
                Err("项目 id 是空的".to_owned())
            } else {
                Ok(UpstreamPlace::Project(project.to_owned()))
            }
        }
        _ => Err(format!("不认识的位置: {place}")),
    }
}

pub(crate) fn place_text(place: &UpstreamPlace) -> String {
    match place {
        UpstreamPlace::Origin => "origin".to_owned(),
        UpstreamPlace::Personal => "personal".to_owned(),
        UpstreamPlace::Project(project) => format!("project:{project}"),
    }
}

pub(crate) fn parse_resolution(value: &Value) -> Result<ResolutionSpec, String> {
    let path = text(value, "path")?;
    safe_path(&path)?;
    let choice = text(value, "choice")?;
    let choice = match choice.as_str() {
        "ours" => ResolutionChoice::Ours,
        "theirs" => ResolutionChoice::Theirs,
        "delete" => ResolutionChoice::Delete,
        "text" => {
            let text = value
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| "选自己写要给 text".to_owned())?
                .to_owned();
            if text.len() > MAX_MERGE_BYTES {
                return Err("自己写的文件超过 256KiB".to_owned());
            }
            ResolutionChoice::Text(text)
        }
        "hunks" => {
            let hunks = value
                .get("hunks")
                .and_then(Value::as_array)
                .ok_or_else(|| "按区间回填要给 hunks 数组".to_owned())?;
            if hunks.is_empty() {
                return Err("按区间回填的 hunks 是空的".to_owned());
            }
            let mut choices = Vec::with_capacity(hunks.len());
            for hunk in hunks {
                let choice = hunk
                    .get("choice")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "每个区间要有 choice".to_owned())?;
                match choice {
                    "ours" => choices.push(HunkChoice::Ours),
                    "theirs" => choices.push(HunkChoice::Theirs),
                    "text" => {
                        let text = hunk
                            .get("text")
                            .and_then(Value::as_str)
                            .ok_or_else(|| "区间选自己写要给 text".to_owned())?;
                        if text.len() > MAX_MERGE_BYTES {
                            return Err("区间自己写的内容超过 256KiB".to_owned());
                        }
                        choices.push(HunkChoice::Text(text.to_owned()));
                    }
                    other => return Err(format!("不认识的区间选法: {other}")),
                }
            }
            ResolutionChoice::Hunks(choices)
        }
        other => return Err(format!("不认识的合并选法: {other}")),
    };
    Ok(ResolutionSpec { path, choice })
}

/// 从动作 details 里取 upstreamId、Kind 写的一句和按位置分组的回填。
pub(crate) fn parse_action_details(
    raw: &Value,
) -> Result<(i64, String, Vec<PlaceResolutions>), String> {
    let upstream_id = raw
        .get("upstreamId")
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)
        .ok_or_else(|| "upstreamId 要是正整数".to_owned())?;
    let what = text(raw, "what")?;
    let resolutions = raw
        .get("resolutions")
        .and_then(Value::as_array)
        .ok_or_else(|| "resolutions 要是数组".to_owned())?;
    if resolutions.is_empty() {
        return Err("至少要回填一处冲突".to_owned());
    }
    let mut grouped: Vec<PlaceResolutions> = Vec::new();
    for value in resolutions {
        let place = parse_place(value)?;
        let spec = parse_resolution(value)?;
        match grouped.iter_mut().find(|(existing, _)| existing == &place) {
            Some((_, specs)) => specs.push(spec),
            None => grouped.push((place, vec![spec])),
        }
    }
    for (place, specs) in &grouped {
        let mut paths = std::collections::BTreeSet::new();
        for spec in specs {
            if !paths.insert(spec.path.clone()) {
                return Err(format!("{} 的 {} 回填了两次", place_text(place), spec.path));
            }
        }
    }
    Ok((upstream_id, what, grouped))
}

fn side_content(path: &Path) -> Result<(MergeContent, u32), String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("读不了 {}：{error}", path.display()))?;
    if metadata.file_type().is_symlink() {
        let target = fs::read_link(path).map_err(|error| error.to_string())?;
        return Ok((MergeContent::Symlink(target), 0));
    }
    if !metadata.is_file() {
        return Err(format!("{} 不是普通文件", path.display()));
    }
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    Ok((
        MergeContent::File(bytes),
        metadata.permissions().mode() & 0o777,
    ))
}

fn missing_side(place: &UpstreamPlace, path: &str) -> String {
    format!(
        "{} 的 {} 在这一边没有；要删掉请选 delete",
        place_text(place),
        path
    )
}

/// 把 Kind 的回填拼成整份内容；路径必须刚好覆盖冲突。
pub(crate) fn build_resolutions(
    source: &MergeSource,
    specs: &[ResolutionSpec],
) -> Result<Vec<MergeResolution>, String> {
    let conflicts: Vec<&MergeConflict> = source.plan.conflicts.iter().collect();
    let mut by_path = std::collections::BTreeMap::new();
    for spec in specs {
        if by_path.insert(spec.path.clone(), spec).is_some() {
            return Err(format!("{} 回填了两次", spec.path));
        }
    }
    for conflict in &conflicts {
        let path = conflict
            .path
            .to_str()
            .ok_or_else(|| format!("冲突路径不是 UTF-8: {}", conflict.path.display()))?;
        if !by_path.contains_key(path) {
            return Err(format!("冲突 {path} 还没回填"));
        }
    }
    for path in by_path.keys() {
        if !conflicts
            .iter()
            .any(|conflict| conflict.path.to_str() == Some(path.as_str()))
        {
            return Err(format!("{path} 不是这一处的冲突"));
        }
    }

    let mut resolutions = Vec::with_capacity(conflicts.len());
    for conflict in conflicts {
        let path = conflict
            .path
            .to_str()
            .ok_or_else(|| "冲突路径不是 UTF-8".to_owned())?
            .to_owned();
        let spec = by_path
            .get(&path)
            .ok_or_else(|| format!("冲突 {path} 还没回填"))?;
        let (content, mode) = match &spec.choice {
            ResolutionChoice::Ours => side_content(&source.ours.join(&conflict.path))
                .map_err(|_| missing_side(&source.place, &path))?,
            ResolutionChoice::Theirs => side_content(&source.theirs.join(&conflict.path))
                .map_err(|_| missing_side(&source.place, &path))?,
            ResolutionChoice::Delete => (MergeContent::Absent, 0),
            ResolutionChoice::Text(text) => {
                if text.as_bytes().contains(&0) || std::str::from_utf8(text.as_bytes()).is_err() {
                    return Err(format!("{path} 自己写的内容不是 UTF-8 文本"));
                }
                let mode = side_content(&source.ours.join(&conflict.path))
                    .map(|(_, mode)| mode)
                    .or_else(|_| side_content(&source.theirs.join(&conflict.path)).map(|(_, m)| m))
                    .unwrap_or(0o644);
                (MergeContent::File(text.as_bytes().to_vec()), mode)
            }
            ResolutionChoice::Hunks(choices) => {
                let marked = conflict
                    .marked
                    .as_deref()
                    .ok_or_else(|| format!("{path} 不是文本冲突，不能按区间回填"))?;
                let bytes =
                    apply_hunk_choices(marked, choices).map_err(|error| error.to_string())?;
                let mode = side_content(&source.ours.join(&conflict.path))
                    .map(|(_, mode)| mode)
                    .or_else(|_| side_content(&source.theirs.join(&conflict.path)).map(|(_, m)| m))
                    .unwrap_or(0o644);
                (MergeContent::File(bytes), mode)
            }
        };
        resolutions.push(MergeResolution {
            path: conflict.path.clone(),
            content,
            mode,
        });
    }
    source
        .plan
        .clone()
        .resolve(&resolutions)
        .map_err(|error| error.to_string())?;
    Ok(resolutions)
}

/// 校验 details 里每个位置都有待合并的冲突、且回填刚好覆盖。
pub(crate) fn checked_places(
    store: &SkillStore,
    upstream_id: i64,
    grouped: &[(UpstreamPlace, Vec<ResolutionSpec>)],
) -> Result<Vec<MergeSource>, String> {
    let record = store
        .upstream(upstream_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("新版记录不存在: {upstream_id}"))?;
    if record.status != UpstreamStatus::Pending {
        return Err("这一版已经处理过".to_owned());
    }
    let state = store
        .upstream_decisions(upstream_id)
        .map_err(|error| error.to_string())?;
    if !state.resolved {
        return Err("新版的四选一还没全选完".to_owned());
    }
    let update_keep: Vec<UpstreamPlace> = state
        .decisions
        .iter()
        .filter(|decision| decision.choice == skillstore::UpstreamChoice::UpdateKeep)
        .map(|decision| decision.place.clone())
        .collect();
    let mut sources = Vec::new();
    let mut conflict_places = Vec::new();
    for place in &update_keep {
        let source = store
            .merge_source(upstream_id, place)
            .map_err(|error| error.to_string())?;
        if !source.plan.conflicts.is_empty() {
            conflict_places.push(place.clone());
        }
        sources.push(source);
    }
    for (place, specs) in grouped {
        if !update_keep.contains(place) {
            return Err(format!("{} 没有选更新保留改动", place_text(place)));
        }
        let source = sources
            .iter()
            .find(|source| &source.place == place)
            .ok_or_else(|| format!("{} 没有合并稿", place_text(place)))?;
        if source.plan.conflicts.is_empty() {
            return Err(format!("{} 现在没有冲突，不用回填", place_text(place)));
        }
        build_resolutions(source, specs)?;
    }
    let covered: Vec<&UpstreamPlace> = grouped.iter().map(|(place, _)| place).collect();
    let missing: Vec<String> = conflict_places
        .iter()
        .filter(|place| !covered.contains(place))
        .map(place_text)
        .collect();
    if !missing.is_empty() {
        return Err(format!("这些地方还有冲突没回填：{}", missing.join("、")));
    }
    Ok(sources)
}

fn side_view(path: &Path) -> Value {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return json!({"exists": false});
    };
    if metadata.file_type().is_symlink() {
        return json!({
            "exists": true,
            "symlink": true,
            "target": fs::read_link(path).map(|target| target.display().to_string()).unwrap_or_default(),
        });
    }
    if !metadata.is_file() {
        return json!({"exists": true, "symlink": false, "other": true});
    }
    let size = metadata.len();
    let executable = metadata.permissions().mode() & 0o111 != 0;
    let bytes = fs::read(path).ok();
    let text = bytes
        .as_deref()
        .filter(|bytes| !bytes.contains(&0) && bytes.len() <= MAX_FULL_TEXT)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .map(str::to_owned);
    json!({
        "exists": true,
        "symlink": false,
        "size": size,
        "executable": executable,
        "text": text,
        "textOmitted": text.is_none() && size > 0,
    })
}

fn conflict_view(source: &MergeSource, conflict: &MergeConflict) -> Value {
    json!({
        "path": conflict.path.display().to_string(),
        "reason": conflict.reason.as_str(),
        "hunks": conflict.hunks.iter().map(|hunk| json!({
            "base": hunk.base.clone(),
            "ours": hunk.ours.clone(),
            "theirs": hunk.theirs.clone(),
        })).collect::<Vec<_>>(),
        "hunkOrder": "(each hunk array item is one conflict; hunks[i].choice picks it)",
        "canChooseHunks": conflict.marked.is_some(),
        "base": side_view(&source.base.join(&conflict.path)),
        "ours": side_view(&source.ours.join(&conflict.path)),
        "theirs": side_view(&source.theirs.join(&conflict.path)),
    })
}

/// Kind 读冲突区间；只读，不写任何东西。
pub(crate) struct SkillMergeResolveTool {
    data_dir: PathBuf,
}

impl SkillMergeResolveTool {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl Tool for SkillMergeResolveTool {
    fn name(&self) -> &str {
        "skill_merge_resolve"
    }

    fn description(&self) -> &str {
        "Read the conflict hunks of a pending skill update whose copies chose update_keep. Pass upstreamId (or skillId to use the skill's pending upstream). Returns each conflict path, why it conflicts, base/ours/theirs text and the conflict hunks; binary, oversized, delete and permission conflicts have no text. Then choose per conflict: ours, theirs, delete, text (whole file), or hunks (one choice per conflict hunk), and propose a skill_merge_resolve card. Nothing is written before the user confirms the card."
    }

    fn parameters(&self) -> &Value {
        static PARAMETERS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| {
            json!({
                "type": "object",
                "properties": {
                    "upstreamId": {
                        "type": "integer",
                        "description": "The pending upstream id from aios_query skill (upstream.id)."
                    },
                    "skillId": {
                        "type": "string",
                        "description": "Kebab-case skill id; used to find its pending upstream when upstreamId is omitted."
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
            let upstream_id = args.get("upstreamId").and_then(Value::as_i64);
            let skill_id = args
                .get("skillId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let data_dir = self.data_dir.clone();
            let joined = tokio::task::spawn_blocking(move || {
                let store = crate::skill_read::open_skill_store(&data_dir)
                    .map_err(|error| error.to_string())?;
                let upstream_id = match upstream_id {
                    Some(id) => id,
                    None => {
                        let skill_id = skill_id
                            .ok_or_else(|| "要给 upstreamId 或 skillId".to_owned())?;
                        store
                            .pending_upstream(&skill_id)
                            .map_err(|error| error.to_string())?
                            .ok_or_else(|| format!("技能 {skill_id} 没有待决定的新版"))?
                            .id
                    }
                };
                let record = store
                    .upstream(upstream_id)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| format!("新版记录不存在: {upstream_id}"))?;
                let state = store
                    .upstream_decisions(upstream_id)
                    .map_err(|error| error.to_string())?;
                if !state.resolved {
                    return Err("新版的四选一还没全选完，先让用户选完".to_owned());
                }
                let mut places = Vec::new();
                for decision in &state.decisions {
                    if decision.choice != skillstore::UpstreamChoice::UpdateKeep {
                        continue;
                    }
                    let source = store
                        .merge_source(upstream_id, &decision.place)
                        .map_err(|error| error.to_string())?;
                    if source.plan.conflicts.is_empty() {
                        continue;
                    }
                    places.push(json!({
                        "place": place_text(&decision.place),
                        "copyId": source.copy_id,
                        "version": store.copy(&source.copy_id).map_err(|error| error.to_string())?.map(|copy| copy.version),
                        "conflicts": source.plan.conflicts.iter()
                            .map(|conflict| conflict_view(&source, conflict))
                            .collect::<Vec<_>>(),
                    }));
                }
                Ok(json!({
                    "skillId": record.origin_id,
                    "upstreamId": upstream_id,
                    "title": record.title,
                    "places": places,
                    "next": "For text conflicts pick each hunk with choice ours/theirs/text, or pick ours/theirs/delete for the whole file. For binary/oversized/delete/permission conflicts pick ours/theirs/delete. Then call propose_action with action skill_merge_resolve and details {upstreamId, what, resolutions:[{place,path,choice,text?,hunks?}]}. Nothing is written before the user confirms."
                }))
            })
            .await;
            match joined {
                Ok(Ok(value)) => ToolResult::success(
                    call.id,
                    serde_json::to_string_pretty(&value)
                        .unwrap_or_else(|_| "冲突读出来了，但序列化失败".to_owned()),
                ),
                Ok(Err(error)) => ToolResult::error(call.id, ToolFailure::plain(error)),
                Err(error) => ToolResult::error(
                    call.id,
                    ToolFailure::plain(format!("读冲突的任务没跑完：{error}")),
                ),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolutions_parse_whole_file_and_hunk_choices() {
        let value = json!({"path": "SKILL.md", "choice": "hunks", "hunks": [
            {"choice": "ours"},
            {"choice": "theirs"},
            {"choice": "text", "text": "x"}
        ]});
        let spec = parse_resolution(&value).unwrap();
        assert_eq!(spec.path, "SKILL.md");
        assert_eq!(
            spec.choice,
            ResolutionChoice::Hunks(vec![
                HunkChoice::Ours,
                HunkChoice::Theirs,
                HunkChoice::Text("x".to_owned()),
            ])
        );

        let text = parse_resolution(&json!({"path": "a", "choice": "text", "text": "b"})).unwrap();
        assert_eq!(text.choice, ResolutionChoice::Text("b".to_owned()));
        assert!(parse_resolution(&json!({"path": "../a", "choice": "ours"})).is_err());
        assert!(parse_resolution(&json!({"path": "a", "choice": "hunks"})).is_err());
    }

    #[test]
    fn hunk_choices_rebuild_only_the_conflict_parts() {
        let marked = "a\n<<<<<<< ours\nb\n||||||| original\no\n=======\nc\n>>>>>>> theirs\nd\n";
        let error = apply_hunk_choices(
            marked,
            &[HunkChoice::Ours, HunkChoice::Text("X\n".to_owned())],
        )
        .unwrap_err();
        assert!(error.to_string().contains("比冲突区间多"));
        let one = apply_hunk_choices(marked, &[HunkChoice::Ours]).unwrap();
        assert_eq!(one, b"a\nb\nd\n");
        let text = apply_hunk_choices(marked, &[HunkChoice::Text("m\n".to_owned())]).unwrap();
        assert_eq!(text, b"a\nm\nd\n");
    }
    #[test]
    fn conflict_view_exposes_text_hunks_and_binary_sizes() {
        let base = tempfile::tempdir().unwrap();
        let ours = tempfile::tempdir().unwrap();
        let theirs = tempfile::tempdir().unwrap();
        std::fs::write(base.path().join("a.txt"), b"a\n").unwrap();
        std::fs::write(ours.path().join("a.txt"), b"b\n").unwrap();
        std::fs::write(theirs.path().join("a.txt"), b"c\n").unwrap();
        std::fs::write(base.path().join("bin.dat"), [0u8, 1]).unwrap();
        std::fs::write(ours.path().join("bin.dat"), [9u8, 0]).unwrap();
        std::fs::write(theirs.path().join("bin.dat"), [8u8, 0]).unwrap();
        let plan = skillstore::MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
        let source = MergeSource {
            origin_id: "foo".to_owned(),
            place: UpstreamPlace::Personal,
            copy_id: "personal:foo".to_owned(),
            base: base.path().to_path_buf(),
            ours: ours.path().to_path_buf(),
            theirs: theirs.path().to_path_buf(),
            plan,
        };
        let text = conflict_view(&source, &source.plan.conflicts[0]);
        assert_eq!(text["path"], "a.txt");
        assert_eq!(text["reason"], "content");
        assert_eq!(text["canChooseHunks"], true);
        assert_eq!(text["hunks"][0]["ours"], "b\n");
        assert_eq!(text["ours"]["text"], "b\n");
        let binary = conflict_view(&source, &source.plan.conflicts[1]);
        assert_eq!(binary["path"], "bin.dat");
        assert_eq!(binary["reason"], "binary");
        assert_eq!(binary["canChooseHunks"], false);
        assert_eq!(binary["ours"]["size"], 2);
        assert!(binary["ours"]["text"].is_null());
    }
}

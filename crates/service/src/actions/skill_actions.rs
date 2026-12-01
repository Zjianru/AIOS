//! 技能复制版的确认卡动作：改一个文件、给某处钉旧版。
//!
//! 卡片由 Kind 用 propose_action 出；用户在卡上点确认后才写。动作本身不决定改什么，
//! details 里带技能、位置、文件、原文/原因，describe 时按当前磁盘事实核对。

use std::path::PathBuf;

use serde_json::{Value, json};
use skillstore::{ChangeFrom, Place, SkillStore};

use super::{ActionEnv, ActionFuture, ActionKind, ActionOutcome, CardFact};
use crate::root_lifecycle::RootHost;

pub(crate) struct SkillCopyChangeAction;

impl ActionKind for SkillCopyChangeAction {
    fn name(&self) -> &str {
        "skill_copy_change"
    }

    fn skill(&self) -> &str {
        "aios-skills"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let skill = text(raw, "skillId")?;
        if !skillstore::is_skill_slug(&skill) {
            return Err(format!("技能 id 不是 kebab-case: {skill}"));
        }
        let place = text(raw, "place")?;
        parse_place(&place)?;
        let path = text(raw, "path")?;
        if PathBuf::from(&path).is_absolute() || path.contains("..") {
            return Err("文件路径要在技能文件夹里".to_owned());
        }
        let content = text(raw, "text")?;
        if content.len() > 256 * 1024 {
            return Err("文件超过 256KiB，页面不改".to_owned());
        }
        let what = text(raw, "what")?;
        let why = text(raw, "why")?;
        Ok(json!({
            "skillId": skill,
            "place": place,
            "path": path,
            "text": content,
            "what": what,
            "why": why,
        }))
    }

    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let store = open_store(env.data_dir)?;
        let skill = text(details, "skillId")?;
        let place = parse_place(&text(details, "place")?)?;
        let origin = store
            .origin(&skill)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("技能不存在: {skill}"))?;
        let path = text(details, "path")?;
        let mut facts = vec![
            CardFact {
                name: "技能".to_owned(),
                value: origin.id.clone(),
            },
            CardFact {
                name: "位置".to_owned(),
                value: place.label(),
            },
            CardFact {
                name: "文件".to_owned(),
                value: path.clone(),
            },
            CardFact {
                name: "改了什么".to_owned(),
                value: text(details, "what")?,
            },
            CardFact {
                name: "为什么".to_owned(),
                value: text(details, "why")?,
            },
        ];
        let copy_id = copy_id_for(&origin.id, &place);
        match store.copy(&copy_id).map_err(|error| error.to_string())? {
            Some(copy) => {
                let full = copy.content_path.join(&path);
                let before = std::fs::read_to_string(&full).unwrap_or_default();
                facts.push(CardFact {
                    name: "现在的版本".to_owned(),
                    value: format!("v{}", copy.version),
                });
                facts.push(CardFact {
                    name: "前 80 字".to_owned(),
                    value: before.chars().take(80).collect::<String>(),
                });
            }
            None => {
                facts.push(CardFact {
                    name: "复制版".to_owned(),
                    value: "还没有；点确认会先建这一处的复制版".to_owned(),
                });
            }
        }
        Ok(facts)
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let store = host.skill_store().map_err(|error| error.to_string())?;
            let skill = text(details, "skillId")?;
            let place = parse_place(&text(details, "place")?)?;
            let origin = store
                .origin(&skill)
                .map_err(|error| error.to_string())?
                .ok_or_else(|| format!("技能不存在: {skill}"))?;
            let copy_id = copy_id_for(&origin.id, &place);
            let copy = match store.copy(&copy_id).map_err(|error| error.to_string())? {
                Some(copy) => copy,
                None => store
                    .create_copy(&origin.id, place.clone(), now_ms())
                    .map_err(|error| error.to_string())?,
            };
            let change = crate::skill_write::write_copy_file(
                &store,
                &copy,
                &text(details, "path")?,
                &text(details, "text")?,
                text(details, "what")?,
                text(details, "why")?,
                ChangeFrom::KindAsked,
                Some(format!("card:skill-copy-change:{}", now_ms())),
            )
            .map_err(|error| error.to_string())?;
            host.emit_skill_changed(&origin.id);
            Ok(ActionOutcome {
                summary: format!("已记成 v{}：{}", change.version, change.what),
                data: json!({
                    "skillId": origin.id,
                    "copyId": copy.id,
                    "version": change.version,
                }),
            })
        })
    }
}

pub(crate) struct SkillCopyPinAction;

impl ActionKind for SkillCopyPinAction {
    fn name(&self) -> &str {
        "skill_copy_pin"
    }

    fn skill(&self) -> &str {
        "aios-skills"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let skill = text(raw, "skillId")?;
        if !skillstore::is_skill_slug(&skill) {
            return Err(format!("技能 id 不是 kebab-case: {skill}"));
        }
        let place = parse_place(&text(raw, "place")?)?;
        let version = raw
            .get("version")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| "version 要是正整数".to_owned())?;
        let reason = text(raw, "reason")?;
        let upstream_id = match raw.get("upstreamId") {
            Some(Value::Null) | None => None,
            Some(value) => Some(
                value
                    .as_i64()
                    .ok_or_else(|| "upstreamId 要是整数".to_owned())?,
            ),
        };
        Ok(json!({
            "skillId": skill,
            "place": place_text(&place),
            "version": version,
            "reason": reason,
            "upstreamId": upstream_id,
        }))
    }

    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let store = open_store(env.data_dir)?;
        let skill = text(details, "skillId")?;
        let place = parse_place(&text(details, "place")?)?;
        let version = details
            .get("version")
            .and_then(Value::as_u64)
            .ok_or_else(|| "version 要是正整数".to_owned())?;
        let origin = store
            .origin(&skill)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("技能不存在: {skill}"))?;
        if store
            .origin_versions(&origin.id)
            .map_err(|error| error.to_string())?
            .iter()
            .all(|item| u64::from(item.version) != version)
        {
            return Err(format!("没有这一版: v{version}"));
        }
        let copy_id = copy_id_for(&origin.id, &place);
        let copy = store.copy(&copy_id).map_err(|error| error.to_string())?;
        let upstream = upstream_of(details, &store)?;
        let mut facts = vec![
            CardFact {
                name: "这是你的判断".to_owned(),
                value: "这一处要留在旧版；点确认才钉".to_owned(),
            },
            CardFact {
                name: "技能".to_owned(),
                value: origin.id,
            },
            CardFact {
                name: "位置".to_owned(),
                value: place.label(),
            },
            CardFact {
                name: "留哪一版".to_owned(),
                value: format!("v{version}"),
            },
            CardFact {
                name: "原因".to_owned(),
                value: text(details, "reason")?,
            },
        ];
        match (&copy, &upstream) {
            (Some(copy), Some(upstream)) => {
                facts.push(CardFact {
                    name: "新版".to_owned(),
                    value: upstream.title.clone(),
                });
                facts.push(CardFact {
                    name: "现在".to_owned(),
                    value: format!("这一处已有 v{} 复制版；点确认只记你选留旧版", copy.version),
                });
                facts.push(CardFact {
                    name: "钉完".to_owned(),
                    value: "原件按你的选择换新版；这一处留在旧版".to_owned(),
                });
            }
            (Some(copy), None) => {
                facts.push(CardFact {
                    name: "现在".to_owned(),
                    value: format!("这一处已有 v{} 复制版", copy.version),
                });
                return Err("这一处已经有复制版了；没有待决定的新版".to_owned());
            }
            (None, Some(upstream)) => {
                facts.push(CardFact {
                    name: "新版".to_owned(),
                    value: upstream.title.clone(),
                });
                facts.push(CardFact {
                    name: "钉完".to_owned(),
                    value: "这一处以后用复制版；原件可以换新版".to_owned(),
                });
            }
            (None, None) => {
                facts.push(CardFact {
                    name: "钉完".to_owned(),
                    value: "这一处以后用复制版".to_owned(),
                });
            }
        }
        Ok(facts)
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let store = host.skill_store().map_err(|error| error.to_string())?;
            let skill = text(details, "skillId")?;
            let place = parse_place(&text(details, "place")?)?;
            let version = details
                .get("version")
                .and_then(Value::as_u64)
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(|| "version 要是正整数".to_owned())?;
            let reason = text(details, "reason")?;
            let upstream = upstream_of(details, &store)?;
            let copy_id = copy_id_for(&skill, &place);
            let copy = store.copy(&copy_id).map_err(|error| error.to_string())?;
            let copy = match copy {
                Some(copy) => copy,
                None => store
                    .pin_copy(&skill, place.clone(), version, &reason, now_ms())
                    .map_err(|error| error.to_string())?,
            };
            if let Some(upstream) = upstream {
                store
                    .pin_upstream_place(upstream.id, &upstream_place(&place), &reason, now_ms())
                    .map_err(|error| error.to_string())?;
                let outcome = store
                    .apply_upstream(upstream.id, now_ms())
                    .map_err(|error| error.to_string())?;
                host.emit_skill_changed(&skill);
                let summary = match outcome {
                    skillstore::UpstreamApply::Applied(applied) => format!(
                        "{} 留在 v{version}；原件换到 v{}，其余处按你的选择处理",
                        place.label(),
                        applied.origin_version
                    ),
                    skillstore::UpstreamApply::NeedsPin(places) => format!(
                        "这一处记下了；还有 {} 处要钉旧版（{}）",
                        places.len(),
                        places
                            .iter()
                            .map(skillstore::UpstreamPlace::label)
                            .collect::<Vec<_>>()
                            .join("、")
                    ),
                    skillstore::UpstreamApply::NeedsMerge(places) => {
                        format!("这一处记下了；还有 {} 处要合并", places.len())
                    }
                };
                return Ok(ActionOutcome {
                    summary,
                    data: json!({
                        "skillId": skill,
                        "copyId": copy.id,
                        "version": version,
                        "upstreamId": upstream.id,
                    }),
                });
            }
            host.emit_skill_changed(&skill);
            Ok(ActionOutcome {
                summary: format!("{} 已钉在 v{version}（{reason}）", place.label()),
                data: json!({
                    "skillId": skill,
                    "copyId": copy.id,
                    "version": version,
                }),
            })
        })
    }
}

fn upstream_of(
    details: &Value,
    store: &SkillStore,
) -> Result<Option<skillstore::UpstreamRecord>, String> {
    let Some(id) = details.get("upstreamId").and_then(Value::as_i64) else {
        return Ok(None);
    };
    store
        .upstream(id)
        .map_err(|error| error.to_string())
        .and_then(|record| record.ok_or_else(|| format!("新版记录不存在: {id}")))
        .map(Some)
}

fn open_store(data_dir: &std::path::Path) -> Result<SkillStore, String> {
    crate::skill_read::open_skill_store(data_dir).map_err(|error| error.to_string())
}

fn parse_place(raw: &str) -> Result<Place, String> {
    match raw {
        "personal" => Ok(Place::Personal),
        value if value.starts_with("project:") => {
            let project = value.trim_start_matches("project:");
            if project.is_empty() {
                Err("项目 id 是空的".to_owned())
            } else {
                Ok(Place::Project(project.to_owned()))
            }
        }
        _ => Err(format!("不认识的位置: {raw}")),
    }
}

fn place_text(place: &Place) -> String {
    match place {
        Place::Personal => "personal".to_owned(),
        Place::Project(project) => format!("project:{project}"),
    }
}

fn upstream_place(place: &Place) -> skillstore::UpstreamPlace {
    match place {
        Place::Personal => skillstore::UpstreamPlace::Personal,
        Place::Project(project) => skillstore::UpstreamPlace::Project(project.clone()),
    }
}

fn copy_id_for(origin_id: &str, place: &Place) -> String {
    match place {
        Place::Personal => format!("personal:{origin_id}"),
        Place::Project(project) => {
            format!(
                "project:{}:{origin_id}",
                skillstore::project_folder(project)
            )
        }
    }
}

fn text(value: &Value, field: &str) -> Result<String, String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("缺 {field}"))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

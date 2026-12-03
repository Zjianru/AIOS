//! T110.2：按任务冻结的角色版本装配执行者——解析 id@版本、试岗快照，拼角色块，
//! 只收窄工具和技能。
//!
//! 边界：角色事实只从 team::RoleStore 读；这里不写库、不改任务，缺什么就返回缺项。

use std::collections::BTreeSet;
use std::path::Path;

use team::{RoleProfile, RoleStatus};

/// 解析好的一版角色（正式版本或试岗草稿快照）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResolvedRole {
    pub id: String,
    pub name: String,
    /// 正式版本号；试岗草稿为 None。
    pub version: Option<u32>,
    pub profile: RoleProfile,
}

/// 读一个任务指派的角色；任务没指派返回 None。
///
/// 停用、版本没了、草稿丢了都返回原因（调用方写成缺项，任务待安排，不换人）。
pub(crate) fn resolve(data_dir: &Path, task: &tasks::Task) -> Result<Option<ResolvedRole>, String> {
    let Some(source) = task.role.as_ref() else {
        return Ok(None);
    };
    let store = team::RoleStore::open(data_dir.join(team::TEAM_DB_FILE))
        .map_err(|error| format!("角色库读不出来：{error}"))?;
    let role = store
        .get(&source.role_id)
        .map_err(|error| format!("角色读不出来：{error}"))?
        .ok_or_else(|| format!("角色「{}」不在了（任务待安排，不换人）", source.name))?;
    if role.status == RoleStatus::Disabled {
        return Err(format!(
            "角色「{}」停用了（任务待安排，不换人）",
            source.name
        ));
    }
    match (source.version, source.snapshot.as_ref()) {
        (Some(_), Some(_)) => Err(format!(
            "角色「{}」的任务记录同时有版本和草稿快照（记录不一致）",
            source.name
        )),
        (Some(version), None) => {
            let found = store
                .versions(&source.role_id)
                .map_err(|error| format!("角色版本链读不出来：{error}"))?
                .into_iter()
                .find(|candidate| candidate.version == version)
                .ok_or_else(|| {
                    format!(
                        "角色「{}」第 {} 版不在了（任务待安排，不换人）",
                        source.name, version
                    )
                })?;
            Ok(Some(ResolvedRole {
                id: source.role_id.clone(),
                name: found.profile.name.clone(),
                version: Some(version),
                profile: found.profile,
            }))
        }
        (None, Some(snapshot)) => {
            let profile: RoleProfile =
                serde_json::from_value(snapshot.clone()).map_err(|error| {
                    format!("角色「{}」的试岗草稿快照读不出来：{error}", source.name)
                })?;
            Ok(Some(ResolvedRole {
                id: source.role_id.clone(),
                name: profile.name.clone(),
                version: None,
                profile,
            }))
        }
        (None, None) => Err(format!(
            "角色「{}」的任务记录既没有版本也没有草稿快照",
            source.name
        )),
    }
}

/// 派活时解析一个角色 id（可选固定版本），冻结成任务上的角色来源。
pub(crate) fn freeze(
    data_dir: &Path,
    role_id: &str,
    version: Option<u32>,
) -> Result<tasks::TaskRole, String> {
    let role_id = role_id.trim();
    if role_id.is_empty() {
        return Err("role 不能为空".to_owned());
    }
    let store = team::RoleStore::open(data_dir.join(team::TEAM_DB_FILE))
        .map_err(|error| format!("角色库读不出来：{error}"))?;
    let role = store
        .get(role_id)
        .map_err(|error| format!("角色读不出来：{error}"))?
        .ok_or_else(|| format!("找不到这个角色：{role_id}"))?;
    if role.status == RoleStatus::Disabled {
        return Err(format!("「{role_id}」停用了，不接新活；先启用或换人"));
    }
    if role.status == RoleStatus::Probation {
        if version.is_some() {
            return Err("试岗草稿没有正式版本；role_version 不要填".to_owned());
        }
        let draft = store
            .draft(role_id)
            .map_err(|error| format!("试岗草稿读不出来：{error}"))?
            .ok_or_else(|| format!("「{role_id}」的试岗草稿不在了"))?;
        return Ok(tasks::TaskRole {
            role_id: role_id.to_owned(),
            version: None,
            name: draft.profile.name.clone(),
            snapshot: Some(
                serde_json::to_value(&draft.profile)
                    .map_err(|error| format!("试岗草稿没法冻结：{error}"))?,
            ),
        });
    }
    let versions = store
        .versions(role_id)
        .map_err(|error| format!("角色版本链读不出来：{error}"))?;
    let wanted = version.unwrap_or(role.current_version);
    let found = versions
        .iter()
        .find(|candidate| candidate.version == wanted)
        .ok_or_else(|| format!("「{role_id}」第 {wanted} 版不在了"))?;
    Ok(tasks::TaskRole {
        role_id: role_id.to_owned(),
        version: Some(wanted),
        name: found.profile.name.clone(),
        snapshot: None,
    })
}

/// 角色块进 identity_prompt：四栏 + 带着的资料引用；没事实就不编。
pub(crate) fn identity_prompt(base: &str, role: Option<&ResolvedRole>) -> String {
    let Some(role) = role else {
        return base.to_owned();
    };
    let mut lines = vec![
        base.to_owned(),
        String::new(),
        format!("你是「{}」{}。", role.name, role_version_phrase(role)),
        format!("负责什么：{}", or_empty(&role.profile.responsible)),
        format!("怎么做：{}", or_empty(&role.profile.how)),
        format!("交付前自查：{}", or_empty(&role.profile.self_check)),
        format!("不做什么：{}", or_empty(&role.profile.not_do)),
    ];
    let carried: Vec<&team::KnowledgeRef> = role
        .profile
        .knowledge
        .iter()
        .filter(|item| item.mode == team::KnowledgeMode::Carry)
        .collect();
    if !carried.is_empty() {
        lines.push("每次带着的资料（只按资料库里的事实用；没加载到就不要编）：".to_owned());
        for item in carried {
            lines.push(format!("- {}", item.material_id));
        }
    }
    lines.push(
        "角色档案只是方法；这次任务的要求和 DoD 仍是全部范围，两者冲突时以任务要求为准。"
            .to_owned(),
    );
    lines.join("\n")
}

fn role_version_phrase(role: &ResolvedRole) -> String {
    match role.version {
        Some(version) => format!("（第 {version} 版）"),
        None => "（试岗草稿）".to_owned(),
    }
}

fn or_empty(value: &str) -> &str {
    let value = value.trim();
    if value.is_empty() {
        "（未写）"
    } else {
        value
    }
}

/// 写文件/跑命令只收窄：角色这一版没开就不给对应工具，任务给的其他工具照旧。
pub(crate) fn effective_tools(task_tools: &[String], profile: &RoleProfile) -> Vec<String> {
    const WRITE_TOOLS: [&str; 4] = ["write", "edit", "office_create", "vision_materialize"];
    const RUN_TOOLS: [&str; 4] = ["bash", "job_output", "job_list", "job_kill"];
    task_tools
        .iter()
        .filter(|name| {
            let name = name.as_str();
            (profile.write_files || !WRITE_TOOLS.contains(&name))
                && (profile.run_commands || !RUN_TOOLS.contains(&name))
        })
        .cloned()
        .collect()
}

/// 角色配的技能现在能不能用；用不了返回原因（调用方写成缺项，不悄悄跳过）。
///
/// 取用顺序照 T106：项目复制版 → 个人复制版（个人任务）→ 原件；自带技能看工具、
/// 凭证、插件三样。
pub(crate) fn skill_problems(
    data_dir: &Path,
    task: &tasks::Task,
    role: &ResolvedRole,
    tools: &[String],
    tool_keys: &BTreeSet<tools::ToolKey>,
    projects: Option<&tasks::ProjectStore>,
) -> Vec<String> {
    let mut problems = Vec::new();
    if role.profile.skills.is_empty() {
        return problems;
    }
    let place = match task.project_id.as_deref() {
        Some(project_id) => {
            let root = projects
                .and_then(|store| store.get(project_id).ok().flatten())
                .and_then(|project| project.dir)
                .or_else(|| tools::project_root(task.effective_cwd()));
            tools::SkillPlace::Project {
                id: project_id.to_owned(),
                root,
            }
        }
        None => tools::SkillPlace::Personal,
    };
    let roots = tools::skill_roots_for_place(&place, data_dir, &[]);
    let switches = tools::plugins::switches_for(data_dir);
    let bundled = tools::bundled_skills();
    for skill in &role.profile.skills {
        if skill.trim().is_empty() {
            continue;
        }
        let on_disk = roots
            .iter()
            .any(|root| root.join(skill).join("SKILL.md").is_file());
        if on_disk {
            continue;
        }
        let Some(bundled) = bundled.iter().find(|candidate| candidate.name == skill) else {
            problems.push(format!(
                "角色技能「{skill}」不在了（项目复制版和原件都没有）：任务待安排，不换人"
            ));
            continue;
        };
        let tools_ok = bundled
            .tools
            .iter()
            .all(|tool| tools.iter().any(|name| name == tool));
        if !tools_ok {
            problems.push(format!(
                "角色技能「{skill}」需要的工具不在这件任务里：任务待安排，不换人"
            ));
            continue;
        }
        if !bundled.available(tool_keys, &switches) {
            problems.push(format!(
                "角色技能「{skill}」现在用不了（缺 key 或插件关着）：任务待安排，不换人"
            ));
        }
    }
    problems
}

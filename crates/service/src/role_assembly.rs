//! 按任务解析角色用版、拼角色块、只收窄工具和技能。
//!
//! 任务只记角色 id（试岗另记草稿快照）；正式员工用哪一版在每次 Attempt 开跑时解析，
//! 记在这次 Attempt 上（D26、04 篇 8.2）。同一个 Attempt 只认这一份。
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

impl ResolvedRole {
    /// 这次 Attempt 记下的角色事实：id、用版、是不是试岗草稿。
    pub(crate) fn attempt_role(&self) -> tasks::AttemptRole {
        tasks::AttemptRole {
            role_id: self.id.clone(),
            version: self.version,
            draft: self.version.is_none(),
        }
    }
}

/// 读一个任务指派的角色；任务没指派返回 None。
///
/// attempt 是这次接手已经记下用版的 Attempt：有记录就只按那一版解析，同一个 Attempt
/// 不换版；没有记录（新 Attempt）才解析当前有效版本或用户固定选的版本。
///
/// 停用、版本没了、草稿丢了都返回原因（调用方写成缺项，任务待安排，不换人）。
pub(crate) fn resolve(
    data_dir: &Path,
    task: &tasks::Task,
    attempt: Option<&tasks::Attempt>,
) -> Result<Option<ResolvedRole>, String> {
    let Some(source) = task.role.as_ref() else {
        return Ok(None);
    };
    if source.version.is_some() && source.snapshot.is_some() {
        return Err(format!(
            "角色「{}」的任务记录同时有版本和草稿快照（记录不一致）",
            source.name
        ));
    }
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
    // 这次 Attempt 已经记了用版：只按它解析，不重新看当前版（同一个 Attempt 不换版）。
    if let Some(record) = attempt.and_then(|attempt| attempt.role.as_ref()) {
        if record.role_id != source.role_id {
            return Err(format!(
                "角色「{}」的这次 Attempt 记录和任务记录不是同一个人（记录不一致）",
                source.name
            ));
        }
        if record.draft {
            return draft_role(source);
        }
        let version = record
            .version
            .ok_or_else(|| format!("角色「{}」的这次 Attempt 没有记版本", source.name))?;
        return formal_role(&store, source, version);
    }
    // 试岗任务：快照在任务行上，不占正式版本。
    if source.snapshot.is_some() {
        return draft_role(source);
    }
    // 用户明确固定选了版本就跟固定版；普通任务（含旧行自动冻的 version）按当前有效版本解析。
    let pinned = if source.pinned { source.version } else { None };
    formal_role(&store, source, pinned.unwrap_or(role.current_version))
}

fn draft_role(source: &tasks::TaskRole) -> Result<Option<ResolvedRole>, String> {
    let snapshot = source.snapshot.as_ref().ok_or_else(|| {
        format!(
            "角色「{}」的试岗草稿快照不在了（任务待安排，不换人）",
            source.name
        )
    })?;
    let profile: RoleProfile = serde_json::from_value(snapshot.clone())
        .map_err(|error| format!("角色「{}」的试岗草稿快照读不出来：{error}", source.name))?;
    Ok(Some(ResolvedRole {
        id: source.role_id.clone(),
        name: profile.name.clone(),
        version: None,
        profile,
    }))
}

fn formal_role(
    store: &team::RoleStore,
    source: &tasks::TaskRole,
    version: u32,
) -> Result<Option<ResolvedRole>, String> {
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

/// 派活时冻结下来的角色：任务行上的角色来源，加上这一版带的模型（派工时解析用）。
pub(crate) struct FrozenRole {
    pub task_role: tasks::TaskRole,
    /// 这一版角色选的模型；空着 = 跟着 Kind。
    pub model: Option<team::RoleModel>,
}

/// 派活时解析一个角色 id（可选固定版本），写成任务上的角色来源。
///
/// 普通派活不写版本：接手开跑时再解析；只有用户明确点名某一版才把固定选版记下来
/// （04 篇 8.2「固定选了版本的引用保持原选择」）。
pub(crate) fn freeze(
    data_dir: &Path,
    role_id: &str,
    version: Option<u32>,
) -> Result<FrozenRole, String> {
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
        return Ok(FrozenRole {
            model: draft.profile.model.clone(),
            task_role: tasks::TaskRole {
                role_id: role_id.to_owned(),
                version: None,
                pinned: false,
                name: draft.profile.name.clone(),
                snapshot: Some(
                    serde_json::to_value(&draft.profile)
                        .map_err(|error| format!("试岗草稿没法冻结：{error}"))?,
                ),
            },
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
    Ok(FrozenRole {
        model: found.profile.model.clone(),
        task_role: tasks::TaskRole {
            role_id: role_id.to_owned(),
            // 普通派活只记 id；用户点名的那一版才写成固定选版。
            version,
            pinned: version.is_some(),
            name: found.profile.name.clone(),
            snapshot: None,
        },
    })
}

/// 角色块：四栏 + 带着的资料引用 + 一条范围说明；没事实就不编。
///
/// 这块作为可动态更新的固定块交给执行者：第一次接手时放在固定块位置，之后哪一次接手
/// 解析到不同的版本，就在对话末尾补一条新的（前面那版不再用）。系统提示按会话冻结，
/// 不能改；所以角色块不能塞进 system，否则下一次接手用不新版。
pub(crate) fn role_block(role: &ResolvedRole) -> String {
    let mut lines = vec![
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
///
/// 两类名单从 executor 的 ThinAgent 工具表差算，不另写一份：
/// 写类 = 写任务表 - 只读表；命令类 = 开 bash 的写任务表 - 写任务表。
pub(crate) fn effective_tools(task_tools: &[String], profile: &RoleProfile) -> Vec<String> {
    let write_tools: Vec<&str> = crate::executor::THIN_WRITE_TOOLS
        .iter()
        .copied()
        .filter(|name| !crate::executor::THIN_TOOLS.contains(name))
        .collect();
    let run_tools: Vec<&str> = crate::executor::THIN_WRITE_BASH_TOOLS
        .iter()
        .copied()
        .filter(|name| !crate::executor::THIN_WRITE_TOOLS.contains(name))
        .collect();
    task_tools
        .iter()
        .filter(|name| {
            let name = name.as_str();
            (profile.write_files || !write_tools.contains(&name))
                && (profile.run_commands || !run_tools.contains(&name))
        })
        .cloned()
        .collect()
}

/// 角色配的技能现在能不能用；用不了返回原因（调用方写成缺项，不悄悄跳过）。
///
/// 取用顺序照技能取用规则：项目复制版 → 个人复制版（个人任务）→ 原件；自带技能看工具、
/// 凭证、插件三样。
pub(crate) fn skill_problems(
    data_dir: &Path,
    project_id: Option<&str>,
    cwd: &Path,
    role: &ResolvedRole,
    tools: &[String],
    tool_keys: &BTreeSet<tools::ToolKey>,
    projects: Option<&tasks::ProjectStore>,
) -> Vec<String> {
    let mut problems = Vec::new();
    if role.profile.skills.is_empty() {
        return problems;
    }
    let place = match project_id {
        Some(project_id) => {
            let root = projects
                .and_then(|store| store.get(project_id).ok().flatten())
                .and_then(|project| project.dir)
                .or_else(|| tools::project_root(cwd));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn role_with(skills: &[&str]) -> ResolvedRole {
        ResolvedRole {
            id: "role-test".to_owned(),
            name: "小禾".to_owned(),
            version: Some(1),
            profile: team::RoleProfile {
                name: "小禾".to_owned(),
                color: String::new(),
                summary: String::new(),
                responsible: String::new(),
                how: String::new(),
                self_check: String::new(),
                not_do: String::new(),
                skills: skills.iter().map(|skill| (*skill).to_owned()).collect(),
                model: None,
                write_files: false,
                run_commands: false,
                knowledge: Vec::new(),
                experience: Vec::new(),
            },
        }
    }

    #[test]
    fn a_role_skill_found_in_the_origins_is_usable() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skills").join("demo");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: demo\ndescription: d\n---\n",
        )
        .unwrap();
        let problems = skill_problems(
            dir.path(),
            None,
            dir.path(),
            &role_with(&["demo"]),
            &["read".to_owned()],
            &BTreeSet::new(),
            None,
        );
        assert!(problems.is_empty(), "{problems:?}");
    }

    #[test]
    fn a_missing_role_skill_is_a_package_problem_not_a_silent_skip() {
        let dir = tempfile::tempdir().unwrap();
        let problems = skill_problems(
            dir.path(),
            None,
            dir.path(),
            &role_with(&["deleted-skill"]),
            &["read".to_owned()],
            &BTreeSet::new(),
            None,
        );
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("deleted-skill"), "{problems:?}");
        assert!(problems[0].contains("不在了"), "{problems:?}");
        assert!(problems[0].contains("任务待安排"), "{problems:?}");
    }

    #[test]
    fn a_bundled_skill_that_needs_a_key_is_a_problem_until_the_key_exists() {
        let dir = tempfile::tempdir().unwrap();
        let role = role_with(&["web"]);
        let tools = [
            "read".to_owned(),
            "web_search_sources".to_owned(),
            "web_search".to_owned(),
            "web_fetch".to_owned(),
        ];
        let missing = skill_problems(
            dir.path(),
            None,
            dir.path(),
            &role,
            &tools,
            &BTreeSet::new(),
            None,
        );
        assert_eq!(missing.len(), 1, "{missing:?}");
        assert!(missing[0].contains("web"), "{missing:?}");
        assert!(missing[0].contains("缺 key"), "{missing:?}");

        let mut keys = BTreeSet::new();
        keys.insert(tools::ToolKey::WebSearch);
        let ready = skill_problems(dir.path(), None, dir.path(), &role, &tools, &keys, None);
        assert!(ready.is_empty(), "{ready:?}");
    }

    #[test]
    fn write_and_run_tools_are_removed_by_the_role_switches_only() {
        let tools = [
            "read".to_owned(),
            "write".to_owned(),
            "edit".to_owned(),
            "office_create".to_owned(),
            "bash".to_owned(),
            "job_output".to_owned(),
            "task_report".to_owned(),
        ];
        let all_off = effective_tools(
            &tools,
            &team::RoleProfile {
                name: "小禾".to_owned(),
                color: String::new(),
                summary: String::new(),
                responsible: String::new(),
                how: String::new(),
                self_check: String::new(),
                not_do: String::new(),
                skills: Vec::new(),
                model: None,
                write_files: false,
                run_commands: false,
                knowledge: Vec::new(),
                experience: Vec::new(),
            },
        );
        assert_eq!(all_off, vec!["read", "task_report"]);
    }

    fn plain_profile(how: &str) -> team::RoleProfile {
        team::RoleProfile {
            name: "小禾".to_owned(),
            color: String::new(),
            summary: String::new(),
            responsible: "核对资料".to_owned(),
            how: how.to_owned(),
            self_check: String::new(),
            not_do: String::new(),
            skills: Vec::new(),
            model: None,
            write_files: false,
            run_commands: false,
            knowledge: Vec::new(),
            experience: Vec::new(),
        }
    }

    fn new_task(dir: &Path) -> tasks::NewTask {
        tasks::NewTask {
            title: "旧任务".to_owned(),
            requirement: "按要求做".to_owned(),
            dod: "做完".to_owned(),
            cwd: dir.to_path_buf(),
            conversation: tasks::ConversationId::new("kind-role-legacy"),
            model: tasks::ModelChoice {
                connection: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                effort_wanted: "high".to_owned(),
            },
            tools: vec!["read".to_owned()],
            authorized: None,
            quote: None,
            quote_source: None,
            kind_note: None,
            project_id: None,
            cwd_source: None,
            flow: None,
        }
    }

    /// 旧任务行里自动冻的 version（pinned=false）不再当固定选版：接手时按当前版解析；
    /// 用户明确固定选的版本（pinned=true）仍跟那一版（04 篇 8.2）。
    #[test]
    fn an_old_auto_frozen_version_is_not_a_pin() {
        let dir = tempfile::tempdir().unwrap();
        let team_store = team::RoleStore::open(dir.path().join(team::TEAM_DB_FILE)).unwrap();
        let receipt = team_store
            .onboard(
                "role-legacy",
                team::NewRole {
                    project_id: None,
                    profile: plain_profile("先找一手页面"),
                    reason: "旧任务".to_owned(),
                },
                1_000,
            )
            .unwrap();
        team_store
            .update(
                "role-legacy-update",
                &receipt.role_id,
                1,
                team::RoleUpdate {
                    profile: plain_profile("先看二手来源再回头核一手"),
                    change: team::ChangeRecord {
                        summary: "换了做法".to_owned(),
                        reason: "测试".to_owned(),
                        decided_by: team::DecidedBy::User,
                    },
                },
                2_000,
            )
            .unwrap();
        let task_store = tasks::Store::open(dir.path().join("tasks.sqlite")).unwrap();
        let legacy_role = tasks::TaskRole {
            role_id: receipt.role_id.clone(),
            version: Some(1),
            pinned: false,
            name: "小禾".to_owned(),
            snapshot: None,
        };
        let (task, _) = task_store
            .create_task_once_with_role(
                new_task(dir.path()),
                tasks::TaskPolicy::default(),
                Vec::new(),
                Some(legacy_role.clone()),
                "legacy-task",
                3_000,
            )
            .unwrap();
        let resolved = resolve(dir.path(), &task, None).unwrap().unwrap();
        assert_eq!(resolved.version, Some(2), "旧任务下次接手用当前版");
        assert!(resolved.profile.how.contains("先看二手来源"));

        let (pinned_task, _) = task_store
            .create_task_once_with_role(
                new_task(dir.path()),
                tasks::TaskPolicy::default(),
                Vec::new(),
                Some(tasks::TaskRole {
                    pinned: true,
                    ..legacy_role
                }),
                "pinned-task",
                4_000,
            )
            .unwrap();
        let pinned = resolve(dir.path(), &pinned_task, None).unwrap().unwrap();
        assert_eq!(pinned.version, Some(1), "固定选版仍跟第 1 版");
    }
}

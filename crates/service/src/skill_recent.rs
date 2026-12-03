//! 能力页「最近用到」：一个 Attempt 一行，任务标题/项目名/结果由服务从任务事实查好。
//!
//! 读的是 skill_use 的原始流水，按 Attempt 合并：同一次 Attempt 里加载和打回只出一行，
//! 打回优先于加载；还在跑的 Attempt 不列。任务、报告和项目名从各自的库查，页面只管显示。

use skillstore::SkillStore;
use tasks::{Attempt, AttemptId, ReportState, Store, Task, TaskId};

use crate::error::ServiceError;
use crate::protocol::SkillUseView;

/// 最多列几行；每次多取一些流水，够合并出这么多 Attempt。
const RECENT_ATTEMPTS: u32 = 8;
const ROWS_PER_ATTEMPT: u32 = 8;

/// 一个技能最近用到的 Attempt，新的在前。
pub(crate) fn recent_uses(
    skills: &SkillStore,
    tasks: &Store,
    projects: Option<&tasks::ProjectStore>,
    roles: Option<&team::RoleStore>,
    origin_id: &str,
) -> Result<Vec<SkillUseView>, ServiceError> {
    let rows = skills.recent_uses(origin_id, RECENT_ATTEMPTS * ROWS_PER_ATTEMPT)?;
    let project_names = projects
        .and_then(|store| store.list().ok())
        .map(|projects| {
            projects
                .into_iter()
                .map(|project| (project.id, project.name))
                .collect::<std::collections::HashMap<_, _>>()
        })
        .unwrap_or_default();

    let mut groups: Vec<Group> = Vec::new();
    for row in rows {
        match groups
            .iter_mut()
            .find(|group| group.attempt_key == row.attempt_id)
        {
            Some(group) => group.absorb(row),
            None => groups.push(Group::new(row)),
        }
    }

    let mut uses = Vec::new();
    for group in groups {
        if uses.len() >= RECENT_ATTEMPTS as usize {
            break;
        }
        let Some(task_id) = group.task_id.clone() else {
            continue;
        };
        let Ok(Some(task)) = tasks.task(&TaskId::from(task_id.as_str())) else {
            continue;
        };
        let Some(attempt_id) = attempt_of_key(&group.attempt_key) else {
            continue;
        };
        let Some(attempt) = task.attempt(attempt_id) else {
            continue;
        };
        let Some(result) = result_of(&task, attempt, group.returned) else {
            continue;
        };
        let project_name = task
            .project_id
            .as_deref()
            .and_then(|id| project_names.get(id).cloned());
        let role_id = attempt
            .role
            .as_ref()
            .map(|role| role.role_id.clone())
            .or_else(|| task.role.as_ref().map(|role| role.role_id.clone()));
        let (role_id, role_name) = match role_id {
            Some(id) => {
                let name = role_name(roles, &id)?;
                (Some(id), Some(name))
            }
            None => (None, Some("默认角色".to_owned())),
        };
        uses.push(SkillUseView {
            at: group.at,
            attempt_id: group.attempt_key,
            task_id: Some(task_id),
            target_kind: group.target_kind,
            target_id: group.target_id,
            version: group.version,
            event: if group.returned { "returned" } else { "loaded" }.to_owned(),
            judged_by: group.judged_by,
            task_title: Some(task.title),
            project_name,
            result: Some(result.to_owned()),
            role_id,
            role_name,
        });
    }
    Ok(uses)
}

/// 最近用到第二行的角色名：取现在这一版的名字（改名就是新名）。
///
/// 试岗草稿没有正式版本，读草稿里的名字；角色不在了、库打不开就照 id，不拿派活时的
/// 旧名字顶（D129 不缓存旧名）。
fn role_name(roles: Option<&team::RoleStore>, role_id: &str) -> Result<String, ServiceError> {
    let Some(store) = roles else {
        return Ok(role_id.to_owned());
    };
    if store
        .get(role_id)
        .map_err(|error| ServiceError::TeamUnavailable(error.to_string()))?
        .is_none()
    {
        return Ok(role_id.to_owned());
    }
    if let Some(version) = store
        .current_version(role_id)
        .map_err(|error| ServiceError::TeamUnavailable(error.to_string()))?
    {
        return Ok(version.profile.name);
    }
    if let Some(draft) = store
        .draft(role_id)
        .map_err(|error| ServiceError::TeamUnavailable(error.to_string()))?
    {
        return Ok(draft.profile.name);
    }
    Ok(role_id.to_owned())
}

/// 同一个 Attempt 的流水合成一行；第一个（最新的）决定展示哪些原始字段。
struct Group {
    attempt_key: String,
    task_id: Option<String>,
    at: i64,
    target_kind: String,
    target_id: String,
    version: u32,
    returned: bool,
    judged_by: Option<String>,
}

impl Group {
    fn new(row: skillstore::SkillUse) -> Self {
        let task_id = row.task_id.clone().or_else(|| {
            row.attempt_id
                .rsplit_once('#')
                .map(|(task, _)| task.to_owned())
        });
        let returned = row.event == "returned";
        Self {
            attempt_key: row.attempt_id,
            task_id,
            at: row.at,
            target_kind: row.target_kind,
            target_id: row.target_id,
            version: row.version,
            returned,
            judged_by: returned.then_some(row.judged_by).flatten(),
        }
    }

    fn absorb(&mut self, row: skillstore::SkillUse) {
        if row.at > self.at {
            self.at = row.at;
        }
        if row.event == "returned" {
            self.returned = true;
        }
        if self.judged_by.is_none() {
            self.judged_by = row.judged_by;
        }
    }
}

/// Attempt 身份是 [任务 id]#[Attempt 号]；解析失败就当这条记录不认识。
fn attempt_of_key(key: &str) -> Option<AttemptId> {
    let (_, number) = key.rsplit_once('#')?;
    Some(AttemptId(number.parse().ok()?))
}

/// 页面上的结果词：打回优先；还在跑的不列；结束了的按报告状态分交了/出错。
fn result_of(task: &Task, attempt: &Attempt, returned: bool) -> Option<&'static str> {
    if returned {
        return Some("returned");
    }
    attempt.ended_at?;
    let report = task
        .reports
        .iter()
        .rev()
        .find(|report| report.attempt_id == attempt.id)
        .map(|report| report.state);
    match report {
        Some(ReportState::Ready) => Some("done"),
        Some(ReportState::Failed | ReportState::Blocked) => Some("fail"),
        Some(ReportState::Waiting) | None => attempt.end.is_some().then_some("fail"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use skillstore::{LocalRoot, UsageTarget};
    use tasks::{
        AttemptEnd, ConversationId, EffectKind, ModelChoice, NewReport, NewTask, ReportOrigin,
        ReportState,
    };

    use super::*;

    fn write_skill(data: &Path) {
        let dir = data.join("skills/probe");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---
name: probe
description: 用来试
---
BODY
",
        )
        .unwrap();
    }

    fn draft(data: &Path) -> NewTask {
        NewTask {
            title: "在跑的任务".to_owned(),
            requirement: "加载技能".to_owned(),
            dod: "读到正文".to_owned(),
            cwd: data.to_path_buf(),
            conversation: ConversationId::new("kind-session-recent"),
            model: ModelChoice {
                connection: "deepseek".to_owned(),
                model: "deepseek-chat".to_owned(),
                effort_wanted: "default".to_owned(),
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

    #[test]
    fn a_running_attempt_is_not_listed_and_a_ready_one_is_done() {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path();
        write_skill(data);
        let skills = SkillStore::open(data).unwrap();
        skills
            .register_local_origins(&[LocalRoot::new(data.join("skills"), true)], 1_000)
            .unwrap();
        let tasks = Store::open(data.join(crate::TASKS_DB_FILE)).unwrap();
        let task = tasks.create_task(draft(data), 1_000).unwrap();
        let launch = tasks
            .claim_effect(EffectKind::Launch, 1_001)
            .unwrap()
            .unwrap();
        tasks.complete_effect(&launch).unwrap();
        let attempt = tasks.begin_attempt(&task.id, 1_002).unwrap();
        skills
            .record_loaded(
                &UsageTarget::origin("probe", 1),
                &format!("{}#{}", task.id.as_str(), attempt.0),
                Some(task.id.as_str()),
                1_003,
            )
            .unwrap();

        let running = recent_uses(&skills, &tasks, None, None, "probe").unwrap();
        assert!(running.is_empty(), "在跑的 Attempt 不列：{running:?}");

        tasks
            .record_report(
                &task.id,
                attempt,
                NewReport {
                    state: ReportState::Ready,
                    origin: ReportOrigin::Agent,
                    summary: "加载好了".to_owned(),
                    question: None,
                    outside: Vec::new(),
                },
                1_004,
            )
            .unwrap();
        tasks
            .end_attempt(&task.id, attempt, 1_005, AttemptEnd::Reported)
            .unwrap();

        let done = recent_uses(&skills, &tasks, None, None, "probe").unwrap();
        assert_eq!(done.len(), 1, "一个 Attempt 一行：{done:?}");
        assert_eq!(done[0].result.as_deref(), Some("done"));
        assert_eq!(done[0].task_title.as_deref(), Some("在跑的任务"));
        assert_eq!(done[0].project_name, None, "个人任务没有项目名");
        assert_eq!(done[0].role_id, None, "没有指派角色：默认角色做的");
        assert_eq!(done[0].role_name.as_deref(), Some("默认角色"));
    }

    fn profile(name: &str) -> team::RoleProfile {
        team::RoleProfile {
            name: name.to_owned(),
            color: String::new(),
            summary: String::new(),
            responsible: String::new(),
            how: String::new(),
            self_check: String::new(),
            not_do: String::new(),
            skills: vec!["probe".to_owned()],
            model: None,
            write_files: false,
            run_commands: false,
            knowledge: Vec::new(),
            experience: Vec::new(),
        }
    }

    /// 跑完一个用 probe 的任务，返回任务 id。
    fn finished_task(
        store: &Store,
        data: &Path,
        title: &str,
        role: Option<tasks::TaskRole>,
    ) -> String {
        let mut new = draft(data);
        new.title = title.to_owned();
        let task = store
            .create_task_once_with_role(
                new,
                tasks::TaskPolicy::default(),
                Vec::new(),
                role,
                title,
                1_000,
            )
            .unwrap()
            .0;
        let launch = store
            .claim_effect(EffectKind::Launch, 1_001)
            .unwrap()
            .unwrap();
        store.complete_effect(&launch).unwrap();
        let attempt = store.begin_attempt(&task.id, 1_002).unwrap();
        let skills = SkillStore::open(data).unwrap();
        skills
            .register_local_origins(&[LocalRoot::new(data.join("skills"), true)], 1_000)
            .unwrap();
        skills
            .record_loaded(
                &UsageTarget::origin("probe", 1),
                &format!("{}#{}", task.id.as_str(), attempt.0),
                Some(task.id.as_str()),
                1_003,
            )
            .unwrap();
        store
            .record_report(
                &task.id,
                attempt,
                NewReport {
                    state: ReportState::Ready,
                    origin: ReportOrigin::Agent,
                    summary: "加载好了".to_owned(),
                    question: None,
                    outside: Vec::new(),
                },
                1_004,
            )
            .unwrap();
        store
            .end_attempt(&task.id, attempt, 1_005, AttemptEnd::Reported)
            .unwrap();
        task.id.as_str().to_owned()
    }

    #[test]
    fn the_recent_role_name_follows_the_current_version_and_missing_roles_keep_the_id() {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path();
        write_skill(data);
        let roles = team::RoleStore::open(data.join(team::TEAM_DB_FILE)).unwrap();
        let receipt = roles
            .onboard(
                "req-recent-role",
                team::NewRole {
                    project_id: None,
                    profile: profile("小禾"),
                    reason: "招一个核对资料的人".to_owned(),
                },
                900,
            )
            .unwrap();
        let tasks = Store::open(data.join(crate::TASKS_DB_FILE)).unwrap();
        let role = tasks::TaskRole {
            role_id: receipt.role_id.clone(),
            version: None,
            pinned: false,
            name: "小禾".to_owned(),
            snapshot: None,
        };
        finished_task(&tasks, data, "姓名的任务", Some(role.clone()));

        let uses = recent_uses(
            &SkillStore::open(data).unwrap(),
            &tasks,
            None,
            Some(&roles),
            "probe",
        )
        .unwrap();
        assert_eq!(uses[0].role_id.as_deref(), Some(receipt.role_id.as_str()));
        assert_eq!(uses[0].role_name.as_deref(), Some("小禾"));

        // 改名：同一行读出当前版的新名字，不缓存派活时的旧名。
        roles
            .update(
                "req-recent-rename",
                &receipt.role_id,
                1,
                team::RoleUpdate {
                    profile: profile("小禾改"),
                    change: team::ChangeRecord {
                        summary: "改名".to_owned(),
                        reason: "用户改名".to_owned(),
                        decided_by: team::DecidedBy::User,
                    },
                },
                1_100,
            )
            .unwrap();
        let uses = recent_uses(
            &SkillStore::open(data).unwrap(),
            &tasks,
            None,
            Some(&roles),
            "probe",
        )
        .unwrap();
        assert_eq!(uses[0].role_name.as_deref(), Some("小禾改"));

        // 角色没了：照 id，不报错、不拿旧名顶。
        let gone = tasks::TaskRole {
            role_id: "role-gone".to_owned(),
            version: None,
            pinned: false,
            name: "写进任务行的旧名".to_owned(),
            snapshot: None,
        };
        finished_task(&tasks, data, "找不到角色的任务", Some(gone));
        let uses = recent_uses(
            &SkillStore::open(data).unwrap(),
            &tasks,
            None,
            Some(&roles),
            "probe",
        )
        .unwrap();
        let missing = uses
            .iter()
            .find(|used| used.task_title.as_deref() == Some("找不到角色的任务"))
            .expect("找到那一条");
        assert_eq!(missing.role_id.as_deref(), Some("role-gone"));
        assert_eq!(missing.role_name.as_deref(), Some("role-gone"));
    }
}

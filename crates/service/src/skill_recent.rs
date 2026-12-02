//! 能力页「最近用到」：一个 Attempt 一行，任务标题/项目名/结果由服务从任务事实查好。
//!
//! 读的是 skill_use 的原始流水，按 Attempt 合并：同一次 Attempt 里加载和打回只出一行，
//! 打回优先于加载；还在跑的 Attempt 不列。任务、报告和项目名从各自的库查，页面只管显示。

use skillstore::SkillStore;
use tasks::{Attempt, AttemptId, ReportState, Store, Task, TaskId};

use crate::protocol::SkillUseView;

/// 最多列几行；每次多取一些流水，够合并出这么多 Attempt。
const RECENT_ATTEMPTS: u32 = 8;
const ROWS_PER_ATTEMPT: u32 = 8;

/// 一个技能最近用到的 Attempt，新的在前。
pub(crate) fn recent_uses(
    skills: &SkillStore,
    tasks: &Store,
    projects: Option<&tasks::ProjectStore>,
    origin_id: &str,
) -> Result<Vec<SkillUseView>, skillstore::SkillStoreError> {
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
        });
    }
    Ok(uses)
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

        let running = recent_uses(&skills, &tasks, None, "probe").unwrap();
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

        let done = recent_uses(&skills, &tasks, None, "probe").unwrap();
        assert_eq!(done.len(), 1, "一个 Attempt 一行：{done:?}");
        assert_eq!(done[0].result.as_deref(), Some("done"));
        assert_eq!(done[0].task_title.as_deref(), Some("在跑的任务"));
        assert_eq!(done[0].project_name, None, "个人任务没有项目名");
    }
}

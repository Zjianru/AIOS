//! 档案六页从任务推出来的事实：履历、手上的事、三个数、技能用不了的原因。
//!
//! 只读派生：不落库、不另存一份角色历史；页面和 Kind 都读 team_surface::read 的同一份。

use std::collections::BTreeMap;
use std::path::Path;

use crate::error::ServiceError;
use crate::protocol::{TeamRecentView, TeamRoleStatsView, TeamRoleWorkView, TeamSkillFactView};
use tasks::{GateConclusion, ReportState, Stage};

/// 一个角色的任务派生：履历（新的在前）、手上的事、三个数。
pub(crate) struct RoleWorks {
    pub all: Vec<TeamRoleWorkView>,
    pub active: Vec<TeamRoleWorkView>,
    pub stats: TeamRoleStatsView,
}

impl RoleWorks {
    /// 名册的「在做 · 任务名」。
    pub fn working_task(&self) -> Option<&str> {
        self.active
            .iter()
            .find(|work| work.word == "在做")
            .map(|work| work.title.as_str())
    }

    /// 名册的「最近交了什么」。
    pub fn recent(&self) -> Option<TeamRecentView> {
        // 「最近交了什么」含在等你看（名册照原型 latestOf）；在做的还没交，不算。
        self.all
            .iter()
            .find(|work| work.word != "在做")
            .map(|work| TeamRecentView {
                task_id: work.task_id.clone(),
                title: work.title.clone(),
                word: work.word.clone(),
                at: work.at,
                summary: work.gives.clone(),
            })
    }
}

/// 一次任务库读出的全部档案派生：按角色分组，另留一份任务 id → 标题（经验写「来自哪件事」）。
pub(crate) struct TaskFacts {
    pub roles: BTreeMap<String, RoleWorks>,
    pub titles: BTreeMap<String, String>,
}

/// 一次读完任务库，按角色 id 分组；没有角色的任务不参与。
pub(crate) fn by_role(
    store: &tasks::Store,
    projects: &BTreeMap<String, String>,
) -> Result<TaskFacts, ServiceError> {
    let all = store
        .all_tasks()
        .map_err(|error| ServiceError::TeamUnavailable(format!("任务库读不出来：{error}")))?;
    let mut grouped: BTreeMap<String, Vec<TeamRoleWorkView>> = BTreeMap::new();
    let mut titles = BTreeMap::new();
    for task in &all {
        titles.insert(task.id.as_str().to_owned(), task.title.clone());
        let Some(role) = task.role.as_ref() else {
            continue;
        };
        if role.role_id.trim().is_empty() {
            continue;
        }
        let Some(work) = work_of(store, task, projects)? else {
            continue;
        };
        grouped.entry(role.role_id.clone()).or_default().push(work);
    }
    let mut out = BTreeMap::new();
    for (role_id, mut works) in grouped {
        works.sort_by(|left, right| {
            right
                .at
                .cmp(&left.at)
                .then_with(|| right.task_id.cmp(&left.task_id))
        });
        let active: Vec<TeamRoleWorkView> = works
            .iter()
            .filter(|work| is_in_hand(work.word.as_str()))
            .cloned()
            .collect();
        let stats = stats_of(&works);
        out.insert(
            role_id,
            RoleWorks {
                all: works,
                active,
                stats,
            },
        );
    }
    Ok(TaskFacts { roles: out, titles })
}

fn is_in_hand(word: &str) -> bool {
    word == "在做" || word == "在等你看"
}

fn stats_of(works: &[TeamRoleWorkView]) -> TeamRoleStatsView {
    let mut stats = TeamRoleStatsView::default();
    for work in works {
        match work.word.as_str() {
            "通过" => {
                stats.done += 1;
                stats.delivered += 1;
            }
            "打回后通过" => {
                stats.done += 1;
                stats.delivered += 1;
                stats.bounced += 1;
            }
            "打回" => {
                stats.done += 1;
                stats.bounced += 1;
            }
            "在等你看" | "在做" => {}
            _ => {}
        }
    }
    stats
}

/// 一件任务在档案里的一行；取消的、没开始就关掉的没有可说的结果，不列。
fn work_of(
    store: &tasks::Store,
    task: &tasks::Task,
    projects: &BTreeMap<String, String>,
) -> Result<Option<TeamRoleWorkView>, ServiceError> {
    let stage = task.stage(false);
    let report = task
        .latest_report()
        .filter(|report| report.state == ReportState::Ready);
    let (word, at, gives, why) = match report {
        Some(report) => {
            let accepted = task
                .acceptances
                .iter()
                .any(|acceptance| acceptance.report_id == report.id);
            let mut word = if accepted { "通过" } else { "在等你看" };
            let mut at = report.at;
            let mut why = None;
            let gate = store
                .guarding_gate(&task.id)
                .map_err(|error| ServiceError::TeamUnavailable(error.to_string()))?;
            if let Some(verdict) = gate
                .as_ref()
                .and_then(|gate| {
                    gate.verdicts
                        .iter()
                        .rev()
                        .find(|verdict| verdict.candidate.report_id == report.id)
                })
                .filter(|verdict| verdict.conclusion == GateConclusion::NeedsFix)
            {
                why = verdict.note.clone();
                if accepted {
                    word = "打回后通过";
                } else if verdict.at >= report.at {
                    word = "打回";
                    at = verdict.at;
                }
            }
            (word, at, report.summary.clone(), why)
        }
        None => {
            if task.cancelled.is_some() {
                return Ok(None);
            }
            match stage {
                Stage::Pending | Stage::Running | Stage::NeedsConditions => {
                    ("在做", last_activity(task), String::new(), None)
                }
                Stage::ReadyForReview | Stage::RequirementMet | Stage::Closed => return Ok(None),
            }
        }
    };
    Ok(Some(TeamRoleWorkView {
        task_id: task.id.as_str().to_owned(),
        title: task.title.clone(),
        project_id: task.project_id.clone(),
        project_name: task
            .project_id
            .as_ref()
            .and_then(|id| projects.get(id))
            .cloned(),
        word: word.to_owned(),
        at,
        gives,
        why,
        // 流程 id@版本 › 步骤 id 的任务来源字段还没接；这里不编，页面留出位置。
        where_text: None,
        requirement: task.requirement.clone(),
        dod: task.dod.clone(),
    }))
}

/// 在做的事从最近一次开跑算；还没开跑就用派活时间。
fn last_activity(task: &tasks::Task) -> i64 {
    task.runs
        .iter()
        .flat_map(|run| run.attempts.iter().map(|attempt| attempt.started_at))
        .max()
        .unwrap_or(task.created_at)
}

/// 当前版配的每一项技能：来源和现在用不了的原因。
///
/// 来源按现场找：项目里有复制版写「项目专属」；个人复制版/原件写「你装的」；只在
/// 程序里带的写「内置」。不查工具凭证（缺 key 由能力页状态给），也不往角色身上存。
pub(crate) fn skill_facts(
    data_dir: &Path,
    projects: Option<&tasks::ProjectStore>,
    project_id: Option<&str>,
    skills: &[String],
) -> Vec<TeamSkillFactView> {
    if skills.is_empty() {
        return Vec::new();
    }
    let switches = tools::plugins::switches_for(data_dir);
    let mut roots: Vec<(std::path::PathBuf, &'static str)> = Vec::new();
    if let Some(project_id) = project_id {
        let project_root = projects
            .and_then(|store| store.get(project_id).ok().flatten())
            .and_then(|project| project.dir);
        if let Some(root) = project_root {
            roots.push((root.join(tools::PROJECT_SKILLS), "项目专属"));
        }
        roots.push((
            skillstore::copy_root(data_dir, &skillstore::Place::Project(project_id.to_owned())),
            "项目专属",
        ));
    }
    roots.push((skillstore::personal_copies_root(data_dir), "你装的"));
    roots.push((skillstore::origins_root(data_dir), "你装的"));
    let bundled = tools::bundled_skills();
    let mut facts = Vec::new();
    for skill in skills {
        let skill = skill.trim();
        if skill.is_empty() {
            continue;
        }
        let found = roots
            .iter()
            .find(|(root, _)| root.join(skill).join("SKILL.md").is_file());
        if let Some((_, source)) = found {
            facts.push(TeamSkillFactView {
                skill: skill.to_owned(),
                source: (*source).to_owned(),
                problem: None,
            });
            continue;
        }
        match bundled.iter().find(|candidate| candidate.name == skill) {
            None => facts.push(TeamSkillFactView {
                skill: skill.to_owned(),
                source: "能力页里没有".to_owned(),
                problem: Some("能力页里没有这一条".to_owned()),
            }),
            Some(found) => facts.push(TeamSkillFactView {
                skill: skill.to_owned(),
                source: "内置".to_owned(),
                problem: found
                    .plugin
                    .is_some_and(|plugin| !switches.is_on(plugin))
                    .then(|| "插件关着".to_owned()),
            }),
        }
    }
    facts
}

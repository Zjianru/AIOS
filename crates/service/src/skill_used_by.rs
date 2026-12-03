//! 能力「谁在用」：不另存，从角色当前版技能和流程当前版步骤技能推（D129、D181）。
//!
//! 页面和 Kind 读同一份：skill-list / skill-read 和 aios_query 的 skill 主题都从这里出。
//! 角色停用也算（档案还在，重新启用就接着用）；试岗草稿没有正式版本，不算。
//! 流程取当前版；归档的流程也列（版本还在）。找不到的角色/流程不编名字，引用处照 id。

use std::collections::BTreeMap;
use std::path::Path;

use crate::error::ServiceError;
use crate::protocol::{SkillUsedByRoleView, SkillUsedByStepView, SkillUsedByView};

/// 一次扫出来的索引：能力 id → 谁在用。
#[derive(Debug, Default)]
pub(crate) struct UsedByIndex {
    by_skill: BTreeMap<String, SkillUsedByView>,
}

impl UsedByIndex {
    /// 一个能力的「谁在用」；没人用时是空的两栏。
    pub(crate) fn get(&self, skill_id: &str) -> SkillUsedByView {
        self.by_skill.get(skill_id).cloned().unwrap_or_default()
    }
}

/// 打开团队库和流程库各扫一遍。
///
/// 库文件还不存在就按空读，不新建：打开能力页不该在数据目录里多出两个库。
/// 文件在但读不出来（schema 太新/损坏）照实报错，不把「谁在用」装成空。
pub(crate) fn index(data_dir: &Path) -> Result<UsedByIndex, ServiceError> {
    let mut index = UsedByIndex::default();
    collect_roles(data_dir, &mut index)?;
    collect_flows(data_dir, &mut index)?;
    Ok(index)
}

fn collect_roles(data_dir: &Path, index: &mut UsedByIndex) -> Result<(), ServiceError> {
    let path = data_dir.join(team::TEAM_DB_FILE);
    if !path.exists() {
        return Ok(());
    }
    let store = team::RoleStore::open(&path)
        .map_err(|error| ServiceError::TeamUnavailable(format!("角色库读不出来：{error}")))?;
    for role in store.list().map_err(team_error)? {
        let Some(version) = store.current_version(&role.id).map_err(team_error)? else {
            continue;
        };
        for skill_id in &version.profile.skills {
            let entry = index.by_skill.entry(skill_id.clone()).or_default();
            if !entry.roles.iter().any(|used| used.role_id == role.id) {
                entry.roles.push(SkillUsedByRoleView {
                    role_id: role.id.clone(),
                    role_name: version.profile.name.clone(),
                    status: Some(crate::team_surface::status_view(role.status)),
                });
            }
        }
    }
    Ok(())
}

fn collect_flows(data_dir: &Path, index: &mut UsedByIndex) -> Result<(), ServiceError> {
    let path = data_dir.join(flows::FLOWS_DB_FILE);
    if !path.exists() {
        return Ok(());
    }
    let store = flows::FlowStore::open(&path)
        .map_err(|error| ServiceError::FlowUnavailable(format!("流程库读不出来：{error}")))?;
    for flow in store.list().map_err(flow_error)? {
        let Some(version) = store.current_version(&flow.id).map_err(flow_error)? else {
            continue;
        };
        for node in &version.graph.nodes {
            for skill_id in &node.skills {
                index
                    .by_skill
                    .entry(skill_id.clone())
                    .or_default()
                    .steps
                    .push(SkillUsedByStepView {
                        flow_id: flow.id.clone(),
                        flow_name: flow.name.clone(),
                        step_id: node.id.clone(),
                        step_name: node.name.clone(),
                    });
            }
        }
    }
    Ok(())
}

fn team_error(error: team::TeamError) -> ServiceError {
    ServiceError::TeamUnavailable(error.to_string())
}

fn flow_error(error: flows::FlowError) -> ServiceError {
    ServiceError::FlowUnavailable(error.to_string())
}

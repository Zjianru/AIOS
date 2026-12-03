//! 团队页和 Kind 读口的唯一角色视图：名册、角色详情、入职写入。
//!
//! 角色事实只从 team::RoleStore 读；项目名从项目库读；页面和 Kind 用同一份 read。
//! 入职只在这里落库，页面按钮（action-act）和 Kind 确认卡走同一个登记动作。

use std::collections::BTreeMap;
use std::path::Path;

use crate::error::ServiceError;
use crate::protocol::{
    TeamActionRequest, TeamActionResponse, TeamChangeView, TeamDecidedBy, TeamExperienceView,
    TeamKnowledgeMode, TeamKnowledgeView, TeamModelView, TeamPersonView, TeamReadRequest,
    TeamReadResponse, TeamReceiptView, TeamRecentView, TeamRoleStatus, TeamRoleView,
    TeamSkillFactView, TeamVersionView,
};
use team::{
    DecidedBy, KnowledgeMode, KnowledgeRef, NewRole, Role, RoleModel, RoleProfile, RoleStatus,
    RoleVersion,
};

/// 读名册；带 roleId 时同时读一个角色。项目筛选只看该项目专属。
pub(crate) fn read(
    data_dir: &Path,
    projects: Option<&tasks::ProjectStore>,
    tasks: Option<&tasks::Store>,
    request: TeamReadRequest,
) -> Result<TeamReadResponse, ServiceError> {
    let store = open_store(data_dir)?;
    let names = project_names(projects)?;
    let facts = match tasks {
        Some(tasks) => Some(crate::team_facts::by_role(tasks, &names)?),
        None => None,
    };
    let roles = store.list().map_err(team_error)?;
    let selected: Vec<&Role> = match request.project_id.as_deref().map(str::trim) {
        Some(project_id) if !project_id.is_empty() => roles
            .iter()
            .filter(|role| role.project_id.as_deref() == Some(project_id))
            .collect(),
        _ => roles.iter().collect(),
    };
    let mut people = Vec::with_capacity(selected.len());
    for role in selected {
        let version = store
            .current_version(&role.id)
            .map_err(team_error)?
            .ok_or_else(|| ServiceError::TeamUnavailable(format!("角色 {} 没有当前版", role.id)))?;
        let works = facts.as_ref().and_then(|facts| facts.roles.get(&role.id));
        let working_task = works
            .and_then(crate::team_facts::RoleWorks::working_task)
            .map(str::to_owned);
        let recent = works.and_then(crate::team_facts::RoleWorks::recent);
        people.push(person_view(role, &version, &names, working_task, recent));
    }
    let role = match request.role_id.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(role_id) => {
            let found = store
                .get(role_id)
                .map_err(team_error)?
                .ok_or_else(|| ServiceError::TeamUnavailable(format!("角色不存在：{role_id}")))?;
            let versions = store.versions(role_id).map_err(team_error)?;
            let works = facts.as_ref().and_then(|facts| facts.roles.get(role_id));
            let skills = versions
                .last()
                .map(|version| version.profile.skills.as_slice())
                .unwrap_or_default();
            let skill_facts = crate::team_facts::skill_facts(
                data_dir,
                projects,
                found.project_id.as_deref(),
                skills,
            );
            let task_titles = facts.as_ref().map(|facts| &facts.titles);
            Some(role_view(
                &found,
                &versions,
                &names,
                works,
                task_titles,
                skill_facts,
            ))
        }
    };
    Ok(TeamReadResponse {
        generated_at: crate::projects::now_ms(),
        people,
        role,
    })
}

/// 入职：规范化、核对项目、落第 1 版。调用方负责发 team/changed。
pub(crate) fn onboard(
    data_dir: &Path,
    projects: Option<&tasks::ProjectStore>,
    request: TeamActionRequest,
) -> Result<TeamActionResponse, ServiceError> {
    let request = normalize_request(request)?;
    if let Some(project_id) = request.project_id.as_deref() {
        let found = projects
            .and_then(|store| store.get(project_id).ok().flatten())
            .is_some();
        if !found {
            return Err(ServiceError::TeamUnavailable(format!(
                "项目不存在：{project_id}"
            )));
        }
    }
    let store = open_store(data_dir)?;
    let name = request.name.clone();
    let new = new_role(&request);
    let receipt = store
        .onboard(&request.request_id, new, crate::projects::now_ms())
        .map_err(team_error)?;
    Ok(TeamActionResponse {
        role_id: receipt.role_id.clone(),
        version: receipt.version,
        status: Some(TeamRoleStatus::Active),
        summary: format!("「{name}」入职了，第 1 版。"),
        receipt: receipt_view(&receipt),
    })
}

/// 先试岗：写草稿角色，不进名册；任务会把草稿快照抄进任务行。
pub(crate) fn probation(
    data_dir: &Path,
    projects: Option<&tasks::ProjectStore>,
    request: TeamActionRequest,
) -> Result<TeamActionResponse, ServiceError> {
    let request = normalize_request(request)?;
    check_project(projects, request.project_id.as_deref())?;
    let store = open_store(data_dir)?;
    let name = request.name.clone();
    let new = new_role(&request);
    let receipt = store
        .start_probation(&request.request_id, new, crate::projects::now_ms())
        .map_err(team_error)?;
    Ok(TeamActionResponse {
        role_id: receipt.role_id.clone(),
        version: receipt.version,
        status: Some(TeamRoleStatus::Probation),
        summary: format!("「{name}」先试岗：草稿不进名册，做完再定入不入职。"),
        receipt: receipt_view(&receipt),
    })
}

/// 试岗成功：草稿写正式第 1 版，进名册。
pub(crate) fn onboard_draft(
    data_dir: &Path,
    request: TeamActionRequest,
) -> Result<TeamActionResponse, ServiceError> {
    let request = normalize_identity_request(request)?;
    let role_id = request
        .role_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| ServiceError::TeamUnavailable("按草稿入职要带 roleId".to_owned()))?;
    let store = open_store(data_dir)?;
    let receipt = store
        .onboard_draft(&request.request_id, role_id, crate::projects::now_ms())
        .map_err(team_error)?;
    let name = store
        .current_version(role_id)
        .ok()
        .flatten()
        .map(|version| version.profile.name)
        .unwrap_or_else(|| role_id.to_owned());
    Ok(TeamActionResponse {
        role_id: receipt.role_id.clone(),
        version: receipt.version,
        status: Some(TeamRoleStatus::Active),
        summary: format!("「{name}」入职了，第 1 版。"),
        receipt: receipt_view(&receipt),
    })
}

/// 试岗不要了：草稿和角色行一起丢；已派的任务留着自己的快照。
pub(crate) fn discard_draft(
    data_dir: &Path,
    request: TeamActionRequest,
) -> Result<TeamActionResponse, ServiceError> {
    let request = normalize_identity_request(request)?;
    let role_id = request
        .role_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| ServiceError::TeamUnavailable("不要草稿要带 roleId".to_owned()))?;
    let store = open_store(data_dir)?;
    let receipt = store
        .discard_draft(&request.request_id, role_id, crate::projects::now_ms())
        .map_err(team_error)?;
    Ok(TeamActionResponse {
        role_id: receipt.role_id.clone(),
        version: receipt.version,
        status: None,
        summary: "试岗草稿丢掉了；没进名册，也没有正式版本。".to_owned(),
        receipt: receipt_view(&receipt),
    })
}

/// 改版：页面保存卡和 Kind 卡共用同一个入口；正在跑的任务不换版（D26）。
pub(crate) fn update(
    data_dir: &Path,
    request: TeamActionRequest,
) -> Result<TeamActionResponse, ServiceError> {
    let request = normalize_request(request)?;
    let role_id = request
        .role_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| ServiceError::TeamUnavailable("改版要带 roleId".to_owned()))?;
    let expected_version = request
        .expected_version
        .ok_or_else(|| ServiceError::TeamUnavailable("改版要带期望版本".to_owned()))?;
    let reason = request
        .change_reason
        .as_deref()
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .ok_or_else(|| ServiceError::TeamUnavailable("改版要写为什么".to_owned()))?;
    let summary = request
        .change_summary
        .as_deref()
        .map(str::trim)
        .filter(|summary| !summary.is_empty())
        .unwrap_or("改档案")
        .to_owned();
    let decided_by = match request.decided_by {
        None | Some(TeamDecidedBy::User) => team::DecidedBy::User,
        Some(TeamDecidedBy::KindApproved) => team::DecidedBy::KindApproved,
        Some(TeamDecidedBy::Onboarding) => {
            return Err(ServiceError::TeamUnavailable(
                "改版不能记成「入职」；入职只写第 1 版".to_owned(),
            ));
        }
    };
    let store = open_store(data_dir)?;
    // 经验的写入口还没接；改档时把当前版的经验原样带过去，不能在改别的字段时悄悄清掉。
    let current = store
        .current_version(role_id)
        .map_err(team_error)?
        .ok_or_else(|| ServiceError::TeamUnavailable("草稿没有可改的正式版本".to_owned()))?;
    let mut profile = request_profile(&request);
    profile.experience = current.profile.experience.clone();
    let name = profile.name.clone();
    let receipt = store
        .update(
            &request.request_id,
            role_id,
            expected_version,
            team::RoleUpdate {
                profile,
                change: team::ChangeRecord {
                    summary,
                    reason: reason.to_owned(),
                    decided_by,
                },
            },
            crate::projects::now_ms(),
        )
        .map_err(team_error)?;
    let status = store
        .get(role_id)
        .map_err(team_error)?
        .map(|role| status_view(role.status));
    Ok(TeamActionResponse {
        role_id: receipt.role_id.clone(),
        version: receipt.version,
        status,
        summary: format!("「{name}」改到第 {} 版。", receipt.version),
        receipt: receipt_view(&receipt),
    })
}

/// 停用/启用：页面按钮和 Kind 卡共用；已派的任务照常跑完，不自动换人。
pub(crate) fn set_status(
    data_dir: &Path,
    request: TeamActionRequest,
) -> Result<TeamActionResponse, ServiceError> {
    let request = normalize_identity_request(request)?;
    let role_id = request
        .role_id
        .as_deref()
        .ok_or_else(|| ServiceError::TeamUnavailable("停用/启用要带 roleId".to_owned()))?;
    let status = request
        .status
        .ok_or_else(|| ServiceError::TeamUnavailable("停用/启用要带 status".to_owned()))?;
    let status_model = match status {
        TeamRoleStatus::Active => team::RoleStatus::Active,
        TeamRoleStatus::Disabled => team::RoleStatus::Disabled,
        TeamRoleStatus::Probation => {
            return Err(ServiceError::TeamUnavailable(
                "不能把已有角色改回试岗".to_owned(),
            ));
        }
    };
    let store = open_store(data_dir)?;
    store
        .set_status(role_id, status_model, crate::projects::now_ms())
        .map_err(team_error)?;
    let role = store
        .get(role_id)
        .map_err(team_error)?
        .ok_or_else(|| ServiceError::TeamUnavailable("角色不存在".to_owned()))?;
    Ok(TeamActionResponse {
        role_id: role.id.clone(),
        version: role.current_version,
        status: Some(status),
        summary: match status {
            TeamRoleStatus::Disabled => "停用了；不接新活。".to_owned(),
            _ => "启用了；新任务可以再派给它。".to_owned(),
        },
        receipt: TeamReceiptView {
            request_id: request.request_id,
            action: "set-status".to_owned(),
            role_id: role.id,
            version: role.current_version,
            created_at: crate::projects::now_ms(),
        },
    })
}

fn check_project(
    projects: Option<&tasks::ProjectStore>,
    project_id: Option<&str>,
) -> Result<(), ServiceError> {
    if let Some(project_id) = project_id {
        let found = projects
            .and_then(|store| store.get(project_id).ok().flatten())
            .is_some();
        if !found {
            return Err(ServiceError::TeamUnavailable(format!(
                "项目不存在：{project_id}"
            )));
        }
    }
    Ok(())
}

/// 按草稿入职/丢掉只认 requestId + roleId；空名字等正式字段不参与。
fn normalize_identity_request(
    mut request: TeamActionRequest,
) -> Result<TeamActionRequest, ServiceError> {
    request.request_id = request.request_id.trim().to_owned();
    if request.request_id.is_empty() {
        return Err(ServiceError::TeamUnavailable(
            "要带请求号；重试时原样再发，不能为空".to_owned(),
        ));
    }
    request.role_id = request
        .role_id
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    Ok(request)
}

/// 把 Kind 卡的 details 规范成落库用的同一份；校验失败回给模型看。
///
/// 模型有时把空数组写成 `""`；这里只把 skills/knowledge 的空字符串换成 `[]`，
/// 真数组不动，其他类型仍交给 serde 拒绝，不静默丢字段。
pub(crate) fn normalize_details(raw: &serde_json::Value) -> Result<serde_json::Value, String> {
    let mut raw = raw.clone();
    normalize_array_details(&mut raw)?;
    let request: TeamActionRequest =
        serde_json::from_value(raw).map_err(|error| format!("details 不是入职字段：{error}"))?;
    let request = normalize_request(request).map_err(|error| error.to_string())?;
    serde_json::to_value(&request).map_err(|error| format!("details 没法序列化：{error}"))
}

fn normalize_array_details(raw: &mut serde_json::Value) -> Result<(), String> {
    let Some(object) = raw.as_object_mut() else {
        return Ok(());
    };
    for field in ["skills", "knowledge"] {
        let Some(value) = object.get_mut(field) else {
            continue;
        };
        match value {
            serde_json::Value::Array(_) => {}
            serde_json::Value::String(text) if text.trim().is_empty() => {
                *value = serde_json::Value::Array(Vec::new());
            }
            _ => {
                return Err(format!(
                    "details.{field} 必须是数组；没有就写 []，不要写空字符串或单个值"
                ));
            }
        }
    }
    Ok(())
}

/// 从规范化后的 details 读出来（页面 action-act 和确认卡 act 共用）。
pub(crate) fn request_from_details(
    details: &serde_json::Value,
) -> Result<TeamActionRequest, String> {
    serde_json::from_value(details.clone())
        .map_err(|error| format!("details 不是入职字段：{error}"))
}

fn normalize_request(mut request: TeamActionRequest) -> Result<TeamActionRequest, ServiceError> {
    request.request_id = request.request_id.trim().to_owned();
    if request.request_id.is_empty() {
        return Err(ServiceError::TeamUnavailable(
            "入职要带请求号；重试时原样再发，不能为空".to_owned(),
        ));
    }
    request.original_words = request.original_words.trim().to_owned();
    if request.action != "update" && request.original_words.is_empty() {
        return Err(ServiceError::TeamUnavailable(
            "入职/试岗要写用户的原话；不能由 Kind 代写".to_owned(),
        ));
    }
    request.project_id = request
        .project_id
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let profile = RoleProfile {
        name: request.name.clone(),
        color: request.color.clone(),
        summary: request.summary.clone(),
        responsible: request.responsible.clone(),
        how: request.how.clone(),
        self_check: request.self_check.clone(),
        not_do: request.not_do.clone(),
        skills: request.skills.clone(),
        model: request.model.as_ref().map(|model| RoleModel {
            connection: model.connection.clone(),
            model: model.model.clone(),
            effort: model.effort.clone(),
        }),
        write_files: request.write_files,
        run_commands: request.run_commands,
        knowledge: request
            .knowledge
            .iter()
            .map(|item| KnowledgeRef {
                material_id: item.material_id.clone(),
                mode: match item.mode {
                    TeamKnowledgeMode::Look => KnowledgeMode::Look,
                    TeamKnowledgeMode::Carry => KnowledgeMode::Carry,
                },
            })
            .collect(),
        experience: Vec::new(),
    }
    .normalize()
    .map_err(team_error)?;
    request.name = profile.name;
    request.color = profile.color;
    request.summary = profile.summary;
    request.responsible = profile.responsible;
    request.how = profile.how;
    request.self_check = profile.self_check;
    request.not_do = profile.not_do;
    request.skills = profile.skills;
    request.model = profile.model.map(|model| TeamModelView {
        connection: model.connection,
        model: model.model,
        effort: model.effort,
    });
    request.write_files = profile.write_files;
    request.run_commands = profile.run_commands;
    request.knowledge = profile
        .knowledge
        .into_iter()
        .map(|item| TeamKnowledgeView {
            material_id: item.material_id,
            mode: match item.mode {
                KnowledgeMode::Look => TeamKnowledgeMode::Look,
                KnowledgeMode::Carry => TeamKnowledgeMode::Carry,
            },
        })
        .collect();
    Ok(request)
}

fn new_role(request: &TeamActionRequest) -> NewRole {
    NewRole {
        project_id: request.project_id.clone(),
        profile: request_profile(request),
        reason: request.original_words.clone(),
    }
}

fn request_profile(request: &TeamActionRequest) -> RoleProfile {
    RoleProfile {
        name: request.name.clone(),
        color: request.color.clone(),
        summary: request.summary.clone(),
        responsible: request.responsible.clone(),
        how: request.how.clone(),
        self_check: request.self_check.clone(),
        not_do: request.not_do.clone(),
        skills: request.skills.clone(),
        model: request.model.as_ref().map(|model| RoleModel {
            connection: model.connection.clone(),
            model: model.model.clone(),
            effort: model.effort.clone(),
        }),
        write_files: request.write_files,
        run_commands: request.run_commands,
        knowledge: request
            .knowledge
            .iter()
            .map(|item| KnowledgeRef {
                material_id: item.material_id.clone(),
                mode: match item.mode {
                    TeamKnowledgeMode::Look => KnowledgeMode::Look,
                    TeamKnowledgeMode::Carry => KnowledgeMode::Carry,
                },
            })
            .collect(),
        experience: Vec::new(),
    }
}

fn open_store(data_dir: &Path) -> Result<team::RoleStore, ServiceError> {
    team::RoleStore::open(data_dir.join(team::TEAM_DB_FILE)).map_err(team_error)
}

fn team_error(error: team::TeamError) -> ServiceError {
    ServiceError::TeamUnavailable(error.to_string())
}

fn project_names(
    projects: Option<&tasks::ProjectStore>,
) -> Result<BTreeMap<String, String>, ServiceError> {
    let Some(store) = projects else {
        return Ok(BTreeMap::new());
    };
    let mut names = BTreeMap::new();
    for project in store
        .list()
        .map_err(|error| ServiceError::TeamUnavailable(format!("项目库读不出来：{error}")))?
    {
        names.insert(project.id, project.name);
    }
    Ok(names)
}

fn person_view(
    role: &Role,
    version: &RoleVersion,
    projects: &BTreeMap<String, String>,
    working_task: Option<String>,
    recent: Option<TeamRecentView>,
) -> TeamPersonView {
    TeamPersonView {
        id: role.id.clone(),
        name: version.profile.name.clone(),
        color: version.profile.color.clone(),
        summary: version.profile.summary.clone(),
        status: status_view(role.status),
        project_id: role.project_id.clone(),
        project_name: role
            .project_id
            .as_ref()
            .and_then(|id| projects.get(id))
            .cloned(),
        skills: version.profile.skills.clone(),
        knowledge: version
            .profile
            .knowledge
            .iter()
            .map(|item| item.material_id.clone())
            .collect(),
        current_version: role.current_version,
        working: working_task.is_some(),
        working_task,
        recent,
    }
}

fn role_view(
    role: &Role,
    versions: &[RoleVersion],
    projects: &BTreeMap<String, String>,
    works: Option<&crate::team_facts::RoleWorks>,
    task_titles: Option<&BTreeMap<String, String>>,
    skill_facts: Vec<TeamSkillFactView>,
) -> TeamRoleView {
    TeamRoleView {
        id: role.id.clone(),
        status: status_view(role.status),
        project_id: role.project_id.clone(),
        project_name: role
            .project_id
            .as_ref()
            .and_then(|id| projects.get(id))
            .cloned(),
        current_version: role.current_version,
        versions: versions
            .iter()
            .map(|version| version_view(version, task_titles))
            .collect(),
        joined_at: versions
            .first()
            .map(|version| version.created_at)
            .unwrap_or(0),
        works: works.map(|works| works.all.clone()).unwrap_or_default(),
        active: works.map(|works| works.active.clone()).unwrap_or_default(),
        stats: works.map(|works| works.stats.clone()).unwrap_or_default(),
        skill_facts,
    }
}

fn version_view(
    version: &RoleVersion,
    task_titles: Option<&BTreeMap<String, String>>,
) -> TeamVersionView {
    TeamVersionView {
        version: version.version,
        schema_version: version.schema_version,
        name: version.profile.name.clone(),
        color: version.profile.color.clone(),
        summary: version.profile.summary.clone(),
        responsible: version.profile.responsible.clone(),
        how: version.profile.how.clone(),
        self_check: version.profile.self_check.clone(),
        not_do: version.profile.not_do.clone(),
        skills: version.profile.skills.clone(),
        model: version.profile.model.as_ref().map(|model| TeamModelView {
            connection: model.connection.clone(),
            model: model.model.clone(),
            effort: model.effort.clone(),
        }),
        write_files: version.profile.write_files,
        run_commands: version.profile.run_commands,
        knowledge: version
            .profile
            .knowledge
            .iter()
            .map(|item| TeamKnowledgeView {
                material_id: item.material_id.clone(),
                mode: match item.mode {
                    KnowledgeMode::Look => TeamKnowledgeMode::Look,
                    KnowledgeMode::Carry => TeamKnowledgeMode::Carry,
                },
            })
            .collect(),
        experience: version
            .profile
            .experience
            .iter()
            .map(|item| TeamExperienceView {
                task_id: item.task_id.clone(),
                task_version: item.task_version,
                note: item.note.clone(),
                task_title: task_titles
                    .and_then(|titles| titles.get(&item.task_id))
                    .cloned(),
            })
            .collect(),
        change: TeamChangeView {
            summary: version.change.summary.clone(),
            reason: version.change.reason.clone(),
            decided_by: match version.change.decided_by {
                DecidedBy::User => TeamDecidedBy::User,
                DecidedBy::KindApproved => TeamDecidedBy::KindApproved,
                DecidedBy::Onboarding => TeamDecidedBy::Onboarding,
            },
        },
        created_at: version.created_at,
    }
}

pub(crate) fn status_view(status: RoleStatus) -> TeamRoleStatus {
    match status {
        RoleStatus::Probation => TeamRoleStatus::Probation,
        RoleStatus::Active => TeamRoleStatus::Active,
        RoleStatus::Disabled => TeamRoleStatus::Disabled,
    }
}

fn receipt_view(receipt: &team::WriteReceipt) -> TeamReceiptView {
    TeamReceiptView {
        request_id: receipt.request_id.clone(),
        action: receipt.action.clone(),
        role_id: receipt.role_id.clone(),
        version: receipt.version,
        created_at: receipt.created_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn raw_details() -> serde_json::Value {
        json!({
            "requestId": "req-1",
            "name": "小禾",
            "summary": "查竞品定价",
            "responsible": "负责公开定价的核对",
            "how": "先找一手页面",
            "selfCheck": "每个价格带来源",
            "notDo": "不编造价格",
            "originalWords": "招一个帮我查竞品定价的人"
        })
    }

    #[test]
    fn empty_string_array_fields_become_empty_arrays() {
        let mut details = raw_details();
        details["skills"] = json!("");
        details["knowledge"] = json!("");

        let normalized = normalize_details(&details).expect("空字符串应当归一成空数组");

        assert_eq!(normalized["skills"], json!([]));
        assert_eq!(normalized["knowledge"], json!([]));
        assert_eq!(normalized["responsible"], json!("负责公开定价的核对"));
    }

    #[test]
    fn real_arrays_are_kept() {
        let mut details = raw_details();
        details["skills"] = json!(["web"]);
        details["knowledge"] = json!([{ "materialId": "material-1", "mode": "look" }]);

        let normalized = normalize_details(&details).expect("真数组应当原样保留");

        assert_eq!(normalized["skills"], json!(["web"]));
        assert_eq!(
            normalized["knowledge"],
            json!([{ "materialId": "material-1", "mode": "look" }])
        );
    }

    #[test]
    fn non_empty_string_array_fields_are_rejected() {
        let mut details = raw_details();
        details["skills"] = json!("web");

        let error = normalize_details(&details).expect_err("单个字符串应当被拒绝");

        assert!(error.contains("skills"), "错误要指出字段：{error}");
        assert!(error.contains("数组"), "错误要说清要数组：{error}");
    }

    #[test]
    fn wrong_typed_array_fields_are_rejected_not_dropped() {
        let mut details = raw_details();
        details["knowledge"] = json!(42);

        let error = normalize_details(&details).expect_err("数字应当被拒绝");

        assert!(error.contains("knowledge"), "错误要指出字段：{error}");
    }
}

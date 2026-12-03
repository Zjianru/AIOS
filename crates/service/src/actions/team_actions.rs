//! 团队动作：入职、先试岗、改档、停用/启用都登记成确认卡动作，页面按钮走同一个 action-act。
//!
//! 卡片只展示程序填的事实；点确认后 act 调 RootHost::team_action，和 team-action 命令
//! 共用同一个写入口，不另写一套落库。

use std::path::PathBuf;

use serde_json::Value;

use crate::actions::{ActionEnv, ActionFuture, ActionKind, ActionOutcome, CardFact};
use crate::root_lifecycle::RootHost;

/// 入职：写正式角色和第 1 版。
pub struct TeamOnboardAction {
    data_dir: PathBuf,
}

impl TeamOnboardAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl ActionKind for TeamOnboardAction {
    fn name(&self) -> &str {
        "team_onboard"
    }

    fn skill(&self) -> &str {
        "aios-team"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        crate::team_surface::normalize_details(raw)
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let request = crate::team_surface::request_from_details(details)?;
        let project = match request.project_id.as_deref() {
            None => "个人（常驻）".to_owned(),
            Some(id) => project_label(&self.data_dir, id)?,
        };
        let model = match request.model.as_ref() {
            None => "跟着 Kind".to_owned(),
            Some(model) => {
                let effort = model
                    .effort
                    .as_deref()
                    .map(|effort| format!(" · {effort}"))
                    .unwrap_or_default();
                format!("{} · {}{effort}", model.connection, model.model)
            }
        };
        Ok(vec![
            CardFact {
                name: "姓名".to_owned(),
                value: request.name,
            },
            CardFact {
                name: "一句话".to_owned(),
                value: non_empty(&request.summary, "还没写"),
            },
            CardFact {
                name: "负责什么".to_owned(),
                value: non_empty(&request.responsible, "（空）"),
            },
            CardFact {
                name: "怎么做".to_owned(),
                value: non_empty(&request.how, "（空）"),
            },
            CardFact {
                name: "交付前自查".to_owned(),
                value: non_empty(&request.self_check, "（空）"),
            },
            CardFact {
                name: "不做什么".to_owned(),
                value: non_empty(&request.not_do, "（空）"),
            },
            CardFact {
                name: "技能".to_owned(),
                value: if request.skills.is_empty() {
                    "还没配技能".to_owned()
                } else {
                    request.skills.join("、")
                },
            },
            CardFact {
                name: "模型".to_owned(),
                value: model,
            },
            CardFact {
                name: "权限".to_owned(),
                value: format!(
                    "写文件：{}；跑命令：{}",
                    on_off(request.write_files),
                    on_off(request.run_commands)
                ),
            },
            CardFact {
                name: "项目".to_owned(),
                value: project,
            },
            CardFact {
                name: "版本".to_owned(),
                value: "第 1 版（入职）".to_owned(),
            },
            CardFact {
                name: "为什么".to_owned(),
                value: request.original_words,
            },
        ])
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let request = crate::team_surface::request_from_details(details)?;
            let response = host
                .team_action(request)
                .map_err(|error| error.to_string())?;
            let receipt = serde_json::to_value(&response.receipt)
                .map_err(|error| format!("回执没法序列化：{error}"))?;
            Ok(ActionOutcome {
                summary: response.summary,
                data: serde_json::json!({
                    "roleId": response.role_id,
                    "version": response.version,
                    "receipt": receipt,
                }),
            })
        })
    }
}

fn non_empty(value: &str, empty: &str) -> String {
    if value.trim().is_empty() {
        empty.to_owned()
    } else {
        value.to_owned()
    }
}

fn on_off(value: bool) -> &'static str {
    if value { "开" } else { "关" }
}

fn project_label(data_dir: &std::path::Path, project_id: &str) -> Result<String, String> {
    let name = tasks::ProjectStore::open(data_dir.join(tasks::PROJECTS_DB_FILE))
        .ok()
        .and_then(|store| store.get(project_id).ok().flatten())
        .map(|project| project.name);
    match name {
        Some(name) => Ok(format!("项目「{name}」（{project_id}）")),
        None => Err(format!("项目不存在：{project_id}")),
    }
}

/// 先试岗：页面按钮/Kind 卡都写草稿；不进名册。
pub struct TeamProbationAction {
    data_dir: PathBuf,
}

impl TeamProbationAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl ActionKind for TeamProbationAction {
    fn name(&self) -> &str {
        "team_probation"
    }

    fn skill(&self) -> &str {
        "aios-team"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        crate::team_surface::normalize_details(raw)
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let request = crate::team_surface::request_from_details(details)?;
        let project = match request.project_id.as_deref() {
            None => "个人（常驻）".to_owned(),
            Some(id) => project_label(&self.data_dir, id)?,
        };
        Ok(vec![
            CardFact {
                name: "姓名".to_owned(),
                value: request.name,
            },
            CardFact {
                name: "一句话".to_owned(),
                value: non_empty(&request.summary, "还没写"),
            },
            CardFact {
                name: "负责什么".to_owned(),
                value: non_empty(&request.responsible, "（空）"),
            },
            CardFact {
                name: "技能".to_owned(),
                value: if request.skills.is_empty() {
                    "还没配技能".to_owned()
                } else {
                    request.skills.join("、")
                },
            },
            CardFact {
                name: "项目".to_owned(),
                value: project,
            },
            CardFact {
                name: "版本".to_owned(),
                value: "试岗草稿（不进名册，入职才写第 1 版）".to_owned(),
            },
        ])
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let mut request = crate::team_surface::request_from_details(details)?;
            request.action = "probation".to_owned();
            let response = host
                .team_action(request)
                .map_err(|error| error.to_string())?;
            Ok(ActionOutcome {
                summary: response.summary,
                data: serde_json::json!({
                    "roleId": response.role_id,
                    "version": response.version,
                    "draft": true,
                }),
            })
        })
    }
}

/// 按草稿入职 / 丢掉草稿只认请求号和角色 id。
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DraftDetails {
    request_id: String,
    role_id: String,
}

fn draft_request(raw: &Value) -> Result<DraftDetails, String> {
    let details: DraftDetails = serde_json::from_value(raw.clone())
        .map_err(|error| format!("details 要带 requestId 和 roleId：{error}"))?;
    let request_id = details.request_id.trim();
    let role_id = details.role_id.trim();
    if request_id.is_empty() || role_id.is_empty() {
        return Err("requestId 和 roleId 都不能为空".to_owned());
    }
    Ok(DraftDetails {
        request_id: request_id.to_owned(),
        role_id: role_id.to_owned(),
    })
}

fn draft_facts(data_dir: &std::path::Path, details: &Value) -> Result<Vec<CardFact>, String> {
    let details = draft_request(details)?;
    let store = team::RoleStore::open(data_dir.join(team::TEAM_DB_FILE))
        .map_err(|error| format!("角色库读不出来：{error}"))?;
    let role = store
        .get(&details.role_id)
        .map_err(|error| format!("角色读不出来：{error}"))?
        .ok_or_else(|| "草稿不在了".to_owned())?;
    if role.status != team::RoleStatus::Probation {
        return Err("这个角色已经不在试岗状态".to_owned());
    }
    let draft = store
        .draft(&details.role_id)
        .map_err(|error| format!("草稿读不出来：{error}"))?
        .ok_or_else(|| "草稿不在了".to_owned())?;
    Ok(vec![
        CardFact {
            name: "姓名".to_owned(),
            value: draft.profile.name.clone(),
        },
        CardFact {
            name: "一句话".to_owned(),
            value: non_empty(&draft.profile.summary, "还没写"),
        },
        CardFact {
            name: "负责什么".to_owned(),
            value: non_empty(&draft.profile.responsible, "（空）"),
        },
        CardFact {
            name: "技能".to_owned(),
            value: if draft.profile.skills.is_empty() {
                "还没配技能".to_owned()
            } else {
                draft.profile.skills.join("、")
            },
        },
        CardFact {
            name: "版本".to_owned(),
            value: "入职后写第 1 版".to_owned(),
        },
    ])
}

pub struct TeamOnboardDraftAction {
    data_dir: PathBuf,
}

impl TeamOnboardDraftAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl ActionKind for TeamOnboardDraftAction {
    fn name(&self) -> &str {
        "team_onboard_draft"
    }

    fn skill(&self) -> &str {
        "aios-team"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let details = draft_request(raw)?;
        Ok(serde_json::json!({
            "requestId": details.request_id,
            "roleId": details.role_id,
        }))
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        draft_facts(&self.data_dir, details)
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let details = draft_request(details)?;
            let request = crate::protocol::TeamActionRequest {
                action: "onboard-draft".to_owned(),
                request_id: details.request_id,
                role_id: Some(details.role_id),
                ..Default::default()
            };
            let response = host
                .team_action(request)
                .map_err(|error| error.to_string())?;
            Ok(ActionOutcome {
                summary: response.summary,
                data: serde_json::json!({
                    "roleId": response.role_id,
                    "version": response.version,
                    "status": "active",
                }),
            })
        })
    }
}

pub struct TeamDiscardAction {
    data_dir: PathBuf,
}

impl TeamDiscardAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl ActionKind for TeamDiscardAction {
    fn name(&self) -> &str {
        "team_discard"
    }

    fn skill(&self) -> &str {
        "aios-team"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let details = draft_request(raw)?;
        Ok(serde_json::json!({
            "requestId": details.request_id,
            "roleId": details.role_id,
        }))
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let mut facts = draft_facts(&self.data_dir, details)?;
        facts.push(CardFact {
            name: "动作".to_owned(),
            value: "丢掉草稿；不进名册，也没有正式版本".to_owned(),
        });
        Ok(facts)
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let details = draft_request(details)?;
            let request = crate::protocol::TeamActionRequest {
                action: "discard-draft".to_owned(),
                request_id: details.request_id,
                role_id: Some(details.role_id),
                ..Default::default()
            };
            let response = host
                .team_action(request)
                .map_err(|error| error.to_string())?;
            Ok(ActionOutcome {
                summary: response.summary,
                data: serde_json::json!({ "roleId": response.role_id, "discarded": true }),
            })
        })
    }
}

/// 改档（H03）：页面保存卡和 Kind 确认卡都走这一个动作；点了才写、写出一版。
///
/// details 是一份完整的 TeamActionRequest（action 固定 update）；服务端按当前版与
/// 期望版本核对，差异由 describe 逐项写成事实。
pub struct TeamReviseAction {
    data_dir: PathBuf,
}

impl TeamReviseAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl ActionKind for TeamReviseAction {
    fn name(&self) -> &str {
        "team_revise"
    }

    fn skill(&self) -> &str {
        "aios-team"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let mut value = raw.clone();
        let Some(object) = value.as_object_mut() else {
            return Err("details 要是对象".to_owned());
        };
        object.insert("action".to_owned(), Value::String("update".to_owned()));
        crate::team_surface::normalize_details(&value)
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let request = crate::team_surface::request_from_details(details)?;
        let role_id = request
            .role_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| "改档要带 roleId".to_owned())?;
        let expected = request
            .expected_version
            .ok_or_else(|| "改档要带期望版本".to_owned())?;
        // 保存卡先拿差异给用户看，为什么由用户在那张卡上填；空着不拦 describe，
        // 真正写入时 update 仍要求非空。
        let reason = request
            .change_reason
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty());
        let summary = request
            .change_summary
            .as_deref()
            .map(str::trim)
            .filter(|summary| !summary.is_empty())
            .unwrap_or("改档案");
        let store = team::RoleStore::open(self.data_dir.join(team::TEAM_DB_FILE))
            .map_err(|error| format!("角色库读不出来：{error}"))?;
        let role = store
            .get(role_id)
            .map_err(|error| format!("角色读不出来：{error}"))?
            .ok_or_else(|| "角色不存在".to_owned())?;
        let current = store
            .current_version(role_id)
            .map_err(|error| format!("角色读不出来：{error}"))?
            .ok_or_else(|| "草稿没有可改的正式版本".to_owned())?;
        let mut facts = Vec::new();
        if role.current_version == expected {
            facts.push(CardFact {
                name: "版本".to_owned(),
                value: format!("第 {expected} 版 → 第 {} 版", expected + 1),
            });
        } else {
            facts.push(CardFact {
                name: "版本".to_owned(),
                value: format!(
                    "这份改动基于第 {expected} 版，角色现在是第 {} 版；保存会被拒绝，页面上的草稿会留着",
                    role.current_version
                ),
            });
        }
        facts.push(CardFact {
            name: "改了什么".to_owned(),
            value: summary.to_owned(),
        });
        let before = &current.profile;
        if before.name != request.name {
            facts.push(change_fact("名字", &before.name, &request.name));
        }
        if before.summary != request.summary {
            facts.push(change_fact("一句话", &before.summary, &request.summary));
        }
        if before.responsible != request.responsible {
            facts.push(change_fact(
                "负责什么",
                &before.responsible,
                &request.responsible,
            ));
        }
        if before.how != request.how {
            facts.push(change_fact("怎么做", &before.how, &request.how));
        }
        if before.self_check != request.self_check {
            facts.push(change_fact(
                "交付前自查",
                &before.self_check,
                &request.self_check,
            ));
        }
        if before.not_do != request.not_do {
            facts.push(change_fact("不做什么", &before.not_do, &request.not_do));
        }
        if before.skills != request.skills {
            facts.push(CardFact {
                name: "技能".to_owned(),
                value: format!(
                    "{} → {}",
                    list_text(&before.skills),
                    list_text(&request.skills)
                ),
            });
        }
        let model_before = model_text(before.model.as_ref().map(|model| {
            (
                model.connection.as_str(),
                model.model.as_str(),
                model.effort.as_deref(),
            )
        }));
        let model_after = model_text(request.model.as_ref().map(|model| {
            (
                model.connection.as_str(),
                model.model.as_str(),
                model.effort.as_deref(),
            )
        }));
        if model_before != model_after {
            facts.push(CardFact {
                name: "模型".to_owned(),
                value: format!("{model_before} → {model_after}"),
            });
        }
        if before.write_files != request.write_files {
            facts.push(change_fact(
                "写文件",
                if before.write_files { "能" } else { "不能" },
                if request.write_files { "能" } else { "不能" },
            ));
        }
        if before.run_commands != request.run_commands {
            facts.push(change_fact(
                "跑命令",
                if before.run_commands { "能" } else { "不能" },
                if request.run_commands {
                    "能"
                } else {
                    "不能"
                },
            ));
        }
        let knowledge_before = knowledge_text(
            &before
                .knowledge
                .iter()
                .map(|item| (item.material_id.as_str(), item.mode))
                .collect::<Vec<_>>(),
        );
        let knowledge_after = knowledge_text(
            &request
                .knowledge
                .iter()
                .map(|item| {
                    (
                        item.material_id.as_str(),
                        match item.mode {
                            crate::protocol::TeamKnowledgeMode::Look => team::KnowledgeMode::Look,
                            crate::protocol::TeamKnowledgeMode::Carry => team::KnowledgeMode::Carry,
                        },
                    )
                })
                .collect::<Vec<_>>(),
        );
        if knowledge_before != knowledge_after {
            facts.push(CardFact {
                name: "资料".to_owned(),
                value: format!("{knowledge_before} → {knowledge_after}"),
            });
        }
        if let Some(reason) = reason {
            facts.push(CardFact {
                name: "为什么".to_owned(),
                value: reason.to_owned(),
            });
        }
        facts.push(CardFact {
            name: "谁定的".to_owned(),
            value: match request.decided_by {
                Some(crate::protocol::TeamDecidedBy::KindApproved) => "Kind 起草，你点头",
                _ => "你改的",
            }
            .to_owned(),
        });
        Ok(facts)
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let request = crate::team_surface::request_from_details(details)?;
            let response = host
                .team_action(request)
                .map_err(|error| error.to_string())?;
            let receipt = serde_json::to_value(&response.receipt)
                .map_err(|error| format!("回执没法序列化：{error}"))?;
            Ok(ActionOutcome {
                summary: response.summary,
                data: serde_json::json!({
                    "roleId": response.role_id,
                    "version": response.version,
                    "status": response.status,
                    "receipt": receipt,
                }),
            })
        })
    }
}

fn change_fact(label: &str, before: &str, after: &str) -> CardFact {
    CardFact {
        name: label.to_owned(),
        value: format!("{} → {}", fit(before), fit(after)),
    }
}

fn fit(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return "（空）".to_owned();
    }
    let mut out: String = text.chars().take(60).collect();
    if text.chars().count() > 60 {
        out.push('…');
    }
    out
}

fn list_text(items: &[String]) -> String {
    if items.is_empty() {
        "还没配".to_owned()
    } else {
        items.join("、")
    }
}

fn model_text(model: Option<(&str, &str, Option<&str>)>) -> String {
    match model {
        None => "跟着 Kind".to_owned(),
        Some((connection, name, effort)) => {
            let effort = effort
                .map(|effort| format!(" · {effort}"))
                .unwrap_or_default();
            format!("{connection} · {name}{effort}")
        }
    }
}

fn knowledge_text(items: &[(&str, team::KnowledgeMode)]) -> String {
    if items.is_empty() {
        return "没有".to_owned();
    }
    items
        .iter()
        .map(|(id, mode)| {
            format!(
                "{id}（{}）",
                match mode {
                    team::KnowledgeMode::Look => "查",
                    team::KnowledgeMode::Carry => "带",
                }
            )
        })
        .collect::<Vec<_>>()
        .join("、")
}

/// 停用/启用（H06）：页面按钮和 Kind 卡同一个动作；卡上由程序写当前状态。
pub struct TeamSetStatusAction {
    data_dir: PathBuf,
}

impl TeamSetStatusAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetStatusDetails {
    request_id: String,
    role_id: String,
    status: crate::protocol::TeamRoleStatus,
}

fn set_status_details(raw: &Value) -> Result<SetStatusDetails, String> {
    let details: SetStatusDetails = serde_json::from_value(raw.clone())
        .map_err(|error| format!("details 要带 requestId、roleId 和 status：{error}"))?;
    if details.request_id.trim().is_empty() || details.role_id.trim().is_empty() {
        return Err("requestId 和 roleId 都不能为空".to_owned());
    }
    match details.status {
        crate::protocol::TeamRoleStatus::Active | crate::protocol::TeamRoleStatus::Disabled => {}
        crate::protocol::TeamRoleStatus::Probation => {
            return Err("只能停用或重新启用，不能改回试岗".to_owned());
        }
    }
    Ok(details)
}

impl ActionKind for TeamSetStatusAction {
    fn name(&self) -> &str {
        "team_set_status"
    }

    fn skill(&self) -> &str {
        "aios-team"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let details = set_status_details(raw)?;
        Ok(serde_json::json!({
            "requestId": details.request_id,
            "roleId": details.role_id,
            "status": details.status,
        }))
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let details = set_status_details(details)?;
        let store = team::RoleStore::open(self.data_dir.join(team::TEAM_DB_FILE))
            .map_err(|error| format!("角色库读不出来：{error}"))?;
        let role = store
            .get(&details.role_id)
            .map_err(|error| format!("角色读不出来：{error}"))?
            .ok_or_else(|| "角色不存在".to_owned())?;
        let name = store
            .current_version(&details.role_id)
            .map_err(|error| format!("角色读不出来：{error}"))?
            .map(|version| version.profile.name)
            .unwrap_or_else(|| details.role_id.clone());
        let before = match role.status {
            team::RoleStatus::Active => "在岗",
            team::RoleStatus::Disabled => "停用",
            team::RoleStatus::Probation => "试岗",
        };
        let after = match details.status {
            crate::protocol::TeamRoleStatus::Active => "在岗",
            crate::protocol::TeamRoleStatus::Disabled => "停用",
            crate::protocol::TeamRoleStatus::Probation => "试岗",
        };
        Ok(vec![
            CardFact {
                name: "角色".to_owned(),
                value: name,
            },
            CardFact {
                name: "状态".to_owned(),
                value: format!("{before} → {after}"),
            },
            CardFact {
                name: "作用".to_owned(),
                value: if after == "停用" {
                    "不接新活；档案、资料和经验都留着，随时能重新启用。已经派了的任务照常跑完"
                } else {
                    "回来接新活；不会自动恢复旧任务，要你重新同意"
                }
                .to_owned(),
            },
        ])
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let details = set_status_details(details)?;
            let request = crate::protocol::TeamActionRequest {
                action: "set-status".to_owned(),
                request_id: details.request_id,
                role_id: Some(details.role_id),
                status: Some(details.status),
                ..Default::default()
            };
            let response = host
                .team_action(request)
                .map_err(|error| error.to_string())?;
            let receipt = serde_json::to_value(&response.receipt)
                .map_err(|error| format!("回执没法序列化：{error}"))?;
            Ok(ActionOutcome {
                summary: response.summary,
                data: serde_json::json!({
                    "roleId": response.role_id,
                    "version": response.version,
                    "status": response.status,
                    "receipt": receipt,
                }),
            })
        })
    }
}

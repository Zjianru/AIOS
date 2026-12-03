//! 团队动作：入职（H01）登记成确认卡动作，页面按钮走同一个 action-act。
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

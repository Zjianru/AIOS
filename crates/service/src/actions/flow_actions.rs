//! 流程动作：新建、保存新版本、归档/恢复、换角色、按建议补上，都登记成确认卡动作。
//!
//! 卡片只展示程序填的事实；点确认后 act 调 RootHost::flow_action，和 flow-action 命令
//! 共用同一个写入口，不另写一套落库。

use std::path::PathBuf;

use serde_json::Value;

use crate::actions::{ActionEnv, ActionFuture, ActionKind, ActionOutcome, CardFact};
use crate::root_lifecycle::RootHost;

/// 流程动作的公共细节：一份 FlowActionRequest，action 固定。
struct FlowAction {
    name: &'static str,
    action: &'static str,
    archived: Option<bool>,
    data_dir: PathBuf,
}

impl FlowAction {
    fn request(&self, details: &Value) -> Result<crate::protocol::FlowActionRequest, String> {
        let mut request: crate::protocol::FlowActionRequest =
            serde_json::from_value(details.clone())
                .map_err(|error| format!("details 不是流程字段：{error}"))?;
        request.action = self.action.to_owned();
        request.request_id = request.request_id.trim().to_owned();
        if request.request_id.is_empty() {
            return Err("要带请求号；重试时原样再发，不能为空".to_owned());
        }
        if let Some(archived) = self.archived {
            request.archived = Some(archived);
        }
        Ok(request)
    }
}

impl ActionKind for FlowAction {
    fn name(&self) -> &str {
        self.name
    }

    fn skill(&self) -> &str {
        "aios-flows"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let request = self.request(raw)?;
        serde_json::to_value(request).map_err(|error| format!("details 没法序列化：{error}"))
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let request = self.request(details)?;
        match self.action {
            "create" => Ok(vec![
                CardFact {
                    name: "流程".to_owned(),
                    value: request
                        .name
                        .clone()
                        .unwrap_or_else(|| "还没写名字".to_owned()),
                },
                CardFact {
                    name: "版本".to_owned(),
                    value: "第 1 版（新建）".to_owned(),
                },
                CardFact {
                    name: "步骤".to_owned(),
                    value: request
                        .graph
                        .as_ref()
                        .map(|graph| format!("{} 步", graph.nodes.len()))
                        .unwrap_or_else(|| "一张只有起点和终点的空图".to_owned()),
                },
            ]),
            "save" => {
                let (flow, versions, found) =
                    crate::flow_surface::describe_action(&self.data_dir, &request)?;
                let current = versions.last().map(|version| version.version).unwrap_or(0);
                let steps = request
                    .graph
                    .as_ref()
                    .map(|graph| graph.nodes.len())
                    .unwrap_or(0);
                Ok(vec![
                    CardFact {
                        name: "流程".to_owned(),
                        value: format!("「{}」", flow.name),
                    },
                    CardFact {
                        name: "版本".to_owned(),
                        value: format!("第 {current} 版 → 第 {} 版", current + 1),
                    },
                    CardFact {
                        name: "改了什么".to_owned(),
                        value: request
                            .note
                            .clone()
                            .filter(|note| !note.trim().is_empty())
                            .unwrap_or_else(|| "保存新版本".to_owned()),
                    },
                    CardFact {
                        name: "图".to_owned(),
                        value: format!("{steps} 步；现在这版有 {} 处要补", found.errors.len()),
                    },
                ])
            }
            "archive" | "restore" => {
                let (flow, versions, _) =
                    crate::flow_surface::describe_action(&self.data_dir, &request)?;
                let current = versions.last().map(|version| version.version).unwrap_or(0);
                Ok(vec![
                    CardFact {
                        name: "流程".to_owned(),
                        value: format!("「{}」", flow.name),
                    },
                    CardFact {
                        name: "版本".to_owned(),
                        value: format!("第 {current} 版"),
                    },
                    CardFact {
                        name: "动作".to_owned(),
                        value: if self.action == "archive" {
                            "归档；不再出现在新建任务可选的流程里".to_owned()
                        } else {
                            "恢复；可以接着改，也可以再拿去用".to_owned()
                        },
                    },
                ])
            }
            "replace-role" => {
                let (flow, versions, _) =
                    crate::flow_surface::describe_action(&self.data_dir, &request)?;
                let current = versions.last().map(|version| version.version).unwrap_or(0);
                let from = request
                    .from_role
                    .clone()
                    .unwrap_or_else(|| "（没写）".to_owned());
                let to = request
                    .to_role
                    .clone()
                    .unwrap_or_else(|| "（没写）".to_owned());
                let used = versions
                    .last()
                    .map(|version| {
                        version
                            .graph
                            .nodes
                            .iter()
                            .filter(|node| node.who.contains(&from) || node.members.contains(&from))
                            .count()
                    })
                    .unwrap_or(0);
                Ok(vec![
                    CardFact {
                        name: "流程".to_owned(),
                        value: format!("「{}」", flow.name),
                    },
                    CardFact {
                        name: "换角色".to_owned(),
                        value: format!("{from} → {to}"),
                    },
                    CardFact {
                        name: "用到的地方".to_owned(),
                        value: format!("{used} 步"),
                    },
                    CardFact {
                        name: "版本".to_owned(),
                        value: format!("第 {current} 版 → 第 {} 版", current + 1),
                    },
                ])
            }
            "apply-fixes" => {
                let (flow, versions, found) =
                    crate::flow_surface::describe_action(&self.data_dir, &request)?;
                let current = versions.last().map(|version| version.version).unwrap_or(0);
                let mut lines: Vec<String> = found
                    .errors
                    .iter()
                    .take(5)
                    .map(|issue| issue.message.clone())
                    .collect();
                if found.errors.len() > 5 {
                    lines.push(format!("还有 {} 处", found.errors.len() - 5));
                }
                Ok(vec![
                    CardFact {
                        name: "流程".to_owned(),
                        value: format!("「{}」", flow.name),
                    },
                    CardFact {
                        name: "现在".to_owned(),
                        value: format!("{} 处要补", found.errors.len()),
                    },
                    CardFact {
                        name: "按建议补".to_owned(),
                        value: if lines.is_empty() {
                            "没有要补的".to_owned()
                        } else {
                            lines.join("；")
                        },
                    },
                    CardFact {
                        name: "版本".to_owned(),
                        value: format!("第 {current} 版 → 第 {} 版", current + 1),
                    },
                ])
            }
            other => Err(format!("不认识的流程动作：{other}")),
        }
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let request = self.request(details)?;
            let response = host
                .flow_action(request)
                .map_err(|error| error.to_string())?;
            let receipt = serde_json::to_value(&response.receipt)
                .map_err(|error| format!("回执没法序列化：{error}"))?;
            Ok(ActionOutcome {
                summary: response.summary,
                data: serde_json::json!({
                    "flowId": response.flow_id,
                    "version": response.version,
                    "receipt": receipt,
                }),
            })
        })
    }
}

/// 新建流程。
pub struct FlowCreateAction(FlowAction);
impl FlowCreateAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self(FlowAction {
            name: "flow_create",
            action: "create",
            archived: None,
            data_dir,
        })
    }
}
impl ActionKind for FlowCreateAction {
    fn name(&self) -> &str {
        self.0.name
    }
    fn skill(&self) -> &str {
        self.0.skill()
    }
    fn details(&self, raw: &Value) -> Result<Value, String> {
        self.0.details(raw)
    }
    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        self.0.describe(details, env)
    }
    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        self.0.act(details, host)
    }
}

/// 保存新版本。
pub struct FlowSaveAction(FlowAction);
impl FlowSaveAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self(FlowAction {
            name: "flow_save",
            action: "save",
            archived: None,
            data_dir,
        })
    }
}
impl ActionKind for FlowSaveAction {
    fn name(&self) -> &str {
        self.0.name
    }
    fn skill(&self) -> &str {
        self.0.skill()
    }
    fn details(&self, raw: &Value) -> Result<Value, String> {
        self.0.details(raw)
    }
    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        self.0.describe(details, env)
    }
    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        self.0.act(details, host)
    }
}

/// 归档 / 恢复。
pub struct FlowArchiveAction(FlowAction);
impl FlowArchiveAction {
    pub(crate) fn new(data_dir: PathBuf, archived: bool) -> Self {
        Self(FlowAction {
            name: if archived {
                "flow_archive"
            } else {
                "flow_restore"
            },
            action: if archived { "archive" } else { "restore" },
            archived: Some(archived),
            data_dir,
        })
    }
}
impl ActionKind for FlowArchiveAction {
    fn name(&self) -> &str {
        self.0.name
    }
    fn skill(&self) -> &str {
        self.0.skill()
    }
    fn details(&self, raw: &Value) -> Result<Value, String> {
        self.0.details(raw)
    }
    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        self.0.describe(details, env)
    }
    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        self.0.act(details, host)
    }
}

/// 换角色。
pub struct FlowReplaceRoleAction(FlowAction);
impl FlowReplaceRoleAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self(FlowAction {
            name: "flow_replace_role",
            action: "replace-role",
            archived: None,
            data_dir,
        })
    }
}
impl ActionKind for FlowReplaceRoleAction {
    fn name(&self) -> &str {
        self.0.name
    }
    fn skill(&self) -> &str {
        self.0.skill()
    }
    fn details(&self, raw: &Value) -> Result<Value, String> {
        self.0.details(raw)
    }
    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        self.0.describe(details, env)
    }
    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        self.0.act(details, host)
    }
}

/// 按建议补上。
pub struct FlowApplyFixesAction(FlowAction);
impl FlowApplyFixesAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self(FlowAction {
            name: "flow_apply_fixes",
            action: "apply-fixes",
            archived: None,
            data_dir,
        })
    }
}
impl ActionKind for FlowApplyFixesAction {
    fn name(&self) -> &str {
        self.0.name
    }
    fn skill(&self) -> &str {
        self.0.skill()
    }
    fn details(&self, raw: &Value) -> Result<Value, String> {
        self.0.details(raw)
    }
    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        self.0.describe(details, env)
    }
    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        self.0.act(details, host)
    }
}

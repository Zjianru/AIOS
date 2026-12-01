//! 给某件任务加一项能力（属于 aios-tasks）：Kind 出确认卡，点了只写这一件的授权。
//!
//! 授权是任务记录上的名字；工具和技能目录每一步按「授权 ∩ 就绪」重算（D191）。
//! 已就绪的，下一次请求就带上；没就绪的，等能力配好后的下一次请求。

use std::path::PathBuf;

use serde_json::{Value, json};
use tasks::TaskId;

use super::{ActionEnv, ActionFuture, ActionKind, ActionOutcome, CardFact};
use crate::root_lifecycle::RootHost;

/// 一项能力给用户看的名字和它带来的东西。
fn capability_label(capability: &str) -> (&'static str, &'static str) {
    match capability {
        "web" => ("联网搜索和读网页", "web_search、web_fetch 和 web 技能"),
        _ => ("未知能力", "没有"),
    }
}

fn capability_ready(
    data_dir: &std::path::Path,
    identity: Option<&std::path::Path>,
    capability: &str,
) -> bool {
    match capability {
        "web" => crate::web_search::ready_for(data_dir, identity),
        _ => false,
    }
}

pub(crate) struct AddTaskCapabilityAction {
    data_dir: PathBuf,
}

impl AddTaskCapabilityAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    fn task_id(raw: &Value) -> Result<String, String> {
        raw.as_object()
            .and_then(|object| object.get("task_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "details.task_id 必须是非空的任务 id".to_owned())
    }

    fn capability(raw: &Value) -> Result<String, String> {
        let capability = raw
            .as_object()
            .and_then(|object| object.get("capability"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| "details.capability 必须是非空的能力名".to_owned())?;
        if !tasks::CAPABILITIES.contains(&capability) {
            return Err(format!(
                "不认识的能力：{capability}；能加的是 {}",
                tasks::CAPABILITIES.join(", ")
            ));
        }
        Ok(capability.to_owned())
    }

    fn task(&self, task_id: &str) -> Result<tasks::Task, String> {
        let store = tasks::Store::open(self.data_dir.join(crate::TASKS_DB_FILE))
            .map_err(|error| format!("任务库读不出来：{error}"))?;
        store
            .task(&TaskId::from(task_id))
            .map_err(|error| format!("任务读不出来：{error}"))?
            .ok_or_else(|| format!("找不到这个任务：{task_id}"))
    }

    fn describe_task(
        &self,
        task_id: &str,
        capability: &str,
        env: &ActionEnv<'_>,
    ) -> Result<Vec<CardFact>, String> {
        let task = self.task(task_id)?;
        let already = task
            .authorized
            .as_deref()
            .is_none_or(|capabilities| capabilities.iter().any(|name| name == capability));
        if already {
            return Err("这件任务已经可以用这项能力了".to_owned());
        }
        let (label, brings) = capability_label(capability);
        let ready = capability_ready(self.data_dir.as_path(), env.identity, capability);
        Ok(vec![
            CardFact {
                name: "任务".to_owned(),
                value: task.title,
            },
            CardFact {
                name: "加的能力".to_owned(),
                value: format!("{label}（{brings}）"),
            },
            CardFact {
                name: "范围".to_owned(),
                value: "只给这一件任务".to_owned(),
            },
            CardFact {
                name: "状态".to_owned(),
                value: if ready {
                    "已就绪；点了下一次请求就接上".to_owned()
                } else {
                    "还没配好；先去设置里配好，配好后下一次请求接上".to_owned()
                },
            },
        ])
    }
}

impl ActionKind for AddTaskCapabilityAction {
    fn name(&self) -> &str {
        "task_add_capability"
    }

    fn skill(&self) -> &str {
        "aios-tasks"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        Ok(json!({
            "task_id": Self::task_id(raw)?,
            "capability": Self::capability(raw)?,
        }))
    }

    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        self.describe_task(&Self::task_id(details)?, &Self::capability(details)?, env)
    }

    fn reconcile(
        &self,
        details: &Value,
        facts: &[CardFact],
        env: &ActionEnv<'_>,
    ) -> Result<(), String> {
        match self.describe_task(&Self::task_id(details)?, &Self::capability(details)?, env) {
            Ok(current) if current == facts => Ok(()),
            _ => Err("这件任务的授权已经变过了，这张卡是按变之前写的".to_owned()),
        }
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        _host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let task_id = Self::task_id(details)?;
            let capability = Self::capability(details)?;
            let store = tasks::Store::open(self.data_dir.join(crate::TASKS_DB_FILE))
                .map_err(|error| format!("任务库读不出来：{error}"))?;
            let task = store
                .add_capability(&TaskId::from(task_id.as_str()), &capability)
                .map_err(|error| error.to_string())?;
            // 卡片加的能力是这件任务下一次工具表新增的真实原因。
            monitor::trace::note_capability_granted(
                task.id.as_str(),
                &capability,
                tools::capabilities::tools_for(&capability),
            );
            let ready = capability_ready(self.data_dir.as_path(), None, &capability);
            let summary = if ready {
                "已经加给这件任务；下一次请求会带上".to_owned()
            } else {
                "已经加给这件任务；能力配好后的下一次请求带上".to_owned()
            };
            Ok(ActionOutcome {
                summary,
                data: json!({
                    "task_id": task.id.as_str(),
                    "capability": capability,
                    "authorized": task.authorized,
                }),
            })
        })
    }
}

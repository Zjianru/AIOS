//! 确认任务图时先删掉建议的检查里程碑再开跑（D184：用户删掉建议就不放）。

use std::path::PathBuf;

use serde_json::{Value, json};
use tasks::{Store, TaskId};

use super::start_task_graph::StartTaskGraphAction;
use super::{ActionEnv, ActionFuture, ActionKind, ActionOutcome, CardFact};
use crate::root_lifecycle::RootHost;

/// 确认一张带建议里程碑的图，但先按用户在卡上的选择把建议的门整项删掉。
pub(crate) struct StartTaskGraphWithoutGatesAction {
    data_dir: PathBuf,
}

impl StartTaskGraphWithoutGatesAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    fn graph_action(&self) -> StartTaskGraphAction {
        StartTaskGraphAction::new(self.data_dir.clone())
    }
}

impl ActionKind for StartTaskGraphWithoutGatesAction {
    fn name(&self) -> &str {
        "start_task_graph_without_gates"
    }

    fn skill(&self) -> &str {
        "aios-tasks"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        Ok(json!({ "task_id": self.graph_action().task_id(raw)? }))
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        self.graph_action().describe_graph_details(details)
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let task_id = self.graph_action().task_id(details)?;
            let store = Store::open(self.data_dir.join(crate::TASKS_DB_FILE))
                .map_err(|error| format!("任务库读不出来：{error}"))?;
            let dropped = store
                .drop_graph_gates(&TaskId::from(task_id.clone()))
                .map_err(|error| error.to_string())?;
            let runtime = host
                .task_runtime()
                .ok_or_else(|| "任务执行者没起来，确认不了任务图".to_owned())?;
            let launched = match runtime.confirm_graph(&TaskId::from(task_id.clone())) {
                Ok(launched) => launched,
                Err(reason) if reason.contains("已经取消了") => {
                    return Err("已经变了".to_owned());
                }
                Err(reason) => return Err(reason),
            };
            Ok(ActionOutcome {
                summary: format!(
                    "已确认：没放检查里程碑（删掉 {dropped} 个建议），{launched} 项先开跑，其余等上游结果"
                ),
                data: json!({ "task_id": task_id, "launched": launched, "dropped_gates": dropped }),
            })
        })
    }
}

//! 确认任务图（属于 aios-tasks）：用户在确认卡上点「确认」后，记下确认并把没有上游的子任务放进 launch。
//!
//! 卡上每项一行事实（标题、等谁、写入范围），由程序从任务库读；图已经确认过就回「已经变了」。

use std::path::PathBuf;

use serde_json::{Value, json};
use tasks::TaskId;

use super::{ActionEnv, ActionFuture, ActionKind, ActionOutcome, CardFact};
use crate::root_lifecycle::RootHost;

/// 确认一张任务图开跑。
pub(crate) struct StartTaskGraphAction {
    data_dir: PathBuf,
}

impl StartTaskGraphAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    pub(crate) fn task_id(&self, raw: &Value) -> Result<String, String> {
        raw.as_object()
            .and_then(|object| object.get("task_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|task_id| !task_id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "details.task_id 必须是非空的任务 id".to_owned())
    }

    pub(crate) fn task(&self, task_id: &str) -> Result<tasks::Task, String> {
        let store = tasks::Store::open(self.data_dir.join(crate::TASKS_DB_FILE))
            .map_err(|error| format!("任务库读不出来：{error}"))?;
        store
            .task(&TaskId::from(task_id))
            .map_err(|error| format!("任务读不出来：{error}"))?
            .ok_or_else(|| format!("找不到这个任务：{task_id}"))
    }

    /// 卡上的事实：每个子任务一行——标题（名称）、等谁 + 写入范围（值）。
    pub(crate) fn facts(&self, root: &tasks::Task) -> Result<Vec<CardFact>, String> {
        let store = tasks::Store::open(self.data_dir.join(crate::TASKS_DB_FILE))
            .map_err(|error| format!("任务库读不出来：{error}"))?;
        let children = store
            .children(&root.id)
            .map_err(|error| format!("子任务读不出来：{error}"))?;
        let mut facts = Vec::with_capacity(children.len());
        for (index, child) in children.iter().enumerate() {
            let waits = if child.needs.is_empty() {
                "无".to_owned()
            } else {
                child
                    .needs
                    .iter()
                    .map(|need| {
                        store
                            .task(&need.from)
                            .ok()
                            .flatten()
                            .map(|task| task.title.clone())
                            .unwrap_or_else(|| format!("任务 {}", need.from))
                    })
                    .collect::<Vec<_>>()
                    .join("、")
            };
            // T053/T057：门那行照实写只读 + 用户判/程序门命令。
            let scope = if child.is_program_gate() {
                let commands = child
                    .gate_commands()
                    .iter()
                    .enumerate()
                    .map(|(command_index, command)| {
                        let timeout = command.timeout_ms.map_or_else(String::new, |timeout| {
                            format!("（限时 {} 秒）", timeout / 1000)
                        });
                        format!("({}) {}{}", command_index + 1, command.command, timeout)
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("只读；程序门，全部退出码为 0 就通过。要跑的命令：{commands}")
            } else if child.is_gate() {
                "只读；里程碑，结果由你判".to_owned()
            } else {
                match &child.write_scope {
                    Some(path) => path
                        .strip_prefix(&child.cwd)
                        .unwrap_or(path)
                        .display()
                        .to_string(),
                    None => "只读".to_owned(),
                }
            };
            let assignee = child
                .role
                .as_ref()
                .map(|role| format!("；谁做：{}", role.label()))
                .unwrap_or_default();
            // 照流程建的那几步，卡上写清来自哪一版哪一步和那一步配的技能。
            let flow = child
                .flow
                .as_ref()
                .map(|source| {
                    let info = crate::flow_surface::step_info(&self.data_dir, source);
                    let flow_name = if info.flow_name.is_empty() {
                        source.flow_id.clone()
                    } else {
                        info.flow_name.clone()
                    };
                    let step = match (&info.node_name, &source.step_id) {
                        (Some(name), _) => format!("「{name}」"),
                        (None, Some(id)) => format!("{id}"),
                        (None, None) => String::new(),
                    };
                    let skills = if info.skills.is_empty() {
                        String::new()
                    } else {
                        format!("；技能：{}", info.skills.join("、"))
                    };
                    format!(
                        "来自流程「{flow_name}」第 {} 版 › {step}{skills}；",
                        source.version
                    )
                })
                .unwrap_or_default();
            facts.push(CardFact {
                name: format!("{}. {}", index + 1, child.title),
                value: format!("{flow}等：{waits}；写入范围：{scope}{assignee}"),
            });
        }
        Ok(facts)
    }

    /// 两个确认动作（带检查里程碑 / 不带检查里程碑）共用的卡面事实：
    /// 图没确认、没取消时，一行两条红线（有的话）+ 每个子任务一行。
    pub(crate) fn describe_graph_details(&self, details: &Value) -> Result<Vec<CardFact>, String> {
        let root = self.task(&self.task_id(details)?)?;
        if !root.is_graph_root() {
            return Err("这个任务不是任务图的总任务".to_owned());
        }
        if root
            .arrangement
            .as_ref()
            .and_then(|arrangement| arrangement.cancelled.as_ref())
            .is_some()
        {
            return Err("已经变了".to_owned());
        }
        let confirmed = root
            .arrangement
            .as_ref()
            .and_then(|arrangement| arrangement.confirmed.as_ref())
            .is_some();
        if confirmed {
            return Err("已经变了".to_owned());
        }
        let mut facts = Vec::new();
        // 这一轮照着哪个流程哪一版建、归哪个项目（两样都可核）。
        if let Some(source) = &root.flow {
            let view = crate::flow_surface::task_flow_view(&self.data_dir, source);
            let name = if view.flow_name.is_empty() {
                source.flow_id.clone()
            } else {
                view.flow_name
            };
            facts.push(CardFact {
                name: "流程".to_owned(),
                value: format!("「{name}」第 {} 版（这一轮固定在这一版）", source.version),
            });
        }
        if let Some(project_id) = root.project_id.as_deref() {
            let name = tasks::ProjectStore::open(self.data_dir.join(tasks::PROJECTS_DB_FILE))
                .ok()
                .and_then(|store| store.get(project_id).ok().flatten())
                .map(|project| project.name)
                .unwrap_or_else(|| project_id.to_owned());
            facts.push(CardFact {
                name: "项目".to_owned(),
                value: name,
            });
        }
        // 总任务卡头一行两条线（生效值 = 本任务覆盖 + 当前设置默认）。
        if root.red_line.has_line() {
            let settings = crate::settings::load(&self.data_dir);
            let line = crate::red_line::effective_line(&root, &settings);
            facts.push(CardFact {
                name: "两条红线".to_owned(),
                value: crate::red_line::line_head_text(&line),
            });
        }
        facts.extend(self.facts(&root)?);
        Ok(facts)
    }
}

impl ActionKind for StartTaskGraphAction {
    fn name(&self) -> &str {
        "start_task_graph"
    }

    fn skill(&self) -> &str {
        "aios-tasks"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        Ok(json!({ "task_id": self.task_id(raw)? }))
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        self.describe_graph_details(details)
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let task_id = self.task_id(details)?;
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
                summary: format!("已确认：{launched} 项先开跑，其余等上游结果"),
                data: json!({ "task_id": task_id, "launched": launched }),
            })
        })
    }
}

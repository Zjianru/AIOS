//! 任务页/任务对话里原来只能由页面做的写动作，登记成确认卡动作。
//!
//! 只做参数校验、事实行和执行入口；真正改任务库/项目库/任务对话的仍是页面同一套
//! 函数（TaskRuntime、projects::set_task_project、RootHost::accept_many / gate_judge）。

use std::path::PathBuf;

use serde_json::{Value, json};
use tasks::TaskId;

use super::{ActionEnv, ActionFuture, ActionKind, ActionOutcome, CardFact};
use crate::protocol::{
    GateJudgeConclusion, GateJudgeRequest, TaskAcceptManyRequest, TaskSayRequest,
    TaskSetProjectRequest,
};
use crate::root_lifecycle::RootHost;

fn stage_zh(stage: tasks::Stage) -> &'static str {
    match stage {
        tasks::Stage::NeedsConditions => "待补足条件",
        tasks::Stage::Pending => "待执行",
        tasks::Stage::Running => "执行中",
        tasks::Stage::ReadyForReview => "待检查",
        tasks::Stage::RequirementMet => "任务要求已满足",
        tasks::Stage::Closed => "已关闭",
    }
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

fn task_text(raw: &Value) -> Result<String, String> {
    raw.as_object()
        .and_then(|object| object.get("text").or_else(|| object.get("message")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "details.text 必须是非空的用户原话".to_owned())
}

fn task_store(data_dir: &std::path::Path) -> Result<tasks::Store, String> {
    tasks::Store::open(data_dir.join(crate::TASKS_DB_FILE))
        .map_err(|error| format!("任务库读不出来：{error}"))
}

fn task(store: &tasks::Store, id: &str) -> Result<tasks::Task, String> {
    store
        .task(&TaskId::from(id))
        .map_err(|error| format!("任务读不出来：{error}"))?
        .ok_or_else(|| format!("找不到这个任务：{id}"))
}

fn project_store(data_dir: &std::path::Path) -> Result<tasks::ProjectStore, String> {
    tasks::ProjectStore::open(data_dir.join(tasks::PROJECTS_DB_FILE))
        .map_err(|error| format!("项目库读不出来：{error}"))
}

/// 去掉首尾空白；空字符串当没有（个人）。
fn optional_project(raw: &Value) -> Result<Option<String>, String> {
    let Some(value) = raw.as_object().and_then(|object| object.get("project_id")) else {
        return Ok(None);
    };
    match value {
        Value::Null => Ok(None),
        Value::String(id) => {
            let id = id.trim();
            if id.is_empty() {
                Ok(None)
            } else {
                Ok(Some(id.to_owned()))
            }
        }
        _ => Err("details.project_id 必须是项目 id 或 null".to_owned()),
    }
}

pub(crate) struct TaskInterruptAction {
    data_dir: PathBuf,
}

impl TaskInterruptAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl ActionKind for TaskInterruptAction {
    fn name(&self) -> &str {
        "task_interrupt"
    }

    fn skill(&self) -> &str {
        "aios-tasks"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        Ok(json!({ "task_id": task_id(raw)? }))
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let store = task_store(&self.data_dir)?;
        let task = task(&store, &task_id(details)?)?;
        let stage = store
            .stage(&task.id)
            .map_err(|error| format!("任务阶段读不出来：{error}"))?;
        let running = task
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_none());
        Ok(vec![
            CardFact {
                name: "任务".to_owned(),
                value: task.title,
            },
            CardFact {
                name: "状态".to_owned(),
                value: format!(
                    "{}（{}）",
                    stage_zh(stage),
                    if running { "在跑" } else { "没在跑" }
                ),
            },
            CardFact {
                name: "动作".to_owned(),
                value: "停下当前这一轮".to_owned(),
            },
        ])
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let runtime = host
                .task_runtime()
                .ok_or_else(|| "任务执行者没起来，停不了".to_owned())?;
            let response = runtime
                .interrupt_task(&task_id(details)?)
                .await
                .map_err(|error| error.to_string())?;
            Ok(ActionOutcome {
                summary: response.message,
                data: json!({ "interrupted": response.interrupted }),
            })
        })
    }
}

pub(crate) struct TaskSayAction {
    data_dir: PathBuf,
}

impl TaskSayAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl ActionKind for TaskSayAction {
    fn name(&self) -> &str {
        "task_say"
    }

    fn skill(&self) -> &str {
        "aios-tasks"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        Ok(json!({
            "task_id": task_id(raw)?,
            "text": task_text(raw)?,
        }))
    }

    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let id = task_id(details)?;
        let text = task_text(details)?;
        let conversation = env
            .conversation
            .ok_or_else(|| "没有发起这次对话的会话，核不了原话".to_owned())?;
        if crate::ledger::find_user_words(env.data_dir, conversation, &text)?.is_none() {
            return Err(format!(
                "task_say.text 要用用户原话：『{text}』不在用户消息里；要改要求请用 update_task_requirement。"
            ));
        }
        let store = task_store(&self.data_dir)?;
        let task = task(&store, &id)?;
        Ok(vec![
            CardFact {
                name: "原话".to_owned(),
                value: text,
            },
            CardFact {
                name: "任务".to_owned(),
                value: task.title,
            },
            CardFact {
                name: "送进".to_owned(),
                value: "任务对话".to_owned(),
            },
        ])
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let runtime = host
                .task_runtime()
                .ok_or_else(|| "任务执行者没起来，说不了".to_owned())?;
            let request = TaskSayRequest {
                task_id: task_id(details)?,
                text: task_text(details)?,
                pastes: Vec::new(),
                attachments: Vec::new(),
                object_refs: Vec::new(),
                quotes: Vec::new(),
            };
            let response = runtime
                .say_task(request)
                .await
                .map_err(|error| error.to_string())?;
            Ok(ActionOutcome {
                summary: "已经送进任务对话".to_owned(),
                data: json!({
                    "input_id": response.input_id,
                    "new_attempt": response.new_attempt,
                }),
            })
        })
    }
}

pub(crate) struct TaskSetProjectAction {
    data_dir: PathBuf,
}

impl TaskSetProjectAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl ActionKind for TaskSetProjectAction {
    fn name(&self) -> &str {
        "task_set_project"
    }

    fn skill(&self) -> &str {
        "aios-tasks"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        Ok(json!({
            "task_id": task_id(raw)?,
            "project_id": optional_project(raw)?,
        }))
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let store = task_store(&self.data_dir)?;
        let task = task(&store, &task_id(details)?)?;
        let projects = project_store(&self.data_dir)?;
        let new_project = optional_project(details)?;
        if let Some(project_id) = new_project.as_deref()
            && projects
                .get(project_id)
                .map_err(|error| format!("项目读不出来：{error}"))?
                .is_none()
        {
            return Err(format!("找不到这个项目：{project_id}"));
        }
        let project_name = |id: Option<&str>| -> Result<String, String> {
            match id {
                None => Ok("个人".to_owned()),
                Some(id) => projects
                    .get(id)
                    .map_err(|error| format!("项目读不出来：{error}"))?
                    .map(|project| project.name)
                    .ok_or_else(|| format!("找不到这个项目：{id}")),
            }
        };
        let before = project_name(task.project_id.as_deref())?;
        let after = project_name(new_project.as_deref())?;
        Ok(vec![
            CardFact {
                name: "任务".to_owned(),
                value: task.title,
            },
            CardFact {
                name: "项目".to_owned(),
                value: format!("{before} → {after}"),
            },
        ])
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let runtime = host
                .task_runtime()
                .ok_or_else(|| "任务执行者没起来，改不了归属".to_owned())?;
            let projects = host
                .projects()
                .ok_or_else(|| "项目库没开，改不了归属".to_owned())?;
            let response = crate::projects::set_task_project(
                runtime,
                projects,
                TaskSetProjectRequest {
                    task_id: task_id(details)?,
                    project_id: optional_project(details)?,
                },
            )
            .map_err(|error| error.to_string())?;
            Ok(ActionOutcome {
                summary: format!("任务归属已改，连带 {} 个任务", response.changed.len()),
                data: json!({ "task_id": response.task_id, "project_id": response.project_id, "changed": response.changed }),
            })
        })
    }
}

pub(crate) struct AcceptDeliveriesAction {
    data_dir: PathBuf,
}

impl AcceptDeliveriesAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    fn task_ids(&self, raw: &Value) -> Result<Vec<String>, String> {
        let Some(ids) = raw.as_object().and_then(|object| {
            object
                .get("task_ids")
                .or_else(|| object.get("deliveries"))
                .and_then(Value::as_array)
        }) else {
            return Err("details.task_ids 必须是非空数组".to_owned());
        };
        let mut out = Vec::new();
        for item in ids {
            let id = match item {
                Value::String(id) => Some(id.as_str()),
                Value::Object(object) => object.get("task_id").and_then(Value::as_str),
                _ => None,
            };
            let Some(id) = id.map(str::trim).filter(|id| !id.is_empty()) else {
                return Err("details.task_ids 里每项都必须是非空任务 id".to_owned());
            };
            if !out.iter().any(|existing: &String| existing == id) {
                out.push(id.to_owned());
            }
        }
        if out.is_empty() {
            return Err("details.task_ids 必须至少有一项".to_owned());
        }
        Ok(out)
    }

    fn current_picks(&self, ids: &[String]) -> Result<Vec<crate::work::WorkPick>, String> {
        let store = task_store(&self.data_dir)?;
        let mut picks = Vec::new();
        for id in ids {
            let report = store
                .releasable_report(&TaskId::from(id.as_str()))
                .map_err(|error| format!("报告读不出来：{error}"))?
                .ok_or_else(|| format!("这个任务还没有可接受的交付：{id}"))?;
            picks.push(crate::work::WorkPick {
                task_id: id.clone(),
                report_id: report.id.as_str().to_owned(),
                version: report.version,
            });
        }
        Ok(picks)
    }

    fn parse_picks(value: &Value) -> Result<Vec<crate::work::WorkPick>, String> {
        let Some(items) = value.as_array() else {
            return Err("details.picks 必须是数组".to_owned());
        };
        let mut picks = Vec::with_capacity(items.len());
        for item in items {
            let Some(object) = item.as_object() else {
                return Err("details.picks 里每项必须是对象".to_owned());
            };
            let task_id = object
                .get("task_id")
                .or_else(|| object.get("taskId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| "details.picks 缺 task_id".to_owned())?;
            let report_id = object
                .get("report_id")
                .or_else(|| object.get("reportId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| "details.picks 缺 report_id".to_owned())?;
            let version = object
                .get("version")
                .and_then(Value::as_u64)
                .and_then(|version| u32::try_from(version).ok())
                .ok_or_else(|| "details.picks 缺 version".to_owned())?;
            picks.push(crate::work::WorkPick {
                task_id: task_id.to_owned(),
                report_id: report_id.to_owned(),
                version,
            });
        }
        if picks.is_empty() {
            return Err("details.picks 必须至少有一项".to_owned());
        }
        Ok(picks)
    }

    fn picks_json(picks: &[crate::work::WorkPick]) -> Value {
        json!(
            picks
                .iter()
                .map(|pick| json!({
                    "task_id": pick.task_id,
                    "report_id": pick.report_id,
                    "version": pick.version,
                }))
                .collect::<Vec<_>>()
        )
    }

    /// details.picks 是提议那一刻钉住的报告；没有时按 task_ids 解析当前报告（旧卡/直接调用）。
    fn picks(&self, details: &Value) -> Result<Vec<crate::work::WorkPick>, String> {
        if let Some(value) = details
            .as_object()
            .and_then(|object| object.get("picks"))
            .filter(|value| !value.is_null())
        {
            return Self::parse_picks(value);
        }
        let ids = self.task_ids(details)?;
        self.current_picks(&ids)
    }

    /// act 只接受提议时钉住的 picks；没有钉住就不执行，避免拿当前报告顶替卡上的报告。
    fn pinned_picks(&self, details: &Value) -> Result<Vec<crate::work::WorkPick>, String> {
        let Some(value) = details
            .as_object()
            .and_then(|object| object.get("picks"))
            .filter(|value| !value.is_null())
        else {
            return Err("卡片上的报告已经变了，或者没有钉住，请重新出卡".to_owned());
        };
        Self::parse_picks(value)
    }

    fn check_still_current(&self, picks: &[crate::work::WorkPick]) -> Result<(), String> {
        let store = task_store(&self.data_dir)?;
        for pick in picks {
            let report = store
                .releasable_report(&TaskId::from(pick.task_id.as_str()))
                .map_err(|error| format!("报告读不出来：{error}"))?
                .ok_or_else(|| "卡片上的报告已经变了，请重新出卡".to_owned())?;
            if report.id.as_str() != pick.report_id || report.version != pick.version {
                return Err("卡片上的报告已经变了，请重新出卡".to_owned());
            }
        }
        Ok(())
    }
}

impl ActionKind for AcceptDeliveriesAction {
    fn name(&self) -> &str {
        "accept_deliveries"
    }

    fn skill(&self) -> &str {
        "aios-tasks"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        if raw
            .as_object()
            .and_then(|object| object.get("picks"))
            .filter(|value| !value.is_null())
            .is_some()
        {
            let picks = self.picks(raw)?;
            return Ok(json!({ "picks": Self::picks_json(&picks) }));
        }
        let ids = self.task_ids(raw)?;
        let picks = self.current_picks(&ids)?;
        Ok(json!({ "picks": Self::picks_json(&picks) }))
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let picks = self.picks(details)?;
        self.check_still_current(&picks)?;
        let store = task_store(&self.data_dir)?;
        let mut first = Vec::new();
        let mut facts = Vec::new();
        for pick in &picks {
            let task = task(&store, &pick.task_id)?;
            first.push(format!(
                "接受「{}」（报告 {}）的交付",
                task.title, pick.report_id
            ));
            facts.push(CardFact {
                name: task.title,
                value: format!("报告 {} · 第 {} 版", pick.report_id, pick.version),
            });
        }
        let mut out = vec![CardFact {
            name: "这是你的判断".to_owned(),
            value: first.join("；"),
        }];
        out.append(&mut facts);
        Ok(out)
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let picks = self.pinned_picks(details)?;
            self.check_still_current(&picks)?;
            let response = host
                .accept_many(&TaskAcceptManyRequest { picks })
                .await
                .map_err(|error| error.to_string())?;
            let refused: Vec<String> = response
                .outcomes
                .iter()
                .filter_map(|outcome| outcome.refused.clone())
                .collect();
            let summary = if refused.is_empty() {
                format!("接受了 {} 份交付", response.outcomes.len())
            } else {
                format!(
                    "接受 {} 份，{} 份没接受：{}",
                    response.outcomes.len() - refused.len(),
                    refused.len(),
                    refused.join("；")
                )
            };
            Ok(ActionOutcome {
                summary,
                data: json!({ "accepted_at": response.accepted_at, "outcomes": response.outcomes }),
            })
        })
    }
}

pub(crate) struct GateJudgeAction {
    data_dir: PathBuf,
}

impl GateJudgeAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    fn gate_task(details: &Value) -> Result<String, String> {
        details
            .as_object()
            .and_then(|object| {
                object
                    .get("gate_task")
                    .or_else(|| object.get("gate_task_id"))
            })
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "details.gate_task 必须是非空的门任务 id".to_owned())
    }

    fn gate_report(details: &Value) -> Result<String, String> {
        details
            .as_object()
            .and_then(|object| {
                object
                    .get("gate_report")
                    .or_else(|| object.get("report_id"))
            })
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "details.gate_report 必须是非空的报告 id".to_owned())
    }

    fn conclusion(details: &Value) -> Result<GateJudgeConclusion, String> {
        match details
            .as_object()
            .and_then(|object| object.get("conclusion").or_else(|| object.get("verdict")))
            .and_then(Value::as_str)
        {
            Some("pass" | "通过") => Ok(GateJudgeConclusion::Pass),
            Some("needs_fix" | "需修正" | "不通过") => Ok(GateJudgeConclusion::NeedsFix),
            _ => Err("details.conclusion 必须是 pass 或 needs_fix".to_owned()),
        }
    }

    fn note(details: &Value) -> Option<String> {
        details
            .as_object()
            .and_then(|object| object.get("note"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|note| !note.is_empty())
            .map(str::to_owned)
    }
}

impl ActionKind for GateJudgeAction {
    fn name(&self) -> &str {
        "gate_judge"
    }

    fn skill(&self) -> &str {
        "aios-tasks"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let conclusion = match Self::conclusion(raw)? {
            GateJudgeConclusion::Pass => "pass",
            GateJudgeConclusion::NeedsFix => "needs_fix",
        };
        Ok(json!({
            "gate_task": Self::gate_task(raw)?,
            "gate_report": Self::gate_report(raw)?,
            "conclusion": conclusion,
            "note": Self::note(raw),
        }))
    }

    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let store = task_store(&self.data_dir)?;
        let gate = task(&store, &Self::gate_task(details)?)?;
        if !gate.is_gate() {
            return Err("这个任务不是门，不能判".to_owned());
        }
        let conclusion = Self::conclusion(details)?;
        if let Some(note) = Self::note(details) {
            let conversation = env
                .conversation
                .ok_or_else(|| "没有发起这次对话的会话，核不了判定理由".to_owned())?;
            if crate::ledger::find_user_words(env.data_dir, conversation, &note)?.is_none() {
                return Err(format!(
                    "gate_judge.note 要用用户原话：『{note}』不在用户消息里。"
                ));
            }
        }
        let pass = conclusion == GateJudgeConclusion::Pass;
        let mut facts = vec![CardFact {
            name: "这是你的判断".to_owned(),
            value: format!(
                "判「{}」{}",
                gate.title,
                if pass {
                    "通过"
                } else {
                    "不通过（需修正）"
                }
            ),
        }];
        facts.push(CardFact {
            name: "门".to_owned(),
            value: gate.title.clone(),
        });
        facts.push(CardFact {
            name: "报告".to_owned(),
            value: Self::gate_report(details)?,
        });
        if let Some(note) = Self::note(details) {
            facts.push(CardFact {
                name: "理由（用户原话）".to_owned(),
                value: note,
            });
        }
        Ok(facts)
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let request = GateJudgeRequest {
                gate_task: Self::gate_task(details)?,
                gate_report: Self::gate_report(details)?,
                conclusion: Self::conclusion(details)?,
                note: Self::note(details),
            };
            let response = host
                .gate_judge(request)
                .await
                .map_err(|error| error.to_string())?;
            if response.changed || response.verdict.is_none() {
                return Err(response.summary);
            }
            Ok(ActionOutcome {
                summary: response.summary,
                data: json!({
                    "duplicate": response.duplicate,
                    "verdict": response.verdict,
                    "released": response.released,
                }),
            })
        })
    }
}

/// （D118/D155/D175）：Kind 改一个总任务的两条线——估花费、估时长、阈值/效果覆盖项。
///
/// 用户跟 Kind 说改线，Kind 重新估一遍（正常情况的花费和时长），程序按 50% 规则 ×1.5 算线；
/// 页面不直接编辑。卡上写生效值和「跟设置里的默认 / 哪几项这一件改过」。
pub(crate) struct TaskRedLinesAction {
    data_dir: PathBuf,
}

impl TaskRedLinesAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    fn positive(details: &Value, key: &str) -> Result<Option<f64>, String> {
        match details.as_object().and_then(|object| object.get(key)) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_f64()
                .filter(|number| number.is_finite() && *number > 0.0)
                .map(Some)
                .ok_or_else(|| format!("details.{key} 必须是正数")),
        }
    }

    fn bool_opt(details: &Value, key: &str) -> Result<Option<bool>, String> {
        match details.as_object().and_then(|object| object.get(key)) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(value)) => Ok(Some(*value)),
            Some(_) => Err(format!("details.{key} 必须是布尔值")),
        }
    }

    fn pct_opt(details: &Value, key: &str) -> Result<Option<u8>, String> {
        match details.as_object().and_then(|object| object.get(key)) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_u64()
                .and_then(|number| u8::try_from(number).ok())
                .filter(|number| (1..=100).contains(number))
                .map(Some)
                .ok_or_else(|| format!("details.{key} 必须是 1–100 的整数")),
        }
    }

    /// 用户直接给的花费上限（USD）：原样写，不乘 1.5（×1.5 只用于 Kind 的估计）。
    fn direct_cost_cents(details: &Value) -> Result<Option<i64>, String> {
        let Some(usd) = Self::positive(details, "cost_limit_usd")? else {
            return Ok(None);
        };
        let cents = (usd * 100.0).round() as i64;
        if cents <= 0 {
            return Err("cost_limit_usd 太小，算不出花费上限".to_owned());
        }
        Ok(Some(cents))
    }

    /// 用户直接给的硬期限（本地时间）：原样写，不乘 1.5。
    fn direct_deadline(details: &Value) -> Result<Option<i64>, String> {
        let Some(raw) = details
            .as_object()
            .and_then(|object| object.get("deadline_local"))
        else {
            return Ok(None);
        };
        if raw.is_null() {
            return Ok(None);
        }
        let Some(text) = raw.as_str().map(str::trim).filter(|text| !text.is_empty()) else {
            return Err("details.deadline_local 要用本地时间「YYYY-MM-DD HH:MM」".to_owned());
        };
        parse_local_deadline(text).map(Some)
    }

    /// 把 details 落成任务上的覆盖项；返回改过哪些项（给事实行和结果用）。
    ///
    /// 两条线各有两种给法：用户直接给值（cost_limit_usd / deadline_local，原样写），
    /// 或 Kind 重新估（estimate_*，按 D160 第一条 ×1.5）；同一条线两种一起给就拒。
    fn apply(task: &tasks::Task, details: &Value) -> Result<tasks::RedLineSettings, String> {
        let mut line = task.red_line.clone();
        let mut changed = Vec::new();
        let direct_cents = Self::direct_cost_cents(details)?;
        let direct_deadline = Self::direct_deadline(details)?;
        let estimate_usd = Self::positive(details, "estimate_cost_usd")?;
        let estimate_minutes = Self::positive(details, "estimate_minutes")?;
        if direct_cents.is_some() && estimate_usd.is_some() {
            return Err(
                "花费上限只能给一种：用户直接给 cost_limit_usd，或 Kind 估 estimate_cost_usd"
                    .to_owned(),
            );
        }
        if direct_deadline.is_some() && estimate_minutes.is_some() {
            return Err(
                "硬期限只能给一种：用户直接给 deadline_local，或 Kind 估 estimate_minutes"
                    .to_owned(),
            );
        }
        if let Some(cents) = direct_cents {
            line.cost_limit_cents = Some(cents);
            changed.push("花费上限".to_owned());
        }
        if let Some(usd) = estimate_usd {
            let cents = (usd * 1.5 * 100.0).round() as i64;
            if cents <= 0 {
                return Err("estimate_cost_usd 太小，算不出花费上限".to_owned());
            }
            line.cost_limit_cents = Some(cents);
            changed.push("花费上限".to_owned());
        }
        if let Some(at) = direct_deadline {
            line.deadline_at = Some(at);
            changed.push("硬期限".to_owned());
        }
        if let Some(minutes) = estimate_minutes {
            let ms = (minutes * 1.5 * 60_000.0).round() as i64;
            if ms <= 0 {
                return Err("estimate_minutes 太小，算不出硬期限".to_owned());
            }
            line.deadline_at = Some(task.created_at.saturating_add(ms));
            changed.push("硬期限".to_owned());
        }
        if let Some(pct) = Self::pct_opt(details, "yellow_pct")? {
            line.yellow_pct = Some(pct.min(99));
            changed.push("变黄".to_owned());
        }
        if let Some(pct) = Self::pct_opt(details, "red_pct")? {
            line.red_pct = Some(pct);
            changed.push("变红".to_owned());
        }
        if let Some(value) = Self::bool_opt(details, "color")? {
            line.color = Some(value);
            changed.push("变色".to_owned());
        }
        if let Some(value) = Self::bool_opt(details, "notify")? {
            line.notify = Some(value);
            changed.push("提醒".to_owned());
        }
        if changed.is_empty() {
            return Err("没说改哪一项：给 cost_limit_usd / deadline_local / estimate_cost_usd / estimate_minutes / yellow_pct / red_pct / color / notify 里的至少一项".to_owned());
        }
        let yellow = line.yellow_pct.unwrap_or(0);
        let red = line.red_pct.unwrap_or(0);
        if yellow != 0 && red != 0 && yellow >= red {
            return Err("变黄要早于变红".to_owned());
        }
        Ok(line)
    }
}

impl ActionKind for TaskRedLinesAction {
    fn name(&self) -> &str {
        "task_red_lines"
    }

    fn skill(&self) -> &str {
        "aios-tasks"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let store = task_store(&self.data_dir)?;
        let task = task(&store, &task_id(raw)?)?;
        if task.parent.is_some() {
            return Err("只有总任务有两条线；子任务不带线".to_owned());
        }
        let _ = Self::apply(&task, raw)?;
        Ok(json!({
            "task_id": task.id.as_str(),
            "cost_limit_usd": Self::positive(raw, "cost_limit_usd")?,
            "deadline_local": raw
                .as_object()
                .and_then(|object| object.get("deadline_local"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty()),
            "estimate_cost_usd": Self::positive(raw, "estimate_cost_usd")?,
            "estimate_minutes": Self::positive(raw, "estimate_minutes")?,
            "yellow_pct": Self::pct_opt(raw, "yellow_pct")?,
            "red_pct": Self::pct_opt(raw, "red_pct")?,
            "color": Self::bool_opt(raw, "color")?,
            "notify": Self::bool_opt(raw, "notify")?,
        }))
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let store = task_store(&self.data_dir)?;
        let task = task(&store, &task_id(details)?)?;
        let settings = crate::settings::load(&self.data_dir);
        let next = Self::apply(&task, details)?;
        let mut root = task.clone();
        root.red_line = next.clone();
        let line = crate::red_line::effective_line(&root, &settings);
        let mut facts = vec![
            CardFact {
                name: "任务".to_owned(),
                value: task.title.clone(),
            },
            CardFact {
                name: "线".to_owned(),
                value: crate::red_line::line_head_text(&line),
            },
        ];
        if let Some(pct) = next.yellow_pct {
            facts.push(CardFact {
                name: "变黄".to_owned(),
                value: format!("{pct}%"),
            });
        }
        if let Some(pct) = next.red_pct {
            facts.push(CardFact {
                name: "变红".to_owned(),
                value: format!("{pct}%"),
            });
        }
        if let Some(usd) = Self::positive(details, "cost_limit_usd")? {
            facts.push(CardFact {
                name: "花费上限".to_owned(),
                value: format!("用户给的 {usd:.2} 美元（原样）"),
            });
        }
        if let Some(text) = details
            .as_object()
            .and_then(|object| object.get("deadline_local"))
            .and_then(Value::as_str)
        {
            facts.push(CardFact {
                name: "硬期限".to_owned(),
                value: format!("用户给的本地时间「{text}」（原样）"),
            });
        }
        Ok(facts)
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        _host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let store = task_store(&self.data_dir)?;
            let task = task(&store, &task_id(details)?)?;
            let mut next = Self::apply(&task, details)?;
            // 改线 = 重新武装：清掉到线暂停/提醒去重，让新线从当下算。
            next.paused = None;
            next.resumed_at = None;
            next.notified.clear();
            let summary = {
                let mut root = task.clone();
                root.red_line = next.clone();
                let settings = crate::settings::load(&self.data_dir);
                let line = crate::red_line::effective_line(&root, &settings);
                crate::red_line::line_head_text(&line)
            };
            store
                .update_red_line(&task.id, |line| *line = next.clone())
                .map_err(|error| format!("改线没写进任务库：{error}"))?;
            Ok(ActionOutcome {
                data: json!({ "task_id": task.id.as_str(), "line": summary }),
                summary,
            })
        })
    }
}

/// 用户给的硬期限是本地时间（不带时区）；按本机时区解析成毫秒时刻。
/// 接受「YYYY-MM-DD HH:MM」「YYYY-MM-DD HH:MM:SS」「YYYY-MM-DDTHH:MM」三种写法。
fn parse_local_deadline(text: &str) -> Result<i64, String> {
    use chrono::{Local, NaiveDateTime, TimeZone};
    const FORMATS: [&str; 3] = ["%Y-%m-%d %H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M"];
    for format in FORMATS {
        if let Ok(naive) = NaiveDateTime::parse_from_str(text, format)
            && let Some(at) = Local.from_local_datetime(&naive).earliest()
        {
            return Ok(at.timestamp_millis());
        }
    }
    Err(format!(
        "deadline_local 要用本地时间「YYYY-MM-DD HH:MM」：{text}"
    ))
}

#[cfg(test)]
mod red_line_direct_value_tests {
    use super::*;
    use std::path::Path;
    use tasks::{ConversationId, ModelChoice, NewTask};

    const T0: i64 = 1_800_000_000_000;

    fn task() -> (tempfile::TempDir, tasks::Task) {
        let directory = tempfile::tempdir().unwrap();
        let store = tasks::Store::open(directory.path().join("tasks.sqlite")).unwrap();
        let task = store
            .create_task(
                NewTask {
                    title: "改线".to_owned(),
                    requirement: "改".to_owned(),
                    dod: "好".to_owned(),
                    cwd: Path::new("/tmp").to_path_buf(),
                    conversation: ConversationId::new("kind-direct-value"),
                    model: ModelChoice {
                        connection: "deepseek".to_owned(),
                        model: "deepseek-flash".to_owned(),
                        effort_wanted: "high".to_owned(),
                    },
                    tools: Vec::new(),
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    project_id: None,
                    cwd_source: None,
                },
                T0,
            )
            .unwrap();
        (directory, task)
    }

    #[test]
    fn user_given_values_are_written_verbatim() {
        let (_directory, task) = task();
        let line = TaskRedLinesAction::apply(
            &task,
            &serde_json::json!({"cost_limit_usd": 12.34, "deadline_local": "2026-12-05 18:30"}),
        )
        .unwrap();
        assert_eq!(
            line.cost_limit_cents,
            Some(1234),
            "用户给的花费上限原样写，不乘 1.5"
        );
        assert_eq!(
            line.deadline_at,
            Some(parse_local_deadline("2026-12-05 18:30").unwrap()),
            "用户给的硬期限原样写"
        );
    }

    #[test]
    fn kind_estimate_keeps_the_fifty_percent_rule() {
        let (_directory, task) = task();
        let line = TaskRedLinesAction::apply(
            &task,
            &serde_json::json!({"estimate_cost_usd": 2.0, "estimate_minutes": 10.0}),
        )
        .unwrap();
        assert_eq!(line.cost_limit_cents, Some(300), "Kind 估计 ×1.5");
        assert_eq!(
            line.deadline_at,
            Some(T0 + 15 * 60_000),
            "Kind 估计时长 ×1.5"
        );
    }

    #[test]
    fn giving_both_a_user_value_and_an_estimate_is_rejected() {
        let (_directory, task) = task();
        let error = TaskRedLinesAction::apply(
            &task,
            &serde_json::json!({"cost_limit_usd": 10.0, "estimate_cost_usd": 2.0}),
        )
        .unwrap_err();
        assert!(error.contains("只能给一种"), "{error}");
    }
}

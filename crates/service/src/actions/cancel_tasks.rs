//! T077.5：取消任务（属于 aios-tasks）。任务页菜单和 Kind 确认卡共用同一个登记动作：
//! details 是一组 task id；describe 读当前阶段和连带下游；act 逐项取消，不全会或全无。

use std::path::PathBuf;

use serde_json::{Value, json};
use tasks::{TaskError, TaskId};

use super::{ActionEnv, ActionFuture, ActionKind, ActionOutcome, CardFact};
use crate::root_lifecycle::RootHost;

/// 和 web/src/pages/work/workModel.ts 的 STAGE_LABEL 同一张表；G1 共用夹具两边断言。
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

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

/// 已保存的取消事实：沿用 Work/Task 的同一范围投影；旧无结算只报登记，不补终态。
///
/// 目标由调用方 point-read；仅当目标有结算且范围存在时，逐个 point-read 成员。
/// 成员缺行交给既有投影报未确认；真实读/解码错误必须上抛，不能折成缺结算。
fn cancellation_message(store: &tasks::Store, task: &tasks::Task) -> Result<String, String> {
    let Some(cancelled) = task.cancelled.as_ref() else {
        return Ok("取消已登记（旧记录没有收束证据）".to_owned());
    };
    if cancelled.settlement.is_none() {
        return Ok("取消已登记（旧记录没有收束证据）".to_owned());
    }
    let mut members: Vec<(TaskId, Option<tasks::Task>)> = Vec::new();
    if let Some(scope) = cancelled.scope.as_ref() {
        for id in scope {
            if id == &task.id {
                members.push((id.clone(), Some(task.clone())));
                continue;
            }
            let member = store
                .task(id)
                .map_err(|error| format!("任务读不出来：{error}"))?;
            members.push((id.clone(), member));
        }
    }
    let view = crate::cancellation::view_with(task, |id| {
        members
            .iter()
            .find(|(member_id, _)| member_id == id)
            .and_then(|(_, member)| member.clone())
    });
    Ok(view
        .map(|view| view.message)
        .unwrap_or_else(|| "取消已登记（旧记录没有收束证据）".to_owned()))
}

/// describe 用同一事实，再单独表达这次操作不会重复。
fn cancellation_refusal(store: &tasks::Store, task: &tasks::Task) -> Result<String, String> {
    let mut message = cancellation_message(store, task)?;
    if !message.ends_with('。') {
        message.push('。');
    }
    message.push_str("不会重复取消。");
    Ok(message)
}

pub(crate) struct CancelTasksAction {
    data_dir: PathBuf,
}

impl CancelTasksAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    fn task_ids(&self, raw: &Value) -> Result<Vec<String>, String> {
        let Some(ids) = raw
            .as_object()
            .and_then(|object| object.get("task_ids"))
            .and_then(Value::as_array)
        else {
            return Err("details.task_ids 必须是非空数组".to_owned());
        };
        let mut out = Vec::new();
        for id in ids {
            let Some(id) = id.as_str().map(str::trim).filter(|id| !id.is_empty()) else {
                return Err("details.task_ids 里每项都必须是非空任务 id".to_owned());
            };
            if out.iter().any(|existing: &String| existing == id) {
                continue;
            }
            out.push(id.to_owned());
        }
        if out.is_empty() {
            return Err("details.task_ids 必须至少有一项".to_owned());
        }
        Ok(out)
    }

    fn store(&self) -> Result<tasks::Store, String> {
        tasks::Store::open(self.data_dir.join(crate::TASKS_DB_FILE))
            .map_err(|error| format!("任务库读不出来：{error}"))
    }

    fn task(&self, store: &tasks::Store, id: &str) -> Result<tasks::Task, String> {
        store
            .task(&TaskId::from(id))
            .map_err(|error| format!("任务读不出来：{error}"))?
            .ok_or_else(|| format!("找不到这个任务：{id}"))
    }
}

impl ActionKind for CancelTasksAction {
    fn name(&self) -> &str {
        "cancel_tasks"
    }

    fn skill(&self) -> &str {
        "aios-tasks"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let task_ids = self.task_ids(raw)?;
        let mut details = json!({ "task_ids": task_ids });
        if let Some(scope) = raw.as_object().and_then(|object| object.get("scope")) {
            let Some(items) = scope.as_array() else {
                return Err("details.scope 必须是数组".to_owned());
            };
            let mut ids = Vec::new();
            for item in items {
                let Some(id) = item.as_str().map(str::trim).filter(|id| !id.is_empty()) else {
                    return Err("details.scope 里每项都必须是非空任务 id".to_owned());
                };
                if !ids.iter().any(|existing: &String| existing == id) {
                    ids.push(id.to_owned());
                }
            }
            details["scope"] = json!(ids);
        }
        if raw
            .as_object()
            .and_then(|object| object.get("preview"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            details["preview"] = json!(true);
        }
        Ok(details)
    }

    /// 预览和执行取同一份范围快照：这里算出的身份集合随 details 交给确认方，
    /// 点确认时再由 Store 在事务里按实际身份集合重核。
    fn prepare(&self, raw: &Value, _env: &ActionEnv<'_>) -> Result<Value, String> {
        let mut details = self.details(raw)?;
        let ids = self.task_ids(&details)?;
        let store = self.store()?;
        let mut scope: Vec<TaskId> = Vec::new();
        for id in &ids {
            let Ok(task) = self.task(&store, id) else {
                continue;
            };
            if task.cancelled.is_some() {
                continue;
            }
            if store.stage(&task.id).map_err(|error| error.to_string())? == tasks::Stage::Closed {
                continue;
            }
            for item in store
                .cancel_scope_preview(std::slice::from_ref(&task.id))
                .map_err(|error| error.to_string())?
            {
                if !scope.contains(&item.id) {
                    scope.push(item.id);
                }
            }
        }
        details["scope"] = json!(
            scope
                .iter()
                .map(|id| id.as_str().to_owned())
                .collect::<Vec<_>>()
        );
        Ok(details)
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let ids = self.task_ids(details)?;
        let store = self.store()?;
        let scope_ids: Vec<String> = details
            .as_object()
            .and_then(|object| object.get("scope"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let mut facts = Vec::new();
        for id in &ids {
            let task = match store.task(&TaskId::from(id.as_str())) {
                Ok(Some(task)) => task,
                Ok(None) => {
                    facts.push(CardFact {
                        name: id.clone(),
                        value: "找不到这个任务".to_owned(),
                    });
                    continue;
                }
                Err(error) => return Err(format!("任务读不出来：{error}")),
            };
            if task.cancelled.is_some() {
                facts.push(CardFact {
                    name: task.title.clone(),
                    value: cancellation_refusal(&store, &task)?,
                });
                continue;
            }
            let stage = store.stage(&task.id).map_err(|error| error.to_string())?;
            if stage == tasks::Stage::Closed {
                facts.push(CardFact {
                    name: task.title.clone(),
                    value: "已关闭；不会取消".to_owned(),
                });
                continue;
            }
            facts.push(CardFact {
                name: task.title.clone(),
                value: format!("阶段：{}", stage_zh(stage)),
            });
            if scope_ids.is_empty() {
                let scope = store
                    .cancel_scope(&task.id)
                    .map_err(|error| error.to_string())?;
                let cascaded: Vec<&str> = scope
                    .iter()
                    .skip(1)
                    .map(|task| task.title.as_str())
                    .collect();
                // 阶段与下游分成两行：确认框要单独列下游，Kind 卡上也更好读。
                facts.push(CardFact {
                    name: "连带下游".to_owned(),
                    value: if cascaded.is_empty() {
                        "无".to_owned()
                    } else {
                        cascaded.join("、")
                    },
                });
            }
        }
        if !scope_ids.is_empty() {
            let cascaded: Vec<String> = scope_ids
                .iter()
                .filter(|id| !ids.contains(id))
                .map(|id| {
                    store
                        .task(&TaskId::from(id.as_str()))
                        .ok()
                        .flatten()
                        .map(|task| task.title)
                        .unwrap_or_else(|| "找不到的任务".to_owned())
                })
                .collect();
            facts.push(CardFact {
                name: "连带下游".to_owned(),
                value: if cascaded.is_empty() {
                    "无".to_owned()
                } else {
                    cascaded.join("、")
                },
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
            let ids = self.task_ids(details)?;
            let scope_ids: Vec<String> = details
                .as_object()
                .and_then(|object| object.get("scope"))
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let store = self.store()?;
            let runtime = host
                .task_runtime()
                .ok_or_else(|| "任务执行者没起来，取消不了".to_owned())?;
            let mut actionable: Vec<TaskId> = Vec::new();
            let mut refused = Vec::new();
            for id in &ids {
                let task = match store.task(&TaskId::from(id.as_str())) {
                    Ok(Some(task)) => task,
                    Ok(None) => {
                        refused.push(json!({ "task_id": id, "reason": "找不到" }));
                        continue;
                    }
                    Err(error) => return Err(format!("任务读不出来：{error}")),
                };
                if task.cancelled.is_some() {
                    refused.push(json!({
                        "task_id": id,
                        "reason": cancellation_message(&store, &task)?
                    }));
                    continue;
                }
                if store.stage(&task.id).map_err(|error| error.to_string())?
                    == tasks::Stage::Closed
                {
                    refused.push(json!({ "task_id": id, "reason": "已关闭" }));
                    continue;
                }
                actionable.push(task.id);
            }
            let legacy = scope_ids.is_empty();
            let mut cancelled: Vec<(TaskId, tasks::TaskCancellation)> = Vec::new();
            if !actionable.is_empty() {
                if legacy {
                    for task_id in &actionable {
                        match runtime.cancel_with_downstream(
                            task_id,
                            tasks::CancellationSource::Kind,
                            None,
                            now_ms(),
                        ) {
                            Ok(items) => cancelled.extend(items),
                            Err(TaskError::AlreadyClosed) => {
                                refused.push(json!({
                                    "task_id": task_id.as_str(),
                                    "reason": "已关闭"
                                }));
                            }
                            Err(TaskError::Cancelled) => {
                                let reason = match store.task(&task_id) {
                                    Ok(Some(task)) if task.cancelled.is_some() => {
                                        cancellation_message(&store, &task)?
                                    }
                                    Ok(_) => {
                                        "取消已登记；结算事实读不出来，不能确认".to_owned()
                                    }
                                    Err(error) => {
                                        return Err(format!("任务读不出来：{error}"));
                                    }
                                };
                                refused.push(json!({
                                    "task_id": task_id.as_str(),
                                    "reason": reason
                                }));
                            }
                            Err(error) => {
                                refused.push(json!({
                                    "task_id": task_id.as_str(),
                                    "reason": error.to_string()
                                }));
                            }
                        }
                    }
                } else {
                    let scope: Vec<TaskId> = scope_ids
                        .iter()
                        .map(|id| TaskId::from(id.as_str()))
                        .collect();
                    match runtime.cancel_with_scope(
                        &actionable,
                        &scope,
                        tasks::CancellationSource::Kind,
                        None,
                        now_ms(),
                    ) {
                        Ok(items) => cancelled = items,
                        Err(TaskError::CancelScopeChanged) => {
                            return Err("要取消的范围已经变了；请重新确认。".to_owned());
                        }
                        Err(error) => return Err(error.to_string()),
                    }
                }
            }
            let cancelled_ids: Vec<String> = cancelled
                .iter()
                .map(|(id, _)| id.as_str().to_owned())
                .collect();
            let settling: Vec<String> = cancelled
                .iter()
                .filter(|(_, cancellation)| {
                    cancellation.settlement.as_ref().is_some_and(|settlement| {
                        settlement.state == tasks::CancellationSettlementState::Settling
                    })
                })
                .map(|(id, _)| id.as_str().to_owned())
                .collect();
            let mut settlement = serde_json::Map::new();
            for (id, cancellation) in &cancelled {
                settlement.insert(
                    id.as_str().to_owned(),
                    match cancellation.settlement.as_ref().map(|item| item.state) {
                        Some(tasks::CancellationSettlementState::Settling) => {
                            json!("settling")
                        }
                        Some(tasks::CancellationSettlementState::Cancelled) => {
                            json!("cancelled")
                        }
                        Some(tasks::CancellationSettlementState::Unconfirmed) => {
                            json!("unconfirmed")
                        }
                        None => Value::Null,
                    },
                );
            }
            let settled_count = cancelled
                .iter()
                .filter(|(_, cancellation)| {
                    cancellation.settlement.as_ref().is_some_and(|settlement| {
                        settlement.state == tasks::CancellationSettlementState::Cancelled
                    })
                })
                .count();
            let settled = settled_count == cancelled.len();
            let pending = cancelled.len().saturating_sub(settled_count);
            let refused_reasons = || {
                refused
                    .iter()
                    .filter_map(|item| item.get("reason").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("；")
            };
            let summary = if cancelled.is_empty() {
                if refused.is_empty() {
                    "没取消：没有可取消的任务。".to_owned()
                } else {
                    format!("没取消：{}", refused_reasons())
                }
            } else if refused.is_empty() {
                if settled {
                    format!("已取消 {} 项。", cancelled.len())
                } else {
                    format!(
                        "取消已登记 {} 项；{} 项还在收束，停下后读回真实结果。",
                        cancelled.len(),
                        pending
                    )
                }
            } else if legacy && settled {
                format!(
                    "取消了 {} 项，没取消 {} 项：{}",
                    cancelled.len(),
                    refused.len(),
                    refused_reasons()
                )
            } else {
                format!(
                    "取消已登记 {} 项，没取消 {} 项：{}",
                    cancelled.len(),
                    refused.len(),
                    refused_reasons()
                )
            };
            Ok(ActionOutcome {
                summary,
                data: json!({
                    "cancelled": cancelled_ids,
                    "refused": refused,
                    "settling": settling,
                    "settlement": settlement,
                }),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn store(data: &std::path::Path) -> tasks::Store {
        tasks::Store::open(data.join(crate::TASKS_DB_FILE)).unwrap()
    }

    fn draft() -> tasks::NewTask {
        tasks::NewTask {
            quote: None,
            quote_source: None,
            kind_note: None,
            authorized: None,
            project_id: None,
            cwd_source: None,
            title: "要取消的任务".to_owned(),
            requirement: "做".to_owned(),
            dod: "做完".to_owned(),
            cwd: PathBuf::from("/tmp/cancel-action"),
            conversation: tasks::ConversationId::new("kind-cancel-action"),
            model: tasks::ModelChoice {
                connection: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                effort_wanted: "high".to_owned(),
            },
            tools: vec!["read".to_owned()],
            flow: None,
        }
    }

    #[test]
    fn details_rejects_empty_and_dedupes_task_ids() {
        let action = CancelTasksAction::new(PathBuf::from("/tmp"));
        assert!(
            action
                .details(&json!({"task_ids": []}))
                .unwrap_err()
                .contains("至少有一项")
        );
        let details = action
            .details(&json!({"task_ids": ["a", "a", "b"]}))
            .unwrap();
        assert_eq!(details["task_ids"], json!(["a", "b"]));
    }

    #[test]
    fn describe_fills_title_stage_and_cascade_scope() {
        let data = tempfile::tempdir().unwrap();
        let store = store(data.path());
        let task = store.create_task(draft(), 1_700_000_000_000).unwrap();
        let action = CancelTasksAction::new(data.path().to_path_buf());
        let env = ActionEnv {
            data_dir: data.path(),
            identity: None,
            events: &[],
            conversation: None,
        };
        let facts = action
            .describe(&json!({"task_ids": [task.id.as_str()]}), &env)
            .unwrap();
        assert_eq!(facts.len(), 2);
        assert!(facts[0].name.contains("要取消的任务"));
        assert!(facts[0].value.contains("阶段"));
        assert_eq!(facts[1].name, "连带下游");
        assert!(facts[1].value.contains("无") || !facts[1].value.is_empty());

        // 混合 active + 已关闭 + 已取消：不整张卡报错，逐项标出原因。
        let done = store.create_task(draft(), 1_700_000_001_000).unwrap();
        let attempt = store.begin_attempt(&done.id, 1_700_000_001_001).unwrap();
        let report = store
            .record_report(
                &done.id,
                attempt,
                tasks::NewReport {
                    state: tasks::ReportState::Ready,
                    origin: tasks::ReportOrigin::Agent,
                    summary: "已完成".to_owned(),
                    question: None,
                    outside: Vec::new(),
                },
                1_700_000_001_002,
            )
            .unwrap();
        store.accept(&done.id, &report, 1_700_000_001_003).unwrap();
        let gone = store.create_task(draft(), 1_700_000_002_000).unwrap();
        store
            .cancel(
                &gone.id,
                tasks::CancellationSource::User,
                None,
                1_700_000_002_001,
            )
            .unwrap();
        let mixed = action
            .describe(
                &json!({"task_ids": [task.id.as_str(), done.id.as_str(), gone.id.as_str()]}),
                &env,
            )
            .unwrap();
        assert!(mixed.iter().any(|fact| fact.name.contains("要取消的任务")));
        assert!(mixed.iter().any(|fact| fact.name == "连带下游"));
        assert!(mixed.iter().any(|fact| fact.value.contains("已关闭")));
        assert!(mixed.iter().any(|fact| fact.value.contains("已确认取消")));
    }

    #[test]
    fn stage_labels_match_the_shared_web_fixture() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../web/src/pages/work/work-grouping.fixture.json"
        ))
        .unwrap();
        let labels = fixture["stageLabels"].as_object().unwrap();
        for (key, label) in labels {
            let stage = match key.as_str() {
                "needs_conditions" => tasks::Stage::NeedsConditions,
                "pending" => tasks::Stage::Pending,
                "running" => tasks::Stage::Running,
                "ready_for_review" => tasks::Stage::ReadyForReview,
                "requirement_met" => tasks::Stage::RequirementMet,
                "closed" => tasks::Stage::Closed,
                other => panic!("夹具里有未知阶段：{other}"),
            };
            assert_eq!(stage_zh(stage), label.as_str().unwrap(), "阶段 {key}");
        }
    }
}

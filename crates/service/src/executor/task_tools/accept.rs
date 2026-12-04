//! Kind 的 task_accept：把只读调查派成任务。

use super::super::*;
use super::*;

/// task_accept 的 title 参数说明：卡片标题的硬上限写进 schema，模型生成时就被约束。
pub(crate) const TASK_ACCEPT_TITLE_DESCRIPTION: &str = "Short label for the card title: at most 20 characters (Chinese characters count as one); this is the card title; longer titles are truncated.";

/// Kind 的 task_accept。
pub(crate) struct TaskAcceptTool {
    runtime: Arc<TaskRuntime>,
    parameters: Value,
}

/// 解析 task_accept 参数（工具和确认卡共用同一份字段规则）。
pub(crate) fn parse_accept_args(args: &Value) -> Result<TaskAcceptArgs, ToolFailure> {
    let args = args
        .as_object()
        .ok_or_else(|| ToolFailure::plain("arguments must be a JSON object"))?;
    let Some(title) = string_arg(args, "title") else {
        return Err(ToolFailure::plain("title 不能为空"));
    };
    let Some(quote) = string_arg(args, "quote") else {
        return Err(ToolFailure::plain("quote 不能为空"));
    };
    if quote.trim().is_empty() {
        return Err(ToolFailure::plain("quote 不能为空"));
    }
    let Some(requirement) = string_arg(args, "requirement") else {
        return Err(ToolFailure::plain("requirement 不能为空"));
    };
    let Some(dod) = string_arg(args, "dod") else {
        return Err(ToolFailure::plain("dod 不能为空"));
    };
    let cwd = args
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|cwd| !cwd.trim().is_empty())
        .map(str::to_owned);
    let write_scope = match args.get("write_scope") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.clone()).filter(|value| !value.trim().is_empty()),
        Some(_) => {
            return Err(ToolFailure::plain("write_scope 必须是字符串"));
        }
    };
    let project = match args.get("project") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.clone()).filter(|value| !value.trim().is_empty()),
        Some(_) => {
            return Err(ToolFailure::plain("project 必须是字符串"));
        }
    };
    let worktree = match args.get("worktree") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(ToolFailure::plain("worktree 必须是布尔值"));
        }
    };
    let kind_note = match args.get("kind_note") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.clone()).filter(|value| !value.trim().is_empty()),
        Some(_) => {
            return Err(ToolFailure::plain("kind_note 必须是字符串"));
        }
    };
    let capabilities = parse_capabilities(args)?;
    let constraints = parse_constraints(args)?;
    let role = match args.get("role") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.clone()).filter(|value| !value.trim().is_empty()),
        Some(_) => {
            return Err(ToolFailure::plain("role 必须是角色 id 字符串"));
        }
    };
    let role_version = match args.get("role_version") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => Some(
            number
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(|| ToolFailure::plain("role_version 必须是正整数"))?,
        ),
        Some(_) => {
            return Err(ToolFailure::plain("role_version 必须是正整数"));
        }
    };
    if role_version.is_some() && role.is_none() {
        return Err(ToolFailure::plain("给 role_version 时也要给 role"));
    }
    let estimate_cost_usd = estimate_arg(args, "estimate_cost_usd")?;
    let estimate_minutes = estimate_arg(args, "estimate_minutes")?;
    let cost_limit_cents = super::graph::direct_cost_cents(args)?;
    let deadline_at = super::graph::direct_deadline(args)?;
    let model_spec = parse_model_spec(args)?;
    // 每条线各给一种：用户直给原样写，或 Kind 估 ×1.5；同一条线两种一起给拒（D155）。
    super::graph::validate_red_line_args(
        estimate_cost_usd,
        estimate_minutes,
        cost_limit_cents,
        deadline_at,
    )?;
    Ok(TaskAcceptArgs {
        title,
        quote,
        requirement,
        kind_note,
        capabilities,
        dod,
        cwd,
        project,
        write_scope,
        worktree,
        constraints,
        estimate_cost_usd,
        estimate_minutes,
        cost_limit_cents,
        deadline_at,
        role,
        role_version,
        model_spec,
    })
}

/// 任务授权的能力；只认 tasks::CAPABILITIES，重复的去掉。缺省 = 什么都不授权。
pub(crate) fn parse_capabilities(
    args: &serde_json::Map<String, Value>,
) -> Result<Vec<String>, ToolFailure> {
    let mut capabilities = Vec::new();
    match args.get("capabilities") {
        None | Some(Value::Null) => return Ok(capabilities),
        Some(Value::Array(items)) => {
            for item in items {
                let Some(name) = item.as_str().map(str::trim).filter(|name| !name.is_empty())
                else {
                    return Err(ToolFailure::plain("capabilities 里的项必须是非空字符串"));
                };
                if !tasks::CAPABILITIES.contains(&name) {
                    return Err(ToolFailure::plain(format!(
                        "不认识的能力：{name}；能写的是 {}",
                        tasks::CAPABILITIES.join(", ")
                    )));
                }
                if !capabilities.iter().any(|existing| existing == name) {
                    capabilities.push(name.to_owned());
                }
            }
            Ok(capabilities)
        }
        Some(_) => Err(ToolFailure::plain("capabilities 必须是字符串数组")),
    }
}

/// Kind 估的正常花费（美元）/时长（分钟）；缺省为 None，给了就必须是正数。
pub(crate) fn estimate_arg(
    args: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<f64>, ToolFailure> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_f64()
            .filter(|number| number.is_finite() && *number > 0.0)
            .map(Some)
            .ok_or_else(|| ToolFailure::plain(format!("{key} 必须是正数（美元/分钟）"))),
    }
}

impl TaskAcceptTool {
    pub(crate) fn new(runtime: Arc<TaskRuntime>) -> Self {
        let mut parameters = json!({
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": TASK_ACCEPT_TITLE_DESCRIPTION},
                    "quote": {"type": "string", "description": "The user's request, copied verbatim from a user message. Required. The whole call is rejected if this is not a contiguous substring of a user message; on rejection, copy the exact words again or ask the user, never invent or paraphrase."},
                    "kind_note": {"type": "string", "description": "Optional note from Kind: assumptions or additions that are not the user's own words. Keep it out of quote and requirement."},
                    "requirement": {"type": "string", "description": "Kind's understanding of what the task must do, not a copy of the user's words."},
                    "dod": {"type": "string", "description": "How the result will be judged complete."},
                    "cwd": {"type": "string", "description": "The starting path the user pointed at (a file or directory). Omit for a read-only task to use the project's default directory, then the task's own empty directory; never pass the home directory unless the user pointed at it. Write-task placement is settled by its write scope. A path you pass must already exist; only pass a path the user actually pointed at, never infer one."},
                    "project": {"type": "string", "description": "Project id from the fixed block's project list that this task belongs to. Decide it from what the user is talking about: which client or matter, and whether they named a project. If the user did not mention a project in this conversation, do not fill project at all; never infer it from cwd, and a sole project is not a reason. Never invent a project. If it is genuinely unclear, ask one short question (including the personal choice) before dispatching. If the project's default directory does not exist, tell the user and ask what to do. Any directory you pass must be one the user pointed at."},
                    "write_scope": {"type": "string", "description": "One path this task may write: a file, or a directory and everything under it. Write it in full, starting with / or ~/; copy it exactly from the user's message, including a leading ~/. If the user named a path, pass that exact raw path. If the user wants a file written but did not name a path, do not dispatch and do not call ask_user_question: first load skill aios-tasks, then propose_action once with action confirm_write_scope, write_scope set to one concrete / or ~/ path you propose, and task set to the full task_accept arguments; let the user confirm where to write. If the user named a path but did not say what to write, ask what to write instead of dispatching. Omit for a read-only investigation."},
                    "worktree": {"type": "boolean", "description": "Run the task in a new git worktree under the data directory. Only when the user explicitly asks for a worktree. Defaults to false."},

                    "constraints": {"type": "array", "items": {"type": "string"}, "description": "The user's hard requirements (must/never rules), each copied verbatim from a user message. Omit when the user stated none. Every string is checked against the originating conversation and the whole call is rejected if one is not verbatim user text."},
                    "role": {"type": "string", "description": "Role id from the team facts when the user said a specific person should do this (\"让小禾做\", \"派给小禾\"). Copy the stable id, not the name. Omit for the default role. Never invent an id and never use a disabled role."},
                    "role_version": {"type": "integer", "description": "Only when the user pinned a specific role version (\"小禾第 2 版\"); otherwise omit to use the current version."},
                    "connection": {"type": "string", "description": "Only when the user explicitly named which connection this task should use. Copy the connection id from the model facts you read with aios_query topic=settings. Omit to use the role's model, then this Kind conversation's current connection. The whole call is rejected if the written connection/model cannot run."},
                    "model": {"type": "string", "description": "Only when the user explicitly named which model this task should use. Copy the model id from the model facts (aios_query topic=settings). Omit to use the role's model, then this Kind conversation's current model. If it cannot run now (missing, disabled, or the effort is not in its table), the whole call is rejected with the reason and no task is created."},
                    "effort": {"type": "string", "description": "Only when the user explicitly named the thinking effort for this task. Copy a level from that model's effort table. Omit to use the role's effort, then this Kind conversation's current effort. An effort not in the model's table rejects the whole call."}
                },
                "required": ["title", "quote", "requirement", "dod"]
        });
        super::graph::red_line_params(&mut parameters["properties"]);
        Self {
            runtime,
            parameters,
        }
    }
}

impl Tool for TaskAcceptTool {
    fn name(&self) -> &str {
        "task_accept"
    }

    fn description(&self) -> &str {
        "When the user wants a file changed (even a single typo), a command run, or an investigation that reads more than one or two files, call task_accept to dispatch a task; then answer in the user's language with what you dispatched and the result you expect. If one message contains several unrelated things, dispatch them as separate tasks, one task per thing; do not split one thing into several. Always pass quote: the user's request copied verbatim from a user message, never paraphrased; the call is rejected if it is not a contiguous substring of a user message. Put Kind's understanding in requirement and any Kind-only addition in kind_note, not in quote. kind_note must not grant paths, permissions, or actions outside the requirement; only the user's words do. Omit write_scope for a read-only investigation; for a writing task follow the write_scope description. If the user wants a file written but gave no path, do not ask for content/audience/format and do not call ask_user_question: load aios-tasks, then propose confirm_write_scope with one concrete path. Use ask_user_question only when the user gave a path but not yet what to write. A task may belong to at most one project: pass project only when the task clearly belongs to one of the fixed block's projects. Decide it from what the user is talking about — which client or matter, and whether they named a project. Never infer it from cwd or from a task directory, and the project list having only one project is not a reason by itself. If it is genuinely unclear, ask one short question and include a personal option (不归项目（个人）). If the user explicitly asks you to create a project, call project_create; if you merely infer that one is needed, propose create_project through propose_action and wait for confirmation. Pass worktree=true only when the user explicitly asked for a git worktree. Pass capabilities with only what the user's request needs (for example \"web\" for searching or reading pages); omit it for local-only work. The result arrives later as a task_report message; the user already sees a card. If the user later asks how a task is going, call task_status once before answering. If the user explicitly names a connection, model, or thinking effort for this task, pass connection/model/effort (read the ids and effort table with aios_query topic=settings). They are checked when dispatched; a bad value rejects the whole call and creates nothing, and the task is never switched to another model later."
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn condition(&self) -> ToolCondition {
        ToolCondition::Always
    }

    fn execute<'a>(
        &'a self,
        call: ToolCall,
        context: &'a ToolContext,
    ) -> ToolFuture<'a, ToolResult> {
        Box::pin(async move {
            let raw: Value = match serde_json::from_str(&call.arguments) {
                Ok(value) => value,
                Err(error) => {
                    return ToolResult::error(
                        call.id,
                        ToolFailure::plain(format!("arguments must be a JSON object: {error}")),
                    );
                }
            };
            let args = match parse_accept_args(&raw) {
                Ok(args) => args,
                Err(failure) => return ToolResult::error(call.id, failure),
            };
            match self.runtime.accept(context, &call.id, args, false) {
                Ok((task, true)) => {
                    let unready = self.runtime.unready_capabilities(&task);
                    let note = if unready.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "这件任务授权了还没就绪的能力（{}）：回答里要告诉用户去设置 › 模型与连接 › 联网搜索打开，并问用户要不要先派出去做不依赖它的部分、还是等配好再派。\n",
                            unready.join(", ")
                        )
                    };
                    let assignee = task
                        .role
                        .as_ref()
                        .map(|role| format!("谁做：{}。", role.label()))
                        .unwrap_or_default();
                    let text = format!(
                        "已派出任务 {}。{}{}结果会作为 task_report 消息送来；用户已经看到卡片，只按需回答。",
                        task.id, assignee, note
                    );
                    match task.role.as_ref() {
                        Some(role) => ToolResult::success_with_meta(
                            call.id,
                            text,
                            serde_json::json!({
                                "task_role": {
                                    "id": role.role_id,
                                    "name": role.name,
                                    // 派出时只可能有固定选版；普通任务的版本等接手后写。
                                    "version": if role.pinned { role.version } else { None },
                                    "draft": role.snapshot.is_some(),
                                }
                            }),
                        ),
                        None => ToolResult::success(call.id, text),
                    }
                }
                Ok((task, false)) => ToolResult::success(
                    call.id,
                    format!(
                        "已受理过（Already accepted as {}）；没有重复派出。结果会作为 task_report 消息送来。",
                        task.id
                    ),
                ),
                Err(failure) => ToolResult::error(call.id, failure),
            }
        })
    }
}

#[cfg(test)]
mod red_line_required_tests {
    use super::*;

    fn accept_args(extra: Value) -> Value {
        let mut args = json!({
            "title": "任务",
            "quote": "原话",
            "requirement": "要求",
            "dod": "做好",
        });
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        args
    }

    #[test]
    fn red_lines_accept_estimates_or_user_values() {
        let Err(missing) = parse_accept_args(&accept_args(json!({}))) else {
            panic!("两条都没给要拒");
        };
        assert!(
            missing.message.contains("两条红线都要有"),
            "{}",
            missing.message
        );
        let Err(only_cost) = parse_accept_args(&accept_args(json!({"estimate_cost_usd": 1.0})))
        else {
            panic!("只给花费要拒");
        };
        assert!(
            only_cost.message.contains("硬期限"),
            "{}",
            only_cost.message
        );
        let Err(only_time) = parse_accept_args(&accept_args(json!({"estimate_minutes": 5.0})))
        else {
            panic!("只给时长要拒");
        };
        assert!(
            only_time.message.contains("花费上限"),
            "{}",
            only_time.message
        );
        let both = parse_accept_args(&accept_args(
            json!({"estimate_cost_usd": 1.0, "estimate_minutes": 5.0}),
        ))
        .expect("两条估计都给要过");
        assert_eq!(both.estimate_minutes, Some(5.0));
        assert_eq!(both.cost_limit_cents, None);
        let direct = parse_accept_args(&accept_args(
            json!({"cost_limit_usd": 10.0, "deadline_local": "2026-12-05 18:30"}),
        ))
        .expect("用户直给两条都要过");
        assert_eq!(direct.cost_limit_cents, Some(1000));
        assert_eq!(
            direct.deadline_at,
            Some(crate::red_line::parse_local_deadline("2026-12-05 18:30").unwrap())
        );
        assert_eq!(direct.estimate_cost_usd, None);
        let Err(mixed) = parse_accept_args(&accept_args(
            json!({"cost_limit_usd": 10.0, "estimate_cost_usd": 1.0, "estimate_minutes": 5.0}),
        )) else {
            panic!("同一条线两种给法要拒");
        };
        assert!(mixed.message.contains("只能给一种"), "{}", mixed.message);
    }
}

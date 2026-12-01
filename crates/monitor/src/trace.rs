//! trace/GenAI/判断事件：OTel 日志数据模型的 trace 字段、GenAI/工具/命令字段、AIOS 判断事件。
//!
//! 字段名照 OTel（trace_id/span_id/parent_span_id、gen_ai.*、process.*、url.full），
//! 值用已有 id 拼接（会话 id + turn/step、callId），不落额外映射文件。
//! 进程内的会话 trace 上下文只在这里的内存表里；任务 Attempt 由服务在开会话后登记。
//!
//! 授权判定字段留给 授权判定票：前缀是 aios.authz.*；本票只记工具碰到的路径/URL 和 AIOS 判断，
//! 不产出授权判定事件（D196/D197 与 claude-reply-20261130n 第 11 行）。

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use serde_json::{Map, Value, json};

use crate::{Channel, Record, Severity};

/// 一条记录要带上的 trace 上下文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceFields {
    pub trace_id: String,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    /// 任务 Attempt 会话的任务 id（Kind 会话没有）。
    pub task_id: Option<String>,
    /// 新 trace 指回的原 trace。
    pub origin_trace_id: Option<String>,
}

/// 服务在任务 Attempt 会话开出来后登记：整段会话用这条 trace 和父 span。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTrace {
    pub trace_id: String,
    pub parent_span_id: Option<String>,
    pub task_id: Option<String>,
    pub origin_trace_id: Option<String>,
}

#[derive(Debug, Clone)]
struct ModelInfo {
    connection: String,
    model: String,
}

#[derive(Debug, Clone)]
struct CallInfo {
    name: String,
    arguments: String,
    started_at: u64,
}

#[derive(Debug, Default, Clone)]
struct SessionView {
    trace: Option<SessionTrace>,
    model: Option<ModelInfo>,
    calls: HashMap<String, CallInfo>,
    /// 这个会话记过几条 session/model：第一条是打开时写下的默认选择，之后是用户改的。
    model_events: u64,
}

static SESSIONS: LazyLock<Mutex<HashMap<String, SessionView>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn with_view<R>(session_id: &str, read: impl FnOnce(&SessionView) -> R) -> R {
    let sessions = SESSIONS.lock().expect("trace 会话表锁被毒化");
    match sessions.get(session_id) {
        Some(view) => read(view),
        None => read(&SessionView::default()),
    }
}

/// FNV-1a 128 位：稳定、无依赖，输出 32 位小写十六进制（OTel trace id 的形状）。
fn hash128(text: &str) -> String {
    const OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = OFFSET;
    for byte in text.bytes() {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}")
}

/// Kind 一句用户消息产生的 trace：会话 id + 轮号。
pub fn trace_id_for_turn(session_id: &str, turn: u64) -> String {
    hash128(&format!("trace|{session_id}|{turn}"))
}

/// 不是 Kind 一句话引起的 Attempt（续跑/门/任务对话）开的新 trace。
pub fn trace_id_for_attempt(task_id: &str, attempt_id: u64) -> String {
    hash128(&format!("attempt|{task_id}|{attempt_id}"))
}

/// Kind 这一轮的 invoke_agent span。
pub fn span_id_for_turn(session_id: &str, turn: u64) -> String {
    hash128(&format!("span|turn|{session_id}|{turn}"))
}

/// 一次模型请求（chat）的 span。
pub fn span_id_for_chat(session_id: &str, turn: u64, step: u64) -> String {
    hash128(&format!("span|chat|{session_id}|{turn}|{step}"))
}

/// 一次工具调用（execute_tool）的 span：callId 本身就是身份。
pub fn span_id_for_call(call_id: &str) -> String {
    hash128(&format!("span|tool|{call_id}"))
}

fn span_id_for_session_event(session_id: &str, seq: u64) -> String {
    hash128(&format!("span|event|{session_id}|{seq}"))
}

fn trace_id_for_session(session_id: &str) -> String {
    hash128(&format!("trace|session|{session_id}"))
}

/// 服务在任务 Attempt 的会话真正开出来后调用；之后这段会话的每条记录都挂在这条 trace 上。
pub fn register_session_trace(session_id: &str, trace: SessionTrace) {
    let mut sessions = SESSIONS.lock().expect("trace 会话表锁被毒化");
    sessions.entry(session_id.to_owned()).or_default().trace = Some(trace);
}

/// 测试/进程清理用；生产会话结束时不必删（按会话 id 索引，进程生命周期内有限）。
pub fn forget_session_trace(session_id: &str) {
    let mut sessions = SESSIONS.lock().expect("trace 会话表锁被毒化");
    sessions.remove(session_id);
}

fn turn_of(kind: &session::EventKind) -> Option<u64> {
    use session::EventKind as K;
    match kind {
        K::TurnStart { turn }
        | K::TurnEnd { turn, .. }
        | K::StepStart { turn, .. }
        | K::StepEnd { turn, .. }
        | K::SystemMessage { turn, .. }
        | K::UserMessage { turn, .. }
        | K::QuestionAsked { turn, .. }
        | K::QuestionAnswered { turn, .. }
        | K::QuestionCancelled { turn, .. }
        | K::AssistantMessage { turn, .. }
        | K::AssistantAttempt { turn, .. }
        | K::LlmRetry { turn, .. }
        | K::LlmRetryStarted { turn, .. }
        | K::ToolCall { turn, .. }
        | K::ToolResult { turn, .. }
        | K::ToolRegistry { turn, .. } => Some(*turn),
        K::CompactionStart { turn, .. } | K::CompactionEnd { turn, .. } => *turn,
        _ => None,
    }
}

fn step_of(kind: &session::EventKind) -> Option<u64> {
    use session::EventKind as K;
    match kind {
        K::StepStart { step, .. }
        | K::StepEnd { step, .. }
        | K::SystemMessage { step, .. }
        | K::AssistantMessage { step, .. }
        | K::AssistantAttempt { step, .. }
        | K::LlmRetry { step, .. }
        | K::LlmRetryStarted { step, .. }
        | K::ToolCall { step, .. }
        | K::ToolResult { step, .. }
        | K::ToolRegistry { step, .. } => Some(*step),
        _ => None,
    }
}

fn call_id_of(kind: &session::EventKind) -> Option<&str> {
    use session::EventKind as K;
    match kind {
        K::ToolCall { call_id, .. } => Some(call_id),
        K::ToolResult { message, .. } => message.tool_call_id.as_deref(),
        _ => None,
    }
}

fn is_chat_event(kind: &session::EventKind) -> bool {
    use session::EventKind as K;
    matches!(
        kind,
        K::StepStart { .. }
            | K::StepEnd { .. }
            | K::AssistantMessage { .. }
            | K::AssistantAttempt { .. }
            | K::LlmRetry { .. }
            | K::LlmRetryStarted { .. }
    )
}

fn is_tool_event(kind: &session::EventKind) -> bool {
    use session::EventKind as K;
    matches!(kind, K::ToolCall { .. } | K::ToolResult { .. })
}

/// 一条记录该带的 trace 字段；Kind 会话按会话 id+turn 拼，任务 Attempt 用登记的上下文。
pub fn trace_fields(session_id: &str, event: &session::Event) -> TraceFields {
    let registered = with_view(session_id, |view| view.trace.clone());
    let Some(turn) = turn_of(&event.kind) else {
        return TraceFields {
            trace_id: registered
                .as_ref()
                .map_or_else(|| trace_id_for_session(session_id), |t| t.trace_id.clone()),
            span_id: span_id_for_session_event(session_id, event.seq),
            parent_span_id: None,
            task_id: registered.as_ref().and_then(|t| t.task_id.clone()),
            origin_trace_id: registered.as_ref().and_then(|t| t.origin_trace_id.clone()),
        };
    };
    let trace_id = registered.as_ref().map_or_else(
        || trace_id_for_turn(session_id, turn),
        |t| t.trace_id.clone(),
    );
    let turn_span = span_id_for_turn(session_id, turn);
    let turn_parent = registered.as_ref().and_then(|t| t.parent_span_id.clone());
    let (span_id, parent_span_id) = if is_chat_event(&event.kind) {
        let step = step_of(&event.kind).unwrap_or(0);
        (span_id_for_chat(session_id, turn, step), Some(turn_span))
    } else if is_tool_event(&event.kind) {
        let call_id = call_id_of(&event.kind).unwrap_or("unknown-call");
        (span_id_for_call(call_id), Some(turn_span))
    } else {
        (turn_span, turn_parent)
    };
    TraceFields {
        trace_id,
        span_id,
        parent_span_id,
        task_id: registered.as_ref().and_then(|t| t.task_id.clone()),
        origin_trace_id: registered.as_ref().and_then(|t| t.origin_trace_id.clone()),
    }
}

/// 看一条事件，更新进程内的会话状态（模型选择、工具调用的参数和开始时刻）。
pub fn observe(session_id: &str, event: &session::Event) {
    let mut sessions = SESSIONS.lock().expect("trace 会话表锁被毒化");
    let view = sessions.entry(session_id.to_owned()).or_default();
    match &event.kind {
        session::EventKind::SessionModel {
            connection, model, ..
        } => {
            view.model = Some(ModelInfo {
                connection: connection.clone(),
                model: model.clone(),
            });
            view.model_events = view.model_events.saturating_add(1);
        }
        session::EventKind::ToolCall {
            call_id,
            name,
            arguments,
            ..
        } => {
            view.calls.insert(
                call_id.clone(),
                CallInfo {
                    name: name.clone(),
                    arguments: arguments.clone(),
                    started_at: event.time,
                },
            );
        }
        _ => {}
    }
}

fn insert_trace(attributes: &mut Map<String, Value>, fields: &TraceFields) {
    attributes.insert("trace_id".to_owned(), json!(fields.trace_id.clone()));
    attributes.insert("span_id".to_owned(), json!(fields.span_id.clone()));
    attributes.insert(
        "parent_span_id".to_owned(),
        fields
            .parent_span_id
            .clone()
            .map_or(Value::Null, Value::String),
    );
    if let Some(task_id) = &fields.task_id {
        attributes.insert("aios.task.id".to_owned(), json!(task_id));
    }
    if let Some(origin) = &fields.origin_trace_id {
        attributes.insert("aios.origin.trace_id".to_owned(), json!(origin));
    }
}

fn json_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .next()
            .map(str::to_owned),
        _ => None,
    }
}

fn first_path(arguments: &Map<String, Value>) -> Option<String> {
    const KEYS: [&str; 10] = [
        "path",
        "file_path",
        "filePath",
        "dir",
        "directory",
        "cwd",
        "workdir",
        "target",
        "source",
        "output",
    ];
    for key in KEYS {
        if let Some(value) = arguments.get(key).and_then(json_string) {
            if !value.trim().is_empty() {
                return Some(value);
            }
        }
    }
    None
}

/// 所有像路径的参数值（读/写/glob 等可能一次碰多个），去重保序。
fn all_paths(arguments: &Map<String, Value>) -> Vec<String> {
    let mut paths = Vec::new();
    for (key, value) in arguments {
        let key_is_path = matches!(
            key.as_str(),
            "path" | "file_path" | "filePath" | "dir" | "directory" | "cwd" | "workdir"
        ) || key == "paths"
            || key == "files";
        if !key_is_path {
            continue;
        }
        let mut push = |text: &str| {
            if !text.trim().is_empty() && !paths.iter().any(|existing| existing == text) {
                paths.push(text.to_owned());
            }
        };
        match value {
            Value::String(text) => push(text),
            Value::Array(items) => {
                for item in items {
                    if let Some(text) = item.as_str() {
                        push(text);
                    }
                }
            }
            _ => {}
        }
    }
    paths
}

fn first_url(arguments: &Map<String, Value>) -> Option<String> {
    for key in ["url", "urls", "href", "link"] {
        if let Some(value) = arguments.get(key).and_then(json_string) {
            if !value.trim().is_empty() {
                return Some(value);
            }
        }
    }
    None
}

fn json_object(raw: &str) -> Option<Map<String, Value>> {
    serde_json::from_str::<Value>(raw)
        .ok()?
        .as_object()
        .cloned()
}

fn executable_name(command: &str) -> Option<String> {
    let first = command
        .split_whitespace()
        .find(|word| !word.contains('='))?;
    Some(
        first
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or(first)
            .to_owned(),
    )
}

fn command_of(name: &str, arguments: &Map<String, Value>) -> Option<String> {
    (name == "bash")
        .then(|| arguments.get("command").and_then(Value::as_str))
        .flatten()
        .map(str::to_owned)
}

/// 从 bash 结果文本里拿退出码/信号；成功（没有标记）按 0。
fn command_exit(text: &str, failed: bool) -> (Option<i64>, Option<String>) {
    if let Some(index) = text.rfind("[exit code: ") {
        let rest = &text[index + "[exit code: ".len()..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(code) = digits.parse::<i64>() {
            return (Some(code), None);
        }
    }
    if let Some(index) = text.rfind("[killed by signal: ") {
        let rest = &text[index + "[killed by signal: ".len()..];
        let signal: String = rest.chars().take_while(|ch| *ch != ']').collect();
        return (None, Some(signal));
    }
    if failed {
        (None, None)
    } else {
        (Some(0), None)
    }
}

fn tool_text(kind: &session::EventKind) -> Option<(&str, String, bool)> {
    match kind {
        session::EventKind::ToolCall { .. } => None,
        session::EventKind::ToolResult { message, error, .. } => {
            let value = serde_json::to_value(message).ok()?;
            let text = value
                .get("content")?
                .as_array()?
                .iter()
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n");
            Some((
                message.tool_call_id.as_deref().unwrap_or(""),
                text,
                error.is_some() || message.is_error.unwrap_or(false),
            ))
        }
        _ => None,
    }
}

/// 助手消息自己记了产出它的 provider/model（MessageSource::Model）；会话状态还没
/// 观察到 session/model 时用它兜底（首条默认选择可能在钩子挂上之前就写了）。
fn message_model(kind: &session::EventKind) -> Option<(String, String)> {
    let session::EventKind::AssistantMessage { message, .. } = kind else {
        return None;
    };
    let value = serde_json::to_value(message).ok()?;
    let source = value.get("source")?;
    if source.get("kind")?.as_str()? != "model" {
        return None;
    }
    Some((
        source.get("provider")?.as_str()?.to_owned(),
        source.get("model")?.as_str()?.to_owned(),
    ))
}

/// 给一条 ledger/ops 记录补 OTel 字段和 AIOS 事实。
pub fn enrich(session_id: &str, event: &session::Event, attributes: &mut Map<String, Value>) {
    let fields = trace_fields(session_id, event);
    insert_trace(attributes, &fields);
    let (model_info, call_info) = with_view(session_id, |view| {
        let call = call_id_of(&event.kind).and_then(|id| view.calls.get(id).cloned());
        (view.model.clone(), call)
    });
    let model_names = model_info
        .as_ref()
        .map(|model| (model.connection.clone(), model.model.clone()))
        .or_else(|| message_model(&event.kind));
    match &event.kind {
        session::EventKind::AssistantMessage {
            usage,
            request_at,
            effort,
            ..
        } => {
            attributes.insert("gen_ai.operation.name".to_owned(), json!("chat"));
            if let Some((provider, model)) = &model_names {
                attributes.insert("gen_ai.provider.name".to_owned(), json!(provider));
                attributes.insert("gen_ai.request.model".to_owned(), json!(model));
            }
            // T131.1（OTel）：response.model 只在响应真的给了模型时填。
            if let Some((_, response_model)) = message_model(&event.kind) {
                attributes.insert("gen_ai.response.model".to_owned(), json!(response_model));
            }
            if let Some(request_at) = request_at {
                attributes.insert("aios.request.at".to_owned(), json!(request_at));
                attributes.insert(
                    "aios.request.duration_ms".to_owned(),
                    json!(event.time.saturating_sub(*request_at)),
                );
            }
            if let Some(usage) = usage {
                // T131.1（OTel）：input_tokens 是输入合计，含缓存读/写；缓存两项照旧分列。
                let cache_read = usage.cache_read_input_tokens.unwrap_or(0);
                let cache_write = usage.cache_creation_input_tokens.unwrap_or(0);
                let total_input = usage
                    .input_tokens
                    .map(|input| input + cache_read + cache_write)
                    .or_else(|| {
                        (cache_read + cache_write > 0).then_some(cache_read + cache_write)
                    });
                if let Some(tokens) = total_input {
                    attributes.insert("gen_ai.usage.input_tokens".to_owned(), json!(tokens));
                }
                for (otel, value) in [
                    ("gen_ai.usage.output_tokens", usage.output_tokens),
                    (
                        "gen_ai.usage.cache_read.input_tokens",
                        usage.cache_read_input_tokens,
                    ),
                    (
                        "gen_ai.usage.cache_creation.input_tokens",
                        usage.cache_creation_input_tokens,
                    ),
                ] {
                    if let Some(tokens) = value {
                        attributes.insert(otel.to_owned(), json!(tokens));
                    }
                }
                // T131.1：花费只由内核算（用户单价/目录价在内核），未知不带。
                if let Some((provider, model)) = &model_names {
                    if let Ok(usage_value) = serde_json::to_value(usage) {
                        if let Some(cost) = crate::usage_cost(provider, model, &usage_value) {
                            attributes.insert("aios.cost.usd".to_owned(), json!(cost));
                        }
                    }
                }
            }
            if let Some(effort) = effort {
                attributes.insert("gen_ai.request.reasoning_effort".to_owned(), json!(effort));
            }
        }
        session::EventKind::AssistantAttempt { request_at, .. } => {
            attributes.insert("gen_ai.operation.name".to_owned(), json!("chat"));
            if let Some((provider, model)) = &model_names {
                attributes.insert("gen_ai.provider.name".to_owned(), json!(provider));
                attributes.insert("gen_ai.request.model".to_owned(), json!(model));
            }
            if let Some(request_at) = request_at {
                attributes.insert("aios.request.at".to_owned(), json!(request_at));
                attributes.insert(
                    "aios.request.duration_ms".to_owned(),
                    json!(event.time.saturating_sub(*request_at)),
                );
            }
        }
        session::EventKind::ToolCall {
            call_id,
            name,
            arguments,
            ..
        } => {
            attributes.insert("gen_ai.tool.name".to_owned(), json!(name));
            attributes.insert("gen_ai.tool.call.id".to_owned(), json!(call_id));
            if matches!(name.as_str(), "task_accept" | "task_graph_propose") {
                attributes.insert("gen_ai.transfer.mode".to_owned(), json!("pass_control"));
            }
            if let Some(object) = json_object(arguments) {
                if let Some(path) = first_path(&object) {
                    attributes.insert("file.path".to_owned(), json!(path));
                }
                let paths = all_paths(&object);
                if paths.len() > 1 {
                    attributes.insert("file.paths".to_owned(), json!(paths));
                }
                if let Some(url) = first_url(&object) {
                    attributes.insert("url.full".to_owned(), json!(url));
                }
                if let Some(command) = command_of(name, &object) {
                    attributes.insert("process.command".to_owned(), json!(command));
                    if let Some(executable) = executable_name(&command) {
                        attributes.insert("process.executable.name".to_owned(), json!(executable));
                    }
                }
            }
        }
        session::EventKind::ToolResult { .. } => {
            if let Some((call_id, _, _)) = tool_text(&event.kind) {
                attributes.insert("gen_ai.tool.call.id".to_owned(), json!(call_id));
            }
            if let Some(ref call) = call_info {
                attributes.insert("gen_ai.tool.name".to_owned(), json!(call.name));
                attributes.insert(
                    "gen_ai.tool.call.id".to_owned(),
                    json!(call_id_of(&event.kind).unwrap_or("")),
                );
                attributes.insert(
                    "gen_ai.tool.duration_ms".to_owned(),
                    json!(event.time.saturating_sub(call.started_at)),
                );
                if let Some(object) = json_object(&call.arguments) {
                    if let Some(path) = first_path(&object) {
                        attributes.insert("file.path".to_owned(), json!(path));
                    }
                    let paths = all_paths(&object);
                    if paths.len() > 1 {
                        attributes.insert("file.paths".to_owned(), json!(paths));
                    }
                    if let Some(url) = first_url(&object) {
                        attributes.insert("url.full".to_owned(), json!(url));
                    }
                    if let Some(command) = command_of(&call.name, &object) {
                        attributes.insert("process.command".to_owned(), json!(command));
                        if let Some(executable) = executable_name(&command) {
                            attributes
                                .insert("process.executable.name".to_owned(), json!(executable));
                        }
                    }
                }
            }
            if let Some((_, text, failed)) = tool_text(&event.kind) {
                if call_info.as_ref().is_some_and(|call| call.name == "bash") {
                    let (code, signal) = command_exit(&text, failed);
                    if let Some(code) = code {
                        attributes.insert("process.exit.code".to_owned(), json!(code));
                    }
                    if let Some(signal) = signal {
                        attributes.insert("process.exit.signal".to_owned(), json!(signal));
                    }
                }
            }
        }
        _ => {}
    }
}

fn decision_attributes(session_id: &str, event: &session::Event) -> Map<String, Value> {
    let fields = trace_fields(session_id, event);
    let mut attributes = Map::new();
    insert_trace(&mut attributes, &fields);
    attributes
}

fn decision_record(
    op: &str,
    _session_id: &str,
    event: &session::Event,
    attributes: Map<String, Value>,
    body: Value,
) -> Record {
    let mut record = Record::ops(op, Severity::Info, body);
    record.attributes = attributes;
    record
        .attributes
        .insert("telemetry.op".to_owned(), Value::String(op.to_owned()));
    record.time = event.time;
    record
}

/// 从会话事件导出的 AIOS 判断事件（模型选择、工具表、重试、出错）。
///
/// 设置改动和调度事件由服务在对应入口记（它们不都是会话事件）。
pub fn decision_records(session_id: &str, event: &session::Event) -> Vec<Record> {
    let mut records = Vec::new();
    match &event.kind {
        session::EventKind::SessionModel {
            connection,
            model,
            effort_wanted,
        } => {
            let mut attributes = decision_attributes(session_id, event);
            let source = with_view(session_id, |view| {
                if view.model_events <= 1 {
                    "default"
                } else {
                    "user"
                }
            });
            attributes.insert("aios.model.source".to_owned(), json!(source));
            attributes.insert("aios.model.connection".to_owned(), json!(connection));
            attributes.insert("aios.model.name".to_owned(), json!(model));
            attributes.insert("aios.model.effort".to_owned(), json!(effort_wanted));
            records.push(decision_record(
                "aios.model.select",
                session_id,
                event,
                attributes,
                json!({
                    "cause": "会话里的模型/档选择（用户或恢复时的 durable 选择）",
                    "result": format!("connection={connection} model={model} effort={effort_wanted}")
                }),
            ));
        }
        session::EventKind::ToolRegistry { additions, .. } => {
            let names: Vec<String> = additions.iter().map(|tool| tool.name.clone()).collect();
            let mut attributes = decision_attributes(session_id, event);
            attributes.insert("aios.tools.added".to_owned(), json!(names));
            attributes.insert("aios.tools.addedCount".to_owned(), json!(names.len()));
            records.push(decision_record(
                "aios.tool_table.changed",
                session_id,
                event,
                attributes,
                json!({
                    "cause": "这一步请求的工具表和上一步相比有新工具",
                    "result": format!("新增 {}", names.join(", "))
                }),
            ));
        }
        session::EventKind::LlmRetry {
            retry,
            max_retries,
            provider,
            mode,
            failure,
            ..
        } => {
            let mut attributes = decision_attributes(session_id, event);
            attributes.insert("aios.retry.attempt".to_owned(), json!(retry));
            if let Some(max) = max_retries {
                attributes.insert("aios.retry.max".to_owned(), json!(max));
            }
            attributes.insert("gen_ai.provider.name".to_owned(), json!(provider));
            attributes.insert("aios.retry.mode".to_owned(), json!(mode));
            records.push(decision_record(
                "aios.retry",
                session_id,
                event,
                attributes,
                json!({
                    "cause": serde_json::to_value(failure).unwrap_or(Value::Null),
                    "result": format!("第 {retry} 次重试，provider={provider}")
                }),
            ));
        }
        session::EventKind::ToolResult { error, message, .. } => {
            if let Some(error) = error {
                let mut attributes = decision_attributes(session_id, event);
                attributes.insert("aios.error.where".to_owned(), json!("tool/result"));
                attributes.insert("aios.error.name".to_owned(), json!(error.name));
                attributes.insert("aios.error.code".to_owned(), json!(error.code));
                attributes.insert(
                    "gen_ai.tool.call.id".to_owned(),
                    json!(message.tool_call_id.clone().unwrap_or_default()),
                );
                records.push(decision_record(
                    "aios.error",
                    session_id,
                    event,
                    attributes,
                    json!({
                        "cause": "工具失败",
                        "result": format!("{} ({})", error.name, error.code)
                    }),
                ));
            } else if message.is_error == Some(true) {
                let mut attributes = decision_attributes(session_id, event);
                attributes.insert("aios.error.where".to_owned(), json!("tool/result"));
                attributes.insert(
                    "gen_ai.tool.call.id".to_owned(),
                    json!(message.tool_call_id.clone().unwrap_or_default()),
                );
                records.push(decision_record(
                    "aios.error",
                    session_id,
                    event,
                    attributes,
                    json!({"cause": "工具结果标记为失败", "result": "isError=true"}),
                ));
            }
        }
        session::EventKind::TurnEnd { reason, .. } => {
            if let session::TurnEndReason::Error { error } = reason {
                let mut attributes = decision_attributes(session_id, event);
                attributes.insert("aios.error.where".to_owned(), json!("turn/end"));
                attributes.insert("aios.error.code".to_owned(), json!(error.code));
                records.push(decision_record(
                    "aios.error",
                    session_id,
                    event,
                    attributes,
                    json!({
                        "cause": "一轮以错误收尾",
                        "result": error.message
                    }),
                ));
            }
        }
        session::EventKind::CompactionEnd {
            error: Some(error), ..
        } => {
            let mut attributes = decision_attributes(session_id, event);
            attributes.insert("aios.error.where".to_owned(), json!("compaction/end"));
            records.push(decision_record(
                "aios.error",
                session_id,
                event,
                attributes,
                json!({"cause": "压缩失败", "result": error}),
            ));
        }
        _ => {}
    }
    records
}

/// 服务入口直接记一条判断事件时用：带显式 trace 上下文（没有就留空）。
pub fn ops_event(
    op: &str,
    severity: Severity,
    trace: Option<&TraceFields>,
    attributes: impl IntoIterator<Item = (String, Value)>,
    body: Value,
) -> Record {
    let mut map = Map::new();
    if let Some(fields) = trace {
        insert_trace(&mut map, fields);
    }
    for (key, value) in attributes {
        map.insert(key, value);
    }
    let mut record = Record::ops(op, severity, body);
    for (key, value) in map {
        record.attributes.insert(key, value);
    }
    record.channel = Channel::Ops;
    record
}

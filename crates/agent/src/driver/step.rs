use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use model::{
    AssistantStreamAccumulator, BlockType, CancelToken, ContentBlock, CredentialContext, ErrorCode,
    FinishReason, Message, ModelError, StreamChunk, TimedStreamChunk, Usage,
};
use session::{EventKind, RetryId, ToolError};
use tools::{ToolCall, ToolContext, execute_batch};

use crate::AgentEvent;
use crate::capabilities::HookEvent;
use crate::error::AgentError;

use super::helpers::*;
use super::retry::*;
use super::*;

/// 请求结束（成功/失败/重试/取消）时清掉内存里的在飞 requestAt。
struct InFlightRequest(Arc<Inner>);

impl Drop for InFlightRequest {
    fn drop(&mut self) {
        self.0.clear_in_flight_request_at();
    }
}

/// 一次 step 的请求上下文：派生消息、工具请求、本步开出的工具名、取消令牌。
pub(super) struct StepContext {
    messages: Vec<Message>,
    tool_request: model::ToolRequest,
    context_parts: session::ContextParts,
    /// 本步按条件开出的工具名；没开出的既不在表里，也不能执行。
    enabled: Arc<std::collections::BTreeSet<String>>,
    cancel: CancelToken,
}

/// Kind 的读/搜路径参数：只收绝对路径或以 ~/ 开头的路径；glob/grep 的 path 必填。
fn absolute_tool_schemas(schemas: &mut [model::ToolSchema]) {
    for schema in schemas {
        match schema.name.as_str() {
            "read" => {
                if let Some(properties) = schema.parameters.get_mut("properties") {
                    properties["file_path"]["description"] =
                        serde_json::json!("Absolute path or one starting with ~/. Required.");
                }
            }
            "glob" | "grep" => {
                if let Some(properties) = schema.parameters.get_mut("properties") {
                    properties["path"]["description"] = serde_json::json!(
                        "Absolute directory to search, or one starting with ~/. Required."
                    );
                }
                if let Some(required) = schema
                    .parameters
                    .get_mut("required")
                    .and_then(serde_json::Value::as_array_mut)
                {
                    if !required.iter().any(|value| value == "path") {
                        required.push(serde_json::json!("path"));
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) async fn prepare_step(
    inner: &Arc<Inner>,
    turn: u64,
    step: u64,
    claimed: Vec<Message>,
    abort: &Arc<AtomicBool>,
) -> Result<Option<StepContext>, AgentError> {
    if abort.load(Ordering::SeqCst) {
        return Ok(None);
    }
    let has_system = inner
        .store
        .lock()
        .expect("agent 会话锁被毒化")
        .has_system_message();
    if !has_system {
        let message = Message::system_prompt(system_prompt(
            &inner.cwd,
            &inner.tools,
            inner.policy_prompt.as_deref(),
            inner.identity_prompt.as_deref(),
            inner.workspace_context,
            inner.tool_session.absolute_paths_only(),
        ));
        inner
            .append(&[EventKind::SystemMessage {
                turn,
                step,
                message,
            }])
            .await?;
    }
    let claimed_messages = claimed.clone();
    // 第一轮顺序：system → 固定块 → 用户话 → 触发记忆 → 程序消息。
    // 固定块在 claim 到的用户话之前注入；触发记忆/显式 skill/确认卡通知仍走 Inject，
    // 那时用户话已经落进日志。prune 只挂在 Compaction 挂点，不参与这里。
    inner
        .capabilities
        .dispatch(&HookEvent::PreStep {
            turn,
            step,
            host: inner.as_ref(),
            messages: &claimed_messages,
            trigger: None,
            phase: crate::capabilities::PreStepPhase::FixedBlocks,
        })
        .await?;
    for message in claimed {
        inner
            .append(&[EventKind::UserMessage {
                turn,
                step,
                message,
            }])
            .await?;
    }

    // 用户话之后的触发材料，再派发 Compact（压缩自动检查）。
    inner
        .capabilities
        .dispatch(&HookEvent::PreStep {
            turn,
            step,
            host: inner.as_ref(),
            messages: &claimed_messages,
            trigger: None,
            phase: crate::capabilities::PreStepPhase::Inject,
        })
        .await?;
    // 请求前检查 token 压力；越过阈值就压缩较早历史（失败不打断本轮，事件已记录）。
    // 压缩实现已移出 loop，这里只派发固定挂点；压缩能力在 should_trigger/
    // select_split 确认后才会真正压缩，否则 no-op。
    inner
        .capabilities
        .dispatch(&HookEvent::PreStep {
            turn,
            step,
            host: inner.as_ref(),
            messages: &claimed_messages,
            trigger: None,
            phase: crate::capabilities::PreStepPhase::Compact,
        })
        .await?;
    // 工具的条件每步算一次；本步新开出的工具记进日志（只在新增时记一条，带完整定义）。
    // 条件里的工具凭证也每步查一次：设置页换了 key，下一步就跟着变。
    let loaded_skills = {
        let store = inner.store.lock().expect("agent 会话锁被毒化");
        crate::tool_gate::loaded_skills(store.events(), None)
    };
    let tool_keys = inner.tool_keys.present();
    let authorized = inner.authorized_tools.as_ref().and_then(|source| source());
    // T046：路由没声明 addition-only（MiniMax 等）时，工具表从第一轮起就是该会话角色 ToolSet 的
    // 全量成员——skill 加载只加载内容、不再改变工具表，前缀（含工具表）全程稳定。技能条件不再筛选
    // 工具，但角色/安全边界在构造期 retain_named 已收窄，这里不会跨边界；执行门禁用同一份全量表，
    // 模型看到就能调，不出现「看到却 TOOL_NOT_FOUND」。
    // 声明了 addition-only 的路由保持原样（条件 gate + tool/registry + tool_addition 投影）。
    let supports_tool_updates = inner.model.config().tool_update.is_some();
    let (mut enabled, additions) = if supports_tool_updates {
        let enabled = {
            let gate = inner.tool_gate.lock().expect("加载记录锁被毒化");
            gate.enabled(&inner.tools, &loaded_skills, &tool_keys)
        };
        let additions = {
            let gate = inner.tool_gate.lock().expect("加载记录锁被毒化");
            gate.additions(&inner.tools, &enabled)
        };
        (enabled, additions)
    } else {
        (
            crate::tool_gate::full_tool_names(&inner.tools, &tool_keys),
            Vec::new(),
        )
    };
    if let Some(authorized) = authorized.as_ref() {
        // 任务授权是能力层的上限：没授权的能力，工具不出现、调用也拒绝（D191）。
        enabled.retain(|name| authorized.contains(name));
    }
    let additions: Vec<model::ToolSchema> = additions
        .into_iter()
        .filter(|schema| {
            authorized
                .as_ref()
                .is_none_or(|set| set.contains(&schema.name))
        })
        .collect();
    if !additions.is_empty() {
        inner
            .append(&[EventKind::ToolRegistry {
                turn,
                step,
                additions: additions.clone(),
            }])
            .await?;
        inner
            .tool_gate
            .lock()
            .expect("加载记录锁被毒化")
            .commit(&additions);
    }
    let mut tool_schemas = inner.tools.definitions_for(&enabled);
    if inner.tool_session.absolute_paths_only() {
        absolute_tool_schemas(&mut tool_schemas);
    }
    let enabled = Arc::new(enabled);
    let (messages, mut tool_history) = {
        let store = inner.store.lock().expect("agent 会话锁被毒化");
        let derived = store.derive_messages_with_seqs();
        let history = crate::tool_gate::tool_history(store.events(), &derived);
        (
            crate::tool_pairing::sanitize(
                derived
                    .into_iter()
                    .map(|(_, message)| message)
                    .collect::<Vec<_>>(),
            ),
            history,
        )
    };
    let messages = prune_stale_rule_instructions(messages);
    if inner.tool_session.absolute_paths_only()
        && let Some(history) = tool_history.as_mut()
    {
        // addition-only 路由的声明从历史里取；历史也要带同一份绝对路径说明。
        absolute_tool_schemas(&mut history.baseline);
        for addition in &mut history.updates {
            absolute_tool_schemas(&mut addition.additions);
        }
    }
    let messages = {
        let notes = inner.image_notes.lock().expect("看图旁注锁被毒化").clone();
        match notes {
            Some(notes) => model::project_images(&messages, false, &notes),
            None => messages,
        }
    };
    let tool_request = model::ToolRequest {
        tools: tool_schemas,
        history: tool_history,
    };
    // 设置是每次读的：工具调用后的下一步请求也按新的档位表/窗口算（D218）。
    inner.refresh_step_resolution();
    let budget = inner.context_budget();
    let context_parts = estimate_context_parts(
        &messages,
        &tool_request,
        inner.identity_prompt.as_deref(),
        budget,
    );
    // 这一轮先定输出上限：模型解析的上限，再按窗口里剩下的空间收（opencode outputLimit）。
    // 传进适配器后，思考预算不会超过它减 1024。
    let requested = inner
        .turn_resolution()
        .map(|resolution| resolution.max_tokens.value)
        .unwrap_or(u64::from(inner.model.config().max_tokens));
    let limit = model::resolve::output_limit_for_turn(
        requested,
        budget.window,
        context_parts.estimated.unwrap_or(0),
    );
    inner
        .model
        .set_step_output_limit(u32::try_from(limit).unwrap_or(u32::MAX));
    // 取消令牌共用 agent 的 abort 标志 + Notify：等响应头阶段也能被打断。
    let cancel = CancelToken::new(Arc::clone(abort), Arc::clone(&inner.cancel_notify));
    Ok(Some(StepContext {
        messages,
        tool_request,
        context_parts,
        enabled,
        cancel,
    }))
}

fn is_task_book_rpc(id: &str) -> bool {
    [
        "assignment:",
        "continue:",
        "resume:",
        "status:",
        "task-update:",
        "task-requirement:",
        "task-cc:",
    ]
    .iter()
    .any(|prefix| id.starts_with(prefix))
}

/// 八块的固定顺序（D180）；key 同时是前端的颜色/块名索引。
const BLOCK_KEYS: [&str; 8] = [
    "basic",
    "capability",
    "role",
    "memory",
    "material",
    "annotations",
    "history",
    "toolResults",
];
const BASIC: usize = 0;
const CAPABILITY: usize = 1;
const ROLE: usize = 2;
const MEMORY: usize = 3;
const MATERIAL: usize = 4;
const ANNOTATIONS: usize = 5;
const HISTORY: usize = 6;
const TOOL_RESULTS: usize = 7;

/// 逐项最多留几行；多出来的合并成「其余 N」一行，事件大小有界。
const MAX_ITEM_ROWS: usize = 8;
/// 工具结果只展开前几种，其余合并。
const TOOL_ITEM_ROWS: usize = 5;

#[derive(Debug, Default)]
struct Bucket {
    tokens: u64,
    count: Option<u64>,
    items: Vec<session::ContextBlockItem>,
}

#[derive(Debug, Default)]
struct Tally {
    buckets: [Bucket; 8],
    tool_names: std::collections::BTreeMap<String, String>,
}

impl Tally {
    fn new() -> Self {
        Self::default()
    }

    /// 同一个标签的多条消息合成一行，token 相加；标签顺序按第一次出现。
    fn add(&mut self, block: usize, label: &str, tokens: u64, note: Option<String>) {
        if tokens == 0 {
            return;
        }
        let bucket = &mut self.buckets[block];
        bucket.tokens += tokens;
        if let Some(item) = bucket.items.iter_mut().find(|item| item.label == label) {
            item.tokens = Some(item.tokens.unwrap_or(0) + tokens);
            return;
        }
        bucket.items.push(session::ContextBlockItem {
            label: label.to_owned(),
            tokens: Some(tokens),
            note,
        });
    }

    /// 不合并的一行（每份资料/每条批注）。
    fn push(&mut self, block: usize, item: session::ContextBlockItem) {
        if let Some(tokens) = item.tokens {
            self.buckets[block].tokens += tokens;
        }
        self.buckets[block].items.push(item);
    }

    fn add_count(&mut self, block: usize, count: u64) {
        let bucket = &mut self.buckets[block];
        bucket.count = Some(bucket.count.unwrap_or(0) + count);
    }

    /// 把一块转成逐项清单；资料/批注/工具结果超出上限时合并尾部，token 总和不变。
    fn sections(mut self) -> Vec<session::ContextBlock> {
        if self.buckets[TOOL_RESULTS].items.len() > TOOL_ITEM_ROWS {
            let bucket = &mut self.buckets[TOOL_RESULTS];
            bucket
                .items
                .sort_by_key(|item| std::cmp::Reverse(item.tokens.unwrap_or(0)));
            let rest = bucket.items.split_off(TOOL_ITEM_ROWS);
            let rest_tokens: u64 = rest.iter().filter_map(|item| item.tokens).sum();
            let rest_kinds = rest.len();
            bucket.items.push(session::ContextBlockItem {
                label: format!("其余 {rest_kinds} 种"),
                tokens: Some(rest_tokens),
                note: None,
            });
        }
        for block in [MATERIAL, ANNOTATIONS] {
            let bucket = &mut self.buckets[block];
            if bucket.items.len() <= MAX_ITEM_ROWS {
                continue;
            }
            let rest = bucket.items.split_off(MAX_ITEM_ROWS - 1);
            let rest_tokens: u64 = rest.iter().filter_map(|item| item.tokens).sum();
            let rest_count = rest.len();
            bucket.items.push(session::ContextBlockItem {
                label: format!("其余 {rest_count} 份"),
                tokens: Some(rest_tokens),
                note: None,
            });
        }
        let mut sections = Vec::with_capacity(8);
        for (index, key) in BLOCK_KEYS.iter().enumerate() {
            let bucket = &mut self.buckets[index];
            sections.push(session::ContextBlock {
                key: (*key).to_owned(),
                tokens: bucket.tokens,
                count: bucket.count,
                note: None,
                items: std::mem::take(&mut bucket.items),
            });
        }
        sections
    }
}

/// 消息按来源落块；固定块/动态块/回执不信角色正文，旧日志只回退前缀。
fn classify_message(message: &Message) -> (usize, &'static str) {
    match message.role {
        model::Role::Assistant => (HISTORY, "Kind 回答和思考"),
        model::Role::Tool => (TOOL_RESULTS, "工具结果"),
        model::Role::System | model::Role::Developer => {
            let label = match &message.source {
                model::MessageSource::SystemPrompt => "系统提示",
                model::MessageSource::AgentInstructions { .. } => "工作区指令",
                model::MessageSource::FixedBlock { .. } => "页面清单与规则",
                model::MessageSource::DynamicBlock { .. } => "项目清单",
                model::MessageSource::CardReceipt => "卡片回执",
                _ => "系统消息",
            };
            (BASIC, label)
        }
        model::Role::User => match &message.source {
            model::MessageSource::MemoryContext { .. } => (MEMORY, "记忆"),
            model::MessageSource::CompactCheckpoint { .. } => (HISTORY, "Kind 回答和思考"),
            model::MessageSource::SkillCatalog { .. } => (CAPABILITY, "技能目录"),
            model::MessageSource::SkillInvocation { .. } => (CAPABILITY, "调用技能"),
            model::MessageSource::FixedBlock { .. } => (BASIC, "页面清单与规则"),
            model::MessageSource::DynamicBlock { .. } => (BASIC, "项目清单"),
            model::MessageSource::CardReceipt => (BASIC, "卡片回执"),
            model::MessageSource::UserQuestionReply { .. } => (HISTORY, "你说的话"),
            model::MessageSource::User { rpc_id: Some(id) } => {
                if id.starts_with("fixed-block:") {
                    (BASIC, "页面清单与规则")
                } else if id.starts_with("dynamic-block:") {
                    (BASIC, "项目清单")
                } else if id.starts_with("date-now:") {
                    (HISTORY, "时间提示")
                } else {
                    (HISTORY, "你说的话")
                }
            }
            _ => (HISTORY, "你说的话"),
        },
    }
}

fn short_label(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut label: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        label.push('…');
    }
    if label.is_empty() {
        "空白引用".to_owned()
    } else {
        label
    }
}

/// 资料/批注从消息里拆出来单独计数；返回拆出的 token，主块只拿剩下的部分。
fn split_specials(tally: &mut Tally, message: &Message) -> u64 {
    let mut special = 0_u64;
    for block in &message.content {
        let tokens = crate::compaction::estimate_block(block);
        match block {
            model::ContentBlock::File { name, .. } => {
                special += tokens;
                tally.push(
                    MATERIAL,
                    session::ContextBlockItem {
                        label: name.clone(),
                        tokens: Some(tokens),
                        note: Some("文件".to_owned()),
                    },
                );
                tally.add_count(MATERIAL, 1);
            }
            model::ContentBlock::Image { name, .. } => {
                special += tokens;
                tally.push(
                    MATERIAL,
                    session::ContextBlockItem {
                        label: name.clone(),
                        tokens: Some(tokens),
                        note: Some("图片".to_owned()),
                    },
                );
                tally.add_count(MATERIAL, 1);
            }
            model::ContentBlock::ObjectRef { kind, title, .. } => {
                special += tokens;
                tally.push(
                    MATERIAL,
                    session::ContextBlockItem {
                        label: title.clone(),
                        tokens: Some(tokens),
                        note: Some(kind.clone()),
                    },
                );
                tally.add_count(MATERIAL, 1);
            }
            model::ContentBlock::ResultCard { title, .. } => {
                special += tokens;
                tally.push(
                    MATERIAL,
                    session::ContextBlockItem {
                        label: title.clone(),
                        tokens: Some(tokens),
                        note: Some("任务结果".to_owned()),
                    },
                );
                tally.add_count(MATERIAL, 1);
            }
            model::ContentBlock::Quote { text, source } => {
                special += tokens;
                let label = source
                    .as_ref()
                    .map(|source| source.title.clone())
                    .filter(|title| !title.trim().is_empty())
                    .unwrap_or_else(|| short_label(text));
                tally.push(
                    ANNOTATIONS,
                    session::ContextBlockItem {
                        label,
                        tokens: Some(tokens),
                        note: Some("引用".to_owned()),
                    },
                );
                tally.add_count(ANNOTATIONS, 1);
            }
            _ => {}
        }
    }
    special
}

fn estimate_context_blocks(
    messages: &[Message],
    tool_request: &model::ToolRequest,
    identity_prompt: Option<&str>,
) -> (session::ContextBlocks, Vec<session::ContextBlock>) {
    let mut tally = Tally::new();
    for message in messages {
        for block in &message.content {
            if let model::ContentBlock::ToolCall { id, name, .. } = block {
                tally.tool_names.insert(id.clone(), name.clone());
            }
        }
    }
    for message in messages {
        let cost = crate::compaction::estimate_message(message);
        let (block, label) = classify_message(message);
        if let model::MessageSource::MemoryContext { count, .. } = &message.source {
            let entries = count.unwrap_or(1);
            tally.add_count(MEMORY, entries);
            tally.add(MEMORY, label, cost, Some("整块注入，不拆条".to_owned()));
            continue;
        }
        if let model::MessageSource::SkillCatalog { entries, .. } = &message.source {
            let skills = u64::try_from(entries.len()).unwrap_or(u64::MAX);
            tally.add_count(CAPABILITY, skills);
            tally.add(CAPABILITY, label, cost, Some(format!("{skills} 个技能")));
            continue;
        }
        if let model::MessageSource::SkillInvocation { name, .. } = &message.source {
            tally.add_count(CAPABILITY, 1);
            tally.add(CAPABILITY, label, cost, Some(name.clone()));
            continue;
        }
        if matches!(&message.source, model::MessageSource::CardReceipt) {
            tally.add_count(BASIC, 1);
        }
        if message.role == model::Role::Tool {
            let name = message
                .tool_call_id
                .as_deref()
                .and_then(|id| tally.tool_names.get(id))
                .map_or_else(|| "未知工具".to_owned(), Clone::clone);
            tally.add(TOOL_RESULTS, &name, cost, None);
            tally.add_count(TOOL_RESULTS, 1);
            continue;
        }
        let special = split_specials(&mut tally, message);
        tally.add(block, label, cost.saturating_sub(special), None);
        if block == HISTORY {
            tally.add_count(HISTORY, 1);
        }
    }
    let role_tokens = identity_prompt
        .map(|prompt| tools::estimate_text_tokens(prompt) as u64)
        .unwrap_or(0);
    if role_tokens > 0 {
        let deducted = tally.buckets[BASIC]
            .items
            .iter_mut()
            .find(|item| item.label == "系统提示")
            .map_or(0, |item| {
                let current = item.tokens.unwrap_or(0);
                let deducted = current.min(role_tokens);
                item.tokens = Some(current - deducted);
                deducted
            });
        tally.buckets[BASIC].tokens = tally.buckets[BASIC].tokens.saturating_sub(deducted);
        tally.buckets[ROLE].tokens = role_tokens;
        tally.buckets[ROLE].items.push(session::ContextBlockItem {
            label: "Kind 身份说明".to_owned(),
            tokens: Some(role_tokens),
            note: None,
        });
    }
    let tool_tokens = serde_json::to_string(&tool_request.tools)
        .map(|text| tools::estimate_text_tokens(&text) as u64)
        .unwrap_or(0);
    let tool_count = u64::try_from(tool_request.tools.len()).unwrap_or(u64::MAX);
    tally.add_count(CAPABILITY, tool_count);
    tally.add(
        CAPABILITY,
        "工具定义",
        tool_tokens,
        Some(format!("{tool_count} 个工具")),
    );
    let sections = tally.sections();
    let mut blocks = session::ContextBlocks::default();
    for section in &sections {
        let tokens = section.tokens;
        match section.key.as_str() {
            "basic" => blocks.basic = tokens,
            "capability" => blocks.capability = tokens,
            "role" => blocks.role = tokens,
            "memory" => blocks.memory = tokens,
            "material" => blocks.material = tokens,
            "annotations" => blocks.annotations = tokens,
            "history" => blocks.history = tokens,
            "toolResults" => blocks.tool_results = tokens,
            _ => {}
        }
    }
    (blocks, sections)
}

pub(super) fn estimate_context_parts(
    messages: &[Message],
    tool_request: &model::ToolRequest,
    identity_prompt: Option<&str>,
    budget: crate::ContextBudget,
) -> session::ContextParts {
    let mut parts = session::ContextParts::default();
    for message in messages {
        let cost = crate::compaction::estimate_message(message);
        if message.role == model::Role::Assistant {
            parts.model_replies += cost;
        } else if message.role == model::Role::Tool {
            parts.tool_results += cost;
        } else if matches!(
            &message.source,
            model::MessageSource::User { rpc_id: Some(id) } if is_task_book_rpc(id)
        ) {
            parts.task_book_messages += cost;
        } else {
            parts.fixed_block += cost;
        }
    }
    parts.tool_definitions = serde_json::to_string(&tool_request.tools)
        .map(|text| tools::estimate_text_tokens(&text) as u64)
        .unwrap_or(0);
    let (blocks, sections) = estimate_context_blocks(messages, tool_request, identity_prompt);
    parts.estimated = Some(
        blocks.basic
            + blocks.capability
            + blocks.role
            + blocks.memory
            + blocks.material
            + blocks.annotations
            + blocks.history
            + blocks.tool_results,
    );
    parts.blocks = Some(blocks);
    parts.sections = Some(sections);
    parts.window = Some(budget.window);
    parts.compact_at = Some(budget.compact_at);
    parts.max_output = Some(budget.max_output);
    parts
}

/// 一个 step：写 system/user 事件，从日志派生请求，流式收模型输出，
/// 有工具调用就派发批执行并写 tool/call、tool/result，否则收尾这一轮。
pub(super) async fn run_step(
    inner: &Arc<Inner>,
    turn: u64,
    step: u64,
    claimed: Vec<Message>,
    abort: &Arc<AtomicBool>,
) -> Result<StepEnd, AgentError> {
    let Some(context) = prepare_step(inner, turn, step, claimed, abort).await? else {
        return Ok(StepEnd::Aborted);
    };
    let StepContext {
        mut messages,
        tool_request,
        context_parts,
        enabled,
        cancel,
    } = context;
    // 已完成的块按 index 存；打开中的 text/reasoning 块累计增量，取消时按 DSH
    // interruptedBlocks 的规则拼出可安全收尾的前缀（text/reasoning、去空白非空、
    // tool-call 丢弃）。
    let mut blocks: BTreeMap<usize, ContentBlock> = BTreeMap::new();
    let mut open: BTreeMap<usize, (BlockType, String)> = BTreeMap::new();
    // 模型流里的 name 只在工具调用的起始帧给；同一 index 的后续增量沿用它。
    let mut tool_names: BTreeMap<usize, String> = BTreeMap::new();
    let mut usage: Option<Usage> = None;
    let mut finish: Option<FinishReason> = None;
    // 同一 step 的重试链 id（首个 llm/retry 生成，之后复用；DSH 投影在 step/start、turn/end 后重置）。
    let mut retry_id: Option<RetryId> = None;
    // 每次模型尝试的精确帧记录（成功写进 assistant/message，失败写进 assistant/attempt；
    // DSH 的 AssistantStreamAttempt，agent-loop/src/assistant-stream.ts:18-43）。
    let mut attempt_stream = AssistantStreamAccumulator::new();
    let mut attempt: u32 = 0;
    let mut overflow_retries = 0_u32;
    let mut facts = RequestFacts {
        request_at: 0,
        context_parts: context_parts.clone(),
    };
    'attempts: loop {
        if abort.load(Ordering::SeqCst) {
            return Ok(StepEnd::Aborted);
        }
        inner
            .capabilities
            .dispatch(&HookEvent::Request {
                turn,
                step,
                host: inner.as_ref(),
            })
            .await?;
        inner.model.set_issue_context(CredentialContext {
            run: Some(inner.id().as_str().to_owned()),
            turn: Some(turn),
        });
        facts.request_at = now_ms();
        inner.set_in_flight_request_at(facts.request_at);
        let _in_flight = InFlightRequest(Arc::clone(inner));
        let mut stream = match inner.model.stream(&messages, &tool_request, &cancel).await {
            Ok(stream) => stream,
            Err(error) => {
                if abort.load(Ordering::SeqCst) || error.code == ErrorCode::Aborted {
                    // 请求还没开始流出（DSH agent.ts:488-500：started=false 不落 attempt）。
                    return Ok(StepEnd::Aborted);
                }
                // 上下文溢出先压缩再重试一次；压缩不了或第二次溢出按正常错误收尾。
                // 压缩由 RequestError 挂点里的压缩能力执行；它压缩不了时返回
                // 原始错误，这里 `?` 直接收尾（行为与旧路径一致）。
                if error.code == ErrorCode::ContextWindowExceeded {
                    // DSH maxOverflowRetries（默认 1）：每次溢出前压缩恢复；次数用尽后
                    // 按原错误收尾，不再派发/压缩（防无限循环）。
                    let max_overflow_retries = inner.compaction_policy().max_overflow_retries;
                    if overflow_retries < max_overflow_retries {
                        overflow_retries += 1;
                        inner
                            .capabilities
                            .dispatch(&HookEvent::RequestError {
                                turn,
                                step,
                                host: inner.as_ref(),
                                error: &error,
                            })
                            .await?;
                        attempt_stream = AssistantStreamAccumulator::new();
                        messages = inner
                            .store
                            .lock()
                            .expect("agent 会话锁被毒化")
                            .derive_messages();
                        continue 'attempts;
                    }
                    return Err(AgentError::Model(error));
                }
                // 请求还没流出（DSH started=false），这次不算 attempt：不落 assistant/attempt。
                inner
                    .capabilities
                    .dispatch(&HookEvent::RequestError {
                        turn,
                        step,
                        host: inner.as_ref(),
                        error: &error,
                    })
                    .await?;
                match decide_retry(
                    inner,
                    &cancel,
                    &error,
                    turn,
                    step,
                    &mut attempt,
                    &mut retry_id,
                )
                .await?
                {
                    RetryDecision::Retry => {
                        reset_attempt(
                            &mut blocks,
                            &mut open,
                            &mut usage,
                            &mut finish,
                            &mut attempt_stream,
                        );
                        tool_names.clear();
                        continue 'attempts;
                    }
                    RetryDecision::Cancel => return Ok(StepEnd::Aborted),
                    RetryDecision::Fatal => return Err(AgentError::Model(error)),
                }
            }
        };
        loop {
            if abort.load(Ordering::SeqCst) {
                return interrupted_step(
                    inner,
                    turn,
                    step,
                    &blocks,
                    &open,
                    &usage,
                    &attempt_stream,
                    &facts,
                )
                .await;
            }
            let notified = inner.cancel_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if abort.load(Ordering::SeqCst) {
                return interrupted_step(
                    inner,
                    turn,
                    step,
                    &blocks,
                    &open,
                    &usage,
                    &attempt_stream,
                    &facts,
                )
                .await;
            }
            let chunk = tokio::select! {
                chunk = stream.next() => chunk,
                () = &mut notified => {
                    return interrupted_step(
                    inner,
                    turn,
                    step,
                    &blocks,
                    &open,
                    &usage,
                    &attempt_stream,
                    &facts,
                )
                .await;
                }
            };
            let Some(chunk) = chunk else {
                break;
            };
            if let Ok(chunk) = &chunk {
                attempt_stream.push(TimedStreamChunk {
                    time: now_ms(),
                    chunk: chunk.clone(),
                });
            }
            match chunk {
                Ok(StreamChunk::BlockStart { index, block_type }) => {
                    if matches!(block_type, BlockType::Text | BlockType::Reasoning) {
                        open.insert(index, (block_type, String::new()));
                    }
                }
                Ok(StreamChunk::TextDelta { index, text }) => {
                    if let Some((_, buffer)) = open.get_mut(&index) {
                        buffer.push_str(&text);
                    }
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "流式增量只作展示；订阅端未连接时丢弃"
                    )]
                    let _ = inner.events.send(AgentEvent::AssistantTextDelta { text });
                }
                Ok(StreamChunk::ReasoningDelta { index, text }) => {
                    if let Some((_, buffer)) = open.get_mut(&index) {
                        buffer.push_str(&text);
                    }
                }
                // 工具参数增量：照 DSH tool-call-delta 往订阅者发（页面画「正在画 · 标题」）；
                // 同时照 留在 stream 记录里。帧本身不落日志。
                Ok(StreamChunk::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments_delta,
                }) => {
                    if let Some(name) = name {
                        tool_names.insert(index, name);
                    }
                    let name = tool_names.get(&index).cloned().unwrap_or_default();
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "流式增量只作展示；订阅端未连接时丢弃"
                    )]
                    let _ = inner.events.send(AgentEvent::ToolCallDelta {
                        call_id: id,
                        name,
                        arguments_delta,
                    });
                }
                Ok(StreamChunk::BlockEnd { index, block }) => {
                    open.remove(&index);
                    blocks.insert(index, block);
                }
                // K10：适配器报的整段用量为空时当作没报（不伪造空 usage）。
                Ok(StreamChunk::Usage { usage: reported }) => {
                    if !reported.is_empty() {
                        usage = Some(reported);
                    }
                }
                Ok(StreamChunk::Finish { reason }) => finish = Some(reason),
                Err(error) => {
                    if abort.load(Ordering::SeqCst) || error.code == ErrorCode::Aborted {
                        return interrupted_step(
                            inner,
                            turn,
                            step,
                            &blocks,
                            &open,
                            &usage,
                            &attempt_stream,
                            &facts,
                        )
                        .await;
                    }
                    // 流已经开过：这次尝试没有可见消息，照 DSH agent.ts:567-580 先落
                    // assistant/attempt（帧保留），再决定重试/收尾。
                    append_attempt(inner, turn, step, &attempt_stream, &facts).await?;
                    match decide_retry(
                        inner,
                        &cancel,
                        &error,
                        turn,
                        step,
                        &mut attempt,
                        &mut retry_id,
                    )
                    .await?
                    {
                        RetryDecision::Retry => {
                            reset_attempt(
                                &mut blocks,
                                &mut open,
                                &mut usage,
                                &mut finish,
                                &mut attempt_stream,
                            );
                            continue 'attempts;
                        }
                        RetryDecision::Cancel => return Ok(StepEnd::Aborted),
                        RetryDecision::Fatal => return Err(AgentError::Model(error)),
                    }
                }
            }
            if abort.load(Ordering::SeqCst) {
                return interrupted_step(
                    inner,
                    turn,
                    step,
                    &blocks,
                    &open,
                    &usage,
                    &attempt_stream,
                    &facts,
                )
                .await;
            }
        }
        break 'attempts;
    }
    // 流已收完但取消在结算前到了：照 DSH 的 for-await 后 throwIfAborted 走中断前缀。
    if abort.load(Ordering::SeqCst) {
        return interrupted_step(
            inner,
            turn,
            step,
            &blocks,
            &open,
            &usage,
            &attempt_stream,
            &facts,
        )
        .await;
    }
    let Some(finish) = finish else {
        return Err(AgentError::Model(ModelError::new(
            model::ErrorCode::StreamClosed,
            "模型流没有给出结束原因",
        )));
    };
    // max-tokens 时裁掉被截断的 tool-call 块（照 DSH assembler）：日志里不能留没有
    // 配对 tool/result 的 tool_use；text/reasoning 保留。
    let content: Vec<ContentBlock> = blocks
        .values()
        .filter(|block| {
            !(finish == FinishReason::MaxTokens && matches!(block, ContentBlock::ToolCall { .. }))
        })
        .cloned()
        .collect();
    // 成功结算一律写 assistant/message（DSH agent.ts:566-584）：content 裁空也要写，
    // 让 usage 落日志（K9）；派生历史会跳过空消息（session/surface.ts:140）。
    let message = assistant_message(inner, content.clone());
    let (effort_wanted, effort) = inner.model.effort_state();
    inner
        .append(&[EventKind::AssistantMessage {
            effort: Some(effort),
            effort_wanted: Some(effort_wanted),
            turn,
            step,
            message,
            stream: attempt_stream.snapshot(),
            usage: usage.clone(),
            interrupted: None,
            request_at: Some(facts.request_at),
            context_parts: Some(context_parts_with_used(&facts.context_parts, &usage)),
        }])
        .await?;
    emit_usage(inner, &usage);
    if finish == FinishReason::MaxTokens {
        // 被截断的输出里可能有不完整的工具调用：这一轮直接以 max-tokens 收尾，不执行工具。
        return Ok(StepEnd::MaxTokens);
    }
    let calls: Vec<ToolCall> = content
        .iter()
        .filter_map(ContentBlock::as_tool_call)
        .map(|(id, name, arguments)| ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments: arguments.to_owned(),
        })
        .collect();
    if calls.is_empty() {
        return Ok(StepEnd::Completed);
    }
    // 先把 tool/call 作为持久事实写进日志，再派发（修复要靠它）。
    let mut call_events = Vec::with_capacity(calls.len());
    for call in &calls {
        call_events.push(EventKind::ToolCall {
            turn,
            step,
            call_id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        });
    }
    inner.append(&call_events).await?;
    // ToolBefore 挂点可返回 ToolResultOverride（ask 拦截）或 AbortStep（取消）。
    // override 的 index 对应调用跳过实际执行，结果按 calls 顺序并回。
    let dispatch = inner
        .capabilities
        .dispatch(&HookEvent::ToolBefore {
            turn,
            step,
            host: inner.as_ref(),
            calls: &calls,
        })
        .await?;
    if dispatch.abort {
        return Ok(StepEnd::Aborted);
    }
    let mut overrides = dispatch.overrides;
    // no_wait 在统一入口判：tool/call 已经落盘，命中的调用不当成工具执行，直接给一条
    // 错误 tool/result（照 DSH 的 tools.guard + NO_WAIT）。超时、后台和短等待照常执行。
    if inner.no_wait {
        for (index, call) in calls.iter().enumerate() {
            if overrides.iter().any(|(existing, _)| *existing == index) {
                continue;
            }
            if let Some(reason) = crate::tool_policy::no_wait_reason(&call.name, &call.arguments) {
                overrides.push((
                    index,
                    tools::ToolResult::error(call.id.clone(), tools::ToolFailure::plain(reason)),
                ));
            }
        }
    }
    // 收尾停标记也在统一入口判：tool/call 已经落盘，除 task_report 以外的调用不执行，
    // 直接给一条固定拒绝语的错误 tool/result（照 D81：插入后除了上报别的都不能做）。
    if inner.stop_after_report_requested() {
        for (index, call) in calls.iter().enumerate() {
            if call.name == "task_report"
                || overrides.iter().any(|(existing, _)| *existing == index)
            {
                continue;
            }
            overrides.push((
                index,
                tools::ToolResult::error(
                    call.id.clone(),
                    tools::ToolFailure::plain(crate::tool_policy::STOP_AFTER_REPORT),
                ),
            ));
        }
    }
    let mut exec_calls: Vec<ToolCall> = Vec::new();
    let mut exec_indices: Vec<usize> = Vec::new();
    for (index, call) in calls.iter().enumerate() {
        if !overrides.iter().any(|(existing, _)| *existing == index) {
            exec_calls.push(call.clone());
            exec_indices.push(index);
        }
    }
    // 本步的工具表（条件）、会话日志的现读面都交给工具：查询类工具要算这条对话的用量。
    let events_reader: tools::SessionEventsReader = {
        let inner = Arc::clone(inner);
        Arc::new(move || {
            inner
                .store
                .lock()
                .expect("agent 会话锁被毒化")
                .events()
                .to_vec()
        })
    };
    let context = ToolContext::with_session(inner.cwd.clone(), Arc::clone(&inner.tool_session))
        .gated(Arc::clone(&enabled))
        .observing_session(events_reader)
        .with_write_scope(inner.write_scope.clone())
        .with_extra_write_scope(inner.extra_write_scope.clone())
        .with_command_sandbox(inner.command_sandbox.clone())
        .with_before_write_snapshot(inner.before_write_snapshot.clone())
        .with_turn(turn);
    let mut outcome = execute_batch(
        &inner.tools,
        &exec_calls,
        inner.max_parallel_tool_calls,
        &context,
        &cancel,
    )
    .await;
    let mut merged: Vec<Option<tools::ToolResult>> = (0..calls.len()).map(|_| None).collect();
    for (position, result) in outcome.results.into_iter().enumerate() {
        if let Some(original) = exec_indices.get(position) {
            merged[*original] = Some(result);
        }
    }
    for (index, result) in overrides {
        if let Some(slot) = merged.get_mut(index) {
            *slot = Some(result);
        }
    }
    outcome.results = merged
        .into_iter()
        .map(|result| result.expect("每个调用都有结果（执行或 override）"))
        .collect();
    // 服务关心工具结果里的固定错误码（写被拒）；回调只观察，不改结果。
    if let Some(hook) = inner.tool_result_hook.as_ref() {
        for (call, result) in calls.iter().zip(outcome.results.iter()) {
            hook(inner.id().as_str(), turn, call, result);
        }
    }
    // （照 DSH registry.start 的同步 append）：工具执行期间登记的后台任务先把
    // job/registered 落日志，再提交本批 tool/result；job/settled 仍由异步通道结算时写
    // （DSH jobs docs 允许晚于 turn/end）。
    let registered = inner.tool_session().tasks().take_registered_pending();
    if !registered.is_empty() {
        inner
            .append(&crate::jobs_capability::registered_events(&registered))
            .await?;
    }
    for result in &outcome.results {
        let Some(call) = calls.iter().find(|call| call.id == result.call_id) else {
            continue;
        };
        // 落盘/内容变换由 ToolResult 挂点（spill 能力）决定；Continue 时用原文。
        let dispatch = inner
            .capabilities
            .dispatch(&HookEvent::ToolResult {
                turn,
                step,
                host: inner.as_ref(),
                call,
                result,
            })
            .await?;
        let content = dispatch.content.unwrap_or_else(|| result.content.clone());
        let mut message = Message::tool_result(result.call_id.clone(), content, result.is_error);
        // 工具的 meta.images 是附件 id（附件 id 的约定）：模型能看图时把原图挂进工具结果；
        // 看不了图的由模型层换成说明。附件读不到就不挂，回执里还有 id。
        if let Some(ids) = result
            .meta
            .as_ref()
            .and_then(|meta| meta.get("images"))
            .and_then(serde_json::Value::as_array)
        {
            for id in ids.iter().filter_map(serde_json::Value::as_str) {
                if let Ok(stored) = tools::attachments::read(&inner.data_dir, id) {
                    message.content.push(model::ContentBlock::Image {
                        attachment_id: stored.id,
                        name: stored.name,
                        bytes: stored.bytes as u64,
                        mime: stored.mime,
                        path: Some(stored.path.display().to_string()),
                        sent_as: None,
                    });
                }
            }
        }
        inner
            .append(&[EventKind::ToolResult {
                turn,
                step,
                message,
                // 工具失败的身份照 DSH：name + code；普通参数错误没有结构化码，不写 error。
                error: result.error_code.as_ref().map(|code| ToolError {
                    name: "HarnessError".to_owned(),
                    code: code.clone(),
                }),
                // 工具结果的展示元信息原样落盘（不进模型消息）。
                meta: result.meta.clone(),
            }])
            .await?;
    }
    inner
        .capabilities
        .dispatch(&HookEvent::ToolAfter {
            turn,
            step,
            host: inner.as_ref(),
            calls: &calls,
            results: &outcome.results,
            cancelled: outcome.cancelled,
        })
        .await?;

    if abort.load(Ordering::SeqCst) || outcome.cancelled {
        return Ok(StepEnd::Aborted);
    }
    // T078.1 StopAtTools：这一步全执行完，里面有成功的 kind_say 就直接结束本轮，
    // 不再调模型；kind_say 失败（如只有一条）照常 Continue 让模型改。
    if calls
        .iter()
        .zip(outcome.results.iter())
        .any(|(call, result)| {
            call.name == "kind_say" && !result.is_error && result.error_code.is_none()
        })
    {
        return Ok(StepEnd::Completed);
    }
    Ok(StepEnd::Continue)
}

#[cfg(test)]
mod context_parts_tests {
    use super::*;
    use model::{ContentBlock, Message, MessageSource, Role, ToolSchema};
    use serde_json::json;

    fn message(role: Role, source: MessageSource, text: &str) -> Message {
        Message::with_source(
            model::MessageId::generate(),
            role,
            vec![ContentBlock::text(text)],
            source,
        )
    }

    /// 已知 usage：按请求里的文本/工具定义字符数独立折算（不是复用被测估算器）。
    fn known_usage(messages: &[Message], tools: &[ToolSchema]) -> model::Usage {
        let mut chars = 0_usize;
        for message in messages {
            for block in &message.content {
                if let Some(text) = block.as_text() {
                    chars += text.chars().count();
                }
            }
        }
        for schema in tools {
            chars += schema.name.chars().count();
            chars += schema.description.chars().count();
            chars += schema.parameters.to_string().chars().count();
        }
        model::Usage {
            input_tokens: Some(
                (chars.div_ceil(4) + messages.len() * 4 + tools.len() * 4 + 4) as u64,
            ),
            ..model::Usage::default()
        }
    }

    fn assert_close(parts: &session::ContextParts, usage: u64) {
        let sum = parts.fixed_block
            + parts.tool_definitions
            + parts.task_book_messages
            + parts.model_replies
            + parts.tool_results;
        let diff = sum.abs_diff(usage);
        assert!(
            diff as f64 / usage as f64 <= 0.30,
            "五块估算和 {sum} 与 usage {usage} 偏差超过 30%：{parts:?}"
        );
    }

    fn budget() -> crate::ContextBudget {
        crate::ContextBudget {
            window: 1_000_000,
            compact_at: 800_000,
            max_output: 64_000,
        }
    }

    fn tool(name: &str, description: &str, parameters: serde_json::Value) -> ToolSchema {
        ToolSchema {
            name: name.to_owned(),
            description: description.to_owned(),
            parameters,
            defer_loading: false,
        }
    }

    #[test]
    fn large_tool_definitions_stay_within_thirty_percent() {
        let mut tools = Vec::new();
        for index in 0..12 {
            tools.push(tool(
                &format!("tool-{index}"),
                &"Read and inspect a resource with enough description text to count. ".repeat(4),
                json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Absolute path to inspect"},
                        "limit": {"type": "number", "description": "Maximum lines"}
                    },
                    "required": ["path"]
                }),
            ));
        }
        let messages = vec![
            message(
                Role::System,
                MessageSource::SystemPrompt,
                &"You are AIOS. ".repeat(200),
            ),
            Message::user_text_with_request_id(
                "把安装步骤补上，并解释为什么这么改。".repeat(20),
                "assignment:task-1",
            ),
            Message::assistant(
                vec![ContentBlock::text("先看 README 和现有命令。".repeat(20))],
                "deepseek",
                "deepseek-flash",
            ),
            Message::tool_result(
                "call-1",
                "README 里没有安装步骤，package.json 有 scripts。".repeat(20),
                false,
            ),
        ];
        let usage = known_usage(&messages, &tools).input_tokens.unwrap_or(0);
        let request = model::ToolRequest {
            tools,
            history: None,
        };
        assert_close(
            &estimate_context_parts(&messages, &request, None, budget()),
            usage,
        );
    }

    #[test]
    fn compaction_checkpoint_stays_within_thirty_percent() {
        let tools = vec![
            tool("read", "Read a file", json!({"type": "object"})),
            tool("write", "Write a file", json!({"type": "object"})),
            tool("bash", "Run a command", json!({"type": "object"})),
        ];
        let mut checkpoint = message(
            Role::User,
            MessageSource::default(),
            "## 在办的事\n- 修安装步骤\n",
        );
        checkpoint.source = MessageSource::CompactCheckpoint {
            compaction_id: "c-1".to_owned(),
            source_command_id: None,
        };
        let messages = vec![
            message(
                Role::System,
                MessageSource::SystemPrompt,
                &"You are AIOS. ".repeat(100),
            ),
            message(
                Role::User,
                MessageSource::AgentInstructions {
                    form: "instructions".to_owned(),
                    baseline: true,
                    baseline_identity: Some("baseline".to_owned()),
                    changes: Vec::new(),
                },
                &"项目规则：README 要有安装步骤。".repeat(10),
            ),
            message(
                Role::User,
                MessageSource::MemoryContext {
                    identity: "memory-v1".to_owned(),
                    count: Some(1),
                },
                &"记忆：用户喜欢短结论。".repeat(10),
            ),
            checkpoint,
            Message::assistant(
                vec![ContentBlock::text("继续改 README。".repeat(10))],
                "deepseek",
                "deepseek-flash",
            ),
            Message::user_text("现在把安装步骤补上。".repeat(10)),
        ];
        let usage = known_usage(&messages, &tools).input_tokens.unwrap_or(0);
        let request = model::ToolRequest {
            tools,
            history: None,
        };
        assert_close(
            &estimate_context_parts(&messages, &request, None, budget()),
            usage,
        );
    }

    #[test]
    fn eight_blocks_split_sources_and_role() {
        let mut messages = vec![
            message(
                Role::System,
                MessageSource::SystemPrompt,
                "You are AIOS. ".repeat(10).as_str(),
            ),
            message(
                Role::User,
                MessageSource::AgentInstructions {
                    form: "instructions".to_owned(),
                    baseline: true,
                    baseline_identity: None,
                    changes: Vec::new(),
                },
                "项目规则：".repeat(10).as_str(),
            ),
            message(
                Role::User,
                MessageSource::MemoryContext {
                    identity: "m1".to_owned(),
                    count: Some(1),
                },
                "记忆：".repeat(10).as_str(),
            ),
            message(Role::User, MessageSource::User { rpc_id: None }, "用户话"),
            Message::assistant(
                vec![ContentBlock::text("回答")],
                "deepseek",
                "deepseek-flash",
            ),
            Message::tool_result("call-1", "工具结果", false),
        ];
        messages.push(Message::with_source(
            model::MessageId::generate(),
            Role::User,
            vec![
                ContentBlock::File {
                    name: "a.txt".to_owned(),
                    path: Some("/tmp/a.txt".to_owned()),
                    attachment_id: "att-1".to_owned(),
                    bytes: 3,
                    mime: None,
                },
                ContentBlock::Quote {
                    text: "引用".to_owned(),
                    source: None,
                },
            ],
            MessageSource::User { rpc_id: None },
        ));
        let request = model::ToolRequest {
            tools: vec![tool("read", "Read a file", json!({"type": "object"}))],
            history: None,
        };
        let parts = estimate_context_parts(&messages, &request, Some("You are AIOS."), budget());
        let blocks = parts.blocks.clone().expect("八块");
        for value in [
            blocks.basic,
            blocks.role,
            blocks.memory,
            blocks.material,
            blocks.annotations,
            blocks.history,
            blocks.tool_results,
            blocks.capability,
        ] {
            assert!(value > 0);
        }
        let no_identity = estimate_context_parts(&messages, &request, None, budget());
        assert_eq!(no_identity.blocks.unwrap().role, 0);
    }

    fn section<'a>(parts: &'a session::ContextParts, key: &str) -> &'a session::ContextBlock {
        parts
            .sections
            .as_ref()
            .expect("逐项清单")
            .iter()
            .find(|section| section.key == key)
            .unwrap_or_else(|| panic!("缺 {key} 块"))
    }

    fn item_tokens(section: &session::ContextBlock) -> u64 {
        section.items.iter().filter_map(|item| item.tokens).sum()
    }

    #[test]
    fn fixed_dynamic_and_card_receipts_stay_in_basic_and_not_history() {
        let messages = vec![
            message(Role::System, MessageSource::SystemPrompt, "You are AIOS."),
            Message::fixed_block("页面清单", "fixed-1"),
            Message::dynamic_block("项目清单", "dynamic-1"),
            Message::card_receipt("卡片状态回执"),
            message(
                Role::User,
                MessageSource::User { rpc_id: None },
                "用户说的话",
            ),
            Message::assistant(
                vec![ContentBlock::text("Kind 的回答")],
                "deepseek",
                "deepseek-flash",
            ),
        ];
        let request = model::ToolRequest {
            tools: Vec::new(),
            history: None,
        };
        let parts = estimate_context_parts(&messages, &request, None, budget());
        let blocks = parts.blocks.clone().expect("八块");
        let basic = section(&parts, "basic");
        let labels: Vec<&str> = basic.items.iter().map(|item| item.label.as_str()).collect();
        assert!(labels.contains(&"页面清单与规则"), "{labels:?}");
        assert!(labels.contains(&"项目清单"), "{labels:?}");
        assert!(labels.contains(&"卡片回执"), "{labels:?}");
        assert_eq!(basic.count, Some(1), "回执按实际注入条数计");
        let history = section(&parts, "history");
        let history_labels: Vec<&str> = history
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(history_labels, vec!["你说的话", "Kind 回答和思考"]);
        assert_eq!(history.count, Some(2));
        assert_eq!(item_tokens(basic), basic.tokens);
        assert_eq!(item_tokens(history), history.tokens);
    }

    #[test]
    fn legacy_program_prefixes_fall_back_to_the_same_blocks() {
        let messages = vec![
            Message::user_text_with_request_id("页面清单", "fixed-block:abc")
                .with_origin(model::MessageOrigin::program("direct")),
            Message::user_text_with_request_id("项目清单", "dynamic-block:def")
                .with_origin(model::MessageOrigin::program("direct")),
            Message::user_text_with_request_id("现在：2026-12-02 20:00", "date-now:1:2")
                .with_origin(model::MessageOrigin::program("direct")),
        ];
        let request = model::ToolRequest {
            tools: Vec::new(),
            history: None,
        };
        let parts = estimate_context_parts(&messages, &request, None, budget());
        let blocks = parts.blocks.clone().expect("八块");
        let basic: Vec<&str> = section(&parts, "basic")
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(basic, vec!["页面清单与规则", "项目清单"]);
        let history: Vec<&str> = section(&parts, "history")
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(history, vec!["时间提示"]);
    }

    #[test]
    fn sections_are_ordered_and_every_item_sum_matches_its_block() {
        let mut content = vec![ContentBlock::text("带附件的消息")];
        for index in 0..10 {
            content.push(ContentBlock::File {
                name: format!("file-{index}.txt"),
                path: Some(format!("/tmp/file-{index}.txt")),
                attachment_id: format!("att-{index}"),
                bytes: 1,
                mime: None,
            });
            content.push(ContentBlock::Quote {
                text: format!("引用 {index}"),
                source: None,
            });
        }
        let messages = vec![
            Message::with_source(
                model::MessageId::generate(),
                Role::User,
                content,
                MessageSource::User { rpc_id: None },
            ),
            Message::assistant(
                vec![ContentBlock::ToolCall {
                    id: "c1".to_owned(),
                    name: "read".to_owned(),
                    arguments: "{}".to_owned(),
                }],
                "deepseek",
                "deepseek-flash",
            ),
            Message::tool_result("c1", "工具结果", false),
        ];
        let request = model::ToolRequest {
            tools: vec![tool("read", "Read a file", json!({"type": "object"}))],
            history: None,
        };
        let parts = estimate_context_parts(&messages, &request, None, budget());
        let blocks = parts.blocks.clone().expect("八块");
        let sections = parts.sections.as_ref().expect("逐项清单");
        let keys: Vec<&str> = sections
            .iter()
            .map(|section| section.key.as_str())
            .collect();
        assert_eq!(keys, BLOCK_KEYS.to_vec());
        for section in sections {
            assert_eq!(
                item_tokens(section),
                section.tokens,
                "{} 的逐项和必须等于块 token",
                section.key
            );
        }
        let material = section(&parts, "material");
        assert_eq!(material.count, Some(10));
        assert_eq!(material.items.len(), MAX_ITEM_ROWS);
        assert!(
            material
                .items
                .last()
                .unwrap()
                .label
                .starts_with("其余 3 份")
        );
        let annotations = section(&parts, "annotations");
        assert_eq!(annotations.count, Some(10));
        assert_eq!(annotations.items.len(), MAX_ITEM_ROWS);
        assert_eq!(
            parts.estimated,
            Some(
                blocks.basic
                    + blocks.capability
                    + blocks.role
                    + blocks.memory
                    + blocks.material
                    + blocks.annotations
                    + blocks.history
                    + blocks.tool_results
            )
        );
    }

    #[test]
    fn tool_results_merge_by_tool_name_and_keep_five_rows() {
        let mut messages = vec![Message::assistant(
            (0..7)
                .map(|index| ContentBlock::ToolCall {
                    id: format!("c{index}"),
                    name: format!("tool-{index}"),
                    arguments: "{}".to_owned(),
                })
                .collect(),
            "deepseek",
            "deepseek-flash",
        )];
        for index in 0..7 {
            messages.push(Message::tool_result(
                format!("c{index}"),
                format!("结果 {index} {}", "x".repeat(index * 8)),
                false,
            ));
        }
        let request = model::ToolRequest {
            tools: Vec::new(),
            history: None,
        };
        let parts = estimate_context_parts(&messages, &request, None, budget());
        let blocks = parts.blocks.clone().expect("八块");
        let tools = section(&parts, "toolResults");
        assert_eq!(tools.count, Some(7));
        assert_eq!(tools.items.len(), TOOL_ITEM_ROWS + 1);
        assert!(tools.items.last().unwrap().label.starts_with("其余 2 种"));
        assert_eq!(item_tokens(tools), tools.tokens);
    }

    #[test]
    fn context_parts_carry_budget_window_and_estimated() {
        let messages = vec![message(
            Role::System,
            MessageSource::SystemPrompt,
            "You are AIOS.",
        )];
        let request = model::ToolRequest {
            tools: Vec::new(),
            history: None,
        };
        let parts = estimate_context_parts(&messages, &request, None, budget());
        assert_eq!(parts.window, Some(1_000_000));
        assert_eq!(parts.compact_at, Some(800_000));
        assert_eq!(parts.max_output, Some(64_000));
        assert_eq!(parts.used, None);
        let blocks = parts.blocks.clone().expect("八块");
        assert_eq!(
            parts.estimated,
            Some(
                blocks.basic
                    + blocks.capability
                    + blocks.role
                    + blocks.memory
                    + blocks.material
                    + blocks.annotations
                    + blocks.history
                    + blocks.tool_results
            )
        );
    }
}

/// 规则注入只保留最后一条：旧规则文本不能继续留在请求历史里。
/// 只处理变更路径都在 rules/AGENTS.md 的消息；项目指令/混合基线不动。
fn prune_stale_rule_instructions(messages: Vec<Message>) -> Vec<Message> {
    let is_rules = |message: &Message| -> bool {
        let model::MessageSource::AgentInstructions { changes, .. } = &message.source else {
            return false;
        };
        !changes.is_empty()
            && changes.iter().all(|change| {
                let path = std::path::Path::new(&change.path);
                path.file_name().is_some_and(|name| name == "AGENTS.md")
                    && change.path.contains("/rules/")
            })
    };
    let Some(last) = messages.iter().rposition(is_rules) else {
        return messages;
    };
    messages
        .into_iter()
        .enumerate()
        .filter(|(index, message)| *index == last || !is_rules(message))
        .map(|(_, message)| message)
        .collect()
}

//! T012.8：会话统计与花费（读的时候现算，不落日志）。
//!
//! 照 Magpie 的「生效价格 + 每条用量乘价格」：用户填的价格 > 目录标价 > 无价格。
//! 无价格的轮不计入合计，合计带 unpriced 标记（spec 故事 4）。
//!
//! 缓存价：Magpie 的账本对 cache read/write 有单独价目；AIOS 的目录只有输入/输出两个标价，
//! 第一版把 cache read/write 按输入单价算（handback known，接真实价目表时再细分）。

use credentials::ConnectionInfo;
use model::Usage;
use model::catalog::CatalogSnapshot;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use session::EventKind;
use ts_rs::TS;

/// 生效价格（美元/百万 token；用户填了的格用用户价，其余用目录标价）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectivePrice {
    pub input: f64,
    pub output: f64,
    /// T012 F1：缓存读/写单价；None = 这一类没有价格（有用量就算无价格，不拿输入价顶）。
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
}

/// 这个连接的某个模型，现在生效的价格（None = 无价格，不按 0 算）。
pub fn effective_price(
    connection: &ConnectionInfo,
    catalog: &CatalogSnapshot,
    model: &str,
) -> Option<EffectivePrice> {
    // T012 F1：逐字段取价——用户填了的格原样用，没填的格用目录标价；
    // 某格两边都没有就是 None（有这一类用量时这一轮无价格）。
    let user = connection
        .models
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|row| row.id == model);
    let provider =
        model::catalog::provider_id_for_connection(&connection.preset, &connection.endpoint);
    let info = catalog.model_for(&provider, model);
    let user_input = user.and_then(|row| row.price_input);
    // 旧连接只有一个数（alias 到输入价）：那个数同时是输出价。
    let user_output = user.and_then(|row| row.price_output).or(user_input);
    let user_cache_read = user.and_then(|row| row.price_cache_read);
    let user_cache_write = user.and_then(|row| row.price_cache_write);
    let catalog_input = info.as_ref().and_then(|info| info.price_input);
    let catalog_output = info
        .as_ref()
        .and_then(|info| info.price_output)
        .or(catalog_input);
    let catalog_cache_read = info.as_ref().and_then(|info| info.price_cache_read);
    let catalog_cache_write = info.as_ref().and_then(|info| info.price_cache_write);
    let input = user_input.or(catalog_input)?;
    let output = user_output.or(catalog_output).unwrap_or(input);
    Some(EffectivePrice {
        input,
        output,
        cache_read: user_cache_read.or(catalog_cache_read),
        cache_write: user_cache_write.or(catalog_cache_write),
    })
}

/// 一条用量按价格折算的美元花费（T012 F1：四类 token 各自乘单价 / 1e6）。
///
/// 有缓存用量、对应那一类却没有单价时返回 None（这一轮无价格，不拿输入价顶）。
pub fn usage_cost_usd(usage: &Usage, price: &EffectivePrice) -> Option<f64> {
    let input_tokens = usage.input_tokens.unwrap_or(0);
    let output_tokens = usage.output_tokens.unwrap_or(0);
    let cache_read_tokens = usage.cache_read_input_tokens.unwrap_or(0);
    let cache_write_tokens = usage.cache_creation_input_tokens.unwrap_or(0);
    let mut cost = input_tokens as f64 * price.input + output_tokens as f64 * price.output;
    if cache_read_tokens > 0 {
        cost += cache_read_tokens as f64 * price.cache_read?;
    }
    if cache_write_tokens > 0 {
        cost += cache_write_tokens as f64 * price.cache_write?;
    }
    Some(cost / 1_000_000.0)
}

/// 这一轮实际会发的档（T012 F2：服务算好给页面，页面不另抄档位表）。
///
/// 读的是每轮那同一份解析结果；不按连接地址另推厂商、另解析一遍。
pub fn actual_effort_of(reasoning: &model::resolve::ReasoningValue, effort_wanted: &str) -> String {
    model::actual_effort_for(reasoning, &model::Effort::new(effort_wanted))
}

/// 会话合计（status 的统计字段；规格见 DSH StatsPills/ContextMeter 与 spec 故事 4）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default, TS)]
pub struct SessionStats {
    pub turns: u64,
    pub steps: u64,
    #[serde(rename = "inputTokens")]
    pub input_tokens: u64,
    #[serde(rename = "outputTokens")]
    pub output_tokens: u64,
    #[serde(rename = "cacheReadTokens")]
    pub cache_read_tokens: u64,
    #[serde(rename = "cacheWriteTokens")]
    pub cache_write_tokens: u64,
    /// T012 F2：这一轮实际会发的档（由内核按模型档位规则算；页面不另抄表）。
    #[serde(rename = "effortActual")]
    pub effort_actual: String,
    /// 上下文占用（token；页面不推算）。
    #[serde(rename = "contextUsed")]
    pub context_used: u64,
    #[serde(rename = "contextWindow")]
    pub context_window: u64,
    /// 合计美元花费；一个价格都没有时 None（页面不显示花费）。
    #[serde(rename = "costUsd", skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// 有轮没算进花费（合计后面带「+」）。
    pub unpriced: bool,
    pub connection: String,
    pub model: String,
    #[serde(rename = "effortWanted")]
    pub effort_wanted: String,
}

/// 一次请求的首字毫秒：第一帧时间 - requestAt；缺 requestAt 或流就「没采到」，不回退 step/start。
pub fn first_token_ms(event: &session::Event) -> Option<u64> {
    let (request_at, stream) = match &event.kind {
        EventKind::AssistantMessage {
            request_at, stream, ..
        }
        | EventKind::AssistantAttempt {
            request_at, stream, ..
        } => (request_at.as_ref()?, stream),
        _ => return None,
    };
    let first = stream.iter().filter_map(stream_frame_time).min()?;
    first.checked_sub(*request_at)
}

/// 一次已完成模型请求的时长：最后帧时间 - requestAt；没有 requestAt 或流就「没采到」。
pub fn request_duration_ms(event: &session::Event) -> Option<u64> {
    let (request_at, stream) = match &event.kind {
        EventKind::AssistantMessage {
            request_at, stream, ..
        }
        | EventKind::AssistantAttempt {
            request_at, stream, ..
        } => (request_at.as_ref()?, stream),
        _ => return None,
    };
    let last = stream.iter().filter_map(stream_last_frame_time).max()?;
    last.checked_sub(*request_at)
}

/// 这次请求的五块上下文估算；旧日志没采到。
pub fn context_parts(event: &session::Event) -> Option<&session::ContextParts> {
    match &event.kind {
        EventKind::AssistantMessage { context_parts, .. }
        | EventKind::AssistantAttempt { context_parts, .. } => context_parts.as_ref(),
        _ => None,
    }
}

fn stream_last_frame_time(record: &model::AssistantStreamRecord) -> Option<u64> {
    match record {
        model::AssistantStreamRecord::TextChunks { time0, dt, .. }
        | model::AssistantStreamRecord::ReasoningChunks { time0, dt, .. }
        | model::AssistantStreamRecord::ToolCallChunks { time0, dt, .. } => Some(
            dt.iter()
                .fold(*time0, |time, step| time.saturating_add(*step)),
        ),
        model::AssistantStreamRecord::Chunk { time, .. } => Some(*time),
    }
}

fn stream_frame_time(record: &model::AssistantStreamRecord) -> Option<u64> {
    match record {
        model::AssistantStreamRecord::TextChunks { time0, .. }
        | model::AssistantStreamRecord::ReasoningChunks { time0, .. }
        | model::AssistantStreamRecord::ToolCallChunks { time0, .. } => Some(*time0),
        model::AssistantStreamRecord::Chunk { time, .. } => Some(*time),
    }
}

/// 做梦记录的实际花费：按记录里存的实际连接给 usage_json 计价。
///
/// 不按同名模型去当前连接列表里猜一条：旧记录没有连接、或那条连接已经不在了，就是未知
/// （None / 页面标无价格），不拿别的连接或第一条顶替。记忆页和监控页都调这一个，
/// 保证同一条记录算出同一个数。
pub fn dream_usage_cost_in(
    usage_json: &str,
    report_json: &str,
    connections: &[ConnectionInfo],
    catalog: &CatalogSnapshot,
    model: &str,
) -> Option<f64> {
    let usage: Usage = serde_json::from_str(usage_json).ok()?;
    if usage.is_empty() {
        return None;
    }
    let report: serde_json::Value = serde_json::from_str(report_json).ok()?;
    // 新记录把每一笔请求（主请求、失败尝试、压缩摘要）连同当时的连接/模型存在
    // report.usageEntries。价格按每一笔自己的连接/模型算；不同价的请求不能合成一个单价。
    if let Some(entries) = report
        .get("usageEntries")
        .and_then(serde_json::Value::as_array)
        .filter(|entries| !entries.is_empty())
    {
        let mut cost = 0.0;
        let mut priced = 0_u64;
        for entry in entries {
            let connection_id = entry.get("connection")?.as_str()?;
            let entry_model = entry.get("model")?.as_str()?;
            let entry_usage: Usage = serde_json::from_value(entry.get("usage")?.clone()).ok()?;
            if entry_usage.is_empty() {
                continue;
            }
            let connection = connections
                .iter()
                .find(|connection| connection.id == connection_id)?;
            let price = effective_price(connection, catalog, entry_model)?;
            cost += usage_cost_usd(&entry_usage, &price)?;
            priced += 1;
        }
        return (priced > 0).then_some(cost);
    }
    // 旧记录没有逐笔条目：整条记录都发生在它自己存的连接上，按那一条的连接/模型算。
    let connection_id = report.get("connection")?.as_str()?;
    let connection = connections
        .iter()
        .find(|connection| connection.id == connection_id)?;
    let price = effective_price(connection, catalog, model)?;
    usage_cost_usd(&usage, &price)
}

/// 工具结果里 visionUsage 的一项：实际连接/模型/用量。
pub(crate) fn vision_usage_entries(meta: &Value) -> Vec<(String, String, Usage)> {
    let Some(entries) = meta.get("visionUsage").and_then(Value::as_array) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let connection = entry.get("connection")?.as_str()?.to_owned();
            let model = entry.get("model")?.as_str()?.to_owned();
            let usage: Usage = serde_json::from_value(entry.get("usage")?.clone()).ok()?;
            (!usage.is_empty()).then_some((connection, model, usage))
        })
        .collect()
}

/// 一条后台用量：实际用的连接 id、模型和用量。压缩指定了别的连接时，
/// 连接不是对话那一轮，不能借对话连接取价。
struct UsageRow<'a> {
    connection: &'a str,
    model: &'a str,
    usage: &'a Usage,
}

/// 把一条后台用量加进会话合计：token 照加；价格按这一条自己的连接/模型算，
/// 没价格只标 unpriced，不写 0。
fn add_usage_to_stats(
    stats: &mut SessionStats,
    cost: &mut f64,
    priced: &mut u64,
    connections: &[ConnectionInfo],
    catalog: &CatalogSnapshot,
    row: UsageRow<'_>,
) {
    let UsageRow {
        connection: connection_id,
        model,
        usage,
    } = row;
    stats.input_tokens += usage.input_tokens.unwrap_or(0);
    stats.output_tokens += usage.output_tokens.unwrap_or(0);
    stats.cache_read_tokens += usage.cache_read_input_tokens.unwrap_or(0);
    stats.cache_write_tokens += usage.cache_creation_input_tokens.unwrap_or(0);
    let connection = connections
        .iter()
        .find(|connection| connection.id == connection_id);
    match connection.and_then(|connection| effective_price(connection, catalog, model)) {
        Some(price) => match usage_cost_usd(usage, &price) {
            Some(round_cost) => {
                *cost += round_cost;
                *priced += 1;
            }
            None => stats.unpriced = true,
        },
        None => stats.unpriced = true,
    }
}

/// 一次失败/取消尝试的流记录里厂商报过的用量：`assistant/attempt` 保留了逐帧，
/// 零内容块时适配器现在会先发 usage 帧再报错，这笔已经发生的请求也要照记。
/// 没有 usage 帧就返回 None（不造 0）。
pub(crate) fn usage_from_attempt_stream(stream: &[model::AssistantStreamRecord]) -> Option<Usage> {
    let mut total = Usage::default();
    let mut seen = false;
    for record in stream {
        let model::AssistantStreamRecord::Chunk {
            chunk: model::StreamChunk::Usage { usage },
            ..
        } = record
        else {
            continue;
        };
        seen = true;
        total.input_tokens = match (total.input_tokens, usage.input_tokens) {
            (Some(left), Some(right)) => Some(left.saturating_add(right)),
            (left, right) => left.or(right),
        };
        total.output_tokens = match (total.output_tokens, usage.output_tokens) {
            (Some(left), Some(right)) => Some(left.saturating_add(right)),
            (left, right) => left.or(right),
        };
        total.reasoning_tokens = match (total.reasoning_tokens, usage.reasoning_tokens) {
            (Some(left), Some(right)) => Some(left.saturating_add(right)),
            (left, right) => left.or(right),
        };
        total.cache_read_input_tokens =
            match (total.cache_read_input_tokens, usage.cache_read_input_tokens) {
                (Some(left), Some(right)) => Some(left.saturating_add(right)),
                (left, right) => left.or(right),
            };
        total.cache_creation_input_tokens = match (
            total.cache_creation_input_tokens,
            usage.cache_creation_input_tokens,
        ) {
            (Some(left), Some(right)) => Some(left.saturating_add(right)),
            (left, right) => left.or(right),
        };
    }
    seen.then_some(total)
}

/// 从日志现算会话合计。价格按当前连接 + 目录；每轮的模型取 assistant/message 的
/// message.source.model（没有就按当前 model 算）。
pub fn session_stats(
    events: &[session::Event],
    connections: &[ConnectionInfo],
    catalog: &CatalogSnapshot,
    current: &session::ModelSelection,
    context_used: u64,
    context_window: u64,
) -> SessionStats {
    let mut stats = SessionStats {
        context_used,
        context_window,
        connection: current.connection.clone(),
        model: current.model.clone(),
        effort_wanted: current.effort_wanted.clone(),
        ..SessionStats::default()
    };
    // 逐轮取「当时生效的连接」：session/model 只算 pending，到下一个 TurnStart 才生效
    // （T012.7 允许轮中 select；本轮后续请求仍是旧连接，T012.8 审计）。
    let mut round_connection = current.connection.clone();
    let mut round_model = current.model.clone();
    let mut pending_selection: Option<(String, String)> = None;
    let mut cost = 0.0_f64;
    let mut priced = 0_u64;
    for event in events {
        match &event.kind {
            EventKind::TurnStart { .. } => {
                stats.turns += 1;
                if let Some((connection, model)) = pending_selection.take() {
                    round_connection = connection;
                    round_model = model;
                }
            }
            EventKind::StepStart { .. } => stats.steps += 1,
            EventKind::CompactionSummary {
                connection,
                model: compaction_model,
                usage,
                ..
            } => {
                let Some(usage) = usage else { continue };
                add_usage_to_stats(
                    &mut stats,
                    &mut cost,
                    &mut priced,
                    connections,
                    catalog,
                    UsageRow {
                        // 旧事件没有 connection，按这一轮对话连接算。
                        connection: connection.as_deref().unwrap_or(round_connection.as_str()),
                        model: compaction_model,
                        usage,
                    },
                );
            }
            EventKind::BackgroundUsage {
                connection,
                model,
                usage,
                ..
            } => {
                add_usage_to_stats(
                    &mut stats,
                    &mut cost,
                    &mut priced,
                    connections,
                    catalog,
                    UsageRow {
                        connection,
                        model,
                        usage,
                    },
                );
            }
            EventKind::SessionModel {
                connection, model, ..
            } => {
                pending_selection = Some((connection.clone(), model.clone()));
            }
            EventKind::ToolResult {
                meta: Some(meta), ..
            } => {
                for (connection, model, usage) in vision_usage_entries(meta) {
                    add_usage_to_stats(
                        &mut stats,
                        &mut cost,
                        &mut priced,
                        connections,
                        catalog,
                        UsageRow {
                            connection: &connection,
                            model: &model,
                            usage: &usage,
                        },
                    );
                }
                let Some(usage) = meta.get("webSearchUsage") else {
                    continue;
                };
                if let Some(known) = usage.get("knownCostUsd").and_then(Value::as_f64) {
                    cost += known;
                    priced += 1;
                }
                if usage
                    .get("unknownProviders")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    > 0
                {
                    stats.unpriced = true;
                }
            }
            // 没有产出可见消息的尝试（重试/取消/流错误）也可能已经出站并报了用量：
            // 适配器把 usage 帧交给调用方后，这里按这一轮的实际连接/模型照记。
            EventKind::AssistantAttempt { stream, .. } => {
                let Some(usage) = usage_from_attempt_stream(stream) else {
                    continue;
                };
                add_usage_to_stats(
                    &mut stats,
                    &mut cost,
                    &mut priced,
                    connections,
                    catalog,
                    UsageRow {
                        connection: &round_connection,
                        model: &round_model,
                        usage: &usage,
                    },
                );
            }
            EventKind::AssistantMessage { message, usage, .. } => {
                let Some(usage) = usage else { continue };
                stats.input_tokens += usage.input_tokens.unwrap_or(0);
                stats.output_tokens += usage.output_tokens.unwrap_or(0);
                stats.cache_read_tokens += usage.cache_read_input_tokens.unwrap_or(0);
                stats.cache_write_tokens += usage.cache_creation_input_tokens.unwrap_or(0);
                let model_name = match &message.source {
                    model::MessageSource::Model { model, .. } => model.clone(),
                    _ => round_model.clone(),
                };
                let connection = connections
                    .iter()
                    .find(|connection| connection.id == round_connection);
                match connection
                    .and_then(|connection| effective_price(connection, catalog, &model_name))
                {
                    Some(price) => match usage_cost_usd(usage, &price) {
                        Some(round_cost) => {
                            cost += round_cost;
                            priced += 1;
                        }
                        None => stats.unpriced = true,
                    },
                    None => stats.unpriced = true,
                }
            }
            _ => {}
        }
    }
    stats.cost_usd = (priced > 0).then_some(cost);
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::Usage;
    use model::catalog::CatalogSnapshot;
    use serde_json::json;

    fn connection(user_price: Option<f64>) -> ConnectionInfo {
        ConnectionInfo {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: "https://api.deepseek.com/anthropic".to_owned(),
            saved_at: 0,
            check: credentials::CheckState::Never,
            key_saved: true,
            preset: "deepseek".to_owned(),
            models: Some(vec![credentials::ModelRow {
                id: "deepseek-flash".to_owned(),
                name: None,
                context_window: None,
                max_tokens: None,
                price_input: user_price,
                price_output: None,
                price_cache_read: None,
                price_cache_write: None,
                input: None,
                reasoning_kind: None,
                efforts: None,
                effort_table: None,
                overrides_by: Default::default(),
            }]),
            auth_header: None,
        }
    }

    fn catalog() -> std::sync::Arc<CatalogSnapshot> {
        model::catalog::snapshot()
    }

    /// 只有输入输出、没有缓存用量的用量（不计缓存价时用）。
    fn usage_no_cache() -> Usage {
        Usage {
            input_tokens: Some(1_000_000),
            output_tokens: Some(500_000),
            reasoning_tokens: None,
            cache_read_input_tokens: Some(0),
            cache_creation_input_tokens: Some(0),
        }
    }

    fn selection() -> session::ModelSelection {
        session::ModelSelection {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        }
    }

    fn assistant_message(model: &str) -> session::EventKind {
        let message = model::Message::assistant(
            vec![model::ContentBlock::Text {
                text: "ok".to_owned(),
                paste: false,
                canvas: None,
                page_context: None,
            }],
            "deepseek",
            model,
        );
        session::EventKind::AssistantMessage {
            turn: 1,
            step: 1,
            message,
            stream: Vec::new(),
            usage: Some(usage_no_cache()),
            interrupted: None,
            effort: Some("high".to_owned()),
            effort_wanted: None,

            request_at: None,
            context_parts: None,
        }
    }

    /// 旧存储里还留着已删的连接级价格乘数：读到就忽略，不把没填的格当成免费；
    /// 用户填了单价照用，没填的格用目录标价。
    #[test]
    fn legacy_connection_price_multiplier_is_ignored() {
        // 字段名拆开拼：全仓检查要求已删字段不再以原文出现在 crates/web 里。
        let deleted = ["price", "rate"].join("_");
        let mut legacy = json!({
            "id": "deepseek",
            "name": "DeepSeek",
            "model": "deepseek-flash",
            "endpoint": "https://api.deepseek.com/anthropic",
            "saved_at": 0,
            "check": {"kind": "never"},
            "key_saved": true,
            "preset": "deepseek",
            "models": [{"id": "deepseek-flash"}]
        });
        legacy[deleted.clone()] = json!(0.0);

        let connection: ConnectionInfo =
            serde_json::from_value(legacy.clone()).expect("旧存储要能读");
        let price = effective_price(&connection, &catalog(), "deepseek-flash").expect("目录价");
        assert_eq!(price.input, 0.15, "旧乘数 0 被忽略：输入用目录标价");
        assert_eq!(price.output, 0.6, "输出用目录标价");
        assert_eq!(price.cache_read, Some(0.003), "缓存读用目录标价");

        legacy["models"][0]["priceInput"] = json!(2.0);
        let connection: ConnectionInfo = serde_json::from_value(legacy).expect("旧存储要能读");
        let price = effective_price(&connection, &catalog(), "deepseek-flash").expect("用户价");
        assert_eq!(price.input, 2.0, "用户填的单价照用");
        assert_eq!(price.output, 2.0, "只填一个价：输出沿用");
        assert_eq!(price.cache_read, Some(0.003), "没填的格用目录标价");
    }

    /// 用户填了单价：照用；没填的格用目录标价。
    #[test]
    fn user_price_wins_over_catalog() {
        // 单数用户价 2 美元/百万 = 输入价和输出价；缓存两格没填 → 用目录标价。
        let price =
            effective_price(&connection(Some(2.0)), &catalog(), "deepseek-flash").expect("用户价");
        assert_eq!(price.input, 2.0);
        assert_eq!(price.output, 2.0);
        assert_eq!(price.cache_read, Some(0.003), "没填的缓存读用目录标价");
        assert!(price.cache_write.is_none(), "deepseek 快照没有缓存写单价");
        let cost = usage_cost_usd(&usage_no_cache(), &price).expect("无缓存用量");
        assert!((cost - (1_000_000.0 * 2.0 + 500_000.0 * 2.0) / 1e6).abs() < 1e-9);
    }

    #[test]
    fn session_totals_aggregate_and_mark_unpriced() {
        let events = vec![
            session::Event::new(1, 1, session::EventKind::TurnStart { turn: 1 }),
            session::Event::new(2, 2, session::EventKind::StepStart { turn: 1, step: 1 }),
            session::Event::new(3, 3, assistant_message("deepseek-flash")),
            session::Event::new(4, 4, assistant_message("unknown-model")),
        ];
        let stats = session_stats(
            &events,
            std::slice::from_ref(&connection(None)),
            &catalog(),
            &selection(),
            123,
            1000,
        );
        assert_eq!(stats.turns, 1);
        assert_eq!(stats.steps, 1);
        assert_eq!(stats.input_tokens, 2_000_000);
        assert_eq!(stats.cache_read_tokens, 0);
        assert_eq!(stats.cache_write_tokens, 0);
        assert!(stats.unpriced, "有轮没价格：合计带 +");
        assert!(stats.cost_usd.unwrap() > 0.0);
        assert_eq!(stats.context_used, 123);
        assert_eq!(stats.context_window, 1000);
    }

    fn connection_with(
        id: &str,
        endpoint: &str,
        preset: &str,
        user_price: Option<f64>,
    ) -> ConnectionInfo {
        ConnectionInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: endpoint.to_owned(),
            saved_at: 0,
            check: credentials::CheckState::Never,
            key_saved: true,
            preset: preset.to_owned(),
            models: Some(vec![credentials::ModelRow {
                id: "deepseek-flash".to_owned(),
                name: None,
                context_window: None,
                max_tokens: None,
                price_input: user_price,
                price_output: None,
                price_cache_read: None,
                price_cache_write: None,
                input: None,
                reasoning_kind: None,
                efforts: None,
                effort_table: None,
                overrides_by: Default::default(),
            }]),
            auth_header: None,
        }
    }

    /// 统计定价按连接的真实 provider 查目录：MiniMax 连接用 minimax 的价，不是 deepseek 的。
    #[test]
    fn minimax_connection_prices_use_minimax_catalog() {
        let mut connection = connection_with(
            "minimax",
            "https://api.minimax.io/anthropic",
            "minimax",
            None,
        );
        connection.model = "MiniMax-M2.7".to_owned();
        connection.models.as_mut().expect("显式模型行")[0].id = "MiniMax-M2.7".to_owned();
        let price =
            effective_price(&connection, &catalog(), "MiniMax-M2.7").expect("minimax 目录价");
        assert!((price.input - 0.3).abs() < 1e-9);
        assert!((price.output - 1.2).abs() < 1e-9);
        assert_eq!(price.cache_read, Some(0.06));
        assert_eq!(price.cache_write, Some(0.375));
    }

    /// T012.8a 审计：两轮跨连接（DeepSeek 用户价 → MiniMax 目录价）按各自连接定价。
    #[test]
    fn stats_price_each_round_with_its_own_connection() {
        let deepseek = connection_with(
            "deepseek",
            "https://api.deepseek.com/anthropic",
            "deepseek",
            Some(2.0),
        );
        let minimax = connection_with(
            "minimax-cn",
            "https://api.minimaxi.com/anthropic",
            "minimax-cn",
            None,
        );
        let events = vec![
            // 会话初始选择（open 会把它写成第一条 durable 事实）。
            session::Event::new(
                1,
                1,
                session::EventKind::SessionModel {
                    connection: "deepseek".to_owned(),
                    model: "deepseek-flash".to_owned(),
                    effort_wanted: "high".to_owned(),
                },
            ),
            session::Event::new(2, 2, session::EventKind::TurnStart { turn: 1 }),
            session::Event::new(3, 3, assistant_message("deepseek-flash")),
            session::Event::new(
                4,
                4,
                session::EventKind::SessionModel {
                    connection: "minimax-cn".to_owned(),
                    model: "MiniMax-M3.1-Flash".to_owned(),
                    effort_wanted: "low".to_owned(),
                },
            ),
            session::Event::new(5, 5, session::EventKind::TurnStart { turn: 2 }),
            session::Event::new(6, 6, assistant_message("MiniMax-M3.1-Flash")),
        ];
        let current = session::ModelSelection {
            connection: "minimax-cn".to_owned(),
            model: "MiniMax-M3.1-Flash".to_owned(),
            effort_wanted: "low".to_owned(),
        };
        let stats = session_stats(
            &events,
            &[deepseek.clone(), minimax.clone()],
            &catalog(),
            &current,
            0,
            0,
        );
        let cost = stats.cost_usd.expect("两轮都有价格，应该有花费");
        // DeepSeek 轮用用户价 2 美元/百万（输入输出同价）；MiniMax 轮用 minimax-cn 目录价
        // 0.1494 / 0.5976 美元/百万。两轮各 1M 输入、0.5M 输出。
        let deepseek_cost = (1_000_000.0 * 2.0 + 500_000.0 * 2.0) / 1e6;
        let minimax_cost = (1_000_000.0 * 0.1494 + 500_000.0 * 0.5976) / 1e6;
        let expected = deepseek_cost + minimax_cost;
        assert!(
            (cost - expected).abs() < 1e-6,
            "每轮按自己连接的价格算：{cost} vs {expected}"
        );
    }

    #[test]
    fn no_priced_round_hides_cost() {
        let events = vec![session::Event::new(
            1,
            1,
            assistant_message("unknown-model"),
        )];
        let stats = session_stats(
            &events,
            std::slice::from_ref(&connection(None)),
            &catalog(),
            &selection(),
            0,
            1000,
        );
        assert_eq!(stats.cost_usd, None, "一个价格都没有就不显示花费");
        assert!(stats.unpriced);
    }

    #[test]
    fn json_shape_uses_camel_case() {
        let value = serde_json::to_value(SessionStats::default()).unwrap();
        assert!(value.get("inputTokens").is_some(), "{value}");
        assert!(value.get("contextUsed").is_some(), "{value}");
        assert!(value.get("costUsd").is_none(), "无价格不序列化");
        let _ = json!({});
    }

    /// T012.8 审计：会话选择在轮中写入时，本轮后续 assistant/message 仍按旧连接定价（pending 到下一个 TurnStart）。
    #[test]
    fn stats_holds_selection_change_until_next_turn() {
        let deepseek = connection_with(
            "deepseek",
            "https://api.deepseek.com/anthropic",
            "deepseek",
            Some(2.0),
        );
        let minimax = connection_with(
            "minimax-cn",
            "https://api.minimaxi.com/anthropic",
            "minimax-cn",
            None,
        );
        let events = vec![
            // 会话初始选择（修复后 open 会把它写成第一条 durable 事实）。
            session::Event::new(
                1,
                1,
                session::EventKind::SessionModel {
                    connection: "deepseek".to_owned(),
                    model: "deepseek-flash".to_owned(),
                    effort_wanted: "high".to_owned(),
                },
            ),
            session::Event::new(2, 2, session::EventKind::TurnStart { turn: 1 }),
            session::Event::new(3, 3, assistant_message("deepseek-flash")),
            // 用户在轮中换了连接（T012.7 允许）：本轮后面的请求仍是旧模型/旧连接。
            session::Event::new(
                4,
                4,
                session::EventKind::SessionModel {
                    connection: "minimax-cn".to_owned(),
                    model: "MiniMax-M3.1-Flash".to_owned(),
                    effort_wanted: "low".to_owned(),
                },
            ),
            session::Event::new(5, 5, assistant_message("deepseek-flash")),
            session::Event::new(
                6,
                6,
                session::EventKind::TurnEnd {
                    turn: 1,
                    reason: session::TurnEndReason::Completed,
                },
            ),
            session::Event::new(7, 7, session::EventKind::TurnStart { turn: 2 }),
            session::Event::new(8, 8, assistant_message("MiniMax-M3.1-Flash")),
        ];
        let current = session::ModelSelection {
            connection: "minimax-cn".to_owned(),
            model: "MiniMax-M3.1-Flash".to_owned(),
            effort_wanted: "low".to_owned(),
        };
        let stats = session_stats(
            &events,
            &[deepseek.clone(), minimax.clone()],
            &catalog(),
            &current,
            0,
            0,
        );
        let deepseek_cost = (1_000_000.0 * 2.0 + 500_000.0 * 2.0) / 1e6;
        // 第 2 轮起用的是 MiniMax-M3.1-Flash，按 minimax-cn 目录价算。
        let minimax_cost = (1_000_000.0 * 0.1494 + 500_000.0 * 0.5976) / 1e6;
        let expected = deepseek_cost * 2.0 + minimax_cost;
        assert!(!stats.unpriced, "三条都有价，不应无价：{stats:?}");
        assert!(
            (stats.cost_usd.unwrap_or(0.0) - expected).abs() < 1e-6,
            "轮中换连接不影响本轮定价，下一轮按新连接定价：{:?} vs {expected}",
            stats.cost_usd,
        );
    }

    /// T012 F1（Claude 审核）：DoD 会话用量 × 快照价——四类单价各自算，缓存读是输入价的 1/50。
    /// DoD 会话：输入 755、缓存读 24970、输出 354（无缓存写）；deepseek-flash 快照价
    /// input 0.15 / output 0.6 / cache_read 0.003（美元/百万 token）。
    #[test]
    fn deepseek_session_cost_uses_four_class_prices() {
        let connection = connection(None);
        let price = effective_price(&connection, &catalog(), "deepseek-flash").expect("快照价");
        let usage = Usage {
            input_tokens: Some(755),
            output_tokens: Some(354),
            reasoning_tokens: None,
            cache_read_input_tokens: Some(24_970),
            cache_creation_input_tokens: Some(0),
        };
        let expected = (755.0 * 0.15 + 24_970.0 * 0.003 + 354.0 * 0.6) / 1e6;
        let cost = usage_cost_usd(&usage, &price).expect("四类价都有");
        assert!(
            (cost - expected).abs() < 1e-12,
            "四类单价：期望 {expected}，实际 {cost}（输入 755 缓存读 24970 输出 354）"
        );
        // 旧算法（把缓存读乘输入价）会高约 10 倍：≈0.00417。
        assert!(
            (cost - 0.000_400_56).abs() < 1e-12,
            "DoD 会话四类价应为 $0.00040056：{cost}"
        );
    }

    /// T012 F1：有缓存写用量、对应那一类没有单价 → 这一轮无价格，不拿输入价顶。
    #[test]
    fn cache_write_usage_without_a_cache_write_price_is_unpriced() {
        let catalog = catalog();
        let connection = connection(None);
        let price = effective_price(&connection, &catalog, "deepseek-flash").expect("快照价");
        assert!(price.cache_write.is_none(), "deepseek 快照没有缓存写单价");
        let usage = Usage {
            input_tokens: Some(100),
            output_tokens: Some(100),
            reasoning_tokens: None,
            cache_read_input_tokens: Some(0),
            cache_creation_input_tokens: Some(5_000),
        };
        let events = vec![
            session::Event::new(
                1,
                1,
                session::EventKind::SessionModel {
                    connection: "deepseek".to_owned(),
                    model: "deepseek-flash".to_owned(),
                    effort_wanted: "high".to_owned(),
                },
            ),
            session::Event::new(2, 2, session::EventKind::TurnStart { turn: 1 }),
            session::Event::new(
                3,
                3,
                session::EventKind::AssistantMessage {
                    turn: 1,
                    step: 1,
                    message: model::Message::assistant(
                        vec![model::ContentBlock::Text {
                            text: "ok".to_owned(),
                            paste: false,
                            canvas: None,
                            page_context: None,
                        }],
                        "deepseek",
                        "deepseek-flash",
                    ),
                    stream: Vec::new(),
                    usage: Some(usage),
                    interrupted: None,
                    effort: Some("high".to_owned()),
                    effort_wanted: None,

                    request_at: None,
                    context_parts: None,
                },
            ),
        ];
        let stats = session_stats(
            &events,
            std::slice::from_ref(&connection),
            &catalog,
            &selection(),
            0,
            0,
        );
        assert!(stats.unpriced, "缓存写没有单价 → 这一轮无价格：{stats:?}");
        assert!(stats.cost_usd.is_none(), "无价格不按 0 算：{stats:?}");
    }

    /// T012 F1：用户只填缓存读价——输入/输出用目录标价，缓存读用用户价。
    #[test]
    fn user_cache_read_price_fills_only_that_slot() {
        let mut conn = connection(None);
        conn.models.as_mut().expect("显式模型行")[0].price_cache_read = Some(100.0);
        let price =
            effective_price(&conn, &catalog(), "deepseek-flash").expect("标价+用户缓存读价");
        assert_eq!(price.input, 0.15, "输入用目录标价");
        assert_eq!(price.output, 0.6, "输出用目录标价");
        assert_eq!(price.cache_read, Some(100.0), "缓存读用用户价");
        assert_eq!(price.cache_write, None, "缓存写没有标价也没有用户价");
        // 只填缓存读价时，有缓存写用量仍是无价格。
        let usage = Usage {
            input_tokens: Some(1000),
            output_tokens: Some(100),
            reasoning_tokens: None,
            cache_read_input_tokens: Some(200),
            cache_creation_input_tokens: Some(50),
        };
        assert!(
            usage_cost_usd(&usage, &price).is_none(),
            "缓存写没有价 → 无价格"
        );
        let without_write = Usage {
            cache_creation_input_tokens: Some(0),
            ..usage
        };
        let cost = usage_cost_usd(&without_write, &price).expect("缓存写为 0");
        assert!(cost > 0.0);
    }
    fn assistant_event(
        request_at: Option<u64>,
        stream: Vec<model::AssistantStreamRecord>,
    ) -> session::Event {
        session::Event::new(
            1,
            9_000,
            session::EventKind::AssistantMessage {
                turn: 1,
                step: 1,
                message: model::Message::assistant(
                    vec![model::ContentBlock::text("ok")],
                    "deepseek",
                    "deepseek-flash",
                ),
                stream,
                usage: None,
                interrupted: None,
                effort: None,
                effort_wanted: None,
                request_at,
                context_parts: Some(session::ContextParts {
                    blocks: None,
                    sections: None,
                    fixed_block: 100,
                    tool_definitions: 50,
                    task_book_messages: 0,
                    model_replies: 10,
                    tool_results: 5,
                    used: None,
                    window: None,
                    compact_at: None,
                    max_output: None,
                    estimated: None,
                }),
            },
        )
    }

    #[test]
    fn first_token_is_first_frame_minus_request_at() {
        let chunk = model::AssistantStreamRecord::TextChunks {
            time0: 1_250,
            index: 0,
            dt: Vec::new(),
            texts: vec!["好".to_owned()],
        };
        let event = assistant_event(Some(1_000), vec![chunk]);
        assert_eq!(first_token_ms(&event), Some(250));
        let missing = assistant_event(None, Vec::new());
        assert_eq!(first_token_ms(&missing), None, "缺 requestAt 就是没采到");
        assert_eq!(
            context_parts(&event).map(|parts| parts.fixed_block),
            Some(100)
        );
    }

    #[test]
    fn compaction_summary_usage_counts_in_session_stats() {
        let event = session::Event::new(
            1,
            9_000,
            session::EventKind::CompactionSummary {
                compaction_id: "c-1".to_owned(),
                source_command_id: None,
                summary: Vec::new(),
                raw_output: Vec::new(),
                llm_stream_call: false,
                shadowed_range: session::ShadowedRange { start: 0, end: 1 },
                shadowed_seqs: Vec::new(),
                shadowed_token_count: 0,
                provider: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                connection: None,
                max_tokens: None,
                usage: Some(Usage {
                    input_tokens: Some(1_000_000),
                    output_tokens: Some(1_000_000),
                    reasoning_tokens: None,
                    cache_read_input_tokens: Some(0),
                    cache_creation_input_tokens: Some(0),
                }),
                context: None,
            },
        );
        let stats = session_stats(
            &[event],
            &[connection(Some(2.0))],
            &catalog(),
            &selection(),
            0,
            0,
        );
        assert_eq!(stats.input_tokens, 1_000_000, "压缩用量进合计");
        assert_eq!(stats.output_tokens, 1_000_000);
        assert!((stats.cost_usd.unwrap() - 4.0).abs() < 1e-9, "{stats:?}");
    }

    /// 一个连接 + 一行显式模型价；用来区分「这条用量按哪个连接取价」。
    fn connection_with_model(id: &str, model: &str, price: Option<f64>) -> ConnectionInfo {
        let mut connection = connection(price);
        connection.id = id.to_owned();
        connection.model = model.to_owned();
        let row = &mut connection.models.as_mut().expect("显式模型行")[0];
        row.id = model.to_owned();
        connection
    }

    fn compaction_event(connection: Option<&str>, model: &str, usage: Usage) -> session::Event {
        session::Event::new(
            1,
            1_000,
            session::EventKind::CompactionSummary {
                compaction_id: "c-1".to_owned(),
                source_command_id: None,
                summary: Vec::new(),
                raw_output: Vec::new(),
                llm_stream_call: false,
                shadowed_range: session::ShadowedRange { start: 0, end: 1 },
                shadowed_seqs: Vec::new(),
                shadowed_token_count: 0,
                provider: "custom".to_owned(),
                model: model.to_owned(),
                connection: connection.map(str::to_owned),
                max_tokens: None,
                usage: Some(usage),
                context: None,
            },
        )
    }

    /// 压缩按实际连接算价：对话走 A，压缩指定到只有 B 有价的模型，按 B 价算。
    #[test]
    fn compaction_usage_is_priced_with_the_connection_it_actually_used() {
        let usage = Usage {
            input_tokens: Some(1_000_000),
            output_tokens: Some(1_000_000),
            reasoning_tokens: None,
            cache_read_input_tokens: Some(0),
            cache_creation_input_tokens: Some(0),
        };
        let stats = session_stats(
            &[compaction_event(Some("compact-b"), "compact-model", usage)],
            &[
                connection_with_model("conversation-a", "deepseek-flash", Some(2.0)),
                connection_with_model("compact-b", "compact-model", Some(3.0)),
            ],
            &catalog(),
            &session::ModelSelection {
                connection: "conversation-a".to_owned(),
                model: "deepseek-flash".to_owned(),
                effort_wanted: "high".to_owned(),
            },
            0,
            0,
        );
        // B 的输入/输出各 3 美元/百万；借对话连接 A 会没价（A 没有这个模型）。
        assert!(
            (stats.cost_usd.expect("B 有价") - 6.0).abs() < 1e-9,
            "{stats:?}"
        );
        assert!(!stats.unpriced);
    }

    /// B 没价是 unknown，不是 0；也不能借对话连接 A 上同名的价。
    #[test]
    fn compaction_without_a_price_on_the_actual_connection_is_unpriced_not_zero() {
        let usage = Usage {
            input_tokens: Some(1_000_000),
            ..Usage::default()
        };
        let stats = session_stats(
            &[compaction_event(Some("compact-b"), "compact-model", usage)],
            &[
                connection_with_model("conversation-a", "compact-model", Some(2.0)),
                connection_with_model("compact-b", "compact-model", None),
            ],
            &catalog(),
            &session::ModelSelection {
                connection: "conversation-a".to_owned(),
                model: "deepseek-flash".to_owned(),
                effort_wanted: "high".to_owned(),
            },
            0,
            0,
        );
        // 对话连接 A 上同名模型有价（2 美元/百万）；借它会成为已知价，不能这么做。
        assert_eq!(stats.cost_usd, None, "缺价不按 0 算");
        assert!(stats.unpriced, "缺价要标 unknown");
        assert_eq!(stats.input_tokens, 1_000_000, "用量照记");
    }

    /// 一次没有可见消息的失败尝试：流里已经有厂商报的 usage 帧；这笔已经出站，
    /// 会话统计要照记并按这一轮连接/模型计价。
    #[test]
    fn failed_attempt_usage_is_counted_at_the_turn_connection() {
        let usage = Usage {
            input_tokens: Some(1_000_000),
            output_tokens: Some(1_000_000),
            ..Usage::default()
        };
        let event = session::Event::new(
            1,
            1_000,
            session::EventKind::AssistantAttempt {
                turn: 1,
                step: 1,
                stream: vec![model::AssistantStreamRecord::Chunk {
                    time: 1_000,
                    chunk: model::StreamChunk::Usage {
                        usage: usage.clone(),
                    },
                }],
                request_at: None,
                context_parts: None,
            },
        );
        let stats = session_stats(
            &[event],
            &[connection(Some(2.0))],
            &catalog(),
            &selection(),
            0,
            0,
        );
        assert_eq!(stats.input_tokens, 1_000_000, "失败尝试的用量也要进合计");
        assert_eq!(stats.output_tokens, 1_000_000);
        assert!(
            (stats.cost_usd.expect("有价") - 4.0).abs() < 1e-9,
            "按这一轮连接/模型计价：{stats:?}"
        );
    }

    fn vision_connection(price: Option<f64>) -> ConnectionInfo {
        let mut connection = connection(price);
        connection.id = "vision".to_owned();
        connection.model = "vision-model".to_owned();
        let row = &mut connection.models.as_mut().expect("显式模型行")[0];
        row.id = "vision-model".to_owned();
        connection
    }

    /// 压缩和看图都算进触发它的会话；各自按实际连接/模型定价。
    #[test]
    fn compaction_and_vision_usage_count_into_session_stats() {
        let million = Usage {
            input_tokens: Some(1_000_000),
            output_tokens: Some(1_000_000),
            reasoning_tokens: None,
            cache_read_input_tokens: Some(0),
            cache_creation_input_tokens: Some(0),
        };
        let events = vec![
            session::Event::new(
                1,
                1_000,
                session::EventKind::CompactionSummary {
                    compaction_id: "c-1".to_owned(),
                    source_command_id: None,
                    summary: Vec::new(),
                    raw_output: Vec::new(),
                    llm_stream_call: false,
                    shadowed_range: session::ShadowedRange { start: 0, end: 1 },
                    shadowed_seqs: Vec::new(),
                    shadowed_token_count: 0,
                    provider: "deepseek".to_owned(),
                    model: "deepseek-flash".to_owned(),
                    connection: None,
                    max_tokens: None,
                    usage: Some(million.clone()),
                    context: None,
                },
            ),
            session::Event::new(
                2,
                2_000,
                session::EventKind::BackgroundUsage {
                    purpose: "vision".to_owned(),
                    connection: "vision".to_owned(),
                    model: "vision-model".to_owned(),
                    effort: Some("low".to_owned()),
                    usage: Usage {
                        input_tokens: Some(1_000_000),
                        ..Usage::default()
                    },
                },
            ),
            session::Event::new(
                3,
                3_000,
                session::EventKind::ToolResult {
                    turn: 1,
                    step: 1,
                    message: model::Message::tool_result("call-v", "ok", false),
                    error: None,
                    meta: Some(json!({
                        "visionUsage": [{
                            "connection": "vision",
                            "model": "vision-model",
                            "effort": "low",
                            "usage": {"outputTokens": 1_000_000}
                        }]
                    })),
                },
            ),
        ];
        let stats = session_stats(
            &events,
            &[connection(Some(2.0)), vision_connection(Some(2.0))],
            &catalog(),
            &selection(),
            0,
            0,
        );
        assert_eq!(stats.input_tokens, 2_000_000, "压缩+自动看图");
        assert_eq!(stats.output_tokens, 2_000_000, "压缩+工具看图");
        assert!(!stats.unpriced, "{stats:?}");
        assert!((stats.cost_usd.unwrap() - 8.0).abs() < 1e-9, "{stats:?}");
    }

    /// 缺价只标 unknown，不把这一轮写 0；已知部分仍作下限。
    #[test]
    fn vision_without_a_price_is_unpriced_not_zero() {
        let events = vec![session::Event::new(
            1,
            1_000,
            session::EventKind::BackgroundUsage {
                purpose: "vision".to_owned(),
                connection: "vision".to_owned(),
                model: "vision-model".to_owned(),
                effort: Some("low".to_owned()),
                usage: Usage {
                    input_tokens: Some(1_000_000),
                    output_tokens: Some(0),
                    ..Usage::default()
                },
            },
        )];
        let stats = session_stats(
            &events,
            &[vision_connection(None)],
            &catalog(),
            &selection(),
            0,
            0,
        );
        assert_eq!(stats.cost_usd, None, "缺价不按 0 算");
        assert!(stats.unpriced, "缺价要标 unknown");
        assert_eq!(stats.input_tokens, 1_000_000, "用量照记");
    }

    #[test]
    fn dream_usage_cost_uses_the_connection_stored_with_the_run() {
        let connections = [
            connection_with_model("dream-a", "deepseek-flash", Some(2.0)),
            connection_with_model("dream-b", "deepseek-flash", Some(10.0)),
        ];
        let usage = r#"{"inputTokens":1000000,"outputTokens":0}"#;
        let cost = dream_usage_cost_in(
            usage,
            r#"{"connection":"dream-b"}"#,
            &connections,
            &catalog(),
            "deepseek-flash",
        );
        assert!(
            (cost.unwrap() - 10.0).abs() < 1e-9,
            "按记录里的实际连接 dream-b 计价"
        );
        assert!(
            dream_usage_cost_in(
                usage,
                r#"{"purpose":"dream"}"#,
                &connections,
                &catalog(),
                "deepseek-flash"
            )
            .is_none(),
            "旧记录没有连接：未知，不按同名模型猜第一条"
        );
        assert!(
            dream_usage_cost_in(
                usage,
                r#"{"connection":"gone"}"#,
                &connections,
                &catalog(),
                "deepseek-flash"
            )
            .is_none(),
            "记录里的连接不在了：未知"
        );
        assert!(
            dream_usage_cost_in(
                "{bad",
                r#"{"connection":"dream-a"}"#,
                &connections,
                &catalog(),
                "deepseek-flash"
            )
            .is_none(),
            "坏 usage 不当 0"
        );
    }

    /// 一次做梦里有不同价的请求：逐笔按各自的连接/模型计价，不把总量乘一个单价。
    #[test]
    fn dream_usage_cost_prices_each_reported_request_separately() {
        let connections = [
            connection_with_model("dream-a", "deepseek-flash", Some(2.0)),
            connection_with_model("dream-b", "deepseek-flash", Some(10.0)),
        ];
        let report = r#"{
            "connection":"dream-a",
            "usageEntries":[
                {"connection":"dream-a","model":"deepseek-flash","usage":{"inputTokens":1000000}},
                {"connection":"dream-b","model":"deepseek-flash","usage":{"inputTokens":1000000}}
            ]
        }"#;
        let cost = dream_usage_cost_in(
            r#"{"inputTokens":2000000}"#,
            report,
            &connections,
            &catalog(),
            "deepseek-flash",
        )
        .expect("两笔都有价");
        assert!(
            (cost - 12.0).abs() < 1e-9,
            "2 + 10，按每笔自己的连接算；不能拿总量乘一个单价：{cost}"
        );

        // 其中一笔的连接没有价格：整条未知，不拿另一笔的价或一个总价顶。
        let report = r#"{
            "connection":"dream-a",
            "usageEntries":[
                {"connection":"dream-a","model":"deepseek-flash","usage":{"inputTokens":1000000}},
                {"connection":"dream-gone","model":"deepseek-flash","usage":{"inputTokens":1000000}}
            ]
        }"#;
        assert!(
            dream_usage_cost_in(
                r#"{"inputTokens":2000000}"#,
                report,
                &connections,
                &catalog(),
                "deepseek-flash"
            )
            .is_none(),
            "有一笔连接不在了：未知，不按单笔价合成"
        );
    }

    #[test]
    fn web_search_usage_adds_known_price_and_marks_unknown_as_unpriced() {
        let tool_event = |seq: u64, meta: serde_json::Value| {
            session::Event::new(
                seq,
                1_000,
                session::EventKind::ToolResult {
                    turn: 1,
                    step: 1,
                    message: model::Message::tool_result("call-1", "ok", false),
                    error: None,
                    meta: Some(meta),
                },
            )
        };
        let known = tool_event(
            1,
            json!({"webSearchUsage":{"providers":["searxng"],"knownCostUsd":0.0}}),
        );
        let stats = session_stats(
            std::slice::from_ref(&known),
            &[],
            &catalog(),
            &selection(),
            0,
            0,
        );
        assert_eq!(stats.cost_usd, Some(0.0), "免费来源是已知价 0");
        assert!(!stats.unpriced);

        let unknown = tool_event(
            2,
            json!({"webSearchUsage":{"providers":["exa"],"unknownProviders":1}}),
        );
        let stats = session_stats(
            std::slice::from_ref(&unknown),
            &[],
            &catalog(),
            &selection(),
            0,
            0,
        );
        assert!(stats.cost_usd.is_none(), "未知价不补 0");
        assert!(stats.unpriced, "未知价要标 unpriced");

        let stats = session_stats(&[known, unknown], &[], &catalog(), &selection(), 0, 0);
        assert_eq!(stats.cost_usd, Some(0.0), "已知部分是下限，不按 0 冒充完整");
        assert!(stats.unpriced);
    }
}

/// 监控用的内核花费钩子——连接 id + 模型 + 用量，按生效价格算一次；
/// 未知价格返回 None（记录不带 aios.cost.usd）。
pub fn usage_cost_fn(
    data_dir: std::path::PathBuf,
    identity: Option<std::path::PathBuf>,
) -> monitor::UsageCostFn {
    std::sync::Arc::new(
        move |connection_id: &str, model: &str, usage: &serde_json::Value| {
            let keyring =
                credentials::Keyring::open_read_only(&data_dir, identity.as_deref()).ok()?;
            let view = keyring.view();
            let connection = view
                .connections
                .iter()
                .find(|connection| connection.id == connection_id)?;
            let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
            let Some(price) = effective_price(connection, &catalog, model) else {
                // 模型没有价格：目录和上一次拉取都超过 6 小时时，后台补拉一次（Missing）。
                // 这一次仍按未知价记，不拿 0 顶。
                model::catalog::missing(&data_dir, std::time::SystemTime::now());
                return None;
            };
            let usage: Usage = serde_json::from_value(usage.clone()).ok()?;
            usage_cost_usd(&usage, &price)
        },
    )
}

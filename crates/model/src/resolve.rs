//! 每轮模型取值：目录 → 借来的同名模型 → 缺省值，每项带来源。
//!
//! 这是每轮模型设置的唯一纯解析接缝：输入目录、连接对应的 provider、模型 id、用户覆盖，
//! 输出这一轮的窗口、输出上限、推理类型、档位表和能不能看图。调用方（服务读面、
//! begin_turn）不自己拼这些值。

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;

use crate::catalog::{CatalogModel, CatalogProvider, CatalogSnapshot, ReasoningOption};

/// 不知道窗口时的缺省值（opencode 的缺省；D219）。
pub const DEFAULT_CONTEXT_WINDOW: u64 = 200_000;
/// 不知道输出上限时的缺省值（opencode outputLimit）。
pub const DEFAULT_OUTPUT_LIMIT: u64 = 32_000;
/// 单次请求输出上限的硬顶。
pub const MAX_OUTPUT_LIMIT: u64 = 256_000;
/// 按窗口剩余收的时候至少留这么多输出（opencode OUTPUT_TOKEN_MIN）。
pub const MIN_OUTPUT_LIMIT: u64 = 1_024;

/// 改了会断下一轮消息缓存的项（Anthropic 提示缓存文档：thinking 参数和 effort 设置一改，
/// 消息缓存失效）。设置读面、写回执和 Kind 卡用同一句。
pub const CACHE_BREAK_NOTICE: &str = "下一轮的消息缓存会失效";
/// 上述几项在线上/写命令里的字段名（camelCase）。
pub const CACHE_BREAK_FIELDS: &[&str] = &["reasoningKind", "efforts", "effortTable", "effort"];

/// 一项值的来源。页面按这四个值显示「你改的/目录/借来的/缺省值」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    User,
    Catalog,
    Borrowed,
    Default,
}

/// 带来源的数字（窗口、输出上限）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct NumberValue {
    pub value: u64,
    pub source: Source,
}

/// 带来源的布尔值（能不能看图）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct BoolValue {
    pub value: bool,
    pub source: Source,
}

/// 思考类型（目录 reasoning_options 的类型；什么都不知道时按 effort 给三档）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningKind {
    /// 知道不思考。
    None,
    /// 档放进 output_config.effort，同时发预算。
    Effort,
    /// 只发预算。
    BudgetTokens,
    /// 只开关。
    Toggle,
}

impl ReasoningKind {
    /// 存储/写命令里的规范字符串（和 serde 的 snake_case 一致）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Effort => "effort",
            Self::BudgetTokens => "budget_tokens",
            Self::Toggle => "toggle",
        }
    }

    /// 只认规范字符串；写坏的存储值落到下一层，不猜。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "none" => Some(Self::None),
            "effort" => Some(Self::Effort),
            "budget_tokens" => Some(Self::BudgetTokens),
            "toggle" => Some(Self::Toggle),
            _ => None,
        }
    }
}

/// 这一轮推理类型和可选档。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ReasoningValue {
    pub kind: ReasoningKind,
    /// 能选的档；空 = 会思考但没有命名档，或知道不思考。
    pub efforts: Vec<String>,
    pub source: Source,
}

/// 档位表的一档：档名 + 请求体字段和请求头。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EffortVariant {
    pub name: String,
    /// 发请求时叠进请求体的字段（Anthropic Messages 默认表用 wire 名字）。
    #[serde(default)]
    #[ts(type = "Record<string, unknown>")]
    pub body: Value,
    /// 发请求时叠上的请求头。
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

/// 档位表：默认按当前协议生成，用户改过的整表覆盖。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct EffortTable {
    pub variants: Vec<EffortVariant>,
    pub source: Source,
}

/// 服务注入给 begin_turn 的解析函数：传模型 id，返回这一轮的取值。
pub type ModelResolver = Arc<dyn Fn(&str) -> ModelResolution + Send + Sync>;

/// 一轮的模型取值结果；每项都带来源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelResolution {
    pub context_window: NumberValue,
    pub max_tokens: NumberValue,
    pub reasoning: ReasoningValue,
    pub effort_table: EffortTable,
    pub images: BoolValue,
}

impl Default for ModelResolution {
    fn default() -> Self {
        let reasoning = ReasoningValue {
            kind: ReasoningKind::Effort,
            efforts: default_efforts(),
            source: Source::Default,
        };
        Self {
            context_window: NumberValue {
                value: DEFAULT_CONTEXT_WINDOW,
                source: Source::Default,
            },
            max_tokens: NumberValue {
                value: DEFAULT_OUTPUT_LIMIT,
                source: Source::Default,
            },
            effort_table: EffortTable {
                variants: default_table(&reasoning),
                source: Source::Default,
            },
            reasoning,
            images: BoolValue {
                value: false,
                source: Source::Default,
            },
        }
    }
}

/// 用户/调用方给的覆盖；None = 没改，落到目录/借来的/缺省值。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelOverrides {
    pub context_window: Option<u64>,
    pub max_tokens: Option<u64>,
    /// 厂商 /v1/models 列表给的窗口；连接存下的列表比 models.dev 更贴近这家服务，
    /// 记在目录层（source=catalog）。
    pub vendor_context_window: Option<u64>,
    /// 厂商列表给的输出上限；同样记目录层。
    pub vendor_max_tokens: Option<u64>,
    /// 用户写的输入模态；Some(空表) = 明确看不了图。
    pub input: Option<Vec<String>>,
    pub reasoning_kind: Option<ReasoningKind>,
    pub efforts: Option<Vec<String>>,
    pub effort_table: Option<Vec<EffortVariant>>,
}

/// 某一项坏掉时记下的事实；由服务写进运维日志，其他项照常解析。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub field: String,
    pub reason: String,
}

/// 解析结果和坏项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub resolution: ModelResolution,
    pub problems: Vec<Problem>,
}

fn default_efforts() -> Vec<String> {
    vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()]
}

/// 去掉厂商前缀的模型 id（Magpie bareID）：小写，取最后一个 `/` 之后。
pub fn bare_id(id: &str) -> String {
    let lower = id.to_ascii_lowercase();
    lower
        .rsplit_once('/')
        .map(|(_, tail)| tail.to_owned())
        .unwrap_or(lower)
}

/// 解析一轮取值。
pub fn resolve(
    catalog: &CatalogSnapshot,
    provider: &str,
    model: &str,
    overrides: &ModelOverrides,
) -> Outcome {
    let mut problems = Vec::new();
    let own = own_model(catalog, provider, model);
    let borrowed = borrowed_models(catalog, provider, model);
    let window = resolve_window(own, &borrowed, overrides, &mut problems);
    let max_tokens = resolve_output(own, &borrowed, overrides, &mut problems);
    let mut reasoning = resolve_reasoning(own, &borrowed, overrides);
    // 用户删/加档也改档位列表本身，不只改表；否则发送时还会按目录旧档发。
    if let Some(efforts) = &overrides.efforts
        && reasoning.kind == ReasoningKind::Effort
    {
        reasoning.efforts = efforts.clone();
        reasoning.source = Source::User;
    }
    let images = resolve_images(own, &borrowed, overrides, &mut problems);
    let effort_table = resolve_table(&reasoning, overrides, &mut problems);
    Outcome {
        resolution: ModelResolution {
            context_window: window,
            max_tokens,
            reasoning,
            effort_table,
            images,
        },
        problems,
    }
}

/// 按窗口剩余收这一轮输出上限（opencode outputLimit：预留 1% 窗口，最少 1024）。
pub fn output_limit_for_turn(requested: u64, window: u64, prompt_tokens: u64) -> u64 {
    let requested = requested.min(MAX_OUTPUT_LIMIT);
    if window == 0 {
        return requested;
    }
    let room = window
        .saturating_sub(window / 100)
        .saturating_sub(prompt_tokens);
    requested.min(room.max(MIN_OUTPUT_LIMIT))
}

fn own_model<'a>(
    catalog: &'a CatalogSnapshot,
    provider: &str,
    model: &str,
) -> Option<(&'a CatalogProvider, &'a CatalogModel)> {
    let provider = catalog.provider(provider)?;
    if let Some(exact) = provider.models.get(model) {
        return Some((provider, exact));
    }
    let wanted = bare_id(model);
    provider
        .models
        .values()
        .find(|candidate| bare_id(&candidate.id) == wanted)
        .map(|found| (provider, found))
}

fn borrowed_models<'a>(
    catalog: &'a CatalogSnapshot,
    provider: &str,
    model: &str,
) -> Vec<(&'a CatalogProvider, &'a CatalogModel)> {
    let wanted = bare_id(model);
    let mut found = Vec::new();
    for (provider_id, candidate_provider) in &catalog.providers {
        if provider_id == provider {
            continue;
        }
        // 一家厂商只投一票：同一家把同一个模型列成两个前缀不同的 id 时，不重复计票。
        let mut exact = None;
        let mut bare = None;
        for candidate in candidate_provider.models.values() {
            if candidate.id == model {
                exact = Some(candidate);
                break;
            }
            if bare.is_none() && bare_id(&candidate.id) == wanted {
                bare = Some(candidate);
            }
        }
        if let Some(candidate) = exact.or(bare) {
            found.push((candidate_provider, candidate));
        }
    }
    found
}

fn majority_number(values: impl Iterator<Item = u64>) -> Option<u64> {
    let mut votes: BTreeMap<u64, usize> = BTreeMap::new();
    for value in values.filter(|value| *value > 0) {
        *votes.entry(value).or_default() += 1;
    }
    let mut best: Option<(u64, usize)> = None;
    for (value, count) in votes {
        let take = match best {
            None => true,
            Some((best_value, best_count)) => {
                count > best_count || (count == best_count && value < best_value)
            }
        };
        if take {
            best = Some((value, count));
        }
    }
    best.map(|(value, _)| value)
}

fn resolve_window(
    own: Option<(&CatalogProvider, &CatalogModel)>,
    borrowed: &[(&CatalogProvider, &CatalogModel)],
    overrides: &ModelOverrides,
    problems: &mut Vec<Problem>,
) -> NumberValue {
    if let Some(value) = overrides.context_window {
        if value == 0 {
            problems.push(Problem {
                field: "contextWindow".to_owned(),
                reason: "覆盖的窗口是 0".to_owned(),
            });
        } else {
            return NumberValue {
                value,
                source: Source::User,
            };
        }
    }
    if let Some(value) = overrides.vendor_context_window.filter(|value| *value > 0) {
        return NumberValue {
            value,
            source: Source::Catalog,
        };
    }
    if let Some((_, model)) = own
        && let Some(value) = model.limit.context.filter(|value| *value > 0)
    {
        return NumberValue {
            value,
            source: Source::Catalog,
        };
    }
    if let Some(value) =
        majority_number(borrowed.iter().filter_map(|(_, model)| model.limit.context))
    {
        return NumberValue {
            value,
            source: Source::Borrowed,
        };
    }
    NumberValue {
        value: DEFAULT_CONTEXT_WINDOW,
        source: Source::Default,
    }
}

fn resolve_output(
    own: Option<(&CatalogProvider, &CatalogModel)>,
    borrowed: &[(&CatalogProvider, &CatalogModel)],
    overrides: &ModelOverrides,
    problems: &mut Vec<Problem>,
) -> NumberValue {
    if let Some(value) = overrides.max_tokens {
        if value == 0 {
            problems.push(Problem {
                field: "maxTokens".to_owned(),
                reason: "覆盖的输出上限是 0".to_owned(),
            });
        } else {
            return NumberValue {
                value: value.min(MAX_OUTPUT_LIMIT),
                source: Source::User,
            };
        }
    }
    if let Some(value) = overrides.vendor_max_tokens.filter(|value| *value > 0) {
        return NumberValue {
            value: value.min(MAX_OUTPUT_LIMIT),
            source: Source::Catalog,
        };
    }
    if let Some((_, model)) = own
        && let Some(value) = model.limit.output.filter(|value| *value > 0)
    {
        return NumberValue {
            value: value.min(MAX_OUTPUT_LIMIT),
            source: Source::Catalog,
        };
    }
    if let Some(value) =
        majority_number(borrowed.iter().filter_map(|(_, model)| model.limit.output))
    {
        return NumberValue {
            value: value.min(MAX_OUTPUT_LIMIT),
            source: Source::Borrowed,
        };
    }
    NumberValue {
        value: DEFAULT_OUTPUT_LIMIT,
        source: Source::Default,
    }
}

fn model_reasoning(model: &CatalogModel) -> ReasoningKind {
    let has_effort = model
        .reasoning_options
        .iter()
        .any(|option| matches!(option, ReasoningOption::Effort { values } if !values.is_empty()));
    if has_effort {
        return ReasoningKind::Effort;
    }
    if model
        .reasoning_options
        .iter()
        .any(|option| matches!(option, ReasoningOption::BudgetTokens { .. }))
    {
        return ReasoningKind::BudgetTokens;
    }
    if model
        .reasoning_options
        .iter()
        .any(|option| matches!(option, ReasoningOption::Toggle))
        || model.reasoning
    {
        return ReasoningKind::Toggle;
    }
    ReasoningKind::None
}

fn resolve_reasoning(
    own: Option<(&CatalogProvider, &CatalogModel)>,
    borrowed: &[(&CatalogProvider, &CatalogModel)],
    overrides: &ModelOverrides,
) -> ReasoningValue {
    if let Some(kind) = overrides.reasoning_kind {
        // 只改类型、没同时改档位表时：类型和目录/借来的一样就保留那几档（改 toggle→effort
        // 这种真换类型才按新类型给缺省档）。把「改类型」误当成「删档」会让 M4 从五档掉回三档。
        let base = resolve_reasoning(own, borrowed, &ModelOverrides::default());
        let efforts = overrides.efforts.clone().unwrap_or_else(|| {
            if base.kind == kind {
                base.efforts
            } else {
                match kind {
                    ReasoningKind::Effort => default_efforts(),
                    ReasoningKind::None | ReasoningKind::BudgetTokens | ReasoningKind::Toggle => {
                        Vec::new()
                    }
                }
            }
        });
        return ReasoningValue {
            kind,
            efforts,
            source: Source::User,
        };
    }
    if let Some((provider, model)) = own {
        let kind = model_reasoning(model);
        let efforts = match kind {
            ReasoningKind::Effort => crate::catalog::levels(provider, model),
            ReasoningKind::None | ReasoningKind::BudgetTokens | ReasoningKind::Toggle => Vec::new(),
        };
        return ReasoningValue {
            kind,
            efforts,
            source: Source::Catalog,
        };
    }
    if borrowed.is_empty() {
        return ModelResolution::default().reasoning;
    }
    let mut thinks = 0i64;
    let mut levels: Vec<Vec<String>> = Vec::new();
    let mut budget_votes = 0usize;
    let mut toggle_votes = 0usize;
    for (provider, model) in borrowed {
        let kind = model_reasoning(model);
        if kind == ReasoningKind::None {
            thinks -= 1;
        } else {
            thinks += 1;
        }
        match kind {
            ReasoningKind::Effort => {
                let listed = crate::catalog::levels(provider, model);
                if !listed.is_empty() {
                    levels.push(listed);
                } else {
                    toggle_votes += 1;
                }
            }
            ReasoningKind::BudgetTokens => budget_votes += 1,
            ReasoningKind::Toggle => toggle_votes += 1,
            ReasoningKind::None => {}
        }
    }
    if thinks <= 0 {
        return ReasoningValue {
            kind: ReasoningKind::None,
            efforts: Vec::new(),
            source: Source::Borrowed,
        };
    }
    if !levels.is_empty() {
        return ReasoningValue {
            kind: ReasoningKind::Effort,
            efforts: majority_list(levels),
            source: Source::Borrowed,
        };
    }
    // 没有命名档时按多数厂商的推理类型；平票按 toggle（只开关，不替厂商编预算）。
    let kind = if budget_votes > toggle_votes {
        ReasoningKind::BudgetTokens
    } else {
        ReasoningKind::Toggle
    };
    ReasoningValue {
        kind,
        efforts: Vec::new(),
        source: Source::Borrowed,
    }
}

/// 多数厂商给的档表；平票取更短的，再按字典序，结果不随遍历顺序变。
fn majority_list(lists: Vec<Vec<String>>) -> Vec<String> {
    let mut votes: BTreeMap<Vec<String>, usize> = BTreeMap::new();
    for list in lists {
        *votes.entry(list).or_default() += 1;
    }
    let mut best: Option<(Vec<String>, usize)> = None;
    for (list, count) in votes {
        let take = match &best {
            None => true,
            Some((best_list, best_count)) => {
                count > *best_count
                    || (count == *best_count
                        && (list.len() < best_list.len()
                            || (list.len() == best_list.len() && list < *best_list)))
            }
        };
        if take {
            best = Some((list, count));
        }
    }
    best.map(|(list, _)| list).unwrap_or_default()
}

fn resolve_images(
    own: Option<(&CatalogProvider, &CatalogModel)>,
    borrowed: &[(&CatalogProvider, &CatalogModel)],
    overrides: &ModelOverrides,
    _problems: &mut Vec<Problem>,
) -> BoolValue {
    if let Some(input) = &overrides.input {
        return BoolValue {
            value: input.iter().any(|item| item == "image"),
            source: Source::User,
        };
    }
    if let Some((_, model)) = own {
        return BoolValue {
            value: sees_images(model),
            source: Source::Catalog,
        };
    }
    if borrowed.is_empty() {
        return ModelResolution::default().images;
    }
    let mut score = 0i64;
    for (_, model) in borrowed {
        if sees_images(model) {
            score += 1;
        } else {
            score -= 1;
        }
    }
    BoolValue {
        value: score > 0,
        source: Source::Borrowed,
    }
}

fn sees_images(model: &CatalogModel) -> bool {
    model.modalities.input.iter().any(|item| item == "image")
}

fn resolve_table(
    reasoning: &ReasoningValue,
    overrides: &ModelOverrides,
    problems: &mut Vec<Problem>,
) -> EffortTable {
    let levels: &[String] = if reasoning.kind == ReasoningKind::Effort {
        overrides.efforts.as_deref().unwrap_or(&reasoning.efforts)
    } else {
        &reasoning.efforts
    };
    let mut variants = table_for(reasoning.kind, levels);
    let mut source = if overrides.efforts.is_some() && reasoning.kind == ReasoningKind::Effort {
        Source::User
    } else {
        reasoning.source
    };
    if let Some(user_variants) = &overrides.effort_table {
        for variant in user_variants {
            if let Some(reason) = variant_problem(variant) {
                problems.push(Problem {
                    field: "effortTable".to_owned(),
                    reason,
                });
                continue;
            }
            match variants.iter_mut().find(|base| base.name == variant.name) {
                Some(base) => {
                    merge_value(&mut base.body, &variant.body);
                    for (name, value) in &variant.headers {
                        base.headers.insert(name.clone(), value.clone());
                    }
                }
                None => variants.push(variant.clone()),
            }
            source = Source::User;
        }
    }
    EffortTable { variants, source }
}

fn table_for(kind: ReasoningKind, levels: &[String]) -> Vec<EffortVariant> {
    match kind {
        ReasoningKind::Effort => levels
            .iter()
            .map(|level| EffortVariant {
                name: level.clone(),
                body: effort_body(level),
                headers: BTreeMap::new(),
            })
            .collect(),
        ReasoningKind::BudgetTokens => ["high", "max"]
            .iter()
            .map(|level| EffortVariant {
                name: (*level).to_owned(),
                body: budget_body(level),
                headers: BTreeMap::new(),
            })
            .collect(),
        ReasoningKind::Toggle => vec![
            EffortVariant {
                name: "none".to_owned(),
                body: json!({"thinking": {"type": "disabled"}}),
                headers: BTreeMap::new(),
            },
            EffortVariant {
                name: "thinking".to_owned(),
                body: json!({
                    "thinking": {
                        "type": "enabled",
                        "budget_tokens": crate::budget_of("high")
                    }
                }),
                headers: BTreeMap::new(),
            },
        ],
        ReasoningKind::None => Vec::new(),
    }
}

fn effort_body(level: &str) -> Value {
    if level == "none" {
        return json!({"thinking": {"type": "disabled"}});
    }
    json!({
        "thinking": {
            "type": "enabled",
            "budget_tokens": crate::budget_of(level)
        },
        "output_config": {"effort": level}
    })
}

fn budget_body(level: &str) -> Value {
    json!({
        "thinking": {
            "type": "enabled",
            "budget_tokens": crate::budget_of(level)
        }
    })
}

/// 逐层合并请求体字段；同名档的新字段叠上去，数组和标量整个替换。
fn merge_value(base: &mut Value, overlay: &Value) {
    match (base, overlay) {
        (Value::Object(base), Value::Object(overlay)) => {
            for (name, value) in overlay {
                match base.get_mut(name) {
                    Some(current) if current.is_object() && value.is_object() => {
                        merge_value(current, value);
                    }
                    _ => {
                        base.insert(name.clone(), value.clone());
                    }
                }
            }
        }
        (base, overlay) => *base = overlay.clone(),
    }
}

/// 一档能不能用：写命令和每轮解析共用同一条判断，别让写入口放行、发送时才丢。
pub fn variant_problem(variant: &EffortVariant) -> Option<String> {
    if variant.name.trim().is_empty() {
        return Some("档名为空".to_owned());
    }
    if !variant.body.is_object() {
        return Some("请求体字段不是对象".to_owned());
    }
    if let Some(field) = cache_field(&variant.body) {
        return Some(format!("缓存相关字段不能改：{field}"));
    }
    if let Some(header) = cache_header(&variant.headers) {
        return Some(format!("缓存相关请求头不能改：{header}"));
    }
    None
}

const CACHE_FIELDS: &[&str] = &[
    "cache_control",
    "cache",
    "prompt_cache_key",
    "prompt_cache_retention",
    "prompt_cache_options",
    "cache_creation_input_tokens",
    "cache_read_input_tokens",
];

fn cache_field(value: &Value) -> Option<&'static str> {
    match value {
        Value::Object(map) => {
            for (name, nested) in map {
                if let Some(field) = CACHE_FIELDS
                    .iter()
                    .find(|field| name.eq_ignore_ascii_case(field))
                {
                    return Some(field);
                }
                if let Some(field) = cache_field(nested) {
                    return Some(field);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(cache_field),
        _ => None,
    }
}

fn cache_header(headers: &BTreeMap<String, String>) -> Option<&'static str> {
    headers.iter().find_map(|(name, value)| {
        (name.eq_ignore_ascii_case("anthropic-beta")
            && value.to_ascii_lowercase().contains("cache"))
        .then_some("anthropic-beta")
    })
}

fn default_table(reasoning: &ReasoningValue) -> Vec<EffortVariant> {
    table_for(reasoning.kind, &reasoning.efforts)
}
#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &[u8] = include_bytes!("../tests/test_data/models.dev-20261204.json");

    fn sample() -> CatalogSnapshot {
        crate::catalog::parse_snapshot(SAMPLE).expect("真实样本")
    }

    fn overrides() -> ModelOverrides {
        ModelOverrides::default()
    }

    fn resolved(catalog: &CatalogSnapshot, provider: &str, model: &str) -> ModelResolution {
        resolve(catalog, provider, model, &overrides()).resolution
    }

    #[test]
    fn unknown_model_uses_the_three_level_effort_default() {
        let plan = resolved(&sample(), "custom", "nobody-serves-this");
        assert_eq!(
            plan.context_window,
            NumberValue {
                value: 200_000,
                source: Source::Default
            }
        );
        assert_eq!(
            plan.max_tokens,
            NumberValue {
                value: 32_000,
                source: Source::Default
            }
        );
        assert_eq!(
            plan.reasoning,
            ReasoningValue {
                kind: ReasoningKind::Effort,
                efforts: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
                source: Source::Default,
            }
        );
        assert_eq!(
            plan.effort_table
                .variants
                .iter()
                .map(|variant| variant.name.as_str())
                .collect::<Vec<_>>(),
            vec!["low", "medium", "high"]
        );
        let high = plan
            .effort_table
            .variants
            .iter()
            .find(|variant| variant.name == "high")
            .expect("high 档");
        assert_eq!(high.body["output_config"]["effort"], "high");
        assert_eq!(high.body["thinking"]["type"], "enabled");
        assert_eq!(
            plan.images,
            BoolValue {
                value: false,
                source: Source::Default
            }
        );
    }

    #[test]
    fn borrows_same_name_from_other_providers_by_majority() {
        let catalog = sample();
        // minimax 和 minimax-cn 都有 M2.7：目录里 custom 没有，借两家同名。
        let plan = resolved(&catalog, "custom", "MiniMax-M2.7");
        assert_eq!(
            plan.context_window,
            NumberValue {
                value: 204_800,
                source: Source::Borrowed
            }
        );
        assert_eq!(
            plan.max_tokens,
            NumberValue {
                value: 131_072,
                source: Source::Borrowed
            }
        );
        assert_eq!(plan.reasoning.kind, ReasoningKind::Toggle);
        assert_eq!(plan.reasoning.source, Source::Borrowed);
        assert_eq!(
            plan.images,
            BoolValue {
                value: false,
                source: Source::Borrowed
            }
        );
        // 带厂商前缀也能按裸 id 借；价格不在解析结果里，不会被借。
        let m4 = resolved(&catalog, "custom", "minimax-cn/MiniMax-M4");
        assert_eq!(
            m4.context_window,
            NumberValue {
                value: 1_000_000,
                source: Source::Borrowed
            }
        );
        assert_eq!(
            m4.max_tokens,
            NumberValue {
                value: 256_000,
                source: Source::Borrowed
            },
            "目录 262144 按 256k 硬顶收"
        );
        assert!(m4.images.value);
        assert_eq!(m4.reasoning.kind, ReasoningKind::Effort);
        assert_eq!(
            m4.reasoning.efforts,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
    }

    #[test]
    fn one_provider_lists_two_spellings_but_votes_once() {
        let raw = br#"{
            "a":{"id":"a","models":{
                "X":{"id":"X","limit":{"context":300000,"output":90000}},
                "a/X":{"id":"a/X","limit":{"context":300000,"output":90000}}
            }},
            "b":{"id":"b","models":{
                "X":{"id":"X","limit":{"context":100000,"output":60000}}
            }}
        }"#;
        let catalog = crate::catalog::parse_snapshot(raw).expect("小目录");
        let plan = resolved(&catalog, "custom", "X");
        assert_eq!(
            plan.context_window,
            NumberValue {
                value: 100_000,
                source: Source::Borrowed
            },
            "a 列两次也只投一票，1:1 平票取小"
        );
        assert_eq!(
            plan.max_tokens,
            NumberValue {
                value: 60_000,
                source: Source::Borrowed
            }
        );
    }

    #[test]
    fn borrowed_ties_take_smaller_numbers_and_majority_levels() {
        let raw = br#"{
            "a":{"id":"a","models":{"X":{"id":"X","reasoning":true,"reasoning_options":[{"type":"effort","values":["low","high"]}],"limit":{"context":300000,"output":100000},"modalities":{"input":["text","image"]}}}},
            "b":{"id":"b","models":{"X":{"id":"X","reasoning":true,"reasoning_options":[{"type":"effort","values":["low","high","max"]}],"limit":{"context":200000,"output":80000},"modalities":{"input":["text"]}}}},
            "c":{"id":"c","models":{"X":{"id":"X","reasoning":true,"reasoning_options":[{"type":"effort","values":["low","high","max"]}],"limit":{"context":100000,"output":60000},"modalities":{"input":["text"]}}}}
        }"#;
        let catalog = crate::catalog::parse_snapshot(raw).expect("小目录");
        let plan = resolved(&catalog, "custom", "X");
        assert_eq!(
            plan.context_window,
            NumberValue {
                value: 100_000,
                source: Source::Borrowed
            },
            "窗口 1:1:1 平票取更小的"
        );
        assert_eq!(
            plan.max_tokens,
            NumberValue {
                value: 60_000,
                source: Source::Borrowed
            },
            "输出 1:1:1 平票取更小的"
        );
        assert_eq!(
            plan.reasoning.efforts,
            vec!["low", "high", "max"],
            "档表 2:1 取多数"
        );
        assert!(!plan.images.value, "看图 1:2 不借；平票按不借");
    }

    #[test]
    fn override_wins_and_a_bad_item_falls_to_the_next_layer() {
        let catalog = sample();
        let mut custom = ModelOverrides {
            context_window: Some(0),
            max_tokens: Some(64_000),
            ..ModelOverrides::default()
        };
        let outcome = resolve(&catalog, "minimax-cn", "MiniMax-M4", &custom);
        assert_eq!(
            outcome.resolution.context_window,
            NumberValue {
                value: 1_000_000,
                source: Source::Catalog
            },
            "坏窗口落回目录"
        );
        assert_eq!(
            outcome.resolution.max_tokens,
            NumberValue {
                value: 64_000,
                source: Source::User
            }
        );
        assert_eq!(outcome.problems.len(), 1);
        assert_eq!(outcome.problems[0].field, "contextWindow");

        custom.context_window = Some(500_000);
        custom.input = Some(vec!["text".to_owned()]);
        let outcome = resolve(&catalog, "minimax-cn", "MiniMax-M4", &custom);
        assert_eq!(
            outcome.resolution.context_window,
            NumberValue {
                value: 500_000,
                source: Source::User
            }
        );
        assert_eq!(
            outcome.resolution.images,
            BoolValue {
                value: false,
                source: Source::User
            },
            "用户说只有文字"
        );
        assert!(outcome.problems.is_empty());
    }

    #[test]
    fn vendor_list_values_sit_in_the_catalog_layer() {
        let custom = ModelOverrides {
            vendor_context_window: Some(222_000),
            vendor_max_tokens: Some(300),
            ..ModelOverrides::default()
        };
        let outcome = resolve(&sample(), "xai", "grok-4.7", &custom);
        assert_eq!(
            outcome.resolution.context_window,
            NumberValue {
                value: 222_000,
                source: Source::Catalog
            },
            "厂商列表给的窗口比 models.dev 更贴近这家服务"
        );
        assert_eq!(
            outcome.resolution.max_tokens,
            NumberValue {
                value: 300,
                source: Source::Catalog
            }
        );
    }

    #[test]
    fn catalog_output_is_capped_and_the_turn_fit_uses_the_window_room() {
        let plan = resolved(&sample(), "xai", "grok-4.7");
        assert_eq!(
            plan.max_tokens,
            NumberValue {
                value: 256_000,
                source: Source::Catalog
            },
            "目录 500k 按 256k 硬顶收"
        );
        assert_eq!(output_limit_for_turn(256_000, 100_000, 0), 99_000);
        assert_eq!(output_limit_for_turn(256_000, 100_000, 90_000), 9_000);
        assert_eq!(
            output_limit_for_turn(256_000, 100_000, 99_500),
            MIN_OUTPUT_LIMIT,
            "窗口塞满时至少留 1024"
        );
        assert_eq!(output_limit_for_turn(32_000, 50_000, 0), 32_000);
    }

    #[test]
    fn known_reasoning_types_keep_their_kind_and_table() {
        let catalog = sample();
        let toggle = resolved(&catalog, "minimax-cn", "MiniMax-M3");
        assert_eq!(toggle.reasoning.kind, ReasoningKind::Toggle);
        assert_eq!(toggle.reasoning.source, Source::Catalog);
        assert_eq!(
            toggle
                .effort_table
                .variants
                .iter()
                .map(|variant| variant.name.as_str())
                .collect::<Vec<_>>(),
            vec!["none", "thinking"]
        );
        let budget = resolved(&catalog, "modelis", "qwen/qwen3.7-plus");
        assert_eq!(budget.reasoning.kind, ReasoningKind::BudgetTokens);
        assert!(budget.reasoning.efforts.is_empty());
        assert_eq!(
            budget
                .effort_table
                .variants
                .iter()
                .map(|variant| variant.name.as_str())
                .collect::<Vec<_>>(),
            vec!["high", "max"],
            "budget_tokens 默认表出 high、max 两档"
        );
        assert!(
            budget.effort_table.variants.iter().all(|variant| {
                variant.body.get("output_config").is_none()
                    && variant.body["thinking"]["budget_tokens"].is_u64()
            }),
            "只发预算，没有 output_config：{:?}",
            budget.effort_table.variants
        );
        let no_thinking = resolved(&catalog, "xai", "grok-4.20-0309-non-reasoning");
        assert_eq!(no_thinking.reasoning.kind, ReasoningKind::None);
    }

    #[test]
    fn user_table_merges_same_names_adds_new_ones_and_drops_levels() {
        let catalog = sample();
        let overrides = ModelOverrides {
            efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
            effort_table: Some(vec![
                EffortVariant {
                    name: "high".to_owned(),
                    body: json!({
                        "temperature": 0.3,
                        "thinking": {"display": "summarized"}
                    }),
                    headers: BTreeMap::from([("x-aios-variant".to_owned(), "high".to_owned())]),
                },
                EffortVariant {
                    name: "turbo".to_owned(),
                    body: json!({"output_config": {"effort": "max"}}),
                    headers: BTreeMap::new(),
                },
            ]),
            ..ModelOverrides::default()
        };
        let outcome = resolve(&catalog, "minimax-cn", "MiniMax-M4", &overrides);
        let plan = outcome.resolution;
        assert!(outcome.problems.is_empty(), "{:?}", outcome.problems);
        assert_eq!(plan.effort_table.source, Source::User);
        assert_eq!(
            plan.effort_table
                .variants
                .iter()
                .map(|variant| variant.name.as_str())
                .collect::<Vec<_>>(),
            vec!["low", "high", "turbo"],
            "删掉 medium/xhigh/max，同名 high 叠上去，新名 turbo 加一档"
        );
        let high = plan
            .effort_table
            .variants
            .iter()
            .find(|variant| variant.name == "high")
            .expect("high");
        assert_eq!(high.body["temperature"], 0.3);
        assert_eq!(high.body["thinking"]["display"], "summarized");
        assert_eq!(high.body["thinking"]["budget_tokens"], 24_000);
        assert_eq!(high.body["output_config"]["effort"], "high");
        assert_eq!(high.headers["x-aios-variant"], "high");
        let turbo = plan
            .effort_table
            .variants
            .iter()
            .find(|variant| variant.name == "turbo")
            .expect("turbo");
        assert_eq!(turbo.body["output_config"]["effort"], "max");
    }

    #[test]
    fn cache_fields_are_locked_out_of_the_table() {
        let catalog = sample();
        let overrides = ModelOverrides {
            effort_table: Some(vec![EffortVariant {
                name: "high".to_owned(),
                body: json!({"cache_control": {"type": "ephemeral"}}),
                headers: BTreeMap::new(),
            }]),
            ..ModelOverrides::default()
        };
        let outcome = resolve(&catalog, "minimax-cn", "MiniMax-M4", &overrides);
        assert_eq!(outcome.resolution.effort_table.source, Source::Catalog);
        assert!(
            outcome
                .resolution
                .effort_table
                .variants
                .iter()
                .all(|variant| variant.body.get("cache_control").is_none())
        );
        assert_eq!(outcome.problems.len(), 1);
        assert_eq!(outcome.problems[0].field, "effortTable");
        assert!(
            outcome.problems[0].reason.contains("cache_control"),
            "{:?}",
            outcome.problems
        );
    }

    #[test]
    fn every_item_reports_one_of_the_four_sources() {
        struct Check<'a> {
            name: &'a str,
            provider: &'a str,
            model: &'a str,
            overrides: ModelOverrides,
            window: Source,
            output: Source,
            reasoning: Source,
            table: Source,
            images: Source,
        }
        let cases = vec![
            Check {
                name: "unknown",
                provider: "custom",
                model: "nobody-serves-this",
                overrides: ModelOverrides::default(),
                window: Source::Default,
                output: Source::Default,
                reasoning: Source::Default,
                table: Source::Default,
                images: Source::Default,
            },
            Check {
                name: "catalog",
                provider: "minimax-cn",
                model: "MiniMax-M4",
                overrides: ModelOverrides::default(),
                window: Source::Catalog,
                output: Source::Catalog,
                reasoning: Source::Catalog,
                table: Source::Catalog,
                images: Source::Catalog,
            },
            Check {
                name: "borrowed",
                provider: "custom",
                model: "MiniMax-M2.7",
                overrides: ModelOverrides::default(),
                window: Source::Borrowed,
                output: Source::Borrowed,
                reasoning: Source::Borrowed,
                table: Source::Borrowed,
                images: Source::Borrowed,
            },
            Check {
                name: "user",
                provider: "minimax-cn",
                model: "MiniMax-M4",
                overrides: ModelOverrides {
                    context_window: Some(300_000),
                    max_tokens: Some(50_000),
                    input: Some(vec!["text".to_owned()]),
                    ..ModelOverrides::default()
                },
                window: Source::User,
                output: Source::User,
                reasoning: Source::Catalog,
                table: Source::Catalog,
                images: Source::User,
            },
        ];
        let catalog = sample();
        for case in cases {
            let outcome = resolve(&catalog, case.provider, case.model, &case.overrides);
            let resolution = outcome.resolution;
            assert_eq!(
                resolution.context_window.source, case.window,
                "{}",
                case.name
            );
            assert_eq!(resolution.max_tokens.source, case.output, "{}", case.name);
            assert_eq!(resolution.reasoning.source, case.reasoning, "{}", case.name);
            assert_eq!(resolution.effort_table.source, case.table, "{}", case.name);
            assert_eq!(resolution.images.source, case.images, "{}", case.name);
        }
    }

    #[test]
    fn user_efforts_regenerate_the_table_with_the_user_source() {
        let catalog = sample();
        let custom = ModelOverrides {
            reasoning_kind: Some(ReasoningKind::Effort),
            efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
            ..ModelOverrides::default()
        };
        let outcome = resolve(&catalog, "minimax-cn", "MiniMax-M4", &custom);
        assert_eq!(outcome.resolution.reasoning.source, Source::User);
        assert_eq!(outcome.resolution.reasoning.efforts, vec!["low", "high"]);
        assert_eq!(outcome.resolution.effort_table.source, Source::User);
        assert_eq!(outcome.resolution.effort_table.variants.len(), 2);
    }

    #[test]
    fn changing_only_the_kind_keeps_the_catalog_levels() {
        let catalog = sample();
        let same_kind = ModelOverrides {
            reasoning_kind: Some(ReasoningKind::Effort),
            ..ModelOverrides::default()
        };
        let plan = resolve(&catalog, "minimax-cn", "MiniMax-M4", &same_kind).resolution;
        assert_eq!(plan.reasoning.source, Source::User);
        assert_eq!(
            plan.reasoning.efforts,
            vec!["low", "medium", "high", "xhigh", "max"],
            "只改类型、类型又和目录一样时不能把五档缩成缺省三档"
        );

        let different_kind = ModelOverrides {
            reasoning_kind: Some(ReasoningKind::Toggle),
            ..ModelOverrides::default()
        };
        let plan = resolve(&catalog, "minimax-cn", "MiniMax-M4", &different_kind).resolution;
        assert_eq!(plan.reasoning.kind, ReasoningKind::Toggle);
        assert!(plan.reasoning.efforts.is_empty(), "toggle 没有命名档");
    }

    #[test]
    fn deleting_a_level_changes_the_reasoning_levels_too() {
        let custom = ModelOverrides {
            efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
            ..ModelOverrides::default()
        };
        let plan = resolve(&sample(), "minimax-cn", "MiniMax-M4", &custom).resolution;
        assert_eq!(plan.reasoning.source, Source::User);
        assert_eq!(plan.reasoning.efforts, vec!["low", "high"]);
        assert_eq!(
            plan.effort_table
                .variants
                .iter()
                .map(|variant| variant.name.as_str())
                .collect::<Vec<_>>(),
            vec!["low", "high"],
            "删掉的档不能留在发送用的档位里"
        );
        assert_eq!(plan.effort_table.source, Source::User);
    }
}

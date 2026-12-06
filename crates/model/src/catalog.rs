//! models.dev 目录：顶层厂商格式、原始字节缓存、内置 gzip、定时拉取和获取可用模型合并。
//!
//! 规则照 Magpie catalog.go：顶层直接是「厂商 id → 厂商」，没有 `providers` 那一层；
//! toggle 加 none 只给 DeepSeek；同 family 借档；budget-only 无档。
//! 缓存存拉下来的原始字节，写临时文件再改名；读的时候缓存 → 内置 gzip → 上一份。
//! 拉取的节奏照 Magpie fresh.go：每小时看一次，超过 24 小时重拉；失败 2 分钟起翻倍，
//! 最长一小时；单飞；模型没有价格时在后台补拉（Missing）。

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::ToolUpdate;

/// models.dev 的目录地址。
pub const MODELS_DEV_URL: &str = "https://models.dev/api.json";
/// 缓存多久算过期（照 Magpie fresh.go 的 staleAfter）。
pub const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// 看一次目录的间隔（freshEvery）。
pub const FRESH_EVERY: Duration = Duration::from_secs(60 * 60);
/// 一次拉取最多等多久（fetchBound）。
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
/// 一次拉取的正文上限（64MB）。
pub const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// 拉取失败后第一次多久重试（retryFirst）。
pub const RETRY_FIRST: Duration = Duration::from_secs(2 * 60);
/// 目录和上一次拉取都超过这个时间，缺价格的调用才在后台补拉（missingAfter）。
pub const MISSING_AFTER: Duration = Duration::from_secs(6 * 60 * 60);
/// 内置 gzip 在 models.dev 被拉下来的时间（Magpie bundled.go 的 bundledAt，
/// 2026-12-02 07:46 UTC）。首次写缓存时把它记成 mtime，过期规则照常去拉新的。
const BUNDLED_AT_SECS: u64 = 1_796_197_560;
/// 内置目录：models.dev 原始 api.json 的 gzip（来源和更新命令见 catalog/README.md）。
const BUNDLED_GZ: &[u8] = include_bytes!("catalog/models.dev.json.gz");

/// 解析一份目录。顶层必须是「厂商 id → 厂商」；旧格式（外面还包一层 `providers`）、
/// 空对象、没有模型的对象都算 unexpected payload。
pub fn parse_snapshot(raw: &[u8]) -> Result<CatalogSnapshot, String> {
    let mut providers: BTreeMap<String, CatalogProvider> =
        serde_json::from_slice(raw).map_err(|error| error.to_string())?;
    if providers.is_empty() {
        return Err("empty".to_owned());
    }
    if providers.contains_key("providers") {
        return Err("old providers wrapper".to_owned());
    }
    let mut model_count = 0usize;
    for (provider_id, provider) in &mut providers {
        if provider.id.is_empty() {
            provider.id = provider_id.clone();
        }
        model_count += provider.models.len();
    }
    if model_count == 0 {
        return Err("no models".to_owned());
    }
    Ok(CatalogSnapshot { providers })
}

pub fn deserialize_snapshot(raw: &str) -> CatalogSnapshot {
    parse_snapshot(raw.as_bytes()).expect("内置 models.dev 目录必须是合法 JSON")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CatalogSnapshot {
    pub providers: BTreeMap<String, CatalogProvider>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogProvider {
    /// 真实目录里厂商对象带 id；读的时候按顶层键补齐。
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub models: BTreeMap<String, CatalogModel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogModel {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub release_date: String,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub reasoning_options: Vec<ReasoningOption>,
    #[serde(default)]
    pub limit: Limit,
    #[serde(default)]
    pub cost: Option<Cost>,
    /// models.dev 的 status；`deprecated` 表示厂商不再通过公开 API 提供这个模型。
    #[serde(default)]
    pub status: Option<String>,
    /// models.dev 的 modalities（保留输入模态）。
    #[serde(default)]
    pub modalities: Modalities,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Modalities {
    #[serde(default)]
    pub input: Vec<String>,
}

impl CatalogModel {
    fn is_deprecated(&self) -> bool {
        self.status.as_deref() == Some("deprecated")
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Limit {
    #[serde(default)]
    pub context: Option<u64>,
    #[serde(default)]
    pub output: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Cost {
    #[serde(default)]
    pub input: f64,
    #[serde(default)]
    pub output: f64,
    /// 缓存读单价（美元/百万 token）；目录没给就是 None（T012 F1：有缓存用量却无价 → 这一轮无价格）。
    #[serde(default)]
    pub cache_read: Option<f64>,
    /// 缓存写单价；多数目录没有这一项。
    #[serde(default)]
    pub cache_write: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReasoningOption {
    Toggle,
    Effort {
        values: Vec<String>,
    },
    #[serde(rename = "budget_tokens")]
    BudgetTokens {
        // 真实目录里出现过 -1（nvidia/nemotron-3-ultra-550b-a55b 的 min），
        // 不能收成 u32；这两个值现在只用来判断「是不是只有预算的模型」。
        #[serde(default)]
        min: Option<i64>,
        #[serde(default)]
        max: Option<i64>,
    },
}

fn reasoning_off_provider(provider_id: &str) -> bool {
    provider_id == "deepseek"
}

fn budgeted(model: &CatalogModel) -> bool {
    model
        .reasoning_options
        .iter()
        .any(|option| matches!(option, ReasoningOption::BudgetTokens { .. }))
}

/// 模型能选的档：effort 选项的 values；DeepSeek 的 toggle 在最前面加 none；
/// 只有 toggle 的模型返回空（Magpie mdModel.efforts）。
pub fn efforts(model: &CatalogModel, provider_id: &str) -> Vec<String> {
    let mut toggle = false;
    let mut values = Vec::new();
    for option in &model.reasoning_options {
        match option {
            ReasoningOption::Toggle => toggle = true,
            ReasoningOption::Effort { values: listed } => values = listed.clone(),
            ReasoningOption::BudgetTokens { .. } => {}
        }
    }
    if reasoning_off_provider(provider_id)
        && toggle
        && !values.is_empty()
        && !values.contains(&"none".to_owned())
    {
        values.insert(0, "none".to_owned());
    }
    values
}

/// 模型实际的档：自己的 efforts；会思考但没列档的，借同 family、发布日期不晚于它、
/// 最新一个会思考模型的档；只有预算的模型不借（Magpie mdProvider.levels）。
pub fn levels(provider: &CatalogProvider, model: &CatalogModel) -> Vec<String> {
    let own = efforts(model, &provider.id);
    if !own.is_empty() || !model.reasoning || model.family.is_empty() || budgeted(model) {
        return own;
    }
    let mut best: Option<(&str, &str, Vec<String>)> = None;
    for sibling in provider.models.values() {
        if sibling.id == model.id || !sibling.reasoning || sibling.family != model.family {
            continue;
        }
        if !model.release_date.is_empty() && sibling.release_date > model.release_date {
            continue;
        }
        let sibling_efforts = efforts(sibling, &provider.id);
        if sibling_efforts.is_empty() {
            continue;
        }
        let take = match &best {
            None => true,
            Some((best_date, best_id, _)) => {
                sibling.release_date.as_str() > *best_date
                    || (sibling.release_date == *best_date && sibling.id.as_str() > *best_id)
            }
        };
        if take {
            best = Some((&sibling.release_date, &sibling.id, sibling_efforts));
        }
    }
    best.map(|(_, _, efforts)| efforts).unwrap_or_default()
}

/// 目录给一个模型的可展示字段（T012.5）。
///
/// 线上字段用 camelCase：页面（设置页的获取面板、选择器）直接读，四类价格不另起名字。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_input: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_output: Option<f64>,
    /// T012 F1：缓存读/写单价（stats 里按用户价或目录标价取）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_cache_write: Option<f64>,
    pub thinks: bool,
    pub efforts: Vec<String>,
    /// 这个模型声明支持的对话中途工具更新模式；只认 `addition-only`（其他值读成 None）。
    /// 只增可选字段：旧设置文件/旧 live 列表原样读。
    #[serde(
        default,
        deserialize_with = "deserialize_tool_update",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_update: Option<ToolUpdate>,
    /// input modalities (models.dev modalities.input; empty = not declared).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input: Vec<String>,
}

/// 只认 `addition-only`；不认识的字符串（例如 DSH 的 `in-history`）读成 None，不报错。
fn deserialize_tool_update<'de, D>(deserializer: D) -> Result<Option<ToolUpdate>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(raw.as_deref().and_then(ToolUpdate::parse))
}

impl CatalogSnapshot {
    pub fn provider(&self, provider_id: &str) -> Option<&CatalogProvider> {
        self.providers.get(provider_id)
    }

    pub fn model(&self, provider_id: &str, model_id: &str) -> Option<&CatalogModel> {
        self.provider(provider_id)?.models.get(model_id)
    }

    /// 单个模型的展示字段；和 models_for 不同，不过滤 deprecated——显式模型行和
    /// 统计定价仍要用目录里的事实（D71：用户显式选/填的不动）。
    pub fn model_for(&self, provider_id: &str, model_id: &str) -> Option<ModelInfo> {
        let provider = self.provider(provider_id)?;
        let model = provider.models.get(model_id)?;
        Some(model_info(provider, model))
    }

    /// 目录是否把这个模型标成下线。存的厂商列表、可选列表按它过滤；显式模型行不看。
    pub fn is_deprecated(&self, provider_id: &str, model_id: &str) -> bool {
        self.model(provider_id, model_id)
            .is_some_and(CatalogModel::is_deprecated)
    }

    /// 用目录字段补一份存下的厂商列表：厂商给的显示名优先（存下来的兜底名就是 id 时
    /// 不算「给过」），窗口/输出/价格/档从目录补；目录标了下线的不进结果，目录没有的保留。
    /// 顺序照存下的列表（厂商顺序）。
    pub fn enrich_live(&self, provider_id: &str, models: Vec<ModelInfo>) -> Vec<ModelInfo> {
        models
            .into_iter()
            .filter(|model| !self.is_deprecated(provider_id, &model.id))
            .map(|model| {
                let Some(mut info) = self.model_for(provider_id, &model.id) else {
                    return model;
                };
                if !model.name.is_empty() && model.name != model.id {
                    info.name = model.name;
                }
                if model.context_window.is_some() {
                    info.context_window = model.context_window;
                }
                if model.max_tokens.is_some() {
                    info.max_tokens = model.max_tokens;
                }
                if model.tool_update.is_some() {
                    info.tool_update = model.tool_update;
                }
                info
            })
            .collect()
    }

    /// 这个 provider 的可选模型：跳过 models.dev 标了 `deprecated` 的；其余按
    /// release_date 从新到旧排，同一天按 id，保证结果稳定（Magpie catalog.go 的 provider）。
    pub fn models_for(&self, provider_id: &str) -> Vec<ModelInfo> {
        self.provider(provider_id)
            .map(|provider| {
                let mut models: Vec<&CatalogModel> = provider
                    .models
                    .values()
                    .filter(|model| !model.is_deprecated())
                    .collect();
                models.sort_by(|left, right| {
                    right
                        .release_date
                        .cmp(&left.release_date)
                        .then_with(|| left.id.cmp(&right.id))
                });
                models
                    .into_iter()
                    .map(|model| model_info(provider, model))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 路由声明支持的对话中途工具更新模式（适配器按它选两条路）。
    ///
    /// 写死的路由不要求模型出现在目录里：厂商目录可能漏项或改名，官方写死的那条仍要生效。
    pub fn tool_update_for(&self, provider_id: &str, model_id: &str) -> Option<ToolUpdate> {
        declared_tool_update(provider_id, model_id)
    }

    /// 适配器需要的思考能力：会思考吗、能选哪些档。
    pub fn reasoning_for(&self, provider_id: &str, model_id: &str) -> Option<(bool, Vec<String>)> {
        let provider = self.provider(provider_id)?;
        let model = provider.models.get(model_id)?;
        Some((model.reasoning, levels(provider, model)))
    }
}

fn model_info(provider: &CatalogProvider, model: &CatalogModel) -> ModelInfo {
    let max_tokens = model
        .limit
        .output
        .and_then(|value| u32::try_from(value).ok());
    ModelInfo {
        id: model.id.clone(),
        name: if model.name.is_empty() {
            model.id.clone()
        } else {
            model.name.clone()
        },
        context_window: model.limit.context,
        max_tokens,
        price_input: model.cost.as_ref().map(|cost| cost.input),
        price_output: model.cost.as_ref().map(|cost| cost.output),
        price_cache_read: model.cost.as_ref().and_then(|cost| cost.cache_read),
        price_cache_write: model.cost.as_ref().and_then(|cost| cost.cache_write),
        thinks: model.reasoning,
        efforts: levels(provider, model),
        tool_update: declared_tool_update(&provider.id, &model.id),
        input: model.modalities.input.clone(),
    }
}

/// 目录里写死的路由能力：models.dev 不声明 API 能力，DeepSeek 的官方 Flash 路由声明
/// `addition-only`（同 DSH 默认目录的 deepseek-flash）；其余模型没有来源，按没声明算。
///
/// 适配器每条请求都要问一次，所以这里不经过全局快照（不 clone 目录）。
pub fn declared_tool_update(provider_id: &str, model_id: &str) -> Option<ToolUpdate> {
    (provider_id == "deepseek" && model_id == "deepseek-flash").then_some(ToolUpdate::AdditionOnly)
}

/// 连接对应的目录 provider id：内置提供方用 preset，自定义地址按 endpoint 推断。
/// 日志里的厂商身份、统计定价和压缩策略匹配都用同一个来源。
pub fn provider_id_for_connection(preset: &str, endpoint: &str) -> String {
    if preset.is_empty() || preset == "custom" {
        provider_id_for_endpoint(endpoint)
    } else {
        preset.to_owned()
    }
}

/// 从 endpoint 推目录 provider id（预设 id 可直接用；custom 走这里）。
pub fn provider_id_for_endpoint(endpoint: &str) -> String {
    if endpoint.contains("deepseek") {
        "deepseek".to_owned()
    } else if endpoint.contains("minimaxi") || endpoint.contains("api.minimax.cn") {
        "minimax-cn".to_owned()
    } else if endpoint.contains("minimax") {
        "minimax".to_owned()
    } else {
        "custom".to_owned()
    }
}

/// 模型列表 URL（T012.5）：Anthropic base 是 `/v1/messages` 的根，列表在它的 Chat base
/// 的 `/v1/models`（Magpie catalog `FetchAt`：Anthropic base 与 Chat base 是各自根，列表按
/// Chat base 的 `/v1/models` 找）；预设三家都以 `…/anthropic` 结尾，直接拼会请求
/// `…/anthropic/v1/models`（审计 T012.5 fix-now 1）。
pub fn models_url(endpoint: &str) -> String {
    let base = endpoint.trim_end_matches('/');
    let chat_base = base.strip_suffix("/anthropic").unwrap_or(base);
    format!("{chat_base}/v1/models")
}

/// GET /v1/models 的模型项（厂商列表字段优先）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveModel {
    pub id: String,
    pub display_name: Option<String>,
    pub context_window: Option<u64>,
    pub max_tokens: Option<u32>,
    /// 厂商在 `api_capabilities.anthropic_messages.tool_update` 声明的能力；只认 addition-only。
    pub tool_update: Option<ToolUpdate>,
}

/// 解析厂商 /v1/models 的响应：数组，或 { data: [...] }（Anthropic/OpenAI 风格）。
pub fn parse_live_models(value: &Value) -> Vec<LiveModel> {
    let items = value
        .as_array()
        .or_else(|| value.get("data").and_then(Value::as_array));
    let Some(items) = items else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?.to_owned();
            let display_name = item
                .get("display_name")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let context_window = item
                .get("context_length")
                .or_else(|| item.get("context_window"))
                .and_then(Value::as_u64);
            let max_tokens = item
                .get("max_output_tokens")
                .or_else(|| item.get("max_tokens"))
                .and_then(Value::as_u64)
                .and_then(|value| u32::try_from(value).ok());
            let tool_update = item
                .pointer("/api_capabilities/anthropic_messages/tool_update")
                .and_then(Value::as_str)
                .and_then(ToolUpdate::parse);
            Some(LiveModel {
                id,
                display_name,
                context_window,
                max_tokens,
                tool_update,
            })
        })
        .collect()
}

/// 把目录模型和厂商列表合并：顺序照厂商这次给的（不重排）；同一 id 厂商的 name/窗口/输出
/// 优先，目录价格/档保留；目录独有、厂商这次没给的模型排在后面。
///
/// 目录标了 `deprecated` 的 id 不进合并结果；目录没有的 id 保留（厂商新出的模型
/// models.dev 可能还没收）。过滤依据是目录 status，不是厂商列表——MiniMax 的
/// `/v1/models` 仍会返回已下线的 M2.x。
pub fn merge_live(
    catalog: &CatalogSnapshot,
    provider_id: &str,
    live: Vec<LiveModel>,
) -> Vec<ModelInfo> {
    let mut catalog_by_id: BTreeMap<String, ModelInfo> = catalog
        .models_for(provider_id)
        .into_iter()
        .map(|model| (model.id.clone(), model))
        .collect();
    let mut merged = Vec::with_capacity(catalog_by_id.len() + live.len());
    for live in live {
        if catalog.is_deprecated(provider_id, &live.id) {
            continue;
        }
        let mut info = catalog_by_id.remove(&live.id).unwrap_or_else(|| ModelInfo {
            id: live.id.clone(),
            name: live.id.clone(),
            context_window: None,
            max_tokens: None,
            price_input: None,
            price_output: None,
            price_cache_read: None,
            price_cache_write: None,
            thinks: false,
            efforts: Vec::new(),
            tool_update: None,
            input: Vec::new(),
        });
        if let Some(name) = live.display_name {
            info.name = name;
        }
        if live.context_window.is_some() {
            info.context_window = live.context_window;
        }
        if live.max_tokens.is_some() {
            info.max_tokens = live.max_tokens;
        }
        if live.tool_update.is_some() {
            info.tool_update = live.tool_update;
        }
        merged.push(info);
    }
    merged.extend(catalog_by_id.into_values());
    merged
}

/// 厂商这次给的列表转成可存的 ModelInfo：保持厂商顺序，字段只来自厂商。
pub fn live_models_info(live: &[LiveModel]) -> Vec<ModelInfo> {
    live.iter()
        .map(|live| ModelInfo {
            id: live.id.clone(),
            name: live.display_name.clone().unwrap_or_else(|| live.id.clone()),
            context_window: live.context_window,
            max_tokens: live.max_tokens,
            price_input: None,
            price_output: None,
            price_cache_read: None,
            price_cache_write: None,
            thinks: false,
            efforts: Vec::new(),
            tool_update: live.tool_update,
            input: Vec::new(),
        })
        .collect()
}

/// 一个连接存下的厂商 live 列表（照 Magpie catalog.LivePath 的形状）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveList {
    /// 存下这份列表的时间（Unix 秒）。
    pub fetched_at: u64,
    /// 厂商 /v1/models 原样给的模型（不并目录、不写用户字段）。
    pub models: Vec<ModelInfo>,
}

/// 存 live 列表的目录：<数据目录>/catalog/models（Magpie LivePath，键换成连接 id）。
pub fn live_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("catalog").join("models")
}

/// 一个连接存下的 live 列表文件。连接 id 里可能有路径分隔符，文件名按字节转义。
pub fn live_path(data_dir: &Path, connection_id: &str) -> PathBuf {
    let mut name = String::with_capacity(connection_id.len());
    for byte in connection_id.bytes() {
        if byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' {
            name.push(char::from(byte));
        } else {
            name.push_str(&format!("%{byte:02X}"));
        }
    }
    live_dir(data_dir).join(format!("{name}.json"))
}

/// 读一个连接上次存下的厂商列表；没有/读不出来都是 None。
pub fn read_live(data_dir: &Path, connection_id: &str) -> Option<LiveList> {
    let text = std::fs::read_to_string(live_path(data_dir, connection_id)).ok()?;
    serde_json::from_str(&text).ok()
}

/// 存一个连接这次从厂商拿到的列表；空列表不写（也不动上一次的文件）。
pub fn save_live(
    data_dir: &Path,
    connection_id: &str,
    fetched_at: u64,
    models: Vec<ModelInfo>,
) -> Result<(), String> {
    if models.is_empty() {
        return Ok(());
    }
    let path = live_path(data_dir, connection_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let json = serde_json::to_string(&LiveList { fetched_at, models })
        .map_err(|error| error.to_string())?;
    std::fs::write(path, json).map_err(|error| error.to_string())
}

/// 丢掉一个连接存下的厂商列表：换了厂商身份（地址或预设）以后，旧表不能再算数。
///
/// 没存过不算失败——那已经是「没有旧表」的状态。
pub fn remove_live(data_dir: &Path, connection_id: &str) -> Result<(), String> {
    match std::fs::remove_file(live_path(data_dir, connection_id)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// 目录来源（缓存/内置/网络）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogSource {
    Network,
    Cache,
    Snapshot,
}

impl CatalogSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Cache => "cache",
            Self::Snapshot => "snapshot",
        }
    }
}

/// 这次目录变化是启动读盘、后台刷新，还是缺价格触发的补拉。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogOperation {
    Startup,
    Refresh,
    Missing,
}

impl CatalogOperation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::Refresh => "refresh",
            Self::Missing => "missing",
        }
    }
}

/// 一条运维日志事实：目录从哪来、有没有换、失败原因是什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEvent {
    pub operation: CatalogOperation,
    pub source: CatalogSource,
    /// 这次拉取和缓存里的字节不同，目录换了。
    pub changed: bool,
    /// 失败原因；成功为 None。
    pub error: Option<String>,
}

/// 运维日志出口。目录模块不认识 monitor，由 cli 装上（同 agent 的 warning hook）。
pub type CatalogLogSink = Arc<dyn Fn(CatalogEvent) + Send + Sync>;

static LOG_SINK: RwLock<Option<CatalogLogSink>> = RwLock::new(None);

pub fn set_log_sink(sink: Option<CatalogLogSink>) {
    if let Ok(mut guard) = LOG_SINK.write() {
        *guard = sink;
    }
}

fn emit(event: CatalogEvent) {
    let sink = LOG_SINK.read().ok().and_then(|guard| guard.clone());
    if let Some(sink) = sink {
        sink(event);
    }
}

/// 缓存文件：<数据目录>/catalog/models-dev.json，内容是拉下来的原始字节。
pub fn cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("catalog").join("models-dev.json")
}

pub fn read_cache_bytes(data_dir: &Path) -> Option<Vec<u8>> {
    std::fs::read(cache_path(data_dir)).ok()
}

/// 把缓存字节解析成目录；读不出来、旧格式、空对象都算没有。
pub fn read_cache(data_dir: &Path) -> Option<CatalogSnapshot> {
    let bytes = read_cache_bytes(data_dir)?;
    parse_snapshot(&bytes).ok()
}

fn read_cached_catalog(data_dir: &Path) -> Option<Arc<CatalogSnapshot>> {
    read_cache(data_dir).map(Arc::new)
}

/// 内置 gzip 解开的原始 api.json；解不开是打包错误。
pub fn bundled_json() -> &'static [u8] {
    static JSON: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
    match JSON.get_or_init(|| {
        let mut decoder = flate2::read::GzDecoder::new(BUNDLED_GZ);
        let mut out = Vec::new();
        decoder
            .read_to_end(&mut out)
            .map_err(|error| format!("内置 models.dev 目录解压失败：{error}"))?;
        if out.is_empty() {
            return Err("内置 models.dev 目录解压为空".to_owned());
        }
        Ok(out)
    }) {
        Ok(bytes) => bytes,
        Err(error) => panic!("{error}"),
    }
}

fn bundled_at() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(BUNDLED_AT_SECS)
}

/// 内置目录只在读不到缓存时兜底；解析一次，全局共享。
pub fn snapshot() -> Arc<CatalogSnapshot> {
    static SNAPSHOT: OnceLock<Arc<CatalogSnapshot>> = OnceLock::new();
    SNAPSHOT
        .get_or_init(|| {
            Arc::new(parse_snapshot(bundled_json()).expect("内置 models.dev 目录必须是合法 JSON"))
        })
        .clone()
}

pub fn is_fresh(modified: SystemTime, now: SystemTime) -> bool {
    match now.duration_since(modified) {
        Ok(age) => age < CACHE_TTL,
        // 时钟回拨/未来 mtime：当作刚写过，不再拉。
        Err(_) => true,
    }
}

fn cache_is_stale(data_dir: &Path, now: SystemTime) -> bool {
    std::fs::metadata(cache_path(data_dir))
        .and_then(|metadata| metadata.modified())
        .map(|modified| !is_fresh(modified, now))
        .unwrap_or(true)
}

/// 写文件只通过它旁边的临时文件再改名：读者永远看不到写了一半的缓存，
/// 写失败时旧文件原样留着。mtime 用来记这份内容的拉取时间。
fn write_atomic(
    path: &Path,
    mtime: Option<SystemTime>,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> Result<(), String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .ok_or_else(|| format!("缓存路径没有目录：{}", path.display()))?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("缓存文件名不合法：{}", path.display()))?;
    let temp = parent.join(format!(
        ".{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&temp)?;
        write(&mut file)?;
        if let Some(mtime) = mtime {
            file.set_times(std::fs::FileTimes::new().set_modified(mtime))?;
        }
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if written.is_err() {
        std::fs::remove_file(&temp).ok();
    }
    written.map_err(|error| error.to_string())
}

fn write_cache(data_dir: &Path, bytes: &[u8], mtime: SystemTime) -> Result<(), String> {
    write_atomic(&cache_path(data_dir), Some(mtime), |file| {
        file.write_all(bytes)
    })
}

fn touch_cache(data_dir: &Path, mtime: SystemTime) -> Result<(), String> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(cache_path(data_dir))
        .map_err(|error| error.to_string())?;
    file.set_times(std::fs::FileTimes::new().set_modified(mtime))
        .map_err(|error| error.to_string())
}

/// 首次运行：把内置 gzip 的原始字节写进缓存，mtime 记它的拉取时间。
/// 缓存比内置新（比如已经拉过网络）就不动它。
fn seed_bundled(data_dir: &Path) -> Result<bool, String> {
    let wanted = match std::fs::metadata(cache_path(data_dir)) {
        Ok(metadata) => metadata
            .modified()
            .map(|modified| modified < bundled_at())
            .unwrap_or(true),
        Err(_) => true,
    };
    if !wanted {
        return Ok(false);
    }
    write_cache(data_dir, bundled_json(), bundled_at())?;
    Ok(true)
}

async fn fetch_bytes_with(url: &str, timeout: Duration, max_body: u64) -> Result<Vec<u8>, String> {
    let client = crate::http::client().map_err(|error| error.message)?;
    let mut response = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .map_err(|error| format!("models.dev 请求失败：{error}"))?;
    if !response.status().is_success() {
        return Err(format!("models.dev 返回 {}", response.status()));
    }
    if let Some(length) = response.content_length()
        && length > max_body
    {
        return Err(format!("models.dev 正文超过 {max_body} 字节"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("models.dev 读取正文失败：{error}"))?
    {
        if body.len() as u64 + chunk.len() as u64 > max_body {
            return Err(format!("models.dev 正文超过 {max_body} 字节"));
        }
        body.extend_from_slice(&chunk);
    }
    if body.is_empty() {
        return Err("models.dev: unexpected payload".to_owned());
    }
    Ok(body)
}

/// 拉一份目录原始字节；生产用 30 秒超时和 64MB 正文上限。
pub async fn fetch(url: &str) -> Result<Vec<u8>, String> {
    fetch_bytes_with(url, FETCH_TIMEOUT, MAX_BODY_BYTES).await
}

/// 一次刷新的结果。attempted=false 表示另一个拉取正在进行，这次让给它。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshOutcome {
    pub source: CatalogSource,
    pub changed: bool,
    pub attempted: bool,
    pub error: Option<String>,
}

/// 同一时间只拉一次。
static FETCH_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static LAST_FETCH_SECS: AtomicU64 = AtomicU64::new(0);

fn unix_secs(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|age| age.as_secs())
        .unwrap_or(0)
}

fn last_fetch_secs() -> u64 {
    LAST_FETCH_SECS.load(Ordering::SeqCst)
}

/// 拉到了也先解析；解析不了就不写缓存、不换目录，报 unexpected payload。
/// 字节和缓存一样时只更新 mtime，不重新解析、不换目录。
fn store_fetched(
    data_dir: &Path,
    bytes: &[u8],
    now: SystemTime,
) -> Result<(Option<Arc<CatalogSnapshot>>, bool), String> {
    if read_cache_bytes(data_dir).as_deref() == Some(bytes) {
        touch_cache(data_dir, now)?;
        return Ok((None, false));
    }
    let parsed = parse_snapshot(bytes)
        .map_err(|reason| format!("models.dev: unexpected payload（{reason}）"))?;
    write_cache(data_dir, bytes, now)?;
    Ok((Some(Arc::new(parsed)), true))
}

async fn refresh_with(
    data_dir: &Path,
    url: &str,
    now: SystemTime,
    operation: CatalogOperation,
) -> RefreshOutcome {
    let Ok(_gate) = FETCH_GATE.try_lock() else {
        return RefreshOutcome {
            source: current_source(),
            changed: false,
            attempted: false,
            error: None,
        };
    };
    LAST_FETCH_SECS.store(unix_secs(now), Ordering::SeqCst);
    match fetch(url).await {
        Ok(bytes) => match store_fetched(data_dir, &bytes, now) {
            Ok((snapshot, changed)) => {
                if changed {
                    if let Some(snapshot) = snapshot {
                        set_global_with_source(snapshot, CatalogSource::Network);
                    }
                } else if global().is_none()
                    && let Some(cached) = read_cached_catalog(data_dir)
                {
                    set_global_with_source(cached, CatalogSource::Cache);
                }
                let event = CatalogEvent {
                    operation,
                    source: CatalogSource::Network,
                    changed,
                    error: None,
                };
                emit(event);
                RefreshOutcome {
                    source: CatalogSource::Network,
                    changed,
                    attempted: true,
                    error: None,
                }
            }
            Err(error) => refresh_failed(operation, error),
        },
        Err(error) => refresh_failed(operation, error),
    }
}

fn refresh_failed(operation: CatalogOperation, error: String) -> RefreshOutcome {
    let source = current_source();
    emit(CatalogEvent {
        operation,
        source,
        changed: false,
        error: Some(error.clone()),
    });
    RefreshOutcome {
        source,
        changed: false,
        attempted: true,
        error: Some(error),
    }
}

/// 缓存新鲜用缓存；否则拉网络；拉不到按缓存、再按内置。
pub async fn load_with(
    data_dir: &Path,
    url: &str,
    now: SystemTime,
) -> (CatalogSnapshot, CatalogSource) {
    if !cache_is_stale(data_dir, now)
        && let Some(cached) = read_cache(data_dir)
    {
        return (cached, CatalogSource::Cache);
    }
    let outcome = refresh_with(data_dir, url, now, CatalogOperation::Refresh).await;
    if outcome.error.is_none()
        && outcome.source == CatalogSource::Network
        && let Some(current) = global()
    {
        return ((*current).clone(), CatalogSource::Network);
    }
    if let Some(cached) = read_cache(data_dir) {
        return (cached, CatalogSource::Cache);
    }
    ((*snapshot()).clone(), CatalogSource::Snapshot)
}

/// 生产入口：当前时间 + models.dev 正式地址。
pub async fn load(data_dir: &Path, now: SystemTime) -> (CatalogSnapshot, CatalogSource) {
    load_with(data_dir, MODELS_DEV_URL, now).await
}

/// 进程内的当前目录（适配器和获取可用模型都读它）。
static GLOBAL: OnceLock<RwLock<Option<Arc<CatalogSnapshot>>>> = OnceLock::new();
static LAST_SOURCE: RwLock<Option<CatalogSource>> = RwLock::new(None);
/// 目录换一份就加一；每轮解析的缓存指纹用它判断要不要重新解析。
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn current_source() -> CatalogSource {
    LAST_SOURCE
        .read()
        .ok()
        .and_then(|source| *source)
        .unwrap_or(CatalogSource::Snapshot)
}

fn set_global_with_source(snapshot: Arc<CatalogSnapshot>, source: CatalogSource) {
    let lock = GLOBAL.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = lock.write() {
        *guard = Some(snapshot);
    }
    if let Ok(mut last) = LAST_SOURCE.write() {
        *last = Some(source);
    }
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// 当前目录代次；内容和上一份一样时 refresh 不换 Arc，代次也不动。
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

pub fn set_global(snapshot: Arc<CatalogSnapshot>) {
    let source = current_source();
    set_global_with_source(snapshot, source);
}

pub fn global() -> Option<Arc<CatalogSnapshot>> {
    GLOBAL
        .get()
        .and_then(|lock| lock.read().ok().and_then(|guard| guard.clone()))
}

/// 模型自己声明的单次输出上限（目录 limit.output）；目录没有这个模型时 None。
///
/// T014.9：装配时的输出上限是全局默认（256k）。换到上限更小的模型（比如 MiniMax-M2.7）
/// 以后照旧发，会被厂商按 400 拒绝（max tokens > 196608）；适配器组装请求时按这里再收一次。
pub fn output_limit(provider_id: &str, model_id: &str) -> Option<u32> {
    let catalog = global().unwrap_or_else(snapshot);
    let output = catalog.model(provider_id, model_id)?.limit.output?;
    u32::try_from(output).ok()
}

/// 启动时先读缓存/内置（不等网络），返回来源；随后由 keep_fresh 换新。
///
/// 缓存来自刚写进去的内置副本时来源记 Snapshot，不是 Cache：内容不是拉下来的。
pub fn bootstrap_global(data_dir: &Path) -> CatalogSource {
    let mut seed_error = None;
    let seeded = match seed_bundled(data_dir) {
        Ok(seeded) => seeded,
        Err(error) => {
            seed_error = Some(error);
            false
        }
    };
    let (snapshot, source) = if let Some(cached) = read_cached_catalog(data_dir) {
        (cached, CatalogSource::Cache)
    } else if let Some(bundled) = bundled_snapshot() {
        (bundled, CatalogSource::Snapshot)
    } else {
        (global().unwrap_or_else(snapshot), current_source())
    };
    let source = if seeded {
        CatalogSource::Snapshot
    } else {
        source
    };
    set_global_with_source(snapshot, source);
    emit(CatalogEvent {
        operation: CatalogOperation::Startup,
        source,
        changed: false,
        error: seed_error,
    });
    source
}

fn bundled_snapshot() -> Option<Arc<CatalogSnapshot>> {
    parse_snapshot(bundled_json()).ok().map(Arc::new)
}

/// 后台刷新一次（单飞）。失败时上一份目录留着。
pub async fn refresh_global(data_dir: &Path, now: SystemTime) -> RefreshOutcome {
    refresh_from(data_dir, MODELS_DEV_URL, now).await
}

/// 从指定地址刷新一次；单飞、缓存、失败留旧份的行为和 refresh_global 相同。
pub async fn refresh_from(data_dir: &Path, url: &str, now: SystemTime) -> RefreshOutcome {
    refresh_with(data_dir, url, now, CatalogOperation::Refresh).await
}

/// 拉取失败后的下一次等待：2 分钟起翻倍，最长一小时（Magpie nextRetry）。
pub fn next_retry(previous: Duration) -> Duration {
    if previous.is_zero() {
        RETRY_FIRST
    } else {
        (previous * 2).min(FRESH_EVERY)
    }
}

/// 服务进程的后台守卫：目录过期就拉，失败按退避重试；进程活着就一直跑。
///
/// 第一次启动时内置 gzip 的 mtime 是它的拉取时间，通常已经过期，所以会马上拉网络。
pub async fn keep_fresh(data_dir: PathBuf) {
    let mut retry = Duration::ZERO;
    loop {
        let now = SystemTime::now();
        if cache_is_stale(&data_dir, now) {
            let outcome = refresh_global(&data_dir, now).await;
            if outcome.attempted {
                retry = if outcome.error.is_some() {
                    next_retry(retry)
                } else {
                    Duration::ZERO
                };
            }
        }
        let wait = if retry.is_zero() {
            FRESH_EVERY
        } else {
            retry.min(FRESH_EVERY)
        };
        tokio::time::sleep(wait).await;
    }
}

/// 缺价格时在后台补拉（Missing）：目录和上一次拉取都超过 6 小时，才补一次。
///
/// 只在 serve 的用量计价路径调用；一次性 CLI 命令不会因为算价去拉网络。
pub fn missing(data_dir: &Path, now: SystemTime) {
    missing_with(data_dir, MODELS_DEV_URL.to_owned(), now);
}

fn missing_wanted(data_dir: &Path, now: SystemTime) -> bool {
    let catalog_old = match std::fs::metadata(cache_path(data_dir)).and_then(|m| m.modified()) {
        Ok(modified) => now
            .duration_since(modified)
            .map(|age| age > MISSING_AFTER)
            .unwrap_or(false),
        Err(_) => true,
    };
    let fetched = last_fetch_secs();
    let fetch_old =
        fetched == 0 || unix_secs(now).saturating_sub(fetched) > MISSING_AFTER.as_secs();
    catalog_old && fetch_old
}

fn missing_with(data_dir: &Path, url: String, now: SystemTime) {
    if !missing_wanted(data_dir, now) {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let data_dir = data_dir.to_path_buf();
    handle.spawn(async move {
        refresh_with(&data_dir, &url, now, CatalogOperation::Missing).await;
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    const SAMPLE: &[u8] = include_bytes!("../tests/test_data/models.dev-20261204.json");

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "aios-catalog-{name}-{}-{unique}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn sample() -> CatalogSnapshot {
        parse_snapshot(SAMPLE).expect("真实样本")
    }

    fn lookup<'a>(
        snapshot: &'a CatalogSnapshot,
        provider_id: &str,
        model_id: &str,
    ) -> (&'a CatalogProvider, &'a CatalogModel) {
        let provider = snapshot
            .providers
            .get(provider_id)
            .expect("provider 在目录里");
        let model = provider.models.get(model_id).expect("model 在目录里");
        (provider, model)
    }

    fn capture_events() -> Arc<Mutex<Vec<CatalogEvent>>> {
        let events = Arc::new(Mutex::new(Vec::new()));
        let target = events.clone();
        set_log_sink(Some(Arc::new(move |event| {
            target.lock().expect("events").push(event);
        })));
        events
    }

    /// 只给测试用：把进程里的目录状态清回「刚启动、没拉过」，等价 Magpie
    /// 9257d80 的 `Reset` 加 `lastFetch.Store(0)`。
    ///
    /// 全局目录、来源、代次、日志接收、上次拉取时间都清掉。单飞是持锁式的
    /// `FETCH_GATE`，没有可清的持久标记：这里抢一次再放掉，上一次拉取已经
    /// 结束时就拿到，仍有人在拉就留给单飞规则处理。
    fn reset_globals() {
        if let Some(lock) = GLOBAL.get()
            && let Ok(mut guard) = lock.write()
        {
            *guard = None;
        }
        if let Ok(mut source) = LAST_SOURCE.write() {
            *source = None;
        }
        GENERATION.store(0, Ordering::Relaxed);
        set_log_sink(None);
        LAST_FETCH_SECS.store(0, Ordering::SeqCst);
        drop(FETCH_GATE.try_lock());
    }

    /// 测试开头复位、结尾（含 panic）再清一次；对应 Magpie 的 `t.Cleanup(Reset)`。
    struct ResetGlobals;

    impl ResetGlobals {
        fn new() -> Self {
            reset_globals();
            Self
        }
    }

    impl Drop for ResetGlobals {
        fn drop(&mut self) {
            reset_globals();
        }
    }

    /// 只给合并测试用的小目录：顶层直接是厂商。
    fn catalog_with(models: &[(&str, f64)]) -> CatalogSnapshot {
        let entries: Vec<String> = models
            .iter()
            .map(|(id, price)| {
                format!(
                    r#""{id}":{{"id":"{id}","name":"{id}","release_date":"2026-01-01","reasoning":true,"reasoning_options":[{{"type":"effort","values":["low"]}}],"limit":{{"context":1000}},"cost":{{"input":{price}}}}}"#
                )
            })
            .collect();
        parse_snapshot(
            format!(
                r#"{{"test":{{"id":"test","models":{{{}}}}}}}"#,
                entries.join(",")
            )
            .as_bytes(),
        )
        .expect("小目录")
    }

    /// 真实 models.dev 样本里 MiniMax 国内站的 M4：会思考，low/medium/high/xhigh/max 五档。
    #[test]
    fn real_sample_keeps_minimax_m4_five_efforts() {
        let snapshot = sample();
        let (provider, model) = lookup(&snapshot, "minimax-cn", "MiniMax-M4");
        assert!(model.reasoning, "M4 会思考");
        assert_eq!(
            levels(provider, model),
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        let info = snapshot
            .model_for("minimax-cn", "MiniMax-M4")
            .expect("M4 的展示字段");
        assert!(info.thinks);
        assert_eq!(info.efforts.len(), 5);
        assert!(info.context_window.is_some());
        assert!(info.max_tokens.is_some());
        assert!(info.price_input.is_some());
    }

    #[test]
    fn toggle_adds_none_only_for_deepseek() {
        let snapshot = sample();
        let (provider, model) = lookup(&snapshot, "deepseek", "deepseek-flash");
        assert_eq!(
            efforts(model, &provider.id),
            vec!["none", "low", "high", "max"]
        );
        let (provider, model) = lookup(&snapshot, "minimax-cn", "MiniMax-M3");
        assert_eq!(efforts(model, &provider.id), Vec::<String>::new());
    }

    #[test]
    fn borrowing_levels_from_the_same_family() {
        let snapshot = sample();
        let (provider, model) = lookup(&snapshot, "xai", "grok-4.20-0309-reasoning");
        assert_eq!(
            levels(provider, model),
            vec!["low", "medium", "high", "xhigh"]
        );
    }

    #[test]
    fn budget_only_and_no_kin_models_have_no_levels() {
        let snapshot = sample();
        let (provider, model) = lookup(&snapshot, "modelis", "qwen/qwen3.7-plus");
        assert_eq!(levels(provider, model), Vec::<String>::new());
        let (provider, model) = lookup(&snapshot, "minimax-cn", "MiniMax-M3");
        assert_eq!(levels(provider, model), Vec::<String>::new());
    }

    #[test]
    fn calls_ones_own_efforts_levels() {
        let snapshot = sample();
        let (provider, model) = lookup(&snapshot, "minimax-cn", "MiniMax-M3.1-Flash");
        assert_eq!(
            levels(provider, model),
            vec!["low", "medium", "high", "xhigh", "max"]
        );
    }

    /// 旧格式最外层包着 providers，顶层厂商解析会把 providers 当成一个厂商；
    /// 这种缓存必须跳过，不能当成「只有一家没有模型的目录」。
    #[test]
    fn old_providers_wrapper_is_not_a_catalog() {
        let err = parse_snapshot(br#"{"providers":{"deepseek":{"id":"deepseek","models":{}}}}"#)
            .expect_err("旧格式不能解析成目录");
        assert!(err.contains("old providers wrapper"), "{err}");
        assert!(parse_snapshot(b"{}").is_err(), "空对象不是目录");
        assert!(parse_snapshot(b"[]").is_err(), "数组不是目录");
    }

    /// 内置 gzip 解出来的就是 models.dev 原始 api.json：顶层 300 多家厂商。
    #[test]
    fn built_in_gzip_parses_the_real_catalog() {
        let snapshot = snapshot();
        assert!(
            snapshot.providers.len() > 300,
            "{}",
            snapshot.providers.len()
        );
        let (provider, model) = lookup(&snapshot, "minimax-cn", "MiniMax-M3.1-Flash");
        assert_eq!(
            levels(provider, model),
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert!(bundled_json().len() > 1_000_000);
    }

    /// 首次运行：内置 gzip 原始字节写进缓存，mtime 记它的拉取时间；来源是内置。
    #[test]
    fn bootstrap_seeds_bundled_with_its_fetch_time() {
        let _reset = ResetGlobals::new();
        let dir = TempDir::new("seed");
        let events = capture_events();
        let source = bootstrap_global(dir.path());
        assert_eq!(source, CatalogSource::Snapshot);
        assert_eq!(
            read_cache_bytes(dir.path()).as_deref(),
            Some(bundled_json()),
            "缓存就是内置 gzip 的原始字节"
        );
        let modified = std::fs::metadata(cache_path(dir.path()))
            .and_then(|metadata| metadata.modified())
            .expect("缓存 mtime");
        let age = modified.duration_since(bundled_at()).unwrap_or_default();
        assert!(age < Duration::from_secs(2), "mtime 应是内置副本的拉取时间");
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].operation, CatalogOperation::Startup);
        assert_eq!(events[0].source, CatalogSource::Snapshot);
        assert!(events[0].error.is_none());

        // 第二次启动：缓存已经在那儿，来源是 cache。
        set_log_sink(None);
        assert_eq!(bootstrap_global(dir.path()), CatalogSource::Cache);
    }

    /// 坏缓存和旧格式缓存都跳过，改读内置；缓存文件本身不动。
    #[test]
    fn bootstrap_skips_broken_and_old_format_cache() {
        let _reset = ResetGlobals::new();
        for (name, bytes) in [
            ("empty", b"".as_slice()),
            ("garbage", b"not json".as_slice()),
            (
                "old",
                br#"{"providers":{"deepseek":{"id":"deepseek","models":{}}}}"#.as_slice(),
            ),
        ] {
            let dir = TempDir::new(name);
            let path = cache_path(dir.path());
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            let source = bootstrap_global(dir.path());
            assert_eq!(source, CatalogSource::Snapshot, "{name}");
            let global = global().expect("有目录");
            assert!(
                !global.models_for("minimax-cn").is_empty(),
                "{name} 应读内置"
            );
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "{name} 不重写坏缓存");
        }
    }

    #[tokio::test]
    async fn network_writes_server_bytes_then_cache_hits() {
        let _reset = ResetGlobals::new();
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api.json"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(SAMPLE.to_vec()))
            .expect(1)
            .mount(&server)
            .await;
        let url = format!("{}/api.json", server.uri());
        let dir = TempDir::new("raw");
        let now = SystemTime::now();

        let (network, source) = load_with(dir.path(), &url, now).await;
        assert_eq!(source, CatalogSource::Network);
        assert_eq!(
            std::fs::read(cache_path(dir.path())).unwrap(),
            SAMPLE,
            "缓存存服务端原始字节"
        );
        assert!(network.model("minimax-cn", "MiniMax-M4").is_some());

        let (cached, source) = load_with(dir.path(), "http://127.0.0.1:1/nope", now).await;
        assert_eq!(source, CatalogSource::Cache);
        assert!(cached.model("minimax-cn", "MiniMax-M4").is_some());
    }

    /// 失败时上一份留着，日志里写来源和原因。
    #[tokio::test]
    async fn failure_keeps_previous_and_logs_reason() {
        let _reset = ResetGlobals::new();
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let dir = TempDir::new("failure");
        let now = SystemTime::now();
        let old = now - Duration::from_secs(48 * 60 * 60);
        write_cache(dir.path(), SAMPLE, old).expect("旧缓存");
        assert_eq!(bootstrap_global(dir.path()), CatalogSource::Cache);

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api.json"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let url = format!("{}/api.json", server.uri());
        let events = capture_events();
        let outcome = refresh_with(dir.path(), &url, now, CatalogOperation::Refresh).await;
        assert_eq!(outcome.source, CatalogSource::Cache);
        assert!(!outcome.changed);
        let error = outcome.error.expect("有失败原因");
        assert!(error.contains("503"), "{error}");
        assert_eq!(
            std::fs::read(cache_path(dir.path())).unwrap(),
            SAMPLE,
            "失败不动缓存"
        );
        assert_eq!(
            global()
                .expect("目录还在")
                .model("minimax-cn", "MiniMax-M4")
                .map(|model| model.id.as_str()),
            Some("MiniMax-M4")
        );
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].source, CatalogSource::Cache);
        assert!(events[0].error.as_deref().unwrap().contains("503"));
    }

    /// 空对象/空正文是 unexpected payload：不写缓存，上一份留着。
    #[tokio::test]
    async fn empty_payload_is_unexpected_and_keeps_previous() {
        let _reset = ResetGlobals::new();
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let dir = TempDir::new("empty-body");
        let now = SystemTime::now();
        write_cache(dir.path(), SAMPLE, now - Duration::from_secs(48 * 60 * 60)).unwrap();
        assert_eq!(bootstrap_global(dir.path()), CatalogSource::Cache);

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api.json"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"{}".to_vec()))
            .mount(&server)
            .await;
        let url = format!("{}/api.json", server.uri());
        let events = capture_events();
        let outcome = refresh_with(dir.path(), &url, now, CatalogOperation::Refresh).await;
        assert!(!outcome.changed);
        let error = outcome.error.expect("有原因");
        assert!(error.contains("unexpected payload"), "{error}");
        assert_eq!(std::fs::read(cache_path(dir.path())).unwrap(), SAMPLE);
        let events = events.lock().unwrap();
        assert!(
            events[0]
                .error
                .as_deref()
                .unwrap()
                .contains("unexpected payload")
        );
    }

    /// 真空正文（0 字节）也走正式刷新：不写缓存、上一份留着、事件带原因。
    #[tokio::test]
    async fn truly_empty_body_is_unexpected_and_keeps_previous() {
        let _reset = ResetGlobals::new();
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let dir = TempDir::new("empty-body-zero");
        let now = SystemTime::now();
        write_cache(dir.path(), SAMPLE, now - Duration::from_secs(48 * 60 * 60)).unwrap();
        assert_eq!(bootstrap_global(dir.path()), CatalogSource::Cache);

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api.json"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(Vec::new()))
            .mount(&server)
            .await;
        let url = format!("{}/api.json", server.uri());
        let events = capture_events();
        let outcome = refresh_with(dir.path(), &url, now, CatalogOperation::Refresh).await;
        assert!(outcome.attempted, "这是一次真的拉取");
        assert!(!outcome.changed);
        assert_eq!(outcome.source, CatalogSource::Cache, "失败后来源还是上一份");
        let error = outcome.error.expect("有原因");
        assert!(error.contains("unexpected payload"), "{error}");
        assert_eq!(
            std::fs::read(cache_path(dir.path())).unwrap(),
            SAMPLE,
            "真空正文不覆盖上一份缓存"
        );
        assert_eq!(
            global()
                .expect("目录还在")
                .model("minimax-cn", "MiniMax-M4")
                .map(|model| model.id.as_str()),
            Some("MiniMax-M4"),
            "模型列表照常可用"
        );
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].source, CatalogSource::Cache);
        assert!(
            events[0]
                .error
                .as_deref()
                .unwrap()
                .contains("unexpected payload")
        );
    }

    /// 正式刷新等到 30 秒超时：上一份目录和模型列表都在，事件带原因。
    /// 用暂停时钟推进到超时，不走 HTTP helper 的短超时（spec: 超时 30 秒）。
    #[tokio::test(start_paused = true)]
    async fn timeout_through_refresh_keeps_previous_and_logs_reason() {
        let _reset = ResetGlobals::new();
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let dir = TempDir::new("timeout-refresh");
        let now = SystemTime::now();
        write_cache(dir.path(), SAMPLE, now - Duration::from_secs(48 * 60 * 60)).unwrap();
        assert_eq!(bootstrap_global(dir.path()), CatalogSource::Cache);

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api.json"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_bytes(SAMPLE.to_vec())
                    .set_delay(FETCH_TIMEOUT + Duration::from_secs(1)),
            )
            .mount(&server)
            .await;
        let url = format!("{}/api.json", server.uri());
        let events = capture_events();
        let outcome = refresh_with(dir.path(), &url, now, CatalogOperation::Refresh).await;
        assert!(outcome.attempted, "超时也是一次真的拉取");
        assert!(!outcome.changed);
        assert_eq!(outcome.source, CatalogSource::Cache, "超时后来源是上一份");
        let error = outcome.error.expect("有超时原因");
        assert!(error.contains("请求失败"), "{error}");
        assert_eq!(
            std::fs::read(cache_path(dir.path())).unwrap(),
            SAMPLE,
            "超时不覆盖上一份缓存"
        );
        assert_eq!(
            global()
                .expect("目录还在")
                .model("minimax-cn", "MiniMax-M4")
                .map(|model| model.id.as_str()),
            Some("MiniMax-M4"),
            "超时后模型列表照常可用"
        );
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].source, CatalogSource::Cache);
        assert!(events[0].error.as_deref().unwrap().contains("请求失败"));
    }

    /// 内容没变：只更新 mtime，不换目录对象。
    #[tokio::test]
    async fn unchanged_payload_only_touches_mtime() {
        let _reset = ResetGlobals::new();
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let dir = TempDir::new("unchanged");
        let old = SystemTime::now() - Duration::from_secs(48 * 60 * 60);
        write_cache(dir.path(), SAMPLE, old).unwrap();
        assert_eq!(bootstrap_global(dir.path()), CatalogSource::Cache);
        let before = Arc::as_ptr(&global().unwrap());

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api.json"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(SAMPLE.to_vec()))
            .mount(&server)
            .await;
        let url = format!("{}/api.json", server.uri());
        let now = SystemTime::now();
        let events = capture_events();
        let outcome = refresh_with(dir.path(), &url, now, CatalogOperation::Refresh).await;
        assert!(!outcome.changed);
        assert!(outcome.error.is_none());
        assert_eq!(
            Arc::as_ptr(&global().unwrap()),
            before,
            "内容没变不换解析好的目录"
        );
        let modified = std::fs::metadata(cache_path(dir.path()))
            .and_then(|metadata| metadata.modified())
            .unwrap();
        assert!(
            modified.duration_since(now).unwrap_or_default() < Duration::from_secs(2),
            "只更新时间"
        );
        let events = events.lock().unwrap();
        assert_eq!(events[0].source, CatalogSource::Network);
        assert!(!events[0].changed);
    }

    /// 同一时间只拉一次；并发的第二次让给第一次。
    #[tokio::test]
    async fn single_flight_makes_one_request() {
        let _reset = ResetGlobals::new();
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api.json"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_bytes(SAMPLE.to_vec())
                    .set_delay(Duration::from_millis(150)),
            )
            .expect(1)
            .mount(&server)
            .await;
        let url = format!("{}/api.json", server.uri());
        let dir = TempDir::new("single-flight");
        let now = SystemTime::now();
        let (first, second) = tokio::join!(
            refresh_with(dir.path(), &url, now, CatalogOperation::Refresh),
            refresh_with(dir.path(), &url, now, CatalogOperation::Refresh),
        );
        assert_eq!(
            [first.attempted, second.attempted]
                .into_iter()
                .filter(|attempted| *attempted)
                .count(),
            1,
            "只有一次真的拉"
        );
    }

    #[tokio::test]
    async fn timeout_aborts_the_request() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api.json"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_bytes(SAMPLE.to_vec())
                    .set_delay(Duration::from_millis(500)),
            )
            .mount(&server)
            .await;
        let url = format!("{}/api.json", server.uri());
        let error = fetch_bytes_with(&url, Duration::from_millis(50), MAX_BODY_BYTES)
            .await
            .expect_err("应超时");
        assert!(error.contains("请求失败"), "{error}");
        assert_eq!(FETCH_TIMEOUT, Duration::from_secs(30));
    }

    #[tokio::test]
    async fn body_over_the_limit_is_rejected() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api.json"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 2048]))
            .mount(&server)
            .await;
        let url = format!("{}/api.json", server.uri());
        let error = fetch_bytes_with(&url, Duration::from_secs(5), 1024)
            .await
            .expect_err("正文超限");
        assert!(error.contains("正文超过"), "{error}");
        assert_eq!(MAX_BODY_BYTES, 64 * 1024 * 1024);
    }

    /// 写一半失败：目标文件还是上一份，临时文件清掉。
    #[test]
    fn interrupted_cache_write_keeps_the_previous_file() {
        let dir = TempDir::new("atomic");
        let path = cache_path(dir.path());
        write_cache(dir.path(), b"old-bytes", UNIX_EPOCH).unwrap();
        let failed = write_atomic(&path, None, |file| {
            file.write_all(b"{\"half\":")?;
            Err(std::io::Error::other("disk full"))
        });
        assert!(failed.is_err());
        assert_eq!(
            read_cache_bytes(dir.path()).as_deref(),
            Some(b"old-bytes".as_slice())
        );
        let leftovers: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".models-dev.json-"))
            .collect();
        assert!(leftovers.is_empty(), "临时文件要清掉：{leftovers:?}");
    }

    /// 旁边写了一半的临时文件不会被当成缓存读。
    #[test]
    fn half_written_temp_file_is_not_read() {
        let dir = TempDir::new("temp-read");
        write_cache(dir.path(), SAMPLE, SystemTime::now()).unwrap();
        let temp = cache_path(dir.path())
            .parent()
            .unwrap()
            .join(".models-dev.json-999-0");
        std::fs::write(temp, b"{\"half\":").unwrap();
        let cached = read_cache(dir.path()).expect("读的是完整那份");
        assert!(cached.model("minimax-cn", "MiniMax-M4").is_some());
    }

    #[test]
    fn freshness_is_24_hours_and_checks_every_hour() {
        let now = SystemTime::now();
        assert!(is_fresh(now - Duration::from_secs(23 * 60 * 60), now));
        assert!(!is_fresh(now - Duration::from_secs(25 * 60 * 60), now));
        assert!(
            is_fresh(now + Duration::from_secs(60), now),
            "未来 mtime 当刚写过"
        );
        assert_eq!(FRESH_EVERY, Duration::from_secs(60 * 60));
    }

    #[test]
    fn retry_backoff_doubles_to_one_hour() {
        let mut wait = next_retry(Duration::ZERO);
        assert_eq!(wait, RETRY_FIRST);
        let mut seen = vec![wait];
        for _ in 0..10 {
            wait = next_retry(wait);
            seen.push(wait);
        }
        assert_eq!(
            seen,
            vec![
                Duration::from_secs(120),
                Duration::from_secs(240),
                Duration::from_secs(480),
                Duration::from_secs(960),
                Duration::from_secs(1920),
                Duration::from_secs(3600),
                Duration::from_secs(3600),
                Duration::from_secs(3600),
                Duration::from_secs(3600),
                Duration::from_secs(3600),
                Duration::from_secs(3600),
            ]
        );
    }

    #[test]
    fn missing_wanted_needs_both_old_catalog_and_old_fetch() {
        let _reset = ResetGlobals::new();
        let dir = TempDir::new("missing-wanted");
        let now = SystemTime::now();
        assert!(missing_wanted(dir.path(), now), "没有缓存时可以补拉");

        write_cache(dir.path(), SAMPLE, now - Duration::from_secs(7 * 60 * 60)).unwrap();
        LAST_FETCH_SECS.store(unix_secs(now), Ordering::SeqCst);
        assert!(!missing_wanted(dir.path(), now), "6 小时内拉过就不补拉");
        LAST_FETCH_SECS.store(
            unix_secs(now - Duration::from_secs(7 * 60 * 60)),
            Ordering::SeqCst,
        );
        assert!(
            missing_wanted(dir.path(), now),
            "目录和上一次拉取都超 6 小时"
        );

        write_cache(dir.path(), SAMPLE, now).unwrap();
        assert!(!missing_wanted(dir.path(), now), "目录新鲜就不补拉");
    }

    /// Missing 真的会在后台拉一次，日志写 Missing。
    #[tokio::test]
    async fn missing_fetches_in_background() {
        let _reset = ResetGlobals::new();
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api.json"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(SAMPLE.to_vec()))
            .expect(1)
            .mount(&server)
            .await;
        let dir = TempDir::new("missing-fetch");
        let now = SystemTime::now();
        write_cache(dir.path(), SAMPLE, now - Duration::from_secs(7 * 60 * 60)).unwrap();
        assert_eq!(bootstrap_global(dir.path()), CatalogSource::Cache);
        LAST_FETCH_SECS.store(0, Ordering::SeqCst);

        let (tx, rx) = tokio::sync::oneshot::channel();
        let tx = Arc::new(Mutex::new(Some(tx)));
        let tx_for_sink = tx.clone();
        set_log_sink(Some(Arc::new(move |event| {
            if event.operation == CatalogOperation::Missing
                && let Some(tx) = tx_for_sink.lock().unwrap().take()
            {
                tx.send(event).ok();
            }
        })));
        missing_with(dir.path(), format!("{}/api.json", server.uri()), now);
        let event = tokio::time::timeout(Duration::from_secs(2), rx)
            .await
            .expect("两秒内补拉")
            .expect("事件");
        assert_eq!(event.source, CatalogSource::Network);
        assert!(event.error.is_none());
    }

    /// 列表跟厂商 live 顺序走：厂商怎么排就怎么显示，不按版本/目录重排；
    /// 目录这次没给的模型排在后面，目录字段照常合并。
    #[test]
    fn live_merge_keeps_vendor_order() {
        let live = |id: &str| LiveModel {
            id: id.to_owned(),
            display_name: None,
            context_window: Some(2_000),
            max_tokens: None,
            tool_update: None,
        };
        let catalog = catalog_with(&[("catalog-a", 0.1), ("catalog-b", 0.2)]);
        let merged = merge_live(
            &catalog,
            "test",
            vec![live("vendor-new"), live("catalog-b")],
        );
        let ids: Vec<&str> = merged.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["vendor-new", "catalog-b", "catalog-a"],
            "厂商顺序在前，目录独有项在后"
        );
        assert_eq!(merged[1].price_input, Some(0.2), "目录字段照常合并");
        assert_eq!(merged[0].price_input, None, "目录没有的模型没有标价");
    }

    #[test]
    fn live_merge_lets_vendor_fields_win_and_keeps_catalog_price() {
        let catalog = snapshot();
        let live = vec![
            LiveModel {
                id: "deepseek-flash".to_owned(),
                display_name: Some("DeepSeek Flash (vendor)".to_owned()),
                context_window: Some(123),
                max_tokens: Some(456),
                tool_update: None,
            },
            LiveModel {
                id: "deepseek-future".to_owned(),
                display_name: Some("Future".to_owned()),
                context_window: Some(999),
                max_tokens: None,
                tool_update: None,
            },
        ];
        let merged = merge_live(&catalog, "deepseek", live);
        let flash = merged
            .iter()
            .find(|model| model.id == "deepseek-flash")
            .expect("flash");
        assert_eq!(flash.name, "DeepSeek Flash (vendor)");
        assert_eq!(flash.context_window, Some(123));
        assert_eq!(flash.max_tokens, Some(456));
        assert!(flash.price_input.is_some(), "目录价格保留");
        assert!(flash.efforts.contains(&"none".to_owned()));
        let future = merged
            .iter()
            .find(|model| model.id == "deepseek-future")
            .expect("future");
        assert_eq!(future.context_window, Some(999));
        assert!(!future.thinks);
    }

    #[test]
    fn parse_live_models_accepts_array_and_data_wrapper() {
        let wrapped: Value = serde_json::from_str(
            r#"{"data":[{"id":"m1","display_name":"M1","context_length":1000,"max_output_tokens":200}]}"#,
        )
        .unwrap();
        let models = parse_live_models(&wrapped);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "m1");
        assert_eq!(models[0].context_window, Some(1000));
        let array: Value = serde_json::from_str(
            r#"[{"id":"m2","name":"M2","context_window":3000,"max_tokens":400}]"#,
        )
        .unwrap();
        assert_eq!(parse_live_models(&array)[0].max_tokens, Some(400));
    }

    /// 目录里 deepseek-flash 写死 addition-only（同 DSH 默认目录）；其余模型没有来源。
    #[test]
    fn catalog_declares_deepseek_flash_addition_only() {
        let snapshot = snapshot();
        let models = snapshot.models_for("deepseek");
        let flash = models
            .iter()
            .find(|model| model.id == "deepseek-flash")
            .expect("deepseek-flash");
        assert_eq!(flash.tool_update, Some(ToolUpdate::AdditionOnly));
        let plain = models
            .iter()
            .find(|model| model.id == "deepseek-v4-pro")
            .expect("deepseek-v4-pro");
        assert_eq!(plain.tool_update, None, "没写死的模型不声明能力");
        assert!(
            snapshot
                .models_for("minimax-cn")
                .iter()
                .all(|model| model.tool_update.is_none()),
            "MiniMax 没有来源，按没声明算"
        );
        assert_eq!(
            snapshot.tool_update_for("deepseek", "deepseek-flash"),
            Some(ToolUpdate::AdditionOnly)
        );
        assert_eq!(
            snapshot.tool_update_for("deepseek", "mystery-model"),
            None,
            "目录里没有的模型按没声明算"
        );
    }

    /// 获取模型时读厂商返回的 api_capabilities.anthropic_messages.tool_update：只认
    /// addition-only；读到的能力落进模型信息（驼峰 toolUpdate）。
    #[test]
    fn vendor_tool_update_is_read_from_the_model_listing() {
        let listing: Value = serde_json::from_str(
            r#"{"data":[
                {"id":"m1","api_capabilities":{"anthropic_messages":{"tool_update":"addition-only"}}},
                {"id":"m2","api_capabilities":{"anthropic_messages":{"tool_update":"in-history"}}},
                {"id":"m3"}
            ]}"#,
        )
        .unwrap();
        let models = parse_live_models(&listing);
        assert_eq!(models[0].tool_update, Some(ToolUpdate::AdditionOnly));
        assert_eq!(models[1].tool_update, None, "只认 addition-only");
        assert_eq!(models[2].tool_update, None, "没声明就是没能力");
        let saved = serde_json::to_value(live_models_info(&models)).unwrap();
        assert_eq!(saved[0]["toolUpdate"], "addition-only");
        assert!(
            saved[2].get("toolUpdate").is_none(),
            "没有能力时不写字段：{saved}"
        );
    }

    /// 厂商字段写进合并后的模型信息；厂商这次没声明时保留目录的能力。
    #[test]
    fn live_merge_carries_vendor_tool_update() {
        let catalog = snapshot();
        let merged = merge_live(
            &catalog,
            "deepseek",
            vec![LiveModel {
                id: "deepseek-flash".to_owned(),
                display_name: None,
                context_window: None,
                max_tokens: None,
                tool_update: None,
            }],
        );
        assert_eq!(
            merged[0].tool_update,
            Some(ToolUpdate::AdditionOnly),
            "厂商没声明时保留目录能力"
        );
        let merged = merge_live(
            &catalog,
            "deepseek",
            vec![LiveModel {
                id: "deepseek-new".to_owned(),
                display_name: None,
                context_window: None,
                max_tokens: None,
                tool_update: Some(ToolUpdate::AdditionOnly),
            }],
        );
        assert_eq!(
            merged[0].tool_update,
            Some(ToolUpdate::AdditionOnly),
            "厂商声明的能力落进模型信息"
        );
    }

    #[test]
    fn models_url_asks_the_chat_base_for_anthropic_endpoints() {
        assert_eq!(
            models_url("https://api.deepseek.com/anthropic"),
            "https://api.deepseek.com/v1/models"
        );
        assert_eq!(
            models_url("https://api.minimaxi.com/anthropic/"),
            "https://api.minimaxi.com/v1/models"
        );
        assert_eq!(
            models_url("https://api.minimax.io/anthropic"),
            "https://api.minimax.io/v1/models"
        );
        assert_eq!(
            models_url("https://relay.example.com"),
            "https://relay.example.com/v1/models"
        );
    }

    #[test]
    fn empty_live_list_is_not_written_and_keeps_the_previous_file() {
        let dir = TempDir::new("live-empty");
        let saved = live_models_info(&[LiveModel {
            id: "m1".to_owned(),
            display_name: None,
            context_window: None,
            max_tokens: None,
            tool_update: None,
        }]);
        save_live(dir.path(), "conn", 7, saved).expect("存列表");
        save_live(dir.path(), "conn", 8, Vec::new()).expect("空表不写");
        let live = read_live(dir.path(), "conn").expect("上一次的文件还在");
        assert_eq!(live.fetched_at, 7, "空表不动上一次的时间");
        assert_eq!(
            live.models
                .iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            vec!["m1"]
        );
    }

    #[test]
    fn unreadable_live_file_reads_as_missing() {
        let dir = TempDir::new("live-broken");
        assert!(read_live(dir.path(), "conn").is_none(), "没存过是 None");
        std::fs::create_dir_all(live_dir(dir.path())).expect("列表目录");
        std::fs::write(live_path(dir.path(), "conn"), "").expect("空文件");
        assert!(read_live(dir.path(), "conn").is_none(), "空文件读不出来");
        std::fs::write(live_path(dir.path(), "conn"), "{\"fetchedAt\":").expect("坏 JSON");
        assert!(read_live(dir.path(), "conn").is_none(), "坏 JSON 读不出来");
    }
}

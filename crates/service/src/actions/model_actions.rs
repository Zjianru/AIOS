//! Kind 改模型设置的四个确认卡动作：改一个模型的设置、改后台用的模型、
//! 现在刷新目录、测试一个模型。
//!
//! 前两个动作真正写的时候走设置页同一条服务命令（model-settings-update /
//! background-models-update）；卡上带打开时的 expected，点卡时被页面改过的那一项
//! 不写、其他项照写，回执写「已经变了」。后两个动作只读/只发一次测试请求。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::SystemTime;

use serde_json::{Map, Value, json};

use credentials::{Keyring, KeyringView, ModelRow};
use model::resolve::{EffortVariant, ModelResolution, ReasoningKind};

use super::{ActionEnv, ActionFuture, ActionKind, ActionOutcome, CardFact};
use crate::model_settings_cache::ModelSettingsCache;
use crate::model_settings_write::{
    APPLY_ORDER, CONFLICT_REASON, Field, apply_field, current_field_value, same_value,
};
use crate::model_test::{MODEL_TEST_PROMPT, model_test_budget};
use crate::protocol::{
    BackgroundChoiceInput, BackgroundModelsUpdateRequest, ModelSettingsUpdateRequest,
};
use crate::root_lifecycle::RootHost;
use crate::settings::{self, BackgroundChoice, BackgroundMode, Settings};

const MODEL_SETTINGS: &str = "model_settings_update";
const BACKGROUND_MODELS: &str = "background_models_update";
const CATALOG_REFRESH: &str = "catalog_refresh";
const MODEL_TEST: &str = "model_test";

fn object(raw: &Value) -> Result<&Map<String, Value>, String> {
    raw.as_object()
        .ok_or_else(|| "details 必须是 JSON 对象".to_owned())
}

fn text(object: &Map<String, Value>, key: &str) -> Result<String, String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("details.{key} 必须是非空字符串"))
}

fn model_key(object: &Map<String, Value>) -> Result<(String, String), String> {
    Ok((text(object, "connection")?, text(object, "model")?))
}

fn keyring(env: &ActionEnv<'_>) -> Result<Keyring, String> {
    Keyring::open_read_only(env.data_dir, env.identity)
        .map_err(|error| format!("Keyring 读不出来：{error}"))
}

fn resolution_for(
    connection: &credentials::ConnectionInfo,
    provider: &str,
    model: &str,
    row: Option<&ModelRow>,
    live: Option<&model::catalog::ModelInfo>,
) -> ModelResolution {
    // 动作自己的解析用一份新缓存；结果和设置读面/begin_turn 的解析相同。
    ModelSettingsCache::new().resolve_with_row(&connection.id, provider, model, row, live)
}

fn connection_row(
    env: &ActionEnv<'_>,
    connection_id: &str,
    model_id: &str,
) -> Result<(credentials::ConnectionInfo, ModelRow), String> {
    let view = keyring(env)?.view();
    let connection = view
        .connections
        .into_iter()
        .find(|connection| connection.id == connection_id)
        .ok_or_else(|| format!("找不到连接 {connection_id}"))?;
    let row = connection
        .models
        .as_deref()
        .and_then(|rows| rows.iter().find(|row| row.id == model_id))
        .cloned()
        .ok_or_else(|| {
            format!("模型 {model_id} 不在连接 {connection_id} 的模型目录里；先把它加进目录再改")
        })?;
    Ok((connection, row))
}

fn live_model(
    data_dir: &Path,
    connection: &credentials::ConnectionInfo,
    model: &str,
) -> Option<model::catalog::ModelInfo> {
    model::catalog::read_live(data_dir, &connection.id)
        .and_then(|list| list.models.into_iter().find(|info| info.id == model))
}

fn reasoning_label(kind: ReasoningKind) -> &'static str {
    match kind {
        ReasoningKind::Effort => "按档",
        ReasoningKind::BudgetTokens => "按预算",
        ReasoningKind::Toggle => "只开关",
        ReasoningKind::None => "不思考",
    }
}

fn price_text(value: &Value) -> String {
    match value {
        Value::Null => "没有价格".to_owned(),
        Value::Number(number) => number.to_string(),
        other => other.to_string(),
    }
}

fn variants(value: &Value) -> Vec<EffortVariant> {
    serde_json::from_value::<Vec<EffortVariant>>(value.clone()).unwrap_or_default()
}

fn render_value(field: Field, value: &Value) -> String {
    match field {
        Field::Name => value
            .as_str()
            .filter(|name| !name.is_empty())
            .unwrap_or("（空）")
            .to_owned(),
        Field::ContextWindow | Field::MaxTokens => value
            .as_u64()
            .map(|number| number.to_string())
            .unwrap_or_else(|| value.to_string()),
        Field::PriceInput | Field::PriceOutput | Field::PriceCacheRead | Field::PriceCacheWrite => {
            price_text(value)
        }
        Field::Images => match value.as_bool() {
            Some(true) => "能看图".to_owned(),
            Some(false) => "不能看图".to_owned(),
            None => value.to_string(),
        },
        Field::ReasoningKind => value
            .as_str()
            .and_then(ReasoningKind::parse)
            .map(reasoning_label)
            .unwrap_or("（未知）")
            .to_owned(),
        Field::Efforts => value
            .as_array()
            .map(|levels| {
                levels
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
                    .join("、")
            })
            .filter(|levels| !levels.is_empty())
            .unwrap_or_else(|| "（空）".to_owned()),
        Field::EffortTable => variants(value)
            .iter()
            .map(|variant| variant.name.clone())
            .collect::<Vec<_>>()
            .join("、"),
    }
}

/// 三位一段的数字，卡上照原型写 64,000 而不是 64000。
fn with_thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// 请求体里没有单独写清楚、只报个数的字段；不把 JSON 原文搬上卡。
fn extra_request_fields(body: &Value) -> usize {
    let Some(object) = body.as_object() else {
        return usize::from(!body.is_null());
    };
    let mut extra = 0;
    for (key, value) in object {
        match key.as_str() {
            "thinking" => {
                if let Some(thinking) = value.as_object() {
                    extra += thinking
                        .keys()
                        .filter(|key| !matches!(key.as_str(), "type" | "budget_tokens"))
                        .count();
                } else {
                    extra += 1;
                }
            }
            "output_config" => {
                if let Some(output) = value.as_object() {
                    extra += output.keys().filter(|key| key.as_str() != "effort").count();
                } else {
                    extra += 1;
                }
            }
            _ => extra += 1,
        }
    }
    extra
}

/// 一档在卡上怎么写：预算/开关/effort 用人话，其余字段只报个数。
fn variant_text(variant: &EffortVariant) -> String {
    let mut parts = Vec::new();
    if let Some(thinking) = variant.body.get("thinking") {
        match thinking.get("type").and_then(Value::as_str) {
            Some("disabled") => parts.push("不思考".to_owned()),
            Some("enabled") => match thinking.get("budget_tokens").and_then(Value::as_u64) {
                Some(budget) => parts.push(format!("思考预算 {}", with_thousands(budget))),
                None => parts.push("开思考".to_owned()),
            },
            _ => parts.push("开思考".to_owned()),
        }
    }
    if let Some(effort) = variant
        .body
        .pointer("/output_config/effort")
        .and_then(Value::as_str)
    {
        parts.push(format!("effort 写 {effort}"));
    }
    let extra = extra_request_fields(&variant.body);
    if extra > 0 {
        parts.push(format!("另有 {extra} 个请求字段"));
    }
    if !variant.headers.is_empty() {
        parts.push(format!("另加 {} 个请求头", variant.headers.len()));
    }
    if parts.is_empty() {
        "不加请求字段".to_owned()
    } else {
        parts.join("，")
    }
}

/// 模型在卡上的名字：显示名 · 连接名（· 档）。不写 connection/model 这种内部键。
fn model_label(
    keyring: Option<&KeyringView>,
    connection_id: &str,
    model_id: &str,
    effort: Option<&str>,
) -> String {
    let connection = keyring.and_then(|view| {
        view.connections
            .iter()
            .find(|connection| connection.id == connection_id)
    });
    let connection_name = connection
        .map(|connection| connection.name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or("这个连接");
    let mut model_name = connection
        .and_then(|connection| connection.models.as_deref())
        .and_then(|rows| rows.iter().find(|row| row.id == model_id))
        .and_then(|row| row.name.as_deref())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    if model_name.is_none()
        && let Some(connection) = connection
    {
        let provider =
            model::catalog::provider_id_for_connection(&connection.preset, &connection.endpoint);
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        model_name = catalog
            .model(&provider, model_id)
            .map(|model| model.name.trim())
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
    }
    let mut label = format!(
        "{} · {connection_name}",
        model_name.as_deref().unwrap_or(model_id)
    );
    if let Some(effort) = effort.map(str::trim).filter(|effort| !effort.is_empty()) {
        label.push_str(" · ");
        label.push_str(effort);
    }
    label
}

/// 一档思考在卡上的说法。
fn thinking_text(thinking: Option<&Value>) -> String {
    let Some(thinking) = thinking else {
        return "没写思考".to_owned();
    };
    match thinking.get("type").and_then(Value::as_str) {
        Some("disabled") => "不思考".to_owned(),
        Some("enabled") => match thinking.get("budget_tokens").and_then(Value::as_u64) {
            Some(budget) => format!("思考预算 {}", with_thousands(budget)),
            None => "开思考".to_owned(),
        },
        _ => "开思考".to_owned(),
    }
}

/// 一个字段值在差异里怎么写：按原值完整写，不按字符数截；宽度交给卡片排版（D229）。
fn diff_value_text(value: &Value) -> String {
    match value {
        Value::Null => "空值".to_owned(),
        Value::Bool(true) => "true".to_owned(),
        Value::Bool(false) => "false".to_owned(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        Value::Object(object) if object.is_empty() => "空对象".to_owned(),
        Value::Array(items) if items.is_empty() => "空数组".to_owned(),
        other => other.to_string(),
    }
}

fn diff_value_or_missing(value: Option<&Value>) -> String {
    value.map_or_else(|| "没写".to_owned(), diff_value_text)
}

/// 两边显示文字一样、实际值不一样时（字符串 "5" 与数字 5），退回带引号的写法，
/// 让「不等但同文」的改动在卡上也看得出来。
fn exact_value_or_missing(value: Option<&Value>) -> String {
    match value {
        None => "没写".to_owned(),
        Some(Value::Null) => "空值".to_owned(),
        Some(Value::String(text)) => serde_json::to_string(text).unwrap_or_else(|_| text.clone()),
        Some(other) => other.to_string(),
    }
}

fn diff_value_pair(before: Option<&Value>, after: Option<&Value>) -> (String, String) {
    let (old, new) = (diff_value_or_missing(before), diff_value_or_missing(after));
    if old == new && before != after {
        (
            exact_value_or_missing(before),
            exact_value_or_missing(after),
        )
    } else {
        (old, new)
    }
}

/// 一句人话摘要能不能完整表达这个值：标量和空对象/空数组可以，
/// 非空对象/数组交给逐层路径写，不把结构压成一句摘要。
fn summary_can_carry(value: Option<&Value>) -> bool {
    match value {
        None => true,
        Some(Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)) => true,
        Some(Value::Object(object)) => object.is_empty(),
        Some(Value::Array(items)) => items.is_empty(),
    }
}

/// 请求体里的一段路径：对象键或数组下标。
/// 两种段分开存，单元素数组 `a[0]` 和键名是 "0" 的对象 `a → 0` 不会混成同一段。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum BodySegment {
    Key(String),
    Index(usize),
}

/// 卡上一个对象键的写法：普通键原样；含路径符号（`[`、`]`、`→`）、引号、反斜杠、
/// 控制字符或首尾空格的键，用 JSON 字符串的写法加引号，免得和「层级 →」「下标 [i]」同名。
fn display_key(name: &str) -> String {
    let plain = !name.is_empty()
        && name.trim() == name
        && !name
            .chars()
            .any(|c| matches!(c, '[' | ']' | '→' | '"' | '\\') || c.is_control());
    if plain {
        name.to_owned()
    } else {
        serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\""))
    }
}

/// 卡上给人看的路径：键逐层用「→」连，数组下标写成 `[i]` 接在前一段后面；
/// 键本身带路径符号时加引号（如字面键 `"a → b"` 与嵌套 `a → b`、字面键
/// `"payload[0]"` 与数组项 `payload[0]`），同值时也分得清来源。
fn display_path(path: &[BodySegment]) -> String {
    let mut shown = String::new();
    for segment in path {
        match segment {
            BodySegment::Key(name) => {
                if !shown.is_empty() {
                    shown.push_str(" → ");
                }
                shown.push_str(&display_key(name));
            }
            BodySegment::Index(index) => {
                shown.push('[');
                shown.push_str(&index.to_string());
                shown.push(']');
            }
        }
    }
    shown
}

/// 一组对象键的路径（固定位置的摘要把对应叶子从差异里去掉时用）。
fn key_path(names: &[&str]) -> Vec<BodySegment> {
    names
        .iter()
        .map(|name| BodySegment::Key((*name).to_owned()))
        .collect()
}

/// 请求体按叶子拆成路径；数组按项拆，空对象/空数组也当一个值，
/// 别让「加了个空对象」看不见。
/// 名字像密钥的字段连整个对象/数组当一个叶子，不再往下拆：子孙值都不上卡。
fn collect_body_leaves<'a>(
    value: &'a Value,
    prefix: &[BodySegment],
    out: &mut BTreeMap<Vec<BodySegment>, &'a Value>,
) {
    match value {
        Value::Object(object) if !object.is_empty() => {
            for (name, child) in object {
                let mut path = prefix.to_vec();
                path.push(BodySegment::Key(name.clone()));
                if sensitive_name(name) {
                    out.insert(path, child);
                } else {
                    collect_body_leaves(child, &path, out);
                }
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for (index, child) in items.iter().enumerate() {
                let mut path = prefix.to_vec();
                path.push(BodySegment::Index(index));
                collect_body_leaves(child, &path, out);
            }
        }
        other => {
            if !prefix.is_empty() {
                out.insert(prefix.to_vec(), other);
            }
        }
    }
}

/// 像密钥的字段名：卡上只写哪项变了，不回显值。
/// 比名字时去掉下划线和连字符，accessToken / access_token 都算。
fn sensitive_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let compact: String = name.chars().filter(|c| !matches!(c, '_' | '-')).collect();
    if matches!(compact.as_str(), "key" | "token" | "password" | "secret") {
        return true;
    }
    if compact.ends_with("key") || compact.ends_with("token") {
        return true;
    }
    [
        "apikey",
        "authorization",
        "authtoken",
        "accesstoken",
        "refreshtoken",
        "idtoken",
        "secret",
        "password",
        "credential",
        "cookie",
    ]
    .iter()
    .any(|needle| compact.contains(needle))
}

fn sensitive_path(path: &[BodySegment]) -> bool {
    match path.last() {
        Some(BodySegment::Key(name)) => sensitive_name(name),
        Some(BodySegment::Index(_)) | None => false,
    }
}

fn diff_field_line(path: &[BodySegment], before: Option<&Value>, after: Option<&Value>) -> String {
    let shown = display_path(path);
    if sensitive_path(path) {
        return match (before, after) {
            (Some(_), None) => format!("去掉请求字段 {shown}"),
            (None, Some(_)) => format!("加请求字段 {shown}（值不显示）"),
            _ => format!("请求字段 {shown} 改了（值不显示）"),
        };
    }
    let (old, new) = diff_value_pair(before, after);
    format!("请求字段 {shown}：{old} → {new}")
}

/// 人话摘要「思考预算 N / 不思考」有没有完整说出这个 thinking 对象：
/// 只认 enabled + u64 预算、disabled 不带预算；其余类型或预算写法不摘要，逐叶子写。
fn thinking_summary_exact(thinking: Option<&Value>) -> bool {
    let Some(thinking) = thinking.and_then(Value::as_object) else {
        return false;
    };
    match thinking.get("type").and_then(Value::as_str) {
        Some("enabled") => match thinking.get("budget_tokens") {
            None => true,
            Some(Value::Number(budget)) => budget.as_u64().is_some(),
            Some(_) => false,
        },
        Some("disabled") => !thinking.contains_key("budget_tokens"),
        _ => false,
    }
}

/// 改过的档只写真正变了的字段：哪个字段、旧值 → 新值；请求头只说哪项变了，不写值。
fn variant_diff(before: &EffortVariant, after: &EffortVariant) -> String {
    let mut parts = Vec::new();

    let mut before_leaves = BTreeMap::new();
    let mut after_leaves = BTreeMap::new();
    collect_body_leaves(&before.body, &[], &mut before_leaves);
    collect_body_leaves(&after.body, &[], &mut after_leaves);

    let before_thinking = before.body.get("thinking");
    let after_thinking = after.body.get("thinking");
    // 两边都是对象、摘要文字也不同、而且摘要能完整表达两边时，才合并成一句「思考」。
    // 摘要一样或表达不全时不合并；下面删掉的两个叶子只在摘要确实代表它们时才算已显示。
    let both_thinking_objects = matches!(
        (before_thinking, after_thinking),
        (Some(Value::Object(_)), Some(Value::Object(_)))
    );
    let thinking_summary = if both_thinking_objects {
        let before_text = thinking_text(before_thinking);
        let after_text = thinking_text(after_thinking);
        if before_text != after_text
            && thinking_summary_exact(before_thinking)
            && thinking_summary_exact(after_thinking)
        {
            parts.push(format!("思考：{before_text} → {after_text}"));
            true
        } else {
            false
        }
    } else {
        false
    };

    let before_effort = before.body.pointer("/output_config/effort");
    let after_effort = after.body.pointer("/output_config/effort");
    // effort 正常是字符串；哪边是对象/数组时照叶子逐层写，不把结构压成一句原文。
    let effort_summary = before_effort != after_effort
        && summary_can_carry(before_effort)
        && summary_can_carry(after_effort);
    if effort_summary {
        let (old, new) = diff_value_pair(before_effort, after_effort);
        parts.push(format!("effort：{old} → {new}"));
    }

    if thinking_summary {
        for key in ["type", "budget_tokens"] {
            before_leaves.remove(&key_path(&["thinking", key]));
            after_leaves.remove(&key_path(&["thinking", key]));
        }
    }
    if effort_summary {
        before_leaves.remove(&key_path(&["output_config", "effort"]));
        after_leaves.remove(&key_path(&["output_config", "effort"]));
    }
    let mut paths: BTreeSet<&[BodySegment]> = before_leaves.keys().map(Vec::as_slice).collect();
    paths.extend(after_leaves.keys().map(Vec::as_slice));
    for path in paths {
        let old = before_leaves.get(path);
        let new = after_leaves.get(path);
        if old == new {
            continue;
        }
        parts.push(diff_field_line(path, old.copied(), new.copied()));
    }

    for (name, value) in &after.headers {
        match before.headers.get(name) {
            None => parts.push(format!("加请求头 {name}")),
            Some(old) if old != value => parts.push(format!("请求头 {name} 改了")),
            Some(_) => {}
        }
    }
    for name in before.headers.keys() {
        if !after.headers.contains_key(name) {
            parts.push(format!("去掉请求头 {name}"));
        }
    }

    if parts.is_empty() {
        "请求字段或请求头有改动".to_owned()
    } else {
        parts.join("；")
    }
}

/// 档位表前后变化里真正新增/改过的档，卡上写清那一档是什么。
fn variant_facts(before: &Value, after: &Value) -> Vec<CardFact> {
    let before = variants(before);
    let after = variants(after);
    let mut facts = Vec::new();
    for variant in &after {
        match before.iter().find(|old| old.name == variant.name) {
            None => facts.push(CardFact {
                name: format!("新档 {}", variant.name),
                value: variant_text(variant),
            }),
            Some(old) if old.body != variant.body || old.headers != variant.headers => {
                facts.push(CardFact {
                    name: format!("改过的档 {}", variant.name),
                    value: variant_diff(old, variant),
                });
            }
            Some(_) => {}
        }
    }
    facts
}

pub(crate) struct ModelSettingsAction;

impl ModelSettingsAction {
    pub(crate) fn new() -> Self {
        Self
    }

    fn changes(details: &Value) -> Result<&Map<String, Value>, String> {
        details
            .get("changes")
            .and_then(Value::as_object)
            .filter(|changes| !changes.is_empty())
            .ok_or_else(|| "details.changes 至少要带一项".to_owned())
    }

    fn target(
        env: &ActionEnv<'_>,
        details: &Value,
    ) -> Result<
        (
            credentials::ConnectionInfo,
            ModelRow,
            String,
            Option<model::catalog::ModelInfo>,
            ModelResolution,
        ),
        String,
    > {
        let (connection_id, model_id) = model_key(object(details)?)?;
        let (connection, row) = connection_row(env, &connection_id, &model_id)?;
        let provider =
            model::catalog::provider_id_for_connection(&connection.preset, &connection.endpoint);
        let live = live_model(env.data_dir, &connection, &model_id);
        let resolution =
            resolution_for(&connection, &provider, &model_id, Some(&row), live.as_ref());
        Ok((connection, row, provider, live, resolution))
    }
}

impl ActionKind for ModelSettingsAction {
    fn name(&self) -> &str {
        MODEL_SETTINGS
    }

    fn skill(&self) -> &str {
        "aios-settings"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let object = object(raw)?;
        let (connection, model) = model_key(object)?;
        let changes = object
            .get("changes")
            .and_then(Value::as_object)
            .filter(|changes| !changes.is_empty())
            .ok_or_else(|| "details.changes 至少要带一项".to_owned())?;
        let mut normalized = Map::new();
        for (name, value) in changes {
            Field::parse(name).ok_or_else(|| format!("不认识的项：{name}"))?;
            normalized.insert(name.clone(), value.clone());
        }
        // 点卡时 details 已经带着打开时看到的 expected；这里原样保留，不重新读现在值。
        let expected = object
            .get("$expected")
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        Ok(json!({
            "connection": connection,
            "model": model,
            "changes": normalized,
            "$expected": expected,
        }))
    }

    fn prepare(&self, raw: &Value, env: &ActionEnv<'_>) -> Result<Value, String> {
        let details = self.details(raw)?;
        let changes = Self::changes(&details)?;
        let (connection, mut row, provider, live, before) = Self::target(env, &details)?;
        let model_id = details["model"].as_str().unwrap_or_default();
        let mut actual = Map::new();
        let mut expected = Map::new();
        for field in APPLY_ORDER {
            let Some(value) = changes.get(field.name()) else {
                continue;
            };
            let mut after_row = row.clone();
            apply_field(&mut after_row, *field, value)
                .map_err(|reason| format!("{}：{reason}", field.label()))?;
            let after = resolution_for(
                &connection,
                &provider,
                model_id,
                Some(&after_row),
                live.as_ref(),
            );
            let before_value = current_field_value(&before, *field);
            let after_value = current_field_value(&after, *field);
            if same_value(&before_value, &after_value) {
                continue;
            }
            row = after_row;
            actual.insert(field.name().to_owned(), value.clone());
            expected.insert(field.name().to_owned(), before_value);
        }
        if actual.is_empty() {
            return Err("这些项已经是这个值了，不用改".to_owned());
        }
        Ok(json!({
            "connection": details["connection"].clone(),
            "model": details["model"].clone(),
            "changes": actual,
            "$expected": expected,
        }))
    }

    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let changes = Self::changes(details)?;
        let (connection, row, provider, live, before) = Self::target(env, details)?;
        let model_id = details["model"].as_str().unwrap_or_default();
        let mut after_row = row.clone();
        for field in APPLY_ORDER {
            if let Some(value) = changes.get(field.name()) {
                apply_field(&mut after_row, *field, value)
                    .map_err(|reason| format!("{}：{reason}", field.label()))?;
            }
        }
        let after = resolution_for(
            &connection,
            &provider,
            model_id,
            Some(&after_row),
            live.as_ref(),
        );
        let mut facts = Vec::new();
        let mut cache_breaking = false;
        for field in APPLY_ORDER {
            let Some(value) = changes.get(field.name()) else {
                continue;
            };
            let before_value = current_field_value(&before, *field);
            let after_value = current_field_value(&after, *field);
            if same_value(&before_value, &after_value) {
                continue;
            }
            if field.cache_breaking() {
                cache_breaking = true;
            }
            let separator = if value.is_null() { "恢复成" } else { "→" };
            facts.push(CardFact {
                name: field.label().to_owned(),
                value: format!(
                    "{} {separator} {}",
                    render_value(*field, &before_value),
                    render_value(*field, &after_value)
                ),
            });
            if matches!(*field, Field::Efforts | Field::EffortTable) {
                facts.extend(variant_facts(
                    &current_field_value(&before, Field::EffortTable),
                    &current_field_value(&after, Field::EffortTable),
                ));
            }
        }
        if facts.is_empty() {
            return Err("这些项已经是这个值了，不用改".to_owned());
        }
        if cache_breaking {
            facts.push(CardFact {
                name: "消息缓存".to_owned(),
                value: model::resolve::CACHE_BREAK_NOTICE.to_owned(),
            });
        }
        Ok(facts)
    }

    fn reconcile(
        &self,
        _details: &Value,
        _facts: &[CardFact],
        _env: &ActionEnv<'_>,
    ) -> Result<(), String> {
        // 逐项冲突由写命令按 expected 处理：一项变了不挡其他项，所以不在卡片层整张拒绝。
        Ok(())
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let object = object(details)?;
            let (connection, model) = model_key(object)?;
            let changes = Self::changes(details)?;
            let expected = object
                .get("$expected")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let response = host
                .model_settings_update(ModelSettingsUpdateRequest {
                    connection: connection.clone(),
                    model: model.clone(),
                    request_id: uuid::Uuid::new_v4().to_string(),
                    changes: changes.clone().into_iter().collect(),
                    expected: expected.into_iter().collect(),
                    by: Some(model::resolve::By::Kind),
                })
                .map_err(|error| error.to_string())?;
            let applied = response.applied.len();
            let restored = response.restored.len();
            let conflicts: Vec<&str> = response
                .conflicts
                .iter()
                .map(|failure| failure.field.as_str())
                .collect();
            let failed: Vec<&str> = response
                .failed
                .iter()
                .map(|failure| failure.field.as_str())
                .collect();
            if applied == 0 && restored == 0 {
                if !conflicts.is_empty() {
                    return Err(format!(
                        "没有执行：已经变了：{}（{}）",
                        conflicts.join("、"),
                        CONFLICT_REASON
                    ));
                }
                if !failed.is_empty() {
                    return Err(format!("没有执行：没写成：{}", failed.join("、")));
                }
                return Err("没有执行：没有项写进去".to_owned());
            }
            let mut summary = format!("改好了 {applied} 项");
            if restored > 0 {
                summary.push_str(&format!("，恢复 {restored} 项"));
            }
            if !conflicts.is_empty() {
                summary.push_str(&format!("；已经变了：{}（没有写）", conflicts.join("、")));
            }
            if !failed.is_empty() {
                summary.push_str(&format!("；没写成：{}", failed.join("、")));
            }
            if let Some(cache) = &response.cache_invalidation {
                summary.push_str(&format!("；{}", cache.notice));
            }
            let data = serde_json::to_value(&response)
                .map_err(|error| format!("回执没法序列化：{error}"))?;
            Ok(ActionOutcome { summary, data })
        })
    }
}

/// 后台两个用途在卡上的名字。
fn purpose_label(compaction: bool) -> &'static str {
    if compaction { "压缩对话" } else { "做梦" }
}

fn parse_background_choice(value: &Value, purpose: &str) -> Result<BackgroundChoice, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{purpose} 必须是 JSON 对象"))?;
    let mode = object
        .get("mode")
        .and_then(Value::as_str)
        .map(str::trim)
        .and_then(BackgroundMode::parse)
        .ok_or_else(|| format!("{purpose}.mode 只认 follow 或 model"))?;
    if mode == BackgroundMode::Follow {
        return Ok(BackgroundChoice::default());
    }
    let connection = object
        .get("connection")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{purpose} 指定模型要带 connection"))?;
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{purpose} 指定模型要带 model"))?;
    let effort = object
        .get("effort")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    Ok(BackgroundChoice {
        mode,
        connection: Some(connection.to_owned()),
        model: Some(model.to_owned()),
        effort,
    })
}

fn choice_json(choice: &BackgroundChoice) -> Value {
    json!({
        "mode": choice.mode.as_str(),
        "connection": choice.connection,
        "model": choice.model,
        "effort": choice.effort,
    })
}

fn same_choice(left: &BackgroundChoice, right: &BackgroundChoice) -> bool {
    left.mode == right.mode
        && left.connection == right.connection
        && left.model == right.model
        && left.effort == right.effort
}

fn describe_choice(
    compaction: bool,
    choice: &crate::protocol::BackgroundChoiceView,
    keyring: Option<&KeyringView>,
) -> String {
    if choice.mode == "follow" {
        if compaction {
            "跟着对话".to_owned()
        } else {
            "跟着 Kind 对话".to_owned()
        }
    } else {
        model_label(
            keyring,
            &choice.current_connection,
            &choice.current_model,
            Some(choice.current_effort.as_str()),
        )
    }
}

pub(crate) struct BackgroundModelsAction;

impl BackgroundModelsAction {
    pub(crate) fn new() -> Self {
        Self
    }

    fn requested(details: &Value) -> Result<Vec<(bool, BackgroundChoice)>, String> {
        let object = object(details)?;
        let mut requested = Vec::new();
        if let Some(value) = object.get("compaction") {
            requested.push((true, parse_background_choice(value, "compaction")?));
        }
        if let Some(value) = object.get("dream") {
            requested.push((false, parse_background_choice(value, "dream")?));
        }
        if requested.is_empty() {
            return Err("details 至少要带 compaction 或 dream 一项".to_owned());
        }
        Ok(requested)
    }

    fn next_settings(current: &Settings, requested: &[(bool, BackgroundChoice)]) -> Settings {
        let mut next = current.clone();
        for (compaction, choice) in requested {
            if *compaction {
                next.background.compaction = choice.clone();
            } else {
                next.background.dream = choice.clone();
            }
        }
        next
    }
}

impl ActionKind for BackgroundModelsAction {
    fn name(&self) -> &str {
        BACKGROUND_MODELS
    }

    fn skill(&self) -> &str {
        "aios-settings"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let requested = Self::requested(raw)?;
        let mut out = Map::new();
        for (compaction, choice) in requested {
            out.insert(
                if compaction { "compaction" } else { "dream" }.to_owned(),
                choice_json(&choice),
            );
        }
        let expected = raw
            .get("$expected")
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        out.insert("$expected".to_owned(), expected);
        Ok(Value::Object(out))
    }

    fn prepare(&self, raw: &Value, env: &ActionEnv<'_>) -> Result<Value, String> {
        let details = self.details(raw)?;
        let requested = Self::requested(&details)?;
        let current = settings::load(env.data_dir);
        let view = keyring(env)?.view();
        let mut actual = Map::new();
        let mut expected = Map::new();
        for (compaction, choice) in requested {
            if choice.mode == BackgroundMode::Model {
                let connection = choice.connection.clone().unwrap_or_default();
                if !view.connections.iter().any(|known| known.id == connection) {
                    return Err(format!("后台用的模型指向的连接不存在：{connection}"));
                }
            }
            let now = if compaction {
                current.background.compaction.clone()
            } else {
                current.background.dream.clone()
            };
            if same_choice(&now, &choice) {
                continue;
            }
            actual.insert(
                if compaction { "compaction" } else { "dream" }.to_owned(),
                choice_json(&choice),
            );
            expected.insert(
                if compaction { "compaction" } else { "dream" }.to_owned(),
                choice_json(&now),
            );
        }
        if actual.is_empty() {
            return Err("这些设置已经是这个值了，不用改".to_owned());
        }
        let mut out = Map::new();
        out.insert("$expected".to_owned(), Value::Object(expected));
        for key in ["compaction", "dream"] {
            if let Some(value) = actual.get(key) {
                out.insert(key.to_owned(), value.clone());
            }
        }
        Ok(Value::Object(out))
    }

    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let requested = Self::requested(details)?;
        let current = settings::load(env.data_dir);
        let next = Self::next_settings(&current, &requested);
        let keyring_view = Keyring::open_read_only(env.data_dir, env.identity)
            .ok()
            .map(|keyring| keyring.view());
        let selection = settings::current_selection(env.data_dir, env.events);
        let before = crate::background_models::view(
            &current,
            keyring_view.as_ref(),
            env.data_dir,
            env.identity,
            &ModelSettingsCache::new(),
            selection.as_ref(),
        );
        let after = crate::background_models::view(
            &next,
            keyring_view.as_ref(),
            env.data_dir,
            env.identity,
            &ModelSettingsCache::new(),
            selection.as_ref(),
        );
        let mut facts = Vec::new();
        for (compaction, choice) in requested {
            let old = if compaction {
                &before.compaction
            } else {
                &before.dream
            };
            let new = if compaction {
                &after.compaction
            } else {
                &after.dream
            };
            if old.mode == choice.mode.as_str()
                && old.connection == choice.connection
                && old.model == choice.model
                && old.effort == choice.effort
            {
                continue;
            }
            facts.push(CardFact {
                name: purpose_label(compaction).to_owned(),
                value: format!(
                    "{} → {}",
                    describe_choice(compaction, old, keyring_view.as_ref()),
                    describe_choice(compaction, new, keyring_view.as_ref())
                ),
            });
            if let Some(note) = &new.cache_note {
                facts.push(CardFact {
                    name: "缓存".to_owned(),
                    value: note.clone(),
                });
            }
            if let Some(problem) = &new.problem {
                facts.push(CardFact {
                    name: "用不了".to_owned(),
                    value: problem.clone(),
                });
            }
        }
        if facts.is_empty() {
            return Err("这些设置已经是这个值了，不用改".to_owned());
        }
        Ok(facts)
    }

    fn reconcile(
        &self,
        _details: &Value,
        _facts: &[CardFact],
        _env: &ActionEnv<'_>,
    ) -> Result<(), String> {
        Ok(())
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let requested = Self::requested(details)?;
            let expected = details
                .get("$expected")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let current = settings::load(&host.options.data_dir);
            let mut request = BackgroundModelsUpdateRequest {
                compaction: None,
                dream: None,
            };
            let mut conflicts = Vec::new();
            let mut changed = Vec::new();
            for (compaction, choice) in requested {
                let key = if compaction { "compaction" } else { "dream" };
                let now = if compaction {
                    &current.background.compaction
                } else {
                    &current.background.dream
                };
                let expected_choice = expected
                    .get(key)
                    .map(|value| parse_background_choice(value, key))
                    .transpose()?;
                if let Some(expected_choice) = expected_choice
                    && !same_choice(now, &expected_choice)
                {
                    conflicts.push(purpose_label(compaction));
                    continue;
                }
                let input = BackgroundChoiceInput {
                    mode: choice.mode.as_str().to_owned(),
                    connection: choice.connection.clone(),
                    model: choice.model.clone(),
                    effort: choice.effort.clone(),
                };
                if compaction {
                    request.compaction = Some(input);
                } else {
                    request.dream = Some(input);
                }
                changed.push(purpose_label(compaction));
            }
            if request.compaction.is_none() && request.dream.is_none() {
                return Err(format!(
                    "没有执行：已经变了：{}（{CONFLICT_REASON}）",
                    conflicts.join("、")
                ));
            }
            let view = host
                .background_models_update(request)
                .await
                .map_err(|error| error.to_string())?;
            let mut summary = format!("改好了：{}", changed.join("、"));
            if !conflicts.is_empty() {
                summary.push_str(&format!("；已经变了：{}（没有写）", conflicts.join("、")));
            }
            let data =
                serde_json::to_value(&view).map_err(|error| format!("读面没法序列化：{error}"))?;
            Ok(ActionOutcome { summary, data })
        })
    }
}

pub struct CatalogRefreshAction {
    url: Option<String>,
}

impl CatalogRefreshAction {
    pub(crate) fn new() -> Self {
        Self { url: None }
    }

    /// 只换拉取地址（测试/镜像用）；单飞、缓存、失败留旧份的行为不变。
    #[doc(hidden)]
    pub fn with_url(url: impl Into<String>) -> Self {
        Self {
            url: Some(url.into()),
        }
    }

    fn endpoint(&self) -> &str {
        self.url
            .as_deref()
            .unwrap_or(model::catalog::MODELS_DEV_URL)
    }
}

impl ActionKind for CatalogRefreshAction {
    fn name(&self) -> &str {
        CATALOG_REFRESH
    }

    fn skill(&self) -> &str {
        "aios-settings"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let object = object(raw)?;
        if !object.is_empty() {
            return Err("现在刷新目录不带参数".to_owned());
        }
        Ok(json!({}))
    }

    fn describe(&self, _details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        let models: usize = catalog
            .providers
            .values()
            .map(|provider| provider.models.len())
            .sum();
        Ok(vec![
            CardFact {
                name: "目录".to_owned(),
                value: format!("{} 个厂商，{} 个模型", catalog.providers.len(), models),
            },
            CardFact {
                name: "这次刷新".to_owned(),
                value: format!(
                    "拉 {} 一次；同一时间只拉一次，失败留上一份",
                    self.endpoint()
                ),
            },
        ])
    }

    fn act<'a>(
        &'a self,
        _details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let now = SystemTime::now();
            let outcome = if let Some(url) = &self.url {
                model::catalog::refresh_from(&host.options.data_dir, url, now).await
            } else {
                model::catalog::refresh_global(&host.options.data_dir, now).await
            };
            let data = json!({
                "source": outcome.source.as_str(),
                "changed": outcome.changed,
                "attempted": outcome.attempted,
                "error": outcome.error,
            });
            if let Some(error) = &outcome.error {
                return Err(format!("没刷新：{error}；上一份目录还在"));
            }
            let summary = if !outcome.attempted {
                format!(
                    "另一次刷新正在进行，这次没重复拉；目录来源 {}",
                    outcome.source.as_str()
                )
            } else if outcome.changed {
                format!("目录刷新了；来源 {}", outcome.source.as_str())
            } else {
                format!("目录内容没变；来源 {}", outcome.source.as_str())
            };
            Ok(ActionOutcome { summary, data })
        })
    }
}

/// 测试模型前的解析结果：模型、实际档、预算和这一轮的解析。
struct TestTarget {
    effort: String,
    fitted: String,
    budget: Option<u32>,
    resolution: ModelResolution,
    /// 卡上的模型名：显示名 · 连接名，不写 connection/model。
    label: String,
    changes: Map<String, Value>,
}

fn test_target(
    env: &ActionEnv<'_>,
    connection_id: &str,
    model_id: &str,
    effort: Option<&str>,
    changes: &Map<String, Value>,
) -> Result<TestTarget, String> {
    let view = keyring(env)?.view();
    let connection = view
        .connections
        .iter()
        .find(|connection| connection.id == connection_id)
        .cloned()
        .ok_or_else(|| format!("找不到连接 {connection_id}"))?;
    if !connection.key_saved {
        return Err(format!(
            "连接 {connection_id} 没有存密钥；先在设置页填，测试要真发一次请求"
        ));
    }
    crate::disabled::admit(env.data_dir, connection_id, model_id)
        .map_err(|error| format!("这个模型现在用不了：{error}"))?;
    let provider =
        model::catalog::provider_id_for_connection(&connection.preset, &connection.endpoint);
    let live = live_model(env.data_dir, &connection, model_id);
    let row = connection
        .models
        .as_deref()
        .and_then(|rows| rows.iter().find(|row| row.id == model_id))
        .cloned();
    if row.is_none() && !changes.is_empty() {
        return Err(format!(
            "模型 {model_id} 不在连接 {connection_id} 的模型目录里；先把它加进目录再测草稿"
        ));
    }
    let mut row = row.unwrap_or_else(|| ModelRow {
        id: model_id.to_owned(),
        name: None,
        context_window: None,
        max_tokens: None,
        price_input: None,
        price_output: None,
        price_cache_read: None,
        price_cache_write: None,
        input: None,
        reasoning_kind: None,
        efforts: None,
        effort_table: None,
        overrides_by: Default::default(),
    });
    for field in APPLY_ORDER {
        if let Some(value) = changes.get(field.name()) {
            apply_field(&mut row, *field, value)
                .map_err(|reason| format!("{}：{reason}", field.label()))?;
        }
    }
    let resolution = resolution_for(&connection, &provider, model_id, Some(&row), live.as_ref());
    let effort = effort
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| model::default_effort(&resolution.reasoning.efforts));
    let fitted = if resolution.reasoning.efforts.is_empty() {
        effort.clone()
    } else {
        model::fit_effort(&effort, &resolution.reasoning.efforts)
    };
    let budget = model_test_budget(&resolution, &fitted);
    let label = model_label(Some(&view), connection_id, model_id, None);
    Ok(TestTarget {
        effort,
        fitted,
        budget,
        resolution,
        label,
        changes: changes.clone(),
    })
}

pub(crate) struct ModelTestAction;

impl ModelTestAction {
    pub(crate) fn new() -> Self {
        Self
    }

    fn changes(object: &Map<String, Value>) -> Result<Map<String, Value>, String> {
        let Some(value) = object.get("changes") else {
            return Ok(Map::new());
        };
        let changes = value
            .as_object()
            .ok_or_else(|| "details.changes 必须是 JSON 对象".to_owned())?;
        for name in changes.keys() {
            Field::parse(name).ok_or_else(|| format!("不认识的项：{name}"))?;
        }
        Ok(changes.clone())
    }
}

impl ActionKind for ModelTestAction {
    fn name(&self) -> &str {
        MODEL_TEST
    }

    fn skill(&self) -> &str {
        "aios-settings"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let object = object(raw)?;
        let (connection, model) = model_key(object)?;
        let effort = object
            .get("effort")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let changes = Self::changes(object)?;
        Ok(json!({
            "connection": connection,
            "model": model,
            "effort": effort,
            "changes": changes,
        }))
    }

    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let object = object(details)?;
        let (connection, model) = model_key(object)?;
        let effort = object.get("effort").and_then(Value::as_str);
        let changes = Self::changes(object)?;
        let target = test_target(env, &connection, &model, effort, &changes)?;
        let mut facts = vec![
            CardFact {
                name: "模型".to_owned(),
                value: target.label.clone(),
            },
            CardFact {
                name: "档".to_owned(),
                value: describe_test_effort(&target),
            },
            CardFact {
                name: "这次".to_owned(),
                value: format!("1 次内置小题：{MODEL_TEST_PROMPT}"),
            },
        ];
        if !target.changes.is_empty() {
            let fields: Vec<&str> = APPLY_ORDER
                .iter()
                .filter(|field| target.changes.contains_key(field.name()))
                .map(|field| field.label())
                .collect();
            facts.push(CardFact {
                name: "用草稿值".to_owned(),
                value: fields.join("、"),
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
            let object = object(details)?;
            let (connection, model) = model_key(object)?;
            let effort = object
                .get("effort")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let changes = Self::changes(object)?;
            let result = host
                .model_test(crate::model_test::ModelTestSpec {
                    connection,
                    model,
                    effort,
                    changes,
                })
                .await
                .map_err(|error| error.to_string())?;
            let data = serde_json::to_value(&result)
                .map_err(|error| format!("测试结果没法序列化：{error}"))?;
            let summary = if let Some(error) = &result.error {
                format!("测试失败：{error}")
            } else if let Some(tokens) = result.thinking_tokens {
                format!("思考 {tokens} token · {} 毫秒", result.elapsed_ms)
            } else if let Some(tokens) = result.output_tokens {
                format!(
                    "输出 {tokens} token，厂商没单独给思考数 · {} 毫秒",
                    result.elapsed_ms
                )
            } else {
                format!("请求成功 · {} 毫秒（厂商没给用量）", result.elapsed_ms)
            };
            Ok(ActionOutcome { summary, data })
        })
    }
}

fn describe_test_effort(target: &TestTarget) -> String {
    if target.resolution.reasoning.kind == ReasoningKind::None {
        return "不思考".to_owned();
    }
    let mut text = target.fitted.clone();
    if target.fitted != target.effort {
        text.push_str(&format!("（表里没有 {}，按最近一档）", target.effort));
    }
    if let Some(budget) = target.budget {
        text.push_str(&format!(
            "，预算 {} token",
            with_thousands(u64::from(budget))
        ));
    } else {
        text.push_str("，不发思考");
    }
    text
}

pub(crate) fn actions() -> Vec<std::sync::Arc<dyn ActionKind>> {
    vec![
        std::sync::Arc::new(ModelSettingsAction::new()),
        std::sync::Arc::new(BackgroundModelsAction::new()),
        std::sync::Arc::new(CatalogRefreshAction::new()),
        std::sync::Arc::new(ModelTestAction::new()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DoD 12：刷新卡拉的是 models.dev 目录，不是页面「获取可用模型」的厂商列表；
    /// 卡片写清单飞和失败留上一份，不冒充厂商询问。
    #[test]
    fn catalog_refresh_card_defaults_to_models_dev_single_flight() {
        let action = CatalogRefreshAction::new();
        assert_eq!(action.endpoint(), model::catalog::MODELS_DEV_URL);
        let dir = tempfile::tempdir().expect("数据目录");
        let details = action.details(&json!({})).expect("刷新参数");
        let env = ActionEnv {
            data_dir: dir.path(),
            identity: None,
            events: &[],
            conversation: None,
        };
        let facts = action.describe(&details, &env).expect("刷新卡事实");
        let text = facts
            .iter()
            .map(|fact| format!("{} {}", fact.name, fact.value))
            .collect::<Vec<_>>()
            .join("；");
        assert!(text.contains("https://models.dev/api.json"), "{text}");
        assert!(text.contains("同一时间只拉一次"), "{text}");
        assert!(text.contains("失败留上一份"), "{text}");
        assert!(!text.contains("获取可用模型"), "刷新卡不说厂商询问：{text}");
    }
}

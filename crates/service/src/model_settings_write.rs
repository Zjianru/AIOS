//! 用户改一个模型的设置（写命令）。
//!
//! 覆盖只存一处：Keyring 里这个连接的模型行。逐项改或恢复；写坏一项只退回这一项并写
//! 运维日志，其他项照写。改完下一轮 begin_turn 从同一个解析函数读新值，不重启。
//! requestId 幂等：同一进程里重复发送只落一次，返回第一次的回执。

use credentials::{ConnectionUpdate, ModelEffortVariant, ModelRow, ModelRowsWrite};
use model::resolve::{EffortVariant, MAX_OUTPUT_LIMIT, ReasoningKind};
use serde_json::{Value, json};

use crate::error::ServiceError;
use crate::protocol::{
    CacheInvalidationModel, CacheInvalidationView, ModelSettingFailure, ModelSettingsUpdateRequest,
    ModelSettingsUpdateResponse,
};
use crate::root_lifecycle::RootHost;

/// 写命令认的项；和 Changes 的键一一对应。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    Name,
    ContextWindow,
    MaxTokens,
    PriceInput,
    PriceOutput,
    PriceCacheRead,
    PriceCacheWrite,
    Images,
    ReasoningKind,
    Efforts,
    EffortTable,
}

impl Field {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::ContextWindow => "contextWindow",
            Self::MaxTokens => "maxTokens",
            Self::PriceInput => "priceInput",
            Self::PriceOutput => "priceOutput",
            Self::PriceCacheRead => "priceCacheRead",
            Self::PriceCacheWrite => "priceCacheWrite",
            Self::Images => "images",
            Self::ReasoningKind => "reasoningKind",
            Self::Efforts => "efforts",
            Self::EffortTable => "effortTable",
        }
    }

    /// 卡事实上的中文名。
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Name => "显示名称",
            Self::ContextWindow => "上下文窗口",
            Self::MaxTokens => "输出上限",
            Self::PriceInput => "输入价",
            Self::PriceOutput => "输出价",
            Self::PriceCacheRead => "缓存读价",
            Self::PriceCacheWrite => "缓存写价",
            Self::Images => "能看图",
            Self::ReasoningKind => "思考类型",
            Self::Efforts => "档位",
            Self::EffortTable => "档位表",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        Some(match raw {
            "name" => Self::Name,
            "contextWindow" => Self::ContextWindow,
            "maxTokens" => Self::MaxTokens,
            "priceInput" => Self::PriceInput,
            "priceOutput" => Self::PriceOutput,
            "priceCacheRead" => Self::PriceCacheRead,
            "priceCacheWrite" => Self::PriceCacheWrite,
            "images" => Self::Images,
            "reasoningKind" => Self::ReasoningKind,
            "efforts" => Self::Efforts,
            "effortTable" => Self::EffortTable,
            _ => return None,
        })
    }

    pub(crate) fn cache_breaking(self) -> bool {
        matches!(
            self,
            Self::ReasoningKind | Self::Efforts | Self::EffortTable
        )
    }
}

/// 应用顺序固定（不跟 JSON 键的字典序走）：
/// 先改档位表，再改档位列表，删档时才能把对应表项一起清掉。
pub(crate) const APPLY_ORDER: &[Field] = &[
    Field::Name,
    Field::ContextWindow,
    Field::MaxTokens,
    Field::PriceInput,
    Field::PriceOutput,
    Field::PriceCacheRead,
    Field::PriceCacheWrite,
    Field::Images,
    Field::ReasoningKind,
    Field::EffortTable,
    Field::Efforts,
];

/// 一行里现在被用户改过的、会断缓存的项。
pub(crate) fn cache_break_fields(row: &ModelRow) -> Vec<String> {
    let mut fields = Vec::new();
    if row.reasoning_kind.is_some() {
        fields.push("reasoningKind".to_owned());
    }
    if row.efforts.is_some() {
        fields.push("efforts".to_owned());
    }
    if row.effort_table.is_some() {
        fields.push("effortTable".to_owned());
    }
    fields
}

/// 读面的缓存失效事实：固定一句 + 哪几项 + 现在被改过的模型。
pub(crate) fn cache_invalidation_of(
    connections: &[credentials::ConnectionInfo],
) -> CacheInvalidationView {
    let fields = model::resolve::CACHE_BREAK_FIELDS
        .iter()
        .map(|field| (*field).to_owned())
        .collect();
    CacheInvalidationView::new(fields, cache_invalidation_models(connections))
}

/// 打开以后被改过时的回执原因（页面写「没有存：…已经变了」）。
pub(crate) const CONFLICT_REASON: &str = "已经变了：这项在你打开之后被改过，没有存";

/// 现在这一项的显示值；形状和读面 `ModelResolution` 一致，页面用它当 expected。
pub(crate) fn current_field_value(
    resolution: &model::resolve::ModelResolution,
    field: Field,
) -> Value {
    match field {
        Field::Name => json!(resolution.name.value),
        Field::ContextWindow => json!(resolution.context_window.value),
        Field::MaxTokens => json!(resolution.max_tokens.value),
        Field::PriceInput => json!(resolution.price.input.value),
        Field::PriceOutput => json!(resolution.price.output.value),
        Field::PriceCacheRead => json!(resolution.price.cache_read.value),
        Field::PriceCacheWrite => json!(resolution.price.cache_write.value),
        Field::Images => json!(resolution.images.value),
        Field::ReasoningKind => json!(resolution.reasoning.kind.as_str()),
        Field::Efforts => json!(resolution.reasoning.efforts),
        Field::EffortTable => {
            serde_json::to_value(&resolution.effort_table.variants).unwrap_or(Value::Null)
        }
    }
}

/// 期望值和现在值是不是同一个值。数字按值比（JS 会把 1.0 发成 1），
/// 数组和对象逐层比；其余按 JSON 相等。
pub(crate) fn same_value(expected: &Value, current: &Value) -> bool {
    match (expected, current) {
        (Value::Number(expected), Value::Number(current)) => expected.as_f64() == current.as_f64(),
        (Value::Array(expected), Value::Array(current)) => {
            expected.len() == current.len()
                && expected
                    .iter()
                    .zip(current)
                    .all(|(expected, current)| same_value(expected, current))
        }
        (Value::Object(expected), Value::Object(current)) => {
            expected.len() == current.len()
                && expected.iter().all(|(name, value)| {
                    current
                        .get(name)
                        .is_some_and(|other| same_value(value, other))
                })
        }
        (expected, current) => expected == current,
    }
}

impl RootHost {
    /// 改一个模型的设置。同步写 Keyring（短），不重开会话。
    pub(crate) fn model_settings_update(
        &self,
        request: ModelSettingsUpdateRequest,
    ) -> Result<ModelSettingsUpdateResponse, ServiceError> {
        let connection_id = request.connection.trim().to_owned();
        let model_id = request.model.trim().to_owned();
        let request_id = request.request_id.trim().to_owned();
        if connection_id.is_empty() || model_id.is_empty() {
            return Err(ServiceError::SettingsInvalid(
                "改模型设置要带连接和模型".to_owned(),
            ));
        }
        if request_id.is_empty() {
            return Err(ServiceError::SettingsInvalid(
                "改模型设置要带 requestId（写命令要幂等）".to_owned(),
            ));
        }
        if request.changes.is_empty() {
            return Err(ServiceError::SettingsInvalid("没有要改的项".to_owned()));
        }

        let mut receipts = self
            .model_setting_writes
            .lock()
            .expect("模型设置写回执锁被毒化");
        if let Some(previous) = receipts.get(&request_id) {
            let mut replay = previous.clone();
            replay.duplicate = true;
            return Ok(replay);
        }

        let keyring = self.keyring()?;
        let view = keyring.view();
        let connection = view
            .connections
            .iter()
            .find(|connection| connection.id == connection_id)
            .ok_or_else(|| ServiceError::SettingsInvalid(format!("找不到连接 {connection_id}")))?
            .clone();
        let mut models = connection.models.clone().unwrap_or_default();
        let index = models
            .iter()
            .position(|row| row.id == model_id)
            .ok_or_else(|| {
                ServiceError::SettingsInvalid(format!(
                    "模型 {model_id} 不在连接 {connection_id} 的模型目录里；先把它加进目录再改"
                ))
            })?;
        let mut row = models[index].clone();

        // 打开以后有没有被改过：expected 是打开时看到的值；只对 changes 里的项比较。
        // 先按现在存着的行解析一次（和读面/begin_turn 同一个解析），再逐项核对。
        let provider =
            model::catalog::provider_id_for_connection(&connection.preset, &connection.endpoint);
        let current = if request.expected.is_empty() {
            None
        } else {
            let vendor = model::catalog::read_live(&self.options.data_dir, &connection_id)
                .and_then(|list| list.models.into_iter().find(|model| model.id == model_id));
            Some(self.model_settings.resolve_with_row(
                &connection_id,
                &provider,
                &model_id,
                Some(&row),
                vendor.as_ref(),
            ))
        };

        let by = request.by.unwrap_or_default();
        let mut applied = Vec::new();
        let mut restored = Vec::new();
        let mut failed = Vec::new();
        let mut conflicts = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for field in APPLY_ORDER {
            let Some(value) = request.changes.get(field.name()) else {
                continue;
            };
            seen.insert((*field).name());
            let name = (*field).name().to_owned();
            if let (Some(expected), Some(current)) = (request.expected.get(&name), current.as_ref())
                && !same_value(expected, &current_field_value(current, *field))
            {
                conflicts.push(ModelSettingFailure {
                    field: name,
                    reason: CONFLICT_REASON.to_owned(),
                });
                continue;
            }
            match apply_field(&mut row, *field, value) {
                Ok(true) => {
                    row.overrides_by.remove(&name);
                    restored.push(name);
                }
                Ok(false) => {
                    row.overrides_by
                        .insert(name.clone(), by.as_str().to_owned());
                    applied.push(name);
                }
                Err(reason) => {
                    report_bad_field(&connection_id, &model_id, &name, &reason);
                    failed.push(ModelSettingFailure {
                        field: name,
                        reason,
                    });
                }
            }
        }
        for name in request.changes.keys() {
            if !seen.contains(name.as_str()) {
                let reason = format!("不认识的项：{name}");
                report_bad_field(&connection_id, &model_id, name, &reason);
                failed.push(ModelSettingFailure {
                    field: name.clone(),
                    reason,
                });
            }
        }

        if !applied.is_empty() || !restored.is_empty() {
            models[index] = row;
            keyring.update_connection_details(
                &connection_id,
                ConnectionUpdate {
                    endpoint: connection.endpoint.clone(),
                    model: connection.model.clone(),
                    preset: None,
                    models: Some(models),
                    auth_header: None,
                    // 写命令传的就是整表：恢复（null）也要照传的落盘，不能被“沿用存着的”救回来。
                    models_write: ModelRowsWrite::Complete,
                },
            )?;
            self.emit_settings_changed(&["model.connections", "model.catalog"]);
        }

        let resolution = self.model_settings.resolve_from_keyring(
            &self.options.data_dir,
            self.options.identity.as_deref(),
            &connection_id,
            &model_id,
        );
        let touched: Vec<String> = applied
            .iter()
            .chain(restored.iter())
            .filter(|field| Field::parse(field).is_some_and(Field::cache_breaking))
            .cloned()
            .collect();
        let cache_invalidation = (!touched.is_empty()).then(|| {
            CacheInvalidationView::new(
                touched.clone(),
                vec![CacheInvalidationModel {
                    connection: connection_id.clone(),
                    model: model_id.clone(),
                    fields: touched,
                }],
            )
        });
        let response = ModelSettingsUpdateResponse {
            connection: connection_id,
            model: model_id,
            duplicate: false,
            applied,
            restored,
            failed,
            conflicts,
            resolution,
            cache_invalidation,
        };
        if receipts.len() >= 256
            && let Some(first) = receipts.keys().next().cloned()
        {
            receipts.remove(&first);
        }
        receipts.insert(request_id, response.clone());
        Ok(response)
    }
}

/// 改一项；Ok(true) = 恢复成下一层，Ok(false) = 写入了值。
pub(crate) fn apply_field(row: &mut ModelRow, field: Field, value: &Value) -> Result<bool, String> {
    if value.is_null() {
        restore_field(row, field);
        return Ok(true);
    }
    match field {
        Field::Name => {
            let name = value
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .ok_or_else(|| "名字要是非空字符串".to_owned())?;
            row.name = Some(name.to_owned());
        }
        Field::ContextWindow => {
            let window = positive_u64(value, "窗口")?;
            row.context_window = Some(window);
        }
        Field::MaxTokens => {
            let limit = positive_u64(value, "输出上限")?;
            if limit > MAX_OUTPUT_LIMIT {
                return Err(format!("输出上限最多 {MAX_OUTPUT_LIMIT}"));
            }
            row.max_tokens = Some(u32::try_from(limit).map_err(|_| "输出上限超出范围".to_owned())?);
        }
        Field::PriceInput => row.price_input = Some(price(value, "输入价")?),
        Field::PriceOutput => row.price_output = Some(price(value, "输出价")?),
        Field::PriceCacheRead => row.price_cache_read = Some(price(value, "缓存读价")?),
        Field::PriceCacheWrite => row.price_cache_write = Some(price(value, "缓存写价")?),
        Field::Images => {
            let images = value
                .as_bool()
                .ok_or_else(|| "看图要写 true 或 false".to_owned())?;
            row.input = Some(if images {
                vec!["text".to_owned(), "image".to_owned()]
            } else {
                vec!["text".to_owned()]
            });
        }
        Field::ReasoningKind => {
            let raw = value
                .as_str()
                .ok_or_else(|| "思考类型要是字符串".to_owned())?;
            let kind = ReasoningKind::parse(raw.trim()).ok_or_else(|| {
                format!("不认识的思考类型：{raw}（可选 effort/budget_tokens/toggle/none）")
            })?;
            row.reasoning_kind = Some(kind.as_str().to_owned());
        }
        Field::Efforts => {
            let levels: Vec<String> = serde_json::from_value(value.clone())
                .map_err(|_| "档位列表要是字符串数组".to_owned())?;
            if levels.is_empty() {
                return Err("档位列表至少留一档".to_owned());
            }
            let mut normalized = Vec::with_capacity(levels.len());
            for level in levels {
                let level = level.trim().to_owned();
                if level.is_empty() {
                    return Err("档位名不能是空的".to_owned());
                }
                if normalized.contains(&level) {
                    return Err(format!("档位名重复：{level}"));
                }
                normalized.push(level);
            }
            if let Some(table) = row.effort_table.as_mut() {
                table.retain(|variant| normalized.contains(&variant.name));
            }
            row.efforts = Some(normalized);
        }
        Field::EffortTable => {
            let variants: Vec<EffortVariant> = serde_json::from_value(value.clone())
                .map_err(|_| "档位表要写成 [{name, body, headers}]".to_owned())?;
            for variant in &variants {
                if let Some(reason) = model::resolve::variant_problem(variant) {
                    return Err(reason);
                }
            }
            let stored = row.effort_table.get_or_insert_with(Vec::new);
            for variant in variants {
                let stored_variant = ModelEffortVariant {
                    name: variant.name.trim().to_owned(),
                    body: variant.body,
                    headers: variant.headers,
                };
                match stored
                    .iter_mut()
                    .find(|existing| existing.name == stored_variant.name)
                {
                    Some(existing) => *existing = stored_variant,
                    None => stored.push(stored_variant),
                }
            }
        }
    }
    Ok(false)
}

fn restore_field(row: &mut ModelRow, field: Field) {
    match field {
        Field::Name => row.name = None,
        Field::ContextWindow => row.context_window = None,
        Field::MaxTokens => row.max_tokens = None,
        Field::PriceInput => row.price_input = None,
        Field::PriceOutput => row.price_output = None,
        Field::PriceCacheRead => row.price_cache_read = None,
        Field::PriceCacheWrite => row.price_cache_write = None,
        Field::Images => row.input = None,
        Field::ReasoningKind => row.reasoning_kind = None,
        Field::Efforts => row.efforts = None,
        Field::EffortTable => row.effort_table = None,
    }
}

fn positive_u64(value: &Value, label: &str) -> Result<u64, String> {
    value
        .as_u64()
        .filter(|value| *value > 0)
        .ok_or_else(|| format!("{label}要是大于 0 的整数"))
}

fn price(value: &Value, label: &str) -> Result<f64, String> {
    value
        .as_f64()
        .filter(|price| price.is_finite() && *price >= 0.0)
        .ok_or_else(|| format!("{label}要是大于等于 0 的数"))
}

fn report_bad_field(connection: &str, model: &str, field: &str, reason: &str) {
    let _ = monitor::emit_ops(
        "aios.model.settings.bad",
        monitor::Severity::Warn,
        vec![
            ("aios.model.connection".to_owned(), json!(connection)),
            ("aios.model.model".to_owned(), json!(model)),
            ("aios.model.field".to_owned(), json!(field)),
        ],
        json!({
            "cause": "模型设置的一项写坏了，没有落盘",
            "result": reason
        }),
    );
}

/// 读面用：一张 (连接, 模型) 的缓存断点表；测试也直接用它断言写后的模型在表里。
pub(crate) fn cache_invalidation_models(
    connections: &[credentials::ConnectionInfo],
) -> Vec<CacheInvalidationModel> {
    let mut rows = Vec::new();
    for connection in connections {
        for row in connection.models.as_deref().unwrap_or_default() {
            let fields = cache_break_fields(row);
            if !fields.is_empty() {
                rows.push(CacheInvalidationModel {
                    connection: connection.id.clone(),
                    model: row.id.clone(),
                    fields,
                });
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank_row() -> ModelRow {
        ModelRow {
            id: "m".to_owned(),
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
        }
    }

    #[test]
    fn each_item_sets_and_restores_independently() {
        let mut row = blank_row();
        for (raw, value) in [
            ("name", json!("显示名")),
            ("contextWindow", json!(123_456)),
            ("maxTokens", json!(4_096)),
            ("priceInput", json!(1.5)),
            ("priceOutput", json!(2.5)),
            ("priceCacheRead", json!(0.1)),
            ("priceCacheWrite", json!(0.2)),
            ("images", json!(true)),
            ("reasoningKind", json!("toggle")),
        ] {
            let field = Field::parse(raw).expect("认识的项");
            assert_eq!(apply_field(&mut row, field, &value), Ok(false));
            assert_eq!(apply_field(&mut row, field, &Value::Null), Ok(true));
        }
        assert_eq!(row, blank_row());
    }

    #[test]
    fn a_bad_item_keeps_the_old_value_and_other_items_apply() {
        let mut row = blank_row();
        row.context_window = Some(100);
        let error = apply_field(&mut row, Field::ContextWindow, &json!(0)).expect_err("坏窗口");
        assert!(error.contains("窗口"), "{error}");
        assert_eq!(row.context_window, Some(100), "坏值不动旧值");
        assert_eq!(
            apply_field(&mut row, Field::MaxTokens, &json!(2_000)),
            Ok(false)
        );
        assert_eq!(row.max_tokens, Some(2_000));
    }

    #[test]
    fn deleting_a_level_drops_its_variant_too() {
        let mut row = blank_row();
        apply_field(
            &mut row,
            Field::EffortTable,
            &json!([
                {"name": "low", "body": {"temperature": 0.1}},
                {"name": "huge", "body": {"temperature": 0.9}}
            ]),
        )
        .expect("写表");
        apply_field(&mut row, Field::Efforts, &json!(["low", "medium", "high"])).expect("删档");
        let table = row.effort_table.expect("表还在");
        assert_eq!(table.len(), 1);
        assert_eq!(table[0].name, "low");
    }

    #[test]
    fn expected_values_compare_numbers_by_value() {
        assert!(same_value(&json!(20_000), &json!(20_000.0)));
        assert!(same_value(
            &json!({"variants": [{"budget_tokens": 4096}]}),
            &json!({"variants": [{"budget_tokens": 4096.0}]})
        ));
        assert!(!same_value(&json!(20_000), &json!(30_000)));
        assert!(!same_value(&json!([1, 2]), &json!([1])));
    }

    #[test]
    fn cache_breaking_fields_are_the_three_from_the_spec() {
        let mut row = blank_row();
        assert!(cache_break_fields(&row).is_empty());
        row.reasoning_kind = Some("effort".to_owned());
        row.efforts = Some(vec!["low".to_owned()]);
        row.effort_table = Some(Vec::new());
        assert_eq!(
            cache_break_fields(&row),
            vec!["reasoningKind", "efforts", "effortTable"]
        );
    }
}

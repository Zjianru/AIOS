//! 连接的可选模型：显式勾的模型行；显式空表（跟着厂商走）时用存下的 live 列表，
//! 还没存过就用内置目录。可选的第一个就是连接的默认模型（新会话、余额查询用）。
//!
//! 页面小标签/选择器从 `model-settings` 的 `listed` 和内置目录自己映射（页面不读磁盘）。

use std::path::Path;

use credentials::ConnectionInfo;
use model::catalog::ModelInfo;

/// 连接现在可选的模型：显式勾的，或者跟厂商走时的存下列表/内置目录。
///
/// 每行的窗口/输出/思考/档/看图都过每轮解析（目录→借来的→缺省值），页面选择器
/// 和设置读面拿到的就是这一轮的取值；价格等展示字段原样保留。
pub fn selectable_models(
    data_dir: &Path,
    connection: &ConnectionInfo,
    cache: &crate::model_settings_cache::ModelSettingsCache,
) -> Vec<ModelInfo> {
    selectable_models_with_resolution(data_dir, connection, cache)
        .into_iter()
        .map(|(info, _, _)| info)
        .collect()
}

/// 同上，但把每行的解析结果一起交出去；设置读面用它取来源。
pub(crate) fn selectable_models_with_resolution(
    data_dir: &Path,
    connection: &ConnectionInfo,
    cache: &crate::model_settings_cache::ModelSettingsCache,
) -> Vec<(
    ModelInfo,
    model::resolve::ModelResolution,
    model::resolve::RestoreView,
)> {
    let provider =
        model::catalog::provider_id_for_connection(&connection.preset, &connection.endpoint);
    // 显式模型行的展示字段里带着用户的覆盖，不能整行当「厂商列表」再喂回解析；
    // 只有这个连接真的存过厂商列表时才拿那一份当目录层（否则恢复会回到用户值）。
    let live = model::catalog::read_live(data_dir, &connection.id);
    selectable_models_raw(data_dir, connection)
        .into_iter()
        .map(|mut info| {
            let row = connection
                .models
                .as_deref()
                .and_then(|rows| rows.iter().find(|row| row.id == info.id));
            let vendor = if row.is_some() {
                live.as_ref()
                    .and_then(|list| list.models.iter().find(|model| model.id == info.id))
                    .cloned()
            } else {
                Some(info.clone())
            };
            let (resolution, restore) = cache.resolve_with_restore(
                &connection.id,
                &provider,
                &info.id,
                row,
                vendor.as_ref(),
            );
            apply_resolution(&mut info, &resolution);
            (info, resolution, restore)
        })
        .collect()
}

/// 把解析结果写进展示行：选择器只读 thinks/efforts，页面窗口/输出也只读这几个字段。
pub(crate) fn apply_resolution(info: &mut ModelInfo, resolution: &model::resolve::ModelResolution) {
    info.context_window = Some(resolution.context_window.value);
    info.max_tokens = u32::try_from(resolution.max_tokens.value).ok();
    info.thinks = resolution.reasoning.kind != model::resolve::ReasoningKind::None;
    info.efforts = resolution.reasoning.efforts.clone();
    if resolution.images.value {
        if !info.input.iter().any(|item| item == "image") {
            info.input.push("image".to_owned());
        }
    } else {
        info.input.retain(|item| item != "image");
    }
}

pub(crate) fn selectable_models_raw(
    data_dir: &Path,
    connection: &ConnectionInfo,
) -> Vec<ModelInfo> {
    if let Some(rows) = connection.models.as_deref()
        && !rows.is_empty()
    {
        return rows.iter().map(info_from_row).collect();
    }
    let provider =
        model::catalog::provider_id_for_connection(&connection.preset, &connection.endpoint);
    if let Some(live) = model::catalog::read_live(data_dir, &connection.id)
        && !live.models.is_empty()
    {
        // 存下的厂商列表照原样存；读出来再按目录 status 过滤、用目录字段补显示名和价格
        // （厂商列表不标下线，也常常只给 id）。
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        return catalog.enrich_live(&provider, live.models);
    }
    if provider == "custom" {
        return Vec::new();
    }
    model::catalog::global()
        .unwrap_or_else(model::catalog::snapshot)
        .models_for(&provider)
}

/// 连接现在的默认模型：显式勾的第一个，或者跟厂商走时可选的第一个。
///
/// 只读 id，不需要解析：默认就是列表第一项，和窗口/档位无关。
pub fn primary_model(data_dir: &Path, connection: &ConnectionInfo) -> String {
    selectable_models_raw(data_dir, connection)
        .first()
        .map(|model| model.id.clone())
        .unwrap_or_else(|| connection.primary_model().to_owned())
}

/// 选择这个模型时该写进 `DeepSeekConfig.tool_update` 的能力：先看连接里存的模型信息
/// （厂商列表按 `api_capabilities.anthropic_messages.tool_update` 读过），再看目录
/// （deepseek-flash 写死 addition-only）。不是模型能力就不认。
pub fn tool_update_for(
    data_dir: &Path,
    connection: &ConnectionInfo,
    model: &str,
) -> Option<model::ToolUpdate> {
    let info = selectable_models_raw(data_dir, connection)
        .into_iter()
        .find(|info| info.id == model)
        .and_then(|info| info.tool_update);
    info.or_else(|| {
        let provider =
            model::catalog::provider_id_for_connection(&connection.preset, &connection.endpoint);
        model::catalog::global()
            .unwrap_or_else(model::catalog::snapshot)
            .tool_update_for(&provider, model)
    })
}

/// 这个模型能不能看图：用户填的 input 覆盖 > 目录 modalities.input。
/// 没有声明就按看不了（页面/请求都照实降级）。
pub fn supports_images(
    data_dir: &Path,
    connection: &ConnectionInfo,
    model: &str,
    cache: &crate::model_settings_cache::ModelSettingsCache,
) -> bool {
    let user = connection
        .models
        .as_deref()
        .and_then(|rows| rows.iter().find(|row| row.id == model))
        .and_then(|row| row.input.as_ref());
    if let Some(input) = user {
        return input.iter().any(|item| item == "image");
    }
    let from_model = selectable_models(data_dir, connection, cache)
        .into_iter()
        .find(|info| info.id == model)
        .is_some_and(|info| info.input.iter().any(|item| item == "image"));
    if from_model {
        return true;
    }
    let provider =
        model::catalog::provider_id_for_connection(&connection.preset, &connection.endpoint);
    model::catalog::global()
        .unwrap_or_else(model::catalog::snapshot)
        .models_for(&provider)
        .into_iter()
        .find(|info| info.id == model)
        .is_some_and(|info| info.input.iter().any(|item| item == "image"))
}

fn info_from_row(row: &credentials::ModelRow) -> ModelInfo {
    ModelInfo {
        id: row.id.clone(),
        name: row.name.clone().unwrap_or_else(|| row.id.clone()),
        context_window: row.context_window,
        max_tokens: row.max_tokens,
        price_input: row.price_input,
        price_output: row.price_output.or(row.price_input),
        price_cache_read: row.price_cache_read,
        price_cache_write: row.price_cache_write,
        thinks: false,
        efforts: Vec::new(),
        tool_update: None,
        input: row.input.clone().unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use credentials::{CheckState, ConnectionInfo, ModelRow};

    fn connection(id: &str, model: &str) -> ConnectionInfo {
        ConnectionInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            model: model.to_owned(),
            endpoint: "https://example.invalid/anthropic".to_owned(),
            saved_at: 0,
            check: CheckState::Never,
            key_saved: true,
            preset: "custom".to_owned(),
            models: Some(vec![ModelRow {
                id: model.to_owned(),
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
            }]),
            auth_header: None,
        }
    }

    #[test]
    fn hand_added_unknown_model_gets_the_three_effort_defaults() {
        let dir = tempfile::tempdir().expect("数据目录");
        let cache = crate::model_settings_cache::ModelSettingsCache::new();
        let models = selectable_models(dir.path(), &connection("custom", "made-up"), &cache);
        let model = &models[0];
        assert!(model.thinks, "什么都不知道也要给低中高三档，不能当成不思考");
        assert_eq!(model.efforts, vec!["low", "medium", "high"]);
        assert_eq!(model.context_window, Some(200_000));
        assert_eq!(model.max_tokens, Some(32_000));
        assert!(model.input.is_empty());
    }
}

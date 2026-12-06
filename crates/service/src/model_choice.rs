//! 派活时解析任务用哪一份模型（连接/模型/档）并核对能不能用。
//!
//! 顺序：派工时写明的 → 角色那一版 → 派的那一刻 Kind 的选择。三项各按这个顺序取，
//! 取完把来源记在任务上，任务头照这份显示。派工时写明的才核对（存在、没屏蔽、档在表里），
//! 不对就拒，不建任务；开跑前再用同一份可用事实核最终选择（含角色继承的冻结值），
//! 不可用就停在任务包、卡上写原因。

use std::path::Path;

use credentials::{ConnectionInfo, Keyring};
use team::RoleModel;

use crate::model_settings_cache::ModelSettingsCache;

/// 派工时可选写明的三项（task_accept / task_graph_propose 子任务 / 约定）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ModelSpec {
    pub connection: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl ModelSpec {
    /// 这三项里有没有写明任何一项；没写明就不做派工核对（老任务/旧路径照旧）。
    pub(crate) fn is_empty(&self) -> bool {
        self.connection.is_none() && self.model.is_none() && self.effort.is_none()
    }
}

/// 解析好的任务模型选择和每项来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedModelChoice {
    pub choice: tasks::ModelChoice,
    pub sources: tasks::ModelSources,
}

/// 按「写了的 → 角色 → 派时 Kind」解析三项；不核对。
pub(crate) fn resolve(
    kind: &session::ModelSelection,
    role: Option<&RoleModel>,
    spec: &ModelSpec,
) -> ResolvedModelChoice {
    let (connection, connection_source) = pick(
        spec.connection.as_deref(),
        role.map(|role| role.connection.as_str()),
        kind.connection.as_str(),
    );
    let (model, model_source) = pick(
        spec.model.as_deref(),
        role.map(|role| role.model.as_str()),
        kind.model.as_str(),
    );
    let (effort, effort_source) = pick(
        spec.effort.as_deref(),
        role.and_then(|role| role.effort.as_deref()),
        kind.effort_wanted.as_str(),
    );
    ResolvedModelChoice {
        choice: tasks::ModelChoice {
            connection,
            model,
            effort_wanted: effort,
        },
        sources: tasks::ModelSources {
            connection: connection_source,
            model: model_source,
            effort: effort_source,
        },
    }
}

fn pick(specified: Option<&str>, role: Option<&str>, kind: &str) -> (String, tasks::ModelSource) {
    if let Some(value) = specified.map(str::trim).filter(|value| !value.is_empty()) {
        return (value.to_owned(), tasks::ModelSource::Specified);
    }
    if let Some(value) = role.map(str::trim).filter(|value| !value.is_empty()) {
        return (value.to_owned(), tasks::ModelSource::Role);
    }
    (kind.trim().to_owned(), tasks::ModelSource::Kind)
}

/// 核对写明或最终要用的这一份：连接在、模型在可选列表里、没被屏蔽、档在档位表里。
///
/// effort 只核写明的那个；没写时不替请求层判断（fitEffort 会取最近的档）。
pub(crate) fn validate(
    data_dir: &Path,
    identity: Option<&Path>,
    cache: &ModelSettingsCache,
    connection_id: &str,
    model_id: &str,
    effort: Option<&str>,
) -> Result<(), String> {
    let connection_id = connection_id.trim();
    let model_id = model_id.trim();
    if connection_id.is_empty() {
        return Err("连接不能为空".to_owned());
    }
    if model_id.is_empty() {
        return Err("模型不能为空".to_owned());
    }
    let keyring = Keyring::open_read_only(data_dir, identity)
        .map_err(|error| format!("模型连接读不出来：{error}"))?;
    let view = keyring.view();
    if let Some(problem) = view.key_file.problem.as_deref() {
        return Err(format!("模型连接读不出来：{problem}"));
    }
    let connection = view
        .connections
        .iter()
        .find(|connection| connection.id == connection_id)
        .ok_or_else(|| format!("连接 {connection_id} 不存在；先到设置 › 模型与连接里添加"))?;
    if let Some(problem) = model_list_problem(data_dir, connection, model_id, cache) {
        return Err(problem);
    }
    crate::disabled::admit(data_dir, connection_id, model_id)
        .map_err(|error| format!("模型 {model_id} 现在用不了：{error}"))?;
    if let Some(effort) = effort.map(str::trim).filter(|effort| !effort.is_empty()) {
        let resolution = cache.resolve_from_keyring(data_dir, identity, connection_id, model_id);
        if !resolution
            .effort_table
            .variants
            .iter()
            .any(|variant| variant.name == effort)
        {
            let names: Vec<&str> = resolution
                .effort_table
                .variants
                .iter()
                .map(|variant| variant.name.as_str())
                .collect();
            let hint = if names.is_empty() {
                "这个模型没有命名档".to_owned()
            } else {
                format!("能选的是：{}", names.join("、"))
            };
            return Err(format!(
                "档 {effort} 不在模型 {model_id} 的档位表里；{hint}"
            ));
        }
    }
    Ok(())
}

/// 模型不在这个连接的可选列表里时给人看的原因；在列表里返回 None。
///
/// 列表按连接现在的形态算：显式勾的行，或「跟着厂商走」时存下的厂商列表/内置目录。
/// 目录没有这个模型的参数不算不存在——只要它在列表里就能用。
pub(crate) fn model_list_problem(
    data_dir: &Path,
    connection: &ConnectionInfo,
    model_id: &str,
    cache: &ModelSettingsCache,
) -> Option<String> {
    let models = crate::models::selectable_models(data_dir, connection, cache);
    if models.iter().any(|info| info.id == model_id) {
        return None;
    }
    let names: Vec<&str> = models
        .iter()
        .take(20)
        .map(|info| info.id.as_str())
        .collect();
    let hint = if names.is_empty() {
        "这个连接现在没有可选的模型；先到设置 › 模型与连接里添加或刷新目录".to_owned()
    } else {
        format!("可选的是：{}", names.join("、"))
    };
    Some(format!(
        "模型 {model_id} 不在连接 {} 的可用列表里；{hint}",
        connection.id
    ))
}

/// 写了任一项就核对最终解析出来的这一份；没写返 Ok。
pub(crate) fn validate_if_specified(
    data_dir: &Path,
    identity: Option<&Path>,
    cache: &ModelSettingsCache,
    spec: &ModelSpec,
    choice: &tasks::ModelChoice,
) -> Result<(), String> {
    if spec.is_empty() {
        return Ok(());
    }
    validate(
        data_dir,
        identity,
        cache,
        &choice.connection,
        &choice.model,
        spec.effort.as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use credentials::{Keyring, ModelRow, NewConnection};
    use team::RoleModel;

    fn selection(connection: &str, model: &str, effort: &str) -> session::ModelSelection {
        session::ModelSelection {
            connection: connection.to_owned(),
            model: model.to_owned(),
            effort_wanted: effort.to_owned(),
        }
    }

    fn role(connection: &str, model: &str, effort: Option<&str>) -> RoleModel {
        RoleModel {
            connection: connection.to_owned(),
            model: model.to_owned(),
            effort: effort.map(str::to_owned),
        }
    }

    #[test]
    fn resolves_each_item_written_then_role_then_kind() {
        let kind = selection("kind-conn", "kind-model", "medium");
        let role_model = role("role-conn", "role-model", Some("high"));

        let all = resolve(
            &kind,
            Some(&role_model),
            &ModelSpec {
                connection: Some("spec-conn".to_owned()),
                model: Some("spec-model".to_owned()),
                effort: Some("max".to_owned()),
            },
        );
        assert_eq!(all.choice.connection, "spec-conn");
        assert_eq!(all.choice.model, "spec-model");
        assert_eq!(all.choice.effort_wanted, "max");
        assert_eq!(all.sources.connection, tasks::ModelSource::Specified);
        assert_eq!(all.sources.model, tasks::ModelSource::Specified);
        assert_eq!(all.sources.effort, tasks::ModelSource::Specified);

        let role_only = resolve(&kind, Some(&role_model), &ModelSpec::default());
        assert_eq!(role_only.choice.connection, "role-conn");
        assert_eq!(role_only.choice.model, "role-model");
        assert_eq!(role_only.choice.effort_wanted, "high");
        assert_eq!(role_only.sources.connection, tasks::ModelSource::Role);
        assert_eq!(role_only.sources.model, tasks::ModelSource::Role);
        assert_eq!(role_only.sources.effort, tasks::ModelSource::Role);

        // 角色没写档：档落到 Kind，连接和模型仍按角色。
        let role_without_effort = role("role-conn", "role-model", None);
        let mixed = resolve(&kind, Some(&role_without_effort), &ModelSpec::default());
        assert_eq!(mixed.sources.connection, tasks::ModelSource::Role);
        assert_eq!(mixed.sources.model, tasks::ModelSource::Role);
        assert_eq!(mixed.sources.effort, tasks::ModelSource::Kind);
        assert_eq!(mixed.choice.effort_wanted, "medium");

        let written_model = ModelSpec {
            model: Some("written".to_owned()),
            ..ModelSpec::default()
        };
        let partial = resolve(&kind, Some(&role_model), &written_model);
        assert_eq!(partial.choice.connection, "role-conn");
        assert_eq!(partial.choice.model, "written");
        assert_eq!(partial.sources.connection, tasks::ModelSource::Role);
        assert_eq!(partial.sources.model, tasks::ModelSource::Specified);
        assert_eq!(partial.sources.effort, tasks::ModelSource::Role);

        let kind_only = resolve(&kind, None, &ModelSpec::default());
        assert_eq!(kind_only.choice.connection, "kind-conn");
        assert_eq!(kind_only.sources.connection, tasks::ModelSource::Kind);
        assert_eq!(kind_only.sources.model, tasks::ModelSource::Kind);
        assert_eq!(kind_only.sources.effort, tasks::ModelSource::Kind);
    }

    fn row(id: &str) -> ModelRow {
        ModelRow {
            id: id.to_owned(),
            name: None,
            context_window: Some(200_000),
            max_tokens: None,
            price_input: None,
            price_output: None,
            price_cache_read: None,
            price_cache_write: None,
            input: None,
            reasoning_kind: Some("effort".to_owned()),
            efforts: Some(vec![
                "low".to_owned(),
                "medium".to_owned(),
                "high".to_owned(),
            ]),
            effort_table: None,
            overrides_by: Default::default(),
        }
    }

    fn seed(dir: &std::path::Path) {
        let keyring = Keyring::open(dir, Some(&dir.join("identity.txt"))).expect("keyring");
        keyring
            .save_connection(NewConnection {
                id: "custom".to_owned(),
                name: "custom".to_owned(),
                model: "MiniMax-M4".to_owned(),
                endpoint: "https://example.invalid".to_owned(),
                api_key: "sk-test".to_owned(),
                preset: Some("custom".to_owned()),
                models: Some(vec![row("MiniMax-M4")]),
                auth_header: None,
            })
            .expect("save connection");
    }

    #[test]
    fn validates_existence_disabled_and_effort_table() {
        let dir = tempfile::tempdir().unwrap();
        seed(dir.path());
        let cache = ModelSettingsCache::new();
        let identity = dir.path().join("identity.txt");

        validate(
            dir.path(),
            Some(&identity),
            &cache,
            "custom",
            "MiniMax-M4",
            Some("high"),
        )
        .expect("存在的模型和高档都该过");

        let unknown_connection = validate(
            dir.path(),
            Some(&identity),
            &cache,
            "missing",
            "MiniMax-M4",
            None,
        )
        .unwrap_err();
        assert!(
            unknown_connection.contains("连接 missing 不存在"),
            "{unknown_connection}"
        );

        let unknown_model = validate(
            dir.path(),
            Some(&identity),
            &cache,
            "custom",
            "unknown-model",
            None,
        )
        .unwrap_err();
        assert!(
            unknown_model.contains("不在连接 custom 的可用列表里"),
            "{unknown_model}"
        );

        let bad_effort = validate(
            dir.path(),
            Some(&identity),
            &cache,
            "custom",
            "MiniMax-M4",
            Some("max"),
        )
        .unwrap_err();
        assert!(
            bad_effort.contains("档 max 不在模型 MiniMax-M4 的档位表里"),
            "{bad_effort}"
        );

        std::fs::write(
            crate::settings::path(dir.path()),
            br#"{"disabledModels":["custom/MiniMax-M4"]}"#,
        )
        .unwrap();
        let disabled = validate(
            dir.path(),
            Some(&identity),
            &cache,
            "custom",
            "MiniMax-M4",
            None,
        )
        .unwrap_err();
        assert!(disabled.contains("现在用不了"), "{disabled}");
    }

    #[test]
    fn written_fields_are_validated_but_omitted_fields_are_not() {
        let dir = tempfile::tempdir().unwrap();
        seed(dir.path());
        let cache = ModelSettingsCache::new();
        let kind = selection("deepseek", "deepseek-flash", "high");
        let resolved = resolve(
            &kind,
            None,
            &ModelSpec {
                connection: Some("custom".to_owned()),
                model: Some("MiniMax-M4".to_owned()),
                effort: Some("low".to_owned()),
            },
        );
        validate_if_specified(
            dir.path(),
            Some(&dir.path().join("identity.txt")),
            &cache,
            &ModelSpec {
                connection: Some("custom".to_owned()),
                model: Some("MiniMax-M4".to_owned()),
                effort: Some("low".to_owned()),
            },
            &resolved.choice,
        )
        .expect("写明的都对就过");

        // 什么都没写：不核（老路径/ Kind 当前选择可能不在测试 keyring 里）。
        validate_if_specified(
            dir.path(),
            Some(&dir.path().join("identity.txt")),
            &cache,
            &ModelSpec::default(),
            &resolved.choice,
        )
        .expect("没写不核");
    }

    #[test]
    fn follow_vendor_models_come_from_the_stored_list_and_unknown_params_still_exist() {
        let dir = tempfile::tempdir().unwrap();
        let identity = dir.path().join("identity.txt");
        let keyring = Keyring::open(dir.path(), Some(&identity)).expect("keyring");
        keyring
            .save_connection(NewConnection {
                id: "follow".to_owned(),
                name: "follow".to_owned(),
                model: "ignored".to_owned(),
                endpoint: "https://example.invalid".to_owned(),
                api_key: "sk-test".to_owned(),
                preset: Some("deepseek".to_owned()),
                models: Some(Vec::new()),
                auth_header: None,
            })
            .expect("save connection");
        let info = |id: &str| model::catalog::ModelInfo {
            id: id.to_owned(),
            name: id.to_owned(),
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
        };
        model::catalog::save_live(
            dir.path(),
            "follow",
            1,
            vec![info("vendor-model"), info("vendor-unknown")],
        )
        .expect("存厂商列表");
        let cache = ModelSettingsCache::new();
        // 显式空表 = 跟厂商走：列表里的模型可选，没目录参数的也不当成不存在。
        validate(
            dir.path(),
            Some(&identity),
            &cache,
            "follow",
            "vendor-model",
            None,
        )
        .expect("厂商列表里的模型");
        validate(
            dir.path(),
            Some(&identity),
            &cache,
            "follow",
            "vendor-unknown",
            None,
        )
        .expect("目录没有参数的模型仍在厂商列表里");

        model::catalog::save_live(dir.path(), "follow", 2, vec![info("vendor-other")])
            .expect("换厂商列表");
        let removed = validate(
            dir.path(),
            Some(&identity),
            &cache,
            "follow",
            "vendor-model",
            None,
        )
        .unwrap_err();
        assert!(
            removed.contains("不在连接 follow 的可用列表里"),
            "{removed}"
        );
    }
}

//! 设置面：Keyring 连接、模型设置与余额；所有方法经 RootHost 的 Keyring/设置。

use std::path::{Path, PathBuf};

use crate::error::ServiceError;
use crate::protocol::{
    AvailableModelsMode, AvailableModelsRequest, AvailableModelsResponse, ConnectionDeleteRequest,
    ConnectionDeleteResponse, ConnectionQuotaRequest, ConnectionQuotaResponse,
    ConnectionRevokeRequest, ConnectionRevokeResponse, ConnectionSaveRequest,
    ConnectionSaveResponse, ConnectionUpdateRequest, ConnectionUpdateResponse, ExecSettingsView,
    FirstUseResponse, IssuesResponse, KeyringRelocateRequest, KeyringRelocateResponse,
    KeyringReopenRequest, KeyringReopenResponse, KeyringRestartResponse, ModelSettingsResponse,
    RootState, ServiceEvent, SettingsUpdateRequest, SettingsUpdateResponse, VisionModelRefView,
};
use crate::root_lifecycle::RootHost;
use crate::{quota, settings};

/// 看图链一行写进设置时的存储形状：请求没带的 effort/maxTokens 按 (connection, model)
/// 保留旧行的值；显式写缺省（low / 1024）按「没改」存，来源仍是缺省值。
pub(crate) fn merged_vision_row(
    requested: &VisionModelRefView,
    previous: Option<&vision::VisionModelRef>,
) -> Result<vision::VisionModelRef, String> {
    let effort = match requested.effort.as_deref().map(str::trim) {
        None | Some("") => previous.and_then(|row| row.effort.clone()),
        Some(effort) if effort == vision::DEFAULT_VISION_EFFORT => None,
        Some(effort) => Some(effort.to_owned()),
    };
    let max_tokens = match requested.max_tokens {
        None => previous.and_then(|row| row.max_tokens),
        Some(0) => return Err("看图的输出上限不能是 0".to_owned()),
        Some(value) if value > model::resolve::MAX_OUTPUT_LIMIT => {
            return Err(format!(
                "看图的输出上限最多 {}：{value}",
                model::resolve::MAX_OUTPUT_LIMIT
            ));
        }
        Some(value) if value == vision::DEFAULT_VISION_MAX_TOKENS => None,
        Some(value) => Some(value),
    };
    Ok(vision::VisionModelRef {
        connection: requested.connection.clone(),
        model: requested.model.clone(),
        effort,
        max_tokens,
    })
}

/// 读面的一个看图链：实际值（缺省也填）和来源；写面填成缺省按没改存。
pub(crate) fn vision_model_view(row: &vision::VisionModelRef) -> VisionModelRefView {
    VisionModelRefView {
        connection: row.connection.clone(),
        model: row.model.clone(),
        effort: Some(row.effort_or_default().to_owned()),
        max_tokens: Some(row.max_tokens_or_default()),
        effort_source: Some(if row.effort.is_some() {
            model::resolve::Source::User
        } else {
            model::resolve::Source::Default
        }),
        max_tokens_source: Some(if row.max_tokens.is_some() {
            model::resolve::Source::User
        } else {
            model::resolve::Source::Default
        }),
    }
}

/// 把设置页路径里的 ~ 展开为 home；非绝对路径/未知 ~ 用户明确拒绝。
pub(crate) fn expand_user_path(raw: &str, home: Option<&Path>) -> Result<PathBuf, ServiceError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(ServiceError::InvalidPath("路径不能为空".to_owned()));
    }
    let expanded = if raw == "~" || raw.starts_with("~/") {
        let home = home.ok_or_else(|| {
            ServiceError::InvalidPath("要找 home 目录，但当前进程没有 HOME".to_owned())
        })?;
        if raw == "~" {
            home.to_path_buf()
        } else {
            home.join(&raw[2..])
        }
    } else if raw.starts_with('~') {
        return Err(ServiceError::InvalidPath(
            "只支持 ~ 或 ~/ 开头；~user 不支持".to_owned(),
        ));
    } else {
        PathBuf::from(raw)
    };
    if !expanded.is_absolute() {
        return Err(ServiceError::InvalidPath(
            "要写完整路径（/ 或 ~/ 开头）".to_owned(),
        ));
    }
    Ok(expanded)
}

impl RootHost {
    /// 每次设置操作重新打开 Keyring（不缓存；换 key/换位置立即生效）。
    /// Keyring 变化后把当前持有的 key 交给装配层的刷新钩子（监控脱敏用）。
    pub(crate) fn notify_keyring_changed(&self) {
        if let Some(hook) = &self.options.keyring_changed
            && let Ok(keyring) = self.keyring()
        {
            hook(&keyring);
        }
    }

    pub(crate) fn keyring(&self) -> Result<credentials::Keyring, ServiceError> {
        Ok(credentials::Keyring::open(
            &self.options.data_dir,
            self.options.identity.as_deref(),
        )?)
    }

    /// 把模型选择写成同一份事实：settings.json 的 lastSelection + 内存 selection。
    /// 先落盘，写失败不改内存——页面看到错误，不会以为已经保存。
    pub(crate) fn remember_selection(
        &self,
        selection: &session::ModelSelection,
    ) -> Result<(), ServiceError> {
        settings::update_checked(&self.options.data_dir, |settings| {
            settings.last_selection = Some(selection.clone());
        })
        .map_err(|error| match error {
            crate::settings::UpdateError::Unreadable(reason) => {
                ServiceError::SettingsUnreadable(reason)
            }
            crate::settings::UpdateError::Invalid(reason) => ServiceError::SettingsInvalid(reason),
        })?;
        *self.selection.lock().expect("selection 锁被毒化") = Some(selection.clone());
        Ok(())
    }

    /// 设置页的 Keyring 视图（响应不含 key 正文）加上屏蔽表、每条规则现在命中的模型，
    /// 和每个连接存下的厂商列表。
    ///
    /// 屏蔽表用带检查的读法：坏文件沿用上次读到的（disabledUnknown 为假），从没读到过
    /// 才是「不知道」（disabledUnknown 为真），不能当成空表。命中表同样从这份表算，
    /// 页面写「现在匹配 n 个」只读它，不自己匹配。
    pub async fn model_settings(&self) -> Result<ModelSettingsResponse, ServiceError> {
        let view = self.keyring()?.view();
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        let mut listed = std::collections::BTreeMap::new();
        for connection in &view.connections {
            if let Some(live) = model::catalog::read_live(&self.options.data_dir, &connection.id) {
                // 和默认模型那一路（selectable_models）共用目录过滤：目录标了下线的不给页面，
                // 目录没收录的照列；顺序照厂商给的列表。
                let provider = model::catalog::provider_id_for_connection(
                    &connection.preset,
                    &connection.endpoint,
                );
                let mut models = catalog.enrich_live(&provider, live.models);
                for model in &mut models {
                    let row = connection
                        .models
                        .as_deref()
                        .and_then(|rows| rows.iter().find(|row| row.id == model.id));
                    let resolution = self.model_settings.resolve_with_row(
                        &connection.id,
                        &provider,
                        &model.id,
                        row,
                        Some(&*model),
                    );
                    crate::models::apply_resolution(model, &resolution);
                }
                listed.insert(
                    connection.id.clone(),
                    crate::protocol::ListedModels {
                        fetched_at: live.fetched_at,
                        models,
                    },
                );
            }
        }
        let disabled = crate::disabled::table(&self.options.data_dir);
        let disabled_hits = crate::disabled::hits_by_rule(
            &self.options.data_dir,
            &view.connections,
            &disabled.models,
            &self.model_settings,
        );
        let mut resolved_models = Vec::new();
        for connection in &view.connections {
            for (info, resolution, restore) in crate::models::selectable_models_with_resolution(
                &self.options.data_dir,
                connection,
                &self.model_settings,
            ) {
                resolved_models.push(crate::protocol::ResolvedModelRow {
                    connection: connection.id.clone(),
                    model: info.id,
                    resolution,
                    restore: Some(restore),
                });
            }
        }
        let cache_invalidation =
            crate::model_settings_write::cache_invalidation_of(&view.connections);
        let settings = settings::load(&self.options.data_dir);
        let selection = self.selection.lock().expect("selection 锁被毒化").clone();
        let background_models = crate::background_models::view(
            &settings,
            Some(&view),
            &self.options.data_dir,
            self.options.identity.as_deref(),
            &self.model_settings,
            selection.as_ref(),
        );
        Ok(ModelSettingsResponse {
            settings: view,
            disabled_models: disabled.models,
            disabled_unknown: disabled.unknown,
            disabled_hits,
            listed,
            vision_models: settings
                .vision
                .models
                .iter()
                .map(vision_model_view)
                .collect(),
            screen_capture: settings.vision.screen_capture,
            resolved_models,
            cache_invalidation: Some(cache_invalidation),
            background_models: Some(background_models),
        })
    }

    /// 换了厂商身份（地址或预设）就丢掉这个连接存下的厂商列表。
    ///
    /// 那份列表属于旧地址；留着会让小标签和主模型继续按旧厂商走，直到下一次获取。
    fn forget_stale_live(
        &self,
        before: &credentials::ConnectionInfo,
        after: &credentials::ConnectionInfo,
    ) -> Result<(), ServiceError> {
        if before.endpoint == after.endpoint && before.preset == after.preset {
            return Ok(());
        }
        self.remove_live(&after.id)
    }

    /// 删一个连接存下的厂商列表；没存过不算失败。
    fn remove_live(&self, connection: &str) -> Result<(), ServiceError> {
        model::catalog::remove_live(&self.options.data_dir, connection)
            .map_err(|error| ServiceError::SettingsInvalid(format!("旧的模型列表没清掉：{error}")))
    }

    /// 保存连接时问一次厂商列表（照 Magpie：新连接/换 key 时拉），结果写进 check。
    ///
    /// 拉不到不挡保存：HTTP/网络问题只写 check。返回错误只表示列表拿到了却存不下，
    /// 或者 check 写不进 Keyring——那已经不是「拉列表失败」。
    async fn fetch_models_on_save(
        &self,
        keyring: &credentials::Keyring,
        connection: &credentials::ConnectionInfo,
    ) -> Result<(), ServiceError> {
        let secret = keyring
            .issue(&connection.id, "models-list", None, None)?
            .into_secret();
        let at = now_seconds();
        let check = match fetch_vendor_models(connection, secret, SAVE_MODELS_TIMEOUT).await {
            // 2xx 但空表、解析不出：什么都不改（保存已把 check 重置成 Never）。
            VendorModels::Models(models) if models.is_empty() => return Ok(()),
            VendorModels::Models(models) => {
                model::catalog::save_live(
                    &self.options.data_dir,
                    &connection.id,
                    at,
                    model::catalog::live_models_info(&models),
                )
                .map_err(|error| {
                    ServiceError::SettingsInvalid(format!("模型列表没保存：{error}"))
                })?;
                credentials::CheckResult::Ok { at }
            }
            VendorModels::Status(status) => credentials::CheckResult::Fail {
                at,
                reason: list_failure_reason(status),
            },
            VendorModels::Unreachable => credentials::CheckResult::Fail {
                at,
                reason: format!("连不上 {}", endpoint_host(&connection.endpoint)),
            },
        };
        keyring.record_check(&connection.id, check)?;
        Ok(())
    }

    /// 存/换连接。
    ///
    /// 覆盖已有连接且换了地址或预设：旧地址的厂商列表作废，主模型和小标签回到内置目录。
    pub async fn connection_save(
        &self,
        request: ConnectionSaveRequest,
    ) -> Result<ConnectionSaveResponse, ServiceError> {
        let keyring = self.keyring()?;
        let before = keyring
            .view()
            .connections
            .into_iter()
            .find(|connection| connection.id == request.id);
        let connection = keyring.save_connection(credentials::NewConnection {
            id: request.id,
            name: request.name,
            model: request.model,
            endpoint: request.endpoint,
            api_key: request.api_key,
            preset: request.preset,
            models: request.models,
            auth_header: request.auth_header,
        })?;
        // 覆盖已有连接且换了地址/预设：旧地址的厂商列表作废（同 connection_update）。
        if let Some(before) = before {
            self.forget_stale_live(&before, &connection)?;
        }
        // 保存带 key（新连接或换 key）：先拉一次厂商列表，再写 last_selection——
        // 默认模型要按新列表算。拉不到只写 check，不挡保存。
        self.fetch_models_on_save(&keyring, &connection).await?;
        // 拉列表把 check 写进了 Keyring：响应要带回保存后的最新连接，不是保存那一刻的旧值。
        let refreshed = keyring
            .view()
            .connections
            .into_iter()
            .find(|saved| saved.id == connection.id);
        // T051.5：刚保存的连接重读不到是异常（并发改动/落盘失败），不能静默退回保存那一刻的旧值——
        // 那样 check 会回到 never、页面以为保存成功却看不到真实状态。返回错误让用户重试。
        let connection = refreshed.ok_or_else(|| {
            ServiceError::SettingsUnreadable(format!(
                "刚保存的连接 {} 重读不到，请重试",
                connection.id
            ))
        })?;
        // 把刚保存的连接设为当前选择。
        // RootHost 的 recheck 走 model_factory → resolve_selection，只认 CLI 参数 /
        // settings.last_selection / id=="deepseek"；页面/HTTP 建连接（如 minimax-cn）
        // 如果不写 last_selection，recheck 永远报「还没有接模型」（root/unavailable）。
        // 只有「还没接上模型」——RootHost 状态 unavailable——时，
        // 才把刚保存的连接设为当前选择；已接上（Ok）就不换，避免加第二个连接或
        // 重存连接时悄悄改掉用户正在用的模型。
        let set_selection = matches!(
            &*self.state.lock().expect("root state 锁被毒化"),
            RootState::Unavailable { .. }
        );
        let selected = if set_selection {
            let model = crate::models::primary_model(&self.options.data_dir, &connection);
            // 新会话的档按模型自己的默认档，不是写死的 high；和读面同一份解析。
            let resolution = self.model_settings.resolve_from_keyring(
                &self.options.data_dir,
                self.options.identity.as_deref(),
                &connection.id,
                &model,
            );
            self.remember_selection(&session::ModelSelection {
                connection: connection.id.clone(),
                effort_wanted: model::default_effort(&resolution.reasoning.efforts),
                model,
            })
        } else {
            Ok(())
        };
        // 连接本身已经进 Keyring：即使上次选择没写成，也要刷新页面和监控脱敏列表
        // （key 已经换了）；错误放在最后原样报给调用方。
        self.emit_settings_changed(&["model.connections", "model.catalog"]);
        self.notify_keyring_changed();
        selected?;
        Ok(ConnectionSaveResponse { connection })
    }

    pub async fn connection_delete(
        &self,
        request: ConnectionDeleteRequest,
    ) -> Result<ConnectionDeleteResponse, ServiceError> {
        // 先删派生出来的厂商列表，再删连接：删列表失败就不删连接，不会留下能被
        // 同 id 重加复活的旧表；删连接本身失败只是丢一份列表，下次获取还能再存。
        self.remove_live(&request.id)?;
        let deleted = self.keyring()?.delete_connection(&request.id)?;
        if deleted {
            self.emit_settings_changed(&["model.connections", "model.catalog"]);
            self.notify_keyring_changed();
        }
        Ok(ConnectionDeleteResponse { deleted })
    }

    /// 编辑连接（只改 endpoint/model，保留 key）。
    ///
    /// 换了厂商身份（地址或预设）就丢掉这个连接存下的厂商列表：那份列表属于旧地址，
    /// 留着会让小标签和主模型继续按旧厂商走，直到下一次获取。
    pub async fn connection_update(
        &self,
        request: ConnectionUpdateRequest,
    ) -> Result<ConnectionUpdateResponse, ServiceError> {
        let keyring = self.keyring()?;
        let before = keyring
            .view()
            .connections
            .into_iter()
            .find(|connection| connection.id == request.id);
        let connection = keyring.update_connection_details(
            &request.id,
            credentials::ConnectionUpdate {
                endpoint: request.endpoint,
                model: request.model,
                preset: request.preset,
                models: request.models,
                auth_header: request.auth_header,
                // 页面表单只带看得见的列：同 id 行没带的模型设置沿用存着的。
                models_write: credentials::ModelRowsWrite::Page,
            },
        )?;
        if let Some(before) = before {
            self.forget_stale_live(&before, &connection)?;
        }
        self.emit_settings_changed(&["model.connections", "model.catalog"]);
        self.notify_keyring_changed();
        Ok(ConnectionUpdateResponse { connection })
    }

    /// 撤销 key（连接保留）。
    pub async fn connection_revoke(
        &self,
        request: ConnectionRevokeRequest,
    ) -> Result<ConnectionRevokeResponse, ServiceError> {
        let connection = self.keyring()?.revoke_key(&request.id)?;
        self.emit_settings_changed(&["model.connections"]);
        self.notify_keyring_changed();
        Ok(ConnectionRevokeResponse { connection })
    }

    /// 目录 + 厂商 GET /v1/models 合并；用户填的字段最后覆盖。
    ///
    /// 成功拉到厂商列表时，按「获取可用模型」（fetch）只列厂商这次给的成员：目录只补同名行
    /// 的资料，目录独有、厂商没给的 id 不进口。「看一眼」（query）仍合并目录独有项，
    /// 那是补价格/窗口/档的读面。拉不到厂商列表时两边都退回目录。
    pub async fn available_models(
        &self,
        request: AvailableModelsRequest,
    ) -> Result<AvailableModelsResponse, ServiceError> {
        // 后面有个同名的局部变量（这次 HTTP 请求），先把意图留下来。
        let mode = request.mode;
        let keyring = self.keyring()?;
        let view = keyring.view();
        let connection = view
            .connections
            .into_iter()
            .find(|connection| connection.id == request.id)
            .ok_or_else(|| {
                ServiceError::Credentials(credentials::KeyringError::MissingConnection(
                    request.id.clone(),
                ))
            })?;
        let key = keyring.issue(&request.id, "models-list", None, None)?;
        let previous = model::catalog::read_live(&self.options.data_dir, &connection.id);
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        let provider_id =
            model::catalog::provider_id_for_connection(&connection.preset, &connection.endpoint);
        let catalog_models = catalog.models_for(&provider_id);
        // 「新」的基准只有上一次 fetch 成功存下的厂商列表（Magpie 的 AvailableCompare）。
        // 这个连接第一次获取、或换地址/换预设后旧表已删，都没有基准：一条都不标新。
        // query 不写盘，所以它读到的基准永远停在上一次 fetch 的那份列表上。
        let baseline: Option<std::collections::HashSet<String>> = match previous {
            Some(list) if !list.models.is_empty() => {
                Some(list.models.into_iter().map(|model| model.id).collect())
            }
            _ => None,
        };
        let mut models = catalog_models;
        let mut live = false;
        let mut live_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        // 没记过单个头时两个都发：MiniMax 国内站的 /v1/models 只认 Bearer（messages 双头
        // 都能过，所以列表请求不会把连接收窄成单头）；照 T012.6/Magpie 的默认，列表也两个头一起发。
        if let VendorModels::Models(live_models) =
            fetch_vendor_models(&connection, key.into_secret(), AVAILABLE_MODELS_TIMEOUT).await
            && !live_models.is_empty()
        {
            // 只有用户按了「获取可用模型」才落盘。打开选择器/设置页也会走到这里，
            // 那一次落盘会把「新」的基准推着走，设置页就再也看不到「新」。
            // 存的是厂商这次给的列表（没并目录、没写用户字段）；空表不写。
            if mode == AvailableModelsMode::Fetch {
                model::catalog::save_live(
                    &self.options.data_dir,
                    &connection.id,
                    now_seconds(),
                    model::catalog::live_models_info(&live_models),
                )
                .map_err(|error| {
                    ServiceError::SettingsInvalid(format!("模型列表没保存：{error}"))
                })?;
            }
            live_ids = live_models.iter().map(|model| model.id.clone()).collect();
            models = model::catalog::merge_live(&catalog, &provider_id, live_models);
            if mode == AvailableModelsMode::Fetch {
                // 用户按了「获取可用模型」：面板只列厂商这次给的成员（目录独有、厂商没给的
                // id 不进口）。「看一眼」还要目录独有项补价格/窗口/档，所以收窄只在
                // fetch 分支里。
                models.retain(|model| live_ids.contains(&model.id));
            }
            live = true;
        }
        // 显式模型行不过滤：目录标了下线的也照样列；先补上目录字段，用户字段在下面覆盖。
        for row in connection.models.as_deref().unwrap_or_default() {
            if models.iter().any(|info| info.id == row.id) {
                continue;
            }
            if let Some(info) = catalog.model_for(&provider_id, &row.id) {
                models.push(info);
            }
        }
        // 用户填过的字段不动：同名覆盖 name/窗口/输出/用户价格；目录没有的也列出来。
        for row in connection.models.as_deref().unwrap_or_default() {
            if let Some(info) = models.iter_mut().find(|info| info.id == row.id) {
                if let Some(name) = &row.name {
                    info.name = name.clone();
                }
                if row.context_window.is_some() {
                    info.context_window = row.context_window;
                }
                if row.max_tokens.is_some() {
                    info.max_tokens = row.max_tokens;
                }
                if let Some(price) = row.price_input {
                    info.price_input = Some(price);
                    info.price_output.get_or_insert(price);
                }
                if let Some(price) = row.price_output {
                    info.price_output = Some(price);
                }
                if let Some(price) = row.price_cache_read {
                    info.price_cache_read = Some(price);
                }
                if let Some(price) = row.price_cache_write {
                    info.price_cache_write = Some(price);
                }
                if let Some(input) = &row.input {
                    info.input = input.clone();
                }
            } else {
                models.push(model::catalog::ModelInfo {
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
                });
            }
        }
        let models = models
            .into_iter()
            .map(|mut model| {
                // 只有厂商这次给的、上一次 fetch 存下的列表里没有的才算「新」；
                // 目录独有项、用户行、第一次获取都不算。
                let fresh = live
                    && live_ids.contains(&model.id)
                    && baseline
                        .as_ref()
                        .is_some_and(|baseline| !baseline.contains(&model.id));
                let row = connection
                    .models
                    .as_deref()
                    .and_then(|rows| rows.iter().find(|row| row.id == model.id));
                let resolution = self.model_settings.resolve_with_row(
                    &connection.id,
                    &provider_id,
                    &model.id,
                    row,
                    Some(&model),
                );
                crate::models::apply_resolution(&mut model, &resolution);
                crate::protocol::AvailableModelRow {
                    model,
                    fresh,
                    resolution: Some(resolution),
                }
            })
            .collect();
        Ok(AvailableModelsResponse { models, live })
    }

    pub async fn keyring_relocate(
        &self,
        request: KeyringRelocateRequest,
    ) -> Result<KeyringRelocateResponse, ServiceError> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let path = expand_user_path(&request.to, home.as_deref())?;
        self.keyring()?.relocate_identity(&path)?;
        self.emit_settings_changed(&["model.connections"]);
        self.notify_keyring_changed();
        Ok(KeyringRelocateResponse {})
    }

    pub async fn keyring_reopen(
        &self,
        request: KeyringReopenRequest,
    ) -> Result<KeyringReopenResponse, ServiceError> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let path = expand_user_path(&request.at, home.as_deref())?;
        self.keyring()?.repoint_identity(&path)?;
        self.emit_settings_changed(&["model.connections"]);
        self.notify_keyring_changed();
        Ok(KeyringReopenResponse {})
    }

    pub async fn keyring_restart(&self) -> Result<KeyringRestartResponse, ServiceError> {
        let keyring = self.keyring()?;
        keyring.restart()?;
        self.emit_settings_changed(&["model.connections"]);
        self.notify_keyring_changed();
        Ok(KeyringRestartResponse {
            settings: keyring.view(),
        })
    }

    pub async fn issues(&self) -> Result<IssuesResponse, ServiceError> {
        let view = self.keyring()?.view();
        Ok(IssuesResponse {
            issued_today: view.issued_today,
            issues: view.issues,
        })
    }

    pub async fn first_use(&self) -> Result<FirstUseResponse, ServiceError> {
        let view = self.keyring()?.view();
        Ok(FirstUseResponse {
            first_use: view.first_use,
            key_file: view.key_file,
        })
    }

    /// 全局暂停：先落 settings.json，再改任务效果泵的准入闸门。
    ///
    /// 顺序和 remember_selection 一样：写盘失败就不改内存，页面看到错误，不会以为已经生效。
    /// 只挡 launch 准入；relay/notice 照送，排队的效果不取消、不清队。
    pub(crate) fn set_exec_paused(&self, paused: bool) -> Result<(), ServiceError> {
        settings::update_checked(&self.options.data_dir, |settings| {
            settings.exec.paused = paused;
        })
        .map_err(|error| match error {
            crate::settings::UpdateError::Unreadable(reason) => {
                ServiceError::SettingsUnreadable(reason)
            }
            crate::settings::UpdateError::Invalid(reason) => ServiceError::SettingsInvalid(reason),
        })?;
        if let Some(runtime) = self.task_runtime() {
            runtime.set_exec_paused(paused);
        }
        self.emit_settings_changed(&["exec"]);
        Ok(())
    }

    /// 席位上限：校验 1–16 后落 settings.json，再改任务效果泵的准入上限。
    ///
    /// 和 set_exec_paused 一样先写盘再改内存：写不进去就不改运行时，页面能看到错误。
    /// 改小不掐断在跑的任务，只影响之后的 launch 准入。
    pub fn set_exec_seats(&self, seats: u8) -> Result<(), ServiceError> {
        if !(settings::MIN_SEATS..=settings::MAX_SEATS).contains(&seats) {
            return Err(ServiceError::SettingsInvalid(format!(
                "席位必须在 {}–{} 之间：{seats}",
                settings::MIN_SEATS,
                settings::MAX_SEATS
            )));
        }
        settings::update_checked(&self.options.data_dir, |settings| {
            settings.exec.seats = seats;
        })
        .map_err(|error| match error {
            crate::settings::UpdateError::Unreadable(reason) => {
                ServiceError::SettingsUnreadable(reason)
            }
            crate::settings::UpdateError::Invalid(reason) => ServiceError::SettingsInvalid(reason),
        })?;
        if let Some(runtime) = self.task_runtime() {
            runtime.set_exec_seats(seats);
        }
        self.emit_settings_changed(&["exec"]);
        Ok(())
    }

    /// 默认角色的 bash 开关：先落 settings.json，再改任务运行时的内存值。
    ///
    /// 和 set_exec_seats 一样先写盘再改内存：写不进去就不改运行时，页面能看到错误。
    /// 只影响之后派的任务；已派的任务冻结着自己的值（D85）。
    pub fn set_exec_bash(&self, bash: bool) -> Result<(), ServiceError> {
        settings::update_checked(&self.options.data_dir, |settings| {
            settings.exec.bash = bash;
        })
        .map_err(|error| match error {
            crate::settings::UpdateError::Unreadable(reason) => {
                ServiceError::SettingsUnreadable(reason)
            }
            crate::settings::UpdateError::Invalid(reason) => ServiceError::SettingsInvalid(reason),
        })?;
        if let Some(runtime) = self.task_runtime() {
            runtime.set_exec_bash(bash);
        }
        self.emit_settings_changed(&["exec"]);
        Ok(())
    }

    /// 写非密钥设置（执行/设置）。只碰 settings.json，不碰 Keyring/连接。
    ///
    /// 全部字段为 None 时只读当前值，不写文件。执行设置不是只写文件：改完文件再走
    /// set_exec_paused / set_exec_seats / set_exec_bash 更新任务运行时的状态，
    /// 页面看到的就是生效值。
    pub async fn settings_update(
        &self,
        request: SettingsUpdateRequest,
    ) -> Result<SettingsUpdateResponse, ServiceError> {
        // 先校验全部字段：任何一项不合法都不写文件，也不改运行时。
        if let Some(seats) = request.seats
            && !(settings::MIN_SEATS..=settings::MAX_SEATS).contains(&seats)
        {
            return Err(ServiceError::SettingsInvalid(format!(
                "席位必须在 {}–{} 之间：{seats}",
                settings::MIN_SEATS,
                settings::MAX_SEATS
            )));
        }

        // 看图链先校验：连接存在、模型可选、supports_images 为真（用户 input 覆盖也认）。
        // 换链时每一项按 (connection, model) 保留旧行的档和输出上限；请求没带才保留。
        let previous_vision_models = settings::load(&self.options.data_dir).vision.models;
        let vision_models = if let Some(rows) = request.vision_models.as_ref() {
            let keyring = self.keyring()?;
            let view = keyring.view();
            let mut checked = Vec::with_capacity(rows.len());
            for row in rows {
                let Some(connection) = view
                    .connections
                    .iter()
                    .find(|connection| connection.id == row.connection)
                else {
                    return Err(ServiceError::SettingsInvalid(format!(
                        "看图模型指向的连接不存在：{}",
                        row.connection
                    )));
                };
                if !crate::models::supports_images(
                    &self.options.data_dir,
                    connection,
                    &row.model,
                    &self.model_settings,
                ) {
                    return Err(ServiceError::SettingsInvalid(format!(
                        "这个模型看不了图，不能填进看图链：{}/{}",
                        row.connection, row.model
                    )));
                }
                let previous = previous_vision_models.iter().find(|previous| {
                    previous.connection == row.connection && previous.model == row.model
                });
                checked
                    .push(merged_vision_row(row, previous).map_err(ServiceError::SettingsInvalid)?);
            }
            Some(checked)
        } else {
            None
        };
        if request.vision_models.is_some() || request.screen_capture.is_some() {
            settings::update_checked(&self.options.data_dir, |settings| {
                if let Some(rows) = vision_models {
                    settings.vision.models = rows;
                }
                if let Some(screen_capture) = request.screen_capture {
                    settings.vision.screen_capture = screen_capture;
                }
            })
            .map_err(|error| match error {
                crate::settings::UpdateError::Unreadable(reason) => {
                    ServiceError::SettingsUnreadable(reason)
                }
                crate::settings::UpdateError::Invalid(reason) => {
                    ServiceError::SettingsInvalid(reason)
                }
            })?;
        }
        // G1：看图链从空变成有，末尾补一条静态通知；前面的请求字节不动。
        if request.vision_models.is_some()
            && previous_vision_models.is_empty()
            && !settings::load(&self.options.data_dir)
                .vision
                .models
                .is_empty()
        {
            let guard = self.inner.lock().await;
            if let Some(host) = guard.as_ref() {
                drop(
                    host.agent()
                        .append_plugin_notice(
                            "看图模型已填；之前看不了的图可按附件 id 用 vision_describe 看；要框图和放大图就调 vision_ground，再调 vision_present 把图发给用户。",
                        )
                        .await,
                );
            }
        }
        // 读一次严格口径：文件坏了，读和写都拒绝，页面看到原因。
        let current = settings::load_for_write(&self.options.data_dir)
            .map_err(ServiceError::SettingsUnreadable)?;
        let changed = request.paused.is_some()
            || request.seats.is_some()
            || request.bash.is_some()
            || request.vision_models.is_some()
            || request.screen_capture.is_some();
        if let Some(paused) = request.paused {
            self.set_exec_paused(paused)?;
        }
        if let Some(seats) = request.seats {
            self.set_exec_seats(seats)?;
        }
        if let Some(bash) = request.bash {
            self.set_exec_bash(bash)?;
        }

        let settings = if changed {
            settings::load_for_write(&self.options.data_dir)
                .map_err(ServiceError::SettingsUnreadable)?
        } else {
            current
        };
        if request.vision_models.is_some() || request.screen_capture.is_some() {
            self.emit_settings_changed(&["vision"]);
        }
        Ok(SettingsUpdateResponse {
            exec: ExecSettingsView {
                paused: settings.exec.paused,
                // 手改文件写出 0/17 时回送夹回后的值，和准入用的上限一致。
                seats: settings
                    .exec
                    .seats
                    .clamp(settings::MIN_SEATS, settings::MAX_SEATS),
                bash: settings.exec.bash,
                yellow_pct: settings.exec.yellow_pct,
                red_pct: settings.exec.red_pct,
                color: settings.exec.color,
                notify: settings.exec.notify,
            },
            vision_models: settings
                .vision
                .models
                .iter()
                .map(vision_model_view)
                .collect(),
            screen_capture: settings.vision.screen_capture,
        })
    }

    /// 查询连接的余额/套餐余量（DeepSeek /user/balance、MiniMax /v1/token_plan/remains）。
    /// 查不到不报错（字段为空；spec 故事 5）。
    pub async fn connection_quota(
        &self,
        request: ConnectionQuotaRequest,
    ) -> Result<ConnectionQuotaResponse, ServiceError> {
        let keyring = self.keyring()?;
        let view = keyring.view();
        let connection = view
            .connections
            .into_iter()
            .find(|connection| connection.id == request.id)
            .ok_or_else(|| {
                ServiceError::Credentials(credentials::KeyringError::MissingConnection(
                    request.id.clone(),
                ))
            })?;
        let key = keyring
            .issue(&request.id, "connection-quota", None, None)?
            .into_secret();
        let quota = quota::fetch(&connection, &key).await;
        Ok(ConnectionQuotaResponse {
            balance: quota.balance,
            plan: quota.plan,
            checked_at: now_seconds(),
        })
    }

    /// 设置›执行新任务默认红线阈值/开关；保存后走 T109 settings/changed(exec) 推页面。
    pub async fn exec_lines_update(
        &self,
        request: crate::protocol::ExecLinesUpdateRequest,
    ) -> Result<crate::protocol::ExecSettingsView, ServiceError> {
        let exec = settings::update_checked(&self.options.data_dir, |settings| {
            if let Some(value) = request.yellow_pct {
                settings.exec.yellow_pct = value.min(100);
            }
            if let Some(value) = request.red_pct {
                settings.exec.red_pct = value.min(100);
            }
            if let Some(value) = request.color {
                settings.exec.color = value;
            }
            if let Some(value) = request.notify {
                settings.exec.notify = value;
            }
            settings.exec.clone()
        })
        .map_err(|error| match error {
            crate::settings::UpdateError::Unreadable(reason) => {
                ServiceError::SettingsUnreadable(reason)
            }
            crate::settings::UpdateError::Invalid(reason) => ServiceError::SettingsInvalid(reason),
        })?;
        // 改了哪些默认项（只有这些键会影响没单独改过的总任务）。
        let mut changed_keys = Vec::new();
        if request.yellow_pct.is_some() {
            changed_keys.push("yellowPct");
        }
        if request.red_pct.is_some() {
            changed_keys.push("redPct");
        }
        if request.color.is_some() {
            changed_keys.push("color");
        }
        if request.notify.is_some() {
            changed_keys.push("notify");
        }
        self.emit_settings_changed(&["exec"]);
        if let Some(runtime) = self.task_runtime() {
            // D175：没单独改过的总任务（含在跑的）当场按新默认算，所有显示面一起变。
            runtime.notify_exec_defaults_changed(&changed_keys);
            // 阈值/提醒开关变了：立刻按新线检查一遍（不等节流），该发的「只要知道」当场发。
            runtime
                .check_red_lines_now(crate::executor::TaskRuntime::now())
                .await;
            runtime.wake();
        }
        Ok(crate::protocol::ExecSettingsView {
            paused: exec.paused,
            seats: exec.seats.clamp(settings::MIN_SEATS, settings::MAX_SEATS),
            bash: exec.bash,
            yellow_pct: exec.yellow_pct,
            red_pct: exec.red_pct,
            color: exec.color,
            notify: exec.notify,
        })
    }
    /// 设置变化通知（seq=0 的合成事件；页面收到后重新拉设置）。
    pub(crate) fn emit_settings_changed(&self, keys: &[&str]) {
        let event = ServiceEvent {
            seq: 0,
            time: 0,
            event_type: "settings/changed".to_owned(),
            data: serde_json::json!({ "keys": keys }),
            cause: None,
        };
        // 没有订阅端是正常情况（服务刚起/页面没开）；不把广播失败当错误。
        let _delivered = self.events.send(event).unwrap_or(0);
    }
}
/// 保存时拉厂商列表的超时：照 Magpie 的 8 秒；「获取可用模型」原来的 5 秒不动。
const SAVE_MODELS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
const AVAILABLE_MODELS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// 一次厂商 /v1/models 请求的结果（保存和「获取」共用这一段出站形状）。
enum VendorModels {
    /// 2xx；解析不出也当空表（按「没拿到模型」处理）。
    Models(Vec<model::catalog::LiveModel>),
    /// 非 2xx；状态码照实带回。
    Status(reqwest::StatusCode),
    /// 网络错、超时、出站 client 建不出来。
    Unreachable,
}

/// 问一次厂商 /v1/models：同一个 URL、同样的两个鉴权头，超时由调用方给。
async fn fetch_vendor_models(
    connection: &credentials::ConnectionInfo,
    secret: String,
    timeout: std::time::Duration,
) -> VendorModels {
    let Ok(client) = model::http::client() else {
        return VendorModels::Unreachable;
    };
    let mut request = client
        .get(model::catalog::models_url(&connection.endpoint))
        .timeout(timeout);
    match connection.auth_header.as_deref() {
        Some("authorization") => {
            request = request.header("authorization", format!("Bearer {secret}"));
        }
        Some("x-api-key") => {
            request = request.header("x-api-key", secret);
        }
        _ => {
            request = request
                .header("x-api-key", secret.clone())
                .header("authorization", format!("Bearer {secret}"));
        }
    }
    let Ok(response) = request.send().await else {
        return VendorModels::Unreachable;
    };
    if !response.status().is_success() {
        return VendorModels::Status(response.status());
    }
    let Ok(bytes) = response.bytes().await else {
        return VendorModels::Unreachable;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return VendorModels::Models(Vec::new());
    };
    VendorModels::Models(model::catalog::parse_live_models(&value))
}

/// 拉列表失败的人话原因：401/403 说密钥不对，其余只说厂商回了几号。
fn list_failure_reason(status: reqwest::StatusCode) -> String {
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        format!("密钥不对（{}）", status.as_u16())
    } else {
        format!("厂商回了 {}", status.as_u16())
    }
}

/// endpoint 的 host；解析不出来就照原样写（不吞掉人看得懂的部分）。
fn endpoint_host(endpoint: &str) -> String {
    reqwest::Url::parse(endpoint)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| endpoint.to_owned())
}

pub(crate) fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

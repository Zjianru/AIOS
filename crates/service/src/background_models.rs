//! 后台用的模型：压缩跟这段对话或指定一个，做梦跟 Kind 或指定一个。
//!
//! 设置只存 settings.json 一处，每次用都重读；指定的模型/连接用不了时照实报原因，
//! 不悄悄换回对话模型。压缩指定了别的模型/档时，读面写明这次用不上对话缓存。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use credentials::{Keyring, KeyringView};
use session::ModelSelection;

use crate::model_access::resolve_background_model;
use crate::model_settings_cache::ModelSettingsCache;
use crate::protocol::{
    BackgroundChoiceInput, BackgroundChoiceView, BackgroundModelsUpdateRequest,
    BackgroundModelsView,
};
use crate::root_lifecycle::RootHost;
use crate::settings::{self, BackgroundChoice, BackgroundMode, Settings};

/// 压缩请求和对话这一轮对不上时，读面上写的那句事实。
pub const NO_CONVERSATION_CACHE: &str = "这次用不上对话缓存";

/// 读面：设置本身 + 现在实际会用的 + 用不了的原因。
pub(crate) fn view(
    settings: &Settings,
    keyring: Option<&KeyringView>,
    data_dir: &Path,
    identity: Option<&Path>,
    model_settings: &ModelSettingsCache,
    selection: Option<&ModelSelection>,
) -> BackgroundModelsView {
    BackgroundModelsView {
        compaction: choice_view(
            &settings.background.compaction,
            keyring,
            data_dir,
            identity,
            model_settings,
            selection,
            true,
        ),
        dream: choice_view(
            &settings.background.dream,
            keyring,
            data_dir,
            identity,
            model_settings,
            selection,
            false,
        ),
    }
}

/// 打开设置和 Keyring 算一份读面（写命令回执用）。
pub(crate) fn read_view(
    data_dir: &Path,
    identity: Option<&Path>,
    model_settings: &ModelSettingsCache,
    selection: Option<&ModelSelection>,
) -> BackgroundModelsView {
    let settings = settings::load(data_dir);
    let keyring = Keyring::open_read_only(data_dir, identity)
        .ok()
        .map(|keyring| keyring.view());
    view(
        &settings,
        keyring.as_ref(),
        data_dir,
        identity,
        model_settings,
        selection,
    )
}

fn choice_view(
    choice: &BackgroundChoice,
    keyring: Option<&KeyringView>,
    data_dir: &Path,
    identity: Option<&Path>,
    model_settings: &ModelSettingsCache,
    selection: Option<&ModelSelection>,
    compaction: bool,
) -> BackgroundChoiceView {
    let (current_connection, current_model, current_effort) = selection
        .map(|selection| {
            (
                selection.connection.clone(),
                selection.model.clone(),
                selection.effort_wanted.clone(),
            )
        })
        .unwrap_or_default();
    let mut problem = match keyring {
        Some(keyring) => keyring.key_file.problem.clone(),
        None => Some("Keyring 读不出来".to_owned()),
    };
    let mut effort = choice.effort.clone();
    let mut actual_connection = current_connection.clone();
    let mut actual_model = current_model.clone();
    let mut actual_effort = current_effort.clone();
    if choice.mode == BackgroundMode::Model {
        let connection_id = choice.connection.clone().unwrap_or_default();
        let model_id = choice.model.clone().unwrap_or_default();
        actual_connection = connection_id.clone();
        actual_model = model_id.clone();
        actual_effort = choice.effort.clone().unwrap_or_default();
        if problem.is_none() && (connection_id.trim().is_empty() || model_id.trim().is_empty()) {
            problem = Some("指定的模型不完整：要同时给连接和模型".to_owned());
        }
        match keyring.and_then(|keyring| {
            keyring
                .connections
                .iter()
                .find(|known| known.id == connection_id)
        }) {
            Some(connection) => {
                if effort.is_none() {
                    // 和真正的请求读同一份解析：用户改过的档位表也在这里生效。
                    let resolution = model_settings.resolve_from_keyring(
                        data_dir,
                        identity,
                        &connection_id,
                        &model_id,
                    );
                    effort = Some(model::default_effort(&resolution.reasoning.efforts));
                }
                actual_effort = effort.clone().unwrap_or_default();
                if problem.is_none() && !connection.key_saved {
                    problem = Some(format!("指定的连接 {connection_id} 没有存密钥"));
                }
                if problem.is_none()
                    && !model_id.trim().is_empty()
                    && let Some(reason) = crate::model_choice::model_list_problem(
                        data_dir,
                        connection,
                        &model_id,
                        model_settings,
                    )
                {
                    problem = Some(reason);
                }
            }
            None => {
                if problem.is_none() {
                    problem = Some(format!("指定的连接 {connection_id} 不在 Keyring 里"));
                }
            }
        }
        if problem.is_none()
            && !connection_id.trim().is_empty()
            && !model_id.trim().is_empty()
            && let Err(error) = crate::disabled::admit(data_dir, &connection_id, &model_id)
        {
            problem = Some(format!("这个模型现在用不了：{error}"));
        }
    }
    let cache_note = (compaction
        && choice.mode == BackgroundMode::Model
        && problem.is_none()
        && (actual_connection != current_connection
            || actual_model != current_model
            || actual_effort != current_effort))
        .then(|| NO_CONVERSATION_CACHE.to_owned());
    BackgroundChoiceView {
        mode: choice.mode.as_str().to_owned(),
        connection: choice.connection.clone(),
        model: choice.model.clone(),
        effort,
        current_connection: actual_connection,
        current_model: actual_model,
        current_effort: actual_effort,
        cache_note,
        problem,
    }
}

impl RootHost {
    /// 改后台用的模型：只写带上来的那几项；保存后立刻读回同一份读面。
    pub async fn background_models_update(
        &self,
        request: BackgroundModelsUpdateRequest,
    ) -> Result<BackgroundModelsView, crate::error::ServiceError> {
        let compaction = request.compaction.map(choice_from_input).transpose()?;
        let dream = request.dream.map(choice_from_input).transpose()?;
        let keyring = self.keyring()?;
        let keyring_view = keyring.view();
        for choice in [&compaction, &dream].into_iter().flatten() {
            if choice.mode == BackgroundMode::Model {
                let connection = choice.connection.clone().unwrap_or_default();
                if !keyring_view
                    .connections
                    .iter()
                    .any(|known| known.id == connection)
                {
                    return Err(crate::error::ServiceError::SettingsInvalid(format!(
                        "后台用的模型指向的连接不存在：{connection}"
                    )));
                }
            }
        }
        settings::update_checked(&self.options.data_dir, |settings| {
            if let Some(choice) = compaction.clone() {
                settings.background.compaction = choice;
            }
            if let Some(choice) = dream.clone() {
                settings.background.dream = choice;
            }
        })
        .map_err(|error| match error {
            settings::UpdateError::Unreadable(reason) => {
                crate::error::ServiceError::SettingsUnreadable(reason)
            }
            settings::UpdateError::Invalid(reason) => {
                crate::error::ServiceError::SettingsInvalid(reason)
            }
        })?;
        self.emit_settings_changed(&["background"]);
        let selection = self.selection.lock().expect("selection 锁被毒化").clone();
        Ok(read_view(
            &self.options.data_dir,
            self.options.identity.as_deref(),
            &self.model_settings,
            selection.as_ref(),
        ))
    }
}

fn choice_from_input(
    input: BackgroundChoiceInput,
) -> Result<BackgroundChoice, crate::error::ServiceError> {
    let mode = BackgroundMode::parse(input.mode.trim()).ok_or_else(|| {
        crate::error::ServiceError::SettingsInvalid(format!(
            "后台设置只认 follow（跟着）或 model（指定）：{}",
            input.mode
        ))
    })?;
    match mode {
        BackgroundMode::Follow => Ok(BackgroundChoice::default()),
        BackgroundMode::Model => {
            let connection = input.connection.unwrap_or_default().trim().to_owned();
            let model = input.model.unwrap_or_default().trim().to_owned();
            if connection.is_empty() || model.is_empty() {
                return Err(crate::error::ServiceError::SettingsInvalid(
                    "指定后台用的模型要同时带连接和模型".to_owned(),
                ));
            }
            let effort = input
                .effort
                .map(|effort| effort.trim().to_owned())
                .filter(|effort| !effort.is_empty());
            Ok(BackgroundChoice {
                mode,
                connection: Some(connection),
                model: Some(model),
                effort,
            })
        }
    }
}

/// 压缩请求用的模型来源：每次压缩前读一次设置；没指定就返回 None（跟对话）。
pub(crate) fn compaction_model_source(
    data_dir: PathBuf,
    identity: Option<PathBuf>,
    cache: Arc<ModelSettingsCache>,
) -> agent::CompactionModelFactory {
    Arc::new(move || {
        let choice = settings::load(&data_dir).background.compaction;
        match choice.mode {
            BackgroundMode::Follow => Ok(None),
            BackgroundMode::Model => {
                let connection = choice.connection.unwrap_or_default();
                let model = choice.model.unwrap_or_default();
                let resolved = resolve_background_model(
                    &data_dir,
                    identity.as_deref(),
                    &cache,
                    &connection,
                    &model,
                    choice.effort.as_deref(),
                    None,
                )?;
                let client = resolved.client()?;
                Ok(Some(agent::CompactionModel {
                    client,
                    connection: resolved.connection,
                }))
            }
        }
    })
}

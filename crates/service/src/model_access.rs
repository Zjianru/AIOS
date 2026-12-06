//! 后台用模型（压缩、做梦、看图）的解析与客户端构造。
//!
//! 只按「连接 id + 模型 id + 档」取 Keyring 与每轮解析；调用方决定跟谁、什么时候重读。
//! 解析坏/连接没了/模型被屏蔽都返回人能读的原因，调用方照实报，不换回别的模型。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use credentials::Keyring;
use model::resolve::ModelResolution;
use model::{DeepSeek, DeepSeekConfig, Effort};

use crate::model_settings_cache::ModelSettingsCache;

/// 一次后台请求要用的模型：配置、凭证、这一轮的解析，都按同一个连接/模型算。
pub(crate) struct ResolvedBackgroundModel {
    pub connection: String,
    pub model: String,
    pub effort: String,
    pub config: DeepSeekConfig,
    pub credentials: Arc<dyn model::CredentialSource>,
    pub resolution: ModelResolution,
}

impl ResolvedBackgroundModel {
    /// 造一个只用于这一次后台请求的 Messages 客户端；解析已冻结，流里不再读设置。
    pub fn client(&self) -> Result<DeepSeek, String> {
        let client = DeepSeek::with_credentials(self.config.clone(), Arc::clone(&self.credentials))
            .map_err(|error| error.to_string())?;
        client.set_turn_resolution(Some(self.resolution.clone()));
        client.begin_turn();
        Ok(client)
    }
}

/// 按连接/模型/档解析一个后台请求的客户端输入。
///
/// effort 为 None 时按模型自己的默认档；max_tokens_override 给看图的输出上限，
/// 其余后台请求用这一轮解析的输出上限。
pub(crate) fn resolve_background_model(
    data_dir: &Path,
    identity: Option<&Path>,
    cache: &ModelSettingsCache,
    connection_id: &str,
    model_id: &str,
    effort: Option<&str>,
    max_tokens_override: Option<u32>,
) -> Result<ResolvedBackgroundModel, String> {
    let connection_id = connection_id.trim();
    let model_id = model_id.trim();
    if connection_id.is_empty() || model_id.is_empty() {
        return Err("指定的模型不完整：要同时给连接和模型".to_owned());
    }
    let keyring = Arc::new(Keyring::open(data_dir, identity).map_err(|error| error.to_string())?);
    let view = keyring.view();
    if let Some(problem) = view.key_file.problem.as_deref() {
        return Err(format!("Keyring 读不出来：{problem}"));
    }
    let connection = view
        .connections
        .iter()
        .find(|connection| connection.id == connection_id)
        .cloned()
        .ok_or_else(|| format!("指定的连接 {connection_id} 不在 Keyring 里"))?;
    if !connection.key_saved {
        return Err(format!("指定的连接 {connection_id} 没有存密钥"));
    }
    crate::disabled::admit(data_dir, connection_id, model_id)
        .map_err(|error| format!("这个模型现在用不了：{error}"))?;
    // 后台明确指定的模型也按连接现在的可选列表核：显式行或跟厂商走的那份列表，
    // 被移除就照实报原因，不悄悄换成别的模型。
    if let Some(problem) =
        crate::model_choice::model_list_problem(data_dir, &connection, model_id, cache)
    {
        return Err(problem);
    }
    let resolution = cache.resolve_from_keyring(data_dir, identity, connection_id, model_id);
    let provider =
        model::catalog::provider_id_for_connection(&connection.preset, &connection.endpoint);
    let effort = effort
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| model::default_effort(&resolution.reasoning.efforts));
    let max_tokens = max_tokens_override
        .or_else(|| u32::try_from(resolution.max_tokens.value).ok())
        .unwrap_or(model::DEFAULT_MAX_TOKENS);
    if max_tokens == 0 {
        return Err("后台请求的输出上限不能是 0".to_owned());
    }
    let config = DeepSeekConfig {
        provider,
        base_url: connection.endpoint.clone(),
        model: model_id.to_owned(),
        max_tokens,
        context_window: resolution.context_window.value,
        effort: Effort::new(&effort),
        tool_update: crate::models::tool_update_for(data_dir, &connection, model_id),
        supports_images: resolution.images.value,
    };
    let credentials = Arc::new(ServiceCredentialSource {
        keyring,
        connection: connection_id.to_owned(),
        data_dir: data_dir.to_path_buf(),
    }) as Arc<dyn model::CredentialSource>;
    Ok(ResolvedBackgroundModel {
        connection: connection_id.to_owned(),
        model: model_id.to_owned(),
        effort,
        config,
        credentials,
        resolution,
    })
}

/// 生产凭证来源：Keyring 里按连接签发；屏蔽判断走产品同一张表。
pub(crate) struct ServiceCredentialSource {
    pub keyring: Arc<Keyring>,
    pub connection: String,
    pub data_dir: PathBuf,
}

impl model::CredentialSource for ServiceCredentialSource {
    fn admit(&self, model: &str) -> Result<(), model::ModelError> {
        crate::disabled::admit(&self.data_dir, &self.connection, model)
    }

    fn issue(
        &self,
        purpose: &str,
        context: &model::CredentialContext,
    ) -> Result<String, model::ModelError> {
        let issued = self
            .keyring
            .issue(
                &self.connection,
                purpose,
                context.run.as_deref(),
                context.turn,
            )
            .map_err(|error| {
                model::ModelError::new(model::ErrorCode::MissingCredential, error.to_string())
            })?;
        Ok(issued.into_secret())
    }

    fn auth_header(&self) -> Option<String> {
        self.keyring
            .view()
            .connections
            .into_iter()
            .find(|connection| connection.id == self.connection)
            .and_then(|connection| connection.auth_header)
    }
}

//! 测试一个模型：用内置小题真发一次请求，回思考 token、用时和厂商原文错误。
//!
//! 设置页的测试按钮和 Kind 的「测试这个模型」卡走同一个入口：ActionAct 调
//! ModelTestAction，再调这里的 RootHost::model_test。测试不写设置、不写会话，
//! 可以带页面草稿的 changes（不落盘）来测还没保存的值。

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Map, Value};

use credentials::{Keyring, ModelRow};
use model::{CancelToken, Message, StreamChunk, ToolRequest};

use crate::model_access::resolve_background_model;
use crate::model_settings_write::APPLY_ORDER;
use crate::root_lifecycle::RootHost;

/// 只回一个字，回答本身几乎不占输出；思考数只认厂商单列的那一项。
pub(crate) const MODEL_TEST_PROMPT: &str = "只回复一个字：好。不要解释，不要调用工具。";

/// 一次测试最多等这么久。
const TEST_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub(crate) struct ModelTestSpec {
    pub connection: String,
    pub model: String,
    pub effort: Option<String>,
    pub changes: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelTestResult {
    pub state: String,
    pub connection: String,
    pub model: String,
    pub effort: String,
    pub thinking_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub elapsed_ms: u64,
    pub budget: Option<u32>,
    pub error: Option<String>,
    pub error_code: Option<String>,
    pub status: Option<u16>,
}

impl ModelTestResult {
    fn failed(
        spec: &ModelTestSpec,
        effort: String,
        elapsed_ms: u64,
        budget: Option<u32>,
        error: model::ModelError,
    ) -> Self {
        Self {
            state: "error".to_owned(),
            connection: spec.connection.clone(),
            model: spec.model.clone(),
            effort,
            thinking_tokens: None,
            output_tokens: None,
            elapsed_ms,
            budget,
            error: Some(error.message),
            error_code: Some(error.code.as_str()),
            status: error.status,
        }
    }
}

impl RootHost {
    pub(crate) async fn model_test(
        &self,
        spec: ModelTestSpec,
    ) -> Result<ModelTestResult, crate::error::ServiceError> {
        let mut resolved = resolve_background_model(
            &self.options.data_dir,
            self.options.identity.as_deref(),
            &self.model_settings,
            &spec.connection,
            &spec.model,
            spec.effort.as_deref(),
            None,
        )
        .map_err(crate::error::ServiceError::SettingsInvalid)?;

        if !spec.changes.is_empty() {
            let keyring =
                Keyring::open_read_only(&self.options.data_dir, self.options.identity.as_deref())
                    .map_err(|error| {
                    crate::error::ServiceError::SettingsInvalid(format!(
                        "Keyring 读不出来：{error}"
                    ))
                })?;
            let view = keyring.view();
            let connection = view
                .connections
                .into_iter()
                .find(|connection| connection.id == spec.connection)
                .ok_or_else(|| {
                    crate::error::ServiceError::SettingsInvalid(format!(
                        "找不到连接 {}",
                        spec.connection
                    ))
                })?;
            let mut row = connection
                .models
                .as_deref()
                .and_then(|rows| rows.iter().find(|row| row.id == spec.model))
                .cloned()
                .ok_or_else(|| {
                    crate::error::ServiceError::SettingsInvalid(format!(
                        "模型 {} 不在连接 {} 的模型目录里；先把它加进目录再测草稿",
                        spec.model, spec.connection
                    ))
                })?;
            apply_changes(&mut row, &spec.changes)?;
            let provider = model::catalog::provider_id_for_connection(
                &connection.preset,
                &connection.endpoint,
            );
            let live = model::catalog::read_live(&self.options.data_dir, &connection.id)
                .and_then(|list| list.models.into_iter().find(|info| info.id == spec.model));
            let resolution = self.model_settings.resolve_with_row(
                &connection.id,
                &provider,
                &spec.model,
                Some(&row),
                live.as_ref(),
            );
            let max_tokens = u32::try_from(resolution.max_tokens.value).map_err(|_| {
                crate::error::ServiceError::SettingsInvalid("输出上限超出范围".to_owned())
            })?;
            resolved.config.max_tokens = max_tokens;
            resolved.config.context_window = resolution.context_window.value;
            resolved.config.supports_images = resolution.images.value;
            resolved.config.tool_update =
                crate::models::tool_update_for(&self.options.data_dir, &connection, &spec.model);
            resolved.resolution = resolution;
        }

        let effort = if resolved.resolution.reasoning.efforts.is_empty() {
            resolved.effort.clone()
        } else {
            model::fit_effort(&resolved.effort, &resolved.resolution.reasoning.efforts)
        };
        let budget = model_test_budget(&resolved.resolution, &effort);
        let client = match resolved.client() {
            Ok(client) => client,
            Err(error) => {
                return Ok(ModelTestResult::failed(
                    &spec,
                    effort,
                    0,
                    budget,
                    model::ModelError::new(model::ErrorCode::MissingCredential, error),
                ));
            }
        };
        let start = Instant::now();
        let run = async {
            let cancel = CancelToken::new(
                Arc::new(AtomicBool::new(false)),
                Arc::new(tokio::sync::Notify::new()),
            );
            let messages = vec![Message::user_text(MODEL_TEST_PROMPT)];
            let tools = ToolRequest::default();
            let mut stream = client
                .stream(&messages, &tools, &cancel)
                .await
                .map_err(|error| (error, None))?;
            let mut usage = None;
            while let Some(chunk) = stream.next().await {
                match chunk {
                    Ok(StreamChunk::Usage { usage: amount }) => usage = Some(amount),
                    Ok(_) => {}
                    Err(error) => return Err((error, usage)),
                }
            }
            Ok(usage)
        };
        match tokio::time::timeout(TEST_TIMEOUT, run).await {
            Err(_) => Ok(ModelTestResult {
                state: "error".to_owned(),
                connection: spec.connection.clone(),
                model: spec.model.clone(),
                effort,
                thinking_tokens: None,
                output_tokens: None,
                elapsed_ms: u64::try_from(TEST_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
                budget,
                error: Some(format!("测试超时（{} 秒）", TEST_TIMEOUT.as_secs())),
                error_code: Some(model::ErrorCode::Timeout.as_str()),
                status: None,
            }),
            Ok(Err((error, usage))) => {
                let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                let mut result = ModelTestResult::failed(&spec, effort, elapsed_ms, budget, error);
                result.thinking_tokens = usage.as_ref().and_then(|usage| usage.reasoning_tokens);
                result.output_tokens = usage.and_then(|usage| usage.output_tokens);
                Ok(result)
            }
            Ok(Ok(usage)) => {
                let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                Ok(ModelTestResult {
                    state: "ok".to_owned(),
                    connection: spec.connection.clone(),
                    model: spec.model.clone(),
                    effort,
                    thinking_tokens: usage.as_ref().and_then(|usage| usage.reasoning_tokens),
                    output_tokens: usage.and_then(|usage| usage.output_tokens),
                    elapsed_ms,
                    budget,
                    error: None,
                    error_code: None,
                    status: None,
                })
            }
        }
    }
}

/// 这一档实际会带的思考预算；不思考或输出上限太小就不发。
pub(crate) fn model_test_budget(
    resolution: &model::resolve::ModelResolution,
    effort: &str,
) -> Option<u32> {
    use model::resolve::ReasoningKind;
    if resolution.reasoning.kind == ReasoningKind::None || effort == "none" {
        return None;
    }
    if resolution.max_tokens.value <= 2048 {
        return None;
    }
    let variant = resolution
        .effort_table
        .variants
        .iter()
        .find(|variant| variant.name == effort);
    let written = variant
        .and_then(|variant| variant.body.pointer("/thinking/budget_tokens"))
        .and_then(Value::as_u64)
        .and_then(|budget| u32::try_from(budget).ok());
    written.or_else(|| {
        matches!(
            resolution.reasoning.kind,
            ReasoningKind::Effort | ReasoningKind::BudgetTokens
        )
        .then(|| model::budget_of(effort))
    })
}

fn apply_changes(
    row: &mut ModelRow,
    changes: &Map<String, Value>,
) -> Result<(), crate::error::ServiceError> {
    for field in APPLY_ORDER {
        if let Some(value) = changes.get(field.name()) {
            crate::model_settings_write::apply_field(row, *field, value).map_err(|reason| {
                crate::error::ServiceError::SettingsInvalid(format!("{}：{reason}", field.label()))
            })?;
        }
    }
    Ok(())
}

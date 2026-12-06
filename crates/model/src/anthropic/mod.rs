//! Anthropic Messages 适配器：HTTP 传输、SSE 解码和流事件翻译。

mod config;
mod learned;
mod serialize;
mod sse;
mod translate;
mod transport;
mod vendors;

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex};

pub use config::{DEFAULT_BASE_URL, DEFAULT_CONTEXT_WINDOW, DEFAULT_MAX_TOKENS, DeepSeekConfig};
pub use serialize::file_handle_text;
/// F2：这一轮实际会发的档（内核规则；页面不另抄表）。
pub use vendors::actual_effort_for;

use crate::resolve::ModelResolution;
use crate::{
    CancelToken, CredentialContext, CredentialSource, Effort, ErrorCode, Message, ModelError,
    StreamChunk, ToolRequest, ToolUpdate,
};
use learned::{AuthChoice, Learned};
use sse::SseParser;
use translate::Translator;

use config::STREAM_IDLE_TIMEOUT;

/// 对话中途加工具（`tool_addition`）要求的 beta 头（照 DSH `deepseek-messages-api.ts:7`）。
pub const MESSAGES_TOOL_CHANGES_BETA: &str = "mid-conversation-tool-changes-2026-07-01";

/// DeepSeek 的 Messages 适配器。
#[derive(Clone)]
pub struct DeepSeek {
    http: reqwest::Client,
    config: DeepSeekConfig,
    url: reqwest::Url,
    credentials: Arc<dyn CredentialSource>,
    issue_context: Arc<Mutex<CredentialContext>>,
    /// 下一轮开始时要用的模型（set_model 只写这里）。
    next_model: Arc<Mutex<Option<String>>>,
    /// 本轮冻结的模型；begin_turn 时从 next_model 复制，stream 只读这里。
    turn_model: Arc<Mutex<Option<String>>>,
    /// 下一轮要用的思考档（set_effort 只写这里）。
    next_effort: Arc<Mutex<Option<String>>>,
    /// 本轮冻结的档；begin_turn 时从 next_effort 复制，stream 只读这里。
    turn_effort: Arc<Mutex<Option<String>>>,
    /// 下一轮要用的上下文窗口（换模型时写这里）。
    next_context_window: Arc<Mutex<Option<u64>>>,
    /// 本轮冻结的上下文窗口；begin_turn 时从 next_context_window 复制。
    turn_context_window: Arc<Mutex<Option<u64>>>,
    /// 运行时刷新过的看图能力（设置页改输入模态后，下一轮按它覆盖装配值）。
    runtime_supports_images: Arc<Mutex<Option<bool>>>,
    /// 下一轮要用的解析（begin_turn 时冻结；None = 没有注入，按目录退路算）。
    next_resolution: Arc<Mutex<Option<ModelResolution>>>,
    /// 本轮冻结的解析；stream 只读这里。
    turn_resolution: Arc<Mutex<Option<ModelResolution>>>,
    /// 装配时给的解析（按目录 + 装配的窗口/输出上限）：测试和没有服务解析器的直接用户。
    /// 产品服务在每轮注入 turn_resolution，不走这一份。
    initial_resolution: Option<ModelResolution>,
    /// 这一 step 的输出上限（按窗口剩余收过）；begin_turn 清空，每 step 重设。
    step_output_limit: Arc<Mutex<Option<u32>>>,
    /// 学到的连接事实（关不掉思考、被拒的 output_config、通过的鉴权头），同实例的 clone 共享。
    learned: Arc<Learned>,
}

impl fmt::Debug for DeepSeek {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DeepSeek")
            .field("config", &self.config)
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl DeepSeek {
    /// 用外部凭证来源构造（每次出站前申请一次；产品由 Keyring 适配器提供）。
    pub fn with_credentials(
        config: DeepSeekConfig,
        credentials: Arc<dyn CredentialSource>,
    ) -> Result<Self, ModelError> {
        let url = messages_url(&config.base_url)?;
        // 出站 client 只在 model::http 一处造。
        let http = crate::http::client()?;
        Ok(Self {
            http,
            config,
            url,
            credentials,
            issue_context: Arc::new(Mutex::new(CredentialContext::default())),
            next_model: Arc::new(Mutex::new(None)),
            turn_model: Arc::new(Mutex::new(None)),
            next_effort: Arc::new(Mutex::new(None)),
            turn_effort: Arc::new(Mutex::new(None)),
            next_context_window: Arc::new(Mutex::new(None)),
            turn_context_window: Arc::new(Mutex::new(None)),
            runtime_supports_images: Arc::new(Mutex::new(None)),
            next_resolution: Arc::new(Mutex::new(None)),
            turn_resolution: Arc::new(Mutex::new(None)),
            initial_resolution: None,
            step_output_limit: Arc::new(Mutex::new(None)),
            learned: Arc::new(Learned::default()),
        })
    }

    /// 用目录给一份装配解析（不含用户覆盖）；窗口沿用装配值，输出上限按目录。
    ///
    /// 给测试和没有服务解析器的直接用户；产品服务每轮注入解析器，不走这一份。
    pub fn with_catalog_resolution(
        config: DeepSeekConfig,
        credentials: Arc<dyn CredentialSource>,
    ) -> Result<Self, ModelError> {
        let catalog = crate::catalog::global().unwrap_or_else(crate::catalog::snapshot);
        let mut resolution = crate::resolve::resolve(
            &catalog,
            &config.provider,
            &config.model,
            &Default::default(),
        )
        .resolution;
        // 测试夹具常把装配窗口改小来压压缩；请求的输出上限仍按目录，不拿装配值冒充模型上限。
        resolution.context_window.value = config.context_window;
        let mut adapter = Self::with_credentials(config, credentials)?;
        adapter.initial_resolution = Some(resolution);
        Ok(adapter)
    }

    /// 同一连接/模型换一个要的档（压缩摘要用；不改原实例）。
    /// 克隆不继承运行时冻结的档（压缩摘要用 config.effort）。
    pub fn with_effort(&self, effort: Effort) -> Self {
        let mut clone = self.clone();
        clone.config.effort = effort;
        clone.next_effort = Arc::new(Mutex::new(None));
        clone.turn_effort = Arc::new(Mutex::new(None));
        clone
    }

    /// 只用于一次不在轮内的手动请求（空闲手动压缩的摘要）：按下一轮应生效的模型、档和
    /// 这次解析发。克隆自己的冻结值，不改本实例的轮内状态；前缀与主请求相同，仍可命中缓存。
    pub fn one_shot(
        &self,
        model: String,
        effort: Effort,
        resolution: Option<ModelResolution>,
    ) -> Self {
        let mut clone = self.clone();
        clone.config.model = model;
        clone.config.effort = effort;
        clone.next_model = Arc::new(Mutex::new(None));
        clone.turn_model = Arc::new(Mutex::new(None));
        clone.next_effort = Arc::new(Mutex::new(None));
        clone.turn_effort = Arc::new(Mutex::new(None));
        clone.next_resolution = Arc::new(Mutex::new(None));
        clone.turn_resolution = Arc::new(Mutex::new(resolution));
        clone.next_context_window = Arc::new(Mutex::new(None));
        clone.turn_context_window = Arc::new(Mutex::new(None));
        clone.step_output_limit = Arc::new(Mutex::new(None));
        clone
    }

    /// 这一轮实际发的档和用户要的档（日志用；与实际请求一致）。
    ///
    /// P2：本轮模型以 begin_turn 冻结的为准（与请求体一致）；学到「关不掉思考」后，
    /// 要 none 时实际发最低非关档（与 stream 的重发一致），日志不能记旧 actual。
    pub fn effort_state(&self) -> (String, String) {
        let model = self
            .turn_model
            .lock()
            .ok()
            .and_then(|current| current.clone())
            .unwrap_or_else(|| self.config.model.clone());
        // 本轮要的档以 begin_turn 冻结的为准（中途换档不影响本轮日志）。
        let wanted = self
            .turn_effort
            .lock()
            .ok()
            .and_then(|current| current.clone())
            .unwrap_or_else(|| self.config.effort.as_str().to_owned());
        let effort = Effort::new(wanted.clone());
        // 产品路径本轮一定有解析；没有时日志只能说想要的档，不能另按目录编一份。
        let Some(reasoning) = self.resolution().map(|resolution| resolution.reasoning) else {
            return (wanted, effort.as_str().to_owned());
        };
        let actual = if effort.is_off()
            && self
                .learned
                .thinking_required(&self.config.base_url, &model)
        {
            vendors::lowest_non_off_effort(&reasoning)
        } else {
            vendors::actual_effort_for(&reasoning, &effort)
        };
        (wanted, actual)
    }

    /// 按这次请求的输出上限算实际会发的档（和 `wire_effort` 同一个判断）。
    ///
    /// 不思考的模型、以及有效输出上限 ≤2048 不发思考字段时，「实发档」是没有档，
    /// 返回 `none`；不能把配置里想要的 low/high 当成真发出去的档记进读面。
    /// 只给后台请求（看图等）记各自请求的事实用；本轮日志仍看 `effort_state`。
    pub fn sent_effort(&self, max_tokens: u32) -> String {
        let Some(resolution) = self.resolution() else {
            return self.effort_state().1;
        };
        let limit = serialize::request_limit(&self.config, &resolution, Some(max_tokens));
        let (wanted, actual) = self.effort_state();
        match vendors::wire_effort(&resolution.reasoning, &Effort::new(wanted), limit).thinking {
            Some(vendors::ThinkingWire::Enabled { .. }) => actual,
            _ => "none".to_owned(),
        }
    }

    pub fn config(&self) -> &DeepSeekConfig {
        &self.config
    }

    /// 标记本次请求的归属（run/turn）；授权来源在 issue 时读取。
    pub fn set_issue_context(&self, context: CredentialContext) {
        if let Ok(mut current) = self.issue_context.lock() {
            *current = context;
        }
    }

    /// 下一轮会用的模型（set_model 之后、begin_turn 之前以它为准）。
    pub fn planned_model(&self) -> String {
        self.next_model
            .lock()
            .ok()
            .and_then(|current| current.clone())
            .unwrap_or_else(|| self.config.model.clone())
    }

    /// 下一轮要用的档（set_effort 之后、begin_turn 之前以它为准）。
    pub fn planned_effort(&self) -> Effort {
        self.next_effort
            .lock()
            .ok()
            .and_then(|current| current.clone())
            .map(Effort::new)
            .unwrap_or_else(|| self.config.effort.clone())
    }

    /// 本轮冻结的模型（begin_turn 之后的实际请求模型；没有冻结时用 config）。
    pub fn current_model(&self) -> String {
        self.turn_model
            .lock()
            .ok()
            .and_then(|current| current.clone())
            .unwrap_or_else(|| self.config.model.clone())
    }

    /// 本轮开始后冻结的模型；还没开始一轮、或上一轮已经收尾时为 None。
    ///
    /// 只读，不推进状态；服务用它判断「正在跑的一轮」到底在用哪个模型。
    pub fn frozen_model(&self) -> Option<String> {
        self.turn_model
            .lock()
            .ok()
            .and_then(|current| current.clone())
    }

    /// 一轮收尾：清掉冻结的模型，服务不再把刚停下的那一轮当成在跑。
    pub fn end_turn(&self) {
        if let Ok(mut current) = self.turn_model.lock() {
            *current = None;
        }
    }

    /// 换模型：只改下一轮；本轮冻结的模型在 begin_turn 时确定（D26）。
    pub fn set_model(&self, model: String) {
        if let Ok(mut current) = self.next_model.lock() {
            *current = Some(model);
        }
    }

    /// 换思考档：只改下一轮；本轮冻结的档在 begin_turn 时确定（D26）。
    pub fn set_effort(&self, effort: Effort) {
        if let Ok(mut current) = self.next_effort.lock() {
            *current = Some(effort.as_str().to_owned());
        }
    }

    /// 换模型的上下文窗口：只改下一轮；本轮冻结的窗口在 begin_turn 时确定。
    ///
    /// 压缩阈值按本轮实际请求的模型算，换到窗口更小的模型后不能继续按旧窗口估。
    pub fn set_context_window(&self, window: u64) {
        if let Ok(mut current) = self.next_context_window.lock() {
            *current = Some(window);
        }
    }

    /// 下一轮要用的每轮解析（窗口、输出上限、推理类型、档位表）；begin_turn 冻结。
    pub fn set_turn_resolution(&self, resolution: Option<ModelResolution>) {
        if let Ok(mut current) = self.next_resolution.lock() {
            *current = resolution;
        }
    }

    /// 同一轮里的下一步刷新设置解析和窗口：模型和档仍按本轮冻结（D26）。
    ///
    /// 「改完下一次请求生效」不只跨轮：工具调用后的下一步请求也要读到新的档位表。
    pub fn refresh_step_resolution(&self, resolution: ModelResolution) {
        let window = resolution.context_window.value;
        if let Ok(mut current) = self.turn_resolution.lock() {
            *current = Some(resolution);
        }
        if let Ok(mut current) = self.turn_context_window.lock() {
            *current = Some(window);
        }
        if let Ok(mut current) = self.next_context_window.lock() {
            *current = Some(window);
        }
    }

    /// 这一 step 的输出上限（agent 按窗口剩余算好后传进来）；只作用下一次 stream。
    pub fn set_step_output_limit(&self, limit: u32) {
        if let Ok(mut current) = self.step_output_limit.lock() {
            *current = Some(limit);
        }
    }

    /// 当前实际生效的看图能力：运行时覆盖优先，否则用装配值。
    pub fn supports_images(&self) -> bool {
        self.runtime_supports_images
            .lock()
            .ok()
            .and_then(|current| *current)
            .unwrap_or(self.config.supports_images)
    }

    /// 换看图能力：设置页改输入模态后由服务在下一轮发送前刷新。
    pub fn set_supports_images(&self, supports: bool) {
        if let Ok(mut current) = self.runtime_supports_images.lock() {
            *current = Some(supports);
        }
    }

    /// 这一轮实际使用的上下文窗口：本轮冻结优先，否则用装配时的窗口。
    pub fn context_window(&self) -> u64 {
        self.turn_context_window
            .lock()
            .ok()
            .and_then(|current| *current)
            .unwrap_or(self.config.context_window)
    }

    /// 下一轮要用的窗口（换模型的候选优先）；服务在请求之外读预算时用。
    pub fn planned_context_window(&self) -> u64 {
        self.next_context_window
            .lock()
            .ok()
            .and_then(|current| *current)
            .unwrap_or_else(|| self.context_window())
    }

    /// 本轮实际生效的输出上限：每步刷新后的解析优先，否则用装配时的值。
    ///
    /// 请求体、会话日志的 contextParts.maxOutput、服务读面都读这一份；不能再用
    /// 装配时的 config.max_tokens，否则设置改了下一轮仍按旧上限记预算。
    pub fn max_output_tokens(&self) -> u64 {
        self.turn_resolution
            .lock()
            .ok()
            .and_then(|current| {
                current
                    .as_ref()
                    .map(|resolution| resolution.max_tokens.value)
            })
            .unwrap_or(u64::from(self.config.max_tokens))
    }

    /// 本轮开始时冻结模型和档；stream 内不再读 next_*（D26）。
    pub fn begin_turn(&self) {
        // 没有待切换的模型时冻结装配时的模型：本轮的实际请求模型就是它。
        let next = self
            .next_model
            .lock()
            .map(|model| model.clone())
            .unwrap_or(None)
            .unwrap_or_else(|| self.config.model.clone());
        if let Ok(mut current) = self.turn_model.lock() {
            *current = Some(next);
        }
        let next = self
            .next_effort
            .lock()
            .map(|effort| effort.clone())
            .unwrap_or(None);
        if let Ok(mut current) = self.turn_effort.lock() {
            *current = next;
        }
        let next = self
            .next_context_window
            .lock()
            .map(|window| *window)
            .unwrap_or(None);
        if let Ok(mut current) = self.turn_context_window.lock() {
            *current = next;
        }
        let next = self
            .next_resolution
            .lock()
            .map(|resolution| resolution.clone())
            .unwrap_or(None);
        if let Ok(mut current) = self.turn_resolution.lock() {
            *current = next;
        }
        if let Ok(mut current) = self.step_output_limit.lock() {
            *current = None;
        }
    }

    fn resolution(&self) -> Option<ModelResolution> {
        self.turn_resolution
            .lock()
            .ok()
            .and_then(|current| current.clone())
            .or_else(|| self.initial_resolution.clone())
    }

    fn step_output_limit(&self) -> Option<u32> {
        self.step_output_limit
            .lock()
            .ok()
            .and_then(|current| *current)
    }

    /// 厂商路由 id（DSH 的 provider 名）：日志、统计和压缩策略都按它匹配。
    pub fn provider(&self) -> &str {
        &self.config.provider
    }

    /// 发一次流式请求。消息和工具定义按 Messages 协议序列化（system 单独成字段）。
    /// 取消令牌能在「等响应头」阶段打断请求（对应 DSH 把 AbortSignal 传进 LLM 层）。
    pub async fn stream(
        &self,
        messages: &[Message],
        tools: &ToolRequest,
        cancel: &CancelToken,
    ) -> Result<ChunkStream, ModelError> {
        self.stream_inner(messages, tools, cancel, None, true).await
    }

    /// 同 `stream`，但这一次请求覆盖输出上限（摘要请求的 maxTokens 上限；DSH GenerateOptions.maxTokens）。
    ///
    /// 摘要请求的输入是**被截断的历史前缀**（压缩事务要摘的就是这段前缀），
    /// 里面可能留下没有配对的 tool_use/tool_result；DSH 的三类防御校验针对完整对话请求，
    /// 不能套在摘要前缀上（否则合法的截断前缀会被误拒）。所以这里跳过配对防御校验。
    pub async fn stream_with_max_tokens(
        &self,
        messages: &[Message],
        tools: &ToolRequest,
        cancel: &CancelToken,
        max_tokens: Option<u32>,
    ) -> Result<ChunkStream, ModelError> {
        self.stream_inner(messages, tools, cancel, max_tokens, false)
            .await
    }

    async fn stream_inner(
        &self,
        messages: &[Message],
        tools: &ToolRequest,
        cancel: &CancelToken,
        max_tokens: Option<u32>,
        validate_pairing: bool,
    ) -> Result<ChunkStream, ModelError> {
        let context = self
            .issue_context
            .lock()
            .map(|context| context.clone())
            .unwrap_or_default();
        let mut effective = self.config.clone();
        if let Ok(current) = self.turn_model.lock()
            && let Some(model) = current.as_deref()
        {
            effective.model = model.to_owned();
        }
        // 本轮冻结的档（用户中途换档不影响正在跑的轮）。
        if let Ok(current) = self.turn_effort.lock()
            && let Some(effort) = current.as_deref()
        {
            effective.effort = crate::Effort::new(effort);
        }
        // 运行时刷新的看图能力（设置页覆盖后下一轮生效）。
        if let Ok(current) = self.runtime_supports_images.lock()
            && let Some(supports) = *current
        {
            effective.supports_images = supports;
        }
        // 出站之前先查屏蔽：被拒就不签发、不发请求（聊天、重试、摘要共用这一处）。
        self.credentials.admit(&effective.model)?;
        let api_key = self.credentials.issue("model-request", &context)?;
        let base_url = effective.base_url.clone();
        // 解析器没注入时不另按目录编一份：这一轮没有解析就明确失败，不再走不读覆盖的退路。
        let resolution = self.resolution().ok_or_else(|| {
            ModelError::new(
                ErrorCode::InvalidRequest,
                "这一轮没有模型解析；服务没有注入解析器".to_owned(),
            )
        })?;
        let reasoning = resolution.reasoning.clone();
        // 学到的「关不掉思考」：要 none 也按最低非关档发。
        if self.learned.thinking_required(&base_url, &effective.model) && effective.effort.is_off()
        {
            effective.effort = crate::Effort::new(vendors::lowest_non_off_effort(&reasoning));
        }
        let choice = self.auth_choice(&base_url);
        let tool_update = self.route_tool_update(&effective.model);
        let output_config = if self.learned.output_config_refused(&base_url) {
            serialize::OutputConfigPolicy::Omit
        } else {
            serialize::OutputConfigPolicy::Send
        };
        // 这一轮先定输出上限：显式摘要 > 这一 step 按窗口算好的 > 解析的模型上限 > 装配值。
        let limit = max_tokens
            .or_else(|| self.step_output_limit())
            .or_else(|| u32::try_from(resolution.max_tokens.value).ok())
            .unwrap_or(effective.max_tokens);
        let prepared = serialize::request_body_with(
            &effective,
            messages,
            tools,
            tool_update,
            serialize::RequestOptions {
                max_tokens: Some(limit),
                validate_pairing,
                resolution: &resolution,
                output_config,
            },
        )?;
        let has_output_config = prepared.has_output_config;
        let thinking_disabled = prepared.thinking_disabled;
        let attempt = self
            .post_messages(
                prepared.body,
                prepared.tool_changes,
                prepared.headers,
                &api_key,
                choice,
                cancel,
            )
            .await?;
        if let Some(response) = attempt.response {
            return Ok(ChunkStream::new(response, cancel.clone()));
        }
        // 厂商 400 点名 output_config 是它不认识的字段：去掉它重发一次，按连接记住，预算照发。
        if attempt.status == reqwest::StatusCode::BAD_REQUEST
            && has_output_config
            && transport::refuses_output_config(&attempt.raw)
        {
            if self.learned.learn_output_config_refused(&base_url) {
                crate::request_log::emit(crate::request_log::RequestEvent::OutputConfigRefused(
                    crate::request_log::OutputConfigRefused {
                        provider: effective.provider.clone(),
                        model: effective.model.clone(),
                        base_url: base_url.clone(),
                        status: attempt.status.as_u16(),
                    },
                ));
            }
            let prepared = serialize::request_body_with(
                &effective,
                messages,
                tools,
                tool_update,
                serialize::RequestOptions {
                    max_tokens: Some(limit),
                    validate_pairing,
                    resolution: &resolution,
                    output_config: serialize::OutputConfigPolicy::Omit,
                },
            )?;
            let retry = self
                .post_messages(
                    prepared.body,
                    prepared.tool_changes,
                    prepared.headers,
                    &api_key,
                    choice,
                    cancel,
                )
                .await?;
            return match retry.response {
                Some(response) => Ok(ChunkStream::new(response, cancel.clone())),
                None => Err(transport::provider_error(
                    &retry.raw,
                    Some(retry.status.as_u16()),
                    Some(&retry.headers),
                )),
            };
        }
        // 400 拒绝关掉思考 → 学到 + 本轮立即按最低非关档重发一次。
        // 两个条件同时成立才算：这一发确实在要关思考，且错误说的是关不掉。
        // 2013 只是厂商错误码，值错误（invalid reasoning_effort）也带它，照原文报。
        if attempt.status == reqwest::StatusCode::BAD_REQUEST
            && thinking_disabled
            && transport::refuses_thinking_off(&attempt.raw)
        {
            self.learned
                .learn_thinking_required(&base_url, &effective.model);
            effective.effort = crate::Effort::new(vendors::lowest_non_off_effort(&reasoning));
            let prepared = serialize::request_body_with(
                &effective,
                messages,
                tools,
                tool_update,
                serialize::RequestOptions {
                    max_tokens: Some(limit),
                    validate_pairing,
                    resolution: &resolution,
                    output_config,
                },
            )?;
            let retry = self
                .post_messages(
                    prepared.body,
                    prepared.tool_changes,
                    prepared.headers,
                    &api_key,
                    choice,
                    cancel,
                )
                .await?;
            return match retry.response {
                Some(response) => Ok(ChunkStream::new(response, cancel.clone())),
                None => Err(transport::provider_error(
                    &retry.raw,
                    Some(retry.status.as_u16()),
                    Some(&retry.headers),
                )),
            };
        }
        // 401 拒绝双头 → 各试一次单头（x-api-key 先、Authorization 后），记住通过的。
        if attempt.status == reqwest::StatusCode::UNAUTHORIZED
            && choice == AuthChoice::Both
            && transport::both_auth_refused(401, &attempt.raw)
        {
            let mut last = (attempt.raw, attempt.headers, 401_u16);
            for only in [AuthChoice::XApiKey, AuthChoice::Authorization] {
                let prepared = serialize::request_body_with(
                    &effective,
                    messages,
                    tools,
                    tool_update,
                    serialize::RequestOptions {
                        max_tokens: Some(limit),
                        validate_pairing,
                        resolution: &resolution,
                        output_config,
                    },
                )?;
                let retry = self
                    .post_messages(
                        prepared.body,
                        prepared.tool_changes,
                        prepared.headers,
                        &api_key,
                        only,
                        cancel,
                    )
                    .await?;
                if let Some(response) = retry.response {
                    if let Some(name) = only.learned_name() {
                        self.learned.learn_auth_header(&base_url, name);
                        self.credentials.remember_auth_header(name);
                    }
                    return Ok(ChunkStream::new(response, cancel.clone()));
                }
                if retry.status != reqwest::StatusCode::UNAUTHORIZED
                    && retry.status != reqwest::StatusCode::FORBIDDEN
                {
                    return Err(transport::provider_error(
                        &retry.raw,
                        Some(retry.status.as_u16()),
                        Some(&retry.headers),
                    ));
                }
                last = (retry.raw, retry.headers, retry.status.as_u16());
            }
            return Err(transport::provider_error(
                &last.0,
                Some(last.2),
                Some(&last.1),
            ));
        }
        Err(transport::provider_error(
            &attempt.raw,
            Some(attempt.status.as_u16()),
            Some(&attempt.headers),
        ))
    }

    /// 这条路由支持的对话中途工具更新模式：先看连接配置（选择时按模型信息解析），
    /// 再看目录写死的那条（deepseek-flash = addition-only）。运行时换模型按新模型名重查。
    fn route_tool_update(&self, model: &str) -> Option<ToolUpdate> {
        if model == self.config.model
            && let Some(update) = self.config.tool_update
        {
            return Some(update);
        }
        crate::catalog::declared_tool_update(&self.config.provider, model)
    }

    /// 本次请求该带哪些鉴权头（学到的内存优先，其次连接上记住的，默认两个都发）。
    fn auth_choice(&self, base_url: &str) -> AuthChoice {
        if let Some(header) = self.learned.auth_header(base_url) {
            return AuthChoice::from_learned(&header);
        }
        match self.credentials.auth_header() {
            Some(header) => AuthChoice::from_learned(&header),
            None => AuthChoice::Both,
        }
    }

    /// 发一次 Messages 请求。成功返回响应；失败返回状态/头/错误体（重发判定用）。
    async fn post_messages(
        &self,
        body: Vec<u8>,
        tool_changes: bool,
        variant_headers: std::collections::BTreeMap<String, String>,
        api_key: &str,
        choice: AuthChoice,
        cancel: &CancelToken,
    ) -> Result<Attempt, ModelError> {
        let mut request = self
            .http
            .post(self.url.clone())
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .header("anthropic-version", "2023-06-01");
        if tool_changes {
            request = request.header("anthropic-beta", MESSAGES_TOOL_CHANGES_BETA);
        }
        for (name, value) in &variant_headers {
            // 鉴权和长度头由适配器自己管；档位表只能加其他头。
            if ["authorization", "x-api-key", "content-length", "host"]
                .iter()
                .any(|reserved| name.eq_ignore_ascii_case(reserved))
            {
                continue;
            }
            request = request.header(name.as_str(), value.as_str());
        }
        let request = match choice {
            AuthChoice::Both => request
                .header("x-api-key", api_key)
                .header("authorization", format!("Bearer {api_key}")),
            AuthChoice::XApiKey => request.header("x-api-key", api_key),
            AuthChoice::Authorization => {
                request.header("authorization", format!("Bearer {api_key}"))
            }
        };
        let request = request.body(body);
        let response = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(aborted("DeepSeek Messages 请求被取消")),
            response = request.send() => response.map_err(transport::transport_error)?,
        };
        if cancel.is_cancelled() {
            return Err(aborted("DeepSeek Messages 请求被取消"));
        }
        let status = response.status();
        if status.is_success() {
            return Ok(Attempt {
                status,
                headers: reqwest::header::HeaderMap::new(),
                raw: serde_json::Value::Null,
                response: Some(response),
            });
        }
        let headers = response.headers().clone();
        // 错误体读取也接取消：极端慢的错误体不能让 Ctrl-C 挂住。
        let text = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err(aborted("DeepSeek Messages 请求被取消"));
            }
            text = response.text() => text.unwrap_or_default(),
        };
        let raw = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
        Ok(Attempt {
            status,
            headers,
            raw,
            response: None,
        })
    }
}

/// 一次出站尝试。成功时 response 留给 ChunkStream；失败时带状态/头/错误体（重发判定用）。
struct Attempt {
    status: reqwest::StatusCode,
    headers: reqwest::header::HeaderMap,
    raw: serde_json::Value,
    response: Option<reqwest::Response>,
}

/// 取消造成的错误（调用方按「取消」收尾，不当作 turn error）。
fn aborted(message: &str) -> ModelError {
    ModelError::new(ErrorCode::Aborted, message.to_owned())
}

/// 把 base URL 规范化成 Messages 端点：`.../anthropic` -> `.../anthropic/v1/messages`。
fn messages_url(base_url: &str) -> Result<reqwest::Url, ModelError> {
    let trimmed = base_url.trim_end_matches('/');
    let root = if trimmed.ends_with("/v1") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/v1")
    };
    reqwest::Url::parse(&format!("{root}/messages")).map_err(|error| {
        ModelError::new(
            ErrorCode::InvalidRequest,
            format!("DeepSeek base URL 非法: {error}"),
        )
    })
}

/// 一次请求的流式响应，按块吐出 provider 无关事件。
pub struct ChunkStream {
    response: reqwest::Response,
    parser: SseParser,
    translator: Translator,
    pending: VecDeque<StreamChunk>,
    /// 翻译时出错但还有已排队的 chunk：先把 chunk 吐完，再报这个错。
    pending_error: Option<ModelError>,
    done: bool,
    cancel: CancelToken,
}

impl ChunkStream {
    fn new(response: reqwest::Response, cancel: CancelToken) -> Self {
        Self {
            response,
            parser: SseParser::default(),
            translator: Translator::new(),
            pending: VecDeque::new(),
            pending_error: None,
            done: false,
            cancel,
        }
    }

    /// 取下一个流事件；流正常结束时返回 `None`。
    pub async fn next(&mut self) -> Option<Result<StreamChunk, ModelError>> {
        loop {
            if let Some(chunk) = self.pending.pop_front() {
                return Some(Ok(chunk));
            }
            if let Some(error) = self.pending_error.take() {
                self.done = true;
                return Some(Err(error));
            }
            if self.done {
                return None;
            }
            if let Err(error) = self.pump_frames() {
                if let Some(chunk) = self.pending.pop_front() {
                    self.pending_error = Some(error);
                    return Some(Ok(chunk));
                }
                self.done = true;
                return Some(Err(error));
            }
            if let Some(chunk) = self.pending.pop_front() {
                return Some(Ok(chunk));
            }
            if self.done {
                return None;
            }
            let cancel = self.cancel.clone();
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.done = true;
                    return Some(Err(aborted("DeepSeek Messages 请求被取消")));
                }
                result = tokio::time::timeout(STREAM_IDLE_TIMEOUT, self.response.chunk()) => {
                    match result {
                        Err(_) => {
                            self.done = true;
                            return Some(Err(ModelError::new(
                                ErrorCode::Timeout,
                                "DeepSeek Messages 流空闲超时（300 秒）",
                            )));
                        }
                        Ok(Err(error)) => {
                            self.done = true;
                            return Some(Err(transport::transport_error(error)));
                        }
                        Ok(Ok(Some(bytes))) => self.parser.push(&bytes),
                        Ok(Ok(None)) => {
                            self.done = true;
                            if !self.translator.is_finished() {
                                return Some(Err(ModelError::new(
                                    ErrorCode::StreamClosed,
                                    "DeepSeek Messages 在 message_stop 之前关闭了流",
                                )));
                            }
                            return None;
                        }
                    }
                }
            }
        }
    }

    fn pump_frames(&mut self) -> Result<(), ModelError> {
        loop {
            let Some(frame) = self.parser.next_frame()? else {
                return Ok(());
            };
            let Some(data) = sse::frame_data(&frame)? else {
                continue;
            };
            let event: serde_json::Value = serde_json::from_str(&data).map_err(|_| {
                ModelError::new(
                    ErrorCode::MalformedResponse,
                    "DeepSeek Messages 的 SSE 事件不是合法 JSON",
                )
            })?;
            let chunks = self.translator.push(event)?;
            self.pending.extend(chunks);
            // 用量帧先留在 pending 里，错误等调用方读完这一帧再报（见 translate.rs 的
            // 零内容块/有用量分支）。
            if let Some(error) = self.translator.take_deferred_error() {
                return Err(error);
            }
            if self.translator.is_finished() {
                self.done = true;
                return Ok(());
            }
        }
    }
}

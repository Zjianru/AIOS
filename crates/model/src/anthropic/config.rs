//! Anthropic Messages 适配器的连接默认值。

use crate::{Effort, ToolUpdate};

/// 默认 Messages 端点（spec 实现决定）。
pub const DEFAULT_BASE_URL: &str = "https://api.deepseek.com/anthropic";

/// 默认单次请求输出上限（spec 实现决定）。
pub const DEFAULT_MAX_TOKENS: u32 = 256_000;
/// 默认上下文窗口：模型目录/覆盖都取不到时按 200k（D219）；测试可覆盖。
pub const DEFAULT_CONTEXT_WINDOW: u64 = crate::resolve::DEFAULT_CONTEXT_WINDOW;

/// 流读取的空闲超时（spec 实现决定：300 秒）。
pub(crate) const STREAM_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// Anthropic Messages 适配器的连接与默认值。
#[derive(Debug, Clone)]
pub struct DeepSeekConfig {
    /// 厂商路由 id（目录 provider id）：内置提供方用连接里的 preset，自定义地址按 endpoint 推断。
    /// 日志里的 assistant/message、llm/retry 和压缩策略按它匹配。
    pub provider: String,
    /// Messages 协议的根地址；请求发往 `<base_url>/v1/messages`。
    pub base_url: String,
    /// 模型 id。
    pub model: String,
    /// 单次请求输出上限。
    pub max_tokens: u32,
    /// 模型上下文窗口（token）；压缩阈值用（T005.8a）。AIOS 的模型表只有这一处容量来源。
    pub context_window: u64,
    /// 推理强度。
    pub effort: Effort,
    /// 这条路由声明支持的对话中途工具更新模式（模型信息里的 `tool_update`）；
    /// None = 没声明，按 T014.2 的全量表发。运行时换模型时按目录再查一次。
    pub tool_update: Option<ToolUpdate>,
    /// 当前模型能不能看图（用户覆盖 > 目录；装配时解析后传入）。
    pub supports_images: bool,
}

impl Default for DeepSeekConfig {
    fn default() -> Self {
        Self {
            provider: "deepseek".to_owned(),
            base_url: DEFAULT_BASE_URL.to_owned(),
            model: "deepseek-flash".to_owned(),
            max_tokens: DEFAULT_MAX_TOKENS,
            context_window: DEFAULT_CONTEXT_WINDOW,
            effort: Effort::new("high"),
            tool_update: None,
            supports_images: false,
        }
    }
}

//! settings.json 里的看图设置（只新增 optional 字段；旧文件按空链/关读）。

use serde::{Deserialize, Serialize};

/// 看图每条的缺省档：不填就是它。输出上限不超过 2048 时不发思考，所以缺省实际不思考。
pub const DEFAULT_VISION_EFFORT: &str = "low";
/// 看图每条的缺省输出上限（token）。填这个值按「没改」存，来源仍是缺省值。
pub const DEFAULT_VISION_MAX_TOKENS: u64 = 1024;

/// 设置里的一个看图后端：连接 id + 模型 id，顺序即尝试顺序。
///
/// 档和输出上限按条存；None = 缺省（low / 1024）。旧文件没有这两个键照读。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisionModelRef {
    pub connection: String,
    pub model: String,
    /// 这一条看图时发的思考档；None = 缺省 low。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// 这一条看图请求的输出上限；None = 缺省 1024。
    #[serde(default, rename = "maxTokens", skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
}

impl VisionModelRef {
    /// 新建一条链：档和输出上限都按缺省。
    pub fn new(connection: String, model: String) -> Self {
        Self {
            connection,
            model,
            effort: None,
            max_tokens: None,
        }
    }

    /// 这次描述实际发的档。
    pub fn effort_or_default(&self) -> &str {
        self.effort.as_deref().unwrap_or(DEFAULT_VISION_EFFORT)
    }

    /// 这次描述实际的输出上限。
    pub fn max_tokens_or_default(&self) -> u64 {
        self.max_tokens.unwrap_or(DEFAULT_VISION_MAX_TOKENS)
    }
}

/// 看图设置；空链表合法，screen_capture 默认关。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisionSettings {
    #[serde(default)]
    pub models: Vec<VisionModelRef>,
    #[serde(default, rename = "screenCapture")]
    pub screen_capture: bool,
}

//! 适配器实例共享的「学到的东西」：关不掉思考、被拒的 output_config、通过的鉴权头。
//!
//! 拒收按连接（base_url）记；重启后再学一次（进程内事实，和鉴权头同形）。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

/// 鉴权头取值；与 `ConnectionInfo.auth_header` 的约定一致。
pub(crate) const AUTH_X_API_KEY: &str = "x-api-key";
pub(crate) const AUTH_AUTHORIZATION: &str = "authorization";

/// 一次请求带哪些鉴权头（Magpie `provider.AuthHeader`：默认两个都发）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AuthChoice {
    Both,
    XApiKey,
    Authorization,
}

impl AuthChoice {
    pub(crate) fn from_learned(header: &str) -> Self {
        match header {
            AUTH_AUTHORIZATION => Self::Authorization,
            AUTH_X_API_KEY => Self::XApiKey,
            _ => Self::Both,
        }
    }

    pub(crate) fn learned_name(self) -> Option<&'static str> {
        match self {
            Self::Both => None,
            Self::XApiKey => Some(AUTH_X_API_KEY),
            Self::Authorization => Some(AUTH_AUTHORIZATION),
        }
    }
}

/// 适配器实例共享的「学到的东西」。
#[derive(Debug, Default)]
pub(crate) struct Learned {
    /// (连接 base_url, 模型)：厂商拒绝关掉思考 / 要求必须思考。
    thinking_required: Mutex<BTreeSet<(String, String)>>,
    /// 连接 base_url：厂商 400 点名 output_config 不受支持。
    output_config_refused: Mutex<BTreeSet<String>>,
    /// 连接 base_url：只发某一个鉴权头（学到的）。
    auth_header: Mutex<BTreeMap<String, String>>,
}

impl Learned {
    pub(crate) fn thinking_required(&self, base_url: &str, model: &str) -> bool {
        self.thinking_required
            .lock()
            .map(|set| set.contains(&(base_url.to_owned(), model.to_owned())))
            .unwrap_or(false)
    }

    pub(crate) fn learn_thinking_required(&self, base_url: &str, model: &str) {
        if let Ok(mut set) = self.thinking_required.lock() {
            set.insert((base_url.to_owned(), model.to_owned()));
        }
    }

    pub(crate) fn output_config_refused(&self, base_url: &str) -> bool {
        self.output_config_refused
            .lock()
            .map(|set| set.contains(base_url))
            .unwrap_or(false)
    }

    /// 第一次学到时返回 true（只记一条运维日志）。
    pub(crate) fn learn_output_config_refused(&self, base_url: &str) -> bool {
        self.output_config_refused
            .lock()
            .map(|mut set| set.insert(base_url.to_owned()))
            .unwrap_or(false)
    }

    pub(crate) fn auth_header(&self, base_url: &str) -> Option<String> {
        self.auth_header
            .lock()
            .ok()
            .and_then(|headers| headers.get(base_url).cloned())
    }

    pub(crate) fn learn_auth_header(&self, base_url: &str, header: &str) {
        if let Ok(mut headers) = self.auth_header.lock() {
            headers.insert(base_url.to_owned(), header.to_owned());
        }
    }
}

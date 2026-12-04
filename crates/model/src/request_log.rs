//! 出站请求的运维事实。适配器不直接写日志文件：产品装配处装一个 sink，
//! 测试装一个收集器。目前只有「厂商 400 点名 output_config」这一件。

use std::sync::{Arc, LazyLock, RwLock};

/// 一次被厂商点名的拒收。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputConfigRefused {
    pub provider: String,
    pub model: String,
    pub base_url: String,
    pub status: u16,
}

/// 适配器发出的请求事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestEvent {
    OutputConfigRefused(OutputConfigRefused),
}

/// 运维日志 sink；由进程装配处安装。
pub type RequestLogSink = Arc<dyn Fn(RequestEvent) + Send + Sync>;

static LOG_SINK: LazyLock<RwLock<Option<RequestLogSink>>> = LazyLock::new(|| RwLock::new(None));

/// 安装/清空 sink；测试结束时清空，避免跨测试串事实。
pub fn set_log_sink(sink: Option<RequestLogSink>) {
    if let Ok(mut current) = LOG_SINK.write() {
        *current = sink;
    }
}

/// 适配器内部发事件；没有 sink 时静默丢弃（产品没装日志时请求照常）。
pub(crate) fn emit(event: RequestEvent) {
    let sink = LOG_SINK.read().ok().and_then(|current| current.clone());
    if let Some(sink) = sink {
        sink(event);
    }
}

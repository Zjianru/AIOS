//! 模型请求的运维日志：把适配器事件落成一条 ops 记录。

use std::sync::Arc;

use model::request_log::{OutputConfigRefused, RequestEvent};
use serde_json::json;

/// 装进进程；产品在 serve 启动时调一次。
pub fn install(monitor: &monitor::Monitor) {
    let monitor = monitor.clone();
    model::request_log::set_log_sink(Some(Arc::new(move |event| {
        record(&monitor, event);
    })));
}

fn record(monitor: &monitor::Monitor, event: RequestEvent) {
    match event {
        RequestEvent::OutputConfigRefused(refusal) => {
            record_output_config_refused(monitor, &refusal);
        }
    }
}

fn record_output_config_refused(monitor: &monitor::Monitor, refusal: &OutputConfigRefused) {
    let mut record = monitor::Record::ops(
        "aios.model.request.refused",
        monitor::Severity::Warn,
        json!({
            "cause": "厂商 400 点名 output_config 不是它认识的字段",
            "result": "去掉它重发一次；这个连接以后不再发，预算照发"
        }),
    );
    record
        .attributes
        .insert("aios.model.provider".to_owned(), json!(refusal.provider));
    record
        .attributes
        .insert("aios.model.model".to_owned(), json!(refusal.model));
    record
        .attributes
        .insert("aios.model.field".to_owned(), json!("output_config"));
    record
        .attributes
        .insert("http.status".to_owned(), json!(refusal.status));
    monitor.record(record);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_refusal_writes_one_ops_record() {
        let dir = tempfile::tempdir().expect("tempdir");
        let monitor = monitor::Monitor::open(dir.path()).expect("monitor");
        let path = monitor.path();
        record_output_config_refused(
            &monitor,
            &OutputConfigRefused {
                provider: "minimax".to_owned(),
                model: "MiniMax-M4".to_owned(),
                base_url: "https://api.minimax.cn/anthropic".to_owned(),
                status: 400,
            },
        );
        monitor.shutdown();
        let text = std::fs::read_to_string(&path).expect("ops log");
        let hits = text
            .lines()
            .filter(|line| line.contains("aios.model.request.refused"))
            .count();
        assert_eq!(hits, 1, "{text}");
        assert!(text.contains("\"output_config\""), "{text}");
        assert!(text.contains("\"MiniMax-M4\""), "{text}");
    }
}

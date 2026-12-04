//! 模型请求的运维日志：把适配器事件落成一条 ops 记录。

use std::path::Path;
use std::sync::Arc;

use model::request_log::{OutputConfigRefused, RequestEvent};
use serde_json::{Value, json};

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
        .insert("aios.model.base_url".to_owned(), json!(refusal.base_url));
    record
        .attributes
        .insert("http.status".to_owned(), json!(refusal.status));
    monitor.record(record);
}

/// 这个连接在运维日志里的拒收记录（厂商 400 点名 output_config）。
///
/// 按连接地址认，不按 provider 名字认：同一家可以有多条连接。冷日志已经压成
/// .jsonl.zst 的不在这里读，只读当天的明文 JSONL；找不到目录就是没有记录。
pub(crate) fn refusals_for(data_dir: &Path, endpoint: &str) -> Vec<Value> {
    let dir = data_dir.join("monitor");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let endpoint = endpoint.trim_end_matches('/');
    let mut rows = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let Some(attributes) = value.get("attributes").and_then(Value::as_object) else {
                continue;
            };
            if attributes.get("telemetry.op").and_then(Value::as_str)
                != Some("aios.model.request.refused")
            {
                continue;
            }
            let base_url = attributes
                .get("aios.model.base_url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim_end_matches('/');
            if base_url != endpoint {
                continue;
            }
            let body = value.get("body").cloned().unwrap_or(Value::Null);
            rows.push(json!({
                "time": value.get("time").cloned().unwrap_or(Value::Null),
                "model": attributes.get("aios.model.model").cloned().unwrap_or(Value::Null),
                "field": attributes.get("aios.model.field").cloned().unwrap_or(Value::Null),
                "status": attributes.get("http.status").cloned().unwrap_or(Value::Null),
                "cause": body.get("cause").cloned().unwrap_or(Value::Null),
                "result": body.get("result").cloned().unwrap_or(Value::Null),
            }));
        }
    }
    rows.sort_by_key(|row| row.get("time").and_then(Value::as_u64).unwrap_or(0));
    rows.reverse();
    rows.truncate(20);
    rows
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

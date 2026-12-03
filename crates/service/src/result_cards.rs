//! 写任务的结果卡：改动清单和固定文字。
//!
//! 清单取任务所有 Attempt 里 write、edit、apply_patch 成功结果的 `meta.diffs[].path`，
//! 去重后相对 cwd 显示；只读调查任务没有清单。

use std::collections::HashSet;
use std::path::{Component, Path};

use model::{ContentBlock, MessageSource};
use serde_json::Value;
use session::{Event, EventKind};
use tasks::Task;

/// 写类工具的名字（ThinAgent 只开 write/edit；apply_patch 留给日志里已有的结果）。
const WRITE_TOOLS: [&str; 4] = ["write", "edit", "apply_patch", "office_create"];

/// relay 的 request id 前缀（`task-report:<taskId>:<reportId>`）。
const TASK_REPORT_PREFIX: &str = "task-report:";

/// 一张结果卡的 id（relay 的 request id）拆成任务和报告。
pub(crate) fn parse_relay_id(call_id: &str) -> Option<(&str, &str)> {
    let rest = call_id.strip_prefix(TASK_REPORT_PREFIX)?;
    let (task_id, report_id) = rest.split_once(':')?;
    if task_id.is_empty() || report_id.is_empty() {
        return None;
    }
    Some((task_id, report_id))
}

/// 从 Kind 的日志里认这张结果卡：relay 的 request id 和任务 id 都对得上才算。
pub(crate) fn relay_card(events: &[Event], call_id: &str, task_id: &str) -> Option<Value> {
    events.iter().find_map(|event| {
        let EventKind::UserMessage { message, .. } = &event.kind else {
            return None;
        };
        let MessageSource::User {
            rpc_id: Some(rpc_id),
        } = &message.source
        else {
            return None;
        };
        if rpc_id != call_id {
            return None;
        }
        let text: String = message
            .content
            .iter()
            .filter_map(ContentBlock::as_text)
            .collect();
        let body: Value = serde_json::from_str(&text).ok()?;
        if body["kind"] != "task_report" || body["task"]["id"] != task_id {
            return None;
        }
        Some(body)
    })
}

/// 从一次 Attempt 的日志里取改动路径：写类工具的成功结果才要，diffs 里每个 path 算一个。
pub(crate) fn changed_paths(events: &[Event], cwd: &Path) -> Vec<String> {
    let mut write_calls = HashSet::new();
    let mut seen = HashSet::new();
    let mut changed = Vec::new();
    for event in events {
        match &event.kind {
            EventKind::ToolCall { call_id, name, .. } if WRITE_TOOLS.contains(&name.as_str()) => {
                write_calls.insert(call_id.as_str());
            }
            EventKind::ToolResult {
                message,
                error,
                meta,
                ..
            } => {
                let Some(call_id) = message.tool_call_id.as_deref() else {
                    continue;
                };
                if !write_calls.contains(call_id) {
                    continue;
                }
                if error.is_some() || message.is_error == Some(true) {
                    continue;
                }
                let Some(diffs) = meta
                    .as_ref()
                    .and_then(|meta| meta.get("diffs"))
                    .and_then(Value::as_array)
                else {
                    continue;
                };
                for diff in diffs {
                    let Some(path) = diff.get("path").and_then(Value::as_str) else {
                        continue;
                    };
                    let display = display_path(cwd, Path::new(path));
                    if seen.insert(display.clone()) {
                        changed.push(display);
                    }
                }
            }
            _ => {}
        }
    }
    changed
}

/// 一次 Attempt 里 office_create 的结构化出图事实：展示路径 → 页数/看没看过。
///
/// 只看成功回执（`meta.visualPages` 是程序写的）；「看没看过」仍只有回执正文能区分
/// 「出了图且模型看过」和「图在附件里但看不了」。键和 changed 同口径（相对 cwd），
/// 结果卡按交付文件路径直接查。
pub(crate) fn visual_receipts(events: &[Event], cwd: &Path) -> Value {
    let mut visuals = serde_json::Map::new();
    for event in events {
        let EventKind::ToolResult {
            message,
            error,
            meta,
            ..
        } = &event.kind
        else {
            continue;
        };
        if error.is_some() || message.is_error == Some(true) {
            continue;
        }
        let Some(meta) = meta.as_ref() else {
            continue;
        };
        let Some(pages) = meta.get("visualPages").and_then(Value::as_u64) else {
            continue;
        };
        if pages == 0 {
            continue;
        }
        let output: String = message
            .content
            .iter()
            .filter_map(ContentBlock::as_text)
            .collect();
        let viewed = output.contains("出图看过");
        let Some(diffs) = meta.get("diffs").and_then(Value::as_array) else {
            continue;
        };
        for diff in diffs {
            let Some(path) = diff.get("path").and_then(Value::as_str) else {
                continue;
            };
            let display = display_path(cwd, Path::new(path));
            visuals.insert(
                display,
                serde_json::json!({ "pages": pages, "viewed": viewed }),
            );
        }
    }
    Value::Object(visuals)
}

/// 写入范围在卡上的显示：相对任务 cwd；不在 cwd 里时用原路径。
pub(crate) fn write_scope_display(task: &Task) -> Option<String> {
    task.write_scope
        .as_deref()
        .map(|scope| display_path(&task.cwd, scope))
}

/// 会话内的展示路径：cwd 相对、/ 分隔；不在 cwd 内时用原路径（照 tools 的 display_path）。
fn display_path(cwd: &Path, path: &Path) -> String {
    match path.strip_prefix(cwd) {
        Ok(relative) => {
            let parts: Vec<String> = relative
                .components()
                .filter_map(|component| match component {
                    Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect();
            if parts.is_empty() {
                ".".to_owned()
            } else {
                parts.join("/")
            }
        }
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

#[cfg(test)]
mod office_deliverable_tests {
    use super::*;
    use session::Event;

    /// office_create 也算写类工具：成功结果的 meta.diffs 进改动清单（changed_count 的同源）。
    #[test]
    fn office_create_meta_diffs_are_changed_files() {
        let events = vec![
            Event::new(
                1,
                0,
                EventKind::ToolCall {
                    turn: 1,
                    step: 1,
                    call_id: "call-office".to_owned(),
                    name: "office_create".to_owned(),
                    arguments: "{}".to_owned(),
                },
            ),
            Event::new(
                2,
                0,
                EventKind::ToolResult {
                    turn: 1,
                    step: 1,
                    message: model::Message::tool_result("call-office", "已生成", false),
                    error: None,
                    meta: Some(serde_json::json!({
                        "diffs": [{ "path": "/tmp/data/library/office/task-1/水果表.xlsx" }]
                    })),
                },
            ),
        ];
        let changed = changed_paths(&events, Path::new("/tmp/work"));
        assert_eq!(changed, vec!["/tmp/data/library/office/task-1/水果表.xlsx"]);
    }
}

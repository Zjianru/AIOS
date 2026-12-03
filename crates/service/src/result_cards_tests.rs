//! 结果卡改动清单：只认成功写类工具结果里的 diffs，去重、相对 cwd。

use std::path::Path;

use serde_json::json;
use session::{Event, EventKind, ToolError};

use crate::result_cards::{changed_paths, visual_receipts};

fn call(seq: u64, call_id: &str, name: &str) -> Event {
    Event::new(
        seq,
        0,
        EventKind::ToolCall {
            turn: 1,
            step: 1,
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            arguments: "{}".to_owned(),
        },
    )
}

fn result(seq: u64, call_id: &str, diffs: &[(&str, &str)], failed: bool) -> Event {
    let diffs: Vec<serde_json::Value> = diffs
        .iter()
        .map(|(path, text)| json!({"path": path, "oldText": null, "newText": text}))
        .collect();
    let message = model::Message::with_source(
        model::MessageId::generate(),
        model::Role::Tool,
        Vec::new(),
        model::MessageSource::Tool {
            call_id: call_id.to_owned(),
        },
    )
    .with_origin(model::MessageOrigin::program("direct"));
    let message = model::Message {
        tool_call_id: Some(call_id.to_owned()),
        is_error: failed.then_some(true),
        ..message
    };
    Event::new(
        seq,
        0,
        EventKind::ToolResult {
            turn: 1,
            step: 1,
            message,
            error: failed.then(|| ToolError {
                name: "HarnessError".to_owned(),
                code: "WRITE_OUT_OF_SCOPE".to_owned(),
            }),
            meta: Some(json!({"diffs": diffs})),
        },
    )
}

fn office_result(
    seq: u64,
    call_id: &str,
    path: &str,
    output: &str,
    pages: u64,
    viewed: bool,
    failed: bool,
) -> Event {
    let message = model::Message::with_source(
        model::MessageId::generate(),
        model::Role::Tool,
        vec![model::ContentBlock::text(output)],
        model::MessageSource::Tool {
            call_id: call_id.to_owned(),
        },
    )
    .with_origin(model::MessageOrigin::program("direct"));
    let message = model::Message {
        tool_call_id: Some(call_id.to_owned()),
        is_error: failed.then_some(true),
        ..message
    };
    Event::new(
        seq,
        0,
        EventKind::ToolResult {
            turn: 1,
            step: 1,
            message,
            error: failed.then(|| ToolError {
                name: "HarnessError".to_owned(),
                code: "OFFICE_VISUAL_UNREADABLE".to_owned(),
            }),
            meta: Some(json!({
                "visualPages": pages,
                "visualViewed": viewed,
                "diffs": [{"path": path, "oldText": null, "newText": "new"}],
            })),
        },
    )
}

/// 出图事实只认成功回执里的结构化字段：页数和看没看过都不解析正文；键和改动清单同一口径。
#[test]
fn visual_receipts_carry_pages_and_viewed_for_deliverable_paths() {
    let cwd = Path::new("/work");
    let events = vec![
        office_result(
            1,
            "c1",
            "/work/水果表.xlsx",
            "已生成并出图看过 3 页",
            3,
            true,
            false,
        ),
        office_result(
            2,
            "c2",
            "/work/旧表.xlsx",
            "出图 3 页，看不了图",
            3,
            false,
            false,
        ),
        office_result(3, "c3", "/work/失败.xlsx", "出图看过", 2, true, true),
        office_result(4, "c4", "/work/没出图.xlsx", "没出图", 0, false, false),
        office_result(
            5,
            "c5",
            "/work/文案.xlsx",
            "已生成 · 出图看过 5 页",
            4,
            false,
            false,
        ),
    ];

    let visuals = visual_receipts(&events, cwd);
    assert_eq!(visuals["水果表.xlsx"], json!({"pages": 3, "viewed": true}));
    assert_eq!(visuals["旧表.xlsx"], json!({"pages": 3, "viewed": false}));
    assert_eq!(
        visuals["文案.xlsx"],
        json!({"pages": 4, "viewed": false}),
        "正文写「出图看过」也不算，只认 meta.visualViewed"
    );
    assert_eq!(visuals.get("失败.xlsx"), None, "失败回执不算");
    assert_eq!(visuals.get("没出图.xlsx"), None, "0 页不算");
}

/// 成功写类工具的 diffs 才算；同一个文件多次写只留一条；cwd 外的保留绝对路径。
#[test]
fn changed_paths_takes_successful_write_diffs_once_relative_to_cwd() {
    let cwd = Path::new("/work");
    let events = vec![
        call(1, "c1", "write"),
        result(2, "c1", &[("/work/a.py", "one")], false),
        call(3, "c2", "apply_patch"),
        result(
            4,
            "c2",
            &[
                ("/work/b.py", "b"),
                ("/work/a.py", "two"),
                ("/elsewhere/c.py", "c"),
            ],
            false,
        ),
        call(5, "c3", "edit"),
        result(6, "c3", &[("/work/d.py", "d")], true),
        call(7, "c4", "read"),
        result(8, "c4", &[("/work/e.py", "e")], false),
    ];

    assert_eq!(
        changed_paths(&events, cwd),
        vec!["a.py", "b.py", "/elsewhere/c.py"],
        "只认成功写的 diffs，去重后相对 cwd"
    );
}

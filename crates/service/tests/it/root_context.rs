//! 根会话重开：上下文占用从日志里最近一次请求恢复；旧日志没有逐项时只回八块总数。
//!
//! 这里直接往真实临时 data-dir 的会话日志追加 assistant/message，再走生产启动路径
//! 打开根会话，检查 install 之后的 ContextUsage，而不是另起一个只给测试用的装配。

use std::path::Path;

use model::{DeepSeekConfig, Usage};
use service::{
    ContextBlockItemView, ContextBlockView, ContextBlocksView, RootHost, RootSessionOptions,
};
use session::{
    ContextBlock, ContextBlockItem, ContextBlocks, ContextParts, EventKind, SessionId,
    SessionStore, ShadowedRange,
};
use tempfile::tempdir;

fn state_options(data_dir: &Path) -> RootSessionOptions {
    let mut options = crate::common::options(data_dir);
    options.model = DeepSeekConfig::default();
    options.identity = None;
    options
}

async fn open_host(data_dir: &Path) -> RootHost {
    RootHost::open(state_options(data_dir), 1_000).await
}

fn root_session_id(data_dir: &Path) -> SessionId {
    let bytes = std::fs::read(data_dir.join(service::ROOT_STATE_FILE)).expect("根状态文件");
    let record: serde_json::Value = serde_json::from_slice(&bytes).expect("根状态 JSON");
    let id = record["sessionId"].as_str().expect("根状态里的会话 id");
    SessionId::parse(id).expect("会话 id")
}

/// 追加一条带 contextParts 的回答，模拟上一次真实请求留下的日志事实。
fn append_logged_request(data_dir: &Path, usage: Usage, parts: ContextParts) {
    let id = root_session_id(data_dir);
    let mut store = SessionStore::open(data_dir, &id).expect("写打开根会话");
    store
        .append(&[EventKind::AssistantMessage {
            turn: 1,
            step: 0,
            message: model::Message::assistant(
                vec![model::ContentBlock::text("上一次回答")],
                "deepseek",
                "deepseek-flash",
            ),
            stream: Vec::new(),
            usage: Some(usage),
            interrupted: None,
            effort: None,
            effort_wanted: None,
            request_at: None,
            context_parts: Some(parts),
        }])
        .expect("追加带上下文事实的回答");
}

/// 追加一次成功的压缩：summary 带压缩后上下文，end 无错；重开要从它恢复。
fn append_logged_compaction(
    data_dir: &Path,
    compaction_id: &str,
    parts: ContextParts,
    error: Option<&str>,
) {
    let id = root_session_id(data_dir);
    let mut store = SessionStore::open(data_dir, &id).expect("写打开根会话");
    store
        .append(&[
            EventKind::CompactionSummary {
                compaction_id: compaction_id.to_owned(),
                source_command_id: None,
                summary: vec![model::ContentBlock::text("摘要")],
                raw_output: vec![model::ContentBlock::text("摘要")],
                llm_stream_call: true,
                shadowed_range: ShadowedRange { start: 1, end: 1 },
                shadowed_seqs: vec![1],
                shadowed_token_count: 10,
                provider: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                connection: None,
                max_tokens: None,
                usage: None,
                context: Some(parts),
            },
            EventKind::CompactionEnd {
                compaction_id: compaction_id.to_owned(),
                source_command_id: None,
                turn: None,
                error: error.map(str::to_owned),
            },
        ])
        .expect("追加压缩事件");
}

fn section(
    key: &str,
    tokens: u64,
    count: u64,
    note: &str,
    items: &[(&str, u64, Option<&str>)],
) -> ContextBlock {
    ContextBlock {
        key: key.to_owned(),
        tokens,
        count: Some(count),
        note: Some(note.to_owned()),
        items: items
            .iter()
            .map(|(label, tokens, note)| ContextBlockItem {
                label: (*label).to_owned(),
                tokens: Some(*tokens),
                note: note.map(str::to_owned),
            })
            .collect(),
    }
}

fn section_view(
    key: &str,
    tokens: u64,
    count: u64,
    note: &str,
    items: &[(&str, u64, Option<&str>)],
) -> ContextBlockView {
    ContextBlockView {
        key: key.to_owned(),
        tokens,
        count: Some(count),
        note: Some(note.to_owned()),
        items: items
            .iter()
            .map(|(label, tokens, note)| ContextBlockItemView {
                label: (*label).to_owned(),
                tokens: Some(*tokens),
                note: note.map(str::to_owned),
            })
            .collect(),
    }
}

fn logged_sections() -> Vec<ContextBlock> {
    vec![
        section(
            "basic",
            10,
            2,
            "系统提示与规则",
            &[("系统提示", 6, None), ("项目规则", 4, Some("2 份"))],
        ),
        section(
            "capability",
            20,
            3,
            "工具与技能",
            &[("工具定义", 12, None), ("技能目录", 8, Some("2 个"))],
        ),
        section("role", 30, 1, "Kind 角色", &[("角色说明", 30, None)]),
        section(
            "memory",
            40,
            4,
            "记忆 4 条",
            &[
                ("记忆 1", 10, None),
                ("记忆 2", 10, None),
                ("记忆 3", 10, None),
                ("记忆 4", 10, Some("最新")),
            ],
        ),
        section("material", 50, 1, "资料 1 份", &[("报告.pdf", 50, None)]),
        section(
            "annotations",
            60,
            2,
            "批注 2 份",
            &[("批注 a", 30, None), ("批注 b", 30, None)],
        ),
        section(
            "history",
            70,
            5,
            "你与 Kind",
            &[
                ("你说", 20, None),
                ("Kind 回答", 30, None),
                ("时间提示", 20, Some("2 条")),
            ],
        ),
        section(
            "tool_results",
            80,
            6,
            "3 种工具",
            &[
                ("bash", 40, Some("2 次")),
                ("read", 25, Some("3 次")),
                ("其余 1 种", 15, None),
            ],
        ),
    ]
}

fn expected_sections() -> Vec<ContextBlockView> {
    vec![
        section_view(
            "basic",
            10,
            2,
            "系统提示与规则",
            &[("系统提示", 6, None), ("项目规则", 4, Some("2 份"))],
        ),
        section_view(
            "capability",
            20,
            3,
            "工具与技能",
            &[("工具定义", 12, None), ("技能目录", 8, Some("2 个"))],
        ),
        section_view("role", 30, 1, "Kind 角色", &[("角色说明", 30, None)]),
        section_view(
            "memory",
            40,
            4,
            "记忆 4 条",
            &[
                ("记忆 1", 10, None),
                ("记忆 2", 10, None),
                ("记忆 3", 10, None),
                ("记忆 4", 10, Some("最新")),
            ],
        ),
        section_view("material", 50, 1, "资料 1 份", &[("报告.pdf", 50, None)]),
        section_view(
            "annotations",
            60,
            2,
            "批注 2 份",
            &[("批注 a", 30, None), ("批注 b", 30, None)],
        ),
        section_view(
            "history",
            70,
            5,
            "你与 Kind",
            &[
                ("你说", 20, None),
                ("Kind 回答", 30, None),
                ("时间提示", 20, Some("2 条")),
            ],
        ),
        section_view(
            "tool_results",
            80,
            6,
            "3 种工具",
            &[
                ("bash", 40, Some("2 次")),
                ("read", 25, Some("3 次")),
                ("其余 1 种", 15, None),
            ],
        ),
    ]
}

fn logged_blocks() -> ContextBlocks {
    ContextBlocks {
        basic: 10,
        capability: 20,
        role: 30,
        memory: 40,
        material: 50,
        annotations: 60,
        history: 70,
        tool_results: 80,
    }
}

fn expected_blocks() -> ContextBlocksView {
    ContextBlocksView {
        basic: 10,
        capability: 20,
        role: 30,
        memory: 40,
        material: 50,
        annotations: 60,
        history: 70,
        tool_results: 80,
    }
}

#[tokio::test]
async fn reopened_root_restores_logged_context_usage_and_sections() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = open_host(&data).await;
    assert_eq!(host.info().root, service::RootState::Ok);
    drop(host);

    let parts = ContextParts {
        fixed_block: 1,
        tool_definitions: 2,
        task_book_messages: 3,
        model_replies: 4,
        tool_results: 5,
        blocks: Some(logged_blocks()),
        sections: Some(logged_sections()),
        used: Some(382),
        window: Some(1_000_000),
        compact_at: Some(800_000),
        max_output: Some(64_000),
        estimated: Some(360),
    };
    append_logged_request(
        &data,
        Usage {
            input_tokens: Some(321),
            output_tokens: Some(5),
            reasoning_tokens: None,
            cache_read_input_tokens: Some(54),
            cache_creation_input_tokens: Some(7),
        },
        parts,
    );

    let reopened = open_host(&data).await;
    let context = reopened.info().context;
    assert_eq!(context.used, 382, "used 取 input + 缓存读 + 缓存写");
    assert_eq!(context.estimated, Some(360));
    assert_eq!(context.blocks, Some(expected_blocks()));
    assert_eq!(context.sections, Some(expected_sections()));
}

#[tokio::test]
async fn reopened_root_degrades_legacy_context_without_sections() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = open_host(&data).await;
    assert_eq!(host.info().root, service::RootState::Ok);
    drop(host);

    let legacy_blocks = ContextBlocks {
        basic: 3,
        capability: 5,
        role: 0,
        memory: 7,
        material: 11,
        annotations: 0,
        history: 13,
        tool_results: 17,
    };
    let parts = ContextParts {
        blocks: Some(legacy_blocks),
        ..ContextParts::default()
    };
    append_logged_request(
        &data,
        Usage {
            input_tokens: Some(11),
            output_tokens: Some(2),
            reasoning_tokens: None,
            cache_read_input_tokens: None,
            cache_creation_input_tokens: None,
        },
        parts,
    );

    let reopened = open_host(&data).await;
    let context = reopened.info().context;
    assert_eq!(context.used, 11);
    assert_eq!(context.sections, None, "旧日志没有逐项时不能硬造 sections");
    assert_eq!(
        context.estimated,
        Some(56),
        "旧日志没有 estimated 时按八块合计兜底"
    );
    assert_eq!(
        context.blocks,
        Some(ContextBlocksView {
            basic: 3,
            capability: 5,
            role: 0,
            memory: 7,
            material: 11,
            annotations: 0,
            history: 13,
            tool_results: 17,
        })
    );
}

/// 成功压缩后重开，ready 直接用 summary 里的压缩后 context，不等下一次请求。
#[tokio::test]
async fn reopened_root_restores_context_from_successful_compaction() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = open_host(&data).await;
    assert_eq!(host.info().root, service::RootState::Ok);
    drop(host);

    let parts = ContextParts {
        blocks: Some(logged_blocks()),
        sections: Some(logged_sections()),
        used: Some(1_234),
        window: Some(1_000_000),
        compact_at: Some(800_000),
        max_output: Some(64_000),
        estimated: Some(900),
        ..ContextParts::default()
    };
    append_logged_compaction(&data, "c-ok", parts, None);

    let reopened = open_host(&data).await;
    let context = reopened.info().context;
    assert_eq!(context.used, 1_234, "压缩后 used 从 summary.context 恢复");
    assert_eq!(context.estimated, Some(900));
    assert_eq!(context.blocks, Some(expected_blocks()));
    assert_eq!(context.sections, Some(expected_sections()));
}

/// 压缩失败（end 带 error）不能把页面缩到摘要里的数。
#[tokio::test]
async fn reopened_root_ignores_failed_compaction_context() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = open_host(&data).await;
    assert_eq!(host.info().root, service::RootState::Ok);
    drop(host);

    let parts = ContextParts {
        used: Some(1_234),
        window: Some(1_000_000),
        estimated: Some(900),
        ..ContextParts::default()
    };
    append_logged_compaction(&data, "c-failed", parts, Some("history changed"));

    let reopened = open_host(&data).await;
    let context = reopened.info().context;
    assert_eq!(context.used, 0, "失败的压缩不算数");
}

//! trace/GenAI/判断事件：trace 父子树、GenAI/工具/命令字段、AIOS 判断事件。

use model::{Message, ToolSchema, Usage};
use session::{EventKind, LlmFailure, RetryId, RetryMode, SessionStore, ToolError, TurnEndReason};

use crate::common::wire_ledger;

fn read_monitor(data_dir: &std::path::Path) -> Vec<serde_json::Value> {
    let dir = data_dir.join("monitor");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .expect("monitor 目录")
        .map(|entry| entry.expect("目录项").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    files.sort();
    let mut records = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(file).expect("读监控文件");
        for line in text.lines() {
            records.push(serde_json::from_str(line).expect("监控行 JSON"));
        }
    }
    records
}

fn ledger(records: &[serde_json::Value]) -> Vec<&serde_json::Value> {
    records
        .iter()
        .filter(|record| record["channel"] == "ledger")
        .collect()
}

fn ops<'a>(records: &'a [serde_json::Value], op: &str) -> Vec<&'a serde_json::Value> {
    records
        .iter()
        .filter(|record| record["channel"] == "ops" && record["attributes"]["telemetry.op"] == op)
        .collect()
}

fn assistant(turn: u64, step: u64, usage: Option<Usage>, request_at: Option<u64>) -> EventKind {
    EventKind::AssistantMessage {
        turn,
        step,
        message: Message::assistant(
            vec![model::ContentBlock::text("好")],
            "minimax",
            "MiniMax-M2",
        ),
        stream: Vec::new(),
        usage,
        interrupted: None,
        effort: Some("high".to_owned()),
        effort_wanted: Some("high".to_owned()),
        request_at,
        context_parts: None,
    }
}

fn tool_call(call_id: &str, name: &str, arguments: serde_json::Value) -> EventKind {
    EventKind::ToolCall {
        turn: 1,
        step: 1,
        call_id: call_id.to_owned(),
        name: name.to_owned(),
        arguments: arguments.to_string(),
    }
}

fn tool_result(call_id: &str, text: &str, error: Option<ToolError>) -> EventKind {
    EventKind::ToolResult {
        turn: 1,
        step: 1,
        message: Message::tool_result(call_id, text, error.is_some()),
        error,
        meta: None,
    }
}

fn schema(name: &str) -> ToolSchema {
    ToolSchema {
        name: name.to_owned(),
        description: format!("{name} 的说明"),
        parameters: serde_json::json!({"type": "object"}),
        defer_loading: false,
    }
}

fn catalog_entry(name: &str) -> model::SkillCatalogEntry {
    model::SkillCatalogEntry {
        name: name.to_owned(),
        description: format!("{name} 的说明"),
    }
}

fn kind_session(data_dir: &std::path::Path, cwd: &std::path::Path) -> (SessionStore, String) {
    let store = SessionStore::create(data_dir, cwd).expect("建会话");
    let id = store.id().as_str().to_owned();
    (store, id)
}

#[test]
fn kind_turn_trace_tree_links_tools_back_to_user_message() {
    let data = tempfile::tempdir().expect("数据目录");
    let cwd = tempfile::tempdir().expect("工作目录");
    let (mut store, session_id) = kind_session(data.path(), cwd.path());
    let monitor = monitor::Monitor::open_with_capacity(data.path(), 1024).expect("监控");
    wire_ledger(&monitor, &mut store);
    store
        .append(&[
            EventKind::TurnStart { turn: 1 },
            EventKind::UserMessage {
                turn: 1,
                step: 0,
                message: Message::user_text("跑一下 echo"),
            },
            EventKind::StepStart { turn: 1, step: 1 },
            assistant(1, 1, None, Some(1_000)),
            tool_call(
                "call-1",
                "bash",
                serde_json::json!({"command": "printf hi", "description": "x"}),
            ),
            tool_result("call-1", "hi", None),
            EventKind::StepEnd { turn: 1, step: 1 },
            EventKind::TurnEnd {
                turn: 1,
                reason: TurnEndReason::Completed,
            },
        ])
        .expect("第一轮");
    store
        .append(&[
            EventKind::TurnStart { turn: 2 },
            EventKind::UserMessage {
                turn: 2,
                step: 0,
                message: Message::user_text("第二句"),
            },
            EventKind::TurnEnd {
                turn: 2,
                reason: TurnEndReason::Completed,
            },
        ])
        .expect("第二轮");
    drop(store);
    monitor.shutdown();

    let records = read_monitor(data.path());
    let ledgers = ledger(&records);
    let turn1: Vec<&&serde_json::Value> = ledgers
        .iter()
        .filter(|record| record["attributes"]["trace_id"] == ledgers[0]["attributes"]["trace_id"])
        .collect();
    assert_eq!(turn1.len(), 8, "第一轮 8 条都在同一条 trace：{ledgers:?}");
    let turn2: Vec<&&serde_json::Value> = ledgers
        .iter()
        .filter(|record| record["attributes"]["trace_id"] != ledgers[0]["attributes"]["trace_id"])
        .collect();
    assert_eq!(turn2.len(), 3, "第二轮另一条 trace，不串线");
    for record in &turn2 {
        assert_eq!(&record["attributes"]["session.id"], &session_id);
    }

    let by_type = |kind: &str| {
        ledgers
            .iter()
            .find(|record| {
                record["attributes"]["event.type"] == kind
                    && record["attributes"]["trace_id"] == ledgers[0]["attributes"]["trace_id"]
            })
            .expect(kind)
    };
    let user = by_type("user/message");
    let turn = by_type("turn/start");
    let chat = by_type("assistant/message");
    let call = by_type("tool/call");
    let result = by_type("tool/result");

    assert_eq!(
        user["attributes"]["trace_id"],
        turn["attributes"]["trace_id"]
    );
    assert_eq!(
        user["attributes"]["span_id"], turn["attributes"]["span_id"],
        "用户消息就是这一轮的根 span"
    );
    assert_eq!(
        turn["attributes"]["parent_span_id"],
        serde_json::Value::Null
    );
    assert_eq!(
        chat["attributes"]["parent_span_id"], turn["attributes"]["span_id"],
        "chat 挂在 turn 下"
    );
    assert_eq!(
        chat["attributes"]["gen_ai.provider.name"], "minimax",
        "没观察到 session/model 时用助手消息自己的 provider"
    );
    assert_eq!(chat["attributes"]["gen_ai.request.model"], "MiniMax-M2");
    assert_eq!(
        call["attributes"]["parent_span_id"], turn["attributes"]["span_id"],
        "execute_tool 与 chat 并列"
    );
    assert_eq!(
        call["attributes"]["span_id"], result["attributes"]["span_id"],
        "同一次调用的 call/result 同 span"
    );
    assert_ne!(call["attributes"]["span_id"], chat["attributes"]["span_id"]);
    assert_eq!(
        call["attributes"]["span_id"],
        monitor::span_id_for_call("call-1")
    );
    assert_eq!(call["attributes"]["gen_ai.tool.name"], "bash");
    assert_eq!(call["attributes"]["gen_ai.tool.call.id"], "call-1");
}

#[test]
fn model_and_tool_records_carry_otel_fields_and_exit_codes() {
    let data = tempfile::tempdir().expect("数据目录");
    let cwd = tempfile::tempdir().expect("工作目录");
    let (mut store, _) = kind_session(data.path(), cwd.path());
    let monitor = monitor::Monitor::open_with_capacity(data.path(), 1024).expect("监控");
    wire_ledger(&monitor, &mut store);
    let usage = Usage {
        input_tokens: Some(10),
        output_tokens: Some(5),
        reasoning_tokens: None,
        cache_read_input_tokens: Some(3),
        cache_creation_input_tokens: Some(2),
    };
    store
        .append_with_time(
            &[
                EventKind::SessionModel {
                    connection: "minimax".to_owned(),
                    model: "MiniMax-M2".to_owned(),
                    effort_wanted: "high".to_owned(),
                },
                EventKind::TurnStart { turn: 1 },
                assistant(1, 1, Some(usage), Some(1_000)),
            ],
            2_000,
        )
        .expect("模型记录");
    store
        .append_with_time(
            &[
                tool_call(
                    "call-ok",
                    "bash",
                    serde_json::json!({"command": "printf hi", "description": "x"}),
                ),
                tool_result("call-ok", "hi", None),
                tool_call(
                    "call-fail",
                    "bash",
                    serde_json::json!({"command": "false", "description": "x"}),
                ),
                tool_result("call-fail", "出错了\n[exit code: 7]", None),
                tool_call(
                    "call-url",
                    "web_fetch",
                    serde_json::json!({"url": "https://example.com/a"}),
                ),
                tool_result("call-url", "网页正文", None),
                tool_call(
                    "call-read",
                    "read",
                    serde_json::json!({"path": "/tmp/notes.txt"}),
                ),
                tool_result("call-read", "文件内容", None),
            ],
            2_000,
        )
        .expect("工具记录");
    drop(store);
    monitor.shutdown();

    let records = read_monitor(data.path());
    let ledgers = ledger(&records);
    let chat = ledgers
        .iter()
        .find(|record| record["attributes"]["event.type"] == "assistant/message")
        .expect("模型请求");
    assert_eq!(chat["attributes"]["gen_ai.operation.name"], "chat");
    assert_eq!(chat["attributes"]["gen_ai.provider.name"], "minimax");
    assert_eq!(chat["attributes"]["gen_ai.request.model"], "MiniMax-M2");
    assert_eq!(chat["attributes"]["gen_ai.response.model"], "MiniMax-M2");
    // OTel：input_tokens 是输入合计（10 + 缓存读 3 + 缓存写 2）。
    assert_eq!(chat["attributes"]["gen_ai.usage.input_tokens"], 15);
    assert_eq!(chat["attributes"]["gen_ai.usage.output_tokens"], 5);
    assert_eq!(
        chat["attributes"]["gen_ai.usage.cache_read.input_tokens"],
        3
    );
    assert_eq!(
        chat["attributes"]["gen_ai.usage.cache_creation.input_tokens"],
        2
    );
    assert_eq!(chat["attributes"]["aios.request.at"], 1_000);
    assert_eq!(chat["attributes"]["aios.request.duration_ms"], 1_000);

    let find_result = |call_id: &str| {
        ledgers
            .iter()
            .find(|record| {
                record["attributes"]["event.type"] == "tool/result"
                    && record["attributes"]["gen_ai.tool.call.id"] == call_id
            })
            .expect(call_id)
    };
    let ok = find_result("call-ok");
    assert_eq!(ok["attributes"]["process.executable.name"], "printf");
    assert_eq!(ok["attributes"]["process.exit.code"], 0);
    assert!(ok["attributes"].get("gen_ai.tool.duration_ms").is_some());
    let failed = find_result("call-fail");
    assert_eq!(failed["attributes"]["process.executable.name"], "false");
    assert_eq!(failed["attributes"]["process.exit.code"], 7);
    let url = find_result("call-url");
    assert_eq!(url["attributes"]["url.full"], "https://example.com/a");
    assert!(url["attributes"].get("file.path").is_none());
    let read = find_result("call-read");
    assert_eq!(read["attributes"]["file.path"], "/tmp/notes.txt");
    // 新字段只带路径/URL：网页正文和文件内容不出现。
    for record in [url, read] {
        let attributes = record["attributes"].to_string();
        assert!(!attributes.contains("网页正文"), "不记网页正文");
        assert!(!attributes.contains("文件内容"), "不记文件内容");
    }
}

#[test]
fn judgement_events_have_stable_names_and_trace_context() {
    let data = tempfile::tempdir().expect("数据目录");
    let cwd = tempfile::tempdir().expect("工作目录");
    let (mut store, _) = kind_session(data.path(), cwd.path());
    let monitor = monitor::Monitor::open_with_capacity(data.path(), 1024).expect("监控");
    wire_ledger(&monitor, &mut store);
    store
        .append(&[
            EventKind::TurnStart { turn: 1 },
            EventKind::ToolRegistry {
                turn: 1,
                step: 1,
                additions: vec![ToolSchema {
                    name: "web_fetch".to_owned(),
                    description: "取网页".to_owned(),
                    parameters: serde_json::json!({"type": "object"}),
                    defer_loading: false,
                }],
            },
            EventKind::LlmRetry {
                retry_id: RetryId::from("retry-1"),
                turn: 1,
                step: 1,
                provider: "minimax".to_owned(),
                mode: RetryMode::Normal,
                policy_key: "default".to_owned(),
                retry: 2,
                max_retries: Some(3),
                delay_ms: 500,
                failure: LlmFailure {
                    message: "连接断了".to_owned(),
                    code: "network".to_owned(),
                    resume_at_ms: None,
                },
            },
            tool_call("call-err", "read", serde_json::json!({"path": "/tmp/a"})),
            tool_result(
                "call-err",
                "读失败",
                Some(ToolError {
                    name: "read".to_owned(),
                    code: "E_READ".to_owned(),
                }),
            ),
        ])
        .expect("判断事件");
    drop(store);
    monitor.shutdown();

    let records = read_monitor(data.path());
    let model = ops(&records, "aios.model.select");
    assert_eq!(model.len(), 0, "本轮没有 SessionModel 事件就不硬塞");
    let tools = ops(&records, "aios.tool_table.changed");
    assert_eq!(tools.len(), 1);
    assert_eq!(
        tools[0]["attributes"]["aios.tools.added"],
        serde_json::json!(["web_fetch"])
    );
    // 会话里没有技能载入/设置就绪/卡片授权：第一条工具表照实写「第一次请求」，不写同义反复。
    assert_eq!(
        tools[0]["attributes"]["aios.tools.causes"],
        serde_json::json!(["会话第一次请求：按当前技能/设置条件开出工具表"])
    );
    assert!(
        !tools[0]["attributes"]["trace_id"]
            .as_str()
            .unwrap()
            .is_empty()
    );
    let retries = ops(&records, "aios.retry");
    assert_eq!(retries.len(), 1);
    assert_eq!(retries[0]["attributes"]["aios.retry.attempt"], 2);
    assert_eq!(retries[0]["body"]["cause"]["code"], "network");
    let errors = ops(&records, "aios.error");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["attributes"]["aios.error.code"], "E_READ");
    assert_eq!(
        errors[0]["attributes"]["span_id"],
        monitor::span_id_for_call("call-err")
    );
    assert_eq!(
        errors[0]["attributes"]["trace_id"],
        tools[0]["attributes"]["trace_id"]
    );
}

#[test]
fn model_select_source_follows_the_writer() {
    let data = tempfile::tempdir().expect("数据目录");
    let cwd = tempfile::tempdir().expect("工作目录");
    let (mut store, session_id) = kind_session(data.path(), cwd.path());
    let monitor = monitor::Monitor::open_with_capacity(data.path(), 1024).expect("监控");
    wire_ledger(&monitor, &mut store);
    // 服务在写第一条 session/model 前标注 durable（从设置/默认连接恢复）。
    monitor::trace::note_model_source(&session_id, "durable");
    store
        .append(&[EventKind::SessionModel {
            connection: "minimax".to_owned(),
            model: "MiniMax-M2".to_owned(),
            effort_wanted: "max".to_owned(),
        }])
        .expect("初始模型选择");
    // 用户改选择：来源是 user。
    monitor::trace::note_model_source(&session_id, "user");
    store
        .append(&[EventKind::SessionModel {
            connection: "minimax".to_owned(),
            model: "MiniMax-M3".to_owned(),
            effort_wanted: "high".to_owned(),
        }])
        .expect("用户改模型");
    drop(store);
    monitor.shutdown();
    let records = read_monitor(data.path());
    let model = ops(&records, "aios.model.select");
    assert_eq!(model.len(), 2);
    assert_eq!(model[0]["attributes"]["aios.model.source"], "durable");
    assert_eq!(model[1]["attributes"]["aios.model.source"], "user");
    assert_eq!(model[0]["attributes"]["aios.model.connection"], "minimax");
    assert_eq!(model[1]["attributes"]["aios.model.effort"], "high");
}

#[test]
fn tool_table_causes_name_skill_settings_key_and_card_grant() {
    let data = tempfile::tempdir().expect("数据目录");
    let cwd = tempfile::tempdir().expect("工作目录");
    let (mut store, session_id) = kind_session(data.path(), cwd.path());
    let monitor = monitor::Monitor::open_with_capacity(data.path(), 1024).expect("监控");
    wire_ledger(&monitor, &mut store);
    store
        .append(&[
            EventKind::TurnStart { turn: 1 },
            tool_call("call-skill", "skill", serde_json::json!({"name": "web"})),
            tool_result("call-skill", "skill 正文", None),
            EventKind::ToolRegistry {
                turn: 1,
                step: 2,
                additions: vec![schema("skill_added_tool")],
            },
        ])
        .expect("载入技能后的工具表");
    monitor::trace::note_capability_ready("web_search.enabled", &["key_added_tool"]);
    store
        .append(&[EventKind::ToolRegistry {
            turn: 1,
            step: 3,
            additions: vec![schema("key_added_tool")],
        }])
        .expect("能力就绪后的工具表");
    monitor::register_session_trace(
        &session_id,
        monitor::SessionTrace {
            trace_id: "trace-task".to_owned(),
            parent_span_id: Some("parent-task".to_owned()),
            task_id: Some("task-1".to_owned()),
            origin_trace_id: None,
        },
    );
    monitor::trace::note_capability_granted("task-1", "web", &["card_added_tool"]);
    store
        .append(&[EventKind::ToolRegistry {
            turn: 1,
            step: 4,
            additions: vec![schema("card_added_tool")],
        }])
        .expect("卡片授权后的工具表");
    drop(store);
    monitor.shutdown();

    let records = read_monitor(data.path());
    let tools = ops(&records, "aios.tool_table.changed");
    assert_eq!(tools.len(), 3, "{tools:?}");
    let causes = |index: usize| {
        tools[index]["attributes"]["aios.tools.causes"]
            .as_array()
            .expect("causes")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>()
            .join("；")
    };
    assert!(causes(0).contains("载入技能 web"), "{}", causes(0));
    assert!(
        causes(1).contains("能力就绪（设置键名 web_search.enabled）"),
        "{}",
        causes(1)
    );
    assert!(causes(2).contains("确认卡加的能力：web"), "{}", causes(2));
    assert_eq!(
        tools[0]["attributes"]["aios.tools.added"],
        serde_json::json!(["skill_added_tool"])
    );
}

#[test]
fn skill_catalog_republish_emits_event_with_added_and_removed() {
    let data = tempfile::tempdir().expect("数据目录");
    let cwd = tempfile::tempdir().expect("工作目录");
    let (mut store, _) = kind_session(data.path(), cwd.path());
    let monitor = monitor::Monitor::open_with_capacity(data.path(), 1024).expect("监控");
    wire_ledger(&monitor, &mut store);
    store
        .append(&[EventKind::UserMessage {
            turn: 1,
            step: 0,
            message: Message::skill_catalog(
                "第一份目录",
                false,
                false,
                vec![catalog_entry("alpha"), catalog_entry("beta")],
            ),
        }])
        .expect("初始目录");
    store
        .append(&[EventKind::UserMessage {
            turn: 2,
            step: 0,
            message: Message::skill_catalog(
                "目录更新",
                true,
                false,
                vec![catalog_entry("beta"), catalog_entry("gamma")],
            ),
        }])
        .expect("目录重发");
    drop(store);
    monitor.shutdown();

    let records = read_monitor(data.path());
    let tools = ops(&records, "aios.tool_table.changed");
    assert_eq!(tools.len(), 1, "初始发布不是变化，重发才记一条：{tools:?}");
    assert_eq!(tools[0]["attributes"]["aios.tools.scope"], "skill_catalog");
    assert_eq!(
        tools[0]["attributes"]["aios.skills.added"],
        serde_json::json!(["gamma"])
    );
    assert_eq!(
        tools[0]["attributes"]["aios.skills.removed"],
        serde_json::json!(["alpha"])
    );
    assert_eq!(tools[0]["attributes"]["aios.skills.count"], 2);
    assert!(
        tools[0]["body"]["cause"]
            .as_str()
            .unwrap()
            .contains("技能目录重新扫描")
    );
}

#[test]
fn otel_usage_fields_and_core_cost_follow_the_contract() {
    let data = tempfile::tempdir().expect("数据目录");
    let cwd = tempfile::tempdir().expect("工作目录");
    let (mut store, _session_id) = kind_session(data.path(), cwd.path());
    let monitor = monitor::Monitor::open_with_capacity(data.path(), 1024).expect("监控");
    wire_ledger(&monitor, &mut store);
    monitor::set_usage_cost_fn(Some(std::sync::Arc::new(
        |_provider: &str, _model: &str, _usage: &serde_json::Value| Some(0.25),
    )));
    store
        .append(&[
            EventKind::TurnStart { turn: 1 },
            EventKind::StepStart { turn: 1, step: 1 },
            assistant(
                1,
                1,
                Some(Usage {
                    input_tokens: Some(1_000),
                    output_tokens: Some(10),
                    reasoning_tokens: None,
                    cache_read_input_tokens: Some(400),
                    cache_creation_input_tokens: Some(100),
                }),
                Some(500),
            ),
            EventKind::StepEnd { turn: 1, step: 1 },
            EventKind::TurnEnd {
                turn: 1,
                reason: TurnEndReason::Completed,
            },
        ])
        .expect("带花费的一轮");
    // 内核没给价（未知）时记录不带 aios.cost.usd，不补 0。
    monitor::set_usage_cost_fn(None);
    store
        .append(&[
            EventKind::TurnStart { turn: 2 },
            EventKind::StepStart { turn: 2, step: 1 },
            assistant(2, 1, None, None),
            EventKind::StepEnd { turn: 2, step: 1 },
            EventKind::TurnEnd {
                turn: 2,
                reason: TurnEndReason::Completed,
            },
        ])
        .expect("无价的一轮");
    monitor.shutdown();
    let records = read_monitor(data.path());
    let chat: Vec<_> = ledger(&records)
        .into_iter()
        .filter(|record| record["attributes"]["gen_ai.operation.name"] == "chat")
        .collect();
    assert_eq!(chat.len(), 2, "{chat:?}");
    let attrs = &chat[0]["attributes"];
    // input_tokens 含缓存读写；缓存两项照旧分列。
    assert_eq!(attrs["gen_ai.usage.input_tokens"], 1_500, "{attrs}");
    assert_eq!(attrs["gen_ai.usage.cache_read.input_tokens"], 400);
    assert_eq!(attrs["gen_ai.usage.cache_creation.input_tokens"], 100);
    // 非 OTel 字段用 aios.*；response.model 来自响应消息的模型。
    assert_eq!(attrs["aios.request.at"], 500);
    assert!(attrs.get("aios.request.duration_ms").is_some(), "{attrs}");
    assert!(attrs.get("requestAt").is_none(), "{attrs}");
    assert_eq!(attrs["gen_ai.response.model"], "MiniMax-M2");
    // 花费只由内核算好带进来；未知不带字段。
    assert_eq!(attrs["aios.cost.usd"], 0.25);
    assert!(
        chat[1]["attributes"].get("aios.cost.usd").is_none(),
        "未知不带"
    );
}

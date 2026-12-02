//! 接缝 1：通过 Agent 的 6 个入口驱动一轮纯文本对话（测试清单第 1 条）。

use crate::common::setup_agent;
use agent::{AgentEvent, Delivery, TurnOutcome};
use model::{Role, UserMessage};
use session::{EventKind, SessionStore};
use tools::ToolSet;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SSE_SCRIPT: &str = r#"event: message_start
data: {"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"deepseek-flash","content":[],"usage":{"input_tokens":12,"output_tokens":1}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"你好"}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"，世界"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}

event: message_stop
data: {"type":"message_stop"}

"#;

#[tokio::test]
async fn pure_text_turn() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(SSE_SCRIPT),
        )
        .mount(&server)
        .await;

    let (agent, data_dir, cwd, session_id) = setup_agent(&server.uri(), ToolSet::empty()).await;
    let canonical_cwd = std::fs::canonicalize(cwd.path()).unwrap();
    let mut events = agent.subscribe();
    agent
        .send(UserMessage::text("你好"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;

    let mut streamed = String::new();
    let mut outcome = None;
    while let Ok(event) = events.try_recv() {
        match event {
            AgentEvent::AssistantTextDelta { text } => streamed.push_str(&text),
            AgentEvent::TurnEnded { outcome: ended, .. } => outcome = Some(ended),
            _ => {}
        }
    }
    assert_eq!(streamed, "你好，世界", "流式文本按增量送到订阅者");
    assert_eq!(outcome, Some(TurnOutcome::Completed));
    // 占用和逐项来自同一次请求：Agent 的内存读面和日志里的 assistant/message 是同一份。
    let (last_used, last_parts) = agent.last_request_context().expect("最近请求的上下文");
    assert_eq!(last_used, 12);
    assert_eq!(last_parts.used, Some(12));
    assert!(last_parts.estimated.is_some());
    assert!(last_parts.sections.is_some());
    let budget = agent.context_budget();
    assert!(budget.window > 0);
    assert!(budget.compact_at > 0 && budget.compact_at <= budget.window);
    assert!(budget.max_output > 0);
    drop(agent);

    let reopened = SessionStore::open_read_only(data_dir.path(), &session_id).unwrap();
    let kinds: Vec<&str> = reopened
        .events()
        .iter()
        .map(|event| event.kind.type_name())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "agent/inbox/spliced",
            "turn/start",
            "agent/inbox/spliced",
            "step/start",
            "system/message",
            "user/message",
            "assistant/message",
            "step/end",
            "turn/end"
        ],
        "一轮纯文本的事件顺序（T006.2a：收下与领取各一条 inbox splice）"
    );

    let assistant = reopened
        .events()
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::AssistantMessage {
                message,
                usage,
                effort,
                effort_wanted,
                request_at,
                context_parts,
                stream,
                ..
            } => Some((
                message,
                usage,
                effort,
                effort_wanted,
                request_at,
                context_parts,
                stream,
            )),
            _ => None,
        })
        .expect("日志里有 assistant/message");
    let assistant_text: String = assistant
        .0
        .content
        .iter()
        .filter_map(|block| block.as_text())
        .collect();
    assert_eq!(assistant_text, "你好，世界");
    let usage = assistant.1.as_ref().expect("assistant/message 带用量");
    assert_eq!(usage.input_tokens, Some(12));
    assert_eq!(usage.output_tokens, Some(5));
    // T012.3 测试清单 9：日志记用户要的档和实际发的档（这一轮都 high）。
    assert_eq!(assistant.2.as_deref(), Some("high"), "effort 是实际发的档");
    assert_eq!(
        assistant.3.as_deref(),
        Some("high"),
        "effort_wanted 是用户要的档"
    );
    let request_at = assistant.4.expect("请求发出时刻已采到");
    let parts = assistant.5.as_ref().expect("上下文五块已估算");
    assert!(request_at > 0);
    let first_frame = assistant
        .6
        .iter()
        .map(|record| match record {
            model::AssistantStreamRecord::TextChunks { time0, .. }
            | model::AssistantStreamRecord::ReasoningChunks { time0, .. }
            | model::AssistantStreamRecord::ToolCallChunks { time0, .. } => *time0,
            model::AssistantStreamRecord::Chunk { time, .. } => *time,
        })
        .min()
        .expect("流里有帧");
    assert!(first_frame >= request_at);
    assert!(parts.fixed_block > 0, "固定块有估算：{parts:?}");
    assert!(
        parts.tool_definitions + parts.task_book_messages + parts.fixed_block > 0,
        "请求上下文非空：{parts:?}"
    );
    let event = reopened
        .events()
        .iter()
        .find(|event| matches!(event.kind, EventKind::AssistantMessage { .. }))
        .expect("assistant 事件");
    let json = serde_json::to_value(event).unwrap();
    assert!(json["data"]["requestAt"].as_u64().is_some(), "{json}");
    let five = &json["data"]["contextParts"];
    for key in [
        "fixedBlock",
        "toolDefinitions",
        "taskBookMessages",
        "modelReplies",
        "toolResults",
    ] {
        assert!(five.get(key).is_some(), "contextParts 缺 {key}：{json}");
    }
    assert_eq!(five["used"], 12, "同一份占用：请求 input+cache");
    for key in ["window", "compactAt", "maxOutput", "estimated"] {
        assert!(five.get(key).is_some(), "contextParts 缺 {key}：{json}");
    }
    let sections = five["sections"]
        .as_array()
        .expect("八块逐项在 contextParts.sections");
    assert_eq!(sections.len(), 8);
    for section in sections {
        let block_tokens = section["tokens"].as_u64().unwrap();
        let item_tokens: u64 = section["items"].as_array().map_or(0, |items| {
            items
                .iter()
                .map(|item| item["tokens"].as_u64().unwrap())
                .sum()
        });
        assert_eq!(
            item_tokens, block_tokens,
            "{} 的逐项和等于块 token",
            section["key"]
        );
    }

    let derived = reopened.derive_messages();
    let roles: Vec<Role> = derived.iter().map(|message| message.role).collect();
    assert_eq!(
        roles,
        vec![Role::System, Role::User, Role::Assistant],
        "从日志派生出的消息顺序"
    );

    // 派生出的请求体：截下第一个请求做 insta 快照（system 里的临时目录替换成占位符，
    // 让快照稳定）。
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "一轮纯文本只发一次请求");
    let mut body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    let cwd_text = canonical_cwd.to_str().unwrap();
    if let Some(system) = body.get("system").and_then(serde_json::Value::as_str) {
        body["system"] = serde_json::Value::String(system.replace(cwd_text, "<CWD>"));
    }
    insta::assert_json_snapshot!("request_body", body);
}

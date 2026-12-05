//! 同一件任务里改了输出上限后，下一步请求的上下文预算按本轮解析刷新。
//!
//! 过程照真实任务：同一件任务、同一 Attempt、同一 agent 进程。第一条工具调用前用
//! 每轮解析的旧值（窗口 1048576 / 输出上限 256000）；工具在跑时把设置改成窗口
//! 900000 / 输出上限 4096，放行后同一任务的下一步请求必须用新值。
//!
//! 负控：改设置前的请求仍记旧值，不被新值追溯。
//! 正控：下一步的请求体、会话日志 contextParts、Agent 读面三处同值。

use std::sync::{Arc, Mutex};

use agent::{Agent, Delivery};
use model::UserMessage;
use model::resolve::{ModelResolution, NumberValue, Source};
use session::{ContextParts, EventKind, SessionStore};
use tokio::sync::mpsc;
use tools::{ToolConcurrency, ToolSet};

use crate::common::{
    FINAL_TEXT_SSE, ScriptedSseServer, SseScript, ToolEvent, gated, isolated_config, model_config,
    test_credential, tool_calls_sse, wait_idle,
};

const OLD_WINDOW: u64 = 1_048_576;
const OLD_MAX_OUTPUT: u64 = 256_000;
const NEW_WINDOW: u64 = 900_000;
const NEW_MAX_OUTPUT: u64 = 4_096;
// 缺省压缩策略的手算值：阈值 = min(窗口 × 0.8, 窗口 − 输出上限 − 65536)。
// 旧 1048576/256000 → 727040；新 900000/4096 → 720000（830368 只是消息预算，
// 0.8 × 900000 = 720000 更小，阈值取它）。
const OLD_COMPACT_AT: u64 = 727_040;
const NEW_COMPACT_AT: u64 = 720_000;

fn resolution(window: u64, max_output: u64) -> ModelResolution {
    ModelResolution {
        context_window: NumberValue {
            value: window,
            source: Source::User,
        },
        max_tokens: NumberValue {
            value: max_output,
            source: Source::User,
        },
        ..ModelResolution::default()
    }
}

fn executed_parts(store: &session::SessionSnapshot) -> Vec<ContextParts> {
    store
        .events()
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::AssistantMessage {
                context_parts: Some(parts),
                ..
            } => Some(parts.clone()),
            _ => None,
        })
        .collect()
}

fn max_tokens_of(body: &[u8]) -> u64 {
    let json: serde_json::Value = serde_json::from_slice(body).expect("请求体是 JSON");
    json["max_tokens"].as_u64().expect("请求体带 max_tokens")
}

#[tokio::test]
async fn same_task_next_step_uses_refreshed_max_output() {
    let server = ScriptedSseServer::start(vec![
        SseScript {
            frames: tool_calls_sse(&[("call_0", "gate")]),
            hold: false,
        },
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
    ]);
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let mut permits = Vec::new();
    let tools = ToolSet::new(vec![gated(
        "gate",
        ToolConcurrency::Parallel,
        &started_tx,
        &mut permits,
    )]);

    let data_dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let store = SessionStore::create(data_dir.path(), cwd.path()).unwrap();
    let id = store.id().clone();
    // 每轮解析读这里；工具在跑时换成本轮的新值。
    let current = Arc::new(Mutex::new(resolution(OLD_WINDOW, OLD_MAX_OUTPUT)));
    let resolver_state = Arc::clone(&current);
    let mut config = isolated_config(data_dir.path());
    config.model_resolver = Some(Arc::new(move |_model: &str| {
        resolver_state.lock().expect("每轮解析状态锁被毒化").clone()
    }));
    let mut model_config = model_config(&server.base_url());
    model_config.max_tokens = u32::try_from(OLD_MAX_OUTPUT).expect("旧输出上限能放进 u32");
    model_config.context_window = OLD_WINDOW;
    let agent = Agent::create(
        config,
        agent::Deps {
            model: model::DeepSeek::with_catalog_resolution(model_config, test_credential())
                .unwrap(),
            tools,
            store,
        },
    )
    .await
    .unwrap();

    agent
        .send(
            UserMessage::text("先跑一条工具等我改设置"),
            Delivery::FollowUp,
        )
        .await
        .unwrap();

    // 工具开始执行 = 第一条请求已经落日志、assistant/message 已写。
    match started.recv().await {
        Some(ToolEvent::Started(name)) => assert_eq!(name, "gate"),
        other => panic!("工具没有开始执行：{other:?}"),
    }
    // 同一件任务、没重开：只改下一步的每轮解析。
    *current.lock().expect("每轮解析状态锁被毒化") = resolution(NEW_WINDOW, NEW_MAX_OUTPUT);
    let permit = permits
        .iter()
        .find(|(name, _)| *name == "gate")
        .map(|(_, permit)| Arc::clone(permit))
        .expect("gate 工具在 permits 里");
    permit.add_permits(1);
    wait_idle(&agent, 10).await;

    // Agent 读面（服务装宿主时读的就是这一份）也用刷新后的预算。
    let budget = agent.context_budget();
    assert_eq!(budget.window, NEW_WINDOW, "读面窗口来自本轮解析");
    assert_eq!(
        budget.max_output, NEW_MAX_OUTPUT,
        "读面输出上限来自本轮解析"
    );
    assert_eq!(
        budget.compact_at, NEW_COMPACT_AT,
        "读面压缩点跟着刷新后的输出上限算"
    );

    // 会话日志：同一 Attempt 的两次真实请求，各自记当时的值。
    let reopened = SessionStore::open_read_only(data_dir.path(), &id).unwrap();
    let parts = executed_parts(&reopened);
    assert_eq!(parts.len(), 2, "同一 Attempt 两次真实请求");
    assert_eq!(parts[0].window, Some(OLD_WINDOW));
    assert_eq!(
        parts[0].max_output,
        Some(OLD_MAX_OUTPUT),
        "负控：改设置前的请求仍记旧输出上限"
    );
    assert_eq!(
        parts[0].compact_at,
        Some(OLD_COMPACT_AT),
        "负控：改设置前的压缩点也按旧预算"
    );
    assert_eq!(parts[1].window, Some(NEW_WINDOW));
    assert_eq!(
        parts[1].max_output,
        Some(NEW_MAX_OUTPUT),
        "正控：下一步会话日志记本轮 4096"
    );
    assert_eq!(
        parts[1].compact_at,
        Some(NEW_COMPACT_AT),
        "正控：压缩点按刷新后的输出上限算"
    );

    // 请求体：和日志同一份值；输出上限确实按每轮解析发。
    let bodies = server.request_bodies();
    assert_eq!(bodies.len(), 2, "两步各一次请求");
    assert_eq!(max_tokens_of(&bodies[0]), OLD_MAX_OUTPUT);
    assert_eq!(
        max_tokens_of(&bodies[1]),
        NEW_MAX_OUTPUT,
        "请求体与会话日志同值"
    );
}

// 窗口改到小于已用：旧窗口阈值 727040 仍高于已用（约 12.5 万），按旧解析检查会跳过；
// 新窗口 100000 的阈值 min(0.8×100000, 100000−4096−65536)=30368 低于已用。同一件任务、
// 同一条工具结果之后，压缩检查必须按刷新后的窗口在 assistant 请求前触发。
const SHRUNK_WINDOW: u64 = 100_000;
const SHRUNK_MAX_OUTPUT: u64 = 4_096;

struct SameTaskRun {
    bodies: Vec<Vec<u8>>,
    events: Vec<session::Event>,
}

async fn run_same_task_with_gated_tool(shrink_window: bool) -> SameTaskRun {
    let server = ScriptedSseServer::start(vec![
        SseScript {
            frames: tool_calls_sse(&[("call_0", "gate")]),
            hold: false,
        },
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
        SseScript {
            frames: FINAL_TEXT_SSE.to_owned(),
            hold: false,
        },
    ]);
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let mut permits = Vec::new();
    let tools = ToolSet::new(vec![gated(
        "gate",
        ToolConcurrency::Parallel,
        &started_tx,
        &mut permits,
    )]);

    let data_dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let store = SessionStore::create(data_dir.path(), cwd.path()).unwrap();
    let id = store.id().clone();
    let current = Arc::new(Mutex::new(resolution(OLD_WINDOW, OLD_MAX_OUTPUT)));
    let resolver_state = Arc::clone(&current);
    let mut config = isolated_config(data_dir.path());
    config.model_resolver = Some(Arc::new(move |_model: &str| {
        resolver_state.lock().expect("每轮解析状态锁被毒化").clone()
    }));
    let mut model_config = model_config(&server.base_url());
    model_config.max_tokens = u32::try_from(OLD_MAX_OUTPUT).expect("旧输出上限能放进 u32");
    model_config.context_window = OLD_WINDOW;
    let agent = Agent::create(
        config,
        agent::Deps {
            model: model::DeepSeek::with_catalog_resolution(model_config, test_credential())
                .unwrap(),
            tools,
            store,
        },
    )
    .await
    .unwrap();

    agent
        .send(
            UserMessage::text(format!("LONG {}", "x".repeat(500_000))),
            Delivery::FollowUp,
        )
        .await
        .unwrap();
    match started.recv().await {
        Some(ToolEvent::Started(name)) => assert_eq!(name, "gate"),
        other => panic!("工具没有开始执行：{other:?}"),
    }
    if shrink_window {
        *current.lock().expect("每轮解析状态锁被毒化") =
            resolution(SHRUNK_WINDOW, SHRUNK_MAX_OUTPUT);
    }
    let permit = permits
        .iter()
        .find(|(name, _)| *name == "gate")
        .map(|(_, permit)| Arc::clone(permit))
        .expect("gate 工具在 permits 里");
    permit.add_permits(1);
    wait_idle(&agent, 60).await;

    let bodies = server.request_bodies();
    let snapshot = SessionStore::open_read_only(data_dir.path(), &id).unwrap();
    SameTaskRun {
        bodies,
        events: snapshot.events().to_vec(),
    }
}

fn body_text(body: &[u8]) -> String {
    String::from_utf8_lossy(body).into_owned()
}

#[tokio::test]
async fn window_shrunk_below_used_compacts_before_next_request() {
    let run = run_same_task_with_gated_tool(true).await;
    let bodies: Vec<String> = run.bodies.iter().map(|body| body_text(body)).collect();

    // 请求顺序：第一步对话 → 摘要 → 压缩后的第二步对话。只看请求体，不看事后的窗口字段。
    assert_eq!(
        bodies.len(),
        3,
        "窗口改到小于已用后，第二步应在 assistant 请求前先发一次摘要请求"
    );
    assert!(bodies[0].contains("LONG "), "第一次是对话请求");
    assert!(
        bodies[1].contains("compaction engine"),
        "第二次是压缩摘要请求，不是 assistant 请求"
    );
    assert!(
        bodies[2].contains("<compacted-summary>") && bodies[2].contains("ok:gate"),
        "第三次才是压缩后的 assistant 请求：{}",
        bodies[2]
    );

    // 内核事件顺序：压缩开始、成功结束都在第二步 assistant/message 之前。
    let starts: Vec<usize> = run
        .events
        .iter()
        .enumerate()
        .filter(|(_, event)| matches!(event.kind, EventKind::CompactionStart { .. }))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(starts.len(), 1, "这次只压一次：{starts:?}");
    let end = run
        .events
        .iter()
        .position(|event| matches!(&event.kind, EventKind::CompactionEnd { error: None, .. }))
        .expect("压缩应成功结束");
    let assistant = run
        .events
        .iter()
        .position(|event| matches!(&event.kind, EventKind::AssistantMessage { step: 2, .. }))
        .expect("第二步应有 assistant 消息");
    assert!(
        starts[0] < end && end < assistant,
        "压缩事件必须在第二步 assistant 之前：start={} end={} assistant={}",
        starts[0],
        end,
        assistant
    );
    let EventKind::AssistantMessage { request_at, .. } = &run.events[assistant].kind else {
        unreachable!("上面已按 AssistantMessage 定位")
    };
    assert!(
        request_at.is_some_and(|at| at >= run.events[end].time),
        "assistant 请求发出时刻应在压缩结束之后：request_at={request_at:?} compact_end={}",
        run.events[end].time
    );
}

#[tokio::test]
async fn window_unchanged_does_not_compact_before_next_request() {
    let run = run_same_task_with_gated_tool(false).await;
    let bodies: Vec<String> = run.bodies.iter().map(|body| body_text(body)).collect();

    // 负控：窗口没变小，两步各一次对话请求，没有摘要请求，也没有压缩事件。
    assert_eq!(bodies.len(), 2, "窗口没变小：两步各一次对话请求");
    assert!(
        !bodies.iter().any(|body| body.contains("compaction engine")),
        "窗口没变小不该有摘要请求"
    );
    assert!(
        !run.events
            .iter()
            .any(|event| matches!(event.kind, EventKind::CompactionStart { .. })),
        "窗口没变小不该触发压缩"
    );
    let assistants = run
        .events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::AssistantMessage { .. }))
        .count();
    assert_eq!(assistants, 2, "两步各一条 assistant 消息");
}

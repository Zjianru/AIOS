//! 任务授权不可确认：这一轮在模型请求之前失败，原因稳定，不按基础工具表继续。

use std::collections::BTreeSet;
use std::sync::Arc;

use agent::{
    Agent, AgentConfig, AgentEvent, AuthorizationUnavailable, Delivery, TurnOutcome,
};
use model::UserMessage;
use session::{EventKind, SessionStore, TurnEndReason};
use tools::ToolSet;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::common::{FINAL_TEXT_SSE, isolated_config, model_config, sse, test_credential, wait_idle};

#[tokio::test]
async fn task_authorization_unavailable_fails_turn_before_model_request() {
    let server = MockServer::start().await;
    // 授权读不出来时不应发出任何新模型请求；这条 mock 被用到就说明旧行为还在。
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(FINAL_TEXT_SSE.to_owned()))
        .expect(0)
        .mount(&server)
        .await;

    let data_dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let store = SessionStore::create(data_dir.path(), cwd.path()).unwrap();
    let session_id = store.id().clone();
    let source: agent::AuthorizedTools =
        Arc::new(|| Err::<BTreeSet<String>, AuthorizationUnavailable>(AuthorizationUnavailable));
    let config = AgentConfig {
        authorized_tools: Some(source),
        ..isolated_config(data_dir.path())
    };
    let agent = Agent::create(
        config,
        agent::Deps {
            model: model::DeepSeek::with_catalog_resolution(
                model_config(&server.uri()),
                test_credential(),
            )
            .unwrap(),
            tools: ToolSet::empty(),
            store,
        },
    )
    .await
    .unwrap();

    let mut events = agent.subscribe();
    agent
        .send(UserMessage::text("你好"), Delivery::FollowUp)
        .await
        .unwrap();
    wait_idle(&agent, 10).await;

    let mut outcome = None;
    while let Ok(event) = events.try_recv() {
        if let AgentEvent::TurnEnded { outcome: ended, .. } = event {
            outcome = Some(ended);
        }
    }
    match outcome {
        Some(TurnOutcome::Error { code, message, .. }) => {
            assert_eq!(code, "TASK_AUTHORIZATION", "失败码要稳定");
            assert_eq!(message, "暂时无法确认这项任务的授权");
        }
        other => panic!("授权不可确认必须让这一轮失败，实际是 {other:?}"),
    }

    let reopened = SessionStore::open_read_only(data_dir.path(), &session_id).unwrap();
    let end = reopened
        .events()
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::TurnEnd { reason, .. } => Some(reason.clone()),
            _ => None,
        })
        .expect("日志里有 turn/end");
    match end {
        TurnEndReason::Error { error } => {
            assert_eq!(error.code, "TASK_AUTHORIZATION");
            assert_eq!(error.message, "暂时无法确认这项任务的授权");
        }
        other => panic!("turn/end 要保留稳定失败原因，实际是 {other:?}"),
    }
    assert!(
        !reopened
            .events()
            .iter()
            .any(|event| matches!(event.kind, EventKind::AssistantMessage { .. })),
        "授权不可确认时不能发出模型请求"
    );
    assert!(
        !reopened
            .events()
            .iter()
            .any(|event| matches!(event.kind, EventKind::ToolCall { .. })),
        "授权不可确认时不能执行工具动作"
    );
}

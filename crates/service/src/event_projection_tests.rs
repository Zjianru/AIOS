use super::*;
use crate::events::{context_used, failure_cause};

fn turn_end(code: &str) -> session::EventKind {
    session::EventKind::TurnEnd {
        turn: 1,
        reason: session::TurnEndReason::Error {
            error: session::LlmFailure {
                message: "boom".to_owned(),
                code: code.to_owned(),
                resume_at_ms: None,
            },
        },
    }
}

#[test]
fn failure_cause_classifies_credential_and_model() {
    assert_eq!(
        failure_cause(&turn_end("AUTH")),
        Some(FailureCause::Credential)
    );
    assert_eq!(
        failure_cause(&turn_end("MISSING_CREDENTIAL")),
        Some(FailureCause::Credential)
    );
    assert_eq!(
        failure_cause(&turn_end("SERVER")),
        Some(FailureCause::Model)
    );
    let keyring = session::EventKind::TurnEnd {
        turn: 1,
        reason: session::TurnEndReason::Error {
            error: session::LlmFailure {
                message: "Keyring 无法签发：钥匙文件不在".to_owned(),
                code: "KEYRING".to_owned(),
                resume_at_ms: None,
            },
        },
    };
    assert_eq!(failure_cause(&keyring), Some(FailureCause::Keyring));
    assert_eq!(
        failure_cause(&session::EventKind::StepStart { turn: 1, step: 1 }),
        None
    );
}

#[test]
fn context_used_reads_prompt_tokens_from_usage() {
    let event = ServiceEvent {
        seq: 1,
        time: 1,
        event_type: "assistant/message".to_owned(),
        data: serde_json::json!({"usage": {"inputTokens": 100, "cacheReadTokens": 20, "cacheWriteTokens": 5, "outputTokens": 9}}),
        cause: None,
    };
    assert_eq!(context_used(&event), Some(125));
    let non_message = ServiceEvent {
        seq: 2,
        time: 2,
        event_type: "turn/start".to_owned(),
        data: serde_json::json!({}),
        cause: None,
    };
    assert_eq!(context_used(&non_message), None);
}

/// 线上逐项从同一份 contextParts.blocks 来；旧日志只有八个总数时 sections 缺省。
#[test]
fn context_blocks_carry_itemized_sections_and_degrade_to_totals() {
    let itemized = ServiceEvent {
        seq: 1,
        time: 1,
        event_type: "assistant/message".to_owned(),
        data: serde_json::json!({
            "contextParts": {
                "estimated": 60,
                "blocks": {
                    "basic": 10,
                    "capability": 20,
                    "role": 0,
                    "memory": 0,
                    "material": 0,
                    "annotations": 0,
                    "history": 20,
                    "toolResults": 10
                },
                "sections": [{
                    "key": "basic",
                    "tokens": 10,
                    "count": 1,
                    "items": [
                        {"label": "系统提示", "tokens": 10}
                    ]
                }]
            }
        }),
        cause: None,
    };
    let blocks = crate::events::context_blocks(&itemized).expect("八块");
    assert_eq!(blocks.basic, 10);
    assert_eq!(blocks.tool_results, 10);
    let sections = crate::events::context_sections(&itemized).expect("逐项");
    assert_eq!(sections[0].key, "basic");
    assert_eq!(sections[0].items[0].label, "系统提示");
    assert_eq!(crate::events::context_estimated(&itemized), Some(60));

    let legacy = ServiceEvent {
        event_type: "assistant/message".to_owned(),
        data: serde_json::json!({
            "contextParts": {
                "blocks": {
                    "basic": 1,
                    "capability": 2,
                    "role": 3,
                    "memory": 4,
                    "material": 5,
                    "annotations": 6,
                    "history": 7,
                    "toolResults": 8
                }
            }
        }),
        ..itemized
    };
    let blocks = crate::events::context_blocks(&legacy).expect("旧八块");
    assert_eq!(blocks.basic, 1);
    assert_eq!(blocks.history, 7);
    assert!(
        crate::events::context_sections(&legacy).is_none(),
        "旧日志没有逐项"
    );
    assert_eq!(crate::events::context_estimated(&legacy), None);
}

use super::*;
use crate::events::failure_cause;

fn turn_end(code: &str, message: &str) -> session::EventKind {
    session::EventKind::TurnEnd {
        turn: 1,
        reason: session::TurnEndReason::Error {
            error: session::LlmFailure {
                message: message.to_owned(),
                code: code.to_owned(),
                resume_at_ms: None,
            },
        },
    }
}

#[test]
fn failure_cause_keyring_uses_structured_code() {
    assert_eq!(
        failure_cause(&turn_end("KEYRING", "任何消息")),
        Some(FailureCause::Keyring),
        "KEYRING 码必须映射 Keyring，不能看消息文本"
    );
    assert_eq!(
        failure_cause(&turn_end(
            "MISSING_CREDENTIAL",
            "Keyring 无法签发：钥匙文件不在"
        )),
        Some(FailureCause::Credential),
        "消息里有 Keyring 也不能改变码的分类"
    );
}

#[test]
fn failure_cause_masked_uses_model_disabled_code() {
    assert_eq!(
        failure_cause(&turn_end(
            "MODEL_DISABLED",
            "deepseek-flash 已在设置里屏蔽（规则「deepseek/deepseek-flash」）"
        )),
        Some(FailureCause::Masked),
        "MODEL_DISABLED 必须映射 masked（失败块给换模型/去设置）"
    );
}

#[test]
fn failure_cause_masked_covers_hook_abort() {
    let kind = session::EventKind::TurnEnd {
        turn: 1,
        reason: session::TurnEndReason::Aborted {
            reason: session::AbortCause::Hook {
                reason: "model-disabled".to_owned(),
            },
        },
    };
    assert_eq!(
        failure_cause(&kind),
        Some(FailureCause::Masked),
        "hook: model-disabled 的 aborted 也归 masked（失败块同 MODEL_DISABLED）"
    );
}

#[test]
fn failure_cause_task_authorization_has_its_own_class() {
    assert_eq!(
        failure_cause(&turn_end(
            "TASK_AUTHORIZATION",
            "暂时无法确认这项任务的授权"
        )),
        Some(FailureCause::TaskAuthorizationUnavailable),
        "任务授权读不出来要单独归类，不能显示成模型失败"
    );
    assert_eq!(
        failure_cause(&turn_end("PROVIDER_UNKNOWN", "any")),
        Some(FailureCause::Model),
        "没有专门分类的错误仍按通用 Model 默认"
    );
}

//! 程序消息判定的唯一读口（D181）：读消息自己的 origin 字段。
//!
//! 旧会话日志没有 origin，回退逻辑集中在这里（source.rpcId 前缀表 / 用户 uuid 冒号判断），
//! 其它地方不再各自推断「这条是不是用户说的」。
//!
//! 结果卡是用户消息里的 ContentBlock，不是程序消息；确认卡决定通知是 SystemMessage，
//! 两者都不在这张表里。

use model::{Message, MessageOrigin, MessageSource};

/// 旧日志回退用的程序消息前缀表（新消息靠 origin，不看这张表）。
pub const PROGRAM_MESSAGE_PREFIXES: [&str; 10] = [
    "task-report:",
    "task-stop:",
    "task-cc:",
    "gate-verdict:",
    "upstream-changed:",
    "appointment-wake:",
    "restart:",
    "fixed-block:",
    "date-now:",
    "dynamic-block:",
];

/// 需要按任务中继处理的前缀（工作页/做梦只看这四类；与来源判定无关，按 rpc 认中继）。
pub const TASK_RELAY_PREFIXES: [&str; 4] = [
    "task-report:",
    "task-stop:",
    "gate-verdict:",
    "upstream-changed:",
];

pub fn is_program_rpc(rpc_id: &str) -> bool {
    PROGRAM_MESSAGE_PREFIXES
        .iter()
        .any(|prefix| rpc_id.starts_with(prefix))
}

pub fn is_task_relay_rpc(rpc_id: &str) -> bool {
    TASK_RELAY_PREFIXES
        .iter()
        .any(|prefix| rpc_id.starts_with(prefix))
}

/// 程序注入的消息：读 origin；旧日志（Unknown）集中回退到 rpcId 前缀表。
pub fn is_program_message(message: &Message) -> bool {
    match &message.origin {
        MessageOrigin::Program { .. } => true,
        MessageOrigin::User | MessageOrigin::Kind => false,
        MessageOrigin::Unknown => legacy_is_program(message),
    }
}

/// 用户自己打的字（含直接回答提问卡）：读 origin；
/// 旧日志（Unknown）回退到「User source 且 rpcId 不含冒号」。
pub fn is_typed_user_message(message: &Message) -> bool {
    match &message.origin {
        MessageOrigin::User => true,
        MessageOrigin::Program { .. } | MessageOrigin::Kind => false,
        MessageOrigin::Unknown => {
            matches!(
                &message.source,
                MessageSource::User {
                    rpc_id: Some(rpc_id)
                } if !rpc_id.contains(':')
            )
        }
    }
}

/// Kind/模型产出的消息：读 origin；旧日志回退到 source=Model。
pub fn is_kind_message(message: &Message) -> bool {
    match &message.origin {
        MessageOrigin::Kind => true,
        MessageOrigin::User | MessageOrigin::Program { .. } => false,
        MessageOrigin::Unknown => matches!(&message.source, MessageSource::Model { .. }),
    }
}

/// 旧日志回退后的来源（推送口用：页面只读 origin，不再自己按 rpcId 形状猜）。
pub fn resolved_origin(message: &Message) -> MessageOrigin {
    if !message.origin.is_unknown() {
        return message.origin.clone();
    }
    if legacy_is_program(message) {
        return MessageOrigin::program("legacy");
    }
    match &message.source {
        MessageSource::Model { .. } => MessageOrigin::Kind,
        MessageSource::User {
            rpc_id: Some(rpc_id),
        } if !rpc_id.contains(':') => MessageOrigin::User,
        _ => MessageOrigin::Unknown,
    }
}

/// 旧日志（没有 origin）的程序消息回退：只有 User source + 前缀表命中才算。
fn legacy_is_program(message: &Message) -> bool {
    matches!(
        &message.source,
        MessageSource::User { rpc_id: Some(rpc_id) } if is_program_rpc(rpc_id)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(text: &str, rpc: &str, delivery: &str) -> Message {
        Message::user_text_with_request_id(text, rpc).with_origin(MessageOrigin::program(delivery))
    }

    #[test]
    fn table_is_exactly_the_ten_prefixes() {
        assert_eq!(
            PROGRAM_MESSAGE_PREFIXES,
            [
                "task-report:",
                "task-stop:",
                "task-cc:",
                "gate-verdict:",
                "upstream-changed:",
                "appointment-wake:",
                "restart:",
                "fixed-block:",
                "date-now:",
                "dynamic-block:",
            ]
        );
        assert!(is_program_rpc("task-report:t:r"));
        assert!(is_program_rpc("fixed-block:0123456789abcdef"));
        assert!(!is_program_rpc("confirm:card-1"));
    }

    #[test]
    fn origin_is_the_single_fact_for_all_three_kinds() {
        let relay = program("任务报回", "task-report:t:r", "steer");
        assert!(is_program_message(&relay));
        assert!(!is_typed_user_message(&relay));
        assert!(!is_kind_message(&relay));

        let user = Message::user_text_with_request_id(
            "用户打的字",
            "b3a7c5e1-0f6a-4a7b-9c2d-8e4f1a6b0c3d",
        );
        assert!(!is_program_message(&user));
        assert!(is_typed_user_message(&user));
        assert!(!is_kind_message(&user));

        let kind = Message::assistant(vec![], "deepseek", "deepseek-flash");
        assert!(!is_program_message(&kind));
        assert!(!is_typed_user_message(&kind));
        assert!(is_kind_message(&kind));
    }

    /// 同一份消息集合，五个消费方要判得一样。五处都只读这两个 helper
    /// （ledger/dream/memory 索引用 is_typed_user_message，inbox 放回与气泡读 origin=user，
    /// session_host 的卡片回答用 is_typed_user_message，fixed_block 的 real_user 也用它）。
    #[test]
    fn shared_fixture_is_judged_the_same_by_all_five_consumers() {
        let typed = Message::user_text_with_request_id("用户的话", "uuid-1")
            .with_origin(MessageOrigin::User);
        let kind = Message::assistant(vec![], "deepseek", "deepseek-flash");
        let program = program("任务报回", "task-report:t:r", "steer");
        let relay_with_user_shape =
            Message::user_text_with_request_id("程序注入但 rpc 像 uuid", "uuid-2")
                .with_origin(MessageOrigin::program("follow-up"));

        for (message, user, is_program, is_kind) in [
            (&typed, true, false, false),
            (&kind, false, false, true),
            (&program, false, true, false),
            (&relay_with_user_shape, false, true, false),
        ] {
            // ledger（原话核对）、dream（读窗口）、memory 索引、session_host（卡片回答）、
            // fixed_block（真实用户消息）——五处同一个判断。
            assert_eq!(is_typed_user_message(message), user);
            assert_eq!(is_program_message(message), is_program);
            assert_eq!(is_kind_message(message), is_kind);
        }
    }

    #[test]
    fn origin_wins_over_legacy_rpc_shape() {
        // 程序注入但 rpcId 不长在前缀表里：以 origin 为准，不再按形状误判。
        let injected = program("程序注入的说明", "assignment:t1", "follow-up");
        assert!(is_program_message(&injected));
        // 用户话但 rpcId 带冒号：origin=user 就是用户说的。
        let user = Message::user_text_with_request_id("用户的话", "page:context:1")
            .with_origin(MessageOrigin::User);
        assert!(is_typed_user_message(&user));
        assert!(!is_program_message(&user));
    }

    #[test]
    fn old_logs_fall_back_to_the_prefix_table_and_uuid_rule() {
        // 旧日志 = 反序列化后 origin 是 Unknown；这里显式清掉模拟。
        let old_relay = Message::user_text_with_request_id("旧日志任务报回", "task-report:t:r")
            .with_origin(MessageOrigin::Unknown);
        assert!(is_program_message(&old_relay));
        assert!(!is_typed_user_message(&old_relay));

        let old_user = Message::user_text_with_request_id(
            "旧日志用户话",
            "b3a7c5e1-0f6a-4a7b-9c2d-8e4f1a6b0c3d",
        )
        .with_origin(MessageOrigin::Unknown);
        assert!(!is_program_message(&old_user));
        assert!(is_typed_user_message(&old_user));

        let old_kind = Message::assistant(vec![], "deepseek", "deepseek-flash")
            .with_origin(MessageOrigin::Unknown);
        assert!(is_kind_message(&old_kind));
        // 缺 rpcId 的旧用户消息：旧规则不认（没 uuid 就不知道是不是用户打的）。
        let old_anon = Message::user_text("没有 rpcId").with_origin(MessageOrigin::Unknown);
        assert!(!is_typed_user_message(&old_anon));
    }

    #[test]
    fn fixed_block_is_a_program_message_not_a_user_bubble() {
        // 旧日志形状（没有 origin）：靠前缀表回退。
        let message =
            Message::user_text_with_request_id("页面清单", "fixed-block:0123456789abcdef")
                .with_origin(MessageOrigin::Unknown);
        assert!(is_program_message(&message));
        let user = Message::user_text_with_request_id("普通用户话", "user-rpc-1");
        assert!(!is_program_message(&user));
    }
}

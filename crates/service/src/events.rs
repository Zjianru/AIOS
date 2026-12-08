//! 会话日志事件到服务事件的投影：失败原因、上下文占用和分页选择。

use crate::protocol::{FailureCause, ServiceEvent};

/// events 的分页选择（beforeSeq 不含本条；照 DSH history.ts:124-140）。
pub(crate) fn page_events(
    all: &[session::Event],
    before_seq: Option<u64>,
    max_messages: usize,
    min_messages: Option<usize>,
    min_turns: Option<usize>,
) -> (Vec<&session::Event>, bool) {
    if all.is_empty() {
        return (Vec::new(), false);
    }
    // beforeSeq 是「不含本条」的上界（照 DSH history.ts:124-140）；省略 = 日志末端之后。
    let exclusive_end = match before_seq {
        Some(seq) => seq,
        None => all.last().map(|event| event.seq + 1).unwrap_or(0),
    };
    if exclusive_end == 0 {
        return (Vec::new(), false);
    }
    let min_messages = min_messages.unwrap_or(50).min(max_messages);
    let min_turns = min_turns.unwrap_or(2).max(1);
    // 恢复区间里的历史不进页面分页（区间唯一来源是 session::rewound_ranges）。
    let rewound = session::rewound_ranges(all);
    let mut selected: Vec<&session::Event> = Vec::new();
    let mut messages = 0_usize;
    let mut turns = 0_usize;
    for event in all
        .iter()
        .filter(|event| event.seq < exclusive_end && !session::is_rewound(event.seq, &rewound))
        .rev()
    {
        selected.push(event);
        match &event.kind {
            session::EventKind::UserMessage { .. }
            | session::EventKind::AssistantMessage { .. } => messages += 1,
            session::EventKind::TurnStart { .. } => turns += 1,
            _ => {}
        }
        if messages >= max_messages {
            break;
        }
        if matches!(event.kind, session::EventKind::TurnStart { .. })
            && messages >= min_messages
            && turns >= min_turns
        {
            break;
        }
    }
    selected.reverse();
    let first_seq = selected.first().map(|event| event.seq).unwrap_or(0);
    let has_more = first_seq > all[0].seq;
    (selected, has_more)
}

/// 会话日志事件 → 服务事件（data = 日志事件的字段，不含 type 标签）。
pub(crate) fn service_event(event: &session::Event) -> ServiceEvent {
    let mut data = serde_json::to_value(&event.kind).unwrap_or(serde_json::Value::Null);
    if let Some(object) = data.as_object_mut() {
        object.remove("type");
    }
    fill_legacy_origins(&event.kind, &mut data);
    ServiceEvent {
        seq: event.seq,
        time: event.time,
        event_type: event.kind.type_name().to_owned(),
        data,
        cause: failure_cause(&event.kind),
    }
}

/// 旧日志的消息没有来源字段：在推送口用唯一 helper 回退后补上，
/// 页面只读 origin（不再自己维护一份 rpcId 前缀表）。
fn fill_legacy_origins(kind: &session::EventKind, data: &mut serde_json::Value) {
    let messages: Vec<(&model::Message, &mut serde_json::Value)> = match kind {
        session::EventKind::UserMessage { message, .. }
        | session::EventKind::AssistantMessage { message, .. } => data
            .get_mut("message")
            .map(|value| vec![(message, value)])
            .unwrap_or_default(),
        session::EventKind::InboxSpliced { inserted, .. } => {
            let Some(array) = data
                .get_mut("inserted")
                .and_then(|value| value.as_array_mut())
            else {
                return;
            };
            inserted
                .iter()
                .zip(array.iter_mut())
                .filter(|(_, value)| value.is_object())
                .collect()
        }
        _ => return,
    };
    for (message, value) in messages {
        if !message.origin.is_unknown() {
            continue;
        }
        let resolved = agent::resolved_origin(message);
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "origin".to_owned(),
                serde_json::to_value(resolved).unwrap_or(serde_json::Value::Null),
            );
        }
    }
}

/// 失败原因分类只从日志里的 turn/end 事实派生（页面不按 code 猜）。
pub(crate) fn failure_cause(kind: &session::EventKind) -> Option<FailureCause> {
    let session::EventKind::TurnEnd { reason, .. } = kind else {
        return None;
    };
    // 设置里屏蔽了正在跑的模型：这一轮以 hook 原因停下，失败块和 MODEL_DISABLED 同一类。
    if let session::TurnEndReason::Aborted {
        reason: session::AbortCause::Hook { reason },
    } = reason
        && reason == "model-disabled"
    {
        return Some(FailureCause::Masked);
    }
    let session::TurnEndReason::Error { error } = reason else {
        return None;
    };
    Some(match error.code.as_str() {
        "MODEL_DISABLED" => FailureCause::Masked,
        "KEYRING" => FailureCause::Keyring,
        // QUOTA 归凭证类（下一步是检查账户）。
        "AUTH" | "MISSING_CREDENTIAL" | "QUOTA" => FailureCause::Credential,
        // 任务授权读不出来：不是模型失败，也不按厂商错误重试。
        "TASK_AUTHORIZATION" => FailureCause::TaskAuthorizationUnavailable,
        _ => FailureCause::Model,
    })
}

/// 从一条服务事件里读上下文占用（assistant/message 的 usage 的 prompt 部分）。
pub(crate) fn context_used(event: &ServiceEvent) -> Option<u64> {
    if event.event_type != "assistant/message" {
        return None;
    }
    let usage = event.data.get("usage")?;
    let field = |name: &str| {
        usage
            .get(name)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };
    Some(field("inputTokens") + field("cacheReadTokens") + field("cacheWriteTokens"))
}

/// 从一条服务事件里读八块上下文（assistant/message 的 contextParts.blocks）。
pub(crate) fn context_blocks(event: &ServiceEvent) -> Option<crate::protocol::ContextBlocksView> {
    if event.event_type != "assistant/message" {
        return None;
    }
    let blocks = event.data.get("contextParts")?.get("blocks")?;
    let blocks: session::ContextBlocks = serde_json::from_value(blocks.clone()).ok()?;
    Some(context_blocks_view(&blocks))
}

/// 从一条服务事件里读八块合计（assistant/message 的 contextParts.estimated）。
pub(crate) fn context_estimated(event: &ServiceEvent) -> Option<u64> {
    if event.event_type != "assistant/message" {
        return None;
    }
    event.data.get("contextParts")?.get("estimated")?.as_u64()
}

/// 从一条服务事件里读八块逐项（assistant/message 的 contextParts.sections）。
pub(crate) fn context_sections(
    event: &ServiceEvent,
) -> Option<Vec<crate::protocol::ContextBlockView>> {
    if event.event_type != "assistant/message" {
        return None;
    }
    let sections = event.data.get("contextParts")?.get("sections")?;
    let sections: Vec<session::ContextBlock> = serde_json::from_value(sections.clone()).ok()?;
    Some(context_sections_view(&sections))
}

/// 八块合计（估算差额用）；和线上 estimated 同一个口径。
pub(crate) fn blocks_total(blocks: &session::ContextBlocks) -> u64 {
    blocks.basic
        + blocks.capability
        + blocks.role
        + blocks.memory
        + blocks.material
        + blocks.annotations
        + blocks.history
        + blocks.tool_results
}

/// 会话里的八块估算 → 线上形状。
pub(crate) fn context_blocks_view(
    blocks: &session::ContextBlocks,
) -> crate::protocol::ContextBlocksView {
    crate::protocol::ContextBlocksView {
        basic: blocks.basic,
        capability: blocks.capability,
        role: blocks.role,
        memory: blocks.memory,
        material: blocks.material,
        annotations: blocks.annotations,
        history: blocks.history,
        tool_results: blocks.tool_results,
    }
}

/// 会话里的逐项清单 → 线上形状；旧日志 sections=None。
pub(crate) fn context_sections_view(
    sections: &[session::ContextBlock],
) -> Vec<crate::protocol::ContextBlockView> {
    sections
        .iter()
        .map(|section| crate::protocol::ContextBlockView {
            key: section.key.clone(),
            tokens: section.tokens,
            count: section.count,
            note: section.note.clone(),
            items: section
                .items
                .iter()
                .map(|item| crate::protocol::ContextBlockItemView {
                    label: item.label.clone(),
                    tokens: item.tokens,
                    note: item.note.clone(),
                })
                .collect(),
        })
        .collect()
}

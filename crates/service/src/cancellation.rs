//! 取消结算的读投影：只从任务行里已保存的取消和结算事实聚合，不另存、不推断。

use tasks::{CancellationSettlementState, Task, TaskId};

/// 一个任务（或一轮取消的范围）当前的结算观感。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CancellationView {
    pub state: CancellationSettlementState,
    pub message: String,
}

/// 按范围里每个成员的已保存结算汇总；任一项未确认就是未确认，尚未收完就是收束中。
///
/// 只有整轮范围内每个成员都确认收束，才把这一轮报成已取消。旧取消记录没有结算事实时
/// 返回 None，读面保留原来的显示，不补签终态。
pub(crate) fn view(task: &Task, all: &[Task]) -> Option<CancellationView> {
    view_with(task, |id| {
        all.iter().find(|candidate| &candidate.id == id).cloned()
    })
}

pub(crate) fn view_with(
    task: &Task,
    find: impl Fn(&TaskId) -> Option<Task>,
) -> Option<CancellationView> {
    let cancelled = task.cancelled.as_ref()?;
    let settlement = cancelled.settlement.as_ref()?;
    let (state, reason) = match cancelled.scope.as_ref() {
        Some(scope) => {
            let mut unconfirmed: Option<String> = None;
            let mut settling = false;
            for id in scope {
                let member_settlement = find(id)
                    .and_then(|member| member.cancelled)
                    .and_then(|cancelled| cancelled.settlement);
                match member_settlement {
                    None => {
                        if unconfirmed.is_none() {
                            unconfirmed = Some("范围里的成员没有结算事实".to_owned());
                        }
                    }
                    Some(member) => match member.state {
                        CancellationSettlementState::Unconfirmed => {
                            if unconfirmed.is_none() {
                                unconfirmed = Some(
                                    member
                                        .reason
                                        .unwrap_or_else(|| "原执行收束未确认".to_owned()),
                                );
                            }
                        }
                        CancellationSettlementState::Settling => settling = true,
                        CancellationSettlementState::Cancelled => {}
                    },
                }
            }
            if let Some(reason) = unconfirmed {
                (CancellationSettlementState::Unconfirmed, reason)
            } else if settling {
                (CancellationSettlementState::Settling, String::new())
            } else {
                (CancellationSettlementState::Cancelled, String::new())
            }
        }
        None => (
            settlement.state,
            settlement.reason.clone().unwrap_or_default(),
        ),
    };
    let message = match state {
        CancellationSettlementState::Settling => {
            if reason.is_empty() {
                "取消已登记，正在收束原执行。".to_owned()
            } else {
                format!("取消已登记，正在收束：{reason}")
            }
        }
        CancellationSettlementState::Unconfirmed => {
            if reason.is_empty() {
                "取消已登记；没能确认原执行已经停下。".to_owned()
            } else {
                format!("取消已登记；{reason}")
            }
        }
        CancellationSettlementState::Cancelled => "已确认取消，受影响的工作不再推进。".to_owned(),
    };
    Some(CancellationView { state, message })
}

/// 协议里的稳定状态词。
pub(crate) fn state_key(state: CancellationSettlementState) -> &'static str {
    match state {
        CancellationSettlementState::Settling => "settling",
        CancellationSettlementState::Cancelled => "cancelled",
        CancellationSettlementState::Unconfirmed => "unconfirmed",
    }
}

/// 现有状态文字：收束中 / 未确认 / 已取消。
pub(crate) fn state_text(state: CancellationSettlementState) -> &'static str {
    match state {
        CancellationSettlementState::Settling => "收束中",
        CancellationSettlementState::Cancelled => "已取消",
        CancellationSettlementState::Unconfirmed => "未确认",
    }
}

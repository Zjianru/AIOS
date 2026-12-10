use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use session::{AbortCause, EventKind, InboxTarget, LlmFailure, TurnEndReason};

use crate::capabilities::HookEvent;
use crate::error::AgentError;
use crate::{AgentEvent, TurnOutcome};
use model::ErrorCode;

/// 请求层单次重试上限；恢复时间比它更远才交给任务级等待。
const TASK_RESUME_THRESHOLD_MS: i64 = 10_000;

use super::step::run_step;
use super::*;

pub(super) async fn kick(inner: Arc<Inner>) {
    loop {
        let has_input = inner
            .inbox
            .lock()
            .expect("agent 收件箱锁被毒化")
            .has_pending();
        if !has_input {
            break;
        }
        if !matches!(run_turn(&inner).await, Ok(true)) {
            break;
        }
    }
    let status_turn = inner.state.lock().expect("agent 状态锁被毒化").last_turn;
    if let Err(error) = inner
        .capabilities
        .dispatch(&HookEvent::Status {
            turn: status_turn,
            host: inner.as_ref(),
        })
        .await
    {
        let _ = error;
    }
    settle_idle(&inner);
}

/// 收敛到 Idle；如果取消之后有人唤过，就立刻再起一个驱动。
pub(super) fn settle_idle(inner: &Arc<Inner>) {
    let (turn, wake) = {
        let mut state = inner.state.lock().expect("agent 状态锁被毒化");
        let turn = match &state.phase {
            Phase::Running { turn, .. } => *turn,
            Phase::Idle => state.last_turn,
        };
        state.last_turn = turn;
        let wake = std::mem::take(&mut state.wake_requested);
        (turn, wake)
    };
    let has_pending = inner
        .inbox
        .lock()
        .expect("agent 收件箱锁被毒化")
        .has_pending();
    if wake && has_pending {
        restart_kick(inner, turn);
        return;
    }
    // 仅测试可见的同步缝：让边界单测能精确停在「预检完成、最终临界区之前」。
    #[cfg(test)]
    {
        let hook = inner
            .settle_hook
            .lock()
            .expect("settle hook 锁被毒化")
            .clone();
        if let Some(hook) = hook {
            hook();
        }
    }
    // 收尾临界区：在同一把 state 锁里重查一次 wake 再转 Idle。
    let mut state = inner.state.lock().expect("agent 状态锁被毒化");
    let wake_now = std::mem::take(&mut state.wake_requested);
    if wake_now {
        drop(state);
        restart_kick(inner, turn);
        return;
    }
    state.phase = Phase::Idle;
    // 冻结与 running 同一步收掉：放到 Running 里的那一轮模型到这里才清。
    inner.model.end_turn();
    drop(state);
    inner.idle_notify.notify_waiters();
    // 空闲也是原轮结束追加已经返回的事实：按轮停止的等待者据此复查日志。
    inner.turn_settled.notify_waiters();
}

pub(super) fn restart_kick(inner: &Arc<Inner>, turn: u64) {
    let mut state = inner.state.lock().expect("agent 状态锁被毒化");
    // phase 翻真之前先冻结本轮模型：外面看到 running 时，frozen_model 已经有值。
    // 窗口解析在 run_turn 里做一次，避免同轮读两遍设置。
    inner.freeze_turn(None);
    state.phase = Phase::Running {
        abort: Arc::new(AtomicBool::new(false)),
        cause: Arc::new(Mutex::new(None)),
        turn,
    };
    drop(state);
    tokio::spawn(kick(Arc::clone(inner)));
}

pub(super) async fn run_turn(inner: &Arc<Inner>) -> Result<bool, AgentError> {
    // 新轮的轮号和 abort/cause 归属在 TurnStart 提交前就装进同一份 phase：
    // 提交窗口里迟到的旧轮目标按 seen < turn 只结算旧轮，不会碰新轮的 Arc；
    // 页面带来的新轮目标（seen == turn）能正常绑定。归属若留到 append 返回之后，
    // 窗口里旧目标会命中当前轮的 seen == *turn 并对同一个 Arc 置位，误停后继轮。
    let (previous_turn, previous_abort, previous_cause, turn, abort, cause) = {
        let mut state = inner.state.lock().expect("agent 状态锁被毒化");
        match &state.phase {
            Phase::Running { abort, cause, turn } => {
                let previous_turn = *turn;
                let previous_abort = Arc::clone(abort);
                let previous_cause = Arc::clone(cause);
                let turn = previous_turn + 1;
                let abort = Arc::new(AtomicBool::new(false));
                let cause = Arc::new(Mutex::new(None));
                state.phase = Phase::Running {
                    abort: Arc::clone(&abort),
                    cause: Arc::clone(&cause),
                    turn,
                };
                (
                    previous_turn,
                    previous_abort,
                    previous_cause,
                    turn,
                    abort,
                    cause,
                )
            }
            Phase::Idle => return Ok(false),
        }
    };
    // step 是这一轮内的局部计数：每轮从 1 开始，不跨 turn 携带（T004 审 K1）。
    let mut step = 0u64;
    // 先只提交日志。提交失败时本次新轮归属还没有任何对外事实，可以回滚。
    let before = match inner.append_committed(&[EventKind::TurnStart { turn }]) {
        Ok(before) => before,
        Err(error) => {
            // 只在 phase 仍是本次装上的新轮时回滚；旧归属原样放回，驱动按原轮收尾。
            let mut state = inner.state.lock().expect("agent 状态锁被毒化");
            if matches!(&state.phase, Phase::Running { turn: current, .. } if *current == turn) {
                state.phase = Phase::Running {
                    abort: previous_abort,
                    cause: previous_cause,
                    turn: previous_turn,
                };
            }
            return Err(error);
        }
    };
    // 日志已提交：TurnStart 从广播开始就是公开事实。广播/钩子失败也不能盲回滚轮号；
    // 这种分支会留下已提交、没有 steps 和 TurnEnd 的一轮，停轮结算最多只能到未确认，
    // 已置位的取消请求不能当成已停下。
    inner
        .after_append(before, &[EventKind::TurnStart { turn }])
        .await?;
    let resolution = inner.resolve_turn_resolution();
    {
        // 同一把 state 锁里冻结模型、推进轮号；锁序和退出时一致（state → model）。
        let mut state = inner.state.lock().expect("agent 状态锁被毒化");
        inner.freeze_turn(resolution);
        if let Phase::Running { turn: current, .. } = &mut state.phase {
            *current = turn;
        }
    }

    let mut turn_end: Option<TurnEndReason> = None;
    let steps = run_turn_steps(inner, turn, &mut step, &abort, &cause, &mut turn_end).await;

    let (reason, outcome) = match &steps {
        Ok(()) => {
            let reason = turn_end.unwrap_or_else(|| TurnEndReason::Error {
                error: LlmFailure {
                    code: "UNKNOWN".to_owned(),
                    message: "turn ended without a reason".to_owned(),
                    resume_at_ms: None,
                },
            });
            let outcome = TurnOutcome::from(&reason);
            (reason, outcome)
        }
        Err(error) => {
            let reason = TurnEndReason::Error {
                error: LlmFailure {
                    code: error.code(),
                    message: error.to_string(),
                    resume_at_ms: task_resume_at(&error),
                },
            };
            let outcome = TurnOutcome::from(&reason);
            (reason, outcome)
        }
    };
    inner
        .capabilities
        .dispatch(&HookEvent::TurnStopping {
            turn,
            host: inner.as_ref(),
            reason: &reason,
        })
        .await?;
    let appended = inner.append(&[EventKind::TurnEnd { turn, reason }]).await;
    // 结束追加已经返回（成功或失败）：唤醒按轮停止的等待者；事实仍从日志读。
    inner.turn_settled.notify_waiters();
    #[expect(
        clippy::let_underscore_must_use,
        reason = "轮次结束事件只作展示；收尾写入结果仍照常返回"
    )]
    let _ = inner.events.send(AgentEvent::TurnEnded { turn, outcome });
    appended?;
    let mut result = match steps {
        Ok(()) => Ok(inner
            .inbox
            .lock()
            .expect("agent 收件箱锁被毒化")
            .has_pending()),
        Err(error) => Err(error),
    };
    // T004.3 审计 fix-now 1：取消之后、收尾之前投递的消息会被 latch；若把
    // has_pending 带回 kick，就会用同一个已 abort 的 Phase 空转。按「abort 置位」
    // （不看 reason：cancel 也可能落在正常完成之后）收敛到 settle_idle；settle 会
    // 用新 Phase（新 abort）重开驱动，领取取消后投递的输入。
    if abort.load(Ordering::SeqCst) {
        result = Ok(false);
    }
    // 收尾检查与 settle_idle 的 wake_requested 快照之间只有一个显式让出点
    // （tokio::task::yield_now），除此之外没有别的 await；让排队中的
    // FollowUp/Steer 能在 settle 之前落地（确定性回归靠这个点，不靠 sleep）。
    tokio::task::yield_now().await;
    result
}

/// 一轮里不断开 step：turn 开始时领取一条 follow-up，加上全部 next-step；
/// 之后的 step 只领取 next-step。执行了工具、轮次还没结束时继续开下一步。
pub(super) async fn run_turn_steps(
    inner: &Arc<Inner>,
    turn: u64,
    step: &mut u64,
    abort: &Arc<AtomicBool>,
    cause: &Arc<Mutex<Option<AbortCause>>>,
    turn_end: &mut Option<TurnEndReason>,
) -> Result<(), AgentError> {
    let mut target = InboxTarget::NextTurn;
    loop {
        if let Some(reason) = take_abort_cause(abort, cause) {
            *turn_end = Some(TurnEndReason::Aborted { reason });
            return Ok(());
        }
        let claimed = inner.claim_input(target, turn).await?;
        if turn_end.is_some() && claimed.is_empty() {
            return Ok(());
        }
        if *step == 0 && claimed.is_empty() {
            *turn_end = Some(TurnEndReason::Completed);
            return Ok(());
        }
        *step += 1;
        let step_number = *step;
        inner
            .append(&[EventKind::StepStart {
                turn,
                step: step_number,
            }])
            .await?;
        let outcome = run_step(inner, turn, step_number, claimed, abort).await;
        let end = match outcome {
            Ok(end) => end,
            Err(error) => {
                if let Err(cleanup_error) = inner
                    .append(&[EventKind::StepEnd {
                        turn,
                        step: step_number,
                    }])
                    .await
                {
                    return Err(AgentError::StepCleanup {
                        first: error.to_string(),
                        second: cleanup_error.to_string(),
                    });
                }
                return Err(error);
            }
        };
        inner
            .append(&[EventKind::StepEnd {
                turn,
                step: step_number,
            }])
            .await?;
        match end {
            StepEnd::Continue => {}
            StepEnd::Completed => {
                if !matches!(turn_end.as_ref(), Some(TurnEndReason::MaxTokens)) {
                    *turn_end = Some(TurnEndReason::Completed);
                }
            }
            StepEnd::MaxTokens => {
                if !matches!(turn_end.as_ref(), Some(TurnEndReason::MaxTokens)) {
                    *turn_end = Some(TurnEndReason::MaxTokens);
                }
            }
            StepEnd::Aborted => {
                let reason = take_abort_cause(abort, cause).unwrap_or(AbortCause::User);
                *turn_end = Some(TurnEndReason::Aborted { reason });
                // 中断就是这一轮的结尾：下一步的注入消息留在收件箱，等下一轮；
                // 继续开 step 会带着已置位的 abort 再记一次 User 中断，盖掉真正的原因。
                return Ok(());
            }
        }
        if turn_end.is_some()
            && inner
                .inbox
                .lock()
                .expect("agent 收件箱锁被毒化")
                .next_step_is_empty()
        {
            return Ok(());
        }
        target = InboxTarget::NextStep;
    }
}

/// 取走这一轮的中断原因；abort 已置位但没有记录时按用户取消（兼容旧路径）。
fn take_abort_cause(abort: &AtomicBool, cause: &Mutex<Option<AbortCause>>) -> Option<AbortCause> {
    if !abort.load(Ordering::SeqCst) {
        return None;
    }
    let mut slot = cause.lock().expect("agent 中断原因锁被毒化");
    Some(slot.take().unwrap_or(AbortCause::User))
}

/// 只有 429/402 对应的 RATE_LIMIT/QUOTA、且恢复时间比请求层单次上限更远时，
/// 才把绝对时刻交给任务级等待；其它错误/时间保持 None。
fn task_resume_at(error: &AgentError) -> Option<i64> {
    let AgentError::Model(model_error) = error else {
        return None;
    };
    if !matches!(model_error.code, ErrorCode::RateLimit | ErrorCode::Quota) {
        return None;
    }
    let resume = model_error.resume_at_ms?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())?;
    (resume.saturating_sub(now) > TASK_RESUME_THRESHOLD_MS).then_some(resume)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model_error(code: ErrorCode, resume_at_ms: Option<i64>) -> AgentError {
        let mut error = model::ModelError::new(code, "测试错误");
        error.resume_at_ms = resume_at_ms;
        AgentError::Model(error)
    }

    fn now_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis()
            .try_into()
            .unwrap()
    }

    #[test]
    fn only_long_rate_or_quota_errors_reach_task_wait() {
        let now = now_ms();
        assert_eq!(
            task_resume_at(&model_error(
                ErrorCode::RateLimit,
                Some(now + TASK_RESUME_THRESHOLD_MS + 1)
            )),
            Some(now + TASK_RESUME_THRESHOLD_MS + 1)
        );
        assert!(task_resume_at(&model_error(ErrorCode::Quota, Some(now + 20_000))).is_some());
        assert!(
            task_resume_at(&model_error(
                ErrorCode::RateLimit,
                Some(now + TASK_RESUME_THRESHOLD_MS)
            ))
            .is_none(),
            "正好 10s 仍归请求层"
        );
        assert!(
            task_resume_at(&model_error(ErrorCode::RateLimit, Some(now - 1_000))).is_none(),
            "过去的时间不安排"
        );
        assert!(
            task_resume_at(&model_error(ErrorCode::Server, Some(now + 20_000))).is_none(),
            "5xx 不安排"
        );
        assert!(task_resume_at(&model_error(ErrorCode::RateLimit, None)).is_none());
    }
}

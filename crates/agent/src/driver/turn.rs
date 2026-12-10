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
    let wake = {
        let mut state = inner.state.lock().expect("agent 状态锁被毒化");
        // 结算不推进 last_turn/ended_turn：没提交 TurnStart 的预留轮在空闲时撤回，
        // 已提交开始的轮在 TurnStart 提交点已经记入 last_turn。
        std::mem::take(&mut state.wake_requested)
    };
    let has_pending = inner
        .inbox
        .lock()
        .expect("agent 收件箱锁被毒化")
        .has_pending();
    if wake && has_pending {
        restart_kick(inner);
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
        restart_kick(inner);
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

pub(super) fn restart_kick(inner: &Arc<Inner>) {
    let mut state = inner.state.lock().expect("agent 状态锁被毒化");
    // 已经接领但还没开始提交的后继沿用同一轮号和同一份 abort/cause：唤醒窗口里
    // 通过正式 owner 送达的取消不能因为重开驱动而换掉。只有真的空闲/上一轮已结束
    // 才在已提交的最高轮之后接领新轮。
    let reserved = matches!(&state.phase, Phase::Running { turn, .. } if *turn > state.last_turn);
    if !reserved {
        inner.reserve_next_turn(&mut state);
    }
    drop(state);
    tokio::spawn(kick(Arc::clone(inner)));
}

pub(super) async fn run_turn(inner: &Arc<Inner>) -> Result<bool, AgentError> {
    // phase.turn 是驱动已接领的轮：大于 last_turn 表示接领了但 TurnStart 还没
    // 从同步提交返回，沿用同一轮号和同一份 abort/cause（唤醒窗口里正式 owner 送来
    // 的取消必须作用到即将开跑的轮，不能因重开驱动换 Arc 丢掉）。等于 last_turn
    // 且 ended_turn 相同表示上一轮已结束，这里接领 last_turn + 1：新 Arc，旧轮的
    // 取消不落到未来轮。last_turn 只在提交返回 Ok 后追平，显式目标也只在那之后可见。
    let (rollback_turn, abort, cause, turn) = {
        let mut state = inner.state.lock().expect("agent 状态锁被毒化");
        let last = state.last_turn;
        match &state.phase {
            Phase::Idle => return Ok(false),
            Phase::Running { turn, abort, cause } if *turn > last => {
                let turn = *turn;
                let abort = Arc::clone(abort);
                let cause = Arc::clone(cause);
                (last, abort, cause, turn)
            }
            Phase::Running { turn, .. } if *turn == last && state.ended_turn == Some(*turn) => {
                let turn = last + 1;
                let abort = Arc::new(AtomicBool::new(false));
                let cause = Arc::new(Mutex::new(None));
                state.phase = Phase::Running {
                    abort: Arc::clone(&abort),
                    cause: Arc::clone(&cause),
                    turn,
                };
                (last, abort, cause, turn)
            }
            // 活轮上再进 run_turn（同一驱动不应发生）：不在活轮上叠开第二轮。
            Phase::Running { .. } => return Ok(false),
        }
    };
    // step 是这一轮内的局部计数：每轮从 1 开始，不跨 turn 携带（T004 审 K1）。
    let mut step = 0u64;
    // 先只提交日志。提交失败时本次新轮归属还没有任何对外事实，可以回滚轮号；
    // 同一份 Arc 留在 phase 上，窗口里已送达的取消只属于这次没开始的接领。
    // 真实提交成功的信号由原 owner 在 store 的同步成功点发布：写入/同步失败与
    // 空追加都不会走到这里；发布只写原子，不重入、不取 state/store 锁。
    let before = match inner.append_committed_with_notice(
        &[EventKind::TurnStart { turn }],
        &|_events| {
            inner.committed_turn.store(turn, Ordering::SeqCst);
        },
    ) {
        Ok(before) => {
            {
                // TurnStart 同步提交返回 Ok（写入、fsync、追加钩子都已返回）后
                // last_turn 追平；提交尝试、失败和超时都不提前给显式目标控制权。
                let mut state = inner.state.lock().expect("agent 状态锁被毒化");
                if matches!(&state.phase, Phase::Running { turn: current, .. } if *current == turn)
                {
                    state.last_turn = turn;
                }
            }
            before
        }
        Err(error) => {
            {
                let mut state = inner.state.lock().expect("agent 状态锁被毒化");
                if matches!(&state.phase, Phase::Running { turn: current, .. } if *current == turn)
                {
                    state.phase = Phase::Running {
                        abort: Arc::clone(&abort),
                        cause: Arc::clone(&cause),
                        turn: rollback_turn,
                    };
                }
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
        // 同一把 state 锁里冻结模型；锁序和退出时一致（state → model）。
        let _state = inner.state.lock().expect("agent 状态锁被毒化");
        inner.freeze_turn(resolution);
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
    // TurnEnd 也拆成提交与发布：同步提交成功返回后立即记下这一轮已离开活轮；
    // 广播/钩子失败不回滚已提交事实。提交失败不置 ended_turn，结算只能报未确认。
    let end_kind = EventKind::TurnEnd { turn, reason };
    let appended = match inner.append_committed(std::slice::from_ref(&end_kind)) {
        Ok(before) => {
            {
                let mut state = inner.state.lock().expect("agent 状态锁被毒化");
                if matches!(&state.phase, Phase::Running { turn: current, .. } if *current == turn)
                {
                    state.ended_turn = Some(turn);
                }
            }
            // 结束记录已提交：唤醒按轮停止的等待者；事实仍从日志读。
            inner.turn_settled.notify_waiters();
            #[expect(
                clippy::let_underscore_must_use,
                reason = "轮次结束事件只作展示；收尾写入结果仍照常返回"
            )]
            let _ = inner.events.send(AgentEvent::TurnEnded { turn, outcome });
            inner
                .after_append(before, std::slice::from_ref(&end_kind))
                .await
        }
        Err(error) => {
            // 结束记录没有提交：等待者同样按日志复查，但结论只能到未确认。
            inner.turn_settled.notify_waiters();
            #[expect(
                clippy::let_underscore_must_use,
                reason = "轮次结束事件只作展示；收尾写入结果仍照常返回"
            )]
            let _ = inner.events.send(AgentEvent::TurnEnded { turn, outcome });
            Err(error)
        }
    };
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

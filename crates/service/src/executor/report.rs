//! 报告与 relay：工具上报落点、relay/停止后收尾与回合结束事实。

use super::*;

/// ：写任务当前要求版本的 ready 报告 → 结果卡「待你核」/页头 review。
///
/// relay 给结果卡加 card_state:review、task-read 给页头 review 共用这一处判断。
pub(crate) fn is_review_report(task: &Task, report: &Report) -> bool {
    report.state == ReportState::Ready
        && report.version == task.requirement_version()
        && crate::result_cards::write_scope_display(task).is_some()
}

/// 被把关任务的候选报告排第几次：全部 Ready 报告同一个口径（结果卡和页头判定共用）。
pub(crate) fn ready_report_ordinal(task: &Task, report_id: &ReportId) -> Option<u64> {
    task.reports
        .iter()
        .filter(|report| report.state == ReportState::Ready)
        .position(|report| &report.id == report_id)
        .map(|index| index as u64 + 1)
}

/// ：报告状态映射到协议视图（页头只在 taskStatusOf 一处把词定出来）。
pub(crate) fn task_read_report_state(state: ReportState) -> TaskReadReportState {
    match state {
        ReportState::Ready => TaskReadReportState::Ready,
        ReportState::Blocked => TaskReadReportState::Blocked,
        ReportState::Failed => TaskReadReportState::Failed,
        ReportState::Waiting => TaskReadReportState::Waiting,
    }
}

/// ：报告来源映射到协议视图（package 的 blocked 是「没开跑」，agent 的是「卡住了」）。
pub(crate) fn task_read_report_origin(origin: ReportOrigin) -> TaskReadReportOrigin {
    match origin {
        ReportOrigin::Package => TaskReadReportOrigin::Package,
        ReportOrigin::Agent => TaskReadReportOrigin::Agent,
        ReportOrigin::Executor => TaskReadReportOrigin::Executor,
        ReportOrigin::Program => TaskReadReportOrigin::Program,
    }
}

pub(crate) fn report_origin_key(origin: ReportOrigin) -> &'static str {
    match origin {
        ReportOrigin::Package => "package",
        ReportOrigin::Agent => "agent",
        ReportOrigin::Executor => "executor",
        ReportOrigin::Program => "program",
    }
}

pub(crate) fn report_state_key(state: ReportState) -> &'static str {
    match state {
        ReportState::Ready => "ready",
        ReportState::Blocked => "blocked",
        ReportState::Failed => "failed",
        ReportState::Waiting => "waiting",
    }
}

/// 检查里一条文字判据的核验结果（核验 Attempt 的只读 ThinAgent 在 task_report 里报）。
pub(crate) struct GateCriteriaResult {
    /// 对应 checks.items 的下标。
    pub index: usize,
    pub passed: bool,
    /// 候选里读到的证据（进结果卡的逐条证据）。
    pub evidence: String,
}

/// relay 摘要最多 600 字；更长时带原始字数（照 DSH resultRelay）。
pub(crate) fn relay_summary(text: &str) -> (String, Option<usize>) {
    let chars = text.chars().count();
    if chars > 600 {
        (text.chars().take(600).collect(), Some(chars))
    } else {
        (text.to_owned(), None)
    }
}

/// task-report 程序消息带的事件规则（原 KIND_POLICY 第 8 条）。
const TASK_REPORT_RULE: &str = "When ThinAgent is blocked or hands back, relay briefly what it is missing or asking; the user decides, so do not make the decision for them.";
/// gate-verdict 程序消息带的事件规则（原 KIND_POLICY 第 13、17 条；milestone 和程序门共用）。
const GATE_VERDICT_RULE: &str = "When a milestone card comes back needing fixes, call task_continue once for the step it checks and pass the user's words as note; do not dispatch that step again. If the user's words go beyond the original requirement, do not call task_continue: ask the user to change the requirement first. A program gate's card shows no judge buttons: the program judges; if its last check is undetermined or was interrupted, tell the user why and ask whether to re-run or change commands, and call gate_check_again once only if they say re-run; never call task_continue for a program gate and never judge it yourself.";
/// upstream-changed 程序消息带的事件规则（原 KIND_POLICY 第 14 条）。
const UPSTREAM_CHANGED_RULE: &str = "When a notice says an upstream task has a new result, call task_continue once for the downstream task it names; do not ask the user and do not dispatch it again: it only checks its existing result against the new upstream result.";

impl TaskRuntime {
    /// 把一条 relay Steer 进发起的 Kind 会话；那个会话不是当前根会话时 Later。
    pub(crate) async fn deliver_relay(self: &Arc<Self>, claim: EffectClaim) {
        let (task, body, request_id) = match self.relay_message(&claim) {
            Ok(Some(parts)) => parts,
            Ok(None) => {
                self.finish_or_fail(&claim, Ok(()));
                return;
            }
            Err(error) => {
                self.finish_or_fail(&claim, Err(error));
                return;
            }
        };
        // 测试钩子：在 Kind append 前模拟进程停掉，效果行原样留给下一次启动。
        if self.crash_before_relay.swap(false, Ordering::SeqCst) {
            self.shutting_down.store(true, Ordering::SeqCst);
            return;
        }
        if task.cancelled_message().is_some() {
            best_effort("取消任务不投 relay", self.store.complete_effect(&claim));
            return;
        }
        let target = task.conversation.as_str();
        let Some(inner) = self.inner.upgrade() else {
            self.later(&claim);
            return;
        };
        let guard = inner.lock().await;
        let Some(host) = guard.as_ref() else {
            drop(guard);
            self.later(&claim);
            return;
        };
        if host.agent().id().as_str() != target {
            drop(guard);
            self.later(&claim);
            return;
        }
        let message = UserMessage::text(body.to_string()).as_program("steer");
        let sent = host
            .send_message(&request_id, message, DeliveryMode::Steer)
            .await;
        drop(guard);
        match sent {
            Ok(_) => best_effort("relay 完成没写进任务库", self.store.complete_effect(&claim)),
            Err(error) => best_effort(
                "relay 失败没写进任务库",
                self.store
                    .fail_effect(&claim, &error.to_string(), Self::now()),
            ),
        }
    }

    /// 取消效果泵到的最后一步——由原执行 owner 停下还在跑的工作，并按原 Attempt
    /// 的正式终态与宿主/资源收束写下结算；确认不了就如实记未确认，不替原执行补签。
    pub(crate) async fn deliver_cancel(self: &Arc<Self>, claim: EffectClaim) {
        let EffectPayload::Cancel { task_id } = &claim.payload else {
            best_effort("取消载荷不对", self.store.complete_effect(&claim));
            return;
        };
        let task_id = task_id.clone();
        let task = match self.store.task(&task_id) {
            Ok(Some(task)) => task,
            Ok(None) => {
                best_effort("取消任务不在了", self.store.complete_effect(&claim));
                return;
            }
            Err(error) => {
                best_effort(
                    "取消任务读不出来",
                    self.store
                        .fail_effect(&claim, &error.to_string(), Self::now()),
                );
                return;
            }
        };
        let Some(cancelled) = task.cancelled.clone() else {
            best_effort("取消事实没了", self.store.complete_effect(&claim));
            return;
        };
        let Some(settlement) = cancelled.settlement.clone() else {
            // 旧取消记录没有结算事实：照旧立即掐断宿主，不事后补签终态。
            self.abort_cancel_hosts(&task_id).await;
            self.notify_changed(&task_id);
            best_effort(
                "取消效果完成没写进任务库",
                self.store.complete_effect(&claim),
            );
            return;
        };
        let Some(attempt_id) = settlement.attempt_id else {
            // 从未开过跑的任务没有要停的执行；这条取消已经由原事务直接记成已取消。
            self.notify_cancel_readers(&task_id);
            best_effort(
                "取消效果完成没写进任务库",
                self.store.complete_effect(&claim),
            );
            return;
        };
        match settlement.state {
            tasks::CancellationSettlementState::Cancelled => {}
            tasks::CancellationSettlementState::Unconfirmed => {
                // 崩溃重放或迟到恢复：只有原 owner 再次拿到正面收束证据，才把未确认
                // 升级为已取消；仍然确认不了就保持未确认，不拿 Attempt 已结束代替。
                if let Ok(reason) = self.settle_running_cancel(&task_id, attempt_id).await {
                    best_effort(
                        "取消结算升级没写进任务库",
                        self.store.settle_cancellation(
                            &task_id,
                            cancelled.at,
                            attempt_id,
                            tasks::CancellationSettlementState::Cancelled,
                            reason,
                            Self::now(),
                        ),
                    );
                }
            }
            tasks::CancellationSettlementState::Settling => {
                let result = self.settle_running_cancel(&task_id, attempt_id).await;
                let (state, reason) = match result {
                    Ok(reason) => (tasks::CancellationSettlementState::Cancelled, reason),
                    Err(gaps) => (tasks::CancellationSettlementState::Unconfirmed, Some(gaps)),
                };
                best_effort(
                    "取消结算没写进任务库",
                    self.store.settle_cancellation(
                        &task_id,
                        cancelled.at,
                        attempt_id,
                        state,
                        reason,
                        Self::now(),
                    ),
                );
            }
        }
        self.notify_cancel_readers(&task_id);
        best_effort(
            "取消效果完成没写进任务库",
            self.store.complete_effect(&claim),
        );
    }

    /// 结算事实写在被取消的成员上，页头和 Flow 读的却是这一轮的目标及范围汇总：
    /// 沿取消记录的 from 链把同一份变化也通知给还在看这轮取消的页面。
    fn notify_cancel_readers(&self, task_id: &TaskId) {
        let mut current = Some(task_id.clone());
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = current {
            if !seen.insert(id.as_str().to_owned()) {
                break;
            }
            self.notify_changed(&id);
            current = match self.store.task(&id) {
                Ok(Some(task)) => task.cancelled.and_then(|cancelled| cancelled.from),
                Ok(None) => None,
                Err(error) => {
                    // 只影响再往上的页面刷新；成员自己的变化已经发出，结算事实不回滚。
                    // 读失败要留可观察信号，不能静默当成链到头。
                    eprintln!("取消结算往上看来源时任务 {id} 读不出来：{error}");
                    None
                }
            };
        }
    }

    /// 找一个任务上原 Attempt 的收束：原宿主（含报告后保留的宿主）或原门 job owner
    /// 给正式结果；没有宿主时只认原会话里已结算的作业事实。只有 Attempt 正式终态、
    /// 宿主空闲并关写者、已观察作业全部结束且没有未收束进程，才算停稳。
    async fn settle_running_cancel(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
    ) -> Result<Option<String>, String> {
        let Some(attempt) = self.original_attempt(task_id, attempt_id) else {
            return Err("原 Attempt 已不在任务库，取消收束没有原身份可核".to_owned());
        };
        if let Some(running) = self.running_for(task_id, attempt_id) {
            if running.retained {
                return self
                    .stop_retained_cancel_host(task_id, &attempt, &running)
                    .await;
            }
            let stop = self
                .stop_active_host(task_id, &attempt, &running, None, || {})
                .await;
            let mut gaps = Vec::new();
            if let Some(error) = &stop.stop_write_error {
                gaps.push(error.clone());
            }
            let persisted_terminal = self
                .original_attempt(task_id, attempt_id)
                .is_some_and(|attempt| attempt.ended_at.is_some());
            let host_confirmed = stop
                .host_shutdown
                .is_some_and(|shutdown| shutdown.idle && shutdown.writer_closed);
            let jobs_confirmed =
                stop.outcomes
                    .iter()
                    .all(|(_, outcome)| *outcome == tools::JobStopOutcome::Terminated)
                    && stop.observed_jobs.iter().all(|(job_id, _)| {
                        stop.outcomes.iter().any(|(stopped, _)| stopped == job_id)
                    });
            let leftovers = stop
                .host
                .agent()
                .reap_background_processes(tools::OrphanScope::All)
                .leftovers;
            if !persisted_terminal {
                gaps.push("停止后仍读不到原 Attempt 的正式终态".to_owned());
            }
            if !host_confirmed {
                gaps.push("原宿主没有确认空闲并关闭会话写者".to_owned());
            }
            if !jobs_confirmed {
                gaps.push("原后台作业没有确认全部结束".to_owned());
            }
            if !leftovers.is_empty() {
                gaps.push("原宿主仍有未收束进程".to_owned());
            }
            if gaps.is_empty() {
                self.finish_red_line_host(
                    &stop.task_id,
                    stop.attempt_id,
                    &stop.conversation,
                    &stop.host,
                    stop.host_shutdown,
                );
                return Ok(Some("原执行已停止".to_owned()));
            }
            return Err(gaps.join("；"));
        }
        if let Some(gate_stop) = self.stop_gate_for_cancel(task_id, attempt_id).await {
            let completion_confirmed = gate_stop
                .completion
                .as_ref()
                .is_some_and(|completion| completion.confirmed);
            let persisted_terminal = self
                .original_attempt(task_id, attempt_id)
                .is_some_and(|attempt| attempt.ended_at.is_some());
            if gate_stop.outcome != GateStopOutcome::Unconfirmed
                && completion_confirmed
                && persisted_terminal
            {
                return Ok(Some("原检查已正式结束".to_owned()));
            }
            let mut gaps = Vec::new();
            if gate_stop.outcome == GateStopOutcome::Unconfirmed {
                gaps.push("原检查命令收束未确认".to_owned());
            }
            if !completion_confirmed {
                gaps.push("原检查的正式结果未确认".to_owned());
            }
            if !persisted_terminal {
                gaps.push("原 Attempt 没有正式终态".to_owned());
            }
            return Err(gaps.join("；"));
        }
        if attempt.ended_at.is_some() {
            // 原宿主/门不在时只认已存在、能绑定同一执行的正式事实：正式认定这次
            // Attempt 没开成会话，才没有可停的执行。其余（含已报告、后台可能先被
            // 保留而宿主随后消失）没有同一执行的正式收束结果，保留未确认。会话里
            // job/registered 与 job/settled 的差集受登记时序和结算写入影响，不是
            // 原 owner 的实际终止观测，不能拿来补签。
            if attempt.end == Some(AttemptEnd::NotOpened) {
                return Ok(Some("原执行没有开成会话".to_owned()));
            }
            return Err(
                "原执行已结束，但原宿主/门已不在，读不到同一执行的正式收束；未确认它已停"
                    .to_owned(),
            );
        }
        Err("原 Attempt 还开着，但找不到原执行；未确认它已停".to_owned())
    }

    /// 报告后保留的宿主：按原轮的后台 job 停一次，再做有界宿主收尾。原 job owner 的
    /// 逐项结果与宿主自己的空闲/放锁事实都确认后才算停稳。
    async fn stop_retained_cancel_host(
        &self,
        task_id: &TaskId,
        attempt: &Attempt,
        running: &RunningThin,
    ) -> Result<Option<String>, String> {
        let mut gaps = Vec::new();
        // 保留的宿主通常已随报告结束 Attempt；漏写终态的仍按原停止事实补一次。
        if attempt.ended_at.is_none()
            && let Err(error) = self.store.stop_attempt(task_id, attempt.id, Self::now())
        {
            gaps.push(format!("原 Attempt 停止事实没写进任务库：{error}"));
        }
        let stop = self
            .kill_retained_background(task_id, attempt.id, "任务被取消", || {})
            .await;
        let (host, conversation, observed_jobs, outcomes) = match &stop {
            Some(stop) => (
                Arc::clone(&stop.host),
                stop.conversation.clone(),
                stop.observed_jobs.clone(),
                stop.outcomes.clone(),
            ),
            // 原后台轮在检查与 kill 之间已消失：宿主还在，但没有原 job owner 的逐项
            // 终止结果。保留宿主收尾事实，终态不能由这里补签。
            None => (
                Arc::clone(&running.host),
                running.host.agent().id().as_str().to_owned(),
                Vec::new(),
                Vec::new(),
            ),
        };
        match &stop {
            None => gaps
                .push("原宿主已不再持有保留的后台轮，读不到原 job owner 的正式终止结果".to_owned()),
            Some(stop) if stop.outcomes.is_empty() => {
                gaps.push("原 job owner 没有交出可核的终止结果".to_owned());
            }
            Some(_) => {}
        }
        let shutdown = Self::settle_host_bounded(&host).await;
        let persisted_terminal = self
            .original_attempt(task_id, attempt.id)
            .is_some_and(|attempt| attempt.ended_at.is_some());
        let host_confirmed =
            shutdown.is_some_and(|shutdown| shutdown.idle && shutdown.writer_closed);
        let jobs_confirmed = outcomes
            .iter()
            .all(|(_, outcome)| *outcome == tools::JobStopOutcome::Terminated)
            && observed_jobs
                .iter()
                .all(|job_id| outcomes.iter().any(|(stopped, _)| stopped == job_id));
        let still_running: Vec<String> = host
            .agent()
            .running_jobs()
            .into_iter()
            .map(|job| job.id)
            .collect();
        if !persisted_terminal {
            gaps.push("停止后仍读不到原 Attempt 的正式终态".to_owned());
        }
        if !host_confirmed {
            gaps.push("原宿主没有确认空闲并关闭会话写者".to_owned());
        }
        if !jobs_confirmed {
            gaps.push("原后台作业没有确认全部结束".to_owned());
        }
        if !still_running.is_empty() {
            gaps.push(format!(
                "原宿主仍有在跑的后台作业：{}",
                still_running.join("、")
            ));
        }
        let leftovers = host
            .agent()
            .reap_background_processes(tools::OrphanScope::All)
            .leftovers;
        if !leftovers.is_empty() {
            gaps.push(format!(
                "原宿主仍有未收束进程：{}",
                leftovers
                    .iter()
                    .map(|process| process.pid.to_string())
                    .collect::<Vec<_>>()
                    .join("、")
            ));
        }
        if gaps.is_empty() {
            self.finish_red_line_host(task_id, attempt.id, &conversation, &host, shutdown);
            return Ok(Some("原执行已停止".to_owned()));
        }
        Err(gaps.join("；"))
    }

    /// 旧取消记录（没有结算事实）的原行为：立即掐断这个任务还活着的宿主，不等资源收束。
    async fn abort_cancel_hosts(&self, task_id: &TaskId) {
        let hosts = {
            let running = self.running.lock().expect("thinagent 表锁被毒化");
            running
                .iter()
                .filter(|(_, entry)| entry.task_id == *task_id)
                .map(|(conversation, entry)| {
                    (
                        conversation.clone(),
                        Arc::clone(&entry.host),
                        entry.attempt_id,
                    )
                })
                .collect::<Vec<_>>()
        };
        for (conversation, host, attempt_id) in hosts {
            host.agent().cancel_with(session::AbortCause::User);
            host.agent().stop_background_jobs(STOPPED_JOB_REASON).await;
            let sweep = host
                .agent()
                .reap_background_processes(tools::OrphanScope::All);
            self.record_leftovers_on_delivery(task_id, &sweep);
            self.cancel_background_limit(attempt_id);
            self.forget_running(&conversation);
            self.release_seat(task_id.as_str());
        }
    }

    /// 拼一条 relay 的正文和 request id；报告和停止共用 task_report 的形状。
    ///
    /// 返回 Ok(None)：载荷指向的任务已经不在了，效果行直接收掉。
    pub(crate) fn relay_message(
        &self,
        claim: &EffectClaim,
    ) -> Result<Option<(Task, Value, String)>, String> {
        let task_id = match &claim.payload {
            EffectPayload::Relay { task_id, .. } | EffectPayload::Stop { task_id, .. } => task_id,
            EffectPayload::GateVerdict { gate_task, .. } => gate_task,
            EffectPayload::UpstreamChanged { upstream_task, .. } => upstream_task,
            EffectPayload::Launch { .. }
            | EffectPayload::Delivery { .. }
            | EffectPayload::Notice { .. }
            | EffectPayload::Restart { .. }
            | EffectPayload::AppointmentWake { .. }
            | EffectPayload::BackgroundLimit { .. }
            | EffectPayload::Cancel { .. }
            | EffectPayload::UsageResume { .. } => {
                return Err("relay 载荷不是 relay".to_owned());
            }
        };
        let Some(task) = self
            .store
            .task(task_id)
            .map_err(|error| error.to_string())?
        else {
            return Ok(None);
        };
        let stage = self
            .store
            .stage(&task.id)
            .map_err(|error| error.to_string())?;
        match &claim.payload {
            EffectPayload::Relay {
                report_id,
                released,
                ..
            } => {
                let Some(report) = task.reports.iter().find(|report| report.id == *report_id)
                else {
                    return Err(format!("任务 {} 没有报告 {report_id}", task.id));
                };
                let (summary, chars) = relay_summary(&report.summary);
                let mut body = json!({
                    "kind": "task_report",
                    "task": {
                        "id": task.id.as_str(),
                        "title": task.title,
                        "stage": stage_key(stage),
                    },
                    "origin": report_origin_key(report.origin),
                    "state": report_state_key(report.state),
                    "summary": summary,
                });
                if let Some(chars) = chars {
                    body["chars"] = json!(chars);
                }
                if let Some(question) = &report.question {
                    body["question"] = json!(question);
                }
                // ：这份 ready 报告自动放出的下游（程序事实一行）。
                if !released.is_empty() {
                    body["auto_started"] = json!(released);
                }
                body["rule"] = json!(TASK_REPORT_RULE);
                // 写任务的结果卡：写入范围、改动清单和固定一行。只有当前版本的 ready 报告
                // 才给「待你核」的卡状态（阶段仍由 task.stage 报待检查）。
                // 交付时把当时的工作树定成一份（开始快照 vs 交付提交）：卡片、交付记录和
                // 浮框都读这一份，读的时候不碰工作树；命令改的也算。
                let capture_failure = if report.state == ReportState::Ready
                    && report.origin == ReportOrigin::Agent
                    && task.write_scope.is_some()
                {
                    crate::snapshot::capture_delivery(&self.data_dir, &task, &report.id).err()
                } else {
                    None
                };
                let mut diff = task.write_scope.as_ref().map(|_| {
                    crate::snapshot::delivery_diff(&self.data_dir, &task, Some(&report.id), false)
                });
                // 交付记录没写进去：没有交付提交可读，不能悄悄退回当前工作树
                // （那样卡上的数字会跟着工作树变）。照实说「改动没比出来」，并记 ops。
                if let Some(error) = &capture_failure
                    && let Some(diff) = diff.as_mut()
                {
                    diff.summary.failure = Some(error.clone());
                    diff.summary.files.clear();
                }
                if let Some(error) = capture_failure.as_deref().or_else(|| {
                    diff.as_ref()
                        .and_then(|diff| diff.summary.failure.as_deref())
                }) {
                    self.record_diff_failure(&task, report, error);
                }
                if let Some(scope) = crate::result_cards::write_scope_display(&task)
                    && let Some(diff) = diff.as_ref()
                {
                    body["changed_line"] = json!(
                        diff.summary
                            .delivery_line(crate::snapshot::has_start_snapshot(
                                &self.data_dir,
                                &task
                            ))
                    );
                    body["changed"] = json!(
                        diff.summary
                            .files
                            .iter()
                            .map(|file| file.path.clone())
                            .collect::<Vec<_>>()
                    );
                    body["write_scope"] = json!(scope);
                    if is_review_report(&task, report) {
                        body["card_state"] = json!("review");
                    }
                }
                // F3：任务这次 Attempt 里最新 office_create 回执的结构化出图事实，
                // 随结果卡给 Kind（真 ThinAgent 的 office_create 不在 Kind 轮的工具步里）。
                if let Some(attempt) = task.attempt(report.attempt_id)
                    && let Some(conversation) = &attempt.conversation
                    && let Ok(session_id) = SessionId::parse(conversation.as_str())
                    && let Ok(snapshot) =
                        session::SessionStore::open_read_only(&self.data_dir, &session_id)
                {
                    let visuals = crate::result_cards::visual_receipts(
                        snapshot.events(),
                        task.effective_cwd(),
                    );
                    if visuals.as_object().is_some_and(|map| !map.is_empty()) {
                        body["visuals"] = visuals;
                    }
                }
                // 第二层提醒行：删掉/整个覆盖了开始快照里就有的文件（D197 ④），
                // 加 task_report 的 outside（世界外没改、带建议）。卡上不列文件清单；
                // 差异比不出来时不知道删没删，removed_or_overwritten 返回空。
                let mut attention = Vec::new();
                if task.write_scope.is_some()
                    && let Some(diff) = diff.as_ref()
                {
                    attention.extend(crate::delivery::attention_of(&diff.summary));
                }
                for change in &report.outside {
                    attention.push(crate::delivery::DeliveryAttention {
                        kind: "outside".to_owned(),
                        path: change.path.clone(),
                        suggestion: Some(change.suggestion.clone()),
                    });
                }
                if task.write_scope.is_some() || !attention.is_empty() {
                    body["attention"] = json!(attention);
                }
                // 开了 bash 的写任务：卡上照实标明 bash 的改动也算在差异里（D85）。
                if task.bash {
                    body["bash_note"] = json!(BASH_NOTE);
                }
                // 开了工作树：卡上写路径，用户和 Kind 去核时知道改动在哪。
                if let Some(worktree) = &task.worktree_state {
                    body["worktree_path"] = json!(worktree.root.to_string_lossy());
                }
                // ：门结果卡的里程碑事实；被把关任务的卡标「等核查」。
                if let Some(gate_facts) = self.gate_card_facts(&task, report) {
                    body["gate"] = gate_facts;
                }
                // ：程序门结果卡的命令/版本/判定/逐条检查事实。
                if task.is_program_gate() {
                    let verdict = task.verdict_for_gate_report(&report.id);
                    body["program_gate"] = json!({
                        "commands": task.gate_commands().iter().map(|command| json!({
                            "command": command.command,
                            "timeout_ms": command.timeout_ms,
                        })).collect::<Vec<_>>(),
                        "commands_version": task.commands_version(),
                        "judged_by": verdict.map(|verdict| match verdict.judged_by {
                            tasks::VerdictSource::User => "user",
                            tasks::VerdictSource::Program => "program",
                        }),
                        "conclusion": verdict.map(|verdict| match verdict.conclusion {
                            GateConclusion::Pass => "pass",
                            GateConclusion::NeedsFix => "needs_fix",
                            GateConclusion::Undetermined => "undetermined",
                        }),
                        "checks": report.checks,
                    });
                }
                // 里程碑检查结果卡：当前版逐条项与逐条结果、各版理由（版本链页面用）。
                if !task.is_program_gate()
                    && task.has_gate_checks()
                    && let Some(frozen) = task.gate_checks()
                {
                    let current = frozen.current();
                    body["gate_checks"] = json!({
                        "version": frozen.version,
                        "requirement_version": frozen.requirement_version,
                        "reason": current.reason,
                        "items": current
                            .items
                            .iter()
                            .enumerate()
                            .map(|(index, item)| json!({
                                "index": index,
                                "kind": gate_check_kind_key(item.kind),
                                "text": item.text,
                                "command": item.command,
                            }))
                            .collect::<Vec<_>>(),
                        "results": report.checks,
                        "versions": frozen
                            .versions
                            .iter()
                            .map(|version| json!({
                                "version": version.version,
                                "requirement_version": version.requirement_version,
                                "reason": version.reason,
                                "at": version.at,
                                "items": version
                                    .items
                                    .iter()
                                    .enumerate()
                                    .map(|(index, item)| json!({
                                        "index": index,
                                        "kind": gate_check_kind_key(item.kind),
                                        "text": item.text,
                                        "command": item.command,
                                    }))
                                    .collect::<Vec<_>>(),
                            }))
                            .collect::<Vec<_>>(),
                    });
                }
                // ：卡上要能分清这张结果卡是哪份报告（门判定只作用在它判的那份上）。
                body["report_id"] = json!(report.id.as_str());
                // ：这份报告绑的要求版本（小标题版本 >1 时加「· 第 N 版要求」）。
                body["requirement_version"] = json!(report.version);
                // 结果卡上的「你说的」：只给任务自己的卡；子任务/门卡不重复。
                if task.parent.is_none() && !task.is_gate() && !task.is_program_gate() {
                    let up_to = usize::try_from(report.version).unwrap_or(usize::MAX);
                    let quoted: Vec<(usize, &str)> = task
                        .versions
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| index + 1 <= up_to)
                        .filter_map(|(index, version)| {
                            version.quote.as_deref().map(|quote| (index + 1, quote))
                        })
                        .collect();
                    if let Some((_, first)) = quoted.first() {
                        body["quote"] = json!({ "text": first, "from": Value::Null });
                        let later: Vec<Value> = quoted
                            .iter()
                            .skip(1)
                            .map(|(version, quote)| json!({ "version": version, "text": quote }))
                            .collect();
                        if !later.is_empty() {
                            body["later_quotes"] = json!(later);
                        }
                    }
                }
                let request_id = format!("task-report:{}:{}", task.id, report.id);
                Ok(Some((task, body, request_id)))
            }
            EffectPayload::Stop { attempt_id, .. } => {
                let summary = format!(
                    "用户立即停了任务 {} 的第 {} 次 Attempt。",
                    task.id, attempt_id
                );
                let body = json!({
                    "kind": "task_report",
                    "task": {
                        "id": task.id.as_str(),
                        "title": task.title,
                        "stage": stage_key(stage),
                    },
                    "origin": "executor",
                    "state": "stopped",
                    "summary": summary,
                });
                let request_id = format!("task-stop:{}:{}", task.id, attempt_id);
                Ok(Some((task, body, request_id)))
            }
            EffectPayload::GateVerdict { gate_report, .. } => {
                let gate = self
                    .store
                    .task(&task.id)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| format!("任务 {} 不在了", task.id))?;
                let Some(verdict) = gate.verdict_for_gate_report(gate_report).cloned() else {
                    return Err(format!("门 {} 没有报告 {gate_report} 的判定", gate.id));
                };
                let Some(need) = gate.needs.first() else {
                    return Err(format!("门 {} 没有把关对象", gate.id));
                };
                let guarded = self
                    .store
                    .task(&need.from)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| format!("被把关任务 {} 不在了", need.from))?;
                let gate_report_fact = gate.reports.iter().find(|report| report.id == *gate_report);
                let mut body = json!({
                    "kind": "gate_verdict",
                    "gate": {"id": gate.id.as_str(), "title": gate.title},
                    "conclusion": match verdict.conclusion {
                        tasks::GateConclusion::Pass => "pass",
                        tasks::GateConclusion::NeedsFix => "needs_fix",
                        tasks::GateConclusion::Undetermined => "undetermined",
                    },
                    "candidate": {
                        "task": {"id": guarded.id.as_str(), "title": guarded.title},
                        "report_id": verdict.candidate.report_id.as_str(),
                        "requirement_version": verdict.candidate.requirement_version,
                    },
                    "note": verdict.note,
                    "judged_by": match verdict.judged_by {
                        tasks::VerdictSource::User => "user",
                        tasks::VerdictSource::Program => "program",
                    },
                    "commands_version": verdict.commands_version,
                    "checks": gate_report_fact.map(|report| report.checks.clone()).unwrap_or_default(),
                    "summary": gate_report_fact.map(|report| report.summary.clone()).unwrap_or_default(),
                });
                body["rule"] = json!(GATE_VERDICT_RULE);
                let request_id = format!("gate-verdict:{}:{}", gate.id, gate_report);
                Ok(Some((gate, body, request_id)))
            }
            EffectPayload::UpstreamChanged {
                upstream_task,
                downstream_task,
                upstream_report,
            } => {
                let upstream = self
                    .store
                    .task(upstream_task)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| format!("上游任务 {upstream_task} 不在了"))?;
                let downstream = self
                    .store
                    .task(downstream_task)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| format!("下游任务 {downstream_task} 不在了"))?;
                let report = upstream
                    .reports
                    .iter()
                    .find(|report| report.id == *upstream_report)
                    .ok_or_else(|| format!("上游任务没有报告 {upstream_report}"))?;
                let mut body = json!({
                    "kind": "upstream_changed",
                    "upstream": {
                        "id": upstream.id.as_str(),
                        "title": upstream.title,
                        "report_id": report.id.as_str(),
                        "requirement_version": report.version,
                        "summary": report.summary,
                    },
                    "downstream": {"id": downstream.id.as_str(), "title": downstream.title},
                });
                body["rule"] = json!(UPSTREAM_CHANGED_RULE);
                let request_id = format!(
                    "upstream-changed:{}:{}:{}",
                    upstream.id, downstream.id, upstream_report
                );
                Ok(Some((upstream, body, request_id)))
            }
            EffectPayload::Launch { .. }
            | EffectPayload::Delivery { .. }
            | EffectPayload::Notice { .. }
            | EffectPayload::Restart { .. }
            | EffectPayload::AppointmentWake { .. }
            | EffectPayload::BackgroundLimit { .. }
            | EffectPayload::Cancel { .. }
            | EffectPayload::UsageResume { .. } => Err("relay 载荷不是 relay".to_owned()),
        }
    }

    /// turn 结束但还没上报：照 DSH 合成 waiting；有最后一段回复就带它，没有就提示去问。
    pub(crate) async fn turn_ended(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        conversation: &SessionId,
        outcome: agent::TurnOutcome,
    ) {
        let Ok(Some(task)) = self.store.task(task_id) else {
            return;
        };
        if task.latest_attempt().map(|attempt| attempt.id) != Some(attempt_id) {
            return;
        }
        // 停止已经把这个 Attempt 的结果定死：取消后的收尾不再合成 waiting。
        if task
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_some())
        {
            self.release_seat(task_id.as_str());
            self.cancel_background_limit(attempt_id);
            return;
        }
        if task.latest_report().is_some_and(|report| {
            matches!(
                report.state,
                ReportState::Ready | ReportState::Blocked | ReportState::Failed
            )
        }) {
            self.release_seat(task_id.as_str());
            self.cancel_background_limit(attempt_id);
            return;
        }
        // 本轮的授权不可确认：收尾的 Waiting 进展用这次失败原因，不继承上一段旧回复。
        // 只改这一种已确认的失败收尾；正常 Waiting、过去报告、停/取消/用量等待分支不变。
        let waiting_summary = match &outcome {
            agent::TurnOutcome::Error { code, message, .. } if code == "TASK_AUTHORIZATION" => {
                Some(message.clone())
            }
            _ => None,
        };
        if let agent::TurnOutcome::Error {
            resume_at_ms: Some(resume_at),
            ..
        } = outcome
            && self
                .store
                .begin_usage_wait(
                    task_id,
                    attempt_id,
                    resume_at,
                    &task.model.connection,
                    Self::now(),
                )
                .is_ok()
        {
            // 用量等待写 waiting 报告、不排 relay，所以不叫醒 Kind；卡/页头走 task-changed + task-read。
            self.cancel_background_limit(attempt_id);
            let running = self
                .running
                .lock()
                .expect("thinagent 表锁被毒化")
                .remove(conversation.as_str());
            if let Some(entry) = running {
                entry.host.shutdown().await;
            }
            self.session_relinquished.notify_waiters();
            self.release_seat(task_id.as_str());
            self.notify_changed(task_id);
            return;
        }
        // 用户自己停或红线控制停：都不算 ThinAgent 没上报，不合成 waiting；
        // 后续准入由同一暂停/原 owner 处理。
        if self.last_turn_was_user_aborted(conversation)
            || self.last_turn_was_red_line_aborted(conversation)
        {
            self.release_seat(task_id.as_str());
            self.cancel_background_limit(attempt_id);
            return;
        }
        // 收尾停：turn 结束还没报，先走 的 waiting 合成，再把这个 Attempt 记成 stopped。
        if self.after_report_requested(conversation) {
            self.release_seat(task_id.as_str());
            self.cancel_background_limit(attempt_id);
            self.settle_after_report(task_id, attempt_id, conversation);
            return;
        }
        // 这一轮结束了但还有后台命令：不报「在等」、Attempt 不结束、席位留着，
        // 落一条 30 分钟到点；命令完了会叫醒模型开新一轮，新一轮结束时再判。
        if let Some(turn) = self.background_turn_of(conversation) {
            self.schedule_background_limit(task_id, attempt_id, turn);
            self.wake();
            return;
        }
        self.cancel_background_limit(attempt_id);
        self.release_seat(task_id.as_str());
        let summary = waiting_summary.unwrap_or_else(|| self.last_assistant_text(conversation));
        self.record_waiting_summary(task_id, attempt_id, &summary);
        self.wake();
    }

    /// 这个会话最后一轮是不是用户取消的（停下这一轮；立即停会先把 Attempt 记成结束，走不到这里）。
    pub(crate) fn last_turn_was_user_aborted(&self, conversation: &SessionId) -> bool {
        let Ok(store) = session::SessionStore::open_read_only(&self.data_dir, conversation) else {
            return false;
        };
        store
            .events()
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                session::EventKind::TurnEnd { reason, .. } => Some(matches!(
                    reason,
                    session::TurnEndReason::Aborted {
                        reason: session::AbortCause::User
                    }
                )),
                _ => None,
            })
            .unwrap_or(false)
    }

    /// 这个会话最后一轮是不是红线控制停的（不是用户停；立即停会先把 Attempt 记成结束）。
    pub(crate) fn last_turn_was_red_line_aborted(&self, conversation: &SessionId) -> bool {
        let Ok(store) = session::SessionStore::open_read_only(&self.data_dir, conversation) else {
            return false;
        };
        store
            .events()
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                session::EventKind::TurnEnd { reason, .. } => Some(matches!(
                    reason,
                    session::TurnEndReason::Aborted {
                        reason: session::AbortCause::Hook { reason },
                    } if reason.starts_with(super::RED_LINE_ABORT_REASON_PREFIX)
                )),
                _ => None,
            })
            .unwrap_or(false)
    }

    /// 这个会话有没有收尾停标记（在跑表里查；会话摘掉之后就是 false）。
    pub(crate) fn after_report_requested(&self, conversation: &SessionId) -> bool {
        self.running
            .lock()
            .expect("thinagent 表锁被毒化")
            .get(conversation.as_str())
            .is_some_and(|entry| entry.host.agent().stop_after_report_requested())
    }

    /// 这个会话还开着的 agent 有没有后台命令；有就返回它起的轮号。
    pub(crate) fn background_turn_of(&self, conversation: &SessionId) -> Option<u64> {
        self.running
            .lock()
            .expect("thinagent 表锁被毒化")
            .get(conversation.as_str())
            .and_then(|entry| entry.host.agent().background_turn())
    }

    /// 落/续 30 分钟到点；同 Attempt 的旧行被新 due 覆盖。
    pub(crate) fn schedule_background_limit(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        turn: u64,
    ) {
        let due = Self::now() + self.background_limit_ms.load(Ordering::SeqCst);
        let payload = EffectPayload::BackgroundLimit {
            task_id: task_id.clone(),
            attempt_id,
            turn,
        };
        if let Err(error) = self.store.enqueue_effect(payload, due) {
            eprintln!("背景等待到点没排进效果表：{error}");
        }
    }

    /// 撤掉这个 Attempt 还没领的到点（新一轮/停止/终态）。
    pub(crate) fn cancel_background_limit(&self, attempt_id: AttemptId) {
        let key = format!("bg-limit:{attempt_id}");
        if let Err(error) = self.store.remove_effect(EffectKind::BackgroundLimit, &key) {
            eprintln!("背景等待到点取消失败：{error}");
        }
    }

    pub(crate) fn session_last_turn(&self, conversation: &SessionId) -> Option<u64> {
        let store = session::SessionStore::open_read_only(&self.data_dir, conversation).ok()?;
        store
            .events()
            .iter()
            .filter_map(|event| match &event.kind {
                session::EventKind::TurnStart { turn } => Some(*turn),
                _ => None,
            })
            .max()
    }

    /// 30 分钟到点。执行前核 Attempt 还是它、这一轮之后没开过新轮、后台命令
    /// 还是这一轮的；不成立就作废。还成立就杀掉、告诉模型、再合成「在等」。
    pub(crate) async fn deliver_background_limit(self: &Arc<Self>, claim: EffectClaim) {
        let EffectPayload::BackgroundLimit {
            task_id,
            attempt_id,
            turn,
        } = &claim.payload
        else {
            self.finish_or_fail(&claim, Err("background-limit 载荷不对".to_owned()));
            return;
        };
        let task_id = task_id.clone();
        let attempt_id = *attempt_id;
        let turn = *turn;
        let Ok(Some(task)) = self.store.task(&task_id) else {
            self.finish_or_fail(&claim, Ok(()));
            return;
        };
        let Some(attempt) = task.latest_attempt() else {
            self.finish_or_fail(&claim, Ok(()));
            return;
        };
        if attempt.id != attempt_id || attempt.ended_at.is_some() {
            self.finish_or_fail(&claim, Ok(()));
            return;
        }
        let Some(conversation) = attempt.conversation.clone() else {
            self.finish_or_fail(&claim, Ok(()));
            return;
        };
        let Ok(conversation) = session::SessionId::parse(conversation.as_str()) else {
            self.finish_or_fail(&claim, Ok(()));
            return;
        };
        if self.session_last_turn(&conversation) > Some(turn) {
            // 已经开过新一轮：旧到点作废，新一轮结束时会重新判。
            self.finish_or_fail(&claim, Ok(()));
            return;
        }
        let Some(running) = self.running_for(&task_id, attempt_id) else {
            self.finish_or_fail(&claim, Ok(()));
            return;
        };
        let agent = running.host.agent();
        if agent.background_turn() != Some(turn) {
            self.finish_or_fail(&claim, Ok(()));
            return;
        }
        let labels = agent.background_labels(turn);
        agent.kill_turn(turn, "跑了 30 分钟被停").await;
        // 这一轮被停的 job 已经结算；收掉它们进程组之外的后代，其余在跑的 job 不动。
        let _ = agent.reap_background_processes(tools::OrphanScope::Settled);
        let note = if labels.is_empty() {
            BACKGROUND_STOPPED_NOTE.to_owned()
        } else {
            format!("{BACKGROUND_STOPPED_NOTE}：{}", labels.join("、"))
        };
        let request_id = format!("background-limit:{task_id}:{attempt_id}:{turn}");
        if let Err(error) = running
            .host
            .send_message(
                &request_id,
                UserMessage::text(note.clone()).as_program("inject"),
                DeliveryMode::Inject,
            )
            .await
        {
            eprintln!("背景等待到点没把说明投进会话：{error}");
        }
        self.record_waiting_with_note(&task_id, attempt_id, &conversation, &note);
        self.release_seat(task_id.as_str());
        self.finish_or_fail(&claim, Ok(()));
        self.wake();
    }

    /// turn 结束还没报：照 合成 waiting（有最后一段回复就带它，没有就提示去问）。
    pub(crate) fn record_waiting(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        conversation: &SessionId,
    ) {
        let said = self.last_assistant_text(conversation);
        let _ = conversation;
        self.record_waiting_summary(task_id, attempt_id, &said);
    }

    /// 到点用固定说明合成等待（正文写哪些命令被停）。
    pub(crate) fn record_waiting_with_note(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        conversation: &SessionId,
        note: &str,
    ) {
        let _ = conversation;
        self.record_waiting_summary(task_id, attempt_id, note);
    }

    fn record_waiting_summary(&self, task_id: &TaskId, attempt_id: AttemptId, said: &str) {
        let summary = if said.trim().is_empty() {
            WAITING_FALLBACK.to_owned()
        } else {
            said.to_owned()
        };
        match self.store.record_report(
            task_id,
            attempt_id,
            NewReport {
                state: ReportState::Waiting,
                origin: ReportOrigin::Executor,
                summary,
                question: None,
                outside: Vec::new(),
            },
            Self::now(),
        ) {
            Ok(id) => self.fill_report_changed_count(task_id, attempt_id, &id),
            Err(error) => eprintln!("任务 {task_id} 的等待报告没写进去：{error}"),
        }
    }

    /// 收尾停的收尾：waiting 合成之后把这个 Attempt 记成 stopped，并从在跑表摘掉会话。
    ///
    /// 幂等：Attempt 已经结束、已经有终态报告、或已经不是最新 Attempt 时什么都不做。
    pub(crate) fn settle_after_report(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        conversation: &SessionId,
    ) {
        let Ok(Some(task)) = self.store.task(task_id) else {
            return;
        };
        if task.latest_attempt().map(|attempt| attempt.id) != Some(attempt_id) {
            return;
        }
        self.cancel_background_limit(attempt_id);
        if task
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_some())
        {
            return;
        }
        if task.latest_report().is_some_and(|report| {
            matches!(
                report.state,
                ReportState::Ready | ReportState::Blocked | ReportState::Failed
            )
        }) {
            return;
        }
        self.record_waiting(task_id, attempt_id, conversation);
        if let Err(error) =
            self.store
                .end_attempt(task_id, attempt_id, Self::now(), AttemptEnd::Stopped)
        {
            eprintln!("任务 {task_id} 的收尾停没记进任务库：{error}");
            return;
        }
        // 收尾停本身不杀后台命令；还有命令就保留宿主，之后立即停还能杀。
        let retained = self.retain_after_report(conversation.as_str());
        if !retained {
            self.forget_running(conversation.as_str());
        }
        self.release_seat(task_id.as_str());
        self.wake();
    }

    /// 收进程组漏掉的后代，把没收掉的挂到这份报告的交付事实上。
    fn reap_and_record_leftovers(
        &self,
        task_id: &TaskId,
        report_id: &ReportId,
        running: Option<&RunningThin>,
        scope: tools::OrphanScope,
    ) {
        let sweep = running
            .map(|entry| entry.host.agent().reap_background_processes(scope))
            .unwrap_or_default();
        self.record_leftover_processes(task_id, report_id, &sweep);
    }

    /// 停下时任务可能已经交过结果：把这次没收掉的进程挂到最近一份 ready 报告上。
    pub(crate) fn record_leftovers_on_delivery(
        &self,
        task_id: &TaskId,
        sweep: &tools::OrphanSweep,
    ) {
        if sweep.leftovers.is_empty() {
            return;
        }
        let Ok(Some(task)) = self.store.task(task_id) else {
            return;
        };
        let Some(report) = task.reports.iter().rev().find(|report| {
            report.state == ReportState::Ready && report.origin == ReportOrigin::Agent
        }) else {
            return;
        };
        self.record_leftover_processes(task_id, &report.id, sweep);
    }

    fn record_leftover_processes(
        &self,
        task_id: &TaskId,
        report_id: &ReportId,
        sweep: &tools::OrphanSweep,
    ) {
        if sweep.leftovers.is_empty() {
            return;
        }
        let processes = sweep
            .leftovers
            .iter()
            .map(|process| tasks::LeftoverProcess {
                pid: process.pid,
                command: process.command.clone(),
            })
            .collect();
        best_effort(
            "没收掉的进程没写进交付事实",
            self.store
                .set_report_leftover_processes(task_id, report_id, processes),
        );
        // 同一个扫描结果进运维日志：挂在这份报告那次 Attempt 的 trace 上。
        let attempt_id = self.store.task(task_id).ok().flatten().and_then(|task| {
            task.reports
                .iter()
                .find(|report| report.id == *report_id)
                .map(|report| report.attempt_id)
        });
        let link = attempt_id.and_then(|id| self.store.attempt_trace(task_id, id).ok().flatten());
        let fields = match link {
            Some(link) => monitor::TraceFields {
                trace_id: link.trace_id,
                span_id: monitor::span_id_for_call(&format!(
                    "sandbox-orphans:{}:{}",
                    task_id.as_str(),
                    report_id.as_str()
                )),
                parent_span_id: link
                    .dispatch_call_id
                    .as_deref()
                    .map(monitor::span_id_for_call),
                task_id: Some(task_id.as_str().to_owned()),
                origin_trace_id: link.origin_trace_id,
            },
            None => monitor::TraceFields {
                trace_id: monitor::trace_id_for_attempt(
                    task_id.as_str(),
                    attempt_id.unwrap_or(tasks::AttemptId(0)).0,
                ),
                span_id: monitor::span_id_for_call(&format!(
                    "sandbox-orphans:{}:{}",
                    task_id.as_str(),
                    report_id.as_str()
                )),
                parent_span_id: None,
                task_id: Some(task_id.as_str().to_owned()),
                origin_trace_id: None,
            },
        };
        crate::sandbox_ops::orphans_left(task_id.as_str(), &fields, sweep);
    }

    /// 交付差异比不出来：照实记 ops（phase=diff），挂在这次 Attempt 的 trace 下。
    /// 结果卡只说「改动没比出来」，不写「没有改动」，也不出删/覆盖提醒行。
    fn record_diff_failure(&self, task: &Task, report: &Report, error: &str) {
        let link = self
            .store
            .attempt_trace(&task.id, report.attempt_id)
            .ok()
            .flatten();
        let span = format!("sandbox-diff:{}:{}", task.id.as_str(), report.id.as_str());
        let fields = match link {
            Some(link) => monitor::TraceFields {
                trace_id: link.trace_id,
                span_id: monitor::span_id_for_call(&span),
                parent_span_id: link
                    .dispatch_call_id
                    .as_deref()
                    .map(monitor::span_id_for_call),
                task_id: Some(task.id.as_str().to_owned()),
                origin_trace_id: link.origin_trace_id,
            },
            None => monitor::TraceFields {
                trace_id: monitor::trace_id_for_attempt(task.id.as_str(), report.attempt_id.0),
                span_id: monitor::span_id_for_call(&span),
                parent_span_id: None,
                task_id: Some(task.id.as_str().to_owned()),
                origin_trace_id: None,
            },
        };
        crate::sandbox_ops::snapshot_failed(task.id.as_str(), &fields, "diff", error);
    }

    /// ThinAgent 会话里最后一段助手文字（turn 结束时的最后回复）。
    pub(crate) fn last_assistant_text(&self, conversation: &SessionId) -> String {
        let Ok(store) = session::SessionStore::open_read_only(&self.data_dir, conversation) else {
            return String::new();
        };
        store
            .events()
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                session::EventKind::AssistantMessage { message, .. } => Some(
                    message
                        .content
                        .iter()
                        .filter_map(model::ContentBlock::as_text)
                        .collect::<String>(),
                ),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// 报告落库后用这个 Attempt 的改动路径算文件数，工作快照以后只读这个数。
    fn fill_report_changed_count(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        report_id: &ReportId,
    ) {
        let Ok(Some(task)) = self.store.task(task_id) else {
            return;
        };
        let Some(attempt) = task.attempt(attempt_id) else {
            return;
        };
        let Some(conversation) = &attempt.conversation else {
            return;
        };
        let Ok(session_id) = SessionId::parse(conversation.as_str()) else {
            return;
        };
        let Ok(snapshot) = session::SessionStore::open_read_only(&self.data_dir, &session_id)
        else {
            return;
        };
        let count = crate::result_cards::changed_paths(snapshot.events(), task.effective_cwd())
            .len()
            .try_into()
            .unwrap_or(u32::MAX);
        best_effort(
            "报告改动文件数没写进去",
            self.store
                .set_report_changed_count(task_id, report_id, count),
        );
    }

    /// ThinAgent 报了一份报告：同事务写报告 + 排 relay；终态就是这次 Attempt 的结束，关掉会话。
    ///
    /// checks 是里程碑核验逐条结果的合并结果（普通任务为空）。
    pub(crate) fn report(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        conversation: &str,
        report: NewReport,
        checks: Vec<GateCheck>,
    ) -> Result<(ReportId, bool), TaskError> {
        let state = report.state;
        let origin = report.origin;
        let duplicate = self
            .store
            .task(task_id)?
            .and_then(|task| task.latest_report().map(|latest| latest.state))
            == Some(state);
        let id = if checks.is_empty() {
            self.store
                .record_report(task_id, attempt_id, report, Self::now())?
        } else {
            self.store.record_report_with_checks(
                task_id,
                attempt_id,
                report,
                checks,
                Self::now(),
            )?
        };
        // 交付时先把当时的工作树定成一份（D197 ④）：任务页/Kind 读交付记录时不再碰工作树。
        // relay 之前还会再调一次（幂等），兜住这一步和 relay 之间进程停掉的情况。
        if state == ReportState::Ready
            && origin == ReportOrigin::Agent
            && let Ok(Some(task)) = self.store.task(task_id)
            && task.write_scope.is_some()
            && let Err(error) = crate::snapshot::capture_delivery(&self.data_dir, &task, &id)
        {
            // 写交付记录失败要进 ops（和「差异比不出来」同一条通道），不能只写 stderr：
            // 运维日志里要查得到这次判断，页面也照实说「改动没比出来」。
            if let Some(report) = task.reports.iter().find(|report| report.id == id) {
                self.record_diff_failure(&task, report, &error);
            }
        }
        self.fill_report_changed_count(task_id, attempt_id, &id);
        if matches!(
            state,
            ReportState::Ready | ReportState::Blocked | ReportState::Failed
        ) {
            // 照 spec：报了以后 Attempt 以 reported 结束，卡照报的状态出。报告已经落库，
            // 结束原因写失败不该把它变成工具错误（报过的结果不能被重报）。
            best_effort(
                "task_report 的 Attempt 没收尾",
                self.store
                    .end_attempt(task_id, attempt_id, Self::now(), AttemptEnd::Reported),
            );
            // 报告时还有后台命令就保留宿主；否则照旧移除。
            let retained = self.retain_after_report(conversation);
            // 任务结束：进程组已经由 stop_background_jobs 收过；这里再收跟踪到的 setsid 后代。
            // 保留宿主时只收已结束的 job，还在跑的后台命令留着让用户回来看输出。
            let running = self.running_for(task_id, attempt_id);
            self.reap_and_record_leftovers(
                task_id,
                &id,
                running.as_ref(),
                if retained {
                    tools::OrphanScope::Settled
                } else {
                    tools::OrphanScope::All
                },
            );
            if !retained {
                self.forget_running(conversation);
            }
            self.cancel_background_limit(attempt_id);
            self.release_seat(task_id.as_str());
        }
        self.wake();
        Ok((id, duplicate))
    }

    /// ThinAgent 交回：同事务写一份 blocked 报告（问题由程序写死）并排 relay；
    /// 这个 Attempt 以 reported 结束。Kind 收到 relay 以后怎么问，由 Kind 自己说。
    pub(crate) fn handback(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        conversation: &str,
        reason: String,
    ) -> Result<String, ToolFailure> {
        let task = self
            .store
            .task(task_id)
            .map_err(|error| ToolFailure::plain(error.to_string()))?
            .ok_or_else(|| ToolFailure::plain(format!("任务不存在：{task_id}")))?;
        if let Some(reason) = Self::trigger_task_rejection(&task) {
            return Err(ToolFailure::plain(reason));
        }
        let report = NewReport {
            state: ReportState::Blocked,
            origin: ReportOrigin::Agent,
            summary: reason,
            question: Some(HANDBACK_QUESTION.to_owned()),
            outside: Vec::new(),
        };
        let (id, created) = self
            .store
            .record_handback_report(task_id, attempt_id, report, Self::now())
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        // 同一个 Attempt 只交回一次：已有 blocked 报告（含并行的第一次交回）就是「已交回」。
        if !created {
            return Ok("已交回".to_owned());
        }
        self.fill_report_changed_count(task_id, attempt_id, &id);
        // 和 task_report 一样：报告落库后结束这个 Attempt；结束写失败不改写工具回执。
        best_effort(
            "交回的 Attempt 没收尾",
            self.store
                .end_attempt(task_id, attempt_id, Self::now(), AttemptEnd::Reported),
        );
        // 交回时还有后台命令也保留宿主。
        let retained = self.retain_after_report(conversation);
        if !retained {
            self.forget_running(conversation);
        }
        self.cancel_background_limit(attempt_id);
        self.release_seat(task_id.as_str());
        self.wake();
        Ok(format!(
            "已交回 Kind（报告 {id}）。Kind 会问用户怎么办；不要再自己做这件事。"
        ))
    }

    /// 里程碑核验报告里的逐条检查结果：程序跑的可执行项 + 这次报的判据项，
    /// 按冻结检查的顺序合并；判据缺一条、可执行项由模型替报，都拒。
    fn merged_gate_checks(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        report: &NewReport,
        criteria: Option<Vec<GateCriteriaResult>>,
    ) -> Result<Option<Vec<GateCheck>>, ToolFailure> {
        let task = self
            .store
            .task(task_id)
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        let Some(task) = task else {
            return Ok(None);
        };
        let Some(frozen) = task.gate_checks() else {
            if criteria.is_some() {
                return Err(ToolFailure::plain(
                    "check_results 只给带检查的里程碑核验报告；这个任务没有检查",
                ));
            }
            return Ok(None);
        };
        if report.state != ReportState::Ready {
            if criteria.is_some() {
                return Err(ToolFailure::plain(
                    "check_results 只随 ready 报告报；blocked/failed 报告不带逐条检查结果",
                ));
            }
            return Ok(None);
        }
        let items = frozen.current().items.clone();
        let mut merged: Vec<Option<GateCheck>> = vec![None; items.len()];
        for result in self
            .gate_check_results_for(task_id, attempt_id)
            .unwrap_or_default()
        {
            if let Some(slot) = merged.get_mut(result.index) {
                *slot = Some(result);
            }
        }
        let mut by_index: std::collections::HashMap<usize, GateCriteriaResult> =
            std::collections::HashMap::new();
        for result in criteria.unwrap_or_default() {
            let index = result.index;
            if index >= items.len() {
                return Err(ToolFailure::plain(format!(
                    "check_results 里的 index {index} 超出检查条数 {}",
                    items.len()
                )));
            }
            if items[index].kind == tasks::GateCheckKind::Executable {
                return Err(ToolFailure::plain(format!(
                    "第 {} 条是可执行项，由程序跑；check_results 只报判据项",
                    index + 1
                )));
            }
            if by_index.insert(index, result).is_some() {
                return Err(ToolFailure::plain(format!(
                    "check_results 里第 {} 条重复了",
                    index + 1
                )));
            }
        }
        let mut missing = Vec::new();
        for (index, item) in items.iter().enumerate() {
            if item.kind == tasks::GateCheckKind::Executable {
                if merged[index].is_none() {
                    return Err(ToolFailure::plain(format!(
                        "第 {} 条可执行检查的结果不在：程序那一步还没跑完",
                        index + 1
                    )));
                }
                continue;
            }
            let Some(result) = by_index.remove(&index) else {
                missing.push(item.text.clone());
                continue;
            };
            if result.evidence.trim().is_empty() {
                return Err(ToolFailure::plain(format!(
                    "第 {} 条判据没给证据（evidence 不能为空）",
                    index + 1
                )));
            }
            merged[index] = Some(GateCheck {
                index,
                command: String::new(),
                kind: Some(tasks::GateCheckKind::Criteria),
                text: Some(item.text.clone()),
                passed: Some(result.passed),
                exit_code: None,
                outcome: GateCheckOutcome::Ran,
                duration_ms: 0,
                tail: result.evidence,
                spill: None,
            });
        }
        if !missing.is_empty() {
            return Err(ToolFailure::plain(format!(
                "还有判据没核：{}。用 check_results 逐条给 index/passed/evidence",
                missing.join("、")
            )));
        }
        Ok(Some(merged.into_iter().flatten().collect()))
    }

    /// task_report 的实际落点：写报告 + 排 relay（store 同一事务），返回回执。
    pub(crate) fn report_from_tool(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        conversation: &str,
        report: NewReport,
        check_results: Option<Vec<GateCriteriaResult>>,
    ) -> Result<String, ToolFailure> {
        let checks = self.merged_gate_checks(task_id, attempt_id, &report, check_results)?;
        let state = report.state;
        let (id, duplicate) = self
            .report(
                task_id,
                attempt_id,
                conversation,
                report,
                checks.unwrap_or_default(),
            )
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        self.clear_gate_check_results(task_id);
        if duplicate {
            Ok(format!(
                "这个 Attempt 已经报过 {state:?}（报告 {id}）；没有重复上报。"
            ))
        } else {
            Ok(format!(
                "已上报 {state:?}（报告 {id}）。结果会作为 task_report 消息送到 Kind。"
            ))
        }
    }
}

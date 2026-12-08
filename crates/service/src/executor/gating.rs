//! 程序门与门槛：判定/重跑/停止、门检查运行与结果解析。

use super::*;

/// ：正在跑的程序门检查（没有会话；停任务按任务 id 找到它）。
pub(crate) struct RunningGate {
    pub(crate) attempt_id: AttemptId,
    pub(crate) registry: Arc<TaskRegistry>,
    pub(crate) job_id: Mutex<Option<String>>,
    pub(crate) current_index: Mutex<Option<usize>>,
    pub(crate) stop_reason: Mutex<Option<String>>,
    pub(crate) cancelled: AtomicBool,
}

/// 停程序门/里程碑检查命令的正式结果：绑定本次 Attempt 与它当前登记的命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GateStopOutcome {
    /// 没有找到与这次 Attempt 匹配的在跑检查。
    NotRunning,
    /// 找到检查，但命令作业尚未登记（准备执行）；不能确认命令已停。
    Preparing,
    /// 命令作业已登记，但收束未确认（仍在活动、观察失败或记录读不出）。
    Unconfirmed,
    /// 命令作业已登记，收束已由原 job owner 确认为终态。
    Stopped,
}

impl GateStopOutcome {
    pub(crate) fn is_found(&self) -> bool {
        !matches!(self, Self::NotRunning)
    }
}

/// 门跑命令的目录：被把关任务开了工作树时，换到工作树里的同样相对位置跑
/// （D86/D183：门核的必须是工作树里的成果）。
fn gate_run_cwd(store: &tasks::Store, gate: &tasks::Task) -> std::path::PathBuf {
    let Some(guarded) = gate
        .needs
        .first()
        .and_then(|need| store.task(&need.from).ok().flatten())
    else {
        return gate.effective_cwd().to_path_buf();
    };
    let Some(worktree) = &guarded.worktree_state else {
        return gate.effective_cwd().to_path_buf();
    };
    match gate.cwd.strip_prefix(&guarded.cwd) {
        Ok(relative) if !relative.as_os_str().is_empty() => worktree.root.join(relative),
        _ => worktree.cwd.clone(),
    }
}

pub(crate) fn task_read_gate_checks(
    checks: &[GateCheck],
) -> Vec<crate::protocol::TaskReadGateCheck> {
    checks
        .iter()
        .map(|check| crate::protocol::TaskReadGateCheck {
            index: check.index,
            command: check.command.clone(),
            kind: check.kind.map(gate_check_kind_key).map(str::to_owned),
            text: check.text.clone(),
            passed: check.passed,
            exit_code: check.exit_code,
            outcome: gate_check_outcome_key(check.outcome).to_owned(),
            duration_ms: check.duration_ms,
            tail: check.tail.clone(),
            spill: check.spill.clone(),
        })
        .collect()
}

pub(crate) fn gate_check_kind_key(kind: tasks::GateCheckKind) -> &'static str {
    match kind {
        tasks::GateCheckKind::Executable => "executable",
        tasks::GateCheckKind::Criteria => "criteria",
    }
}

pub(crate) fn gate_check_outcome_key(outcome: GateCheckOutcome) -> &'static str {
    match outcome {
        GateCheckOutcome::Ran => "ran",
        GateCheckOutcome::TimedOut => "timed_out",
        GateCheckOutcome::SpawnFailed => "spawn_failed",
        GateCheckOutcome::Stopped => "stopped",
        GateCheckOutcome::Skipped => "skipped",
    }
}

pub(crate) fn stop_reason(running: &RunningGate) -> String {
    running
        .stop_reason
        .lock()
        .expect("程序门停因锁被毒化")
        .clone()
        .unwrap_or_else(|| "被停".to_owned())
}

/// ：没跑的那条占一行。
pub(crate) fn gate_check_skipped(index: usize, command: &GateCommand, why: &str) -> GateCheck {
    GateCheck {
        index,
        kind: None,
        text: None,
        passed: None,
        command: command.command.trim().to_owned(),
        exit_code: None,
        outcome: GateCheckOutcome::Skipped,
        duration_ms: 0,
        tail: why.to_owned(),
        spill: None,
    }
}

/// ：读输出文件的尾部（最多 MAX_OUTPUT_BYTES），给程序门报告。
pub(crate) fn tail_file(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let start = length.saturating_sub(MAX_OUTPUT_BYTES as u64);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

pub(crate) fn gate_tail(read: &JobRead) -> String {
    let mut bytes = std::fs::read(&read.stdout_path)
        .ok()
        .and_then(|_| tail_file(&read.stdout_path))
        .unwrap_or_else(|| read.stdout.as_bytes().to_vec());
    let stderr = tail_file(&read.stderr_path)
        .filter(|bytes| !bytes.is_empty())
        .unwrap_or_else(|| read.stderr.as_bytes().to_vec());
    if !stderr.is_empty() {
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(b"[stderr]\n");
        bytes.extend_from_slice(&stderr);
    }
    while bytes.len() > MAX_OUTPUT_BYTES {
        bytes.remove(0);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

pub(crate) fn gate_spill(read: &JobRead) -> Option<String> {
    if read.stdout_path.as_os_str().is_empty() {
        (!read.stderr_path.as_os_str().is_empty()).then(|| read.stderr_path.display().to_string())
    } else {
        Some(read.stdout_path.display().to_string())
    }
}

/// D98 的跑命令段：按顺序跑命令，逐条记退出码、耗时、输出尾部与完整输出文件；
/// 中途被停/超时/起不来时，后面的命令记「没跑」并带回原因。
///
/// 程序门（`run_program_gate`）与里程碑可执行检查（`run_milestone_checks`）共用
/// 这一处跑法，不另写一套（D186：复用 D98）。
pub(crate) async fn run_gate_commands(
    registry: &Arc<TaskRegistry>,
    commands: &[GateCommand],
    cwd: &std::path::Path,
    running: &RunningGate,
) -> (Vec<GateCheck>, Option<String>) {
    let mut checks: Vec<GateCheck> = Vec::new();
    let mut undetermined: Option<String> = None;
    for (index, command) in commands.iter().enumerate() {
        if running.cancelled.load(Ordering::SeqCst) {
            let reason = stop_reason(running);
            checks.push(GateCheck {
                index,
                kind: None,
                text: None,
                passed: None,
                command: command.command.trim().to_owned(),
                exit_code: None,
                outcome: GateCheckOutcome::Stopped,
                duration_ms: 0,
                tail: reason.clone(),
                spill: None,
            });
            for rest in commands.iter().skip(index + 1) {
                checks.push(gate_check_skipped(checks.len(), rest, "没跑"));
            }
            undetermined = Some(reason);
            break;
        }
        let spec = JobSpec {
            command: command.command.trim().to_owned(),
            cwd: cwd.to_path_buf(),
            env: tools::command_env(),
            label: command
                .command
                .trim()
                .lines()
                .next()
                .unwrap_or("")
                .to_owned(),
            tool_call: None,
            turn: 0,
            sandbox: None,
        };
        let job_id = match registry.start(spec, true) {
            Ok(id) => id,
            Err(error) => {
                checks.push(GateCheck {
                    index,
                    kind: None,
                    text: None,
                    passed: None,
                    command: command.command.trim().to_owned(),
                    exit_code: None,
                    outcome: GateCheckOutcome::SpawnFailed,
                    duration_ms: 0,
                    tail: error.message,
                    spill: None,
                });
                for rest in commands.iter().skip(index + 1) {
                    checks.push(gate_check_skipped(checks.len(), rest, "没跑"));
                }
                undetermined = Some(format!("起不来：{}", command.command.trim()));
                break;
            }
        };
        *running.job_id.lock().expect("程序门 job 锁被毒化") = Some(job_id.clone());
        *running
            .current_index
            .lock()
            .expect("程序门当前命令锁被毒化") = Some(index);
        let waited = registry
            .wait_async(&job_id, Duration::from_millis(command.timeout_ms()))
            .await;
        let (read, outcome) = match waited {
            Ok(read) if read.view.status.is_terminal() => {
                let outcome = if running.cancelled.load(Ordering::SeqCst) {
                    GateCheckOutcome::Stopped
                } else {
                    GateCheckOutcome::Ran
                };
                (read, outcome)
            }
            Ok(read) => {
                if let Err(error) = registry.request_kill(
                    &job_id,
                    Some(format!(
                        "程序门命令超时（{} 秒）",
                        command.timeout_ms() / 1000
                    )),
                    false,
                ) {
                    eprintln!("程序门超时结束命令失败：{}", error.message);
                }
                let read = registry
                    .await_termination(&job_id, tools::KILL_GRACE)
                    .await
                    .map(tools::JobTermination::into_read)
                    .unwrap_or(read);
                let outcome = if running.cancelled.load(Ordering::SeqCst) {
                    GateCheckOutcome::Stopped
                } else {
                    GateCheckOutcome::TimedOut
                };
                (read, outcome)
            }
            Err(error) => {
                let read = JobRead {
                    view: tools::JobView {
                        id: job_id.clone(),
                        kind: "bash",
                        label: String::new(),
                        status: tools::JobStatus::Failed,
                        exit_code: None,
                        signal: None,
                        started_at: 0,
                        finished_at: Some(0),
                        detail: Some(error.message.clone()),
                    },
                    stdout: String::new(),
                    stderr: error.message,
                    stdout_dropped: false,
                    stderr_dropped: false,
                    stdout_path: PathBuf::new(),
                    stderr_path: PathBuf::new(),
                    stdout_spill: None,
                    stderr_spill: None,
                };
                (read, GateCheckOutcome::SpawnFailed)
            }
        };
        let duration_ms = read
            .view
            .finished_at
            .unwrap_or(read.view.started_at)
            .saturating_sub(read.view.started_at);
        checks.push(GateCheck {
            index,
            kind: None,
            text: None,
            passed: None,
            command: command.command.trim().to_owned(),
            exit_code: read.view.exit_code,
            outcome,
            duration_ms,
            tail: gate_tail(&read),
            spill: gate_spill(&read),
        });
        *running.job_id.lock().expect("程序门 job 锁被毒化") = None;
        *running
            .current_index
            .lock()
            .expect("程序门当前命令锁被毒化") = None;
        if outcome != GateCheckOutcome::Ran {
            for rest in commands.iter().skip(index + 1) {
                checks.push(gate_check_skipped(checks.len(), rest, "没跑"));
            }
            undetermined = Some(match outcome {
                GateCheckOutcome::TimedOut => format!(
                    "超时：{}（{} 秒）",
                    command.command.trim(),
                    command.timeout_ms() / 1000
                ),
                GateCheckOutcome::Stopped => stop_reason(running),
                GateCheckOutcome::SpawnFailed => "起不来".to_owned(),
                _ => "没跑完".to_owned(),
            });
            break;
        }
    }
    (checks, undetermined)
}

impl TaskRuntime {
    /// 里程碑第一次开跑（或要求改了要重写一版）——单独开写检查 Attempt（候选不载入，D183）。
    pub(crate) async fn start_write_check(
        self: &Arc<Self>,
        claim: &EffectClaim,
        gate: &Task,
        rewrite_reason: Option<String>,
    ) -> bool {
        let Some(need) = gate.needs.first() else {
            self.finish_or_fail(claim, Ok(()));
            return false;
        };
        let guarded = match self.store.task(&need.from) {
            Ok(Some(task)) => task,
            Ok(None) => {
                self.finish_or_fail(claim, Ok(()));
                return false;
            }
            Err(error) => {
                self.finish_or_fail(claim, Err(error.to_string()));
                return false;
            }
        };
        // 任务包只认要求与 DoD；cwd 用新的空目录，候选工作区不在这次 Attempt 里。
        let prepared = match self.prepare(gate, None, PrepareMode::NeedsModel) {
            Ok(prepared) => prepared,
            Err(missing) => {
                self.record_missing(gate, missing);
                self.finish_or_fail(claim, Ok(()));
                return false;
            }
        };
        let scratch =
            self.data_dir
                .join("gate-check-writes")
                .join(format!("{}-{}", gate.id, Self::now()));
        if let Err(error) = std::fs::create_dir_all(&scratch) {
            self.finish_or_fail(claim, Err(format!("建写检查工作目录失败：{error}")));
            return false;
        }
        let attempt_id = match self.store.begin_attempt_with(
            &gate.id,
            Self::now(),
            AttemptTrigger::GateCheckWrite,
            Vec::new(),
        ) {
            Ok(attempt_id) => attempt_id,
            Err(error) => {
                self.finish_or_fail(claim, Err(error.to_string()));
                return false;
            }
        };
        let host = match self
            .open_check_writer(gate, attempt_id, prepared, &scratch)
            .await
        {
            Ok(host) => Arc::new(host),
            Err(error) => {
                best_effort(
                    "写检查会话没开成的失败报告没写进去",
                    self.store.record_report(
                        &gate.id,
                        attempt_id,
                        NewReport {
                            state: ReportState::Failed,
                            origin: ReportOrigin::Executor,
                            summary: format!("写检查会话没开成：{error}"),
                            question: None,
                            outside: Vec::new(),
                        },
                        Self::now(),
                    ),
                );
                best_effort(
                    "没开成的写检查 Attempt 没收尾",
                    self.store.end_attempt(
                        &gate.id,
                        attempt_id,
                        Self::now(),
                        AttemptEnd::NotOpened,
                    ),
                );
                self.finish_or_fail(claim, Ok(()));
                return false;
            }
        };
        let conversation = host.agent().id().clone();
        if let Err(error) = self.store.attach_session(
            &gate.id,
            attempt_id,
            ConversationId::new(conversation.as_str()),
        ) {
            host.shutdown().await;
            self.finish_or_fail(claim, Err(error.to_string()));
            return false;
        }
        let events = host.agent().subscribe();
        self.running.lock().expect("thinagent 表锁被毒化").insert(
            conversation.as_str().to_owned(),
            RunningThin {
                host: Arc::clone(&host),
                task_id: gate.id.clone(),
                attempt_id,
                retained: false,
            },
        );
        self.monitor(gate.id.clone(), attempt_id, conversation.clone(), events);
        self.notify_changed(&gate.id);
        let assignment =
            self.check_writer_assignment_text(gate, &guarded, rewrite_reason.as_deref());
        let sent = host
            .send_message(
                &format!("assignment:{}", gate.id),
                UserMessage::text(assignment),
                DeliveryMode::FollowUp,
            )
            .await;
        if let Err(error) = sent {
            host.shutdown().await;
            best_effort(
                "写检查 assignment 没送进去的失败报告没写进去",
                self.store.record_report(
                    &gate.id,
                    attempt_id,
                    NewReport {
                        state: ReportState::Failed,
                        origin: ReportOrigin::Executor,
                        summary: format!("写检查任务书没送进去：{error}"),
                        question: None,
                        outside: Vec::new(),
                    },
                    Self::now(),
                ),
            );
            best_effort(
                "没送进任务书的写检查 Attempt 没收尾",
                self.store
                    .end_attempt(&gate.id, attempt_id, Self::now(), AttemptEnd::NotOpened),
            );
            self.finish_or_fail(claim, Ok(()));
            return false;
        }
        self.finish_or_fail(claim, Ok(()));
        false
    }

    /// 写检查 Attempt 的任务书：只放被把关任务的要求、DoD 与要求版本（不放候选）。
    ///
    /// 要求改了要重写一版时带上一版检查与重写原因，ThinAgent 在新要求上重写全量列表。
    pub(crate) fn check_writer_assignment_text(
        &self,
        gate: &Task,
        guarded: &Task,
        rewrite_reason: Option<&str>,
    ) -> String {
        let previous = gate.gate_checks().map(|checks| {
            serde_json::json!({
                "version": checks.version,
                "requirement_version": checks.requirement_version,
                "items": checks
                    .current()
                    .items
                    .iter()
                    .map(|item| {
                        serde_json::json!({
                            "kind": gate_check_kind_key(item.kind),
                            "text": item.text,
                            "command": item.command,
                        })
                    })
                    .collect::<Vec<_>>(),
            })
        });
        let value = serde_json::json!({
            "task_id": gate.id.as_str(),
            "title": gate.title,
            "guarded_task_id": guarded.id.as_str(),
            "guarded_title": guarded.title,
            "requirement_version": guarded.requirement_version(),
            "requirement": guarded.requirement,
            "dod": guarded.dod,
            "previous_checks": previous,
            "rewrite_reason": rewrite_reason,
            "instruction": if rewrite_reason.is_some() {
                CHECK_REWRITE_INSTRUCTION
            } else {
                CHECK_WRITER_INSTRUCTION
            },
        });
        value.to_string()
    }

    /// gate_checks_write 的写入：核对是写检查 Attempt，写并冻住检查，结束 Attempt 再排核验。
    pub(crate) fn write_checks_from_tool(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        items: Vec<tasks::GateCheckItem>,
        reason: &str,
    ) -> Result<(String, u32), ToolFailure> {
        let task = self
            .store
            .task(task_id)
            .map_err(|error| ToolFailure::plain(error.to_string()))?
            .ok_or_else(|| ToolFailure::plain("任务不存在"))?;
        let latest = task
            .latest_attempt()
            .ok_or_else(|| ToolFailure::plain("没有在跑的 Attempt"))?;
        if latest.id != attempt_id
            || latest.ended_at.is_some()
            || latest.trigger != AttemptTrigger::GateCheckWrite
        {
            return Err(ToolFailure::plain("只有开着的写检查 Attempt 能写检查"));
        }
        let guarded = task
            .needs
            .first()
            .and_then(|need| self.store.task(&need.from).ok().flatten())
            .ok_or_else(|| ToolFailure::plain("没有找到被把关任务"))?;
        let version = guarded.requirement_version();
        let written = self
            .store
            .write_gate_checks(task_id, version, items, reason, Self::now())
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        let checks = written
            .gate_checks()
            .ok_or_else(|| ToolFailure::plain("检查没写进去"))?;
        let check_version = checks.version;
        let total = checks.current().items.len();
        let executable = checks
            .current()
            .items
            .iter()
            .filter(|item| matches!(item.kind, tasks::GateCheckKind::Executable))
            .count();
        self.store
            .end_attempt(task_id, attempt_id, Self::now(), AttemptEnd::Reported)
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        self.store
            .enqueue_effect(
                EffectPayload::Launch {
                    task_id: task_id.clone(),
                },
                Self::now(),
            )
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        Ok((
            format!(
                "已写好并冻住检查第 {check_version} 版（要求第 {version} 版）：共 {total} 条，可执行 {executable} 条、判据 {} 条。",
                total - executable
            ),
            check_version,
        ))
    }

    /// Kind 按用户要求改一版里程碑检查（记理由、版本加一、旧版留着，不出确认卡）。
    pub(crate) fn rewrite_gate_checks_from_tool(
        &self,
        task_id: &TaskId,
        items: Vec<tasks::GateCheckItem>,
        reason: &str,
    ) -> Result<String, ToolFailure> {
        let task = self
            .store
            .task(task_id)
            .map_err(|error| ToolFailure::plain(error.to_string()))?
            .ok_or_else(|| ToolFailure::plain("任务不存在"))?;
        if let Some(reason) = task.cancelled_message() {
            return Err(ToolFailure::plain(reason.to_owned()));
        }
        if !task.is_gate() || task.is_program_gate() {
            return Err(ToolFailure::plain("这不是用户判的里程碑门"));
        }
        let guarded = task
            .needs
            .first()
            .and_then(|need| self.store.task(&need.from).ok().flatten())
            .ok_or_else(|| ToolFailure::plain("没有找到被把关任务"))?;
        let version = guarded.requirement_version();
        let written = self
            .store
            .rewrite_gate_checks(task_id, version, items, reason, Self::now())
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        self.notify_changed(task_id);
        let checks = written
            .gate_checks()
            .ok_or_else(|| ToolFailure::plain("检查没写进去"))?;
        Ok(format!(
            "检查已改成第 {} 版（要求第 {} 版），旧版还留着：共 {} 条。",
            checks.version,
            checks.requirement_version,
            checks.current().items.len()
        ))
    }

    /// 记下这次核验 Attempt 程序跑出的可执行结果（报告时合并进 checks）。
    pub(crate) fn record_gate_check_results(
        &self,
        gate_id: &TaskId,
        attempt_id: AttemptId,
        results: Vec<GateCheck>,
    ) {
        self.gate_check_results
            .lock()
            .expect("里程碑检查结果锁被毒化")
            .insert(gate_id.as_str().to_owned(), (attempt_id, results));
    }

    /// 取这次 Attempt 的可执行结果；Attempt 对不上就当没有。
    pub(crate) fn gate_check_results_for(
        &self,
        gate_id: &TaskId,
        attempt_id: AttemptId,
    ) -> Option<Vec<GateCheck>> {
        self.gate_check_results
            .lock()
            .expect("里程碑检查结果锁被毒化")
            .get(gate_id.as_str())
            .filter(|(stored, _)| *stored == attempt_id)
            .map(|(_, results)| results.clone())
    }

    /// 报告写入之后清掉这份可执行结果。
    pub(crate) fn clear_gate_check_results(&self, gate_id: &TaskId) {
        self.gate_check_results
            .lock()
            .expect("里程碑检查结果锁被毒化")
            .remove(gate_id.as_str());
    }

    /// 里程碑核验——程序先按冻结版跑可执行项，跑完再开只读 ThinAgent 核文字判据。
    ///
    /// 跑命令复用 D98 的 `run_gate_commands`（不经过模型、不堵效果泵）；可执行结果逐条进
    /// 核验任务书，报告时再合并进 checks（D183/D186）。
    pub(crate) async fn run_milestone_checks(
        self: Arc<Self>,
        gate_id: TaskId,
        attempt_id: AttemptId,
        prepared: super::PreparedAttempt,
        registry: Arc<TaskRegistry>,
        running: Arc<RunningGate>,
    ) {
        let Some(task) = self.store.task(&gate_id).ok().flatten() else {
            self.take_gate_job(&gate_id, attempt_id);
            self.release_seat(gate_id.as_str());
            return;
        };
        let Some(checks) = task.gate_checks().cloned() else {
            self.take_gate_job(&gate_id, attempt_id);
            self.release_seat(gate_id.as_str());
            return;
        };
        let items = checks.current().items.clone();
        // 可执行项按检查顺序跑；程序结果先按可执行序列编号，再映射回检查项下标。
        let mut commands = Vec::new();
        let mut executable_indices = Vec::new();
        for (index, item) in items.iter().enumerate() {
            if item.kind == tasks::GateCheckKind::Executable {
                executable_indices.push(index);
                commands.push(GateCommand {
                    command: item.command.clone().unwrap_or_default(),
                    timeout_ms: None,
                });
            }
        }
        let cwd = gate_run_cwd(&self.store, &task);
        let (mut results, _) = run_gate_commands(&registry, &commands, &cwd, &running).await;
        for (position, result) in results.iter_mut().enumerate() {
            let item_index = executable_indices
                .get(position)
                .copied()
                .unwrap_or(position);
            result.index = item_index;
            result.kind = Some(tasks::GateCheckKind::Executable);
            result.text = items.get(item_index).map(|item| item.text.clone());
            result.passed =
                Some(result.outcome == GateCheckOutcome::Ran && result.exit_code == Some(0));
        }
        // 命令跑着时被停：不开核验会话，Attempt 记 stopped（停止 relay 由任务库排）。
        if self.gate_job_cancelled(&gate_id, attempt_id) {
            self.take_gate_job(&gate_id, attempt_id);
            self.finish_stopped_gate_checks(&gate_id, attempt_id);
            return;
        }
        self.record_gate_check_results(&gate_id, attempt_id, results.clone());
        if self.shutting_down.load(Ordering::SeqCst) {
            self.clear_gate_check_results(&gate_id);
            self.take_gate_job(&gate_id, attempt_id);
            self.release_seat(gate_id.as_str());
            return;
        }
        let assignment = self.verification_assignment_text(&task, &checks, &results);
        let opened = self
            .open_attempt(&task, attempt_id, prepared, assignment)
            .await;
        // 开会话期间被停：把刚开的会话掐掉，不留一个还在核的会话。
        if self.take_gate_job(&gate_id, attempt_id) {
            if opened && let Some(running) = self.running_for(&gate_id, attempt_id) {
                running.host.agent().cancel_with(session::AbortCause::User);
                self.forget_running(running.host.agent().id().as_str());
            }
            self.finish_stopped_gate_checks(&gate_id, attempt_id);
            return;
        }
        if !opened {
            self.clear_gate_check_results(&gate_id);
            self.release_seat(gate_id.as_str());
        }
    }

    /// 这个里程碑 Attempt 的检查命令是否已被停（只看表项，不取走）。
    fn gate_job_cancelled(&self, gate_id: &TaskId, attempt_id: AttemptId) -> bool {
        self.gate_jobs
            .lock()
            .expect("程序门表锁被毒化")
            .get(gate_id.as_str())
            .filter(|running| running.attempt_id == attempt_id)
            .is_some_and(|running| running.cancelled.load(Ordering::SeqCst))
    }

    /// 取下这个 Attempt 的检查表项；返回它是否在等待期间被停。
    ///
    /// 取走之后停止改走核验会话（running_for），不会出现「表里还在、其实没人跑」。
    fn take_gate_job(&self, gate_id: &TaskId, attempt_id: AttemptId) -> bool {
        let mut jobs = self.gate_jobs.lock().expect("程序门表锁被毒化");
        let stopped = jobs
            .get(gate_id.as_str())
            .filter(|running| running.attempt_id == attempt_id)
            .is_some_and(|running| running.cancelled.load(Ordering::SeqCst));
        if jobs
            .get(gate_id.as_str())
            .is_some_and(|running| running.attempt_id == attempt_id)
        {
            jobs.remove(gate_id.as_str());
        }
        stopped
    }

    /// 被停的里程碑检查收尾：Attempt 记 stopped（排停止 relay）、清结果、放席位。
    fn finish_stopped_gate_checks(&self, gate_id: &TaskId, attempt_id: AttemptId) {
        self.clear_gate_check_results(gate_id);
        if let Err(error) = self.store.stop_attempt(gate_id, attempt_id, Self::now()) {
            eprintln!("里程碑检查被停后没收尾：{error}");
        }
        self.release_seat(gate_id.as_str());
        self.notify_changed(gate_id);
        self.wake();
    }

    /// 核验 Attempt 的任务书：被把关任务的要求/DoD、候选事实、冻结检查与可执行结果。
    pub(crate) fn verification_assignment_text(
        &self,
        gate: &Task,
        checks: &tasks::GateChecks,
        results: &[GateCheck],
    ) -> String {
        let guarded = gate
            .needs
            .first()
            .and_then(|need| self.store.task(&need.from).ok().flatten());
        let candidate = gate.needs.first().and_then(|need| need.handoff.as_ref());
        let items: Vec<Value> = checks
            .current()
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                json!({
                    "index": index,
                    "kind": gate_check_kind_key(item.kind),
                    "text": item.text,
                    "command": item.command,
                })
            })
            .collect();
        let results: Vec<Value> = results
            .iter()
            .map(|check| {
                json!({
                    "index": check.index,
                    "text": check.text,
                    "passed": check.passed,
                    "exit_code": check.exit_code,
                    "outcome": gate_check_outcome_key(check.outcome),
                    "duration_ms": check.duration_ms,
                    "tail": check.tail,
                    "spill": check.spill,
                })
            })
            .collect();
        json!({
            "task_id": gate.id.as_str(),
            "title": gate.title,
            "requirement": gate.requirement,
            "dod": gate.dod,
            "cwd": gate.effective_cwd().to_string_lossy(),
            "guarded": guarded.as_ref().map(|guarded| json!({
                "task_id": guarded.id.as_str(),
                "title": guarded.title,
                "requirement": guarded.requirement,
                "dod": guarded.dod,
            })),
            "candidate": candidate.map(|handoff| json!({
                "report_id": handoff.report_id.as_str(),
                "requirement_version": handoff.requirement_version,
                "summary": handoff.summary,
            })),
            "checks": {
                "version": checks.version,
                "requirement_version": checks.requirement_version,
                "frozen_at": checks.frozen_at,
                "items": items,
            },
            "check_results": results,
            "instruction": CHECK_VERIFIER_INSTRUCTION,
        })
        .to_string()
    }

    /// ：这个任务是不是里程碑门（结果卡判定前先认）。
    pub(crate) fn task_is_gate(&self, id: &TaskId) -> Result<bool, String> {
        self.store
            .task(id)
            .map(|task| task.is_some_and(|task| task.is_gate()))
            .map_err(|error| error.to_string())
    }

    /// ：门判定内部操作；同一事务核对候选/去重/记判定/排 relay。
    ///
    /// 「已经变了」不是错误：返回 changed=true、不记判定，让卡片收成回执。
    pub(crate) fn gate_judge(
        &self,
        request: &GateJudgeRequest,
    ) -> Result<GateJudgeResponse, String> {
        let gate_id = TaskId::from(request.gate_task.as_str());
        let gate_report = ReportId::from(request.gate_report.as_str());
        let conclusion = match request.conclusion {
            ProtocolGateConclusion::Pass => GateConclusion::Pass,
            ProtocolGateConclusion::NeedsFix => GateConclusion::NeedsFix,
        };
        match self.store.judge_gate(
            &gate_id,
            &gate_report,
            conclusion,
            request.note.clone(),
            Self::now(),
        ) {
            Ok(outcome) => {
                self.wake();
                let recorded = match outcome.verdict.conclusion {
                    GateConclusion::Pass => ProtocolGateConclusion::Pass,
                    GateConclusion::NeedsFix => ProtocolGateConclusion::NeedsFix,
                    GateConclusion::Undetermined => {
                        return Err("未确定不是用户判定的结论".to_owned());
                    }
                };
                let summary = match outcome.verdict.conclusion {
                    GateConclusion::Pass => "你判了通过",
                    GateConclusion::NeedsFix => "你判了需修正",
                    GateConclusion::Undetermined => "未确定",
                };
                // 门判需修正：给被把关任务交出候选的那个 Attempt 记打回（同一 Attempt 一次）。
                if outcome.verdict.conclusion == GateConclusion::NeedsFix
                    && !outcome.duplicate
                    && let Some(guarded) = self
                        .store
                        .task(&gate_id)
                        .ok()
                        .flatten()
                        .and_then(|gate| gate.needs.first().map(|need| need.from.clone()))
                {
                    crate::skill_usage::record_returned_for_report(
                        &self.data_dir,
                        guarded.as_str(),
                        outcome.verdict.candidate.report_id.as_str(),
                        skillstore::JudgedBy::Gate,
                    );
                }
                Ok(GateJudgeResponse {
                    verdict: Some(GateVerdictView {
                        gate_report: outcome.verdict.gate_report.as_str().to_owned(),
                        candidate_report: outcome.verdict.candidate.report_id.as_str().to_owned(),
                        requirement_version: outcome.verdict.candidate.requirement_version,
                        conclusion: recorded,
                        note: outcome.verdict.note.clone(),
                        judged_by: Some(match outcome.verdict.judged_by {
                            tasks::VerdictSource::User => "user".to_owned(),
                            tasks::VerdictSource::Program => "program".to_owned(),
                        }),
                        commands_version: outcome.verdict.commands_version,
                        at: outcome.verdict.at,
                    }),
                    changed: false,
                    duplicate: outcome.duplicate,
                    summary: summary.to_owned(),
                    released: outcome.released,
                })
            }
            Err(TaskError::GateReportChanged) => Ok(GateJudgeResponse {
                verdict: None,
                changed: true,
                duplicate: false,
                summary: "已经变了：没有记判定".to_owned(),
                released: Vec::new(),
            }),
            Err(error) => Err(error.to_string()),
        }
    }

    /// ：Kind 的 gate_check_again——只允许未确定/被打断、候选没变、命令版本没变。
    pub(crate) fn gate_check_again(&self, gate_id: &TaskId) -> Result<(), String> {
        let task = self
            .store
            .task(gate_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("找不到这个任务：{gate_id}"))?;
        if let Some(reason) = task.cancelled_message() {
            return Err(reason.to_owned());
        }
        if !task.is_gate() {
            return Err("这不是门任务".to_owned());
        }
        if !task.is_program_gate() {
            return Err("这是用户判的里程碑门，要重判请在结果卡上点".to_owned());
        }
        if self
            .gate_jobs
            .lock()
            .expect("程序门表锁被毒化")
            .contains_key(gate_id.as_str())
        {
            return Err("程序门现在正在跑，等这一轮结束".to_owned());
        }
        let attempt = task
            .latest_attempt()
            .cloned()
            .ok_or_else(|| "程序门还没开检查过".to_owned())?;
        if attempt.ended_at.is_none() {
            return Err("程序门现在正在跑，等这一轮结束".to_owned());
        }
        let need = task
            .needs
            .first()
            .ok_or_else(|| "程序门没有把关对象".to_owned())?;
        let handoff = need
            .handoff
            .clone()
            .ok_or_else(|| "被把关任务还没有可核的结果".to_owned())?;
        let guarded = self
            .store
            .task(&need.from)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "被把关任务不在了".to_owned())?;
        let current = guarded
            .latest_report()
            .filter(|report| report.state == ReportState::Ready);
        if !current.is_some_and(|report| report.id == handoff.report_id) {
            return Err("候选结果已经变了，要等新的结果或改命令".to_owned());
        }
        let verdict = task
            .latest_report()
            .and_then(|report| task.verdict_for_gate_report(&report.id));
        if let Some(verdict) = verdict
            && verdict.candidate.report_id != handoff.report_id
        {
            return Err("候选结果已经变了，要等新的结果或改命令".to_owned());
        }
        if let Some(verdict) = verdict
            && verdict.commands_version != task.commands_version()
        {
            return Err("命令已经改过，这一版还没跑；用新版本重跑".to_owned());
        }
        let interrupted = attempt.end == Some(AttemptEnd::Interrupted);
        match verdict {
            Some(verdict) if verdict.conclusion == GateConclusion::Undetermined || interrupted => {
                self.queue_launch(gate_id)
            }
            None if interrupted => self.queue_launch(gate_id),
            Some(_) => Err("最新结论不是未确定/被打断，不用重跑".to_owned()),
            None => Err("程序门还没有未确定的结论".to_owned()),
        }
    }

    /// ：程序门按顺序跑命令；不开会话、不占席位。
    pub(crate) async fn run_program_gate(
        self: Arc<Self>,
        gate_id: TaskId,
        attempt_id: AttemptId,
        registry: Arc<TaskRegistry>,
        running: Arc<RunningGate>,
    ) {
        let cleanup = |runtime: &Arc<Self>| {
            let mut jobs = runtime.gate_jobs.lock().expect("程序门表锁被毒化");
            if jobs
                .get(gate_id.as_str())
                .is_some_and(|entry| entry.attempt_id == attempt_id)
            {
                jobs.remove(gate_id.as_str());
            }
        };
        let task = match self.store.task(&gate_id) {
            Ok(Some(task)) => task,
            _ => {
                cleanup(&self);
                return;
            }
        };
        let commands = task.gate_commands().to_vec();
        let cwd = gate_run_cwd(&self.store, &task);
        // 跑命令这一段与里程碑可执行检查共用 run_gate_commands（D186：复用 D98 跑法，不另写）。
        let (checks, undetermined) = run_gate_commands(&registry, &commands, &cwd, &running).await;
        cleanup(&self);
        let conclusion = if undetermined.is_some() {
            GateConclusion::Undetermined
        } else if checks
            .iter()
            .any(|check| check.exit_code.is_some_and(|code| code != 0))
        {
            GateConclusion::NeedsFix
        } else {
            GateConclusion::Pass
        };
        let summary = match conclusion {
            GateConclusion::Pass => format!("程序门通过：{} 条命令全部退出码 0", commands.len()),
            GateConclusion::NeedsFix => {
                let bad = checks
                    .iter()
                    .filter(|check| check.exit_code.is_some_and(|code| code != 0))
                    .count();
                let first = checks
                    .iter()
                    .find(|check| check.exit_code.is_some_and(|code| code != 0));
                match first {
                    Some(check) => format!(
                        "{} 条命令：{} 条退出码非 0（{} → {}）",
                        commands.len(),
                        bad,
                        check.command,
                        check.exit_code.unwrap_or(0)
                    ),
                    None => "程序门需修正".to_owned(),
                }
            }
            GateConclusion::Undetermined => format!(
                "程序门未确定：{}",
                undetermined.unwrap_or_else(|| "没跑完".to_owned())
            ),
        };
        match self.store.record_program_gate_result(
            &gate_id,
            attempt_id,
            summary,
            checks,
            conclusion,
            Self::now(),
        ) {
            Ok(_) if conclusion == GateConclusion::NeedsFix => {
                // 程序门判需修正：同样给被把关任务的候选 Attempt 记打回。
                if let Some(need) = task.needs.first()
                    && let Some(handoff) = need.handoff.as_ref()
                {
                    crate::skill_usage::record_returned_for_report(
                        &self.data_dir,
                        need.from.as_str(),
                        handoff.report_id.as_str(),
                        skillstore::JudgedBy::Gate,
                    );
                }
            }
            Ok(_) => {}
            Err(error) => eprintln!("程序门 {gate_id} 的结果没写进任务库：{error}"),
        }
        self.wake();
    }

    /// 停一个任务：立即停走「先持久、再取消」；收尾停走「插固定说明、打标记、等报」。
    ///
    /// 页面（Call::TaskStop）和 Kind 的 task_stop 都调到这一个方法。
    /// ：改命令前停门；停那次检查的原因写「命令已改」。
    pub(crate) async fn stop_gate_for_update(
        &self,
        task_id: &str,
    ) -> Result<crate::protocol::TaskStopResponse, ServiceError> {
        let id = TaskId::from(task_id);
        let Some(attempt) = self
            .store
            .task(&id)
            .map_err(|error| ServiceError::TaskUnavailable(error.to_string()))?
            .and_then(|task| task.latest_attempt().cloned())
        else {
            return Ok(crate::protocol::TaskStopResponse {
                stopped: false,
                stage: self
                    .store
                    .stage(&id)
                    .map(|stage| stage_key(stage).to_owned())
                    .unwrap_or_default(),
                message: NOT_RUNNING.to_owned(),
            });
        };
        if attempt.ended_at.is_some() {
            return Ok(crate::protocol::TaskStopResponse {
                stopped: false,
                stage: self
                    .store
                    .stage(&id)
                    .map(|stage| stage_key(stage).to_owned())
                    .unwrap_or_default(),
                message: NOT_RUNNING.to_owned(),
            });
        }
        self.stop_program_gate(task_id, &id, attempt.id, "命令已改")
            .await
    }

    /// ：停程序门——结束当前进程组；结果由 run_program_gate 写成「未确定」。
    pub(crate) async fn stop_program_gate(
        &self,
        task_id: &str,
        id: &TaskId,
        attempt_id: AttemptId,
        reason: &str,
    ) -> Result<crate::protocol::TaskStopResponse, ServiceError> {
        let outcome = self.stop_gate_commands(id, attempt_id, reason).await;
        if !outcome.is_found() {
            let stage = self
                .store
                .stage(id)
                .map_err(|error| ServiceError::TaskUnavailable(format!("阶段读不出来：{error}")))?;
            return Ok(crate::protocol::TaskStopResponse {
                stopped: false,
                stage: stage_key(stage).to_owned(),
                message: NOT_RUNNING.to_owned(),
            });
        }
        let stage = self
            .store
            .stage(id)
            .map_err(|error| ServiceError::TaskUnavailable(format!("阶段读不出来：{error}")))?;
        Ok(crate::protocol::TaskStopResponse {
            stopped: true,
            stage: stage_key(stage).to_owned(),
            message: format!(
                "已停程序门：结束正在跑的命令，这次检查记未确定（任务 {task_id}，阶段：{}）。",
                stage_label(stage)
            ),
        })
    }

    /// 里程碑可执行检查在跑时立即停：结束命令；Attempt 由 run_milestone_checks 记 stopped。
    pub(crate) async fn stop_milestone_checks(
        &self,
        task_id: &str,
        id: &TaskId,
        attempt_id: AttemptId,
    ) -> Result<crate::protocol::TaskStopResponse, ServiceError> {
        let outcome = self.stop_gate_commands(id, attempt_id, "被停").await;
        if !outcome.is_found() {
            let stage = self
                .store
                .stage(id)
                .map_err(|error| ServiceError::TaskUnavailable(format!("阶段读不出来：{error}")))?;
            return Ok(crate::protocol::TaskStopResponse {
                stopped: false,
                stage: stage_key(stage).to_owned(),
                message: NOT_RUNNING.to_owned(),
            });
        }
        let stage = self
            .store
            .stage(id)
            .map_err(|error| ServiceError::TaskUnavailable(format!("阶段读不出来：{error}")))?;
        Ok(crate::protocol::TaskStopResponse {
            stopped: true,
            stage: stage_key(stage).to_owned(),
            message: format!(
                "已立即停：结束正在跑的检查命令，这次检查不会开核验（任务 {task_id}，阶段：{}）。",
                stage_label(stage)
            ),
        })
    }

    /// 程序门与里程碑共用：置停因、结束当前命令进程组；返回命令收束的正式结果。
    pub(crate) async fn stop_gate_commands(
        &self,
        id: &TaskId,
        attempt_id: AttemptId,
        reason: &str,
    ) -> GateStopOutcome {
        let running = self
            .gate_jobs
            .lock()
            .expect("程序门表锁被毒化")
            .get(id.as_str())
            .filter(|running| running.attempt_id == attempt_id)
            .cloned();
        let Some(running) = running else {
            return GateStopOutcome::NotRunning;
        };
        *running.stop_reason.lock().expect("程序门停因锁被毒化") = Some(reason.to_owned());
        running.cancelled.store(true, Ordering::SeqCst);
        let job = running.job_id.lock().expect("程序门 job 锁被毒化").clone();
        if let Some(job_id) = job {
            if let Err(error) =
                running
                    .registry
                    .request_kill(&job_id, Some(STOPPED_JOB_REASON.to_owned()), false)
            {
                eprintln!("停程序门命令失败：{}", error.message);
            }
            let termination = match running
                .registry
                .await_termination(&job_id, tools::KILL_GRACE)
                .await
            {
                Ok(termination) => termination,
                Err(error) => {
                    eprintln!("等程序门命令结束失败：{}", error.message);
                    return GateStopOutcome::Unconfirmed;
                }
            };
            return if termination.is_terminated() {
                GateStopOutcome::Stopped
            } else {
                GateStopOutcome::Unconfirmed
            };
        }
        GateStopOutcome::Preparing
    }

    /// ：结果卡上的里程碑事实（门卡 = 等你判 + 核查对象；被把关卡 = 等核查）。
    pub(crate) fn gate_card_facts(&self, task: &Task, report: &Report) -> Option<Value> {
        if report.state != ReportState::Ready {
            return None;
        }
        if task.is_gate() {
            let need = task.needs.first()?;
            let guarded = self.store.task(&need.from).ok().flatten()?;
            let candidate = task.latest_attempt()?.handoffs.first()?.clone();
            let ordinal = ready_report_ordinal(&guarded, &candidate.report_id)?;
            return Some(json!({
                "milestone": true,
                "state": "pending_verdict",
                "guarded": {"id": guarded.id.as_str(), "title": guarded.title},
                "candidate": {
                    "report_id": candidate.report_id.as_str(),
                    "requirement_version": candidate.requirement_version,
                    "ordinal": ordinal,
                },
            }));
        }
        let parent = task.parent.as_ref()?;
        for sibling in self.store.children(parent).ok()? {
            if sibling.is_gate()
                && sibling
                    .needs
                    .first()
                    .is_some_and(|need| need.from == task.id)
            {
                // 这不是门第一次核：卡上自动行要说「核查自动重跑」。
                let recheck = sibling.latest_attempt().is_some();
                return Some(json!({
                    "milestone": true,
                    "state": "waiting",
                    "id": sibling.id.as_str(),
                    "title": sibling.title,
                    "recheck": recheck,
                    "program": sibling.is_program_gate(),
                    "commands": sibling.gate_commands().iter().map(|command| command.command.clone()).collect::<Vec<_>>(),
                }));
            }
        }
        None
    }
}

#[cfg(test)]
mod worktree_gate_tests {
    use super::*;

    fn draft(cwd: &std::path::Path, title: &str) -> tasks::NewTask {
        tasks::NewTask {
            title: title.to_owned(),
            requirement: "在工作树里写产物".to_owned(),
            dod: "产物存在".to_owned(),
            cwd: cwd.to_path_buf(),
            conversation: tasks::ConversationId::new("kind"),
            model: tasks::ModelChoice {
                connection: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                effort_wanted: "high".to_owned(),
            },
            tools: Vec::new(),
            quote: None,
            quote_source: None,
            kind_note: None,
            authorized: None,
            project_id: None,
            cwd_source: None,
            flow: None,
        }
    }

    /// D86/D183：被把关任务开了工作树，程序门的命令要跑在工作树的同样相对位置；
    /// 产物只在工作树里时 test -f 退出码 0，在原目录跑则非 0。
    #[tokio::test]
    async fn a_program_gate_command_finds_only_the_worktree_result() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        let worktree_root = temp.path().join("worktrees").join("guarded");
        let worktree_cwd = worktree_root.join("sub");
        std::fs::create_dir_all(&worktree_cwd).unwrap();
        std::fs::write(worktree_cwd.join("result.txt"), "done").unwrap();

        let store = tasks::Store::open(temp.path().join("tasks.sqlite")).unwrap();
        let root = store
            .create_graph(
                tasks::NewGraph {
                    root: draft(&repo, "总任务"),
                    subtasks: vec![
                        tasks::NewSubtask {
                            task: draft(&repo.join("sub"), "被把关"),
                            policy: tasks::TaskPolicy {
                                worktree: true,
                                ..tasks::TaskPolicy::default()
                            },
                            after: Vec::new(),
                            milestone: false,
                            program_gate: Vec::new(),
                        },
                        tasks::NewSubtask {
                            task: draft(&repo.join("sub"), "程序门"),
                            policy: tasks::TaskPolicy::default(),
                            after: vec![0],
                            milestone: true,
                            program_gate: vec![tasks::GateCommand {
                                command: "test -f result.txt".to_owned(),
                                timeout_ms: None,
                            }],
                        },
                    ],
                },
                0,
            )
            .unwrap();
        let children = store.children(&root.id).unwrap();
        let guarded = store.task(&children[0].id).unwrap().unwrap();
        store
            .attach_worktree(
                &guarded.id,
                tasks::Worktree {
                    root: worktree_root.clone(),
                    repo: repo.clone(),
                    cwd: worktree_cwd.clone(),
                },
            )
            .unwrap();
        let gate = store.task(&children[1].id).unwrap().unwrap();
        let cwd = gate_run_cwd(&store, &gate);
        assert_eq!(cwd, worktree_cwd, "门换到工作树里同样的相对位置");

        let registry = Arc::new(TaskRegistry::detached(temp.path().to_path_buf()));
        let running = RunningGate {
            attempt_id: AttemptId(1),
            registry: Arc::clone(&registry),
            job_id: Mutex::new(None),
            current_index: Mutex::new(None),
            stop_reason: Mutex::new(None),
            cancelled: AtomicBool::new(false),
        };
        let commands = gate.gate_commands().to_vec();
        let (checks, undetermined) = run_gate_commands(&registry, &commands, &cwd, &running).await;
        assert!(undetermined.is_none(), "{undetermined:?}");
        assert_eq!(checks.len(), 1);
        assert_eq!(
            checks[0].exit_code,
            Some(0),
            "工作树里 test -f 应当 0：{checks:?}"
        );

        // 同一条命令在原目录跑：非 0（0 是换到工作树换来的，不是命令本身恒真）。
        let (original, _) =
            run_gate_commands(&registry, &commands, &repo.join("sub"), &running).await;
        assert_ne!(
            original[0].exit_code,
            Some(0),
            "原目录没有产物：{original:?}"
        );
    }
}

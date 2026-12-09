//! 裸宿主：只绑定一个 Agent，把调用翻译成 Agent 操作；不碰 Keyring 和根状态。

use std::sync::{Arc, Mutex};

use agent::{Agent, AgentError, SendAdmission, TurnStopMode, TurnStopQueue, TurnStopTarget};
use model::{ContentBlock, Message, UserMessage};
use tokio::sync::broadcast;

use crate::SERVICE_EVENT_CHANNEL_CAPACITY;
use crate::error::ServiceError;
use crate::events::{page_events, service_event};
use crate::protocol::{
    AnswerRequest, AnswerResponse, Call, CancelRequest, CancelResponse, CardActResponse,
    CompactCounts, CompactRequest, CompactResponse, DeliveryMode, DismissQuestionsRequest,
    DismissQuestionsResponse, EventsRequest, EventsResponse, FollowRequest, FollowResponse,
    HostLocation, MonitorReportResponse, Object, RecheckResponse, Response, RewindAction,
    RewindApplied, RewindRequest, RewindResponse, RootState, SendRequest, SendResponse,
    ServiceEvent, StatusRequest, StatusResponse, TurnStopJobOutcomeView, TurnStopJobView,
    TurnStopReceiptView, TurnStopSettlementView,
};

/// 一次总结事务在放写锁前固定下来的用量区间。
///
/// `compaction_id` 是这次事务写进日志的 id；`start_seq` 是它的 compaction/start；
/// `end_seq` 有结束时是 compaction/end，没有时是事务终止那一刻的日志末端。
pub struct CompactionWindow {
    pub compaction_id: String,
    pub start_seq: u64,
    pub end_seq: u64,
}

/// 收尾时手动压缩的原生命周期状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionShutdown {
    /// 收尾时没有在飞的手动压缩。
    Idle,
    /// 收尾时有在飞的手动压缩；收尾不能确认这次压缩完成。
    Active,
}

/// 停服务收尾的正式结果：绑定这个会话/宿主。
///
/// 只报本地 owner 能确认的事实；本次外部效果不在这些 owner 的证明范围，
/// 调用方必须按未知处理，不能当作已撤销。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostShutdown {
    /// 驱动已空闲（没有在跑的轮次，也没有会唤醒它的排队输入）。
    pub idle: bool,
    /// 会话单写者锁已显式放下，别的宿主可以立刻重开。
    pub writer_closed: bool,
    /// 手动压缩是否已在收尾时收束；`Active` 明确未确认。
    pub compaction: CompactionShutdown,
}

impl HostShutdown {
    /// 宿主本地收尾是否已由空闲、放锁与无在飞压缩三个 owner 事实同时确认。
    pub fn is_confirmed(&self) -> bool {
        self.idle && self.writer_closed && matches!(self.compaction, CompactionShutdown::Idle)
    }
}

/// agent 的按轮停止结果转成线上附加回执；旧布尔和旧字段的含义不动。
pub(crate) fn turn_stop_receipt(result: agent::TurnStopResult) -> TurnStopReceiptView {
    let settlement = match result.conclusion {
        agent::TurnStopConclusion::Stopped => TurnStopSettlementView::Stopped,
        agent::TurnStopConclusion::TurnEnded => TurnStopSettlementView::TurnEnded,
        agent::TurnStopConclusion::Unconfirmed => TurnStopSettlementView::Unconfirmed,
        agent::TurnStopConclusion::NoTarget => TurnStopSettlementView::NoTarget,
    };
    TurnStopReceiptView {
        turn: result.turn,
        settlement,
        message: result.message,
        jobs: result
            .jobs
            .into_iter()
            .map(|job| TurnStopJobView {
                id: job.id,
                outcome: match job.outcome {
                    agent::TurnStopJobOutcome::Terminated => TurnStopJobOutcomeView::Terminated,
                    agent::TurnStopJobOutcome::Unconfirmed => TurnStopJobOutcomeView::Unconfirmed,
                },
            })
            .collect(),
    }
}

/// 与载体无关的服务宿主：绑定一个 Agent/会话，调用经 dispatch 进入，事件从广播流出。
pub struct ServiceHost {
    agent: Agent,
    events: broadcast::Sender<ServiceEvent>,
    /// 串行化发送受理：并发同 requestId 时一次进、其余拿到 durable 判重。
    send_lock: tokio::sync::Mutex<()>,
    forward: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 恢复时连文件一起退（任务对话按影子快照；Kind 没有）。
    file_rewind:
        Option<Arc<dyn Fn(u64) -> Result<crate::snapshot::RestoreReport, String> + Send + Sync>>,
}

impl ServiceHost {
    /// 建宿主并开始把 Agent 的日志事件转发成服务事件（seq/type/data 都来自日志事实）。
    pub fn new(agent: Agent) -> Self {
        Self::new_with_memory(agent, None)
    }

    pub fn new_with_memory(
        agent: Agent,
        memory: Option<Arc<crate::memory::MemoryRuntime>>,
    ) -> Self {
        let (events, _) = broadcast::channel(SERVICE_EVENT_CHANNEL_CAPACITY);
        let mut source = agent.subscribe_session_events();
        let forward_tx = events.clone();
        let conversation_id = agent.id().as_str().to_owned();
        let forward_memory = memory.clone();
        let forward = tokio::spawn(async move {
            loop {
                match source.recv().await {
                    Ok(event) => {
                        if let Some(memory) = &forward_memory {
                            memory.index_session_event(&conversation_id, &event);
                        }
                        #[expect(
                            clippy::let_underscore_must_use,
                            reason = "转发端在订阅者关闭时不能停，继续消费到源关闭"
                        )]
                        let _ = forward_tx.send(service_event(&event));
                    }
                    // 订阅者落后时继续转发，补齐由调用方的 follow 负责；转发端自己不能停。
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        Self {
            agent,
            events,
            send_lock: tokio::sync::Mutex::new(()),
            forward: Mutex::new(Some(forward)),
            file_rewind: None,
        }
    }

    /// 接上「恢复连文件一起退」：闭包按目标轮号回退文件并给照实说明。
    pub fn with_file_rewind(
        mut self,
        file_rewind: Arc<
            dyn Fn(u64) -> Result<crate::snapshot::RestoreReport, String> + Send + Sync,
        >,
    ) -> Self {
        self.file_rewind = Some(file_rewind);
        self
    }

    /// 选模型（下一轮生效；正在跑的请求不受影响）。
    pub fn select_model(&self, model: String) {
        self.agent.select_model(model);
    }

    /// 宿主绑定的 Agent（会话选择写日志/判断 busy；调用方不要长期持有）。
    pub fn agent(&self) -> &Agent {
        &self.agent
    }

    /// 服务对象（第一版：会话 id；16b 换成 Kind 根会话实体）。
    pub fn object(&self) -> Object {
        Object {
            session_id: self.agent.id().as_str().to_owned(),
        }
    }

    /// 事件订阅端（载体每连接一个）；协议方法 events 见下方同名 RPC。
    pub fn subscribe_events(&self) -> broadcast::Receiver<ServiceEvent> {
        self.events.subscribe()
    }

    /// 不落日志的 AgentEvent 订阅端（流式文本、用量等）；任务对话的 live 帧用它。
    pub fn subscribe_agent_events(&self) -> broadcast::Receiver<agent::AgentEvent> {
        self.agent.subscribe()
    }

    /// 唯一的调用入口：载体把线上请求解码成 Call，结果编码回 Response。
    pub async fn dispatch(&self, call: Call) -> Result<Response, ServiceError> {
        match call {
            Call::Send(request) => self.send(request).await.map(Response::Send),
            Call::AboutRead(_)
            | Call::ExecLinesUpdate(_)
            | Call::NotificationSettingsRead(_)
            | Call::NotificationSettingsUpdate(_)
            | Call::NotificationPermissionCheck(_)
            | Call::DiagnosticsExport(_)
            | Call::DiagnosticsOpen(_)
            | Call::FileReveal(_)
            | Call::RulesRead(_)
            | Call::RuleSave(_)
            | Call::RuleDelete(_)
            | Call::WebSearchRead(_)
            | Call::WebSearchOpen(_)
            | Call::WebSearchClose(_)
            | Call::WebSearchPrioritySet(_)
            | Call::WebSearchScheduleSet(_)
            | Call::WebSearchKeySave(_)
            | Call::WebSearchKeyDelete(_)
            | Call::WebSearchHostSet(_)
            | Call::WebSearchAuthSet(_)
            | Call::WebSearchCheck(_) => Err(crate::error::ServiceError::SettingsOnBareHost),
            Call::Cancel(request) => self.cancel(request).await.map(Response::Cancel),
            Call::Answer(request) => self.answer(request).await.map(Response::Answer),
            Call::DismissQuestions(request) => self
                .dismiss_questions(request)
                .await
                .map(Response::DismissQuestions),
            Call::Compact(request) => self.compact(request).await.map(Response::Compact),
            Call::Rewind(request) => self.rewind(request).await.map(Response::Rewind),
            Call::Status(request) => self.status(request).await.map(Response::Status),
            Call::Follow(request) => self.follow(request).await.map(Response::Follow),
            Call::Events(request) => self.events(request).await.map(Response::Events),
            // 监控上报只对 Web 载体有意义：裸宿主没有 Monitor，接受但不记。
            Call::MonitorReport(_) => {
                Ok(Response::MonitorReport(MonitorReportResponse { ok: true }))
            }
            // 裸宿主没有登记的动作，也就没有卡；点按钮什么也不发生。
            Call::CardAct(_) => Ok(Response::CardAct(CardActResponse { decision: None })),
            Call::ActionDescribe(_) | Call::ActionAct(_) => Err(ServiceError::TaskUnavailable(
                "动作登记只能由根宿主执行".to_owned(),
            )),
            // 导出导入写本机文件、跨三个域写库；只有根宿主有这份装配。
            Call::ShareExport(_)
            | Call::ShareImportPreview(_)
            | Call::ShareImport(_)
            | Call::ShareRead(_)
            | Call::ShareDelete(_) => Err(ServiceError::ShareUnavailable(
                "导出导入只能由根宿主提供".to_owned(),
            )),
            // task-delivery 只能由根宿主读（任务库在根宿主手里）。
            Call::TaskDelivery(_) => Err(ServiceError::TaskUnavailable(
                "交付记录只能由根宿主读".to_owned(),
            )),
            // task-read 只能由根宿主打开（任务库在根宿主手里）。
            Call::TaskRead(_) => Err(ServiceError::TaskUnavailable(
                "任务对话只能由根宿主打开".to_owned(),
            )),
            // 停任务同样要根宿主手里的事实（任务库和在跑表）。
            Call::TaskStop(_) => Err(ServiceError::TaskUnavailable(
                "停任务只能由根宿主做".to_owned(),
            )),
            // 停下这一轮也一样。
            Call::TaskInterrupt(_) => Err(ServiceError::TaskUnavailable(
                "停这一轮只能由根宿主做".to_owned(),
            )),
            // 在任务对话里说话同样走根宿主（任务库和效果泵）。
            Call::TaskSay(_) => Err(ServiceError::TaskUnavailable(
                "任务对话只能由根宿主说".to_owned(),
            )),
            // 工作快照要任务库和 Kind 根会话，只有根宿主有。
            Call::Work(_) => Err(ServiceError::TaskUnavailable(
                "工作快照只能由根宿主读".to_owned(),
            )),
            Call::MonitorSnapshot(_) | Call::MonitorTask(_) => Err(ServiceError::TaskUnavailable(
                "监控只能由根宿主读".to_owned(),
            )),
            Call::TaskAcceptMany(_) => Err(ServiceError::TaskUnavailable(
                "组接受只能由根宿主做".to_owned(),
            )),
            // 项目库在根宿主手里。
            Call::ProjectList(_)
            | Call::ProjectCreate(_)
            | Call::ProjectUpdate(_)
            | Call::TaskSetProject(_) => Err(ServiceError::TaskUnavailable(
                "项目只能由根宿主读写".to_owned(),
            )),
            // recheck 只对 RootHost 有意义；裸 ServiceHost 直接回根状态 ok（宿主不回退）。
            Call::Recheck(_) => Ok(Response::Recheck(RecheckResponse {
                root: RootState::Ok,
                host: HostLocation::default(),
            })),
            // 设置接口由 RootHost 提供；裸宿主没有 Keyring。
            Call::ModelSettings(_)
            | Call::ModelSettingsUpdate(_)
            | Call::BackgroundModelsUpdate(_)
            | Call::DisabledModelsSet(_)
            | Call::DisabledModelsCheck(_)
            | Call::ConnectionSave(_)
            | Call::ConnectionDelete(_)
            | Call::AvailableModels(_)
            | Call::ConnectionUpdate(_)
            | Call::ConnectionRevoke(_)
            | Call::KeyringRelocate(_)
            | Call::KeyringReopen(_)
            | Call::KeyringRestart(_)
            | Call::Issues(_)
            | Call::FirstUse(_)
            | Call::SessionModelSelect(_)
            | Call::ConnectionQuota(_)
            | Call::ExaKey(_)
            | Call::ExaKeySave(_)
            | Call::ExaKeyCheck(_)
            | Call::ExaKeyDelete(_)
            | Call::SettingsUpdate(_)
            | Call::VisionTest(_)
            | Call::ScreenPermission(_)
            | Call::PackageStatus(_)
            | Call::PackageUninstall(_)
            | Call::PluginList(_)
            | Call::PluginSet(_)
            | Call::FileReadBytes(_)
            | Call::OfficePreview(_)
            | Call::AttachmentPut(_)
            | Call::AttachmentGet(_)
            | Call::FileReferencesList(_)
            | Call::GateJudge(_)
            | Call::TaskContinue(_) => Err(ServiceError::SettingsOnBareHost),
            // 记忆页只在根宿主上：裸宿主没有记忆库。
            Call::MemoryRead(_) | Call::MemoryAction(_) => Err(ServiceError::MemoryUnavailable(
                "记忆页只能由根宿主提供".to_owned(),
            )),
            // 技能库也只在根宿主的数据目录里。
            Call::SkillList(_)
            | Call::SkillRead(_)
            | Call::SkillFileRead(_)
            | Call::SkillUpstreamDecide(_)
            | Call::SkillImportRead(_)
            | Call::SkillImportFileRead(_)
            | Call::SkillImportInstall(_)
            | Call::SkillCopyChange(_)
            | Call::SkillCopyUndo(_) => Err(ServiceError::SkillUnavailable(
                "能力页只能由根宿主提供".to_owned(),
            )),
            // 日历库在根宿主的任务执行者手里。
            Call::CalendarRead(_) | Call::CalendarAction(_) => Err(ServiceError::TaskUnavailable(
                "日历只能由根宿主提供".to_owned(),
            )),
            // 角色库在根宿主的数据目录里。
            Call::TeamRead(_) | Call::TeamAction(_) => Err(ServiceError::TeamUnavailable(
                "团队只能由根宿主提供".to_owned(),
            )),
            // 流程库也在根宿主的数据目录里。
            Call::FlowRead(_) | Call::FlowCheck(_) | Call::FlowAction(_) => Err(
                ServiceError::FlowUnavailable("流程只能由根宿主提供".to_owned()),
            ),
        }
    }

    /// 发消息：requestId 幂等（DSH prompt 的 requestId；判定在 Agent 的 durable rpcId 上：
    /// 同一 id 已进 inbox 或已落日志就不再插入，重启后仍然有效）。
    pub async fn send(&self, request: SendRequest) -> Result<SendResponse, ServiceError> {
        let message = UserMessage::text(request.content).with_origin(model::MessageOrigin::User);
        self.send_message(&request.request_id, message, request.delivery)
            .await
    }

    /// 发送一条已经拼好的块状用户消息（RootHost 解析附件后走这里）。
    pub async fn send_message(
        &self,
        request_id: &str,
        message: UserMessage,
        delivery: DeliveryMode,
    ) -> Result<SendResponse, ServiceError> {
        let no_admission: Option<fn() -> Result<(), AgentError>> = None;
        self.send_message_with(request_id, message, delivery, no_admission)
            .await
    }

    /// 受管发送：`acquire` 在真实同步提交栈上调用；直接回答未提交时允许再取一次，
    /// 实际 inbox 提交另行取得新鲜许可。许可不跨 await。
    pub async fn send_message_guarded<F, G>(
        &self,
        request_id: &str,
        message: UserMessage,
        delivery: DeliveryMode,
        acquire: F,
    ) -> Result<SendResponse, ServiceError>
    where
        F: Fn() -> Result<G, AgentError> + Send,
    {
        self.send_message_with(request_id, message, delivery, Some(acquire))
            .await
    }

    async fn send_message_with<F, G>(
        &self,
        request_id: &str,
        message: UserMessage,
        delivery: DeliveryMode,
        acquire: Option<F>,
    ) -> Result<SendResponse, ServiceError>
    where
        F: Fn() -> Result<G, AgentError> + Send,
    {
        // 问题卡等回答时，用户自己说的一句当回答这张卡：不排下一轮，工具结果带回原话
        // （图片/引用/@对象也转述），原消息记成 user/message，本轮继续。
        // 程序注入的 Steer（任务报回/唤醒等）不是回答：按原路投递。
        let wakes = !matches!(delivery, DeliveryMode::Inject);
        let delivery: agent::Delivery = delivery.into();
        if wakes
            && self.agent.is_running()
            && !self.agent.pending_questions().is_empty()
            && agent::is_typed_user_message(message.as_message())
        {
            let _serialized = self.send_lock.lock().await;
            let text = question_reply_text(message.as_message());
            // 记下来的原消息带上这次请求的 rpcId（幂等/追溯与正常发送一致）。
            let mut direct = message.as_message().clone();
            direct.source = model::MessageSource::User {
                rpc_id: Some(request_id.to_owned()),
            };
            if !text.trim().is_empty() {
                let answered = match &acquire {
                    Some(acquire) => {
                        let permit = acquire().map_err(ServiceError::from)?;
                        let answered = self.agent.reply_questions_with_message(text, direct);
                        drop(permit);
                        answered
                    }
                    None => self.agent.reply_questions_with_message(text, direct),
                };
                if answered {
                    return Ok(SendResponse {
                        request_id: request_id.to_owned(),
                        accepted: true,
                        duplicate: false,
                    });
                }
            }
        }
        // 串行受理：并发同 id 时第一个进，其余在 Agent 的 durable 判重里变成 Duplicate。
        let _serialized = self.send_lock.lock().await;
        let admission = match acquire {
            Some(acquire) => {
                self.agent
                    .send_with_request_id_guarded(request_id, message, delivery, acquire)
                    .await?
            }
            None => {
                self.agent
                    .send_with_request_id(request_id, message, delivery)
                    .await?
            }
        };
        Ok(SendResponse {
            request_id: request_id.to_owned(),
            accepted: true,
            duplicate: matches!(admission, SendAdmission::Duplicate),
        })
    }

    /// 程序往会话日志追加一条事件（记忆小卡等）；不投给模型，只落日志并经广播推给页面。
    pub async fn append_event(&self, kind: session::EventKind) -> Result<(), ServiceError> {
        let result = self
            .agent
            .append_event(kind)
            .await
            .map_err(ServiceError::from);
        // 落完再叫醒等待者：醒来看到的是已经追加过的事实。
        crate::notify_test_waiters();
        result
    }

    /// 取消当前轮（只清用户自己排队的消息；程序消息留在队列，照旧送到；再中止正在跑的轮）。
    ///
    /// 有界等到原轮结束记录和同轮命令 owner 的正式结果；回执绑定接纳点的原轮。
    pub async fn cancel(&self, request: CancelRequest) -> Result<CancelResponse, ServiceError> {
        let target = match request.turn {
            Some(turn) => TurnStopTarget::Turn(turn),
            None => TurnStopTarget::AdmissionPoint,
        };
        let admission = self
            .agent
            .request_turn_stop(
                target,
                TurnStopQueue::ClearUserMessages,
                TurnStopMode::CancelTurn,
            )
            .await?;
        let settlement = self
            .agent
            .settle_turn_stop(admission, "用户停下这一轮")
            .await;
        Ok(CancelResponse {
            cancelled: true,
            stop: Some(turn_stop_receipt(settlement)),
        })
    }

    /// 回答整批：逐题走 Agent::answer；有一题被拒就报错（已应用的保留）。
    pub async fn answer(&self, request: AnswerRequest) -> Result<AnswerResponse, ServiceError> {
        let mut applied = 0;
        for answer in request.answers {
            let accepted = self
                .agent
                .answer(&answer.question_id, answer.selected, answer.custom)
                .await;
            if !accepted {
                return Err(ServiceError::AnswerRejected(answer.question_id));
            }
            applied += 1;
        }
        Ok(AnswerResponse { applied })
    }

    /// 关掉不答：撤掉当前全部待答问题（面板关掉的动作）。
    /// 逐条映射 Agent::cancel_question：等待中的批整批标记撤销，整批 settle 后
    /// hook 以 ASK_ABORTED 工具错误收尾、本轮继续；重启恢复的批第一条就把整批移除，
    /// 已收的答案补写 question/answered、未答的写 question/cancelled（不投迟到回答）。
    pub async fn dismiss_questions(
        &self,
        _request: DismissQuestionsRequest,
    ) -> Result<DismissQuestionsResponse, ServiceError> {
        let mut dismissed = false;
        for question in self.agent.pending_questions() {
            if self.agent.cancel_question(&question.id).await {
                dismissed = true;
            }
        }
        Ok(DismissQuestionsResponse { dismissed })
    }

    /// 手动压缩（DSH command-compact）：返回替换计数，没有可压缩历史时 None。
    pub async fn compact(&self, request: CompactRequest) -> Result<CompactResponse, ServiceError> {
        let outcome = self.agent.compact(request.command_id).await?;
        Ok(CompactResponse {
            compacted: outcome.map(|outcome| CompactCounts {
                shadowed_items: outcome.shadowed_items,
                shadowed_tokens: outcome.shadowed_tokens,
            }),
        })
    }

    /// 恢复/总结（list 只读；apply 三个动作写日志并返回区间）。
    pub async fn rewind(&self, request: RewindRequest) -> Result<RewindResponse, ServiceError> {
        if request.action == RewindAction::List {
            return Ok(RewindResponse {
                messages: crate::rewind::candidates(&self.agent.session_events_from(0)),
                applied: None,
            });
        }
        let from_seq = request
            .from_seq
            .ok_or_else(|| ServiceError::RewindRejected("没有指定从那句开始".to_owned()))?;
        if self.agent.is_running() {
            return Err(ServiceError::RewindRejected(
                "Kind 正在跑这一轮，先停止再回退或总结".to_owned(),
            ));
        }
        let events = self.agent.session_events_from(0);
        crate::rewind::validate(&events, from_seq, request.action)?;
        let target_turn = events
            .iter()
            .find(|event| event.seq == from_seq)
            .and_then(|event| match &event.kind {
                session::EventKind::UserMessage { turn, .. } => Some(*turn),
                _ => None,
            });
        let outcome = match request.action {
            RewindAction::Restore => self.agent.rewind_restore(from_seq).await?,
            RewindAction::SummarizeFrom => self.agent.rewind_summarize_from(from_seq).await?,
            RewindAction::SummarizeUpTo => self.agent.rewind_summarize_up_to(from_seq).await?,
            RewindAction::List => unreachable!("list 在上面已返回"),
        };
        let files = match (&self.file_rewind, target_turn, request.action) {
            (Some(restore), Some(turn), RewindAction::Restore) => Some(match restore(turn) {
                Ok(report) if !report.errors.is_empty() => format!(
                    "文件只退回一部分（{} 个根）；没退成的：{}；被 git 忽略的文件不退，发到外面的退不回",
                    report.roots,
                    report.errors.join("；")
                ),
                Ok(report) if report.roots == 0 => {
                    "文件没有要退的改动；被 git 忽略的文件不退，发到外面的退不回".to_owned()
                }
                Ok(report) => format!(
                    "文件退回到那一步之前（{} 个根）；被 git 忽略的文件不退，发到外面的退不回",
                    report.roots
                ),
                Err(error) => format!("文件没退成：{error}"),
            }),
            _ => None,
        };
        Ok(RewindResponse {
            messages: Vec::new(),
            applied: Some(RewindApplied {
                event_seq: outcome.event_seq,
                checkpoint_seq: outcome.checkpoint_seq,
                start_seq: outcome.start_seq,
                end_seq: outcome.end_seq,
                files,
            }),
        })
    }

    /// 被动状态第一版：对象 + 是否有一轮在跑 + 待答问题数 + 会话工作目录。
    pub async fn status(&self, _request: StatusRequest) -> Result<StatusResponse, ServiceError> {
        Ok(StatusResponse {
            object: self.object(),
            running: self.agent.is_running(),
            pending_questions: self.agent.pending_questions().len(),
            stats: None,
            cwd: Some(self.agent.cwd().to_string_lossy().into_owned()),
        })
    }

    /// 总结收尾前固定这次事务的用量区间。
    ///
    /// `before_seq` 是打开宿主、拿到写者之后记的日志末端。写者还握着，这之后只可能
    /// 读到这次调用自己写的段：取第一条 compaction/start 当本次 id；有同 id 的 end
    /// 用 end，没有就止于当前日志末端。放锁以后再出现的别段不参与。
    pub fn compaction_window_since(&self, before_seq: u64) -> Option<CompactionWindow> {
        let events = self.agent.session_events_from(before_seq);
        let start = events
            .iter()
            .find(|event| matches!(event.kind, session::EventKind::CompactionStart { .. }))?;
        let session::EventKind::CompactionStart { compaction_id, .. } = &start.kind else {
            return None;
        };
        let end_seq = events
            .iter()
            .find_map(|event| match &event.kind {
                session::EventKind::CompactionEnd {
                    compaction_id: id, ..
                } if id == compaction_id => Some(event.seq),
                _ => None,
            })
            .unwrap_or_else(|| events.last().map_or(start.seq, |event| event.seq));
        Some(CompactionWindow {
            compaction_id: compaction_id.clone(),
            start_seq: start.seq,
            end_seq,
        })
    }

    /// 停服务收尾——取消正在跑的一轮、等驱动空闲（日志收尾完整、写锁随 Agent drop 释放）。
    /// 返回这次收尾的正式结果：空闲与放锁分别由原 owner 确认。
    pub async fn shutdown(&self) -> HostShutdown {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "停服务收尾；取消失败也要继续等 idle"
        )]
        let _ = self.agent.cancel().await;
        self.finish_after_cancel_requested().await
    }

    /// 已经请求取消后的本地收尾：等原 idle、显式关闭原 writer、取原压缩状态。
    /// 红线暂停用它做有界等待；`shutdown` 仍先走原 `cancel`，普通行为不变。
    pub(crate) async fn finish_after_cancel_requested(&self) -> HostShutdown {
        self.agent.idle().await;
        let idle = !self.agent.is_running();
        // 放锁是收尾的一部分：即使别处还拿着宿主 Arc，返回后会话也能立刻重开。
        self.agent.close_session_writer();
        let compaction = if self.agent.manual_compaction_in_flight() {
            CompactionShutdown::Active
        } else {
            CompactionShutdown::Idle
        };
        HostShutdown {
            idle,
            writer_closed: self.agent.session_writer_closed(),
            compaction,
        }
    }

    /// follow（DSH :607）：按调用方最后的序号补齐日志事件（连续、不重复；重连带 lastSeq 即可）。
    pub async fn follow(&self, request: FollowRequest) -> Result<FollowResponse, ServiceError> {
        let events = self.agent.session_events_from(request.last_seq);
        let last_seq = events
            .last()
            .map(|event| event.seq)
            .unwrap_or(request.last_seq);
        Ok(FollowResponse {
            events: events.iter().map(service_event).collect(),
            last_seq,
        })
    }

    /// events（DSH :540）：往回翻一页日志。默认预算 50/2/500（minMessages/minTurns/maxMessages：
    /// 从页尾往回数，走到**轮起点**且两条下限都满足时停；预算或日志耗尽先到就按先到的停）。
    pub async fn events(&self, request: EventsRequest) -> Result<EventsResponse, ServiceError> {
        let all = self.agent.session_events_from(0);
        let (selected, has_more) = page_events(
            &all,
            request.before_seq,
            request.max_messages.unwrap_or(500).max(1),
            request.min_messages,
            request.min_turns,
        );
        Ok(EventsResponse {
            events: selected.iter().map(|event| service_event(event)).collect(),
            has_more,
        })
    }
}

/// 把用户这条消息换成 Kind 平时看到的样子（原话、粘贴原文、附件位置和大小），
/// 放进工具结果「用户没有选，直接说了：<…>」。
fn question_reply_text(message: &Message) -> String {
    let mut parts = Vec::new();
    for block in &message.content {
        match block {
            // 页面来源标记不是用户内容，跳过；粘贴/画布那一句都是用户的话，照原文带。
            ContentBlock::Text {
                page_context: Some(_),
                ..
            } => {}
            ContentBlock::Text { text, .. } => parts.push(text.clone()),
            ContentBlock::Image {
                attachment_id,
                name,
                bytes,
                ..
            } => parts.push(format!(
                "图片：{name}（{bytes} 字节，附件 {attachment_id}）"
            )),
            ContentBlock::Quote { text, .. } => parts.push(format!("引用：{text}")),
            ContentBlock::ObjectRef {
                kind,
                id,
                title,
                version,
                ..
            } => {
                let version = version.map(|v| format!(" 第 {v} 版")).unwrap_or_default();
                parts.push(format!("对象：{title}（{kind} {id}{version}）"));
            }
            ContentBlock::File {
                name, bytes, path, ..
            } => parts.push(format!(
                "附件：{name}（{bytes} 字节，位置 {}）",
                path.as_deref().unwrap_or("未知")
            )),
            ContentBlock::ResultCard {
                task_id,
                title,
                version,
            } => parts.push(format!(
                "结果卡：{title}（任务 {task_id}，第 {version} 版）"
            )),
            _ => {}
        }
    }
    parts.join("\n")
}

impl Drop for ServiceHost {
    fn drop(&mut self) {
        if let Some(handle) = self
            .forward
            .lock()
            .expect("service forward 锁被毒化")
            .take()
        {
            handle.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use agent::{AgentConfig, Delivery, Deps};
    use model::UserMessage;
    use session::{EventKind, SessionStore};
    use tools::ToolSet;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    const FINAL_TEXT_SSE: &str = r#"event: message_start
data: {"type":"message_start","message":{"id":"msg_final","type":"message","role":"assistant","model":"deepseek-flash","content":[],"usage":{"input_tokens":50,"output_tokens":1}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"好了。"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}

event: message_stop
data: {"type":"message_stop"}

"#;

    const ASK_TWO_SSE: &str = r#"event: message_start
data: {"type":"message_start","message":{"id":"msg_ask","type":"message","role":"assistant","model":"deepseek-flash","content":[],"usage":{"input_tokens":10,"output_tokens":1}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_ask","name":"ask_user_question","input":{}}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"questions\":[{\"id\":\"q1\",\"question\":\"P1?\",\"options\":[{\"label\":\"Yes\"},{\"label\":\"No\"}]},{\"id\":\"q2\",\"question\":\"P2?\"}]}"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":2}}

event: message_stop
data: {"type":"message_stop"}

"#;

    struct TestCredential;

    impl model::CredentialSource for TestCredential {
        fn issue(
            &self,
            _purpose: &str,
            _context: &model::CredentialContext,
        ) -> Result<String, model::ModelError> {
            Ok("test-key".to_owned())
        }
    }

    fn sse(body: &str) -> ResponseTemplate {
        ResponseTemplate::new(200)
            .insert_header("content-type", "text/event-stream")
            .set_body_string(body)
    }

    struct SequenceResponder {
        responses: Mutex<VecDeque<ResponseTemplate>>,
    }

    impl SequenceResponder {
        fn new(responses: Vec<ResponseTemplate>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
            }
        }
    }

    impl Respond for SequenceResponder {
        fn respond(&self, _request: &Request) -> ResponseTemplate {
            self.responses
                .lock()
                .expect("mock 响应锁被毒化")
                .pop_front()
                .expect("mock 请求多于脚本")
        }
    }

    async fn host_with_mock(
        server: &MockServer,
    ) -> (ServiceHost, tempfile::TempDir, tempfile::TempDir) {
        let data_dir = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let store = SessionStore::create(data_dir.path(), cwd.path()).unwrap();
        let config = AgentConfig {
            instruction_roots: vec![data_dir.path().join("agents-home")],
            skill_roots: vec![data_dir.path().join("skills-home")],
            ..AgentConfig::default()
        };
        let model = model::DeepSeek::with_catalog_resolution(
            model::DeepSeekConfig {
                provider: "deepseek".to_owned(),
                base_url: server.uri(),
                model: "deepseek-flash".to_owned(),
                max_tokens: 2048,
                context_window: 1_000_000,
                effort: model::Effort::new("high"),
                tool_update: Some(model::ToolUpdate::AdditionOnly),
                supports_images: false,
            },
            Arc::new(TestCredential),
        )
        .unwrap();
        let agent = Agent::create(
            config,
            Deps {
                model,
                tools: ToolSet::builtin(),
                store,
            },
        )
        .await
        .unwrap();
        (ServiceHost::new(agent), data_dir, cwd)
    }

    /// 收尾不能拿驱动空闲代签独立运行的手动压缩：在飞时必须明确未确认。
    #[tokio::test]
    async fn shutdown_reports_active_manual_compaction_as_unconfirmed() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(SequenceResponder::new(vec![
                sse(FINAL_TEXT_SSE),
                sse(FINAL_TEXT_SSE).set_delay(Duration::from_secs(2)),
            ]))
            .mount(&server)
            .await;
        let (host, _data_dir, _cwd) = host_with_mock(&server).await;

        let mut events = host.agent().subscribe();
        host.agent()
            .send(UserMessage::text("先跑一轮"), Delivery::FollowUp)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(20), host.agent().idle())
            .await
            .expect("首轮应在超时前空闲");

        let agent = host.agent().clone();
        let compaction = tokio::spawn(async move { agent.compact(None).await });
        loop {
            match events.recv().await.expect("事件流不应关闭") {
                agent::AgentEvent::CompactionStarted {
                    trigger: agent::CompactionTrigger::Manual,
                    ..
                } => break,
                _ => continue,
            }
        }
        assert!(
            host.agent().manual_compaction_in_flight(),
            "压缩开始后原生命周期应报告在飞"
        );

        let shutdown = host.shutdown().await;
        assert!(shutdown.idle, "驱动已空闲");
        assert!(shutdown.writer_closed, "写者已放下");
        assert_eq!(
            shutdown.compaction,
            CompactionShutdown::Active,
            "独立手动压缩在飞时收尾不能报确认"
        );
        assert!(!shutdown.is_confirmed(), "在飞压缩使本地收尾未确认");

        // 压缩任务可能因写者已放下而失败；这里只要求它确实结束（不是被 abort/panic）。
        let finished = tokio::time::timeout(Duration::from_secs(5), compaction)
            .await
            .expect("压缩应在超时前结束");
        if let Err(join) = finished {
            panic!("压缩任务不应 panic：{join}");
        }
        let after = host.shutdown().await;
        assert_eq!(after.compaction, CompactionShutdown::Idle);
        assert!(after.is_confirmed(), "压缩结束后本地收尾应确认");
    }

    /// 受管发送在原有 send_lock 上等待后改变实际许可：拒绝不落真实 splice、不醒模型；
    /// 同一夹具随后合法发送必须落 durable 消息并真的到达 provider。
    #[tokio::test]
    async fn guarded_send_rejects_after_waiting_for_the_original_send_lock_then_admits() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(SequenceResponder::new(vec![sse(FINAL_TEXT_SSE)]))
            .expect(1)
            .mount(&server)
            .await;
        let (host, data_dir, _cwd) = host_with_mock(&server).await;
        let host = Arc::new(host);
        let permit_open = Arc::new(AtomicBool::new(true));
        let gate = host.send_lock.lock().await;

        let sender = {
            let host = Arc::clone(&host);
            let permit_open = Arc::clone(&permit_open);
            tokio::spawn(async move {
                host.send_message_guarded(
                    "service-send-denied",
                    UserMessage::text("不能进"),
                    DeliveryMode::FollowUp,
                    move || {
                        if permit_open.load(Ordering::SeqCst) {
                            Ok(())
                        } else {
                            Err(AgentError::SendAdmissionClosed {
                                reason: "服务发送未获准入".to_owned(),
                            })
                        }
                    },
                )
                .await
            })
        };
        tokio::task::yield_now().await;
        assert!(!sender.is_finished(), "发送应停在原 send_lock 上");
        // 发送已进入等待后才改变实际许可；释放锁时按新许可拒绝。
        permit_open.store(false, Ordering::SeqCst);
        drop(gate);

        let rejected = tokio::time::timeout(Duration::from_secs(5), sender)
            .await
            .expect("受管发送应在原锁释放后结束")
            .expect("发送任务不应 panic");
        assert!(
            matches!(
                rejected,
                Err(ServiceError::Agent(AgentError::SendAdmissionClosed { ref reason }))
                    if reason.contains("服务发送未获准入")
            ),
            "必须是专门的发送闭锁错误，不能是 Duplicate 或 Store I/O：{rejected:?}"
        );
        assert!(
            server.received_requests().await.unwrap().is_empty(),
            "拒绝不能触发模型请求"
        );
        let rejected_store =
            SessionStore::open_read_only(data_dir.path(), host.agent().id()).unwrap();
        assert!(
            !rejected_store
                .events()
                .iter()
                .any(|event| matches!(event.kind, EventKind::InboxSpliced { .. }))
                && !rejected_store
                    .events()
                    .iter()
                    .any(|event| match &event.kind {
                        EventKind::UserMessage { message, .. } => {
                            message
                                .content
                                .iter()
                                .any(|block| block.as_text() == Some("不能进"))
                        }
                        _ => false,
                    }),
            "拒绝不能写真实 splice 或输入"
        );

        // 同一宿主、同一目标，许可恢复后合法发送必须落 durable 消息并由原模型轮消费。
        let accepted = host
            .send_message_guarded(
                "service-send-ok",
                UserMessage::text("可以进"),
                DeliveryMode::FollowUp,
                || Ok(()),
            )
            .await
            .expect("合法发送要受理");
        assert!(accepted.accepted);
        tokio::time::timeout(Duration::from_secs(10), host.agent().idle())
            .await
            .expect("合法发送后的轮次要收尾");
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1, "合法发送要实际到达 provider");
        let body = String::from_utf8(requests[0].body.clone()).unwrap();
        assert!(body.contains("可以进"), "provider 请求缺合法消息：{body}");
        let admitted_store =
            SessionStore::open_read_only(data_dir.path(), host.agent().id()).unwrap();
        let recorded = admitted_store
            .events()
            .iter()
            .find_map(|event| match &event.kind {
                EventKind::UserMessage { message, .. }
                    if message
                        .content
                        .iter()
                        .any(|block| block.as_text() == Some("可以进")) =>
                {
                    Some(message)
                }
                _ => None,
            })
            .expect("合法发送要落成 user/message");
        assert_eq!(
            recorded.source,
            model::MessageSource::User {
                rpc_id: Some("service-send-ok".to_owned())
            },
            "合法发送要保留原 rpcId 来源"
        );
    }

    /// 已有真实 ask 事件时：闭锁的直接回答不改问题、不写 direct、不唤醒该轮；
    /// 同一轮随后合法纯文本仍按原直接回答路径消费并正常收尾。
    #[tokio::test]
    async fn guarded_direct_answer_rejects_without_touching_questions_then_legal_answer_continues()
    {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(SequenceResponder::new(vec![
                sse(ASK_TWO_SSE),
                sse(FINAL_TEXT_SSE),
            ]))
            .expect(2)
            .mount(&server)
            .await;
        let (host, data_dir, _cwd) = host_with_mock(&server).await;
        let host = Arc::new(host);
        let mut agent_events = host.agent().subscribe();
        host.agent()
            .send(UserMessage::text("要问两个问题"), Delivery::FollowUp)
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let event = tokio::time::timeout_at(deadline, agent_events.recv())
                .await
                .expect("等真实 ask 事件超时")
                .expect("agent 事件流不应关闭");
            if matches!(event, agent::AgentEvent::QuestionAsked { .. }) {
                break;
            }
        }

        let denied = host
            .send_message_guarded(
                "direct-denied",
                UserMessage::text("不能答").with_origin(model::MessageOrigin::User),
                DeliveryMode::FollowUp,
                || {
                    Err::<(), _>(AgentError::SendAdmissionClosed {
                        reason: "直接回答未获准入".to_owned(),
                    })
                },
            )
            .await;
        assert!(
            matches!(
                denied,
                Err(ServiceError::Agent(AgentError::SendAdmissionClosed { ref reason }))
                    if reason.contains("直接回答未获准入")
            ),
            "必须是专门的发送闭锁错误：{denied:?}"
        );
        let status = host.status(StatusRequest {}).await.unwrap();
        assert_eq!(status.pending_questions, 2, "拒绝不能取消问题");
        assert!(status.running, "拒绝不能唤醒或结束这一轮");
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            1,
            "拒绝不能发第二次模型请求"
        );
        let denied_store =
            SessionStore::open_read_only(data_dir.path(), host.agent().id()).unwrap();
        assert!(
            !denied_store.events().iter().any(|event| match &event.kind {
                EventKind::UserMessage { message, .. } => message
                    .content
                    .iter()
                    .any(|block| block.as_text() == Some("不能答")),
                _ => false,
            }),
            "拒绝不能写 direct 的原消息"
        );
        assert_eq!(
            denied_store
                .events()
                .iter()
                .filter(|event| matches!(event.kind, EventKind::QuestionCancelled { .. }))
                .count(),
            0,
            "拒绝不能取消问题"
        );

        let accepted = host
            .send_message_guarded(
                "direct-ok",
                UserMessage::text("我直接说一句").with_origin(model::MessageOrigin::User),
                DeliveryMode::FollowUp,
                || Ok(()),
            )
            .await
            .expect("合法直接回答要受理");
        assert!(accepted.accepted);
        if tokio::time::timeout(Duration::from_secs(10), host.agent().idle())
            .await
            .is_err()
        {
            let status = host.status(StatusRequest {}).await.unwrap();
            let requests = server.received_requests().await.unwrap().len();
            panic!("合法直接回答后同一轮要收尾：status={status:?}，provider 请求数={requests}");
        }
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2, "合法直接回答要续跑第二次请求");
        let second = String::from_utf8(requests[1].body.clone()).unwrap();
        assert!(
            second.contains("用户没有选，直接说了：我直接说一句"),
            "合法纯文本仍由原轮消费：{second}"
        );
        let after = host.status(StatusRequest {}).await.unwrap();
        assert_eq!(after.pending_questions, 0, "合法回答后没有待答问题");
        let admitted_store =
            SessionStore::open_read_only(data_dir.path(), host.agent().id()).unwrap();
        let recorded = admitted_store
            .events()
            .iter()
            .find_map(|event| match &event.kind {
                EventKind::UserMessage { message, .. }
                    if message
                        .content
                        .iter()
                        .any(|block| block.as_text() == Some("我直接说一句")) =>
                {
                    Some(message)
                }
                _ => None,
            })
            .expect("合法直接回答要记成 user/message");
        assert_eq!(
            recorded.source,
            model::MessageSource::User {
                rpc_id: Some("direct-ok".to_owned())
            }
        );
        assert_eq!(
            admitted_store
                .events()
                .iter()
                .filter(|event| matches!(event.kind, EventKind::QuestionCancelled { .. }))
                .count(),
            2,
            "合法直接回答要取消整批问题"
        );
    }
}

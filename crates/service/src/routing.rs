//! 根宿主的调用入口：把 Call 分派到根会话或裸宿主，并转发 follow/shutdown。

use crate::error::ServiceError;
use crate::protocol::{
    Call, FollowRequest, FollowResponse, MonitorReportResponse, RecheckResponse, Response,
};
use crate::root_lifecycle::RootHost;

impl RootHost {
    /// 唯一调用入口；根会话不可用时除 recheck 外一律拒绝。
    pub async fn dispatch(&self, call: Call) -> Result<Response, ServiceError> {
        if matches!(call, Call::Recheck(_)) {
            let root = self.recheck().await;
            let host = self.info().host;
            return Ok(Response::Recheck(RecheckResponse { root, host }));
        }
        match call {
            // 发消息前把附件 id 解析成只读副本路径（文字/粘贴/文件拼成块）。
            Call::Send(request) => {
                // T053：上一轮提了图却没上卡 → 这一轮开始前取消（NoCard）。
                if let Err(error) = self.cancel_uncarded_graphs().await {
                    eprintln!("上一轮没上卡的任务图取消失败：{error}");
                }
                let message = self.user_message_from(&request)?;
                // 设置页改输入模态后不重开根会话：下一轮发送前按当前设置刷新看图能力。
                let current_selection = self.selection.lock().expect("selection 锁被毒化").clone();
                if let Some(selection) = current_selection
                    && let Ok(keyring) = credentials::Keyring::open_read_only(
                        self.options.data_dir.clone(),
                        self.options.identity.as_deref(),
                    )
                    && let Some(connection) = keyring
                        .view()
                        .connections
                        .into_iter()
                        .find(|connection| connection.id == selection.connection)
                {
                    let supports = crate::models::supports_images(
                        &self.options.data_dir,
                        &connection,
                        &selection.model,
                        &self.model_settings,
                    );
                    let guard = self.inner.lock().await;
                    if let Some(host) = guard.as_ref() {
                        host.agent().set_supports_images(supports);
                    }
                }
                // 生成本会话图片的冻结旁注；Agent 投影只读这份旁注。
                self.prepare_vision_notes(&message).await;
                let sent = {
                    let guard = self.inner.lock().await;
                    match guard.as_ref() {
                        Some(host) => {
                            host.send_message(&request.request_id, message, request.delivery)
                                .await
                        }
                        None => Err(ServiceError::RootUnavailable(
                            self.state.lock().expect("root state 锁被毒化").clone(),
                        )),
                    }
                }?;
                // 结果卡「要求修改」带进输入框并发出：判这个任务最近一次 Attempt 需修正。
                // 只在新受理时记；重复 requestId 不重复加（record_returned 本身也按 Attempt 去重）。
                if !sent.duplicate {
                    let mut modified = Vec::new();
                    if let Some(card) = request.result_card.as_ref() {
                        modified.push((card.task_id.as_str(), card.version));
                    }
                    for card in &request.result_cards {
                        modified.push((card.task_id.as_str(), card.version));
                    }
                    for (task_id, version) in modified {
                        crate::skill_usage::record_returned_for_card(
                            &self.options.data_dir,
                            task_id,
                            version,
                            skillstore::JudgedBy::User,
                        );
                    }
                }
                // 在项目页上跟 Kind 说话算「动过」：新消息被受理后推进 touched_at（D168、09 篇第 9 节）。
                if !sent.duplicate
                    && let Some(project_id) = request
                        .source
                        .as_ref()
                        .and_then(|source| crate::projects::project_id_from_page_path(&source.path))
                    && let Some(projects) = self.projects()
                {
                    match projects.touch(project_id, crate::projects::now_ms()) {
                        Ok(true) => self.notify_projects_changed(),
                        Ok(false) => eprintln!("项目 {project_id} 不存在，最近动过没记进库"),
                        Err(error) => eprintln!("项目 {project_id} 的最近动过没记进库：{error}"),
                    }
                }
                Ok(Response::Send(sent))
            }
            Call::VisionTest(request) => self.vision_test(request).await.map(Response::VisionTest),
            Call::ScreenPermission(request) => self
                .screen_permission(request)
                .await
                .map(Response::ScreenPermission),
            Call::PackageStatus(request) => self
                .package_status(request)
                .await
                .map(Response::PackageStatus),
            Call::PackageUninstall(request) => self
                .package_uninstall(request)
                .await
                .map(Response::PackageUninstall),
            Call::ModelSettings(_) => self.model_settings().await.map(Response::ModelSettings),
            Call::ModelSettingsUpdate(request) => self
                .model_settings_update(request)
                .map(Response::ModelSettingsUpdate),
            Call::BackgroundModelsUpdate(request) => self
                .background_models_update(request)
                .await
                .map(Response::BackgroundModelsUpdate),
            Call::DisabledModelsSet(request) => self
                .disabled_models_set(request)
                .await
                .map(Response::DisabledModelsSet),
            Call::DisabledModelsCheck(request) => self
                .disabled_models_check(request)
                .await
                .map(Response::DisabledModelsCheck),
            Call::ConnectionSave(request) => self
                .connection_save(request)
                .await
                .map(Response::ConnectionSave),
            Call::ConnectionDelete(request) => self
                .connection_delete(request)
                .await
                .map(Response::ConnectionDelete),
            Call::AvailableModels(request) => self
                .available_models(request)
                .await
                .map(Response::AvailableModels),
            Call::ConnectionUpdate(request) => self
                .connection_update(request)
                .await
                .map(Response::ConnectionUpdate),
            Call::ConnectionRevoke(request) => self
                .connection_revoke(request)
                .await
                .map(Response::ConnectionRevoke),
            Call::KeyringRelocate(request) => self
                .keyring_relocate(request)
                .await
                .map(Response::KeyringRelocate),
            Call::KeyringReopen(request) => self
                .keyring_reopen(request)
                .await
                .map(Response::KeyringReopen),
            Call::KeyringRestart(_) => self.keyring_restart().await.map(Response::KeyringRestart),
            Call::Issues(_) => self.issues().await.map(Response::Issues),
            Call::FirstUse(_) => self.first_use().await.map(Response::FirstUse),
            Call::SessionModelSelect(request) => self
                .session_model_select(request)
                .await
                .map(Response::SessionModelSelect),
            // 确认卡：自己取日志快照，不在持锁时跑动作（换模型可能重开根会话）。
            Call::CardAct(request) => self.card_act(request).await.map(Response::CardAct),
            Call::ActionDescribe(request) => self
                .action_describe(request)
                .await
                .map(Response::ActionDescribe),
            Call::ActionAct(request) => self.action_act(request).await.map(Response::ActionAct),
            // T053：门判定是内部操作，只给根宿主（Kind 没有判定工具）。
            Call::GateJudge(request) => self.gate_judge(request).await.map(Response::GateJudge),
            // T053：Kind 让任务在原要求里接着做（任务库和执行者都在根宿主）。
            Call::TaskContinue(request) => match self.task_runtime() {
                Some(runtime) => runtime
                    .continue_task(request, true)
                    .await
                    .map(Response::TaskContinue)
                    .map_err(ServiceError::TaskUnavailable),
                None => Err(ServiceError::TaskUnavailable(
                    "任务库没开，接着做不了".to_owned(),
                )),
            },
            // 根宿主自己填统计（需要 data_dir + Keyring）。
            Call::Status(request) => self.host_status(request).await.map(Response::Status),
            // 余额/余量需要 Keyring 签发 key。
            Call::ConnectionQuota(request) => self
                .connection_quota(request)
                .await
                .map(Response::ConnectionQuota),
            // 设置页「联网搜索」：Exa 凭证的四个操作。
            Call::ExaKey(_) => self.exa_key().await.map(Response::ExaKey),
            Call::ExaKeySave(request) => self.exa_key_save(request).await.map(Response::ExaKeySave),
            Call::ExaKeyCheck(_) => self.exa_key_check().await.map(Response::ExaKeyCheck),
            Call::ExaKeyDelete(_) => self.exa_key_delete().await.map(Response::ExaKeyDelete),
            Call::AboutRead(_) => Ok(Response::AboutRead(self.about_read())),
            Call::NotificationSettingsRead(_) => {
                Ok(Response::NotificationSettingsRead(self.notification_read()))
            }
            Call::NotificationSettingsUpdate(request) => self
                .notification_update(request)
                .await
                .map(Response::NotificationSettingsUpdate),
            Call::NotificationPermissionCheck(_) => Ok(Response::NotificationPermissionCheck(
                self.notification_permission_check(),
            )),
            Call::DiagnosticsExport(request) => self
                .diagnostics_export(request)
                .await
                .map(Response::DiagnosticsExport),
            Call::FileReveal(request) => self.file_reveal(request).map(Response::FileReveal),
            Call::DiagnosticsOpen(request) => self
                .diagnostics_open(request)
                .await
                .map(Response::DiagnosticsOpen),
            Call::RulesRead(_) => self.rules_read().await.map(Response::RulesRead),
            Call::RuleSave(request) => self.rule_save(request).await.map(Response::RuleSave),
            Call::RuleDelete(request) => self.rule_delete(request).await.map(Response::RuleDelete),
            Call::WebSearchRead(_) => self.web_search_read().await.map(Response::WebSearchRead),
            Call::WebSearchOpen(request) => self
                .web_search_open(request)
                .await
                .map(Response::WebSearchOpen),
            Call::WebSearchClose(request) => self
                .web_search_close(request)
                .await
                .map(Response::WebSearchClose),
            Call::WebSearchPrioritySet(request) => self
                .web_search_priority_set(request)
                .await
                .map(Response::WebSearchPrioritySet),
            Call::WebSearchScheduleSet(request) => self
                .web_search_schedule_set(request)
                .await
                .map(Response::WebSearchScheduleSet),
            Call::WebSearchKeySave(request) => self
                .web_search_key_save(request)
                .await
                .map(Response::WebSearchKeySave),
            Call::WebSearchKeyDelete(request) => self
                .web_search_key_delete(request)
                .await
                .map(Response::WebSearchKeyDelete),
            Call::WebSearchHostSet(request) => self
                .web_search_host_set(request)
                .await
                .map(Response::WebSearchHostSet),
            Call::WebSearchAuthSet(request) => self
                .web_search_auth_set(request)
                .await
                .map(Response::WebSearchAuthSet),
            Call::WebSearchCheck(_) => self.web_search_check().await.map(Response::WebSearchCheck),
            // 写非密钥设置。
            Call::ExecLinesUpdate(request) => self
                .exec_lines_update(request)
                .await
                .map(Response::ExecLinesUpdate),
            Call::SettingsUpdate(request) => self
                .settings_update(request)
                .await
                .map(Response::SettingsUpdate),
            Call::PluginList(_) => self.plugin_list().await.map(Response::PluginList),
            Call::PluginSet(request) => self.plugin_set(request).await.map(Response::PluginSet),
            Call::FileReadBytes(request) => self
                .file_read_bytes(request)
                .await
                .map(Response::FileReadBytes),
            Call::OfficePreview(request) => self
                .office_preview(request)
                .await
                .map(Response::OfficePreview),
            // task-read：任务对话的只读快照（任务库在任务执行者手里）。
            Call::TaskRead(request) => match self.task_runtime() {
                Some(runtime) => {
                    let mut response = runtime.task_read(request).await?;
                    if let Ok(work) = self.work_snapshot().await
                        && let Some(graph) = work
                            .graphs
                            .into_iter()
                            .find(|graph| graph.id == response.task.id)
                    {
                        response.task.progress =
                            graph
                                .progress
                                .map(|progress| crate::protocol::TaskProgressView {
                                    done: progress.done,
                                    total: progress.total,
                                });
                        response.task.line = graph.line;
                    }
                    Ok(Response::TaskRead(response))
                }
                None => Err(ServiceError::TaskUnavailable(
                    "任务库没开，任务对话看不了".to_owned(),
                )),
            },
            // task-delivery：只读派生交付记录，不挂 TaskRead。
            Call::TaskDelivery(request) => match self.task_runtime() {
                Some(runtime) => runtime
                    .task_delivery(request)
                    .await
                    .map(Response::TaskDelivery),
                None => Err(ServiceError::TaskUnavailable(
                    "任务库没开，交付记录看不了".to_owned(),
                )),
            },
            // rewind 带 taskId：任务对话的双 Esc 恢复连文件一起退。在跑用当前 Attempt 的宿主；
            // 结束了/停了的照 D82 打开原会话临时拉一个宿主，只退不开新一轮（不建 Attempt、
            // 任务状态不变）；没有会话的照实拒绝，不悄悄退 Kind 的会话。
            Call::Rewind(request) if request.task_id.is_some() => match self.task_runtime() {
                Some(runtime) => runtime.rewind_task(request).await.map(Response::Rewind),
                None => Err(ServiceError::TaskUnavailable(
                    "任务库没开，任务对话退不回".to_owned(),
                )),
            },
            // task-say：输入、delivery 和 notice 都要任务库，效果泵在根宿主。
            Call::TaskSay(request) => match self.task_runtime() {
                Some(runtime) => runtime.say_task(request).await.map(Response::TaskSay),
                None => Err(ServiceError::TaskUnavailable(
                    "任务库没开，任务对话说不了".to_owned(),
                )),
            },
            // task-interrupt：停下这一轮也要任务库和执行者的在跑表。
            Call::TaskInterrupt(request) => match self.task_runtime() {
                Some(runtime) => runtime
                    .interrupt_task(&request.task_id)
                    .await
                    .map(Response::TaskInterrupt),
                None => Err(ServiceError::TaskUnavailable(
                    "任务库没开，停不了这一轮".to_owned(),
                )),
            },
            // task-stop：停任务要任务库和执行者的在跑表，都在根宿主。
            Call::TaskStop(request) => match self.task_runtime() {
                Some(runtime) => runtime
                    .stop_task(&request.task_id, request.mode)
                    .await
                    .map(Response::TaskStop),
                None => Err(ServiceError::TaskUnavailable(
                    "任务库没开，停不了任务".to_owned(),
                )),
            },
            // 监控上报不依赖根会话（页面报错时根可能正好不可用）；记录在 web 载体。
            Call::MonitorReport(_) => {
                Ok(Response::MonitorReport(MonitorReportResponse { ok: true }))
            }
            // T055：工作页/「现在」共用的一份工作快照（任务库 + Kind 根会话事实）。
            Call::Work(_) => self.work_snapshot().await.map(Response::Work),
            // 项目库在根宿主；项目方法不依赖根会话是否可用。
            Call::ProjectList(_) => match self.projects() {
                Some(store) => crate::projects::list(store).map(Response::ProjectList),
                None => Err(ServiceError::TaskUnavailable(
                    "项目库没开，读不了项目".to_owned(),
                )),
            },
            Call::ProjectCreate(request) => match self.projects() {
                Some(store) => {
                    let response = crate::projects::create(store, request)?;
                    self.notify_projects_changed();
                    Ok(Response::ProjectCreate(response))
                }
                None => Err(ServiceError::TaskUnavailable(
                    "项目库没开，建不了项目".to_owned(),
                )),
            },
            Call::ProjectUpdate(request) => match self.projects() {
                Some(store) => {
                    let response = crate::projects::update(store, request)?;
                    self.notify_projects_changed();
                    Ok(Response::ProjectUpdate(response))
                }
                None => Err(ServiceError::TaskUnavailable(
                    "项目库没开，改不了项目".to_owned(),
                )),
            },
            Call::TaskSetProject(request) => {
                let (Some(runtime), Some(projects)) = (self.task_runtime(), self.projects()) else {
                    return Err(ServiceError::TaskUnavailable(
                        "任务库或项目库没开，改不了归属".to_owned(),
                    ));
                };
                crate::projects::set_task_project(runtime, projects, request)
                    .map(Response::TaskSetProject)
            }
            // 角色库在根宿主；团队读写不依赖根会话是否可用。
            Call::TeamRead(request) => {
                let tasks = self.task_runtime().map(|runtime| runtime.store().as_ref());
                crate::team_surface::read(
                    &self.options.data_dir,
                    self.projects().map(std::sync::Arc::as_ref),
                    tasks,
                    request,
                )
                .map(Response::TeamRead)
            }
            Call::TeamAction(request) => self.team_action(request).map(Response::TeamAction),
            // 流程库也在根宿主；读和写都不依赖根会话是否可用。
            Call::FlowRead(request) => {
                crate::flow_surface::read(&self.options.data_dir, request).map(Response::FlowRead)
            }
            Call::FlowCheck(request) => {
                crate::flow_surface::check(&self.options.data_dir, request).map(Response::FlowCheck)
            }
            Call::FlowAction(request) => self.flow_action(request).map(Response::FlowAction),
            Call::ShareExport(request) => self.share_export(request).map(Response::ShareExport),
            Call::ShareImportPreview(request) => self
                .share_import_preview(request)
                .map(Response::ShareImportPreview),
            Call::ShareImport(request) => self.share_import(request).map(Response::ShareImport),
            Call::ShareRead(_) => self.share_read().map(Response::ShareRead),
            Call::ShareDelete(request) => self.share_delete(request).map(Response::ShareDelete),
            Call::MonitorSnapshot(request) => {
                let kind_events = {
                    let guard = self.inner.lock().await;
                    guard
                        .as_ref()
                        .map(|host| host.agent().session_events_from(0))
                        .unwrap_or_default()
                };
                match self.task_runtime() {
                    Some(runtime) => runtime
                        .monitor_snapshot(request, &kind_events)
                        .map(Response::MonitorSnapshot),
                    None => Err(ServiceError::TaskUnavailable(
                        "任务库没开，监控读不了".to_owned(),
                    )),
                }
            }
            Call::MonitorTask(request) => match self.task_runtime() {
                Some(runtime) => runtime.monitor_task(request).map(Response::MonitorTask),
                None => Err(ServiceError::TaskUnavailable(
                    "任务库没开，监控读不了".to_owned(),
                )),
            },
            // T055.2：组接受由根宿主转给任务库一个事务。
            Call::TaskAcceptMany(request) => self
                .accept_many(&request)
                .await
                .map(Response::TaskAcceptMany),
            // 日历：读/动作都在任务执行者的日历库；动作完推 calendar/changed。
            Call::CalendarRead(request) => match self.task_runtime() {
                Some(runtime) => {
                    let mut response = runtime
                        .calendar_read(request)
                        .map_err(ServiceError::TaskUnavailable)?;
                    if let Some(builtin) = self.calendar_builtin_view() {
                        response.appointments.push(builtin);
                    }
                    Ok(Response::CalendarRead(response))
                }
                None => Err(ServiceError::TaskUnavailable(
                    "日历库没开，读不了日历".to_owned(),
                )),
            },
            Call::CalendarAction(request) => {
                if request.appointment_id == "builtin:dream" {
                    return self
                        .calendar_builtin_action(&request.action)
                        .map(Response::CalendarAction)
                        .map_err(ServiceError::TaskUnavailable);
                }
                match self.task_runtime() {
                    Some(runtime) => runtime
                        .calendar_action(request)
                        .map(Response::CalendarAction)
                        .map_err(ServiceError::TaskUnavailable),
                    None => Err(ServiceError::TaskUnavailable(
                        "日历库没开，改不了约定".to_owned(),
                    )),
                }
            }
            // 记忆页：读/变更都在记忆库；变更完推一条 memory/changed 让页面重读。
            Call::MemoryRead(request) => self.memory_read(request).await.map(Response::MemoryRead),
            Call::MemoryAction(request) => self
                .memory_action(request)
                .await
                .map(Response::MemoryAction),
            // 附件仓库（文字文件只读副本）。
            Call::AttachmentPut(request) => self
                .attachment_put(request)
                .await
                .map(Response::AttachmentPut),
            Call::AttachmentGet(request) => self
                .attachment_get(request)
                .await
                .map(Response::AttachmentGet),
            // @ 文件候选（按会话工作目录）。
            Call::FileReferencesList(request) => self
                .file_references_list(request)
                .await
                .map(Response::FileReferencesList),
            Call::SkillList(request) => self.skill_list(request).map(Response::SkillList),
            Call::SkillRead(request) => self.skill_read(request).map(Response::SkillRead),
            Call::SkillFileRead(request) => {
                self.skill_file_read(request).map(Response::SkillFileRead)
            }
            Call::SkillUpstreamDecide(request) => self
                .skill_upstream_decide(request)
                .await
                .map(Response::SkillUpstreamDecide),
            Call::SkillImportRead(request) => self
                .skill_import_read(request)
                .map(Response::SkillImportRead),
            Call::SkillImportFileRead(request) => self
                .skill_import_file_read(request)
                .map(Response::SkillImportFileRead),
            Call::SkillImportInstall(request) => self
                .skill_import_install(request)
                .map(Response::SkillImportInstall),
            Call::SkillCopyChange(request) => self
                .skill_copy_change(request)
                .map(Response::SkillCopyChange),
            Call::SkillCopyUndo(request) => {
                self.skill_copy_undo(request).map(Response::SkillCopyUndo)
            }
            other => {
                let guard = self.inner.lock().await;
                match guard.as_ref() {
                    Some(host) => host.dispatch(other).await,
                    None => Err(ServiceError::RootUnavailable(
                        self.state.lock().expect("root state 锁被毒化").clone(),
                    )),
                }
            }
        }
    }

    /// `/ws?task=`：任务当前 Attempt 的补齐与 live 订阅（任务库在任务执行者手里）。
    pub async fn task_stream(
        &self,
        task_id: &str,
        last_seq: u64,
    ) -> Result<crate::TaskStream, ServiceError> {
        match self.task_runtime() {
            Some(runtime) => runtime.task_stream(task_id, last_seq).await,
            None => Err(ServiceError::TaskUnavailable(
                "任务库没开，任务对话看不了".to_owned(),
            )),
        }
    }

    /// 记忆页读：查/读全在记忆库；小卡状态按 ref 从库读，程序卡从根会话日志补。
    async fn memory_read(
        &self,
        request: crate::protocol::MemoryReadRequest,
    ) -> Result<crate::protocol::MemoryReadResponse, ServiceError> {
        // 进入记忆页是一个做梦检查时机（只在读整页时算，搜索/详情不算）。
        if request
            .query
            .as_deref()
            .is_none_or(|query| query.trim().is_empty())
            && request.item_id.is_none()
        {
            self.dream_check();
        }
        let events = {
            let guard = self.inner.lock().await;
            match guard.as_ref() {
                Some(host) => host.agent().session_events_from(0),
                None => Vec::new(),
            }
        };
        crate::memory::page::read(
            self.memory_runtime(),
            self.dream_runtime(),
            &events,
            &request,
        )
    }

    /// 记忆页变更：一个动作，改完推新版本；许可/开关/马上整理顺手再查一次做梦时机。
    async fn memory_action(
        &self,
        request: crate::protocol::MemoryActionRequest,
    ) -> Result<crate::protocol::MemoryActionResponse, ServiceError> {
        let result =
            crate::memory::page::action(self.memory_runtime(), self.dream_runtime(), &request)?;
        self.emit_memory_changed(result.version);
        if result.trigger_dream {
            self.dream_check();
        }
        Ok(crate::protocol::MemoryActionResponse {
            version: result.version,
            message: result.message,
        })
    }

    pub async fn follow(&self, request: FollowRequest) -> Result<FollowResponse, ServiceError> {
        let guard = self.inner.lock().await;
        match guard.as_ref() {
            Some(host) => host.follow(request).await,
            None => Err(ServiceError::RootUnavailable(
                self.state.lock().expect("root state 锁被毒化").clone(),
            )),
        }
    }

    pub async fn shutdown(&self) {
        // 先停任务执行者（在跑/保留宿主的命令），再关 Kind。
        if let Some(runtime) = self.task_runtime() {
            runtime.shutdown_all().await;
        }
        let guard = self.inner.lock().await;
        if let Some(host) = guard.as_ref() {
            host.shutdown().await;
        }
    }

    /// 角色写入：页面 action-act 和 Kind 确认卡最终都到这里；写成功才发 team/changed。
    pub(crate) fn team_action(
        &self,
        request: crate::protocol::TeamActionRequest,
    ) -> Result<crate::protocol::TeamActionResponse, ServiceError> {
        let projects = self.projects().map(std::sync::Arc::as_ref);
        let data_dir = &self.options.data_dir;
        let response = match request.action.trim() {
            "" | "onboard" => crate::team_surface::onboard(data_dir, projects, request)?,
            "probation" => crate::team_surface::probation(data_dir, projects, request)?,
            "onboard-draft" => crate::team_surface::onboard_draft(data_dir, request)?,
            "discard-draft" => crate::team_surface::discard_draft(data_dir, request)?,
            "update" => crate::team_surface::update(data_dir, request)?,
            "set-status" => crate::team_surface::set_status(data_dir, request)?,
            other => {
                return Err(ServiceError::TeamUnavailable(format!(
                    "不认识的角色动作：{other}"
                )));
            }
        };
        self.emit_team_changed(&response.role_id);
        Ok(response)
    }

    /// 流程写入：页面 action-act 和 Kind 确认卡最终都到这里；写成功才发 flows/changed。
    pub(crate) fn flow_action(
        &self,
        request: crate::protocol::FlowActionRequest,
    ) -> Result<crate::protocol::FlowActionResponse, ServiceError> {
        let response = crate::flow_surface::action(&self.options.data_dir, request)?;
        self.emit_flow_changed(&response.flow_id);
        Ok(response)
    }
}

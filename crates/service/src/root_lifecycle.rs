//! 根会话生命周期：打开/安装/重开根会话，维护 ready 状态与上下文占用。

use std::path::Path;
use std::sync::{Arc, Mutex};

use agent::Agent;
use tokio::sync::broadcast;

use crate::SERVICE_EVENT_CHANNEL_CAPACITY;
use crate::events::context_used;
use crate::protocol::{
    ContextUsage, HostInfo, HostLocation, PROTOCOL_VERSION, RootState, RootUnavailableKind,
    ServiceEvent,
};
use crate::root::{
    RootError, RootSessionOptions, open_root_session_with_settings, session_model_selection,
};
use crate::session_host::ServiceHost;
use crate::vision_tools::ScreenPermissionProbe;

/// 一份会话上下文事实写入 ready 的 ContextUsage；窗口/压缩点/输出预留不在这里改。
fn apply_context_parts(context: &mut ContextUsage, used: u64, parts: &session::ContextParts) {
    context.used = used;
    context.estimated = parts
        .estimated
        .or_else(|| parts.blocks.as_ref().map(crate::events::blocks_total));
    context.blocks = parts
        .blocks
        .as_ref()
        .map(crate::events::context_blocks_view);
    context.sections = parts
        .sections
        .as_ref()
        .map(|sections| crate::events::context_sections_view(sections));
}

impl RootState {
    /// 把打开根会话的错误分类成页面状态（只增：error 的 Debug/说明仍保留）。
    pub fn from_root_error(error: &RootError) -> Self {
        match error {
            RootError::StateCorrupt { path, line, .. } => RootState::Unavailable {
                kind: RootUnavailableKind::Corrupt,
                path: Some(path.clone()),
                line: *line,
                message: error.to_string(),
            },
            RootError::RecordedSessionMissing { path, .. } => RootState::Unavailable {
                kind: RootUnavailableKind::Lost,
                path: Some(path.clone()),
                line: None,
                message: error.to_string(),
            },
            RootError::WriterHeld { .. } => RootState::Unavailable {
                kind: RootUnavailableKind::Busy,
                path: None,
                line: None,
                message: error.to_string(),
            },
            RootError::Agent(_) | RootError::Io(_) | RootError::MissingModelConnection(_) => {
                RootState::Unavailable {
                    kind: RootUnavailableKind::Other,
                    path: None,
                    line: None,
                    message: error.to_string(),
                }
            }
        }
    }
}

/// 重开根会话的两种来历：根会话不可用后的恢复，或空闲时跨连接换模型。
#[derive(Clone, Copy)]
pub(crate) enum ReopenMode {
    /// 恢复（recheck）：Keyring 可能变了；窗口和占用一起重置。
    Restore,
    /// 热切换（跨连接选模型）：Keyring 没变；只换窗口，占用保留。
    HotSwitch,
}

/// 根会话宿主：根会话可用时转发一个 ServiceHost；不可用时服务照常起，
/// ready 报状态、方法一律拒绝，recheck 修好后接管。协议方法只增不改。
pub struct RootHost {
    /// 根会话槽；TaskRuntime 的 relay 也拿这一份，好按「Kind 是不是当前根会话」决定 Later。
    pub(crate) inner: Arc<tokio::sync::Mutex<Option<ServiceHost>>>,
    pub(crate) state: Mutex<RootState>,
    session_id: Mutex<Option<String>>,
    pub(crate) context: Arc<Mutex<ContextUsage>>,
    pub(crate) options: RootSessionOptions,
    pub(crate) events: broadcast::Sender<ServiceEvent>,
    agent_events: broadcast::Sender<agent::AgentEvent>,
    forward: Mutex<Option<tokio::task::JoinHandle<()>>>,
    agent_forward: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// T024.3 的任务执行者；None = 任务库打不开（根会话照常可用，但没有任务工具）。
    task_runtime: Option<Arc<crate::executor::TaskRuntime>>,
    /// 项目库；打不开时项目方法返回不可用，根会话照常。
    projects: Option<Arc<tasks::ProjectStore>>,
    task_pump: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 当前生效的模型选择（连接/模型/想要的档）；session/model 的 durable 事实
    /// 在会话日志里，这里只是进程内缓存（重开从日志恢复）。
    pub(crate) selection: Arc<Mutex<Option<session::ModelSelection>>>,
    /// 每张确认卡一把锁：同一 call_id 的并发/连点串行，第二个请求读得到第一条决定。
    pub(crate) card_locks: Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// 根会话装配时用的连接 id；只在安装/重建时更新，运行中不跟着 selection 变。
    pub(crate) root_connection: Mutex<Option<String>>,
    /// 记忆库（根会话与做梦共用一份；打不开就没有记忆能力）。
    memory: Option<Arc<crate::memory::MemoryRuntime>>,
    /// 做梦运行时；根会话可用时由它按时机检查，不常驻。
    dream: Option<Arc<crate::memory::DreamRuntime>>,
    /// 测试钩子：根会话没开时也能模拟「Kind 说过这些路径」；生产走会话日志。
    local_paths: Mutex<std::collections::BTreeSet<String>>,
    /// 会话旁注/自动描述；每个根宿主一份。
    vision_runtime: std::sync::Arc<crate::vision_runtime::VisionRuntime>,
    /// 每轮模型解析缓存；设置读面和 begin_turn 共用。
    pub(crate) model_settings: Arc<crate::model_settings_cache::ModelSettingsCache>,
    /// 模型设置写命令的回执（requestId 幂等）；只在本进程里。
    pub(crate) model_setting_writes:
        Mutex<std::collections::BTreeMap<String, crate::protocol::ModelSettingsUpdateResponse>>,
}

impl RootHost {
    /// 打开根会话；打不开也返回宿主（状态进 ready，方法拒绝），由页面显示说明页。
    ///
    /// 配置了 model_factory 时先解析当前 Keyring 连接；解析失败（空库/读不出）
    /// 仍返回宿主，状态报 Other，设置/首次使用方法照常可读。
    pub async fn open(mut options: RootSessionOptions, fallback_window: u64) -> Self {
        // 规则写进 instructions_capability 能发现的 user-global 文件；Kind/ThinAgent 共用。
        let _ = crate::rules::sync_instructions(&options.data_dir);
        options.config.instruction_roots = vec![options.data_dir.join("rules")];
        // 启动时把 settings 里的插件开关写进共享开关，Agent 打开时按它过滤工具表。
        let settings = crate::settings::load(&options.data_dir);
        let plugin_switches = tools::plugins::switches_for(&options.data_dir);
        plugin_switches.set(
            settings
                .plugins
                .office
                .then_some(tools::PluginId::Office)
                .into_iter(),
        );
        options.config.plugin_switches = Some(plugin_switches);
        if options.web_listen.is_none() {
            options.web_listen = Some(Arc::new(std::sync::OnceLock::new()));
        }
        let (events, _) = broadcast::channel(SERVICE_EVENT_CHANNEL_CAPACITY);
        let (agent_events, _) = broadcast::channel(SERVICE_EVENT_CHANNEL_CAPACITY);
        let mut factory_error = None;
        let mut selection = None;
        if let Some(factory) = options.model_factory.clone() {
            // 重开会话从日志恢复选择；新会话由实现方按 settings/默认连接解析。
            let wanted = session_model_selection(&options.data_dir);
            match factory(wanted.as_ref()) {
                Ok((connection, model, credentials)) => {
                    selection = Some(session::ModelSelection {
                        connection,
                        model: model.model.clone(),
                        effort_wanted: model.effort.as_str().to_owned(),
                    });
                    options.model = model;
                    options.credentials = credentials;
                }
                Err(message) => factory_error = Some(message),
            }
        } else {
            // 无 model_factory（测试/定制宿主）：从占位配置推初始选择，同样写成 durable 事实。
            selection = Some(session::ModelSelection {
                connection: "deepseek".to_owned(),
                model: options.model.model.clone(),
                effort_wanted: options.model.effort.as_str().to_owned(),
            });
        }
        // 这里只定启动/重开时的初始窗口（ready/status 读它）：工厂配置里的
        // context_window 是 CLI 的值，等于产品默认值（模型缺省 200k）就表示「没显式
        // 指定」，按「目录+覆盖+借来的+缺省值」解析；非默认值是显式覆盖（开发/DoD 的
        // --context-window），启动时保留它。每轮窗口仍由 driver 在轮开始时按模型设置
        // 解析并覆盖，--context-window 不覆盖每轮；e2e 压每轮窗口要写模型设置
        // （connection-update），不是这个启动参数。无工厂的定制宿主沿用 fallback_window。
        let model_settings = Arc::new(crate::model_settings_cache::ModelSettingsCache::new());
        if let Some(selection) = &selection {
            options.config.model_resolver = Some(model_settings.resolver(
                &options.data_dir,
                options.identity.as_deref(),
                &selection.connection,
            ));
            // 这段会话的请求记在这个连接上：压缩/摘要的用量事实要能用自己的连接定价。
            options.config.model_connection = Some(selection.connection.clone());
        }
        // 压缩请求的模型来源：每次压缩前重读后台设置；没指定就是跟着这段对话。
        options.config.compaction_model = Some(crate::background_models::compaction_model_source(
            options.data_dir.clone(),
            options.identity.clone(),
            Arc::clone(&model_settings),
        ));
        // 压缩请求的运维日志：用途 compaction + 实际模型/档（指定的和跟对话的都报）。
        options.config.compaction_request_observer = Some(Arc::new(|model, effort| {
            let _ = monitor::emit_ops(
                "aios.background.compaction",
                monitor::Severity::Info,
                vec![
                    (
                        "aios.background.purpose".to_owned(),
                        serde_json::json!("compaction"),
                    ),
                    ("aios.model.model".to_owned(), serde_json::json!(model)),
                    (
                        "gen_ai.request.reasoning_effort".to_owned(),
                        serde_json::json!(effort),
                    ),
                ],
                serde_json::json!({
                    "cause": "一次压缩",
                    "result": "用途 compaction；模型和档按这次实际发送"
                }),
            );
        }));
        let window = if options.model_factory.is_some() {
            explicit_context_window(&options.model)
                .or_else(|| {
                    selection.as_ref().map(|selection| {
                        model_settings
                            .resolve_from_keyring(
                                &options.data_dir,
                                options.identity.as_deref(),
                                &selection.connection,
                                &selection.model,
                            )
                            .context_window
                            .value
                    })
                })
                .unwrap_or(options.model.context_window)
        } else {
            fallback_window
        };
        // 把初始选择写成 durable 事实（open/首次打开时若日志里没有）。
        let initial_selection = selection.clone();
        let inner = Arc::new(tokio::sync::Mutex::new(None));
        let selection = Arc::new(Mutex::new(selection));
        // 任务执行者和根会话共用选择与根会话槽；任务库打不开不影响 Kind 的对话。
        let projects = tasks::ProjectStore::open(options.data_dir.join(tasks::PROJECTS_DB_FILE))
            .ok()
            .map(Arc::new);
        options.projects = projects.clone();
        let task_runtime = match crate::executor::TaskRuntime::new(
            &options,
            Arc::clone(&model_settings),
            Arc::clone(&selection),
            Arc::downgrade(&inner),
            Some(events.clone()),
        ) {
            Ok(runtime) => Some(Arc::new(runtime)),
            Err(error) => {
                eprintln!("任务库打不开，任务工具不装：{error}");
                None
            }
        };
        options.task_runtime = task_runtime.clone();
        let memory = crate::memory::MemoryRuntime::open(&options.data_dir)
            .ok()
            .map(Arc::new);
        let dream = memory.as_ref().map(|memory| {
            Arc::new(crate::memory::DreamRuntime::new(
                &options.data_dir,
                options.identity.clone(),
                &options.cwd,
                Arc::clone(memory),
                Arc::clone(&model_settings),
                Arc::clone(&inner),
                Arc::clone(&selection),
                options.model_factory.clone(),
                options.model.clone(),
                options.credentials.clone(),
                task_runtime.clone(),
            ))
        });
        let vision_runtime =
            std::sync::Arc::new(crate::vision_runtime::VisionRuntime::with_model_settings(
                options.data_dir.clone(),
                options.identity.clone(),
                Arc::clone(&model_settings),
            ));
        let host = Self {
            local_paths: Mutex::new(std::collections::BTreeSet::new()),
            inner,
            state: Mutex::new(RootState::Ok),
            session_id: Mutex::new(None),
            context: Arc::new(Mutex::new(ContextUsage {
                used: 0,
                window,
                compact_at: None,
                max_output: None,
                estimated: None,
                blocks: None,
                sections: None,
            })),
            options,
            events,
            agent_events,
            forward: Mutex::new(None),
            agent_forward: Mutex::new(None),
            task_runtime: task_runtime.clone(),
            projects,
            task_pump: Mutex::new(None),
            selection,
            card_locks: Mutex::new(std::collections::HashMap::new()),
            root_connection: Mutex::new(None),
            memory,
            dream,
            vision_runtime,
            model_settings,
            model_setting_writes: Mutex::new(std::collections::BTreeMap::new()),
        };
        // 做梦开始/结束时推 memory/changed，记忆页收到就重读（不靠轮询）。
        if let (Some(dream), Some(memory)) = (&host.dream, &host.memory) {
            let events = host.events.clone();
            let memory = Arc::clone(memory);
            dream.set_changed_hook(Arc::new(move || {
                let version = memory.store().version().unwrap_or(0);
                let event = ServiceEvent {
                    seq: 0,
                    time: 0,
                    event_type: "memory/changed".to_owned(),
                    data: serde_json::json!({ "version": version }),
                    cause: None,
                };
                let _delivered = events.send(event).unwrap_or(0);
            }));
        }
        if let Some(message) = factory_error {
            *host.state.lock().expect("root state 锁被毒化") = RootState::Unavailable {
                kind: RootUnavailableKind::Other,
                path: None,
                line: None,
                message,
            };
        } else {
            match open_root_session_with_settings(
                host.options.clone(),
                Some(Arc::clone(&host.model_settings)),
                host.memory.clone(),
                host.dream.clone(),
            )
            .await
            {
                Ok(root) => {
                    // 启动/重开的初始窗口先设到 agent 上（压缩阈值第一轮前用），再装宿主；
                    // 每轮开始 driver 仍按模型设置解析并覆盖。
                    root.agent.set_context_window(window);
                    match ensure_initial_selection(&root.agent, initial_selection.as_ref()).await {
                        Ok(()) => host.install(root.agent).await,
                        Err(state) => {
                            *host.state.lock().expect("root state 锁被毒化") = state;
                        }
                    }
                }
                Err(error) => {
                    *host.state.lock().expect("root state 锁被毒化") =
                        RootState::from_root_error(&error);
                }
            }
        }
        if let Some(runtime) = task_runtime {
            // 另一个活着的服务占着根会话（writer-held）时这不算一次启动：在跑的任务还在它手里，
            // 不能扫成打断。其余情况（含模型/凭证没接上）照扫，restart 效果留在库里等根会话好了再送。
            let busy = matches!(
                *host.state.lock().expect("root state 锁被毒化"),
                RootState::Unavailable {
                    kind: RootUnavailableKind::Busy,
                    ..
                }
            );
            if !busy && let Err(error) = runtime.scan_at_boot(&new_boot_id()) {
                eprintln!("启动扫描失败：{error}");
            }
            if !busy {
                runtime.recheck_red_line_pauses_at_startup();
            }
            runtime.calendar_recover();
            let pump = runtime.start_pump();
            *host.task_pump.lock().expect("task pump 锁被毒化") = Some(pump);
        }
        // 服务启动查一次技能新版；后台跑，失败只记一行，不挡页面。
        crate::skill_upstream::spawn_startup_check(
            host.options.data_dir.clone(),
            host.events.clone(),
        );
        // 服务启动是一个做梦检查时机；条件到才跑，不影响打开。
        if let Some(dream) = &host.dream {
            dream.trigger(crate::memory::DreamTrigger::Startup);
        }
        host
    }

    /// T024.3 的任务执行者（测试用：暂停泵、模拟 relay 前停机）。
    #[doc(hidden)]
    pub fn task_runtime(&self) -> Option<&Arc<crate::executor::TaskRuntime>> {
        self.task_runtime.as_ref()
    }

    /// 项目库；打不开时 None。
    pub(crate) fn projects(&self) -> Option<&Arc<tasks::ProjectStore>> {
        self.projects.as_ref()
    }

    /// 测试同步：根 Kind 当前不在跑（日历复核要等它空下来才不判 Kind 忙）。
    #[doc(hidden)]
    pub async fn root_agent_idle(&self) -> bool {
        let guard = self.inner.lock().await;
        guard.as_ref().is_none_or(|host| !host.agent().is_running())
    }

    /// 测试/调试同步：等根 Kind 真正空闲（agent 的 idle 是事件驱动的，不按时间轮询）。
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub async fn wait_agent_idle(&self) {
        let agent = {
            let guard = self.inner.lock().await;
            guard.as_ref().map(|host| host.agent().clone())
        };
        if let Some(agent) = agent {
            agent.idle().await;
        }
    }

    /// 测试/调试同步：等根 Kind 开跑（等 agent 事件，不按时间轮询）。
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub async fn wait_agent_running(&self) {
        let Some((agent, mut events)) = ({
            let guard = self.inner.lock().await;
            guard
                .as_ref()
                .map(|host| (host.agent().clone(), host.agent().subscribe()))
        }) else {
            return;
        };
        if agent.is_running() {
            return;
        }
        loop {
            match events.recv().await {
                Ok(agent::AgentEvent::TurnEnded { .. }) => {
                    panic!("这一轮结束了，也没等到开跑事件");
                }
                Ok(_) => {
                    if agent.is_running() {
                        return;
                    }
                }
                Err(error) => panic!("agent 事件通道关闭：{error}"),
            }
        }
    }

    /// 当前 Kind 根会话的轮号（确认卡 act 记来源轮用）。
    /// 发起会话里包含这段文字的最近一条用户消息全文（建约定原话用）。
    pub(crate) fn user_words_containing(&self, wanted: &str) -> Option<String> {
        let conversation = self
            .session_id
            .lock()
            .ok()
            .and_then(|session| session.clone())?;
        crate::ledger::find_user_words(&self.options.data_dir, &conversation, wanted)
            .ok()
            .flatten()
            .map(|(words, _turn)| words)
    }

    pub(crate) async fn current_root_turn(&self) -> Option<u64> {
        let guard = self.inner.lock().await;
        let host = guard.as_ref()?;
        host.agent()
            .session_events_from(0)
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                session::EventKind::TurnStart { turn } => Some(*turn),
                _ => None,
            })
    }

    /// 根 WS 转发任务事实变化（task-changed）用；没有任务运行时为空。
    pub fn subscribe_task_changed(&self) -> Option<tokio::sync::broadcast::Receiver<String>> {
        self.task_runtime
            .as_ref()
            .map(|runtime| runtime.subscribe_task_changed())
    }

    /// 项目库变了：走 task-changed 推送，让页面重读项目 store（不推进 lastSeq）。
    pub(crate) fn notify_projects_changed(&self) {
        if let Some(runtime) = self.task_runtime.as_ref() {
            runtime.notify_projects_changed();
        }
    }

    /// 测试钩子：循环约定的 task_continue 准入原因（有就返回 Debug 文本）。
    #[doc(hidden)]
    pub fn calendar_cycle_cause(&self, task_id: &str) -> Option<String> {
        self.task_runtime.as_ref().and_then(|runtime| {
            runtime
                .calendar_cycle_continue_cause_for(task_id)
                .ok()
                .flatten()
                .map(|cause| format!("{cause:?}"))
        })
    }

    /// 测试钩子：模拟根会话里一条 task-report 送到。
    #[doc(hidden)]
    pub fn calendar_task_report(&self, task_id: &str) {
        if let Some(runtime) = &self.task_runtime {
            runtime.calendar_on_task_report(task_id);
        }
    }

    /// 测试夹具：URL 盯变化走给定代理。
    #[doc(hidden)]
    pub fn set_calendar_watch_proxy(&self, proxy: String) {
        if let Some(runtime) = &self.task_runtime {
            runtime.set_watch_proxy(proxy);
        }
    }

    /// 测试钩子：启动补结束轮那条路（不重启宿主也能跑）。
    #[doc(hidden)]
    pub fn calendar_close_finished_turns(&self) {
        if let Some(runtime) = &self.task_runtime
            && let Some(conversation) = self.info().session_id
        {
            runtime.calendar_close_finished_turns(&conversation);
        }
    }

    /// 测试钩子：叫醒日历泵（改夹具的 next_trigger 后不用等自然醒）。
    #[doc(hidden)]
    pub fn nudge_calendar(&self) {
        if let Some(runtime) = &self.task_runtime {
            runtime.calendar_nudge();
        }
    }

    /// 测试钩子：下一次日历唤醒送达前失败一次（退避重试用例）。
    #[doc(hidden)]
    pub fn crash_before_next_wake(&self) {
        if let Some(runtime) = &self.task_runtime {
            runtime.crash_before_next_wake();
        }
    }

    /// 服务绑定监听后记下实际地址；web_fetch 读它拒绝访问 AIOS 自己。
    pub fn record_listen_address(&self, address: std::net::SocketAddr) {
        if let Some(cell) = self.options.web_listen.as_ref() {
            cell.set(address).unwrap_or(());
        }
    }

    /// 接手一个已打开的 Agent：建 ServiceHost、把它的服务事件转发到本宿主的广播，
    /// 同时更新上下文占用（页面要的 context 只从日志事实算）。
    async fn install(&self, agent: Agent) {
        let mut slot = self.inner.lock().await;
        self.install_into(&mut slot, agent);
    }

    /// 在调用方已经拿住的根会话槽里装宿主。重开时槽要一直拿着，等装完才让别的调用看见
    /// 新宿主（不然 status 会撞见 take 与 install 之间的空窗）。
    fn install_into(&self, slot: &mut Option<ServiceHost>, agent: Agent) {
        let session_id = agent.id().as_str().to_owned();
        // 这一份根会话绑定的连接：之后运行中换选择不改它，直到下次安装/重建。
        let root_connection = self
            .selection
            .lock()
            .expect("selection 锁被毒化")
            .as_ref()
            .map(|selection| selection.connection.clone());
        *self
            .root_connection
            .lock()
            .expect("root connection 锁被毒化") = root_connection;
        // 流式文本等 AgentEvent 不落日志，单独转发给载体（只增帧类型）。
        let mut agent_source = agent.subscribe();
        let agent_tx = self.agent_events.clone();
        let agent_forward = tokio::spawn(async move {
            loop {
                match agent_source.recv().await {
                    Ok(event) => {
                        #[expect(
                            clippy::let_underscore_must_use,
                            reason = "下游订阅端已关时继续消费到源关闭；事件已从源广播"
                        )]
                        crate::notify_test_waiters();
                        let _ = agent_tx.send(event);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        if let Some(handle) = self
            .agent_forward
            .lock()
            .expect("agent forward 锁被毒化")
            .replace(agent_forward)
        {
            handle.abort();
        }
        // 装宿主时把上下文事实恢复成日志里最近的上下文（助手请求或压缩完成）；窗口/压缩点按下一轮预算。
        let budget = agent.context_budget();
        let restored = agent.latest_context();
        {
            let mut context = self.context.lock().expect("context 锁被毒化");
            context.window = budget.window;
            context.compact_at = Some(budget.compact_at);
            context.max_output = Some(budget.max_output);
            if let Some((used, parts)) = restored {
                apply_context_parts(&mut context, used, &parts);
            }
        }
        let conversation_id = agent.id().as_str().to_owned();
        let memory = crate::memory::MemoryRuntime::open(&self.options.data_dir)
            .ok()
            .map(std::sync::Arc::new);
        if let Some(memory) = &memory {
            memory.backfill(&self.options.data_dir, &conversation_id);
        }
        let service_host = ServiceHost::new_with_memory(agent, memory);
        let mut source = service_host.subscribe_events();
        let tx = self.events.clone();
        let context = Arc::clone(&self.context);
        let dream = self.dream.clone();
        let calendar_runtime = self.task_runtime.clone();
        let forward_conversation = conversation_id.clone();
        // 压缩 summary 先落盘、替换和 end 紧随其后：把压缩后 context 暂存到成功的 end
        // 再写进 ready，失败的压缩（changed/摘要失败）不缩页面。
        let mut pending_compaction: std::collections::HashMap<String, session::ContextParts> =
            std::collections::HashMap::new();
        let forward = tokio::spawn(async move {
            loop {
                match source.recv().await {
                    Ok(event) => {
                        if event.event_type == "compaction/summary" {
                            if let Some(parts) = event.data.get("context").and_then(|value| {
                                serde_json::from_value::<session::ContextParts>(value.clone()).ok()
                            }) && let Some(id) = event
                                .data
                                .get("compactionId")
                                .and_then(serde_json::Value::as_str)
                            {
                                pending_compaction.insert(id.to_owned(), parts);
                            }
                        } else if event.event_type == "compaction/end" {
                            let failed = event.data.get("error").is_some();
                            if let Some(id) = event
                                .data
                                .get("compactionId")
                                .and_then(serde_json::Value::as_str)
                                && let Some(parts) = pending_compaction.remove(id)
                                && !failed
                            {
                                let used = parts.used.unwrap_or(0);
                                apply_context_parts(
                                    &mut context.lock().expect("context 锁被毒化"),
                                    used,
                                    &parts,
                                );
                            }
                        }
                        if let Some(used) = context_used(&event) {
                            // 只更新占用；窗口是换模型时更新的另一个事实，旧事件不能盖回去。
                            context.lock().expect("context 锁被毒化").used = used;
                        }
                        if let Some(blocks) = crate::events::context_blocks(&event) {
                            context.lock().expect("context 锁被毒化").blocks = Some(blocks);
                        }
                        if let Some(estimated) = crate::events::context_estimated(&event) {
                            context.lock().expect("context 锁被毒化").estimated = Some(estimated);
                        }
                        if let Some(sections) = crate::events::context_sections(&event) {
                            context.lock().expect("context 锁被毒化").sections = Some(sections);
                        }
                        // 做梦的两个时机：Kind 回合结束、任务报回中继。检查函数自己判条件。
                        if let Some(dream) = &dream {
                            if event.event_type == "turn/end" {
                                dream.trigger(crate::memory::DreamTrigger::TurnEnded);
                            } else if event.event_type == "user/message"
                                && event_is_task_relay(&event)
                            {
                                dream.trigger(crate::memory::DreamTrigger::TaskRelayed);
                            }
                        }
                        if event.event_type == "turn/end"
                            && let Some(runtime) = &calendar_runtime
                            && let Some(turn) =
                                event.data.get("turn").and_then(serde_json::Value::as_u64)
                        {
                            runtime.calendar_on_turn_end(
                                &forward_conversation,
                                turn,
                                i64::try_from(event.time).unwrap_or(i64::MAX),
                            );
                        }
                        if event.event_type == "user/message"
                            && let Some(runtime) = &calendar_runtime
                            && let Some(rpc_id) = event_user_rpc(&event)
                            && let Some(rest) = rpc_id.strip_prefix("task-report:")
                            && let Some(task_id) = rest.split(':').next()
                            && !task_id.is_empty()
                        {
                            runtime.calendar_on_task_report(task_id);
                        }
                        // 工具自报「改了 settings」（如联网搜索来源 health）：宿主替它发
                        // settings/changed，页面开着就当场重读（工具里只有 data_dir）。
                        if event.event_type == "tool/result"
                            && let Some(keys) = event
                                .data
                                .get("meta")
                                .and_then(|meta| meta.get("settingsChanged"))
                                .and_then(serde_json::Value::as_array)
                            && !keys.is_empty()
                        {
                            let _ = tx.send(ServiceEvent {
                                seq: 0,
                                time: 0,
                                event_type: "settings/changed".to_owned(),
                                data: serde_json::json!({ "keys": keys }),
                                cause: None,
                            });
                        }
                        #[expect(
                            clippy::let_underscore_must_use,
                            reason = "下游订阅端已关时继续消费到源关闭；事件已从源广播"
                        )]
                        crate::notify_test_waiters();
                        let _ = tx.send(event);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        if let Some(handle) = self
            .forward
            .lock()
            .expect("forward 锁被毒化")
            .replace(forward)
        {
            handle.abort();
        }
        *slot = Some(service_host);
        if let Some(runtime) = &self.task_runtime {
            runtime.calendar_close_finished_turns(&conversation_id);
        }
        *self.state.lock().expect("root state 锁被毒化") = RootState::Ok;
        *self.session_id.lock().expect("session id 锁被毒化") = Some(session_id);
    }

    /// 测试钩子：模拟根会话里 Kind 说过一个绝对路径。
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn remember_local_path_for_test(&self, path: &str) {
        self.local_paths
            .lock()
            .expect("本地路径表锁被毒化")
            .insert(path.to_owned());
    }

    /// /local-file：只放通根会话里 Kind 见过的绝对路径；不再以宿主 cwd 为根。
    pub async fn local_file_allowed(&self, requested: &str, canonical: &std::path::Path) -> bool {
        fn mentions(text: &str, needle: &str) -> bool {
            if needle.is_empty() {
                return false;
            }
            let mut start = 0;
            while let Some(offset) = text[start..].find(needle) {
                let at = start + offset;
                let before = text[..at].chars().next_back();
                let after = text[at + needle.len()..].chars().next();
                let boundary = |character: Option<char>| {
                    character.is_none_or(|value| {
                        !(value.is_alphanumeric() || matches!(value, '/' | '_' | '-'))
                    })
                };
                if boundary(before) && boundary(after) {
                    return true;
                }
                start = at + needle.len();
            }
            false
        }
        if self
            .local_paths
            .lock()
            .expect("本地路径表锁被毒化")
            .iter()
            .any(|registered| {
                requested == registered
                    || canonical == std::path::Path::new(registered)
                    || canonical.starts_with(registered)
                    || std::fs::canonicalize(registered)
                        .is_ok_and(|registered| canonical.starts_with(registered))
            })
        {
            return true;
        }
        let canonical_text = canonical.to_string_lossy();
        for event in self.root_session_events().await {
            // 只认用户手打和 Kind 回答的文字块：程序注入的消息（任务报回/日历唤醒）和
            // 工具结果（glob 一串路径、网页正文）都不算（读来源字段）。
            let message = match &event.kind {
                session::EventKind::UserMessage { message, .. }
                    if agent::is_typed_user_message(message) =>
                {
                    message
                }
                session::EventKind::AssistantMessage { message, .. }
                    if agent::is_kind_message(message) =>
                {
                    message
                }
                _ => continue,
            };
            for block in &message.content {
                let Some(text) = model::ContentBlock::as_text(block) else {
                    continue;
                };
                if mentions(text, requested) || mentions(text, &canonical_text) {
                    return true;
                }
            }
        }
        false
    }

    /// 测试钩子：模拟服务内部发一条程序消息（origin=program，进 Kind 根会话投递队列）。
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub async fn send_program_message_for_test(
        &self,
        request_id: &str,
        text: &str,
    ) -> Result<(), String> {
        let guard = self.inner.lock().await;
        let host = guard.as_ref().ok_or_else(|| "根会话没开".to_owned())?;
        host.send_message(
            request_id,
            model::UserMessage::text(text).as_program("follow-up"),
            crate::protocol::DeliveryMode::FollowUp,
        )
        .await
        .map(|_| ())
        .map_err(|error| format!("程序消息没送出去：{error}"))
    }

    /// 测试钩子：往根会话追加一条程序消息（origin=program，事实与 service 程序注入同一份）。
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub async fn append_program_message_for_test(
        &self,
        rpc_id: &str,
        text: &str,
    ) -> Result<(), String> {
        let guard = self.inner.lock().await;
        let host = guard.as_ref().ok_or_else(|| "根会话没开".to_owned())?;
        let before = host.agent().last_seq();
        host.agent()
            .append_event(session::EventKind::UserMessage {
                turn: 1,
                step: 0,
                message: model::UserMessage::text_with_request_id(text, rpc_id)
                    .as_program("follow-up")
                    .into_message(),
            })
            .await
            .map_err(|error| error.to_string())?;
        let after = host.agent().last_seq();
        if after <= before {
            return Err(format!("追加程序消息没有落日志：{before} -> {after}"));
        }
        Ok(())
    }

    /// 测试钩子：往根会话追加一条用户打字的消息（日历条件校验等用例用）。
    #[doc(hidden)]
    pub async fn append_user_message_for_test(&self, text: &str) -> Result<(), String> {
        let guard = self.inner.lock().await;
        let host = guard.as_ref().ok_or_else(|| "根会话没开".to_owned())?;
        let before = host.agent().last_seq();
        host.agent()
            .append_event(session::EventKind::UserMessage {
                turn: 1,
                step: 0,
                message: model::UserMessage::text_with_request_id(
                    text,
                    "33333333-3333-4333-8333-333333333333",
                )
                .with_origin(model::MessageOrigin::User)
                .into_message(),
            })
            .await
            .map_err(|error| error.to_string())?;
        let after = host.agent().last_seq();
        if after <= before {
            return Err(format!("追加用户消息没有落日志：{before} -> {after}"));
        }
        Ok(())
    }

    /// 测试钩子：往根会话追加一条 Kind 回答（只给 /local-file 路径来源测试用）。
    #[doc(hidden)]
    pub async fn append_assistant_message_for_test(&self, text: &str) -> Result<(), String> {
        let guard = self.inner.lock().await;
        let host = guard.as_ref().ok_or_else(|| "根会话没开".to_owned())?;
        let before = host.agent().last_seq();
        host.agent()
            .append_event(session::EventKind::AssistantMessage {
                turn: 1,
                step: 0,
                message: model::Message::assistant(
                    vec![model::ContentBlock::text(text)],
                    "deepseek",
                    "deepseek-flash",
                ),
                stream: Vec::new(),
                usage: None,
                interrupted: None,
                effort: None,
                effort_wanted: None,
                request_at: None,
                context_parts: None,
            })
            .await
            .map_err(|error| error.to_string())?;
        if host.agent().last_seq() <= before {
            return Err("追加回答没有落日志".to_owned());
        }
        Ok(())
    }

    /// 测试钩子：往根会话追加一条工具结果（/local-file 不能拿它当路径来源）。
    #[doc(hidden)]
    pub async fn append_tool_result_for_test(&self, text: &str) -> Result<(), String> {
        let guard = self.inner.lock().await;
        let host = guard.as_ref().ok_or_else(|| "根会话没开".to_owned())?;
        let before = host.agent().last_seq();
        host.agent()
            .append_event(session::EventKind::ToolResult {
                turn: 1,
                step: 0,
                message: model::Message::tool_result("call-local-path-test", text, false),
                error: None,
                meta: None,
            })
            .await
            .map_err(|error| error.to_string())?;
        if host.agent().last_seq() <= before {
            return Err("追加工具结果没有落日志".to_owned());
        }
        Ok(())
    }

    /// 宿主信息（ready/status 用）：协议版本 + 根状态 + 上下文占用。
    pub fn info(&self) -> HostInfo {
        let context = self.context.lock().expect("context 锁被毒化").clone();
        HostInfo {
            protocol_version: PROTOCOL_VERSION,
            session_id: self.session_id.lock().expect("session id 锁被毒化").clone(),
            root: self.state.lock().expect("root state 锁被毒化").clone(),
            context,
            host: HostLocation {
                home: std::env::var("HOME").ok().filter(|home| !home.is_empty()),
            },
        }
    }

    /// 页面打开/进入记忆页时顺手检查一次做梦（不常驻、不轮询）。
    pub fn dream_check(&self) {
        if let Some(dream) = &self.dream {
            dream.trigger(crate::memory::DreamTrigger::PageOpened);
        }
    }

    /// 之前触发的做梦检查都收尾了（测试同步用；生产不依赖它）。
    pub fn dream_checks_settled(&self) -> bool {
        self.dream
            .as_ref()
            .is_none_or(|dream| dream.checks_settled())
    }

    /// 马上整理一次（工具/页面都走这里）；正在跑返回「正在整理」。
    pub fn dream_now(&self) -> Result<String, String> {
        self.dream
            .as_ref()
            .ok_or_else(|| "做梦没装配".to_owned())?
            .request_now()
    }

    /// 撤销一处/整次做梦。
    pub fn dream_undo(&self, only: Option<&str>) -> Result<crate::memory::DreamReport, String> {
        self.dream
            .as_ref()
            .ok_or_else(|| "做梦没装配".to_owned())?
            .undo(only)
    }

    /// 记忆库（记忆页/做梦用）；库没打开就是 None。
    pub(crate) fn memory_runtime(&self) -> Option<&Arc<crate::memory::MemoryRuntime>> {
        self.memory.as_ref()
    }

    /// 做梦运行时（记忆页/卡片动作用）；没装配就是 None。
    pub(crate) fn dream_runtime(&self) -> Option<&Arc<crate::memory::DreamRuntime>> {
        self.dream.as_ref()
    }

    /// 记忆版本变了：seq=0 的合成事件，页面收到重读（不推进 lastSeq）。
    pub(crate) fn emit_memory_changed(&self, version: u64) {
        let event = ServiceEvent {
            seq: 0,
            time: 0,
            event_type: "memory/changed".to_owned(),
            data: serde_json::json!({ "version": version }),
            cause: None,
        };
        // 没有订阅端是正常情况（页面没开）；不把广播失败当错误。
        let _delivered = self.events.send(event).unwrap_or(0);
    }

    /// 往 Kind 对话末尾追加一条程序消息（不唤醒新回答；页面刷新也能从日志读到）。
    /// 上游新版几处选择不一致时用它把决定摘要交给 Kind。
    pub(crate) async fn append_program_message(
        &self,
        rpc_prefix: &str,
        text: &str,
    ) -> Result<(), String> {
        let guard = self.inner.lock().await;
        let host = guard.as_ref().ok_or_else(|| "Kind 会话没开".to_owned())?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or(0);
        let rpc = format!("{rpc_prefix}:{stamp}");
        host.send_message(
            &rpc,
            model::UserMessage::text_with_request_id(text, &rpc).as_program("inject"),
            crate::protocol::DeliveryMode::Inject,
        )
        .await
        .map(|_| ())
        .map_err(|error| format!("程序消息没送出去：{error}"))
    }

    /// 能力的内容/名字/上游版本变了：seq=0 的合成事件，只带改了的能力 id；
    /// 能力页、流程页、现在页都听它重读（一个事实一个推送）。
    pub(crate) fn emit_ability_changed(&self, skill_id: &str) {
        let event = ServiceEvent {
            seq: 0,
            time: 0,
            event_type: "abilities/changed".to_owned(),
            data: serde_json::json!({ "skillId": skill_id }),
            cause: None,
        };
        let _delivered = self.events.send(event).unwrap_or(0);
    }

    /// 流程存了新版本/归档/恢复：seq=0 的合成事件，只带改了的流程 id；流程页收到重读。
    pub(crate) fn emit_flow_changed(&self, flow_id: &str) {
        let event = ServiceEvent {
            seq: 0,
            time: 0,
            event_type: "flows/changed".to_owned(),
            data: serde_json::json!({ "flowId": flow_id }),
            cause: None,
        };
        let _delivered = self.events.send(event).unwrap_or(0);
    }

    /// 导入/按来源删了：seq=0 的合成事件，只带批次 id；三个列表页收到重读。
    pub(crate) fn emit_share_changed(&self, batch_id: &str) {
        let event = ServiceEvent {
            seq: 0,
            time: 0,
            event_type: "share/changed".to_owned(),
            data: serde_json::json!({ "batchId": batch_id }),
            cause: None,
        };
        let _delivered = self.events.send(event).unwrap_or(0);
    }

    /// 角色写了新版/入职：seq=0 的合成事件，只带改了的角色 id；团队页收到重读。
    pub(crate) fn emit_team_changed(&self, role_id: &str) {
        let event = ServiceEvent {
            seq: 0,
            time: 0,
            event_type: "team/changed".to_owned(),
            data: serde_json::json!({ "roleId": role_id }),
            cause: None,
        };
        let _delivered = self.events.send(event).unwrap_or(0);
    }

    /// 读做梦设置。
    pub fn dream_settings(&self) -> Result<memory::types::DreamSettings, String> {
        self.memory
            .as_ref()
            .ok_or_else(|| "记忆库打不开".to_owned())?
            .store()
            .dream_settings()
            .map_err(|error| error.to_string())
    }

    /// 改做梦设置（开关/间隔/许可）。
    pub fn update_dream_settings(
        &self,
        patch: &memory::types::DreamSettingsPatch,
    ) -> Result<memory::types::DreamSettings, String> {
        self.memory
            .as_ref()
            .ok_or_else(|| "记忆库打不开".to_owned())?
            .store()
            .update_dream_settings(patch)
            .map_err(|error| error.to_string())
    }

    pub fn protocol_version(&self) -> u64 {
        PROTOCOL_VERSION
    }

    /// 会话工作目录（本地文件路由拿它当根；只借用，不复制）。
    pub fn cwd(&self) -> &Path {
        &self.options.cwd
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<ServiceEvent> {
        self.events.subscribe()
    }

    /// AgentEvent 的 live 订阅（流式文本/用量等不落日志的观察面）。
    pub fn subscribe_agent_events(&self) -> broadcast::Receiver<agent::AgentEvent> {
        self.agent_events.subscribe()
    }

    /// 再检查一次：修好之后接管根会话并返回新状态；还是不行就返回当前状态。
    pub async fn recheck(&self) -> RootState {
        if self.state.lock().expect("root state 锁被毒化").clone() == RootState::Ok {
            return RootState::Ok;
        }
        let wanted = self.selection.lock().expect("selection 锁被毒化").clone();
        match self.reopen(wanted.as_ref(), ReopenMode::Restore).await {
            Ok(()) => RootState::Ok,
            Err(state) => state,
        }
    }

    /// 重开根会话：按想要的选择解析连接，放掉旧 Agent（释放会话写锁），打开同一条根会话，
    /// 装回宿主。失败时把不可用状态写回；调用方决定报错（跨连接切换）还是只报状态（recheck）。
    ///
    /// `wanted` = None 表示没有会话选择（新会话），实现方按 settings/默认连接解析。
    /// 恢复会重置窗口与占用并通知 Keyring；热切换只换窗口，占用是同一会话日志的事实。
    pub(crate) async fn reopen(
        &self,
        wanted: Option<&session::ModelSelection>,
        mode: ReopenMode,
    ) -> Result<(), RootState> {
        let mut options = self.options.clone();
        if let Some(factory) = options.model_factory.clone() {
            match factory(wanted) {
                Ok((connection, model, credentials)) => {
                    *self.selection.lock().expect("selection 锁被毒化") =
                        Some(session::ModelSelection {
                            connection,
                            model: model.model.clone(),
                            effort_wanted: model.effort.as_str().to_owned(),
                        });
                    options.model = model;
                    options.credentials = credentials;
                }
                Err(message) => {
                    let state = RootState::Unavailable {
                        kind: RootUnavailableKind::Other,
                        path: None,
                        line: None,
                        message,
                    };
                    *self.state.lock().expect("root state 锁被毒化") = state.clone();
                    return Err(state);
                }
            }
        }
        // 新连接可能换模型/窗口；恢复时窗口和占用一起重置，热切换只换窗口。
        // 这是重开后的初始窗口；和 open 同口径：先看显式覆盖，再按「目录+覆盖+借来的+
        // 缺省值」解析模型窗口。每轮窗口仍由 driver 按模型设置解析。
        let current_selection = self.selection.lock().expect("selection 锁被毒化").clone();
        if let Some(selection) = &current_selection {
            options.config.model_resolver = Some(self.model_settings.resolver(
                &options.data_dir,
                options.identity.as_deref(),
                &selection.connection,
            ));
            options.config.model_connection = Some(selection.connection.clone());
        }
        let window = if options.model_factory.is_some() {
            explicit_context_window(&options.model)
                .or_else(|| {
                    current_selection.as_ref().map(|selection| {
                        self.model_settings
                            .resolve_from_keyring(
                                &options.data_dir,
                                options.identity.as_deref(),
                                &selection.connection,
                                &selection.model,
                            )
                            .context_window
                            .value
                    })
                })
                .unwrap_or(options.model.context_window)
        } else {
            options.model.context_window
        };
        if matches!(mode, ReopenMode::Restore) {
            self.notify_keyring_changed();
            *self.context.lock().expect("context 锁被毒化") = ContextUsage {
                used: 0,
                window,
                compact_at: None,
                max_output: None,
                estimated: None,
                blocks: None,
                sections: None,
            };
        }
        // 先放掉旧 Agent（释放会话写锁）再重开同一会话；交换期间一直拿着根会话槽：
        // 别的调用（尤其 status）等装完再读，不会撞见 take 与 install 之间的 inner=None。
        let mut slot = self.inner.lock().await;
        let old = slot.take();
        drop(old);
        match open_root_session_with_settings(
            options,
            Some(Arc::clone(&self.model_settings)),
            self.memory.clone(),
            self.dream.clone(),
        )
        .await
        {
            Ok(root) => {
                // 重开后先用初始窗口算压缩阈值，不能等 agent 撞一次溢出；每轮开始仍按模型设置解析。
                root.agent.set_context_window(window);
                let current = self.selection.lock().expect("selection 锁被毒化").clone();
                if let Err(state) = ensure_initial_selection(&root.agent, current.as_ref()).await {
                    *self.state.lock().expect("root state 锁被毒化") = state.clone();
                    return Err(state);
                }
                if matches!(mode, ReopenMode::HotSwitch) {
                    // 占用是同一会话日志里的事实，换连接的窗口只影响之后算比例。
                    self.context.lock().expect("context 锁被毒化").window = window;
                }
                self.install_into(&mut slot, root.agent);
                Ok(())
            }
            Err(error) => {
                let state = RootState::from_root_error(&error);
                *self.state.lock().expect("root state 锁被毒化") = state.clone();
                Err(state)
            }
        }
    }
}

/// 用户消息的 source.rpcId（程序消息/中继卡都从这里认前缀）。
fn event_user_rpc(event: &ServiceEvent) -> Option<&str> {
    event
        .data
        .get("message")
        .and_then(|message| message.get("source"))
        .and_then(|source| source.get("rpcId"))
        .and_then(|value| value.as_str())
}

fn event_is_task_relay(event: &ServiceEvent) -> bool {
    let Some(rpc_id) = event
        .data
        .get("message")
        .and_then(|message| message.get("source"))
        .and_then(|source| source.get("rpcId"))
        .and_then(|value| value.as_str())
    else {
        return false;
    };
    crate::program_messages::is_task_relay_rpc(rpc_id)
}

/// 本次启动的 id：restart 效果的键和 Kind 汇报的 request id 用它。
///
/// 时间 + 进程内序号；不需要全局唯一，只要两次启动不同就会各排一条 restart。
fn new_boot_id() -> tasks::BootId {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    tasks::BootId::new(format!("boot-{millis}-{serial}"))
}

/// 工厂返回的窗口是 CLI 配置：等于产品默认值时视为「没有显式指定」，调用方按
/// Keyring 里的模型信息解析真实窗口；非默认值是开发/DoD 的显式覆盖，优先保留。
fn explicit_context_window(config: &model::DeepSeekConfig) -> Option<u64> {
    (config.context_window != model::DEFAULT_CONTEXT_WINDOW).then_some(config.context_window)
}

/// 初始模型选择写不进会话日志时的可见状态：recheck/ready 会带着原因拒绝方法。
pub(crate) fn initial_selection_state(error: &agent::AgentError) -> RootState {
    RootState::Unavailable {
        kind: RootUnavailableKind::Other,
        path: None,
        line: None,
        message: format!("初始模型选择没写成：{error}"),
    }
}

/// 会话日志里没有 session/model 事件时，把当前选择写成第一条 durable 事实；
/// 重开时第一条 session/model 就是真正初始选择（stats 逐轮定价用）。
async fn ensure_initial_selection(
    agent: &Agent,
    selection: Option<&session::ModelSelection>,
) -> Result<(), RootState> {
    let Some(selection) = selection else {
        return Ok(());
    };
    if session::last_model_selection(&agent.session_events_from(0)).is_some() {
        return Ok(());
    }
    // 第一条 session/model 是从设置里恢复的 durable 选择，不是产品默认值。
    monitor::trace::note_model_source(agent.id().as_str(), "durable");
    agent
        .select(selection)
        .await
        .map_err(|error| initial_selection_state(&error))
}

impl Drop for RootHost {
    fn drop(&mut self) {
        if let Some(handle) = self.forward.lock().expect("forward 锁被毒化").take() {
            handle.abort();
        }
        if let Some(handle) = self
            .agent_forward
            .lock()
            .expect("agent forward 锁被毒化")
            .take()
        {
            handle.abort();
        }
        if let Some(handle) = self.task_pump.lock().expect("task pump 锁被毒化").take() {
            handle.abort();
        }
    }
}

/// 日历上的内置虚拟行「做梦」——不建日历库行，状态读记忆设置，运行读做梦记录。
impl RootHost {
    pub(crate) fn calendar_builtin_view(&self) -> Option<crate::protocol::CalendarAppointmentView> {
        let memory = self.memory.as_ref()?;
        let settings = memory.store().dream_settings().ok()?;
        let timezone = crate::delivery::local_timezone().name().to_owned();
        let runs = memory.store().dream_runs(5).unwrap_or_default();
        let enabled = settings.enabled;
        let interval_hours = settings.interval_hours;
        let last_at = settings.last_attempt_at.max(settings.last_success_at);
        let next_at = if enabled && last_at > 0 {
            Some(
                last_at
                    + i64::try_from(interval_hours)
                        .unwrap_or(24)
                        .saturating_mul(3_600_000),
            )
        } else {
            None
        };
        let run_views = runs
            .into_iter()
            .enumerate()
            .map(|(index, run)| crate::protocol::CalendarRunView {
                id: i64::try_from(index).unwrap_or(0) + 1,
                nominal_at: run.started_at,
                manual: true,
                trigger: "manual".to_owned(),
                result: if run.outcome == "success" {
                    "sent"
                } else {
                    "failed"
                }
                .to_owned(),
                reason: if run.error.is_empty() {
                    run.outcome
                } else {
                    run.error
                },
                merged_count: 0,
                created_at: run.started_at,
                updated_at: run.ended_at,
                sent_turn: None,
            })
            .collect();
        Some(crate::protocol::CalendarAppointmentView {
            id: "builtin:dream".to_owned(),
            title: "做梦".to_owned(),
            condition: "整理记忆（内置）".to_owned(),
            raw_text: None,
            rule: format!("FREQ=HOURLY;INTERVAL={interval_hours}"),
            trigger: crate::calendar_trigger::describe(
                &format!("FREQ=HOURLY;INTERVAL={interval_hours}"),
                &timezone,
                0,
            ),
            timezone,
            status: if enabled { "active" } else { "paused" }.to_owned(),
            version: 1,
            binding: "kind".to_owned(),
            bound_task_id: None,
            next_trigger_at: next_at,
            duration_minutes: None,
            pause_reason: if enabled {
                None
            } else {
                Some("做梦已关".to_owned())
            },
            watch_kind: None,
            watch_target: None,
            cycle_task_id: None,
            cycle_max_rounds: None,
            source_turn: None,
            created_at: 0,
            updated_at: last_at,
            runs: run_views,
        })
    }

    pub(crate) fn calendar_builtin_action(
        &self,
        action: &crate::protocol::CalendarActionKind,
    ) -> Result<crate::protocol::CalendarActionResponse, String> {
        use crate::protocol::CalendarActionKind;
        match action {
            CalendarActionKind::Pause | CalendarActionKind::Resume => {
                let memory = self
                    .memory
                    .as_ref()
                    .ok_or_else(|| "记忆库没开".to_owned())?;
                memory
                    .store()
                    .update_dream_settings(&memory::types::DreamSettingsPatch {
                        enabled: Some(matches!(action, CalendarActionKind::Resume)),
                        ..memory::types::DreamSettingsPatch::default()
                    })
                    .map_err(|error| error.to_string())?;
            }
            CalendarActionKind::RunNow => {
                let dream = self
                    .dream
                    .as_ref()
                    .ok_or_else(|| "做梦运行时没开".to_owned())?;
                dream.request_now()?;
            }
            CalendarActionKind::Cancel => {
                return Err("做梦是内置行，不能取消".to_owned());
            }
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or_default();
        crate::notify_test_waiters();
        if let Err(error) = self.events.send(crate::protocol::ServiceEvent {
            seq: 0,
            time: now,
            event_type: "calendar/changed".to_owned(),
            data: serde_json::json!({ "appointmentId": "builtin:dream" }),
            cause: None,
        }) {
            eprintln!("calendar/changed 推送失败：{error}");
        }
        let appointment = self
            .calendar_builtin_view()
            .ok_or_else(|| "做梦行读不出来".to_owned())?;
        Ok(crate::protocol::CalendarActionResponse { appointment })
    }
}

impl RootHost {
    /// T077.5：任务页菜单读登记动作的事实（和 Kind 确认卡共用同一份 describe）。
    pub(crate) async fn action_describe(
        &self,
        request: crate::protocol::ActionDescribeRequest,
    ) -> Result<crate::protocol::ActionDescribeResponse, crate::error::ServiceError> {
        let kind = self.options.actions.get(&request.action).ok_or_else(|| {
            crate::error::ServiceError::TaskUnavailable(format!(
                "没有登记这个动作：{}",
                request.action
            ))
        })?;
        let events = self.root_session_events().await;
        let session_id = self.info().session_id;
        let env = crate::actions::ActionEnv {
            data_dir: &self.options.data_dir,
            identity: self.options.identity.as_deref(),
            events: &events,
            conversation: session_id.as_deref(),
        };
        // 旧页面不带 preview：照旧只描述，不扩范围；新页面显式要一份可回传的确认身份。
        let preview = request
            .details
            .as_object()
            .and_then(|object| object.get("preview"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let details = if preview {
            kind.prepare(&request.details, &env)
                .map_err(crate::error::ServiceError::TaskUnavailable)?
        } else {
            kind.details(&request.details)
                .map_err(crate::error::ServiceError::TaskUnavailable)?
        };
        let facts = kind
            .describe(&details, &env)
            .map_err(crate::error::ServiceError::TaskUnavailable)?
            .into_iter()
            .map(|fact| crate::protocol::ActionFact {
                name: fact.name,
                value: fact.value,
            })
            .collect();
        Ok(crate::protocol::ActionDescribeResponse {
            action: request.action,
            facts,
            details: preview.then_some(details),
        })
    }

    /// T077.5：任务页菜单确认后执行同一个登记动作。
    pub(crate) async fn action_act(
        &self,
        request: crate::protocol::ActionActRequest,
    ) -> Result<crate::protocol::ActionActResponse, crate::error::ServiceError> {
        let kind = self.options.actions.get(&request.action).ok_or_else(|| {
            crate::error::ServiceError::TaskUnavailable(format!(
                "没有登记这个动作：{}",
                request.action
            ))
        })?;
        let details = kind
            .details(&request.details)
            .map_err(crate::error::ServiceError::TaskUnavailable)?;
        let outcome = kind
            .act(&details, self)
            .await
            .map_err(crate::error::ServiceError::TaskUnavailable)?;
        Ok(crate::protocol::ActionActResponse {
            summary: outcome.summary,
            data: outcome.data,
        })
    }

    async fn root_session_events(&self) -> Vec<session::Event> {
        let guard = self.inner.lock().await;
        guard
            .as_ref()
            .map(|host| host.agent().session_events_from(0))
            .unwrap_or_default()
    }
}

impl RootHost {
    /// 发消息前准备本会话图片的冻结旁注，交给 Agent 投影。
    pub(crate) async fn prepare_vision_notes(&self, message: &model::UserMessage) {
        let session_id = self.session_id.lock().expect("根会话 id 锁被毒化").clone();
        let Some(session_id) = session_id else {
            return;
        };
        let main_supports = {
            let guard = self.inner.lock().await;
            guard
                .as_ref()
                .is_some_and(|host| host.agent().supports_images())
        };
        let prepared = if main_supports {
            None
        } else {
            self.vision_runtime
                .prepare(&session_id, message, false)
                .await
        };
        let guard = self.inner.lock().await;
        if let Some(host) = guard.as_ref() {
            // 看图自动描述算进触发它的会话：实际用量写一条后台事实，会话统计/任务卡
            // 和监控都从这份日志读（D220）。
            if let Some(prepared) = &prepared {
                for spend in &prepared.usages {
                    let Some(amount) = spend.usage.clone() else {
                        continue;
                    };
                    if let Err(error) = host
                        .agent()
                        .append_event(session::EventKind::BackgroundUsage {
                            purpose: "vision".to_owned(),
                            connection: spend.connection.clone(),
                            model: spend.model.clone(),
                            effort: Some(spend.effort.clone()),
                            usage: amount,
                        })
                        .await
                    {
                        eprintln!("看图用量没写进会话：{error}");
                    }
                }
            }
            host.agent()
                .set_image_notes(prepared.map(|prepared| prepared.notes));
        }
    }
}

/// 测试看图在发请求前就失败时的回执；和模型失败的 error 同形。
fn vision_test_error(message: String) -> crate::protocol::VisionTestResponse {
    crate::protocol::VisionTestResponse {
        state: "error".to_owned(),
        elapsed_ms: None,
        retry_after_ms: None,
        error_code: Some("VISION_BACKEND_ERROR".to_owned()),
        message: Some(message),
    }
}

impl RootHost {
    /// 设置页「测试看图」：只问指定的链内模型，不换备用，不写设置/会话。
    pub(crate) async fn vision_test(
        &self,
        request: crate::protocol::VisionTestRequest,
    ) -> Result<crate::protocol::VisionTestResponse, crate::error::ServiceError> {
        // 链上这一条的档和输出上限；不在链上（旧页面直接测一个模型）按缺省 low/1024。
        let row = crate::settings::load(&self.options.data_dir)
            .vision
            .models
            .into_iter()
            .find(|row| row.connection == request.connection && row.model == request.model)
            .unwrap_or_else(|| {
                vision::VisionModelRef::new(request.connection.clone(), request.model.clone())
            });
        // 内置测试图只有字节；Messages 序列化只从可读路径读图。落到系统临时目录，
        // 让真实出站带 image 块；守卫活到请求结束，不写用户文件。
        let (_directory, image) = match crate::vision_runtime::builtin_test_image_on_disk() {
            Ok(prepared) => prepared,
            Err(message) => return Ok(vision_test_error(message)),
        };
        match self.vision_runtime.test_backend(&row, &image).await {
            Ok(elapsed_ms) => Ok(crate::protocol::VisionTestResponse {
                state: "normal".to_owned(),
                elapsed_ms: Some(elapsed_ms),
                retry_after_ms: None,
                error_code: None,
                message: None,
            }),
            Err(crate::vision_runtime::DescribeFailure::RateLimited { retry_after_ms }) => {
                Ok(crate::protocol::VisionTestResponse {
                    state: "rate-limited".to_owned(),
                    elapsed_ms: None,
                    retry_after_ms,
                    error_code: None,
                    message: None,
                })
            }
            Err(crate::vision_runtime::DescribeFailure::Timeout) => {
                Ok(crate::protocol::VisionTestResponse {
                    state: "timeout".to_owned(),
                    elapsed_ms: None,
                    retry_after_ms: None,
                    error_code: None,
                    message: None,
                })
            }
            Err(crate::vision_runtime::DescribeFailure::UnsupportedContent(message)) => {
                Ok(crate::protocol::VisionTestResponse {
                    state: "text-only".to_owned(),
                    elapsed_ms: None,
                    retry_after_ms: None,
                    error_code: None,
                    message: Some(message),
                })
            }
            Err(crate::vision_runtime::DescribeFailure::Auth) => {
                Ok(crate::protocol::VisionTestResponse {
                    state: "error".to_owned(),
                    elapsed_ms: None,
                    retry_after_ms: None,
                    error_code: Some("VISION_AUTH_FAILED".to_owned()),
                    message: Some("看图后端鉴权失败；检查连接和 Key。".to_owned()),
                })
            }
            Err(crate::vision_runtime::DescribeFailure::Other(message)) => {
                Ok(vision_test_error(message))
            }
        }
    }

    /// 包状态：设置页/安装卡读同一份。
    pub(crate) async fn package_status(
        &self,
        _request: crate::protocol::PackageStatusRequest,
    ) -> Result<crate::protocol::PackageStatusResponse, crate::error::ServiceError> {
        let statuses = crate::installer::Installer::new(self.options.data_dir.clone()).statuses();
        Ok(crate::protocol::PackageStatusResponse {
            packages: statuses.iter().map(crate::installer::status_view).collect(),
        })
    }

    /// 卸载只删包目录；清单外 id 拒绝。
    pub(crate) async fn package_uninstall(
        &self,
        request: crate::protocol::PackageUninstallRequest,
    ) -> Result<crate::protocol::PackageUninstallResponse, crate::error::ServiceError> {
        let installer = crate::installer::Installer::new(self.options.data_dir.clone());
        let removed = installer
            .uninstall(&request.id)
            .map_err(crate::error::ServiceError::SettingsInvalid)?;
        self.emit_package_status(&installer.status(&request.id));
        Ok(crate::protocol::PackageUninstallResponse { removed })
    }

    /// 包状态推送（协议 68）：下载进度/核对/已装/卸载后都发同一条，页面直接用它更新。
    pub(crate) fn emit_package_status(&self, status: &crate::installer::PackageStatus) {
        let event = ServiceEvent {
            seq: 0,
            time: 0,
            event_type: "package/status".to_owned(),
            data: serde_json::to_value(crate::installer::status_view(status))
                .unwrap_or_else(|_| serde_json::json!({})),
            cause: None,
        };
        // 没有订阅端是正常情况（页面没开）；不把广播失败当错误。
        let _delivered = self.events.send(event).unwrap_or(0);
    }

    /// 读/再查一次屏幕录制权限；只读，不弹系统框。
    pub(crate) async fn screen_permission(
        &self,
        _request: crate::protocol::ScreenPermissionRequest,
    ) -> Result<crate::protocol::ScreenPermissionResponse, crate::error::ServiceError> {
        let state = match crate::vision_tools::SystemScreenPermission.check() {
            crate::vision_tools::ScreenPermissionState::Granted => {
                crate::protocol::ScreenPermissionState::Granted
            }
            crate::vision_tools::ScreenPermissionState::Denied => {
                crate::protocol::ScreenPermissionState::Denied
            }
            crate::vision_tools::ScreenPermissionState::Unknown => {
                crate::protocol::ScreenPermissionState::Unknown
            }
        };
        Ok(crate::protocol::ScreenPermissionResponse {
            state,
            settings_url: crate::vision_tools::SCREEN_SETTINGS_URL.to_owned(),
        })
    }
}

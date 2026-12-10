//! 假模型路由、两个宿主（Kind/带任务运行时）的 fixture 与启动辅助。

use super::*;

use std::sync::atomic::{AtomicBool, Ordering};

/// 假模型按请求体路由：工具表里有 task_accept 的是 Kind，有 task_report 的是 ThinAgent。
#[derive(Clone)]
pub(super) struct Router {
    pub(super) state: Arc<RouterState>,
}

/// 改要求 Kind 的动态脚本：按请求内容（触发词/skill 结果）出 skill→propose_action，
/// 不依赖静态队列顺序（relay 轮和用户消息的先后会抢脚本）。
pub(super) struct UpdateProposal {
    pub(super) trigger: String,
    pub(super) skill_call: String,
    pub(super) card_call: String,
    pub(super) requirement: String,
    pub(super) quote: String,
    pub(super) skill_emitted: bool,
    pub(super) card_emitted: bool,
}

pub(super) struct UpdateKind {
    pub(super) task_id: String,
    pub(super) proposals: Vec<UpdateProposal>,
}

pub(super) struct RouterState {
    pub(super) kind: Mutex<VecDeque<String>>,
    pub(super) thin: Mutex<VecDeque<String>>,
    /// 按任务的 ThinAgent 脚本：多任务同时跑时，各自按 assignment 里的 task_id 取。
    pub(super) thin_by_task: Mutex<HashMap<String, VecDeque<String>>>,
    /// 任务 id 要受理后才知道；测试先按标题排脚本（assignment 里也有标题）。
    pub(super) thin_by_title: Mutex<HashMap<String, VecDeque<String>>>,
    /// 先让 ThinAgent 吃一次 HTTP 错误（用量等待测试）；字段是状态码 + Retry-After。
    pub(super) thin_errors: Mutex<VecDeque<(u16, Option<String>)>>,

    pub(super) bodies: Mutex<Vec<(bool, String)>>,
    pub(super) unexpected: Mutex<Vec<(bool, String)>>,
    /// ThinAgent 的响应延迟：live 测试要在任务还在跑时接上事件流。
    pub(super) thin_delay: Mutex<Option<Duration>>,
    /// Kind 的动态脚本阶段（0=出确认卡、1=task_status、2=收尾）；None = 用静态队列。
    pub(super) graph_kind: Mutex<Option<u8>>,
    /// 带里程碑门的任务图动态脚本阶段；None = 用静态队列。
    pub(super) gate_kind: Mutex<Option<u8>>,
    /// 只提图不上的动态脚本（NoCard 收尾）。
    pub(super) nocard_kind: Mutex<Option<u8>>,
    /// 连续提两张图两张卡（替换取消）。
    pub(super) two_graph_kind: Mutex<Option<u8>>,
    /// 按请求内容驱动的改要求 Kind 脚本。
    pub(super) update_kind: Mutex<Option<UpdateKind>>,
    /// 取消总任务的 Kind 脚本：先加载技能，再出 cancel_tasks 卡。
    pub(super) cancel_kind: Mutex<Option<(String, u8)>>,
}

impl Router {
    pub(super) fn new() -> Self {
        Self {
            state: Arc::new(RouterState {
                kind: Mutex::new(VecDeque::new()),
                thin: Mutex::new(VecDeque::new()),
                thin_by_task: Mutex::new(HashMap::new()),
                thin_by_title: Mutex::new(HashMap::new()),
                thin_errors: Mutex::new(VecDeque::new()),
                bodies: Mutex::new(Vec::new()),
                unexpected: Mutex::new(Vec::new()),
                thin_delay: Mutex::new(None),
                graph_kind: Mutex::new(None),
                gate_kind: Mutex::new(None),
                nocard_kind: Mutex::new(None),
                two_graph_kind: Mutex::new(None),
                update_kind: Mutex::new(None),
                cancel_kind: Mutex::new(None),
            }),
        }
    }

    /// 让 Kind 的第二轮起用动态脚本（先 propose_action 出卡，再 task_status，最后收尾）。
    pub(super) fn enable_graph_kind(&self) {
        *self.state.graph_kind.lock().unwrap() = Some(0);
    }

    /// 关掉图动态脚本，后续 Kind 轮按静态队列回放（已建图后的独立查询用）。
    pub(super) fn disable_graph_kind(&self) {
        *self.state.graph_kind.lock().unwrap() = None;
    }

    /// Kind 用带里程碑门的动态脚本（skill → 提议三子任务图 → 出确认卡 → 收尾）。
    pub(super) fn enable_gate_kind(&self) {
        *self.state.gate_kind.lock().unwrap() = Some(0);
    }

    /// 只提图不出的动态脚本（下一轮开始时按 NoCard 取消）。
    pub(super) fn enable_nocard_kind(&self) {
        *self.state.nocard_kind.lock().unwrap() = Some(0);
    }

    /// 两轮各提一张图一张卡（第二张卡接受时第一张按 Replaced 取消）。
    pub(super) fn enable_two_graph_kind(&self) {
        *self.state.two_graph_kind.lock().unwrap() = Some(0);
    }

    /// 第二轮脚本（下一轮再提一张图一张卡；同一轮仍只让出一张卡）。
    pub(super) fn enable_two_graph_second(&self) {
        *self.state.two_graph_kind.lock().unwrap() = Some(10);
    }

    /// 改要求 Kind 的动态脚本（trigger, skill_call, card_call, requirement, quote）。
    pub(super) fn enable_update_kind(
        &self,
        task_id: &str,
        proposals: Vec<(String, String, String, String, String)>,
    ) {
        let proposals = proposals
            .into_iter()
            .map(
                |(trigger, skill_call, card_call, requirement, quote)| UpdateProposal {
                    trigger,
                    skill_call,
                    card_call,
                    requirement,
                    quote,
                    skill_emitted: false,
                    card_emitted: false,
                },
            )
            .collect();
        *self.state.update_kind.lock().unwrap() = Some(UpdateKind {
            task_id: task_id.to_owned(),
            proposals,
        });
    }

    /// 按请求体内容决定这一步回什么：触发词在 → skill 调用；skill 结果在 → propose_action；
    /// 其余（受理/relay/收尾）都回一句普通文字。
    pub(super) fn take_update_kind_script(&self, body: &str) -> Option<String> {
        let mut guard = self.state.update_kind.lock().unwrap();
        let update = guard.as_mut()?;
        for (index, proposal) in update.proposals.iter_mut().enumerate() {
            if !proposal.skill_emitted && body.contains(&proposal.trigger) {
                proposal.skill_emitted = true;
                return Some(crate::common::tool_use_sse(
                    index,
                    &proposal.skill_call,
                    "skill",
                    &serde_json::json!({"name": "aios-tasks"}).to_string(),
                ));
            }
            if !proposal.card_emitted && body.contains(&proposal.skill_call) {
                proposal.card_emitted = true;
                let args = serde_json::json!({
                    "title": "改任务要求",
                    "brief": "确认后同一个任务接着做。",
                    "options": [{
                        "id": "confirm",
                        "action": "update_task_requirement",
                        "label": "改任务要求",
                        "details": {
                            "task_id": update.task_id,
                            "quote": proposal.quote,
                            "requirement": proposal.requirement,
                        }
                    }]
                })
                .to_string();
                return Some(crate::common::tool_use_sse(
                    index + 10,
                    &proposal.card_call,
                    "propose_action",
                    &args,
                ));
            }
        }
        Some(crate::common::text_sse("收到。"))
    }

    /// 取消总任务的动态脚本：第一轮加载 aios-tasks，第二轮出 cancel_tasks 卡。
    pub(super) fn enable_cancel_kind(&self, task_id: &str) {
        *self.state.cancel_kind.lock().unwrap() = Some((task_id.to_owned(), 0));
    }

    pub(super) fn take_cancel_kind_script(&self) -> Option<String> {
        let mut guard = self.state.cancel_kind.lock().unwrap();
        let (task_id, phase) = guard.as_mut()?;
        let sse = match *phase {
            0 => crate::common::tool_use_sse(
                20,
                "call-cancel-skill",
                "skill",
                &serde_json::json!({"name": "aios-tasks"}).to_string(),
            ),
            1 => {
                let args = serde_json::json!({
                    "title": "取消任务图",
                    "brief": "确认后受影响的工作停下，交过的结果留着。",
                    "options": [{
                        "id": "confirm",
                        "action": "cancel_tasks",
                        "label": "取消",
                        "details": {"task_ids": [task_id]}
                    }]
                })
                .to_string();
                crate::common::tool_use_sse(21, "call-cancel-card", "propose_action", &args)
            }
            _ => crate::common::text_sse("取消卡已经放好了。"),
        };
        *phase += 1;
        Some(sse)
    }

    pub(super) fn set_thin_delay(&self, delay: Duration) {
        *self.state.thin_delay.lock().unwrap() = Some(delay);
    }

    pub(super) fn clear_thin_delay(&self) {
        *self.state.thin_delay.lock().unwrap() = None;
    }

    pub(super) fn push_kind(&self, body: impl Into<String>) {
        self.state.kind.lock().unwrap().push_back(body.into());
    }

    pub(super) fn push_thin_error(&self, status: u16, retry_after: Option<&str>) {
        self.state
            .thin_errors
            .lock()
            .unwrap()
            .push_back((status, retry_after.map(str::to_owned)));
    }

    pub(super) fn push_thin(&self, body: impl Into<String>) {
        self.state.thin.lock().unwrap().push_back(body.into());
    }

    /// 只给这个任务的 ThinAgent 排回复（按 assignment 里的 task_id 分）。
    pub(super) fn push_thin_for(&self, task_id: &str, body: impl Into<String>) {
        self.state
            .thin_by_task
            .lock()
            .unwrap()
            .entry(task_id.to_owned())
            .or_default()
            .push_back(body.into());
    }

    /// 按标题排 ThinAgent 回复；受理前就能排，第一个请求不会落空。
    pub(super) fn push_thin_for_title(&self, title: &str, body: impl Into<String>) {
        self.state
            .thin_by_title
            .lock()
            .unwrap()
            .entry(title.to_owned())
            .or_default()
            .push_back(body.into());
    }

    pub(super) fn take_thin_script(&self, body: &str) -> Option<String> {
        let (task_id, title) = assignment_identity(body)?;
        if let Some(script) = self
            .state
            .thin_by_task
            .lock()
            .unwrap()
            .get_mut(&task_id)
            .and_then(VecDeque::pop_front)
        {
            return Some(script);
        }
        self.state
            .thin_by_title
            .lock()
            .unwrap()
            .get_mut(&title)
            .and_then(VecDeque::pop_front)
    }

    pub(super) fn bodies(&self, thin: bool) -> Vec<String> {
        self.state
            .bodies
            .lock()
            .unwrap()
            .iter()
            .filter(|(is_thin, _)| *is_thin == thin)
            .map(|(_, body)| body.clone())
            .collect()
    }
}

impl Respond for Router {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body = String::from_utf8_lossy(&request.body).to_string();
        let thin =
            !body.contains("\"name\":\"task_accept\"") && body.contains("\"name\":\"task_report\"");
        self.state.bodies.lock().unwrap().push((thin, body.clone()));
        // 等 mock 请求的测试不按时间轮询：请求到达也叫醒等待者重查。
        service::test_wake::poke();
        // 多任务同时跑：先按 assignment 的 task_id、再按标题取这个任务的脚本；没有就落到公共队列。
        if thin
            && let Some((status, retry_after)) = self.state.thin_errors.lock().unwrap().pop_front()
        {
            let mut template = ResponseTemplate::new(status).set_body_json(serde_json::json!({
                "error": {"type": "rate_limit_error", "message": "用量上限"}
            }));
            if let Some(retry_after) = retry_after {
                template = template.insert_header("retry-after", retry_after);
            }
            return template;
        }
        let per_task = if thin {
            self.take_thin_script(&body)
        } else {
            None
        };
        if !thin && let Some(sse) = self.take_update_kind_script(&body) {
            return ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse);
        }
        if !thin && let Some(sse) = self.take_cancel_kind_script() {
            return ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse);
        }
        // 任务图的动态 Kind 轮：图 id 在 task_graph_propose 的工具结果里，静态回放拿不到。
        if !thin
            && let Some(step) = {
                let mut phase = self.state.graph_kind.lock().unwrap();
                let step = phase.take();
                if let Some(step) = step {
                    *phase = Some(step + 1);
                }
                step
            }
        {
            let sse = match step {
                0 => crate::common::tool_use_sse(
                    0,
                    "call-graph-skill",
                    "skill",
                    &serde_json::json!({"name": "aios-tasks"}).to_string(),
                ),
                1 => {
                    let graph = serde_json::json!({
                        "title": "查行数再写结果",
                        "quote": "先查",
                        "requirement": "先查 notes.md 有几行，再把行数写进 other.txt",
                        "dod": "other.txt 里写着行数",
                        "subtasks": [
                            {"title": "先查行数", "requirement": "查 notes.md 有几行", "dod": "给出行数"},
                            {"title": "再写结果", "requirement": "把行数写进 other.txt", "dod": "other.txt 里是行数", "after": [0]}
                        ]
                    })
                    .to_string();
                    crate::common::tool_use_sse(
                        1,
                        "call-graph-propose",
                        "task_graph_propose",
                        &graph,
                    )
                }
                2 => {
                    let root = graph_root_id(&body).expect("请求里要有「已建任务图 <id>」");
                    let args = serde_json::json!({
                        "title": "任务图",
                        "brief": "两步按先后顺序跑；确认后第一项开跑，第二项等第一项的结果。",
                        "options": [{
                            "id": "confirm",
                            "action": "start_task_graph",
                            "label": "确认并开跑",
                            "details": {"task_id": root}
                        }]
                    })
                    .to_string();
                    crate::common::tool_use_sse(2, "call-graph-card", "propose_action", &args)
                }
                3 => {
                    let root = graph_root_id(&body).expect("请求里要有「已建任务图 <id>」");
                    let args = serde_json::json!({"task_id": root}).to_string();
                    crate::common::tool_use_sse(3, "call-graph-status", "task_status", &args)
                }
                _ => crate::common::text_sse("任务图已确认。"),
            };
            return ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse);
        }
        // 里程碑门的动态 Kind 轮。
        if !thin
            && let Some(step) = {
                let mut phase = self.state.gate_kind.lock().unwrap();
                let step = phase.take();
                if let Some(step) = step {
                    *phase = Some(step + 1);
                }
                step
            }
        {
            let sse = match step {
                0 => crate::common::tool_use_sse(
                    0,
                    "call-gate-skill",
                    "skill",
                    &serde_json::json!({"name": "aios-tasks"}).to_string(),
                ),
                1 => {
                    let graph = serde_json::json!({
                        "title": "查行数再写结果",
                        "quote": "先查",
                        "requirement": "先查 notes.md 有几行，改完找个独立的核查看一眼，我来拍板，过了再写结果",
                        "dod": "核查通过了再写结果",
                        "subtasks": [
                            {"title": "先查行数", "requirement": "查 notes.md 有几行", "dod": "给出行数"},
                            {"title": "独立核查", "requirement": "独立核查行数结果", "dod": "给出核查发现", "milestone": true, "after": [0]},
                            {"title": "再写结果", "requirement": "把行数写进 other.txt", "dod": "other.txt 里是行数", "after": [0]}
                        ]
                    })
                    .to_string();
                    crate::common::tool_use_sse(
                        1,
                        "call-gate-propose",
                        "task_graph_propose",
                        &graph,
                    )
                }
                2 => {
                    let root = graph_root_id(&body).expect("请求里要有「已建任务图 <id>」");
                    let args = serde_json::json!({
                        "title": "任务图",
                        "brief": "三步：先查、独立核查、核查通过后再写；核查结果由用户在卡上判。",
                        "options": [{
                            "id": "confirm",
                            "action": "start_task_graph",
                            "label": "确认并开跑",
                            "details": {"task_id": root}
                        }]
                    })
                    .to_string();
                    crate::common::tool_use_sse(2, "call-gate-card", "propose_action", &args)
                }
                _ => crate::common::text_sse("收到。"),
            };
            return ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse);
        }
        // 只提图不上卡（NoCard）。
        if !thin
            && let Some(step) = {
                let mut phase = self.state.nocard_kind.lock().unwrap();
                let step = phase.take();
                if let Some(step) = step {
                    *phase = Some(step + 1);
                }
                step
            }
        {
            let sse = match step {
                0 => crate::common::tool_use_sse(
                    0,
                    "call-nocard-skill",
                    "skill",
                    &serde_json::json!({"name": "aios-tasks"}).to_string(),
                ),
                1 => {
                    let graph = serde_json::json!({
                        "title": "第一张图",
                        "quote": "先查",
                        "requirement": "先查行数再写结果",
                        "dod": "结果写好了",
                        "subtasks": [
                            {"title": "先查行数", "requirement": "查行数", "dod": "给出行数"},
                            {"title": "再写结果", "requirement": "写结果", "dod": "写好了", "after": [0]}
                        ]
                    })
                    .to_string();
                    crate::common::tool_use_sse(
                        1,
                        "call-nocard-propose",
                        "task_graph_propose",
                        &graph,
                    )
                }
                _ => crate::common::text_sse("先这样。"),
            };
            return ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse);
        }
        // 两轮各提一张图一张卡（第一张被第二张替换取消）。
        if !thin
            && let Some(step) = {
                let mut phase = self.state.two_graph_kind.lock().unwrap();
                let step = phase.take();
                if let Some(step) = step {
                    *phase = Some(step + 1);
                }
                step
            }
        {
            let sse = match step {
                0 => crate::common::tool_use_sse(
                    0,
                    "call-two-skill",
                    "skill",
                    &serde_json::json!({"name": "aios-tasks"}).to_string(),
                ),
                1 => {
                    let graph = serde_json::json!({
                        "title": "第一张图",
                        "quote": "先查",
                        "requirement": "先查行数再写结果",
                        "dod": "结果写好了",
                        "subtasks": [
                            {"title": "先查行数", "requirement": "查行数", "dod": "给出行数"},
                            {"title": "再写结果", "requirement": "写结果", "dod": "写好了", "after": [0]}
                        ]
                    })
                    .to_string();
                    crate::common::tool_use_sse(
                        1,
                        "call-two-propose-1",
                        "task_graph_propose",
                        &graph,
                    )
                }
                2 => {
                    let root = graph_root_id(&body).expect("第一张图 id");
                    let args = serde_json::json!({
                        "title": "第一张卡",
                        "brief": "第一张图的确认卡。",
                        "options": [{
                            "id": "confirm",
                            "action": "start_task_graph",
                            "label": "确认并开跑",
                            "details": {"task_id": root}
                        }]
                    })
                    .to_string();
                    crate::common::tool_use_sse(2, "call-two-card-1", "propose_action", &args)
                }
                // 第一轮只出一张卡就收尾；第二张图和卡留到下一轮（同轮只许一张卡）。
                3 => crate::common::text_sse("先这样。"),
                10 => crate::common::tool_use_sse(
                    10,
                    "call-two-skill-2",
                    "skill",
                    &serde_json::json!({"name": "aios-tasks"}).to_string(),
                ),
                11 => {
                    let graph = serde_json::json!({
                        "title": "第二张图",
                        "quote": "先查",
                        "requirement": "先查行数再写结果（第二版）",
                        "dod": "结果写好了",
                        "subtasks": [
                            {"title": "先查行数", "requirement": "查行数", "dod": "给出行数"},
                            {"title": "再写结果", "requirement": "写结果", "dod": "写好了", "after": [0]}
                        ]
                    })
                    .to_string();
                    crate::common::tool_use_sse(
                        11,
                        "call-two-propose-2",
                        "task_graph_propose",
                        &graph,
                    )
                }
                12 => {
                    let root = graph_root_id_last(&body).expect("第二张图 id");
                    let args = serde_json::json!({
                        "title": "第二张卡",
                        "brief": "第二张图的确认卡。",
                        "options": [{
                            "id": "confirm",
                            "action": "start_task_graph",
                            "label": "确认并开跑",
                            "details": {"task_id": root}
                        }]
                    })
                    .to_string();
                    crate::common::tool_use_sse(12, "call-two-card-2", "propose_action", &args)
                }
                4 => {
                    let root = graph_root_id_last(&body).expect("第二张图 id");
                    let args = serde_json::json!({
                        "title": "第二张卡",
                        "brief": "第二张图的确认卡。",
                        "options": [{
                            "id": "confirm",
                            "action": "start_task_graph",
                            "label": "确认并开跑",
                            "details": {"task_id": root}
                        }]
                    })
                    .to_string();
                    crate::common::tool_use_sse(4, "call-two-card-2", "propose_action", &args)
                }
                _ => crate::common::text_sse("收到。"),
            };
            return ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse);
        }
        let sse = match per_task {
            Some(sse) => sse,
            None => {
                let queue = if thin {
                    &self.state.thin
                } else {
                    &self.state.kind
                };
                let Some(sse) = queue.lock().unwrap().pop_front() else {
                    self.state
                        .unexpected
                        .lock()
                        .unwrap()
                        .push((thin, body.chars().take(400).collect()));
                    return ResponseTemplate::new(500);
                };
                sse
            }
        };
        let template = ResponseTemplate::new(200)
            .insert_header("content-type", "text/event-stream")
            .set_body_string(sse);
        match (thin, *self.state.thin_delay.lock().unwrap()) {
            (true, Some(delay)) => template.set_delay(delay),
            _ => template,
        }
    }
}

pub(super) async fn mount(server: &MockServer, router: &Router) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(router.clone())
        .mount(server)
        .await;
}

/// 用真实 Kind 会话走 bundled guide → aios_query(work) → 收尾，返回工具结果的正文与
/// is_error。调用前测试要保证原 Kind 轮已经空闲；否则这次发送会排在既有轮后面。
pub(super) async fn kind_work_tool_result(
    host: &RootHost,
    data: &Path,
    router: &Router,
) -> (String, Option<bool>) {
    kind_work_tool_result_with_request(host, data, router, "kind-work-pause").await
}

pub(super) async fn kind_work_tool_result_with_request(
    host: &RootHost,
    data: &Path,
    router: &Router,
    request_id: &str,
) -> (String, Option<bool>) {
    let before_kind = crate::common::wait_turns(host, data, 2).await;
    let turns_before = before_kind
        .iter()
        .filter(|event| matches!(event.kind, session::EventKind::TurnEnd { .. }))
        .count();
    router.push_kind(crate::common::tool_use_sse(
        10,
        "call-work-skill",
        "skill",
        &serde_json::json!({"name": "aios-guide"}).to_string(),
    ));
    router.push_kind(crate::common::tool_use_sse(
        11,
        "call-work-query",
        "aios_query",
        &serde_json::json!({"topic": "work"}).to_string(),
    ));
    router.push_kind(crate::common::text_sse("看过了"));
    host.dispatch(Call::Send(send(host, request_id, "看一下工作页的暂停")))
        .await
        .expect("发送 Kind 查询");
    let kind_events = crate::common::wait_turns(host, data, turns_before + 1).await;
    assert_eq!(
        last_turn_end(&kind_events),
        Some(session::TurnEndReason::Completed),
        "这次 Kind 查询要正常收尾"
    );
    let call_name = kind_events.iter().find_map(|event| match &event.kind {
        session::EventKind::ToolCall { call_id, name, .. } if call_id == "call-work-query" => {
            Some(name.as_str())
        }
        _ => None,
    });
    assert_eq!(call_name, Some("aios_query"), "本轮必须真的调用 aios_query");
    tool_result(&kind_events, "call-work-query")
}

/// 成功路径：真实 Kind 的 aios_query(work) 必须返回 JSON 工作快照。
pub(super) async fn kind_work_snapshot(host: &RootHost, data: &Path, router: &Router) -> Value {
    kind_work_snapshot_with_request(host, data, router, "kind-work-pause").await
}

pub(super) async fn kind_work_snapshot_with_request(
    host: &RootHost,
    data: &Path,
    router: &Router,
    request_id: &str,
) -> Value {
    let (content, is_error) =
        kind_work_tool_result_with_request(host, data, router, request_id).await;
    assert_ne!(
        is_error,
        Some(true),
        "aios_query(work) 要真实成功：{content}"
    );
    serde_json::from_str(&content).expect("Kind 工作是 JSON")
}

pub(super) async fn open_host(server: &MockServer, data: &Path, cwd: &Path) -> RootHost {
    open_host_with(server, data, cwd, |_| {}).await
}

pub(super) async fn open_host_with(
    server: &MockServer,
    data: &Path,
    cwd: &Path,
    configure: impl FnOnce(&mut service::RootSessionOptions),
) -> RootHost {
    let mut options = crate::common::options(data);
    options.cwd = cwd.to_path_buf();
    options.model.base_url = server.uri();
    options.config = AgentConfig {
        instruction_roots: vec![data.join("agents-home")],
        skill_roots: vec![data.join("skills-home")],
        ..AgentConfig::default()
    };
    configure(&mut options);
    let host = RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await;
    host
}

/// 本机 APFS 允许的最大文件尺寸（2^55-1；2^55 起 ftruncate 就报 EFBIG）。把会话日志
/// 撑到这里，下一次 O_APPEND 写就是真 EFBIG；store 自己的回滚（set_len(prior)）把长度
/// 缩回去。注入方式和可行性的测量见这个任务的 evidence/precheck-*.md。
const MAX_LOG_BYTES: u64 = (1 << 55) - 1;

/// 会话日志写失败注入点：这个事件落盘之后，下一次真实写失败。
#[derive(Clone, Copy)]
pub(super) enum LogFailAfter {
    /// 摘要落盘之后：替换写失败（收尾补记一条带 error 的 end）。
    Summary,
    /// 替换（checkpoint）落盘之后：end 写失败（这条事务没有 end）。
    Replace,
}

/// 真装配里的写失败注入：产品已有的「追加之后」钩子（RootSessionOptions.append_hook_factory
/// → AgentOpenOptions.append_hook_factory），在目标事件落盘后把这条会话日志撑到文件系统
/// 上限。一次性；不改产品、不假 LoopAccess、不手造 events。
pub(super) fn fail_append_after(
    target: LogFailAfter,
    data_dir: &Path,
) -> session::AppendHookFactory {
    let data_dir = data_dir.to_path_buf();
    Arc::new(move |id: &session::SessionId| {
        let path = data_dir.join("sessions").join(format!("{id}.jsonl"));
        let fired = Arc::new(AtomicBool::new(false));
        Arc::new(move |events: &[session::Event]| {
            if fired.load(Ordering::SeqCst) {
                return;
            }
            let hit = events.iter().any(|event| match target {
                LogFailAfter::Summary => {
                    matches!(&event.kind, session::EventKind::CompactionSummary { .. })
                }
                LogFailAfter::Replace => {
                    matches!(&event.kind, session::EventKind::UserMessage { .. })
                        && matches!(&event.surface_op, Some(session::SurfaceOp::Replace { .. }))
                }
            });
            if !hit {
                return;
            }
            fired.store(true, Ordering::SeqCst);
            if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&path) {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "注入故意不处理 set_len 失败：真失败时测试在断言处红，不会静默"
                )]
                let _ = file.set_len(MAX_LOG_BYTES);
            }
        })
    })
}

pub(super) fn send(_host: &RootHost, request_id: &str, text: &str) -> SendRequest {
    SendRequest {
        request_id: request_id.to_owned(),
        content: text.to_owned(),
        delivery: DeliveryMode::FollowUp,
        pastes: Vec::new(),
        attachments: Vec::new(),
        object_refs: Vec::new(),
        quotes: Vec::new(),
        canvas: None,
        result_card: None,
        result_cards: Vec::new(),
        canvases: Vec::new(),
        source: None,
    }
}

/// 卡片测试的宿主：动作登记表走产品装配（set_paused、resume_task 属于 aios-tasks）。
pub(super) async fn open_actions_host(server: &MockServer, data: &Path, cwd: &Path) -> RootHost {
    open_host_with(server, data, cwd, |options| {
        options.actions = Arc::new(service::ActionRegistry::settings(
            data.to_path_buf(),
            options.identity.clone(),
        ));
    })
    .await
}

/// 起一个假模型服务和两个临时目录：重启测试的起点。
pub(super) async fn restart_setup() -> (MockServer, Router, tempfile::TempDir, tempfile::TempDir) {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    (
        server,
        router,
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    )
}

/// 重开一次根宿主：模拟进程退出后根会话写锁还要一点时间才放开。
///
/// 写锁没放开时 `RootHost::open` 报 Busy，那次启动按设计不扫描；重开直到接管成功，
/// 才算一次真正的启动。
pub(super) async fn reopen_actions_host(server: &MockServer, data: &Path, cwd: &Path) -> RootHost {
    for _ in 0..250 {
        let host = open_actions_host(server, data, cwd).await;
        if matches!(host.info().root, service::RootState::Ok) {
            return host;
        }
        drop(host);
        // 旧宿主的写锁在 Drop 后由运行时释放；让出一次调度再试，不睡固定时长。
        tokio::task::yield_now().await;
    }
    panic!("根会话写锁一直没放开");
}

/// 放开效果泵，等每个任务都开好会话、还没交结果，然后「杀掉服务」（drop 宿主）。
///
/// ThinAgent 的回复压后 10 秒：进程停掉前不会合成 waiting，Attempt 以「在跑没报」留在库里。
pub(super) async fn crash_while_running(
    router: &Router,
    data: &Path,
    host: RootHost,
    tasks: &[Task],
) {
    for task in tasks {
        router.push_thin_for_title(&task.title, crate::common::text_sse("还在做"));
    }
    router.set_thin_delay(Duration::from_secs(10));
    host.task_runtime().expect("runtime").set_pump_paused(false);
    let store = tasks_store(data);
    wait_until("任务都在跑", || {
        tasks.iter().all(|task| {
            store
                .task(&task.id)
                .ok()
                .flatten()
                .and_then(|task| task.latest_attempt().cloned())
                .is_some_and(|attempt| attempt.conversation.is_some() && attempt.ended_at.is_none())
        })
    })
    .await;
    // 模拟进程退出：会话写锁要真的放开，重启后的接续才开得出原会话。
    host.task_runtime().expect("runtime").crash();
    drop(host);
}

/// 让外部命令把 pid 写进 FIFO：读到数据是启动完成的信号，不按间隔查文件。
pub(super) fn make_fifo(path: &Path) {
    let status = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("起 mkfifo");
    assert!(status.success(), "mkfifo 应成功：{status:?}");
}

pub(super) async fn read_fifo_i32(path: &Path) -> i32 {
    let path = path.to_path_buf();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut raw = String::new();
        let opened = std::fs::File::open(&path)
            .and_then(|mut file| std::io::Read::read_to_string(&mut file, &mut raw));
        let value = match opened {
            Ok(_) => raw.trim().parse::<i32>().ok(),
            Err(_) => None,
        };
        tx.send(value).unwrap_or(());
    });
    tokio::time::timeout(Duration::from_secs(30), rx)
        .await
        .expect("等不到命令 pid：FIFO 没有写入")
        .expect("FIFO 读取线程消失")
        .filter(|value| *value > 0)
        .expect("命令 pid 读不出来")
}

pub(super) fn kill_group(pid: i32) {
    drop(
        std::process::Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .status(),
    );
}

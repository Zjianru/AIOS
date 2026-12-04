//! 确认卡：提议、核对、执行、回执，以及下一次请求前的状态通知。
//!
//! 卡片和具体动作无关：这里有一个只在测试里登记的假动作，产品的换模型动作单独测。

use serde_json::{Value, json};
use service::{
    ActionEnv, ActionFuture, ActionKind, ActionOutcome, ActionRegistry, Call, CardActRequest,
    CardFact, CardVerb, DeliveryMode, RootHost, SendRequest,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::tempdir;

use crate::common::{self, read_root_events, text_sse, tool_use_sse, wait_turns};
use crate::scripted_sse::{ScriptedSseServer, SseScript};

/// 接受时工具结果照抄的原文。
const CARD_RESULT: &str = "Card shown below your answer. Do not restate it. Invite the user to confirm or dismiss the card.";

/// 只在测试里登记的一个动作：details 只有 choice，事实带当前状态，执行会记下选了哪个。
struct FakeAction {
    name: String,
    skill: String,
    state: Mutex<String>,
    describe_error: Mutex<Option<String>>,
    act_error: Mutex<Option<String>>,
    /// 只给并发用例：执行前停一下，把「两个请求同时读到没有决定」的窗口拉大。
    act_delay: Mutex<Option<Duration>>,
    acts: AtomicUsize,
    choices: Mutex<Vec<String>>,
}

impl FakeAction {
    fn new() -> Self {
        Self {
            name: "fake_choice".to_owned(),
            skill: "aios-settings".to_owned(),
            state: Mutex::new("旧状态".to_owned()),
            describe_error: Mutex::new(None),
            act_error: Mutex::new(None),
            act_delay: Mutex::new(None),
            acts: AtomicUsize::new(0),
            choices: Mutex::new(Vec::new()),
        }
    }

    fn acts(&self) -> usize {
        self.acts.load(Ordering::SeqCst)
    }

    fn choices(&self) -> Vec<String> {
        self.choices.lock().expect("选择记录锁").clone()
    }
}

impl ActionKind for FakeAction {
    fn name(&self) -> &str {
        &self.name
    }

    fn skill(&self) -> &str {
        &self.skill
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let object = raw
            .as_object()
            .ok_or_else(|| "details 必须是 JSON 对象".to_owned())?;
        let choice = object
            .get("choice")
            .and_then(Value::as_str)
            .filter(|choice| !choice.is_empty())
            .ok_or_else(|| "details.choice 必须是非空字符串".to_owned())?;
        Ok(json!({ "choice": choice }))
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        if let Some(reason) = self.describe_error.lock().expect("describe 错误锁").clone() {
            return Err(reason);
        }
        let choice = details
            .get("choice")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let state = self.state.lock().expect("假动作状态锁").clone();
        Ok(vec![CardFact {
            name: "选项".to_owned(),
            value: format!("{choice}（{state}）"),
        }])
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        _host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            if let Some(reason) = self.act_error.lock().expect("act 错误锁").clone() {
                return Err(reason);
            }
            let delay = *self.act_delay.lock().expect("act 延迟锁");
            if let Some(delay) = delay {
                tokio::time::sleep(delay).await;
            }
            let choice = details
                .get("choice")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            self.acts.fetch_add(1, Ordering::SeqCst);
            self.choices
                .lock()
                .expect("选择记录锁")
                .push(choice.clone());
            Ok(ActionOutcome {
                summary: format!("执行了 {choice}"),
                data: json!({ "choice": choice }),
            })
        })
    }
}

struct Scenario {
    host: RootHost,
    data_dir: std::path::PathBuf,
    _server: ScriptedSseServer,
    _dir: tempfile::TempDir,
}

impl Scenario {
    fn host(&self) -> &RootHost {
        &self.host
    }
}

fn registry(fake: &Arc<FakeAction>) -> Arc<ActionRegistry> {
    let mut registry = ActionRegistry::empty();
    registry.register(fake.clone());
    Arc::new(registry)
}

async fn scenario(scripts: Vec<SseScript>, actions: Arc<ActionRegistry>) -> Scenario {
    let dir = tempdir().expect("临时目录");
    let data_dir = dir.path().to_path_buf();
    let server = ScriptedSseServer::start(scripts);
    let mut options = common::options(&data_dir);
    options.model.base_url = server.base_url();
    options.config.instruction_roots = vec![data_dir.join("agents-home")];
    options.config.skill_roots = vec![data_dir.join("skills-home")];
    options.actions = actions;
    let host = common::open(options).await;
    Scenario {
        host,
        data_dir,
        _server: server,
        _dir: dir,
    }
}

/// 设置域测试共用的连接：一个 deepseek 连接，可选模型来自目录。
fn seed_settings_connection(data_dir: &std::path::Path) -> std::path::PathBuf {
    let identity = data_dir.join("identity.txt");
    let keyring = credentials::Keyring::open(data_dir, Some(&identity)).expect("Keyring");
    keyring
        .save_connection(credentials::NewConnection {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: "http://127.0.0.1:1".to_owned(),
            api_key: "test-key".to_owned(),
            preset: Some("deepseek".to_owned()),
            // 跟着厂商走：可选模型来自目录。
            models: Some(Vec::new()),
            auth_header: None,
        })
        .expect("保存连接");
    identity
}

/// 设置域的产品装配：数据目录、连接和动作登记表都用生产入口。
async fn settings_scenario(scripts: Vec<SseScript>) -> Scenario {
    let dir = tempdir().expect("临时目录");
    let data_dir = dir.path().to_path_buf();
    let identity = seed_settings_connection(&data_dir);
    let server = ScriptedSseServer::start(scripts);
    let mut options = common::options(&data_dir);
    options.model.base_url = server.base_url();
    options.config.instruction_roots = vec![data_dir.join("agents-home")];
    options.config.skill_roots = vec![data_dir.join("skills-home")];
    options.identity = Some(identity.clone());
    options.actions = Arc::new(ActionRegistry::settings(data_dir.clone(), Some(identity)));
    let host = common::open(options).await;
    Scenario {
        host,
        data_dir,
        _server: server,
        _dir: dir,
    }
}

fn settings_action(data_dir: &std::path::Path, name: &str) -> Arc<dyn ActionKind> {
    ActionRegistry::settings(data_dir.to_path_buf(), Some(data_dir.join("identity.txt")))
        .get(name)
        .expect("动作已登记")
        .clone()
}

fn action_env<'a>(data_dir: &'a std::path::Path, identity: &'a std::path::Path) -> ActionEnv<'a> {
    ActionEnv {
        data_dir,
        identity: Some(identity),
        events: &[],
        conversation: None,
    }
}

async fn send(host: &RootHost, text: &str, serial: u32) {
    let response = host
        .dispatch(Call::Send(SendRequest {
            request_id: format!("req-{serial}"),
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
        }))
        .await
        .expect("send");
    let value = serde_json::to_value(response).expect("send json");
    assert_eq!(value["accepted"], true, "发送没有被受理：{value}");
}

fn skill_script() -> SseScript {
    SseScript {
        frames: tool_use_sse(0, "call_skill", "skill", r#"{"name":"aios-settings"}"#),
        hold: false,
    }
}

fn tool_script(index: usize, call_id: &str, name: &str, arguments: &str) -> SseScript {
    SseScript {
        frames: tool_use_sse(index, call_id, name, arguments),
        hold: false,
    }
}

fn answer_script(text: &str) -> SseScript {
    SseScript {
        frames: text_sse(text),
        hold: false,
    }
}

fn message_text(message: &model::Message) -> String {
    message
        .content
        .iter()
        .filter_map(|block| match block {
            model::ContentBlock::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// 按工具名取结果（call id 先对名字）。
fn tool_result(events: &[session::Event], name: &str) -> Option<session::Event> {
    let mut names = std::collections::BTreeMap::new();
    for event in events {
        if let session::EventKind::ToolCall { call_id, name, .. } = &event.kind {
            names.insert(call_id.clone(), name.clone());
        }
    }
    events
        .iter()
        .rev()
        .find(|event| {
            let session::EventKind::ToolResult { message, .. } = &event.kind else {
                return false;
            };
            message
                .tool_call_id
                .as_deref()
                .and_then(|id| names.get(id))
                .is_some_and(|tool| tool == name)
        })
        .cloned()
}

fn card_meta(events: &[session::Event]) -> Value {
    let result = tool_result(events, "propose_action").expect("提议工具结果");
    let session::EventKind::ToolResult { meta, .. } = &result.kind else {
        panic!("不是 tool/result");
    };
    meta.as_ref().expect("提议结果带 meta")["card"].clone()
}

fn card_decisions(events: &[session::Event]) -> Vec<session::CardDecision> {
    events
        .iter()
        .filter_map(|event| session::CardDecision::from_event(&event.kind))
        .collect()
}

fn notice_count(events: &[session::Event]) -> usize {
    const PREAMBLE: &str = "Latest status of action cards from user actions and background work. These are status facts, not a request to start or retry work. Use these receipts instead of the earlier proposal when describing progress.";
    events
        .iter()
        .filter(|event| {
            let session::EventKind::SystemMessage { message, .. } = &event.kind else {
                return false;
            };
            message_text(message).starts_with(PREAMBLE)
        })
        .count()
}

fn request_tools(body: &[u8]) -> Vec<String> {
    let value: Value = serde_json::from_slice(body).expect("请求体 JSON");
    value["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn options_json(choices: &[(&str, &str)]) -> String {
    let options: Vec<Value> = choices
        .iter()
        .map(|(id, choice)| {
            json!({
                "id": id,
                "action": "fake_choice",
                "label": format!("选 {choice}"),
                "description": format!("把状态改成 {choice}"),
                "details": { "choice": choice },
            })
        })
        .collect();
    json!({
        "title": "选一个",
        "brief": "选了才会改。",
        "options": options,
    })
    .to_string()
}

fn mask_options_json(action: &str) -> String {
    json!({
        "title": "屏蔽还是解除",
        "brief": "点了才改，设置页里看得到。",
        "options": [{
            "id": "one",
            "action": action,
            "label": "DeepSeek V4 Pro",
            "description": "只动这一个模型的屏蔽状态",
            "details": { "connection": "deepseek", "model": "deepseek-v4-pro" },
        }],
    })
    .to_string()
}

/// 三个选项：确认后只执行选中的那个；接受时的工具结果照抄原文。
#[tokio::test]
async fn three_options_confirm_only_the_chosen_one() {
    let fake = Arc::new(FakeAction::new());
    let scenario = scenario(
        vec![
            skill_script(),
            tool_script(
                1,
                "call_card",
                "propose_action",
                &options_json(&[("a", "甲"), ("b", "乙"), ("c", "丙")]),
            ),
            answer_script("选一个告诉我。"),
        ],
        registry(&fake),
    )
    .await;
    send(scenario.host(), "帮我换一个", 1).await;
    let events = wait_turns(scenario.host(), &scenario.data_dir, 1).await;

    // 工具只在本轮加载 skill 以后出现：第一次请求没有它，第二次有。
    let bodies = scenario._server.request_bodies();
    assert!(
        !request_tools(&bodies[0])
            .iter()
            .any(|name| name == "propose_action")
    );
    assert!(
        request_tools(&bodies[1])
            .iter()
            .any(|name| name == "propose_action")
    );

    let result = tool_result(&events, "propose_action").expect("提议工具结果");
    let session::EventKind::ToolResult { message, .. } = &result.kind else {
        panic!("不是 tool/result");
    };
    assert_ne!(message.is_error, Some(true), "提议应该被接受");
    assert_eq!(message_text(message), CARD_RESULT, "接受时工具结果照抄原文");

    let card = card_meta(&events);
    assert_eq!(card["title"], "选一个");
    assert_eq!(card["options"].as_array().expect("选项数组").len(), 3);

    let response = scenario
        .host()
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call_card".to_owned(),
            verb: CardVerb::Confirm,
            option: Some("b".to_owned()),

            note: None,
            report_id: None,
        }))
        .await
        .expect("确认卡");
    let value = serde_json::to_value(response).expect("确认卡 json");
    assert_eq!(value["decision"]["phase"], "confirmed");
    assert_eq!(fake.acts(), 1, "只执行选中的那一项");
    assert_eq!(fake.choices(), vec!["乙".to_owned()]);

    let events = read_root_events(&scenario.data_dir);
    let decisions = card_decisions(&events);
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].phase, session::CardDecisionPhase::Confirmed);
    assert_eq!(decisions[0].option.as_deref(), Some("b"));
    assert_eq!(decisions[0].action.as_deref(), Some("fake_choice"));

    // 重复点击不再执行。
    scenario
        .host()
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call_card".to_owned(),
            verb: CardVerb::Confirm,
            option: Some("b".to_owned()),

            note: None,
            report_id: None,
        }))
        .await
        .expect("第二次确认卡");
    assert_eq!(fake.acts(), 1);
    assert_eq!(
        card_decisions(&read_root_events(&scenario.data_dir)).len(),
        1
    );
}

/// 同一张卡的两个确认并发到达：只执行一次，两边都拿到同一条回执。
#[tokio::test]
async fn concurrent_confirm_on_the_same_card_acts_once() {
    let fake = Arc::new(FakeAction::new());
    *fake.act_delay.lock().expect("act 延迟锁") = Some(Duration::from_millis(100));
    let scenario = scenario(
        vec![
            skill_script(),
            tool_script(
                1,
                "call_card",
                "propose_action",
                &options_json(&[("a", "甲")]),
            ),
            answer_script("选一个。"),
        ],
        registry(&fake),
    )
    .await;
    send(scenario.host(), "改一下", 1).await;
    wait_turns(scenario.host(), &scenario.data_dir, 1).await;

    let request = || CardActRequest {
        call_id: "call_card".to_owned(),
        verb: CardVerb::Confirm,
        option: Some("a".to_owned()),

        note: None,
        report_id: None,
    };
    let (first, second) = tokio::join!(
        scenario.host().dispatch(Call::CardAct(request())),
        scenario.host().dispatch(Call::CardAct(request())),
    );
    for response in [first.expect("第一个确认"), second.expect("第二个确认")] {
        let value = serde_json::to_value(response).expect("确认卡 json");
        assert_eq!(value["decision"]["phase"], "confirmed", "两边都拿到回执");
        assert_eq!(value["decision"]["option"], "a");
    }
    assert_eq!(fake.acts(), 1, "并发确认只执行一次");
    assert_eq!(fake.choices(), vec!["甲".to_owned()]);
    let decisions = card_decisions(&read_root_events(&scenario.data_dir));
    assert_eq!(decisions.len(), 1, "日志里只有一条决定");
}

/// 六种拒绝：没加载对应 skill、同一轮第二次、动作没登记、details 不合法、
/// 选项 id 重复、describe 失败。
#[tokio::test]
async fn refuses_when_the_skill_was_not_loaded_this_turn() {
    let fake = Arc::new(FakeAction::new());
    let scenario = scenario(
        vec![
            skill_script(),
            answer_script("记住了。"),
            tool_script(
                1,
                "call_card",
                "propose_action",
                &options_json(&[("a", "甲")]),
            ),
            answer_script("这次不提议。"),
        ],
        registry(&fake),
    )
    .await;
    send(scenario.host(), "加载设置 skill", 1).await;
    wait_turns(scenario.host(), &scenario.data_dir, 1).await;
    send(scenario.host(), "不用加载，直接提议", 2).await;
    let events = wait_turns(scenario.host(), &scenario.data_dir, 2).await;
    let result = tool_result(&events, "propose_action").expect("提议工具结果");
    let session::EventKind::ToolResult { message, .. } = &result.kind else {
        panic!("不是 tool/result");
    };
    assert_eq!(message.is_error, Some(true));
    assert!(message_text(message).contains("Load skill aios-settings first"));
}

#[tokio::test]
async fn refuses_a_second_card_in_the_same_turn() {
    let fake = Arc::new(FakeAction::new());
    let scenario = scenario(
        vec![
            skill_script(),
            tool_script(
                1,
                "call_card",
                "propose_action",
                &options_json(&[("a", "甲")]),
            ),
            tool_script(
                2,
                "call_card_2",
                "propose_action",
                &options_json(&[("b", "乙")]),
            ),
            answer_script("一张卡。"),
        ],
        registry(&fake),
    )
    .await;
    send(scenario.host(), "出卡", 1).await;
    let events = wait_turns(scenario.host(), &scenario.data_dir, 1).await;
    let mut results = Vec::new();
    for event in &events {
        if let session::EventKind::ToolResult { message, .. } = &event.kind
            && message
                .tool_call_id
                .as_deref()
                .is_some_and(|id| id.starts_with("call_card"))
        {
            results.push((message_text(message), message.is_error == Some(true)));
        }
    }
    assert_eq!(results.len(), 2);
    assert!(!results[0].1, "第一张卡被接受");
    assert!(results[1].1, "同一轮第二次被拒");
    assert!(results[1].0.contains("One card per turn"));
}

#[tokio::test]
async fn refuses_an_unregistered_action() {
    let fake = Arc::new(FakeAction::new());
    let args = json!({
        "title": "选一个",
        "brief": "说明",
        "options": [{ "id": "a", "action": "nope", "label": "甲", "details": { "choice": "甲" } }],
    })
    .to_string();
    let scenario = scenario(
        vec![
            skill_script(),
            tool_script(1, "call_card", "propose_action", &args),
            answer_script("不行。"),
        ],
        registry(&fake),
    )
    .await;
    send(scenario.host(), "出卡", 1).await;
    let events = wait_turns(scenario.host(), &scenario.data_dir, 1).await;
    let result = tool_result(&events, "propose_action").expect("提议工具结果");
    let session::EventKind::ToolResult { message, .. } = &result.kind else {
        panic!("不是 tool/result");
    };
    assert_eq!(message.is_error, Some(true));
    assert!(message_text(message).contains(r#"Unknown action "nope""#));
}

#[tokio::test]
async fn refuses_invalid_details() {
    let fake = Arc::new(FakeAction::new());
    let args = json!({
        "title": "选一个",
        "brief": "说明",
        "options": [{ "id": "a", "action": "fake_choice", "label": "甲", "details": {} }],
    })
    .to_string();
    let scenario = scenario(
        vec![
            skill_script(),
            tool_script(1, "call_card", "propose_action", &args),
            answer_script("不行。"),
        ],
        registry(&fake),
    )
    .await;
    send(scenario.host(), "出卡", 1).await;
    let events = wait_turns(scenario.host(), &scenario.data_dir, 1).await;
    let result = tool_result(&events, "propose_action").expect("提议工具结果");
    let session::EventKind::ToolResult { message, .. } = &result.kind else {
        panic!("不是 tool/result");
    };
    assert_eq!(message.is_error, Some(true));
    assert!(message_text(message).contains("Invalid details"));
}

#[tokio::test]
async fn refuses_duplicate_option_ids() {
    let fake = Arc::new(FakeAction::new());
    let args = json!({
        "title": "选一个",
        "brief": "说明",
        "options": [
            { "id": "same", "action": "fake_choice", "label": "甲", "details": { "choice": "甲" } },
            { "id": "same", "action": "fake_choice", "label": "乙", "details": { "choice": "乙" } },
        ],
    })
    .to_string();
    let scenario = scenario(
        vec![
            skill_script(),
            tool_script(1, "call_card", "propose_action", &args),
            answer_script("不行。"),
        ],
        registry(&fake),
    )
    .await;
    send(scenario.host(), "出卡", 1).await;
    let events = wait_turns(scenario.host(), &scenario.data_dir, 1).await;
    let result = tool_result(&events, "propose_action").expect("提议工具结果");
    let session::EventKind::ToolResult { message, .. } = &result.kind else {
        panic!("不是 tool/result");
    };
    assert_eq!(message.is_error, Some(true));
    assert!(message_text(message).contains("Option ids must be unique"));
}

#[tokio::test]
async fn refuses_when_describe_fails() {
    let fake = Arc::new(FakeAction::new());
    *fake.describe_error.lock().expect("describe 错误锁") = Some("模型不存在".to_owned());
    let scenario = scenario(
        vec![
            skill_script(),
            tool_script(
                1,
                "call_card",
                "propose_action",
                &options_json(&[("a", "甲")]),
            ),
            answer_script("不行。"),
        ],
        registry(&fake),
    )
    .await;
    send(scenario.host(), "出卡", 1).await;
    let events = wait_turns(scenario.host(), &scenario.data_dir, 1).await;
    let result = tool_result(&events, "propose_action").expect("提议工具结果");
    let session::EventKind::ToolResult { message, .. } = &result.kind else {
        panic!("不是 tool/result");
    };
    assert_eq!(message.is_error, Some(true));
    assert!(message_text(message).contains("Cannot offer this option: 模型不存在"));
}

/// 换模型：事实是模型和推理强度的之前之后，未变的那一行不显示；确认以后会话和
/// lastSelection 都变了，日志里有 card/decision confirmed。
#[tokio::test]
async fn select_model_changes_session_and_last_selection() {
    let dir = tempdir().expect("临时目录");
    let data_dir = dir.path().to_path_buf();
    let identity = data_dir.join("identity.txt");
    let keyring = credentials::Keyring::open(&data_dir, Some(&identity)).expect("Keyring");
    keyring
        .save_connection(credentials::NewConnection {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: "http://127.0.0.1:1".to_owned(),
            api_key: "test-key".to_owned(),
            preset: Some("deepseek".to_owned()),
            // 跟着厂商走：可选模型来自目录。
            models: Some(Vec::new()),
            auth_header: None,
        })
        .expect("保存连接");
    let actions = Arc::new(ActionRegistry::settings(
        data_dir.clone(),
        Some(identity.clone()),
    ));
    let args = json!({
        "title": "换成哪个模型",
        "brief": "下一轮开始用你选的那个。",
        "options": [
            { "id": "pro", "action": "select_model", "label": "DeepSeek V4 Pro", "details": { "model": "deepseek-v4-pro" } },
            { "id": "pro-max", "action": "select_model", "label": "V4 Pro · 最强思考", "details": { "model": "deepseek-v4-pro", "effort": "max" } },
            { "id": "flash-max", "action": "select_model", "label": "Flash · 最强思考", "details": { "model": "deepseek-flash", "effort": "max" } },
        ],
    })
    .to_string();
    let server = ScriptedSseServer::start(vec![
        skill_script(),
        tool_script(1, "call_card", "propose_action", &args),
        answer_script("选一个。"),
    ]);
    let mut options = common::options(&data_dir);
    options.model.base_url = server.base_url();
    options.config.instruction_roots = vec![data_dir.join("agents-home")];
    options.config.skill_roots = vec![data_dir.join("skills-home")];
    options.identity = Some(identity);
    options.actions = actions;
    let host = common::open(options).await;
    send(&host, "把这条对话换成更好的模型", 1).await;
    let events = wait_turns(&host, &data_dir, 1).await;

    let card = card_meta(&events);
    let choices = card["options"].as_array().expect("选项数组");
    assert_eq!(choices.len(), 3);
    let facts = |index: usize| -> Vec<Value> {
        choices[index]["facts"]
            .as_array()
            .expect("事实数组")
            .clone()
    };
    assert_eq!(facts(0).len(), 1, "模型变了、强度没变：只显示模型一行");
    assert_eq!(facts(0)[0]["name"], "模型");
    assert!(facts(0)[0]["value"].as_str().expect("事实值").contains("→"));
    assert_eq!(facts(1).len(), 2, "模型和强度都变了：两行");
    assert_eq!(facts(2).len(), 1, "只有强度变了：未变的模型行不显示");
    assert_eq!(facts(2)[0]["name"], "推理强度");

    let response = host
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call_card".to_owned(),
            verb: CardVerb::Confirm,
            option: Some("pro-max".to_owned()),

            note: None,
            report_id: None,
        }))
        .await
        .expect("确认卡");
    let value = serde_json::to_value(response).expect("确认卡 json");
    assert_eq!(value["decision"]["phase"], "confirmed");

    let events = read_root_events(&data_dir);
    let selected = events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            session::EventKind::SessionModel {
                connection,
                model,
                effort_wanted,
            } => Some((connection.clone(), model.clone(), effort_wanted.clone())),
            _ => None,
        })
        .expect("session/model");
    assert_eq!(
        selected,
        (
            "deepseek".to_owned(),
            "deepseek-v4-pro".to_owned(),
            "max".to_owned()
        )
    );
    let settings = service::settings::load(&data_dir);
    assert_eq!(
        settings.last_selection,
        Some(session::ModelSelection {
            connection: "deepseek".to_owned(),
            model: "deepseek-v4-pro".to_owned(),
            effort_wanted: "max".to_owned(),
        })
    );
    let decisions = card_decisions(&events);
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].phase, session::CardDecisionPhase::Confirmed);
    assert_eq!(decisions[0].action.as_deref(), Some("select_model"));
}

/// 暂不：什么都不执行，记 dismissed；下一次请求有状态通知、开头照抄原文，只报一次。
#[tokio::test]
async fn dismiss_records_and_notifies_the_model_once() {
    let fake = Arc::new(FakeAction::new());
    let scenario = scenario(
        vec![
            skill_script(),
            tool_script(
                1,
                "call_card",
                "propose_action",
                &options_json(&[("a", "甲")]),
            ),
            answer_script("选一个。"),
            answer_script("那就不改了。"),
            answer_script("还是不改。"),
        ],
        registry(&fake),
    )
    .await;
    send(scenario.host(), "改一下", 1).await;
    wait_turns(scenario.host(), &scenario.data_dir, 1).await;
    let response = scenario
        .host()
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call_card".to_owned(),
            verb: CardVerb::Dismiss,
            option: None,

            note: None,
            report_id: None,
        }))
        .await
        .expect("暂不");
    let value = serde_json::to_value(response).expect("暂不 json");
    assert_eq!(value["decision"]["phase"], "dismissed");
    assert_eq!(fake.acts(), 0, "暂不什么都不执行");

    let events = read_root_events(&scenario.data_dir);
    let decisions = card_decisions(&events);
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].phase, session::CardDecisionPhase::Dismissed);

    send(scenario.host(), "说说为什么", 2).await;
    let events = wait_turns(scenario.host(), &scenario.data_dir, 2).await;
    assert_eq!(notice_count(&events), 1, "下一次请求前报一次");
    let bodies = scenario._server.request_bodies();
    let preamble = "Latest status of action cards from user actions and background work.";
    assert!(
        String::from_utf8_lossy(&bodies[3]).contains(preamble),
        "第二次请求带状态通知"
    );
    let notice = events
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::SystemMessage { message, .. }
                if message_text(message).contains(preamble) =>
            {
                Some(message_text(message))
            }
            _ => None,
        })
        .expect("状态通知");
    assert!(notice.contains("call_card"));
    assert!(notice.contains("dismissed"));

    send(scenario.host(), "再说一句", 3).await;
    let events = wait_turns(scenario.host(), &scenario.data_dir, 3).await;
    assert_eq!(notice_count(&events), 1, "报过一次不再报");
}

/// 点确认前 facts 变了：记 refused，不执行。
#[tokio::test]
async fn changed_facts_refuse_without_executing() {
    let fake = Arc::new(FakeAction::new());
    let scenario = scenario(
        vec![
            skill_script(),
            tool_script(
                1,
                "call_card",
                "propose_action",
                &options_json(&[("a", "甲")]),
            ),
            answer_script("选一个。"),
        ],
        registry(&fake),
    )
    .await;
    send(scenario.host(), "改一下", 1).await;
    wait_turns(scenario.host(), &scenario.data_dir, 1).await;
    *fake.state.lock().expect("假动作状态锁") = "新状态".to_owned();
    let response = scenario
        .host()
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call_card".to_owned(),
            verb: CardVerb::Confirm,
            option: Some("a".to_owned()),

            note: None,
            report_id: None,
        }))
        .await
        .expect("确认卡");
    let value = serde_json::to_value(response).expect("确认卡 json");
    assert_eq!(value["decision"]["phase"], "refused");
    assert_eq!(fake.acts(), 0);
    let decisions = card_decisions(&read_root_events(&scenario.data_dir));
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].phase, session::CardDecisionPhase::Refused);
}

/// 新卡替换没动过的旧卡：点旧卡不生效，点新卡才执行。
#[tokio::test]
async fn a_new_card_replaces_an_untouched_old_card() {
    let fake = Arc::new(FakeAction::new());
    let scenario = scenario(
        vec![
            skill_script(),
            tool_script(
                1,
                "call_card",
                "propose_action",
                &options_json(&[("a", "甲")]),
            ),
            answer_script("选一个。"),
            skill_script(),
            tool_script(
                2,
                "call_card_2",
                "propose_action",
                &options_json(&[("b", "乙")]),
            ),
            answer_script("这张是新的。"),
        ],
        registry(&fake),
    )
    .await;
    send(scenario.host(), "第一张", 1).await;
    wait_turns(scenario.host(), &scenario.data_dir, 1).await;
    send(scenario.host(), "第二张", 2).await;
    wait_turns(scenario.host(), &scenario.data_dir, 2).await;

    let response = scenario
        .host()
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call_card".to_owned(),
            verb: CardVerb::Confirm,
            option: Some("a".to_owned()),

            note: None,
            report_id: None,
        }))
        .await
        .expect("旧卡");
    let value = serde_json::to_value(response).expect("旧卡 json");
    assert!(value["decision"].is_null(), "被替换的旧卡点了不生效");
    assert_eq!(fake.acts(), 0);
    assert!(card_decisions(&read_root_events(&scenario.data_dir)).is_empty());

    scenario
        .host()
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call_card_2".to_owned(),
            verb: CardVerb::Confirm,
            option: Some("b".to_owned()),

            note: None,
            report_id: None,
        }))
        .await
        .expect("新卡");
    assert_eq!(fake.acts(), 1);
    assert_eq!(fake.choices(), vec!["乙".to_owned()]);
}

/// 不同卡的请求并发到达：各自拿各自的锁，不互相排队。会话里只有最新一张卡可执行，
/// 旧卡已被替换（返回 None、不执行）；新卡执行一次。
#[tokio::test]
async fn concurrent_acts_on_different_cards_do_not_block_each_other() {
    let fake = Arc::new(FakeAction::new());
    *fake.act_delay.lock().expect("act 延迟锁") = Some(Duration::from_millis(100));
    let scenario = scenario(
        vec![
            skill_script(),
            tool_script(
                1,
                "call_card",
                "propose_action",
                &options_json(&[("a", "甲")]),
            ),
            answer_script("第一张。"),
            skill_script(),
            tool_script(
                2,
                "call_card_2",
                "propose_action",
                &options_json(&[("b", "乙")]),
            ),
            answer_script("第二张。"),
        ],
        registry(&fake),
    )
    .await;
    send(scenario.host(), "第一张", 1).await;
    wait_turns(scenario.host(), &scenario.data_dir, 1).await;
    send(scenario.host(), "第二张", 2).await;
    wait_turns(scenario.host(), &scenario.data_dir, 2).await;

    let live = CardActRequest {
        call_id: "call_card_2".to_owned(),
        verb: CardVerb::Confirm,
        option: Some("b".to_owned()),

        note: None,
        report_id: None,
    };
    let replaced = CardActRequest {
        call_id: "call_card".to_owned(),
        verb: CardVerb::Confirm,
        option: Some("a".to_owned()),

        note: None,
        report_id: None,
    };
    let (live_result, replaced_result) = tokio::join!(
        scenario.host().dispatch(Call::CardAct(live)),
        scenario.host().dispatch(Call::CardAct(replaced)),
    );
    let live_value = serde_json::to_value(live_result.expect("新卡")).expect("新卡 json");
    assert_eq!(live_value["decision"]["phase"], "confirmed");
    assert_eq!(live_value["decision"]["option"], "b");
    let replaced_value = serde_json::to_value(replaced_result.expect("旧卡")).expect("旧卡 json");
    assert!(
        replaced_value["decision"].is_null(),
        "被替换的旧卡并发过来也不执行"
    );
    assert_eq!(fake.acts(), 1, "只有新卡执行一次");
    assert_eq!(fake.choices(), vec!["乙".to_owned()]);
    let decisions = card_decisions(&read_root_events(&scenario.data_dir));
    assert_eq!(decisions.len(), 1, "日志里只有新卡那条决定");
    assert_eq!(decisions[0].call_id, "call_card_2");
}

/// act 抛错：记 failed 回执，不重复执行。
#[tokio::test]
async fn act_failure_is_recorded_as_failed() {
    let fake = Arc::new(FakeAction::new());
    *fake.act_error.lock().expect("act 错误锁") = Some("磁盘满了".to_owned());
    let scenario = scenario(
        vec![
            skill_script(),
            tool_script(
                1,
                "call_card",
                "propose_action",
                &options_json(&[("a", "甲")]),
            ),
            answer_script("选一个。"),
        ],
        registry(&fake),
    )
    .await;
    send(scenario.host(), "改一下", 1).await;
    wait_turns(scenario.host(), &scenario.data_dir, 1).await;
    let response = scenario
        .host()
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call_card".to_owned(),
            verb: CardVerb::Confirm,
            option: Some("a".to_owned()),

            note: None,
            report_id: None,
        }))
        .await
        .expect("确认卡");
    let value = serde_json::to_value(response).expect("确认卡 json");
    assert_eq!(value["decision"]["phase"], "failed");
    assert_eq!(value["decision"]["data"]["summary"], "磁盘满了");
    assert_eq!(fake.acts(), 0);
    let decisions = card_decisions(&read_root_events(&scenario.data_dir));
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].phase, session::CardDecisionPhase::Failed);
}

/// 屏蔽、解除屏蔽：事实是服务端读出的之前/之后；确认以后禁用表变了，
/// 日志里有两条 card/decision confirmed。
#[tokio::test]
async fn mask_and_unmask_change_disabled_models_and_record_decisions() {
    let scenario = settings_scenario(vec![
        skill_script(),
        tool_script(
            1,
            "call_card",
            "propose_action",
            &mask_options_json("mask_model"),
        ),
        answer_script("点确认才屏蔽。"),
        skill_script(),
        tool_script(
            2,
            "call_card_2",
            "propose_action",
            &mask_options_json("unmask_model"),
        ),
        answer_script("点确认就解除。"),
    ])
    .await;

    send(scenario.host(), "把 V4 Pro 屏蔽掉", 1).await;
    let events = wait_turns(scenario.host(), &scenario.data_dir, 1).await;
    let card = card_meta(&events);
    let options = card["options"].as_array().expect("选项数组");
    assert_eq!(options.len(), 1, "屏蔽只有一个选项");
    let facts = options[0]["facts"].as_array().expect("事实数组");
    assert_eq!(facts.len(), 1, "只写这个模型的状态");
    assert_eq!(facts[0]["name"], "屏蔽状态");
    assert_eq!(facts[0]["value"], "可用 → 已屏蔽");

    let response = scenario
        .host()
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call_card".to_owned(),
            verb: CardVerb::Confirm,
            option: Some("one".to_owned()),

            note: None,
            report_id: None,
        }))
        .await
        .expect("确认屏蔽");
    let value = serde_json::to_value(response).expect("确认屏蔽 json");
    assert_eq!(value["decision"]["phase"], "confirmed");
    assert_eq!(
        service::settings::load(&scenario.data_dir).disabled_models,
        vec!["deepseek/deepseek-v4-pro".to_owned()],
        "屏蔽以后禁用表里有这一条的精确规则"
    );

    send(scenario.host(), "再把 V4 Pro 解除屏蔽", 2).await;
    let events = wait_turns(scenario.host(), &scenario.data_dir, 2).await;
    let card = card_meta(&events);
    let options = card["options"].as_array().expect("选项数组");
    assert_eq!(options.len(), 1, "解除也只有一个选项");
    let facts = options[0]["facts"].as_array().expect("事实数组");
    assert_eq!(facts.len(), 1, "只写这个模型的状态");
    assert_eq!(facts[0]["name"], "屏蔽状态");
    assert_eq!(facts[0]["value"], "已屏蔽 → 可用");

    scenario
        .host()
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call_card_2".to_owned(),
            verb: CardVerb::Confirm,
            option: Some("one".to_owned()),

            note: None,
            report_id: None,
        }))
        .await
        .expect("确认解除");
    assert!(
        service::settings::load(&scenario.data_dir)
            .disabled_models
            .is_empty(),
        "解除以后禁用表空了"
    );

    let decisions = card_decisions(&read_root_events(&scenario.data_dir));
    assert_eq!(decisions.len(), 2);
    assert!(
        decisions
            .iter()
            .all(|decision| decision.phase == session::CardDecisionPhase::Confirmed),
        "两条都是 card/decision confirmed"
    );
    assert_eq!(decisions[0].action.as_deref(), Some("mask_model"));
    assert_eq!(decisions[1].action.as_deref(), Some("unmask_model"));
}

/// 三种拒绝：模型不存在、已经屏蔽、解除时没有单独规则。
#[test]
fn mask_refuses_a_model_that_does_not_exist() {
    let dir = tempdir().expect("临时目录");
    let data_dir = dir.path().to_path_buf();
    let identity = seed_settings_connection(&data_dir);
    let action = settings_action(&data_dir, "mask_model");
    let error = action
        .describe(
            &json!({ "connection": "deepseek", "model": "no-such-model" }),
            &action_env(&data_dir, &identity),
        )
        .expect_err("模型不存在时不提议");
    assert!(error.contains("没有模型"), "{error}");
}

#[test]
fn mask_refuses_a_model_that_is_already_masked() {
    let dir = tempdir().expect("临时目录");
    let data_dir = dir.path().to_path_buf();
    let identity = seed_settings_connection(&data_dir);
    let mut settings = service::settings::load(&data_dir);
    settings.disabled_models = vec!["deepseek/deepseek-v4-pro".to_owned()];
    service::settings::save(&data_dir, &settings).expect("保存屏蔽表");
    let action = settings_action(&data_dir, "mask_model");
    let error = action
        .describe(
            &json!({ "connection": "deepseek", "model": "deepseek-v4-pro" }),
            &action_env(&data_dir, &identity),
        )
        .expect_err("已经屏蔽时不提议");
    assert!(error.contains("已经屏蔽"), "{error}");
}

#[test]
fn unmask_refuses_without_an_exact_rule() {
    let dir = tempdir().expect("临时目录");
    let data_dir = dir.path().to_path_buf();
    let identity = seed_settings_connection(&data_dir);
    let mut settings = service::settings::load(&data_dir);
    settings.disabled_models = vec!["deepseek/*".to_owned()];
    service::settings::save(&data_dir, &settings).expect("保存屏蔽表");
    let action = settings_action(&data_dir, "unmask_model");
    let error = action
        .describe(
            &json!({ "connection": "deepseek", "model": "deepseek-v4-pro" }),
            &action_env(&data_dir, &identity),
        )
        .expect_err("只有通配规则时不提议解除单个模型");
    assert!(error.contains("没有单独屏蔽"), "{error}");
}

/// set_paused 的事实行是设置文件里的之前、之后。
#[test]
fn set_paused_reports_the_before_and_after() {
    let dir = tempdir().expect("临时目录");
    let data_dir = dir.path().to_path_buf();
    let identity = data_dir.join("identity.txt");
    let action = settings_action(&data_dir, "set_paused");
    let facts = action
        .describe(
            &json!({ "paused": true }),
            &action_env(&data_dir, &identity),
        )
        .expect("可以打开暂停");
    assert_eq!(
        facts,
        vec![service::CardFact {
            name: "全局暂停".to_owned(),
            value: "关 → 开".to_owned(),
        }]
    );
}

/// 已经是这个状态时不再提议；反方向照常给事实行。
#[test]
fn set_paused_refuses_when_already_in_that_state() {
    let dir = tempdir().expect("临时目录");
    let data_dir = dir.path().to_path_buf();
    let identity = data_dir.join("identity.txt");
    let mut settings = service::settings::load(&data_dir);
    settings.exec.paused = true;
    service::settings::save(&data_dir, &settings).expect("保存暂停");
    let action = settings_action(&data_dir, "set_paused");
    let error = action
        .describe(
            &json!({ "paused": true }),
            &action_env(&data_dir, &identity),
        )
        .expect_err("已经打开时不提议");
    assert!(error.contains("已经打开"), "{error}");
    let facts = action
        .describe(
            &json!({ "paused": false }),
            &action_env(&data_dir, &identity),
        )
        .expect("可以关掉暂停");
    assert_eq!(facts[0].name, "全局暂停");
    assert_eq!(facts[0].value, "开 → 关");
}

/// 接续动作的产品装配入口：resume_task 登记在 aios-tasks 名下。
fn resume_action(data_dir: &std::path::Path) -> Arc<dyn ActionKind> {
    let registry =
        ActionRegistry::settings(data_dir.to_path_buf(), Some(data_dir.join("identity.txt")));
    assert!(
        registry.get("resume_task").is_some(),
        "resume_task 要登记在 aios-tasks 名下"
    );
    registry.get("resume_task").unwrap().clone()
}

const T0: i64 = 1_700_000_000_000;

fn task_store(data_dir: &std::path::Path) -> tasks::Store {
    tasks::Store::open(data_dir.join(service::TASKS_DB_FILE)).expect("任务库")
}

fn seed_task(store: &tasks::Store, data_dir: &std::path::Path, title: &str) -> tasks::Task {
    store
        .create_task(
            tasks::NewTask {
                quote: None,
                quote_source: None,
                kind_note: None,
                authorized: None,
                project_id: None,
                cwd_source: None,
                title: title.to_owned(),
                requirement: "找答案".to_owned(),
                dod: "有答案".to_owned(),
                cwd: data_dir.to_path_buf(),
                conversation: tasks::ConversationId::new("kind-session"),
                model: tasks::ModelChoice {
                    connection: "deepseek".to_owned(),
                    model: "deepseek-flash".to_owned(),
                    effort_wanted: "high".to_owned(),
                },
                tools: service::THIN_TOOLS.map(str::to_owned).to_vec(),
                flow: None,
            },
            T0,
        )
        .expect("建任务")
}

/// 一个被打断的任务：开过会话，最近 Attempt 以 interrupted 结束。
fn interrupted_task(store: &tasks::Store, data_dir: &std::path::Path, title: &str) -> tasks::Task {
    let task = seed_task(store, data_dir, title);
    let attempt = store.begin_attempt(&task.id, T0 + 1).expect("Attempt");
    store
        .attach_session(
            &task.id,
            attempt,
            tasks::ConversationId::new("task-session"),
        )
        .expect("写会话");
    store
        .end_attempt(&task.id, attempt, T0 + 2, tasks::AttemptEnd::Interrupted)
        .expect("收尾");
    store.task(&task.id).expect("读任务").expect("任务")
}

/// 不是「被打断了」的任务不能提议接续。
#[test]
fn resume_task_refuses_a_task_that_is_not_interrupted() {
    let dir = tempdir().expect("临时目录");
    let data_dir = dir.path();
    let store = task_store(data_dir);
    let task = seed_task(&store, data_dir, "还没开跑");
    let action = resume_action(data_dir);
    let error = action
        .describe(
            &json!({ "task_id": task.id.as_str() }),
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect_err("没被打断的任务不能接");
    assert!(error.contains("打断"), "{error}");
}

/// 被打断的任务：事实行固定；还没接续时 reconcile 通过。
#[test]
fn resume_task_describes_the_fixed_interrupted_fact() {
    let dir = tempdir().expect("临时目录");
    let data_dir = dir.path();
    let store = task_store(data_dir);
    let task = interrupted_task(&store, data_dir, "断了");
    let action = resume_action(data_dir);
    let details = json!({ "task_id": task.id.as_str() });
    let facts = action
        .describe(
            &details,
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("可以接");
    assert_eq!(
        facts,
        vec![service::CardFact {
            name: "状态".to_owned(),
            value: "被打断了 → 新的 Attempt，接着做".to_owned(),
        }]
    );
    action
        .reconcile(
            &details,
            &facts,
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("还没接续，核对通过");
}

/// 已经接着做了：reconcile 回「已经接着做了」，这一项不再执行。
#[test]
fn resume_task_reconcile_refuses_after_the_task_already_resumed() {
    let dir = tempdir().expect("临时目录");
    let data_dir = dir.path();
    let store = task_store(data_dir);
    let task = interrupted_task(&store, data_dir, "断了");
    let action = resume_action(data_dir);
    let details = json!({ "task_id": task.id.as_str() });
    let facts = action
        .describe(
            &details,
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("可以接");
    store
        .begin_followup(&task.id, T0 + 3)
        .expect("接着做")
        .expect("新 Attempt");
    let error = action
        .reconcile(
            &details,
            &facts,
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect_err("已经接上了");
    assert_eq!(error, "已经接着做了");
}

#[test]
fn update_gate_commands_card_shows_before_after_and_version() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let store = task_store(data_dir);
    let draft = |title: &str| tasks::NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: title.to_owned(),
        requirement: "把事做完".to_owned(),
        dod: "有结果".to_owned(),
        cwd: data_dir.to_path_buf(),
        conversation: tasks::ConversationId::new("kind-session"),
        model: tasks::ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools: service::THIN_TOOLS.map(str::to_owned).to_vec(),
        flow: None,
    };
    let root = store
        .create_graph(
            tasks::NewGraph {
                root: draft("总任务"),
                subtasks: vec![
                    tasks::NewSubtask {
                        task: draft("被把关"),
                        policy: tasks::TaskPolicy::default(),
                        after: Vec::new(),
                        milestone: false,
                        program_gate: Vec::new(),
                    },
                    tasks::NewSubtask {
                        task: draft("程序门"),
                        policy: tasks::TaskPolicy::default(),
                        after: vec![0],
                        milestone: true,
                        program_gate: vec![tasks::GateCommand {
                            command: "cargo test".to_owned(),
                            timeout_ms: None,
                        }],
                    },
                ],
            },
            T0,
        )
        .unwrap();
    let gate = store.children(&root.id).unwrap()[1].clone();
    let registry = ActionRegistry::settings(data_dir.to_path_buf(), None);
    let action = registry.get("update_gate_commands").expect("动作已登记");
    assert_eq!(action.skill(), "aios-tasks");
    let identity = data_dir.join("identity.txt");
    let details = json!({
        "gate_task_id": gate.id.as_str(),
        "commands": [{"command": "cargo test --all"}, {"command": "true"}],
    });
    let facts = action
        .describe(&details, &action_env(data_dir, &identity))
        .expect("程序门可以改命令");
    assert_eq!(facts.len(), 3);
    assert_eq!(facts[0].name, "命令");
    assert!(
        facts[0].value.contains("改前：cargo test"),
        "{}",
        facts[0].value
    );
    assert!(
        facts[0].value.contains("改后：cargo test --all；true"),
        "{}",
        facts[0].value
    );
    assert!(
        facts[1].value.contains("第 1 版 → 第 2 版"),
        "{}",
        facts[1].value
    );
    assert!(facts[2].value.contains("旧判定作废"), "{}", facts[2].value);

    // 空命令、没变、不是程序门都拒。
    let error = action
        .describe(
            &json!({"gate_task_id": gate.id.as_str(), "commands": []}),
            &action_env(data_dir, &identity),
        )
        .expect_err("空命令拒");
    assert!(!error.is_empty(), "{error}");
    let error = action
        .describe(
            &json!({"gate_task_id": gate.id.as_str(), "commands": [{"command": "cargo test"}]}),
            &action_env(data_dir, &identity),
        )
        .expect_err("没变拒");
    assert!(error.contains("没有变化"), "{error}");

    let guarded = store.children(&root.id).unwrap()[0].clone();
    let error = action
        .describe(
            &json!({"gate_task_id": guarded.id.as_str(), "commands": [{"command": "true"}]}),
            &action_env(data_dir, &identity),
        )
        .expect_err("普通任务不是程序门");
    assert!(error.contains("不是程序门"), "{error}");

    // 已取消的门：describe 和 reconcile 都回取消那句，不再出改命令的卡。
    store
        .cancel(&gate.id, tasks::CancellationSource::User, None, T0 + 10)
        .unwrap();
    let error = action
        .describe(&details, &action_env(data_dir, &identity))
        .expect_err("已取消的门不能再改命令");
    assert_eq!(error, tasks::CANCELLED_MESSAGE);
    let error = action
        .reconcile(&details, &facts, &action_env(data_dir, &identity))
        .expect_err("已取消的门核对也拒");
    assert_eq!(error, tasks::CANCELLED_MESSAGE);
}

/// 五个任务动作都登记在 aios-tasks 名下。
#[test]
fn task_actions_are_registered_under_aios_tasks() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let registry = ActionRegistry::settings(data_dir.to_path_buf(), None);
    for name in [
        "task_interrupt",
        "task_set_project",
        "accept_deliveries",
        "gate_judge",
        "task_add_capability",
    ] {
        let action = registry
            .get(name)
            .unwrap_or_else(|| panic!("没登记 {name}"));
        assert_eq!(action.skill(), "aios-tasks", "{name}");
    }
}

/// 中断卡事实行写任务、状态、动作。
#[test]
fn task_interrupt_describes_the_task_and_action() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let store = task_store(data_dir);
    let task = seed_task(&store, data_dir, "正在跑");
    store.begin_attempt(&task.id, T0 + 1).expect("Attempt");
    let action = settings_action(data_dir, "task_interrupt");
    let facts = action
        .describe(
            &json!({ "task_id": task.id.as_str() }),
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("可以中断");
    assert_eq!(facts[0].name, "任务");
    assert_eq!(facts[0].value, "正在跑");
    assert!(facts[1].value.contains("在跑"), "{:?}", facts[1]);
    assert_eq!(facts[2].value, "停下当前这一轮");
}

/// 改归属卡事实行写清任务、旧项目 → 新项目。
#[test]
fn task_set_project_describes_before_and_after() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let store = task_store(data_dir);
    let task = seed_task(&store, data_dir, "归错项目");
    let projects = tasks::ProjectStore::open(data_dir.join(tasks::PROJECTS_DB_FILE)).unwrap();
    let old = projects
        .create(
            tasks::NewProject {
                name: "旧项目".to_owned(),
                goal: "旧".to_owned(),
                dir: None,
            },
            T0,
        )
        .unwrap();
    let new = projects
        .create(
            tasks::NewProject {
                name: "新项目".to_owned(),
                goal: "新".to_owned(),
                dir: None,
            },
            T0 + 1,
        )
        .unwrap();
    store.set_project(&task.id, Some(&old.id)).unwrap();
    let action = settings_action(data_dir, "task_set_project");
    let facts = action
        .describe(
            &json!({ "task_id": task.id.as_str(), "project_id": new.id }),
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("可以改归属");
    assert_eq!(facts[0].name, "任务");
    assert_eq!(facts[0].value, "归错项目");
    assert_eq!(facts[1].name, "项目");
    assert_eq!(facts[1].value, "旧项目 → 新项目");
}

/// 接受交付的第一条事实是判断卡对象，后面列报告与版本。
#[test]
fn accept_deliveries_starts_with_the_judgment_and_report() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let store = task_store(data_dir);
    let task = seed_task(&store, data_dir, "写好的结果");
    let attempt = store.begin_attempt(&task.id, T0 + 1).expect("Attempt");
    let report = store
        .record_report(
            &task.id,
            attempt,
            tasks::NewReport {
                state: tasks::ReportState::Ready,
                origin: tasks::ReportOrigin::Agent,
                summary: "结果如下".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 2,
        )
        .expect("报告");
    let action = settings_action(data_dir, "accept_deliveries");
    let facts = action
        .describe(
            &json!({ "task_ids": [task.id.as_str()] }),
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("可以接受");
    assert_eq!(facts[0].name, "这是你的判断");
    assert!(facts[0].value.contains("写好的结果"), "{}", facts[0].value);
    assert!(
        facts[0].value.contains(report.as_str()),
        "判断对象要带报告 id：{}",
        facts[0].value
    );
    assert!(facts[1].value.contains("第 1 版"), "{}", facts[1].value);
}

/// 门判定第一条事实写清门和通过/不通过。
#[test]
fn gate_judge_starts_with_the_judgment_object() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let store = task_store(data_dir);
    let draft = |title: &str| tasks::NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: title.to_owned(),
        requirement: "把事做完".to_owned(),
        dod: "有结果".to_owned(),
        cwd: data_dir.to_path_buf(),
        conversation: tasks::ConversationId::new("kind-session"),
        model: tasks::ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools: service::THIN_TOOLS.map(str::to_owned).to_vec(),
        flow: None,
    };
    let root = store
        .create_graph(
            tasks::NewGraph {
                root: draft("总任务"),
                subtasks: vec![
                    tasks::NewSubtask {
                        task: draft("被把关"),
                        policy: tasks::TaskPolicy::default(),
                        after: Vec::new(),
                        milestone: false,
                        program_gate: Vec::new(),
                    },
                    tasks::NewSubtask {
                        task: draft("看结果"),
                        policy: tasks::TaskPolicy::default(),
                        after: vec![0],
                        milestone: true,
                        program_gate: Vec::new(),
                    },
                ],
            },
            T0,
        )
        .unwrap();
    let gate = store.children(&root.id).unwrap()[1].clone();
    let action = settings_action(data_dir, "gate_judge");
    let facts = action
        .describe(
            &json!({
                "gate_task": gate.id.as_str(),
                "gate_report": "report-1",
                "conclusion": "pass",
                "note": null,
            }),
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("可以判门");
    assert_eq!(facts[0].name, "这是你的判断");
    assert!(facts[0].value.contains("看结果"), "{}", facts[0].value);
    assert!(facts[0].value.contains("通过"), "{}", facts[0].value);
    assert_eq!(facts[1].value, "看结果");
    assert_eq!(facts[2].value, "report-1");
}

/// accept_deliveries act 走页面同一份 accept_many，点后任务关闭。
#[tokio::test]
async fn accept_deliveries_act_accepts_through_the_same_store_path() {
    let scenario = scenario(vec![skill_script()], Arc::new(ActionRegistry::empty())).await;
    let data_dir = scenario.data_dir.clone();
    let store = task_store(&data_dir);
    let task = seed_task(&store, &data_dir, "待接受");
    let attempt = store.begin_attempt(&task.id, T0 + 1).expect("Attempt");
    store
        .record_report(
            &task.id,
            attempt,
            tasks::NewReport {
                state: tasks::ReportState::Ready,
                origin: tasks::ReportOrigin::Agent,
                summary: "结果".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 2,
        )
        .expect("报告");
    let action = settings_action(&data_dir, "accept_deliveries");
    let details = action
        .details(&json!({ "task_ids": [task.id.as_str()] }))
        .expect("钉住报告");
    let outcome = action.act(&details, scenario.host()).await.expect("接受");
    assert!(outcome.summary.contains("接受"), "{}", outcome.summary);
    assert!(
        !store
            .task(&task.id)
            .unwrap()
            .unwrap()
            .acceptances
            .is_empty()
    );
}

/// 审计修复：卡上钉住 R1 后来了 R2，确认/act 不能接受 R2。
#[tokio::test]
async fn accept_deliveries_does_not_accept_a_report_that_changed_after_the_card() {
    let scenario = scenario(vec![skill_script()], Arc::new(ActionRegistry::empty())).await;
    let data_dir = scenario.data_dir.clone();
    let store = task_store(&data_dir);
    let task = seed_task(&store, &data_dir, "卡上钉报告");
    let attempt = store.begin_attempt(&task.id, T0 + 1).expect("Attempt");
    store
        .record_report(
            &task.id,
            attempt,
            tasks::NewReport {
                state: tasks::ReportState::Ready,
                origin: tasks::ReportOrigin::Agent,
                summary: "R1".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 2,
        )
        .expect("R1");
    let action = settings_action(&data_dir, "accept_deliveries");
    let details = action
        .details(&json!({ "task_ids": [task.id.as_str()] }))
        .expect("钉住报告");
    let first = details["picks"][0]["report_id"]
        .as_str()
        .expect("报告 id")
        .to_owned();
    let facts = action
        .describe(
            &details,
            &action_env(&data_dir, &data_dir.join("identity.txt")),
        )
        .expect("可以接受");
    assert!(facts[0].value.contains(&first), "{}", facts[0].value);
    store
        .end_attempt(&task.id, attempt, T0 + 3, tasks::AttemptEnd::Reported)
        .expect("结束第 1 次");
    let attempt2 = store.begin_attempt(&task.id, T0 + 4).expect("第 2 次");
    store
        .record_report(
            &task.id,
            attempt2,
            tasks::NewReport {
                state: tasks::ReportState::Ready,
                origin: tasks::ReportOrigin::Agent,
                summary: "R2".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 5,
        )
        .expect("R2");
    let error = action
        .act(&details, scenario.host())
        .await
        .expect_err("卡上的报告已变，不能接受");
    assert!(error.contains("已经变了"), "{error}");
    assert!(
        store
            .task(&task.id)
            .unwrap()
            .unwrap()
            .acceptances
            .is_empty(),
        "不能接受新报告"
    );
}

/// 项目/日历/记忆动作都登记在对应 skill 名下。
#[test]
fn project_calendar_memory_actions_are_registered() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let registry = ActionRegistry::settings(data_dir.to_path_buf(), None);
    for (name, skill) in [
        ("project_update", "aios-tasks"),
        ("appointment_pause", "aios-calendar"),
        ("appointment_resume", "aios-calendar"),
        ("appointment_run_now", "aios-calendar"),
        ("memory_delete", "aios-memory"),
        ("memory_forget", "aios-memory"),
        ("memory_restore", "aios-memory"),
        ("memory_correct", "aios-memory"),
        ("memory_pin", "aios-memory"),
        ("memory_dream_settings", "aios-memory"),
        ("memory_permit", "aios-memory"),
        ("memory_resolve_replace", "aios-memory"),
        ("memory_resolve_about_draft", "aios-memory"),
    ] {
        let action = registry
            .get(name)
            .unwrap_or_else(|| panic!("没登记 {name}"));
        assert_eq!(action.skill(), skill, "{name}");
    }
}

#[test]
fn project_update_describes_before_and_after() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let projects = tasks::ProjectStore::open(data_dir.join(tasks::PROJECTS_DB_FILE)).unwrap();
    let project = projects
        .create(
            tasks::NewProject {
                name: "旧名字".to_owned(),
                goal: "旧目标".to_owned(),
                dir: None,
            },
            T0,
        )
        .unwrap();
    let action = settings_action(data_dir, "project_update");
    let details = action
        .details(&json!({
            "id": project.id,
            "name": "新名字",
            "goal": "新目标",
            "dir": null,
        }))
        .expect("可以改项目");
    let facts = action
        .describe(
            &details,
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("事实行");
    assert_eq!(facts[0].name, "名字");
    assert_eq!(facts[0].value, "旧名字 → 新名字");
    assert_eq!(facts[1].value, "旧目标 → 新目标");
}

#[test]
fn appointment_pause_describes_status() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let store = calendar::CalendarStore::open(data_dir.join("calendar.sqlite")).unwrap();
    let appointment = store
        .create_appointment(calendar::NewAppointment {
            title: "每天对稿".to_owned(),
            condition: "每天对稿".to_owned(),
            schedule: calendar::Schedule {
                rule: "FREQ=DAILY".to_owned(),
                timezone: "Asia/Shanghai".to_owned(),
                start_at: T0,
            },
            binding: calendar::Binding::Kind,
            model: None,
            watch: None,
            cycle: None,
            duration_minutes: None,
        })
        .unwrap();
    let action = settings_action(data_dir, "appointment_pause");
    let facts = action
        .describe(
            &json!({ "appointment_id": appointment.id }),
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("可以暂停");
    assert_eq!(facts[0].value, "每天对稿");
    assert!(facts[1].value.contains("进行中 → 已暂停"), "{:?}", facts[1]);
    assert_eq!(facts[2].value, "暂停这条约定");
}

/// memory_delete 移隔离区；memory_forget 不再核会话里的字样，出卡由 Kind 判断。
#[tokio::test]
async fn memory_delete_and_forget_are_distinct() {
    let scenario = scenario(vec![skill_script()], Arc::new(ActionRegistry::empty())).await;
    let data_dir = scenario.data_dir.clone();
    scenario
        .host
        .append_user_message_for_test("忘掉这条")
        .await
        .expect("用户原话");
    let conversation = scenario.host.info().session_id.expect("根会话");
    let identity = data_dir.join("identity.txt");
    let env = ActionEnv {
        data_dir: &data_dir,
        identity: Some(&identity),
        events: &[],
        conversation: Some(&conversation),
    };
    let store = memory::MemoryStore::open(data_dir.join("memory.sqlite")).unwrap();
    let remember = |title: &str| {
        store
            .write(
                memory::types::WriteOp::Remember {
                    title: title.to_owned(),
                    summary: format!("{title} 的摘要"),
                    body: format!("{title} 的正文"),
                    source_kind: "user".to_owned(),
                    source_ref: "test".to_owned(),
                },
                &memory::types::WriteContext::user(),
            )
            .unwrap()
            .item
            .expect("条目")
    };
    let delete_item = remember("忘掉的");
    let forget_item = remember("彻底删的");
    let delete = settings_action(&data_dir, "memory_delete");
    let delete_details = delete
        .details(&json!({ "id": delete_item.id }))
        .expect("delete details");
    let delete_facts = delete.describe(&delete_details, &env).expect("delete 卡");
    assert_eq!(delete_facts[0].value, "忘掉的");
    assert!(
        delete_facts[1].value.contains("7 天"),
        "{:?}",
        delete_facts[1]
    );
    let forgot = settings_action(&data_dir, "memory_forget");
    let forget_details = forgot
        .details(&json!({ "id": forget_item.id }))
        .expect("forget details");
    let forget_facts = forgot.describe(&forget_details, &env).expect("forget 卡");
    assert_eq!(forget_facts[0].name, "彻底删，不能恢复");
    assert_eq!(forget_facts[0].value, "彻底删的");
    assert_eq!(delete.name(), "memory_delete");
    assert_eq!(forgot.name(), "memory_forget");
}

/// memory_correct 的更正文字必须逐字来自用户消息。
#[test]
fn memory_correct_requires_the_users_words() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let store = memory::MemoryStore::open(data_dir.join("memory.sqlite")).unwrap();
    let item = store
        .write(
            memory::types::WriteOp::Remember {
                title: "旧标题".to_owned(),
                summary: "旧摘要".to_owned(),
                body: "旧正文".to_owned(),
                source_kind: "user".to_owned(),
                source_ref: "test".to_owned(),
            },
            &memory::types::WriteContext::user(),
        )
        .unwrap()
        .item
        .expect("条目");
    let action = settings_action(data_dir, "memory_correct");
    let details = action
        .details(&json!({
            "id": item.id,
            "title": "新标题",
            "summary": "旧摘要",
            "body": "旧正文",
            "reason": "用户说的",
        }))
        .expect("details");
    // 没有会话日志，原话核对必拒。
    let error = action
        .describe(
            &details,
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect_err("没有用户原话不能更正");
    assert!(error.contains("memory_note"), "{error}");
}

/// 删除=移隔离区仍能找回；彻底删=从库里消失。
#[tokio::test]
async fn memory_delete_quarantines_and_forget_removes() {
    let scenario = settings_scenario(vec![skill_script()]).await;
    let data_dir = scenario.data_dir.clone();
    let store = memory::MemoryStore::open(data_dir.join("memory.sqlite")).unwrap();
    let remember = |title: &str| {
        store
            .write(
                memory::types::WriteOp::Remember {
                    title: title.to_owned(),
                    summary: format!("{title} 摘要"),
                    body: format!("{title} 正文"),
                    source_kind: "user".to_owned(),
                    source_ref: "test".to_owned(),
                },
                &memory::types::WriteContext::user(),
            )
            .unwrap()
            .item
            .expect("条目")
    };
    let quarantined = remember("进隔离区");
    let purged = remember("彻底消失");
    let delete = settings_action(&data_dir, "memory_delete");
    let details = delete
        .details(&json!({ "id": quarantined.id }))
        .expect("delete");
    delete.act(&details, scenario.host()).await.expect("删除");
    let stored = store.item(&quarantined.id).unwrap().expect("隔离区还留着");
    assert_eq!(stored.status, "quarantine", "删除要移进隔离区");
    let forgot = settings_action(&data_dir, "memory_forget");
    let details = forgot.details(&json!({ "id": purged.id })).expect("forget");
    forgot.act(&details, scenario.host()).await.expect("彻底删");
    let forgotten = store.item(&purged.id).unwrap().expect("留无明文 tombstone");
    assert_eq!(forgotten.status, "forgotten");
    assert!(forgotten.title.is_empty() && forgotten.body.is_empty());
}

/// 更正文字全在用户原话里时通过；memory_pin 第一行是判断对象。
#[tokio::test]
async fn memory_correct_accepts_user_words_and_pin_is_a_judgment() {
    let scenario = scenario(vec![skill_script()], Arc::new(ActionRegistry::empty())).await;
    let data_dir = scenario.data_dir.clone();
    scenario
        .host
        .append_user_message_for_test("更正成：周五对稿；理由是记错了；再帮我把这条笔记定下来")
        .await
        .expect("用户原话");
    let conversation = scenario.host.info().session_id.expect("根会话");
    let identity = data_dir.join("identity.txt");
    let env = ActionEnv {
        data_dir: &data_dir,
        identity: Some(&identity),
        events: &[],
        conversation: Some(&conversation),
    };
    let store = memory::MemoryStore::open(data_dir.join("memory.sqlite")).unwrap();
    let item = store
        .write(
            memory::types::WriteOp::Remember {
                title: "旧标题".to_owned(),
                summary: "旧摘要".to_owned(),
                body: "旧正文".to_owned(),
                source_kind: "user".to_owned(),
                source_ref: "test".to_owned(),
            },
            &memory::types::WriteContext::user(),
        )
        .unwrap()
        .item
        .expect("条目");
    let correct = settings_action(&data_dir, "memory_correct");
    let details = correct
        .details(&json!({
            "id": item.id,
            "title": "周五对稿",
            "summary": "旧摘要",
            "body": "旧正文",
            "reason": "记错了",
        }))
        .expect("details");
    let facts = correct.describe(&details, &env).expect("原话通过");
    assert!(
        facts[0].value.contains("旧标题 → 周五对稿"),
        "{:?}",
        facts[0]
    );

    let note = store
        .write(
            memory::types::WriteOp::Note {
                title: "一条笔记".to_owned(),
                summary: "笔记摘要".to_owned(),
                body: "笔记正文".to_owned(),
                source_kind: "kind".to_owned(),
                source_ref: "test".to_owned(),
            },
            &memory::types::WriteContext::kind(),
        )
        .unwrap()
        .item
        .expect("笔记");
    let pin = settings_action(&data_dir, "memory_pin");
    let details = pin.details(&json!({ "id": note.id })).expect("details");
    let facts = pin.describe(&details, &env).expect("定下来");
    assert_eq!(facts[0].name, "这是你的判断");
    assert!(facts[0].value.contains("一条笔记"), "{}", facts[0].value);
}

#[test]
fn memory_dream_settings_and_permit_describe_the_change() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let action = settings_action(data_dir, "memory_dream_settings");
    let details = action
        .details(&json!({ "enabled": false, "interval_hours": 12 }))
        .expect("details");
    let facts = action
        .describe(
            &details,
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("设置");
    assert!(facts[0].value.contains("开 → 关"), "{:?}", facts[0]);
    assert!(
        facts[1].value.contains("24 小时 → 12 小时"),
        "{:?}",
        facts[1]
    );
    let permit = settings_action(data_dir, "memory_permit");
    let details = permit.details(&json!({ "allow": true })).expect("details");
    let facts = permit
        .describe(
            &details,
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("许可");
    assert_eq!(facts[0].name, "观察许可");
    assert!(facts[0].value.contains("暂不允许 → 允许"), "{:?}", facts[0]);
}

#[tokio::test]
async fn appointment_pause_act_uses_the_calendar_action() {
    let scenario = scenario(vec![skill_script()], Arc::new(ActionRegistry::empty())).await;
    let data_dir = scenario.data_dir.clone();
    let store = calendar::CalendarStore::open(data_dir.join("calendar.sqlite")).unwrap();
    let appointment = store
        .create_appointment(calendar::NewAppointment {
            title: "暂停我".to_owned(),
            condition: "暂停我".to_owned(),
            schedule: calendar::Schedule {
                rule: "FREQ=DAILY".to_owned(),
                timezone: "Asia/Shanghai".to_owned(),
                start_at: T0,
            },
            binding: calendar::Binding::Kind,
            model: None,
            watch: None,
            cycle: None,
            duration_minutes: None,
        })
        .unwrap();
    let action = settings_action(&data_dir, "appointment_pause");
    let details = action
        .details(&json!({ "appointment_id": appointment.id }))
        .expect("details");
    action.act(&details, scenario.host()).await.expect("暂停");
    let paused = store.appointment(&appointment.id).unwrap().unwrap();
    assert_eq!(paused.status, calendar::AppointmentStatus::Paused);
}

#[test]
fn builtin_dream_appointment_card_is_reachable() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let action = settings_action(data_dir, "appointment_pause");
    let facts = action
        .describe(
            &json!({ "appointment_id": "builtin:dream" }),
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("内置做梦行要能出卡");
    assert_eq!(facts[0].value, "做梦（内置）");
    assert!(facts[1].value.contains("做梦"), "{:?}", facts[1]);
    assert_eq!(facts[2].value, "关闭做梦");
}

/// 直接 action_act：彻底删由用户点卡授权，不再核会话字样；更正仍要核原话。
#[tokio::test]
async fn direct_action_act_still_checks_memory_correction_words() {
    let scenario = settings_scenario(vec![skill_script()]).await;
    let data_dir = scenario.data_dir.clone();
    scenario
        .host
        .append_user_message_for_test("忘掉这条，改成记错了")
        .await
        .expect("用户原话");
    let store = memory::MemoryStore::open(data_dir.join("memory.sqlite")).unwrap();
    let remember = |title: &str| {
        store
            .write(
                memory::types::WriteOp::Remember {
                    title: title.to_owned(),
                    summary: "旧摘要".to_owned(),
                    body: "旧正文".to_owned(),
                    source_kind: "user".to_owned(),
                    source_ref: "test".to_owned(),
                },
                &memory::types::WriteContext::user(),
            )
            .unwrap()
            .item
            .expect("条目")
    };
    let to_correct = remember("旧标题");
    let to_forget = remember("要彻底删的");
    let correct = scenario
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "memory_correct".to_owned(),
            details: json!({ "id": to_correct.id, "title": "Kind 改的" }),
        }));
    assert!(correct.await.is_err(), "Kind 改的文字不能直接更正");
    assert_eq!(
        store.item(&to_correct.id).unwrap().expect("还在").title,
        "旧标题",
        "被拒绝后不能改"
    );
    let forget = scenario
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "memory_forget".to_owned(),
            details: json!({ "id": to_forget.id }),
        }));
    forget.await.expect("用户点卡就是授权，程序不再核会话字样");
    assert_eq!(
        store
            .item(&to_forget.id)
            .unwrap()
            .expect("留 tombstone")
            .status,
        "forgotten"
    );
}

/// 设置/连接/Keyring/Exa 动作都登记；key 保存/更新不是 action。
#[test]
fn settings_connections_keyring_actions_are_registered() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let registry = ActionRegistry::settings(data_dir.to_path_buf(), None);
    for (name, skill) in [
        ("settings_update", "aios-settings"),
        ("web_search_update", "aios-settings"),
        ("rule_update", "aios-settings"),
        ("notification_update", "aios-settings"),
        ("connection_update", "aios-settings"),
        ("connection_delete", "aios-settings"),
        ("connection_revoke", "aios-settings"),
        ("keyring_action", "aios-settings"),
        ("exa_key_delete", "aios-settings"),
    ] {
        let action = registry
            .get(name)
            .unwrap_or_else(|| panic!("没登记 {name}"));
        assert_eq!(action.skill(), skill, "{name}");
    }
    for forbidden in ["connection_save", "connection_key_save", "exa_key_save"] {
        assert!(
            registry.get(forbidden).is_none(),
            "key 保存不能是 action：{forbidden}"
        );
    }
}

#[test]
fn rule_update_records_the_proposal_as_its_source() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let action = settings_action(data_dir, "rule_update");
    let details = action
        .details(&json!({
            "id": "r1",
            "scope": "global",
            "category": "动作",
            "strictness": "ask",
            "text": "删除文件要问我"
        }))
        .expect("details");
    let facts = action
        .describe(
            &details,
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("规则卡");
    assert!(
        facts
            .iter()
            .any(|fact| fact.name == "规则" && fact.value.contains("删除文件"))
    );
    assert!(
        action
            .details(&json!({"text": "x", "strictness": "sometimes"}))
            .is_err()
    );
}

#[test]
fn web_search_update_offers_provider_and_schedule_facts() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let action = settings_action(data_dir, "web_search_update");
    let details = action
        .details(&json!({
            "enabled": ["exa", "duckduckgo"],
            "priority": ["duckduckgo", "exa"],
            "schedule": {"perProvider": 3}
        }))
        .expect("details");
    let facts = action
        .describe(
            &details,
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("搜索卡");
    assert!(
        facts.iter().any(|fact| fact.name == "开着的联网来源"),
        "{facts:?}"
    );
    assert!(
        facts.iter().any(|fact| fact.name == "优先顺序"),
        "{facts:?}"
    );
    assert!(
        facts
            .iter()
            .any(|fact| fact.name == "调度" && fact.value.contains("每家取 3 条")),
        "{facts:?}"
    );
    assert!(action.details(&json!({"enabled": ["no-such"]})).is_err());
    assert!(
        action
            .details(&json!({"schedule": {"perProvider": 7}}))
            .is_err()
    );
    assert!(
        action
            .details(&json!({"enabled": ["exa"], "key": "x"}))
            .is_err()
    );
}

#[test]
fn settings_update_lists_only_the_changed_fields() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let action = settings_action(data_dir, "settings_update");
    let details = action.details(&json!({ "seats": 5 })).expect("details");
    let facts = action
        .describe(
            &details,
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("设置卡");
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].name, "席位");
    assert!(facts[0].value.ends_with("→ 5"), "{:?}", facts[0]);
    assert!(action.details(&json!({})).is_err(), "空 details 要拒");
    let error = action
        .details(&json!({ "seats": 5, "currency": "usd" }))
        .expect_err("旧 currency 字段要明确拒");
    assert!(error.contains("币种已删除"), "{error}");
}

#[test]
fn settings_update_accepts_vision_chain_and_screen_capture() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    seed_settings_connection(data_dir);
    let action = settings_action(data_dir, "settings_update");
    let details = action
        .details(&json!({
            "visionModels": [{ "connection": "deepseek", "model": "deepseek-flash" }],
            "screenCapture": true,
        }))
        .expect("details");
    let facts = action
        .describe(
            &details,
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("设置卡");
    assert_eq!(facts.len(), 2);
    assert_eq!(facts[0].name, "看图模型");
    assert!(
        facts[0].value.contains("→ deepseek/deepseek-flash"),
        "{:?}",
        facts[0]
    );
    assert_eq!(facts[1].name, "让 Kind 截桌面");
    assert!(facts[1].value.ends_with("→ 开"), "{:?}", facts[1]);
}

#[test]
fn settings_update_card_lists_changed_vision_effort_and_limit() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let mut settings = service::settings::load(data_dir);
    settings.vision.models = vec![vision::VisionModelRef {
        connection: "custom".to_owned(),
        model: "vision-a".to_owned(),
        effort: Some("high".to_owned()),
        max_tokens: Some(4096),
    }];
    service::settings::save(data_dir, &settings).expect("写设置");
    let action = settings_action(data_dir, "settings_update");
    let details = action
        .details(&json!({
            "visionModels": [{
                "connection": "custom",
                "model": "vision-a",
                "effort": "low",
                "maxTokens": 1024
            }]
        }))
        .expect("details");
    let facts = action
        .describe(
            &details,
            &action_env(data_dir, &data_dir.join("identity.txt")),
        )
        .expect("设置卡");
    let chain = facts
        .iter()
        .find(|fact| fact.name == "看图模型")
        .unwrap_or_else(|| panic!("缺看图模型事实：{facts:?}"));
    assert!(
        chain.value.contains("档 high") && chain.value.contains("上限 4096"),
        "看图链的前值要带档和上限：{chain:?}"
    );
    assert!(
        chain.value.contains("档 low") && chain.value.contains("上限 1024"),
        "看图链的后值要带档和上限：{chain:?}"
    );
    let changed = facts
        .iter()
        .find(|fact| fact.name == "看图档和上限")
        .unwrap_or_else(|| panic!("缺档/上限变化：{facts:?}"));
    assert!(
        changed.value.contains("high → low") && changed.value.contains("4096 → 1024"),
        "确认卡要列出档和上限的变化：{changed:?}"
    );

    let error = action
        .details(&json!({
            "visionModels": [{"connection": "custom", "model": "vision-a", "effort": 3}]
        }))
        .expect_err("坏 effort 要拒");
    assert!(
        error.contains("effort") && error.contains("maxTokens"),
        "报错要写这两项：{error}"
    );
}

#[test]
fn connection_actions_describe_before_after_without_a_key() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path().to_path_buf();
    seed_settings_connection(&data_dir);
    let update = settings_action(&data_dir, "connection_update");
    let details = update
        .details(&json!({
            "id": "deepseek",
            "endpoint": "http://127.0.0.1:2",
            "model": "deepseek-v4",
        }))
        .expect("details");
    let facts = update
        .describe(
            &details,
            &action_env(&data_dir, &data_dir.join("identity.txt")),
        )
        .expect("连接卡");
    assert_eq!(facts[1].value, "http://127.0.0.1:1 → http://127.0.0.1:2");
    assert_eq!(facts[2].value, "deepseek-flash → deepseek-v4");
    let delete = settings_action(&data_dir, "connection_delete");
    let facts = delete
        .describe(
            &delete.details(&json!({ "id": "deepseek" })).unwrap(),
            &action_env(&data_dir, &data_dir.join("identity.txt")),
        )
        .expect("删除卡");
    assert_eq!(facts[1].value, "删除这个连接");
    let revoke = settings_action(&data_dir, "connection_revoke");
    let facts = revoke
        .describe(
            &revoke.details(&json!({ "id": "deepseek" })).unwrap(),
            &action_env(&data_dir, &data_dir.join("identity.txt")),
        )
        .expect("撤销卡");
    assert!(facts[1].value.contains("撤销"), "{:?}", facts[1]);
    // details 里带 key 一个字段都不接受。
    let error = update
        .details(&json!({
            "id": "deepseek",
            "endpoint": "http://127.0.0.1:2",
            "model": "deepseek-v4",
            "key": "sk-fake",
        }))
        .expect_err("key 不能进 details");
    assert!(error.contains("设置页"), "{error}");
}

/// Keyring relocate 的路径必须 / 或 ~/ 开头且原样在用户话里；act 也重核。
#[tokio::test]
async fn keyring_relocate_checks_the_users_path() {
    let scenario = settings_scenario(vec![skill_script()]).await;
    let data_dir = scenario.data_dir.clone();
    let target = "/tmp/t083c-identity.txt";
    scenario
        .host
        .append_user_message_for_test(&format!("把钥匙换到 {target}"))
        .await
        .expect("用户原话");
    let conversation = scenario.host.info().session_id.expect("根会话");
    let env = ActionEnv {
        data_dir: &data_dir,
        identity: Some(&data_dir.join("identity.txt")),
        events: &[],
        conversation: Some(&conversation),
    };
    let action = settings_action(&data_dir, "keyring_action");
    let details = action
        .details(&json!({ "action": "relocate", "path": target }))
        .expect("details");
    let facts = action.describe(&details, &env).expect("路径核过");
    assert_eq!(facts[0].value, "换 Keyring 位置");
    assert!(facts[1].value.contains(target), "{:?}", facts[1]);

    let bad = action
        .details(&json!({ "action": "relocate", "path": "relative/key" }))
        .expect_err("相对路径拒");
    assert!(bad.contains("/ 或 ~/"), "{bad}");
    let unsaid = action
        .details(&json!({ "action": "relocate", "path": "/tmp/not-said.txt" }))
        .expect("details 先不核原话");
    let error = action
        .describe(&unsaid, &env)
        .expect_err("没在用户话里要问");
    assert!(error.contains("不在用户原话"), "{error}");
    // 直接 ActionAct 也不能绕过原话核。
    let direct = scenario
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "keyring_action".to_owned(),
            details: json!({ "action": "relocate", "path": "/tmp/not-said.txt" }),
        }));
    assert!(direct.await.is_err(), "直接 act 也要核原话");
}

#[tokio::test]
async fn exa_key_delete_describes_and_deletes_only_the_stored_key() {
    let scenario = settings_scenario(vec![skill_script()]).await;
    let data_dir = scenario.data_dir.clone();
    let identity = data_dir.join("identity.txt");
    let keyring = credentials::Keyring::open(&data_dir, Some(&identity)).unwrap();
    keyring.save_exa_key("exa-test-key").expect("存 Exa key");
    let action = settings_action(&data_dir, "exa_key_delete");
    let details = action.details(&json!({})).expect("details");
    let facts = action
        .describe(&details, &action_env(&data_dir, &identity))
        .expect("删除卡");
    assert_eq!(facts[0].value, "删除 Exa 的 key");
    action.act(&details, scenario.host()).await.expect("删除");
    let view = credentials::Keyring::open(&data_dir, Some(&identity))
        .unwrap()
        .exa_key_view()
        .unwrap();
    assert!(!view.key.saved, "删完 key 不在了");
    let missing = action.describe(&details, &action_env(&data_dir, &identity));
    assert!(missing.is_err(), "没存时不再出删除卡");
}

/// 假 key：没有 save action，key 也不能进任何新动作的 details。
#[test]
fn fake_key_never_becomes_a_save_action_or_details_field() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    seed_settings_connection(data_dir);
    let registry =
        ActionRegistry::settings(data_dir.to_path_buf(), Some(data_dir.join("identity.txt")));
    let fake = "sk-fake-t083c-0123456789";
    for forbidden in ["connection_save", "connection_key_save", "exa_key_save"] {
        assert!(registry.get(forbidden).is_none(), "不能有 {forbidden}");
    }
    for (name, details) in [
        (
            "connection_update",
            json!({ "id": "deepseek", "endpoint": "http://127.0.0.1:2", "model": "m", "key": fake }),
        ),
        (
            "connection_delete",
            json!({ "id": "deepseek", "key": fake }),
        ),
        (
            "connection_revoke",
            json!({ "id": "deepseek", "key": fake }),
        ),
        ("exa_key_delete", json!({ "key": fake })),
        ("settings_update", json!({ "seats": 5, "key": fake })),
        (
            "keyring_action",
            json!({ "action": "relocate", "path": "/tmp/x", "key": fake }),
        ),
    ] {
        let action = registry.get(name).expect("已登记");
        let error = action.details(&details).expect_err("key 不能进 details");
        assert!(error.contains("设置页"), "{name}: {error}");
        assert!(!error.contains(fake), "{name} 回显了 key：{error}");
    }
}

/// relocate 成功：act 调页面同函数，身份文件位置真的换到隔离目录。
#[tokio::test]
async fn keyring_relocate_act_moves_the_identity_file() {
    let scenario = settings_scenario(vec![skill_script()]).await;
    let data_dir = scenario.data_dir.clone();
    let moved = data_dir.join("moved-identity.txt");
    scenario
        .host
        .append_user_message_for_test(&format!("把钥匙换到 {}", moved.display()))
        .await
        .expect("用户原话");
    let conversation = scenario.host.info().session_id.expect("根会话");
    let env = ActionEnv {
        data_dir: &data_dir,
        identity: Some(&data_dir.join("identity.txt")),
        events: &[],
        conversation: Some(&conversation),
    };
    let action = settings_action(&data_dir, "keyring_action");
    let details = action
        .details(&json!({ "action": "relocate", "path": moved.to_string_lossy() }))
        .expect("details");
    action.describe(&details, &env).expect("路径核过");
    action
        .act(&details, scenario.host())
        .await
        .expect("换钥匙位置");
    let view = credentials::Keyring::open(&data_dir, Some(&data_dir.join("identity.txt")))
        .unwrap()
        .view();
    assert_eq!(view.key_file.path, moved);
}

/// 替换卡和关于你草稿卡：第一行写用户读得懂的标题/草稿文字，不写内部卡 id。
#[test]
fn memory_card_judgments_name_the_card_and_the_choice() {
    let directory = tempfile::tempdir().unwrap();
    let data_dir = directory.path();
    let store = memory::MemoryStore::open(data_dir.join("memory.sqlite")).unwrap();
    let old = store
        .write(
            memory::types::WriteOp::Remember {
                title: "旧偏好".to_owned(),
                summary: "旧摘要".to_owned(),
                body: "旧正文".to_owned(),
                source_kind: "user".to_owned(),
                source_ref: "test".to_owned(),
            },
            &memory::types::WriteContext::user(),
        )
        .unwrap()
        .item
        .expect("旧条目");
    let mut write = memory::types::MemoryWrite::new(memory::types::WriteOp::Note {
        title: "新偏好".to_owned(),
        summary: "新摘要".to_owned(),
        body: "新正文".to_owned(),
        source_kind: "kind".to_owned(),
        source_ref: "test".to_owned(),
    });
    write.relation = Some(memory::types::RelationDecision::Contradict {
        target: old.id,
        reason: "和旧偏好矛盾".to_owned(),
    });
    let replace_card = match store.write_with_relation(write, &memory::types::WriteContext::kind())
    {
        Err(memory::WriteError::NeedsCard { card, .. }) => card.card_ref,
        other => panic!("应该出替换卡：{other:?}"),
    };
    let about_card = store
        .draft_about(
            "关于你草稿",
            vec![memory::types::AboutEdit {
                op: "add".to_owned(),
                about_id: None,
                old: None,
                text: Some("喜欢周五对稿".to_owned()),
            }],
        )
        .unwrap()
        .card_ref;
    let identity = data_dir.join("identity.txt");
    let env = action_env(data_dir, &identity);

    let replace = settings_action(data_dir, "memory_resolve_replace");
    let details = replace
        .details(&json!({ "card": replace_card, "replace": true }))
        .expect("replace details");
    let facts = replace.describe(&details, &env).expect("replace 卡");
    assert_eq!(facts[0].name, "这是你的判断");
    assert!(
        facts[0].value.contains("旧偏好") && facts[0].value.contains("新偏好"),
        "第一行要写旧条/新条标题：{}",
        facts[0].value
    );
    assert!(
        facts[0].value.contains("换成") && !facts[0].value.contains(&replace_card),
        "第一行不写卡 id：{}",
        facts[0].value
    );
    let details = replace
        .details(&json!({ "card": replace_card, "replace": false }))
        .expect("replace details");
    let facts = replace.describe(&details, &env).expect("replace 卡");
    assert!(facts[0].value.contains("两条都留"), "{}", facts[0].value);

    let about = settings_action(data_dir, "memory_resolve_about_draft");
    let details = about
        .details(&json!({ "card": about_card, "save": true }))
        .expect("about details");
    let facts = about.describe(&details, &env).expect("about 卡");
    assert_eq!(facts[0].name, "这是你的判断");
    assert!(
        facts[0].value.contains("喜欢周五对稿") && facts[0].value.contains("保存"),
        "第一行要写草稿文字和选哪边：{}",
        facts[0].value
    );
    assert!(
        !facts[0].value.contains(&about_card),
        "第一行不写卡 id：{}",
        facts[0].value
    );
    let details = about
        .details(&json!({ "card": about_card, "save": false }))
        .expect("about details");
    let facts = about.describe(&details, &env).expect("about 卡");
    assert!(facts[0].value.contains("不用"), "{}", facts[0].value);
}

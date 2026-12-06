//! service 集成测试共用工具：测试凭证、根会话 options、顺序回放。

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent::AgentConfig;
use model::{DEFAULT_CONTEXT_WINDOW, DeepSeekConfig, Effort};
use service::{RootHost, RootSessionOptions};
use wiremock::{Request, Respond, ResponseTemplate};

/// 等一个测试条件：宿主/任务/会话有任何事实变化就叫醒重查，不按时间轮询。
/// 条件的来源不在这些信号里时由 60 秒兜底报出标签，避免无声挂住。
pub async fn wait_for(label: &str, mut check: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if check() {
            return;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => panic!("等不到：{label}"),
        }
    }
}

/// 等一个异步检查成立（比如要 dispatch/读 mock 请求），唤醒机制同 wait_for。
pub async fn wait_for_async<F, Fut>(label: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if check().await {
            return;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => panic!("等不到：{label}"),
        }
    }
}

/// 测试凭证来源：签发固定 test-key；屏蔽判断走产品同一张表。
pub struct TestCredential {
    data_dir: std::path::PathBuf,
    connection: String,
}

impl TestCredential {
    pub fn new(data_dir: &Path, connection: &str) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            connection: connection.to_owned(),
        }
    }
}

impl model::CredentialSource for TestCredential {
    fn issue(
        &self,
        _purpose: &str,
        _context: &model::CredentialContext,
    ) -> Result<String, model::ModelError> {
        Ok("test-key".to_owned())
    }

    fn admit(&self, model: &str) -> Result<(), model::ModelError> {
        service::disabled::admit(&self.data_dir, &self.connection, model)
    }
}

pub fn test_credential(data_dir: &Path) -> Arc<dyn model::CredentialSource> {
    Arc::new(TestCredential::new(data_dir, "deepseek"))
}

/// 直开根会话的测试用解析器：只读目录缺省，不假装连着某条真实连接。
pub fn directory_only_resolver() -> model::resolve::ModelResolver {
    Arc::new(|model_id: &str| {
        model::resolve::resolve(
            &model::catalog::snapshot(),
            "deepseek",
            model_id,
            &model::resolve::ModelOverrides::default(),
        )
        .resolution
    })
}

/// 根会话的默认测试配置；调用方按需覆盖字段。
pub fn options(data_dir: &Path) -> RootSessionOptions {
    RootSessionOptions {
        projects: None,
        data_dir: data_dir.to_path_buf(),
        cwd: data_dir.to_path_buf(),
        model: DeepSeekConfig {
            provider: "deepseek".to_owned(),
            base_url: "http://127.0.0.1:1".to_owned(),
            model: "deepseek-flash".to_owned(),
            max_tokens: 2048,
            context_window: DEFAULT_CONTEXT_WINDOW,
            effort: Effort::new("high"),
            // T046：测试辅助默认模拟生产 DeepSeek 路由（声明 addition-only）；测「未声明路由」语义时显式设 None。
            tool_update: Some(model::ToolUpdate::AdditionOnly),
            supports_images: false,
        },
        config: AgentConfig::default(),
        credentials: Some(test_credential(data_dir)),
        identity: Some(data_dir.join("identity.txt")),
        model_factory: None,
        append_hook_factory: None,
        keyring_changed: None,
        actions: Arc::new(service::ActionRegistry::empty()),
        exa_base_url: None,
        web_listen: None,
        task_runtime: None,
    }
}

pub async fn open(options: RootSessionOptions) -> RootHost {
    RootHost::open(options, DEFAULT_CONTEXT_WINDOW).await
}

/// 派任务/建图都要求两条红线估算（D155）：旧的测试脚本没写时由这里补上，
/// 参数仍走同一个工具调用路径；要测缺估算被拒的用例直接用 parse_* 的单元测试。
fn with_red_line_estimates(name: &str, arguments: &str) -> String {
    if name != "task_accept" && name != "task_graph_propose" {
        return arguments.to_owned();
    }
    let Ok(serde_json::Value::Object(mut object)) =
        serde_json::from_str::<serde_json::Value>(arguments)
    else {
        return arguments.to_owned();
    };
    // 用户直给了某条线，那条线不再补估算：同一条线两种给法会被拒。
    if !object.contains_key("cost_limit_usd") {
        object
            .entry("estimate_cost_usd".to_owned())
            .or_insert_with(|| serde_json::json!(0.05));
    }
    if !object.contains_key("deadline_local") {
        object
            .entry("estimate_minutes".to_owned())
            .or_insert_with(|| serde_json::json!(30));
    }
    serde_json::Value::Object(object).to_string()
}

/// 一次工具调用的 SSE（参数走 input_json_delta，和真模型一样）。
pub fn tool_use_sse(index: usize, call_id: &str, name: &str, arguments: &str) -> String {
    let arguments = with_red_line_estimates(name, arguments);
    let arguments = serde_json::json!(arguments).to_string();
    format!(
        "event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{\"id\":\"msg_{index}\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"deepseek-flash\",\"content\":[],\"usage\":{{\"input_tokens\":10,\"output_tokens\":1}}}}}}\n\nevent: content_block_start\ndata: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"{call_id}\",\"name\":\"{name}\",\"input\":{{}}}}}}\n\nevent: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"input_json_delta\",\"partial_json\":{arguments}}}}}\n\nevent: content_block_stop\ndata: {{\"type\":\"content_block_stop\",\"index\":0}}\n\nevent: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"tool_use\"}},\"usage\":{{\"output_tokens\":2}}}}\n\nevent: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n"
    )
}

/// 一句最终回答的 SSE（没有工具调用）。
pub fn text_sse(text: &str) -> String {
    let text = serde_json::json!(text).to_string();
    format!(
        "event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{\"id\":\"msg_text\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"deepseek-flash\",\"content\":[],\"usage\":{{\"input_tokens\":50,\"output_tokens\":1}}}}}}\n\nevent: content_block_start\ndata: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\nevent: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":{text}}}}}\n\nevent: content_block_stop\ndata: {{\"type\":\"content_block_stop\",\"index\":0}}\n\nevent: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}},\"usage\":{{\"output_tokens\":3}}}}\n\nevent: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n"
    )
}

/// 一句最终回答的 SSE，但厂商完全没报用量（压缩"没有新价格事实"那一支）。
pub fn text_sse_without_usage(text: &str) -> String {
    let text = serde_json::json!(text).to_string();
    format!(
        "event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{\"id\":\"msg_text\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"deepseek-flash\",\"content\":[]}}}}\n\nevent: content_block_start\ndata: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\nevent: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":{text}}}}}\n\nevent: content_block_stop\ndata: {{\"type\":\"content_block_stop\",\"index\":0}}\n\nevent: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}}}}\n\nevent: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n"
    )
}

/// 一句最终回答的 SSE；厂商单独报了思考 token（output_tokens_details.thinking_tokens）。
pub fn text_sse_with_reasoning(text: &str, thinking_tokens: u64, output_tokens: u64) -> String {
    let text = serde_json::json!(text).to_string();
    format!(
        "event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{\"id\":\"msg_text\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"deepseek-flash\",\"content\":[],\"usage\":{{\"input_tokens\":50,\"output_tokens\":1}}}}}}\n\nevent: content_block_start\ndata: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\nevent: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":{text}}}}}\n\nevent: content_block_stop\ndata: {{\"type\":\"content_block_stop\",\"index\":0}}\n\nevent: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}},\"usage\":{{\"output_tokens\":{output_tokens},\"output_tokens_details\":{{\"thinking_tokens\":{thinking_tokens}}}}}}}\n\nevent: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n"
    )
}

/// 只读打开根会话日志（决定之类的事件在空闲时也会追加，用这个读回）。
pub fn read_root_events(data_dir: &Path) -> Vec<session::Event> {
    #[derive(serde::Deserialize)]
    struct Record {
        #[serde(rename = "sessionId")]
        session_id: String,
    }
    let bytes = std::fs::read(data_dir.join(service::ROOT_STATE_FILE)).expect("根状态文件");
    let record: Record = serde_json::from_slice(&bytes).expect("根状态 JSON");
    let id = session::SessionId::parse(&record.session_id).expect("会话 id");
    session::SessionStore::open_read_only(data_dir, &id)
        .expect("只读打开根会话")
        .events()
        .to_vec()
}

/// 等这一条根会话日志里至少收尾了 turns 轮，返回当时的全部事件。
pub async fn wait_turns(host: &RootHost, data_dir: &Path, turns: usize) -> Vec<session::Event> {
    // 不按时间轮询：每次根会话/任务有事实变化就重查一次会话日志。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if let Some(events) = turns_now(host, data_dir, turns).await {
            return events;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => panic!("等不到第 {turns} 轮收尾"),
        }
    }
}

async fn turns_now(host: &RootHost, data_dir: &Path, turns: usize) -> Option<Vec<session::Event>> {
    let status = host
        .dispatch(service::Call::Status(service::StatusRequest {}))
        .await
        .expect("status");
    let json = serde_json::to_value(&status).expect("status json");
    let session_id = json["object"]["sessionId"].as_str()?;
    let id = session::SessionId::parse(session_id).ok()?;
    let store = session::SessionStore::open_read_only(data_dir, &id).ok()?;
    let events = store.events().to_vec();
    let ended = events
        .iter()
        .filter(|event| matches!(event.kind, session::EventKind::TurnEnd { .. }))
        .count();
    (ended >= turns).then_some(events)
}

/// 按脚本顺序回放（第 N 次请求拿第 N 个响应；耗尽回 500，不静默复用）。
pub struct SequenceResponder {
    responses: Mutex<VecDeque<ResponseTemplate>>,
}

impl SequenceResponder {
    pub fn new(responses: Vec<ResponseTemplate>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
        }
    }
}

/// 任何 HTTP 响应都先叫醒等待者：等 mock 请求到达的测试不按时间轮询。
pub struct PokeRespond(pub ResponseTemplate);

impl Respond for PokeRespond {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        service::test_wake::poke();
        self.0.clone()
    }
}

impl Respond for SequenceResponder {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        let response = self
            .responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(|| ResponseTemplate::new(500));
        // 等 mock 请求的测试不按时间轮询：请求到达也叫醒等待者重查。
        service::test_wake::poke();
        response
    }
}

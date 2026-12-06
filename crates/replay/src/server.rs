use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

use crate::{ReplayCall, ReplayError, ReplayRoute, ReplayScript, encode_sse, encode_sse_cut};

struct Shared {
    calls: Vec<ReplayCall>,
    pace_ms: Option<u64>,
    cursor: usize,
    routes: Vec<RouteState>,
    last_model: Option<String>,
    /// T012.9：最近一次请求的完整请求体（e2e 断言思考档用）。
    last_request: Option<serde_json::Value>,
    /// 这一轮跑过的请求体（e2e 要按工具表认 Kind/ThinAgent，时序不保证最后一条是谁）。
    requests: Vec<serde_json::Value>,
    /// ThinAgent 请求闸门：重启用例看到请求已到回放再移 Keyring/重启，不用 sleep。
    hold_thin: bool,
    thin_release: Arc<tokio::sync::Notify>,
    /// 假厂商的 /v1/models：空表照旧 404；非空时回这个列表（保存连接会来拉一次）。
    vendor_models: Vec<String>,
}

/// 一条路由的运行状态：匹配串和这条会话自己的游标。
struct RouteState {
    contains: String,
    calls: Vec<ReplayCall>,
    pace_ms: Option<u64>,
    cursor: usize,
}

impl RouteState {
    fn new(route: ReplayRoute) -> Self {
        Self {
            contains: route.contains,
            calls: route.calls,
            pace_ms: route.pace_ms,
            cursor: 0,
        }
    }
}

/// 起好的回放服务（地址 + 后台任务）。
pub struct ReplayServer {
    pub addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl ReplayServer {
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn shutdown(self) {
        self.task.abort();
    }
}

/// 起一个本机回放服务：说 Messages 协议，第 N 次请求回第 N 份脚本。
pub async fn start_replay_server(script: ReplayScript) -> Result<ReplayServer, ReplayError> {
    start_replay_server_with_models(script, Vec::new()).await
}

/// 同 start_replay_server，外加假厂商的 /v1/models 列表（空表照旧 404）。
pub async fn start_replay_server_with_models(
    script: ReplayScript,
    vendor_models: Vec<String>,
) -> Result<ReplayServer, ReplayError> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let shared = Arc::new(Mutex::new(Shared {
        calls: script.calls,
        pace_ms: script.pace_ms,
        cursor: 0,
        routes: script.routes.into_iter().map(RouteState::new).collect(),
        last_model: None,
        last_request: None,
        requests: Vec::new(),
        hold_thin: false,
        thin_release: Arc::new(tokio::sync::Notify::new()),
        vendor_models,
    }));
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let shared = Arc::clone(&shared);
            tokio::spawn(async move {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "单连接处理出错只断开该连接，回放服务继续接收"
                )]
                let _ = handle(stream, shared).await;
            });
        }
    });
    Ok(ReplayServer { addr, task })
}

async fn handle(mut stream: TcpStream, shared: Arc<Mutex<Shared>>) -> std::io::Result<()> {
    let Some((head, body)) = read_request(&mut stream).await? else {
        return Ok(());
    };
    let path = request_path(&head);
    // 假模型的旧行为：x-api-key 是 bad-key 时回 401（first-use 错 key 用例）；不消耗脚本。
    if header_value(&head, "x-api-key").as_deref() == Some("bad-key") {
        let body = serde_json::json!({
            "type": "error",
            "error": {"type": "authentication_error", "message": "invalid api key"}
        })
        .to_string();
        return write_response(
            &mut stream,
            401,
            "application/json",
            body.as_bytes().to_vec(),
        )
        .await;
    }
    // 保存连接/available-models 会请求厂商 /v1/models：夹具按给定列表回，空表 404，不消耗回放脚本。
    if path.contains("/v1/models") {
        let vendor_models = shared.lock().await.vendor_models.clone();
        if vendor_models.is_empty() {
            let body = br#"{"error":{"message":"fixture has no /v1/models"}}"#.to_vec();
            return write_response(&mut stream, 404, "application/json", body).await;
        }
        let body = serde_json::json!({
            "data": vendor_models
                .iter()
                // 不带 display_name：合并时保留目录里的显示名（e2e 断言目录名）。
                .map(|id| serde_json::json!({"id": id, "object": "model"}))
                .collect::<Vec<_>>()
        })
        .to_string()
        .into_bytes();
        return write_response(&mut stream, 200, "application/json", body).await;
    }
    // 行头额度查询（DeepSeek /user/balance、MiniMax /v1/token_plan/remains）也从这里走。
    // 回放脚本只对应模型调用；额度查询一律回「查不到」，不消耗脚本，否则设置页
    // 一打开就把脚本吃掉，后面的测试请求/下一轮没有调用可用。
    if path.contains("/user/balance") || path.contains("/v1/token_plan/remains") {
        let body = br#"{"error":{"message":"fixture has no quota"}}"#.to_vec();
        return write_response(&mut stream, 404, "application/json", body).await;
    }
    // T010.2：测试夹具要断言下一轮用的模型；控制端点回最近一次请求的 model。
    // T012.9：测试夹具要断言下一轮请求的思考档；控制端点回最近一次请求的完整 body。
    if path.contains("__replay/hold-thin") {
        let value: serde_json::Value =
            serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
        let hold = value
            .get("hold")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        shared.lock().await.hold_thin = hold;
        return write_response(
            &mut stream,
            200,
            "application/json",
            br#"{"ok":true}"#.to_vec(),
        )
        .await;
    }
    if path.contains("__replay/release-thin") {
        shared.lock().await.thin_release.notify_waiters();
        return write_response(
            &mut stream,
            200,
            "application/json",
            br#"{"ok":true}"#.to_vec(),
        )
        .await;
    }
    if path.contains("__replay/requests") {
        let requests = shared.lock().await.requests.clone();
        let body = serde_json::json!({ "requests": requests })
            .to_string()
            .into_bytes();
        return write_response(&mut stream, 200, "application/json", body).await;
    }
    if path.contains("__replay/last-request") {
        let request = shared.lock().await.last_request.clone();
        let body = serde_json::json!({ "request": request })
            .to_string()
            .into_bytes();
        return write_response(&mut stream, 200, "application/json", body).await;
    }
    if path.contains("__replay/last-model") {
        let model = shared.lock().await.last_model.clone();
        let body = serde_json::json!({ "model": model })
            .to_string()
            .into_bytes();
        return write_response(&mut stream, 200, "application/json", body).await;
    }
    let body_value: serde_json::Value =
        serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
    let requested_model = body_value
        .get("model")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let body_text = String::from_utf8_lossy(&body);
    // 先记账再等闸门：测试要能看到「ThinAgent 请求已到」，闸门再让它停飞。
    {
        let mut state = shared.lock().await;
        if let Some(model) = requested_model.clone() {
            state.last_model = Some(model);
        }
        if !body_value.is_null() {
            state.last_request = Some(body_value.clone());
            state.requests.push(body_value.clone());
            if state.requests.len() > 200 {
                state.requests.remove(0);
            }
        }
    }
    let (hold_thin, thin_release) = {
        let state = shared.lock().await;
        (state.hold_thin, Arc::clone(&state.thin_release))
    };
    if hold_thin && body_text.contains("You are a ThinAgent") {
        thin_release.notified().await;
    }
    let picked = {
        let mut state = shared.lock().await;
        if state.routes.is_empty() {
            let index = state.cursor;
            state.cursor += 1;
            Some((state.calls.get(index).cloned(), state.pace_ms))
        } else {
            // 两个会话的请求会交错：先按请求体认会话，各用各的游标。
            state
                .routes
                .iter_mut()
                .find(|route| body_text.contains(&route.contains))
                .map(|route| {
                    let index = route.cursor;
                    route.cursor += 1;
                    (route.calls.get(index).cloned(), route.pace_ms)
                })
        }
    };
    let Some((call, pace_ms)) = picked else {
        return write_response(
            &mut stream,
            500,
            "application/json",
            "{\"error\":{\"message\":\"没有匹配的路由\"}}"
                .as_bytes()
                .to_vec(),
        )
        .await;
    };
    let Some(call) = call else {
        return write_response(
            &mut stream,
            500,
            "application/json",
            "{\"error\":{\"message\":\"回放脚本已用完\"}}"
                .as_bytes()
                .to_vec(),
        )
        .await;
    };
    match call {
        ReplayCall::Throw {
            status,
            headers,
            body,
        } => {
            let body = body.to_string().into_bytes();
            write_response_with_headers(&mut stream, status, "application/json", &headers, body)
                .await
        }
        ReplayCall::Stream(records) => {
            let frames = substitute_memory_id(
                substitute_result_task_id(
                    substitute_role_id(
                        substitute_graph_id(encode_sse(&records), body_text.as_ref()),
                        body_text.as_ref(),
                    ),
                    body_text.as_ref(),
                ),
                body_text.as_ref(),
            );
            write_sse(&mut stream, &frames, pace_ms).await
        }
        ReplayCall::Cut(records) => {
            let frames = substitute_memory_id(
                substitute_result_task_id(
                    substitute_role_id(
                        substitute_graph_id(encode_sse_cut(&records), body_text.as_ref()),
                        body_text.as_ref(),
                    ),
                    body_text.as_ref(),
                ),
                body_text.as_ref(),
            );
            write_sse(&mut stream, &frames, pace_ms).await
        }
        ReplayCall::Hang => loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
        },
    }
}

async fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<(Vec<u8>, Vec<u8>)>> {
    let mut buffer = Vec::new();
    loop {
        let mut chunk = [0_u8; 2048];
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&chunk[..read]);
        let Some(header_end) = find_header_end(&buffer) else {
            continue;
        };
        let content_length = content_length(&buffer[..header_end]);
        let body_start = header_end + 4;
        while buffer.len() < body_start + content_length {
            let mut chunk = [0_u8; 2048];
            let read = stream.read(&mut chunk).await?;
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
        let body = buffer
            .get(body_start..body_start + content_length)
            .unwrap_or_default()
            .to_vec();
        return Ok(Some((buffer[..header_end].to_vec(), body)));
    }
}

fn header_value(head: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(head);
    let prefix = format!("{name}:");
    for line in text.split(
        "
",
    ) {
        if let Some(value) = line.to_ascii_lowercase().strip_prefix(&prefix) {
            return Some(value.trim().to_owned());
        }
    }
    None
}

/// T052：任务图的图 id 只有运行时才知道；脚本里用 __GRAPH_ID__ 占位，回放时从请求体里换成真 id。
fn substitute_graph_id(frames: Vec<String>, request_body: &str) -> Vec<String> {
    if !frames.iter().any(|frame| frame.contains("__GRAPH_ID__")) {
        return frames;
    }
    let Some(rest) = request_body.split("已建任务图 ").nth(1) else {
        return frames;
    };
    let id: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
    if id.is_empty() {
        return frames;
    }
    frames
        .into_iter()
        .map(|frame| frame.replace("__GRAPH_ID__", &id))
        .collect()
}

/// T054.2：结果卡的任务 id 只有运行时才知道；脚本里用 __RESULT_TASK_ID__ 占位，
/// 回放时从请求体 JSON 的任意 result-card 块取（当前消息或历史里都行）。
fn substitute_result_task_id(frames: Vec<String>, request_body: &str) -> Vec<String> {
    if !frames
        .iter()
        .any(|frame| frame.contains("__RESULT_TASK_ID__"))
    {
        return frames;
    }
    let Ok(body) = serde_json::from_str::<serde_json::Value>(request_body) else {
        return frames;
    };
    fn find(value: &serde_json::Value) -> Option<String> {
        match value {
            serde_json::Value::Object(map) => {
                if map.get("type").and_then(serde_json::Value::as_str) == Some("result-card")
                    && let Some(task_id) = map.get("taskId").and_then(serde_json::Value::as_str)
                {
                    return Some(task_id.to_owned());
                }
                map.values().find_map(find)
            }
            serde_json::Value::Array(items) => items.iter().find_map(find),
            _ => None,
        }
    }
    // 对话轮里服务已经把这个块投成一行文字（模型请求里没有 block 的 JSON），从文字里取。
    let from_text = request_body
        .split("用户要求修改这张结果卡：任务 ")
        .nth(1)
        .and_then(|rest| {
            let id: String = rest
                .chars()
                .take_while(char::is_ascii_alphanumeric)
                .collect();
            (!id.is_empty()).then_some(id)
        });
    let Some(task_id) = find(&body).or(from_text) else {
        return frames;
    };
    frames
        .into_iter()
        .map(|frame| frame.replace("__RESULT_TASK_ID__", &task_id))
        .collect()
}

/// 角色 id 只有运行时才知道（页面先试岗时生成）；脚本里用 __ROLE_ID__ 占位，
/// 回放时从请求体里取第一个 role-<uuid>。
fn substitute_role_id(frames: Vec<String>, request_body: &str) -> Vec<String> {
    if !frames.iter().any(|frame| frame.contains("__ROLE_ID__")) {
        return frames;
    }
    let Some(id) = role_id_in(request_body) else {
        return frames;
    };
    frames
        .into_iter()
        .map(|frame| frame.replace("__ROLE_ID__", &id))
        .collect()
}

fn role_id_in(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(index) = rest.find("role-") {
        let candidate = &rest[index..];
        let id: String = candidate
            .chars()
            .take_while(|character| character.is_ascii_alphanumeric() || *character == '-')
            .collect();
        // role- 加一个 36 位 uuid；太短的是普通文字。
        if id.len() >= 41
            && id[5..]
                .chars()
                .all(|character| character.is_ascii_hexdigit() || character == '-')
        {
            return Some(id);
        }
        rest = &candidate[1..];
    }
    None
}

/// 记忆 id 只有运行时才知道（先搜到再改）；脚本里用 __MEMORY_ID__ 占位，
/// 回放时从请求体的工具结果文字里取（形如 mem-<16位hex>-<序号>）。
fn substitute_memory_id(frames: Vec<String>, request_body: &str) -> Vec<String> {
    if !frames.iter().any(|frame| frame.contains("__MEMORY_ID__")) {
        return frames;
    }
    let Some(id) = memory_id_in(request_body) else {
        return frames;
    };
    frames
        .into_iter()
        .map(|frame| frame.replace("__MEMORY_ID__", &id))
        .collect()
}

fn memory_id_in(request_body: &str) -> Option<String> {
    // 只认工具结果结构里的文字：用户自己打的字里出现同样的样子不算。
    let body = serde_json::from_str::<serde_json::Value>(request_body).ok()?;
    tool_result_text(&body).and_then(memory_id_in_text)
}

fn tool_result_text(value: &serde_json::Value) -> Option<&str> {
    match value {
        serde_json::Value::Object(map) => {
            let is_tool_result =
                map.get("type").and_then(serde_json::Value::as_str) == Some("tool_result");
            if is_tool_result
                && let Some(found) = strings_in(value)
                    .into_iter()
                    .find(|text| text.contains("mem-"))
            {
                return Some(found);
            }
            map.values().find_map(tool_result_text)
        }
        serde_json::Value::Array(items) => items.iter().find_map(tool_result_text),
        _ => None,
    }
}

fn strings_in(value: &serde_json::Value) -> Vec<&str> {
    match value {
        serde_json::Value::Object(map) => map.values().flat_map(strings_in).collect(),
        serde_json::Value::Array(items) => items.iter().flat_map(strings_in).collect(),
        serde_json::Value::String(text) => vec![text.as_str()],
        _ => Vec::new(),
    }
}

fn memory_id_in_text(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(index) = rest.find("mem-") {
        let candidate: String = rest[index..]
            .chars()
            .take_while(|value| value.is_ascii_alphanumeric() || *value == '-')
            .collect();
        let parts: Vec<&str> = candidate.split('-').collect();
        if parts.len() == 3
            && parts[1].len() == 16
            && parts[1].chars().all(|value| value.is_ascii_hexdigit())
            && !parts[2].is_empty()
            && parts[2].chars().all(|value| value.is_ascii_hexdigit())
        {
            return Some(candidate);
        }
        rest = &rest[index + 4..];
    }
    None
}

fn request_path(head: &[u8]) -> String {
    let text = String::from_utf8_lossy(head);
    text.split(' ').nth(1).unwrap_or_default().to_owned()
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn content_length(head: &[u8]) -> usize {
    let text = String::from_utf8_lossy(head).to_ascii_lowercase();
    for line in text.split("\r\n") {
        if let Some(value) = line.strip_prefix("content-length:") {
            return value.trim().parse().unwrap_or(0);
        }
    }
    0
}

async fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: Vec<u8>,
) -> std::io::Result<()> {
    write_response_with_headers(stream, status, content_type, &[], body).await
}

async fn write_response_with_headers(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let extra: String = headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect();
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: {content_type}\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&body).await?;
    stream.flush().await
}

async fn write_sse(
    stream: &mut TcpStream,
    frames: &[String],
    pace_ms: Option<u64>,
) -> std::io::Result<()> {
    let body: String = frames.concat();
    let head = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    let pace = Duration::from_millis(pace_ms.unwrap_or(0));
    for (index, frame) in frames.iter().enumerate() {
        if index > 0 && !pace.is_zero() {
            tokio::time::sleep(pace).await;
        }
        stream.write_all(frame.as_bytes()).await?;
        stream.flush().await?;
    }
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use super::memory_id_in;

    fn body_with_tool_result(text: &str) -> String {
        serde_json::json!({
            "messages": [
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "call-1", "content": [
                        {"type": "text", "text": text}
                    ]}
                ]}
            ]
        })
        .to_string()
    }

    #[test]
    fn memory_id_parses_from_tool_result_with_hex_counter() {
        let body = body_with_tool_result("[记忆 mem-0123456789abcdef-1a] GBK CSV：先探编码");
        assert_eq!(
            memory_id_in(&body),
            Some("mem-0123456789abcdef-1a".to_owned())
        );
    }

    #[test]
    fn memory_id_ignores_user_text_and_bad_shapes() {
        let user_text = serde_json::json!({
            "messages": [
                {"role": "user", "content": [
                    {"type": "text", "text": "我在文档里看到 mem-0123456789abcdef-0 这种写法"}
                ]}
            ]
        })
        .to_string();
        assert_eq!(memory_id_in(&user_text), None, "用户文字里的样子不算");

        let short = body_with_tool_result("[记忆 mem-123] 太短");
        assert_eq!(memory_id_in(&short), None);

        let not_hex = body_with_tool_result("[记忆 mem-zzzzzzzzzzzzzzzz-1a] 不是十六进制");
        assert_eq!(memory_id_in(&not_hex), None);
    }
}

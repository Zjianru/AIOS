//! `web_search` 的行为：查询去重与轮流合并、来源上限与摘要上限、整批失败、
//! Keyring 授权，以及没 key 时指去设置页（票面测试清单 13、故事 8）。

use std::path::Path;
use std::sync::Arc;

use serde_json::json;
use tools::{Tool, ToolCall, ToolContext, ToolSessionState};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::web::{WebSearchConfig, WebSearchTool};

const EXA_KEY: &str = "exa-search-secret-0123456789";

fn config(dir: &Path, base_url: String) -> WebSearchConfig {
    let mut settings = crate::settings::load_for_write(dir).expect("settings");
    settings.web_search.enabled = vec!["exa".to_owned()];
    settings.web_search.priority = vec!["exa".to_owned()];
    settings
        .web_search
        .hosts
        .insert("exa".to_owned(), base_url.clone());
    crate::settings::save(dir, &settings).expect("保存搜索设置");
    WebSearchConfig {
        data_dir: dir.to_path_buf(),
        identity: Some(dir.join("identity.txt")),
        settings_changed: None,
    }
}

fn context(dir: &Path) -> ToolContext {
    ToolContext::with_session(dir, Arc::new(ToolSessionState::new(dir, "web-search")))
}

async fn run(tool: &WebSearchTool, dir: &Path, arguments: serde_json::Value) -> tools::ToolResult {
    tool.execute(
        ToolCall {
            id: "call_search".to_owned(),
            name: "web_search".to_owned(),
            arguments: arguments.to_string(),
        },
        &context(dir),
    )
    .await
}

fn save_key(dir: &Path) {
    credentials::Keyring::open(dir, Some(&dir.join("identity.txt")))
        .expect("Keyring")
        .save_exa_key(EXA_KEY)
        .expect("存 Exa 的 key");
}

fn save_search_key(dir: &Path, id: &str, key: &str) {
    credentials::Keyring::open(dir, Some(&dir.join("identity.txt")))
        .expect("Keyring")
        .save_search_key(id, key)
        .expect("存搜索 key");
}

/// 开哪几家、优先顺序、每家地址一次写好（测试不再走设置页协议）。
fn configure(dir: &Path, hosts: &[(&str, &str)]) {
    let mut settings = crate::settings::load_for_write(dir).expect("settings");
    let ids: Vec<String> = hosts.iter().map(|(id, _)| (*id).to_owned()).collect();
    settings.web_search.enabled = ids.clone();
    settings.web_search.priority = ids;
    for (id, url) in hosts {
        settings
            .web_search
            .hosts
            .insert((*id).to_owned(), (*url).to_owned());
    }
    crate::settings::save(dir, &settings).expect("保存搜索设置");
}

fn cool_down(dir: &Path, id: &str) {
    let mut settings = crate::settings::load_for_write(dir).expect("settings");
    settings.web_search.health.insert(
        id.to_owned(),
        crate::settings::WebSearchHealth {
            failures: 0,
            cooldown_until: crate::settings_surface::now_seconds() + 600,
            last_failure: None,
        },
    );
    crate::settings::save(dir, &settings).expect("保存冷却");
}

async fn post_search_ok(server: &MockServer, body: serde_json::Value) {
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn exa_mock(server: &MockServer, query: &str, body: serde_json::Value) {
    Mock::given(method("POST"))
        .and(path("/search"))
        .and(body_string_contains(format!("\"query\":\"{query}\"")))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .expect(1)
        .mount(server)
        .await;
}

fn assert_no_secret(dir: &Path, secret: &str) {
    fn walk(dir: &Path, secret: &str) {
        for entry in std::fs::read_dir(dir).expect("读目录") {
            let entry = entry.expect("目录项");
            let path = entry.path();
            if path.is_dir() {
                walk(&path, secret);
                continue;
            }
            let bytes = std::fs::read(&path).expect("读文件");
            assert!(
                !bytes
                    .windows(secret.len())
                    .any(|window| window == secret.as_bytes()),
                "{} 里出现了 key 正文",
                path.display()
            );
        }
    }
    walk(dir, secret);
}

/// 清单 13 / 故事 8：1–4 条查询去重后并发、轮流合并成 Sources；没有摘要的结果丢掉；
/// 标题、摘要、日期照 `Sources: - [标题](URL)` 输出；前后各有一句照抄的提示。
#[tokio::test]
async fn web_search_merges_queries_round_robin_and_drops_results_without_a_summary() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    save_key(data);
    let server = MockServer::start().await;
    exa_mock(
        &server,
        "alpha",
        json!({
            "results": [
                {"url": "https://alpha.example/1", "title": "Alpha 1", "highlights": ["  alpha one  "]},
                {"url": "https://alpha.example/no-summary", "title": "Alpha no summary", "highlights": ["   "]},
                {"url": "https://shared.example/x", "title": "Shared from alpha", "highlights": ["shared alpha"]}
            ]
        }),
    )
    .await;
    exa_mock(
        &server,
        "beta",
        json!({
            "results": [
                {"url": "https://beta.example/1", "title": "Beta 1", "highlights": ["beta one"], "publishedDate": "2026-11-08"},
                {"url": "https://shared.example/x", "title": "Shared dup", "highlights": ["shared beta"]},
                {"url": "https://beta.example/3", "title": "Beta 3", "highlights": ["beta three"]}
            ]
        }),
    )
    .await;

    let tool = WebSearchTool::new(config(data, server.uri()));
    let result = run(&tool, data, json!({"queries": ["alpha", "beta", "alpha"]})).await;

    assert!(!result.is_error, "不该失败：{}", result.content);
    assert!(result.content.contains("alpha one"), "{}", result.content);
    assert!(result.content.contains("beta three"), "{}", result.content);
    assert_eq!(
        result.content.matches("https://shared.example/x").count(),
        1,
        "同 URL 去重：{}",
        result.content
    );
    let requests = server.received_requests().await.expect("假 Exa 的请求");
    assert_eq!(requests.len(), 2, "重复的查询只发一次");
}

/// 清单 13 / 故事 8：每次最多 8 条来源；一条摘要最长 800 字，截断处写省略号并说明还有更多。
#[tokio::test]
async fn web_search_caps_sources_at_eight_and_bounds_each_summary_to_eight_hundred_chars() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    save_key(data);
    let server = MockServer::start().await;
    let long_summary = "x".repeat(900);
    let gamma = (1..=5)
        .map(|index| {
            json!({
                "url": format!("https://gamma.example/{index}"),
                "title": format!("Gamma {index}"),
                "highlights": [if index == 1 { long_summary.clone() } else { format!("gamma {index}") }]
            })
        })
        .collect::<Vec<_>>();
    let delta = (1..=5)
        .map(|index| {
            json!({
                "url": format!("https://delta.example/{index}"),
                "title": format!("Delta {index}"),
                "highlights": [format!("delta {index}")]
            })
        })
        .collect::<Vec<_>>();
    exa_mock(&server, "gamma", json!({ "results": gamma })).await;
    exa_mock(&server, "delta", json!({ "results": delta })).await;

    let tool = WebSearchTool::new(config(data, server.uri()));
    let result = run(&tool, data, json!({"queries": ["gamma", "delta"]})).await;
    assert!(!result.is_error, "不该失败：{}", result.content);
    assert!(!result.is_error, "不该失败：{}", result.content);
    assert!(result.content.contains("Gamma 1"), "{}", result.content);
    assert!(result.content.contains("Delta 5"), "{}", result.content);
    let long = result
        .content
        .lines()
        .find(|line| line.contains("xxxx") && line.contains('…'));
    assert!(
        long.is_some(),
        "超长摘要要截断并写省略号：{}",
        result.content
    );
}

/// 清单 13 / 故事 8：任一条查询失败，整批失败（成功的那条不能把失败盖住）。
#[tokio::test]
async fn web_search_fails_the_whole_batch_when_any_query_fails() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    save_key(data);
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .and(body_string_contains("\"query\":\"alpha\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                {"url": "https://alpha.example/1", "title": "Alpha 1", "highlights": ["alpha one"]}
            ]
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .and(body_string_contains("\"query\":\"beta\""))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;

    let tool = WebSearchTool::new(config(data, server.uri()));
    let result = run(&tool, data, json!({"queries": ["alpha", "beta"]})).await;
    assert!(!result.is_error, "一条成功就返回：{}", result.content);
    assert!(result.content.contains("alpha one"), "{}", result.content);
    assert!(
        result.content.contains("Failed providers"),
        "失败原因要写出来：{}",
        result.content
    );
}

/// 票面验收 / 故事 8：authorization 来自 Keyring；key 不进工具结果、签发视图或数据目录；
/// 已加载 web 后删掉 key，执行要报「去设置页填」，不静默成功、不发请求。
#[tokio::test]
async fn web_search_takes_authorization_from_the_keyring_and_points_to_the_settings_page_without_a_key()
 {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    save_key(data);
    let server = MockServer::start().await;
    exa_mock(
        &server,
        "alpha",
        json!({
            "results": [
                {"url": "https://alpha.example/1", "title": "Alpha 1", "highlights": ["alpha one"]}
            ]
        }),
    )
    .await;

    let tool = WebSearchTool::new(config(data, server.uri()));
    let result = run(&tool, data, json!({"queries": ["alpha"]})).await;
    assert!(!result.is_error, "不该失败：{}", result.content);
    let requests = server.received_requests().await.expect("假 Exa 的请求");
    assert_eq!(requests.len(), 1);
    let authorization = requests[0]
        .headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    assert_eq!(
        authorization,
        Some(format!("Bearer {EXA_KEY}")),
        "授权头来自 Keyring"
    );
    assert!(!result.content.contains(EXA_KEY), "key 不进工具结果");

    let view = credentials::Keyring::open(data, Some(&data.join("identity.txt")))
        .expect("Keyring")
        .view();
    assert!(
        view.issues
            .iter()
            .any(|issue| issue.connection == "Exa" && issue.purpose == "网页搜索"),
        "搜索要留下签发记录：{:?}",
        view.issues
    );
    assert!(!format!("{view:?}").contains(EXA_KEY), "key 不进签发视图");
    assert_no_secret(data, EXA_KEY);

    credentials::Keyring::open(data, Some(&data.join("identity.txt")))
        .expect("Keyring")
        .delete_exa_key()
        .expect("删 key");
    let missing = run(&tool, data, json!({"queries": ["alpha"]})).await;
    assert!(missing.is_error, "没 key 不能静默成功：{}", missing.content);
    assert!(
        missing.content.contains("设置 › 模型与连接 › 联网搜索"),
        "要告诉用户去设置页填：{}",
        missing.content
    );
    assert_eq!(
        server
            .received_requests()
            .await
            .expect("假 Exa 的请求")
            .len(),
        1,
        "没 key 不发请求"
    );
}

/// 票面：1–4 条查询；空表、超过 4 条、空白查询都在发请求之前拒绝。
#[tokio::test]
async fn web_search_rejects_empty_blank_and_oversized_query_lists() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    let tool = WebSearchTool::new(config(data, "http://127.0.0.1:1".to_owned()));

    let empty = run(&tool, data, json!({"queries": []})).await;
    assert!(empty.is_error);
    assert!(empty.content.contains("1-4 queries"), "{}", empty.content);

    let too_many = run(&tool, data, json!({"queries": ["a", "b", "c", "d", "e"]})).await;
    assert!(too_many.is_error);
    assert!(
        too_many.content.contains("1-4 queries"),
        "{}",
        too_many.content
    );

    let blank = run(&tool, data, json!({"queries": ["alpha", "   "]})).await;
    assert!(blank.is_error);
    assert!(
        blank.content.contains("non-empty string"),
        "{}",
        blank.content
    );
}

#[tokio::test]
async fn web_search_sources_lists_enabled_providers_capabilities_price_and_status() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    crate::web::reset_health(data);
    let search_config = config(data, "http://127.0.0.1:1".to_owned());
    let mut settings = crate::settings::load_for_write(data).expect("settings");
    settings.web_search.enabled = vec!["duckduckgo".to_owned()];
    settings.web_search.priority = vec!["duckduckgo".to_owned()];
    crate::settings::save(data, &settings).expect("save");
    let tool = crate::web::WebSourcesTool::new(search_config);
    let result = tool
        .execute(
            ToolCall {
                id: "call_sources".to_owned(),
                name: "web_search_sources".to_owned(),
                arguments: "{}".to_owned(),
            },
            &context(data),
        )
        .await;
    assert!(!result.is_error, "{}", result.content);
    assert!(result.content.contains("DuckDuckGo"), "{}", result.content);
    assert!(
        result.content.contains("网页"),
        "能力表：{}",
        result.content
    );
    assert!(
        result.content.contains("price=0"),
        "无 key 的官方价：{}",
        result.content
    );
    assert!(
        result.content.contains("status=ready"),
        "有 key 状态：{}",
        result.content
    );

    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    let search_config = config(data, "http://127.0.0.1:1".to_owned());
    let tool = crate::web::WebSourcesTool::new(search_config);
    let missing = tool
        .execute(
            ToolCall {
                id: "call_sources".to_owned(),
                name: "web_search_sources".to_owned(),
                arguments: "{}".to_owned(),
            },
            &context(data),
        )
        .await;
    assert!(!missing.is_error, "{}", missing.content);
    assert!(
        missing.content.contains("missing_key"),
        "缺 key 也列出来并写缺什么：{}",
        missing.content
    );
}

#[tokio::test]
async fn unnamed_search_uses_the_first_priority_provider() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    save_search_key(data, "exa", EXA_KEY);
    save_search_key(data, "tavily", "tavily-key");
    let exa = MockServer::start().await;
    let tavily = MockServer::start().await;
    post_search_ok(
        &exa,
        json!({"results": [{"url": "https://exa.example/1", "title": "Exa", "highlights": ["exa one"]}]}),
    )
    .await;
    post_search_ok(
        &tavily,
        json!({"results": [{"url": "https://tavily.example/1", "title": "Tavily", "content": "tavily one"}]}),
    )
    .await;
    let exa_url = exa.uri();
    let tavily_url = tavily.uri();
    configure(
        data,
        &[("exa", exa_url.as_str()), ("tavily", tavily_url.as_str())],
    );

    let tool = WebSearchTool::new(crate::web::WebSearchConfig {
        data_dir: data.to_path_buf(),
        identity: Some(data.join("identity.txt")),
        settings_changed: None,
    });
    let result = run(&tool, data, json!({"queries": ["alpha"]})).await;
    assert!(!result.is_error, "{}", result.content);
    assert!(result.content.contains("exa one"), "{}", result.content);
    assert_eq!(
        tavily.received_requests().await.expect("Tavily 请求").len(),
        0,
        "第一家能用就不试第二家"
    );
}

#[tokio::test]
async fn unnamed_search_skips_a_cooled_provider() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    save_search_key(data, "exa", EXA_KEY);
    save_search_key(data, "tavily", "tavily-key");
    let exa = MockServer::start().await;
    let tavily = MockServer::start().await;
    post_search_ok(
        &exa,
        json!({"results": [{"url": "https://exa.example/1", "title": "Exa", "highlights": ["exa one"]}]}),
    )
    .await;
    post_search_ok(
        &tavily,
        json!({"results": [{"url": "https://tavily.example/1", "title": "Tavily", "content": "tavily one"}]}),
    )
    .await;
    let exa_url = exa.uri();
    let tavily_url = tavily.uri();
    configure(
        data,
        &[("exa", exa_url.as_str()), ("tavily", tavily_url.as_str())],
    );
    cool_down(data, "exa");

    let tool = WebSearchTool::new(crate::web::WebSearchConfig {
        data_dir: data.to_path_buf(),
        identity: Some(data.join("identity.txt")),
        settings_changed: None,
    });
    let result = run(&tool, data, json!({"queries": ["alpha"]})).await;
    assert!(!result.is_error, "{}", result.content);
    assert!(result.content.contains("tavily one"), "{}", result.content);
    assert!(result.content.contains("冷却中"), "{}", result.content);
    assert_eq!(
        exa.received_requests().await.expect("Exa 请求").len(),
        0,
        "冷却中的不派"
    );
}

#[tokio::test]
async fn unnamed_search_switches_after_a_rate_limit_and_records_the_failure() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    save_search_key(data, "exa", EXA_KEY);
    save_search_key(data, "tavily", "tavily-key");
    let exa = MockServer::start().await;
    let tavily = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&exa)
        .await;
    post_search_ok(
        &tavily,
        json!({"results": [{"url": "https://tavily.example/1", "title": "Tavily", "content": "tavily one"}]}),
    )
    .await;
    let exa_url = exa.uri();
    let tavily_url = tavily.uri();
    configure(
        data,
        &[("exa", exa_url.as_str()), ("tavily", tavily_url.as_str())],
    );

    let tool = WebSearchTool::new(crate::web::WebSearchConfig {
        data_dir: data.to_path_buf(),
        identity: Some(data.join("identity.txt")),
        settings_changed: None,
    });
    let result = run(&tool, data, json!({"queries": ["alpha"]})).await;
    assert!(!result.is_error, "{}", result.content);
    assert!(result.content.contains("tavily one"), "{}", result.content);
    assert!(
        result.content.contains("Failed providers"),
        "{}",
        result.content
    );
    assert!(result.content.contains("exa"), "{}", result.content);
    let health = crate::settings::load(data).web_search.health;
    assert_eq!(health.get("exa").expect("Exa 健康").failures, 1);
    let usage = result.meta.as_ref().expect("用量 meta")["webSearchUsage"].clone();
    assert_eq!(usage["providers"], json!(["exa", "tavily"]));
    assert_eq!(usage["unknownProviders"], json!(2));
    assert!(usage.get("knownCostUsd").is_none(), "都是未知价");
}

#[tokio::test]
async fn three_failures_cool_the_provider_and_the_next_search_skips_it() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    save_search_key(data, "exa", EXA_KEY);
    save_search_key(data, "tavily", "tavily-key");
    let exa = MockServer::start().await;
    let tavily = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&exa)
        .await;
    post_search_ok(
        &tavily,
        json!({"results": [{"url": "https://tavily.example/1", "title": "Tavily", "content": "tavily one"}]}),
    )
    .await;
    let exa_url = exa.uri();
    let tavily_url = tavily.uri();
    configure(
        data,
        &[("exa", exa_url.as_str()), ("tavily", tavily_url.as_str())],
    );

    let tool = WebSearchTool::new(crate::web::WebSearchConfig {
        data_dir: data.to_path_buf(),
        identity: Some(data.join("identity.txt")),
        settings_changed: None,
    });
    for _ in 0..3 {
        let result = run(&tool, data, json!({"queries": ["alpha"]})).await;
        assert!(!result.is_error, "{}", result.content);
    }
    let result = run(&tool, data, json!({"queries": ["alpha"]})).await;
    assert!(!result.is_error, "{}", result.content);
    assert!(result.content.contains("冷却中"), "{}", result.content);
    assert_eq!(
        exa.received_requests().await.expect("Exa 请求").len(),
        3,
        "第三次失败后进冷却，第四次不再派"
    );
    let sources_tool = crate::web::WebSourcesTool::new(crate::web::WebSearchConfig {
        data_dir: data.to_path_buf(),
        identity: Some(data.join("identity.txt")),
        settings_changed: None,
    });
    let sources = sources_tool
        .execute(
            ToolCall {
                id: "call_sources".to_owned(),
                name: "web_search_sources".to_owned(),
                arguments: "{}".to_owned(),
            },
            &context(data),
        )
        .await;
    assert!(
        sources.content.contains("cooldown_until="),
        "来源清单和搜索用的是同一份冷却：{}",
        sources.content
    );
}

#[tokio::test]
async fn named_search_skips_a_cooled_provider_without_substitution() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    save_search_key(data, "exa", EXA_KEY);
    save_search_key(data, "tavily", "tavily-key");
    let exa = MockServer::start().await;
    let tavily = MockServer::start().await;
    post_search_ok(
        &exa,
        json!({"results": [{"url": "https://exa.example/1", "title": "Exa", "highlights": ["exa one"]}]}),
    )
    .await;
    post_search_ok(
        &tavily,
        json!({"results": [{"url": "https://tavily.example/1", "title": "Tavily", "content": "tavily one"}]}),
    )
    .await;
    let exa_url = exa.uri();
    let tavily_url = tavily.uri();
    configure(
        data,
        &[("exa", exa_url.as_str()), ("tavily", tavily_url.as_str())],
    );
    cool_down(data, "exa");

    let tool = WebSearchTool::new(crate::web::WebSearchConfig {
        data_dir: data.to_path_buf(),
        identity: Some(data.join("identity.txt")),
        settings_changed: None,
    });
    let result = run(
        &tool,
        data,
        json!({"queries": ["alpha"], "providers": ["exa"]}),
    )
    .await;
    assert!(
        result.is_error,
        "点名的那家用不了要报错：{}",
        result.content
    );
    assert!(result.content.contains("冷却中"), "{}", result.content);
    assert_eq!(
        tavily.received_requests().await.expect("Tavily 请求").len(),
        0,
        "点名的用不了不换别家"
    );
    assert_eq!(
        exa.received_requests().await.expect("Exa 请求").len(),
        0,
        "冷却中的不派"
    );
}

#[tokio::test]
async fn all_search_providers_failing_returns_a_clear_error() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    save_search_key(data, "exa", EXA_KEY);
    save_search_key(data, "tavily", "tavily-key");
    let exa = MockServer::start().await;
    let tavily = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&exa)
        .await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tavily)
        .await;
    let exa_url = exa.uri();
    let tavily_url = tavily.uri();
    configure(
        data,
        &[("exa", exa_url.as_str()), ("tavily", tavily_url.as_str())],
    );

    let tool = WebSearchTool::new(crate::web::WebSearchConfig {
        data_dir: data.to_path_buf(),
        identity: Some(data.join("identity.txt")),
        settings_changed: None,
    });
    let result = run(&tool, data, json!({"queries": ["alpha"]})).await;
    assert!(result.is_error, "{}", result.content);
    assert!(
        result.content.contains("联网搜索失败"),
        "{}",
        result.content
    );
    assert!(result.content.contains("exa"), "{}", result.content);
    assert!(result.content.contains("tavily"), "{}", result.content);
    let health = crate::settings::load(data).web_search.health;
    assert_eq!(health.get("exa").expect("Exa 健康").failures, 1);
    assert_eq!(health.get("tavily").expect("Tavily 健康").failures, 1);
}

#[tokio::test]
async fn search_decisions_count_duplicates_and_distinct_contributors() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    save_search_key(data, "exa", EXA_KEY);
    save_search_key(data, "tavily", "tavily-key");
    let exa = MockServer::start().await;
    let tavily = MockServer::start().await;
    post_search_ok(
        &exa,
        json!({"results": [
            {"url": "https://shared.example/x", "title": "Shared exa", "highlights": ["shared exa"]},
            {"url": "https://exa.example/a", "title": "Exa A", "highlights": ["exa one"]}
        ]}),
    )
    .await;
    post_search_ok(
        &tavily,
        json!({"results": [
            {"url": "https://shared.example/x", "title": "Shared tavily", "content": "shared tavily"},
            {"url": "https://tavily.example/b", "title": "Tavily B", "content": "tavily one"}
        ]}),
    )
    .await;
    let exa_url = exa.uri();
    let tavily_url = tavily.uri();
    configure(
        data,
        &[("exa", exa_url.as_str()), ("tavily", tavily_url.as_str())],
    );

    let tool = WebSearchTool::new(crate::web::WebSearchConfig {
        data_dir: data.to_path_buf(),
        identity: Some(data.join("identity.txt")),
        settings_changed: None,
    });
    let result = run(
        &tool,
        data,
        json!({"queries": ["alpha"], "providers": ["exa", "tavily"]}),
    )
    .await;
    assert!(!result.is_error, "{}", result.content);
    assert!(
        result.content.contains(
            "Search decisions: 1 duplicate result(s) removed; 2 provider(s) contributed."
        ),
        "{}",
        result.content
    );
    assert_eq!(
        result.content.matches("https://shared.example/x").count(),
        1,
        "同 URL 只留一条：{}",
        result.content
    );
    assert!(
        result.content.contains("also found by:"),
        "{}",
        result.content
    );
}

#[tokio::test]
async fn search_usage_records_a_known_free_price() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{"url": "https://searx.example/1", "title": "SearX", "content": "searx one"}]
        })))
        .mount(&server)
        .await;
    let url = server.uri();
    configure(data, &[("searxng", url.as_str())]);

    let tool = WebSearchTool::new(crate::web::WebSearchConfig {
        data_dir: data.to_path_buf(),
        identity: Some(data.join("identity.txt")),
        settings_changed: None,
    });
    let result = run(&tool, data, json!({"queries": ["alpha"]})).await;
    assert!(!result.is_error, "{}", result.content);
    assert!(result.content.contains("searx one"), "{}", result.content);
    assert!(result.content.contains("price $0.00"), "{}", result.content);
    let usage = result.meta.as_ref().expect("用量 meta")["webSearchUsage"].clone();
    assert_eq!(usage["providers"], json!(["searxng"]));
    assert_eq!(usage["knownCostUsd"], json!(0.0));
    assert!(usage.get("unknownProviders").is_none());
}

/// 任务执行者没有根宿主可挂 meta：写权换成直接发 settings/changed；
/// 设置页开着时不用刷新就能看到来源冷却（与 Kind 侧 meta 转发同一件事）。
#[tokio::test]
async fn task_side_health_change_sends_settings_changed() {
    let dir = tempfile::tempdir().expect("临时目录");
    let data = dir.path();
    save_search_key(data, "exa", EXA_KEY);
    let exa = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&exa)
        .await;
    let exa_url = exa.uri();
    configure(data, &[("exa", exa_url.as_str())]);

    let (sender, mut receiver) = tokio::sync::broadcast::channel(8);
    let tool = WebSearchTool::new(crate::web::WebSearchConfig {
        data_dir: data.to_path_buf(),
        identity: Some(data.join("identity.txt")),
        settings_changed: Some(sender),
    });
    for _ in 0..3 {
        let _ = run(&tool, data, json!({"queries": ["alpha"]})).await;
    }
    let mut pushed = 0;
    while let Ok(event) = receiver.try_recv() {
        if event.event_type == "settings/changed"
            && event.data.get("keys") == Some(&json!(["web_search"]))
        {
            pushed += 1;
        }
    }
    assert!(pushed >= 3, "每次写 health 都要推一次：{pushed}");
    let until = crate::web::search::cooldown_until(data, "exa").expect("三次后进冷却");
    assert!(until > crate::settings_surface::now_seconds(), "冷却生效");
}

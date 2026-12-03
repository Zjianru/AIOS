//! `web_search` 的模型面：参数、执行、开出条件，以及搜索结果的合并排版。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde_json::{Value, json};
use tools::{
    Tool, ToolCall, ToolCondition, ToolContext, ToolFailure, ToolFuture, ToolKey, ToolResult,
};

use super::providers::{self, SearchError, SearchSource};
use super::{EXTERNAL_WEB_CONTENT_NOTICE, WEB_TOOL_TIMEOUT_MS};
use crate::backend_chain::FailureKind;

/// 一次搜索最多接受的查询数。
const WEB_SEARCH_MAX_QUERIES: usize = 4;
/// 一条来源摘要最多给的字符数（含截断的省略号）。
const WEB_SEARCH_SUMMARY_MAX_CHARS: usize = 800;

/// 照抄 DSH 的引用说明。
const CITE_INSTRUCTION: &str = "Cite the relevant URLs above as markdown links in your answer.";

/// `web_search` 的装配：Keyring 位置和 Exa 根地址；服务启动/重开根会话时注入。
#[derive(Clone)]
pub(crate) struct WebSearchConfig {
    pub(crate) data_dir: PathBuf,
    pub(crate) identity: Option<PathBuf>,
    /// 任务执行者的工具没有根宿主可挂 meta：写权交给这里的根事件发送端，
    /// 跑了 provider health 就直接发 settings/changed（Kind 侧仍走工具结果 meta）。
    pub(crate) settings_changed:
        Option<tokio::sync::broadcast::Sender<crate::protocol::ServiceEvent>>,
}

/// 联网搜索工具。
pub(crate) struct WebSearchTool {
    parameters: Value,
    config: WebSearchConfig,
}

impl WebSearchTool {
    pub(crate) fn new(config: WebSearchConfig) -> Self {
        Self {
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "queries": {
                        "type": "array",
                        "items": {"type": "string"},
                        "minItems": 1,
                        "maxItems": 4,
                        "description": "1-4 search queries; their results are merged."
                    },
                    "providers": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Provider ids to use. Omit to let priority pick one; a failure moves to the next."
                    },
                    "sites": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Domain wildcards like *.github.com (not regular expressions)."
                    },
                    "include": {
                        "type": "boolean",
                        "description": "true = only these sites; false = exclude them. Default true."
                    },
                    "topic": {"type": "string", "enum": ["web", "news"], "description": "Default web."},
                    "category": {
                        "type": "string",
                        "enum": ["general", "code", "company", "docs", "research"],
                        "description": "Default general."
                    }
                },
                "required": ["queries"]
            }),
            config,
        }
    }

    async fn search(&self, call_id: String, request: &SearchRequest) -> ToolResult {
        let rows = match crate::web_search::enabled_for(
            &self.config.data_dir,
            self.config.identity.as_deref(),
        ) {
            Ok(rows) => rows,
            Err(error) => {
                return ToolResult::error(call_id, ToolFailure::plain(error.to_string()));
            }
        };
        if rows.is_empty() {
            return ToolResult::error(
                call_id,
                ToolFailure::plain(
                    "没有开着的联网搜索服务商；去设置页 › 模型与连接 › 联网搜索 打开一家",
                ),
            );
        }
        let per_provider = crate::settings::load(&self.config.data_dir)
            .web_search
            .schedule
            .per_provider as usize;
        let mut run = SearchRun::new(&self.config.data_dir, request, per_provider);
        if request.providers.is_empty() {
            run.unnamed(&rows).await;
        } else {
            run.named(&rows).await;
        }
        // 任务执行者里工具只有 data_dir：health 变了就直接请宿主发 settings/changed。
        if run.health_changed
            && let Some(sender) = &self.config.settings_changed
        {
            let _ = sender.send(crate::protocol::ServiceEvent {
                seq: 0,
                time: 0,
                event_type: "settings/changed".to_owned(),
                data: json!({ "keys": ["web_search"] }),
                cause: None,
            });
        }
        run.finish(call_id)
    }
}

impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }

    fn description(&self) -> &str {
        "Search the web for current information. Returns up to 20 sources with summaries and URLs; cite the URLs you use."
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn timeout_ms(&self) -> Option<u64> {
        Some(WEB_TOOL_TIMEOUT_MS)
    }

    fn condition(&self) -> ToolCondition {
        ToolCondition::AfterSkillWithKey {
            skills: vec!["web".to_owned()],
            key: ToolKey::WebSearch,
        }
    }

    fn execute<'a>(
        &'a self,
        call: ToolCall,
        _context: &'a ToolContext,
    ) -> ToolFuture<'a, ToolResult> {
        Box::pin(async move {
            let request = match parse_request(&call.arguments) {
                Ok(request) => request,
                Err(failure) => return ToolResult::error(call.id, failure),
            };
            self.search(call.id, &request).await
        })
    }
}

/// 一次搜索的可变状态：命中、去重计数、试过/跳过/失败的 provider。
struct SearchRun<'a> {
    data_dir: &'a std::path::Path,
    request: &'a SearchRequest,
    per_provider: usize,
    hits: BTreeMap<String, Hit>,
    duplicates: usize,
    used: Vec<String>,
    attempted: BTreeSet<String>,
    skipped: Vec<String>,
    failures: Vec<String>,
    succeeded: bool,
    /// 这一轮有没有改过 settings 里的来源 health（改了就要让宿主发 settings/changed）。
    health_changed: bool,
}

impl<'a> SearchRun<'a> {
    fn new(data_dir: &'a std::path::Path, request: &'a SearchRequest, per_provider: usize) -> Self {
        Self {
            data_dir,
            request,
            per_provider,
            hits: BTreeMap::new(),
            duplicates: 0,
            used: Vec::new(),
            attempted: BTreeSet::new(),
            skipped: Vec::new(),
            failures: Vec::new(),
            succeeded: false,
            health_changed: false,
        }
    }

    fn skip_reason(&self, row: &crate::web_search::SelectedSearch) -> Option<String> {
        if let Some(missing) = &row.missing {
            return Some(format!("{}: {missing}", row.spec.name));
        }
        if !supports_topic(row, &self.request.topic) {
            return Some(format!("{}: 不支持 {}", row.spec.name, self.request.topic));
        }
        cooldown_until(self.data_dir, row.spec.id)
            .map(|until| format!("{}: 冷却中（到 {until}）", row.spec.name))
    }

    fn mark_attempt(&mut self, id: &str) {
        if self.attempted.insert(id.to_owned()) {
            self.used.push(id.to_owned());
        }
    }

    fn merge(&mut self, sources: Vec<SearchSource>, provider_id: &str, rank: usize) {
        for source in sources.into_iter().take(self.per_provider) {
            if !site_allowed(&self.request.sites, self.request.include, &source.url) {
                continue;
            }
            let url = source.url.clone();
            if let Some(entry) = self.hits.get_mut(&url) {
                self.duplicates += 1;
                entry.providers.insert(provider_id.to_owned());
            } else {
                self.hits.insert(
                    url,
                    Hit {
                        source,
                        providers: BTreeSet::from([provider_id.to_owned()]),
                        rank,
                    },
                );
            }
        }
    }

    /// 对一家跑一批查询；返回成功的查询下标。任一条失败就记一次该家的失败。
    async fn run_provider(
        &mut self,
        row: &crate::web_search::SelectedSearch,
        rank: usize,
        queries: &[usize],
    ) -> Vec<usize> {
        let mut pending: Vec<
            tokio::task::JoinHandle<(usize, Result<Vec<SearchSource>, SearchError>)>,
        > = Vec::new();
        for &query_index in queries {
            let spec = row.spec;
            let host = row.host.clone();
            let key = row.key.clone();
            let basic = row.basic.clone();
            let query = self.request.queries[query_index].clone();
            let filters = providers::SearchFilters {
                sites: self.request.sites.clone(),
                include: self.request.include,
                topic: self.request.topic.clone(),
                category: self.request.category.clone(),
            };
            pending.push(tokio::spawn(async move {
                let basic = basic
                    .as_ref()
                    .map(|(user, password)| (user.as_str(), password.as_str()));
                let result = providers::search_one_filtered(
                    spec,
                    &host,
                    key.as_deref(),
                    basic,
                    &query,
                    &filters,
                    std::time::Duration::from_secs(30),
                )
                .await;
                (query_index, result)
            }));
        }
        let mut succeeded = Vec::new();
        let mut first_error = None;
        for handle in pending {
            match handle.await {
                Ok((query_index, Ok(sources))) => {
                    self.merge(sources, row.spec.id, rank);
                    succeeded.push(query_index);
                }
                Ok((_, Err(error))) => {
                    first_error.get_or_insert(error);
                }
                Err(join_error) => {
                    if !join_error.is_cancelled() {
                        // 这家自己的搜索任务炸了：报给这家，不混进别家。
                        self.failures
                            .push(format!("{}: 搜索任务没有正常结束", row.spec.id));
                    }
                    first_error.get_or_insert(SearchError::Task);
                }
            }
        }
        if let Some(error) = first_error.as_ref() {
            self.failures.push(format!("{}: {error:?}", row.spec.id));
            self.health_changed |= record_failure(self.data_dir, row.spec.id, error);
        } else {
            self.health_changed |= record_success(self.data_dir, row.spec.id);
        }
        succeeded
    }

    async fn unnamed(&mut self, rows: &[crate::web_search::SelectedSearch]) {
        let mut pending: Vec<usize> = (0..self.request.queries.len()).collect();
        for (rank, row) in rows.iter().enumerate() {
            if pending.is_empty() {
                break;
            }
            if let Some(reason) = self.skip_reason(row) {
                self.skipped.push(reason);
                continue;
            }
            if self.attempted.contains(row.spec.id) {
                continue;
            }
            self.mark_attempt(row.spec.id);
            let batch = pending.clone();
            let succeeded = self.run_provider(row, rank, &batch).await;
            if !succeeded.is_empty() {
                self.succeeded = true;
            }
            let done: BTreeSet<usize> = succeeded.into_iter().collect();
            pending.retain(|index| !done.contains(index));
        }
    }

    async fn named(&mut self, rows: &[crate::web_search::SelectedSearch]) {
        let mut chosen = Vec::new();
        let mut seen = BTreeSet::new();
        for id in &self.request.providers {
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(row) = rows.iter().find(|row| row.spec.id == id) else {
                self.skipped.push(format!("{id}: 没开"));
                continue;
            };
            if let Some(reason) = self.skip_reason(row) {
                self.skipped.push(reason);
                continue;
            }
            self.mark_attempt(row.spec.id);
            let rank = chosen.len();
            chosen.push((rank, row));
        }
        if chosen.is_empty() {
            return;
        }
        let mut pending: Vec<(
            usize,
            &'static str,
            tokio::task::JoinHandle<(usize, &'static str, Result<Vec<SearchSource>, SearchError>)>,
        )> = Vec::new();
        for (rank, row) in &chosen {
            for query_index in 0..self.request.queries.len() {
                let spec = row.spec;
                let host = row.host.clone();
                let key = row.key.clone();
                let basic = row.basic.clone();
                let query = self.request.queries[query_index].clone();
                let filters = providers::SearchFilters {
                    sites: self.request.sites.clone(),
                    include: self.request.include,
                    topic: self.request.topic.clone(),
                    category: self.request.category.clone(),
                };
                let rank = *rank;
                let provider_id = row.spec.id;
                pending.push((
                    rank,
                    provider_id,
                    tokio::spawn(async move {
                        let basic = basic
                            .as_ref()
                            .map(|(user, password)| (user.as_str(), password.as_str()));
                        let result = providers::search_one_filtered(
                            spec,
                            &host,
                            key.as_deref(),
                            basic,
                            &query,
                            &filters,
                            std::time::Duration::from_secs(30),
                        )
                        .await;
                        (rank, provider_id, result)
                    }),
                ));
            }
        }
        let mut failed: BTreeMap<&'static str, SearchError> = BTreeMap::new();
        for (_, provider_id, handle) in pending {
            match handle.await {
                Ok((rank, provider_id, Ok(sources))) => {
                    self.succeeded = true;
                    self.merge(sources, provider_id, rank);
                }
                Ok((_, provider_id, Err(error))) => {
                    failed.entry(provider_id).or_insert(error);
                }
                Err(join_error) => {
                    // 任务炸了也要记到它那家：handle 旁边就带着 provider id；
                    // 被取消不算这家健康成功，所以同样记一次失败。
                    failed.entry(provider_id).or_insert(SearchError::Task);
                    if !join_error.is_cancelled() {
                        self.failures
                            .push(format!("{provider_id}: 搜索任务没有正常结束"));
                    }
                }
            }
        }
        for (_, row) in &chosen {
            match failed.remove(row.spec.id) {
                Some(error) => {
                    self.failures.push(format!("{}: {error:?}", row.spec.id));
                    self.health_changed |= record_failure(self.data_dir, row.spec.id, &error);
                }
                None => {
                    self.health_changed |= record_success(self.data_dir, row.spec.id);
                }
            }
        }
    }

    fn finish(self, call_id: String) -> ToolResult {
        let mut merged: Vec<Hit> = self.hits.into_values().collect();
        merged.sort_by(|left, right| {
            right
                .providers
                .len()
                .cmp(&left.providers.len())
                .then(left.rank.cmp(&right.rank))
                .then(left.source.url.cmp(&right.source.url))
        });
        let truncated = merged.len() > 20;
        merged.truncate(20);
        let contributors: BTreeSet<&str> = merged
            .iter()
            .flat_map(|hit| hit.providers.iter().map(String::as_str))
            .collect();
        let (known_cost, unknown) = usage_cost(&self.used);
        let usage = usage_meta(&self.used, known_cost, unknown);
        if !self.succeeded && self.failures.is_empty() {
            let mut result = ToolResult::error(
                call_id,
                ToolFailure::plain(format!(
                    "没有能用的联网搜索服务商：{}；去设置 › 模型与连接 › 联网搜索 补 key/地址",
                    self.skipped.join("；")
                )),
            );
            result.meta = usage;
            mark_health_changed(&mut result, self.health_changed);
            return result;
        }
        if !self.succeeded {
            let mut message = format!("联网搜索失败：{}", self.failures.join("；"));
            if !self.skipped.is_empty() {
                message.push_str(&format!("；跳过：{}", self.skipped.join("；")));
            }
            let mut result = ToolResult::error(call_id, ToolFailure::plain(message));
            result.meta = usage;
            mark_health_changed(&mut result, self.health_changed);
            return result;
        }
        let price = price_text(known_cost, unknown);
        let usage_line = (!self.used.is_empty())
            .then(|| format!("Providers used: {}; {price}.", self.used.join(", ")));
        let content = format_search_output(
            &merged,
            truncated,
            &self.skipped,
            &self.failures,
            self.duplicates,
            contributors.len(),
            usage_line,
        );
        let mut result = ToolResult::success(call_id, content);
        result.meta = usage;
        mark_health_changed(&mut result, self.health_changed);
        result
    }
}

#[derive(Debug, Clone)]
struct SearchRequest {
    queries: Vec<String>,
    providers: Vec<String>,
    sites: Vec<String>,
    include: bool,
    topic: String,
    category: String,
}

fn parse_request(arguments: &str) -> Result<SearchRequest, ToolFailure> {
    let value: Value = serde_json::from_str(arguments)
        .map_err(|error| ToolFailure::plain(format!("arguments must be a JSON object: {error}")))?;
    let object = value
        .as_object()
        .ok_or_else(|| ToolFailure::plain("arguments must be a JSON object"))?;
    let queries = object
        .get("queries")
        .and_then(Value::as_array)
        .ok_or_else(|| ToolFailure::plain("queries must be an array of strings"))?;
    if queries.is_empty() || queries.len() > WEB_SEARCH_MAX_QUERIES {
        return Err(ToolFailure::plain("queries must contain 1-4 queries"));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut parsed = Vec::new();
    for query in queries {
        let query = query
            .as_str()
            .ok_or_else(|| ToolFailure::plain("each query must be a string"))?;
        if query.trim().is_empty() {
            return Err(ToolFailure::plain("each query must be a non-empty string"));
        }
        if seen.insert(query) {
            parsed.push(query.to_owned());
        }
    }
    let strings = |name: &str| -> Result<Vec<String>, ToolFailure> {
        let Some(items) = object.get(name) else {
            return Ok(Vec::new());
        };
        items
            .as_array()
            .ok_or_else(|| ToolFailure::plain(format!("{name} must be an array")))?
            .iter()
            .map(|item| {
                item.as_str()
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| ToolFailure::plain(format!("{name} items must be strings")))
            })
            .collect()
    };
    let topic = object
        .get("topic")
        .and_then(Value::as_str)
        .unwrap_or("web")
        .to_owned();
    if !matches!(topic.as_str(), "web" | "news") {
        return Err(ToolFailure::plain("topic must be web or news"));
    }
    let category = object
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("general")
        .to_owned();
    if !matches!(
        category.as_str(),
        "general" | "code" | "company" | "docs" | "research"
    ) {
        return Err(ToolFailure::plain("category is not supported"));
    }
    Ok(SearchRequest {
        queries: parsed,
        providers: strings("providers")?,
        sites: strings("sites")?,
        include: object
            .get("include")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        topic,
        category,
    })
}

fn supports_topic(row: &crate::web_search::SelectedSearch, topic: &str) -> bool {
    topic == "web" || providers::supports(row.spec.id, "新闻")
}

fn site_allowed(sites: &[String], include: bool, url: &str) -> bool {
    if sites.is_empty() {
        return true;
    }
    let matched = sites.iter().any(|site| providers::site_matches(site, url));
    matched == include
}

#[derive(Debug, Clone)]
struct Hit {
    source: SearchSource,
    providers: BTreeSet<String>,
    rank: usize,
}

fn format_source_line(source: &SearchSource) -> String {
    let title = source.title.as_deref().unwrap_or("").trim();
    let mut summary = source.summary.trim().to_owned();
    if summary.chars().count() > WEB_SEARCH_SUMMARY_MAX_CHARS {
        summary = summary
            .chars()
            .take(WEB_SEARCH_SUMMARY_MAX_CHARS - 1)
            .collect::<String>()
            + "…";
    }
    let published = source
        .published_at
        .as_deref()
        .filter(|value| !value.is_empty())
        .map(|value| format!(" ({value})"))
        .unwrap_or_default();
    if title.is_empty() {
        format!("- {}\n  {summary}{published}", source.url)
    } else {
        format!("- [{title}]({}){published}\n  {summary}", source.url)
    }
}

/// 模型看到的文本：不可信提示、来源、选择/去重/用量说明、引用说明。
fn format_search_output(
    hits: &[Hit],
    truncated: bool,
    skipped: &[String],
    failures: &[String],
    duplicate_count: usize,
    contributor_count: usize,
    usage: Option<String>,
) -> String {
    let mut parts = vec![EXTERNAL_WEB_CONTENT_NOTICE.to_owned()];
    if hits.is_empty() {
        parts.push("No results found.".to_owned());
    } else {
        let lines = hits
            .iter()
            .map(|hit| {
                let mut line = format_source_line(&hit.source);
                if hit.providers.len() > 1 {
                    line.push_str(&format!(
                        "\n  also found by: {}",
                        hit.providers.iter().cloned().collect::<Vec<_>>().join(", ")
                    ));
                }
                line
            })
            .collect::<Vec<_>>();
        parts.push(format!("Sources:\n{}", lines.join("\n")));
        parts.push(format!(
            "Search decisions: {duplicate_count} duplicate result(s) removed; {contributor_count} provider(s) contributed."
        ));
    }
    if let Some(usage) = usage {
        parts.push(usage);
    }
    if !skipped.is_empty() {
        parts.push(format!("Skipped providers: {}", skipped.join("; ")));
    }
    if !failures.is_empty() {
        parts.push(format!("Failed providers: {}", failures.join("; ")));
    }
    if truncated {
        parts.push("(Showing the first 20 sources. Refine the query for more.)".to_owned());
    }
    parts.push(CITE_INSTRUCTION.to_owned());
    parts.join("\n\n")
}

fn usage_cost(used: &[String]) -> (Option<f64>, u32) {
    let mut known = None;
    let mut unknown = 0;
    for id in used {
        match providers::price_per_search(id).parse::<f64>() {
            Ok(price) => known = Some(known.unwrap_or(0.0) + price),
            Err(_) => unknown += 1,
        }
    }
    (known, unknown)
}

fn usage_meta(used: &[String], known: Option<f64>, unknown: u32) -> Option<Value> {
    if used.is_empty() {
        return None;
    }
    let mut usage = json!({ "providers": used });
    if let Some(known) = known {
        usage["knownCostUsd"] = json!(known);
    }
    if unknown > 0 {
        usage["unknownProviders"] = json!(unknown);
    }
    Some(json!({ "webSearchUsage": usage }))
}

fn price_text(known: Option<f64>, unknown: u32) -> String {
    match (known, unknown) {
        (Some(known), 0) => format!("price {}{known:.2}", "$"),
        (Some(known), unknown) => {
            format!(
                "price at least {}{known:.2} ({unknown} provider(s) unknown)",
                "$"
            )
        }
        (None, unknown) => format!("price unknown ({unknown} provider(s))"),
    }
}

fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or(0)
}

/// 工具改了来源 health 时，把「让宿主发 settings/changed」的旗子挂在结果 meta 上；
/// 工具里只有 data_dir，宿主收到 tool/result 再发事件（页面开着就当场刷）。
fn mark_health_changed(result: &mut ToolResult, changed: bool) {
    if !changed {
        return;
    }
    match &mut result.meta {
        Some(serde_json::Value::Object(object)) => {
            object.insert(
                "settingsChanged".to_owned(),
                serde_json::json!(["web_search"]),
            );
        }
        _ => result.meta = Some(serde_json::json!({ "settingsChanged": ["web_search"] })),
    }
}

/// 搜之前的来源状态：从设置里读持久化的最近失败/冷却。
pub(crate) fn provider_status(
    data_dir: &std::path::Path,
    id: &str,
    missing: Option<&str>,
) -> String {
    if let Some(missing) = missing {
        let key = if missing.contains("key") {
            "missing_key"
        } else {
            "missing_host"
        };
        return format!("{key} ({missing})");
    }
    let health = crate::settings::load(data_dir)
        .web_search
        .health
        .get(id)
        .cloned()
        .unwrap_or_default();
    // 「在不在冷却」只认 cooldown_until()，不再各判一次。
    if let Some(until) = cooldown_until(data_dir, id) {
        return format!("cooldown_until={until}");
    }
    if let Some(last) = health.last_failure {
        return format!("last_failure={last}");
    }
    "ready".to_owned()
}

fn failure_kind(error: &SearchError) -> FailureKind {
    match error {
        SearchError::Http(401 | 403) => FailureKind::Auth,
        SearchError::Http(429) => FailureKind::RateLimited,
        SearchError::Timeout => FailureKind::Timeout,
        _ => FailureKind::Other,
    }
}

pub(crate) fn cooldown_until(data_dir: &std::path::Path, id: &str) -> Option<u64> {
    let until = crate::settings::load(data_dir)
        .web_search
        .health
        .get(id)
        .map(|health| health.cooldown_until)
        .unwrap_or(0);
    (until > now_seconds()).then_some(until)
}

/// 记一次失败：连续 3 次进 10 分钟冷却；key 被拒只标最近失败，不进冷却。
pub(crate) fn record_failure(data_dir: &std::path::Path, id: &str, error: &SearchError) -> bool {
    let Ok(()) = crate::settings::update(data_dir, |settings| {
        let now = now_seconds();
        let entry = settings.web_search.health.entry(id.to_owned()).or_default();
        if entry.cooldown_until != 0 && entry.cooldown_until <= now {
            entry.cooldown_until = 0;
            entry.failures = 0;
        }
        if !matches!(failure_kind(error), FailureKind::Auth) {
            entry.failures += 1;
            if entry.failures >= 3 {
                entry.cooldown_until = now + 600;
                entry.failures = 0;
            }
        }
        entry.last_failure = Some(format!("{error:?}"));
    }) else {
        return false;
    };
    true
}

/// 成功一次就把连败清零；保留最近一次失败原因供来源清单显示。
pub(crate) fn record_success(data_dir: &std::path::Path, id: &str) -> bool {
    crate::settings::update(data_dir, |settings| {
        let now = now_seconds();
        let Some(entry) = settings.web_search.health.get_mut(id) else {
            return false;
        };
        if entry.cooldown_until <= now {
            entry.cooldown_until = 0;
        }
        entry.failures = 0;
        true
    })
    .unwrap_or(false)
}

#[cfg(test)]
pub(crate) fn reset_health(data_dir: &std::path::Path) {
    if let Ok(mut settings) = crate::settings::load_for_write(data_dir) {
        settings.web_search.health.clear();
        crate::settings::save(data_dir, &settings).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health(dir: &std::path::Path, id: &str) -> crate::settings::WebSearchHealth {
        crate::settings::load(dir)
            .web_search
            .health
            .get(id)
            .cloned()
            .unwrap_or_default()
    }

    #[test]
    fn rejected_key_marks_last_failure_without_a_strike() {
        let dir = tempfile::tempdir().expect("临时目录");
        record_failure(dir.path(), "exa", &SearchError::Http(401));
        let entry = health(dir.path(), "exa");
        assert_eq!(entry.failures, 0, "key 被拒不计连败");
        assert_eq!(entry.cooldown_until, 0, "key 被拒不冷却");
        assert!(entry.last_failure.is_some(), "要标最近失败过");
    }

    #[test]
    fn three_failures_open_a_ten_minute_cooldown() {
        let dir = tempfile::tempdir().expect("临时目录");
        for _ in 0..3 {
            record_failure(dir.path(), "exa", &SearchError::Http(429));
        }
        let until = cooldown_until(dir.path(), "exa").expect("第三次后进冷却");
        let now = now_seconds();
        assert!(
            until >= now + 590 && until <= now + 610,
            "冷却 10 分钟：{until} vs {now}"
        );
        assert_eq!(health(dir.path(), "exa").failures, 0, "进冷却后连败清零");
    }

    #[test]
    fn a_success_resets_the_failure_streak() {
        let dir = tempfile::tempdir().expect("临时目录");
        record_failure(dir.path(), "exa", &SearchError::Http(500));
        record_failure(dir.path(), "exa", &SearchError::Http(500));
        assert_eq!(health(dir.path(), "exa").failures, 2);
        record_success(dir.path(), "exa");
        assert_eq!(health(dir.path(), "exa").failures, 0);
        assert_eq!(cooldown_until(dir.path(), "exa"), None);
    }

    /// 并发写同一份 settings 的 health 不能丢：5 次失败里第 3 次进冷却清零，剩 2。
    #[test]
    fn concurrent_health_writes_are_serialized() {
        let dir = tempfile::tempdir().expect("临时目录");
        let path = dir.path().to_path_buf();
        std::thread::scope(|scope| {
            for _ in 0..5 {
                scope.spawn(|| {
                    record_failure(&path, "exa", &SearchError::Http(500));
                });
            }
        });
        assert_eq!(
            health(dir.path(), "exa").failures,
            2,
            "5 次写不能丢成 0/1/3"
        );
    }

    #[test]
    fn health_change_marks_tool_result_meta() {
        let mut result = ToolResult::success("call".to_owned(), "ok".to_owned());
        mark_health_changed(&mut result, false);
        assert!(result.meta.is_none(), "没改 health 不挂旗");
        mark_health_changed(&mut result, true);
        assert_eq!(
            result.meta.expect("要有 meta")["settingsChanged"],
            serde_json::json!(["web_search"])
        );
    }
}

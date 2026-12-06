//! 监控消耗/诊断的服务端现算事实。只读任务库和会话日志，不新建采集。

use std::path::Path;

use std::collections::{BTreeMap, HashMap};

use chrono::{Datelike, Duration, TimeZone, Utc};
use chrono_tz::Tz;
use credentials::ConnectionInfo;
use model::Usage;
use session::EventKind;
use tasks::{Stage, Store, Task, TaskId};

use crate::protocol::{
    MonitorAnomaly, MonitorAttempt, MonitorContextParts, MonitorDay, MonitorDayGroup,
    MonitorProject, MonitorProjectRings, MonitorRange, MonitorRings, MonitorRunning,
    MonitorSnapshotResponse, MonitorTaskInfo, MonitorTaskRequest, MonitorTaskResponse,
    MonitorTaskSummary, MonitorTodo, MonitorUsageRow,
};
use crate::{ServiceError, stats};

struct Agg {
    connections: Vec<ConnectionInfo>,
    catalog: std::sync::Arc<model::catalog::CatalogSnapshot>,
    models: Vec<MonitorUsageRow>,
    tools: Vec<MonitorUsageRow>,
    commands: Vec<MonitorUsageRow>,
    tasks: Vec<MonitorTaskSummary>,
    anomalies: Vec<MonitorAnomaly>,
    days: BTreeMap<String, MonitorDay>,
    project_labels: HashMap<String, String>,
}

/// 花费/排行的归属：项目、个人任务、Kind 对话（后两者 projectId 都空，靠 label 区分）。
#[derive(Debug, Clone)]
enum CostGroup {
    Project(String),
    Personal,
    Kind,
}

impl CostGroup {
    fn project_id(&self) -> Option<&str> {
        match self {
            CostGroup::Project(id) => Some(id),
            CostGroup::Personal | CostGroup::Kind => None,
        }
    }

    fn label(&self, labels: &HashMap<String, String>) -> String {
        match self {
            CostGroup::Project(id) => labels.get(id).cloned().unwrap_or_else(|| id.clone()),
            CostGroup::Personal => "个人".to_owned(),
            CostGroup::Kind => "Kind 对话".to_owned(),
        }
    }
}

/// 范围起点这一刻的轮内计价身份。
///
/// 日期裁的是「哪些用量算账」，不裁「这笔用量是谁定的价」：起点前最后一条
/// `session/model` 决定范围内第一次请求按哪个连接/模型算。和 `session_stats` 同一套
/// 轮内冻结语义：`session/model` 只算待生效，到下一个 `turn/start` 才生效。
struct RoundStart {
    /// 起点这一刻已经生效的连接/模型。
    selection: session::ModelSelection,
    /// 起点前最后一条还没被 `turn/start` 应用的 `session/model`（原样事件，不另造）。
    pending: Option<session::Event>,
}

impl RoundStart {
    fn at(events: &[session::Event], start: u64, base: &session::ModelSelection) -> Self {
        let mut round = Self {
            selection: base.clone(),
            pending: None,
        };
        for event in events {
            if event.time >= start {
                continue;
            }
            match &event.kind {
                EventKind::TurnStart { .. } => {
                    if let Some(EventKind::SessionModel {
                        connection,
                        model,
                        effort_wanted,
                    }) = round.pending.take().map(|pending| pending.kind)
                    {
                        round.selection.connection = connection;
                        round.selection.model = model;
                        round.selection.effort_wanted = effort_wanted;
                    }
                }
                EventKind::SessionModel { .. } => round.pending = Some(event.clone()),
                _ => {}
            }
        }
        round
    }

    /// 范围内的切片，前面接上起点前还挂着的选择。这条事件没有用量，不会多算一笔账；
    /// `session_stats` 和 `add_events` 拿到同一份切片，轮内冻结各自走同一套。
    fn in_range(&self, events: Vec<session::Event>) -> Vec<session::Event> {
        match &self.pending {
            Some(pending) => std::iter::once(pending.clone()).chain(events).collect(),
            None => events,
        }
    }
}

/// 监控消耗：按用户时区口径现算全部任务；Kind 对话不在任务库里，暂不混入。
#[allow(clippy::too_many_arguments)]
pub(crate) fn snapshot(
    store: &Store,
    data_dir: &Path,
    range: MonitorRange,
    timezone: &str,
    project_labels: &HashMap<String, String>,
    running: &[String],
    running_request_at: &HashMap<String, u64>,
    seats: u64,
    kind_events: &[session::Event],
    model_settings: &crate::model_settings_cache::ModelSettingsCache,
) -> Result<MonitorSnapshotResponse, ServiceError> {
    let now = Utc::now();
    let tz: Tz = timezone.parse().unwrap_or(chrono_tz::UTC);
    let start = range_start(range, timezone, now.timestamp_millis());
    let keyring = credentials::Keyring::open_read_only(data_dir.to_path_buf(), None).ok();
    let connections = keyring
        .as_ref()
        .map(|keyring| keyring.view().connections)
        .unwrap_or_default();
    let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
    let tasks = store
        .all_tasks()
        .map_err(|error| ServiceError::TaskUnavailable(format!("任务读不出来：{error}")))?;
    let mut agg = Agg {
        connections,
        catalog,
        models: Vec::new(),
        tools: Vec::new(),
        commands: Vec::new(),
        tasks: Vec::new(),
        anomalies: Vec::new(),
        days: BTreeMap::new(),
        project_labels: project_labels.clone(),
    };
    let mut rings = MonitorRings::default();
    let mut project_rings: HashMap<String, MonitorRings> = HashMap::new();
    let mut personal_rings = MonitorRings::default();
    for task in tasks {
        let Some(summary) = agg.add_task(
            store,
            data_dir,
            &task,
            start,
            tz,
            running
                .contains(&task.id.as_str().to_owned())
                .then_some(true),
            running_request_at.get(task.id.as_str()).copied(),
            &mut rings,
            &mut project_rings,
            &mut personal_rings,
            model_settings,
        )?
        else {
            continue;
        };
        agg.tasks.push(summary);
    }
    if !kind_events.is_empty() {
        let filtered: Vec<session::Event> = kind_events
            .iter()
            .filter(|event| event.time >= start as u64)
            .cloned()
            .collect();
        if !filtered.is_empty() {
            let base = session::last_model_selection(kind_events).unwrap_or_else(|| {
                session::ModelSelection {
                    connection: "deepseek".to_owned(),
                    model: "deepseek-flash".to_owned(),
                    effort_wanted: "high".to_owned(),
                }
            });
            let round = RoundStart::at(kind_events, start as u64, &base);
            let priced = round.in_range(filtered);
            let stats = stats::session_stats(
                &priced,
                &agg.connections,
                &agg.catalog,
                &round.selection,
                0,
                0,
            );
            match (rings.cost_usd, stats.cost_usd) {
                (Some(left), Some(right)) => rings.cost_usd = Some(left + right),
                (None, Some(right)) => rings.cost_usd = Some(right),
                _ => {}
            }
            rings.unpriced |= stats.unpriced;
            agg.add_events(
                &priced,
                None,
                &CostGroup::Kind,
                &round.selection,
                tz,
                &mut rings,
            );
        }
    }
    let mut running_tasks = Vec::new();
    let mut queue = Vec::new();
    for task in &agg.tasks {
        if task.running {
            running_tasks.push(task.clone());
        }
        if task.state == "pending" {
            queue.push(task.clone());
        }
    }
    // 做梦只进消耗合计/环：自己的会话不在任务库里，按 dream_run 的 usage_json 补。
    if let Ok(memory) = memory::MemoryStore::open(data_dir.join("memory.sqlite"))
        && let Ok(runs) = memory.dream_runs(10_000)
    {
        for run in runs {
            if run.started_at < start {
                continue;
            }
            // 没有用量的 failed/running 行不装成 0：监控不出一行，记忆页仍显示这条记录。
            let Ok(usage) = serde_json::from_str::<Usage>(&run.usage_json) else {
                continue;
            };
            if usage.is_empty() {
                continue;
            }
            let cost = stats::dream_usage_cost_in(
                &run.usage_json,
                &run.report_json,
                &agg.connections,
                &agg.catalog,
                &run.model,
            );
            rings.tokens = rings
                .tokens
                .saturating_add(usage.input_tokens.unwrap_or(0))
                .saturating_add(usage.output_tokens.unwrap_or(0));
            match (rings.cost_usd, cost) {
                (Some(left), Some(right)) => rings.cost_usd = Some(left + right),
                (None, Some(right)) => rings.cost_usd = Some(right),
                _ => {}
            }
            rings.unpriced |= cost.is_none() && has_usage(&usage);
            // 用量页单列「做梦」：模型排行一行、每日组一组；不和任务/Kind 的行混。
            agg.add_usage(&run.model, &usage, cost, &CostGroup::Personal, true);
            agg.add_dream_day(tz, run.started_at as u64, &usage, cost);
        }
    }
    // 按项目的环同理算「在忙」。
    for ring in project_rings.values_mut() {
        ring.busy_ms = ring
            .request_ms
            .saturating_add(ring.tool_ms)
            .saturating_add(ring.command_ms);
    }
    // 个人任务的环同样算「在忙」（无项目、不含 Kind）。
    personal_rings.busy_ms = personal_rings
        .request_ms
        .saturating_add(personal_rings.tool_ms)
        .saturating_add(personal_rings.command_ms);
    // 「在忙」= 时间环五段之和里能采到的请求+工具+命令（等首字/没采到由前端按事实算）。
    rings.busy_ms = rings
        .request_ms
        .saturating_add(rings.tool_ms)
        .saturating_add(rings.command_ms);
    let models = std::mem::take(&mut agg.models);
    let tools = std::mem::take(&mut agg.tools);
    let commands = std::mem::take(&mut agg.commands);
    fill_days(&mut agg.days, range, tz, now.timestamp_millis());
    let mut anomalies = agg.anomalies;
    anomalies.sort_by(|a, b| a.kind.cmp(&b.kind));
    let anomalous = anomalies.len() as u64;
    Ok(MonitorSnapshotResponse {
        range,
        timezone: timezone.to_owned(),
        generated_at: now.timestamp_millis(),
        days: agg.days.into_values().collect(),
        tasks: agg.tasks,
        projects: Vec::<MonitorProject>::new(),
        models,
        tools,
        commands,
        rings,
        personal_rings,
        project_rings: {
            let mut rows: Vec<MonitorProjectRings> = project_rings
                .into_iter()
                .map(|(project_id, rings)| MonitorProjectRings { project_id, rings })
                .collect();
            rows.sort_by(|left, right| left.project_id.cmp(&right.project_id));
            rows
        },
        anomalies,
        running: MonitorRunning {
            seats,
            running: running_tasks.len() as u64,
            queue: queue.len() as u64,
            anomalous,
            tasks: running_tasks,
        },
        queue,
    })
}

/// 时间环的事实部分（token / 生成 / 工具 / 命令时长），与分组无关；
/// 全站环和按项目的环用同一份算法，别各算一遍。
fn accumulate_rings(events: &[session::Event], rings: &mut MonitorRings) {
    let mut step_at = 0_u64;
    let mut calls: HashMap<String, (u64, bool)> = HashMap::new();
    for event in events {
        match &event.kind {
            EventKind::StepStart { .. } => step_at = event.time,
            EventKind::AssistantMessage {
                usage: Some(usage), ..
            } => {
                rings.tokens = rings
                    .tokens
                    .saturating_add(usage.input_tokens.unwrap_or(0))
                    .saturating_add(usage.output_tokens.unwrap_or(0));
                if step_at > 0 {
                    rings.request_ms = rings
                        .request_ms
                        .saturating_add(event.time.saturating_sub(step_at));
                }
            }
            // 没有可见消息的失败尝试也可能已经出站并报了用量：token 是同一笔事实，
            // 和消息一样进环；没有 usage 帧就不动（不造 0）。
            EventKind::AssistantAttempt { stream, .. } => {
                if let Some(usage) = stats::usage_from_attempt_stream(stream) {
                    rings.tokens = rings
                        .tokens
                        .saturating_add(usage.input_tokens.unwrap_or(0))
                        .saturating_add(usage.output_tokens.unwrap_or(0));
                }
            }
            EventKind::ToolCall { call_id, name, .. } => {
                calls.insert(call_id.clone(), (event.time, name == "bash"));
            }
            EventKind::ToolResult { message, .. } => {
                if let Some(call_id) = message.tool_call_id.as_deref()
                    && let Some((started, bash)) = calls.remove(call_id)
                {
                    let delta = event.time.saturating_sub(started);
                    if bash {
                        rings.command_ms = rings.command_ms.saturating_add(delta);
                    } else {
                        rings.tool_ms = rings.tool_ms.saturating_add(delta);
                    }
                }
            }
            _ => {}
        }
    }
}

impl Agg {
    #[allow(clippy::too_many_arguments)]
    fn add_task(
        &mut self,
        store: &Store,
        data_dir: &Path,
        task: &Task,
        start: i64,
        tz: Tz,
        running: Option<bool>,
        in_flight_request_at: Option<u64>,
        rings: &mut MonitorRings,
        project_rings: &mut HashMap<String, MonitorRings>,
        personal_rings: &mut MonitorRings,
        model_settings: &crate::model_settings_cache::ModelSettingsCache,
    ) -> Result<Option<MonitorTaskSummary>, ServiceError> {
        let selection = session::ModelSelection {
            connection: task.model.connection.clone(),
            model: task.model.model.clone(),
            effort_wanted: task.model.effort_wanted.clone(),
        };
        let mut summary = MonitorTaskSummary {
            task_id: task.id.as_str().to_owned(),
            title: task.title.clone(),
            state: "pending".to_owned(),
            model: task.model.model.clone(),
            project_id: task.project_id.clone(),
            attempt_id: task.latest_attempt().map(|attempt| attempt.id.0),
            running: running.unwrap_or(false),
            started_at: task.latest_attempt().map(|attempt| attempt.started_at),
            ended_at: task.latest_attempt().and_then(|attempt| attempt.ended_at),
            requests: 0,
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: None,
            unpriced: false,
            tool_calls: 0,
            context_used: 0,
            context_window: 0,
        };
        summary.state = store
            .stage(&task.id)
            .map(stage_name)
            .unwrap_or_else(|_| "pending".to_owned());
        let group = match task.project_id.clone() {
            Some(id) => CostGroup::Project(id),
            None => CostGroup::Personal,
        };
        let mut latest_events = Vec::new();
        let mut task_events = Vec::new();
        for attempt in task.runs.iter().flat_map(|run| &run.attempts) {
            let Some(conversation) = &attempt.conversation else {
                continue;
            };
            let session_id = session::SessionId::parse(conversation.as_str()).map_err(|error| {
                ServiceError::TaskUnavailable(format!("会话 id 不合法：{error}"))
            })?;
            let Ok(store) = session::SessionStore::open_read_only(data_dir, &session_id) else {
                continue;
            };
            let all = store.events().to_vec();
            let round = RoundStart::at(&all, start as u64, &selection);
            let filtered: Vec<session::Event> = all
                .iter()
                .filter(|event| event.time >= start as u64)
                .cloned()
                .collect();
            task_events.extend(filtered.iter().cloned());
            if !all.is_empty() {
                latest_events = all;
            }
            summary.requests += assistant_count(&filtered);
            let priced = round.in_range(filtered);
            let stats = stats::session_stats(
                &priced,
                &self.connections,
                &self.catalog,
                &round.selection,
                0,
                0,
            );
            summary.input_tokens += stats.input_tokens;
            summary.output_tokens += stats.output_tokens;
            match (summary.cost_usd, stats.cost_usd) {
                (Some(left), Some(right)) => summary.cost_usd = Some(left + right),
                (None, Some(right)) => summary.cost_usd = Some(right),
                _ => {}
            }
            summary.unpriced |= stats.unpriced;
            match (rings.cost_usd, stats.cost_usd) {
                (Some(left), Some(right)) => rings.cost_usd = Some(left + right),
                (None, Some(right)) => rings.cost_usd = Some(right),
                _ => {}
            }
            rings.unpriced |= stats.unpriced;
            if let Some(project_id) = task.project_id.as_deref() {
                let project_ring = project_rings.entry(project_id.to_owned()).or_default();
                accumulate_rings(&priced, project_ring);
                match (project_ring.cost_usd, stats.cost_usd) {
                    (Some(left), Some(right)) => project_ring.cost_usd = Some(left + right),
                    (None, Some(right)) => project_ring.cost_usd = Some(right),
                    _ => {}
                }
                project_ring.unpriced |= stats.unpriced;
            } else {
                accumulate_rings(&priced, personal_rings);
                match (personal_rings.cost_usd, stats.cost_usd) {
                    (Some(left), Some(right)) => personal_rings.cost_usd = Some(left + right),
                    (None, Some(right)) => personal_rings.cost_usd = Some(right),
                    _ => {}
                }
                personal_rings.unpriced |= stats.unpriced;
            }
            self.add_events(
                &priced,
                Some(task.id.as_str()),
                &group,
                &round.selection,
                tz,
                rings,
            );
        }
        if let Some(anomaly) = longest_request_anomaly(
            &task_events,
            task.id.as_str(),
            running.unwrap_or(false),
            in_flight_request_at,
            Utc::now().timestamp_millis().max(0) as u64,
        ) {
            self.anomalies.push(anomaly);
        }
        summary.tool_calls = latest_events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::ToolCall { .. }))
            .count() as u64;
        summary.context_used = context_used(&latest_events);
        // 任务行可能还是旧连接；日志里有这次 Attempt 实际选中的连接时以它为准。
        let current =
            session::last_model_selection(&latest_events).unwrap_or_else(|| selection.clone());
        summary.model = current.model.clone();
        summary.context_window =
            crate::session_select::model_context_window(data_dir, None, &current, model_settings)
                .unwrap_or(0);
        if summary.requests == 0 && summary.input_tokens == 0 {
            return Ok(None);
        }
        Ok(Some(summary))
    }

    fn add_events(
        &mut self,
        events: &[session::Event],
        task_id: Option<&str>,
        group: &CostGroup,
        selection: &session::ModelSelection,
        tz: Tz,
        rings: &mut MonitorRings,
    ) {
        let project_id = group.project_id().map(str::to_owned);
        // 按会话日志切换连接：session/model 到下一个 TurnStart 才生效，和 session_stats 同口径。
        let mut round_connection = selection.connection.clone();
        let mut round_model = selection.model.clone();
        let mut pending_selection: Option<(String, String)> = None;
        for event in events {
            match &event.kind {
                EventKind::StepStart { .. } => {}
                EventKind::TurnStart { .. } => {
                    if let Some((connection, model)) = pending_selection.take() {
                        round_connection = connection;
                        round_model = model;
                    }
                }
                EventKind::SessionModel {
                    connection, model, ..
                } => {
                    pending_selection = Some((connection.clone(), model.clone()));
                }
                EventKind::AssistantMessage {
                    message,
                    usage: Some(usage),
                    ..
                } => {
                    let model_name = match &message.source {
                        model::MessageSource::Model { model, .. } => model.clone(),
                        _ => round_model.clone(),
                    };
                    let cost = self.price(&round_connection, &model_name, usage);
                    self.add_usage(&model_name, usage, cost, group, false);
                    self.add_day_usage(tz, event.time, usage, cost, group);
                }
                // 失败/取消的尝试没有可见消息，但流里可能已经有厂商报的用量。和
                // session_stats 一样按这一轮实际生效的连接/模型记一次；没帧就跳过。
                EventKind::AssistantAttempt { stream, .. } => {
                    let Some(usage) = stats::usage_from_attempt_stream(stream) else {
                        continue;
                    };
                    let cost = self.price(&round_connection, &round_model, &usage);
                    self.add_usage(&round_model, &usage, cost, group, false);
                    self.add_day_usage(tz, event.time, &usage, cost, group);
                }
                EventKind::CompactionSummary {
                    connection,
                    model: compaction_model,
                    usage: Some(usage),
                    ..
                } => {
                    // 压缩指定了别的连接时按事件里的连接；旧事件退回这一轮对话连接。
                    let connection = connection.as_deref().unwrap_or(round_connection.as_str());
                    let cost = self.price(connection, compaction_model, usage);
                    self.add_usage(compaction_model, usage, cost, group, false);
                    self.add_day_usage(tz, event.time, usage, cost, group);
                }
                EventKind::BackgroundUsage {
                    connection,
                    model,
                    usage,
                    ..
                } => {
                    let cost = self.price(connection, model, usage);
                    self.add_usage(model, usage, cost, group, false);
                    self.add_day_usage(tz, event.time, usage, cost, group);
                }
                EventKind::ToolResult {
                    meta: Some(meta), ..
                } => {
                    // 看图工具的结果 meta 带这次请求的实际连接/模型/用量；和自动看图一样
                    // 算进触发它的会话/任务。
                    for (connection, model, usage) in stats::vision_usage_entries(meta) {
                        let cost = self.price(&connection, &model, &usage);
                        self.add_usage(&model, &usage, cost, group, false);
                        self.add_day_usage(tz, event.time, &usage, cost, group);
                    }
                }
                EventKind::ToolCall { name, .. } => {
                    add_tool(
                        &mut self.tools,
                        name,
                        project_id.clone(),
                        matches!(group, CostGroup::Kind),
                        event.time,
                    );
                    self.add_day_count(tz, event.time, true);
                }
                _ => {}
            }
        }
        for fact in crate::commands::command_facts(events) {
            add_command(
                &mut self.commands,
                &fact.program,
                project_id.clone(),
                matches!(group, CostGroup::Kind),
                fact.failed,
                fact.duration_ms,
            );
            self.add_day_count(tz, fact.time, false);
        }
        for repeat in crate::commands::repeated_commands(events) {
            self.anomalies.push(MonitorAnomaly {
                kind: "same-command".to_owned(),
                task_id: task_id.map(str::to_owned),
                detail: format!("连跑 {} 次，结果一样：{}", repeat.count, repeat.command),
            });
        }
        accumulate_rings(events, rings);
        rings.unpriced |= self.models.iter().any(|row| row.unpriced);
    }

    fn price(&self, connection_id: &str, model: &str, usage: &Usage) -> Option<f64> {
        let connection = self
            .connections
            .iter()
            .find(|connection| connection.id == connection_id)?;
        let price = stats::effective_price(connection, &self.catalog, model)?;
        stats::usage_cost_usd(usage, &price)
    }

    fn add_day_usage(
        &mut self,
        tz: Tz,
        time: u64,
        usage: &Usage,
        cost: Option<f64>,
        group: &CostGroup,
    ) {
        let label = group.label(&self.project_labels);
        let project = group.project_id().map(str::to_owned);
        let day = self.day_entry(tz, time);
        day.requests += 1;
        day.input_tokens += usage.input_tokens.unwrap_or(0);
        day.output_tokens += usage.output_tokens.unwrap_or(0);
        match (day.cost_usd, cost) {
            (Some(left), Some(right)) => day.cost_usd = Some(left + right),
            (None, Some(right)) => day.cost_usd = Some(right),
            _ => {}
        }
        if cost.is_none() && has_usage(usage) {
            day.unpriced += 1;
        }
        let group_entry = day
            .groups
            .iter_mut()
            .find(|item| item.project_id.as_deref() == project.as_deref() && item.label == label);
        if let Some(item) = group_entry {
            item.unpriced += u64::from(cost.is_none() && has_usage(usage));
            match (item.cost_usd, cost) {
                (Some(left), Some(right)) => item.cost_usd = Some(left + right),
                (None, Some(right)) => item.cost_usd = Some(right),
                _ => {}
            }
            return;
        }
        day.groups.push(MonitorDayGroup {
            project_id: project,
            label,
            is_dream: false,
            usage_kind: None,
            cost_usd: cost,
            unpriced: u64::from(cost.is_none() && has_usage(usage)),
        });
    }

    /// 做梦按每次记录的天落一根柱：单列一组「做梦」，同时计入当天合计一次。
    fn add_dream_day(&mut self, tz: Tz, time: u64, usage: &Usage, cost: Option<f64>) {
        let day = self.day_entry(tz, time);
        day.requests += 1;
        day.input_tokens += usage.input_tokens.unwrap_or(0);
        day.output_tokens += usage.output_tokens.unwrap_or(0);
        match (day.cost_usd, cost) {
            (Some(left), Some(right)) => day.cost_usd = Some(left + right),
            (None, Some(right)) => day.cost_usd = Some(right),
            _ => {}
        }
        if cost.is_none() && has_usage(usage) {
            day.unpriced += 1;
        }
        if let Some(item) = day
            .groups
            .iter_mut()
            .find(|item| item.project_id.is_none() && item.is_dream)
        {
            item.unpriced += u64::from(cost.is_none() && has_usage(usage));
            match (item.cost_usd, cost) {
                (Some(left), Some(right)) => item.cost_usd = Some(left + right),
                (None, Some(right)) => item.cost_usd = Some(right),
                _ => {}
            }
            return;
        }
        day.groups.push(MonitorDayGroup {
            project_id: None,
            label: "做梦".to_owned(),
            is_dream: true,
            usage_kind: Some("dream".to_owned()),
            cost_usd: cost,
            unpriced: u64::from(cost.is_none() && has_usage(usage)),
        });
    }

    fn add_day_count(&mut self, tz: Tz, time: u64, tool: bool) {
        let day = self.day_entry(tz, time);
        if tool {
            day.tool_calls += 1;
        } else {
            day.command_calls += 1;
        }
    }

    fn day_entry(&mut self, tz: Tz, time: u64) -> &mut MonitorDay {
        let key = day_key(tz, time);
        self.days.entry(key.clone()).or_insert(MonitorDay {
            day: key,
            cost_usd: None,
            unpriced: 0,
            input_tokens: 0,
            output_tokens: 0,
            requests: 0,
            tool_calls: 0,
            command_calls: 0,
            groups: Vec::new(),
        })
    }

    fn add_usage(
        &mut self,
        key: &str,
        usage: &Usage,
        cost: Option<f64>,
        group: &CostGroup,
        is_dream: bool,
    ) {
        let project_id = group.project_id().map(str::to_owned);
        let is_kind = matches!(group, CostGroup::Kind);
        if let Some(row) = self.models.iter_mut().find(|row| {
            row.key == key
                && row.project_id == project_id
                && row.is_kind == is_kind
                && row.is_dream == is_dream
        }) {
            row.requests += 1;
            row.input_tokens += usage.input_tokens.unwrap_or(0);
            row.output_tokens += usage.output_tokens.unwrap_or(0);
            row.cache_read_tokens += usage.cache_read_input_tokens.unwrap_or(0);
            row.cache_write_tokens += usage.cache_creation_input_tokens.unwrap_or(0);
            match (row.cost_usd, cost) {
                (Some(left), Some(right)) => row.cost_usd = Some(left + right),
                (None, Some(right)) => row.cost_usd = Some(right),
                _ => {}
            }
            row.unpriced |= cost.is_none() && has_usage(usage);
            return;
        }
        self.models.push(MonitorUsageRow {
            key: key.to_owned(),
            label: key.to_owned(),
            project_id,
            is_kind,
            is_dream,
            usage_kind: is_dream.then(|| "dream".to_owned()),
            requests: 1,
            input_tokens: usage.input_tokens.unwrap_or(0),
            output_tokens: usage.output_tokens.unwrap_or(0),
            cache_read_tokens: usage.cache_read_input_tokens.unwrap_or(0),
            cache_write_tokens: usage.cache_creation_input_tokens.unwrap_or(0),
            cost_usd: cost,
            unpriced: cost.is_none() && has_usage(usage),
            last_used_at: None,
            failed: None,
            duration_ms: None,
        });
    }
}

fn add_tool(
    rows: &mut Vec<MonitorUsageRow>,
    key: &str,
    project_id: Option<String>,
    is_kind: bool,
    at: u64,
) {
    let at = i64::try_from(at).unwrap_or(i64::MAX);
    if let Some(row) = rows
        .iter_mut()
        .find(|row| row.key == key && row.project_id == project_id && row.is_kind == is_kind)
    {
        row.requests += 1;
        row.last_used_at = Some(row.last_used_at.map_or(at, |old| old.max(at)));
        return;
    }
    rows.push(MonitorUsageRow {
        key: key.to_owned(),
        label: key.to_owned(),
        project_id,
        is_kind,
        is_dream: false,
        usage_kind: None,
        requests: 1,
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_usd: None,
        unpriced: false,
        last_used_at: Some(at),
        failed: None,
        duration_ms: None,
    });
}

fn add_command(
    rows: &mut Vec<MonitorUsageRow>,
    key: &str,
    project_id: Option<String>,
    is_kind: bool,
    failed: bool,
    duration_ms: u64,
) {
    if let Some(row) = rows
        .iter_mut()
        .find(|row| row.key == key && row.project_id == project_id && row.is_kind == is_kind)
    {
        row.requests += 1;
        row.failed = Some(row.failed.unwrap_or(0).saturating_add(u64::from(failed)));
        row.duration_ms = Some(row.duration_ms.unwrap_or(0).saturating_add(duration_ms));
        return;
    }
    rows.push(MonitorUsageRow {
        key: key.to_owned(),
        label: key.to_owned(),
        project_id,
        is_kind,
        is_dream: false,
        usage_kind: None,
        requests: 1,
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_usd: None,
        unpriced: false,
        last_used_at: None,
        failed: Some(u64::from(failed)),
        duration_ms: Some(duration_ms),
    });
}

/// 监控诊断：一个任务/Attempt 的 attempts、五块、todo、事件；Kind 没有任务，查不到就是找错对象。
pub(crate) fn task(
    store: &Store,
    data_dir: &Path,
    request: MonitorTaskRequest,
    running: bool,
) -> Result<MonitorTaskResponse, ServiceError> {
    let task = store
        .task(&TaskId::from(request.task_id.as_str()))
        .map_err(|error| ServiceError::TaskUnavailable(format!("任务读不出来：{error}")))?
        .ok_or_else(|| ServiceError::TaskUnavailable("Kind 不诊断，只能看任务".to_owned()))?;
    let selection = session::ModelSelection {
        connection: task.model.connection.clone(),
        model: task.model.model.clone(),
        effort_wanted: task.model.effort_wanted.clone(),
    };
    let keyring = credentials::Keyring::open_read_only(data_dir.to_path_buf(), None).ok();
    let connections = keyring
        .as_ref()
        .map(|keyring| keyring.view().connections)
        .unwrap_or_default();
    let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
    let mut attempts = Vec::new();
    let mut wanted_events = Vec::new();
    for attempt in task.runs.iter().flat_map(|run| &run.attempts) {
        let mut events = Vec::new();
        if let Some(conversation) = &attempt.conversation
            && let Ok(session_id) = session::SessionId::parse(conversation.as_str())
            && let Ok(session) = session::SessionStore::open_read_only(data_dir, &session_id)
        {
            events = session.events().to_vec();
        }
        let requests = assistant_count(&events);
        // 每个 Attempt 的花费按它自己的会话日志 usage + 同一套价格口径现算；
        // session_stats 逐轮认日志里的 session/model，旧任务行没有事件时用任务行。
        let attempt_stats = stats::session_stats(&events, &connections, &catalog, &selection, 0, 0);
        attempts.push(MonitorAttempt {
            attempt_id: attempt.id.0,
            started_at: attempt.started_at,
            ended_at: attempt.ended_at,
            session_id: attempt
                .conversation
                .as_ref()
                .map(|conversation| conversation.as_str().to_owned()),
            requests,
            input_tokens: attempt_stats.input_tokens,
            output_tokens: attempt_stats.output_tokens,
            cost_usd: attempt_stats.cost_usd,
            unpriced: attempt_stats.unpriced,
        });
        if request.attempt_id.is_none() || request.attempt_id == Some(attempt.id.0) {
            wanted_events = events;
        }
    }
    let context_parts = wanted_events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::AssistantMessage {
                context_parts: Some(parts),
                ..
            }
            | EventKind::AssistantAttempt {
                context_parts: Some(parts),
                ..
            } => Some(MonitorContextParts {
                fixed_block: parts.fixed_block,
                tool_definitions: parts.tool_definitions,
                task_book_messages: parts.task_book_messages,
                model_replies: parts.model_replies,
                tool_results: parts.tool_results,
            }),
            _ => None,
        });
    let todo = session::last_todos(&wanted_events)
        .unwrap_or_default()
        .into_iter()
        .map(|item| MonitorTodo {
            content: item.content,
            status: item.status.as_str().to_owned(),
        })
        .collect();
    let events = wanted_events
        .iter()
        .map(crate::events::service_event)
        .collect();
    Ok(MonitorTaskResponse {
        task: MonitorTaskInfo {
            task_id: task.id.as_str().to_owned(),
            title: task.title.clone(),
            state: store
                .stage(&task.id)
                .map(stage_name)
                .unwrap_or_else(|_| "pending".to_owned()),
            model: selection.model,
            project_id: task.project_id.clone(),
            running,
            write_scope: task
                .write_scope
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
        },
        attempts,
        context_parts,
        todo,
        events,
    })
}

fn assistant_count(events: &[session::Event]) -> u64 {
    events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::AssistantMessage { .. }))
        .count() as u64
}

fn context_used(events: &[session::Event]) -> u64 {
    for event in events.iter().rev() {
        if let EventKind::AssistantMessage {
            usage: Some(usage), ..
        } = &event.kind
        {
            return usage.input_tokens.unwrap_or(0)
                + usage.cache_read_input_tokens.unwrap_or(0)
                + usage.cache_creation_input_tokens.unwrap_or(0);
        }
    }
    0
}

/// 本次请求 vs 同任务此前已完成请求最长；只写事实，不设阈值。
fn longest_request_anomaly(
    events: &[session::Event],
    task_id: &str,
    running: bool,
    in_flight_request_at: Option<u64>,
    now_ms: u64,
) -> Option<MonitorAnomaly> {
    let mut timings: Vec<(u64, u64)> = events
        .iter()
        .filter_map(|event| {
            stats::request_duration_ms(event).map(|duration| (event.time, duration))
        })
        .collect();
    timings.sort_by_key(|(time, _)| *time);
    let (current, prior, suffix) = if running {
        // 在飞：用 agent 内存里的 requestAt→现在；没有 requestAt 就没有可比。
        let request_at = in_flight_request_at?;
        let current = now_ms.saturating_sub(request_at);
        let prior = timings.iter().map(|(_, duration)| *duration).max()?;
        (current, prior, "（在飞）")
    } else {
        let (_, current) = *timings.last()?;
        let prior = timings[..timings.len().saturating_sub(1)]
            .iter()
            .map(|(_, duration)| *duration)
            .max()?;
        (current, prior, "")
    };
    // 只有本次严格超过同任务此前最长才写事实；没有可比/不超都不出。
    if current <= prior {
        return None;
    }
    Some(MonitorAnomaly {
        kind: "request-longest".to_owned(),
        task_id: Some(task_id.to_owned()),
        detail: format!(
            "本次 {}{suffix}，此前最长 {}",
            human_duration(current),
            human_duration(prior)
        ),
    })
}

/// 服务端写人话时长：毫秒/秒/分钟。
fn human_duration(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}毫秒")
    } else if ms < 10_000 {
        format!("{:.1}秒", ms as f64 / 1_000.0)
    } else if ms < 60_000 {
        format!("{}秒", ms / 1_000)
    } else {
        let minutes = ms / 60_000;
        let seconds = (ms % 60_000) / 1_000;
        format!("{minutes}分{seconds:02}秒")
    }
}

fn has_usage(usage: &Usage) -> bool {
    usage.input_tokens.unwrap_or(0) + usage.output_tokens.unwrap_or(0) > 0
}

fn stage_name(stage: Stage) -> String {
    match stage {
        Stage::NeedsConditions => "needs_conditions",
        Stage::Pending => "pending",
        Stage::Running => "running",
        Stage::ReadyForReview => "ready_for_review",
        Stage::RequirementMet => "requirement_met",
        Stage::Closed => "closed",
    }
    .to_owned()
}

/// 范围内每天都给一根柱；没事件的天留空（不伪造 0 之外的账）。
fn fill_days(days: &mut BTreeMap<String, MonitorDay>, range: MonitorRange, tz: Tz, now_ms: i64) {
    let start = Utc
        .timestamp_millis_opt(range_start(range, tz.name(), now_ms))
        .single();
    let Some(start) = start else { return };
    let today = Utc
        .timestamp_millis_opt(now_ms)
        .single()
        .map(|now| now.with_timezone(&tz).date_naive());
    let Some(today) = today else { return };
    let mut date = start.with_timezone(&tz).date_naive();
    while date <= today {
        let key = date.format("%Y-%m-%d").to_string();
        days.entry(key.clone()).or_insert(MonitorDay {
            day: key,
            cost_usd: None,
            unpriced: 0,
            input_tokens: 0,
            output_tokens: 0,
            requests: 0,
            tool_calls: 0,
            command_calls: 0,
            groups: Vec::new(),
        });
        date += Duration::days(1);
    }
}

fn day_key(tz: Tz, time_ms: u64) -> String {
    Utc.timestamp_millis_opt(time_ms as i64)
        .single()
        .unwrap_or_default()
        .with_timezone(&tz)
        .date_naive()
        .format("%Y-%m-%d")
        .to_string()
}

fn range_start(range: MonitorRange, timezone: &str, now_ms: i64) -> i64 {
    let tz: Tz = timezone.parse().unwrap_or(chrono_tz::UTC);
    let now = Utc
        .timestamp_millis_opt(now_ms)
        .single()
        .unwrap_or_default();
    let local = now.with_timezone(&tz);
    let today = local.date_naive();
    let date = match range {
        MonitorRange::Today => today,
        MonitorRange::Last7Days => today - Duration::days(6),
        MonitorRange::Month => {
            chrono::NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today)
        }
    };
    date.and_hms_opt(0, 0, 0)
        .unwrap_or_default()
        .and_local_timezone(tz)
        .single()
        .map(|time| time.timestamp_millis())
        .unwrap_or_else(|| {
            date.and_hms_opt(0, 0, 0)
                .unwrap_or_default()
                .and_utc()
                .timestamp_millis()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn temp_store() -> (tempfile::TempDir, tempfile::TempDir, Store) {
        let data = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let store = Store::open(data.path().join("tasks.sqlite")).unwrap();
        (data, cwd, store)
    }

    #[test]
    fn range_start_uses_the_user_timezone() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-21T03:00:00Z")
            .unwrap()
            .timestamp_millis();
        let today = range_start(MonitorRange::Today, "Asia/Shanghai", now);
        assert_eq!(
            chrono::DateTime::from_timestamp_millis(today)
                .unwrap()
                .to_rfc3339(),
            "2026-11-20T16:00:00+00:00"
        );
        let month = range_start(MonitorRange::Month, "Asia/Shanghai", now);
        assert_eq!(
            chrono::DateTime::from_timestamp_millis(month)
                .unwrap()
                .to_rfc3339(),
            "2026-10-31T16:00:00+00:00"
        );
        assert_eq!(
            chrono::DateTime::from_timestamp_millis(range_start(
                MonitorRange::Last7Days,
                "Asia/Shanghai",
                now
            ))
            .unwrap()
            .to_rfc3339(),
            "2026-11-14T16:00:00+00:00"
        );
    }

    #[test]
    fn personal_and_project_tasks_get_their_own_rings() {
        let (data, cwd, store) = temp_store();
        let now = 1_700_000_000_000_i64;
        let mut make = |title: &str, project_id: Option<String>| {
            let task = store
                .create_task(
                    tasks::NewTask {
                        quote: None,
                        quote_source: None,
                        kind_note: None,
                        authorized: Some(Vec::new()),
                        project_id,
                        cwd_source: None,
                        title: title.to_owned(),
                        requirement: "把事做完".to_owned(),
                        dod: "做完".to_owned(),
                        cwd: cwd.path().to_path_buf(),
                        conversation: tasks::ConversationId::new("kind"),
                        model: tasks::ModelChoice {
                            connection: "deepseek".to_owned(),
                            model: "deepseek-flash".to_owned(),
                            effort_wanted: "high".to_owned(),
                        },
                        tools: Vec::new(),
                        flow: None,
                    },
                    now,
                )
                .unwrap();
            let attempt = store.begin_attempt(&task.id, now).unwrap();
            let mut session = session::SessionStore::create(data.path(), cwd.path()).unwrap();
            session
                .append(&[
                    session::EventKind::TurnStart { turn: 1 },
                    session::EventKind::StepStart { turn: 1, step: 1 },
                    session::EventKind::AssistantMessage {
                        turn: 1,
                        step: 1,
                        message: model::Message::assistant(
                            vec![model::ContentBlock::text("ok")],
                            "deepseek",
                            "deepseek-flash",
                        ),
                        stream: Vec::new(),
                        usage: Some(model::Usage {
                            input_tokens: Some(1_000),
                            output_tokens: Some(100),
                            reasoning_tokens: None,
                            cache_read_input_tokens: Some(0),
                            cache_creation_input_tokens: Some(0),
                        }),
                        interrupted: None,
                        effort: Some("high".to_owned()),
                        effort_wanted: Some("high".to_owned()),
                        request_at: None,
                        context_parts: None,
                    },
                    session::EventKind::TurnEnd {
                        turn: 1,
                        reason: session::TurnEndReason::Completed,
                    },
                ])
                .unwrap();
            store
                .attach_session(
                    &task.id,
                    attempt,
                    tasks::ConversationId::new(session.id().to_string()),
                )
                .unwrap();
        };
        make("个人任务", None);
        make("项目任务", Some("p1".to_owned()));
        let snapshot = snapshot(
            &store,
            data.path(),
            MonitorRange::Month,
            "UTC",
            &HashMap::new(),
            &[],
            &HashMap::new(),
            3,
            &[],
            &crate::model_settings_cache::ModelSettingsCache::new(),
        )
        .unwrap();
        assert_eq!(snapshot.personal_rings.tokens, 1_100, "个人任务一份环");
        let project = snapshot
            .project_rings
            .iter()
            .find(|row| row.project_id == "p1")
            .expect("项目自己一份环");
        assert_eq!(project.rings.tokens, 1_100, "项目任务不进个人环");
        assert_eq!(snapshot.rings.tokens, 2_200, "全站环仍合计两份");
    }

    #[test]
    fn empty_snapshot_has_all_sections() {
        let (data, _cwd, store) = temp_store();
        let snapshot = snapshot(
            &store,
            data.path(),
            MonitorRange::Today,
            "UTC",
            &HashMap::new(),
            &[],
            &HashMap::new(),
            3,
            &[],
            &crate::model_settings_cache::ModelSettingsCache::new(),
        )
        .unwrap();
        assert!(snapshot.tasks.is_empty());
        assert_eq!(snapshot.days.len(), 1, "今天也要有一根空柱");
        assert!(snapshot.models.is_empty());
        assert_eq!(snapshot.running.seats, 3);
        assert!(snapshot.rings.cost_usd.is_none());
    }

    /// 做梦在监控里单列一行/一组，落本地今天，和当天合计/全站环只算一次。
    #[test]
    fn dream_usage_is_one_row_one_group_and_not_double_counted() {
        let (data, _cwd, store) = temp_store();
        let keyring = credentials::Keyring::open(data.path(), None).expect("keyring");
        keyring
            .save_connection(credentials::NewConnection {
                id: "dream-conn".to_owned(),
                name: "Dream".to_owned(),
                model: "deepseek-flash".to_owned(),
                endpoint: "https://api.deepseek.com/anthropic".to_owned(),
                api_key: "sk-test".to_owned(),
                preset: Some("deepseek".to_owned()),
                models: Some(vec![credentials::ModelRow {
                    id: "deepseek-flash".to_owned(),
                    name: None,
                    context_window: None,
                    max_tokens: None,
                    price_input: Some(2.0),
                    price_output: None,
                    price_cache_read: None,
                    price_cache_write: None,
                    input: None,
                    reasoning_kind: None,
                    efforts: None,
                    effort_table: None,
                    overrides_by: Default::default(),
                }]),
                auth_header: None,
            })
            .expect("保存连接");
        let memory = memory::MemoryStore::open(data.path().join("memory.sqlite")).expect("记忆库");
        // 和 production 的 dream_run.started_at 同单位：用记忆库自己的时钟（毫秒），不另写数字。
        let started_at = memory.now();
        let run_id = "dream-cost";
        memory
            .write(
                memory::types::WriteOp::DreamApply {
                    run: memory::types::DreamRunInput {
                        id: run_id.to_owned(),
                        model: "deepseek-flash".to_owned(),
                        started_at,
                        ended_at: started_at,
                        outcome: "done".to_owned(),
                        report_json:
                            serde_json::json!({"effort": "high", "connection": "dream-conn"})
                                .to_string(),
                        usage_json: serde_json::json!({
                            "inputTokens": 1_000_000u64,
                            "outputTokens": 0u64,
                        })
                        .to_string(),
                    },
                    changes: Vec::new(),
                },
                &memory::types::WriteContext::dream(run_id),
            )
            .expect("写做梦记录");
        let shanghai: Tz = "Asia/Shanghai".parse().unwrap();
        let snapshot = snapshot(
            &store,
            data.path(),
            MonitorRange::Today,
            "Asia/Shanghai",
            &HashMap::new(),
            &[],
            &HashMap::new(),
            3,
            &[],
            &crate::model_settings_cache::ModelSettingsCache::new(),
        )
        .unwrap();
        // 毫秒按本地日分桶：今天一根柱，做梦不落 +58896 这种假日子。
        assert_eq!(snapshot.days.len(), 1, "{:?}", snapshot.days);
        let today = Utc::now()
            .with_timezone(&shanghai)
            .date_naive()
            .format("%Y-%m-%d")
            .to_string();
        assert_eq!(snapshot.days[0].day, today, "{:?}", snapshot.days[0]);
        let row = snapshot
            .models
            .iter()
            .find(|row| row.is_dream)
            .expect("模型排行里要有做梦一行");
        assert_eq!(row.key, "deepseek-flash");
        assert_eq!(row.usage_kind.as_deref(), Some("dream"));
        assert_eq!(row.requests, 1);
        assert!((row.cost_usd.unwrap() - 2.0).abs() < 1e-9, "{row:?}");
        let day = &snapshot.days[0];
        let group = day.groups.iter().find(|group| group.is_dream).unwrap();
        assert_eq!(group.label, "做梦");
        assert_eq!(group.usage_kind.as_deref(), Some("dream"));
        assert!((group.cost_usd.unwrap() - 2.0).abs() < 1e-9);
        assert_eq!(row.input_tokens, 1_000_000);
        assert_eq!(day.input_tokens, 1_000_000);
        assert!((day.cost_usd.unwrap() - 2.0).abs() < 1e-9, "{day:?}");
        assert_eq!(snapshot.rings.tokens, 1_000_000);
        assert!((snapshot.rings.cost_usd.unwrap() - 2.0).abs() < 1e-9);
        // 只有做梦这一行/一组：行合计=当天合计=环，没有把同一笔再算一遍。
        let row_total: f64 = snapshot.models.iter().filter_map(|row| row.cost_usd).sum();
        assert!((row_total - day.cost_usd.unwrap()).abs() < 1e-9);
        assert!((row_total - snapshot.rings.cost_usd.unwrap()).abs() < 1e-9);
    }

    /// 做梦的时间是毫秒；本地 23:59:59.999 和次日 00:00:00.000 各落各的日。
    #[test]
    fn dream_day_keeps_local_midnight_boundary() {
        let shanghai: Tz = "Asia/Shanghai".parse().unwrap();
        let date = chrono::NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let before_midnight = date
            .and_hms_milli_opt(23, 59, 59, 999)
            .unwrap()
            .and_local_timezone(shanghai)
            .single()
            .unwrap()
            .timestamp_millis() as u64;
        let midnight = (date + Duration::days(1))
            .and_hms_milli_opt(0, 0, 0, 0)
            .unwrap()
            .and_local_timezone(shanghai)
            .single()
            .unwrap()
            .timestamp_millis() as u64;
        let usage = Usage {
            input_tokens: Some(1_000),
            output_tokens: Some(500),
            ..Default::default()
        };
        let mut agg = Agg {
            connections: Vec::new(),
            catalog: model::catalog::snapshot(),
            models: Vec::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            tasks: Vec::new(),
            anomalies: Vec::new(),
            days: BTreeMap::new(),
            project_labels: HashMap::new(),
        };
        agg.add_dream_day(shanghai, before_midnight, &usage, Some(1.0));
        agg.add_dream_day(shanghai, midnight, &usage, Some(2.0));
        let days: Vec<&MonitorDay> = agg.days.values().collect();
        assert_eq!(days.len(), 2, "{days:?}");
        assert_eq!(days[0].day, "2026-12-05");
        assert_eq!(days[1].day, "2026-12-06");
        assert_eq!(days[0].input_tokens, 1_000);
        assert_eq!(days[1].input_tokens, 1_000);
        assert_eq!(days[0].cost_usd, Some(1.0));
        assert_eq!(days[1].cost_usd, Some(2.0));
    }

    #[test]
    fn monitor_task_of_unknown_id_is_not_kind_diagnosis() {
        let (data, _cwd, store) = temp_store();
        let error = task(
            &store,
            data.path(),
            MonitorTaskRequest {
                task_id: "kind".to_owned(),
                attempt_id: None,
            },
            false,
        )
        .unwrap_err();
        assert!(error.to_string().contains("Kind 不诊断"), "{error}");
    }

    #[test]
    fn two_hundred_tasks_with_twenty_requests_cold_snapshot_is_measured() {
        let (data, cwd, store) = temp_store();
        let now = 1_700_000_000_000_i64;
        for index in 0..200 {
            let task = store
                .create_task(
                    tasks::NewTask {
                        quote: None,
                        quote_source: None,
                        kind_note: None,
                        authorized: None,
                        project_id: None,
                        cwd_source: None,
                        title: format!("任务 {index}"),
                        requirement: "把事做完".to_owned(),
                        dod: "做完".to_owned(),
                        cwd: cwd.path().to_path_buf(),
                        conversation: tasks::ConversationId::new("kind"),
                        model: tasks::ModelChoice {
                            connection: "deepseek".to_owned(),
                            model: "deepseek-flash".to_owned(),
                            effort_wanted: "high".to_owned(),
                        },
                        tools: Vec::new(),
                        flow: None,
                    },
                    now,
                )
                .unwrap();
            let attempt = store.begin_attempt(&task.id, now).unwrap();
            let mut session = session::SessionStore::create(data.path(), cwd.path()).unwrap();
            for request in 0..20 {
                let turn = request as u64 + 1;
                let message = model::Message::assistant(
                    vec![model::ContentBlock::text("ok")],
                    "deepseek",
                    "deepseek-flash",
                );
                session
                    .append(&[
                        session::EventKind::TurnStart { turn },
                        session::EventKind::StepStart { turn, step: 1 },
                        session::EventKind::AssistantMessage {
                            turn,
                            step: 1,
                            message,
                            stream: Vec::new(),
                            usage: Some(model::Usage {
                                input_tokens: Some(1_000),
                                output_tokens: Some(100),
                                reasoning_tokens: None,
                                cache_read_input_tokens: Some(0),
                                cache_creation_input_tokens: Some(0),
                            }),
                            interrupted: None,
                            effort: Some("high".to_owned()),
                            effort_wanted: Some("high".to_owned()),
                            request_at: None,
                            context_parts: None,
                        },
                        session::EventKind::TurnEnd {
                            turn,
                            reason: session::TurnEndReason::Completed,
                        },
                    ])
                    .unwrap();
            }
            store
                .attach_session(
                    &task.id,
                    attempt,
                    tasks::ConversationId::new(session.id().to_string()),
                )
                .unwrap();
        }
        let started = std::time::Instant::now();
        let snapshot = snapshot(
            &store,
            data.path(),
            MonitorRange::Month,
            "UTC",
            &HashMap::new(),
            &[],
            &HashMap::new(),
            3,
            &[],
            &crate::model_settings_cache::ModelSettingsCache::new(),
        )
        .unwrap();
        eprintln!("200 tasks cold snapshot: {:?}", started.elapsed());
        assert_eq!(snapshot.tasks.len(), 200);
        assert!(snapshot.rings.tokens >= 200 * 20 * 1_100);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}

#[cfg(test)]
mod bucket_tests {
    use super::*;
    use model::Message;

    fn call(call_id: &str, name: &str, arguments: serde_json::Value) -> session::Event {
        session::Event::new(
            1,
            10,
            EventKind::ToolCall {
                turn: 1,
                step: 1,
                call_id: call_id.to_owned(),
                name: name.to_owned(),
                arguments: arguments.to_string(),
            },
        )
    }

    fn result(call_id: &str, text: &str) -> session::Event {
        session::Event::new(
            2,
            20,
            EventKind::ToolResult {
                turn: 1,
                step: 1,
                message: Message::tool_result(call_id, text, false),
                error: None,
                meta: None,
            },
        )
    }

    #[test]
    fn ls_and_calendar_do_not_cross_tool_and_command_buckets() {
        let mut agg = Agg {
            connections: Vec::new(),
            catalog: model::catalog::snapshot(),
            models: Vec::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            tasks: Vec::new(),
            anomalies: Vec::new(),
            days: BTreeMap::new(),
            project_labels: HashMap::new(),
        };
        let events = vec![
            call("t1", "ls", serde_json::json!({})),
            result("t1", "a.txt"),
            call("t2", "calendar", serde_json::json!({})),
            result("t2", "周一"),
            call("b1", "bash", serde_json::json!({"command": "ls -la"})),
            result("b1", "a.txt"),
            call(
                "b2",
                "bash",
                serde_json::json!({"command": "calendar --today"}),
            ),
            result("b2", "周一"),
        ];
        let selection = session::ModelSelection {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        };
        agg.add_events(
            &events,
            Some("task-1"),
            &CostGroup::Personal,
            &selection,
            chrono_tz::UTC,
            &mut MonitorRings::default(),
        );
        let tool_keys: Vec<&str> = agg.tools.iter().map(|row| row.key.as_str()).collect();
        let command_keys: Vec<&str> = agg.commands.iter().map(|row| row.key.as_str()).collect();
        assert!(
            tool_keys.contains(&"ls"),
            "ls 工具应进 tools：{tool_keys:?}"
        );
        assert!(
            tool_keys.contains(&"calendar"),
            "calendar 工具应进 tools：{tool_keys:?}"
        );
        assert!(
            command_keys.contains(&"ls"),
            "ls 命令应进 commands：{command_keys:?}"
        );
        assert!(
            command_keys.contains(&"calendar"),
            "calendar 命令应进 commands：{command_keys:?}"
        );
        assert!(agg.models.is_empty(), "没有模型用量就不该有 models 行");
        assert_eq!(
            agg.tools
                .iter()
                .find(|row| row.key == "ls")
                .unwrap()
                .requests,
            1
        );
        assert_eq!(
            agg.tools
                .iter()
                .find(|row| row.key == "calendar")
                .unwrap()
                .requests,
            1
        );
        assert_eq!(
            agg.commands
                .iter()
                .find(|row| row.key == "ls")
                .unwrap()
                .requests,
            1
        );
        assert_eq!(
            agg.commands
                .iter()
                .find(|row| row.key == "calendar")
                .unwrap()
                .requests,
            1
        );
    }

    fn timed_call(seq: u64, time: u64, call_id: &str, name: &str) -> session::Event {
        session::Event::new(
            seq,
            time,
            EventKind::ToolCall {
                turn: 1,
                step: 1,
                call_id: call_id.to_owned(),
                name: name.to_owned(),
                arguments: if name == "bash" {
                    serde_json::json!({"command": "ls"}).to_string()
                } else {
                    "{}".to_owned()
                },
            },
        )
    }

    fn timed_result(seq: u64, time: u64, call_id: &str) -> session::Event {
        session::Event::new(
            seq,
            time,
            EventKind::ToolResult {
                turn: 1,
                step: 1,
                message: Message::tool_result(call_id, "ok", false),
                error: None,
                meta: None,
            },
        )
    }

    #[test]
    fn rings_split_tool_and_command_and_day_groups_by_project() {
        let now = 1_700_000_000_000_u64;
        let assistant = session::Event::new(
            0,
            now,
            EventKind::AssistantMessage {
                turn: 1,
                step: 1,
                message: Message::assistant(
                    vec![model::ContentBlock::text("ok")],
                    "deepseek",
                    "deepseek-flash",
                ),
                stream: Vec::new(),
                usage: Some(model::Usage {
                    input_tokens: Some(1_000),
                    output_tokens: Some(10),
                    reasoning_tokens: None,
                    cache_read_input_tokens: Some(0),
                    cache_creation_input_tokens: Some(0),
                }),
                interrupted: None,
                effort: None,
                effort_wanted: None,
                request_at: Some(now),
                context_parts: None,
            },
        );
        let events = vec![
            assistant,
            timed_call(1, now, "t1", "read"),
            timed_result(2, now + 25, "t1"),
            timed_call(3, now + 40, "b1", "bash"),
            timed_result(4, now + 100, "b1"),
        ];
        let mut agg = Agg {
            connections: Vec::new(),
            catalog: model::catalog::snapshot(),
            models: Vec::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            tasks: Vec::new(),
            anomalies: Vec::new(),
            days: BTreeMap::new(),
            project_labels: HashMap::from([("p1".to_owned(), "项目一".to_owned())]),
        };
        let selection = session::ModelSelection {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        };
        let mut rings = MonitorRings::default();
        agg.add_events(
            &events,
            Some("task-1"),
            &CostGroup::Project("p1".to_owned()),
            &selection,
            chrono_tz::UTC,
            &mut rings,
        );
        assert_eq!(rings.tool_ms, 25, "工具 call→result 配对");
        assert_eq!(rings.command_ms, 60, "bash call→result 配对");
        assert_eq!(rings.tool_ms + rings.command_ms, 85, "两段不混");
        assert!(
            agg.models
                .iter()
                .all(|row| row.project_id.as_deref() == Some("p1"))
        );
        assert_eq!(agg.tools[0].project_id.as_deref(), Some("p1"));
        assert_eq!(agg.commands[0].project_id.as_deref(), Some("p1"));
        let day = agg.days.values().next().expect("今天有一根柱");
        assert_eq!(day.groups.len(), 1);
        assert_eq!(day.groups[0].label, "项目一");
        assert_eq!(day.groups[0].project_id.as_deref(), Some("p1"));

        // Kind 对话同一天单独一组（projectId 空，label 区分）。
        let mut kind_events = vec![session::Event::new(
            9,
            now + 10,
            EventKind::AssistantMessage {
                turn: 1,
                step: 1,
                message: Message::assistant(
                    vec![model::ContentBlock::text("ok")],
                    "deepseek",
                    "deepseek-flash",
                ),
                stream: Vec::new(),
                usage: Some(model::Usage {
                    input_tokens: Some(10),
                    output_tokens: Some(1),
                    reasoning_tokens: None,
                    cache_read_input_tokens: Some(0),
                    cache_creation_input_tokens: Some(0),
                }),
                interrupted: None,
                effort: None,
                effort_wanted: None,
                request_at: Some(now + 10),
                context_parts: None,
            },
        )];
        agg.add_events(
            &mut kind_events,
            None,
            &CostGroup::Kind,
            &selection,
            chrono_tz::UTC,
            &mut rings,
        );
        let day = agg.days.values().next().unwrap();
        let labels: Vec<&str> = day
            .groups
            .iter()
            .map(|group| group.label.as_str())
            .collect();
        assert!(labels.contains(&"项目一"));
        assert!(labels.contains(&"Kind 对话"));
        assert!(!labels.contains(&"个人"), "没有个人组就不写");
    }

    #[test]
    fn rings_ignore_unpaired_and_count_failed_results() {
        let now = 1_700_000_000_000_u64;
        let mut agg = Agg {
            connections: Vec::new(),
            catalog: model::catalog::snapshot(),
            models: Vec::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            tasks: Vec::new(),
            anomalies: Vec::new(),
            days: BTreeMap::new(),
            project_labels: HashMap::new(),
        };
        let selection = session::ModelSelection {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        };
        let events = vec![
            // 无 result：不配对、不计时。
            timed_call(1, now, "t-open", "read"),
            timed_call(2, now + 10, "b-open", "bash"),
            // 失败 result 也配对（时长是事实，成功/失败都算）。
            timed_call(3, now + 20, "t-fail", "read"),
            session::Event::new(
                4,
                now + 50,
                EventKind::ToolResult {
                    turn: 1,
                    step: 1,
                    message: Message::tool_result("t-fail", "failed", true),
                    error: Some(session::ToolError {
                        name: "read".to_owned(),
                        code: "failed".to_owned(),
                    }),
                    meta: None,
                },
            ),
        ];
        let mut rings = MonitorRings::default();
        agg.add_events(
            &events,
            Some("task-1"),
            &CostGroup::Personal,
            &selection,
            chrono_tz::UTC,
            &mut rings,
        );
        assert_eq!(rings.tool_ms, 30, "失败 result 也配对，未配对的 call 不计");
        assert_eq!(rings.command_ms, 0, "没有 bash result 就不计命令");
    }

    #[test]
    fn tool_last_used_and_command_failure_duration_are_separate_row_facts() {
        let now = 1_700_000_000_000_u64;
        let tool_call =
            |seq: u64, time: u64, id: &str, name: &str, arguments: serde_json::Value| {
                session::Event::new(
                    seq,
                    time,
                    EventKind::ToolCall {
                        turn: 1,
                        step: 1,
                        call_id: id.to_owned(),
                        name: name.to_owned(),
                        arguments: arguments.to_string(),
                    },
                )
            };
        let tool_result = |seq: u64, time: u64, id: &str, text: &str, error: bool| {
            session::Event::new(
                seq,
                time,
                EventKind::ToolResult {
                    turn: 1,
                    step: 1,
                    message: Message::tool_result(id, text, error),
                    error: error.then(|| session::ToolError {
                        name: "bash".to_owned(),
                        code: "EXIT".to_owned(),
                    }),
                    meta: None,
                },
            )
        };
        let events = vec![
            tool_call(1, now, "r1", "read", serde_json::json!({"path": "foo"})),
            tool_result(2, now + 25, "r1", "ok", false),
            // 没等到 result 也记「最近一次」：调用发生过就是事实。
            tool_call(
                3,
                now + 90,
                "r2",
                "read",
                serde_json::json!({"path": "bar"}),
            ),
            tool_call(
                4,
                now + 10,
                "b1",
                "bash",
                serde_json::json!({"command": "cargo test -q"}),
            ),
            tool_result(5, now + 70, "b1", "bad\n[exit code: 1]", false),
            tool_call(
                6,
                now + 100,
                "b2",
                "bash",
                serde_json::json!({"command": "cargo test -q"}),
            ),
            tool_result(7, now + 180, "b2", "ok", false),
        ];
        let mut agg = Agg {
            connections: Vec::new(),
            catalog: model::catalog::snapshot(),
            models: Vec::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            tasks: Vec::new(),
            anomalies: Vec::new(),
            days: BTreeMap::new(),
            project_labels: HashMap::new(),
        };
        let selection = session::ModelSelection {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        };
        agg.add_events(
            &events,
            Some("task-1"),
            &CostGroup::Personal,
            &selection,
            chrono_tz::UTC,
            &mut MonitorRings::default(),
        );
        assert!(agg.models.is_empty(), "没有模型用量就没有模型行");

        let read = agg.tools.iter().find(|row| row.key == "read").unwrap();
        assert_eq!(read.requests, 2);
        assert_eq!(
            read.last_used_at,
            Some((now + 90) as i64),
            "最近一次取最大调用时间"
        );
        assert_eq!(read.failed, None, "工具行不编失败数");
        assert_eq!(read.duration_ms, None, "工具行不编时长");

        let bash = agg.tools.iter().find(|row| row.key == "bash").unwrap();
        assert_eq!(bash.requests, 2);
        assert_eq!(bash.last_used_at, Some((now + 100) as i64));

        let command = agg.commands.iter().find(|row| row.key == "cargo").unwrap();
        assert_eq!(command.requests, 2);
        assert_eq!(command.failed, Some(1), "两次里失败一次");
        assert_eq!(command.duration_ms, Some(140), "60 + 80 毫秒");
        assert_eq!(command.last_used_at, None, "命令行不编最近一次");

        let read_json = serde_json::to_value(read).unwrap();
        assert!(read_json.get("failed").is_none());
        assert!(read_json.get("durationMs").is_none());
        let command_json = serde_json::to_value(command).unwrap();
        assert_eq!(command_json["failed"], 1);
        assert_eq!(command_json["durationMs"], 140);
        assert!(command_json.get("lastUsedAt").is_none());
    }

    #[test]
    fn day_groups_split_multi_project_personal_and_kind() {
        let now = 1_700_000_000_000_u64;
        let mut agg = Agg {
            connections: Vec::new(),
            catalog: model::catalog::snapshot(),
            models: Vec::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            tasks: Vec::new(),
            anomalies: Vec::new(),
            days: BTreeMap::new(),
            project_labels: HashMap::from([
                ("p1".to_owned(), "项目一".to_owned()),
                ("p2".to_owned(), "项目二".to_owned()),
            ]),
        };
        let selection = session::ModelSelection {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        };
        let assistant = |seq: u64, time: u64| {
            session::Event::new(
                seq,
                time,
                EventKind::AssistantMessage {
                    turn: 1,
                    step: 1,
                    message: Message::assistant(
                        vec![model::ContentBlock::text("ok")],
                        "deepseek",
                        "deepseek-flash",
                    ),
                    stream: Vec::new(),
                    usage: Some(model::Usage {
                        input_tokens: Some(100),
                        output_tokens: Some(10),
                        reasoning_tokens: None,
                        cache_read_input_tokens: Some(0),
                        cache_creation_input_tokens: Some(0),
                    }),
                    interrupted: None,
                    effort: None,
                    effort_wanted: None,
                    request_at: Some(time),
                    context_parts: None,
                },
            )
        };
        let mut rings = MonitorRings::default();
        agg.add_events(
            &[assistant(1, now)],
            Some("task-p1"),
            &CostGroup::Project("p1".to_owned()),
            &selection,
            chrono_tz::UTC,
            &mut rings,
        );
        agg.add_events(
            &[assistant(2, now + 1)],
            Some("task-p2"),
            &CostGroup::Project("p2".to_owned()),
            &selection,
            chrono_tz::UTC,
            &mut rings,
        );
        agg.add_events(
            &[assistant(3, now + 2)],
            Some("task-personal"),
            &CostGroup::Personal,
            &selection,
            chrono_tz::UTC,
            &mut rings,
        );
        agg.add_events(
            &[assistant(4, now + 3)],
            None,
            &CostGroup::Kind,
            &selection,
            chrono_tz::UTC,
            &mut rings,
        );

        let day = agg.days.values().next().expect("同一天一根柱");
        let labels: Vec<&str> = day
            .groups
            .iter()
            .map(|group| group.label.as_str())
            .collect();
        assert_eq!(labels.len(), 4, "项目一/项目二/个人/Kind 各一组");
        for expected in ["项目一", "项目二", "个人", "Kind 对话"] {
            assert!(labels.contains(&expected), "缺组 {expected}");
        }
        let personal = day
            .groups
            .iter()
            .find(|group| group.label == "个人")
            .unwrap();
        assert_eq!(personal.project_id, None, "个人组 projectId 空");
        let kind = day
            .groups
            .iter()
            .find(|group| group.label == "Kind 对话")
            .unwrap();
        assert_eq!(kind.project_id, None, "Kind 组 projectId 空");

        // 排行：Kind 与个人的 projectId 都空，会同 key 合并（协议只增字段下已知语义）。
        let none_rows: Vec<&MonitorUsageRow> = agg
            .models
            .iter()
            .filter(|row| row.key == "deepseek-flash" && row.project_id.is_none())
            .collect();
        assert_eq!(none_rows.len(), 2, "个人与 Kind 用 isKind 分成两行");
        assert_eq!(
            none_rows
                .iter()
                .find(|row| !row.is_kind)
                .expect("个人行")
                .requests,
            1
        );
        assert_eq!(
            none_rows
                .iter()
                .find(|row| row.is_kind)
                .expect("Kind 行")
                .requests,
            1
        );
        assert!(
            agg.models
                .iter()
                .any(|row| row.key == "deepseek-flash" && row.project_id.as_deref() == Some("p1"))
        );
        assert!(
            agg.models
                .iter()
                .any(|row| row.key == "deepseek-flash" && row.project_id.as_deref() == Some("p2"))
        );
    }

    /// 项目名可以叫「Kind 对话」；读面必须靠 projectId 区分，不能把项目组当 Kind。
    #[test]
    fn a_project_named_like_kind_stays_a_project_group() {
        let now = 1_700_000_000_000_u64;
        let mut agg = Agg {
            connections: Vec::new(),
            catalog: model::catalog::snapshot(),
            models: Vec::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            tasks: Vec::new(),
            anomalies: Vec::new(),
            days: BTreeMap::new(),
            project_labels: HashMap::from([("p-kind".to_owned(), "Kind 对话".to_owned())]),
        };
        let selection = session::ModelSelection {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        };
        let assistant = |seq: u64, time: u64| {
            session::Event::new(
                seq,
                time,
                EventKind::AssistantMessage {
                    turn: 1,
                    step: 1,
                    message: Message::assistant(
                        vec![model::ContentBlock::text("ok")],
                        "deepseek",
                        "deepseek-flash",
                    ),
                    stream: Vec::new(),
                    usage: Some(model::Usage {
                        input_tokens: Some(100),
                        output_tokens: Some(10),
                        reasoning_tokens: None,
                        cache_read_input_tokens: Some(0),
                        cache_creation_input_tokens: Some(0),
                    }),
                    interrupted: None,
                    effort: None,
                    effort_wanted: None,
                    request_at: Some(time),
                    context_parts: None,
                },
            )
        };
        let mut rings = MonitorRings::default();
        agg.add_events(
            &[assistant(1, now)],
            Some("task-project"),
            &CostGroup::Project("p-kind".to_owned()),
            &selection,
            chrono_tz::UTC,
            &mut rings,
        );
        agg.add_events(
            &[assistant(2, now + 1)],
            None,
            &CostGroup::Kind,
            &selection,
            chrono_tz::UTC,
            &mut rings,
        );

        let day = agg.days.values().next().expect("同一天一根柱");
        assert_eq!(day.groups.len(), 2, "同名项目与 Kind 各一组，不能并成一组");
        let project = day
            .groups
            .iter()
            .find(|group| group.project_id.as_deref() == Some("p-kind"))
            .expect("同名项目组还在");
        assert_eq!(project.label, "Kind 对话");
        assert!(!project.is_dream);
        let kind = day
            .groups
            .iter()
            .find(|group| group.project_id.is_none())
            .expect("真正的 Kind 组");
        assert_eq!(kind.label, "Kind 对话");
        assert!(!kind.is_dream);

        let project_row = agg
            .models
            .iter()
            .find(|row| row.project_id.as_deref() == Some("p-kind"))
            .expect("项目模型行");
        assert!(!project_row.is_kind, "同名项目的模型行不是 Kind");
        let kind_row = agg
            .models
            .iter()
            .find(|row| row.project_id.is_none() && row.is_kind)
            .expect("Kind 模型行");
        assert_eq!(kind_row.key, "deepseek-flash");
    }
}

#[cfg(test)]
mod daily_tests {
    use super::*;
    use chrono::TimeZone;
    use model::Message;

    fn assistant(time: u64, tokens: u64) -> session::Event {
        session::Event::new(
            1,
            time,
            EventKind::AssistantMessage {
                turn: 1,
                step: 1,
                message: Message::assistant(
                    vec![model::ContentBlock::text("ok")],
                    "deepseek",
                    "deepseek-flash",
                ),
                stream: Vec::new(),
                usage: Some(Usage {
                    input_tokens: Some(tokens),
                    output_tokens: Some(tokens / 2),
                    reasoning_tokens: None,
                    cache_read_input_tokens: Some(0),
                    cache_creation_input_tokens: Some(0),
                }),
                interrupted: None,
                effort: None,
                effort_wanted: None,
                request_at: None,
                context_parts: None,
            },
        )
    }

    fn tool(time: u64, name: &str) -> session::Event {
        session::Event::new(
            2,
            time,
            EventKind::ToolCall {
                turn: 1,
                step: 1,
                call_id: name.to_owned(),
                name: name.to_owned(),
                arguments: "{}".to_owned(),
            },
        )
    }

    #[test]
    fn two_local_days_get_the_events_not_the_task_ends() {
        let shanghai = "Asia/Shanghai".parse::<Tz>().unwrap();
        let day_one = chrono::FixedOffset::east_opt(8 * 3600)
            .unwrap()
            .with_ymd_and_hms(2026, 11, 19, 23, 30, 0)
            .unwrap()
            .timestamp_millis() as u64;
        let day_two = day_one + 2 * 3600 * 1000;
        let mut agg = Agg {
            connections: Vec::new(),
            catalog: model::catalog::snapshot(),
            models: Vec::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            tasks: Vec::new(),
            anomalies: Vec::new(),
            days: BTreeMap::new(),
            project_labels: HashMap::new(),
        };
        let selection = session::ModelSelection {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        };
        agg.add_events(
            &[assistant(day_one, 1_000), assistant(day_two, 1_000)],
            Some("task-1"),
            &CostGroup::Personal,
            &selection,
            shanghai,
            &mut MonitorRings::default(),
        );
        let days: Vec<&MonitorDay> = agg.days.values().collect();
        assert_eq!(days.len(), 2, "{days:?}");
        assert_eq!(days[0].day, "2026-11-19");
        assert_eq!(days[1].day, "2026-11-20");
        assert_eq!(days[0].requests, 1);
        assert_eq!(days[1].requests, 1);
        assert_eq!(days[0].input_tokens, 1_000);
        assert_eq!(days[1].input_tokens, 1_000);
        assert_eq!(days[0].output_tokens, 500);
        assert_eq!(days[1].output_tokens, 500);
    }

    #[test]
    fn utc_midnight_boundary_lands_on_the_user_timezone_day() {
        let shanghai = "Asia/Shanghai".parse::<Tz>().unwrap();
        let timestamp = Utc
            .with_ymd_and_hms(2026, 11, 19, 16, 30, 0)
            .unwrap()
            .timestamp_millis() as u64;
        assert_eq!(day_key(shanghai, timestamp), "2026-11-20");
        assert_eq!(day_key(chrono_tz::UTC, timestamp), "2026-11-19");
    }

    #[test]
    fn tool_events_fall_on_their_own_day() {
        let shanghai = "Asia/Shanghai".parse::<Tz>().unwrap();
        let day_one = chrono::FixedOffset::east_opt(8 * 3600)
            .unwrap()
            .with_ymd_and_hms(2026, 11, 19, 12, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        let day_two = day_one + 24 * 3600 * 1000;
        let mut agg = Agg {
            connections: Vec::new(),
            catalog: model::catalog::snapshot(),
            models: Vec::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            tasks: Vec::new(),
            anomalies: Vec::new(),
            days: BTreeMap::new(),
            project_labels: HashMap::new(),
        };
        let events = vec![tool(day_one, "ls"), tool(day_two, "calendar")];
        let selection = session::ModelSelection {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        };
        agg.add_events(
            &events,
            Some("task-1"),
            &CostGroup::Personal,
            &selection,
            shanghai,
            &mut MonitorRings::default(),
        );
        assert_eq!(agg.days["2026-11-19"].tool_calls, 1);
        assert_eq!(agg.days["2026-11-20"].tool_calls, 1);
    }
}

#[cfg(test)]
mod t075_usage_tests {
    use super::*;
    use model::Message;

    fn usage(input: u64, output: u64) -> model::Usage {
        model::Usage {
            input_tokens: Some(input),
            output_tokens: Some(output),
            reasoning_tokens: None,
            cache_read_input_tokens: Some(0),
            cache_creation_input_tokens: Some(0),
        }
    }

    fn assistant(turn: u64, input: u64, output: u64) -> session::EventKind {
        session::EventKind::AssistantMessage {
            turn,
            step: 1,
            message: Message::assistant(
                vec![model::ContentBlock::text("ok")],
                "deepseek",
                "deepseek-flash",
            ),
            stream: Vec::new(),
            usage: Some(usage(input, output)),
            interrupted: None,
            effort: Some("high".to_owned()),
            effort_wanted: Some("high".to_owned()),
            request_at: None,
            context_parts: None,
        }
    }

    fn task_with_usage(
        data: &std::path::Path,
        cwd: &std::path::Path,
        store: &Store,
        inputs: &[u64],
    ) -> tasks::Task {
        let now = 1_700_000_000_000_i64;
        let task = store
            .create_task(
                tasks::NewTask {
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    authorized: None,
                    project_id: None,
                    cwd_source: None,
                    title: "D78 标记文件".to_owned(),
                    requirement: "写标记文件".to_owned(),
                    dod: "标记文件存在".to_owned(),
                    cwd: cwd.to_path_buf(),
                    conversation: tasks::ConversationId::new("kind"),
                    model: tasks::ModelChoice {
                        connection: "deepseek".to_owned(),
                        model: "deepseek-flash".to_owned(),
                        effort_wanted: "high".to_owned(),
                    },
                    tools: Vec::new(),
                    flow: None,
                },
                now,
            )
            .unwrap();
        let attempt = store.begin_attempt(&task.id, now).unwrap();
        let mut session = session::SessionStore::create(data, cwd).unwrap();
        // 同一轮里两条 assistant usage：requests 要数 assistant 消息（2），
        // 不能数 Turn（1），也不能把最后一条再加一遍。
        let turn = 1;
        let mut events = vec![
            session::EventKind::TurnStart { turn },
            session::EventKind::StepStart { turn, step: 1 },
        ];
        for input in inputs {
            events.push(assistant(turn, *input, 100));
        }
        events.push(session::EventKind::TurnEnd {
            turn,
            reason: session::TurnEndReason::Completed,
        });
        session.append(&events).unwrap();
        store
            .attach_session(
                &task.id,
                attempt,
                tasks::ConversationId::new(session.id().to_string()),
            )
            .unwrap();
        task
    }

    #[test]
    fn task_input_tokens_match_task_read_stats_not_last_usage_twice() {
        let (data, cwd, store) = super::tests::temp_store();
        // D78 固定日志：总 input 8540，最后一条 assistant 是 486；重复加会变 9026。
        let task = task_with_usage(data.path(), cwd.path(), &store, &[8_054, 486]);
        let snapshot = snapshot(
            &store,
            data.path(),
            MonitorRange::Today,
            "UTC",
            &HashMap::new(),
            &[],
            &HashMap::new(),
            3,
            &[],
            &crate::model_settings_cache::ModelSettingsCache::new(),
        )
        .unwrap();
        let entry = snapshot
            .tasks
            .iter()
            .find(|entry| entry.task_id == task.id.as_str())
            .expect("任务在快照里");
        assert_eq!(entry.input_tokens, 8_540, "不能把最后一条 usage 再加一遍");
        assert_eq!(entry.requests, 2, "两次 assistant 请求");
        assert_eq!(entry.output_tokens, 200);
    }

    fn timed(seq: u64, time: u64, request_at: u64, last_frame: u64) -> session::Event {
        let duration = last_frame - request_at;
        session::Event::new(
            seq,
            time,
            session::EventKind::AssistantMessage {
                turn: 1,
                step: 1,
                message: Message::assistant(
                    vec![model::ContentBlock::text("ok")],
                    "deepseek",
                    "deepseek-flash",
                ),
                stream: vec![model::AssistantStreamRecord::TextChunks {
                    time0: request_at,
                    index: 0,
                    dt: vec![duration],
                    texts: vec!["a".to_owned(), "b".to_owned()],
                }],
                usage: Some(usage(10, 5)),
                interrupted: None,
                effort: None,
                effort_wanted: None,
                request_at: Some(request_at),
                context_parts: None,
            },
        )
    }

    fn task_with_events(
        data: &std::path::Path,
        cwd: &std::path::Path,
        store: &Store,
        events: Vec<session::EventKind>,
    ) -> tasks::Task {
        let now = 1_700_000_000_000_i64;
        let task = store
            .create_task(
                tasks::NewTask {
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    authorized: None,
                    project_id: None,
                    cwd_source: None,
                    title: "异常事实任务".to_owned(),
                    requirement: "跑".to_owned(),
                    dod: "跑完".to_owned(),
                    cwd: cwd.to_path_buf(),
                    conversation: tasks::ConversationId::new("kind"),
                    model: tasks::ModelChoice {
                        connection: "deepseek".to_owned(),
                        model: "deepseek-flash".to_owned(),
                        effort_wanted: "high".to_owned(),
                    },
                    tools: Vec::new(),
                    flow: None,
                },
                now,
            )
            .unwrap();
        let attempt = store.begin_attempt(&task.id, now).unwrap();
        let mut session = session::SessionStore::create(data, cwd).unwrap();
        session.append(&events).unwrap();
        store
            .attach_session(
                &task.id,
                attempt,
                tasks::ConversationId::new(session.id().to_string()),
            )
            .unwrap();
        task
    }

    #[test]
    fn snapshot_wires_longest_request_anomaly() {
        let (data, cwd, store) = super::tests::temp_store();
        let now = chrono::Utc::now().timestamp_millis() as u64;
        let mut first = timed(1, now - 10_000, now - 10_000, now - 9_000);
        let mut second = timed(2, now - 5_000, now - 5_000, now - 3_000);
        if let session::EventKind::AssistantMessage { turn, .. } = &mut first.kind {
            *turn = 1;
        }
        if let session::EventKind::AssistantMessage { turn, .. } = &mut second.kind {
            *turn = 2;
        }
        let task = task_with_events(
            data.path(),
            cwd.path(),
            &store,
            vec![
                session::EventKind::TurnStart { turn: 1 },
                first.kind,
                session::EventKind::TurnStart { turn: 2 },
                second.kind,
            ],
        );
        let snapshot = snapshot(
            &store,
            data.path(),
            MonitorRange::Today,
            "UTC",
            &HashMap::new(),
            &[],
            &HashMap::new(),
            3,
            &[],
            &crate::model_settings_cache::ModelSettingsCache::new(),
        )
        .unwrap();
        let anomaly = snapshot
            .anomalies
            .iter()
            .find(|anomaly| anomaly.task_id.as_deref() == Some(task.id.as_str()))
            .expect("snapshot 应带最长请求事实");
        assert_eq!(anomaly.kind, "request-longest");
        assert_eq!(anomaly.detail, "本次 2.0秒，此前最长 1.0秒");
    }

    #[test]
    fn longest_request_only_reports_when_current_exceeds_prior() {
        let events = vec![
            timed(1, 100, 1_000, 1_500),
            timed(2, 200, 2_000, 2_900),
            timed(3, 300, 3_000, 3_700),
        ];
        // 本次 700ms < 此前最长 900ms：不出。
        assert!(longest_request_anomaly(&events, "task-1", false, None, 0).is_none());
        // 没有此前请求：不出。
        assert!(longest_request_anomaly(&events[..1], "task-1", false, None, 0).is_none());
        // 本次 2.1 秒 > 此前 900ms：出，人话。
        let longer = timed(4, 400, 4_000, 6_100);
        let anomaly = longest_request_anomaly(
            &[events[0].clone(), events[1].clone(), longer],
            "task-1",
            false,
            None,
            0,
        )
        .unwrap();
        assert_eq!(anomaly.kind, "request-longest");
        assert_eq!(anomaly.detail, "本次 2.1秒，此前最长 900毫秒");
        let missing = timed(5, 500, 5_000, 5_700);
        let mut missing = missing;
        if let session::EventKind::AssistantMessage {
            request_at, stream, ..
        } = &mut missing.kind
        {
            *request_at = None;
            stream.clear();
        }
        assert!(longest_request_anomaly(&[missing], "task-1", false, None, 0).is_none());
    }

    #[test]
    fn human_duration_uses_minutes_seconds_milliseconds() {
        assert_eq!(human_duration(840_000), "14分00秒");
        assert_eq!(human_duration(21_000), "21秒");
        assert_eq!(human_duration(1_500), "1.5秒");
        assert_eq!(human_duration(10_000), "10秒");
        assert_eq!(human_duration(800), "800毫秒");
    }

    #[test]
    fn in_flight_uses_agent_memory_request_at() {
        let completed = timed(1, 1_000, 1_000, 1_500);
        let anomaly =
            longest_request_anomaly(&[completed], "task-1", true, Some(1_800), 3_000).unwrap();
        assert_eq!(anomaly.detail, "本次 1.2秒（在飞），此前最长 500毫秒");
        assert!(longest_request_anomaly(&[], "task-1", true, Some(2_000), 2_500).is_none());
    }

    #[test]
    fn in_flight_without_request_at_does_not_report() {
        let completed = timed(1, 1_000, 1_000, 1_500);
        let open =
            session::Event::new(2, 1_800, session::EventKind::StepStart { turn: 2, step: 1 });
        assert!(longest_request_anomaly(&[completed, open], "task-1", true, None, 3_000).is_none());
        assert!(
            longest_request_anomaly(
                &[session::Event::new(
                    1,
                    1_000,
                    session::EventKind::StepStart { turn: 1, step: 1 },
                )],
                "task-1",
                true,
                None,
                2_000,
            )
            .is_none()
        );
    }

    #[test]
    fn repeated_same_command_is_one_fact_and_other_bash_resets() {
        let bash = |seq, call: &str, command: &str| {
            session::Event::new(
                seq,
                10,
                session::EventKind::ToolCall {
                    turn: 1,
                    step: 1,
                    call_id: call.to_owned(),
                    name: "bash".to_owned(),
                    arguments: serde_json::json!({"command": command}).to_string(),
                },
            )
        };
        let result = |seq, call: &str, text: &str| {
            session::Event::new(
                seq,
                20,
                session::EventKind::ToolResult {
                    turn: 1,
                    step: 1,
                    message: Message::tool_result(call, text, false),
                    error: None,
                    meta: None,
                },
            )
        };
        let read = |seq| {
            session::Event::new(
                seq,
                15,
                session::EventKind::ToolCall {
                    turn: 1,
                    step: 1,
                    call_id: "read".to_owned(),
                    name: "read".to_owned(),
                    arguments: serde_json::json!({"path": "a"}).to_string(),
                },
            )
        };
        let events = vec![
            bash(1, "c1", "cargo test -q"),
            result(2, "c1", "ok"),
            read(3),
            bash(4, "c2", "cargo test -q"),
            result(5, "c2", "ok"),
            bash(6, "c3", "cargo test -q"),
            result(7, "c3", "ok"),
            bash(8, "c4", "cargo test -q"),
            result(9, "c4", "different"),
            bash(10, "c5", "ls"),
            result(11, "c5", "ok"),
        ];
        let facts = crate::commands::repeated_commands(&events);
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].count, 3);
        assert_eq!(facts[0].command, "cargo test -q");
    }

    #[test]
    fn multiple_attempts_are_summed_once() {
        let (data, cwd, store) = super::tests::temp_store();
        let task = task_with_usage(data.path(), cwd.path(), &store, &[8_054, 486]);
        // 第二个 Attempt：再 1000 input，monitor 应等于两个会话 stats 之和，不重复。
        let loaded = store.task(&task.id).unwrap().expect("任务存在");
        let first = loaded.latest_attempt().expect("第一个 Attempt").id;
        store
            .end_attempt(
                &task.id,
                first,
                1_700_000_000_000,
                tasks::AttemptEnd::Reported,
            )
            .unwrap();
        let attempt = store.begin_attempt(&task.id, 1_700_000_000_001).unwrap();
        let mut session = session::SessionStore::create(data.path(), cwd.path()).unwrap();
        session
            .append(&[
                session::EventKind::TurnStart { turn: 1 },
                session::EventKind::StepStart { turn: 1, step: 1 },
                assistant(1, 1_000, 10),
                session::EventKind::TurnEnd {
                    turn: 1,
                    reason: session::TurnEndReason::Completed,
                },
            ])
            .unwrap();
        store
            .attach_session(
                &task.id,
                attempt,
                tasks::ConversationId::new(session.id().to_string()),
            )
            .unwrap();
        let snapshot = snapshot(
            &store,
            data.path(),
            MonitorRange::Today,
            "UTC",
            &HashMap::new(),
            &[],
            &HashMap::new(),
            3,
            &[],
            &crate::model_settings_cache::ModelSettingsCache::new(),
        )
        .unwrap();
        let entry = snapshot
            .tasks
            .iter()
            .find(|entry| entry.task_id == task.id.as_str())
            .expect("任务在快照里");
        assert_eq!(entry.input_tokens, 9_540, "多 Attempt 每个会话只加一遍");
        assert_eq!(entry.requests, 3);
    }

    #[test]
    fn attempt_cost_is_computed_from_its_own_usage() {
        let (data, cwd, store) = super::tests::temp_store();
        let keyring = credentials::Keyring::open_read_only(data.path().to_path_buf(), None)
            .expect("空 keyring 也能打开");
        keyring
            .save_connection(credentials::NewConnection {
                id: "deepseek".to_owned(),
                name: "DeepSeek".to_owned(),
                model: "deepseek-flash".to_owned(),
                endpoint: "https://api.deepseek.com".to_owned(),
                api_key: "sk-test".to_owned(),
                preset: None,
                models: Some(vec![credentials::ModelRow {
                    id: "deepseek-flash".to_owned(),
                    name: None,
                    context_window: None,
                    max_tokens: None,
                    price_input: Some(1.0),
                    price_output: Some(2.0),
                    price_cache_read: Some(0.0),
                    price_cache_write: Some(0.0),
                    input: None,
                    reasoning_kind: None,
                    efforts: None,
                    effort_table: None,
                    overrides_by: Default::default(),
                }]),
                auth_header: None,
            })
            .expect("存连接");
        let task_fixture = task_with_usage(data.path(), cwd.path(), &store, &[8_054, 486]);
        let detail = task(
            &store,
            data.path(),
            MonitorTaskRequest {
                task_id: task_fixture.id.as_str().to_owned(),
                attempt_id: None,
            },
            false,
        )
        .unwrap();
        let attempt = detail.attempts.first().expect("有一个 Attempt");
        assert_eq!(attempt.input_tokens, 8_540);
        assert!(attempt.cost_usd.is_some(), "Attempt 花费按自己的日志现算");
        assert!(!attempt.unpriced, "有价目录里不能标无价");
    }

    #[test]
    fn attempt_without_price_is_unpriced_not_zero() {
        let (data, cwd, store) = super::tests::temp_store();
        let task_fixture = task_with_usage(data.path(), cwd.path(), &store, &[1_000]);
        let detail = task(
            &store,
            data.path(),
            MonitorTaskRequest {
                task_id: task_fixture.id.as_str().to_owned(),
                attempt_id: None,
            },
            false,
        )
        .unwrap();
        let attempt = detail.attempts.first().expect("有一个 Attempt");
        assert_eq!(attempt.cost_usd, None, "没价格不能算 0");
        assert!(attempt.unpriced, "没价格标不标无价");
    }

    /// `assistant/attempt` 流里厂商已报的用量和消息用量同源：任务合计、每日分组、
    /// 模型排行、全站环的 token 各算一次；没有用量帧的失败尝试不添行、不造 0。
    #[test]
    fn failed_attempt_usage_lands_in_task_day_model_and_ring_once() {
        let (data, cwd, store) = super::tests::temp_store();
        let keyring = credentials::Keyring::open(data.path(), None).expect("keyring");
        keyring
            .save_connection(credentials::NewConnection {
                id: "deepseek".to_owned(),
                name: "DeepSeek".to_owned(),
                model: "deepseek-flash".to_owned(),
                endpoint: "https://api.deepseek.com".to_owned(),
                api_key: "sk-test".to_owned(),
                preset: Some("deepseek".to_owned()),
                models: Some(vec![credentials::ModelRow {
                    id: "deepseek-flash".to_owned(),
                    name: None,
                    context_window: None,
                    max_tokens: None,
                    price_input: Some(2.0),
                    price_output: Some(3.0),
                    price_cache_read: None,
                    price_cache_write: None,
                    input: None,
                    reasoning_kind: None,
                    efforts: None,
                    effort_table: None,
                    overrides_by: Default::default(),
                }]),
                auth_header: None,
            })
            .expect("存连接");
        let now = 1_700_000_000_000_i64;
        let task = store
            .create_task(
                tasks::NewTask {
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    authorized: None,
                    project_id: None,
                    cwd_source: None,
                    title: "失败尝试用量".to_owned(),
                    requirement: "失败也要记账".to_owned(),
                    dod: "账对得上".to_owned(),
                    cwd: cwd.path().to_path_buf(),
                    conversation: tasks::ConversationId::new("kind"),
                    model: tasks::ModelChoice {
                        connection: "deepseek".to_owned(),
                        model: "deepseek-flash".to_owned(),
                        effort_wanted: "high".to_owned(),
                    },
                    tools: Vec::new(),
                    flow: None,
                },
                now,
            )
            .unwrap();
        let attempt = store.begin_attempt(&task.id, now).unwrap();
        let mut session = session::SessionStore::create(data.path(), cwd.path()).unwrap();
        let failed_usage = |input: u64, output: u64| session::EventKind::AssistantAttempt {
            turn: 1,
            step: 1,
            stream: vec![model::AssistantStreamRecord::Chunk {
                time: now as u64,
                chunk: model::StreamChunk::Usage {
                    usage: usage(input, output),
                },
            }],
            request_at: Some(now as u64),
            context_parts: None,
        };
        session
            .append(&[
                session::EventKind::TurnStart { turn: 1 },
                session::EventKind::StepStart { turn: 1, step: 1 },
                // 失败一次（厂商已报 50/3），再失败一次但什么都没报；最后一次成功。
                failed_usage(50, 3),
                session::EventKind::AssistantAttempt {
                    turn: 1,
                    step: 1,
                    stream: Vec::new(),
                    request_at: Some(now as u64),
                    context_parts: None,
                },
                assistant(1, 100, 5),
                session::EventKind::TurnEnd {
                    turn: 1,
                    reason: session::TurnEndReason::Completed,
                },
            ])
            .unwrap();
        store
            .attach_session(
                &task.id,
                attempt,
                tasks::ConversationId::new(session.id().to_string()),
            )
            .unwrap();
        let snapshot = snapshot(
            &store,
            data.path(),
            MonitorRange::Today,
            "UTC",
            &HashMap::new(),
            &[],
            &HashMap::new(),
            3,
            &[],
            &crate::model_settings_cache::ModelSettingsCache::new(),
        )
        .unwrap();
        let expected = (150.0 * 2.0 + 8.0 * 3.0) / 1_000_000.0;
        let entry = snapshot
            .tasks
            .iter()
            .find(|entry| entry.task_id == task.id.as_str())
            .expect("任务在快照里");
        assert_eq!(entry.input_tokens, 150, "50 失败尝试 + 100 成功消息");
        assert_eq!(entry.output_tokens, 8);
        assert!(
            (entry.cost_usd.expect("有价") - expected).abs() < 1e-12,
            "任务总额：{:?} != {expected}",
            entry.cost_usd
        );
        assert!(!entry.unpriced);

        let row = snapshot
            .models
            .iter()
            .find(|row| row.key == "deepseek-flash" && !row.is_dream)
            .expect("模型排行一行");
        assert_eq!(row.requests, 2, "失败一次 + 成功一次；没用量那次不添行");
        assert_eq!(row.input_tokens, 150);
        assert_eq!(row.output_tokens, 8);
        assert!(
            (row.cost_usd.expect("有价") - expected).abs() < 1e-12,
            "模型排行：{:?} != {expected}",
            row.cost_usd
        );
        assert!(!row.unpriced);

        let day = snapshot.days.first().expect("今天一根柱");
        assert_eq!(day.requests, 2, "当天请求数同样不漏不重");
        assert_eq!(day.input_tokens, 150);
        assert_eq!(day.output_tokens, 8);
        assert!(
            (day.cost_usd.expect("有价") - expected).abs() < 1e-12,
            "每日合计：{:?} != {expected}",
            day.cost_usd
        );
        let group = day
            .groups
            .iter()
            .find(|group| group.label == "个人")
            .expect("个人组");
        assert!(
            (group.cost_usd.expect("有价") - expected).abs() < 1e-12,
            "每日分组：{:?} != {expected}",
            group.cost_usd
        );
        assert_eq!(group.unpriced, 0);
        assert_eq!(snapshot.rings.tokens, 158, "全站环 token：53 + 105");
        assert!(
            (snapshot.rings.cost_usd.expect("有价") - expected).abs() < 1e-12,
            "全站环金额：{:?} != {expected}",
            snapshot.rings.cost_usd
        );
    }
}

#[cfg(test)]
mod t075_price_tests {
    use super::*;

    fn connection(id: &str, input_price: f64) -> credentials::ConnectionInfo {
        credentials::ConnectionInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            model: "priced-model".to_owned(),
            endpoint: "https://api.example.com/anthropic".to_owned(),
            saved_at: 0,
            check: credentials::CheckState::Never,
            key_saved: true,
            preset: "deepseek".to_owned(),
            models: Some(vec![credentials::ModelRow {
                id: "priced-model".to_owned(),
                name: None,
                context_window: None,
                max_tokens: None,
                price_input: Some(input_price),
                price_output: None,
                price_cache_read: None,
                price_cache_write: None,
                input: None,
                reasoning_kind: None,
                efforts: None,
                effort_table: None,
                overrides_by: Default::default(),
            }]),
            auth_header: None,
        }
    }

    fn event(seq: u64, time: u64) -> session::Event {
        session::Event::new(
            seq,
            time,
            EventKind::AssistantMessage {
                turn: 1,
                step: 1,
                message: model::Message::assistant(
                    vec![model::ContentBlock::text("ok")],
                    "example",
                    "priced-model",
                ),
                stream: Vec::new(),
                usage: Some(model::Usage {
                    input_tokens: Some(1_000_000),
                    output_tokens: Some(0),
                    reasoning_tokens: None,
                    cache_read_input_tokens: Some(0),
                    cache_creation_input_tokens: Some(0),
                }),
                interrupted: None,
                effort: None,
                effort_wanted: None,
                request_at: Some(time),
                context_parts: None,
            },
        )
    }

    fn agg() -> Agg {
        Agg {
            connections: vec![connection("cheap", 1.0), connection("expensive", 100.0)],
            catalog: model::catalog::snapshot(),
            models: Vec::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            tasks: Vec::new(),
            anomalies: Vec::new(),
            days: BTreeMap::new(),
            project_labels: HashMap::new(),
        }
    }

    #[test]
    fn price_uses_event_connection_not_first_matching_model() {
        let time = 1_700_000_000_000;
        let mut cheap = agg();
        let mut rings = MonitorRings::default();
        cheap.add_events(
            &[
                session::Event::new(1, time - 10, EventKind::TurnStart { turn: 1 }),
                event(2, time),
            ],
            None,
            &CostGroup::Kind,
            &session::ModelSelection {
                connection: "cheap".to_owned(),
                model: "priced-model".to_owned(),
                effort_wanted: "high".to_owned(),
            },
            "UTC".parse().unwrap(),
            &mut rings,
        );
        assert_eq!(cheap.models[0].cost_usd, Some(1.0), "cheap 连接价");
        assert_eq!(
            cheap.days.values().next().and_then(|day| day.cost_usd),
            Some(1.0),
            "日柱同样按事件连接价"
        );
        assert!(!rings.unpriced, "有价连接不能标无价");

        let mut expensive = agg();
        let mut ring2 = MonitorRings::default();
        expensive.add_events(
            &[event(2, time)],
            None,
            &CostGroup::Kind,
            &session::ModelSelection {
                connection: "expensive".to_owned(),
                model: "priced-model".to_owned(),
                effort_wanted: "high".to_owned(),
            },
            "UTC".parse().unwrap(),
            &mut ring2,
        );
        assert_eq!(
            expensive.models[0].cost_usd,
            Some(100.0),
            "expensive 连接价"
        );
    }

    #[test]
    fn unknown_connection_is_unpriced_not_borrowed_from_first() {
        let mut agg = agg();
        let mut rings = MonitorRings::default();
        agg.add_events(
            &[event(2, 1_700_000_000_000)],
            None,
            &CostGroup::Kind,
            &session::ModelSelection {
                connection: "missing".to_owned(),
                model: "priced-model".to_owned(),
                effort_wanted: "high".to_owned(),
            },
            "UTC".parse().unwrap(),
            &mut rings,
        );
        assert_eq!(agg.models[0].cost_usd, None);
        assert!(rings.unpriced);
    }

    /// 看图工具（vision_describe）的用量在 tool/result meta 里；监控也要把它算进
    /// 触发的会话/任务，缺价只标 unpriced。
    #[test]
    fn vision_tool_meta_counts_in_the_monitor_rows_and_day() {
        let mut agg = Agg {
            connections: Vec::new(),
            catalog: model::catalog::snapshot(),
            models: Vec::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            tasks: Vec::new(),
            anomalies: Vec::new(),
            days: BTreeMap::new(),
            project_labels: HashMap::new(),
        };
        let event = session::Event::new(
            1,
            1_000,
            EventKind::ToolResult {
                turn: 1,
                step: 1,
                message: model::Message::tool_result("call-vision", "ok", false),
                error: None,
                meta: Some(serde_json::json!({
                    "visionUsage": [{
                        "connection": "vision",
                        "model": "vision-model",
                        "effort": "low",
                        "usage": {"inputTokens": 50, "outputTokens": 3}
                    }]
                })),
            },
        );
        let selection = session::ModelSelection {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        };
        agg.add_events(
            &[event],
            Some("task-1"),
            &CostGroup::Personal,
            &selection,
            chrono_tz::UTC,
            &mut MonitorRings::default(),
        );
        let row = agg
            .models
            .iter()
            .find(|row| row.key == "vision-model")
            .expect("看图模型要有一行");
        assert_eq!(row.requests, 1);
        assert_eq!(row.input_tokens, 50);
        assert_eq!(row.output_tokens, 3);
        assert!(row.cost_usd.is_none(), "没有连接价，不写 0");
        assert!(row.unpriced);
        let day = agg.days.values().next().expect("当天");
        let group = day
            .groups
            .iter()
            .find(|group| group.label == "个人")
            .expect("个人组");
        assert_eq!(group.unpriced, 1);
        assert!(group.cost_usd.is_none());
    }

    /// 压缩指定了别的连接时，监控也按事件里的连接取价；旧事件退回这一轮对话连接。
    #[test]
    fn compaction_uses_the_connection_recorded_on_the_event() {
        let time = 1_700_000_000_000;
        let event = |connection: Option<&str>| {
            session::Event::new(
                1,
                time,
                EventKind::CompactionSummary {
                    compaction_id: "c-1".to_owned(),
                    source_command_id: None,
                    summary: Vec::new(),
                    raw_output: Vec::new(),
                    llm_stream_call: false,
                    shadowed_range: session::ShadowedRange { start: 0, end: 1 },
                    shadowed_seqs: Vec::new(),
                    shadowed_token_count: 0,
                    provider: "example".to_owned(),
                    model: "priced-model".to_owned(),
                    connection: connection.map(str::to_owned),
                    max_tokens: None,
                    usage: Some(model::Usage {
                        input_tokens: Some(1_000_000),
                        output_tokens: Some(0),
                        reasoning_tokens: None,
                        cache_read_input_tokens: Some(0),
                        cache_creation_input_tokens: Some(0),
                    }),
                    context: None,
                },
            )
        };
        let selection = session::ModelSelection {
            connection: "cheap".to_owned(),
            model: "priced-model".to_owned(),
            effort_wanted: "high".to_owned(),
        };
        let mut specified = agg();
        let mut rings = MonitorRings::default();
        specified.add_events(
            &[event(Some("expensive"))],
            None,
            &CostGroup::Kind,
            &selection,
            "UTC".parse().unwrap(),
            &mut rings,
        );
        assert_eq!(
            specified.models[0].cost_usd,
            Some(100.0),
            "按事件里 expensive 连接价，不是对话的 cheap 价"
        );
        assert!(!rings.unpriced);

        let mut legacy = agg();
        let mut legacy_rings = MonitorRings::default();
        legacy.add_events(
            &[event(None)],
            None,
            &CostGroup::Kind,
            &selection,
            "UTC".parse().unwrap(),
            &mut legacy_rings,
        );
        assert_eq!(
            legacy.models[0].cost_usd,
            Some(1.0),
            "旧事件没有连接就退回这一轮对话连接"
        );
    }
}

#[cfg(test)]
mod range_start_tests {
    use super::*;

    fn usage(input: u64, output: u64) -> model::Usage {
        model::Usage {
            input_tokens: Some(input),
            output_tokens: Some(output),
            reasoning_tokens: None,
            cache_read_input_tokens: Some(0),
            cache_creation_input_tokens: Some(0),
        }
    }

    fn failed_attempt(input: u64, output: u64, request_at: u64) -> session::EventKind {
        session::EventKind::AssistantAttempt {
            turn: 1,
            step: 1,
            stream: vec![model::AssistantStreamRecord::Chunk {
                time: request_at,
                chunk: model::StreamChunk::Usage {
                    usage: usage(input, output),
                },
            }],
            request_at: Some(request_at),
            context_parts: None,
        }
    }

    fn chose(connection: &str, model: &str) -> session::EventKind {
        session::EventKind::SessionModel {
            connection: connection.to_owned(),
            model: model.to_owned(),
            effort_wanted: "high".to_owned(),
        }
    }

    fn selection(connection: &str, model: &str) -> session::ModelSelection {
        session::ModelSelection {
            connection: connection.to_owned(),
            model: model.to_owned(),
            effort_wanted: "high".to_owned(),
        }
    }

    /// 任务行上的角色选型 A（2/3 美元每百万 token）和日志里实际选的 B（100/200）异价。
    fn two_priced_connections(keyring: &credentials::Keyring) {
        save_connection(keyring, "deepseek", "deepseek-flash", 2.0, 3.0);
        save_connection(keyring, "backup", "backup-pro", 100.0, 200.0);
    }

    fn save_connection(
        keyring: &credentials::Keyring,
        id: &str,
        model: &str,
        input_price: f64,
        output_price: f64,
    ) {
        keyring
            .save_connection(credentials::NewConnection {
                id: id.to_owned(),
                name: id.to_owned(),
                model: model.to_owned(),
                endpoint: "https://api.example.com/anthropic".to_owned(),
                api_key: "sk-test".to_owned(),
                preset: Some("deepseek".to_owned()),
                models: Some(vec![credentials::ModelRow {
                    id: model.to_owned(),
                    name: None,
                    context_window: None,
                    max_tokens: None,
                    price_input: Some(input_price),
                    price_output: Some(output_price),
                    price_cache_read: None,
                    price_cache_write: None,
                    input: None,
                    reasoning_kind: None,
                    efforts: None,
                    effort_table: None,
                    overrides_by: Default::default(),
                }]),
                auth_header: None,
            })
            .expect("存连接");
    }

    fn task_with_session(
        data: &std::path::Path,
        cwd: &std::path::Path,
        store: &Store,
        connection: &str,
        model: &str,
    ) -> (tasks::Task, session::SessionStore) {
        let now = 1_700_000_000_000_i64;
        let task = store
            .create_task(
                tasks::NewTask {
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    authorized: None,
                    project_id: None,
                    cwd_source: None,
                    title: "跨日计价".to_owned(),
                    requirement: "同一笔用量按实际选的模型算".to_owned(),
                    dod: "四个面同额".to_owned(),
                    cwd: cwd.to_path_buf(),
                    conversation: tasks::ConversationId::new("kind"),
                    model: tasks::ModelChoice {
                        connection: connection.to_owned(),
                        model: model.to_owned(),
                        effort_wanted: "high".to_owned(),
                    },
                    tools: Vec::new(),
                    flow: None,
                },
                now,
            )
            .unwrap();
        let attempt = store.begin_attempt(&task.id, now).unwrap();
        let session = session::SessionStore::create(data, cwd).unwrap();
        store
            .attach_session(
                &task.id,
                attempt,
                tasks::ConversationId::new(session.id().to_string()),
            )
            .unwrap();
        (task, session)
    }

    /// 正式读：和任务读同一个 session_stats，从完整会话日志现算。
    fn formal_stats(
        data: &std::path::Path,
        session: &session::SessionStore,
        keyring: &credentials::Keyring,
        base: &session::ModelSelection,
    ) -> (Vec<session::Event>, stats::SessionStats) {
        let all = session::SessionStore::open_read_only(data, session.id())
            .expect("正式读会话")
            .events()
            .to_vec();
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        let result = stats::session_stats(&all, &keyring.view().connections, &catalog, base, 0, 0);
        (all, result)
    }

    fn today_start() -> u64 {
        range_start(MonitorRange::Today, "UTC", Utc::now().timestamp_millis()) as u64
    }

    fn close(actual: Option<f64>, expected: f64) -> bool {
        matches!(actual, Some(value) if (value - expected).abs() < 1e-12)
    }

    fn snapshot_of(
        store: &Store,
        data: &std::path::Path,
        range: MonitorRange,
    ) -> MonitorSnapshotResponse {
        snapshot(
            store,
            data,
            range,
            "UTC",
            &HashMap::new(),
            &[],
            &HashMap::new(),
            3,
            &[],
            &crate::model_settings_cache::ModelSettingsCache::new(),
        )
        .unwrap()
    }

    fn task_cost(snapshot: &MonitorSnapshotResponse, task_id: &str) -> Option<f64> {
        snapshot
            .tasks
            .iter()
            .find(|entry| entry.task_id == task_id)
            .and_then(|entry| entry.cost_usd)
    }

    /// 同一笔用量在任务行、日组、模型排行、全站环/个人环上同额，且按 B 的名字与价。
    #[track_caller]
    fn assert_priced_everywhere(
        snapshot: &MonitorSnapshotResponse,
        task_id: &str,
        model: &str,
        tokens: (u64, u64),
        cost: f64,
    ) {
        let entry = snapshot
            .tasks
            .iter()
            .find(|entry| entry.task_id == task_id)
            .expect("任务行在快照里");
        assert_eq!(
            (entry.input_tokens, entry.output_tokens),
            tokens,
            "任务行 token"
        );
        assert!(
            close(entry.cost_usd, cost),
            "任务行金额：{:?} != {cost}",
            entry.cost_usd
        );
        assert!(!entry.unpriced, "任务行不能标无价");

        let row = snapshot
            .models
            .iter()
            .find(|row| row.key == model && !row.is_kind && !row.is_dream)
            .expect("模型排行一行");
        assert_eq!(row.requests, 1, "一笔用量排行只记一次");
        assert_eq!((row.input_tokens, row.output_tokens), tokens, "排行 token");
        assert!(
            close(row.cost_usd, cost),
            "排行金额：{:?} != {cost}",
            row.cost_usd
        );
        assert!(!row.unpriced);

        let day = snapshot
            .days
            .iter()
            .find(|day| day.requests > 0)
            .expect("有请求的日柱");
        assert_eq!(day.requests, 1);
        assert_eq!((day.input_tokens, day.output_tokens), tokens, "日柱 token");
        assert!(
            close(day.cost_usd, cost),
            "日柱金额：{:?} != {cost}",
            day.cost_usd
        );
        assert_eq!(day.unpriced, 0);
        let group = day
            .groups
            .iter()
            .find(|group| group.label == "个人")
            .expect("个人日组");
        assert!(
            close(group.cost_usd, cost),
            "日组金额：{:?} != {cost}",
            group.cost_usd
        );
        assert_eq!(group.unpriced, 0);

        assert_eq!(snapshot.rings.tokens, tokens.0 + tokens.1, "全站环 token");
        assert!(
            close(snapshot.rings.cost_usd, cost),
            "全站环金额：{:?} != {cost}",
            snapshot.rings.cost_usd
        );
        assert!(!snapshot.rings.unpriced);
        assert_eq!(
            snapshot.personal_rings.tokens,
            tokens.0 + tokens.1,
            "个人环 token"
        );
        assert!(
            close(snapshot.personal_rings.cost_usd, cost),
            "个人环金额：{:?} != {cost}",
            snapshot.personal_rings.cost_usd
        );
    }

    /// 昨晚已经生效的 B（session/model 与 turn/start 都在范围外）决定今天这笔失败用量的身份：
    /// 任务行、日组、模型排行、环都按 B 计价；今日与近七日同额。
    #[test]
    fn selection_effective_before_the_range_prices_the_in_range_attempt() {
        let (data, cwd, store) = super::tests::temp_store();
        let keyring = credentials::Keyring::open(data.path(), None).expect("keyring");
        two_priced_connections(&keyring);
        let start = today_start();
        let (task, mut session) = task_with_session(
            data.path(),
            cwd.path(),
            &store,
            "deepseek",
            "deepseek-flash",
        );
        session
            .append_with_time(
                &[
                    chose("backup", "backup-pro"),
                    session::EventKind::TurnStart { turn: 1 },
                ],
                start - 3_600_000,
            )
            .unwrap();
        session
            .append_with_time(
                &[
                    session::EventKind::StepStart { turn: 1, step: 1 },
                    failed_attempt(50, 3, start + 60_000),
                ],
                start + 60_000,
            )
            .unwrap();

        let (_, expected) = formal_stats(
            data.path(),
            &session,
            &keyring,
            &selection("deepseek", "deepseek-flash"),
        );
        assert_eq!((expected.input_tokens, expected.output_tokens), (50, 3));
        assert!(!expected.unpriced, "B 有价");
        let expected_cost = (50.0 * 100.0 + 3.0 * 200.0) / 1_000_000.0;
        assert!(
            close(expected.cost_usd, expected_cost),
            "完整日志正式读：{:?} != {expected_cost}",
            expected.cost_usd
        );

        let today = snapshot_of(&store, data.path(), MonitorRange::Today);
        assert_priced_everywhere(
            &today,
            task.id.as_str(),
            "backup-pro",
            (50, 3),
            expected_cost,
        );
        let week = snapshot_of(&store, data.path(), MonitorRange::Last7Days);
        assert_priced_everywhere(
            &week,
            task.id.as_str(),
            "backup-pro",
            (50, 3),
            expected_cost,
        );
        assert_eq!(
            task_cost(&week, task.id.as_str()),
            task_cost(&today, task.id.as_str()),
            "同一笔失败用量切范围同额"
        );
    }

    /// session/model 在范围起点前写、turn/start 在范围内：待生效的选择也不能被日期裁掉。
    #[test]
    fn selection_pending_at_the_range_start_prices_the_in_range_attempt() {
        let (data, cwd, store) = super::tests::temp_store();
        let keyring = credentials::Keyring::open(data.path(), None).expect("keyring");
        two_priced_connections(&keyring);
        let start = today_start();
        let (task, mut session) = task_with_session(
            data.path(),
            cwd.path(),
            &store,
            "deepseek",
            "deepseek-flash",
        );
        session
            .append_with_time(&[chose("backup", "backup-pro")], start - 3_600_000)
            .unwrap();
        session
            .append_with_time(
                &[
                    session::EventKind::TurnStart { turn: 1 },
                    session::EventKind::StepStart { turn: 1, step: 1 },
                    failed_attempt(50, 3, start + 60_000),
                ],
                start + 60_000,
            )
            .unwrap();

        let (_, expected) = formal_stats(
            data.path(),
            &session,
            &keyring,
            &selection("deepseek", "deepseek-flash"),
        );
        let expected_cost = (50.0 * 100.0 + 3.0 * 200.0) / 1_000_000.0;
        assert!(
            close(expected.cost_usd, expected_cost),
            "完整日志正式读：{:?} != {expected_cost}",
            expected.cost_usd
        );

        let today = snapshot_of(&store, data.path(), MonitorRange::Today);
        assert_priced_everywhere(
            &today,
            task.id.as_str(),
            "backup-pro",
            (50, 3),
            expected_cost,
        );
    }

    /// 范围外的请求不算：昨晚那笔已报用量不进任务行、日组、排行、环；今天这笔仍按 B 计价。
    #[test]
    fn usage_before_the_range_start_is_not_counted() {
        let (data, cwd, store) = super::tests::temp_store();
        let keyring = credentials::Keyring::open(data.path(), None).expect("keyring");
        two_priced_connections(&keyring);
        let start = today_start();
        let (task, mut session) = task_with_session(
            data.path(),
            cwd.path(),
            &store,
            "deepseek",
            "deepseek-flash",
        );
        session
            .append_with_time(
                &[
                    chose("backup", "backup-pro"),
                    session::EventKind::TurnStart { turn: 1 },
                    session::EventKind::StepStart { turn: 1, step: 1 },
                    failed_attempt(1_000, 10, start - 3_600_000),
                ],
                start - 3_600_000,
            )
            .unwrap();
        session
            .append_with_time(
                &[
                    session::EventKind::StepStart { turn: 1, step: 2 },
                    failed_attempt(50, 3, start + 60_000),
                ],
                start + 60_000,
            )
            .unwrap();

        let base = selection("deepseek", "deepseek-flash");
        let (all, full) = formal_stats(data.path(), &session, &keyring, &base);
        let prefix: Vec<session::Event> = all
            .iter()
            .filter(|event| event.time < start)
            .cloned()
            .collect();
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        let before =
            stats::session_stats(&prefix, &keyring.view().connections, &catalog, &base, 0, 0);
        assert_eq!(full.input_tokens, 1_050, "范围外那笔确实在完整日志里");
        assert_eq!(
            (
                full.input_tokens - before.input_tokens,
                full.output_tokens - before.output_tokens
            ),
            (50, 3),
            "范围内一笔"
        );
        let expected_cost = full.cost_usd.expect("有价") - before.cost_usd.expect("前段有价");
        assert!(
            close(
                Some(expected_cost),
                (50.0 * 100.0 + 3.0 * 200.0) / 1_000_000.0
            ),
            "范围内期望：{expected_cost}"
        );

        let today = snapshot_of(&store, data.path(), MonitorRange::Today);
        assert_priced_everywhere(
            &today,
            task.id.as_str(),
            "backup-pro",
            (50, 3),
            expected_cost,
        );
    }

    /// 起点前的选择指向没连上的连接：这笔用量标无价，不拿任务行 A 的价格顶。
    #[test]
    fn selection_before_the_range_to_an_unknown_connection_is_unpriced() {
        let (data, cwd, store) = super::tests::temp_store();
        let keyring = credentials::Keyring::open(data.path(), None).expect("keyring");
        save_connection(&keyring, "deepseek", "deepseek-flash", 2.0, 3.0);
        let start = today_start();
        let (task, mut session) = task_with_session(
            data.path(),
            cwd.path(),
            &store,
            "deepseek",
            "deepseek-flash",
        );
        session
            .append_with_time(
                &[
                    chose("ghost", "ghost-model"),
                    session::EventKind::TurnStart { turn: 1 },
                ],
                start - 3_600_000,
            )
            .unwrap();
        session
            .append_with_time(
                &[
                    session::EventKind::StepStart { turn: 1, step: 1 },
                    failed_attempt(50, 3, start + 60_000),
                ],
                start + 60_000,
            )
            .unwrap();

        let (_, expected) = formal_stats(
            data.path(),
            &session,
            &keyring,
            &selection("deepseek", "deepseek-flash"),
        );
        assert!(
            expected.cost_usd.is_none() && expected.unpriced,
            "未知连接在正式读里就是无价：{:?}",
            expected.cost_usd
        );

        let today = snapshot_of(&store, data.path(), MonitorRange::Today);
        let entry = today
            .tasks
            .iter()
            .find(|entry| entry.task_id == task.id.as_str())
            .expect("任务行");
        assert_eq!(entry.cost_usd, None);
        assert!(entry.unpriced, "未知连接不猜价");
        assert_eq!(entry.input_tokens, 50);
        let row = today
            .models
            .iter()
            .find(|row| row.key == "ghost-model")
            .expect("排行按未知连接那轮的模型");
        assert_eq!(row.cost_usd, None);
        assert!(row.unpriced);
        let day = today
            .days
            .iter()
            .find(|day| day.requests > 0)
            .expect("日柱");
        assert_eq!(day.cost_usd, None);
        assert_eq!(day.unpriced, 1);
        let group = day
            .groups
            .iter()
            .find(|group| group.label == "个人")
            .expect("个人日组");
        assert_eq!(group.cost_usd, None);
        assert_eq!(group.unpriced, 1);
        assert_eq!(today.rings.cost_usd, None);
        assert!(today.rings.unpriced);
    }

    /// Kind 会话同一套起点语义：旧路径拿「最后选择」当整段基价，换范围会换身份。
    #[test]
    fn kind_usage_keeps_the_selection_effective_at_the_range_start() {
        let (data, _, store) = super::tests::temp_store();
        let keyring = credentials::Keyring::open(data.path(), None).expect("keyring");
        two_priced_connections(&keyring);
        let start = today_start();
        let kind_events = vec![
            session::Event::new(1, start - 3_600_000, chose("backup", "backup-pro")),
            session::Event::new(
                2,
                start - 3_600_000,
                session::EventKind::TurnStart { turn: 1 },
            ),
            session::Event::new(
                3,
                start + 60_000,
                session::EventKind::StepStart { turn: 1, step: 1 },
            ),
            session::Event::new(4, start + 60_000, failed_attempt(50, 3, start + 60_000)),
            session::Event::new(5, start + 120_000, chose("deepseek", "deepseek-flash")),
            session::Event::new(
                6,
                start + 120_000,
                session::EventKind::TurnStart { turn: 2 },
            ),
        ];
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        let base = session::last_model_selection(&kind_events).expect("最后的选择");
        let expected = stats::session_stats(
            &kind_events,
            &keyring.view().connections,
            &catalog,
            &base,
            0,
            0,
        );
        let expected_cost = (50.0 * 100.0 + 3.0 * 200.0) / 1_000_000.0;
        assert!(
            close(expected.cost_usd, expected_cost),
            "完整日志正式读：{:?} != {expected_cost}",
            expected.cost_usd
        );

        let snapshot = snapshot(
            &store,
            data.path(),
            MonitorRange::Today,
            "UTC",
            &HashMap::new(),
            &[],
            &HashMap::new(),
            3,
            &kind_events,
            &crate::model_settings_cache::ModelSettingsCache::new(),
        )
        .unwrap();
        let row = snapshot
            .models
            .iter()
            .find(|row| row.key == "backup-pro" && row.is_kind)
            .expect("Kind 排行按起点生效的 B");
        assert_eq!(row.requests, 1);
        assert_eq!((row.input_tokens, row.output_tokens), (50, 3));
        assert!(
            close(row.cost_usd, expected_cost),
            "Kind 排行金额：{:?} != {expected_cost}",
            row.cost_usd
        );
        let day = snapshot
            .days
            .iter()
            .find(|day| day.requests > 0)
            .expect("日柱");
        assert!(close(day.cost_usd, expected_cost), "Kind 日柱金额");
        let group = day
            .groups
            .iter()
            .find(|group| group.label == "Kind 对话")
            .expect("Kind 日组");
        assert!(close(group.cost_usd, expected_cost), "Kind 日组金额");
        assert!(close(snapshot.rings.cost_usd, expected_cost), "全站环金额");
        assert_eq!(snapshot.rings.tokens, 53);
        assert_eq!(snapshot.personal_rings.tokens, 0, "Kind 不进个人环");
    }
}

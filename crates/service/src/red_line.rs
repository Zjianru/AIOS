//! 总任务的两条红线（D155/D160/D175）——生效值、用量、区段和排序键。
//!
//! 本模块只读事实：任务库（Task.parent 树、red_line 覆盖项）+ 设置默认 + 各任务会话里的用量。
//! 生效值 = 这一件单独改过的项 + 当前设置默认（D175）；页面只显示，不自己合。
//! 两条线：时间线（从总任务开跑按钟点走）和花费线（各层合计），先碰哪条照哪条算。

use std::path::{Path, PathBuf};

use credentials::ConnectionInfo;
use model::catalog::CatalogSnapshot;

use crate::protocol::TaskUsageView;
use crate::settings;
use crate::work::{DragFact, GraphProgress, LineFact};
use tasks::Task;

/// 用户直接给的硬期限（本地时间）→ Unix 毫秒。
///
/// 用户给值就原样写、不乘 1.5（×1.5 只用于 Kind 的估计）；三处入口（task_red_lines、
/// task_accept、task_graph_propose）共用这一份解析。
pub(crate) fn parse_local_deadline(text: &str) -> Result<i64, String> {
    use chrono::{Local, NaiveDateTime, TimeZone};
    const FORMATS: [&str; 3] = ["%Y-%m-%d %H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M"];
    for format in FORMATS {
        if let Ok(naive) = NaiveDateTime::parse_from_str(text, format)
            && let Some(at) = Local.from_local_datetime(&naive).earliest()
        {
            return Ok(at.timestamp_millis());
        }
    }
    Err(format!(
        "deadline_local 要用本地时间「YYYY-MM-DD HH:MM」：{text}"
    ))
}

/// 一条线算出来的名次（D160 排序用）：颜色 rank 2/1/0，越过黄点多少（万分之几，越大越紧）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LineKey {
    pub rank: u8,
    pub over: i64,
}

impl LineKey {
    /// 没线/关了变色：rank 0、越过量取最小（排在同色的最后面）。
    pub(crate) const NONE: Self = Self {
        rank: 0,
        over: i64::MIN,
    };
}

/// 一个任务的用量（只读；费用单位是美元分，None = 一个价格都没有）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TaskUsage {
    pub tokens: u64,
    pub cost_cents: Option<i64>,
    /// 有用量但缺价格（部分未知）。
    pub unpriced: bool,
}

/// 用量从哪来：生产里读会话日志，测试里给固定值。
pub(crate) trait UsageSource {
    fn usage_of(&self, task: &Task) -> TaskUsage;
}

/// 不给用量（只测时间线和排序用）。
pub(crate) struct NoUsage;

impl UsageSource for NoUsage {
    fn usage_of(&self, _task: &Task) -> TaskUsage {
        TaskUsage::default()
    }
}

/// 真用量：逐 Attempt 打开会话日志，照监控同一套价格口径现算，不落库。
pub(crate) struct DiskUsage {
    data_dir: PathBuf,
    connections: Vec<ConnectionInfo>,
    catalog: CatalogSnapshot,
}

impl DiskUsage {
    pub(crate) fn new(data_dir: &Path) -> Self {
        let connections = credentials::Keyring::open_read_only(data_dir.to_path_buf(), None)
            .ok()
            .map(|keyring| keyring.view().connections)
            .unwrap_or_default();
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        Self {
            data_dir: data_dir.to_path_buf(),
            connections,
            catalog,
        }
    }
}

impl UsageSource for DiskUsage {
    fn usage_of(&self, task: &Task) -> TaskUsage {
        let selection = session::ModelSelection {
            connection: task.model.connection.clone(),
            model: task.model.model.clone(),
            effort_wanted: task.model.effort_wanted.clone(),
        };
        let mut usage = TaskUsage::default();
        for attempt in task.runs.iter().flat_map(|run| &run.attempts) {
            let Some(conversation) = &attempt.conversation else {
                continue;
            };
            let Ok(session_id) = session::SessionId::parse(conversation.as_str()) else {
                continue;
            };
            let Ok(store) = session::SessionStore::open_read_only(&self.data_dir, &session_id) else {
                continue;
            };
            let events = store.events().to_vec();
            let stats = crate::stats::session_stats(
                &events,
                &self.connections,
                &self.catalog,
                &selection,
                0,
                0,
            );
            usage.tokens = usage
                .tokens
                .saturating_add(stats.input_tokens)
                .saturating_add(stats.output_tokens);
            match stats.cost_usd {
                Some(cost) => {
                    let cents = (cost * 100.0).round() as i64;
                    usage.cost_cents = Some(usage.cost_cents.unwrap_or(0).saturating_add(cents));
                }
                None => {
                    usage.unpriced |= stats.turns > 0;
                }
            }
        }
        usage
    }
}

/// 一个总任务下的各层合计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RootUsage {
    /// 已知部分的合计（分）；None = 一层价格都没有。
    pub cost_cents: Option<i64>,
    /// 各层里缺价格的件数。
    pub unpriced: u32,
    pub tokens: u64,
}

pub(crate) fn root_usage(members: &[&Task], usage: &dyn UsageSource) -> RootUsage {
    let mut total = RootUsage::default();
    for task in members {
        let item = usage.usage_of(task);
        total.tokens = total.tokens.saturating_add(item.tokens);
        if let Some(cents) = item.cost_cents {
            total.cost_cents = Some(total.cost_cents.unwrap_or(0).saturating_add(cents));
        }
        if item.unpriced {
            total.unpriced += 1;
        }
    }
    total
}

/// 一个总任务生效的那几条线（本任务覆盖项 + 当前设置默认，D175）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EffectiveLine {
    pub cost_limit_cents: Option<i64>,
    pub deadline_at: Option<i64>,
    pub yellow_pct: u8,
    pub red_pct: u8,
    pub color: bool,
    pub notify: bool,
    /// 本任务单独改过的项；空 = 全跟默认。
    pub owned: Vec<String>,
}

impl EffectiveLine {
    /// 两条线里至少填了一条才算这个总任务有线。
    pub(crate) fn has_line(&self) -> bool {
        self.cost_limit_cents.is_some() || self.deadline_at.is_some()
    }
}

pub(crate) fn effective_line(root: &Task, settings: &settings::Settings) -> EffectiveLine {
    let line = &root.red_line;
    let mut owned = Vec::new();
    if line.cost_limit_cents.is_some() {
        owned.push("cost".to_owned());
    }
    if line.deadline_at.is_some() {
        owned.push("deadline".to_owned());
    }
    if line.yellow_pct.is_some() {
        owned.push("yellowPct".to_owned());
    }
    if line.red_pct.is_some() {
        owned.push("redPct".to_owned());
    }
    if line.color.is_some() {
        owned.push("color".to_owned());
    }
    if line.notify.is_some() {
        owned.push("notify".to_owned());
    }
    EffectiveLine {
        cost_limit_cents: line.cost_limit_cents,
        deadline_at: line.deadline_at,
        // 黄要在红前面；旧行/坏数据按设置默认读。
        yellow_pct: line.yellow_pct.unwrap_or(settings.exec.yellow_pct).min(99),
        red_pct: line.red_pct.unwrap_or(settings.exec.red_pct).clamp(1, 100),
        color: line.color.unwrap_or(settings.exec.color),
        notify: line.notify.unwrap_or(settings.exec.notify),
        owned,
    }
}

/// 时间线从总任务开跑算起：图按用户确认那一刻，单派按创建；旧行缺确认记录按创建。
pub(crate) fn start_at(root: &Task) -> i64 {
    root.arrangement
        .as_ref()
        .and_then(|arrangement| arrangement.confirmed.as_ref())
        .map(|confirmed| confirmed.at)
        .unwrap_or(root.created_at)
}

/// 做到几成：Task.parent 树展开到最底层（叶子）里 stage=closed 的占比；没有子任务 None。
pub(crate) fn graph_progress(all: &[Task], root_id: &str) -> Option<GraphProgress> {
    let under: Vec<&Task> = all
        .iter()
        .filter(|task| is_under(task, all, root_id))
        .collect();
    if under.len() <= 1 {
        return None;
    }
    let parents: std::collections::HashSet<&str> = under
        .iter()
        .filter_map(|task| task.parent.as_ref().map(|id| id.as_str()))
        .collect();
    let leaves: Vec<&&Task> = under
        .iter()
        .filter(|task| !parents.contains(task.id.as_str()))
        .collect();
    if leaves.is_empty() {
        return None;
    }
    // 程序门和里程碑不算一步（D155：最底层子任务；门是把关的）。
    let counted: Vec<&&&Task> = leaves
        .iter()
        .filter(|task| !task.is_gate())
        .collect();
    if counted.is_empty() {
        return None;
    }
    Some(GraphProgress {
        done: counted
            .iter()
            .filter(|task| task_stage_closed(task))
            .count() as u32,
        total: counted.len() as u32,
    })
}

/// 这个任务是不是 root 下面的（含 root 自己）；按 parent 链往上走。
pub(crate) fn is_under(task: &Task, all: &[Task], root_id: &str) -> bool {
    let mut cursor = Some(task.id.as_str());
    while let Some(id) = cursor {
        if id == root_id {
            return true;
        }
        cursor = all
            .iter()
            .find(|candidate| candidate.id.as_str() == id)
            .and_then(|candidate| candidate.parent.as_ref().map(|id| id.as_str()));
    }
    false
}

/// 叶子是否已关闭：stage=closed 只能从 store 派生；这里按已接受/门跟关的等价事实（最新 ready 当前版本被接受）。
fn task_stage_closed(task: &Task) -> bool {
    if task.cancelled.is_some() {
        return true;
    }
    let Some(latest) = task.latest_report().filter(|report| report.state == tasks::ReportState::Ready)
    else {
        return false;
    };
    latest.version == task.requirement_version()
        && task.acceptance_for(&latest.id).is_some()
}

/// 斜线分区：做到 done（0–1）时两个变色点往后挪。
pub(crate) fn zone_points(yellow_pct: u8, red_pct: u8, done: f64) -> (f64, f64) {
    let yellow = f64::from(yellow_pct) + (100.0 - f64::from(yellow_pct)) * done;
    let red = f64::from(red_pct) + (100.0 - f64::from(red_pct)) * done;
    (yellow, red)
}

/// 一条线用掉几成 → 颜色和越过黄点多少（按百分点算）。
fn zone_of(used_pct: f64, done: f64, line: &EffectiveLine) -> (u8, f64) {
    let (yellow, red) = zone_points(line.yellow_pct, line.red_pct, done);
    let rank = if used_pct >= red {
        2
    } else if used_pct >= yellow {
        1
    } else {
        0
    };
    (rank, used_pct - yellow)
}

/// 两条线取落后得重的那条：返回 (zone, rank, 越过黄点多少)。
fn heaviest(
    time_pct: Option<f64>,
    cost_pct: Option<f64>,
    done: f64,
    line: &EffectiveLine,
) -> (u8, i64) {
    let mut best = (0u8, -1i64);
    for used in [time_pct, cost_pct].into_iter().flatten() {
        let (rank, over) = zone_of(used, done, line);
        let over = (over * 10_000.0).round() as i64;
        if rank > best.0 || (rank == best.0 && over > best.1) {
            best = (rank, over);
        }
    }
    best
}

/// 这一件算给「等你」排序的键（D160 第四条）：关了变色的按 rank 0、越过量 −1。
pub(crate) fn line_key(
    root: &Task,
    members: &[&Task],
    all: &[Task],
    settings: &settings::Settings,
    usage: &dyn UsageSource,
    now: i64,
) -> LineKey {
    let line = effective_line(root, settings);
    if !line.has_line() || !line.color {
        return LineKey::NONE;
    }
    let progress = graph_progress(all, root.id.as_str());
    let done = progress
        .map(|value| {
            if value.total == 0 {
                0.0
            } else {
                f64::from(value.done) / f64::from(value.total)
            }
        })
        .unwrap_or(0.0);
    let used = root_usage(members, usage);
    let time_pct = time_used_pct(root, line.deadline_at, now);
    let cost_pct = cost_used_pct(line.cost_limit_cents, used);
    let (rank, over) = heaviest(time_pct, cost_pct, done, &line);
    LineKey { rank, over }
}

/// 时间线用掉百分比（0 起；无期限 None）。
pub(crate) fn time_used_pct(root: &Task, deadline_at: Option<i64>, now: i64) -> Option<f64> {
    let deadline = deadline_at?;
    let start = start_at(root);
    if deadline <= start {
        return None;
    }
    let used = (now - start).max(0) as f64;
    let total = (deadline - start) as f64;
    Some(used / total * 100.0)
}

/// 花费线用掉百分比：全部未知 None（不参与变色）；部分未知用已知下限。
pub(crate) fn cost_used_pct(limit_cents: Option<i64>, usage: RootUsage) -> Option<f64> {
    let limit = limit_cents?;
    if limit <= 0 {
        return None;
    }
    let known = usage.cost_cents?;
    Some(known as f64 / limit as f64 * 100.0)
}

/// 组装卡上的线事实：生效值 + 两条线用掉几成 + 颜色 + 拖线那件。
pub(crate) fn line_fact(
    root: &Task,
    members: &[&Task],
    all: &[Task],
    settings: &settings::Settings,
    usage: &dyn UsageSource,
    now: i64,
) -> LineFact {
    let line = effective_line(root, settings);
    let progress = graph_progress(all, root.id.as_str());
    let done = progress
        .map(|value| {
            if value.total == 0 {
                0.0
            } else {
                f64::from(value.done) / f64::from(value.total)
            }
        })
        .unwrap_or(0.0);
    let used = root_usage(members, usage);
    let time_pct = time_used_pct(root, line.deadline_at, now);
    let cost_pct = cost_used_pct(line.cost_limit_cents, used);
    let (zone, _) = heaviest(time_pct, cost_pct, done, &line);
    let drag = drag_fact(members, usage, now);
    LineFact {
        cost_limit_cents: line.cost_limit_cents,
        deadline_at: line.deadline_at,
        yellow_pct: line.yellow_pct,
        red_pct: line.red_pct,
        color: line.color,
        notify: line.notify,
        owned: line.owned,
        time_pct: time_pct.map(clamp_pct),
        cost_pct: cost_pct.map(clamp_pct),
        cost_cents: used.cost_cents,
        cost_unknown: used.unpriced,
        zone: zone_word(zone).to_owned(),
        drag,
    }
}

fn clamp_pct(value: f64) -> u8 {
    value.clamp(0.0, 100.0).round() as u8
}

fn zone_word(rank: u8) -> &'static str {
    match rank {
        2 => "red",
        1 => "yellow",
        _ => "green",
    }
}

/// 拖线那件：没做完的最底层子任务里开着最久的（按钟点）；一样久取花得多的。
fn drag_fact(members: &[&Task], usage: &dyn UsageSource, now: i64) -> Option<DragFact> {
    let parents: std::collections::HashSet<&str> = members
        .iter()
        .filter_map(|task| task.parent.as_ref().map(|id| id.as_str()))
        .collect();
    let leaves: Vec<(&Task, i64)> = members
        .iter()
        .filter(|task| !parents.contains(task.id.as_str()))
        .filter(|task| !task_stage_closed(task) && !task.is_gate())
        .filter_map(|task| {
            let attempt = task
                .latest_attempt()
                .filter(|attempt| attempt.ended_at.is_none())?;
            Some((*task, attempt.started_at))
        })
        .collect();
    let (first, since) = leaves
        .iter()
        .copied()
        .min_by_key(|(_, since)| *since)?;
    // 一样久取花得多的。
    let chosen = leaves
        .iter()
        .filter(|(_, started)| *started == since)
        .map(|(task, _)| *task)
        .max_by_key(|task| usage.usage_of(task).cost_cents.unwrap_or(i64::MIN))
        .unwrap_or(first);
    Some(DragFact {
        title: chosen.title.clone(),
        hours: (((now - since).max(0) / 3_600_000) as u32),
        cost_cents: usage.usage_of(chosen).cost_cents,
    })
}

/// 任务对话头部的一行用量（总任务各层合计；单任务自己的）。
pub(crate) fn task_usage_view(
    task: &Task,
    members: &[&Task],
    all: &[Task],
    usage: &dyn UsageSource,
) -> TaskUsageView {
    let is_root = is_line_root(task, all);
    let scope: Vec<&Task> = if is_root {
        members.to_vec()
    } else {
        vec![task]
    };
    let total = root_usage(&scope, usage);
    let progress = if is_root {
        graph_progress(all, task.id.as_str())
    } else {
        None
    };
    TaskUsageView {
        tokens: total.tokens,
        cost_cents: total.cost_cents,
        cost_unknown: total.unpriced,
        done: progress.map(|value| value.done),
        total: progress.map(|value| value.total),
        busy_ms: busy_ms_of(&scope),
    }
}

/// 干活用时：各项实际在跑的合计（per-task busyMs；和按钟点走的时间线不是一个数）。
fn busy_ms_of(members: &[&Task]) -> i64 {
    let mut total = 0i64;
    for task in members {
        for run in &task.runs {
            for attempt in &run.attempts {
                if let Some(ended) = attempt.ended_at {
                    total = total.saturating_add((ended - attempt.started_at).max(0));
                }
            }
        }
    }
    total
}

/// 这一件是不是线的所有者：图上没有父任务（总任务 / 单派任务）。
pub(crate) fn is_line_root(task: &Task, _all: &[Task]) -> bool {
    task.parent.is_none()
}

/// 从任务找到线的所有者（最上面的那个任务）。
pub(crate) fn root_of<'a>(task: &'a Task, all: &'a [Task]) -> &'a Task {
    let mut cursor = task;
    loop {
        let Some(parent) = cursor.parent.as_ref() else {
            return cursor;
        };
        let Some(next) = all.iter().find(|candidate| candidate.id == *parent) else {
            return cursor;
        };
        cursor = next;
    }
}

/// 卡头一行五项的文字：「花费上限 $X · 硬期限 H · 变黄 Y% · 变红 Z% · 效果（跟默认/改过）」。
pub(crate) fn line_head_text(line: &EffectiveLine) -> String {
    let cap = line
        .cost_limit_cents
        .map(|cents| {
            let dollars = format!("{:.2}", cents as f64 / 100.0);
            format!("\x24{dollars}")
        })
        .unwrap_or_else(|| "未定".to_owned());
    let deadline = line
        .deadline_at
        .map(clock_text)
        .unwrap_or_else(|| "未定".to_owned());
    let effect = match (line.color, line.notify) {
        (true, true) => "变色、提醒",
        (true, false) => "变色、不提醒",
        (false, true) => "只提醒",
        (false, false) => "不变色、不提醒",
    };
    format!(
        "花费上限 {} · 硬期限 {} · 变黄 {}% · 变红 {}% · {}（{}）",
        cap,
        deadline,
        line.yellow_pct,
        line.red_pct,
        effect,
        own_text(&line.owned)
    )
}

/// 本机时区的「月-日 时:分」。
pub(crate) fn clock_text(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(at) = Local.timestamp_millis_opt(ms).single() else {
        return "未知".to_owned();
    };
    at.format("%m-%d %H:%M").to_string()
}

/// 「跟设置里的默认」/「阈值这一件改过，其余跟默认」。
pub(crate) fn own_text(owned: &[String]) -> String {
    let thresholds = owned
        .iter()
        .any(|item| item == "yellowPct" || item == "redPct");
    let color = owned.iter().any(|item| item == "color");
    let notify = owned.iter().any(|item| item == "notify");
    let mut parts = Vec::new();
    if thresholds {
        parts.push("阈值");
    }
    if color {
        parts.push("变色");
    }
    if notify {
        parts.push("提醒");
    }
    if parts.is_empty() {
        "跟设置里的默认".to_owned()
    } else {
        format!("{}这一件改过，其余跟默认", parts.join("、"))
    }
}

/// （D160 第二条）：排队 launch 的择序键（元组越大越先）。
///
/// 红的先（颜色 rank），同色里越过黄点多的先，已开跑的总任务排在没开跑的前面，
/// 再按总任务开跑早的（早的先）排；最后用任务 id 兜稳定。
pub(crate) fn launch_order(
    root: &Task,
    members: &[&Task],
    all: &[Task],
    settings: &settings::Settings,
    usage: &dyn UsageSource,
    now: i64,
) -> (u8, i64, u8, i64, String) {
    let key = line_key(root, members, all, settings, usage, now);
    let started = u8::from(members.iter().any(|member| member.has_attempt()));
    let start = start_at(root);
    (
        key.rank,
        key.over,
        started,
        i64::MAX.saturating_sub(start),
        root.id.as_str().to_owned(),
    )
}

/// 到线暂停的原因（先碰哪条照哪条停）：硬期限按时刻，花费按已知下限到 100%。
pub(crate) fn pause_cause(line: &EffectiveLine, used: RootUsage, now: i64) -> Option<&'static str> {
    if line.deadline_at.is_some_and(|end| now >= end) {
        return Some("deadline");
    }
    match (line.cost_limit_cents, used.cost_cents) {
        (Some(limit), Some(known)) if limit > 0 && known >= limit => Some("cost"),
        _ => None,
    }
}

/// 这一次检查里新越过的通知点（每条线、每个阈值各一次；已发过的不再发）。
///
/// 返回 (通知键, 当时的阈值百分比)：键是 time:yellow / time:red / cost:yellow / cost:red。
pub(crate) fn crossed_notices(
    notified: &[String],
    line: &EffectiveLine,
    time_pct: Option<f64>,
    cost_pct: Option<f64>,
    done: f64,
) -> Vec<(String, f64)> {
    if !line.notify {
        return Vec::new();
    }
    let (yellow, red) = zone_points(line.yellow_pct, line.red_pct, done);
    let mut crossed = Vec::new();
    for (name, pct) in [("time", time_pct), ("cost", cost_pct)] {
        let Some(pct) = pct else {
            continue;
        };
        for (threshold, at) in [("yellow", yellow), ("red", red)] {
            let key = format!("{name}:{threshold}");
            if pct >= at && !notified.iter().any(|item| item == &key) {
                crossed.push((key, at));
            }
        }
    }
    crossed
}

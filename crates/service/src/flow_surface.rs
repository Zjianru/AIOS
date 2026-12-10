//! 流程页和 Kind 读口的唯一流程视图：列表、编辑器、检查/能做成的事，以及写入。
//!
//! 图上的计算只在 flows crate 一处；页面送编辑中的图来也算同一份。
//! 写入只在这里落库，页面按钮（action-act）和 Kind 确认卡走同一个登记动作。

use std::collections::BTreeMap;
use std::path::Path;

use crate::error::ServiceError;
use crate::protocol::{
    FlowActionRequest, FlowActionResponse, FlowCheckIssueView, FlowCheckRequest, FlowCheckResponse,
    FlowCheckView, FlowGraphView, FlowInstanceView, FlowIssueActionView, FlowIssueView,
    FlowLastRunView, FlowListView, FlowNextRunView, FlowNextRunsView, FlowReadRequest,
    FlowReadResponse, FlowReceiptView, FlowRunRowView, FlowValueCountView, FlowValueView,
    FlowVersionView, FlowView,
};
use flows::{
    DecidedBy, Flow, FlowIssue, FlowIssueKind, FlowNodeKind, FlowSourceKind, FlowStartMode,
    FlowUpdate, NewFlow, checks, derive_values, fix_all, fix_issue, starter_graph,
};

/// 一轮最多列这么多实例；更早的只进「用过」计数。
const INSTANCES_SHOWN: usize = 20;
/// 「这周交出」按最近 7 天算（滚动窗口；D127 只要求计数）。
const WEEK_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// 读列表；带 flowId 时同时读一张流程的当前版、版本链、检查和能做成的事。
pub(crate) fn read(
    data_dir: &Path,
    request: FlowReadRequest,
) -> Result<FlowReadResponse, ServiceError> {
    let store = open_store(data_dir)?;
    let all = store.list().map_err(flow_error)?;
    let now = crate::projects::now_ms();
    let task_facts = FlowTaskFacts::load(data_dir)?;
    let project_facts = ProjectFacts::load(data_dir);
    let roles = RoleFacts::load(data_dir);
    let mut flows = Vec::with_capacity(all.len());
    let mut instances_by_flow: BTreeMap<String, Vec<FlowInstanceView>> = BTreeMap::new();
    for flow in &all {
        let Some(version) = store.current_version(&flow.id).map_err(flow_error)? else {
            continue;
        };
        let (derived, values) = derive_values(&version.graph, &flow.name).map_err(flow_error)?;
        let instances = task_facts
            .as_ref()
            .map(|facts| facts.instances(flow, &values, &project_facts, now))
            .unwrap_or_default();
        flows.push(list_view(flow, &derived, &values, &instances)?);
        instances_by_flow.insert(flow.id.clone(), instances);
    }
    let flow = match request.flow_id.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(flow_id) => {
            let found = store
                .get(flow_id)
                .map_err(flow_error)?
                .ok_or_else(|| ServiceError::FlowUnavailable(format!("流程不存在：{flow_id}")))?;
            let versions = store.versions(flow_id).map_err(flow_error)?;
            let current = versions
                .last()
                .ok_or_else(|| ServiceError::FlowUnavailable("流程没有版本".to_owned()))?;
            let instances = instances_by_flow
                .get(flow_id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let last_runs = task_facts
                .as_ref()
                .map(|facts| facts.last_runs(&found, &current.graph))
                .unwrap_or_default();
            Some(view(
                &found, &versions, current, instances, &last_runs, &roles, now,
            )?)
        }
    };
    Ok(FlowReadResponse {
        generated_at: now,
        flows,
        flow,
    })
}

/// 编辑中的图送同一份核算：能做成的事 + 十三条检查 + 每条的一键补结果。
pub(crate) fn check(
    data_dir: &Path,
    request: FlowCheckRequest,
) -> Result<FlowCheckResponse, ServiceError> {
    let graph = graph_from_view(&request.graph)?;
    let name = request.flow_name.as_deref().unwrap_or("");
    let (derived, values) = derive_values(&graph, name).map_err(flow_error)?;
    let found = checks(&graph);
    let roles = RoleFacts::load(data_dir);
    let mut errors = found
        .errors
        .iter()
        .map(|issue| check_issue(&graph, issue))
        .collect::<Result<Vec<_>, _>>()?;
    errors.extend(role_check_issues(&roles, &derived));
    let infos = found
        .infos
        .iter()
        .map(|issue| check_issue(&graph, issue))
        .collect::<Result<Vec<_>, _>>()?;
    let fixed = fix_all(&graph);
    let fixed_graph = if serde_json::to_value(&fixed).ok() == serde_json::to_value(&graph).ok() {
        None
    } else {
        Some(graph_view(&fixed)?)
    };
    let now = crate::projects::now_ms();
    Ok(FlowCheckResponse {
        graph: graph_view(&derived)?,
        values: values_view(&values)?,
        errors,
        infos,
        fixed_graph,
        next_runs: next_runs_for(&graph, now),
    })
}

/// 写入：页面按钮和 Kind 卡共用；调用方（RootHost）写成功后发 flows/changed。
pub(crate) fn action(
    data_dir: &Path,
    request: FlowActionRequest,
) -> Result<FlowActionResponse, ServiceError> {
    let request_id = request.request_id.trim();
    if request_id.is_empty() {
        return Err(ServiceError::FlowUnavailable(
            "要带请求号；重试时原样再发，不能为空".to_owned(),
        ));
    }
    let store = open_store(data_dir)?;
    let action = request.action.trim();
    let response = match action {
        "" | "create" => {
            let name = request
                .name
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ServiceError::FlowUnavailable("新建流程要写名字".to_owned()))?;
            let mut graph = match request.graph.as_ref() {
                Some(view) => graph_from_view(view)?,
                None => starter_graph(),
            };
            without_positions(&mut graph);
            let source_kind = match request.source_kind.as_deref() {
                None | Some("") | Some("user") => FlowSourceKind::User,
                Some("builtin") => FlowSourceKind::Builtin,
                Some("imported") => FlowSourceKind::Imported,
                Some(other) => {
                    return Err(ServiceError::FlowUnavailable(format!(
                        "不认识的流程来源：{other}"
                    )));
                }
            };
            let source = request
                .source
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or("你建的")
                .to_owned();
            let receipt = store
                .create(
                    request_id,
                    NewFlow {
                        name: name.to_owned(),
                        source_kind,
                        source,
                        graph,
                    },
                    crate::projects::now_ms(),
                )
                .map_err(flow_error)?;
            FlowActionResponse {
                flow_id: receipt.flow_id.clone(),
                version: receipt.version,
                summary: format!("「{name}」建好了，第 {} 版。", receipt.version),
                receipt: receipt_view(&receipt),
            }
        }
        "save" => {
            let flow_id = need_flow_id(&request)?;
            let expected = need_expected(&request)?;
            let graph = request
                .graph
                .as_ref()
                .ok_or_else(|| ServiceError::FlowUnavailable("保存要带整张图".to_owned()))?;
            let note = request
                .note
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or("保存新版本")
                .to_owned();
            let decided_by = decided_by(request.decided_by.as_deref())?;
            let name = request
                .name
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            let mut graph = graph_from_view(graph)?;
            without_positions(&mut graph);
            let receipt = save(
                &store,
                request_id,
                flow_id,
                expected,
                FlowUpdate {
                    name,
                    graph,
                    note: note.clone(),
                    decided_by,
                },
            )?;
            FlowActionResponse {
                flow_id: receipt.flow_id.clone(),
                version: receipt.version,
                summary: format!("已存为第 {} 版：{note}", receipt.version),
                receipt: receipt_view(&receipt),
            }
        }
        "archive" | "restore" => {
            let flow_id = need_flow_id(&request)?;
            let archived = match action {
                "archive" => request.archived.unwrap_or(true),
                _ => request.archived.unwrap_or(false),
            };
            let receipt = store
                .set_archived(request_id, flow_id, archived, crate::projects::now_ms())
                .map_err(flow_error)?;
            FlowActionResponse {
                flow_id: receipt.flow_id.clone(),
                version: receipt.version,
                summary: if archived {
                    "归档了；不再出现在新建任务可选的流程里。".to_owned()
                } else {
                    "恢复了；可以接着改，也可以再拿去用。".to_owned()
                },
                receipt: receipt_view(&receipt),
            }
        }
        "replace-role" => {
            let flow_id = need_flow_id(&request)?;
            let expected = need_expected(&request)?;
            let from = required_role(&request.from_role, "fromRole")?;
            let to = required_role(&request.to_role, "toRole")?;
            let current = store
                .current_version(flow_id)
                .map_err(flow_error)?
                .ok_or_else(|| ServiceError::FlowUnavailable("流程没有当前版".to_owned()))?;
            let mut graph = current.graph;
            let mut changed = 0usize;
            for node in &mut graph.nodes {
                for value in node.who.iter_mut() {
                    if value == from {
                        *value = to.to_owned();
                        changed += 1;
                    }
                }
                for value in node.members.iter_mut() {
                    if value == from {
                        *value = to.to_owned();
                        changed += 1;
                    }
                }
            }
            if changed == 0 {
                return Err(ServiceError::FlowUnavailable(format!(
                    "图里没有用到角色：{from}"
                )));
            }
            let receipt = save(
                &store,
                request_id,
                flow_id,
                expected,
                FlowUpdate {
                    name: None,
                    graph,
                    note: format!("换角色：{from} → {to}"),
                    decided_by: DecidedBy::User,
                },
            )?;
            FlowActionResponse {
                flow_id: receipt.flow_id.clone(),
                version: receipt.version,
                summary: format!(
                    "换了 {changed} 处：{from} → {to}；存为第 {} 版。",
                    receipt.version
                ),
                receipt: receipt_view(&receipt),
            }
        }
        "apply-fixes" => {
            let flow_id = need_flow_id(&request)?;
            let expected = need_expected(&request)?;
            let current = store
                .current_version(flow_id)
                .map_err(flow_error)?
                .ok_or_else(|| ServiceError::FlowUnavailable("流程没有当前版".to_owned()))?;
            let before = checks(&current.graph).errors.len();
            if before == 0 {
                return Err(ServiceError::FlowUnavailable(
                    "检查都过了，没有要补的".to_owned(),
                ));
            }
            let graph = fix_all(&current.graph);
            let left = checks(&graph).errors.len();
            let receipt = save(
                &store,
                request_id,
                flow_id,
                expected,
                FlowUpdate {
                    name: None,
                    graph,
                    note: "按建议补上".to_owned(),
                    decided_by: DecidedBy::User,
                },
            )?;
            FlowActionResponse {
                flow_id: receipt.flow_id.clone(),
                version: receipt.version,
                summary: if left == 0 {
                    format!("都按建议补上了，存为第 {} 版。", receipt.version)
                } else {
                    format!(
                        "补了 {} 处，还有 {left} 处要手动；存为第 {} 版。",
                        before - left,
                        receipt.version
                    )
                },
                receipt: receipt_view(&receipt),
            }
        }
        other => {
            return Err(ServiceError::FlowUnavailable(format!(
                "不认识的流程动作：{other}"
            )));
        }
    };
    Ok(response)
}

/// 动作 describe 用：读当前版和检查数；失败返回人话。
pub(crate) fn describe_action(
    data_dir: &Path,
    request: &FlowActionRequest,
) -> Result<(Flow, Vec<flows::FlowVersion>, flows::FlowCheck), String> {
    let store = open_store(data_dir).map_err(|error| error.to_string())?;
    let flow_id = request
        .flow_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "流程动作要带 flowId".to_owned())?;
    let flow = store
        .get(flow_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("流程不存在：{flow_id}"))?;
    let versions = store.versions(flow_id).map_err(|error| error.to_string())?;
    let current = versions.last().ok_or_else(|| "流程没有当前版".to_owned())?;
    let found = checks(&current.graph);
    Ok((flow, versions, found))
}

fn save(
    store: &flows::FlowStore,
    request_id: &str,
    flow_id: &str,
    expected: u32,
    update: FlowUpdate,
) -> Result<flows::WriteReceipt, ServiceError> {
    store
        .save(
            request_id,
            flow_id,
            expected,
            update,
            crate::projects::now_ms(),
        )
        .map_err(flow_error)
}

fn need_flow_id(request: &FlowActionRequest) -> Result<&str, ServiceError> {
    request
        .flow_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ServiceError::FlowUnavailable("流程动作要带 flowId".to_owned()))
}

fn need_expected(request: &FlowActionRequest) -> Result<u32, ServiceError> {
    request
        .expected_version
        .ok_or_else(|| ServiceError::FlowUnavailable("流程动作要带期望版本".to_owned()))
}

fn required_role<'a>(value: &'a Option<String>, field: &str) -> Result<&'a str, ServiceError> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ServiceError::FlowUnavailable(format!("换角色要带 {field}")))
}

fn decided_by(raw: Option<&str>) -> Result<DecidedBy, ServiceError> {
    match raw.map(str::trim) {
        None | Some("") | Some("user") => Ok(DecidedBy::User),
        Some("kind-approved") => Ok(DecidedBy::KindApproved),
        Some(other) => Err(ServiceError::FlowUnavailable(format!(
            "不认识的定版人：{other}"
        ))),
    }
}

fn list_view(
    flow: &Flow,
    derived: &flows::FlowGraph,
    values: &[flows::FlowValue],
    instances: &[FlowInstanceView],
) -> Result<FlowListView, ServiceError> {
    let live = instances.iter().filter(|item| item.state != "done").count();
    let used = instances.len() - live;
    let mut project_ids: Vec<String> = Vec::new();
    for instance in instances {
        if let Some(project_id) = &instance.project_id
            && !project_ids.contains(project_id)
        {
            project_ids.push(project_id.clone());
        }
    }
    Ok(FlowListView {
        id: flow.id.clone(),
        name: flow.name.clone(),
        version: flow.current_version,
        source_kind: flow.source_kind.as_str().to_owned(),
        source: flow.source.clone(),
        draft: flow.draft,
        archived: flow.archived,
        role_ids: role_ids(derived),
        running: u32::try_from(live).unwrap_or(u32::MAX),
        used: u64::try_from(used).unwrap_or(u64::MAX),
        project_ids,
        graph: graph_view(derived)?,
        values: values_view(values)?,
    })
}

/// 所有「到点开」起点的接下来 5 次；flow-check 和 flow-read 用同一份，页面和 Kind 都不另算。
fn next_runs_for(graph: &flows::FlowGraph, now: i64) -> BTreeMap<String, FlowNextRunsView> {
    let mut next_runs = BTreeMap::new();
    for node in &graph.nodes {
        if node.kind != FlowNodeKind::Start || node.start != Some(FlowStartMode::Cron) {
            continue;
        }
        let view = match node.schedule.as_ref() {
            Some(schedule) => match flows::next_runs(schedule, now) {
                Ok(runs) => FlowNextRunsView {
                    runs: runs
                        .into_iter()
                        .map(|run| FlowNextRunView {
                            at: run.at,
                            text: run.text,
                        })
                        .collect(),
                    problem: None,
                },
                Err(problem) => FlowNextRunsView {
                    runs: Vec::new(),
                    problem: Some(problem),
                },
            },
            None => FlowNextRunsView {
                runs: Vec::new(),
                problem: Some("没写到点开的时刻".to_owned()),
            },
        };
        next_runs.insert(node.id.clone(), view);
    }
    next_runs
}

fn view(
    flow: &Flow,
    versions: &[flows::FlowVersion],
    current: &flows::FlowVersion,
    instances: &[FlowInstanceView],
    last_runs: &BTreeMap<String, FlowLastRunView>,
    roles: &RoleFacts,
    now: i64,
) -> Result<FlowView, ServiceError> {
    let (derived, values) = derive_values(&current.graph, &flow.name).map_err(flow_error)?;
    let found = checks(&current.graph);
    let mut graph = graph_view(&derived)?;
    for node in &mut graph.nodes {
        node.last_run = last_runs.get(&node.id).cloned();
    }
    let mut errors = found.errors.iter().map(issue_view).collect::<Vec<_>>();
    errors.extend(role_issues(roles, &derived));
    Ok(FlowView {
        id: flow.id.clone(),
        name: flow.name.clone(),
        version: flow.current_version,
        source_kind: flow.source_kind.as_str().to_owned(),
        source: flow.source.clone(),
        draft: flow.draft,
        archived: flow.archived,
        versions: versions
            .iter()
            .map(|version| FlowVersionView {
                version: version.version,
                schema_version: version.schema_version,
                note: version.note.clone(),
                decided_by: version.decided_by.as_str().to_owned(),
                created_at: version.created_at,
            })
            .collect(),
        graph,
        values: values_view(&values)?,
        checks: FlowCheckView {
            errors,
            infos: found.infos.iter().map(issue_view).collect(),
        },
        role_ids: role_ids(&derived),
        skill_ids: skill_ids(&derived),
        instances: instances.to_vec(),
        next_runs: next_runs_for(&current.graph, now),
    })
}

fn issue_view(issue: &FlowIssue) -> FlowIssueView {
    FlowIssueView {
        id: issue.id.clone(),
        ref_id: issue.ref_id.clone(),
        message: issue.message.clone(),
        fix_label: issue.fix_label.clone(),
        kind: match issue.kind {
            FlowIssueKind::Error => "error".to_owned(),
            FlowIssueKind::Info => "info".to_owned(),
        },
        action: None,
    }
}

fn check_issue(
    graph: &flows::FlowGraph,
    issue: &FlowIssue,
) -> Result<FlowCheckIssueView, ServiceError> {
    let fixed = fix_issue(graph, issue);
    let fixed_graph = if serde_json::to_value(&fixed).ok() == serde_json::to_value(graph).ok() {
        None
    } else {
        Some(graph_view(&fixed)?)
    };
    Ok(FlowCheckIssueView {
        id: issue.id.clone(),
        ref_id: issue.ref_id.clone(),
        message: issue.message.clone(),
        fix_label: issue.fix_label.clone(),
        kind: match issue.kind {
            FlowIssueKind::Error => "error".to_owned(),
            FlowIssueKind::Info => "info".to_owned(),
        },
        fixed_graph,
        action: None,
    })
}

/* ───────────────────────── 从任务推实例、在跑、上次运行 ───────────────────────── */

fn task_facts_unavailable(reason: &str) -> ServiceError {
    ServiceError::FlowUnavailable(format!("流程关联任务读不出来：{reason}"))
}

fn task_facts_error(error: tasks::TaskError) -> ServiceError {
    let reason = match error {
        tasks::TaskError::Json(_) => "任务行读不出来",
        tasks::TaskError::Sqlite(_) => "任务库打不开",
        tasks::TaskError::Io(_) => "任务库文件读不出来",
        _ => "任务库读不出来",
    };
    task_facts_unavailable(reason)
}

/// 流程页看到的任务事实：只读任务库一次，列表/编辑器/Kind 用同一份派生。
struct FlowTaskFacts {
    all: BTreeMap<String, tasks::Task>,
    roots: Vec<tasks::Task>,
    /// 总任务 id → 子任务。
    children: BTreeMap<String, Vec<tasks::Task>>,
    /// (流程 id, 步骤 id) → 照那一步建的任务（任何版本）。
    step_tasks: BTreeMap<(String, String), Vec<tasks::Task>>,
}

impl FlowTaskFacts {
    fn load(data_dir: &Path) -> Result<Option<Self>, ServiceError> {
        let path = data_dir.join(crate::TASKS_DB_FILE);
        match std::fs::metadata(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(task_facts_unavailable("任务库文件状态读不出来")),
        }
        let store = tasks::Store::open(&path).map_err(task_facts_error)?;
        let rows = store.all_tasks().map_err(task_facts_error)?;
        let mut all = BTreeMap::new();
        let mut roots = Vec::new();
        let mut children: BTreeMap<String, Vec<tasks::Task>> = BTreeMap::new();
        let mut step_tasks: BTreeMap<(String, String), Vec<tasks::Task>> = BTreeMap::new();
        for task in rows {
            all.insert(task.id.as_str().to_owned(), task.clone());
            let Some(flow) = &task.flow else {
                continue;
            };
            match (&task.parent, &flow.step_id) {
                (None, None) => {
                    if task
                        .arrangement
                        .as_ref()
                        .and_then(|arrangement| arrangement.confirmed.as_ref())
                        .is_some()
                    {
                        roots.push(task);
                    }
                }
                (Some(parent), Some(step)) => {
                    children
                        .entry(parent.as_str().to_owned())
                        .or_default()
                        .push(task.clone());
                    step_tasks
                        .entry((flow.flow_id.clone(), step.clone()))
                        .or_default()
                        .push(task);
                }
                _ => {}
            }
        }
        Ok(Some(Self {
            all,
            roots,
            children,
            step_tasks,
        }))
    }

    /// 照这个流程跑过的每一轮（已确认的图；取消的已确认图也算一轮，照旧计进用过）。
    fn instances(
        &self,
        flow: &Flow,
        values: &[flows::FlowValue],
        projects: &ProjectFacts,
        now: i64,
    ) -> Vec<FlowInstanceView> {
        let mut roots: Vec<&tasks::Task> = self
            .roots
            .iter()
            .filter(|task| {
                task.flow
                    .as_ref()
                    .is_some_and(|source| source.flow_id == flow.id)
            })
            .collect();
        roots.sort_by_key(|task| std::cmp::Reverse(task.created_at));
        roots.truncate(INSTANCES_SHOWN);
        roots
            .into_iter()
            .map(|root| self.instance(root, flow, values, projects, now))
            .collect()
    }

    fn instance(
        &self,
        root: &tasks::Task,
        flow: &Flow,
        values: &[flows::FlowValue],
        projects: &ProjectFacts,
        now: i64,
    ) -> FlowInstanceView {
        let empty = Vec::new();
        let children = self.children.get(root.id.as_str()).unwrap_or(&empty);
        let child_cancels: BTreeMap<&str, crate::cancellation::CancellationView> = children
            .iter()
            .filter_map(|child| {
                crate::cancellation::view_with(child, |id| self.all.get(id.as_str()).cloned())
                    .map(|view| (child.id.as_str(), view))
            })
            .collect();
        let root_cancel =
            crate::cancellation::view_with(root, |id| self.all.get(id.as_str()).cloned());
        let child_state =
            |child: &tasks::Task| step_state(child, child_cancels.get(child.id.as_str()));
        let done = match &root_cancel {
            Some(view) => view.state == tasks::CancellationSettlementState::Cancelled,
            None => {
                root.cancelled.is_some()
                    || (!children.is_empty()
                        && children
                            .iter()
                            .all(|child| child_state(child) == StepState::Done))
            }
        };
        let waiting = !done
            && children
                .iter()
                .any(|child| child_state(child) == StepState::Wait);
        let state = if done {
            "done"
        } else if waiting {
            "wait"
        } else {
            "run"
        };
        let state_text = match &root_cancel {
            Some(view) => crate::cancellation::state_text(view.state).to_owned(),
            None if root.cancelled.is_some() => "取消已登记".to_owned(),
            None => match state {
                "done" => "已完成".to_owned(),
                "wait" => "等你".to_owned(),
                _ => "进行中".to_owned(),
            },
        };
        let project = root.project_id.as_deref().and_then(|id| projects.get(id));
        let mut node_states = BTreeMap::new();
        for child in children {
            let Some(step) = child
                .flow
                .as_ref()
                .and_then(|source| source.step_id.as_ref())
            else {
                continue;
            };
            node_states.insert(
                step.clone(),
                match child_state(child) {
                    StepState::Done => "done",
                    StepState::Wait => "wait",
                    StepState::Run => "run",
                    StepState::Todo => "todo",
                }
                .to_owned(),
            );
        }
        let mut counts = BTreeMap::new();
        for value in values {
            let mut inflight = 0;
            let mut handed = 0;
            for child in children {
                let Some(step) = child
                    .flow
                    .as_ref()
                    .and_then(|source| source.step_id.as_ref())
                else {
                    continue;
                };
                if !value.steps.contains(step) {
                    continue;
                }
                match child_state(child) {
                    StepState::Done => {
                        if completed_at(child, now).is_some_and(|at| at >= now - WEEK_MS) {
                            handed += 1;
                        }
                    }
                    StepState::Wait | StepState::Run | StepState::Todo => inflight += 1,
                }
            }
            if inflight + handed > 0 {
                counts.insert(
                    value.id.clone(),
                    FlowValueCountView {
                        inflight,
                        done: handed,
                        unit: "件".to_owned(),
                    },
                );
            }
        }
        FlowInstanceView {
            id: root.id.as_str().to_owned(),
            name: root.title.clone(),
            version: root
                .flow
                .as_ref()
                .map(|source| source.version)
                .unwrap_or(flow.current_version),
            state: state.to_owned(),
            state_text,
            project_id: root.project_id.clone(),
            project_name: project.map(|item| item.name.clone()),
            project_color: project.map(|item| item.color.clone()),
            values: counts,
            node_states,
        }
    }

    /// 当前版每一步的「上次运行」：最近一次实际收到/交出/走了哪条。
    fn last_runs(
        &self,
        flow: &Flow,
        graph: &flows::FlowGraph,
    ) -> BTreeMap<String, FlowLastRunView> {
        let mut out = BTreeMap::new();
        for node in &graph.nodes {
            let Some(rows) = self.step_tasks.get(&(flow.id.clone(), node.id.clone())) else {
                continue;
            };
            let Some(latest) = rows.iter().max_by_key(|task| activity_at(task)) else {
                continue;
            };
            let at = activity_at(latest);
            let attempt = latest.latest_attempt();
            // 结束时间优先；没有结束时间的旧行退回这份报告的落笔时间。
            let took_ms = attempt
                .and_then(|attempt| {
                    let end = attempt
                        .ended_at
                        .or_else(|| latest.latest_report().map(|report| report.at))?;
                    u64::try_from(end - attempt.started_at).ok()
                })
                .unwrap_or(0);
            let mut ins = Vec::new();
            if let Some(attempt) = attempt {
                for handoff in &attempt.handoffs {
                    ins.push(FlowRunRowView {
                        name: "上游结果".to_owned(),
                        value: handoff.summary.clone(),
                    });
                }
            }
            let mut outs = Vec::new();
            if let Some(report) = latest
                .latest_report()
                .filter(|report| report.state == tasks::ReportState::Ready)
            {
                outs.push(FlowRunRowView {
                    name: "这份结果".to_owned(),
                    value: report.summary.clone(),
                });
            }
            let result = latest.flow_result.as_ref();
            out.insert(
                node.id.clone(),
                FlowLastRunView {
                    at,
                    took_ms,
                    ins,
                    outs,
                    went: result.map(|item| item.outcome.clone()).unwrap_or_default(),
                    why: result.map(|item| item.reason.clone()).unwrap_or_default(),
                    task_id: Some(latest.id.as_str().to_owned()),
                },
            );
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepState {
    Done,
    Wait,
    Run,
    Todo,
}

/// 从任务聚合推这一步的状态（不查库；和图根的全关口径一致）。
fn step_state(
    task: &tasks::Task,
    cancellation: Option<&crate::cancellation::CancellationView>,
) -> StepState {
    if task.cancelled.is_some() {
        return match cancellation.map(|view| view.state) {
            None | Some(tasks::CancellationSettlementState::Cancelled) => StepState::Done,
            Some(
                tasks::CancellationSettlementState::Settling
                | tasks::CancellationSettlementState::Unconfirmed,
            ) => {
                if task
                    .latest_attempt()
                    .is_some_and(|attempt| attempt.ended_at.is_none())
                {
                    StepState::Run
                } else {
                    StepState::Wait
                }
            }
        };
    }
    if !task.missing.is_empty() {
        return StepState::Wait;
    }
    let report = task.latest_report();
    if report.is_some_and(|report| {
        matches!(
            report.state,
            tasks::ReportState::Blocked | tasks::ReportState::Failed
        )
    }) {
        return StepState::Wait;
    }
    let accepted = report.is_some_and(|report| {
        report.state == tasks::ReportState::Ready
            && task
                .acceptances
                .iter()
                .rev()
                .any(|acceptance| acceptance.report_id == report.id)
    });
    let gate_passed = task.is_gate()
        && report.is_some_and(|report| {
            report.state == tasks::ReportState::Ready && task.passed(&report.id)
        });
    if accepted || gate_passed {
        return StepState::Done;
    }
    if task.is_stopped() || task.is_interrupted() {
        return StepState::Wait;
    }
    if task
        .latest_attempt()
        .is_some_and(|attempt| attempt.ended_at.is_none())
    {
        return StepState::Run;
    }
    if report.is_some() {
        return StepState::Wait;
    }
    if task.has_attempt() {
        return StepState::Wait;
    }
    StepState::Todo
}

/// 一次任务最近活动的时刻（报告、结束、开跑、建立里最晚的）。
fn activity_at(task: &tasks::Task) -> i64 {
    let mut at = task.created_at;
    if let Some(attempt) = task.latest_attempt() {
        at = at.max(attempt.started_at);
        if let Some(end) = attempt.ended_at {
            at = at.max(end);
        }
    }
    if let Some(report) = task.latest_report() {
        at = at.max(report.at);
    }
    if let Some(acceptance) = task.acceptances.last() {
        at = at.max(acceptance.at);
    }
    at
}

/// 这一步什么时候算交出的（接受当前版 ready 报告，或门判通过）；取消不算交出。
fn completed_at(task: &tasks::Task, _now: i64) -> Option<i64> {
    if task.cancelled.is_some() {
        return None;
    }
    let report = task.latest_report()?;
    if report.state != tasks::ReportState::Ready {
        return None;
    }
    task.acceptances
        .iter()
        .rev()
        .find(|acceptance| acceptance.report_id == report.id)
        .map(|acceptance| acceptance.at)
        .or_else(|| {
            task.is_gate()
                .then(|| {
                    task.verdicts
                        .iter()
                        .rev()
                        .find(|verdict| {
                            verdict.candidate.report_id == report.id
                                && verdict.conclusion == tasks::GateConclusion::Pass
                        })
                        .map(|verdict| verdict.at)
                })
                .flatten()
        })
}

/// 项目事实：实例上显示项目徽标、项目页右栏筛流程用。
struct ProjectFacts {
    projects: BTreeMap<String, tasks::Project>,
}

impl ProjectFacts {
    fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(tasks::PROJECTS_DB_FILE);
        let projects = if path.exists() {
            tasks::ProjectStore::open(path)
                .ok()
                .and_then(|store| store.list().ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        Self {
            projects: projects
                .into_iter()
                .map(|project| (project.id.clone(), project))
                .collect(),
        }
    }

    fn get(&self, id: &str) -> Option<&tasks::Project> {
        self.projects.get(id)
    }
}

/// 角色事实：用前检查看「那一步的人还在不在」。
struct RoleFacts {
    roles: BTreeMap<String, RoleFact>,
}

struct RoleFact {
    name: String,
    status: team::RoleStatus,
}

impl RoleFacts {
    fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(team::TEAM_DB_FILE);
        let roles = if path.exists() {
            team::RoleStore::open(path)
                .ok()
                .and_then(|store| store.list().ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut map = BTreeMap::new();
        for role in roles {
            map.insert(
                role.id.clone(),
                RoleFact {
                    name: role.id.clone(),
                    status: role.status,
                },
            );
        }
        if let Ok(store) = team::RoleStore::open(data_dir.join(team::TEAM_DB_FILE)) {
            for (id, fact) in map.iter_mut() {
                if let Ok(Some(version)) = store.current_version(id) {
                    fact.name = version.profile.name.clone();
                }
            }
        }
        Self { roles: map }
    }

    /// 这个 id 现在能不能接活；能就 None，不能就一句原因。
    fn unavailable(&self, role_id: &str) -> Option<String> {
        if is_builtin_who(role_id) {
            return None;
        }
        match self.roles.get(role_id) {
            None => Some(format!("角色「{role_id}」不在了")),
            Some(fact) => match fact.status {
                team::RoleStatus::Active => None,
                team::RoleStatus::Disabled => Some(format!("角色「{}」停用了", fact.name)),
                team::RoleStatus::Probation => Some(format!("角色「{}」还是试岗草稿", fact.name)),
            },
        }
    }

    /// 用前检查只看「人在但接不了活」（停用/试岗）；不存在的 id 照 id 显示，
    /// 不把旧版本/导入的图整张判红（建图时会再严格挡一次）。
    fn inactive(&self, role_id: &str) -> Option<String> {
        self.roles.get(role_id).and_then(|fact| match fact.status {
            team::RoleStatus::Active => None,
            team::RoleStatus::Disabled => Some(format!("角色「{}」停用了", fact.name)),
            team::RoleStatus::Probation => Some(format!("角色「{}」还是试岗草稿", fact.name)),
        })
    }

    fn name_of(&self, role_id: &str) -> String {
        self.roles
            .get(role_id)
            .map(|fact| fact.name.clone())
            .unwrap_or_else(|| role_id.to_owned())
    }
}

fn is_builtin_who(value: &str) -> bool {
    value == "Kind" || value == "你" || value == "程序"
}

/// 图里引用的角色停用了/不在了：那一步没人，挡住「用流程」，点一下换角色。
fn role_problems(
    roles: &RoleFacts,
    graph: &flows::FlowGraph,
) -> Vec<(String, String, String, FlowIssueActionView)> {
    let mut out = Vec::new();
    for node in &graph.nodes {
        let refs: Vec<&String> = if node.kind == FlowNodeKind::Gate {
            node.members.iter().collect()
        } else {
            node.who.iter().collect()
        };
        for role_id in refs {
            if let Some(reason) = roles.inactive(role_id) {
                let role_name = roles.name_of(role_id);
                out.push((
                    format!("role:{}:{}", node.id, role_id),
                    node.id.clone(),
                    format!(
                        "「{}」那一步没人：{reason}。换一个角色，或先启用它。",
                        node.name
                    ),
                    FlowIssueActionView {
                        kind: "replace_role".to_owned(),
                        role_id: role_id.clone(),
                        role_name,
                    },
                ));
            }
        }
    }
    out
}

fn role_issues(roles: &RoleFacts, graph: &flows::FlowGraph) -> Vec<FlowIssueView> {
    role_problems(roles, graph)
        .into_iter()
        .map(|(id, ref_id, message, action)| FlowIssueView {
            id,
            ref_id,
            message,
            fix_label: "换一个角色".to_owned(),
            kind: "error".to_owned(),
            action: Some(action),
        })
        .collect()
}

fn role_check_issues(roles: &RoleFacts, graph: &flows::FlowGraph) -> Vec<FlowCheckIssueView> {
    role_problems(roles, graph)
        .into_iter()
        .map(|(id, ref_id, message, action)| FlowCheckIssueView {
            id,
            ref_id,
            message,
            fix_label: "换一个角色".to_owned(),
            kind: "error".to_owned(),
            fixed_graph: None,
            action: Some(action),
        })
        .collect()
}

/// 任务头/确认卡要的流程和步骤名字（现读流程库；读不到只留 id）。
pub(crate) fn task_flow_view(
    data_dir: &Path,
    source: &tasks::FlowSource,
) -> crate::protocol::TaskFlowView {
    let info = step_info(data_dir, source);
    crate::protocol::TaskFlowView {
        flow_id: source.flow_id.clone(),
        flow_name: info.flow_name,
        version: source.version,
        step_id: source.step_id.clone(),
        step_name: info.node_name,
    }
}

/// 流程那一步的缺项原因前面加上「流程「X」第 N 版 › 「步名」」，
/// 任务页和 Kind 一眼看出是哪一轮的哪一步。名字读不到就照 id。
pub(crate) fn step_reason(data_dir: &Path, source: &tasks::FlowSource, reason: &str) -> String {
    let info = step_info(data_dir, source);
    let flow_name = if info.flow_name.is_empty() {
        source.flow_id.clone()
    } else {
        info.flow_name
    };
    let step_name = info
        .node_name
        .or_else(|| source.step_id.clone())
        .unwrap_or_default();
    if step_name.is_empty() {
        format!("流程「{flow_name}」第 {} 版：{reason}", source.version)
    } else {
        format!(
            "流程「{flow_name}」第 {} 版 › 「{step_name}」：{reason}",
            source.version
        )
    }
}

/// 流程一步的事实：卡上写「来自「X」vN › 步名；技能…」用。
pub(crate) struct FlowStepInfo {
    pub flow_name: String,
    pub node_name: Option<String>,
    pub node_kind: Option<String>,
    pub skills: Vec<String>,
    pub who: Vec<String>,
}

pub(crate) fn step_info(data_dir: &Path, source: &tasks::FlowSource) -> FlowStepInfo {
    let mut info = FlowStepInfo {
        flow_name: source.flow_id.clone(),
        node_name: None,
        node_kind: None,
        skills: Vec::new(),
        who: Vec::new(),
    };
    let path = data_dir.join(flows::FLOWS_DB_FILE);
    if !path.exists() {
        return info;
    }
    let Ok(store) = flows::FlowStore::open(&path) else {
        return info;
    };
    if let Ok(Some(flow)) = store.get(&source.flow_id) {
        info.flow_name = flow.name;
    }
    let Some(step) = &source.step_id else {
        return info;
    };
    let Ok(versions) = store.versions(&source.flow_id) else {
        return info;
    };
    let Some(version) = versions
        .iter()
        .find(|version| version.version == source.version)
    else {
        return info;
    };
    if let Some(node) = version.graph.nodes.iter().find(|node| &node.id == step) {
        info.node_name = Some(node.name.clone());
        info.node_kind = Some(node.kind.as_str().to_owned());
        info.skills = node.skills.clone();
        info.who = node.who.clone();
    }
    info
}

/// 照流程建图前的检查（服务端一处；Kind 和页面看到的流程是同一份）。
#[derive(Debug)]
pub(crate) struct FlowUse {
    pub flow_name: String,
    pub steps: BTreeMap<String, FlowUseStep>,
}

#[derive(Debug)]
pub(crate) struct FlowUseStep {
    pub name: String,
    pub kind: String,
    pub role_ids: Vec<String>,
}

pub(crate) fn validate_use(
    data_dir: &Path,
    flow_id: &str,
    version: u32,
    mapped: &[(String, Option<String>)],
) -> Result<FlowUse, String> {
    let path = data_dir.join(flows::FLOWS_DB_FILE);
    if !path.exists() {
        return Err(format!("流程不存在：{flow_id}"));
    }
    let store =
        flows::FlowStore::open(&path).map_err(|error| format!("流程库读不出来：{error}"))?;
    let flow = store
        .get(flow_id)
        .map_err(|error| format!("流程读不出来：{error}"))?
        .ok_or_else(|| format!("流程不存在：{flow_id}"))?;
    if flow.archived {
        return Err(format!("流程「{}」已归档；先恢复，再拿去用。", flow.name));
    }
    if flow.draft {
        return Err(format!(
            "流程「{}」还是草稿；先保存一个版本，再拿去用。",
            flow.name
        ));
    }
    if flow.current_version != version {
        return Err(format!(
            "流程「{}」现在是第 {} 版；改用当前版建图（旧实例要换版，先读清在跑的那轮、停掉、按新版重建）。",
            flow.name, flow.current_version
        ));
    }
    let versions = store
        .versions(flow_id)
        .map_err(|error| format!("流程版本读不出来：{error}"))?;
    let current = versions
        .iter()
        .find(|item| item.version == version)
        .ok_or_else(|| format!("流程「{}」没有第 {} 版", flow.name, version))?;
    let found = checks(&current.graph);
    if !found.errors.is_empty() {
        let first: Vec<&str> = found
            .errors
            .iter()
            .take(3)
            .map(|issue| issue.message.as_str())
            .collect();
        return Err(format!(
            "流程「{}」还有 {} 处要补：{}；先补完再用。",
            flow.name,
            found.errors.len(),
            first.join("；")
        ));
    }
    let roles = RoleFacts::load(data_dir);
    let mut steps = BTreeMap::new();
    for (step_id, role) in mapped {
        let node = current
            .graph
            .nodes
            .iter()
            .find(|node| &node.id == step_id)
            .ok_or_else(|| format!("流程「{}」里没有这一步：{step_id}", flow.name))?;
        match node.kind {
            FlowNodeKind::Start | FlowNodeKind::End | FlowNodeKind::Pool | FlowNodeKind::Join => {
                return Err(format!(
                    "「{}」是{}，不是一步活；任务图只建站、逐条展开、门和等你确认。",
                    node.name,
                    node_kind_label(node.kind)
                ));
            }
            _ => {}
        }
        for role_id in node.who.iter().chain(node.members.iter()) {
            if let Some(reason) = roles.unavailable(role_id) {
                return Err(format!(
                    "「{}」那一步没人：{reason}。先在流程里换一个角色，再建图。",
                    node.name
                ));
            }
        }
        let expected: Vec<String> = node
            .who
            .iter()
            .filter(|value| !is_builtin_who(value))
            .cloned()
            .collect();
        match role {
            Some(role_id) => {
                if !expected.iter().any(|item| item == role_id) {
                    return Err(format!(
                        "「{}」在流程里是{}做；别换人，派给流程写的那个人（要换先在流程里换角色）。",
                        node.name,
                        describe_people(&roles, &node.who)
                    ));
                }
            }
            None => {
                if !expected.is_empty() {
                    return Err(format!(
                        "「{}」在流程里是{}做；这一步要派给它，不能留默认角色。",
                        node.name,
                        describe_people(&roles, &node.who)
                    ));
                }
            }
        }
        steps.insert(
            step_id.clone(),
            FlowUseStep {
                name: node.name.clone(),
                kind: node.kind.as_str().to_owned(),
                role_ids: expected,
            },
        );
    }
    Ok(FlowUse {
        flow_name: flow.name,
        steps,
    })
}

fn node_kind_label(kind: FlowNodeKind) -> &'static str {
    match kind {
        FlowNodeKind::Start => "起点",
        FlowNodeKind::End => "终点",
        FlowNodeKind::Pool => "池",
        FlowNodeKind::Join => "汇合",
        FlowNodeKind::Station => "站",
        FlowNodeKind::Stack => "逐条展开",
        FlowNodeKind::Gate => "门",
        FlowNodeKind::Ask => "等你确认",
    }
}

fn describe_people(roles: &RoleFacts, who: &[String]) -> String {
    let names: Vec<String> = who
        .iter()
        .map(|value| {
            if is_builtin_who(value) {
                value.clone()
            } else {
                roles.name_of(value)
            }
        })
        .collect();
    if names.is_empty() {
        "没人".to_owned()
    } else {
        names.join("、")
    }
}

fn role_ids(graph: &flows::FlowGraph) -> Vec<String> {
    let mut ids = Vec::new();
    for node in &graph.nodes {
        for value in node.who.iter().chain(node.members.iter()) {
            if !ids.contains(value) {
                ids.push(value.clone());
            }
        }
    }
    ids
}

fn skill_ids(graph: &flows::FlowGraph) -> Vec<String> {
    let mut ids = Vec::new();
    for node in &graph.nodes {
        for value in &node.skills {
            if !ids.contains(value) {
                ids.push(value.clone());
            }
        }
    }
    ids
}

fn graph_view(graph: &flows::FlowGraph) -> Result<FlowGraphView, ServiceError> {
    serde_json::from_value(
        serde_json::to_value(graph)
            .map_err(|error| ServiceError::FlowUnavailable(format!("图没法序列化：{error}")))?,
    )
    .map_err(|error| ServiceError::FlowUnavailable(format!("图没法转成协议：{error}")))
}

/// 位置只在本机：写进版本前去掉。
fn without_positions(graph: &mut flows::FlowGraph) {
    for node in &mut graph.nodes {
        node.position = None;
    }
}

fn graph_from_view(view: &FlowGraphView) -> Result<flows::FlowGraph, ServiceError> {
    let mut graph: flows::FlowGraph = serde_json::from_value(
        serde_json::to_value(view)
            .map_err(|error| ServiceError::FlowUnavailable(format!("图没法序列化：{error}")))?,
    )
    .map_err(|error| ServiceError::FlowUnavailable(format!("图读不出来：{error}")))?;
    graph
        .normalize()
        .map_err(|error| ServiceError::FlowUnavailable(error.to_string()))?;
    Ok(graph)
}

fn values_view(values: &[flows::FlowValue]) -> Result<Vec<FlowValueView>, ServiceError> {
    serde_json::from_value(
        serde_json::to_value(values).map_err(|error| {
            ServiceError::FlowUnavailable(format!("能做成的事没法序列化：{error}"))
        })?,
    )
    .map_err(|error| ServiceError::FlowUnavailable(format!("能做成的事没法转成协议：{error}")))
}

fn receipt_view(receipt: &flows::WriteReceipt) -> FlowReceiptView {
    FlowReceiptView {
        request_id: receipt.request_id.clone(),
        action: receipt.action.clone(),
        flow_id: receipt.flow_id.clone(),
        version: receipt.version,
        created_at: receipt.created_at,
    }
}

fn open_store(data_dir: &Path) -> Result<flows::FlowStore, ServiceError> {
    flows::FlowStore::open(data_dir.join(flows::FLOWS_DB_FILE)).map_err(flow_error)
}

fn flow_error(error: flows::FlowError) -> ServiceError {
    ServiceError::FlowUnavailable(error.to_string())
}

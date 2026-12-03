//! 流程页和 Kind 读口的唯一流程视图：列表、编辑器、检查/能做成的事，以及写入。
//!
//! 图上的计算只在 flows crate 一处；页面送编辑中的图来也算同一份。
//! 写入只在这里落库，页面按钮（action-act）和 Kind 确认卡走同一个登记动作。

use std::path::Path;

use crate::error::ServiceError;
use crate::protocol::{
    FlowActionRequest, FlowActionResponse, FlowCheckIssueView, FlowCheckRequest, FlowCheckResponse,
    FlowCheckView, FlowGraphView, FlowIssueView, FlowListView, FlowReadRequest, FlowReadResponse,
    FlowReceiptView, FlowValueView, FlowVersionView, FlowView,
};
use flows::{
    DecidedBy, Flow, FlowIssue, FlowIssueKind, FlowSourceKind, FlowUpdate, NewFlow, checks,
    derive_values, fix_all, fix_issue, starter_graph,
};

/// 读列表；带 flowId 时同时读一张流程的当前版、版本链、检查和能做成的事。
pub(crate) fn read(
    data_dir: &Path,
    request: FlowReadRequest,
) -> Result<FlowReadResponse, ServiceError> {
    let store = open_store(data_dir)?;
    let all = store.list().map_err(flow_error)?;
    let mut flows = Vec::with_capacity(all.len());
    for flow in &all {
        let Some(version) = store.current_version(&flow.id).map_err(flow_error)? else {
            continue;
        };
        flows.push(list_view(flow, &version.graph)?);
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
            Some(view(&found, &versions, current)?)
        }
    };
    Ok(FlowReadResponse {
        generated_at: crate::projects::now_ms(),
        flows,
        flow,
    })
}

/// 编辑中的图送同一份核算：能做成的事 + 十三条检查 + 每条的一键补结果。
pub(crate) fn check(request: FlowCheckRequest) -> Result<FlowCheckResponse, ServiceError> {
    let graph = graph_from_view(&request.graph)?;
    let name = request.flow_name.as_deref().unwrap_or("");
    let (derived, values) = derive_values(&graph, name).map_err(flow_error)?;
    let found = checks(&graph);
    let errors = found
        .errors
        .iter()
        .map(|issue| check_issue(&graph, issue))
        .collect::<Result<Vec<_>, _>>()?;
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
    Ok(FlowCheckResponse {
        graph: graph_view(&derived)?,
        values: values_view(&values)?,
        errors,
        infos,
        fixed_graph,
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

fn list_view(flow: &Flow, graph: &flows::FlowGraph) -> Result<FlowListView, ServiceError> {
    let (derived, values) = derive_values(graph, &flow.name).map_err(flow_error)?;
    Ok(FlowListView {
        id: flow.id.clone(),
        name: flow.name.clone(),
        version: flow.current_version,
        source_kind: flow.source_kind.as_str().to_owned(),
        source: flow.source.clone(),
        draft: flow.draft,
        archived: flow.archived,
        role_ids: role_ids(&derived),
        running: 0,
        used: 0,
        graph: graph_view(&derived)?,
        values: values_view(&values)?,
    })
}

fn view(
    flow: &Flow,
    versions: &[flows::FlowVersion],
    current: &flows::FlowVersion,
) -> Result<FlowView, ServiceError> {
    let (derived, values) = derive_values(&current.graph, &flow.name).map_err(flow_error)?;
    let found = checks(&current.graph);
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
        graph: graph_view(&derived)?,
        values: values_view(&values)?,
        checks: FlowCheckView {
            errors: found.errors.iter().map(issue_view).collect(),
            infos: found.infos.iter().map(issue_view).collect(),
        },
        role_ids: role_ids(&derived),
        skill_ids: skill_ids(&derived),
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
    })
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

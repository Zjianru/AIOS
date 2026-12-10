//! 流程读/检查/写：真实流程库、能做成的事、十三条检查的一键补、flows/changed 和过期拒绝。

use std::path::Path;
use std::time::Duration;

use serde_json::json;
use service::{
    ActionActRequest, ActionDescribeRequest, Call, FlowActionRequest, FlowCheckRequest,
    FlowGraphView, FlowReadRequest, Response, RootHost,
};
use tempfile::tempdir;

fn action(value: serde_json::Value) -> Call {
    serde_json::from_value(value).expect("流程动作的 wire 形状")
}

fn graph(view: &FlowGraphView) -> serde_json::Value {
    serde_json::to_value(view).expect("图序列化")
}

fn scheduled_graph(schedule: serde_json::Value) -> serde_json::Value {
    json!({
        "lines": [{"id": "s1", "index": 1, "name": "一件事", "what": "", "color": "#1AA3BA"}],
        "nodes": [
            {"id": "start", "kind": "start", "name": "起点", "lines": ["s1"], "start": "cron", "goal": "每天攒素材", "schedule": schedule},
            {"id": "end", "kind": "end", "name": "终点", "lines": ["s1"]}
        ],
        "edges": [{"id": "e1", "source": "start", "target": "end", "lineId": "s1"}]
    })
}

fn two_step_graph() -> serde_json::Value {
    json!({
        "lines": [{"id": "s1", "index": 1, "name": "一件事", "what": "", "color": "#1AA3BA"}],
        "nodes": [
            {"id": "start", "kind": "start", "name": "起点", "lines": ["s1"], "start": "manual", "goal": "核对定价", "goalBy": "kind"},
            {"id": "a", "kind": "station", "name": "收集", "lines": ["s1"], "who": ["role-1"], "skills": ["web"], "give": "原始条目", "recv": "来源清单"},
            {"id": "end", "kind": "end", "name": "终点", "lines": ["s1"], "result": [{"name": "对比表"}]}
        ],
        "edges": [
            {"id": "e1", "source": "start", "target": "a", "lineId": "s1"},
            {"id": "e2", "source": "a", "target": "end", "lineId": "s1"}
        ]
    })
}

#[tokio::test]
async fn create_read_save_archive_restore_and_events() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = RootHost::open(crate::common::options(&data), 1_000).await;
    let mut events = host.subscribe_events();

    let created = host
        .dispatch(action(json!({
            "method": "flow-action",
            "action": "create",
            "requestId": "req-flow-1",
            "name": "定价流程"
        })))
        .await
        .unwrap();
    let Response::FlowAction(created) = created else {
        panic!("flow-action 没回 FlowAction");
    };
    assert_eq!(created.version, 1);
    assert_eq!(created.receipt.action, "create");
    let flow_id = created.flow_id;

    let event = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match events.recv().await {
                Ok(event) if event.event_type == "flows/changed" => break event,
                Ok(_) => continue,
                Err(error) => panic!("事件流断了：{error}"),
            }
        }
    })
    .await
    .expect("flows/changed 没到");
    assert_eq!(event.data["flowId"], flow_id);
    assert_eq!(
        event.data.as_object().map(serde_json::Map::len),
        Some(1),
        "flows/changed 只带改了的 id"
    );

    let read = host
        .dispatch(Call::FlowRead(FlowReadRequest { flow_id: None }))
        .await
        .unwrap();
    let Response::FlowRead(read) = read else {
        panic!("flow-read 没回 FlowRead");
    };
    assert_eq!(read.flows.len(), 1);
    let row = &read.flows[0];
    assert_eq!(row.name, "定价流程");
    assert_eq!(row.version, 1);
    assert!(row.draft, "新建是草稿，第一次保存后转正");
    assert_eq!(row.values.len(), 1, "空图也有一个起点 = 一件事");
    assert!(row.running == 0 && row.used == 0, "在跑/用过在 .6 才接");

    let saved = host
        .dispatch(action(json!({
            "method": "flow-action",
            "action": "save",
            "requestId": "req-flow-2",
            "flowId": flow_id,
            "expectedVersion": 1,
            "note": "加了一步",
            "graph": two_step_graph()
        })))
        .await
        .unwrap();
    let Response::FlowAction(saved) = saved else {
        panic!("flow-action 没回 FlowAction");
    };
    assert_eq!(saved.version, 2);

    let read = host
        .dispatch(Call::FlowRead(FlowReadRequest {
            flow_id: Some(flow_id.clone()),
        }))
        .await
        .unwrap();
    let Response::FlowRead(read) = read else {
        panic!("flow-read 没回 FlowRead");
    };
    let flow = read.flow.expect("带 flowId 要回一张流程");
    assert!(!flow.draft);
    assert_eq!(flow.versions.len(), 2);
    assert_eq!(flow.values[0].steps, vec!["a"]);
    assert_eq!(flow.values[0].gives, "对比表");
    assert_eq!(flow.role_ids, vec!["role-1"]);
    assert_eq!(flow.skill_ids, vec!["web"]);
    assert!(flow.checks.errors.is_empty(), "{:?}", flow.checks.errors);

    // 过期写入拒绝，当前版不动。
    let stale = host
        .dispatch(action(json!({
            "method": "flow-action",
            "action": "save",
            "requestId": "req-flow-3",
            "flowId": flow_id,
            "expectedVersion": 1,
            "note": "过期的写入",
            "graph": two_step_graph()
        })))
        .await;
    assert!(stale.is_err(), "过期保存要被拒绝");

    // 同一个请求号重试读回同一份回执。
    let again = host
        .dispatch(action(json!({
            "method": "flow-action",
            "action": "save",
            "requestId": "req-flow-2",
            "flowId": flow_id,
            "expectedVersion": 1,
            "note": "加了一步",
            "graph": two_step_graph()
        })))
        .await
        .unwrap();
    let Response::FlowAction(again) = again else {
        panic!("flow-action 没回 FlowAction");
    };
    assert_eq!(again.version, 2, "同一个请求号不重复写第 3 版");

    host.dispatch(action(json!({
        "method": "flow-action",
        "action": "archive",
        "requestId": "req-flow-4",
        "flowId": flow_id
    })))
    .await
    .unwrap();
    let read = host
        .dispatch(Call::FlowRead(FlowReadRequest {
            flow_id: Some(flow_id.clone()),
        }))
        .await
        .unwrap();
    let Response::FlowRead(read) = read else {
        panic!("flow-read 没回 FlowRead");
    };
    assert!(read.flow.unwrap().archived);

    host.dispatch(action(json!({
        "method": "flow-action",
        "action": "restore",
        "requestId": "req-flow-5",
        "flowId": flow_id
    })))
    .await
    .unwrap();
    let read = host
        .dispatch(Call::FlowRead(FlowReadRequest {
            flow_id: Some(flow_id),
        }))
        .await
        .unwrap();
    let Response::FlowRead(read) = read else {
        panic!("flow-read 没回 FlowRead");
    };
    assert!(!read.flow.unwrap().archived);
}

#[tokio::test]
async fn check_reports_thirteen_rules_and_fixes_with_the_returned_graph() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = RootHost::open(crate::common::options(&data), 1_000).await;

    let broken = json!({
        "lines": [{"id": "s1", "index": 1, "name": "一件事", "what": "", "color": "#1AA3BA"}],
        "nodes": [
            {"id": "start", "kind": "start", "name": "起点", "lines": ["s1"]},
            {"id": "a", "kind": "station", "name": "收集", "lines": ["s1"]},
            {"id": "end", "kind": "end", "name": "终点", "lines": ["s1"]}
        ],
        "edges": [
            {"id": "e1", "source": "start", "target": "a", "lineId": "s1"},
            {"id": "e2", "source": "a", "target": "end", "lineId": "s1"}
        ]
    });
    let request: FlowCheckRequest = serde_json::from_value(
        json!({ "method": "flow-check", "graph": broken, "flowName": "定价流程" }),
    )
    .unwrap();
    let checked = host.dispatch(Call::FlowCheck(request)).await.unwrap();
    let Response::FlowCheck(checked) = checked else {
        panic!("flow-check 没回 FlowCheck");
    };
    assert!(
        checked.errors.iter().any(|issue| issue.id == "who:a"),
        "站没人要做成一条检查：{:?}",
        checked.errors
    );
    assert!(
        checked.errors.iter().any(|issue| issue.id == "give:a"),
        "没写交出要成一条检查"
    );
    let who = checked
        .errors
        .iter()
        .find(|issue| issue.id == "who:a")
        .expect("谁来做");
    let fixed = who.fixed_graph.clone().expect("每个检查都有一键补结果");
    assert!(fixed.nodes.iter().any(|node| !node.who.is_empty()));

    // 把补好的图再送一次，这一条应该消失。
    let again: FlowCheckRequest = serde_json::from_value(json!({
        "method": "flow-check",
        "graph": graph(&fixed),
        "flowName": "定价流程"
    }))
    .unwrap();
    let checked = host.dispatch(Call::FlowCheck(again)).await.unwrap();
    let Response::FlowCheck(checked) = checked else {
        panic!("flow-check 没回 FlowCheck");
    };
    assert!(
        !checked.errors.iter().any(|issue| issue.id == "who:a"),
        "补完不该再报：{:?}",
        checked.errors
    );
    assert_eq!(checked.values.len(), 1);
    assert_eq!(checked.values[0].name, "定价流程");
}

#[tokio::test]
async fn flow_check_returns_the_next_five_runs_for_a_scheduled_start() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = RootHost::open(crate::common::options(&data), 1_000).await;
    let graph = scheduled_graph(json!({"freq": "day", "time": "10:00", "tz": "Asia/Shanghai"}));
    let request: FlowCheckRequest = serde_json::from_value(
        json!({ "method": "flow-check", "graph": graph, "flowName": "每天攒素材" }),
    )
    .unwrap();
    let checked = host.dispatch(Call::FlowCheck(request)).await.unwrap();
    let Response::FlowCheck(checked) = checked else {
        panic!("flow-check 没回 FlowCheck");
    };
    let next = checked.next_runs.get("start").expect("起点要给接下来几次");
    assert_eq!(next.runs.len(), 5);
    assert_eq!(next.problem, None);
    assert!(
        next.runs.windows(2).all(|pair| pair[0].at < pair[1].at),
        "{next:?}"
    );
    for run in &next.runs {
        assert!(run.text.contains(" 周"), "{}", run.text);
        assert!(run.text.ends_with("10:00"), "{}", run.text);
        assert!(run.at > 0);
    }
}

#[tokio::test]
async fn flow_check_reports_a_broken_cron_instead_of_inventing_runs() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = RootHost::open(crate::common::options(&data), 1_000).await;
    let graph =
        scheduled_graph(json!({"freq": "cron", "cron": "61 * * * *", "tz": "Asia/Shanghai"}));
    let request: FlowCheckRequest = serde_json::from_value(
        json!({ "method": "flow-check", "graph": graph, "flowName": "每天攒素材" }),
    )
    .unwrap();
    let checked = host.dispatch(Call::FlowCheck(request)).await.unwrap();
    let Response::FlowCheck(checked) = checked else {
        panic!("flow-check 没回 FlowCheck");
    };
    let next = checked.next_runs.get("start").expect("起点要给接下来几次");
    assert!(next.runs.is_empty(), "{:?}", next.runs);
    let problem = next.problem.as_deref().expect("坏 cron 要给原因");
    assert!(problem.contains("cron"), "{problem}");
}

#[tokio::test]
async fn replace_role_and_apply_fixes_write_a_new_version() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = RootHost::open(crate::common::options(&data), 1_000).await;
    let created = host
        .dispatch(action(json!({
            "method": "flow-action",
            "action": "create",
            "requestId": "req-role-1",
            "name": "换角色流程",
            "graph": two_step_graph()
        })))
        .await
        .unwrap();
    let Response::FlowAction(created) = created else {
        panic!("flow-action 没回 FlowAction");
    };
    let flow_id = created.flow_id;
    let replaced = host
        .dispatch(action(json!({
            "method": "flow-action",
            "action": "replace-role",
            "requestId": "req-role-2",
            "flowId": flow_id,
            "expectedVersion": 1,
            "fromRole": "role-1",
            "toRole": "role-2"
        })))
        .await
        .unwrap();
    let Response::FlowAction(replaced) = replaced else {
        panic!("flow-action 没回 FlowAction");
    };
    assert_eq!(replaced.version, 2);
    let read = host
        .dispatch(Call::FlowRead(FlowReadRequest {
            flow_id: Some(flow_id.clone()),
        }))
        .await
        .unwrap();
    let Response::FlowRead(read) = read else {
        panic!("flow-read 没回 FlowRead");
    };
    assert_eq!(read.flow.unwrap().role_ids, vec!["role-2"]);

    // 图中没有这个角色时拒绝，不白写一版。
    let error = host
        .dispatch(action(json!({
            "method": "flow-action",
            "action": "replace-role",
            "requestId": "req-role-3",
            "flowId": flow_id,
            "expectedVersion": 2,
            "fromRole": "role-missing",
            "toRole": "role-2"
        })))
        .await;
    assert!(error.is_err());

    // 存一版有问题的图，再让「按建议补上」修一版。
    let mut broken = two_step_graph();
    broken["nodes"][1]["who"] = json!([]);
    host.dispatch(action(json!({
        "method": "flow-action",
        "action": "save",
        "requestId": "req-broken-1",
        "flowId": flow_id,
        "expectedVersion": 2,
        "note": "故意少写谁来做",
        "graph": broken
    })))
    .await
    .unwrap();
    let applied = host
        .dispatch(action(json!({
            "method": "flow-action",
            "action": "apply-fixes",
            "requestId": "req-fix-1",
            "flowId": flow_id,
            "expectedVersion": 3
        })))
        .await
        .unwrap();
    let Response::FlowAction(applied) = applied else {
        panic!("flow-action 没回 FlowAction");
    };
    assert_eq!(applied.version, 4);
}

#[tokio::test]
async fn flow_action_requires_request_id_and_a_name() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = RootHost::open(crate::common::options(&data), 1_000).await;
    let no_request = FlowActionRequest {
        action: "create".to_owned(),
        name: Some("x".to_owned()),
        ..Default::default()
    };
    assert!(
        host.dispatch(Call::FlowAction(no_request)).await.is_err(),
        "没有请求号要拒绝"
    );
    let no_name = FlowActionRequest {
        action: "create".to_owned(),
        request_id: "req-x".to_owned(),
        ..Default::default()
    };
    assert!(
        host.dispatch(Call::FlowAction(no_name)).await.is_err(),
        "没名字要拒绝"
    );
}

#[tokio::test]
async fn registered_flow_save_action_writes_the_same_new_version() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let mut options = crate::common::options(&data);
    options.actions = std::sync::Arc::new(service::ActionRegistry::settings(data.clone(), None));
    let host = RootHost::open(options, 1_000).await;
    let created = host
        .dispatch(action(json!({
            "method": "flow-action",
            "action": "create",
            "requestId": "req-action-create",
            "name": "行动型流程"
        })))
        .await
        .unwrap();
    let Response::FlowAction(created) = created else {
        panic!("flow-action 没回 FlowAction");
    };
    let details = json!({
        "requestId": "req-action-save",
        "flowId": created.flow_id,
        "expectedVersion": 1,
        "name": "行动型流程",
        "note": "加了一步收集",
        "decidedBy": "kind-approved",
        "graph": two_step_graph()
    });
    let described = host
        .dispatch(Call::ActionDescribe(ActionDescribeRequest {
            action: "flow_save".to_owned(),
            details: details.clone(),
        }))
        .await
        .unwrap();
    let Response::ActionDescribe(described) = described else {
        panic!("action-describe 没回 ActionDescribe");
    };
    assert!(
        described
            .facts
            .iter()
            .any(|fact| fact.name == "版本" && fact.value.contains("第 1 版 → 第 2 版")),
        "卡上由程序填版本：{:?}",
        described.facts
    );

    let acted = host
        .dispatch(Call::ActionAct(ActionActRequest {
            action: "flow_save".to_owned(),
            details,
        }))
        .await
        .unwrap();
    let Response::ActionAct(acted) = acted else {
        panic!("action-act 没回 ActionAct");
    };
    assert_eq!(acted.data["version"], 2);
    assert_eq!(acted.data["receipt"]["requestId"], "req-action-save");
}

fn create_test_flow(data: &Path, name: &str) -> String {
    let store = flows::FlowStore::open(data.join(flows::FLOWS_DB_FILE)).unwrap();
    let request_id = format!("req-flow-read-{name}");
    store
        .create(
            &request_id,
            flows::NewFlow {
                name: name.to_owned(),
                source_kind: flows::FlowSourceKind::User,
                source: "测试".to_owned(),
                graph: flows::starter_graph(),
            },
            1_000,
        )
        .unwrap()
        .flow_id
}

fn make_bad_task_row(data: &Path) {
    let path = data.join(service::TASKS_DB_FILE);
    let store = tasks::Store::open(&path).unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "INSERT INTO task (id, value) VALUES (?1, ?2)",
        rusqlite::params!["broken-task", "{not-json"],
    )
    .unwrap();
}

fn make_task_schema_too_new(data: &Path) {
    let path = data.join(service::TASKS_DB_FILE);
    let store = tasks::Store::open(&path).unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let current = serde_json::to_string(&tasks::SCHEMA_VERSION).unwrap();
    conn.execute(
        "UPDATE kv SET value = '99' WHERE value = ?1",
        rusqlite::params![current],
    )
    .unwrap();
}

fn make_empty_task_store(data: &Path) {
    let _store = tasks::Store::open(data.join(service::TASKS_DB_FILE)).unwrap();
}

async fn open_flow_host(data: &Path) -> RootHost {
    RootHost::open(crate::common::options(data), 1_000).await
}

async fn dispatch_flow_read(
    host: &RootHost,
    flow_id: Option<String>,
) -> Result<Response, service::ServiceError> {
    host.dispatch(Call::FlowRead(FlowReadRequest { flow_id }))
        .await
}

#[tokio::test]
async fn flow_read_keeps_missing_task_store_empty() {
    let directory = tempdir().unwrap();
    let data = directory.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let flow_id = create_test_flow(&data, "缺库流程");
    let host = open_flow_host(&data).await;
    let response = dispatch_flow_read(&host, Some(flow_id))
        .await
        .expect("没建任务库时流程仍要可读");
    let Response::FlowRead(read) = response else {
        panic!("flow-read 没回 FlowRead");
    };
    assert_eq!(read.flows.len(), 1);
    assert_eq!(read.flows[0].running, 0);
    assert_eq!(read.flows[0].used, 0);
    assert!(read.flow.expect("详情").instances.is_empty());
}

#[tokio::test]
async fn flow_read_keeps_healthy_empty_task_store_empty() {
    let directory = tempdir().unwrap();
    let data = directory.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let flow_id = create_test_flow(&data, "空库流程");
    make_empty_task_store(&data);
    let host = open_flow_host(&data).await;
    let response = dispatch_flow_read(&host, Some(flow_id))
        .await
        .expect("健康空任务库时流程仍要可读");
    let Response::FlowRead(read) = response else {
        panic!("flow-read 没回 FlowRead");
    };
    assert_eq!(read.flows.len(), 1);
    assert_eq!(read.flows[0].running, 0);
    assert_eq!(read.flows[0].used, 0);
    assert!(read.flow.expect("详情").instances.is_empty());
}

#[tokio::test]
async fn flow_read_reports_task_row_decode_failure() {
    let directory = tempdir().unwrap();
    let data = directory.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let flow_id = create_test_flow(&data, "坏行流程");
    make_bad_task_row(&data);
    let host = open_flow_host(&data).await;

    let error = match dispatch_flow_read(&host, None).await {
        Ok(_) => panic!("已有任务库解码失败时列表回了零实例成功包"),
        Err(error) => error,
    };
    assert!(
        matches!(&error, service::ServiceError::FlowUnavailable(_)),
        "错误槽不对：{error:?}"
    );
    assert!(
        error.to_string().contains("流程关联任务读不出来"),
        "{error}"
    );
    let detail_error = dispatch_flow_read(&host, Some(flow_id))
        .await
        .expect_err("已有任务库解码失败时详情也不能回成功包");
    assert!(
        matches!(&detail_error, service::ServiceError::FlowUnavailable(_)),
        "详情错误槽不对：{detail_error:?}"
    );
    assert!(
        detail_error.to_string().contains("流程关联任务读不出来"),
        "{detail_error}"
    );

    let conn = rusqlite::Connection::open(data.join(service::TASKS_DB_FILE)).unwrap();
    conn.execute(
        "DELETE FROM task WHERE id = ?1",
        rusqlite::params!["broken-task"],
    )
    .unwrap();
    drop(conn);
    let restored = dispatch_flow_read(&host, None)
        .await
        .expect("删掉坏行后应恢复可读");
    assert!(matches!(restored, Response::FlowRead(_)));
}

#[tokio::test]
async fn flow_read_reports_task_store_open_failure() {
    let directory = tempdir().unwrap();
    let data = directory.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let flow_id = create_test_flow(&data, "旧 schema 流程");
    make_task_schema_too_new(&data);
    let host = open_flow_host(&data).await;

    let error = match dispatch_flow_read(&host, None).await {
        Ok(_) => panic!("已有任务库打不开时列表回了零实例成功包"),
        Err(error) => error,
    };
    assert!(
        matches!(&error, service::ServiceError::FlowUnavailable(_)),
        "错误槽不对：{error:?}"
    );
    assert!(
        error.to_string().contains("流程关联任务读不出来"),
        "{error}"
    );
    let detail_error = dispatch_flow_read(&host, Some(flow_id))
        .await
        .expect_err("已有任务库打不开时详情也不能回成功包");
    assert!(
        matches!(&detail_error, service::ServiceError::FlowUnavailable(_)),
        "详情错误槽不对：{detail_error:?}"
    );
    assert!(
        detail_error.to_string().contains("流程关联任务读不出来"),
        "{detail_error}"
    );
}

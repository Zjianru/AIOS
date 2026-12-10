//! 照流程建图的服务端检查，以及从任务推实例计数/上次运行/项目页事实。

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::protocol::{FlowCheckRequest, FlowReadRequest};
use tasks::{ConversationId, ModelChoice, NewGraph, NewSubtask, NewTask, TaskPolicy};

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

fn graph_with(who: &[&str], archived_step: bool) -> flows::FlowGraph {
    let mut nodes = vec![
        json!({"id":"start","kind":"start","name":"起点","lines":["s1"],"start":"manual","goal":"核对定价"}),
        json!({"id":"collect","kind":"station","name":"收集","lines":["s1"],"who":who,"give":"对比表"}),
        json!({"id":"review","kind":"station","name":"复核","lines":["s1"],"who":who,"give":"结论"}),
        json!({"id":"end","kind":"end","name":"终点","lines":["s1"],"result":[{"name":"对比表"}]}),
    ];
    if archived_step {
        nodes.push(json!({"id":"skip","kind":"station","name":"旧步骤","lines":["s1"],"who":who,"give":"旧结果"}));
    }
    serde_json::from_value(json!({
        "lines":[{"id":"s1","index":1,"name":"一件事","what":"","color":"#1AA3BA"}],
        "nodes": nodes,
        "edges":[
            {"id":"e1","source":"start","target":"collect","lineId":"s1"},
            {"id":"e2","source":"collect","target":"review","lineId":"s1"},
            {"id":"e3","source":"review","target":"end","lineId":"s1"}
        ]
    }))
    .unwrap()
}

/// 建一张干净的流程并存出第 1 版（草稿变成正式版，当前版号 2）。
fn saved_flow(dir: &Path, name: &str, graph: flows::FlowGraph) -> (String, u32) {
    let store = flows::FlowStore::open(dir.join(flows::FLOWS_DB_FILE)).unwrap();
    let receipt = store
        .create(
            "flow-create",
            flows::NewFlow {
                name: name.to_owned(),
                source_kind: flows::FlowSourceKind::User,
                source: "e2e".to_owned(),
                graph: graph.clone(),
            },
            now(),
        )
        .unwrap();
    let saved = store
        .save(
            "flow-save",
            &receipt.flow_id,
            receipt.version,
            flows::FlowUpdate {
                name: None,
                graph,
                note: "第一版".to_owned(),
                decided_by: flows::DecidedBy::User,
            },
            now(),
        )
        .unwrap();
    (receipt.flow_id, saved.version)
}

fn role(dir: &Path, name: &str) -> String {
    let store = team::RoleStore::open(dir.join(team::TEAM_DB_FILE)).unwrap();
    let profile = team::RoleProfile {
        name: name.to_owned(),
        color: String::new(),
        summary: "核对定价".to_owned(),
        responsible: "收集公开定价".to_owned(),
        how: "先找一手来源".to_owned(),
        self_check: "每条有出处".to_owned(),
        not_do: "不编造".to_owned(),
        skills: Vec::new(),
        model: None,
        write_files: false,
        run_commands: false,
        knowledge: Vec::new(),
        experience: Vec::new(),
    };
    store
        .onboard(
            &format!("role-onboard-{name}"),
            team::NewRole {
                project_id: None,
                profile,
                reason: "招一个核对定价的人".to_owned(),
            },
            now(),
        )
        .unwrap()
        .role_id
}

fn step(flow_id: &str, version: u32, id: &str) -> tasks::FlowSource {
    tasks::FlowSource {
        flow_id: flow_id.to_owned(),
        version,
        step_id: Some(id.to_owned()),
    }
}

fn new_task(title: &str, flow: Option<tasks::FlowSource>, project: Option<String>) -> NewTask {
    NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: project,
        cwd_source: None,
        title: title.to_owned(),
        requirement: "按要求做".to_owned(),
        dod: "做完".to_owned(),
        cwd: PathBuf::from("/tmp/flow-use-cwd"),
        conversation: ConversationId::new("kind-flow-use"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-chat".to_owned(),
            effort_wanted: "default".to_owned(),
        },
        tools: vec!["read".to_owned()],
        flow,
    }
}

fn build_graph(flow_id: &str, version: u32, project: Option<String>) -> NewGraph {
    NewGraph {
        root: new_task(
            "内容运营 · 试用项目",
            Some(tasks::FlowSource {
                flow_id: flow_id.to_owned(),
                version,
                step_id: None,
            }),
            project,
        ),
        subtasks: vec![
            NewSubtask {
                task: new_task("收集", Some(step(flow_id, version, "collect")), None),
                policy: TaskPolicy::default(),
                after: Vec::new(),
                milestone: false,
                program_gate: Vec::new(),
            },
            NewSubtask {
                task: new_task("复核", Some(step(flow_id, version, "review")), None),
                policy: TaskPolicy::default(),
                after: vec![0],
                milestone: false,
                program_gate: Vec::new(),
            },
        ],
    }
}

#[test]
fn read_and_check_share_the_same_next_runs() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let mut graph = graph_with(&["Kind"], false);
    let start = graph
        .nodes
        .iter_mut()
        .find(|node| node.id == "start")
        .unwrap();
    start.start = Some(flows::FlowStartMode::Cron);
    start.schedule = Some(
        serde_json::from_value(json!({"freq": "day", "time": "09:00", "tz": "Asia/Shanghai"}))
            .unwrap(),
    );
    let (flow_id, _) = saved_flow(dir, "内容运营", graph);

    let read = crate::flow_surface::read(
        dir,
        FlowReadRequest {
            flow_id: Some(flow_id.clone()),
        },
    )
    .unwrap();
    let flow = read.flow.expect("带 id 读一张");
    let runs = flow.next_runs.get("start").expect("起点要有接下来 5 次");
    assert_eq!(runs.runs.len(), flows::NEXT_RUNS);
    assert!(runs.problem.is_none(), "{:?}", runs.problem);
    assert!(runs.runs.iter().all(|run| run.text.contains("09:00")));

    let checked = crate::flow_surface::check(
        dir,
        FlowCheckRequest {
            graph: flow.graph.clone(),
            flow_name: Some(flow.name.clone()),
        },
    )
    .unwrap();
    assert_eq!(
        checked.next_runs, flow.next_runs,
        "flow-read 和 flow-check 的接下来 5 次必须是同一份"
    );
}

#[test]
fn use_checks_accept_a_clean_saved_flow() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let (flow_id, version) = saved_flow(dir, "内容运营", graph_with(&["Kind"], false));
    let checked = crate::flow_surface::validate_use(
        dir,
        &flow_id,
        version,
        &[("collect".to_owned(), None), ("review".to_owned(), None)],
    )
    .expect("干净流程要过");
    assert_eq!(checked.flow_name, "内容运营");
    assert_eq!(checked.steps["collect"].name, "收集");
    assert_eq!(checked.steps["review"].kind, "station");
}

#[test]
fn use_checks_reject_draft_archived_stale_version_and_non_task_steps() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let store = flows::FlowStore::open(dir.join(flows::FLOWS_DB_FILE)).unwrap();
    let draft = store
        .create(
            "flow-create-draft",
            flows::NewFlow {
                name: "草稿".to_owned(),
                source_kind: flows::FlowSourceKind::User,
                source: String::new(),
                graph: graph_with(&["Kind"], false),
            },
            now(),
        )
        .unwrap();
    let error = crate::flow_surface::validate_use(
        dir,
        &draft.flow_id,
        draft.version,
        &[("collect".to_owned(), None)],
    )
    .unwrap_err();
    assert!(error.contains("草稿"), "{error}");

    let (flow_id, version) = saved_flow(dir, "内容运营", graph_with(&["Kind"], false));
    let stale = crate::flow_surface::validate_use(dir, &flow_id, version - 1, &[]).unwrap_err();
    assert!(stale.contains("现在是第 2 版"), "{stale}");

    let archived = store
        .set_archived("flow-archive", &flow_id, true, now())
        .unwrap();
    assert_eq!(archived.version, version);
    let error = crate::flow_surface::validate_use(dir, &flow_id, version, &[]).unwrap_err();
    assert!(error.contains("已归档"), "{error}");
    store
        .set_archived("flow-restore", &flow_id, false, now())
        .unwrap();

    let error =
        crate::flow_surface::validate_use(dir, &flow_id, version, &[("start".to_owned(), None)])
            .unwrap_err();
    assert!(error.contains("不是一步活"), "{error}");
    let error =
        crate::flow_surface::validate_use(dir, &flow_id, version, &[("nope".to_owned(), None)])
            .unwrap_err();
    assert!(error.contains("没有这一步"), "{error}");
}

#[test]
fn use_checks_block_a_disabled_role_and_offer_one_click_replace() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let role_id = role(dir, "小禾");
    let (flow_id, version) = saved_flow(dir, "内容运营", graph_with(&[&role_id], false));
    // 角色还在时能过。
    crate::flow_surface::validate_use(
        dir,
        &flow_id,
        version,
        &[("collect".to_owned(), Some(role_id.clone()))],
    )
    .expect("在职角色要过");

    let store = team::RoleStore::open(dir.join(team::TEAM_DB_FILE)).unwrap();
    store
        .set_status(&role_id, team::RoleStatus::Disabled, now())
        .unwrap();
    let error = crate::flow_surface::validate_use(
        dir,
        &flow_id,
        version,
        &[("collect".to_owned(), Some(role_id.clone()))],
    )
    .unwrap_err();
    assert!(
        error.contains("那一步没人") && error.contains("停用了"),
        "{error}"
    );

    // 页面/编辑器的用前检查也挡住，并给一键换角色的入口。
    let graph = graph_with(&[&role_id], false);
    let response = crate::flow_surface::check(
        dir,
        FlowCheckRequest {
            graph: serde_json::from_value(serde_json::to_value(&graph).unwrap()).unwrap(),
            flow_name: Some("内容运营".to_owned()),
        },
    )
    .unwrap();
    let issue = response
        .errors
        .iter()
        .find(|issue| issue.id.starts_with("role:collect"))
        .expect("要出「那一步没人」");
    assert!(issue.message.contains("停用了"), "{}", issue.message);
    assert_eq!(issue.fix_label, "换一个角色");
    let action = issue.action.as_ref().expect("要给换角色动作");
    assert_eq!(action.kind, "replace_role");
    assert_eq!(action.role_id, role_id);
    assert_eq!(action.role_name, "小禾");

    // 换一个在职角色后检查清掉；服务端建图也允许。
    let replacement = role(dir, "阿青");
    let mut fixed = graph.clone();
    for node in &mut fixed.nodes {
        for who in &mut node.who {
            if who == &role_id {
                *who = replacement.clone();
            }
        }
    }
    let store = flows::FlowStore::open(dir.join(flows::FLOWS_DB_FILE)).unwrap();
    let saved = store
        .save(
            "flow-save-replaced",
            &flow_id,
            version,
            flows::FlowUpdate {
                name: None,
                graph: fixed.clone(),
                note: "把停用的角色换成阿青".to_owned(),
                decided_by: flows::DecidedBy::User,
            },
            now(),
        )
        .unwrap();
    crate::flow_surface::validate_use(
        dir,
        &flow_id,
        saved.version,
        &[("collect".to_owned(), Some(replacement.clone()))],
    )
    .expect("换人后的新版本要能建");
    let response = crate::flow_surface::check(
        dir,
        FlowCheckRequest {
            graph: serde_json::from_value(serde_json::to_value(&fixed).unwrap()).unwrap(),
            flow_name: Some("内容运营".to_owned()),
        },
    )
    .unwrap();
    assert!(
        !response
            .errors
            .iter()
            .any(|issue| issue.id.starts_with("role:")),
        "换人后不该再有角色问题：{:?}",
        response.errors
    );
}

#[test]
fn flow_step_reason_names_the_round_and_the_step() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let (flow_id, version) = saved_flow(dir, "内容运营", graph_with(&["Kind"], false));
    let source = tasks::FlowSource {
        flow_id: flow_id.clone(),
        version,
        step_id: Some("collect".to_owned()),
    };
    let text =
        crate::flow_surface::step_reason(dir, &source, "角色「小禾」停用了（任务待安排，不换人）");
    assert_eq!(
        text,
        format!(
            "流程「内容运营」第 {version} 版 › 「收集」：角色「小禾」停用了（任务待安排，不换人）"
        )
    );
    // 步骤不在了也照 id 写，不吞掉原因。
    let gone = tasks::FlowSource {
        step_id: Some("gone".to_owned()),
        ..source
    };
    let text = crate::flow_surface::step_reason(dir, &gone, "角色「小禾」停用了");
    assert!(text.contains("› 「gone」"), "{text}");
    assert!(text.contains("角色「小禾」停用了"), "{text}");
}

#[test]
fn a_cancelled_round_stops_running_and_counts_as_used() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let (flow_id, version) = saved_flow(dir, "内容运营", graph_with(&["Kind"], false));
    let store = tasks::Store::open(dir.join(crate::TASKS_DB_FILE)).unwrap();
    let (root, _) = store
        .create_graph_once_with_roles(
            build_graph(&flow_id, version, None),
            Vec::new(),
            &[],
            "graph-cancelled",
            now(),
        )
        .unwrap();
    store.confirm_graph(&root.id, now()).unwrap();
    let read = crate::flow_surface::read(dir, FlowReadRequest::default()).unwrap();
    assert_eq!(read.flows[0].running, 1);
    let preview = store.cancel_scope_preview(&[root.id.clone()]).unwrap();
    let confirmed: Vec<tasks::TaskId> = preview.iter().map(|task| task.id.clone()).collect();
    store
        .cancel_with_scope(
            &[root.id.clone()],
            &confirmed,
            tasks::CancellationSource::User,
            None,
            now() + 5,
        )
        .unwrap();
    let read = crate::flow_surface::read(
        dir,
        FlowReadRequest {
            flow_id: Some(flow_id.clone()),
        },
    )
    .unwrap();
    assert_eq!(read.flows[0].running, 0, "取消后在跑要归零");
    assert_eq!(read.flows[0].used, 1, "取消的已确认图算用过一次");
    let detail = read.flow.expect("详情");
    assert_eq!(detail.instances[0].state, "done");
    assert_eq!(
        detail.instances[0].state_text, "已取消",
        "取消的轮次读回真实结果，不写成已完成"
    );
}

#[test]
fn cancelled_round_reads_settling_unconfirmed_and_cancelled_states() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let (flow_id, version) = saved_flow(dir, "内容运营", graph_with(&["Kind"], false));
    let store = tasks::Store::open(dir.join(crate::TASKS_DB_FILE)).unwrap();
    let (root, _) = store
        .create_graph_once_with_roles(
            build_graph(&flow_id, version, None),
            Vec::new(),
            &[],
            "graph-cancel-states",
            now(),
        )
        .unwrap();
    store.confirm_graph(&root.id, now()).unwrap();
    let children = store.children(&root.id).unwrap();
    let collect = children
        .iter()
        .find(|task| task.title == "收集")
        .unwrap()
        .clone();
    let review = children
        .iter()
        .find(|task| task.title == "复核")
        .unwrap()
        .clone();
    // 已交付的成员保留。
    let attempt = store.begin_attempt(&collect.id, now() + 1).unwrap();
    let report = store
        .record_report(
            &collect.id,
            attempt,
            tasks::NewReport {
                state: tasks::ReportState::Ready,
                origin: tasks::ReportOrigin::Agent,
                summary: "收集好了".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            now() + 2,
        )
        .unwrap();
    store.accept(&collect.id, &report, now() + 3).unwrap();
    store
        .end_attempt(&collect.id, attempt, now() + 4, tasks::AttemptEnd::Reported)
        .unwrap();
    // 在跑的成员先记收束中。
    let review_attempt = store.begin_attempt(&review.id, now() + 5).unwrap();
    let preview = store.cancel_scope_preview(&[root.id.clone()]).unwrap();
    let confirmed: Vec<tasks::TaskId> = preview.iter().map(|task| task.id.clone()).collect();
    let cancelled_at = now() + 6;
    store
        .cancel_with_scope(
            &[root.id.clone()],
            &confirmed,
            tasks::CancellationSource::User,
            None,
            cancelled_at,
        )
        .unwrap();

    let read = crate::flow_surface::read(
        dir,
        FlowReadRequest {
            flow_id: Some(flow_id.clone()),
        },
    )
    .unwrap();
    let instance = &read.flow.expect("详情").instances[0];
    assert_eq!(instance.state_text, "收束中");
    assert_eq!(instance.node_states["collect"], "done");
    assert_eq!(
        instance.node_states["review"], "run",
        "在跑的成员不能藏成 done"
    );
    assert_eq!(
        instance.values["start"].inflight, 1,
        "收束中的工作仍算在途：{:?}",
        instance.values
    );

    // 原执行找不到、不能确认停下：读回未确认，仍不报已取消。
    store
        .settle_cancellation(
            &review.id,
            cancelled_at,
            review_attempt,
            tasks::CancellationSettlementState::Unconfirmed,
            Some("找不到原执行".to_owned()),
            now() + 7,
        )
        .unwrap();
    let read = crate::flow_surface::read(
        dir,
        FlowReadRequest {
            flow_id: Some(flow_id.clone()),
        },
    )
    .unwrap();
    let instance = &read.flow.expect("详情").instances[0];
    assert_eq!(instance.state_text, "未确认");
    assert_eq!(instance.node_states["review"], "run");
    assert_eq!(instance.values["start"].inflight, 1);

    // 后来确认停下：同一保存事实升级为已取消。
    store
        .settle_cancellation(
            &review.id,
            cancelled_at,
            review_attempt,
            tasks::CancellationSettlementState::Cancelled,
            Some("原执行已停止".to_owned()),
            now() + 8,
        )
        .unwrap();
    let read = crate::flow_surface::read(
        dir,
        FlowReadRequest {
            flow_id: Some(flow_id.clone()),
        },
    )
    .unwrap();
    let instance = &read.flow.expect("详情").instances[0];
    assert_eq!(instance.state_text, "已取消");
    assert_eq!(
        instance.node_states["collect"], "done",
        "已交付成果仍可回看"
    );
    assert_eq!(instance.node_states["review"], "done");
    assert_eq!(instance.values["start"].inflight, 0);
    assert_eq!(instance.values["start"].done, 1, "已交付仍算交出");
    drop(store);

    // 换一个读进程重开：同一份保存事实。
    let read = crate::flow_surface::read(
        dir,
        FlowReadRequest {
            flow_id: Some(flow_id),
        },
    )
    .unwrap();
    assert_eq!(read.flow.expect("详情").instances[0].state_text, "已取消");
}

#[test]
fn instances_counts_last_run_and_project_come_from_task_graphs() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let (flow_id, version) = saved_flow(dir, "内容运营", graph_with(&["Kind"], false));
    let project = tasks::ProjectStore::open(dir.join(tasks::PROJECTS_DB_FILE))
        .unwrap()
        .create(
            tasks::NewProject {
                name: "市场研究".to_owned(),
                goal: "核对定价".to_owned(),
                dir: None,
            },
            now(),
        )
        .unwrap();
    let store = tasks::Store::open(dir.join(crate::TASKS_DB_FILE)).unwrap();
    let (root, _) = store
        .create_graph_once_with_roles(
            build_graph(&flow_id, version, Some(project.id.clone())),
            Vec::new(),
            &[],
            "graph-1",
            now(),
        )
        .unwrap();
    store.confirm_graph(&root.id, now()).unwrap();

    let read = crate::flow_surface::read(dir, FlowReadRequest::default()).unwrap();
    let row = read
        .flows
        .iter()
        .find(|flow| flow.id == flow_id)
        .expect("列表要有这张流程");
    assert_eq!(row.running, 1, "确认后算在跑一轮");
    assert_eq!(row.used, 0);
    assert_eq!(row.project_ids, vec![project.id.clone()]);

    // 两步子任务都跑完并接受：在跑 0、用过 1、这周交出 2 件、上次运行有交出。
    let children = store.children(&root.id).unwrap();
    let mut report_ids = Vec::new();
    for (index, child) in children.iter().enumerate() {
        let attempt = store
            .begin_attempt(&child.id, now() + index as i64 + 1)
            .unwrap();
        let report = store
            .record_report(
                &child.id,
                attempt,
                tasks::NewReport {
                    state: tasks::ReportState::Ready,
                    origin: tasks::ReportOrigin::Agent,
                    summary: format!("{}好了", child.title),
                    question: None,
                    outside: Vec::new(),
                },
                now() + index as i64 + 10,
            )
            .unwrap();
        store
            .accept(&child.id, &report, now() + index as i64 + 20)
            .unwrap();
        report_ids.push(report);
    }
    store
        .write_flow_result(
            &children[0].id,
            "选题通过",
            "三家来源都核过",
            "call-result-1",
            now() + 30,
        )
        .unwrap();

    let read = crate::flow_surface::read(
        dir,
        FlowReadRequest {
            flow_id: Some(flow_id.clone()),
        },
    )
    .unwrap();
    let row = read
        .flows
        .iter()
        .find(|flow| flow.id == flow_id)
        .expect("列表要有这张流程");
    assert_eq!(row.running, 0);
    assert_eq!(row.used, 1);
    let detail = read.flow.expect("带 id 要读编辑器事实");
    assert_eq!(detail.instances.len(), 1);
    let instance = &detail.instances[0];
    assert_eq!(instance.state, "done");
    assert_eq!(instance.state_text, "已完成");
    assert_eq!(instance.project_name.as_deref(), Some("市场研究"));
    assert_eq!(
        instance.values["start"].done, 2,
        "这周交出按任务数：{:?}",
        instance.values
    );
    assert_eq!(instance.values["start"].inflight, 0);
    assert_eq!(instance.values["start"].unit, "件");
    let collect = detail
        .graph
        .nodes
        .iter()
        .find(|node| node.id == "collect")
        .expect("图里要有收集");
    let last = collect.last_run.as_ref().expect("上次运行要显示");
    assert_eq!(last.went, "选题通过");
    assert_eq!(last.why, "三家来源都核过");
    assert_eq!(last.outs[0].value, "收集好了");
    assert!(last.took_ms > 0);
    assert!(last.at >= now());
    let review = detail
        .graph
        .nodes
        .iter()
        .find(|node| node.id == "review")
        .expect("图里要有复核");
    let last_review = review.last_run.as_ref().expect("复核也要有上次运行");
    assert!(last_review.went.is_empty(), "没记结果就是空，不编");
    assert_eq!(last_review.outs[0].value, "复核好了");
}

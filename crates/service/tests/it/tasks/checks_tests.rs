//! T120：里程碑先写检查（D183）——写检查 Attempt 看不到候选、检查冻住、核验才载入候选。

use super::*;

#[tokio::test]
async fn milestone_write_check_attempt_is_isolated_then_freezes_checks() {
    let server = MockServer::start().await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let router = Router::new();
    mount(&server, &router).await;
    let host = open_graph_host(&server, data.path(), cwd.path()).await;
    router.enable_gate_kind();
    host.dispatch(Call::Send(send(&host, "kind-1", "先查再核再写")))
        .await
        .expect("发送");
    crate::common::wait_turns(&host, data.path(), 1).await;
    wait_until("建门图", || {
        tasks_store(data.path())
            .task_ids()
            .map(|ids| ids.len() == 4)
            .unwrap_or(false)
    })
    .await;
    let store = tasks_store(data.path());
    let root = graph_root(&store);
    let (guarded, gate, _downstream) = gate_children(&store, &root);

    // 候选先交回；门的第一次开跑应写检查而不是核验。
    router.push_thin_for(
        guarded.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-b-report",
            "task_report",
            r#"{"state":"ready","summary":"第一次结果：3 行"}"#,
        ),
    );
    router.push_thin_for(guarded.id.as_str(), crate::common::text_sse("好"));
    push_gate_checks_write(&router, gate.id.as_str());
    router.push_thin_for(
        gate.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-gate-report",
            "task_report",
            r#"{"state":"ready","summary":"核查发现：空标题会漏判"}"#,
        ),
    );
    router.push_thin_for(gate.id.as_str(), crate::common::text_sse("好"));
    for _ in 0..10 {
        router.push_kind(crate::common::text_sse("收到"));
    }
    host.dispatch(Call::CardAct(CardActRequest {
        call_id: "call-gate-card".to_owned(),
        verb: CardVerb::Confirm,
        option: Some("confirm".to_owned()),
        note: None,
        report_id: None,
    }))
    .await
    .expect("确认");
    wait_until("检查写好并冻住", || {
        tasks_store(data.path())
            .task(&gate.id)
            .ok()
            .flatten()
            .is_some_and(|task| {
                task.gate_checks()
                    .is_some_and(|checks| checks.version == 1 && checks.versions.len() == 1)
            })
    })
    .await;
    wait_until("门核验这一份候选并报回", || {
        tasks_store(data.path())
            .task(&gate.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().map(|report| report.summary.clone()))
            == Some("核查发现：空标题会漏判".to_owned())
    })
    .await;

    let gate_now = store.task(&gate.id).unwrap().unwrap();
    let checks = gate_now.gate_checks().expect("检查冻住");
    assert_eq!(checks.version, 1);
    assert_eq!(checks.requirement_version, 1, "检查绑被把关任务的要求版本");
    assert_eq!(checks.current().items.len(), 2);
    let attempts: Vec<_> = gate_now
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .collect();
    assert_eq!(attempts.len(), 2, "写检查 + 核验两次 Attempt");
    assert_eq!(attempts[0].trigger, tasks::AttemptTrigger::GateCheckWrite);
    assert!(
        attempts[0].handoffs.is_empty(),
        "写检查 Attempt 不载入候选"
    );
    assert!(
        matches!(
            attempts[1].trigger,
            tasks::AttemptTrigger::GateRecheck { .. }
        ),
        "第二次才是核验 Attempt"
    );
    assert!(!attempts[1].handoffs.is_empty(), "核验才带候选");

    // 请求体：写检查那次的工具表里有 gate_checks_write，任务是要求与 DoD，不含候选摘要。
    let bodies = router.bodies(true);
    let write_body = bodies
        .iter()
        .find(|body| body.contains("gate_checks_write") && body.contains("check-writer"))
        .expect("写检查请求");
    assert!(write_body.contains("查 notes.md 有几行"), "被把关任务要求");
    assert!(write_body.contains("给出行数"), "被把关任务 DoD");
    assert!(
        !write_body.contains("第一次结果：3 行"),
        "候选摘要不能进写检查请求"
    );
    assert!(
        !write_body.contains("核查发现：空标题会漏判"),
        "候选报告不能进写检查请求"
    );
    let verify_body = bodies
        .iter()
        .rev()
        .find(|body| body.contains("第一次结果：3 行"))
        .expect("核验请求带候选");
    assert!(!verify_body.contains("gate_checks_write"), "核验 Attempt 没有写检查工具");
}

/// 假模型请求体里所有字符串（tool 定义、任务书都可能在）；任务书本身是一段 JSON 文本。
fn request_strings(body: &str) -> Vec<String> {
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::String(text) => out.push(text.clone()),
            Value::Array(items) => {
                for item in items {
                    walk(item, out);
                }
            }
            Value::Object(map) => {
                for item in map.values() {
                    walk(item, out);
                }
            }
            _ => {}
        }
    }
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    walk(&value, &mut out);
    out
}

/// 请求体里带 needle 的那段任务书（JSON 文本）。
fn assignment_with(body: &str, needle: &str) -> Option<Value> {
    request_strings(body)
        .into_iter()
        .find(|text| text.contains(needle))
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
}

/// T120：可执行检查由程序先跑完（不经过模型）、结果逐条进核验任务书；
/// 检查条数不增加模型请求数，全程不再出确认卡。
#[tokio::test]
async fn executable_checks_run_by_program_before_the_reviewer() {
    let server = MockServer::start().await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let router = Router::new();
    mount(&server, &router).await;
    let host = open_graph_host(&server, data.path(), cwd.path()).await;
    router.enable_gate_kind();
    host.dispatch(Call::Send(send(&host, "kind-1", "先查再核再写")))
        .await
        .expect("发送");
    crate::common::wait_turns(&host, data.path(), 1).await;
    wait_until("建门图", || {
        tasks_store(data.path())
            .task_ids()
            .map(|ids| ids.len() == 4)
            .unwrap_or(false)
    })
    .await;
    let store = tasks_store(data.path());
    let root = graph_root(&store);
    let (guarded, gate, _downstream) = gate_children(&store, &root);

    router.push_thin_for(
        guarded.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-b-report",
            "task_report",
            r#"{"state":"ready","summary":"第一次结果：3 行"}"#,
        ),
    );
    router.push_thin_for(guarded.id.as_str(), crate::common::text_sse("好"));
    push_gate_checks_write_items(
        &router,
        gate.id.as_str(),
        r#"[{"kind":"executable","text":"输出 ok","command":"printf ok"},{"kind":"executable","text":"退出码 3","command":"exit 3"},{"kind":"executable","text":"大输出要留完整文件","command":"yes x | head -c 100000"},{"kind":"criteria","text":"候选覆盖要求里的每一句"}]"#,
    );
    router.push_thin_for(
        gate.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-gate-report",
            "task_report",
            r#"{"state":"ready","summary":"需修正：第 2 条「退出码 3」没过"}"#,
        ),
    );
    router.push_thin_for(gate.id.as_str(), crate::common::text_sse("好"));
    for _ in 0..10 {
        router.push_kind(crate::common::text_sse("收到"));
    }
    host.dispatch(Call::CardAct(CardActRequest {
        call_id: "call-gate-card".to_owned(),
        verb: CardVerb::Confirm,
        option: Some("confirm".to_owned()),
        note: None,
        report_id: None,
    }))
    .await
    .expect("确认");
    wait_until("门核验报回", || {
        tasks_store(data.path())
            .task(&gate.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().map(|report| report.summary.clone()))
            == Some("需修正：第 2 条「退出码 3」没过".to_owned())
    })
    .await;

    let gate_now = store.task(&gate.id).unwrap().unwrap();
    let checks = gate_now.gate_checks().expect("检查冻住");
    assert_eq!(checks.version, 1);
    assert_eq!(checks.current().items.len(), 4);

    let bodies = router.bodies(true);
    let verify_bodies: Vec<&String> = bodies
        .iter()
        .filter(|body| assignment_with(body, "check_results").is_some())
        .collect();
    assert_eq!(verify_bodies.len(), 1, "核验只发一次请求；检查交给程序跑");
    let assignment = assignment_with(verify_bodies[0], "check_results").expect("核验任务书");
    assert_eq!(assignment["checks"]["version"], 1);
    assert_eq!(assignment["checks"]["items"].as_array().unwrap().len(), 4);
    assert_eq!(assignment["checks"]["items"][3]["kind"], "criteria");
    assert_eq!(assignment["guarded"]["requirement"], "查 notes.md 有几行");
    assert_eq!(assignment["candidate"]["summary"], "第一次结果：3 行");
    let results = assignment["check_results"].as_array().expect("逐条结果");
    assert_eq!(results.len(), 3, "只有可执行项由程序跑");
    assert_eq!(results[0]["index"], 0);
    assert_eq!(results[0]["passed"], true);
    assert_eq!(results[0]["exit_code"], 0);
    assert_eq!(results[0]["tail"], "ok");
    assert_eq!(results[1]["index"], 1);
    assert_eq!(results[1]["passed"], false);
    assert_eq!(results[1]["exit_code"], 3);
    assert_eq!(results[2]["passed"], true);
    assert!(
        results[2]["spill"]
            .as_str()
            .is_some_and(|spill| !spill.is_empty()),
        "完整输出文件路径进任务书"
    );
    assert!(
        assignment["instruction"]
            .as_str()
            .is_some_and(|text| text.contains("already run by the program")),
        "程序跑、模型只核判据"
    );
    // 写检查那一轮两次请求（写检查工具调用 + 收尾文字）、核验一次；
    // 3 条可执行检查没有各自的模型请求。
    let gate_bodies = bodies
        .iter()
        .filter(|body| {
            request_strings(body)
                .iter()
                .any(|text| text.contains(gate.id.as_str()))
        })
        .count();
    assert_eq!(gate_bodies, 3, "写检查两次 + 核验一次，不随检查条数增长");
    // 全程只有建图那张确认卡：同意放里程碑之后不再出确认卡。
    let events = crate::common::read_root_events(data.path());
    let cards = events
        .iter()
        .filter(|event| {
            matches!(&event.kind, session::EventKind::ToolCall { name, .. } if name == "propose_action")
        })
        .count();
    assert_eq!(cards, 1, "检查全程不出第二张确认卡");
}

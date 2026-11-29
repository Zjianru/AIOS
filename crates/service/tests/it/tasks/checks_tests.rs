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

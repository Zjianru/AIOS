//! 里程碑先写检查（D183）——写检查 Attempt 看不到候选、检查冻住、核验才载入候选。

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
    // 写检查 Attempt 的工具表只有写检查本身、载入技能和上报；
    // 不给读文件/搜索/跑命令（D183），否则又能从工作区读到候选。
    let write_json: serde_json::Value = serde_json::from_str(write_body).expect("写检查请求 JSON");
    let tool_names: Vec<&str> = write_json["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(
        tool_names,
        vec!["skill", "gate_checks_write", "task_report"],
        "写检查 Attempt 的工具表"
    );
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

/// 被把关任务的要求改了 → 下一次门开跑先按新要求重写检查（版本加一、理由留着），
/// 再用新一版核候选；旧版还在版本链里。
#[tokio::test]
async fn requirement_change_rewrites_checks_with_reason_before_verifying() {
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
        r#"[{"kind":"executable","text":"输出 ok","command":"true"}]"#,
    );
    router.push_thin_for(
        gate.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-gate-report",
            "task_report",
            r#"{"state":"ready","summary":"第一版检查核完"}"#,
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
    wait_until("第一版核完", || {
        tasks_store(data.path())
            .task(&gate.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().map(|report| report.summary.clone()))
            == Some("第一版检查核完".to_owned())
    })
    .await;

    // 被把关任务的要求改成第 2 版。
    store
        .update_requirement_with_quote(
            &guarded.id,
            "查 notes.md 有多少行（第二版）",
            Some("给出行数"),
            None,
            None,
            None,
            None,
            1_700_000_000_000,
        )
        .unwrap();
    // 下一次门开跑：先按新要求重写检查（记理由），再用新一版核候选。
    router.push_thin_for(
        gate.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-gate-rewrite",
            "gate_checks_write",
            r#"{"reason":"被把关任务的要求改成第 2 版，检查按新要求重写","items":[{"kind":"executable","text":"输出 ok","command":"true"},{"kind":"criteria","text":"覆盖第二版要求里的每一句"}]}"#,
        ),
    );
    router.push_thin_for(gate.id.as_str(), crate::common::text_sse("好"));
    router.push_thin_for(
        gate.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-gate-report-2",
            "task_report",
            r#"{"state":"ready","summary":"第二版检查核完","check_results":[{"index":1,"passed":true,"evidence":"候选写清了行数"}]}"#,
        ),
    );
    router.push_thin_for(gate.id.as_str(), crate::common::text_sse("好"));
    let runtime = host.task_runtime().expect("runtime");
    runtime.set_pump_paused(true);
    store
        .enqueue_effect(
            tasks::EffectPayload::Launch {
                task_id: gate.id.clone(),
            },
            2,
        )
        .unwrap();
    runtime.set_pump_paused(false);
    wait_until("第二版检查核完", || {
        tasks_store(data.path())
            .task(&gate.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().map(|report| report.summary.clone()))
            == Some("第二版检查核完".to_owned())
    })
    .await;

    let gate_now = store.task(&gate.id).unwrap().unwrap();
    let frozen = gate_now.gate_checks().expect("检查");
    assert_eq!(frozen.version, 2);
    assert_eq!(frozen.versions.len(), 2);
    assert_eq!(frozen.requirement_version, 2);
    assert_eq!(
        frozen.current().reason,
        "被把关任务的要求改成第 2 版，检查按新要求重写"
    );
    assert_eq!(frozen.versions[0].items.len(), 1, "旧版留着");
    assert_eq!(frozen.current().items.len(), 2);
    let report = gate_now.latest_report().expect("报告");
    assert_eq!(report.checks.len(), 2);
    assert_eq!(
        report.checks[1].text.as_deref(),
        Some("覆盖第二版要求里的每一句")
    );
    assert_eq!(report.checks[1].passed, Some(true));
    // 那次核验的任务书用的是第 2 版检查（里面有新判据、程序跑的可执行结果）。
    let verify_body = router
        .bodies(true)
        .into_iter()
        .rev()
        .find(|body| {
            assignment_with(body, "check_results").is_some()
                && request_strings(body)
                    .iter()
                    .any(|text| text.contains("覆盖第二版要求里的每一句"))
        })
        .expect("第二版核验请求");
    let assignment = assignment_with(&verify_body, "check_results").expect("核验任务书");
    assert_eq!(assignment["checks"]["version"], 2);
    assert!(
        assignment["instruction"]
            .as_str()
            .is_some_and(|text| text.contains("already run by the program")),
        "旧的写检查说明不用于核验"
    );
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

/// 可执行检查由程序先跑完（不经过模型）、结果逐条进核验任务书；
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
    // 第一次不报判据结果：被拒（判据缺一条）；下一次带上才写报告。
    router.push_thin_for(
        gate.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-gate-invalid",
            "task_report",
            r#"{"state":"ready","summary":"先报一个不完整的"}"#,
        ),
    );
    router.push_thin_for(
        gate.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-gate-report",
            "task_report",
            r#"{"state":"ready","summary":"需修正：判据「候选覆盖要求里的每一句」没过","check_results":[{"index":3,"passed":false,"evidence":"候选只有一行数字，没有覆盖要求里的每一句"}]}"#,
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
            == Some("需修正：判据「候选覆盖要求里的每一句」没过".to_owned())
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
    assert_eq!(
        verify_bodies.len(),
        2,
        "同一个核验 Attempt 先漏报判据被拒一次、补报一次；检查由程序跑"
    );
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
    assert_eq!(
        gate_bodies, 4,
        "写检查两次 + 核验两次（一次被拒一次补报），不随检查条数增长"
    );

    // 报告里的逐条结果 = 程序跑的 3 条可执行项 + 核验模型报的 1 条判据，按检查顺序排。
    let first_report = gate_now.latest_report().expect("门核验报告");
    assert_eq!(first_report.checks.len(), 4);
    assert_eq!(
        first_report.checks[0].kind,
        Some(tasks::GateCheckKind::Executable)
    );
    assert_eq!(first_report.checks[0].exit_code, Some(0));
    assert_eq!(first_report.checks[0].passed, Some(true));
    assert_eq!(first_report.checks[1].exit_code, Some(3));
    assert_eq!(first_report.checks[1].passed, Some(false));
    assert_eq!(
        first_report.checks[3].kind,
        Some(tasks::GateCheckKind::Criteria)
    );
    assert_eq!(
        first_report.checks[3].text.as_deref(),
        Some("候选覆盖要求里的每一句")
    );
    assert_eq!(first_report.checks[3].passed, Some(false));
    assert_eq!(
        first_report.checks[3].tail,
        "候选只有一行数字，没有覆盖要求里的每一句"
    );

    // 漏报判据的那次 task_report 被工具拒，Attempt 不结束、能补报。
    let verify_attempt = gate_now.latest_attempt().expect("核验 Attempt").clone();
    let thin = thin_events(data.path(), &verify_attempt);
    let (refusal, is_error) = tool_result(&thin, "call-gate-invalid");
    assert_eq!(is_error, Some(true), "缺判据的核验报告被拒");
    assert!(
        refusal.contains("还有判据没核"),
        "拒绝原因写清缺哪条：{refusal}"
    );

    // 结果卡 relay 带冻结版、逐条项与逐条结果（形状照程序门，前端按 kind 渲染）。
    crate::common::wait_for("门的结果卡 relay", || {
        relay_messages(&crate::common::read_root_events(data.path()))
            .iter()
            .any(|(_, body)| body["task"]["id"] == gate.id.as_str())
    })
    .await;
    let events = crate::common::read_root_events(data.path());
    let relays = relay_messages(&events);
    let (_, card) = relays
        .iter()
        .find(|(_, body)| body["task"]["id"] == gate.id.as_str())
        .expect("门的结果卡 relay");
    assert_eq!(card["gate_checks"]["version"], 1);
    assert_eq!(card["gate_checks"]["items"].as_array().unwrap().len(), 4);
    let card_results = card["gate_checks"]["results"]
        .as_array()
        .expect("逐条结果");
    assert_eq!(card_results.len(), 4);
    assert_eq!(card_results[1]["exit_code"], 3);
    assert_eq!(card_results[3]["passed"], false);
    assert_eq!(
        card["gate_checks"]["versions"].as_array().unwrap().len(),
        1,
        "第一版检查的版本链"
    );

    // 任务页交付记录：「依据什么」带同一份逐条结果，判据项显示检查文本。
    let Response::TaskDelivery(read) = host
        .dispatch(Call::TaskDelivery(service::TaskDeliveryRequest {
            task_id: guarded.id.as_str().to_owned(),
            include_diff: false,
        }))
        .await
        .expect("交付记录")
    else {
        panic!("task-delivery 响应");
    };
    let delivery = read.delivery.expect("交付记录");
    assert!(
        delivery.basis.record.text.contains("4 条里过 2 条"),
        "交付记录写清检查条数：{}",
        delivery.basis.record.text
    );
    let delivery_checks = delivery.basis.checks.expect("检查逐条结果");
    assert_eq!(delivery_checks.checks.len(), 4);
    assert_eq!(
        delivery_checks.checks[3].text.as_deref(),
        Some("候选覆盖要求里的每一句")
    );
    assert_eq!(delivery_checks.checks[3].passed, Some(false));

    // 同一版检查核第二份候选：检查版本不加、逐条结果换成本次候选的。
    router.push_thin_for(
        guarded.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-b-report-2",
            "task_report",
            r#"{"state":"ready","summary":"第二次结果：5 行"}"#,
        ),
    );
    router.push_thin_for(guarded.id.as_str(), crate::common::text_sse("好"));
    router.push_thin_for(
        gate.id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-gate-report-2",
            "task_report",
            r#"{"state":"ready","summary":"第二份候选过了全部检查","check_results":[{"index":3,"passed":true,"evidence":"候选覆盖了要求里的每一句"}]}"#,
        ),
    );
    router.push_thin_for(gate.id.as_str(), crate::common::text_sse("好"));
    host.dispatch(Call::TaskSay(TaskSayRequest {
        task_id: guarded.id.as_str().to_owned(),
        text: "再改一版".to_owned(),
        pastes: Vec::new(),
        attachments: Vec::new(),
        object_refs: Vec::new(),
        quotes: Vec::new(),
    }))
    .await
    .expect("被把关任务再交一份");
    wait_until("门第二次核完", || {
        tasks_store(data.path())
            .task(&gate.id)
            .ok()
            .flatten()
            .is_some_and(|task| {
                let rechecks = task
                    .runs
                    .iter()
                    .flat_map(|run| run.attempts.iter())
                    .filter(|attempt| {
                        matches!(attempt.trigger, tasks::AttemptTrigger::GateRecheck { .. })
                    })
                    .count();
                rechecks == 2
                    && task
                        .latest_report()
                        .is_some_and(|report| report.summary == "第二份候选过了全部检查")
            })
    })
    .await;
    let after_second = store.task(&gate.id).unwrap().unwrap();
    let frozen = after_second.gate_checks().expect("检查仍冻住");
    assert_eq!(frozen.version, 1, "第二份候选还用同一版检查");
    assert_eq!(frozen.versions.len(), 1);
    let second_report = after_second.latest_report().expect("第二份核验报告");
    assert_eq!(second_report.checks.len(), 4);
    assert_eq!(second_report.checks[3].passed, Some(true));
    assert_eq!(second_report.checks[3].tail, "候选覆盖了要求里的每一句");
    let rechecks: Vec<&tasks::Attempt> = after_second
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .filter(|attempt| matches!(attempt.trigger, tasks::AttemptTrigger::GateRecheck { .. }))
        .collect();
    assert_eq!(rechecks.len(), 2);
    assert_ne!(
        rechecks[0].handoffs[0].report_id,
        rechecks[1].handoffs[0].report_id,
        "两份候选不同"
    );

    // 全程只有建图那张确认卡：同意放里程碑之后不再出确认卡。
    let cards = crate::common::read_root_events(data.path())
        .iter()
        .filter(|event| {
            matches!(&event.kind, session::EventKind::ToolCall { name, .. } if name == "propose_action")
        })
        .count();
    assert_eq!(cards, 1, "检查全程不出第二张确认卡");
}

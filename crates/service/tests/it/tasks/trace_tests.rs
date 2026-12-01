//! 任务 trace：Kind 派工到任务命令的 trace 跨进程连接；续跑 Attempt 开新 trace 指回原 trace。

use super::*;

fn monitor_records(data: &Path) -> Vec<serde_json::Value> {
    let dir = data.join("monitor");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "jsonl") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(line) {
                records.push(value);
            }
        }
    }
    records
}

fn ledger_for_session<'a>(
    records: &'a [serde_json::Value],
    session_id: &str,
) -> Vec<&'a serde_json::Value> {
    records
        .iter()
        .filter(|record| {
            record["channel"] == "ledger" && record["attributes"]["session.id"] == session_id
        })
        .collect()
}

#[tokio::test]
async fn kind_dispatch_and_task_command_share_one_trace_and_resume_opens_a_new_one() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    std::fs::write(
        data.path().join("settings.json"),
        "{\"exec\":{\"bash\":true}}",
    )
    .unwrap();
    let monitor = monitor::Monitor::open(data.path()).expect("监控");
    let host = open_host_with(&server, data.path(), cwd.path(), |options| {
        options.append_hook_factory = Some(monitor.append_hook_factory());
    })
    .await;

    let title = "跑一条命令";
    let user_text = format!("跑一条命令，写到 {} 下", cwd.path().display());
    let args = serde_json::json!({
        "title": title,
        "quote": user_text,
        "requirement": "跑 printf hi",
        "dod": "看到输出",
        "write_scope": cwd.path().to_string_lossy(),
        "cwd": cwd.path().to_string_lossy()
    })
    .to_string();
    router.push_kind(crate::common::tool_use_sse(
        0,
        "call-accept",
        "task_accept",
        &args,
    ));
    router.push_kind(crate::common::text_sse("已派出"));
    router.push_thin_for_title(
        title,
        crate::common::tool_use_sse(
            1,
            "call-bash",
            "bash",
            &serde_json::json!({"command": "printf hi", "description": "跑命令"}).to_string(),
        ),
    );
    router.push_thin_for_title(title, report_sse(2, "call-report", "ready", "跑好了", None));
    router.push_thin_for_title(title, crate::common::text_sse("done"));

    host.dispatch(Call::Send(send(&host, "kind-1", &user_text)))
        .await
        .expect("发送");
    crate::common::wait_turns(&host, data.path(), 1).await;

    let kind_session = host.info().session_id.expect("根会话 id");
    let trace = monitor::trace_id_for_turn(&kind_session, 1);
    let store = tasks_store(data.path());
    let task = one_task(&store);
    let first_attempt = task.latest_attempt().expect("第一次 Attempt").id;

    // 等任务里的命令写进监控。
    wait_until("任务命令写进监控", || {
        monitor_records(data.path()).iter().any(|record| {
            record["channel"] == "ledger"
                && record["attributes"]["gen_ai.tool.name"] == "bash"
                && record["attributes"]["trace_id"] == trace
        })
    })
    .await;

    // 等第一次 Attempt 交完报告，再说一句让任务续跑（新 Attempt、新 trace）。
    wait_until("第一次 Attempt 结束", || {
        store
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().and_then(|attempt| attempt.ended_at))
            .is_some()
    })
    .await;
    let task = store.task(&task.id).expect("任务").expect("存在");
    let task_session = task
        .latest_attempt()
        .and_then(|attempt| attempt.conversation.clone())
        .expect("任务会话 id")
        .as_str()
        .to_owned();
    router.push_thin_for_title(title, crate::common::text_sse("接着看"));
    let response = host
        .dispatch(Call::TaskSay(service::TaskSayRequest {
            task_id: task.id.as_str().to_owned(),
            text: "接着看".to_owned(),
            pastes: Vec::new(),
            attachments: Vec::new(),
            object_refs: Vec::new(),
            quotes: Vec::new(),
        }))
        .await
        .expect("任务对话里说话");
    let _ = response;
    wait_until("第二次 Attempt", || {
        store
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().map(|attempt| attempt.id))
            .is_some_and(|id| id != first_attempt)
    })
    .await;
    host.shutdown().await;
    monitor.shutdown();

    let records = monitor_records(data.path());
    let kind_records = ledger_for_session(&records, &kind_session);
    let user = kind_records
        .iter()
        .find(|record| record["attributes"]["event.type"] == "user/message")
        .expect("用户原话");
    assert_eq!(user["attributes"]["trace_id"], trace);
    let dispatch = kind_records
        .iter()
        .find(|record| {
            record["attributes"]["event.type"] == "tool/call"
                && record["attributes"]["gen_ai.tool.name"] == "task_accept"
        })
        .expect("派工调用");
    assert_eq!(
        dispatch["attributes"]["gen_ai.transfer.mode"],
        "pass_control"
    );
    let dispatch_span = dispatch["attributes"]["span_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(dispatch_span, monitor::span_id_for_call("call-accept"));
    // 派工冻结的选择来源照实写 kind（不是 default）。
    let model = records
        .iter()
        .find(|record| {
            record["channel"] == "ops"
                && record["attributes"]["telemetry.op"] == "aios.model.select"
                && record["attributes"]["aios.model.source"] == "kind"
        })
        .expect("派工记 Kind 的模型来源");
    assert_eq!(model["attributes"]["aios.task.id"], task.id.as_str());

    let task_records = ledger_for_session(&records, &task_session);
    let task_turn = task_records
        .iter()
        .find(|record| record["attributes"]["event.type"] == "turn/start")
        .expect("任务这一轮");
    assert_eq!(
        task_turn["attributes"]["trace_id"], trace,
        "任务沿用派工 trace"
    );
    assert_eq!(
        task_turn["attributes"]["parent_span_id"], dispatch_span,
        "Attempt 的父是派工 callId"
    );
    assert_eq!(task_turn["attributes"]["aios.task.id"], task.id.as_str());
    let command = task_records
        .iter()
        .find(|record| {
            record["attributes"]["event.type"] == "tool/call"
                && record["attributes"]["gen_ai.tool.name"] == "bash"
        })
        .expect("任务命令");
    assert_eq!(command["attributes"]["trace_id"], trace);
    assert_eq!(
        command["attributes"]["parent_span_id"],
        task_turn["attributes"]["span_id"]
    );

    let resumed = task_records
        .iter()
        .filter(|record| {
            record["attributes"]["event.type"] == "turn/start"
                && record["attributes"]["trace_id"] != trace
        })
        .collect::<Vec<_>>();
    assert_eq!(resumed.len(), 1, "续跑 Attempt 开新 trace");
    assert_eq!(resumed[0]["attributes"]["aios.task.id"], task.id.as_str());
    assert_eq!(resumed[0]["attributes"]["aios.origin.trace_id"], trace);
    assert_eq!(
        resumed[0]["attributes"]["parent_span_id"],
        serde_json::Value::Null
    );
}

/// T132.9 ①：进程内写工具被拒 → aios.sandbox.write_denied（带 trace，不带文件内容）。
#[tokio::test]
async fn a_refused_write_records_write_denied_with_trace() {
    let fixture = Fixture::new().await;
    let monitor = monitor::Monitor::open(fixture.data()).expect("监控");
    let outside = fixture.data().join("outside.py");
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-outside",
            "write",
            &serde_json::json!({
                "file_path": outside.to_string_lossy(),
                "content": "CANARY-CONTENT\n"
            })
            .to_string(),
        ),
    );
    fixture.router.push_thin_for_title(
        "改一下判重",
        report_sse(2, "call-report", "ready", "改好了", None),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("done"));
    let task = fixture.accept_args(false, write_task_args(), 1).await;
    wait_until("报告落库", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().cloned())
            .is_some_and(|report| report.state == ReportState::Ready)
    })
    .await;
    fixture.host.shutdown().await;
    monitor.shutdown();

    let records = monitor_records(fixture.data());
    let denied: Vec<&serde_json::Value> = records
        .iter()
        .filter(|record| record["attributes"]["telemetry.op"] == "aios.sandbox.write_denied")
        .collect();
    assert_eq!(denied.len(), 1, "{records:?}");
    let record = denied[0];
    let store = tasks_store(fixture.data());
    let stored = store.task(&task.id).unwrap().unwrap();
    let attempt = stored.latest_attempt().expect("Attempt");
    let conversation = attempt.conversation.as_ref().expect("会话");
    let link = store
        .attempt_trace(&task.id, attempt.id)
        .unwrap()
        .expect("Attempt trace");
    assert_eq!(record["attributes"]["trace_id"], link.trace_id);
    assert_eq!(
        record["attributes"]["span_id"],
        monitor::span_id_for_call("call-outside")
    );
    assert_eq!(
        record["attributes"]["parent_span_id"],
        monitor::span_id_for_turn(conversation.as_str(), 1)
    );
    assert_eq!(record["attributes"]["aios.task.id"], task.id.as_str());
    assert_eq!(record["attributes"]["aios.tool.name"], "write", "{record}");
    assert_eq!(
        record["attributes"]["aios.sandbox.path"],
        outside.to_string_lossy().as_ref()
    );
    assert!(
        !record.to_string().contains("CANARY-CONTENT"),
        "不记文件正文：{record}"
    );
    assert!(!outside.exists(), "被拒的写不能落盘");
}

/// T132.9 ②：开始快照失败（数据目录不可写）→ aios.sandbox.snapshot_failed（phase=begin）。
#[tokio::test]
async fn a_failed_start_snapshot_records_snapshot_failed() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new().await;
    let monitor = monitor::Monitor::open(fixture.data()).expect("监控");
    fixture.router.push_thin_for_title(
        "改一下判重",
        report_sse(1, "call-report", "ready", "改好了", None),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("done"));
    let task = fixture.accept_args(true, write_task_args(), 1).await;
    let snapshot_dir = fixture
        .data()
        .join("tasks")
        .join(task.id.as_str())
        .join("snapshot");
    std::fs::create_dir_all(&snapshot_dir).unwrap();
    std::fs::set_permissions(&snapshot_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(false);
    wait_until("任务报出结果（快照失败不挡开跑）", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().cloned())
            .is_some_and(|report| report.state == ReportState::Ready)
    })
    .await;
    std::fs::set_permissions(&snapshot_dir, std::fs::Permissions::from_mode(0o755)).ok();
    fixture.host.shutdown().await;
    monitor.shutdown();

    let records = monitor_records(fixture.data());
    let failed: Vec<&serde_json::Value> = records
        .iter()
        .filter(|record| record["attributes"]["telemetry.op"] == "aios.sandbox.snapshot_failed")
        .collect();
    assert_eq!(failed.len(), 1, "{records:?}");
    let record = failed[0];
    assert_eq!(record["attributes"]["aios.sandbox.phase"], "begin");
    let store = tasks_store(fixture.data());
    let stored = store.task(&task.id).unwrap().unwrap();
    let attempt = stored.latest_attempt().expect("Attempt");
    let link = store
        .attempt_trace(&task.id, attempt.id)
        .unwrap()
        .expect("Attempt trace");
    assert_eq!(record["attributes"]["trace_id"], link.trace_id);
    assert!(
        record["attributes"]["span_id"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
        "{record}"
    );
    assert_eq!(
        record["attributes"]["parent_span_id"],
        link.dispatch_call_id
            .as_deref()
            .map(monitor::span_id_for_call)
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null)
    );
    assert_eq!(record["attributes"]["aios.task.id"], task.id.as_str());
    assert_eq!(record["body"]["result"], "照实记，不假装有快照", "{record}");
}

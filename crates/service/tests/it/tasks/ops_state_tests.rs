//! ops state：ops state 只读出口：在跑任务、子进程、席位、定时器都在；任务结束不报错。

use super::*;

async fn wait_ops(
    host: &RootHost,
    label: &str,
    mut check: impl FnMut(&serde_json::Value) -> bool,
) -> serde_json::Value {
    for _ in 0..400 {
        let value = host.ops_state().await;
        if check(&value) {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("等 {label} 超时：{:?}", host.ops_state().await);
}

#[tokio::test]
async fn ops_state_lists_running_task_and_child_process_then_empty_after_finish() {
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
    let host = open_host(&server, data.path(), cwd.path()).await;
    let title = "挂一个后台命令";
    let user_text = format!("跑个后台命令，写到 {} 下", cwd.path().display());
    router.push_kind(crate::common::tool_use_sse(
        0,
        "call-accept",
        "task_accept",
        &serde_json::json!({
            "title": title,
            "quote": user_text,
            "requirement": "后台跑 sleep",
            "dod": "有 pid",
            "write_scope": cwd.path().to_string_lossy(),
            "cwd": cwd.path().to_string_lossy()
        })
        .to_string(),
    ));
    router.push_kind(crate::common::text_sse("已派出"));
    router.push_thin_for_title(
        title,
        crate::common::tool_use_sse(
            1,
            "call-bash",
            "bash",
            &serde_json::json!({
                "command": "tail -f /dev/null",
                "description": "前台等待",
                "timeoutMs": 30000
            })
            .to_string(),
        ),
    );
    host.dispatch(Call::Send(send(&host, "kind-1", &user_text)))
        .await
        .expect("发送");
    crate::common::wait_turns(&host, data.path(), 1).await;
    let store = tasks_store(data.path());
    let task = one_task(&store);

    let state = wait_ops(&host, "任务和子进程", |value| {
        !value["tasks"]["processes"]
            .as_array()
            .is_none_or(|processes| processes.is_empty())
    })
    .await;
    assert_eq!(state["root"]["sessionId"], host.info().session_id.unwrap());
    let running = state["tasks"]["runningTasks"].as_array().expect("在跑任务");
    assert_eq!(running[0]["taskId"], task.id.as_str());
    assert_eq!(running[0]["title"], title);
    assert!(running[0]["startedAt"].as_i64().is_some());
    let process = &state["tasks"]["processes"][0];
    assert!(process["pid"].as_u64().is_some_and(|pid| pid > 0));
    assert_eq!(process["command"], "tail -f /dev/null");
    assert!(process["startedAt"].as_u64().is_some());
    assert_eq!(state["tasks"]["seats"]["max"], 3);
    assert!(state["tasks"]["timers"].is_object(), "定时器段在");

    // 停任务：子进程收掉，在跑段为空但不报错。
    host.dispatch(Call::TaskStop(TaskStopRequest {
        task_id: task.id.as_str().to_owned(),
        mode: StopMode::Now,
    }))
    .await
    .expect("停任务");
    crate::common::wait_for("任务结束", &mut || {
        store
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().and_then(|attempt| attempt.ended_at))
            .is_some()
    })
    .await;
    let state = host.ops_state().await;
    assert!(
        state["tasks"]["runningTasks"]
            .as_array()
            .is_none_or(|tasks| tasks.is_empty()),
        "任务结束在跑段为空：{state}"
    );
    host.shutdown().await;
}

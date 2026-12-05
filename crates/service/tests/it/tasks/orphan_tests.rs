//! 任务结束/停下收进程：进程组之外（setsid）的后代也要收掉；收不掉的进交付事实。

use super::*;

fn alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn read_pid(path: &std::path::Path) -> u32 {
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("读 {}：{error}", path.display()))
        .trim()
        .parse()
        .expect("pid")
}

fn tree_command() -> &'static str {
    "python3 -c 'import time; time.sleep(300)' >/dev/null 2>&1 & echo $! > sleep.pid; python3 -c 'import os,time; os.setsid(); time.sleep(300)' >/dev/null 2>&1 & echo $! > setsid.pid; python3 -c 'import time; time.sleep(0.2)'"
}

async fn wait_pids(fixture: &Fixture) -> (u32, u32) {
    let sleep_pid = fixture.cwd.path().join("sleep.pid");
    let setsid_pid = fixture.cwd.path().join("setsid.pid");
    for _ in 0..500 {
        if sleep_pid.exists() && setsid_pid.exists() {
            return (read_pid(&sleep_pid), read_pid(&setsid_pid));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let files: Vec<String> = std::fs::read_dir(fixture.cwd.path())
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    panic!(
        "pid 文件没出来；cwd={:?} 内容={files:?}",
        fixture.cwd.path()
    );
}

async fn delivery_of(fixture: &Fixture, task: &Task) -> Option<service::DeliveryRecord> {
    let response = fixture
        .host
        .dispatch(Call::TaskDelivery(TaskDeliveryRequest {
            task_id: task.id.as_str().to_owned(),
            include_diff: false,
        }))
        .await
        .expect("task-delivery");
    let Response::TaskDelivery(response) = response else {
        panic!("不是 task-delivery");
    };
    response.delivery
}

#[tokio::test]
async fn ending_a_task_reaps_setsid_descendants_and_keeps_them_out_of_the_card() {
    let fixture = Fixture::new_with_actions().await;
    set_bash(&fixture.host, true).await;
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-tree",
            "bash",
            &serde_json::json!({
                "description": "起两个后台后代",
                "command": tree_command(),
                "run_in_background": false,
                "timeoutMs": 20000
            })
            .to_string(),
        ),
    );
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            2,
            "call-report",
            "task_report",
            r#"{"state":"ready","summary":"做完了，后台有个 sleep"}"#,
        ),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("报了"));
    let task = fixture.accept_args(false, write_task_args(), 1).await;
    let (sleep_pid, setsid_pid) = wait_pids(&fixture).await;
    assert!(alive(sleep_pid) && alive(setsid_pid), "两个后代应还在跑");
    wait_until("报告落库", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().cloned())
            .is_some_and(|report| report.state == ReportState::Ready)
    })
    .await;
    wait_until("两个后代都被收掉", || {
        !alive(sleep_pid) && !alive(setsid_pid)
    })
    .await;
    let loaded = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    let report = loaded.latest_report().expect("报告");
    assert!(
        report.leftover_processes.is_empty(),
        "两个都收掉了，交付事实里不该有没收的：{:?}",
        report.leftover_processes
    );
    let delivery = delivery_of(&fixture, &task).await.expect("交付记录");
    assert!(
        delivery.what.leftover_line.is_none(),
        "没有没收的进程就不出这一行：{:?}",
        delivery.what.leftover_line
    );
    assert!(!delivery.text().contains("没收掉的进程"));
}

#[tokio::test]
async fn immediate_stop_reaps_setsid_descendants_of_a_background_job() {
    let fixture = Fixture::new_with_actions().await;
    set_bash(&fixture.host, true).await;
    let command = "python3 -c 'import time; time.sleep(300)' >/dev/null 2>&1 & echo $! > sleep.pid; python3 -c 'import os,time; os.setsid(); time.sleep(300)' >/dev/null 2>&1 & echo $! > setsid.pid; wait";
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-tree",
            "bash",
            &serde_json::json!({
                "description": "后台 job 带两个后代",
                "command": command,
                "run_in_background": true
            })
            .to_string(),
        ),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("转后台了"));
    let task = fixture.accept_args(false, write_task_args(), 1).await;
    let (sleep_pid, setsid_pid) = wait_pids(&fixture).await;
    // 等这一轮真正结束；后台命令还在时宿主保留。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
    loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let response = fixture
            .host
            .dispatch(Call::TaskRead(TaskReadRequest {
                view: None,
                task_id: task.id.as_str().to_owned(),
                before_seq: None,
            }))
            .await
            .expect("task-read");
        let Response::TaskRead(response) = response else {
            panic!("不是 task-read");
        };
        if !response.task.running {
            break;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => panic!("这一轮没结束"),
        }
    }
    let stopped = stop_task(&fixture, &task, StopMode::Now).await;
    assert!(stopped.stopped, "{stopped:?}");
    wait_until("后台 job 的两个后代都被收掉", || {
        !alive(sleep_pid) && !alive(setsid_pid)
    })
    .await;
}

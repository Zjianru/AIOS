//! 任务结束收进程：进程组收不到的 setsid 后代，按跟踪补收；在跑的 job 不误杀。

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;
use tools::{BashTool, JobStatus, OrphanScope, ToolContext};

use crate::common::{run, session_context};

fn extract_job_id(content: &str) -> String {
    let start = content.find("bash-").expect("文本里有 bash-<id>");
    let rest = &content[start..];
    let end = rest
        .find(|character: char| !(character.is_ascii_alphanumeric() || character == '-'))
        .unwrap_or(rest.len());
    rest[..end].to_owned()
}

fn read_pids(path: &Path) -> Vec<u32> {
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(path) {
            let pids: Vec<u32> = text
                .lines()
                .filter_map(|line| line.trim().parse().ok())
                .collect();
            if pids.len() == 2 {
                return pids;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("pid 文件没写出来：{}", path.display());
}

fn alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

async fn start_tree(context: &ToolContext, dir: &Path) -> (String, Vec<u32>) {
    let pid_file = dir.join("pids");
    let command = format!(
        "sleep 300 >/dev/null 2>&1 & echo $! > {file}; python3 -c 'import os,time; os.setsid(); time.sleep(300)' >/dev/null 2>&1 & echo $! >> {file}; sleep 0.2",
        file = pid_file.display()
    );
    let started = run(
        &BashTool::new(),
        json!({
            "description": "task tree",
            "command": command,
            "run_in_background": true
        }),
        context,
    )
    .await;
    assert!(!started.is_error, "{}", started.content);
    (extract_job_id(&started.content), read_pids(&pid_file))
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn settled_job_descendants_are_reaped_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let context = session_context(dir.path(), data.path());
    let (job_id, pids) = start_tree(&context, dir.path()).await;
    let registry = context.session().tasks();
    // 等 job 结算：shell 退出后两个后代都还在。
    let read = registry
        .wait_async(&job_id, Duration::from_secs(5))
        .await
        .unwrap();
    assert!(read.view.status.is_terminal(), "{read:?}");
    assert!(pids.iter().all(|pid| alive(*pid)), "后代应还在跑");

    let sweep = registry.reap_orphans(OrphanScope::Settled);
    assert!(sweep.leftovers.is_empty(), "{sweep:?}");
    assert_eq!(sweep.killed.len(), 2, "{sweep:?}");
    for pid in &pids {
        assert!(
            sweep.killed.iter().any(|process| process.pid == *pid),
            "应杀掉 {pid}：{sweep:?}"
        );
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while pids.iter().any(|pid| alive(*pid)) {
        assert!(Instant::now() < deadline, "后代还活着：{pids:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn settled_scope_reaps_its_tree_while_a_retained_job_survives() {
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let context = session_context(dir.path(), data.path());
    let registry = context.session().tasks();
    // 已结算的 job：shell 起一个 sleep 后代就退出。
    let settled_pid_file = dir.path().join("settled-child.pid");
    let settled_command = format!(
        "sleep 300 >/dev/null 2>&1 & echo $! > {file}",
        file = settled_pid_file.display()
    );
    let started = run(
        &BashTool::new(),
        json!({
            "description": "settled tree",
            "command": settled_command,
            "run_in_background": true
        }),
        &context,
    )
    .await;
    assert!(!started.is_error, "{}", started.content);
    let settled_job = extract_job_id(&started.content);
    let read = registry
        .wait_async(&settled_job, Duration::from_secs(5))
        .await
        .unwrap();
    assert!(read.view.status.is_terminal(), "{read:?}");

    // 保留中的 job：还在跑，带一个 setsid 后代。
    let running_pid_file = dir.path().join("running-child.pid");
    let running_command = format!(
        "python3 -c 'import os,time; os.setsid(); time.sleep(300)' >/dev/null 2>&1 & echo $! > {file}; wait",
        file = running_pid_file.display()
    );
    let started = run(
        &BashTool::new(),
        json!({
            "description": "retained tree",
            "command": running_command,
            "run_in_background": true
        }),
        &context,
    )
    .await;
    assert!(!started.is_error, "{}", started.content);
    let retained_job = extract_job_id(&started.content);

    let mut settled_pid = 0;
    let mut running_pid = 0;
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(&settled_pid_file)
            && let Ok(pid) = text.trim().parse()
        {
            settled_pid = pid;
        }
        if let Ok(text) = std::fs::read_to_string(&running_pid_file)
            && let Ok(pid) = text.trim().parse()
        {
            running_pid = pid;
        }
        if settled_pid != 0 && running_pid != 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(settled_pid != 0 && running_pid != 0, "两个后代都要写 pid");

    let sweep = registry.reap_orphans(OrphanScope::Settled);
    assert!(sweep.leftovers.is_empty(), "{sweep:?}");
    assert!(
        sweep
            .killed
            .iter()
            .any(|process| process.pid == settled_pid),
        "已结算 job 的后代应被收掉：{sweep:?}"
    );
    assert!(alive(running_pid), "保留中的 job 的后代被误杀");
    assert!(
        registry
            .output(&retained_job)
            .is_ok_and(|read| read.view.status == JobStatus::Running),
        "保留中的 job 应还在跑"
    );

    let _ = registry.reap_orphans(OrphanScope::All);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn settled_scope_leaves_a_running_job_alone_and_all_scope_reaps_it() {
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let context = session_context(dir.path(), data.path());
    let registry = context.session().tasks();
    let pid_file = dir.path().join("child-pid");
    let command = format!(
        "sleep 300 >/dev/null 2>&1 & echo $! > {file}; wait",
        file = pid_file.display()
    );
    let started = run(
        &BashTool::new(),
        json!({
            "description": "running tree",
            "command": command,
            "run_in_background": true
        }),
        &context,
    )
    .await;
    assert!(!started.is_error, "{}", started.content);
    let job_id = extract_job_id(&started.content);
    let mut child_pid = 0;
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(&pid_file)
            && let Ok(pid) = text.trim().parse()
        {
            child_pid = pid;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(child_pid != 0, "子进程 pid 没写出来");
    let mut unrelated = std::process::Command::new("sleep")
        .arg("300")
        .spawn()
        .expect("起无关进程");

    let sweep = registry.reap_orphans(OrphanScope::Settled);
    assert!(sweep.is_empty(), "在跑的 job 不该被收：{sweep:?}");
    assert!(alive(child_pid), "在跑 job 的子进程不该被杀");
    assert!(
        registry
            .output(&job_id)
            .is_ok_and(|read| read.view.status == JobStatus::Running),
        "job 应还在跑"
    );

    let sweep = registry.reap_orphans(OrphanScope::All);
    assert!(sweep.leftovers.is_empty(), "{sweep:?}");
    assert!(
        sweep.killed.iter().any(|process| process.pid == child_pid),
        "All 范围应杀掉子进程：{sweep:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while alive(child_pid) {
        assert!(Instant::now() < deadline, "子进程还活着");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        unrelated.try_wait().unwrap().is_none(),
        "任务外面的进程被误杀"
    );
    unrelated.kill().unwrap();
    unrelated.wait().unwrap();
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn reaping_one_session_does_not_touch_another_sessions_job() {
    let dir_a = tempfile::tempdir().unwrap();
    let data_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let data_b = tempfile::tempdir().unwrap();
    let context_a = session_context(dir_a.path(), data_a.path());
    let context_b = crate::common::session_context_with_id(dir_b.path(), data_b.path(), "sess-2");
    let pid_file_a = dir_a.path().join("child.pid");
    let command_a = format!(
        "python3 -c 'import time; time.sleep(300)' >/dev/null 2>&1 & echo $! > {file}",
        file = pid_file_a.display()
    );
    let started_a = run(
        &BashTool::new(),
        json!({
            "description": "session a tree",
            "command": command_a,
            "run_in_background": true
        }),
        &context_a,
    )
    .await;
    assert!(!started_a.is_error, "{}", started_a.content);
    let pid_file_b = dir_b.path().join("child.pid");
    let command_b = format!(
        "python3 -c 'import time; time.sleep(300)' >/dev/null 2>&1 & echo $! > {file}; wait",
        file = pid_file_b.display()
    );
    let started_b = run(
        &BashTool::new(),
        json!({
            "description": "session b tree",
            "command": command_b,
            "run_in_background": true
        }),
        &context_b,
    )
    .await;
    assert!(!started_b.is_error, "{}", started_b.content);

    let mut child_a = 0;
    let mut child_b = 0;
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(&pid_file_a)
            && let Ok(pid) = text.trim().parse()
        {
            child_a = pid;
        }
        if let Ok(text) = std::fs::read_to_string(&pid_file_b)
            && let Ok(pid) = text.trim().parse()
        {
            child_b = pid;
        }
        if child_a != 0 && child_b != 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(child_a != 0 && child_b != 0, "两个会话的子进程都要写 pid");

    let sweep = context_a.session().tasks().reap_orphans(OrphanScope::All);
    assert!(sweep.leftovers.is_empty(), "{sweep:?}");
    assert!(
        sweep.killed.iter().any(|process| process.pid == child_a),
        "本会话的后代应被收掉：{sweep:?}"
    );
    assert!(
        alive(child_b),
        "另一个会话的任务进程被误杀（pid {child_b}）"
    );
    // 收掉另一个会话，别把 300 秒的进程留到测试进程退出。
    let _ = context_b.session().tasks().reap_orphans(OrphanScope::All);
}

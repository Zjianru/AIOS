//! 交互 CLI 的 Ctrl-C：停原轮和它名下的命令，回执绑原轮，输入循环在结算期间照常。

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::common::aios_dev;

const BASE_TIME: u64 = 1_795_200_000_000;

fn text_message(seq: u64, text: &str, chunks: usize) -> String {
    let pieces: Vec<Value> = (0..chunks)
        .map(|_| Value::String(text.to_owned()))
        .collect();
    let mut stream = vec![json!({
        "type": "chunk",
        "time": BASE_TIME + seq,
        "chunk": {"type": "block-start", "index": 0, "blockType": "text"}
    })];
    stream.push(json!({
        "type": "text-chunks",
        "time0": BASE_TIME + seq,
        "index": 0,
        "dt": [],
        "texts": pieces
    }));
    stream.push(json!({
        "type": "chunk",
        "time": BASE_TIME + seq,
        "chunk": {"type": "block-end", "index": 0, "block": {"type": "text", "text": text.repeat(chunks)}}
    }));
    stream.push(json!({
        "type": "chunk",
        "time": BASE_TIME + seq,
        "chunk": {"type": "usage", "usage": {"inputTokens": 10, "outputTokens": 3}}
    }));
    stream.push(json!({
        "type": "chunk",
        "time": BASE_TIME + seq,
        "chunk": {"type": "finish", "reason": {"kind": "stop"}}
    }));
    json!({
        "type": "assistant/message",
        "seq": seq,
        "time": BASE_TIME + seq,
        "data": {
            "turn": 1,
            "step": seq,
            "usage": {"inputTokens": 10, "outputTokens": 3},
            "message": {
                "id": format!("msg-text-{seq}"),
                "role": "assistant",
                "source": {"kind": "model", "provider": "deepseek", "model": "deepseek-flash"},
                "content": [{"type": "text", "text": text.repeat(chunks)}]
            },
            "stream": stream
        }
    })
    .to_string()
}

fn background_command_message(seq: u64, command: &str) -> String {
    let args = json!({
        "description": "等停止信号",
        "command": command,
        "run_in_background": true
    })
    .to_string();
    let stream = vec![
        json!({
            "type": "chunk",
            "time": BASE_TIME + seq,
            "chunk": {"type": "block-start", "index": 0, "blockType": "tool-call"}
        }),
        json!({
            "type": "tool-call-chunks",
            "time0": BASE_TIME + seq,
            "index": 0,
            "dt": [],
            "id": "call-cli-bg",
            "name": "bash",
            "args": [args]
        }),
        json!({
            "type": "chunk",
            "time": BASE_TIME + seq,
            "chunk": {
                "type": "block-end",
                "index": 0,
                "block": {"type": "tool-call", "id": "call-cli-bg", "name": "bash", "arguments": args}
            }
        }),
        json!({
            "type": "chunk",
            "time": BASE_TIME + seq,
            "chunk": {"type": "usage", "usage": {"inputTokens": 10, "outputTokens": 2}}
        }),
        json!({
            "type": "chunk",
            "time": BASE_TIME + seq,
            "chunk": {"type": "finish", "reason": {"kind": "tool-calls"}}
        }),
    ];
    json!({
        "type": "assistant/message",
        "seq": seq,
        "time": BASE_TIME + seq,
        "data": {
            "turn": 1,
            "step": 1,
            "usage": {"inputTokens": 10, "outputTokens": 2},
            "message": {
                "id": format!("msg-tool-{seq}"),
                "role": "assistant",
                "source": {"kind": "model", "provider": "deepseek", "model": "deepseek-flash"},
                "content": [{"type": "tool-call", "id": "call-cli-bg", "name": "bash", "arguments": args}]
            },
            "stream": stream
        }
    })
    .to_string()
}

fn pgid_alive(pid: i32) -> bool {
    Command::new("/bin/kill")
        .args(["-0", &format!("-{pid}")])
        .status()
        .is_ok_and(|status| status.success())
}

fn kill_group(pid: i32) {
    drop(
        Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .status(),
    );
}

fn make_fifo(path: &Path) {
    let status = Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("起 mkfifo");
    assert!(status.success(), "mkfifo 应成功：{status:?}");
}

/// 外部命令把 pid 写进 FIFO：读到数据是启动完成的信号，不按间隔查文件。
async fn read_fifo_pid(path: &Path) -> i32 {
    let path = path.to_path_buf();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut raw = String::new();
        let opened = std::fs::File::open(&path)
            .and_then(|mut file| std::io::Read::read_to_string(&mut file, &mut raw));
        let pid = match opened {
            Ok(_) => raw.trim().parse::<i32>().ok(),
            Err(_) => None,
        };
        tx.send(pid).unwrap_or(());
    });
    tokio::time::timeout(Duration::from_secs(30), rx)
        .await
        .expect("等不到命令 pid：FIFO 没有写入")
        .expect("FIFO 读取线程消失")
        .filter(|pid| *pid > 0)
        .expect("命令 pid 读不出来")
}

/// 失败出口也收掉 CLI 与它起的命令进程组，不让失败测试留下进程。
struct ChatGuard {
    child: Option<Child>,
    child_pid: Option<u32>,
    tail: Option<Child>,
    job_pgid: Option<i32>,
}

impl Drop for ChatGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.job_pgid {
            kill_group(pid);
        }
        if let Some(tail) = &mut self.tail {
            drop(tail.kill());
        }
        if let Some(pid) = self.child_pid {
            drop(
                Command::new("/bin/kill")
                    .args(["-KILL", &pid.to_string()])
                    .status(),
            );
        }
        if let Some(child) = &mut self.child {
            drop(child.kill());
        }
    }
}

/// 等一条输出行；行到达或 EOF 是完成信号，超时才算失败。
fn next_line(rx: &Receiver<String>, deadline: Instant, label: &str) -> String {
    let remaining = deadline.saturating_duration_since(Instant::now());
    tokio::task::block_in_place(|| rx.recv_timeout(remaining)).unwrap_or_else(|error| match error {
        RecvTimeoutError::Timeout => panic!("等不到：{label}"),
        RecvTimeoutError::Disconnected => panic!("行流已结束，等不到：{label}"),
    })
}

fn wait_output(rx: &Receiver<String>, output: &mut String, needle: &str, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !output.contains(needle) {
        let line = next_line(rx, deadline, label);
        output.push_str(&line);
        output.push('\n');
    }
}

/// 等日志行流里出现满足条件的会话事件；事件行到达就是完成信号。
fn wait_tail_event(rx: &Receiver<String>, mut found: impl FnMut(&Value) -> bool, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let line = next_line(rx, deadline, label);
        if serde_json::from_str::<Value>(&line).is_ok_and(|event| found(&event)) {
            return;
        }
    }
}

/// 等到 stdout/stderr 都到 EOF（子进程关流）；不按间隔试退没退。
fn wait_eof(rx: &Receiver<String>, output: &mut String, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match tokio::task::block_in_place(|| rx.recv_timeout(remaining)) {
            Ok(line) => {
                output.push_str(&line);
                output.push('\n');
            }
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => panic!("等不到 {label} EOF"),
        }
    }
}

fn session_log(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_settles_the_bound_turn_while_the_input_loop_keeps_reading() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let identity = dir.path().join("identity.txt");
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let pid_fifo = cwd.join("cli-stop-pid.fifo");
    let release_fifo = cwd.join("cli-stop-release.fifo");
    make_fifo(&pid_fifo);
    make_fifo(&release_fifo);
    let command = format!(
        "echo $$ > '{}'; trap 'read -r _ < \"{}\"; echo stopped > cli-stop-done; exit 0' TERM; while :; do :; done",
        pid_fifo.display(),
        release_fifo.display()
    );
    std::fs::write(
        dir.path().join("turn1.jsonl"),
        format!(
            "{}\n{}\n",
            background_command_message(1, &command),
            // 第二步一直流：Ctrl-C 来时这一轮确实在途。
            text_message(2, "还在慢慢说。", 40)
        ),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("turn2.jsonl"),
        format!("{}\n", text_message(1, "接着做完了。", 1)),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("routes.json"),
        serde_json::to_string(&json!({
            "routes": [
                {"contains": "结算中输入的", "file": "turn2.jsonl", "paceMs": 10},
                {"contains": "第一条", "file": "turn1.jsonl", "paceMs": 50}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let script =
        replay::ReplayScript::from_routes_file(&dir.path().join("routes.json")).expect("回放脚本");
    let replay_server = replay::start_replay_server(script).await.expect("起回放");

    credentials::Keyring::open(&data_dir, Some(&identity))
        .expect("keyring")
        .save_connection(credentials::NewConnection {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: replay_server.url(),
            api_key: "test-key".to_owned(),
            ..Default::default()
        })
        .expect("save connection");

    let home = tempfile::tempdir().expect("home");
    let mut child = Command::new(aios_dev())
        .env("HOME", home.path())
        .args([
            "chat",
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--identity",
            identity.to_str().unwrap(),
            "--cwd",
            cwd.to_str().unwrap(),
        ])
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env_remove("all_proxy")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("起 aios-dev chat");
    let cli_pid = child.id();
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let stderr = child.stderr.take().expect("stderr");
    let (line_tx, line_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if line_tx.send(line).is_err() {
                return;
            }
        }
    });
    let (err_tx, err_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            if err_tx.send(line).is_err() {
                return;
            }
        }
    });
    let mut guard = ChatGuard {
        child: Some(child),
        child_pid: Some(cli_pid),
        tail: None,
        job_pgid: None,
    };
    let mut output = String::new();
    let mut errors = String::new();

    // CLI 打出 log 行才拿得到会话日志；之后用 tail 的行流等 splice，不做日志轮询。
    let mut log_path: Option<std::path::PathBuf> = None;
    let deadline = Instant::now() + Duration::from_secs(20);
    while log_path.is_none() {
        let line = next_line(&line_rx, deadline, "CLI 打出会话日志路径");
        output.push_str(&line);
        output.push('\n');
        if let Some(path) = line.strip_prefix("log: ") {
            log_path = Some(std::path::PathBuf::from(path));
        }
    }
    let log_path = log_path.expect("日志路径");
    let mut tail = Command::new("tail")
        .args(["-f", "-n", "0"])
        .arg(&log_path)
        .stdout(Stdio::piped())
        .spawn()
        .expect("跟日志");
    let tail_stdout = tail.stdout.take().expect("tail stdout");
    let (tail_tx, tail_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(tail_stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tail_tx.send(line).is_err() {
                return;
            }
        }
    });
    guard.tail = Some(tail);

    stdin.write_all("第一条\n".as_bytes()).expect("输入第一句");
    stdin.flush().expect("flush");
    let pid = read_fifo_pid(&pid_fifo).await;
    guard.job_pgid = Some(pid);
    assert!(pgid_alive(pid), "后台命令起来后才按 Ctrl-C");

    // 真 Ctrl-C（SIGINT）；结算在后台进行，输入循环继续。
    Command::new("/bin/kill")
        .args(["-INT", &cli_pid.to_string()])
        .status()
        .expect("kill -INT");
    // Ctrl-C 分支在 request_turn_stop 返回后打一个换行；等到这行再写，
    // 输入一定是在清完队列之后进来的，不会被这次停止清掉。
    let line = next_line(&line_rx, deadline, "Ctrl-C 分支的换行");
    output.push_str(&line);
    output.push('\n');
    stdin
        .write_all("结算中输入的\n".as_bytes())
        .expect("结算期间输入");
    stdin.flush().expect("flush");

    // 输入在结算还没结束时就进了队列：命令的 TERM 收尾还在等释放 FIFO。
    wait_output(
        &tail_rx,
        &mut output,
        "结算中输入的",
        "结算期间的输入已进队列",
    );
    assert!(
        pgid_alive(pid),
        "输入被接受时命令仍在收尾，证明输入循环没有被有界等待卡住"
    );

    // 放行命令的 TERM 收尾；之后才是正式回执。
    let release = release_fifo.clone();
    tokio::task::spawn_blocking(move || {
        std::fs::OpenOptions::new()
            .write(true)
            .open(&release)
            .and_then(|mut file| file.write_all(b"release\n"))
    })
    .await
    .expect("释放线程")
    .expect("放行命令收尾");

    wait_output(&line_rx, &mut output, "已停下这一轮", "CLI 打出按轮回执");
    assert!(!pgid_alive(pid), "回执到达时命令进程组已经退出");
    wait_output(&line_rx, &mut output, "接着做完了", "下一轮回答出现");
    // 第二轮的 turn/end 落账后只读一次日志，不按时间碰运气。
    wait_tail_event(
        &tail_rx,
        |event| event["type"] == "turn/end" && event["data"]["turn"] == 2,
        "第二轮结束落账",
    );

    let events = session_log(&log_path);
    assert!(
        events.iter().any(|event| {
            event["type"] == "turn/end"
                && event["data"]["turn"] == 1
                && event["data"]["reason"]["kind"] == "aborted"
        }),
        "第一轮以用户取消收尾：{}",
        serde_json::to_string(&events).unwrap_or_default()
    );
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "turn/end" && event["data"]["turn"] == 2),
        "结算期间输入的下一句开了第二轮"
    );

    stdin.write_all("/exit\n".as_bytes()).expect("退出");
    stdin.flush().expect("flush");
    // 关掉输入管，Ctrl-D 也和 /exit 一样走收尾。
    drop(stdin);
    wait_eof(&line_rx, &mut output, "stdout");
    wait_eof(&err_rx, &mut errors, "stderr");
    let mut child = guard.child.take().expect("CLI 子进程");
    let status = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || child.wait()),
    )
    .await
    .unwrap_or_else(|_| panic!("CLI 没有退出；stdout={output}\nstderr={errors}"))
    .expect("wait 线程")
    .expect("wait");
    guard.child_pid = None;
    assert!(
        status.success(),
        "CLI 正常退出：{status:?}；stderr={errors}"
    );
    replay_server.shutdown();
}

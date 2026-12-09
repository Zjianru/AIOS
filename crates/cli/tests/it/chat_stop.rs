//! 交互 CLI 的 Ctrl-C：停原轮和它名下的命令，回执绑原轮，输入循环在结算期间照常。

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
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
    Command::new("kill")
        .args(["-0", &format!("-{pid}")])
        .status()
        .is_ok_and(|status| status.success())
}

fn wait_until(label: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if check() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("等不到：{label}");
}

fn session_log(path: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

fn log_has(events: &[Value], needle: &str) -> bool {
    events
        .iter()
        .any(|event| serde_json::to_string(event).is_ok_and(|text| text.contains(needle)))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_settles_the_bound_turn_while_the_input_loop_keeps_reading() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let identity = dir.path().join("identity.txt");
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let command = "echo $$ > cli-stop-pid; trap 'sleep 2; echo stopped > cli-stop-done; exit 0' TERM; while :; do :; done";
    std::fs::write(
        dir.path().join("turn1.jsonl"),
        format!(
            "{}\n{}\n",
            background_command_message(1, command),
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
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let stderr = child.stderr.take().expect("stderr");
    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if line_tx.send(line).is_err() {
                return;
            }
        }
    });
    let (err_tx, err_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            if err_tx.send(line).is_err() {
                return;
            }
        }
    });
    let mut output = String::new();
    let mut log_path: Option<std::path::PathBuf> = None;
    wait_until("CLI 打出会话日志路径", || {
        while let Ok(line) = line_rx.recv_timeout(Duration::from_millis(50)) {
            output.push_str(&line);
            output.push('\n');
            if let Some(path) = line.strip_prefix("log: ") {
                log_path = Some(std::path::PathBuf::from(path));
            }
        }
        log_path.is_some()
    });
    let log_path = log_path.expect("日志路径");

    stdin.write_all("第一条\n".as_bytes()).expect("输入第一句");
    stdin.flush().expect("flush");
    let pid_path = cwd.join("cli-stop-pid");
    wait_until("后台命令写出 pid", || {
        std::fs::read_to_string(&pid_path)
            .ok()
            .and_then(|raw| raw.trim().parse::<i32>().ok())
            .is_some_and(|pid| pid > 0)
    });
    let pid: i32 = std::fs::read_to_string(&pid_path)
        .unwrap()
        .trim()
        .parse()
        .expect("pid");
    assert!(pgid_alive(pid), "后台命令起来后才按 Ctrl-C");

    // 真 Ctrl-C（SIGINT）；结算在后台进行，输入循环继续。
    Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill -INT");
    stdin
        .write_all("结算中输入的\n".as_bytes())
        .expect("结算期间输入");
    stdin.flush().expect("flush");

    // 输入在结算还没结束时就进了队列（命令的 TERM 收尾还要 2 秒）。
    wait_until("结算期间的输入已进队列", || {
        log_has(&session_log(&log_path), "结算中输入的")
    });
    assert!(
        pgid_alive(pid),
        "输入被接受时命令仍在收尾，证明输入循环没有被有界等待卡住"
    );

    wait_until("CLI 打出按轮回执", || {
        while let Ok(line) = line_rx.recv_timeout(Duration::from_millis(50)) {
            output.push_str(&line);
            output.push('\n');
        }
        output.contains("已停下这一轮")
    });
    wait_until("命令进程组退出", || !pgid_alive(pid));

    // 结算期间输入的下一句被当成新的用户轮，接着做完。
    wait_until("下一轮回答出现", || {
        while let Ok(line) = line_rx.recv_timeout(Duration::from_millis(50)) {
            output.push_str(&line);
            output.push('\n');
        }
        output.contains("接着做完了")
    });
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
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break status;
        }
        if Instant::now() >= deadline {
            drop(child.kill());
            let errors: Vec<String> = err_rx.try_iter().collect();
            panic!("CLI 没有退出；stdout={output}\nstderr={errors:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "CLI 正常退出：{status:?}");
    replay_server.shutdown();
}

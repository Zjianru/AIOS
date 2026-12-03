use std::path::Path;

use tasks::{
    AttemptEnd, AttemptTrigger, ConversationId, GateCandidate, GateCheckOutcome, GateCommand,
    GateConclusion, LeftoverProcess, ModelChoice, NewGraph, NewReport, NewSubtask, NewTask,
    ReportOrigin, ReportState, Store, Task, TaskPolicy,
};
use tempfile::TempDir;

use super::delivery_for;

const T0: i64 = 1_700_000_000_000;

fn open() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("tasks.sqlite")).unwrap();
    (dir, store)
}

fn draft(cwd: &Path, title: &str) -> NewTask {
    NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: title.to_owned(),
        requirement: "把事做完".to_owned(),
        dod: "有结果".to_owned(),
        cwd: cwd.to_path_buf(),
        conversation: ConversationId::new("kind-delivery"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools: vec!["read".to_owned()],
        flow: None,
    }
}

fn graph(cwd: &Path, write: bool) -> NewGraph {
    NewGraph {
        root: draft(cwd, "总任务"),
        subtasks: vec![
            NewSubtask {
                task: draft(cwd, "被把关"),
                policy: TaskPolicy {
                    write_scope: write.then(|| "a.txt".to_owned()),
                    worktree: false,
                    bash: write,
                },
                after: Vec::new(),
                milestone: false,
                program_gate: Vec::new(),
            },
            NewSubtask {
                task: draft(cwd, "第二项"),
                policy: TaskPolicy::default(),
                after: Vec::new(),
                milestone: false,
                program_gate: Vec::new(),
            },
        ],
    }
}

fn first_child(store: &Store, cwd: &Path, write: bool) -> Task {
    let root = store.create_graph(graph(cwd, write), T0).unwrap();
    store.children(&root.id).unwrap()[0].clone()
}

fn record(
    store: &Store,
    task: &Task,
    state: ReportState,
    origin: ReportOrigin,
    summary: &str,
    at: i64,
) -> tasks::ReportId {
    let attempt = store.begin_attempt(&task.id, at).unwrap();
    store
        .record_report(
            &task.id,
            attempt,
            NewReport {
                state,
                origin,
                summary: summary.to_owned(),
                question: None,
                outside: Vec::new(),
            },
            at + 1,
        )
        .unwrap();
    store
        .end_attempt(&task.id, attempt, at + 1, AttemptEnd::Reported)
        .ok();
    store
        .task(&task.id)
        .unwrap()
        .unwrap()
        .latest_report()
        .unwrap()
        .id
        .clone()
}

fn gate_graph(store: &Store, cwd: &Path, program: bool) -> (Task, Task) {
    let mut gate = NewSubtask {
        task: draft(cwd, "核查门"),
        policy: TaskPolicy::default(),
        after: vec![0],
        milestone: true,
        program_gate: Vec::new(),
    };
    if program {
        gate.program_gate = vec![GateCommand {
            command: "true".to_owned(),
            timeout_ms: None,
        }];
    }
    let graph = NewGraph {
        root: draft(cwd, "总任务"),
        subtasks: vec![
            NewSubtask {
                task: draft(cwd, "被把关"),
                policy: TaskPolicy {
                    write_scope: Some("a.txt".to_owned()),
                    worktree: false,
                    bash: false,
                },
                after: Vec::new(),
                milestone: false,
                program_gate: Vec::new(),
            },
            gate,
        ],
    };
    let root = store.create_graph(graph, T0).unwrap();
    store.confirm_graph(&root.id, T0 + 1).unwrap();
    let children = store.children(&root.id).unwrap();
    (children[0].clone(), children[1].clone())
}

#[test]
fn no_gate_no_accept_records_unproven_then_accepts() {
    let (dir, store) = open();
    let task = first_child(&store, dir.path(), false);
    let report = record(
        &store,
        &task,
        ReportState::Ready,
        ReportOrigin::Agent,
        "查完了",
        T0 + 2,
    );
    let task = store.task(&task.id).unwrap().unwrap();
    let record = delivery_for(dir.path(), &task, None).expect("有 ready 就有记录");
    assert_eq!(record.attempt, 1);
    assert_eq!(record.word.text, "等你接受");
    assert!(record.basis.verdict.text.contains("未证明：没安排门任务"));
    assert_eq!(record.what.changed, None);
    assert!(record.missing[0].text.contains("没有记录到没验证"));
    store.accept(&task.id, &report, T0 + 5).unwrap();
    let task = store.task(&task.id).unwrap().unwrap();
    let record = delivery_for(dir.path(), &task, None).expect("接受后仍有记录");
    assert_eq!(record.word.text, "你接受了");
    assert!(
        record
            .basis
            .verdict
            .text
            .contains("没安排门任务：你接受了这一份")
    );
    assert!(record.accepted.state.text.contains("你接受了"));
}

#[test]
fn user_gate_unjudged_and_judged_are_separate_lines() {
    let (dir, store) = open();
    let (guarded, gate) = gate_graph(&store, dir.path(), false);
    let report = record(
        &store,
        &guarded,
        ReportState::Ready,
        ReportOrigin::Agent,
        "交了",
        T0 + 2,
    );
    let gate = store.task(&gate.id).unwrap().unwrap();
    let handoff = gate.needs[0].handoff.clone().unwrap();
    let attempt = store
        .begin_attempt_with(
            &gate.id,
            T0 + 3,
            AttemptTrigger::GateRecheck {
                candidate: GateCandidate {
                    report_id: handoff.report_id.clone(),
                    requirement_version: handoff.requirement_version,
                },
            },
            vec![handoff],
        )
        .unwrap();
    let gate_report = store
        .record_report(
            &gate.id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "我看过了".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            T0 + 4,
        )
        .unwrap();
    let gate = store.task(&gate.id).unwrap().unwrap();
    let guarded = store.task(&guarded.id).unwrap().unwrap();
    let record = delivery_for(dir.path(), &guarded, Some(&gate)).expect("有记录");
    assert!(record.basis.verdict.text.contains("还没判这一份"));
    assert!(record.basis.record.text.contains("我看过了"));
    assert_eq!(record.word.text, "检查未证明");

    store
        .judge_gate(
            &gate.id,
            &gate_report,
            GateConclusion::NeedsFix,
            Some("这里不对".to_owned()),
            T0 + 5,
        )
        .unwrap();
    let guarded = store.task(&guarded.id).unwrap().unwrap();
    let gate = store.task(&gate.id).unwrap().unwrap();
    let record = delivery_for(dir.path(), &guarded, Some(&gate)).expect("判决后有记录");
    assert!(record.basis.verdict.text.contains("你判了需修正"));
    assert_eq!(record.basis.note.as_deref(), Some("这里不对"));
    assert_eq!(record.word.text, "检查未证明");
    assert_eq!(
        record.basis.record.text,
        "没有程序记录。核查是门任务的 ThinAgent 做的，它报的：我看过了"
    );
    assert_eq!(record.attempt, 1);
    assert_ne!(record.attempt, 0);
    assert_eq!(record.word.text, "检查未证明");
    let _ = report;
}

fn gate_check(
    index: usize,
    command: &str,
    exit: Option<i32>,
    outcome: GateCheckOutcome,
    ms: u64,
) -> tasks::GateCheck {
    tasks::GateCheck {
        index,
        kind: None,
        text: None,
        passed: None,
        command: command.to_owned(),
        exit_code: exit,
        outcome,
        duration_ms: ms,
        tail: String::new(),
        spill: None,
    }
}

fn program_gate_with(
    store: &Store,
    cwd: &Path,
    checks: Vec<tasks::GateCheck>,
    conclusion: GateConclusion,
    summary: &str,
) -> (Task, Task) {
    let (guarded, gate) = gate_graph(store, cwd, true);
    let _ = record(
        store,
        &guarded,
        ReportState::Ready,
        ReportOrigin::Agent,
        "交了",
        T0 + 2,
    );
    let gate = store.task(&gate.id).unwrap().unwrap();
    let handoff = gate.needs[0].handoff.clone().unwrap();
    let attempt = store
        .begin_attempt_with(
            &gate.id,
            T0 + 3,
            AttemptTrigger::GateRecheck {
                candidate: GateCandidate {
                    report_id: handoff.report_id.clone(),
                    requirement_version: handoff.requirement_version,
                },
            },
            vec![handoff],
        )
        .unwrap();
    store
        .record_program_gate_result(
            &gate.id,
            attempt,
            summary.to_owned(),
            checks,
            conclusion,
            T0 + 4,
        )
        .unwrap();
    let guarded = store.task(&guarded.id).unwrap().unwrap();
    let gate = store.task(&gate.id).unwrap().unwrap();
    (guarded, gate)
}

#[test]
fn program_gate_pass_checks_and_stale_command_version() {
    let (dir, store) = open();
    let (guarded, gate) = program_gate_with(
        &store,
        dir.path(),
        vec![gate_check(0, "true", Some(0), GateCheckOutcome::Ran, 12)],
        GateConclusion::Pass,
        "程序门通过：1 条命令全部退出码 0",
    );
    let record = delivery_for(dir.path(), &guarded, Some(&gate)).expect("有记录");
    assert_eq!(record.word.text, "等你接受");
    assert!(record.basis.verdict.text.contains("程序判了通过"));
    assert!(record.basis.record.text.contains("1 条里跑了 1 条"));
    assert_eq!(record.basis.checks.unwrap().checks.len(), 1);

    store
        .update_gate_commands(
            &gate.id,
            vec![GateCommand {
                command: "false".to_owned(),
                timeout_ms: None,
            }],
            T0 + 5,
        )
        .unwrap();
    let gate = store.task(&gate.id).unwrap().unwrap();
    let record = delivery_for(dir.path(), &guarded, Some(&gate)).expect("改命令后仍有记录");
    assert!(
        record.basis.verdict.text.contains("不再算数"),
        "{}",
        record.basis.verdict.text
    );
    assert_eq!(record.word.text, "检查未证明");
    assert!(
        record
            .accepted
            .state
            .text
            .contains("程序门判通过以后才能接受")
    );
}

#[test]
fn program_gate_undetermined_reason_and_skipped_commands() {
    let (dir, store) = open();
    let (guarded, gate) = program_gate_with(
        &store,
        dir.path(),
        vec![
            gate_check(0, "sleep 5", None, GateCheckOutcome::TimedOut, 1200),
            gate_check(1, "true", None, GateCheckOutcome::Skipped, 0),
        ],
        GateConclusion::Undetermined,
        "程序门未确定：超时：sleep 5（5 秒）",
    );
    let record = delivery_for(dir.path(), &guarded, Some(&gate)).expect("有记录");
    assert_eq!(record.word.text, "检查未证明");
    assert!(record.basis.verdict.text.contains("未确定"));
    assert!(record.basis.verdict.text.contains("不算通过，也不算有错"));
    assert!(
        record
            .missing
            .iter()
            .any(|line| line.text.contains("超时：sleep 5"))
    );
    assert!(
        record
            .missing
            .iter()
            .any(|line| line.text.contains("没跑的：true"))
    );
    assert!(record.basis.record.text.contains("2 条里跑了 1 条"));
}

#[test]
fn second_ready_moves_first_to_history_and_requirement_versions_are_listed() {
    let (dir, store) = open();
    let task = first_child(&store, dir.path(), true);
    let first = record(
        &store,
        &task,
        ReportState::Ready,
        ReportOrigin::Agent,
        "第一份",
        T0 + 2,
    );
    store.accept(&task.id, &first, T0 + 3).unwrap();
    let task = store.task(&task.id).unwrap().unwrap();
    let old = delivery_for(dir.path(), &task, None).expect("第一份记录");
    assert_eq!(old.attempt, 1);
    assert_eq!(old.word.text, "你接受了");

    store
        .update_requirement(&task.id, "第二版要求", None, T0 + 4)
        .unwrap();
    let second = record(
        &store,
        &task,
        ReportState::Ready,
        ReportOrigin::Agent,
        "第二份",
        T0 + 5,
    );
    let task = store.task(&task.id).unwrap().unwrap();
    let record = delivery_for(dir.path(), &task, None).expect("第二份记录");
    assert_eq!(record.attempt, 2);
    assert_eq!(record.version, 2);
    assert_eq!(record.history.len(), 1);
    assert_eq!(record.history[0].attempt, 1);
    assert!(record.history[0].accepted);
    assert!(record.history[0].word.contains("你接受过"));
    assert!(record.accepted.state.text.contains("接受过的是第 1 次结果"));
    assert!(
        record.accepted.revisions.as_ref().unwrap()[0]
            .text
            .contains("第 2 版 · 改了要求")
    );
    let _ = second;
}

#[test]
fn blocked_after_anchor_and_write_task_changed_list_are_facts() {
    let (dir, store) = open();
    let task = first_child(&store, dir.path(), true);
    record(
        &store,
        &task,
        ReportState::Ready,
        ReportOrigin::Agent,
        "第一份",
        T0 + 2,
    );
    record(
        &store,
        &task,
        ReportState::Blocked,
        ReportOrigin::Agent,
        "卡住了，缺 key",
        T0 + 4,
    );
    let task = store.task(&task.id).unwrap().unwrap();
    let record = delivery_for(dir.path(), &task, None).expect("有记录");
    assert!(
        record
            .missing
            .iter()
            .any(|line| line.text.contains("之后第 2 次没交出结果（卡住了）"))
    );
    assert_eq!(record.what.changed, Some(Vec::new()));
    assert!(record.what.bash);
    assert!(record.text().contains("开了 bash：命令的改动也算在差异里"));
}

#[test]
fn leftover_processes_are_a_delivery_fact_and_not_a_missing_item() {
    let (dir, store) = open();
    let task = first_child(&store, dir.path(), true);
    let report = record(
        &store,
        &task,
        ReportState::Ready,
        ReportOrigin::Agent,
        "做完了",
        T0 + 2,
    );
    store
        .set_report_leftover_processes(
            &task.id,
            &report,
            vec![
                LeftoverProcess {
                    pid: 4321,
                    command: "sleep 600".to_owned(),
                },
                LeftoverProcess {
                    pid: 8765,
                    command: "python3 -c 'import os,time; os.setsid(); time.sleep(600)'".to_owned(),
                },
            ],
        )
        .unwrap();
    let task = store.task(&task.id).unwrap().unwrap();
    let record = delivery_for(dir.path(), &task, None).expect("有交付记录");
    let line = record
        .what
        .leftover_line
        .as_deref()
        .expect("交付事实里要有一行");
    assert!(line.contains("没收掉的进程（2 个）"), "{line}");
    assert!(line.contains("pid 4321 · sleep 600"), "{line}");
    assert!(line.contains("pid 8765"), "{line}");
    assert!(
        record.text().contains("没收掉的进程（2 个）"),
        "{}",
        record.text()
    );
    assert!(
        record
            .missing
            .iter()
            .all(|item| !item.text.contains("没收掉的进程")),
        "这不是「还缺什么」，是交付事实"
    );
}

#[test]
fn delivery_attention_names_removed_and_fully_overwritten_files() {
    let (dir, store) = open();
    let cwd = dir.path().join("world");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("a.txt"), "gone\n").unwrap();
    std::fs::write(cwd.join("b.txt"), "one\ntwo\n").unwrap();
    let task = first_child(&store, &cwd, true);
    crate::snapshot::begin(dir.path(), &task).expect("开始快照");
    crate::snapshot::touch(dir.path(), &task, 1).expect("这一拍");
    // 任务删掉开始就有的 a.txt、整个换掉 b.txt，又新建 c.txt。
    std::fs::remove_file(cwd.join("a.txt")).unwrap();
    std::fs::write(cwd.join("b.txt"), "three\nfour\nfive\n").unwrap();
    std::fs::write(cwd.join("c.txt"), "new\n").unwrap();
    record(
        &store,
        &task,
        ReportState::Ready,
        ReportOrigin::Agent,
        "改完了",
        T0 + 2,
    );
    let task = store.task(&task.id).unwrap().unwrap();
    let record = delivery_for(dir.path(), &task, None).expect("有交付记录");
    let attention: Vec<(&str, &str)> = record
        .what
        .attention
        .iter()
        .map(|item| (item.kind.as_str(), item.path.as_str()))
        .collect();
    assert_eq!(
        attention,
        vec![("removed", "a.txt"), ("overwritten", "b.txt")]
    );
    assert!(
        record.text().contains("删掉了 a.txt（不是这个任务建的）"),
        "{}",
        record.text()
    );
    assert!(
        record
            .text()
            .contains("整个覆盖了 b.txt（不是这个任务建的）"),
        "{}",
        record.text()
    );
    assert!(
        !record.text().contains("c.txt（不是这个任务建的）"),
        "新建的文件不出提醒行：{}",
        record.text()
    );
    assert_eq!(
        record.what.changed_line.as_deref(),
        Some("改了 3 个文件 +4 −3"),
        "删除、整篇覆盖和新建都算进改动行"
    );
}

#[test]
fn a_failed_diff_never_reads_as_no_change_or_a_removal() {
    use std::os::unix::fs::PermissionsExt;

    let (dir, store) = open();
    let cwd = dir.path().join("world");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("gone.txt"), "gone\n").unwrap();
    let task = first_child(&store, &cwd, true);
    let snapshots = crate::snapshot::begin(dir.path(), &task).expect("开始快照");
    // 正常情况下，删掉开始就有的文件会出一条「删掉了」提醒。
    std::fs::remove_file(cwd.join("gone.txt")).unwrap();
    record(
        &store,
        &task,
        ReportState::Ready,
        ReportOrigin::Agent,
        "改完了",
        T0 + 2,
    );

    // 造一次 add_all 失败：影子 git 只读，一次性 index 建不出来。
    let mut permissions = Vec::new();
    for snapshot in &snapshots {
        let original = std::fs::metadata(&snapshot.git_dir).unwrap().permissions();
        std::fs::set_permissions(&snapshot.git_dir, std::fs::Permissions::from_mode(0o555))
            .unwrap();
        permissions.push((snapshot.git_dir.clone(), original));
    }
    let task = store.task(&task.id).unwrap().unwrap();
    let record = delivery_for(dir.path(), &task, None).expect("有交付记录");
    for (git_dir, original) in permissions {
        std::fs::set_permissions(git_dir, original).unwrap();
    }

    assert_eq!(
        record.what.changed_line.as_deref(),
        Some("改动没比出来"),
        "差异比不出来不能写「没有改动」"
    );
    assert!(
        record.what.attention.is_empty(),
        "比不出来就不知道删没删，不能出提醒行：{:?}",
        record.what.attention
    );
    assert!(!record.text().contains("删掉了"), "{}", record.text());
    assert!(!record.text().contains("整个覆盖了"), "{}", record.text());
    assert!(!record.text().contains("没有改动"), "{}", record.text());
}

#[test]
fn delivery_diff_is_frozen_at_the_delivery_commit() {
    let (dir, store) = open();
    let cwd = dir.path().join("world");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("a.txt"), "one\n").unwrap();
    let task = first_child(&store, &cwd, true);
    crate::snapshot::begin(dir.path(), &task).expect("开始快照");
    std::fs::write(cwd.join("a.txt"), "one\ntwo\n").unwrap();
    let report_id = record(
        &store,
        &task,
        ReportState::Ready,
        ReportOrigin::Agent,
        "改完了",
        T0 + 2,
    );
    let task = store.task(&task.id).unwrap().unwrap();
    // 交付时定下当时的工作树（生产里由 report/relay 调，这里直接调同一个入口）。
    crate::snapshot::capture_delivery(dir.path(), &task, &report_id).expect("交付提交");
    let before = crate::snapshot::delivery_diff(dir.path(), &task, Some(&report_id), true);
    assert_eq!(
        before.summary.changed_line().as_deref(),
        Some("改了 1 个文件 +1 −0"),
        "{before:?}"
    );

    // 交付之后：改交付时改过的文件、再退回去，还新建一个文件。
    std::fs::write(cwd.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    let after_change = crate::snapshot::delivery_diff(dir.path(), &task, Some(&report_id), true);
    assert_eq!(after_change, before, "交付后改工作树，浮框和行都不变");
    std::fs::write(cwd.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(cwd.join("later.txt"), "later\n").unwrap();
    let after_revert = crate::snapshot::delivery_diff(dir.path(), &task, Some(&report_id), true);
    assert_eq!(after_revert, before, "退文件、再新建文件，浮框和行仍不变");

    let record = delivery_for(dir.path(), &task, None).expect("有交付记录");
    assert_eq!(
        record.what.changed_line.as_deref(),
        Some("改了 1 个文件 +1 −0")
    );
    assert_eq!(
        record.what.changed.as_deref(),
        Some(&["a.txt".to_owned()][..])
    );

    // 交付提交由 refs/aios/delivery/<报告 id> 挂着：影子仓库 gc --prune=now 之后，
    // 浮框和交付记录那一行都不变（git 的自动清理清不掉有引用的对象）。
    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            dir.path()
                .join("tasks")
                .join(task.id.as_str())
                .join("snapshot")
                .join("roots.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let delivery = &manifest["deliveries"][report_id.as_str()];
    assert!(delivery["failure"].is_null(), "{delivery}");
    let roots = delivery["roots"].as_array().unwrap();
    assert!(!roots.is_empty());
    let mut commits = Vec::new();
    for root in roots {
        let git_dir = Path::new(root["gitDir"].as_str().unwrap()).to_path_buf();
        let commit = root["commit"].as_str().unwrap().to_owned();
        let ref_name = format!("refs/aios/delivery/{report_id}");
        let output = git_in(&git_dir, &["rev-parse", "--verify", &ref_name]);
        assert!(
            output.status.success(),
            "交付提交没有引用：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            commit,
            "引用要指着 manifest 里记的那份交付提交"
        );
        commits.push((git_dir, commit));
    }
    for (git_dir, commit) in &commits {
        let output = git_in(git_dir, &["gc", "--prune=now"]);
        assert!(
            output.status.success(),
            "gc 失败：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let output = git_in(git_dir, &["cat-file", "-t", commit]);
        assert!(
            output.status.success(),
            "gc 之后交付提交不在了：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "commit");
    }
    let after_gc = crate::snapshot::delivery_diff(dir.path(), &task, Some(&report_id), true);
    assert_eq!(after_gc, before, "gc 后浮框还是交付时那一份");
    let record = delivery_for(dir.path(), &task, None).expect("有交付记录");
    assert_eq!(
        record.what.changed_line.as_deref(),
        Some("改了 1 个文件 +1 −0"),
        "gc 后交付记录那一行不变"
    );
}

fn git_in(git_dir: &Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new("git")
        .current_dir(git_dir)
        .env("GIT_DIR", git_dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn a_report_without_a_delivery_commit_still_compares_the_worktree() {
    // 旧报告（这次改动之前写的、或手工落库没有交付提交）：照旧拿开始快照和当前工作树比。
    let (dir, store) = open();
    let cwd = dir.path().join("world");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("a.txt"), "one\n").unwrap();
    let task = first_child(&store, &cwd, true);
    crate::snapshot::begin(dir.path(), &task).expect("开始快照");
    std::fs::write(cwd.join("a.txt"), "one\ntwo\n").unwrap();
    record(
        &store,
        &task,
        ReportState::Ready,
        ReportOrigin::Agent,
        "改完了",
        T0 + 2,
    );
    let task = store.task(&task.id).unwrap().unwrap();
    // 没有 capture_delivery：报告之后工作树再被改，旧口径仍然看得到。
    std::fs::write(cwd.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    let record = delivery_for(dir.path(), &task, None).expect("有交付记录");
    assert_eq!(
        record.what.changed_line.as_deref(),
        Some("改了 1 个文件 +2 −0"),
        "没有交付提交的旧报告照旧现算"
    );
}

#[test]
fn gate_tasks_and_tasks_without_ready_have_no_delivery() {
    let (dir, store) = open();
    let (guarded, gate) = gate_graph(&store, dir.path(), false);
    assert!(delivery_for(dir.path(), &gate, None).is_none());
    let no_ready = first_child(&store, dir.path(), false);
    assert!(delivery_for(dir.path(), &no_ready, None).is_none());
    assert!(delivery_for(dir.path(), &guarded, None).is_some() || guarded.reports.is_empty());
    let _ = dir;
}

#[test]
fn delivery_clock_formats_known_zones_without_spawning_date() {
    assert_eq!(
        super::clock_in(chrono_tz::Asia::Shanghai, 1_700_000_000),
        "11月15日 06:13"
    );
    assert_eq!(
        super::clock_in(chrono_tz::America::Los_Angeles, 1_700_000_000),
        "11月14日 14:13"
    );
}

#[test]
fn delivery_clock_uses_local_timezone_for_kind_text() {
    // 本用例只在 TZ=Asia/Shanghai 的定向门禁里断言；其它环境的本地时区不同，不做假。
    if std::env::var("TZ").as_deref() != Ok("Asia/Shanghai") {
        return;
    }
    assert_eq!(super::clock(1_700_000_000), "11月15日 06:13");
}

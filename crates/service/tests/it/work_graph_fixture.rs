//! 任务图 e2e 夹具的重生成入口：三张已确认图 + 一个单派任务。
//!
//! 只给手工重生成用（#[ignore]）；写盘后由 normalize-task-graphs.mjs 做确定性 id 重映射，
//! 同一构造每次重生成的字节一致。命令见 web/e2e/fixtures/generate-task-graphs.sh。

use std::path::Path;

use tasks::{
    AttemptEnd, AttemptTrigger, ConversationId, EffectKind, GateCandidate, GateConclusion, Handoff,
    ModelChoice, NewGraph, NewReport, NewSubtask, NewTask, ReportOrigin, ReportState, Store, Task,
    TaskPolicy,
};

const T0: i64 = 1_790_000_000_000;

fn draft(cwd: &Path, title: &str) -> NewTask {
    NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: title.to_owned(),
        requirement: format!("{title}：要做到可核对"),
        dod: format!("{title} 的 DoD"),
        cwd: cwd.to_path_buf(),
        conversation: ConversationId::new("kind-work-graph-fixture"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools: vec!["read".to_owned()],
        flow: None,
    }
}

fn policy(write_scope: Option<&str>) -> TaskPolicy {
    TaskPolicy {
        write_scope: write_scope.map(str::to_owned),
        worktree: false,
        bash: false,
    }
}

fn report(state: ReportState, summary: &str) -> NewReport {
    NewReport {
        state,
        origin: ReportOrigin::Agent,
        summary: summary.to_owned(),
        question: None,
        outside: Vec::new(),
    }
}

fn drain_launches(store: &Store, now: i64) {
    while let Some(claim) = store.claim_effect(EffectKind::Launch, now).unwrap() {
        store.complete_effect(&claim).unwrap();
    }
}

fn begin(store: &Store, task: &Task, at: i64) -> tasks::AttemptId {
    let handoffs = store.current_handoffs(task).unwrap();
    store
        .begin_attempt_with(&task.id, at, AttemptTrigger::Launch, handoffs)
        .unwrap()
}

fn finish_ready(store: &Store, task: &Task, body: &str, at: i64) {
    let attempt = begin(store, task, at);
    store
        .record_report(&task.id, attempt, report(ReportState::Ready, body), at + 1)
        .unwrap();
    store
        .end_attempt(&task.id, attempt, at + 2, AttemptEnd::Reported)
        .unwrap();
}

fn subtask(cwd: &Path, title: &str, after: Vec<usize>, milestone: bool) -> NewSubtask {
    NewSubtask {
        task: draft(cwd, title),
        policy: policy(None),
        after,
        milestone,
        program_gate: Vec::new(),
    }
}

fn gate_until_judge(store: &Store, guarded: &Task, gate: &Task, at: i64) -> Task {
    finish_ready(store, guarded, "查好了，交候选", at);
    let guarded = store.task(&guarded.id).unwrap().unwrap();
    let latest = guarded.latest_report().cloned().unwrap();
    drain_launches(store, at + 3);
    let attempt = store
        .begin_attempt_with(
            &gate.id,
            at + 4,
            AttemptTrigger::GateRecheck {
                candidate: GateCandidate {
                    report_id: latest.id.clone(),
                    requirement_version: latest.version,
                },
            },
            vec![Handoff {
                report_id: latest.id.clone(),
                requirement_version: latest.version,
                summary: latest.summary.clone(),
            }],
        )
        .unwrap();
    store
        .record_report(
            &gate.id,
            attempt,
            report(ReportState::Ready, "核完了，等你判"),
            at + 5,
        )
        .unwrap();
    store
        .end_attempt(&gate.id, attempt, at + 6, AttemptEnd::Reported)
        .unwrap();
    store.task(&gate.id).unwrap().unwrap()
}

#[test]
#[ignore = "写 web/e2e/fixtures/t062-task-graphs.sqlite；重生成任务图夹具时手动跑"]
fn write_task_graphs_fixture() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = Path::new("/tmp");
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();

    // 图一：有门等你判（A 被门 G 把关，B 等 A）。
    let root = store
        .create_graph(
            NewGraph {
                root: draft(cwd, "有门等你判的图"),
                subtasks: vec![
                    subtask(cwd, "查行数", vec![], false),
                    subtask(cwd, "独立核查", vec![0], true),
                    subtask(cwd, "写结论", vec![0], false),
                ],
            },
            T0,
        )
        .unwrap();
    store.confirm_graph(&root.id, T0 + 1).unwrap();
    drain_launches(&store, T0 + 2);
    let children = store.children(&root.id).unwrap();
    gate_until_judge(&store, &children[0], &children[1], T0 + 10);

    // 图二：两个上游汇到一个下游；门的通过把 A 的交接写进 C，B 还在等。
    let root = store
        .create_graph(
            NewGraph {
                root: draft(cwd, "两个上游汇到一个下游的图"),
                subtasks: vec![
                    subtask(cwd, "查 A", vec![], false),
                    subtask(cwd, "核查 A", vec![0], true),
                    subtask(cwd, "查 B", vec![], false),
                    subtask(cwd, "写 C", vec![0, 2], false),
                ],
            },
            T0 + 100,
        )
        .unwrap();
    store.confirm_graph(&root.id, T0 + 101).unwrap();
    drain_launches(&store, T0 + 102);
    let children = store.children(&root.id).unwrap();
    let gate = gate_until_judge(&store, &children[0], &children[1], T0 + 110);
    let gate_report = gate.latest_report().cloned().unwrap();
    store
        .judge_gate(
            &gate.id,
            &gate_report.id,
            GateConclusion::Pass,
            None,
            T0 + 120,
        )
        .unwrap();
    drain_launches(&store, T0 + 121);

    // 图三：两个任务依次跑完并接受，全部关闭。
    let root = store
        .create_graph(
            NewGraph {
                root: draft(cwd, "全部关了的图"),
                subtasks: vec![
                    subtask(cwd, "第一步", vec![], false),
                    subtask(cwd, "第二步", vec![0], false),
                ],
            },
            T0 + 200,
        )
        .unwrap();
    store.confirm_graph(&root.id, T0 + 201).unwrap();
    drain_launches(&store, T0 + 202);
    let children = store.children(&root.id).unwrap();
    finish_ready(&store, &children[0], "第一步做完", T0 + 210);
    let first = store.task(&children[0].id).unwrap().unwrap();
    let first_report = first.latest_report().cloned().unwrap();
    store.accept(&first.id, &first_report.id, T0 + 214).unwrap();
    drain_launches(&store, T0 + 215);
    let second = store.task(&children[1].id).unwrap().unwrap();
    finish_ready(&store, &second, "第二步做完", T0 + 216);
    let second = store.task(&children[1].id).unwrap().unwrap();
    let second_report = second.latest_report().cloned().unwrap();
    store
        .accept(&second.id, &second_report.id, T0 + 220)
        .unwrap();

    // 单派任务一个（页尾计数）。
    let single = store
        .create_task(draft(cwd, "单派的一个任务"), T0 + 300)
        .unwrap();
    drain_launches(&store, T0 + 301);
    let single = store.task(&single.id).unwrap().unwrap();
    finish_ready(&store, &single, "单派做完了", T0 + 302);

    drop(store);
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../web/e2e/fixtures/t062-task-graphs.sqlite");
    std::fs::copy(directory.path().join("tasks.sqlite"), &fixtures).unwrap();
    println!("wrote {}", fixtures.display());
}

/// 两层图夹具（总任务 → 3 个子任务，其中一个再拆 2 个）。
///
/// 叶子 4 个、关 1 个 → 做到 1/4；再拆一个 → 分母 5 → 1/5。另加一个单派在跑任务（没分步）。
/// 只给 e2e 手工重生成用；生成后由 normalize-task-graphs.mjs 做确定性 id 重映射。
#[test]
#[ignore = "写 web/e2e/fixtures/t105-two-layer-*.sqlite；重生成两层图夹具时手动跑"]
fn write_two_layer_fixture() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = Path::new("/tmp");
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    let root = store
        .create_graph(
            NewGraph {
                root: draft(cwd, "两层图：先把范围拆开"),
                subtasks: vec![
                    subtask(cwd, "拆开范围", vec![], false),
                    subtask(cwd, "写结论", vec![0], false),
                    subtask(cwd, "核一遍", vec![1], false),
                ],
            },
            T0,
        )
        .unwrap();
    store.confirm_graph(&root.id, T0 + 1).unwrap();
    drain_launches(&store, T0 + 2);
    // 线：花费上限 $5、硬期限开跑后 180 天（e2e 跑时时间线约三成七；做到 1/4 后默认 33% 仍绿，
    // 把默认黄点改到 10 后斜线黄点约 32.5%，当场变黄——D175 用例）。
    store
        .update_red_line(&root.id, |line| {
            line.cost_limit_cents = Some(500);
            line.deadline_at = Some(T0 + 1 + 180 * 86_400_000);
        })
        .unwrap();
    let children = store.children(&root.id).unwrap();
    let split = children[0].clone();
    let first_leaf = store
        .append_subtask(&split.id, draft(cwd, "拆开范围 甲"), policy(None), T0 + 10)
        .unwrap();
    store
        .append_subtask(&split.id, draft(cwd, "拆开范围 乙"), policy(None), T0 + 10)
        .unwrap();
    // 关一个叶子（接受即关闭）。
    let attempt = store.begin_attempt(&first_leaf.id, T0 + 20).unwrap();
    store
        .record_report(
            &first_leaf.id,
            attempt,
            report(ReportState::Ready, "甲做完了"),
            T0 + 21,
        )
        .unwrap();
    store
        .end_attempt(&first_leaf.id, attempt, T0 + 22, AttemptEnd::Reported)
        .unwrap();
    let first_leaf = store.task(&first_leaf.id).unwrap().unwrap();
    let leaf_report = first_leaf.latest_report().cloned().unwrap();
    store
        .accept(&first_leaf.id, &leaf_report.id, T0 + 23)
        .unwrap();
    // 让图里第一步在跑：现在页的「在推进」按在跑的任务出卡。
    store.begin_attempt(&split.id, T0 + 5).unwrap();
    // 单派一个在跑的任务：现在页显示「没分步」。
    let single = store
        .create_task(draft(cwd, "单派的一件事"), T0 + 30)
        .unwrap();
    drain_launches(&store, T0 + 31);
    store.begin_attempt(&single.id, T0 + 32).unwrap();

    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/e2e/fixtures");
    drop(store);
    std::fs::copy(
        directory.path().join("tasks.sqlite"),
        fixtures.join("t105-two-layer-4.sqlite"),
    )
    .unwrap();
    // 再拆一个：同一张图底下多一个叶子（分母 5）。
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    store
        .append_subtask(&split.id, draft(cwd, "拆开范围 丙"), policy(None), T0 + 40)
        .unwrap();
    drop(store);
    std::fs::copy(
        directory.path().join("tasks.sqlite"),
        fixtures.join("t105-two-layer-5.sqlite"),
    )
    .unwrap();
    println!("wrote t105-two-layer-4.sqlite / t105-two-layer-5.sqlite");
}

/// 对象说明的页面夹具：两个任务，一个有 Kind 写的说明、一个没有（正文槽用例）。
#[test]
#[ignore = "写 web/e2e/fixtures/object-note-task.sqlite；重生成说明夹具时手动跑"]
fn write_note_fixture() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = Path::new("/tmp");
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    let with_note = store.create_task(draft(cwd, "有说明的任务"), T0).unwrap();
    drain_launches(&store, T0 + 1);
    store.begin_attempt(&with_note.id, T0 + 2).unwrap();
    store
        .write_note(&with_note.id, "等你确认颜色", "fixture-note-1", T0 + 5)
        .unwrap();
    let without_note = store
        .create_task(draft(cwd, "没说明的任务"), T0 + 10)
        .unwrap();
    drain_launches(&store, T0 + 11);
    store.begin_attempt(&without_note.id, T0 + 12).unwrap();
    // 超过 600 字的说明：页面要折起，展开是正文自己的操作（不能带着卡片跳走）。
    let long_note = store
        .create_task(draft(cwd, "长说明的任务"), T0 + 20)
        .unwrap();
    drain_launches(&store, T0 + 21);
    store.begin_attempt(&long_note.id, T0 + 22).unwrap();
    let long_text = format!(
        "{}结尾 **加粗标记**：颜色已经确认。",
        "这是一条很长的说明，".repeat(60)
    );
    store
        .write_note(&long_note.id, &long_text, "fixture-note-long", T0 + 25)
        .unwrap();
    drop(store);
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/e2e/fixtures");
    std::fs::copy(
        directory.path().join("tasks.sqlite"),
        fixtures.join("object-note-task.sqlite"),
    )
    .unwrap();
    println!("wrote object-note-task.sqlite");
}

/// 等你顺序的页面夹具：一个红线已过的任务和一个没线的任务，都交了结果等你接受。
/// 内核把红线那件排最前；工作页右栏照内核顺序平铺，不按原因分组。
#[test]
#[ignore = "写 web/e2e/fixtures/wait-order-red-line.sqlite；重生成等你顺序夹具时手动跑"]
fn write_wait_order_fixture() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = Path::new("/tmp");
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    let red = store.create_task(draft(cwd, "红线紧的任务"), T0).unwrap();
    // 硬期限已过（T0 是固定旧时刻，跑 e2e 时一定已过）。
    drain_launches(&store, T0 + 1);
    store
        .update_red_line(&red.id, |line| line.deadline_at = Some(T0 + 1))
        .unwrap();
    finish_ready(&store, &red, "已经做完，等你看结果", T0 + 5);
    let none = store
        .create_task(draft(cwd, "没线的任务"), T0 + 10)
        .unwrap();
    drain_launches(&store, T0 + 11);
    finish_ready(&store, &none, "已经做完，等你看结果", T0 + 20);
    drop(store);
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/e2e/fixtures");
    std::fs::copy(
        directory.path().join("tasks.sqlite"),
        fixtures.join("wait-order-red-line.sqlite"),
    )
    .unwrap();
    println!("wrote wait-order-red-line.sqlite");
}

/// 等你排序夹具：两个已交结果等你接受的任务（都没线；用例里用 task_red_lines
/// 直接给值改线），用来验「改执行默认阈值 → 工作页右栏等你排序按新线当场变」。
#[test]
#[ignore = "写 web/e2e/fixtures/wait-order-line-push.sqlite；重生成等你排序夹具时手动跑"]
fn write_wait_order_line_push_fixture() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = Path::new("/tmp");
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    let plain = store.create_task(draft(cwd, "跟默认的任务"), T0).unwrap();
    drain_launches(&store, T0 + 1);
    finish_ready(&store, &plain, "已经做完，等你看结果", T0 + 5);
    let owned = store
        .create_task(draft(cwd, "单独改过阈值的任务"), T0 + 10)
        .unwrap();
    drain_launches(&store, T0 + 11);
    finish_ready(&store, &owned, "已经做完，等你看结果", T0 + 20);
    drop(store);
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/e2e/fixtures");
    std::fs::copy(
        directory.path().join("tasks.sqlite"),
        fixtures.join("wait-order-line-push.sqlite"),
    )
    .unwrap();
    println!("wrote wait-order-line-push.sqlite");
}

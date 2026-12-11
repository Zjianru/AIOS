//! T055：工作快照纯派生（五种「等你」、多命中、运行中、确认卡、Kind 提问、关闭时间）。

use super::*;
use std::path::Path;

use model::{ContentBlock, Message, Role, UserMessage};
use session::{Event, EventKind};
use tasks::{
    AttemptEnd, ConversationId, ModelChoice, NewGraph, NewReport, NewSubtask, NewTask,
    ReportOrigin, ReportState, Store, Task, TaskPolicy,
};
use tempfile::TempDir;

const T0: i64 = 1_700_000_000_000;

fn open_store() -> (TempDir, Store) {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
    (directory, store)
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
        requirement: format!("{title} 的要求"),
        dod: format!("{title} 的 DoD"),
        cwd: cwd.to_path_buf(),
        conversation: ConversationId::new("kind-work"),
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

fn report(state: ReportState, summary: &str, question: Option<&str>) -> NewReport {
    NewReport {
        state,
        origin: ReportOrigin::Agent,
        summary: summary.to_owned(),
        question: question.map(str::to_owned),
        outside: Vec::new(),
    }
}

fn start(store: &Store, task: &Task, now: i64) -> tasks::AttemptId {
    let claim = store.claim_effect(EffectKind::Launch, now).unwrap();
    if let Some(claim) = claim {
        store.complete_effect(&claim).unwrap();
    }
    store.begin_attempt(&task.id, now).unwrap()
}

fn ready_task(store: &Store, cwd: &Path, title: &str, at: i64) -> Task {
    let task = store.create_task(draft(cwd, title), at).unwrap();
    let attempt = start(store, &task, at + 1);
    store
        .record_report(
            &task.id,
            attempt,
            report(ReportState::Ready, "查好了", None),
            at + 2,
        )
        .unwrap();
    store
        .end_attempt(&task.id, attempt, at + 3, AttemptEnd::Reported)
        .unwrap();
    store.task(&task.id).unwrap().unwrap()
}

fn blocked_task(store: &Store, cwd: &Path, title: &str, at: i64, question: &str) -> Task {
    let task = store.create_task(draft(cwd, title), at).unwrap();
    let attempt = start(store, &task, at + 1);
    store
        .record_report(
            &task.id,
            attempt,
            report(ReportState::Blocked, "等你定", Some(question)),
            at + 2,
        )
        .unwrap();
    store
        .end_attempt(&task.id, attempt, at + 3, AttemptEnd::Reported)
        .unwrap();
    store.task(&task.id).unwrap().unwrap()
}

fn interrupted_task(store: &Store, cwd: &Path, title: &str, at: i64) -> Task {
    let task = store.create_task(draft(cwd, title), at).unwrap();
    let attempt = start(store, &task, at + 1);
    store
        .end_attempt(&task.id, attempt, at + 2, AttemptEnd::Interrupted)
        .unwrap();
    store.task(&task.id).unwrap().unwrap()
}

fn milestone(cwd: &Path, title: &str, after: Vec<usize>) -> NewSubtask {
    NewSubtask {
        task: draft(cwd, title),
        policy: policy(None),
        after,
        milestone: true,
        program_gate: Vec::new(),
    }
}

fn gated_graph(cwd: &Path) -> NewGraph {
    NewGraph {
        root: draft(cwd, "总任务"),
        subtasks: vec![
            NewSubtask {
                task: draft(cwd, "先查行数"),
                policy: policy(None),
                after: vec![],
                milestone: false,
                program_gate: Vec::new(),
            },
            milestone(cwd, "独立核查", vec![0]),
            NewSubtask {
                task: draft(cwd, "再写结果"),
                policy: policy(None),
                after: vec![0],
                milestone: false,
                program_gate: Vec::new(),
            },
        ],
    }
}

fn program_gated_graph(cwd: &Path) -> NewGraph {
    NewGraph {
        root: draft(cwd, "总任务"),
        subtasks: vec![
            NewSubtask {
                task: draft(cwd, "先查行数"),
                policy: policy(None),
                after: vec![],
                milestone: false,
                program_gate: Vec::new(),
            },
            NewSubtask {
                task: draft(cwd, "自动核查"),
                policy: policy(None),
                after: vec![0],
                milestone: true,
                program_gate: vec![tasks::GateCommand {
                    command: "true".to_owned(),
                    timeout_ms: None,
                }],
            },
            NewSubtask {
                task: draft(cwd, "再写结果"),
                policy: policy(None),
                after: vec![0],
                milestone: false,
                program_gate: Vec::new(),
            },
        ],
    }
}

/// 一张被门把关的图：A（被把关）、G（门）、B（独立）、C（等 A 和 B）。
fn two_upstreams_gated_graph(cwd: &Path) -> NewGraph {
    NewGraph {
        root: draft(cwd, "总任务"),
        subtasks: vec![
            NewSubtask {
                task: draft(cwd, "查 A"),
                policy: policy(None),
                after: vec![],
                milestone: false,
                program_gate: Vec::new(),
            },
            milestone(cwd, "核查 A", vec![0]),
            NewSubtask {
                task: draft(cwd, "查 B"),
                policy: policy(None),
                after: vec![],
                milestone: false,
                program_gate: Vec::new(),
            },
            NewSubtask {
                task: draft(cwd, "写 C"),
                policy: policy(None),
                after: vec![0, 2],
                milestone: false,
                program_gate: Vec::new(),
            },
        ],
    }
}

fn edge<'a>(graph: &'a WorkGraphFact, from: &str, to: &str, kind: &str) -> &'a WorkEdgeFact {
    graph
        .edges
        .iter()
        .find(|edge| edge.from == from && edge.to == to && edge.kind == kind)
        .unwrap_or_else(|| {
            let all: Vec<String> = graph
                .edges
                .iter()
                .map(|edge| format!("{}->{}:{}", edge.from, edge.to, edge.kind))
                .collect();
            panic!("缺线 {kind} {from}->{to}；现有：{all:?}")
        })
}

fn gate_attempt_and_report(store: &Store, guarded: &Task, gate: &Task, at: i64) -> (Task, Task) {
    let attempt = start(store, guarded, at);
    store
        .record_report(
            &guarded.id,
            attempt,
            report(ReportState::Ready, "查好了", None),
            at + 1,
        )
        .unwrap();
    let guarded = store.task(&guarded.id).unwrap().unwrap();
    let guarded_report = guarded.latest_report().cloned().unwrap();
    let claim = store
        .claim_effect(EffectKind::Launch, at + 2)
        .unwrap()
        .unwrap();
    store.complete_effect(&claim).unwrap();
    let gate_attempt = store
        .begin_attempt_with(
            &gate.id,
            at + 3,
            tasks::AttemptTrigger::GateRecheck {
                candidate: tasks::GateCandidate {
                    report_id: guarded_report.id.clone(),
                    requirement_version: guarded_report.version,
                },
            },
            vec![tasks::Handoff {
                report_id: guarded_report.id.clone(),
                requirement_version: guarded_report.version,
                summary: guarded_report.summary.clone(),
            }],
        )
        .unwrap();
    store
        .record_report(
            &gate.id,
            gate_attempt,
            report(ReportState::Ready, "核查完了", None),
            at + 4,
        )
        .unwrap();
    let gate = store.task(&gate.id).unwrap().unwrap();
    (guarded, gate)
}

fn relay(seq: u64, time: i64, turn: u64, task_id: &str, report_id: &str) -> Event {
    let message =
        UserMessage::text_with_request_id("relay", format!("task-report:{task_id}:{report_id}"))
            .into_message();
    Event::new(
        seq,
        u64::try_from(time).unwrap(),
        EventKind::UserMessage {
            turn,
            step: 1,
            message,
        },
    )
}

fn proposal(
    seq: u64,
    time: i64,
    turn: u64,
    call_id: &str,
    title: &str,
    brief: &str,
    task_id: Option<&str>,
) -> Vec<Event> {
    let details = match task_id {
        Some(task_id) => serde_json::json!({ "task_id": task_id }),
        None => serde_json::json!({}),
    };
    let args = serde_json::json!({
        "title": title,
        "brief": brief,
        "options": [{
            "id": "confirm",
            "action": "gate_judge",
            "label": "确认",
            "details": details,
        }]
    })
    .to_string();
    let card = serde_json::json!({
        "card": {
            "title": title,
            "brief": brief,
            "options": [{"id": "confirm", "label": "确认", "facts": []}]
        }
    });
    let mut result = Message::new(Role::Tool, vec![ContentBlock::text("card")]);
    result.tool_call_id = Some(call_id.to_owned());
    vec![
        Event::new(
            seq,
            u64::try_from(time).unwrap(),
            EventKind::ToolCall {
                turn,
                step: 1,
                call_id: call_id.to_owned(),
                name: "propose_action".to_owned(),
                arguments: args,
            },
        ),
        Event::new(
            seq + 1,
            u64::try_from(time + 1).unwrap(),
            EventKind::ToolResult {
                turn,
                step: 1,
                message: result,
                error: None,
                meta: Some(card),
            },
        ),
    ]
}

fn question(seq: u64, time: i64, turn: u64, question_id: &str, text: &str) -> Event {
    Event::new(
        seq,
        u64::try_from(time).unwrap(),
        EventKind::QuestionAsked {
            turn,
            step: 1,
            call_id: "call-ask".to_owned(),
            question_id: question_id.to_owned(),
            question: text.to_owned(),
            header: None,
            options: Vec::new(),
            multi_select: false,
        },
    )
}

fn pending(text: &str, id: &str) -> agent::Question {
    agent::Question {
        id: id.to_owned(),
        question: text.to_owned(),
        header: None,
        options: Vec::new(),
        multi_select: false,
    }
}

#[test]
fn five_kinds_and_multi_hit_are_ordered() {
    let (directory, store) = open_store();
    let cwd = directory.path();
    let accept = ready_task(&store, cwd, "写份结果", T0);
    let accept_report = accept.latest_report().unwrap().id.clone();
    // 绑了确认卡的任务只显示最前面的那种；另建一个只有 ready 结果的任务看 accept。
    let accept_only = ready_task(&store, cwd, "写份结果 2", T0 + 5);
    let accept_only_report = accept_only.latest_report().unwrap().id.clone();
    let resume = interrupted_task(&store, cwd, "被打断", T0 + 10);
    let answer = blocked_task(&store, cwd, "等你答", T0 + 20, "要按哪条规则？");
    let answer_report = answer.latest_report().unwrap().id.clone();
    // 被打断的任务也有一份 blocked 报告：resume 优先，answer 进 also。
    let also_task = store.create_task(draft(cwd, "又断又卡"), T0 + 30).unwrap();
    let also_attempt = start(&store, &also_task, T0 + 31);
    store
        .record_report(
            &also_task.id,
            also_attempt,
            report(ReportState::Blocked, "卡住了", Some("选哪个")),
            T0 + 32,
        )
        .unwrap();
    store
        .end_attempt(
            &also_task.id,
            also_attempt,
            T0 + 33,
            AttemptEnd::Interrupted,
        )
        .unwrap();

    // 门图：被把关 ready + 门 ready 但还没判 → judge。
    let root = store.create_graph(gated_graph(cwd), T0 + 40).unwrap();
    store.confirm_graph(&root.id, T0 + 41).unwrap();
    let children = store.children(&root.id).unwrap();
    let (guarded, gate) = (children[0].clone(), children[1].clone());
    let g_attempt = start(&store, &guarded, T0 + 42);
    store
        .record_report(
            &guarded.id,
            g_attempt,
            report(ReportState::Ready, "查好了", None),
            T0 + 43,
        )
        .unwrap();
    let g_report = store
        .task(&guarded.id)
        .unwrap()
        .unwrap()
        .latest_report()
        .cloned()
        .unwrap();
    let gate_claim = store.claim_effect(EffectKind::Launch, T0 + 44).unwrap();
    store.complete_effect(&gate_claim.unwrap()).unwrap();
    let gate_attempt = store
        .begin_attempt_with(
            &gate.id,
            T0 + 45,
            tasks::AttemptTrigger::GateRecheck {
                candidate: tasks::GateCandidate {
                    report_id: g_report.id.clone(),
                    requirement_version: g_report.version,
                },
            },
            vec![tasks::Handoff {
                report_id: g_report.id.clone(),
                requirement_version: g_report.version,
                summary: g_report.summary.clone(),
            }],
        )
        .unwrap();
    store
        .record_report(
            &gate.id,
            gate_attempt,
            report(ReportState::Ready, "核查完了", None),
            T0 + 46,
        )
        .unwrap();
    let gate_report = store
        .task(&gate.id)
        .unwrap()
        .unwrap()
        .latest_report()
        .cloned()
        .unwrap();

    let mut events = vec![
        relay(100, T0 + 4, 2, accept.id.as_str(), accept_report.as_str()),
        relay(
            104,
            T0 + 8,
            9,
            accept_only.id.as_str(),
            accept_only_report.as_str(),
        ),
        relay(101, T0 + 14, 3, resume.id.as_str(), "none"),
        relay(102, T0 + 24, 4, answer.id.as_str(), answer_report.as_str()),
        relay(103, T0 + 47, 5, gate.id.as_str(), gate_report.id.as_str()),
    ];
    let mut proposed = proposal(
        110,
        T0 + 50,
        6,
        "call-bound",
        "改任务要求",
        "确认后同一个任务接着做。",
        Some(accept.id.as_str()),
    );
    events.append(&mut proposed);
    events.push(question(130, T0 + 70, 8, "q-1", "第一条问题"));
    events.push(question(131, T0 + 71, 8, "q-2", "第二条问题"));

    let response = snapshot(
        &store,
        &events,
        &[pending("第一条问题", "q-1"), pending("第二条问题", "q-2")],
        T0 + 100,
    )
    .unwrap();

    assert_eq!(response.generated_at, T0 + 100);
    assert!(
        response
            .tasks
            .iter()
            .all(|fact| fact.id != root.id.as_str()),
        "总任务不上看板"
    );
    let accept_fact = response
        .tasks
        .iter()
        .find(|fact| fact.id == accept.id.as_str())
        .unwrap();
    assert_eq!(accept_fact.stage, "ready_for_review");
    assert!(accept_fact.latest.is_some());
    let gate_fact = response
        .tasks
        .iter()
        .find(|fact| fact.id == gate.id.as_str())
        .unwrap();
    assert!(gate_fact.gate);
    assert_eq!(gate_fact.gate_of.as_deref(), Some(guarded.id.as_str()));

    let kinds: Vec<&str> = response
        .wait
        .iter()
        .map(|item| item.kind.as_str())
        .collect();
    // /D160 第四条：这些都还没记线，同 rank 按等了多久（老的在前）；不属于总任务的排最后。
    assert_eq!(kinds.first(), Some(&"accept"), "等得最久的那件");
    assert_eq!(kinds.last(), Some(&"answer"), "Kind 提问不绑任务，排最后");
    assert!(kinds.contains(&"resume"));
    assert!(kinds.contains(&"confirm"));
    assert!(kinds.contains(&"answer"));
    assert!(kinds.contains(&"judge"));
    assert!(kinds.contains(&"accept"));
    // 多命中：resume 在前，answer 在 also。
    let multi = response
        .wait
        .iter()
        .find(|item| item.task_id.as_deref() == Some(also_task.id.as_str()))
        .expect("多命中任务");
    assert_eq!(multi.kind, "resume");
    assert!(
        multi.also.contains(&"answer".to_owned()),
        "{:?}",
        multi.also
    );

    let accept_item = response
        .wait
        .iter()
        .find(|item| item.kind == "accept")
        .expect("accept 项");
    assert_eq!(
        accept_item.task_id.as_deref(),
        Some(accept_only.id.as_str())
    );
    assert_eq!(accept_item.turn, Some(9));
    let pick = accept_item.pick.as_ref().expect("pick");
    assert_eq!(pick.report_id, accept_only_report.as_str());
    assert_eq!(pick.version, 1);

    let bound = response
        .wait
        .iter()
        .find(|item| item.kind == "confirm" && item.task_id.as_deref() == Some(accept.id.as_str()))
        .expect("绑任务的确认卡");
    assert_eq!(bound.title, "写份结果");
    assert_eq!(bound.turn, Some(6));
    let kind_answer = response
        .wait
        .iter()
        .find(|item| item.kind == "answer" && item.task_id.is_none())
        .expect("Kind 提问");
    assert_eq!(kind_answer.title, "Kind 问你");
    assert_eq!(kind_answer.turn, Some(8));
    assert!(kind_answer.body.contains("第一条问题"));
    assert!(kind_answer.body.contains("第二条问题"));
    let task_answer = response
        .wait
        .iter()
        .find(|item| item.kind == "answer" && item.task_id.as_deref() == Some(answer.id.as_str()))
        .expect("任务提问");
    assert!(task_answer.body.contains("要按哪条规则？"));

    let judge_item = response
        .wait
        .iter()
        .find(|item| item.kind == "judge")
        .expect("judge 项");
    assert_eq!(judge_item.task_id.as_deref(), Some(gate.id.as_str()));
    assert_eq!(judge_item.turn, Some(5));

    // /D160 第四条：同 rank 按等了多久（老的在前）；不绑任务的 Kind 提问排最后。
    assert_eq!(
        response.wait.last().map(|item| item.kind.as_str()),
        Some("answer")
    );
    assert_eq!(
        response.wait.last().map(|item| item.task_id.clone()),
        Some(None)
    );
}

#[test]
fn a_running_task_is_not_waiting_for_accept() {
    let (directory, store) = open_store();
    let cwd = directory.path();
    let task = store.create_task(draft(cwd, "在跑"), T0).unwrap();
    let attempt = start(&store, &task, T0 + 1);
    store
        .record_report(
            &task.id,
            attempt,
            report(ReportState::Ready, "查好了", None),
            T0 + 2,
        )
        .unwrap();
    let response = snapshot(&store, &[], &[], T0 + 10).unwrap();
    let fact = response
        .tasks
        .iter()
        .find(|fact| fact.id == task.id.as_str())
        .unwrap();
    assert!(fact.running, "Attempt 还没结束");
    assert!(
        !response.wait.iter().any(|item| item.kind == "accept"),
        "在跑的不进结果等你接受"
    );
}

#[test]
fn a_decided_confirm_card_leaves_the_wait_list() {
    let (directory, store) = open_store();
    let cwd = directory.path();
    let task = ready_task(&store, cwd, "写份结果", T0);
    let mut events = proposal(
        100,
        T0 + 10,
        2,
        "call-1",
        "改任务要求",
        "确认后接着做。",
        Some(task.id.as_str()),
    );
    let result_before = snapshot(&store, &events, &[], T0 + 20).unwrap();
    assert!(result_before.wait.iter().any(|item| item.kind == "confirm"));

    let mut result = Message::new(Role::Tool, vec![ContentBlock::text("card")]);
    result.tool_call_id = Some("call-1".to_owned());
    events.push(Event::new(
        102,
        u64::try_from(T0 + 11).unwrap(),
        EventKind::CardDecision {
            call_id: "call-1".to_owned(),
            option: Some("confirm".to_owned()),
            action: Some("gate_judge".to_owned()),
            phase: session::CardDecisionPhase::Confirmed,
            data: None,
        },
    ));
    let result_after = snapshot(&store, &events, &[], T0 + 30).unwrap();
    assert!(
        !result_after.wait.iter().any(|item| item.kind == "confirm"),
        "点了就离开"
    );
}

#[test]
fn kind_questions_collapse_into_one_item_until_answered() {
    let (directory, store) = open_store();
    let cwd = directory.path();
    let _ = ready_task(&store, cwd, "写份结果", T0);
    let events = vec![
        question(100, T0 + 10, 2, "q-1", "第一条问题"),
        question(101, T0 + 11, 2, "q-2", "第二条问题"),
    ];
    let response = snapshot(
        &store,
        &events,
        &[pending("第一条问题", "q-1"), pending("第二条问题", "q-2")],
        T0 + 20,
    )
    .unwrap();
    let answers: Vec<&WaitItem> = response
        .wait
        .iter()
        .filter(|item| item.kind == "answer" && item.task_id.is_none())
        .collect();
    assert_eq!(answers.len(), 1, "全部合成一项");
    assert_eq!(answers[0].title, "Kind 问你");
    assert_eq!(answers[0].turn, Some(2));

    let cleared = snapshot(&store, &events, &[], T0 + 30).unwrap();
    assert!(
        !cleared
            .wait
            .iter()
            .any(|item| item.kind == "answer" && item.task_id.is_none()),
        "答了/关掉就离开"
    );
}

#[test]
fn an_unbound_confirm_card_is_listed_on_its_own() {
    let (directory, store) = open_store();
    let cwd = directory.path();
    let _ = ready_task(&store, cwd, "写份结果", T0);
    let events = proposal(
        120,
        T0 + 60,
        7,
        "call-model",
        "换模型",
        "换成 DeepSeek V4。",
        None,
    );
    let response = snapshot(&store, &events, &[], T0 + 70).unwrap();
    let unbound = response
        .wait
        .iter()
        .find(|item| item.kind == "confirm" && item.task_id.is_none())
        .expect("不绑任务的确认卡");
    assert_eq!(unbound.title, "换模型");
    assert_eq!(unbound.stage, None);
    assert!(unbound.body.contains("换成 DeepSeek V4"));
}

#[test]
fn facts_carry_closed_at_and_acceptance() {
    let (directory, store) = open_store();
    let cwd = directory.path();
    let task = ready_task(&store, cwd, "写份结果", T0);
    let report_id = task.latest_report().unwrap().id.clone();
    store.accept(&task.id, &report_id, T0 + 10).unwrap();
    let response = snapshot(&store, &[], &[], T0 + 20).unwrap();
    let fact = response
        .tasks
        .iter()
        .find(|fact| fact.id == task.id.as_str())
        .unwrap();
    assert_eq!(fact.accepted_at, Some(T0 + 10));
    assert_eq!(fact.closed_at, Some(T0 + 10));
    assert_eq!(fact.stage, "closed");
    assert_eq!(fact.version, 1);
    assert_eq!(fact.attempts, 1);
    assert!(
        !response.wait.iter().any(|item| item.kind == "accept"),
        "接受了就不在等你"
    );
}

/// 未确认图的子任务不上板，但绑总任务的确认卡仍在「等你」；确认后才上。
#[test]
fn an_unconfirmed_graph_is_not_on_the_board_but_its_confirm_card_is_waiting() {
    let (directory, store) = open_store();
    let cwd = directory.path();
    let graph = NewGraph {
        root: draft(cwd, "总任务"),
        subtasks: vec![
            NewSubtask {
                task: draft(cwd, "先查行数"),
                policy: policy(None),
                after: Vec::new(),
                milestone: false,
                program_gate: Vec::new(),
            },
            NewSubtask {
                task: draft(cwd, "再写结果"),
                policy: policy(None),
                after: vec![0],
                milestone: false,
                program_gate: Vec::new(),
            },
        ],
    };
    let root = store.create_graph(graph, T0).unwrap();
    let card = proposal(
        100,
        T0 + 1,
        1,
        "call-graph",
        "开跑这张图",
        "确认后先查、再写。",
        Some(root.id.as_str()),
    );
    let before = snapshot(&store, &card, &[], T0 + 2).unwrap();
    assert!(
        before.tasks.is_empty(),
        "未确认图的子任务还没开跑，不上工作页"
    );
    let confirm = before
        .wait
        .iter()
        .find(|item| item.kind == "confirm")
        .expect("确认卡还在等你");
    assert_eq!(confirm.title, "总任务");
    assert_eq!(confirm.task_id.as_deref(), Some(root.id.as_str()));

    store.confirm_graph(&root.id, T0 + 3).unwrap();
    let after = snapshot(&store, &card, &[], T0 + 4).unwrap();
    assert_eq!(after.tasks.len(), 2, "确认后子任务才上板");
    let waiting = after
        .tasks
        .iter()
        .find(|fact| fact.title == "再写结果")
        .unwrap();
    assert!(waiting.after_waiting, "等上游是排队，不是出了问题");
    let first = after
        .tasks
        .iter()
        .find(|fact| fact.title == "先查行数")
        .unwrap();
    assert!(!first.after_waiting);
}

/// 取消图的子任务不上板。
#[test]
fn a_cancelled_graph_is_not_on_the_board() {
    let (directory, store) = open_store();
    let cwd = directory.path();
    let root = store
        .create_graph(
            NewGraph {
                root: draft(cwd, "总任务"),
                subtasks: vec![
                    NewSubtask {
                        task: draft(cwd, "子任务一"),
                        policy: policy(None),
                        after: Vec::new(),
                        milestone: false,
                        program_gate: Vec::new(),
                    },
                    NewSubtask {
                        task: draft(cwd, "子任务二"),
                        policy: policy(None),
                        after: vec![0],
                        milestone: false,
                        program_gate: Vec::new(),
                    },
                ],
            },
            T0,
        )
        .unwrap();
    store
        .cancel_graph(&root.id, tasks::CancellationReason::Dismissed, T0 + 1)
        .unwrap();
    let response = snapshot(&store, &[], &[], T0 + 2).unwrap();
    assert!(response.tasks.is_empty(), "取消图的子任务不上板");
}

/// 未绑确认卡和 Kind 提问同时在「等你」，不能互相顶掉。
#[test]
fn an_unbound_confirm_and_the_kind_questions_coexist() {
    let (directory, store) = open_store();
    let cwd = directory.path();
    let _ = ready_task(&store, cwd, "写份结果", T0);
    let mut events = proposal(
        100,
        T0 + 10,
        2,
        "call-model",
        "换模型",
        "换成 DeepSeek V4。",
        None,
    );
    events.push(question(110, T0 + 11, 3, "q-1", "第一条问题"));
    events.push(question(111, T0 + 12, 3, "q-2", "第二条问题"));
    let response = snapshot(
        &store,
        &events,
        &[pending("第一条问题", "q-1"), pending("第二条问题", "q-2")],
        T0 + 20,
    )
    .unwrap();
    assert!(
        response
            .wait
            .iter()
            .any(|item| item.kind == "confirm" && item.title == "换模型"),
        "未绑确认卡要在"
    );
    let answers: Vec<&WaitItem> = response
        .wait
        .iter()
        .filter(|item| item.kind == "answer" && item.task_id.is_none())
        .collect();
    assert_eq!(answers.len(), 1, "Kind 提问合一项，不被确认卡顶掉");
    assert_eq!(answers[0].title, "Kind 问你");
}

/// 两张未绑确认卡各占一项（派生层按 call id 分桶；本用例用同 seq 合成两张都未替换的卡）。
#[test]
fn two_unbound_confirm_cards_are_not_collapsed_into_one() {
    let (directory, store) = open_store();
    let cwd = directory.path();
    let _ = ready_task(&store, cwd, "写份结果", T0);
    fn card(seq: u64, time: i64, call_id: &str, title: &str) -> Vec<Event> {
        let args = serde_json::json!({
            "title": title,
            "brief": "确认后继续。",
            "options": [{
                "id": "confirm",
                "action": "gate_judge",
                "label": "确认",
                "details": {},
            }]
        })
        .to_string();
        let meta = serde_json::json!({
            "card": {
                "title": title,
                "brief": "确认后继续。",
                "options": [{"id": "confirm", "label": "确认", "facts": []}]
            }
        });
        let mut result = Message::new(Role::Tool, vec![ContentBlock::text("card")]);
        result.tool_call_id = Some(call_id.to_owned());
        vec![
            Event::new(
                seq,
                u64::try_from(time).unwrap(),
                EventKind::ToolCall {
                    turn: 1,
                    step: 1,
                    call_id: call_id.to_owned(),
                    name: "propose_action".to_owned(),
                    arguments: args,
                },
            ),
            Event::new(
                seq,
                u64::try_from(time + 1).unwrap(),
                EventKind::ToolResult {
                    turn: 1,
                    step: 1,
                    message: result,
                    error: None,
                    meta: Some(meta),
                },
            ),
        ]
    }
    let mut events = card(200, T0 + 10, "call-a", "第一张卡");
    events.extend(card(200, T0 + 20, "call-b", "第二张卡"));
    let response = snapshot(&store, &events, &[], T0 + 30).unwrap();
    let titles: Vec<&str> = response
        .wait
        .iter()
        .filter(|item| item.kind == "confirm")
        .map(|item| item.title.as_str())
        .collect();
    assert_eq!(titles.len(), 2, "两张未绑卡各占一项：{titles:?}");
    assert!(titles.contains(&"第一张卡"));
    assert!(titles.contains(&"第二张卡"));
}

/// T056.1：手工量 Work 在长会话（任务多、事件多）上的耗时；不进常规门禁。
#[test]
#[ignore = "T056.1 手工测量 Work 长会话耗时"]
fn measure_work_latency_on_a_long_session() {
    use std::time::Instant;
    let (directory, store) = open_store();
    let cwd = directory.path();
    let mut tasks = Vec::new();
    for index in 0..100_i64 {
        tasks.push(ready_task(
            &store,
            cwd,
            &format!("长会话任务 {index}"),
            T0 + index * 10,
        ));
    }
    let mut events = Vec::new();
    let mut seq = 1_u64;
    for (index, task) in tasks.iter().enumerate() {
        let report = task.latest_report().unwrap();
        events.push(relay(
            seq,
            T0 + 1_000 + i64::try_from(index).expect("非负"),
            u64::try_from(index + 1).expect("非负"),
            task.id.as_str(),
            report.id.as_str(),
        ));
        seq += 1;
    }
    while events.len() < 20_000 {
        events.push(Event::new(
            seq,
            u64::try_from(T0 + 2_000_000 + i64::try_from(seq).unwrap()).unwrap(),
            EventKind::AssistantMessage {
                turn: seq / 10 + 1,
                step: 1,
                message: Message::text(Role::Assistant, "长会话里的一条普通回答"),
                stream: Vec::new(),
                usage: None,
                interrupted: None,
                effort: None,
                effort_wanted: None,

                request_at: None,
                context_parts: None,
            },
        ));
        seq += 1;
    }
    let now = T0 + 3_000_000;
    // 预热一次，避免把首次建 map/分配算进。
    let _ = snapshot(&store, &events, &[], now).unwrap();

    let copy_start = Instant::now();
    let cloned = events.clone();
    let copy = copy_start.elapsed();

    let snapshot_start = Instant::now();
    let response = snapshot(&store, &cloned, &[], now).unwrap();
    let snapshot_time = snapshot_start.elapsed();
    let total = copy + snapshot_time;
    println!(
        "T056_WORK_LATENCY tasks={} events={} waits={} copy_ms={:.2} snapshot_ms={:.2} total_ms={:.2}",
        tasks.len(),
        events.len(),
        response.wait.len(),
        copy.as_secs_f64() * 1000.0,
        snapshot_time.as_secs_f64() * 1000.0,
        total.as_secs_f64() * 1000.0
    );
}

#[test]
fn a_confirmed_gated_graph_projects_edges_and_judge_state() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path();
    let store = Store::open(cwd.join("tasks.sqlite")).unwrap();
    let root = store.create_graph(gated_graph(cwd), T0).unwrap();
    store.confirm_graph(&root.id, T0 + 1).unwrap();
    let children = store.children(&root.id).unwrap();
    let (guarded, gate, downstream) = (&children[0], &children[1], &children[2]);
    let (guarded, gate) = gate_attempt_and_report(&store, guarded, gate, T0 + 10);
    let gate_report = gate.latest_report().cloned().unwrap();

    let response = snapshot(&store, &[], &[], T0 + 20).unwrap();
    assert_eq!(response.graphs.len(), 1, "只投影已确认的图");
    let graph = &response.graphs[0];
    assert_eq!(graph.id, root.id.as_str());
    assert_eq!(graph.title, "总任务");
    let guards = edge(graph, guarded.id.as_str(), gate.id.as_str(), "guards");
    assert_eq!(guards.state, "handed", "门有过 Attempt 就是 handed");
    assert!(!guards.program);
    assert_eq!(guards.live.as_deref(), Some("judge"), "门有报告没判：judge");
    assert_eq!(graph.edges.len(), 2, "门图 3 站 2 条：guards + release");
    assert!(
        !graph
            .edges
            .iter()
            .any(|edge| edge.kind == "needs" && edge.from == guarded.id.as_str()),
        "被把关上游不再出 needs"
    );
    let release = edge(graph, gate.id.as_str(), downstream.id.as_str(), "release");
    assert_eq!(release.state, "judge", "门还没判");
    assert_eq!(release.live.as_deref(), Some("judge"));
    assert!(!release.program);

    store
        .judge_gate(
            &gate.id,
            &gate_report.id,
            tasks::GateConclusion::NeedsFix,
            None,
            T0 + 30,
        )
        .unwrap();
    let response = snapshot(&store, &[], &[], T0 + 31).unwrap();
    let release = edge(
        &response.graphs[0],
        gate.id.as_str(),
        downstream.id.as_str(),
        "release",
    );
    assert_eq!(release.state, "fix", "判了需修正");
    assert_eq!(release.live.as_deref(), Some("back"));
    assert!(
        release
            .payload
            .as_deref()
            .is_some_and(|payload| payload.contains("打回第 1 份")),
        "{:?}",
        release.payload
    );
}

#[test]
fn two_upstreams_show_one_handed_and_one_waiting() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path();
    let store = Store::open(cwd.join("tasks.sqlite")).unwrap();
    let root = store
        .create_graph(two_upstreams_gated_graph(cwd), T0)
        .unwrap();
    store.confirm_graph(&root.id, T0 + 1).unwrap();
    let children = store.children(&root.id).unwrap();
    let (guarded, gate, independent, downstream) =
        (&children[0], &children[1], &children[2], &children[3]);
    let (guarded, gate) = gate_attempt_and_report(&store, guarded, gate, T0 + 10);
    let gate_report = gate.latest_report().cloned().unwrap();
    store
        .judge_gate(
            &gate.id,
            &gate_report.id,
            tasks::GateConclusion::Pass,
            None,
            T0 + 20,
        )
        .unwrap();

    store.begin_attempt(&independent.id, T0 + 15).unwrap();
    let response = snapshot(&store, &[], &[], T0 + 21).unwrap();
    assert_eq!(response.graphs.len(), 1);
    let graph = &response.graphs[0];
    assert!(
        !graph
            .edges
            .iter()
            .any(|edge| edge.kind == "needs" && edge.from == guarded.id.as_str()),
        "被门把关的上游与下游之间不再出 needs"
    );
    assert_eq!(
        edge(
            graph,
            independent.id.as_str(),
            downstream.id.as_str(),
            "needs"
        )
        .state,
        "waiting",
        "B 还没 ready，还是 waiting"
    );
    let needs = edge(
        graph,
        independent.id.as_str(),
        downstream.id.as_str(),
        "needs",
    );
    assert_eq!(
        needs.live.as_deref(),
        Some("make"),
        "上游在跑、下游等：make"
    );
    assert_eq!(
        edge(graph, gate.id.as_str(), downstream.id.as_str(), "release").state,
        "handed",
        "判通过且下游交接已解析"
    );
    // 下游开跑、上游报告带改动文件数：线是 flow，小字写第 N 份·X 文件。
    store
        .set_report_changed_count(&gate.id, &gate_report.id, 2)
        .unwrap();
    store.begin_attempt(&downstream.id, T0 + 25).unwrap();
    let response = snapshot(&store, &[], &[], T0 + 26).unwrap();
    let release = edge(
        &response.graphs[0],
        gate.id.as_str(),
        downstream.id.as_str(),
        "release",
    );
    assert_eq!(release.live.as_deref(), Some("flow"));
    assert!(
        release
            .payload
            .as_deref()
            .is_some_and(|payload| payload.contains("2 文件")),
        "{:?}",
        release.payload
    );
}

#[test]
fn a_program_gate_graph_has_program_edges_and_no_judge() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path();
    let store = Store::open(cwd.join("tasks.sqlite")).unwrap();
    let root = store.create_graph(program_gated_graph(cwd), T0).unwrap();
    store.confirm_graph(&root.id, T0 + 1).unwrap();
    let children = store.children(&root.id).unwrap();
    let (guarded, gate, downstream) = (&children[0], &children[1], &children[2]);
    let attempt = start(&store, guarded, T0 + 10);
    store
        .record_report(
            &guarded.id,
            attempt,
            report(ReportState::Ready, "查好了", None),
            T0 + 11,
        )
        .unwrap();
    let guarded = store.task(&guarded.id).unwrap().unwrap();
    let guarded_report = guarded.latest_report().cloned().unwrap();
    let claim = store
        .claim_effect(EffectKind::Launch, T0 + 12)
        .unwrap()
        .unwrap();
    store.complete_effect(&claim).unwrap();
    store
        .begin_attempt_with(
            &gate.id,
            T0 + 13,
            tasks::AttemptTrigger::GateRecheck {
                candidate: tasks::GateCandidate {
                    report_id: guarded_report.id.clone(),
                    requirement_version: guarded_report.version,
                },
            },
            vec![tasks::Handoff {
                report_id: guarded_report.id.clone(),
                requirement_version: guarded_report.version,
                summary: guarded_report.summary.clone(),
            }],
        )
        .unwrap();

    let response = snapshot(&store, &[], &[], T0 + 20).unwrap();
    let graph = &response.graphs[0];
    assert!(
        !graph.edges.iter().any(|edge| edge.kind == "needs"),
        "程序门同样不画平行的 needs"
    );
    let release = edge(graph, gate.id.as_str(), downstream.id.as_str(), "release");
    assert!(release.program, "程序门的线要标 program");
    assert_eq!(
        release.state, "waiting",
        "程序门没跑完是 waiting，不出现 judge"
    );
    assert!(!graph.edges.iter().any(|edge| edge.state == "judge"));
}

#[test]
fn unconfirmed_and_cancelled_graphs_do_not_project() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path();
    let store = Store::open(cwd.join("tasks.sqlite")).unwrap();
    let unconfirmed = store.create_graph(gated_graph(cwd), T0).unwrap();
    let cancelled = store.create_graph(gated_graph(cwd), T0 + 10).unwrap();
    store
        .cancel_graph(&cancelled.id, tasks::CancellationReason::Dismissed, T0 + 12)
        .unwrap();
    let confirmed = store.create_graph(gated_graph(cwd), T0 + 20).unwrap();
    store.confirm_graph(&confirmed.id, T0 + 21).unwrap();
    let single = store.create_task(draft(cwd, "单派一个"), T0 + 30).unwrap();

    let response = snapshot(&store, &[], &[], T0 + 40).unwrap();
    assert_eq!(response.graphs.len(), 1, "只有已确认、没取消的图进 graphs");
    assert_eq!(response.graphs[0].id, confirmed.id.as_str());
    assert!(
        !response
            .graphs
            .iter()
            .any(|graph| graph.id == unconfirmed.id.as_str() || graph.id == cancelled.id.as_str()),
        "未确认/取消的图不进 graphs"
    );
    assert!(
        response
            .tasks
            .iter()
            .any(|fact| fact.id == single.id.as_str()),
        "单派任务继续上看板"
    );
}

#[test]
fn work_facts_carry_changed_count_and_running_since() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path();
    let store = Store::open(cwd.join("tasks.sqlite")).unwrap();
    let task = ready_task(&store, cwd, "有改动", T0);
    let report_id = task.latest_report().unwrap().id.clone();
    store
        .set_report_changed_count(&task.id, &report_id, 3)
        .unwrap();
    let before = snapshot(&store, &[], &[], T0 + 10).unwrap();
    let fact = before
        .tasks
        .iter()
        .find(|fact| fact.id == task.id.as_str())
        .expect("任务事实");
    assert_eq!(fact.latest.as_ref().unwrap().changed_count, Some(3));
    assert!(fact.running_since.is_none());
    store.begin_attempt(&task.id, T0 + 10).unwrap();
    let after = snapshot(&store, &[], &[], T0 + 20).unwrap();
    let fact = after
        .tasks
        .iter()
        .find(|fact| fact.id == task.id.as_str())
        .expect("任务事实");
    assert!(
        fact.running_since.is_some(),
        "第二个 Attempt 在跑要有 started_at"
    );
    assert!(fact.running);
}

#[test]
fn cancelled_task_leaves_wait_and_keeps_cancelled_at_on_fact() {
    let (_directory, store) = open_store();
    // 有 ready 报告的任务：取消后不能再挂「接受」等你项。
    let task = ready_task(&store, Path::new("/tmp/work-cancel"), "取消任务", T0);
    store
        .cancel(&task.id, tasks::CancellationSource::User, None, T0 + 10)
        .unwrap();
    let response = snapshot(&store, &[], &[], T0 + 20).unwrap();
    let fact = response
        .tasks
        .iter()
        .find(|fact| fact.id == task.id.as_str())
        .expect("任务仍在事实里");
    assert_eq!(fact.stage, "closed");
    assert_eq!(fact.cancelled_at, Some(T0 + 10));
    assert_eq!(fact.closed_at, Some(T0 + 10));
    assert!(
        !response
            .wait
            .iter()
            .any(|item| item.task_id.as_deref() == Some(task.id.as_str())),
        "取消后等你项要离开"
    );
}

// ───────────────────────── 两条红线（D155/D160/D175） ─────────────────────────

fn line_graph(cwd: &Path, title: &str) -> NewGraph {
    NewGraph {
        root: draft(cwd, title),
        subtasks: vec![
            NewSubtask {
                task: draft(cwd, &format!("{title} 甲")),
                policy: policy(None),
                after: Vec::new(),
                milestone: false,
                program_gate: Vec::new(),
            },
            NewSubtask {
                task: draft(cwd, &format!("{title} 乙")),
                policy: policy(None),
                after: Vec::new(),
                milestone: false,
                program_gate: Vec::new(),
            },
        ],
    }
}

fn confirmed_line_graph(store: &Store, cwd: &Path, title: &str, at: i64) -> (Task, Vec<Task>) {
    let root = store.create_graph(line_graph(cwd, title), at).unwrap();
    store.confirm_graph(&root.id, at + 1).unwrap();
    while let Some(claim) = store.claim_effect(EffectKind::Launch, at + 2).unwrap() {
        store.complete_effect(&claim).unwrap();
    }
    let root = store.task(&root.id).unwrap().unwrap();
    let children = store.children(&root.id).unwrap();
    (root, children)
}

fn block(store: &Store, task: &Task, at: i64, question: &str) {
    let attempt = store.begin_attempt(&task.id, at).unwrap();
    store
        .record_report(
            &task.id,
            attempt,
            report(ReportState::Blocked, "卡住了", Some(question)),
            at + 1,
        )
        .unwrap();
    store
        .end_attempt(&task.id, attempt, at + 2, AttemptEnd::Reported)
        .unwrap();
}

fn close_ready(store: &Store, task: &Task, at: i64) {
    let attempt = store.begin_attempt(&task.id, at).unwrap();
    store
        .record_report(
            &task.id,
            attempt,
            report(ReportState::Ready, "做完了", None),
            at + 1,
        )
        .unwrap();
    store
        .end_attempt(&task.id, attempt, at + 2, AttemptEnd::Reported)
        .unwrap();
    let task = store.task(&task.id).unwrap().unwrap();
    let report = task.latest_report().cloned().unwrap();
    store.accept(&task.id, &report.id, at + 3).unwrap();
}

#[test]
fn wait_orders_by_root_line_then_waited() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-order");
    // 红线紧的图：期限早到，现在已经红了。
    let (red_root, red_children) = confirmed_line_graph(&store, cwd, "红线紧的图", T0);
    store
        .update_red_line(&red_root.id, |line| {
            line.deadline_at = Some(T0 + 1_000);
        })
        .unwrap();
    block(&store, &red_children[0], T0 + 10, "要紧的那个问你");
    // 线宽的图：同一时刻还是绿。
    let (green_root, green_children) = confirmed_line_graph(&store, cwd, "线宽的图", T0 + 1);
    store
        .update_red_line(&green_root.id, |line| {
            line.deadline_at = Some(T0 + 10_000_000);
        })
        .unwrap();
    block(&store, &green_children[0], T0 + 20, "不急的那个问你");
    let response =
        snapshot_with_settings(&store, &[], &[], T0 + 2_000, &settings::Settings::default())
            .unwrap();
    let titles: Vec<&str> = response
        .wait
        .iter()
        .map(|item| item.title.as_str())
        .collect();
    assert_eq!(
        titles.first().copied(),
        Some("红线紧的图 甲"),
        "红线紧的图先：{titles:?}"
    );
    assert_eq!(titles.get(1).copied(), Some("线宽的图 甲"));

    // 关了变色：排到有色的后面（rank 0、越过量最小）。
    store
        .update_red_line(&red_root.id, |line| {
            line.color = Some(false);
        })
        .unwrap();
    let response =
        snapshot_with_settings(&store, &[], &[], T0 + 2_000, &settings::Settings::default())
            .unwrap();
    assert_eq!(
        response.wait.first().map(|item| item.title.as_str()),
        Some("线宽的图 甲"),
        "关变色的按 rank 0 排在有线色之后"
    );
}

#[test]
fn wait_without_root_line_goes_last() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-last");
    let (green_root, green_children) = confirmed_line_graph(&store, cwd, "有线色的图", T0);
    store
        .update_red_line(&green_root.id, |line| {
            line.deadline_at = Some(T0 + 10_000_000);
        })
        .unwrap();
    block(&store, &green_children[0], T0 + 10, "有线的问你");
    // 单派任务没有线：排最后。
    let single = blocked_task(&store, cwd, "没记线的任务", T0 + 20, "没线的问你");
    let response =
        snapshot_with_settings(&store, &[], &[], T0 + 100, &settings::Settings::default()).unwrap();
    assert_eq!(
        response.wait.first().map(|item| item.title.as_str()),
        Some("有线色的图 甲")
    );
    assert_eq!(
        response.wait.last().map(|item| item.title.as_str()),
        Some("没记线的任务")
    );
    assert!(single.id.as_str() != green_root.id.as_str());
}

#[test]
fn eight_wait_kinds_have_one_fixed_order() {
    let order: Vec<u8> = [
        "control", "resume", "confirm", "answer", "paused", "judge", "accept", "update",
    ]
    .iter()
    .map(|kind| kind_priority(kind))
    .collect();
    assert_eq!(
        order,
        (0..8).collect::<Vec<u8>>(),
        "11 篇 4.2 的八种原因一条表"
    );
    assert_eq!(kind_priority("没登记的原因"), u8::MAX);
}

#[test]
fn legacy_pause_marker_does_not_become_stopped() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-paused-legacy");
    let (root, _children) = confirmed_line_graph(&store, cwd, "旧暂停标记的图", T0);
    store
        .update_red_line(&root.id, |line| {
            line.deadline_at = Some(T0 + 1_000);
            line.paused = Some(tasks::RedLinePause {
                cause: "deadline".to_owned(),
                at: T0 + 2_000,
                request_id: None,
                result: None,
            });
        })
        .unwrap();
    let response =
        snapshot_with_settings(&store, &[], &[], T0 + 2_100, &settings::Settings::default())
            .unwrap();
    assert!(
        response
            .wait
            .iter()
            .all(|item| item.kind != "paused" && item.kind != "control"),
        "旧标记不代签已停，也不生成控制等待项：{:?}",
        response.wait
    );
    let control = response
        .controls
        .iter()
        .find(|control| control.root_task_id == root.id.as_str())
        .expect("旧标记也要有控制摘要");
    assert_eq!(control.request_id, None, "旧行没有请求身份");
    assert_eq!(control.cause, "deadline");
    assert_eq!(control.at, T0 + 2_000);
    assert_eq!(control.state, "failedToSettle", "旧标记明确非成功");
    assert_eq!(control.reason, "旧记录只有原因和时间，不能确认收束");
}

#[test]
fn pending_pause_request_is_summary_only_not_a_wait() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-paused-pending");
    let (root, _children) = confirmed_line_graph(&store, cwd, "已收请求的图", T0);
    store
        .update_red_line(&root.id, |line| {
            line.deadline_at = Some(T0 + 1_000);
            line.paused = Some(tasks::RedLinePause {
                cause: "deadline".to_owned(),
                at: T0 + 2_000,
                request_id: Some("req-pending".to_owned()),
                result: None,
            });
        })
        .unwrap();
    let response =
        snapshot_with_settings(&store, &[], &[], T0 + 2_100, &settings::Settings::default())
            .unwrap();
    assert!(
        response
            .wait
            .iter()
            .all(|item| item.kind != "paused" && item.kind != "control"),
        "收到要求、还没存结果时不生成持久等待项：{:?}",
        response.wait
    );
    let control = response
        .controls
        .iter()
        .find(|control| control.root_task_id == root.id.as_str())
        .expect("已收请求要有控制摘要");
    assert_eq!(control.request_id.as_deref(), Some("req-pending"));
    assert_eq!(control.state, "pauseReceived");
    assert_eq!(control.reason, "暂停要求已保存；收束结果还没保存");
}

#[test]
fn settling_pause_request_is_summary_only_not_a_wait() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-paused-settling");
    let (root, _children) = confirmed_line_graph(&store, cwd, "正在收束的图", T0);
    store
        .update_red_line(&root.id, |line| {
            line.deadline_at = Some(T0 + 1_000);
            line.paused = Some(tasks::RedLinePause {
                cause: "deadline".to_owned(),
                at: T0 + 2_000,
                request_id: Some("req-settling".to_owned()),
                result: None,
            });
        })
        .unwrap();
    let snapshot = |settling: &HashMap<String, String>| {
        snapshot_with_usage_and_controls(
            &store,
            &[],
            &[],
            T0 + 2_100,
            &settings::Settings::default(),
            &crate::red_line::NoUsage,
            &RedLineRuntimeControls {
                pause_failures: &HashMap::new(),
                settling,
            },
        )
        .unwrap()
    };
    let mut settling = HashMap::new();
    settling.insert(root.id.as_str().to_owned(), "req-settling".to_owned());
    let response = snapshot(&settling);
    let control = response
        .controls
        .iter()
        .find(|control| control.root_task_id == root.id.as_str())
        .expect("正在收束也要有控制摘要");
    assert_eq!(control.request_id.as_deref(), Some("req-settling"));
    assert_eq!(control.cause, "deadline");
    assert_eq!(control.at, T0 + 2_000);
    assert_eq!(control.state, "settling");
    assert_eq!(control.reason, "正在收束本次暂停的在办执行；结果还没保存");
    assert!(
        response
            .wait
            .iter()
            .all(|item| item.kind != "paused" && item.kind != "control"),
        "收束中只给摘要，不生成等待用户决定项：{:?}",
        response.wait
    );

    // 不同 requestId 的运行期事实不能把已存请求读成 settling。
    settling.insert(root.id.as_str().to_owned(), "req-other".to_owned());
    let response = snapshot(&settling);
    let control = response
        .controls
        .iter()
        .find(|control| control.root_task_id == root.id.as_str())
        .unwrap();
    assert_eq!(control.state, "pauseReceived");

    // 持久结果优先于运行期收束事实。
    store
        .update_red_line(&root.id, |line| {
            line.paused.as_mut().unwrap().result = Some(tasks::RedLinePauseResult {
                outcome: tasks::RedLinePauseOutcome::Paused,
                reason: "已有结论".to_owned(),
                resources: Vec::new(),
                hosts: Vec::new(),
                gates: Vec::new(),
                milestones: Vec::new(),
            });
        })
        .unwrap();
    settling.insert(root.id.as_str().to_owned(), "req-settling".to_owned());
    let response = snapshot(&settling);
    let control = response
        .controls
        .iter()
        .find(|control| control.root_task_id == root.id.as_str())
        .unwrap();
    assert_eq!(control.state, "paused");
    assert_eq!(control.reason, "已有结论");
}

#[test]
fn settled_pause_result_drives_the_original_paused_or_control_wait() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-paused-settled");
    let (root, _children) = confirmed_line_graph(&store, cwd, "已收束的图", T0);
    let pause = tasks::RedLinePause {
        cause: "deadline".to_owned(),
        at: T0 + 2_000,
        request_id: Some("req-settled".to_owned()),
        result: Some(tasks::RedLinePauseResult {
            outcome: tasks::RedLinePauseOutcome::Paused,
            reason: "原后台作业已结束".to_owned(),
            resources: Vec::new(),
            hosts: Vec::new(),
            gates: Vec::new(),
            milestones: Vec::new(),
        }),
    };
    store
        .update_red_line(&root.id, |line| {
            line.deadline_at = Some(T0 + 1_000);
            line.paused = Some(pause.clone());
        })
        .unwrap();
    let response =
        snapshot_with_settings(&store, &[], &[], T0 + 2_100, &settings::Settings::default())
            .unwrap();
    let control = response
        .controls
        .iter()
        .find(|control| control.root_task_id == root.id.as_str())
        .expect("已收束也要有控制摘要");
    assert_eq!(control.state, "paused");
    assert_eq!(control.reason, "原后台作业已结束");
    let item = response
        .wait
        .iter()
        .find(|item| item.kind == "paused")
        .expect("确认已暂停要走原原因第 4 条");
    assert_eq!(item.task_id.as_deref(), Some(root.id.as_str()));
    assert_eq!(item.need, "花费到了上限或到了硬期限，已暂停");
    assert_eq!(item.at, T0 + 2_000);
    assert_eq!(item.body, "到了硬期限，程序把它停了");
    assert!(
        !item.body.contains("接着做") && !item.body.contains("改线") && !item.body.contains("取消"),
        "已暂停正文只说实际触发原因，不承诺本切片未实现的接续/改线：{}",
        item.body
    );

    // cost 触发走同一族文案，同样只说实际原因。
    store
        .update_red_line(&root.id, |line| {
            line.paused.as_mut().unwrap().cause = "cost".to_owned();
        })
        .unwrap();
    let response =
        snapshot_with_settings(&store, &[], &[], T0 + 2_100, &settings::Settings::default())
            .unwrap();
    let cost_item = response
        .wait
        .iter()
        .find(|item| item.kind == "paused")
        .expect("cost 已暂停等待项");
    assert_eq!(cost_item.body, "花费到了上限，程序把它停了");
    assert!(
        !cost_item.body.contains("接着做")
            && !cost_item.body.contains("改线")
            && !cost_item.body.contains("取消"),
        "cost 已暂停正文只说实际触发原因：{}",
        cost_item.body
    );

    // 同一行换成失败结果：不进 paused，改走原优先级 1 的 control，原因用公共摘要。
    store
        .update_red_line(&root.id, |line| {
            line.paused = Some(tasks::RedLinePause {
                result: Some(tasks::RedLinePauseResult {
                    outcome: tasks::RedLinePauseOutcome::FailedToSettle,
                    reason: "原后台作业已结束；其余执行的收束结果还不能确认".to_owned(),
                    resources: Vec::new(),
                    hosts: Vec::new(),
                    gates: Vec::new(),
                    milestones: Vec::new(),
                }),
                ..pause.clone()
            });
        })
        .unwrap();
    let response =
        snapshot_with_settings(&store, &[], &[], T0 + 2_100, &settings::Settings::default())
            .unwrap();
    assert!(
        response.wait.iter().all(|item| item.kind != "paused"),
        "失败结果不能显示已暂停：{:?}",
        response.wait
    );
    let item = response
        .wait
        .iter()
        .find(|item| item.kind == "control")
        .expect("失败结果要派生控制等待项");
    assert_eq!(item.need, "控制结果待确认");
    assert_eq!(item.body, "原后台作业已结束；其余执行的收束结果还不能确认");
    let control = response
        .controls
        .iter()
        .find(|control| control.root_task_id == root.id.as_str())
        .unwrap();
    assert_eq!(control.state, "failedToSettle");
    assert_eq!(control.reason, item.body);

    // 效果未明同样走 control：自动准入关了，但不能写「程序把它停了」。
    store
        .update_red_line(&root.id, |line| {
            line.paused = Some(tasks::RedLinePause {
                result: Some(tasks::RedLinePauseResult {
                    outcome: tasks::RedLinePauseOutcome::PausedWithUnresolvedEffects,
                    reason: "原后台作业已结束；外部动作的终态还没确认".to_owned(),
                    resources: Vec::new(),
                    hosts: Vec::new(),
                    gates: Vec::new(),
                    milestones: Vec::new(),
                }),
                ..pause.clone()
            });
        })
        .unwrap();
    let response =
        snapshot_with_settings(&store, &[], &[], T0 + 2_100, &settings::Settings::default())
            .unwrap();
    let control = response
        .controls
        .iter()
        .find(|control| control.root_task_id == root.id.as_str())
        .expect("效果未明也要有控制摘要");
    assert_eq!(control.state, "pausedWithUnresolvedEffects");
    let item = response
        .wait
        .iter()
        .find(|item| item.kind == "control")
        .expect("效果未明要派生控制等待项");
    assert_eq!(item.need, "控制结果待确认");
    assert_eq!(item.body, "原后台作业已结束；外部动作的终态还没确认");
    assert!(
        response.wait.iter().all(|item| item.kind != "paused"),
        "效果未明不能显示已暂停：{:?}",
        response.wait
    );
}

#[test]
fn runtime_pause_write_failure_is_explicit_and_not_a_persistent_wait() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-paused-write-failed");
    let (root, _children) = confirmed_line_graph(&store, cwd, "写失败暂停的图", T0);
    let mut failures = HashMap::new();
    failures.insert(
        root.id.as_str().to_owned(),
        crate::work::RedLinePauseFailureFact {
            kind: crate::work::RedLinePauseFailureKind::RequestWrite,
            cause: "deadline".to_owned(),
            at: T0 + 2_000,
            request_id: "req-write-failed".to_owned(),
        },
    );
    let response = snapshot_with_usage_and_controls(
        &store,
        &[],
        &[],
        T0 + 2_100,
        &settings::Settings::default(),
        &crate::red_line::NoUsage,
        &RedLineRuntimeControls {
            pause_failures: &failures,
            settling: &HashMap::new(),
        },
    )
    .unwrap();
    let control = response
        .controls
        .iter()
        .find(|control| control.root_task_id == root.id.as_str())
        .expect("请求写失败也要能读本次操作摘要");
    assert_eq!(control.request_id.as_deref(), Some("req-write-failed"));
    assert_eq!(control.state, "failedToSettle");
    assert_eq!(control.reason, "暂停没能持久保存");
    assert!(
        response
            .wait
            .iter()
            .all(|item| item.kind != "paused" && item.kind != "control"),
        "写失败不能伪造持久等待项：{:?}",
        response.wait
    );
}

#[test]
fn runtime_pause_result_write_failure_overrides_projection_only_for_same_request() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-paused-result-write-failed");
    let (root, _children) = confirmed_line_graph(&store, cwd, "结果写失败暂停的图", T0);
    let pause = tasks::RedLinePause {
        cause: "deadline".to_owned(),
        at: T0 + 2_000,
        request_id: Some("req-result-write-failed".to_owned()),
        result: None,
    };
    store
        .update_red_line(&root.id, |line| {
            line.deadline_at = Some(T0 + 1_000);
            line.paused = Some(pause.clone());
        })
        .unwrap();
    let mut failures = HashMap::new();
    failures.insert(
        root.id.as_str().to_owned(),
        crate::work::RedLinePauseFailureFact {
            kind: crate::work::RedLinePauseFailureKind::ResultWrite,
            cause: "deadline".to_owned(),
            at: T0 + 2_000,
            request_id: "req-result-write-failed".to_owned(),
        },
    );
    // 同一请求的结果写失败优先于运行期收束摘要。
    let mut settling = HashMap::new();
    settling.insert(
        root.id.as_str().to_owned(),
        "req-result-write-failed".to_owned(),
    );
    let response = snapshot_with_usage_and_controls(
        &store,
        &[],
        &[],
        T0 + 2_100,
        &settings::Settings::default(),
        &crate::red_line::NoUsage,
        &RedLineRuntimeControls {
            pause_failures: &failures,
            settling: &settling,
        },
    )
    .unwrap();
    let control = response
        .controls
        .iter()
        .find(|control| control.root_task_id == root.id.as_str())
        .expect("结果写失败也要保留同一暂停摘要");
    assert_eq!(
        control.request_id.as_deref(),
        Some("req-result-write-failed")
    );
    assert_eq!(control.state, "failedToSettle");
    assert_eq!(control.reason, "暂停结果没能持久保存；收束结果待确认");
    assert!(
        response
            .wait
            .iter()
            .all(|item| item.kind != "paused" && item.kind != "control"),
        "结果写失败不能生成伪持久等待项：{:?}",
        response.wait
    );

    // 不同 requestId 的旧失败事实不能覆盖这一条暂停。
    failures.insert(
        root.id.as_str().to_owned(),
        crate::work::RedLinePauseFailureFact {
            kind: crate::work::RedLinePauseFailureKind::ResultWrite,
            cause: "deadline".to_owned(),
            at: T0 + 2_000,
            request_id: "req-other".to_owned(),
        },
    );
    let response = snapshot_with_usage_and_controls(
        &store,
        &[],
        &[],
        T0 + 2_100,
        &settings::Settings::default(),
        &crate::red_line::NoUsage,
        &RedLineRuntimeControls {
            pause_failures: &failures,
            settling: &settling,
        },
    )
    .unwrap();
    let control = response
        .controls
        .iter()
        .find(|control| control.root_task_id == root.id.as_str())
        .unwrap();
    assert_eq!(
        control.state, "settling",
        "不同 requestId 的旧失败事实不能覆盖同一已存请求的收束摘要"
    );
    assert_eq!(control.reason, "正在收束本次暂停的在办执行；结果还没保存");
}

#[test]
fn effective_line_follows_defaults_unless_overridden() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-defaults");
    let (root, _children) = confirmed_line_graph(&store, cwd, "跟默认的图", T0);
    store
        .update_red_line(&root.id, |line| {
            line.deadline_at = Some(T0 + 60_000);
            line.yellow_pct = Some(10);
        })
        .unwrap();
    let mut defaults = settings::Settings::default();
    defaults.exec.yellow_pct = 55;
    defaults.exec.red_pct = 88;
    defaults.exec.color = false;
    let root = store.task(&root.id).unwrap().unwrap();
    let line = crate::red_line::effective_line(&root, &defaults);
    assert_eq!(line.yellow_pct, 10, "单独改过的阈值不动");
    assert_eq!(line.red_pct, 88, "没改过的跟设置默认");
    assert!(!line.color, "没改过的提醒/变色跟设置默认");
    assert_eq!(
        line.owned,
        vec!["deadline".to_owned(), "yellowPct".to_owned()]
    );

    store
        .update_red_line(&root.id, |line| {
            line.color = Some(true);
        })
        .unwrap();
    let root = store.task(&root.id).unwrap().unwrap();
    let line = crate::red_line::effective_line(&root, &defaults);
    assert!(line.color, "单独改过的盖过设置默认");
}

#[test]
fn graph_progress_counts_closed_leaves() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-progress");
    let (root, children) = confirmed_line_graph(&store, cwd, "进度图", T0);
    close_ready(&store, &children[0], T0 + 10);
    let all = store.all_tasks().unwrap();
    let progress = crate::red_line::graph_progress(&all, root.id.as_str()).expect("有叶子就有进度");
    assert_eq!(progress.done, 1);
    assert_eq!(progress.total, 2);
}

#[test]
fn launch_order_prefers_tight_line_then_started() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-seat");
    // A：红线紧、没开跑；B：线宽、已经开跑。
    let (tight, tight_children) = confirmed_line_graph(&store, cwd, "紧的图", T0);
    store
        .update_red_line(&tight.id, |line| {
            line.deadline_at = Some(T0 + 1_000);
        })
        .unwrap();
    block(&store, &tight_children[0], T0 + 10, "紧的问你");
    let (loose, loose_children) = confirmed_line_graph(&store, cwd, "宽的图", T0 + 1);
    store
        .update_red_line(&loose.id, |line| {
            line.deadline_at = Some(T0 + 10_000_000);
        })
        .unwrap();
    block(&store, &loose_children[0], T0 + 20, "宽的问你");
    let all = store.all_tasks().unwrap();
    let settings = settings::Settings::default();
    let order_of = |root: &Task| {
        let members: Vec<&Task> = all
            .iter()
            .filter(|task| crate::red_line::is_under(task, &all, root.id.as_str()))
            .collect();
        crate::red_line::launch_order(
            root,
            &members,
            &all,
            &settings,
            &crate::red_line::NoUsage,
            T0 + 2_000,
        )
    };
    let tight = store.task(&tight.id).unwrap().unwrap();
    let loose = store.task(&loose.id).unwrap().unwrap();
    assert!(
        order_of(&tight) > order_of(&loose),
        "红的先：{:?} vs {:?}",
        order_of(&tight),
        order_of(&loose)
    );

    // 同色时新开的排在已开跑的后面：C 没有 Attempt，D 有。
    let (new_root, _) = confirmed_line_graph(&store, cwd, "新图", T0 + 30);
    store
        .update_red_line(&new_root.id, |line| {
            line.deadline_at = Some(T0 + 10_000_000);
        })
        .unwrap();
    let new_root = store.task(&new_root.id).unwrap().unwrap();
    let d = store
        .create_task(draft(cwd, "已开跑的单派"), T0 + 40)
        .unwrap();
    store
        .update_red_line(&d.id, |line| {
            line.deadline_at = Some(T0 + 10_000_000);
        })
        .unwrap();
    while let Some(claim) = store.claim_effect(EffectKind::Launch, T0 + 41).unwrap() {
        store.complete_effect(&claim).unwrap();
    }
    store.begin_attempt(&d.id, T0 + 42).unwrap();
    let d = store.task(&d.id).unwrap().unwrap();
    let all = store.all_tasks().unwrap();
    let order_of = |root: &Task| {
        let members: Vec<&Task> = all
            .iter()
            .filter(|task| crate::red_line::is_under(task, &all, root.id.as_str()))
            .collect();
        crate::red_line::launch_order(
            root,
            &members,
            &all,
            &settings,
            &crate::red_line::NoUsage,
            T0 + 100,
        )
    };
    assert!(
        order_of(&d) > order_of(&new_root),
        "已开跑的排在没开跑的前面"
    );
}

/// 固定用量源：按任务 id 给用量，没配的当没用量。
struct FixedUsage(Vec<(String, crate::red_line::TaskUsage)>);

impl crate::red_line::UsageSource for FixedUsage {
    fn usage_of(&self, task: &Task) -> crate::red_line::TaskUsage {
        self.0
            .iter()
            .find(|(id, _)| id == task.id.as_str())
            .map(|(_, usage)| *usage)
            .unwrap_or_default()
    }
}

fn cents(known: i64, unpriced: bool) -> crate::red_line::TaskUsage {
    crate::red_line::TaskUsage {
        tokens: 100,
        cost_cents: Some(known),
        unpriced,
    }
}

#[test]
fn cost_line_participates_when_known_and_stays_unknown_when_not() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-cost");
    let (root, children) = confirmed_line_graph(&store, cwd, "花费线图", T0);
    store
        .update_red_line(&root.id, |line| {
            line.cost_limit_cents = Some(100);
            line.deadline_at = Some(T0 + 100 * 86_400_000);
        })
        .unwrap();
    let root = store.task(&root.id).unwrap().unwrap();
    let all = store.all_tasks().unwrap();
    let members: Vec<&Task> = all
        .iter()
        .filter(|task| crate::red_line::is_under(task, &all, root.id.as_str()))
        .collect();
    let settings = settings::Settings::default();

    // 部分未知：已知 80 分（下限）照常参与变色；1 层缺价格。
    let usage = FixedUsage(vec![
        (root.id.as_str().to_owned(), cents(80, false)),
        (children[0].id.as_str().to_owned(), cents(0, true)),
    ]);
    let line = crate::red_line::line_fact(&root, &members, &all, &settings, &usage, T0 + 1_000);
    assert_eq!(line.cost_pct, Some(80));
    assert_eq!(line.cost_cents, Some(80));
    assert_eq!(line.cost_unknown, 1);
    assert_eq!(line.zone, "red", "花费线 80% 过红点");
    let cost = crate::red_line::cost_used_pct(
        line.cost_limit_cents,
        crate::red_line::root_usage(&members, &usage),
    );

    // 全部未知：花费线写「未知」、不参与变色；时间线还远，所以还是绿。
    let empty = FixedUsage(Vec::new());
    let line = crate::red_line::line_fact(&root, &members, &all, &settings, &empty, T0 + 1_000);
    assert_eq!(line.cost_pct, None);
    assert_eq!(line.cost_cents, None);
    assert_eq!(line.zone, "green");
    assert!(cost.is_some());
}

#[test]
fn pause_cause_takes_whichever_line_is_hit_first() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-pause-cause");
    let (root, _children) = confirmed_line_graph(&store, cwd, "暂停判定图", T0);
    store
        .update_red_line(&root.id, |line| {
            line.cost_limit_cents = Some(100);
            line.deadline_at = Some(T0 + 10_000);
        })
        .unwrap();
    let root = store.task(&root.id).unwrap().unwrap();
    let line = crate::red_line::effective_line(&root, &settings::Settings::default());
    let none = crate::red_line::RootUsage::default();
    assert_eq!(crate::red_line::pause_cause(&line, none, T0 + 1), None);
    // 硬期限先到。
    assert_eq!(
        crate::red_line::pause_cause(&line, none, T0 + 20_000),
        Some("deadline")
    );
    // 花费到上限（已知下限 100 = 上限）；期限还没到。
    let spent = crate::red_line::RootUsage {
        cost_cents: Some(100),
        unpriced: 0,
        tokens: 100,
    };
    assert_eq!(
        crate::red_line::pause_cause(&line, spent, T0 + 1),
        Some("cost")
    );
    // 花费未知不误暂停。
    assert_eq!(crate::red_line::pause_cause(&line, none, T0 + 1), None);
}

#[test]
fn crossing_notices_send_once_per_line_threshold() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-notice");
    let (root, _children) = confirmed_line_graph(&store, cwd, "提醒图", T0);
    store
        .update_red_line(&root.id, |line| {
            line.notify = Some(true);
        })
        .unwrap();
    let root = store.task(&root.id).unwrap().unwrap();
    let line = crate::red_line::effective_line(&root, &settings::Settings::default());
    // 两条线都到红点：第一次发 yellow/red 各一条（共 4 条）。
    let crossed = crate::red_line::crossed_notices(&[], &line, Some(80.0), Some(80.0), 0.0);
    assert_eq!(crossed.len(), 4, "时间线和花费线各越过黄红：{crossed:?}");
    // 已发过的键不再发。
    let notified: Vec<String> = crossed.iter().map(|(key, _)| key.clone()).collect();
    let again = crate::red_line::crossed_notices(&notified, &line, Some(85.0), Some(85.0), 0.0);
    assert!(again.is_empty(), "来回抖动不再发：{again:?}");
    // 关了提醒就一条都不发。
    store
        .update_red_line(&root.id, |line| {
            line.notify = Some(false);
        })
        .unwrap();
    let root = store.task(&root.id).unwrap().unwrap();
    let line = crate::red_line::effective_line(&root, &settings::Settings::default());
    assert!(
        crate::red_line::crossed_notices(&[], &line, Some(80.0), Some(80.0), 0.0).is_empty(),
        "提醒开关关了不发"
    );
}

#[test]
fn task_chat_usage_splits_done_and_busy_time() {
    let (_directory, store) = open_store();
    let cwd = Path::new("/tmp/work-line-usage-view");
    let (root, children) = confirmed_line_graph(&store, cwd, "用量头部图", T0);
    close_ready(&store, &children[0], T0 + 10);
    let all = store.all_tasks().unwrap();
    let usage = FixedUsage(vec![
        (root.id.as_str().to_owned(), cents(120, false)),
        (children[0].id.as_str().to_owned(), cents(30, false)),
    ]);
    let root = store.task(&root.id).unwrap().unwrap();
    let members: Vec<&Task> = all
        .iter()
        .filter(|task| crate::red_line::is_under(task, &all, root.id.as_str()))
        .collect();
    let view = crate::red_line::task_usage_view(&root, &members, &all, &usage);
    assert_eq!(view.cost_cents, Some(150), "总任务各层合计");
    assert_eq!(view.done, Some(1));
    assert_eq!(view.total, Some(2));
}

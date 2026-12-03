//! 十三条检查各一例 + 一键补 + 能做成的事的基本形状。

use crate::graph::{checks, derive_values, fix_all, fix_issue};
use crate::model::{
    FlowAsk, FlowDod, FlowEdge, FlowFreq, FlowGraph, FlowIn, FlowJoinMode, FlowLine, FlowNode,
    FlowNodeKind, FlowOut, FlowOutcome, FlowRef, FlowSchedule, FlowStartMode,
};

fn node(id: &str, kind: FlowNodeKind, name: &str) -> FlowNode {
    FlowNode {
        id: id.to_owned(),
        kind,
        name: name.to_owned(),
        lines: vec!["s1".to_owned()],
        position: None,
        who: Vec::new(),
        skills: Vec::new(),
        recv: String::new(),
        give: String::new(),
        dod: Vec::new(),
        fan: String::new(),
        limit: None,
        rhythm: String::new(),
        note: String::new(),
        user: false,
        ext: false,
        loop_: None,
        members: Vec::new(),
        rule: String::new(),
        fail: String::new(),
        join: None,
        start: None,
        ins: Vec::new(),
        outs: Vec::new(),
        outcomes: Vec::new(),
        ask: None,
        over: None,
        on_fail: None,
        goal: String::new(),
        goal_by: None,
        schedule: None,
        vars: Vec::new(),
        result: Vec::new(),
        auto: None,
    }
}

fn edge(id: &str, source: &str, target: &str) -> FlowEdge {
    FlowEdge {
        id: id.to_owned(),
        source: source.to_owned(),
        target: target.to_owned(),
        line_id: "s1".to_owned(),
        line_ids: None,
        outcome: None,
    }
}

fn graph(nodes: Vec<FlowNode>, edges: Vec<FlowEdge>) -> FlowGraph {
    FlowGraph {
        lines: vec![FlowLine {
            id: "s1".to_owned(),
            index: 1,
            name: "一件事".to_owned(),
            what: String::new(),
            color: "#1AA3BA".to_owned(),
        }],
        nodes,
        edges,
    }
}

fn ids(graph: &FlowGraph) -> Vec<String> {
    checks(graph)
        .errors
        .into_iter()
        .map(|issue| issue.id)
        .collect()
}

fn has(graph: &FlowGraph, prefix: &str) -> bool {
    ids(graph).iter().any(|id| id.starts_with(prefix))
}

fn fix(graph: &FlowGraph, id: &str) -> FlowGraph {
    let issue = checks(graph)
        .errors
        .into_iter()
        .find(|issue| issue.id == id)
        .unwrap_or_else(|| panic!("没有找到检查项：{id}；现有：{:?}", ids(graph)));
    fix_issue(graph, &issue)
}

#[test]
fn unconnected_step_is_reported_and_can_be_deleted() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let mut lonely = node("lonely", FlowNodeKind::Station, "没人连的站");
    lonely.who = vec!["Kind".to_owned()];
    lonely.give = "结果".to_owned();
    let g = graph(
        vec![start, lonely, node("end", FlowNodeKind::End, "终点")],
        Vec::new(),
    );
    assert!(has(&g, "connect:lonely"), "{:?}", ids(&g));
    let fixed = fix(&g, "connect:lonely");
    assert!(fixed.nodes.iter().all(|item| item.id != "lonely"));
}

#[test]
fn step_without_end_is_reported_and_connected() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let mut step = node("a", FlowNodeKind::Station, "一站");
    step.who = vec!["Kind".to_owned()];
    step.give = "东西".to_owned();
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(vec![start, step, end], vec![edge("e1", "start", "a")]);
    assert!(has(&g, "end:a"), "{:?}", ids(&g));
    let fixed = fix(&g, "end:a");
    assert!(
        fixed
            .edges
            .iter()
            .any(|item| item.source == "a" && item.target == "end")
    );
}

#[test]
fn gate_without_members_is_reported_and_gets_one() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let mut gate = node("g", FlowNodeKind::Gate, "审读");
    gate.rule = "两人都过".to_owned();
    gate.give = "意见".to_owned();
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(
        vec![start, gate, end],
        vec![edge("e1", "start", "g"), edge("e2", "g", "end")],
    );
    assert!(has(&g, "members:g"), "{:?}", ids(&g));
    let fixed = fix(&g, "members:g");
    assert!(
        !fixed
            .nodes
            .iter()
            .find(|item| item.id == "g")
            .unwrap()
            .members
            .is_empty()
    );
}

#[test]
fn station_without_who_is_reported_and_gets_kind() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let step = node("a", FlowNodeKind::Station, "一站");
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(
        vec![start, step, end],
        vec![edge("e1", "start", "a"), edge("e2", "a", "end")],
    );
    assert!(has(&g, "who:a"), "{:?}", ids(&g));
    let fixed = fix(&g, "who:a");
    assert_eq!(
        fixed.nodes.iter().find(|item| item.id == "a").unwrap().who,
        vec!["Kind"]
    );
}

#[test]
fn step_without_handoff_is_reported_and_filled() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let mut step = node("a", FlowNodeKind::Station, "一站");
    step.who = vec!["Kind".to_owned()];
    let mut next = node("b", FlowNodeKind::Station, "二站");
    next.who = vec!["Kind".to_owned()];
    next.give = "结果".to_owned();
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(
        vec![start, step, next, end],
        vec![
            edge("e1", "start", "a"),
            edge("e2", "a", "b"),
            edge("e3", "b", "end"),
        ],
    );
    assert!(has(&g, "give:a"), "{:?}", ids(&g));
    let fixed = fix(&g, "give:a");
    assert!(
        !fixed
            .nodes
            .iter()
            .find(|item| item.id == "a")
            .unwrap()
            .give
            .is_empty()
    );
}

#[test]
fn external_step_needs_ask_before_and_fix_inserts_one() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let mut step = node("a", FlowNodeKind::Station, "发出去");
    step.who = vec!["Kind".to_owned()];
    step.give = "发布链接".to_owned();
    step.ext = true;
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(
        vec![start, step, end],
        vec![edge("e1", "start", "a"), edge("e2", "a", "end")],
    );
    assert!(has(&g, "ext:a"), "{:?}", ids(&g));
    let fixed = fix(&g, "ext:a");
    assert!(
        fixed
            .nodes
            .iter()
            .any(|item| item.kind == FlowNodeKind::Ask && item.name == "确认发出去")
    );
}

#[test]
fn back_edge_without_max_is_reported_and_gets_three() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let mut first = node("a", FlowNodeKind::Station, "一站");
    first.who = vec!["Kind".to_owned()];
    first.give = "东西".to_owned();
    let mut gate = node("g", FlowNodeKind::Gate, "门");
    gate.members = vec!["reviewer".to_owned()];
    gate.give = "意见".to_owned();
    let mut retry = FlowEdge {
        id: "back".to_owned(),
        source: "g".to_owned(),
        target: "a".to_owned(),
        line_id: "s1".to_owned(),
        line_ids: None,
        outcome: Some("no".to_owned()),
    };
    retry.outcome = Some("no".to_owned());
    gate.outcomes = vec![FlowOutcome {
        id: "no".to_owned(),
        label: "没过".to_owned(),
        when: "有意见".to_owned(),
        max: None,
        by: None,
    }];
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(
        vec![start, first, gate, end],
        vec![
            edge("e1", "start", "a"),
            edge("e2", "a", "g"),
            retry,
            edge("e4", "g", "end"),
        ],
    );
    assert!(has(&g, "backmax:g:no"), "{:?}", ids(&g));
    let fixed = fix(&g, "backmax:g:no");
    let outcome = &fixed
        .nodes
        .iter()
        .find(|item| item.id == "g")
        .unwrap()
        .outcomes[0];
    assert_eq!(outcome.max, Some(3));
}

#[test]
fn join_without_rule_is_reported_and_defaults_to_all() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let join = node("j", FlowNodeKind::Join, "汇合");
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(
        vec![start, join, end],
        vec![edge("e1", "start", "j"), edge("e2", "j", "end")],
    );
    assert!(has(&g, "join:j"), "{:?}", ids(&g));
    let fixed = fix(&g, "join:j");
    assert_eq!(
        fixed.nodes.iter().find(|item| item.id == "j").unwrap().join,
        Some(FlowJoinMode::All)
    );
}

#[test]
fn fork_without_join_is_reported_and_a_join_is_added() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let mut fork = node("f", FlowNodeKind::Station, "分叉");
    fork.who = vec!["Kind".to_owned()];
    fork.give = "两份".to_owned();
    let mut left = node("l", FlowNodeKind::Station, "左");
    left.who = vec!["Kind".to_owned()];
    left.give = "左结果".to_owned();
    let mut right = node("r", FlowNodeKind::Station, "右");
    right.who = vec!["Kind".to_owned()];
    right.give = "右结果".to_owned();
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(
        vec![start, fork, left, right, end],
        vec![
            edge("e1", "start", "f"),
            edge("e2", "f", "l"),
            edge("e3", "f", "r"),
            edge("e4", "l", "end"),
            edge("e5", "r", "end"),
        ],
    );
    assert!(has(&g, "fork:f"), "{:?}", ids(&g));
    let fixed = fix(&g, "fork:f");
    assert!(
        fixed
            .nodes
            .iter()
            .any(|item| item.kind == FlowNodeKind::Join)
    );
}

#[test]
fn cycle_is_reported_and_the_back_edge_can_be_cut() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let mut a = node("a", FlowNodeKind::Station, "甲");
    a.who = vec!["Kind".to_owned()];
    a.give = "甲的结果".to_owned();
    let mut b = node("b", FlowNodeKind::Station, "乙");
    b.who = vec!["Kind".to_owned()];
    b.give = "乙的结果".to_owned();
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(
        vec![start, a, b, end],
        vec![
            edge("e1", "start", "a"),
            edge("e2", "a", "b"),
            edge("e3", "b", "a"),
            edge("e4", "b", "end"),
        ],
    );
    let cycle = ids(&g)
        .into_iter()
        .find(|id| id.starts_with("cycle:"))
        .expect("要有成环检查");
    let fixed = fix(&g, &cycle);
    assert!(!ids(&fixed).iter().any(|id| id.starts_with("cycle:")));
}

#[test]
fn missing_reference_is_reported_and_can_be_removed() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let mut pick = node("pick", FlowNodeKind::Station, "选题");
    pick.who = vec!["Kind".to_owned()];
    pick.outs = vec![FlowOut {
        name: "选题单".to_owned(),
        desc: String::new(),
        list: true,
        by: None,
    }];
    let mut collect = node("collect", FlowNodeKind::Stack, "二次收集");
    collect.who = vec!["Kind".to_owned()];
    collect.give = "收集结果".to_owned();
    collect.over = Some(FlowRef {
        node: "pick".to_owned(),
        out: "选题单".to_owned(),
    });
    let end = node("end", FlowNodeKind::End, "终点");
    let mut g = graph(
        vec![start, pick, collect, end],
        vec![
            edge("e1", "start", "pick"),
            edge("e2", "pick", "collect"),
            edge("e3", "collect", "end"),
        ],
    );
    assert!(!has(&g, "ref:collect"));
    g.nodes
        .iter_mut()
        .find(|item| item.id == "pick")
        .unwrap()
        .outs
        .clear();
    let issue = checks(&g)
        .errors
        .into_iter()
        .find(|issue| issue.id.starts_with("ref:collect"))
        .expect("删掉被引用的输出后要报引用不在了");
    assert!(issue.message.contains("不在了"));
    let fixed = fix_issue(&g, &issue);
    assert!(
        fixed
            .nodes
            .iter()
            .find(|item| item.id == "collect")
            .unwrap()
            .over
            .is_none()
    );
}

#[test]
fn stack_without_list_is_reported_and_can_take_upstream_list() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let mut pick = node("pick", FlowNodeKind::Station, "选题");
    pick.who = vec!["Kind".to_owned()];
    pick.outs = vec![FlowOut {
        name: "选题单".to_owned(),
        desc: String::new(),
        list: true,
        by: None,
    }];
    let mut expand = node("expand", FlowNodeKind::Stack, "逐条展开");
    expand.who = vec!["Kind".to_owned()];
    expand.give = "每份结果".to_owned();
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(
        vec![start, pick, expand, end],
        vec![
            edge("e1", "start", "pick"),
            edge("e2", "pick", "expand"),
            edge("e3", "expand", "end"),
        ],
    );
    assert!(has(&g, "over:expand"), "{:?}", ids(&g));
    let fixed = fix(&g, "over:expand");
    assert_eq!(
        fixed
            .nodes
            .iter()
            .find(|item| item.id == "expand")
            .unwrap()
            .over,
        Some(FlowRef {
            node: "pick".to_owned(),
            out: "选题单".to_owned()
        })
    );
}

#[test]
fn cron_start_without_time_is_reported_and_fixed_to_nine() {
    let mut start = node("start", FlowNodeKind::Start, "每天开");
    start.start = Some(FlowStartMode::Cron);
    start.rhythm = "每天".to_owned();
    start.schedule = Some(FlowSchedule {
        freq: FlowFreq::Day,
        every: None,
        time: String::new(),
        days: Vec::new(),
        cron: String::new(),
        tz: "Asia/Shanghai".to_owned(),
    });
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(vec![start, end], vec![edge("e1", "start", "end")]);
    assert!(has(&g, "schedule:start"), "{:?}", ids(&g));
    let fixed = fix(&g, "schedule:start");
    let schedule = fixed
        .nodes
        .iter()
        .find(|item| item.id == "start")
        .unwrap()
        .schedule
        .as_ref()
        .unwrap();
    assert_eq!(schedule.time, "09:00");
}

#[test]
fn fix_all_clears_a_small_broken_flow() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let mut step = node("a", FlowNodeKind::Station, "一站");
    step.who = vec!["Kind".to_owned()];
    let mut gate = node("g", FlowNodeKind::Gate, "门");
    gate.give = "意见".to_owned();
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(
        vec![start, step, gate, end],
        vec![
            edge("e1", "start", "a"),
            edge("e2", "a", "g"),
            edge("e3", "g", "end"),
        ],
    );
    let fixed = fix_all(&g);
    let left = checks(&fixed).errors;
    assert!(left.is_empty(), "一键补后还有：{:?}", left);
}

#[test]
fn values_derive_from_one_start() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    start.goal = "核对定价".to_owned();
    start.goal_by = Some("kind".to_owned());
    let mut step = node("a", FlowNodeKind::Station, "收集");
    step.who = vec!["Kind".to_owned()];
    step.recv = "来源清单".to_owned();
    step.give = "原始条目".to_owned();
    let mut end = node("end", FlowNodeKind::End, "终点");
    end.result = vec![FlowIn {
        name: "对比表".to_owned(),
        ref_: Some(FlowRef {
            node: "a".to_owned(),
            out: "原始条目".to_owned(),
        }),
        text: None,
        by: None,
    }];
    let g = graph(
        vec![start, step, end],
        vec![edge("e1", "start", "a"), edge("e2", "a", "end")],
    );
    let (derived, values) = derive_values(&g, "定价流程").unwrap();
    assert_eq!(values.len(), 1);
    assert_eq!(values[0].name, "核对定价");
    assert_eq!(values[0].takes, "");
    assert_eq!(values[0].gives, "对比表");
    assert_eq!(values[0].steps, vec!["a"]);
    assert_eq!(derived.lines.len(), 1);
    assert_eq!(
        derived
            .nodes
            .iter()
            .find(|item| item.id == "a")
            .unwrap()
            .lines,
        vec!["start"]
    );
}

#[test]
fn ask_before_external_step_counts_as_confirmation() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    let mut ask = node("ask", FlowNodeKind::Ask, "确认");
    ask.ask = Some(FlowAsk {
        show: "看一眼".to_owned(),
        fields: Vec::new(),
        days: 3,
    });
    ask.outcomes = vec![FlowOutcome {
        id: "ok".to_owned(),
        label: "发".to_owned(),
        when: String::new(),
        max: None,
        by: None,
    }];
    let mut step = node("a", FlowNodeKind::Station, "发出去");
    step.who = vec!["Kind".to_owned()];
    step.give = "链接".to_owned();
    step.ext = true;
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(
        vec![start, ask, step, end],
        vec![
            edge("e1", "start", "ask"),
            edge("e2", "ask", "a"),
            edge("e3", "a", "end"),
        ],
    );
    assert!(!has(&g, "ext:a"), "{:?}", ids(&g));
}

#[test]
fn dod_and_ask_fields_round_trip() {
    let mut start = node("start", FlowNodeKind::Start, "起点");
    start.start = Some(FlowStartMode::Manual);
    start.vars = vec![crate::model::FlowVar {
        name: "主题".to_owned(),
        type_: "文字".to_owned(),
        required: true,
        by: Some("kind".to_owned()),
        value: None,
    }];
    let mut step = node("a", FlowNodeKind::Station, "写");
    step.who = vec!["Kind".to_owned()];
    step.give = "稿子".to_owned();
    step.dod = vec![FlowDod {
        text: "有出处".to_owned(),
        auto: true,
    }];
    let end = node("end", FlowNodeKind::End, "终点");
    let g = graph(
        vec![start, step, end],
        vec![edge("e1", "start", "a"), edge("e2", "a", "end")],
    );
    let encoded = serde_json::to_string(&g).unwrap();
    let back: FlowGraph = serde_json::from_str(&encoded).unwrap();
    assert_eq!(g, back);
}

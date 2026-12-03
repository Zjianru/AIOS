//! 图上的纯计算：能做成的事、用前十三条检查、一键补。
//!
//! 照原型 1dd1b64 的 `pages/flow/flowGraph.ts` 逐条翻成 Rust；页面不再自己算一份。
//! 这里不碰库、不碰时间：输入一张图，输出同一张图（重算线路）或检查清单。

use std::collections::{BTreeMap, BTreeSet};

use crate::FlowError;
use crate::model::{
    FlowDod, FlowEdge, FlowFreq, FlowGraph, FlowIn, FlowJoinMode, FlowLine, FlowLoop, FlowNode,
    FlowNodeKind, FlowOut, FlowOutcome, FlowRef, FlowSchedule, FlowStartMode, FlowVar,
};

/// 线的颜色按顺序取；和原型 FLOW_LINE_COLORS 一致。
pub const LINE_COLORS: [&str; 4] = ["#1AA3BA", "#7C5CF5", "#B9764A", "#C77DBA"];

/* ───────────────────────── 能做成的事 ───────────────────────── */

/// 一件事 = 一个起点：进来什么 → 交出什么，中间走过哪几步。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowValue {
    pub id: String,
    pub index: u32,
    pub color: String,
    pub name: String,
    pub drafted: bool,
    pub trigger: String,
    pub takes: String,
    pub gives: String,
    pub steps: Vec<String>,
    pub shared: Vec<FlowShared>,
    pub feeds: Vec<String>,
    pub fed_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowShared {
    pub with: String,
    pub steps: Vec<String>,
}

/// 能做成的事和它重算过线路的图。
pub fn derive_values(
    graph: &FlowGraph,
    flow_name: &str,
) -> Result<(FlowGraph, Vec<FlowValue>), FlowError> {
    let by_id: BTreeMap<&str, &FlowNode> = graph
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    let mut outs: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in &graph.edges {
        outs.entry(edge.source.as_str())
            .or_default()
            .push(edge.target.as_str());
    }
    let starts: Vec<&FlowNode> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == FlowNodeKind::Start)
        .collect();

    // 每个起点走得到的步；走到池就停。
    let mut reach: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for start in &starts {
        let mut seen = BTreeSet::new();
        seen.insert(start.id.as_str());
        let mut order = vec![start.id.as_str()];
        let mut queue: Vec<&str> = vec![start.id.as_str()];
        while let Some(id) = queue.first().copied() {
            queue.remove(0);
            if id != start.id.as_str()
                && by_id
                    .get(id)
                    .is_some_and(|node| node.kind == FlowNodeKind::Pool)
            {
                continue;
            }
            for next in outs.get(id).cloned().unwrap_or_default() {
                if seen.contains(next)
                    || by_id
                        .get(next)
                        .is_some_and(|node| node.kind == FlowNodeKind::Start)
                {
                    continue;
                }
                seen.insert(next);
                order.push(next);
                queue.push(next);
            }
        }
        reach.insert(start.id.as_str(), order);
    }

    // 池交给谁：池往下连到的步属于哪件事。
    let mut takes_pools: BTreeMap<&str, Vec<&str>> = starts
        .iter()
        .map(|start| (start.id.as_str(), Vec::new()))
        .collect();
    let mut feeds: BTreeMap<&str, BTreeSet<&str>> = starts
        .iter()
        .map(|start| (start.id.as_str(), BTreeSet::new()))
        .collect();
    for start in &starts {
        for id in reach.get(start.id.as_str()).cloned().unwrap_or_default() {
            if !by_id
                .get(id)
                .is_some_and(|node| node.kind == FlowNodeKind::Pool)
            {
                continue;
            }
            for other in &starts {
                if other.id == start.id {
                    continue;
                }
                let into = outs
                    .get(id)
                    .cloned()
                    .unwrap_or_default()
                    .iter()
                    .any(|next| {
                        reach
                            .get(other.id.as_str())
                            .is_some_and(|set| set.contains(next))
                    });
                if !into {
                    continue;
                }
                feeds
                    .entry(start.id.as_str())
                    .or_default()
                    .insert(other.id.as_str());
                let pools = takes_pools.entry(other.id.as_str()).or_default();
                if !pools.contains(&id) {
                    pools.push(id);
                }
            }
        }
    }

    // 交出去的排在接手的前面。
    let mut order: Vec<&FlowNode> = Vec::new();
    let mut left: Vec<&FlowNode> = starts.clone();
    while !left.is_empty() {
        let ready = left.iter().position(|start| {
            left.iter().all(|other| {
                other.id == start.id
                    || !feeds
                        .get(other.id.as_str())
                        .is_some_and(|set| set.contains(start.id.as_str()))
            })
        });
        let index = ready.unwrap_or(0);
        order.push(left.remove(index));
    }

    let mut values: Vec<FlowValue> = order
        .iter()
        .map(|start| {
            let membership: BTreeSet<&str> = reach
                .get(start.id.as_str())
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .chain(
                    takes_pools
                        .get(start.id.as_str())
                        .cloned()
                        .unwrap_or_default(),
                )
                .collect();
            // 步骤顺序照图里的先后（原型按画布从左到右；位置留在页面，这里用图的顺序）。
            let nodes: Vec<&FlowNode> = graph
                .nodes
                .iter()
                .filter(|node| membership.contains(node.id.as_str()))
                .collect();
            let mut steps: Vec<&FlowNode> = nodes
                .iter()
                .copied()
                .filter(|node| node.kind != FlowNodeKind::Start && node.kind != FlowNodeKind::End)
                .collect();
            // 页面带上位置时按画布从左到右排（和原型一致）；没有位置就按图里的先后。
            if steps.iter().all(|node| node.position.is_some()) {
                steps.sort_by(|left, right| {
                    let left = left.position.as_ref().expect("position");
                    let right = right.position.as_ref().expect("position");
                    left.x
                        .partial_cmp(&right.x)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then(
                            left.y
                                .partial_cmp(&right.y)
                                .unwrap_or(std::cmp::Ordering::Equal),
                        )
                });
            }
            let pools: Vec<&FlowNode> = takes_pools
                .get(start.id.as_str())
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|id| by_id.get(id).copied())
                .collect();
            let takes = if !start.vars.is_empty() {
                start
                    .vars
                    .iter()
                    .map(|item| item.name.as_str())
                    .collect::<Vec<_>>()
                    .join("、")
            } else {
                pools
                    .iter()
                    .map(|pool| {
                        pool.outs
                            .first()
                            .map(|out| out.name.as_str())
                            .unwrap_or(pool.name.as_str())
                    })
                    .collect::<Vec<_>>()
                    .join("、")
            };
            let mut results: Vec<&str> = Vec::new();
            for node in nodes.iter().filter(|node| node.kind == FlowNodeKind::End) {
                for row in &node.result {
                    if !row.name.is_empty() && !results.contains(&row.name.as_str()) {
                        results.push(row.name.as_str());
                    }
                }
            }
            let handed: Vec<&str> = steps
                .iter()
                .filter(|node| node.kind == FlowNodeKind::Pool && !pools.contains(node))
                .map(|pool| {
                    pool.outs
                        .first()
                        .map(|out| out.name.as_str())
                        .unwrap_or(pool.name.as_str())
                })
                .collect();
            let gives = if results.is_empty() {
                if handed.is_empty() {
                    "—".to_owned()
                } else {
                    handed.join("、")
                }
            } else {
                results.join("、")
            };
            FlowValue {
                id: start.id.clone(),
                index: 0,
                color: String::new(),
                name: if !start.goal.is_empty() {
                    start.goal.clone()
                } else if starts.len() == 1 {
                    flow_name.to_owned()
                } else {
                    start.name.clone()
                },
                drafted: start.goal_by.as_deref() == Some("kind"),
                trigger: trigger_text(start),
                takes,
                gives,
                steps: steps.iter().map(|node| node.id.clone()).collect(),
                shared: Vec::new(),
                feeds: Vec::new(),
                fed_by: Vec::new(),
            }
        })
        .collect();

    for (index, value) in values.iter_mut().enumerate() {
        value.index = u32::try_from(index + 1).unwrap_or(u32::MAX);
        value.color = LINE_COLORS[index % LINE_COLORS.len()].to_owned();
    }
    let index_of: BTreeMap<String, u32> = values
        .iter()
        .map(|value| (value.id.clone(), value.index))
        .collect();
    let members: BTreeMap<&str, BTreeSet<&str>> = starts
        .iter()
        .map(|start| {
            let mut set: BTreeSet<&str> = reach
                .get(start.id.as_str())
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect();
            for pool in takes_pools
                .get(start.id.as_str())
                .cloned()
                .unwrap_or_default()
            {
                set.insert(pool);
            }
            (start.id.as_str(), set)
        })
        .collect();
    for index in 0..values.len() {
        let id = values[index].id.clone();
        let mut next_feeds: Vec<String> = feeds
            .get(id.as_str())
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(str::to_owned)
            .collect();
        next_feeds.sort_by_key(|other| index_of.get(other).copied().unwrap_or(0));
        values[index].feeds = next_feeds.clone();
        for other in &next_feeds {
            if let Some(target) = values.iter_mut().find(|value| &value.id == other) {
                target.fed_by.push(id.clone());
            }
        }
        let mine: BTreeSet<String> = values[index].steps.iter().cloned().collect();
        let own_steps = values[index].steps.clone();
        let mut shared = Vec::new();
        for other in &values {
            if other.id == id {
                continue;
            }
            let common: Vec<String> = other
                .steps
                .iter()
                .filter(|step| mine.contains(*step))
                .filter(|step| {
                    by_id
                        .get(step.as_str())
                        .is_none_or(|node| node.kind != FlowNodeKind::Pool)
                })
                .cloned()
                .collect();
            if !common.is_empty() {
                shared.push(FlowShared {
                    with: other.id.clone(),
                    steps: own_steps
                        .iter()
                        .filter(|step| common.contains(step))
                        .cloned()
                        .collect(),
                });
            }
        }
        values[index].shared = shared;
    }

    // 线按事重算。
    let lines: Vec<FlowLine> = values
        .iter()
        .map(|value| FlowLine {
            id: value.id.clone(),
            index: value.index,
            name: value.name.clone(),
            what: value.gives.clone(),
            color: value.color.clone(),
        })
        .collect();
    let fallback = lines
        .first()
        .map(|line| line.id.clone())
        .or_else(|| graph.lines.first().map(|line| line.id.clone()))
        .unwrap_or_else(|| "s1".to_owned());
    let line_sets: BTreeMap<&str, Vec<String>> = graph
        .nodes
        .iter()
        .map(|node| {
            let ids = values
                .iter()
                .filter(|value| {
                    members
                        .get(value.id.as_str())
                        .is_some_and(|set| set.contains(node.id.as_str()))
                })
                .map(|value| value.id.clone())
                .collect();
            (node.id.as_str(), ids)
        })
        .collect();
    let nodes: Vec<FlowNode> = graph
        .nodes
        .iter()
        .map(|node| {
            let mut node = node.clone();
            node.lines = line_sets.get(node.id.as_str()).cloned().unwrap_or_default();
            node
        })
        .collect();
    let edges: Vec<FlowEdge> = graph
        .edges
        .iter()
        .map(|edge| {
            let from = line_sets
                .get(edge.source.as_str())
                .cloned()
                .unwrap_or_default();
            let to = line_sets
                .get(edge.target.as_str())
                .cloned()
                .unwrap_or_default();
            let both: Vec<String> = from.iter().filter(|id| to.contains(id)).cloned().collect();
            let ids = if !both.is_empty() {
                both
            } else if !from.is_empty() {
                from
            } else if !to.is_empty() {
                to
            } else {
                vec![fallback.clone()]
            };
            let mut next = edge.clone();
            next.line_id = ids[0].clone();
            next.line_ids = if ids.len() > 1 { Some(ids) } else { None };
            next
        })
        .collect();
    let mut flow = graph.clone();
    if !lines.is_empty() {
        flow.lines = lines;
    }
    flow.nodes = nodes;
    flow.edges = edges;
    Ok((flow, values))
}

fn trigger_text(start: &FlowNode) -> String {
    if start.start == Some(FlowStartMode::Cron) {
        if start.rhythm.is_empty() {
            "到点开".to_owned()
        } else {
            start.rhythm.clone()
        }
    } else {
        "你说开始".to_owned()
    }
}

/* ───────────────────────── 检查 ───────────────────────── */

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowIssueKind {
    Error,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowIssue {
    pub id: String,
    pub ref_id: String,
    pub message: String,
    pub fix_label: String,
    pub kind: FlowIssueKind,
    pub fix: FlowFix,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlowFix {
    RemoveAuto {
        node: String,
    },
    RemoveNode {
        node: String,
    },
    ConnectToEnd {
        node: String,
    },
    RemovePool {
        node: String,
    },
    SetMembers {
        node: String,
        members: Vec<String>,
    },
    SetWho {
        node: String,
        who: Vec<String>,
    },
    SetGive {
        node: String,
        text: String,
    },
    InsertAsk {
        node: String,
    },
    RemoveRef {
        node: String,
        ref_node: String,
        ref_out: String,
    },
    SetOver {
        node: String,
        over: Option<FlowRef>,
    },
    SetScheduleTz {
        node: String,
    },
    SetScheduleDaily {
        node: String,
    },
    SetOutcomeMax {
        node: String,
        outcome: String,
        max: u32,
    },
    SetLoopMax {
        node: String,
        max: u32,
    },
    SetJoin {
        node: String,
        join: FlowJoinMode,
    },
    AddJoin {
        fork: String,
    },
    RemoveEdge {
        edge: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlowCheck {
    pub errors: Vec<FlowIssue>,
    pub infos: Vec<FlowIssue>,
}

/// 十三条检查 + 原型里的池/循环上限提示。每条都带一键补。
pub fn checks(graph: &FlowGraph) -> FlowCheck {
    let mut errors = Vec::new();
    let mut infos = Vec::new();
    let nodes: BTreeMap<&str, &FlowNode> = graph
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    let starts: Vec<&str> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == FlowNodeKind::Start)
        .map(|node| node.id.as_str())
        .collect();
    let ends: Vec<&str> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == FlowNodeKind::End)
        .map(|node| node.id.as_str())
        .collect();
    let reachable = reachable_from(graph, &starts);
    let to_end = can_reach_set(graph, &ends);
    let mut seen = BTreeSet::new();
    let mut add = |issue: FlowIssue| {
        if !seen.insert(issue.id.clone()) {
            return;
        }
        if issue.kind == FlowIssueKind::Info {
            infos.push(issue);
        } else {
            errors.push(issue);
        }
    };

    for node in &graph.nodes {
        if let Some(auto) = &node.auto {
            add(FlowIssue {
                id: format!("info:{}", node.id),
                ref_id: node.id.clone(),
                message: auto.clone(),
                fix_label: "知道了".to_owned(),
                kind: FlowIssueKind::Info,
                fix: FlowFix::RemoveAuto {
                    node: node.id.clone(),
                },
            });
        }

        if node.kind != FlowNodeKind::Start && node.kind != FlowNodeKind::End {
            if !reachable.contains(node.id.as_str()) {
                add(FlowIssue {
                    id: format!("connect:{}", node.id),
                    ref_id: node.id.clone(),
                    message: format!("「{}」没连上", node.name),
                    fix_label: "删掉这个没连上的站".to_owned(),
                    kind: FlowIssueKind::Error,
                    fix: FlowFix::RemoveNode {
                        node: node.id.clone(),
                    },
                });
            } else if !to_end.contains(node.id.as_str()) {
                add(FlowIssue {
                    id: format!("end:{}", node.id),
                    ref_id: node.id.clone(),
                    message: format!("「{}」走不到终点", node.name),
                    fix_label: "接到终点".to_owned(),
                    kind: FlowIssueKind::Error,
                    fix: FlowFix::ConnectToEnd {
                        node: node.id.clone(),
                    },
                });
            }
        }

        if node.kind == FlowNodeKind::Pool {
            let in_edges = incoming(graph, &node.id);
            let out_edges = outgoing(graph, &node.id);
            let source = in_edges
                .first()
                .and_then(|edge| nodes.get(edge.source.as_str()));
            let target = out_edges
                .first()
                .and_then(|edge| nodes.get(edge.target.as_str()));
            let bad = in_edges.len() != 1
                || out_edges.len() != 1
                || source.is_none()
                || target.is_none()
                || !is_station_like(source.expect("source").kind)
                || !is_station_like(target.expect("target").kind);
            if bad {
                add(FlowIssue {
                    id: format!("pool:{}", node.id),
                    ref_id: node.id.clone(),
                    message: "池要夹在主线的两站之间：上游放、下游取".to_owned(),
                    fix_label: "去掉这个池".to_owned(),
                    kind: FlowIssueKind::Error,
                    fix: FlowFix::RemovePool {
                        node: node.id.clone(),
                    },
                });
            }
            continue;
        }

        if node.kind == FlowNodeKind::Gate {
            if node.members.is_empty() {
                add(FlowIssue {
                    id: format!("members:{}", node.id),
                    ref_id: node.id.clone(),
                    message: format!("「{}」里还没有人", node.name),
                    fix_label: "加一位审读".to_owned(),
                    kind: FlowIssueKind::Error,
                    fix: FlowFix::SetMembers {
                        node: node.id.clone(),
                        members: vec!["reviewer".to_owned()],
                    },
                });
            }
        } else if (node.kind == FlowNodeKind::Station || node.kind == FlowNodeKind::Stack)
            && node.who.is_empty()
        {
            add(FlowIssue {
                id: format!("who:{}", node.id),
                ref_id: node.id.clone(),
                message: format!("「{}」还没定谁来做", node.name),
                fix_label: "先交给 Kind".to_owned(),
                kind: FlowIssueKind::Error,
                fix: FlowFix::SetWho {
                    node: node.id.clone(),
                    who: vec!["Kind".to_owned()],
                },
            });
        }

        if matches!(
            node.kind,
            FlowNodeKind::Station | FlowNodeKind::Stack | FlowNodeKind::Gate
        ) && node.give.trim().is_empty()
            && node.outs.is_empty()
        {
            let suggested =
                next_handoff(graph, node).unwrap_or_else(|| format!("{}的结果", node.name));
            add(FlowIssue {
                id: format!("give:{}", node.id),
                ref_id: node.id.clone(),
                message: format!("「{}」没写交出什么", node.name),
                fix_label: format!("补成「{suggested}」"),
                kind: FlowIssueKind::Error,
                fix: FlowFix::SetGive {
                    node: node.id.clone(),
                    text: suggested,
                },
            });
        }

        let ask_before = incoming(graph, &node.id).iter().any(|edge| {
            nodes
                .get(edge.source.as_str())
                .is_some_and(|source| source.kind == FlowNodeKind::Ask)
        });
        if node.ext && !node.user && !ask_before {
            add(FlowIssue {
                id: format!("ext:{}", node.id),
                ref_id: node.id.clone(),
                message: format!(
                    "「{}」对外发出去收不回，前面要有一步「等你确认」",
                    node.name
                ),
                fix_label: "前面加「等你确认」".to_owned(),
                kind: FlowIssueKind::Error,
                fix: FlowFix::InsertAsk {
                    node: node.id.clone(),
                },
            });
        }

        // 引用失效：引用的那一步或那个输出不在了。
        let mut refs: Vec<(&FlowRef, String)> = Vec::new();
        for item in &node.ins {
            if let Some(reference) = &item.ref_ {
                refs.push((reference, format!("输入「{}」", item.name)));
            }
        }
        for item in &node.result {
            if let Some(reference) = &item.ref_ {
                refs.push((reference, format!("交出的「{}」", item.name)));
            }
        }
        if let Some(reference) = &node.over {
            refs.push((reference, "展开的列表".to_owned()));
        }
        for (reference, what) in refs {
            if ref_exists(graph, reference) {
                continue;
            }
            add(FlowIssue {
                id: format!("ref:{}:{}.{}", node.id, reference.node, reference.out),
                ref_id: node.id.clone(),
                message: format!(
                    "「{}」的{}引用的「{}」不在了",
                    node.name,
                    what,
                    ref_text(graph, reference)
                ),
                fix_label: "去掉这个引用".to_owned(),
                kind: FlowIssueKind::Error,
                fix: FlowFix::RemoveRef {
                    node: node.id.clone(),
                    ref_node: reference.node.clone(),
                    ref_out: reference.out.clone(),
                },
            });
        }

        if node.kind == FlowNodeKind::Stack && node.over.is_none() {
            let list = upstream_outs(graph, &node.id)
                .into_iter()
                .find(|(_, out)| out.list)
                .map(|(node, out)| FlowRef {
                    node: node.id.clone(),
                    out: out.name.clone(),
                });
            add(FlowIssue {
                id: format!("over:{}", node.id),
                ref_id: node.id.clone(),
                message: format!("「{}」还没选对哪个列表展开", node.name),
                fix_label: list
                    .as_ref()
                    .map(|reference| {
                        format!("选「{}.{}」", ref_text(graph, reference), reference.out)
                    })
                    .unwrap_or_else(|| "先交给 Kind 补".to_owned()),
                kind: FlowIssueKind::Error,
                fix: FlowFix::SetOver {
                    node: node.id.clone(),
                    over: list,
                },
            });
        }

        if node.kind == FlowNodeKind::Start
            && node.start == Some(FlowStartMode::Cron)
            && node.schedule.is_some()
        {
            let schedule = node.schedule.as_ref().expect("schedule");
            let missing_time = if schedule.freq == FlowFreq::Cron {
                schedule.cron.trim().is_empty()
            } else {
                schedule.time.is_empty()
            };
            if missing_time || schedule.tz.is_empty() {
                let (message, fix) = if schedule.tz.is_empty() {
                    (
                        format!("「{}」到点开，但没写时区", node.name),
                        FlowFix::SetScheduleTz {
                            node: node.id.clone(),
                        },
                    )
                } else {
                    let what = if schedule.freq == FlowFreq::Cron {
                        "cron"
                    } else {
                        "时刻"
                    };
                    (
                        format!("「{}」到点开，但没写{what}", node.name),
                        FlowFix::SetScheduleDaily {
                            node: node.id.clone(),
                        },
                    )
                };
                add(FlowIssue {
                    id: format!("schedule:{}", node.id),
                    ref_id: node.id.clone(),
                    message,
                    fix_label: if schedule.tz.is_empty() {
                        "时区设为 Asia/Shanghai".to_owned()
                    } else {
                        "设为每天 09:00".to_owned()
                    },
                    kind: FlowIssueKind::Error,
                    fix,
                });
            }
        }

        for outcome in &node.outcomes {
            let edge = graph.edges.iter().find(|edge| {
                edge.source == node.id && edge.outcome.as_deref() == Some(&outcome.id)
            });
            let Some(edge) = edge else { continue };
            if is_back_edge(graph, edge) && !(outcome.max.is_some_and(|max| max > 0)) {
                add(FlowIssue {
                    id: format!("backmax:{}:{}", node.id, outcome.id),
                    ref_id: node.id.clone(),
                    message: format!(
                        "「{}」的「{}」连回了前面，要写最多几次",
                        node.name, outcome.label
                    ),
                    fix_label: "最多 3 次".to_owned(),
                    kind: FlowIssueKind::Error,
                    fix: FlowFix::SetOutcomeMax {
                        node: node.id.clone(),
                        outcome: outcome.id.clone(),
                        max: 3,
                    },
                });
            }
        }

        if node
            .loop_
            .as_ref()
            .is_some_and(|loop_| loop_.max.is_none_or(|max| max < 1))
        {
            add(FlowIssue {
                id: format!("loop:{}", node.id),
                ref_id: node.id.clone(),
                message: format!("「{}」的循环没写上限", node.name),
                fix_label: "上限 3 次".to_owned(),
                kind: FlowIssueKind::Error,
                fix: FlowFix::SetLoopMax {
                    node: node.id.clone(),
                    max: 3,
                },
            });
        }

        if node.kind == FlowNodeKind::Join && node.join.is_none() {
            add(FlowIssue {
                id: format!("join:{}", node.id),
                ref_id: node.id.clone(),
                message: format!("「{}」还没写怎么汇合", node.name),
                fix_label: "设为「全部成功」".to_owned(),
                kind: FlowIssueKind::Error,
                fix: FlowFix::SetJoin {
                    node: node.id.clone(),
                    join: FlowJoinMode::All,
                },
            });
        }

        if node.kind != FlowNodeKind::Start && node.kind != FlowNodeKind::End {
            // 结果线是「只走其中一条」，不算分叉。
            let outs: Vec<&FlowEdge> = outgoing(graph, &node.id)
                .into_iter()
                .filter(|edge| edge.outcome.is_none())
                .collect();
            if outs.len() > 1 {
                let reach_sets: Vec<BTreeSet<String>> = outs
                    .iter()
                    .map(|edge| forward_set(graph, &edge.target))
                    .collect();
                let joins = graph.nodes.iter().any(|item| {
                    item.kind == FlowNodeKind::Join
                        && reach_sets.iter().all(|set| set.contains(&item.id))
                });
                if !joins {
                    add(FlowIssue {
                        id: format!("fork:{}", node.id),
                        ref_id: node.id.clone(),
                        message: format!("「{}」分出去没有汇合", node.name),
                        fix_label: "补一个汇合".to_owned(),
                        kind: FlowIssueKind::Error,
                        fix: FlowFix::AddJoin {
                            fork: node.id.clone(),
                        },
                    });
                }
            }
        }
    }

    // 成环：除了标了「循环到满意」的站，别的站不允许绕回来。
    let mut state: BTreeMap<String, u8> = BTreeMap::new();
    let mut stack: Vec<String> = Vec::new();
    let mut cycle_keys: BTreeSet<String> = BTreeSet::new();
    for node in &graph.nodes {
        if state.get(&node.id).copied().unwrap_or(0) == 0 {
            visit_cycles(
                graph,
                &nodes,
                &node.id,
                &mut state,
                &mut stack,
                &mut cycle_keys,
                &mut add,
            );
        }
    }

    FlowCheck { errors, infos }
}

#[allow(clippy::too_many_arguments)]
fn visit_cycles(
    graph: &FlowGraph,
    nodes: &BTreeMap<&str, &FlowNode>,
    node_id: &str,
    state: &mut BTreeMap<String, u8>,
    stack: &mut Vec<String>,
    cycle_keys: &mut BTreeSet<String>,
    add: &mut impl FnMut(FlowIssue),
) {
    state.insert(node_id.to_owned(), 1);
    stack.push(node_id.to_owned());
    for edge in graph.edges.iter().filter(|edge| edge.source == node_id) {
        // 结果连回前面（写了最多几次）是允许的回头线。
        if edge.outcome.is_some() && is_back_edge(graph, edge) {
            continue;
        }
        let target = edge.target.as_str();
        let target_state = state.get(target).copied().unwrap_or(0);
        if target_state == 1 {
            if let Some(at) = stack.iter().position(|id| id == target) {
                let cycle: Vec<String> = stack[at..].to_vec();
                let mut sorted = cycle.clone();
                sorted.sort();
                let key = sorted.join("|");
                if cycle_keys.insert(key.clone()) {
                    let all_loop = cycle.iter().all(|id| {
                        nodes
                            .get(id.as_str())
                            .and_then(|node| node.loop_.as_ref())
                            .and_then(|loop_| loop_.max)
                            .is_some_and(|max| max > 0)
                    });
                    if !all_loop {
                        let start_name = nodes
                            .get(node_id)
                            .map(|node| node.name.as_str())
                            .unwrap_or("这一站");
                        let target_name = nodes
                            .get(target)
                            .map(|node| node.name.as_str())
                            .unwrap_or("前面");
                        add(FlowIssue {
                            id: format!("cycle:{key}"),
                            ref_id: node_id.to_owned(),
                            message: format!(
                                "「{start_name}」绕回了「{target_name}」：除了「循环到满意」的站，不能成环"
                            ),
                            fix_label: "断开这条回头的线".to_owned(),
                            kind: FlowIssueKind::Error,
                            fix: FlowFix::RemoveEdge {
                                edge: edge.id.clone(),
                            },
                        });
                    }
                }
            }
        } else if target_state == 0 {
            visit_cycles(graph, nodes, target, state, stack, cycle_keys, add);
        }
    }
    stack.pop();
    state.insert(node_id.to_owned(), 2);
}

/// 只补第一处，再检查，最多 50 轮；和原型 applyAllFixes 一样。
pub fn fix_all(graph: &FlowGraph) -> FlowGraph {
    let mut next = graph.clone();
    for _ in 0..50 {
        let before = signature(&next);
        let issue = checks(&next).errors.into_iter().next();
        let Some(issue) = issue else { break };
        next = fix_issue(&next, &issue);
        if signature(&next) == before {
            break;
        }
    }
    next
}

/// 按一条检查的补法改一张图。
pub fn fix_issue(graph: &FlowGraph, issue: &FlowIssue) -> FlowGraph {
    let mut next = graph.clone();
    match &issue.fix {
        FlowFix::RemoveAuto { node } => {
            if let Some(found) = next.nodes.iter_mut().find(|item| &item.id == node) {
                found.auto = None;
            }
        }
        FlowFix::RemoveNode { node } => {
            next.nodes.retain(|item| &item.id != node);
            next.edges
                .retain(|edge| &edge.source != node && &edge.target != node);
        }
        FlowFix::ConnectToEnd { node } => connect_to_end(&mut next, node),
        FlowFix::RemovePool { node } => remove_pool_bypass(&mut next, node),
        FlowFix::SetMembers { node, members } => {
            if let Some(found) = next.nodes.iter_mut().find(|item| &item.id == node) {
                found.members = members.clone();
            }
        }
        FlowFix::SetWho { node, who } => {
            if let Some(found) = next.nodes.iter_mut().find(|item| &item.id == node) {
                found.who = who.clone();
            }
        }
        FlowFix::SetGive { node, text } => {
            if let Some(found) = next.nodes.iter_mut().find(|item| &item.id == node) {
                found.give = text.clone();
            }
        }
        FlowFix::InsertAsk { node } => insert_ask_before(&mut next, node),
        FlowFix::RemoveRef {
            node,
            ref_node,
            ref_out,
        } => {
            if let Some(found) = next.nodes.iter_mut().find(|item| &item.id == node) {
                for item in found.ins.iter_mut() {
                    if ref_matches(&item.ref_, ref_node, ref_out) {
                        item.ref_ = None;
                    }
                }
                for item in found.result.iter_mut() {
                    if ref_matches(&item.ref_, ref_node, ref_out) {
                        item.ref_ = None;
                    }
                }
                if ref_matches(&found.over, ref_node, ref_out) {
                    found.over = None;
                }
            }
        }
        FlowFix::SetOver { node, over } => {
            if let Some(found) = next.nodes.iter_mut().find(|item| &item.id == node) {
                found.over = over.clone();
            }
        }
        FlowFix::SetScheduleTz { node } => {
            if let Some(found) = next.nodes.iter_mut().find(|item| &item.id == node) {
                if let Some(schedule) = found.schedule.as_mut() {
                    schedule.tz = "Asia/Shanghai".to_owned();
                }
            }
        }
        FlowFix::SetScheduleDaily { node } => {
            if let Some(found) = next.nodes.iter_mut().find(|item| &item.id == node) {
                found.schedule = Some(FlowSchedule {
                    freq: FlowFreq::Day,
                    every: None,
                    time: "09:00".to_owned(),
                    days: Vec::new(),
                    cron: String::new(),
                    tz: found
                        .schedule
                        .as_ref()
                        .map(|schedule| schedule.tz.clone())
                        .unwrap_or_else(|| "Asia/Shanghai".to_owned()),
                });
            }
        }
        FlowFix::SetOutcomeMax { node, outcome, max } => {
            if let Some(found) = next.nodes.iter_mut().find(|item| &item.id == node) {
                if let Some(item) = found.outcomes.iter_mut().find(|item| &item.id == outcome) {
                    item.max = Some(*max);
                }
            }
        }
        FlowFix::SetLoopMax { node, max } => {
            if let Some(found) = next.nodes.iter_mut().find(|item| &item.id == node) {
                if let Some(loop_) = found.loop_.as_mut() {
                    loop_.max = Some(*max);
                }
            }
        }
        FlowFix::SetJoin { node, join } => {
            if let Some(found) = next.nodes.iter_mut().find(|item| &item.id == node) {
                found.join = Some(*join);
            }
        }
        FlowFix::AddJoin { fork } => add_join_for_fork(&mut next, fork),
        FlowFix::RemoveEdge { edge } => next.edges.retain(|item| &item.id != edge),
    }
    next
}

fn ref_matches(reference: &Option<FlowRef>, node: &str, out: &str) -> bool {
    reference
        .as_ref()
        .is_some_and(|reference| reference.node == node && reference.out == out)
}

fn signature(graph: &FlowGraph) -> String {
    serde_json::to_string(graph).unwrap_or_default()
}

/* ───────────────────────── 图上的小工具 ───────────────────────── */

fn is_station_like(kind: FlowNodeKind) -> bool {
    matches!(kind, FlowNodeKind::Station | FlowNodeKind::Stack)
}

fn outgoing<'a>(graph: &'a FlowGraph, node_id: &str) -> Vec<&'a FlowEdge> {
    graph
        .edges
        .iter()
        .filter(|edge| edge.source == node_id)
        .collect()
}

fn incoming<'a>(graph: &'a FlowGraph, node_id: &str) -> Vec<&'a FlowEdge> {
    graph
        .edges
        .iter()
        .filter(|edge| edge.target == node_id)
        .collect()
}

fn reachable_from(graph: &FlowGraph, starts: &[&str]) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = starts.iter().map(|id| (*id).to_owned()).collect();
    let mut stack: Vec<String> = starts.iter().map(|id| (*id).to_owned()).collect();
    while let Some(id) = stack.pop() {
        for edge in graph.edges.iter().filter(|edge| edge.source == id) {
            if out.insert(edge.target.clone()) {
                stack.push(edge.target.clone());
            }
        }
    }
    out
}

fn forward_set(graph: &FlowGraph, from: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut stack = vec![from.to_owned()];
    while let Some(id) = stack.pop() {
        if !out.insert(id.clone()) {
            continue;
        }
        for edge in graph.edges.iter().filter(|edge| edge.source == id) {
            stack.push(edge.target.clone());
        }
    }
    out
}

fn can_reach_set(graph: &FlowGraph, ends: &[&str]) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = ends.iter().map(|id| (*id).to_owned()).collect();
    let mut stack: Vec<String> = ends.iter().map(|id| (*id).to_owned()).collect();
    while let Some(id) = stack.pop() {
        for edge in graph.edges.iter().filter(|edge| edge.target == id) {
            if out.insert(edge.source.clone()) {
                stack.push(edge.source.clone());
            }
        }
    }
    out
}

fn next_handoff(graph: &FlowGraph, node: &FlowNode) -> Option<String> {
    let edge = outgoing(graph, &node.id).into_iter().next()?;
    let target = graph.nodes.iter().find(|item| item.id == edge.target)?;
    if target.kind == FlowNodeKind::End {
        return None;
    }
    let recv = target.recv.trim();
    if recv.is_empty() {
        None
    } else {
        Some(recv.to_owned())
    }
}

fn vars_as_outs(node: &FlowNode) -> Vec<FlowOut> {
    node.vars
        .iter()
        .map(|item| FlowVar {
            name: item.name.clone(),
            type_: item.type_.clone(),
            required: item.required,
            by: item.by.clone(),
            value: item.value.clone(),
        })
        .map(|item| FlowOut {
            name: item.name,
            desc: format!(
                "{}{}",
                item.type_,
                if item.required { "，必填" } else { "" }
            ),
            list: item.type_ == "列表",
            by: item.by,
        })
        .collect()
}

fn outs_of(node: &FlowNode) -> Vec<FlowOut> {
    if node.kind == FlowNodeKind::Start {
        vars_as_outs(node)
    } else {
        node.outs.clone()
    }
}

/// 上游能引用的输出：走主线和按钮的线往回找，不走回头线；近的在前。
fn upstream_outs(graph: &FlowGraph, node_id: &str) -> Vec<(FlowNode, FlowOut)> {
    let back: BTreeSet<&str> = graph
        .edges
        .iter()
        .filter(|edge| is_back_edge(graph, edge))
        .map(|edge| edge.id.as_str())
        .collect();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    seen.insert(node_id);
    let mut order: Vec<&str> = Vec::new();
    let mut frontier = vec![node_id];
    while !frontier.is_empty() {
        let mut next_frontier = Vec::new();
        for id in frontier {
            for edge in graph
                .edges
                .iter()
                .filter(|edge| edge.target == id && !back.contains(edge.id.as_str()))
            {
                if seen.insert(edge.source.as_str()) {
                    order.push(edge.source.as_str());
                    next_frontier.push(edge.source.as_str());
                }
            }
        }
        frontier = next_frontier;
    }
    let mut out = Vec::new();
    for id in order {
        if let Some(node) = graph.nodes.iter().find(|item| item.id == id) {
            for item in outs_of(node) {
                out.push((node.clone(), item));
            }
        }
    }
    out
}

fn ref_exists(graph: &FlowGraph, reference: &FlowRef) -> bool {
    graph
        .nodes
        .iter()
        .find(|node| node.id == reference.node)
        .is_some_and(|node| outs_of(node).iter().any(|out| out.name == reference.out))
}

fn ref_text(graph: &FlowGraph, reference: &FlowRef) -> String {
    let name = graph
        .nodes
        .iter()
        .find(|node| node.id == reference.node)
        .map(|node| node.name.as_str())
        .unwrap_or("?");
    format!("{name}.{}", reference.out)
}

/// 回头线：某个结果连回上游（门「没过」退回）。要设最多几次。
pub fn is_back_edge(graph: &FlowGraph, edge: &FlowEdge) -> bool {
    if edge.outcome.is_none() {
        return false;
    }
    let source = graph.nodes.iter().find(|node| node.id == edge.source);
    let outcome = source.and_then(|source| {
        source
            .outcomes
            .iter()
            .find(|outcome| edge.outcome.as_deref() == Some(outcome.id.as_str()))
    });
    if outcome.is_some_and(|outcome| outcome.max.is_some_and(|max| max > 0)) {
        return true;
    }
    // 没写上限的也按「从下游连回源头」判。
    let main: Vec<&FlowEdge> = graph
        .edges
        .iter()
        .filter(|item| item.outcome.is_none())
        .collect();
    let mut seen = BTreeSet::new();
    let mut stack = vec![edge.target.as_str()];
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if id == edge.source {
            return true;
        }
        for item in &main {
            if item.source == id {
                stack.push(item.target.as_str());
            }
        }
    }
    false
}

/* ───────────────────────── 一键补的图操作 ───────────────────────── */

fn next_id(prefix: &str) -> String {
    format!(
        "{prefix}-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..10]
    )
}

fn insert_node_on_edge(graph: &mut FlowGraph, edge_id: &str, node: FlowNode) -> bool {
    let Some(index) = graph.edges.iter().position(|edge| edge.id == edge_id) else {
        graph.nodes.push(node);
        return false;
    };
    let edge = graph.edges.remove(index);
    let line_id = edge.line_id.clone();
    graph.nodes.push(node.clone());
    let mut first = FlowEdge {
        id: next_id("e"),
        source: edge.source.clone(),
        target: node.id.clone(),
        line_id: line_id.clone(),
        line_ids: edge.line_ids.clone(),
        outcome: edge.outcome.clone(),
    };
    first.outcome = edge.outcome.clone();
    let second = FlowEdge {
        id: next_id("e"),
        source: node.id.clone(),
        target: edge.target.clone(),
        line_id: line_id.clone(),
        line_ids: edge.line_ids.clone(),
        outcome: None,
    };
    graph.edges.push(first);
    graph.edges.push(second);
    ensure_line(graph, &edge.source, &line_id);
    ensure_line(graph, &edge.target, &line_id);
    true
}

fn ensure_line(graph: &mut FlowGraph, node_id: &str, line_id: &str) {
    if let Some(node) = graph.nodes.iter_mut().find(|node| node.id == node_id) {
        if !node.lines.iter().any(|id| id == line_id) {
            node.lines.push(line_id.to_owned());
        }
    }
}

fn insert_ask_before(graph: &mut FlowGraph, node_id: &str) {
    let edge = incoming(graph, node_id)
        .into_iter()
        .find(|edge| edge.outcome.is_none())
        .or_else(|| incoming(graph, node_id).into_iter().next())
        .cloned();
    let Some(edge) = edge else { return };
    let Some(node) = graph.nodes.iter().find(|node| node.id == node_id).cloned() else {
        return;
    };
    let ask = FlowNode {
        id: next_id("n"),
        kind: FlowNodeKind::Ask,
        name: format!("确认{}", node.name),
        lines: vec![edge.line_id.clone()],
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
        outcomes: vec![
            FlowOutcome {
                id: "b-ok".to_owned(),
                label: "发".to_owned(),
                when: String::new(),
                max: None,
                by: None,
            },
            FlowOutcome {
                id: "b-skip".to_owned(),
                label: "这次不发".to_owned(),
                when: String::new(),
                max: None,
                by: None,
            },
        ],
        ask: Some(crate::model::FlowAsk {
            show: "要发出去的东西都在下面，看一眼再发，发出去收不回。".to_owned(),
            fields: Vec::new(),
            days: 3,
        }),
        over: None,
        on_fail: None,
        goal: String::new(),
        goal_by: None,
        schedule: None,
        vars: Vec::new(),
        result: Vec::new(),
        auto: None,
    };
    insert_node_on_edge(graph, &edge.id, ask);
}

fn connect_to_end(graph: &mut FlowGraph, node_id: &str) {
    let Some(node) = graph.nodes.iter().find(|item| item.id == node_id).cloned() else {
        return;
    };
    let mut ends: Vec<String> = graph
        .nodes
        .iter()
        .filter(|item| item.kind == FlowNodeKind::End)
        .map(|item| item.id.clone())
        .collect();
    if ends.is_empty() {
        let end = FlowNode {
            id: next_id("n"),
            kind: FlowNodeKind::End,
            name: "终点".to_owned(),
            lines: vec![
                node.lines
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "s1".to_owned()),
            ],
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
        };
        ends.push(end.id.clone());
        graph.nodes.push(end);
    }
    let target = ends[0].clone();
    let reachable = forward_set(graph, node_id);
    let leaves: Vec<&FlowNode> = graph
        .nodes
        .iter()
        .filter(|item| {
            reachable.contains(&item.id)
                && item.kind != FlowNodeKind::End
                && outgoing(graph, &item.id).is_empty()
        })
        .collect();
    let tail = leaves.first().map(|item| (*item).clone()).unwrap_or(node);
    let line_id = tail
        .lines
        .first()
        .cloned()
        .or_else(|| graph.lines.first().map(|line| line.id.clone()))
        .unwrap_or_else(|| "s1".to_owned());
    graph.edges.push(FlowEdge {
        id: next_id("e"),
        source: tail.id.clone(),
        target: target.clone(),
        line_id: line_id.clone(),
        line_ids: None,
        outcome: None,
    });
    ensure_line(graph, &target, &line_id);
}

fn remove_pool_bypass(graph: &mut FlowGraph, node_id: &str) {
    let in_edges = incoming(graph, node_id)
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    let out_edges = outgoing(graph, node_id)
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    graph
        .edges
        .retain(|edge| edge.source != node_id && edge.target != node_id);
    graph.nodes.retain(|node| node.id != node_id);
    if let (Some(first_in), Some(first_out)) = (in_edges.first(), out_edges.first()) {
        graph.edges.push(FlowEdge {
            id: next_id("e"),
            source: first_in.source.clone(),
            target: first_out.target.clone(),
            line_id: first_in.line_id.clone(),
            line_ids: None,
            outcome: None,
        });
    }
}

fn add_join_for_fork(graph: &mut FlowGraph, fork_id: &str) {
    if !graph.nodes.iter().any(|node| node.id == fork_id) {
        return;
    }
    let branch_edges = outgoing(graph, fork_id)
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    if branch_edges.len() < 2 {
        return;
    }
    let reach_sets: Vec<BTreeSet<String>> = branch_edges
        .iter()
        .map(|edge| forward_set(graph, &edge.target))
        .collect();
    let end = graph
        .nodes
        .iter()
        .find(|node| {
            node.kind == FlowNodeKind::End && reach_sets.iter().all(|set| set.contains(&node.id))
        })
        .cloned();
    let Some(end) = end else {
        // 没有共同终点时，保守地收回多余分支。
        let keep = branch_edges[0].id.clone();
        graph
            .edges
            .retain(|edge| edge.source != fork_id || edge.id == keep);
        return;
    };
    let incoming_to_end = incoming(graph, &end.id)
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    let line_id = incoming_to_end
        .first()
        .map(|edge| edge.line_id.clone())
        .or_else(|| end.lines.first().cloned())
        .unwrap_or_else(|| "s1".to_owned());
    let join_id = next_id("n");
    let join = FlowNode {
        id: join_id.clone(),
        kind: FlowNodeKind::Join,
        name: "汇合".to_owned(),
        lines: {
            let mut lines: Vec<String> = Vec::new();
            for edge in &incoming_to_end {
                push_unique(&mut lines, edge.line_id.clone());
                for line in &end.lines {
                    push_unique(&mut lines, line.clone());
                }
            }
            lines
        },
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
        join: Some(FlowJoinMode::All),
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
    };
    graph.nodes.push(join);
    let preds: Vec<(String, String)> = incoming_to_end
        .iter()
        .map(|edge| (edge.source.clone(), edge.line_id.clone()))
        .collect();
    graph.edges.retain(|edge| edge.target != end.id);
    for (source, line) in preds {
        graph.edges.push(FlowEdge {
            id: next_id("e"),
            source: source.clone(),
            target: join_id.clone(),
            line_id: line.clone(),
            line_ids: None,
            outcome: None,
        });
        ensure_line(graph, &source, &line);
    }
    graph.edges.push(FlowEdge {
        id: next_id("e"),
        source: join_id,
        target: end.id.clone(),
        line_id: line_id.clone(),
        line_ids: None,
        outcome: None,
    });
    ensure_line(graph, &end.id, &line_id);
}

fn push_unique(values: &mut Vec<String>, value: String) {
    if !values.contains(&value) {
        values.push(value);
    }
}

/// 新建流程的起点：一张只有起点和终点的空图，页面接着往上加。
pub fn starter_graph() -> FlowGraph {
    let line = FlowLine {
        id: "s1".to_owned(),
        index: 1,
        name: "新流程".to_owned(),
        what: String::new(),
        color: LINE_COLORS[0].to_owned(),
    };
    let start = FlowNode {
        id: "start".to_owned(),
        kind: FlowNodeKind::Start,
        name: "起点".to_owned(),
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
        start: Some(FlowStartMode::Manual),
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
    };
    let end = FlowNode {
        id: "end".to_owned(),
        kind: FlowNodeKind::End,
        name: "终点".to_owned(),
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
    };
    FlowGraph {
        lines: vec![line],
        nodes: vec![start, end],
        edges: vec![FlowEdge {
            id: "e-start-end".to_owned(),
            source: "start".to_owned(),
            target: "end".to_owned(),
            line_id: "s1".to_owned(),
            line_ids: None,
            outcome: None,
        }],
    }
}

/// 页面送来的图先做一次结构规范化（id/名字/连线）。
pub fn normalized_graph(graph: &FlowGraph) -> Result<FlowGraph, FlowError> {
    let mut graph = graph.clone();
    graph.normalize()?;
    Ok(graph)
}

// 让未使用的导入在 clippy 下不报：Dod/In/Loop/Var/Schedule 是公开形状的一部分。
#[allow(dead_code)]
fn _shape(_: FlowDod, _: FlowIn, _: FlowLoop, _: FlowVar, _: FlowSchedule, _: FlowStartMode) {}

//! 交付记录：从任务已有事实里派生「交了什么、依据什么、还缺什么、交到了哪、接受了吗」。
//!
//! 纯派生，不落库、不加表；页面和 Kind 工具读同一份。锚点是最后一份
//! state=Ready 且 origin=Agent 的报告；之后的 Blocked/Failed/Package 只进「还缺什么」。

use std::path::Path;

use serde::{Deserialize, Serialize};
use tasks::{
    Acceptance, GateCheck, GateCheckKind, GateCheckOutcome, GateConclusion, Report, ReportId,
    ReportOrigin, ReportState, Task, VersionSource,
};
use ts_rs::TS;

use crate::protocol::TaskReadGateCheck;

/// 一条有颜色的事实行；颜色由程序定。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DeliveryLine {
    pub text: String,
    /// done / wait / run / plain / muted
    pub tone: String,
    /// T059 F6：这一行对应的时间（unix 秒）；页面按本机时区显示，text() 里也用它。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
}

/// 交付第二层的一行：程序按后果挑，不按数量（D197 ④）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryAttention {
    /// removed / overwritten / outside
    pub kind: String,
    pub path: String,
    /// 世界外的建议；其余两种没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
}

/// 交了什么。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryWhat {
    pub summary: String,
    pub at: i64,
    pub attempt: u64,
    pub version: u32,
    /// 第二层提醒行：删掉/整个覆盖了开始快照里就有的文件；世界外那条另行追加。
    pub attention: Vec<DeliveryAttention>,
    /// None = 只读调查任务；Some(空数组) = 写任务但没记录到改动（旧字段，保留兼容）。
    pub changed: Option<Vec<String>>,
    /// 交付差异一行「改了 N 个文件 +a −b」；调查任务/旧任务没有。
    #[serde(
        rename = "changedLine",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub changed_line: Option<String>,
    /// 任务结束时没收掉的进程一行；空 = 没有记录到。只进交付事实和 Kind 读的文本，不进结果卡。
    #[serde(
        rename = "leftoverLine",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub leftover_line: Option<String>,
    pub bash: bool,
}

/// 交付事实里「没收掉的进程」一行：pid + 命令；命令太长只截展示，不改存下的原样。
fn leftover_line(processes: &[tasks::LeftoverProcess]) -> Option<String> {
    if processes.is_empty() {
        return None;
    }
    let mut parts = Vec::with_capacity(processes.len());
    for process in processes {
        let mut command: String = process.command.chars().take(120).collect();
        if process.command.chars().count() > 120 {
            command.push('…');
        }
        parts.push(format!("pid {} · {command}", process.pid));
    }
    Some(format!(
        "任务结束时没收掉的进程（{} 个）：{}",
        processes.len(),
        parts.join("；")
    ))
}

/// 第二层一行给 Kind 读的固定说法（和结果卡、交付记录同一句）。
fn attention_text(item: &DeliveryAttention) -> String {
    match item.kind.as_str() {
        "overwritten" => format!("整个覆盖了 {}（不是这个任务建的）", item.path),
        "outside" => format!(
            "{} 在任务的世界外面，没改。它建议：{}",
            item.path,
            item.suggestion.as_deref().unwrap_or("")
        ),
        _ => format!("删掉了 {}（不是这个任务建的）", item.path),
    }
}

/// 从交付差异挑第二层：开始快照里就有的文件被删掉、或整个内容被换掉。
pub(crate) fn attention_of(diff: &crate::snapshot::DiffSummary) -> Vec<DeliveryAttention> {
    diff.removed_or_overwritten()
        .into_iter()
        .map(|file| DeliveryAttention {
            kind: if file.deleted {
                "removed"
            } else {
                "overwritten"
            }
            .to_owned(),
            path: file.path.clone(),
            suggestion: None,
        })
        .collect()
}

/// 程序门的逐条检查。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryChecks {
    pub commands: Vec<String>,
    pub checks: Vec<TaskReadGateCheck>,
}

/// 依据什么：要求版本、判定、检查记录分开。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryBasis {
    pub version: DeliveryLine,
    pub verdict: DeliveryLine,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub record: DeliveryLine,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<DeliveryChecks>,
}

/// 接受了吗：状态行 + 每个要求版本一行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryAccepted {
    pub state: DeliveryLine,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revisions: Option<Vec<DeliveryLine>>,
}

/// 之前的结果：只列当时的事实。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryHistoryItem {
    pub attempt: u64,
    pub version: u32,
    pub word: String,
    pub at: i64,
    pub accepted: bool,
}

/// 一份交付记录；页面画的结构化字段和 Kind 读的文本来自同一个派生。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryRecord {
    pub attempt: u64,
    pub version: u32,
    pub word: DeliveryLine,
    pub what: DeliveryWhat,
    pub basis: DeliveryBasis,
    pub missing: Vec<DeliveryLine>,
    /// 「交到了哪」。
    #[serde(rename = "where")]
    pub where_text: DeliveryLine,
    pub accepted: DeliveryAccepted,
    pub history: Vec<DeliveryHistoryItem>,
}

impl DeliveryRecord {
    /// Kind 工具读的文本：和结构化字段同一份派生。
    pub fn text(&self) -> String {
        let mut out = vec![
            format!(
                "交付记录：第 {} 次结果 · 第 {} 版要求 · {}",
                self.attempt, self.version, self.word.text
            ),
            "交了什么：".to_owned() + &self.what.summary,
        ];
        out.push(format!(
            "第 {} 次结果 · {}",
            self.what.attempt,
            clock(self.what.at)
        ));
        for item in &self.what.attention {
            out.push(attention_text(item));
        }
        match &self.what.changed_line {
            Some(line) => out.push(line.clone()),
            None if self.what.changed.is_none() => {
                out.push("调查任务：没有改动清单".to_owned());
            }
            None => out.push("没有记录到改动的快照".to_owned()),
        }
        if self.what.bash {
            out.push("开了 bash：命令的改动也算在差异里".to_owned());
        }
        if let Some(line) = &self.what.leftover_line {
            out.push(line.clone());
        }
        out.push("用途：没有记录".to_owned());
        out.push("依据什么：".to_owned() + &self.basis.version.text);
        out.push("判定：".to_owned() + &with_time(&self.basis.verdict.text, self.basis.verdict.at));
        if let Some(note) = &self.basis.note {
            out.push(format!("你写的：「{note}」"));
        }
        out.push("检查记录：".to_owned() + &self.basis.record.text);
        if let Some(checks) = &self.basis.checks {
            for check in &checks.checks {
                out.push(format!(
                    "  {}. {} · {} · {}",
                    check.index + 1,
                    check.command,
                    check_exit_text(check),
                    check.duration_ms
                ));
            }
        }
        out.push("还缺什么：".to_owned());
        for line in &self.missing {
            out.push("  - ".to_owned() + &line.text);
        }
        out.push("交到了哪：".to_owned() + &self.where_text.text);
        out.push(
            "接受了吗：".to_owned() + &with_time(&self.accepted.state.text, self.accepted.state.at),
        );
        if let Some(revisions) = &self.accepted.revisions {
            for line in revisions {
                out.push("  ".to_owned() + &with_time(&line.text, line.at));
            }
        }
        if !self.history.is_empty() {
            out.push(format!("之前的结果 {} 份：", self.history.len()));
            for item in &self.history {
                out.push(format!(
                    "  第 {} 次结果 · 第 {} 版要求 · {} · {}",
                    item.attempt,
                    item.version,
                    clock(item.at),
                    item.word
                ));
            }
        }
        out.join("\n")
    }
}

/// 交付记录锚点：最后一份 state=Ready 且 origin=Agent 的报告（交付记录和浮框读同一份）。
pub(crate) fn delivery_report(task: &Task) -> Option<&Report> {
    task.reports
        .iter()
        .rev()
        .find(|report| report.state == ReportState::Ready && report.origin == ReportOrigin::Agent)
}

/// 交付记录唯一的派生处；门任务、总任务、没交过 Ready 的任务返回 None。
pub fn delivery_for(data_dir: &Path, task: &Task, gate: Option<&Task>) -> Option<DeliveryRecord> {
    if task.is_gate() || task.is_graph_root() {
        return None;
    }
    let anchor = delivery_report(task)?;
    let attempt = anchor.attempt_id.0;
    let version = anchor.version.max(1);
    let current = task.requirement_version().max(1);
    let acceptance = task.acceptance_for(&anchor.id);

    let (verdict, verdict_at, note, record, checks, passed, gate_missing) =
        basis_for(gate, anchor, acceptance);
    let mut missing = gate_missing;
    if let Some(question) = &anchor.question {
        missing.push(line(format!("它在报告里问的：{question}"), "wait"));
    }
    if let Some(later) = later_report(task, anchor) {
        missing.push(line(
            format!(
                "之后第 {} 次没交出结果（{}）：{}",
                later.attempt_id.0,
                later_word(later),
                later.summary
            ),
            "wait",
        ));
    }
    if version < current {
        missing.push(line(
            format!("这份是第 {version} 版要求的结果，要求已改到第 {current} 版：没按当前要求验证"),
            "wait",
        ));
    }
    if missing.is_empty() {
        missing.push(line("没有记录到没验证或判断不了的部分", "muted"));
    }

    let accepted = accepted_for(task, anchor, acceptance, gate, passed, version, current);
    let word = if acceptance.is_some() {
        line("你接受了", "done")
    } else if version < current {
        line("旧版要求的结果", "muted")
    } else if !passed {
        line("检查未证明", "wait")
    } else {
        line("等你接受", "wait")
    };
    // 交付差异按开始快照和这份报告的交付提交比（命令改的也算）；没有交付提交的旧报告
    // 照旧拿开始快照和当前工作树比。旧的「从写类工具事件取 changed_files」不再作为来源。
    let diff = crate::snapshot::delivery_diff(data_dir, task, Some(&anchor.id), false).summary;
    let changed = task.write_scope.as_ref().map(|_| {
        diff.files
            .iter()
            .map(|file| file.path.clone())
            .collect::<Vec<_>>()
    });
    let changed_line = task
        .write_scope
        .as_ref()
        .map(|_| diff.delivery_line(crate::snapshot::has_start_snapshot(data_dir, task)));
    let mut attention = if task.write_scope.is_some() {
        attention_of(&diff)
    } else {
        Vec::new()
    };
    // 世界外那条：task_report 里写的路径 + 建议；只读任务也可能有。
    for change in &anchor.outside {
        attention.push(DeliveryAttention {
            kind: "outside".to_owned(),
            path: change.path.clone(),
            suggestion: Some(change.suggestion.clone()),
        });
    }
    let history = history_for(task, gate, anchor);
    Some(DeliveryRecord {
        attempt,
        version,
        word,
        what: DeliveryWhat {
            summary: anchor.summary.clone(),
            at: sec(anchor.at),
            attempt,
            version,
            attention,
            changed,
            changed_line,
            leftover_line: leftover_line(&anchor.leftover_processes),
            bash: task.bash,
        },
        basis: DeliveryBasis {
            version: line(
                version_text(version, current),
                if version < current { "wait" } else { "plain" },
            ),
            verdict: line_at(
                verdict,
                if acceptance.is_some() || passed {
                    "done"
                } else {
                    "wait"
                },
                verdict_at,
            ),
            note,
            record: line(record, "plain"),
            checks,
        },
        missing,
        where_text: line("没有外部接续", "muted"),
        accepted,
        history,
    })
}

#[allow(clippy::type_complexity)]
fn basis_for(
    gate: Option<&Task>,
    anchor: &Report,
    acceptance: Option<&Acceptance>,
) -> (
    String,
    Option<i64>,
    Option<String>,
    String,
    Option<DeliveryChecks>,
    bool,
    Vec<DeliveryLine>,
) {
    let mut missing = Vec::new();
    if let Some(gate) = gate {
        let verdict = gate
            .verdicts
            .iter()
            .rev()
            .find(|verdict| verdict.candidate.report_id == anchor.id);
        if gate.is_program_gate() {
            if let Some(verdict) = verdict {
                let report = gate
                    .reports
                    .iter()
                    .find(|report| report.id == verdict.gate_report);
                let applies = gate.verdict_applies(&anchor.id, verdict);
                let word = match verdict.conclusion {
                    GateConclusion::Pass => "程序判了通过",
                    GateConclusion::NeedsFix => "程序判了需修正",
                    GateConclusion::Undetermined => "未确定",
                };
                let mut text = format!(
                    "程序门「{}」{} · 第 {} 版命令",
                    gate.title, word, verdict.commands_version
                );
                if !applies {
                    text.push_str(&format!(
                        "；命令已改成第 {} 版，这次判定不再算数",
                        gate.commands_version()
                    ));
                }
                if verdict.conclusion == GateConclusion::Undetermined {
                    let reason = report
                        .map(|report| undetermined_reason(&report.summary))
                        .unwrap_or("没跑完");
                    text = format!(
                        "程序门「{}」未确定（{reason}）：不算通过，也不算有错",
                        gate.title
                    );
                    let skipped = report
                        .map(|report| skipped_commands(&report.checks))
                        .unwrap_or_default();
                    missing.push(line(
                        format!(
                            "程序门这次没有结论：{reason}{}",
                            if skipped.is_empty() {
                                String::new()
                            } else {
                                format!("；没跑的：{}", skipped.join("、"))
                            }
                        ),
                        "wait",
                    ));
                }
                let checks = report.map(|report| DeliveryChecks {
                    commands: gate
                        .gate_commands()
                        .iter()
                        .map(|command| command.command.clone())
                        .collect(),
                    checks: report.checks.iter().map(read_check).collect(),
                });
                let record = report.map_or_else(
                    || "没有记录：程序门还没跑完这一次".to_owned(),
                    |report| {
                        format!(
                            "程序记的：第 {} 版命令，{} 条里跑了 {} 条",
                            verdict.commands_version,
                            report.checks.len(),
                            report
                                .checks
                                .iter()
                                .filter(|check| check.outcome != GateCheckOutcome::Skipped)
                                .count()
                        )
                    },
                );
                return (
                    text,
                    Some(sec(verdict.at)),
                    None,
                    record,
                    checks,
                    verdict.conclusion == GateConclusion::Pass && applies,
                    missing,
                );
            }
            if gate
                .latest_attempt()
                .is_some_and(|attempt| attempt.ended_at.is_none())
            {
                return (
                    format!("程序门「{}」正在跑，还没有结论", gate.title),
                    None,
                    None,
                    "没有记录：程序门还没跑完这一次".to_owned(),
                    None,
                    false,
                    missing,
                );
            }
            if gate
                .latest_attempt()
                .is_some_and(|attempt| attempt.end == Some(tasks::AttemptEnd::Interrupted))
            {
                return (
                    format!("程序门「{}」这次被打断，没有结论", gate.title),
                    None,
                    None,
                    "没有记录：程序门这次没有写出结论".to_owned(),
                    None,
                    false,
                    missing,
                );
            }
            return (
                format!("未证明：程序门「{}」还没检查这一份", gate.title),
                None,
                None,
                "没有记录：程序门还没跑过这一份".to_owned(),
                None,
                false,
                missing,
            );
        }

        // 用户判的里程碑门。
        let report = gate_report_for(gate, &anchor.id);
        let frozen = gate.gate_checks();
        let record = report.map_or_else(
            || "没有记录：核查还没报回".to_owned(),
            |report| {
                if report.checks.is_empty() {
                    format!(
                        "没有程序记录。核查是门任务的 ThinAgent 做的，它报的：{}",
                        report.summary
                    )
                } else {
                    let passed = report
                        .checks
                        .iter()
                        .filter(|check| check.passed == Some(true))
                        .count();
                    format!(
                        "检查第 {} 版（要求第 {} 版）：{} 条里过 {} 条；核查报的：{}",
                        frozen.map_or(0, |frozen| frozen.version),
                        frozen.map_or(0, |frozen| frozen.requirement_version),
                        report.checks.len(),
                        passed,
                        report.summary
                    )
                }
            },
        );
        // 检查逐条结果与程序门共用 DeliveryChecks：判据项的命令位放检查文本（前端优先显示 text）。
        let checks = report.map(|report| DeliveryChecks {
            commands: frozen
                .map(|frozen| {
                    frozen
                        .current()
                        .items
                        .iter()
                        .filter_map(|item| item.command.clone())
                        .collect()
                })
                .unwrap_or_default(),
            checks: report.checks.iter().map(read_check).collect(),
        });
        if let Some(verdict) = verdict {
            let word = if verdict.conclusion == GateConclusion::Pass {
                "你判了通过"
            } else {
                "你判了需修正"
            };
            return (
                format!("里程碑「{}」{}", gate.title, word),
                Some(sec(verdict.at)),
                verdict.note.clone(),
                record,
                checks,
                verdict.conclusion == GateConclusion::Pass,
                missing,
            );
        }
        return (
            format!("未证明：里程碑「{}」还没判这一份", gate.title),
            None,
            None,
            record,
            checks,
            false,
            missing,
        );
    }

    let verdict = match acceptance {
        Some(_acceptance) => "没安排门任务：你接受了这一份，接受就算这次检查".to_owned(),
        None => "未证明：没安排门任务，等你接受（接受就算这次检查）".to_owned(),
    };
    (
        verdict,
        acceptance.map(|acceptance| sec(acceptance.at)),
        None,
        "没有记录：没有程序跑过检查".to_owned(),
        None,
        true,
        missing,
    )
}

fn accepted_for(
    task: &Task,
    anchor: &Report,
    acceptance: Option<&Acceptance>,
    gate: Option<&Task>,
    passed: bool,
    version: u32,
    current: u32,
) -> DeliveryAccepted {
    let revisions = revisions_for(task);
    if let Some(acceptance) = acceptance {
        return DeliveryAccepted {
            state: line_at(
                format!("你接受了 · 第 {} 版要求", acceptance.version),
                "done",
                Some(sec(acceptance.at)),
            ),
            revisions,
        };
    }
    let earlier = task
        .acceptances
        .iter()
        .rev()
        .find(|acceptance| acceptance.report_id != anchor.id);
    let prefix = earlier.map_or_else(String::new, |acceptance| {
        let attempt = task
            .reports
            .iter()
            .find(|report| report.id == acceptance.report_id)
            .map_or_else(|| "?".to_owned(), |report| report.attempt_id.0.to_string());
        format!(
            "接受过的是第 {attempt} 次结果（第 {} 版要求）；",
            acceptance.version
        )
    });
    let text = if version < current {
        format!("{prefix}这一份是旧版要求的，不能再接受；等它按第 {current} 版交新的")
    } else if let Some(gate) = gate
        && !passed
    {
        format!(
            "{prefix}还没接受：{}判通过以后才能接受",
            if gate.is_program_gate() {
                "程序门"
            } else {
                "里程碑"
            }
        )
    } else {
        format!("{prefix}这一份还没接受")
    };
    DeliveryAccepted {
        state: line(
            text,
            if version < current || (gate.is_some() && !passed) {
                "muted"
            } else {
                "wait"
            },
        ),
        revisions,
    }
}

fn revisions_for(task: &Task) -> Option<Vec<DeliveryLine>> {
    let mut lines = Vec::new();
    for (index, version) in task.versions.iter().enumerate() {
        if version.source != VersionSource::UserAgreed || index == 0 {
            continue;
        }
        let previous = &task.versions[index - 1];
        let requirement_changed =
            version.requirement != previous.requirement || version.dod != previous.dod;
        let scope_changed = version.write_scope != previous.write_scope;
        let what = match (requirement_changed, scope_changed) {
            (true, true) => "改了要求和写入范围",
            (true, false) => "改了要求",
            (false, true) => "改了写入范围",
            (false, false) => "新版本",
        };
        lines.push(line_at(
            format!("第 {} 版 · {what}", index + 1),
            "plain",
            Some(sec(version.at)),
        ));
    }
    (!lines.is_empty()).then_some(lines)
}

fn history_for(task: &Task, gate: Option<&Task>, anchor: &Report) -> Vec<DeliveryHistoryItem> {
    task.reports
        .iter()
        .rev()
        .filter(|report| {
            report.id != anchor.id
                && report.state == ReportState::Ready
                && report.origin == ReportOrigin::Agent
        })
        .map(|report| {
            let accepted = task.acceptance_for(&report.id).is_some();
            let word = if accepted {
                "你接受过".to_owned()
            } else if let Some(gate) = gate {
                gate.verdicts
                    .iter()
                    .rev()
                    .find(|verdict| verdict.candidate.report_id == report.id)
                    .map_or_else(
                        || "被新的一份替下".to_owned(),
                        |verdict| match verdict.conclusion {
                            GateConclusion::Pass => "判了通过".to_owned(),
                            GateConclusion::NeedsFix => "判了需修正".to_owned(),
                            GateConclusion::Undetermined => "未确定".to_owned(),
                        },
                    )
            } else {
                "被新的一份替下".to_owned()
            };
            DeliveryHistoryItem {
                attempt: report.attempt_id.0,
                version: report.version.max(1),
                word,
                at: sec(report.at),
                accepted,
            }
        })
        .collect()
}

fn later_report<'a>(task: &'a Task, anchor: &Report) -> Option<&'a Report> {
    task.reports.iter().rev().find(|report| {
        report.at > anchor.at && report.id != anchor.id && !later_word(report).is_empty()
    })
}

fn later_word(report: &Report) -> &'static str {
    if report.origin == ReportOrigin::Package {
        return "任务包缺";
    }
    if report.origin == ReportOrigin::Executor {
        return "";
    }
    match report.state {
        ReportState::Blocked => "卡住了",
        ReportState::Failed => "失败",
        ReportState::Waiting => "",
        ReportState::Ready => "",
    }
}

fn version_text(version: u32, current: u32) -> String {
    if version < current {
        format!("第 {version} 版要求（当前是第 {current} 版）")
    } else {
        format!("第 {version} 版要求")
    }
}

fn gate_report_for<'a>(gate: &'a Task, anchor: &ReportId) -> Option<&'a Report> {
    gate.reports.iter().rev().find(|report| {
        gate.attempt(report.attempt_id)
            .and_then(|attempt| attempt.handoffs.first())
            .is_some_and(|handoff| &handoff.report_id == anchor)
    })
}

fn undetermined_reason(summary: &str) -> &str {
    summary
        .strip_prefix("程序门未确定：")
        .unwrap_or(summary)
        .trim()
}

fn skipped_commands(checks: &[GateCheck]) -> Vec<String> {
    checks
        .iter()
        .filter(|check| check.outcome == GateCheckOutcome::Skipped)
        .map(|check| check.command.clone())
        .collect()
}

fn check_kind_key(kind: GateCheckKind) -> &'static str {
    match kind {
        GateCheckKind::Executable => "executable",
        GateCheckKind::Criteria => "criteria",
    }
}

fn read_check(check: &GateCheck) -> TaskReadGateCheck {
    TaskReadGateCheck {
        index: check.index,
        command: check.command.clone(),
        kind: check.kind.map(check_kind_key).map(str::to_owned),
        text: check.text.clone(),
        passed: check.passed,
        exit_code: check.exit_code,
        outcome: match check.outcome {
            GateCheckOutcome::Ran => "ran",
            GateCheckOutcome::TimedOut => "timed_out",
            GateCheckOutcome::SpawnFailed => "spawn_failed",
            GateCheckOutcome::Stopped => "stopped",
            GateCheckOutcome::Skipped => "skipped",
        }
        .to_owned(),
        duration_ms: check.duration_ms,
        tail: check.tail.clone(),
        spill: check.spill.clone(),
    }
}

fn check_exit_text(check: &TaskReadGateCheck) -> String {
    match check.exit_code {
        Some(code) => format!("退出码 {code}"),
        None => match check.outcome.as_str() {
            "timed_out" => "超时".to_owned(),
            "spawn_failed" => "起不来".to_owned(),
            "stopped" => "被停".to_owned(),
            "skipped" => "没跑".to_owned(),
            _ => "没有退出码".to_owned(),
        },
    }
}

fn line(text: impl Into<String>, tone: &str) -> DeliveryLine {
    line_at(text, tone, None)
}

fn line_at(text: impl Into<String>, tone: &str, at: Option<i64>) -> DeliveryLine {
    DeliveryLine {
        text: text.into(),
        tone: tone.to_owned(),
        at,
    }
}

/// T059 F6：任务时间都是 unix 毫秒；交付记录统一换成 unix 秒。
fn sec(at_ms: i64) -> i64 {
    at_ms.div_euclid(1000)
}

fn with_time(text: &str, at: Option<i64>) -> String {
    at.map_or_else(|| text.to_owned(), |at| format!("{text} · {}", clock(at)))
}

/// 本机本地时区：TZ 环境优先，其次 /etc/localtime 指向的 IANA 名，最后 UTC。
pub(crate) fn local_timezone() -> chrono_tz::Tz {
    if let Ok(name) = std::env::var("TZ")
        && let Ok(zone) = name.parse()
    {
        return zone;
    }
    if let Ok(path) = std::fs::read_link("/etc/localtime")
        && let Some(name) = path
            .to_str()
            .and_then(|path| path.split("zoneinfo/").nth(1))
        && let Ok(zone) = name.parse()
    {
        return zone;
    }
    chrono_tz::UTC
}

fn clock(at: i64) -> String {
    clock_in(local_timezone(), at)
}

fn clock_in(zone: chrono_tz::Tz, at: i64) -> String {
    use chrono::{Datelike, TimeZone, Timelike};
    let Some(time) = zone.timestamp_opt(at, 0).single() else {
        return "时间未知".to_owned();
    };
    format!(
        "{}月{}日 {:02}:{:02}",
        time.month(),
        time.day(),
        time.hour(),
        time.minute()
    )
}

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod tests;

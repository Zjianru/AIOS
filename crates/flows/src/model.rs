//! 流程的数据形状：稳定身份、来源、草稿/归档、完整版本和回执。
//!
//! 一版就是一张整图（步骤、连线、线路）；步骤里的 who/members 只记角色 id，
//! skills 只记能力 id，Kind/你/程序写成固定标记。画布位置不在这里，留在页面本机。

use serde::{Deserialize, Serialize};

/// 流程库文件名；和任务库、项目库、角色库同放在数据目录。
pub const FLOWS_DB_FILE: &str = "flows.sqlite";
/// 流程版本的 schema 版本；每次改结构升一版，旧版本按默认值读回。
pub const FLOW_SCHEMA_VERSION: u32 = 1;

/// 流程从哪来：内置、你建的、导入。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowSourceKind {
    Builtin,
    User,
    Imported,
}

impl FlowSourceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::User => "user",
            Self::Imported => "imported",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "builtin" => Ok(Self::Builtin),
            "user" => Ok(Self::User),
            "imported" => Ok(Self::Imported),
            _ => Err(format!("不认识的流程来源：{raw}")),
        }
    }
}

/// 这一版是谁定的（和角色同一个词表）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DecidedBy {
    User,
    KindApproved,
}

impl DecidedBy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::KindApproved => "kind-approved",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "user" => Ok(Self::User),
            "kind-approved" => Ok(Self::KindApproved),
            _ => Err(format!("不认识的定版人：{raw}")),
        }
    }
}

/// 步骤的类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowNodeKind {
    Station,
    Ask,
    Stack,
    Gate,
    Pool,
    Join,
    Start,
    End,
}

impl FlowNodeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Station => "station",
            Self::Ask => "ask",
            Self::Stack => "stack",
            Self::Gate => "gate",
            Self::Pool => "pool",
            Self::Join => "join",
            Self::Start => "start",
            Self::End => "end",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "station" => Ok(Self::Station),
            "ask" => Ok(Self::Ask),
            "stack" => Ok(Self::Stack),
            "gate" => Ok(Self::Gate),
            "pool" => Ok(Self::Pool),
            "join" => Ok(Self::Join),
            "start" => Ok(Self::Start),
            "end" => Ok(Self::End),
            _ => Err(format!("不认识的步骤类型：{raw}")),
        }
    }
}

/// 汇合规则。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowJoinMode {
    All,
    Done,
    Any,
}

impl FlowJoinMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Done => "done",
            Self::Any => "any",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "all" => Ok(Self::All),
            "done" => Ok(Self::Done),
            "any" => Ok(Self::Any),
            _ => Err(format!("不认识的汇合规则：{raw}")),
        }
    }
}

/// 起点怎么开一轮。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowStartMode {
    Manual,
    Cron,
}

impl FlowStartMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Cron => "cron",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "manual" => Ok(Self::Manual),
            "cron" => Ok(Self::Cron),
            _ => Err(format!("不认识的起点方式：{raw}")),
        }
    }
}

/// 逐条展开时一份失败怎么办。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowOnFail {
    Stop,
    Gap,
    Drop,
}

impl FlowOnFail {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Gap => "gap",
            Self::Drop => "drop",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "stop" => Ok(Self::Stop),
            "gap" => Ok(Self::Gap),
            "drop" => Ok(Self::Drop),
            _ => Err(format!("不认识的失败处理：{raw}")),
        }
    }
}

/// 定时频率。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowFreq {
    Hour,
    Day,
    Week,
    Month,
    Cron,
}

impl FlowFreq {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "hour",
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
            Self::Cron => "cron",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "hour" => Ok(Self::Hour),
            "day" => Ok(Self::Day),
            "week" => Ok(Self::Week),
            "month" => Ok(Self::Month),
            "cron" => Ok(Self::Cron),
            _ => Err(format!("不认识的频率：{raw}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowDod {
    pub text: String,
    pub auto: bool,
}

/// 引用上游某一步的一个输出；node = 起点时 out 是起点的变量。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowRef {
    pub node: String,
    pub out: String,
}

/// 输入一行：名字 + 值（引用上游，或者手写）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowIn {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "ref")]
    pub ref_: Option<FlowRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// 输出一行：名字 + 一句描述；list = 是一组（可被逐条展开）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowOut {
    pub name: String,
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub list: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// 结果分几种：每种一条出边。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowOutcome {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub when: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// 等你确认：给你看什么、要你填的、多久不回算超时。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowAsk {
    #[serde(default)]
    pub show: String,
    #[serde(default)]
    pub fields: Vec<FlowOut>,
    pub days: u32,
}

/// 到点开一轮的设法。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowSchedule {
    pub freq: FlowFreq,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<u32>,
    #[serde(default)]
    pub time: String,
    #[serde(default)]
    pub days: Vec<u32>,
    #[serde(default)]
    pub cron: String,
    #[serde(default)]
    pub tz: String,
}

/// 起点的变量：你说开始时要填的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowVar {
    pub name: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowLoop {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    #[serde(default)]
    pub until: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowLimit {
    pub max: u32,
    pub parallel: u32,
}

/// 一条线路（一件能做成的事在图上走过的一条）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowLine {
    pub id: String,
    pub index: u32,
    pub name: String,
    #[serde(default)]
    pub what: String,
    pub color: String,
}

/// 一步。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowNode {
    pub id: String,
    pub kind: FlowNodeKind,
    pub name: String,
    #[serde(default)]
    pub lines: Vec<String>,
    /// 画布位置：只在页面本机；检查时可以带上来算顺序，保存时不落库。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<FlowPoint>,
    /// 谁来做：角色 id，或 Kind / 你 / 程序。只记 id。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub who: Vec<String>,
    /// 这一步另配的技能：能力 id。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub recv: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub give: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dod: Vec<FlowDod>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fan: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<FlowLimit>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rhythm: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default)]
    pub user: bool,
    #[serde(default)]
    pub ext: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "loop")]
    pub loop_: Option<FlowLoop>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rule: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<FlowJoinMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<FlowStartMode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ins: Vec<FlowIn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outs: Vec<FlowOut>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outcomes: Vec<FlowOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<FlowAsk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over: Option<FlowRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_fail: Option<FlowOnFail>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<FlowSchedule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vars: Vec<FlowVar>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub result: Vec<FlowIn>,
    /// Kind 起草时自己加的说明；检查里作为提示显示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto: Option<String>,
}

/// 一条连线。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowEdge {
    pub id: String,
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub line_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

/// 一版流程的整张图。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowGraph {
    #[serde(default)]
    pub lines: Vec<FlowLine>,
    #[serde(default)]
    pub nodes: Vec<FlowNode>,
    #[serde(default)]
    pub edges: Vec<FlowEdge>,
}

impl FlowGraph {
    pub fn normalize(&mut self) -> Result<(), crate::FlowError> {
        if self.nodes.len() > 500 {
            return Err(crate::FlowError::Invalid("一张流程最多 500 步".to_owned()));
        }
        let mut seen = std::collections::BTreeSet::new();
        for node in &mut self.nodes {
            node.id = node.id.trim().to_owned();
            node.name = node.name.trim().to_owned();
            if node.id.is_empty() {
                return Err(crate::FlowError::Invalid("步骤的 id 不能为空".to_owned()));
            }
            if node.name.is_empty() {
                return Err(crate::FlowError::Invalid(format!(
                    "步骤「{}」没有名字",
                    node.id
                )));
            }
            if !seen.insert(node.id.clone()) {
                return Err(crate::FlowError::Invalid(format!(
                    "步骤 id 重复：{}",
                    node.id
                )));
            }
            node.who = dedupe(&node.who);
            node.skills = dedupe(&node.skills);
            node.lines = dedupe(&node.lines);
            node.members = dedupe(&node.members);
            if node.kind == FlowNodeKind::Ask && node.ask.is_none() {
                return Err(crate::FlowError::Invalid(format!(
                    "「等你确认」步骤「{}」少了要你确认什么",
                    node.name
                )));
            }
        }
        let mut edge_seen = std::collections::BTreeSet::new();
        for edge in &mut self.edges {
            edge.id = edge.id.trim().to_owned();
            if edge.id.is_empty() {
                return Err(crate::FlowError::Invalid("连线的 id 不能为空".to_owned()));
            }
            if !edge_seen.insert(edge.id.clone()) {
                return Err(crate::FlowError::Invalid(format!(
                    "连线 id 重复：{}",
                    edge.id
                )));
            }
            if !seen.contains(&edge.source) || !seen.contains(&edge.target) {
                return Err(crate::FlowError::Invalid(format!(
                    "连线 {} 指向了不存在的步骤",
                    edge.id
                )));
            }
            if edge.source == edge.target {
                return Err(crate::FlowError::Invalid("一步不能连到自己".to_owned()));
            }
            edge.line_id = edge.line_id.trim().to_owned();
        }
        let mut line_seen = std::collections::BTreeSet::new();
        for line in &mut self.lines {
            line.id = line.id.trim().to_owned();
            line.name = line.name.trim().to_owned();
            if line.id.is_empty() || line.name.is_empty() {
                return Err(crate::FlowError::Invalid("线路要有 id 和名字".to_owned()));
            }
            if !line_seen.insert(line.id.clone()) {
                return Err(crate::FlowError::Invalid(format!(
                    "线路 id 重复：{}",
                    line.id
                )));
            }
        }
        Ok(())
    }
}

fn dedupe(values: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        let value = value.trim();
        if !value.is_empty() && !out.iter().any(|item| item == value) {
            out.push(value.to_owned());
        }
    }
    out
}

/// 一个流程的身份和当前指针；版本正文在 FlowVersion。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flow {
    pub id: String,
    pub name: String,
    pub source_kind: FlowSourceKind,
    /// 来源说明：导入时写「谁的哪个文件」；你建的写「你建的」。
    pub source: String,
    pub draft: bool,
    pub archived: bool,
    pub current_version: u32,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 一版流程的整张图。
#[derive(Debug, Clone, PartialEq)]
pub struct FlowVersion {
    pub flow_id: String,
    pub version: u32,
    pub schema_version: u32,
    pub graph: FlowGraph,
    /// 这一版改了什么（原型里的 note）。
    pub note: String,
    pub decided_by: DecidedBy,
    pub created_at: i64,
}

/// 新建流程要写的第一版。
#[derive(Debug, Clone, PartialEq)]
pub struct NewFlow {
    pub name: String,
    pub source_kind: FlowSourceKind,
    pub source: String,
    pub graph: FlowGraph,
}

/// 保存一版已有流程。
#[derive(Debug, Clone, PartialEq)]
pub struct FlowUpdate {
    pub name: Option<String>,
    pub graph: FlowGraph,
    pub note: String,
    pub decided_by: DecidedBy,
}

/// 一次写入的回执；同一个请求号读回同一份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteReceipt {
    pub request_id: String,
    pub action: String,
    pub flow_id: String,
    pub version: u32,
    pub created_at: i64,
}

//! 角色的数据形状：稳定身份、状态、项目归属、完整版本和回执。

use serde::{Deserialize, Serialize};

/// 角色库文件名；和任务库、项目库同放在数据目录。
pub const TEAM_DB_FILE: &str = "team.sqlite";
/// 角色版本的 schema 版本；每次改结构升一版，旧版本按默认值读回。
pub const ROLE_SCHEMA_VERSION: u32 = 1;

/// 一个角色现在的状态。试岗和停用由之后的票写，第一版只会写在职。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RoleStatus {
    Probation,
    Active,
    Disabled,
}

impl RoleStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Probation => "probation",
            Self::Active => "active",
            Self::Disabled => "disabled",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "probation" => Ok(Self::Probation),
            "active" => Ok(Self::Active),
            "disabled" => Ok(Self::Disabled),
            _ => Err(format!("不认识的角色状态：{raw}")),
        }
    }
}

/// 这一版是谁定的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DecidedBy {
    User,
    KindApproved,
    Onboarding,
}

impl DecidedBy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::KindApproved => "kind-approved",
            Self::Onboarding => "onboarding",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "user" => Ok(Self::User),
            "kind-approved" => Ok(Self::KindApproved),
            "onboarding" => Ok(Self::Onboarding),
            _ => Err(format!("不认识的定版人：{raw}")),
        }
    }
}

/// 资料是「查」还是「带」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KnowledgeMode {
    Look,
    Carry,
}

impl KnowledgeMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Look => "look",
            Self::Carry => "carry",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "look" => Ok(Self::Look),
            "carry" => Ok(Self::Carry),
            _ => Err(format!("不认识的资料用法：{raw}")),
        }
    }
}

/// 角色选的模型。空着 = 跟着 Kind。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleModel {
    pub connection: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// 一版角色带的资料。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeRef {
    pub material_id: String,
    pub mode: KnowledgeMode,
}

/// 一版角色里写着的经验：来自哪件事、第几版。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperienceRef {
    pub task_id: String,
    pub task_version: u32,
    #[serde(default)]
    pub note: String,
}

/// 一版角色的完整修订。不是拼接的提示词，是结构化的配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleProfile {
    pub name: String,
    #[serde(default)]
    pub color: String,
    /// 一句话说它。
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub responsible: String,
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub self_check: String,
    #[serde(default)]
    pub not_do: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<RoleModel>,
    #[serde(default)]
    pub write_files: bool,
    #[serde(default)]
    pub run_commands: bool,
    #[serde(default)]
    pub knowledge: Vec<KnowledgeRef>,
    #[serde(default)]
    pub experience: Vec<ExperienceRef>,
}

impl RoleProfile {
    /// 规范化后再落库：去首尾空白、技能去重、空模型变成「跟 Kind」。
    pub fn normalize(mut self) -> Result<Self, crate::TeamError> {
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() {
            return Err(crate::TeamError::Invalid("名字不能为空".to_owned()));
        }
        if self.name.chars().any(char::is_control) {
            return Err(crate::TeamError::Invalid("名字里不能有控制字符".to_owned()));
        }
        self.color = self.color.trim().to_owned();
        if self.color.is_empty() {
            self.color = palette_color(&self.name);
        }
        self.summary = self.summary.trim().to_owned();
        self.responsible = self.responsible.trim().to_owned();
        self.how = self.how.trim().to_owned();
        self.self_check = self.self_check.trim().to_owned();
        self.not_do = self.not_do.trim().to_owned();
        let mut skills = Vec::with_capacity(self.skills.len());
        for skill in self.skills {
            let skill = skill.trim();
            if !skill.is_empty() && !skills.iter().any(|item| item == skill) {
                skills.push(skill.to_owned());
            }
        }
        self.skills = skills;
        self.model = match self.model {
            None => None,
            Some(model) => {
                let connection = model.connection.trim();
                let name = model.model.trim();
                let effort = model
                    .effort
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned);
                if connection.is_empty() || name.is_empty() {
                    return Err(crate::TeamError::Invalid(
                        "模型要同时写连接和模型名；不选就留空跟着 Kind".to_owned(),
                    ));
                }
                Some(RoleModel {
                    connection: connection.to_owned(),
                    model: name.to_owned(),
                    effort,
                })
            }
        };
        let mut knowledge = Vec::with_capacity(self.knowledge.len());
        for item in self.knowledge {
            let material = item.material_id.trim();
            if material.is_empty() {
                return Err(crate::TeamError::Invalid("资料的 id 不能为空".to_owned()));
            }
            if !knowledge
                .iter()
                .any(|known: &KnowledgeRef| known.material_id == material)
            {
                knowledge.push(KnowledgeRef {
                    material_id: material.to_owned(),
                    mode: item.mode,
                });
            }
        }
        self.knowledge = knowledge;
        let mut experience = Vec::with_capacity(self.experience.len());
        for item in self.experience {
            let task = item.task_id.trim();
            if task.is_empty() {
                return Err(crate::TeamError::Invalid(
                    "经验的来源任务不能为空".to_owned(),
                ));
            }
            experience.push(ExperienceRef {
                task_id: task.to_owned(),
                task_version: item.task_version,
                note: item.note.trim().to_owned(),
            });
        }
        self.experience = experience;
        Ok(self)
    }
}

/// 一个角色的身份和当前指针；版本正文在 RoleVersion。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    pub id: String,
    pub status: RoleStatus,
    pub project_id: Option<String>,
    pub current_version: u32,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 一版角色的完整修订。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleVersion {
    pub role_id: String,
    pub version: u32,
    pub schema_version: u32,
    pub profile: RoleProfile,
    pub change: ChangeRecord,
    pub created_at: i64,
}

/// 每版写清改了什么、为什么、谁定的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRecord {
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub reason: String,
    pub decided_by: DecidedBy,
}

/// 入职要写的第 1 版。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRole {
    pub project_id: Option<String>,
    pub profile: RoleProfile,
    /// 用户的原话，写进第 1 版的「为什么」。
    pub reason: String,
}

/// 改一版已有角色。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleUpdate {
    pub profile: RoleProfile,
    pub change: ChangeRecord,
}

/// 试岗草稿：还没入职，不是正式版本，也不进名册。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleDraft {
    pub role_id: String,
    pub profile: RoleProfile,
    /// 用户的原话，入职时写进第 1 版的「为什么」。
    pub reason: String,
    pub created_at: i64,
}

/// 一次写入的回执；同一个请求号读回同一份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteReceipt {
    pub request_id: String,
    pub action: String,
    pub role_id: String,
    pub version: u32,
    pub created_at: i64,
}

/// 角色头像的默认色；名字相同就同色，不靠随机。
pub fn palette_color(name: &str) -> String {
    const COLORS: [&str; 8] = [
        "#6b7cff", "#d9822b", "#3fa66b", "#9b6bd9", "#c25454", "#2f9bb3", "#a58b2f", "#6b7280",
    ];
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in name.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    COLORS[usize::try_from(hash % COLORS.len() as u64).unwrap_or(0)].to_owned()
}

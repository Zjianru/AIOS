//! 清单、导入批次和来源记录的数据形状。

use serde::{Deserialize, Serialize};

/// 清单里的格式名；不是这个名就不是 AIOS 分享文件。
pub const FORMAT: &str = "aios-share";
/// 当前格式版本；对不上整份拒收（09 篇 8.1，照 n8n）。
pub const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ItemKind {
    Flow,
    Role,
    Skill,
}

impl ItemKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Flow => "flow",
            Self::Role => "role",
            Self::Skill => "skill",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "flow" => Some(Self::Flow),
            "role" => Some(Self::Role),
            "skill" => Some(Self::Skill),
            _ => None,
        }
    }
}

/// 「要连什么」的一行：只写名字和怎么连，值永远不进来。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Need {
    pub what: String,
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub used_by: String,
}

/// 清单里的一项引用（一起带上的角色/技能）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemRef {
    pub kind: ItemKind,
    pub id: String,
}

/// 清单里的一项：身份、版本、文件位置和缺什么。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestItem {
    pub id: String,
    pub kind: ItemKind,
    pub name: String,
    #[serde(default)]
    pub version: String,
    /// 包里的文件或目录；技能是目录前缀。
    pub file: String,
    #[serde(default)]
    pub needs: Vec<Need>,
    /// 被谁用到：角色/流程步骤；和 .5 的 usedBy 同一份事实，不另算。
    #[serde(default)]
    pub used_by: Vec<String>,
    /// 角色的资料：默认不带，只写名字。
    #[serde(default)]
    pub knowledge: Vec<String>,
    /// 权限不带：文件里永远是 false，页面写「权限没带，自己开」。
    #[serde(default)]
    pub permissions_included: bool,
    /// 用到的角色/技能，已在清单里各占一项。
    #[serde(default)]
    pub brings: Vec<ItemRef>,
}

/// 一个 .aios 的清单（manifest.json）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub format: String,
    pub format_version: u32,
    /// 导出时间（Unix 毫秒）。
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported_by: Option<String>,
    pub items: Vec<ManifestItem>,
    #[serde(default)]
    pub needs: Vec<Need>,
}

impl Manifest {
    /// 格式名和版本都对才放行；版本不对整份拒收。
    pub fn check(&self) -> Result<(), crate::ShareError> {
        if self.format != FORMAT {
            return Err(crate::ShareError::Manifest(format!(
                "格式名是「{}」，这里认「{FORMAT}」",
                self.format
            )));
        }
        if self.format_version != FORMAT_VERSION {
            return Err(crate::ShareError::UnsupportedFormat {
                found: self.format_version,
                supported: FORMAT_VERSION,
            });
        }
        Ok(())
    }
}

/// 导出时页面选中的一项；服务层再补齐用到的角色/技能。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareItem {
    pub id: String,
    pub kind: ItemKind,
}

/// 导入后一项怎么处理：新加，还是给已有的升/换版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ImportMode {
    Created,
    NewVersion,
}

impl ImportMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::NewVersion => "new-version",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "created" => Some(Self::Created),
            "new-version" => Some(Self::NewVersion),
            _ => None,
        }
    }
}

/// 一次导入的整批记录：哪个文件、谁给的、什么时候，和导进来的每一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareBatch {
    pub id: String,
    pub file: String,
    #[serde(default)]
    pub from_name: String,
    pub created_at: i64,
    pub items: Vec<ShareBatchItem>,
}

/// 导入的一项在本地的身份；删这批时照着它撤。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareBatchItem {
    pub kind: ItemKind,
    /// 导入后的本地 id（流程/角色/技能）。
    pub local_id: String,
    /// 文件里原来的 id。
    pub source_id: String,
    pub name: String,
    #[serde(default)]
    pub source_version: String,
    pub mode: ImportMode,
    /// 作为新版本时，导入前的那一版；删这批时退回去。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_version: Option<u32>,
    /// 技能作为新版本时的待决定上游记录。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_upstream_id: Option<i64>,
    #[serde(default)]
    pub needs: Vec<Need>,
}

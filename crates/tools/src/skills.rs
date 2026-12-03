//! skill 发现、frontmatter 解析与加载（照 DSH skill/skill-filesystem 改回）。
//!
//! 根优先级（后者被前者遮蔽）：项目根 /.agents/skills、<data-dir>/skills、配置的 skill_roots；
//! 不读 ~/.dsh。完整 YAML frontmatter（yaml-rust2 0.13，default-features=false：skill 文件按 UTF-8
//! 读，不需要 encoding 特性）照 DSH 逐字段校验：name/description 必需非空、whenToUse 可选字符串、
//! metadata 可选映射、disable-model-invocation/user-invocable 宽松布尔（bool、1/0、'1'/'0'、
//! true/yes/on/false/no/off），旧键名直接报错；非法 skill 记警告（不再静默丢）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use yaml_rust2::yaml::Hash;
use yaml_rust2::{Yaml, YamlLoader};

use crate::{ToolFailure, ToolSet};

/// skill bundle 的入口文件名。
pub const SKILL_FILE: &str = "SKILL.md";
/// 项目根下的 skill 根（照 DSH project-agents）。
pub const PROJECT_SKILLS: &str = ".agents/skills";
/// 项目根标记。
pub const PROJECT_ROOT_MARKER: &str = ".git";
/// 目录里渲染的 description 上限（照 DSH catalogDescriptionMaxLength 默认 500）。
pub const CATALOG_DESCRIPTION_MAX: usize = 500;

/// 一条可用 skill 的目录摘要（DSH SkillSummary 的子集 + AIOS 的 path/base_dir）。
#[derive(Debug, Clone, PartialEq)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    /// 可选路由提示；照 DSH 不渲染进目录/工具结果，只供消费者读取。
    pub when_to_use: Option<String>,
    pub invocation: SkillInvocation,
    /// 可选 frontmatter metadata 映射；照 DSH 只供消费者读取。
    pub metadata: Option<serde_json::Value>,
    pub path: PathBuf,
    pub base_dir: PathBuf,
}

/// 加载后的 skill：摘要 + 全文 + 来源目录。
#[derive(Debug, Clone, PartialEq)]
pub struct SkillContent {
    pub summary: SkillSummary,
    pub body: String,
}

/// 模型/用户两侧调用策略（DSH SkillInvocationPolicy 的子集：AIOS 没有用户显式 /name 通道）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillInvocation {
    pub model_invocable: bool,
    pub user_invocable: bool,
}

impl Default for SkillInvocation {
    fn default() -> Self {
        Self {
            model_invocable: true,
            user_invocable: true,
        }
    }
}

/// 程序自带的一份 skill：正文编进二进制，来源没有目录，排在所有用户 skill 之后。
///
/// 重名时用户的赢（发现按来源顺序先到先得，用户根在 `skill_roots` 里排在前面）。
/// 自带哪几份由产品装配决定（`Agent::open` 传 `bundled_skills()`）；发现和加载本身
/// 不猜产品有什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundledSkill {
    /// 程序里的名字；发现时仍以正文 frontmatter 的 name 为准。
    pub name: &'static str,
    /// 正文（含 frontmatter），编译期从 `bundled/<name>/SKILL.md` 读进来。
    pub raw: &'static str,
    /// 进目录需要哪一种工具凭证；None = 总是可用。
    pub requires: Option<crate::ToolKey>,
    /// 正文提到的工具；这些工具不在装配出来的工具集里时，skill 不进目录。
    /// 自带 skill 不能指向一个不存在的工具（CLI 没有服务独有的查询/联网工具）。
    pub tools: &'static [&'static str],
    /// 归属的官方插件；Some 时插件关着整份 skill 不进目录（隐含 tools 里的插件工具）。
    pub plugin: Option<crate::PluginId>,
    /// 只给只读工具表的 skill（没有 write/edit/bash/后台任务）。
    pub read_only: bool,
    /// 凭证没存时目录里写给模型的一句话：说明它现在不可用、让用户去哪填。
    /// 不需要条件的 skill 留空。
    pub unavailable_hint: &'static str,
}

impl BundledSkill {
    /// 这一次求值里这份自带 skill 能不能进目录（凭证已存、插件已开或不需要条件）。
    pub fn available(
        &self,
        keys: &std::collections::BTreeSet<crate::ToolKey>,
        plugins: &crate::PluginSwitches,
    ) -> bool {
        self.requires.is_none_or(|key| keys.contains(&key))
            && self.plugin.is_none_or(|plugin| plugins.is_on(plugin))
    }
}

/// 随二进制发布、用户可以加载的 skill。
pub fn bundled_skills() -> &'static [BundledSkill] {
    const BUNDLED: &[BundledSkill] = &[
        BundledSkill {
            name: "aios-settings",
            raw: include_str!("../bundled/aios-settings/SKILL.md"),
            requires: None,
            tools: &["aios_query", "propose_action"],
            read_only: false,
            unavailable_hint: "",
            plugin: None,
        },
        BundledSkill {
            name: "aios-tasks",
            raw: include_str!("../bundled/aios-tasks/SKILL.md"),
            requires: None,
            tools: &["task_accept", "task_stop", "task_update", "propose_action"],
            read_only: false,
            unavailable_hint: "",
            plugin: None,
        },
        BundledSkill {
            name: "aios-calendar",
            raw: include_str!("../bundled/aios-calendar/SKILL.md"),
            requires: None,
            tools: &["aios_query", "propose_action", "appointment_cancel"],
            read_only: false,
            unavailable_hint: "",
            plugin: None,
        },
        BundledSkill {
            name: "aios-memory",
            raw: include_str!("../bundled/aios-memory/SKILL.md"),
            requires: None,
            tools: &[
                "memory_remember",
                "memory_note",
                "memory_search",
                "memory_read",
                "memory_diary",
                "memory_dream_now",
                "memory_undo_dream",
                "memory_delete_note",
            ],
            read_only: false,
            unavailable_hint: "",
            plugin: None,
        },
        BundledSkill {
            name: "investigator",
            raw: include_str!("../bundled/investigator/SKILL.md"),
            requires: None,
            tools: &["task_report"],
            read_only: true,
            unavailable_hint: "",
            plugin: None,
        },
        BundledSkill {
            name: "aios-office",
            raw: include_str!("../bundled/office/SKILL.md"),
            requires: None,
            tools: &["office_read"],
            read_only: true,
            unavailable_hint: "",
            plugin: Some(crate::PluginId::Office),
        },
        BundledSkill {
            name: "aios-team",
            raw: include_str!("../bundled/aios-team/SKILL.md"),
            requires: None,
            tools: &["aios_query", "propose_action"],
            read_only: false,
            unavailable_hint: "",
            plugin: None,
        },
        BundledSkill {
            name: "aios-flows",
            raw: include_str!("../bundled/aios-flows/SKILL.md"),
            requires: None,
            tools: &["aios_query", "propose_action"],
            read_only: false,
            unavailable_hint: "",
            plugin: None,
        },
        BundledSkill {
            name: "aios-guide",
            raw: include_str!("../bundled/aios-guide/SKILL.md"),
            requires: None,
            tools: &["aios_query", "compact_thread"],
            read_only: false,
            unavailable_hint: "",
            plugin: None,
        },
        BundledSkill {
            name: "aios-skills",
            raw: include_str!("../bundled/aios-skills/SKILL.md"),
            requires: None,
            tools: &["aios_query", "propose_action"],
            read_only: false,
            unavailable_hint: "",
            plugin: None,
        },
        BundledSkill {
            name: "web",
            raw: include_str!("../bundled/web/SKILL.md"),
            requires: Some(crate::ToolKey::WebSearch),
            tools: &["web_search_sources", "web_search", "web_fetch"],
            read_only: false,
            unavailable_hint: "Web search and page reading are unavailable: no enabled provider is ready. If the user asks you to search the web or read a link, say you cannot yet and tell them to save an Exa API key in the settings page (设置 › 模型与连接 › 联网搜索), then ask them to try again.",
            plugin: None,
        },
    ];
    BUNDLED
}

/// 这次装配实际可用的自带 skill：正文提到的工具都在工具集里。
///
/// CLI 的 extra_tools 是空的，所以这几份都不会出现在它的目录里；服务的根会话装了
/// aios_query/propose_action/web，aios-settings 和 web 照常可用；investigator 只要
/// task_report，也就是只有 ThinAgent 看得到。
pub fn bundled_skills_for(tools: &ToolSet) -> Vec<BundledSkill> {
    // 只读任务：THIN_TOOLS 里没有 write/edit/bash/job_*；写任务/开 bash 不装只读 skill。
    let read_only_tools = tools.get("write").is_none()
        && tools.get("edit").is_none()
        && tools.get("bash").is_none()
        && tools.get("job_output").is_none();
    bundled_skills()
        .iter()
        .copied()
        .filter(|skill| skill.tools.iter().all(|name| tools.get(name).is_some()))
        .filter(|skill| !skill.read_only || read_only_tools)
        .collect()
}

/// 一条发现警告（DSH 对非法 skill 打 logger.warn，不静默丢）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillWarning {
    pub path: PathBuf,
    pub message: String,
}

/// 一次发现的完整结果：可用 skill（仅 model-invocable）+ 警告 + 是否不完整。
#[derive(Debug, Default)]
pub struct SkillDiscovery {
    pub skills: Vec<SkillSummary>,
    pub warnings: Vec<SkillWarning>,
    pub incomplete: bool,
}

/// skill frontmatter 的完整字段（DSH skill-filesystem 的 ParsedSkill）。
#[derive(Debug, Clone, PartialEq)]
pub struct SkillFrontmatter {
    pub name: String,
    pub description: String,
    pub when_to_use: Option<String>,
    pub metadata: Option<serde_json::Value>,
    pub invocation: SkillInvocation,
}

struct Discovered {
    summary: SkillSummary,
    body: String,
}

/// 这次运行按哪个 place 读技能：个人，还是某个项目。
///
/// 项目根要一起给（项目自己的 `.agents/skills` 在它下面），place 只决定复制版落在哪。
/// 服务/角色装配按角色和项目填它；CLI 等没有 place 的调用方保持旧默认。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillPlace {
    Personal,
    Project { id: String, root: Option<PathBuf> },
}

/// 没有项目时的 skill 根：个人复制版在最前（同名遮蔽原件），再 <data-dir>/skills。
///
/// 复制版和原件都由 skillstore 管，这里只读目录；Kind 不读 `~/.agents/skills`，
/// 那是项目角色用的登记根，不在这条路径里（D117）。
fn workspace_roots(data_dir: &Path) -> Vec<PathBuf> {
    skillstore::skill_roots(&skillstore::Place::personal(), data_dir, None, &[])
}

/// 按 place 取这次运行的完整 skill 根（顺序即遮蔽优先级）。
///
/// 项目 = 项目 `.agents/skills`、项目复制版、原件、配置根；
/// 个人 = 个人复制版、原件（不读配置根，D117）。复制版同名遮住原件。
pub fn skill_roots_for_place(
    place: &SkillPlace,
    data_dir: &Path,
    configured: &[PathBuf],
) -> Vec<PathBuf> {
    match place {
        SkillPlace::Personal => {
            skillstore::skill_roots(&skillstore::Place::personal(), data_dir, None, &[])
        }
        SkillPlace::Project { id, root } => {
            let project_skills = root.as_ref().map(|root| root.join(PROJECT_SKILLS));
            skillstore::skill_roots(
                &skillstore::Place::project(id.clone()),
                data_dir,
                project_skills.as_deref(),
                configured,
            )
        }
    }
}

/// 旧调用方的 skill 根：项目根/.agents/skills、<data-dir>/skills、配置根（去重、保序）。
///
/// 没有 place 的调用方（CLI、工具单测）仍用这条；服务和角色装配走 `skill_roots_for_place`。
pub fn skill_roots(cwd: &Path, data_dir: &Path, configured: &[PathBuf]) -> Vec<PathBuf> {
    let project_root = find_project_root(cwd);
    let mut roots = vec![
        project_root.join(PROJECT_SKILLS),
        skillstore::origins_root(data_dir),
    ];
    for root in configured {
        if !roots.contains(root) {
            roots.push(root.clone());
        }
    }
    roots
}

/// 从 cwd 向上找项目根（`.git` 所在）；没有就 None。
pub fn project_root(cwd: &Path) -> Option<PathBuf> {
    let mut current = cwd.to_path_buf();
    loop {
        if current.join(PROJECT_ROOT_MARKER).exists() {
            return Some(current);
        }
        let parent = current.parent()?;
        if parent == current {
            return None;
        }
        current = parent.to_path_buf();
    }
}

/// 发现所有可用 skill（仅 model-invocable，供目录注入）。
pub fn discover_skills(
    cwd: &Path,
    data_dir: &Path,
    configured: &[PathBuf],
    bundled: &[BundledSkill],
) -> Vec<SkillSummary> {
    discover_skill_catalog(cwd, data_dir, configured, bundled).skills
}

/// 发现 skill + 警告 + 完整性（非法 skill 不再静默丢）。
pub fn discover_skill_catalog(
    cwd: &Path,
    data_dir: &Path,
    configured: &[PathBuf],
    bundled: &[BundledSkill],
) -> SkillDiscovery {
    discover_skill_catalog_with(cwd, data_dir, configured, bundled, true)
}

pub fn discover_skill_catalog_without_project(
    cwd: &Path,
    data_dir: &Path,
    configured: &[PathBuf],
    bundled: &[BundledSkill],
) -> SkillDiscovery {
    discover_skill_catalog_with(cwd, data_dir, configured, bundled, false)
}

fn discover_skill_catalog_with(
    cwd: &Path,
    data_dir: &Path,
    configured: &[PathBuf],
    bundled: &[BundledSkill],
    include_project: bool,
) -> SkillDiscovery {
    let (found, warnings, incomplete) =
        discover(cwd, data_dir, configured, bundled, include_project);
    SkillDiscovery {
        skills: found
            .into_iter()
            .filter(|found| found.summary.invocation.model_invocable)
            .map(|found| found.summary)
            .collect(),
        warnings,
        incomplete,
    }
}

/// 从一组已经排好序的运行时根发现目录（根的先后就是遮蔽顺序）。
///
/// 服务/角色装配用 `skillstore::skill_roots` 算好根后走这条；这里不再从 cwd 猜项目或复制版。
pub fn discover_skill_catalog_in_roots(
    roots: &[PathBuf],
    bundled: &[BundledSkill],
) -> SkillDiscovery {
    let (found, warnings, incomplete) = discover_roots(roots, bundled);
    SkillDiscovery {
        skills: found
            .into_iter()
            .filter(|found| found.summary.invocation.model_invocable)
            .map(|found| found.summary)
            .collect(),
        warnings,
        incomplete,
    }
}

/// 按名字加载 skill 全文；名字非法、找不到、或模型不可调用都返回错误。
pub fn load_skill(
    cwd: &Path,
    data_dir: &Path,
    configured: &[PathBuf],
    bundled: &[BundledSkill],
    name: &str,
) -> Result<SkillContent, ToolFailure> {
    load_skill_with(cwd, data_dir, configured, bundled, name, true)
}

pub fn load_skill_without_project(
    cwd: &Path,
    data_dir: &Path,
    configured: &[PathBuf],
    bundled: &[BundledSkill],
    name: &str,
) -> Result<SkillContent, ToolFailure> {
    load_skill_with(cwd, data_dir, configured, bundled, name, false)
}

fn load_skill_with(
    cwd: &Path,
    data_dir: &Path,
    configured: &[PathBuf],
    bundled: &[BundledSkill],
    name: &str,
    include_project: bool,
) -> Result<SkillContent, ToolFailure> {
    let roots = if include_project {
        skill_roots(cwd, data_dir, configured)
    } else {
        workspace_roots(data_dir)
    };
    load_skill_in_roots(&roots, bundled, name)
}

/// 从一组已经排好序的根加载 skill 全文（服务/角色装配直接用这个）。
pub fn load_skill_in_roots(
    roots: &[PathBuf],
    bundled: &[BundledSkill],
    name: &str,
) -> Result<SkillContent, ToolFailure> {
    if !is_skill_name(name) {
        return Err(ToolFailure::plain(format!("invalid skill name \"{name}\"")));
    }
    let (found, _warnings, _incomplete) = discover_roots(roots, bundled);
    let Some(found) = found.into_iter().find(|found| found.summary.name == name) else {
        return Err(ToolFailure::plain(format!(
            "skill \"{name}\" is unknown or no longer available"
        )));
    };
    if !found.summary.invocation.model_invocable {
        return Err(ToolFailure::plain(format!(
            "skill \"{name}\" is not available for model invocation"
        )));
    }
    Ok(SkillContent {
        summary: found.summary,
        body: found.body,
    })
}

/// 用户显式 /name 调用通道（照 DSH tool-skill 的 /name gesture）
/// 只认 user-invocable 的 skill；未知或 user-invocable=false 的名字静默跳过（DSH：仍是普通文本）。
/// 不做模型调用策略检查——这条通道正是 disable-model-invocation skill 的唯一入口。
pub fn load_user_invocable_skill(
    cwd: &Path,
    data_dir: &Path,
    configured: &[PathBuf],
    bundled: &[BundledSkill],
    name: &str,
) -> Option<SkillContent> {
    load_user_invocable_skill_with(cwd, data_dir, configured, bundled, name, true)
}

/// Kind 无工作目录：和目录一样不扫项目 .agents/skills。
pub fn load_user_invocable_skill_without_project(
    cwd: &Path,
    data_dir: &Path,
    configured: &[PathBuf],
    bundled: &[BundledSkill],
    name: &str,
) -> Option<SkillContent> {
    load_user_invocable_skill_with(cwd, data_dir, configured, bundled, name, false)
}

fn load_user_invocable_skill_with(
    cwd: &Path,
    data_dir: &Path,
    configured: &[PathBuf],
    bundled: &[BundledSkill],
    name: &str,
    include_project: bool,
) -> Option<SkillContent> {
    let roots = if include_project {
        skill_roots(cwd, data_dir, configured)
    } else {
        workspace_roots(data_dir)
    };
    load_user_invocable_skill_in_roots(&roots, bundled, name)
}

/// 从一组已经排好序的根加载用户 `/name` 可调的 skill（服务/角色装配直接用这个）。
pub fn load_user_invocable_skill_in_roots(
    roots: &[PathBuf],
    bundled: &[BundledSkill],
    name: &str,
) -> Option<SkillContent> {
    if !is_skill_name(name) {
        return None;
    }
    let (found, _warnings, _incomplete) = discover_roots(roots, bundled);
    let found = found.into_iter().find(|found| found.summary.name == name)?;
    if !found.summary.invocation.user_invocable {
        return None;
    }
    Some(SkillContent {
        summary: found.summary,
        body: found.body,
    })
}

/// 从一条用户文本里取 /name 手势 token，按首次出现顺序去重（DSH tool-skill 的
/// SKILL_GESTURE：空白边界、名字走公开的 kebab-case 语法；`/usr/bin`、`5/8` 不算）。
pub fn invoked_skill_names(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for token in text.split_whitespace() {
        let Some(name) = token.strip_prefix('/') else {
            continue;
        };
        if is_skill_name(name) && !names.iter().any(|existing| existing == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// skill 名是否合法：kebab-case，即 [a-z0-9]+(-[a-z0-9]+)*。
pub fn is_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('-').all(|segment| {
            !segment.is_empty()
                && segment
                    .chars()
                    .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
        })
}

/// 渲染 <skill_content> 块（加载工具返回给模型的正文 + 来源目录）。
pub fn render_skill_content(skill: &SkillContent) -> String {
    // 编进二进制的 skill 没有目录：不写「按基目录解析」这段，免得模型去解析一个空路径。
    let resources = if skill.summary.base_dir.as_os_str().is_empty() {
        String::new()
    } else {
        format!(
            "<skill_resources>\nBase directory for this skill: {}\nResolve relative paths mentioned by this skill against the base directory before using them. Load referenced resources only as needed.\n</skill_resources>\n\n",
            skill.summary.base_dir.display()
        )
    };
    format!(
        "<skill_content name=\"{}\">\n{resources}<skill_instructions>\n{}\n</skill_instructions>\n</skill_content>",
        skill.summary.name,
        skill.body.trim_end()
    )
}

/// 目录里的一行描述：压成单行、按 DSH catalogDescription 截断（超长留 max-3 字符 + 三个点）；
/// 转义属于渲染框架，不在这里做（typed source 存原文）。
pub fn catalog_description(description: &str) -> String {
    let normalized = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= CATALOG_DESCRIPTION_MAX {
        return normalized;
    }
    let truncated: String = normalized
        .chars()
        .take(CATALOG_DESCRIPTION_MAX - 3)
        .collect();
    format!("{truncated}...")
}

/// 解析 SKILL.md 的 YAML frontmatter 为 DSH 完整字段；错误消息照 DSH skill-filesystem 的 warn 文案。
pub fn parse_skill_frontmatter(raw: &str) -> Result<SkillFrontmatter, String> {
    let (yaml_text, _body) = split_frontmatter(raw)?;
    let documents = YamlLoader::load_from_str(yaml_text)
        .map_err(|error| format!("invalid YAML frontmatter: {error}"))?;
    let Some(document) = documents.first() else {
        return Err("missing YAML frontmatter".to_owned());
    };
    let Yaml::Hash(mapping) = document else {
        return Err("missing YAML frontmatter".to_owned());
    };
    let name = string_field(mapping, "name");
    let description = string_field(mapping, "description");
    let (Some(name), Some(description)) = (name, description) else {
        return Err("frontmatter requires name and description".to_owned());
    };
    if !is_skill_name(&name) {
        return Err(format!("invalid skill name \"{name}\""));
    }
    let when_to_use = optional_string(mapping, "whenToUse");
    let metadata = optional_metadata(mapping);
    let invocation = parse_invocation_policy(mapping)
        .map_err(|error| format!("invalid invocation frontmatter: {error}"))?;
    Ok(SkillFrontmatter {
        name,
        description,
        when_to_use,
        metadata,
        invocation,
    })
}

fn discover(
    cwd: &Path,
    data_dir: &Path,
    configured: &[PathBuf],
    bundled: &[BundledSkill],
    include_project: bool,
) -> (Vec<Discovered>, Vec<SkillWarning>, bool) {
    let roots = if include_project {
        skill_roots(cwd, data_dir, configured)
    } else {
        workspace_roots(data_dir)
    };
    discover_roots(&roots, bundled)
}

/// 从给定根发现 skill；根的顺序就是遮蔽顺序（先到的赢）。
fn discover_roots(
    roots: &[PathBuf],
    bundled: &[BundledSkill],
) -> (Vec<Discovered>, Vec<SkillWarning>, bool) {
    let mut found: BTreeMap<String, Discovered> = BTreeMap::new();
    let mut warnings: Vec<SkillWarning> = Vec::new();
    let mut incomplete = false;
    for root in roots {
        let entries = match std::fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(error) => {
                if error.kind() == std::io::ErrorKind::NotFound {
                    continue;
                }
                incomplete = true;
                warnings.push(SkillWarning {
                    path: root.clone(),
                    message: format!(
                        "skill root \"{}\" skipped: {error}. Other roots remain available; check this directory's permissions and symlinks. Discovery retries on the next lookup.",
                        root.display()
                    ),
                });
                continue;
            }
        };
        let mut entries: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        entries.sort();
        for entry in entries {
            let entry_name = entry
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if entry_name.starts_with('.') {
                continue;
            }
            let (skill_file, base_dir) = if entry.is_dir() {
                (entry.join(SKILL_FILE), entry.clone())
            } else if entry_name.ends_with(".md") {
                (entry.clone(), root.clone())
            } else {
                continue;
            };
            let raw = match std::fs::read_to_string(&skill_file) {
                Ok(raw) => raw,
                Err(error) => {
                    if error.kind() == std::io::ErrorKind::NotFound {
                        continue;
                    }
                    incomplete = true;
                    warnings.push(SkillWarning {
                        path: skill_file.clone(),
                        message: format!(
                            "skill file {} ignored: failed to read text file: {error}",
                            skill_file.display()
                        ),
                    });
                    continue;
                }
            };
            match parse_skill_frontmatter(&raw) {
                Ok(frontmatter) => {
                    if found.contains_key(&frontmatter.name) {
                        continue;
                    }
                    let body = split_frontmatter(&raw)
                        .map(|(_, body)| body.trim().to_owned())
                        .unwrap_or_default();
                    found.insert(
                        frontmatter.name.clone(),
                        Discovered {
                            summary: SkillSummary {
                                name: frontmatter.name,
                                description: frontmatter.description,
                                when_to_use: frontmatter.when_to_use,
                                invocation: frontmatter.invocation,
                                metadata: frontmatter.metadata,
                                path: skill_file,
                                base_dir,
                            },
                            body,
                        },
                    );
                }
                Err(message) => warnings.push(SkillWarning {
                    path: skill_file.clone(),
                    message: format!("skill file {} ignored: {message}", skill_file.display()),
                }),
            }
        }
    }
    // 程序自带的 skill 排在最后：用户根的条目先插入，重名时用户的赢。
    for bundled in bundled {
        match parse_skill_frontmatter(bundled.raw) {
            Ok(frontmatter) => {
                if found.contains_key(&frontmatter.name) {
                    continue;
                }
                let body = split_frontmatter(bundled.raw)
                    .map(|(_, body)| body.trim().to_owned())
                    .unwrap_or_default();
                found.insert(
                    frontmatter.name.clone(),
                    Discovered {
                        summary: SkillSummary {
                            name: frontmatter.name,
                            description: frontmatter.description,
                            when_to_use: frontmatter.when_to_use,
                            invocation: frontmatter.invocation,
                            metadata: frontmatter.metadata,
                            // 编进二进制的 skill 没有目录：路径与基目录留空，
                            // 渲染时不写「按基目录解析」的提示。
                            path: PathBuf::new(),
                            base_dir: PathBuf::new(),
                        },
                        body,
                    },
                );
            }
            // 二进制里的 skill 解析失败是构建期错误；仍走警告，不静默丢。
            Err(message) => warnings.push(SkillWarning {
                path: PathBuf::from(bundled.name),
                message: format!("bundled skill {} ignored: {message}", bundled.name),
            }),
        }
    }
    (found.into_values().collect(), warnings, incomplete)
}

fn split_frontmatter(raw: &str) -> Result<(&str, &str), String> {
    let Some(first_end) = raw.find('\n') else {
        return Err("missing YAML frontmatter".to_owned());
    };
    if raw[..first_end].trim_end_matches('\r') != "---" {
        return Err("missing YAML frontmatter".to_owned());
    }
    let start = first_end + 1;
    let mut line_start = start;
    loop {
        match raw[line_start..].find('\n') {
            Some(relative) => {
                let line_end = line_start + relative;
                if raw[line_start..line_end].trim_end_matches('\r') == "---" {
                    return Ok((&raw[start..line_start], &raw[line_end + 1..]));
                }
                line_start = line_end + 1;
            }
            None => {
                if raw[line_start..].trim_end_matches('\r') == "---" {
                    return Ok((&raw[start..line_start], ""));
                }
                return Err("missing YAML frontmatter".to_owned());
            }
        }
    }
}

fn hash_get<'a>(mapping: &'a Hash, key: &str) -> Option<&'a Yaml> {
    mapping.get(&Yaml::String(key.to_owned()))
}

fn string_field(mapping: &Hash, key: &str) -> Option<String> {
    match hash_get(mapping, key) {
        Some(Yaml::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn optional_string(mapping: &Hash, key: &str) -> Option<String> {
    string_field(mapping, key)
}

fn optional_metadata(mapping: &Hash) -> Option<serde_json::Value> {
    match hash_get(mapping, "metadata") {
        Some(Yaml::Hash(metadata)) => Some(yaml_to_json(&Yaml::Hash(metadata.clone()))),
        _ => None,
    }
}

fn yaml_to_json(yaml: &Yaml) -> serde_json::Value {
    match yaml {
        Yaml::Real(real) => real
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::Value::String(real.clone())),
        Yaml::Integer(integer) => serde_json::Value::Number((*integer).into()),
        Yaml::String(string) => serde_json::Value::String(string.clone()),
        Yaml::Boolean(boolean) => serde_json::Value::Bool(*boolean),
        Yaml::Array(array) => serde_json::Value::Array(array.iter().map(yaml_to_json).collect()),
        Yaml::Hash(mapping) => {
            let mut object = serde_json::Map::new();
            for (key, value) in mapping {
                let key = match key {
                    Yaml::String(key) => key.clone(),
                    other => format!("{other:?}"),
                };
                object.insert(key, yaml_to_json(value));
            }
            serde_json::Value::Object(object)
        }
        Yaml::Alias(_) | Yaml::Null | Yaml::BadValue => serde_json::Value::Null,
    }
}

fn frontmatter_boolean(mapping: &Hash, key: &str) -> Result<Option<bool>, String> {
    let Some(value) = hash_get(mapping, key) else {
        return Ok(None);
    };
    match value {
        Yaml::Boolean(boolean) => Ok(Some(*boolean)),
        Yaml::Integer(1) => Ok(Some(true)),
        Yaml::Integer(0) => Ok(Some(false)),
        Yaml::String(text) => match text.as_str() {
            "1" => Ok(Some(true)),
            "0" => Ok(Some(false)),
            _ => match text.to_ascii_lowercase().as_str() {
                "true" | "yes" | "on" => Ok(Some(true)),
                "false" | "no" | "off" => Ok(Some(false)),
                _ => Err(format!("frontmatter field \"{key}\" must be a boolean")),
            },
        },
        _ => Err(format!("frontmatter field \"{key}\" must be a boolean")),
    }
}

fn parse_invocation_policy(mapping: &Hash) -> Result<SkillInvocation, String> {
    for (legacy, canonical) in [
        ("disableModelInvocation", "disable-model-invocation"),
        ("modelInvocable", "disable-model-invocation"),
        ("userInvocable", "user-invocable"),
    ] {
        if hash_get(mapping, legacy).is_some() {
            return Err(format!(
                "frontmatter field \"{legacy}\" is unsupported; use \"{canonical}\""
            ));
        }
    }
    let disable_model_invocation = frontmatter_boolean(mapping, "disable-model-invocation")?;
    let user_invocable = frontmatter_boolean(mapping, "user-invocable")?;
    Ok(SkillInvocation {
        model_invocable: disable_model_invocation != Some(true),
        user_invocable: user_invocable != Some(false),
    })
}

#[cfg(test)]
#[derive(Debug)]
struct ParsedSkill {
    name: String,
    description: String,
    body: String,
}

#[cfg(test)]
fn parse_skill(raw: &str) -> Result<ParsedSkill, String> {
    let frontmatter = parse_skill_frontmatter(raw)?;
    let body = split_frontmatter(raw)?.1.trim().to_owned();
    Ok(ParsedSkill {
        name: frontmatter.name,
        description: frontmatter.description,
        body,
    })
}

fn find_project_root(cwd: &Path) -> PathBuf {
    project_root(cwd).unwrap_or_else(|| cwd.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(path: &Path, description: &str) {
        let directory = path.parent().expect("技能文件要有父目录");
        std::fs::create_dir_all(directory).unwrap();
        std::fs::write(
            path,
            format!("---\nname: foo\ndescription: {description}\n---\nBody.\n"),
        )
        .unwrap();
    }

    #[test]
    fn personal_copy_shadows_origin_without_project() {
        let cwd = tempfile::tempdir().unwrap();
        let data_dir = tempfile::tempdir().unwrap();
        write_skill(&data_dir.path().join("skills/foo/SKILL.md"), "From origin.");
        write_skill(
            &data_dir.path().join("skill-copies/personal/foo/SKILL.md"),
            "From personal copy.",
        );
        let discovery =
            discover_skill_catalog_without_project(cwd.path(), data_dir.path(), &[], &[]);
        assert_eq!(discovery.warnings, Vec::new());
        assert_eq!(discovery.skills.len(), 1, "同名只留一份");
        assert_eq!(discovery.skills[0].description, "From personal copy.");
        assert!(
            discovery.skills[0]
                .path
                .starts_with(data_dir.path().join("skill-copies/personal/foo"))
        );
    }

    #[test]
    fn external_registration_does_not_become_a_kind_root() {
        let cwd = tempfile::tempdir().unwrap();
        let data_dir = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        write_skill(&external.path().join("foo/SKILL.md"), "From external.");
        let store = skillstore::SkillStore::open(data_dir.path()).unwrap();
        store
            .register_local_origins(&[skillstore::LocalRoot::new(external.path(), false)], 0)
            .unwrap();
        let discovery =
            discover_skill_catalog_without_project(cwd.path(), data_dir.path(), &[], &[]);
        assert!(
            discovery.skills.is_empty(),
            "外部只读登记只给项目角色用，Kind 的根里没有它"
        );
    }

    #[test]
    fn skill_names_are_kebab_case() {
        for valid in ["pdf", "pdf-tools", "a1-b2", "x"] {
            assert!(is_skill_name(valid), "{valid} 应合法");
        }
        for invalid in ["", "PDF", "a_b", "-a", "a-", "a--b", "a b"] {
            assert!(!is_skill_name(invalid), "{invalid} 应非法");
        }
    }

    #[test]
    fn frontmatter_parser_handles_block_and_quoted_values() {
        let raw = "---\nname: demo\ndescription: |\n  line one\n  line two\n---\nBody.\n";
        let parsed = parse_skill(raw).unwrap();
        assert_eq!(parsed.name, "demo");
        // 完整 YAML 1.2：| 块标量保留 clip 末尾换行（DSH yaml.parse 同）。
        assert_eq!(parsed.description, "line one\nline two\n");
        assert_eq!(parsed.body, "Body.");
        let quoted = "---\nname: 'quoted-skill'\ndescription: \"Desc.\"\n---\nBody\n";
        assert_eq!(parse_skill(quoted).unwrap().description, "Desc.");
    }

    #[test]
    fn aios_tasks_skill_uses_quote_for_requirement_updates() {
        let skill = bundled_skills()
            .iter()
            .find(|skill| skill.name == "aios-tasks")
            .expect("aios-tasks 自带 skill");
        assert!(
            skill.raw.contains("update_task_requirement"),
            "{}",
            skill.raw
        );
        assert!(skill.raw.contains("\"quote\""), "{}", skill.raw);
        assert!(
            !skill
                .raw
                .contains("Write the user's own words into the new requirement"),
            "不再教 Kind 把原话写进 requirement"
        );
    }

    #[test]
    fn web_skill_tells_the_model_to_cite_site_and_fetch_date() {
        let skill = bundled_skills()
            .iter()
            .find(|skill| skill.name == "web")
            .expect("web 自带 skill");
        assert!(
            skill.raw.contains("which site it came from"),
            "{}",
            skill.raw
        );
        assert!(skill.raw.contains("when you fetched it"), "{}", skill.raw);
        assert!(skill.raw.contains("say it is a mirror"), "{}", skill.raw);
    }

    #[test]
    fn invalid_frontmatter_is_rejected() {
        for raw in [
            "no frontmatter",
            "---\nname: x\n",
            "---\nname: Bad_X\ndescription: d\n---\nbody",
            "---\ndescription: no name\n---\nbody",
            "---\nname: good\ndescription: \"unclosed\n---\nbody",
            "---\nname: good\ndescription: [unclosed\n---\nbody",
            "---\nname: good\ndescription: [a, b]\n---\nbody",
        ] {
            assert!(parse_skill(raw).is_err(), "应拒绝：{raw}");
        }
    }

    // ---- 红：完整 YAML / DSH 字段 / 警告（skeleton 上这些断言应失败）----

    fn full_yaml_doc() -> &'static str {
        "---\nname: pdf-tools\ndescription: |\n  Multi\n  line\nwhenToUse: >\n  Use when\n  needed\nmetadata:\n  owner: aios\n  tags:\n    - one\n    - two\ndisable-model-invocation: yes\nuser-invocable: 'false'\n---\n# Body\n"
    }

    #[test]
    fn full_yaml_frontmatter_parses_dsh_fields() {
        let parsed = parse_skill_frontmatter(full_yaml_doc()).unwrap();
        assert_eq!(parsed.name, "pdf-tools");
        assert_eq!(parsed.description, "Multi\nline\n");
        assert_eq!(
            parsed.when_to_use.as_deref(),
            Some("Use when needed\n"),
            "> 折叠块标量同样保留 clip 末尾换行"
        );
        let metadata = parsed.metadata.expect("metadata 是映射");
        assert_eq!(metadata["owner"], "aios");
        assert_eq!(metadata["tags"][1], "two");
        assert!(!parsed.invocation.model_invocable, "DSH 宽松 bool：yes");
        assert!(!parsed.invocation.user_invocable, "DSH 宽松 bool：'false'");
    }

    #[test]
    fn yaml_anchors_and_aliases_are_resolved() {
        let raw = "---\nname: anchor-skill\ndescription: &desc \"shared text\"\nwhenToUse: *desc\n---\nBody\n";
        let parsed = parse_skill_frontmatter(raw).unwrap();
        assert_eq!(parsed.description, "shared text");
        assert_eq!(parsed.when_to_use.as_deref(), Some("shared text"));
    }

    #[test]
    fn invocation_booleans_follow_dsh_leniency_and_legacy_keys_fail() {
        for (value, model_invocable) in [
            ("yes", false),
            ("no", true),
            ("1", false),
            ("0", true),
            ("off", true),
            ("on", false),
            ("'true'", false),
        ] {
            let raw = format!(
                "---\nname: lenient\ndescription: d\ndisable-model-invocation: {value}\n---\nBody\n"
            );
            let parsed = parse_skill_frontmatter(&raw).unwrap();
            assert_eq!(
                parsed.invocation.model_invocable, model_invocable,
                "{value}"
            );
        }
        let invalid = "---\nname: bad\ndescription: d\nuser-invocable: maybe\n---\nBody\n";
        assert!(
            parse_skill_frontmatter(invalid).is_err(),
            "非布尔要报错（不能静默）"
        );
        for legacy in [
            "disableModelInvocation: true",
            "modelInvocable: false",
            "userInvocable: false",
        ] {
            let raw = format!("---\nname: legacy\ndescription: d\n{legacy}\n---\nBody\n");
            let error = parse_skill_frontmatter(&raw).unwrap_err();
            assert!(error.contains("unsupported"), "旧键名要报错：{error}");
        }
    }

    #[test]
    fn invalid_skills_are_reported_as_warnings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("skills");
        std::fs::create_dir_all(root.join("good")).unwrap();
        std::fs::write(
            root.join("good/SKILL.md"),
            "---\nname: good\ndescription: Good skill.\n---\nBody\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("bad-yaml")).unwrap();
        std::fs::write(
            root.join("bad-yaml/SKILL.md"),
            "---\nname: bad-yaml\ndescription: [unclosed\n---\nBody\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("missing-desc")).unwrap();
        std::fs::write(
            root.join("missing-desc/SKILL.md"),
            "---\nname: missing-desc\n---\nBody\n",
        )
        .unwrap();
        let data = tempfile::tempdir().unwrap();
        let discovery =
            discover_skill_catalog(dir.path(), data.path(), std::slice::from_ref(&root), &[]);
        assert!(
            discovery.skills.iter().any(|skill| skill.name == "good"),
            "合法 skill 仍可用"
        );
        assert_eq!(
            discovery.warnings.len(),
            2,
            "非法 skill 各记一条警告：{:?}",
            discovery.warnings
        );
        assert!(
            discovery
                .warnings
                .iter()
                .any(|warning| warning.message.contains("invalid YAML frontmatter"))
        );
        assert!(
            discovery
                .warnings
                .iter()
                .any(|warning| warning.message.contains("requires name and description"))
        );
    }

    #[test]
    fn catalog_description_matches_dsh_normalization() {
        let long = format!("{}word", "a ".repeat(400));
        let rendered = catalog_description(&long);
        assert!(
            rendered.chars().count() <= CATALOG_DESCRIPTION_MAX,
            "预算内：{}",
            rendered.chars().count()
        );
        assert!(rendered.ends_with("..."), "DSH 截断用三个点：{rendered}");
        let multiline = catalog_description("  line one\n line two\t ");
        assert_eq!(multiline, "line one line two");
    }
}

/// 红测试：非法 skill 的警告文案照 DSH skill-filesystem 的 logger.warn 形状
/// （`skill file <path> ignored: <reason>`，skill-filesystem/src/index.ts:904-926）。
#[cfg(test)]
mod warning_format_tests {
    use super::*;

    #[test]
    fn invalid_skill_warning_is_prefixed_like_dsh_logger() {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("skills");
        std::fs::create_dir_all(skills.join("bad")).unwrap();
        std::fs::write(skills.join("bad").join(SKILL_FILE), "no frontmatter here").unwrap();
        let discovery = discover_skill_catalog(dir.path(), dir.path(), &[skills], &[]);
        let warning = discovery
            .warnings
            .iter()
            .find(|warning| warning.message.contains("frontmatter"))
            .expect("非法 skill 必须有警告");
        assert!(
            warning.message.starts_with("skill file "),
            "DSH 文案以 skill file 开头：{}",
            warning.message
        );
        assert!(
            warning.message.contains(" ignored: "),
            "DSH 文案带 ignored 前缀：{}",
            warning.message
        );
    }
}

#[cfg(test)]
mod guide_tests {
    use super::*;

    #[test]
    fn aios_guide_is_bundled_and_teaches_the_cancel_card() {
        let guide = bundled_skills()
            .iter()
            .find(|skill| skill.name == "aios-guide")
            .expect("aios-guide 在自带 skill 里");
        assert_eq!(guide.tools, ["aios_query", "compact_thread"]);
        let parsed = parse_skill(guide.raw).expect("frontmatter 合法");
        assert_eq!(parsed.name, "aios-guide");
        assert!(parsed.body.contains("取消任务"), "T077.5 要教取消卡");
        assert!(
            parsed.body.contains("cancel_tasks"),
            "取消要走登记的 cancel_tasks"
        );
        assert!(parsed.body.contains("不要扩 task_stop"), "不能扩 task_stop");
        for page in [
            "现在", "Kind", "工作", "任务", "项目", "阅读", "插件", "监控", "记忆", "设置",
        ] {
            assert!(parsed.body.contains(page), "说明书漏页 {page}");
        }
        for card in ["结果卡", "确认卡", "提问卡", "接续卡", "约定到点条"] {
            assert!(parsed.body.contains(card), "说明书漏卡 {card}");
        }
    }

    #[test]
    fn aios_guide_uses_d118_for_page_actions() {
        let guide = bundled_skills()
            .iter()
            .find(|skill| skill.name == "aios-guide")
            .expect("aios-guide 自带 skill");
        let parsed = parse_skill(guide.raw).expect("frontmatter 合法");
        assert!(parsed.body.contains("D118"), "要写 D118 口径");
        assert!(parsed.body.contains("这是你的判断"), "判断卡要写对象");
        assert!(parsed.body.contains("key 值"), "key 例外要写清");
        assert!(parsed.body.contains("要先加载对应 skill"), "先加载 skill");
        assert!(parsed.body.contains("设置 › 插件"), "插件页写进指南");
        assert!(parsed.body.contains("set_plugin"), "插件开关走登记动作");
        assert!(parsed.body.contains("打开/关掉影响"), "卡上写影响");
        assert!(parsed.body.contains("现在压缩"), "压缩卡要写第一行");
        assert!(
            parsed.body.contains("compact_thread"),
            "压缩走 Kind 的压缩工具"
        );
        assert!(parsed.body.contains("压缩卡"), "卡种要写进指南");
        assert!(
            !parsed
                .body
                .contains("只有用户能做：在设置页建连接和填/换 key、删连接和撤销的 key 值")
        );
    }

    #[test]
    fn project_calendar_memory_skills_list_their_actions() {
        let skills = bundled_skills();
        for (name, actions) in [
            ("aios-tasks", vec!["project_update"]),
            (
                "aios-calendar",
                vec![
                    "appointment_pause",
                    "appointment_resume",
                    "appointment_run_now",
                ],
            ),
            (
                "aios-settings",
                vec![
                    "settings_update",
                    "connection_update",
                    "connection_delete",
                    "connection_revoke",
                    "keyring_action",
                    "exa_key_delete",
                ],
            ),
            (
                "aios-memory",
                vec![
                    "memory_delete",
                    "memory_forget",
                    "memory_restore",
                    "memory_correct",
                    "memory_pin",
                    "memory_dream_settings",
                    "memory_permit",
                    "memory_resolve_replace",
                    "memory_resolve_about_draft",
                ],
            ),
        ] {
            let skill = skills
                .iter()
                .find(|skill| skill.name == name)
                .unwrap_or_else(|| panic!("缺 skill {name}"));
            let parsed = parse_skill(skill.raw).expect("frontmatter 合法");
            for action in actions {
                assert!(parsed.body.contains(action), "{name} 漏了 {action}");
            }
        }
    }

    #[test]
    fn aios_tasks_skill_lists_the_task_actions() {
        let tasks = bundled_skills()
            .iter()
            .find(|skill| skill.name == "aios-tasks")
            .expect("aios-tasks 在自带 skill 里");
        let parsed = parse_skill(tasks.raw).expect("frontmatter 合法");
        for action in [
            "task_interrupt",
            "task_say",
            "task_set_project",
            "accept_deliveries",
            "gate_judge",
        ] {
            assert!(parsed.body.contains(action), "SKILL.md 漏了 {action}");
        }
        assert!(parsed.body.contains("这是你的判断"), "判断卡要写对象");
        assert!(
            parsed.body.contains("update_task_requirement"),
            "task_say 拒绝要指改要求"
        );
        for needle in [
            "task_add_capability",
            "no new Attempt",
            "补充、换办法、改限制",
            "设置 › 模型与连接 › 联网搜索",
            "do not reply",
        ] {
            assert!(parsed.body.contains(needle), "SKILL.md 漏了 {needle}");
        }
    }

    #[test]
    fn aios_tasks_project_rule_follows_d113() {
        let tasks = bundled_skills()
            .iter()
            .find(|skill| skill.name == "aios-tasks")
            .expect("aios-tasks 在自带 skill 里");
        let parsed = parse_skill(tasks.raw).expect("frontmatter 合法");
        assert!(
            parsed.body.contains("which client or matter")
                && parsed.body.contains("only one project is not a reason"),
            "项目归属要从用户聊的客户/事情判断，不能因为只有一个项目就归"
        );
        assert!(
            parsed.body.contains("不归项目（个人）"),
            "拿不准要问并带个人选项"
        );
    }

    #[test]
    fn aios_tasks_skill_never_asks_instead_of_the_write_scope_card() {
        let tasks = bundled_skills()
            .iter()
            .find(|skill| skill.name == "aios-tasks")
            .expect("aios-tasks 在自带 skill 里");
        let parsed = parse_skill(tasks.raw).expect("frontmatter 合法");
        assert!(
            parsed.body.contains("dispatch directly"),
            "有原话路径要直接派"
        );
        assert!(
            parsed.body.contains("confirm_write_scope"),
            "无路径要出写到哪卡"
        );
        assert!(
            parsed.body.contains("do not call") && parsed.body.contains("ask_user_question"),
            "无路径不能用提问代替卡片"
        );
        assert!(
            !parsed
                .body
                .contains("ask the user first and give one concrete path to approve")
                && !parsed.body.contains("do not ask what to write")
                && !parsed.body.contains("do not wait for the body text"),
            "旧的不合适说法要删掉"
        );
        assert!(
            parsed.body.contains("ask what to write"),
            "用户给了路径但没给内容时要问"
        );
    }
}

//! 规则数据与严格度冲突（数据/版本/纯函数；注入与页面待接）。

use crate::ServiceError;
use crate::root_lifecycle::RootHost;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// 一条规则。scope 只有 global 和 project:<id>；角色没有规则（D145）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub id: String,
    #[serde(default)]
    pub rev: u64,
    pub scope: String,
    pub category: String,
    #[serde(default)]
    pub target: String,
    pub strictness: String,
    pub text: String,
    #[serde(default)]
    pub source: String,
}

/// rules.json：version 每次增删改 +1；rules 是当前全部规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RulesFile {
    #[serde(default)]
    pub version: u64,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
pub struct RuleConflict {
    /// 被放宽而不生效的更近范围规则。
    pub rule_id: String,
    /// 压住它的全局规则。
    pub overridden_by: String,
    pub reason: String,
}

fn strictness_rank(value: &str) -> Option<u8> {
    match value {
        "deny" => Some(0),
        "ask" => Some(1),
        "allow" => Some(2),
        _ => None,
    }
}

/// 03 篇 5.7：越近的范围只能取更严或相同的严格度。
/// 返回项目规则里比同 category/target 的全局规则更松、因此不生效的项。
pub fn conflicts(rules: &[Rule]) -> Vec<RuleConflict> {
    let mut out = Vec::new();
    for project in rules
        .iter()
        .filter(|rule| rule.scope.starts_with("project:"))
    {
        let Some(project_rank) = strictness_rank(&project.strictness) else {
            continue;
        };
        for global in rules.iter().filter(|rule| {
            rule.scope == "global"
                && rule.category == project.category
                && rule.target == project.target
        }) {
            let Some(global_rank) = strictness_rank(&global.strictness) else {
                continue;
            };
            if project_rank > global_rank {
                out.push(RuleConflict {
                    rule_id: project.id.clone(),
                    overridden_by: global.id.clone(),
                    reason: "更近范围只能更严或相同；这条比全局更松，不生效".to_owned(),
                });
            }
        }
    }
    out
}

/// 运行开始时写进 Attempt.meta 的规则事实：version + id@rev，不复制全文。
pub fn attempt_meta(data_dir: &Path) -> tasks::AttemptMeta {
    let file = load(data_dir);
    tasks::AttemptMeta {
        rules_version: file.version,
        rules: file
            .rules
            .iter()
            .map(|rule| format!("{}@{}", rule.id, rule.rev))
            .collect(),
    }
}

pub fn path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("rules.json")
}

pub fn load(data_dir: &Path) -> RulesFile {
    std::fs::read(path(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// 一条规则投给模型时的一行（生成文件与 Kind 项目轮共用同一格式）。
fn rule_line(rule: &Rule) -> String {
    format!(
        "- [{}] {} ({}@{}; {}, {}): {} (source: {})\n",
        rule.strictness,
        rule.text,
        rule.id,
        rule.rev,
        rule.scope,
        rule.category,
        rule.target,
        rule.source
    )
}

/// 某个作用域的规则正文（带版本头）；该作用域没有规则时返回 None。
fn scoped_body(version: u64, rules: &[Rule], scope: &str) -> Option<String> {
    let scoped: Vec<&Rule> = rules.iter().filter(|rule| rule.scope == scope).collect();
    if scoped.is_empty() {
        return None;
    }
    let mut text = format!(
        "# AIOS rules\n\nThese are the user's rules. More specific scopes may only be stricter.\n\nRules version: {version}\n\n"
    );
    for rule in scoped {
        text.push_str(&rule_line(rule));
    }
    Some(text)
}

/// 一个项目规则生成目录：data-dir/rules/projects/p-<id 的 hex>。
///
/// 名字按字节转 hex，id 里带 ../ 之类的字符也不会跳出 rules 目录。
pub fn project_rules_root(data_dir: &Path, project_id: &str) -> std::path::PathBuf {
    let mut name = String::from("p-");
    for byte in project_id.as_bytes() {
        name.push_str(&format!("{byte:02x}"));
    }
    data_dir.join("rules").join("projects").join(name)
}

/// 一个项目作用域的规则块（Kind 从项目页说话的那一轮用；只给这一轮，别的轮不注入）。
///
/// 返回的是规则行，不带文件头：调用方把它包进自己的项目上下文块。
pub fn project_rules_block(data_dir: &Path, project_id: &str) -> Option<String> {
    let file = load(data_dir);
    let scope = format!("project:{project_id}");
    let scoped: Vec<&Rule> = file
        .rules
        .iter()
        .filter(|rule| rule.scope == scope)
        .collect();
    if scoped.is_empty() {
        return None;
    }
    let mut text = String::new();
    for rule in scoped {
        text.push_str(&rule_line(rule));
    }
    Some(text)
}

/// 把当前规则写成 instructions_capability 能发现的两个地方：
///
/// - rules/AGENTS.md：只写 global 规则（user-global）。项目规则不再全局注入。
/// - rules/projects/p-<id>/AGENTS.md：每个项目一份；任务 Attempt 按 task.project_id 把它
///   当自己的 instruction root 追加（全局在前、项目在后）。
///
/// 迁移就是重写：rules.json 一直是唯一来源、本来就带 scope；服务启动和每次规则改动都会跑
/// 这里，旧的全局文件里混进去的项目规则会被这次重写清掉。已经没有规则的项目目录也清掉，
/// 免得任务读到过期规则。
pub fn sync_instructions(data_dir: &Path) -> Result<(), String> {
    let file = load(data_dir);
    let dir = data_dir.join("rules");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    // user-global：只写 global；没有 global 规则就删文件（指令能力靠文件消失发 removed）。
    let global_path = dir.join("AGENTS.md");
    match scoped_body(file.version, &file.rules, "global") {
        Some(text) => std::fs::write(&global_path, text).map_err(|error| error.to_string())?,
        None => {
            if global_path.exists() {
                std::fs::remove_file(&global_path).map_err(|error| error.to_string())?;
            }
        }
    }
    // 每个项目一份：给这个项目的任务 Attempt 当 instruction root；别的项目读不到。
    let projects_dir = dir.join("projects");
    std::fs::create_dir_all(&projects_dir).map_err(|error| error.to_string())?;
    let mut wanted: std::collections::BTreeSet<std::ffi::OsString> =
        std::collections::BTreeSet::new();
    for rule in &file.rules {
        let Some(project_id) = rule.scope.strip_prefix("project:") else {
            continue;
        };
        let root = project_rules_root(data_dir, project_id);
        let Some(name) = root.file_name().map(std::ffi::OsStr::to_os_string) else {
            continue;
        };
        if !wanted.insert(name) {
            continue;
        }
        std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
        let path = root.join("AGENTS.md");
        match scoped_body(file.version, &file.rules, &format!("project:{project_id}")) {
            Some(text) => std::fs::write(&path, text).map_err(|error| error.to_string())?,
            None => {
                if path.exists() {
                    std::fs::remove_file(&path).map_err(|error| error.to_string())?;
                }
            }
        }
    }
    for entry in std::fs::read_dir(&projects_dir).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        if !entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
        {
            continue;
        }
        let name = entry.file_name();
        let generated = name.to_string_lossy().starts_with("p-");
        if generated && !wanted.contains(&name) {
            std::fs::remove_dir_all(entry.path()).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

pub fn save(data_dir: &Path, file: &RulesFile) -> Result<(), String> {
    let mut json = serde_json::to_vec(file).map_err(|error| error.to_string())?;
    json.push(b'\n');
    credentials::atomic::write(
        &path(data_dir),
        &json,
        credentials::atomic::TargetKind::Shared,
    )
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: &str, scope: &str, strictness: &str) -> Rule {
        Rule {
            id: id.to_owned(),
            rev: 1,
            scope: scope.to_owned(),
            category: "动作".to_owned(),
            target: "删除文件".to_owned(),
            strictness: strictness.to_owned(),
            text: id.to_owned(),
            source: "用户".to_owned(),
        }
    }

    #[test]
    fn closer_scope_cannot_be_looser_than_global() {
        let rules = vec![
            rule("g-deny", "global", "deny"),
            rule("p-allow", "project:p1", "allow"),
            rule("p-ask", "project:p1", "ask"),
        ];
        let found = conflicts(&rules);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().all(|item| item.overridden_by == "g-deny"));
        assert_eq!(found[0].rule_id, "p-allow");
        assert_eq!(found[1].rule_id, "p-ask");
    }

    #[test]
    fn equal_or_stricter_project_rule_is_not_a_conflict() {
        let rules = vec![
            rule("g-ask", "global", "ask"),
            rule("p-ask", "project:p1", "ask"),
            rule("p-deny", "project:p1", "deny"),
        ];
        assert!(conflicts(&rules).is_empty());
    }

    #[test]
    fn sync_writes_global_rules_to_the_user_global_file_only() {
        let dir = tempfile::tempdir().unwrap();
        let file = RulesFile {
            version: 2,
            rules: vec![
                rule("GLOBAL-RULE", "global", "ask"),
                rule("PROJECT-A-RULE", "project:pa", "deny"),
            ],
        };
        save(dir.path(), &file).unwrap();
        sync_instructions(dir.path()).unwrap();
        // user-global 文件只有全局规则：项目规则不再全局注入。
        let global = std::fs::read_to_string(dir.path().join("rules/AGENTS.md")).unwrap();
        assert!(global.contains("GLOBAL-RULE"), "{global}");
        assert!(!global.contains("PROJECT-A-RULE"), "{global}");
        assert!(global.contains("[ask]"), "{global}");
        // 项目规则单独一份，放在这个项目的 root 下。
        let project =
            std::fs::read_to_string(project_rules_root(dir.path(), "pa").join("AGENTS.md"))
                .unwrap();
        assert!(project.contains("PROJECT-A-RULE"), "{project}");
        assert!(!project.contains("GLOBAL-RULE"), "{project}");
        // 给 Kind 项目轮用的块只含这个项目的规则行。
        let block = project_rules_block(dir.path(), "pa").expect("项目 A 有规则");
        assert!(block.contains("PROJECT-A-RULE"), "{block}");
        assert!(!block.contains("GLOBAL-RULE"), "{block}");
        assert!(project_rules_block(dir.path(), "pb").is_none());
    }

    #[test]
    fn sync_removes_stale_project_files_and_the_global_file_when_empty() {
        let dir = tempfile::tempdir().unwrap();
        let with_project = RulesFile {
            version: 1,
            rules: vec![rule("OLD-PROJECT-RULE", "project:p1", "ask")],
        };
        save(dir.path(), &with_project).unwrap();
        sync_instructions(dir.path()).unwrap();
        let project_root = project_rules_root(dir.path(), "p1");
        assert!(project_root.join("AGENTS.md").exists());
        assert!(
            !dir.path().join("rules/AGENTS.md").exists(),
            "没有全局规则就不写全局文件"
        );

        // 规则删掉后：旧项目文件不能留着让任务读到过期规则。
        save(
            dir.path(),
            &RulesFile {
                version: 2,
                rules: Vec::new(),
            },
        )
        .unwrap();
        sync_instructions(dir.path()).unwrap();
        assert!(!project_root.exists(), "旧项目规则目录要清掉");
    }

    #[test]
    fn project_rule_root_stays_under_the_rules_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = project_rules_root(dir.path(), "../../etc");
        assert!(
            root.starts_with(dir.path().join("rules/projects")),
            "{}",
            root.display()
        );
        assert!(!root.to_string_lossy().contains(".."), "{}", root.display());
    }

    #[test]
    fn version_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let file = RulesFile {
            version: 3,
            rules: vec![rule("g", "global", "ask")],
        };
        save(dir.path(), &file).unwrap();
        assert_eq!(load(dir.path()), file);
    }
}

impl RootHost {
    pub(crate) async fn rules_read(
        &self,
    ) -> Result<crate::protocol::RulesReadResponse, ServiceError> {
        let file = load(&self.options.data_dir);
        Ok(crate::protocol::RulesReadResponse {
            version: file.version,
            conflicts: conflicts(&file.rules),
            rules: file.rules,
        })
    }

    fn rules_write(
        &self,
        change: impl FnOnce(&mut RulesFile),
    ) -> Result<crate::protocol::RulesReadResponse, ServiceError> {
        let mut file = load(&self.options.data_dir);
        change(&mut file);
        file.version = file.version.saturating_add(1);
        validate(&file.rules)?;
        save(&self.options.data_dir, &file).map_err(ServiceError::SettingsInvalid)?;
        sync_instructions(&self.options.data_dir).map_err(ServiceError::SettingsInvalid)?;
        Ok(crate::protocol::RulesReadResponse {
            version: file.version,
            conflicts: conflicts(&file.rules),
            rules: file.rules,
        })
    }

    pub(crate) async fn rule_save(
        &self,
        request: crate::protocol::RuleSaveRequest,
    ) -> Result<crate::protocol::RulesReadResponse, ServiceError> {
        let response = self.rules_write(|file| {
            let mut rule = request.rule.clone();
            rule.rev = file.version.saturating_add(1);
            if rule.source.trim().is_empty() {
                rule.source = "用户".to_owned();
            }
            if let Some(existing) = file.rules.iter_mut().find(|item| item.id == rule.id) {
                *existing = rule;
            } else {
                file.rules.push(rule);
            }
        })?;
        self.emit_settings_changed(&["rules"]);
        Ok(response)
    }

    pub(crate) async fn rule_delete(
        &self,
        request: crate::protocol::RulesDeleteRequest,
    ) -> Result<crate::protocol::RulesReadResponse, ServiceError> {
        let response = self.rules_write(|file| file.rules.retain(|rule| rule.id != request.id))?;
        self.emit_settings_changed(&["rules"]);
        Ok(response)
    }
}

fn validate(rules: &[Rule]) -> Result<(), ServiceError> {
    for rule in rules {
        if rule.id.trim().is_empty()
            || rule.category.trim().is_empty()
            || rule.text.trim().is_empty()
        {
            return Err(ServiceError::SettingsInvalid(
                "规则 id/类别/内容不能为空".to_owned(),
            ));
        }
        let scope_ok = rule.scope == "global"
            || rule
                .scope
                .strip_prefix("project:")
                .is_some_and(|id| !id.trim().is_empty());
        if !scope_ok {
            return Err(ServiceError::SettingsInvalid(
                "规则范围只能是 global 或 project:<id>".to_owned(),
            ));
        }
        if strictness_rank(&rule.strictness).is_none() {
            return Err(ServiceError::SettingsInvalid(
                "规则严格度只能是 deny/ask/allow".to_owned(),
            ));
        }
    }
    Ok(())
}

//! 导出导入：一个 `.aios`（zip）里带流程、角色、技能和「要连什么」。
//!
//! 导出写到 ~/Downloads；导入先预览再写，格式版本不对整份拒收。每批导入记来源，
//! 能按来源整批撤掉。角色导入先落试岗草稿、不进名册；权限一律不带，写文件/跑命令关着。
//! 这里只做装配和跨域事务；角色/流程/技能的事实仍由各自域读写。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine;
use share::{
    ItemKind, Manifest, ManifestItem, Need, ShareBatch, ShareBatchItem, ShareError, ShareStore,
};
use skillstore::{
    ImportChoice, ImportDraft, ImportSelection, SKILL_FILE, SkillStore, SourceKind, SourceSpec,
};
use team::{RoleProfile, RoleStatus};

use crate::error::ServiceError;
use crate::protocol::{
    ShareBatchItemView, ShareBatchView, ShareConflictView, ShareDeleteRequest, ShareDeleteResponse,
    ShareExportRequest, ShareExportResponse, ShareImportChoice, ShareImportPreviewRequest,
    ShareImportPreviewResponse, ShareImportRequest, ShareImportResponse, ShareImportedItemView,
    ShareNeedView, SharePreviewItemView, ShareReadResponse, ShareRejectView, ShareTemplateView,
};
use crate::root_lifecycle::RootHost;

#[derive(Debug, Default)]
pub(crate) struct ChangedIds {
    roles: Vec<String>,
    flows: Vec<String>,
    skills: Vec<String>,
}

const TEMPLATE_CONTENT: &str = "content";
const TEMPLATE_WRITING: &str = "writing";

/// 一个内置模板：key、标题和随产品带的只读 .aios 字节。
struct Template {
    key: &'static str,
    title: &'static str,
    description: &'static str,
    bytes: &'static [u8],
}

static TEMPLATES: &[Template] = &[
    Template {
        key: TEMPLATE_CONTENT,
        title: "内容运营",
        description: "内置 原型完整图，能做成 2 件事：攒素材；每天一篇，发到三个平台",
        bytes: include_bytes!("../assets/templates/内容运营.aios"),
    },
    Template {
        key: TEMPLATE_WRITING,
        title: "写作与审校",
        description: "内置 原型完整图，能做成 3 件事：新功能上线；线上问题不漏；问题修好",
        bytes: include_bytes!("../assets/templates/写作与审校.aios"),
    },
];

fn share_error(error: impl std::fmt::Display) -> ServiceError {
    ServiceError::ShareUnavailable(error.to_string())
}

fn open_team(data_dir: &Path) -> Result<team::RoleStore, ServiceError> {
    team::RoleStore::open(data_dir.join(team::TEAM_DB_FILE)).map_err(share_error)
}

fn open_flows(data_dir: &Path) -> Result<flows::FlowStore, ServiceError> {
    flows::FlowStore::open(data_dir.join(flows::FLOWS_DB_FILE)).map_err(share_error)
}

fn open_skills(data_dir: &Path) -> Result<SkillStore, ServiceError> {
    let store = SkillStore::open(data_dir).map_err(share_error)?;
    store
        .register_local_origins(
            &[skillstore::LocalRoot::new(data_dir.join("skills"), true)],
            crate::projects::now_ms(),
        )
        .map_err(share_error)?;
    Ok(store)
}

fn open_share(data_dir: &Path) -> Result<ShareStore, ServiceError> {
    ShareStore::open(data_dir.join(share::SHARE_DB_FILE)).map_err(share_error)
}

fn connections(data_dir: &Path, identity: Option<&Path>) -> BTreeSet<String> {
    credentials::Keyring::open_read_only(data_dir.to_path_buf(), identity)
        .ok()
        .map(|keyring| {
            keyring
                .view()
                .connections
                .into_iter()
                .map(|connection| connection.id)
                .collect()
        })
        .unwrap_or_default()
}

fn bundled_skill(id: &str) -> bool {
    tools::bundled_skills().iter().any(|skill| skill.name == id)
}

fn safe_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "item".to_owned()
    } else {
        out
    }
}

fn label_segment(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars().take(24) {
        if ch == '/' || ch == '\\' || ch.is_control() || ch.is_whitespace() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    if out.is_empty() {
        "分享".to_owned()
    } else {
        out
    }
}

/// 导出清单和文件；只读，不写盘。卡片的预览和真正导出用同一份。
pub(crate) struct ExportPlan {
    pub manifest: Manifest,
    pub files: BTreeMap<String, Vec<u8>>,
    pub file_name: String,
}

/// 组装这次导出（只读）；不建 Downloads，也不写文件。
pub(crate) fn export_plan(
    data_dir: &Path,
    request: &ShareExportRequest,
    now: i64,
) -> Result<ExportPlan, ServiceError> {
    if request.items.is_empty() {
        return Err(share_error("先选要导出的流程、角色或技能"));
    }
    let teams = open_team(data_dir)?;
    let flow_store = open_flows(data_dir)?;
    let skill_store = open_skills(data_dir)?;
    let roles = teams.all().map_err(share_error)?;
    let origins = skill_store.list_origins().map_err(share_error)?;
    let all_flows = flow_store.list().map_err(share_error)?;
    let usage = crate::skill_used_by::index(data_dir)?;

    let role_ids: BTreeSet<String> = roles.iter().map(|role| role.id.clone()).collect();
    let origin_ids: BTreeSet<String> = origins.iter().map(|origin| origin.id.clone()).collect();

    // 1. 选中项。
    let mut selected_flows = Vec::new();
    let mut selected_roles = Vec::new();
    let mut selected_skills = Vec::new();
    for pick in &request.items {
        match ItemKind::parse(pick.kind.trim()) {
            Some(ItemKind::Flow) => {
                let flow = flow_store
                    .get(pick.id.trim())
                    .map_err(share_error)?
                    .ok_or_else(|| share_error(format!("流程不存在：{}", pick.id)))?;
                selected_flows.push(flow);
            }
            Some(ItemKind::Role) => {
                let role = teams
                    .get(pick.id.trim())
                    .map_err(share_error)?
                    .ok_or_else(|| share_error(format!("角色不存在：{}", pick.id)))?;
                selected_roles.push(role);
            }
            Some(ItemKind::Skill) => {
                let origin = skill_store
                    .origin(pick.id.trim())
                    .map_err(share_error)?
                    .ok_or_else(|| share_error(format!("技能不存在：{}", pick.id)))?;
                selected_skills.push(origin);
            }
            None => return Err(share_error(format!("不认识的类型：{}", pick.kind))),
        }
    }

    // 2. 用到的角色和技能一起带上。
    let mut bring_roles: BTreeSet<String> =
        selected_roles.iter().map(|role| role.id.clone()).collect();
    let mut bring_skills: BTreeSet<String> = selected_skills
        .iter()
        .map(|origin| origin.id.clone())
        .collect();
    let mut flow_versions = Vec::new();
    for flow in &selected_flows {
        let version = flow_store
            .current_version(&flow.id)
            .map_err(share_error)?
            .ok_or_else(|| share_error(format!("流程「{}」没有当前版", flow.name)))?;
        for node in &version.graph.nodes {
            for who in node.who.iter().chain(node.members.iter()) {
                if role_ids.contains(who) {
                    bring_roles.insert(who.clone());
                }
            }
            for skill in &node.skills {
                if origin_ids.contains(skill)
                    && !selected_skills.iter().any(|origin| &origin.id == skill)
                {
                    bring_skills.insert(skill.clone());
                }
            }
        }
        flow_versions.push(version);
    }
    for role in &selected_roles {
        let version = teams
            .current_version(&role.id)
            .map_err(share_error)?
            .ok_or_else(|| share_error(format!("角色「{}」没有当前版", role.id)))?;
        for skill in &version.profile.skills {
            if origin_ids.contains(skill)
                && !selected_skills.iter().any(|origin| &origin.id == skill)
            {
                bring_skills.insert(skill.clone());
            }
        }
    }
    // 带上的角色身上用到的技能也要带。
    for role_id in bring_roles.clone() {
        let Some(version) = teams.current_version(&role_id).map_err(share_error)? else {
            continue;
        };
        for skill in &version.profile.skills {
            if origin_ids.contains(skill) {
                bring_skills.insert(skill.clone());
            }
        }
    }

    // 3. 组装清单和文件。
    let mut manifest_items = Vec::new();
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut global_needs: BTreeMap<String, Need> = BTreeMap::new();
    let mut add_need = |need: Need, item_needs: &mut Vec<Need>| {
        let entry = global_needs
            .entry(need.what.clone())
            .or_insert_with(|| Need {
                what: need.what.clone(),
                how: need.how.clone(),
                used_by: String::new(),
            });
        if entry.how.is_empty() {
            entry.how = need.how.clone();
        }
        merge_used_by(&mut entry.used_by, &need.used_by);
        if !item_needs.iter().any(|existing| existing.what == need.what) {
            item_needs.push(need);
        }
    };

    for role_id in &bring_roles {
        let role = teams
            .get(role_id)
            .map_err(share_error)?
            .ok_or_else(|| share_error(format!("角色不存在：{role_id}")))?;
        let version = teams
            .current_version(role_id)
            .map_err(share_error)?
            .ok_or_else(|| share_error(format!("角色「{role_id}」没有当前版")))?;
        let mut item_needs = Vec::new();
        if let Some(model) = &version.profile.model {
            add_need(
                Need {
                    what: format!("模型 · {}", model.connection),
                    how: "要连上".to_owned(),
                    used_by: format!("角色 · {}", version.profile.name),
                },
                &mut item_needs,
            );
        }
        for skill in &version.profile.skills {
            if !origin_ids.contains(skill) && !bundled_skill(skill) {
                add_need(
                    Need {
                        what: format!("技能 · {skill}"),
                        how: "还没连上".to_owned(),
                        used_by: format!("角色 · {}", version.profile.name),
                    },
                    &mut item_needs,
                );
            }
        }
        let mut profile = version.profile.clone();
        let knowledge = profile
            .knowledge
            .iter()
            .map(|entry| entry.material_id.clone())
            .collect::<Vec<_>>();
        profile.knowledge.clear();
        profile.experience.clear();
        profile.write_files = false;
        profile.run_commands = false;
        let profile_value = serde_json::to_value(&profile).map_err(share_error)?;
        let body = serde_json::json!({
            "id": role.id,
            "name": profile.name,
            "version": version.version,
            "profile": profile_value,
            "knowledgeNotIncluded": knowledge,
            "permissionsIncluded": false,
        });
        let file = format!("roles/{}.json", safe_segment(&role.id));
        files.insert(
            file.clone(),
            serde_json::to_vec_pretty(&body).map_err(share_error)?,
        );
        manifest_items.push(ManifestItem {
            id: role.id.clone(),
            kind: ItemKind::Role,
            name: version.profile.name.clone(),
            version: version.version.to_string(),
            file,
            needs: item_needs,
            used_by: role_used_by(&flow_store, &all_flows, &role.id)?,
            knowledge,
            permissions_included: false,
            brings: version
                .profile
                .skills
                .iter()
                .filter(|skill| bring_skills.contains(*skill))
                .map(|skill| share::ItemRef {
                    kind: ItemKind::Skill,
                    id: skill.clone(),
                })
                .collect(),
        });
    }

    for origin in &selected_skills {
        let origin = origin.clone();
        if !bring_skills.contains(&origin.id) {
            continue;
        }
        let file = format!("skills/{}/", safe_segment(&origin.id));
        collect_skill_files(&origin.content_path, &file, &mut files)?;
        manifest_items.push(ManifestItem {
            id: origin.id.clone(),
            kind: ItemKind::Skill,
            name: origin.id.clone(),
            version: if origin.version_label.is_empty() {
                origin.version.to_string()
            } else {
                origin.version_label.clone()
            },
            file: file.trim_end_matches('/').to_owned(),
            needs: Vec::new(),
            used_by: skill_used_by(&usage, &origin.id),
            knowledge: Vec::new(),
            permissions_included: false,
            brings: Vec::new(),
        });
    }
    // 被角色带上、但没被单独选中的技能。
    for skill_id in &bring_skills {
        if selected_skills.iter().any(|origin| &origin.id == skill_id) {
            continue;
        }
        let origin = skill_store
            .origin(skill_id)
            .map_err(share_error)?
            .ok_or_else(|| share_error(format!("技能不存在：{skill_id}")))?;
        let file = format!("skills/{}/", safe_segment(&origin.id));
        collect_skill_files(&origin.content_path, &file, &mut files)?;
        manifest_items.push(ManifestItem {
            id: origin.id.clone(),
            kind: ItemKind::Skill,
            name: origin.id.clone(),
            version: if origin.version_label.is_empty() {
                origin.version.to_string()
            } else {
                origin.version_label.clone()
            },
            file: file.trim_end_matches('/').to_owned(),
            needs: Vec::new(),
            used_by: skill_used_by(&usage, &origin.id),
            knowledge: Vec::new(),
            permissions_included: false,
            brings: Vec::new(),
        });
    }

    for (flow, version) in selected_flows.iter().zip(flow_versions.iter()) {
        let mut item_needs = Vec::new();
        for node in &version.graph.nodes {
            for who in node.who.iter().chain(node.members.iter()) {
                if role_ids.contains(who) {
                    continue;
                }
                if who != "Kind" && who != "你" && who != "程序" {
                    add_need(
                        Need {
                            what: format!("角色 · {who}"),
                            how: "还没连上".to_owned(),
                            used_by: format!("流程「{}」› {}", flow.name, node.name),
                        },
                        &mut item_needs,
                    );
                }
            }
            for skill in &node.skills {
                if skill_store.origin(skill).map_err(share_error)?.is_some() || bundled_skill(skill)
                {
                    continue;
                }
                add_need(
                    Need {
                        what: format!("技能 · {skill}"),
                        how: "还没连上".to_owned(),
                        used_by: format!("流程「{}」› {}", flow.name, node.name),
                    },
                    &mut item_needs,
                );
            }
        }
        let body = serde_json::json!({
            "id": flow.id,
            "name": flow.name,
            "version": version.version,
            "graph": version.graph,
            "note": version.note,
            "decidedBy": "user",
        });
        let file = format!("flows/{}.json", safe_segment(&flow.id));
        files.insert(
            file.clone(),
            serde_json::to_vec_pretty(&body).map_err(share_error)?,
        );
        manifest_items.push(ManifestItem {
            id: flow.id.clone(),
            kind: ItemKind::Flow,
            name: flow.name.clone(),
            version: version.version.to_string(),
            file,
            needs: item_needs,
            used_by: Vec::new(),
            knowledge: Vec::new(),
            permissions_included: false,
            brings: bring_roles
                .iter()
                .map(|role| share::ItemRef {
                    kind: ItemKind::Role,
                    id: role.clone(),
                })
                .chain(bring_skills.iter().map(|skill| share::ItemRef {
                    kind: ItemKind::Skill,
                    id: skill.clone(),
                }))
                .collect(),
        });
    }

    let manifest = Manifest {
        format: share::FORMAT.to_owned(),
        format_version: share::FORMAT_VERSION,
        created_at: now,
        exported_by: None,
        items: manifest_items,
        needs: global_needs.into_values().collect(),
    };
    let label_source = selected_flows
        .first()
        .map(|flow| flow.name.clone())
        .or_else(|| {
            selected_roles.first().and_then(|role| {
                teams
                    .current_version(&role.id)
                    .ok()
                    .flatten()
                    .map(|version| version.profile.name)
            })
        })
        .or_else(|| selected_skills.first().map(|origin| origin.id.clone()))
        .unwrap_or_else(|| "分享".to_owned());
    let stamp = if request.request_id.trim().is_empty() {
        (now / 1_000).to_string()
    } else {
        hash_suffix(request.request_id.trim())
    };
    let file_name = format!("aios-{}-{stamp}.aios", label_segment(&label_source));
    Ok(ExportPlan {
        manifest,
        files,
        file_name,
    })
}

/// 导出到 ~/Downloads；页面按钮和 Kind 卡都走这里。同一 requestId 重试覆盖同一文件名。
pub(crate) fn export(
    data_dir: &Path,
    home: &Path,
    request: &ShareExportRequest,
    now: i64,
) -> Result<ShareExportResponse, ServiceError> {
    let ExportPlan {
        manifest,
        files,
        file_name,
    } = export_plan(data_dir, request, now)?;
    let bytes = share::write_archive(&manifest, &files).map_err(share_error)?;

    let downloads = home.join("Downloads");
    fs::create_dir_all(&downloads)
        .map_err(|error| share_error(format!("建不了 ~/Downloads：{error}")))?;
    let path = downloads.join(&file_name);
    fs::write(&path, &bytes).map_err(|error| share_error(format!("文件没写出来：{error}")))?;
    Ok(ShareExportResponse {
        path: path.display().to_string(),
        file_name,
        items: u32::try_from(manifest.items.len()).unwrap_or(u32::MAX),
        files: files.keys().cloned().collect(),
        bytes: u64::try_from(bytes.len()).unwrap_or(0),
    })
}

fn skill_used_by(index: &crate::skill_used_by::UsedByIndex, skill_id: &str) -> Vec<String> {
    let used = index.get(skill_id);
    let mut out = Vec::new();
    for role in used.roles {
        out.push(format!("角色 · {}", role.role_name));
    }
    for step in used.steps {
        out.push(format!("流程「{}」› {}", step.flow_name, step.step_name));
    }
    out
}

fn role_used_by(
    store: &flows::FlowStore,
    flows: &[flows::Flow],
    role_id: &str,
) -> Result<Vec<String>, ServiceError> {
    let mut out = Vec::new();
    for flow in flows {
        let Some(version) = store.current_version(&flow.id).map_err(share_error)? else {
            continue;
        };
        for node in &version.graph.nodes {
            if node
                .who
                .iter()
                .chain(node.members.iter())
                .any(|who| who == role_id)
            {
                let used = format!("流程「{}」› {}", flow.name, node.name);
                if !out.contains(&used) {
                    out.push(used);
                }
            }
        }
    }
    Ok(out)
}

fn merge_used_by(target: &mut String, used_by: &str) {
    let used_by = used_by.trim();
    if used_by.is_empty() {
        return;
    }
    for part in used_by.split('、') {
        let part = part.trim();
        if !part.is_empty() && !target.split('、').any(|existing| existing == part) {
            if !target.is_empty() {
                target.push('、');
            }
            target.push_str(part);
        }
    }
}

fn collect_skill_files(
    root: &Path,
    prefix: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), ServiceError> {
    let mut stack = vec![root.to_path_buf()];
    let mut total = 0u64;
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir)
            .map_err(|error| share_error(format!("技能目录读不出来 {}：{error}", dir.display())))?;
        for entry in entries {
            let entry = entry.map_err(share_error)?;
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).map_err(share_error)?;
            if metadata.file_type().is_symlink() {
                return Err(share_error(format!(
                    "技能里有符号链接，不能带走：{}",
                    path.display()
                )));
            }
            if metadata.is_dir() {
                stack.push(path);
                continue;
            }
            let relative = path.strip_prefix(root).map_err(share_error)?;
            let name = format!("{prefix}{}", relative.to_string_lossy().replace('\\', "/"));
            let bytes = fs::read(&path).map_err(share_error)?;
            total = total.saturating_add(u64::try_from(bytes.len()).unwrap_or(0));
            if total > 32 * 1024 * 1024 {
                return Err(share_error("技能文件超过 32 MiB，不能一起带走"));
            }
            files.insert(name, bytes);
        }
    }
    Ok(())
}

/// 导入前预览；格式版本不对时返回 rejected，不抛错也不写。
pub(crate) fn preview(
    data_dir: &Path,
    identity: Option<&Path>,
    request: &ShareImportPreviewRequest,
    now: i64,
) -> Result<ShareImportPreviewResponse, ServiceError> {
    let resolved = match resolve_archive(request) {
        Ok(resolved) => resolved,
        Err(error) => {
            return Ok(ShareImportPreviewResponse {
                file_name: request.file_name.clone(),
                from_name: String::new(),
                created_at: now,
                format_version: 0,
                items: Vec::new(),
                needs: Vec::new(),
                missing: 0,
                rejected: Some(ShareRejectView {
                    reason: error.to_string(),
                    found: None,
                    supported: share::FORMAT_VERSION,
                }),
                template: request.template.is_some(),
            });
        }
    };
    let (archive, from_name, file_name, is_template) = resolved;
    if let Err(error) = archive.manifest.check() {
        let found = match error {
            ShareError::UnsupportedFormat { found, .. } => Some(found),
            _ => None,
        };
        return Ok(ShareImportPreviewResponse {
            file_name,
            from_name,
            created_at: archive.manifest.created_at,
            format_version: found.unwrap_or(archive.manifest.format_version),
            items: Vec::new(),
            needs: Vec::new(),
            missing: 0,
            rejected: Some(ShareRejectView {
                reason: error.to_string(),
                found,
                supported: share::FORMAT_VERSION,
            }),
            template: is_template,
        });
    }
    let available = connections(data_dir, identity);
    let teams = open_team(data_dir)?;
    let flow_store = open_flows(data_dir)?;
    let skill_store = open_skills(data_dir)?;
    let roles = teams.all().map_err(share_error)?;
    let flows = flow_store.list().map_err(share_error)?;
    let origins = skill_store.list_origins().map_err(share_error)?;
    let mut needs = Vec::new();
    let mut items = Vec::new();
    for item in &archive.manifest.items {
        let conflict = match item.kind {
            ItemKind::Flow => flows
                .iter()
                .find(|flow| flow.name == item.name)
                .map(|flow| ShareConflictView {
                    local_id: flow.id.clone(),
                    version: flow.current_version.to_string(),
                }),
            ItemKind::Role => roles
                .iter()
                .find(|role| {
                    role.current_version > 0
                        && role_name(&teams, role.id.as_str()).as_deref()
                            == Some(item.name.as_str())
                })
                .map(|role| ShareConflictView {
                    local_id: role.id.clone(),
                    version: role.current_version.to_string(),
                }),
            ItemKind::Skill => origins
                .iter()
                .find(|origin| origin.id == item.name || origin.id == item.id)
                .map(|origin| ShareConflictView {
                    local_id: origin.id.clone(),
                    version: origin.version.to_string(),
                }),
        };
        let mut item_needs = Vec::new();
        for need in &item.needs {
            let have = need_have(
                data_dir,
                &archive.manifest,
                &need.what,
                &available,
                &teams,
                &skill_store,
            );
            let view = ShareNeedView {
                what: need.what.clone(),
                how: need.how.clone(),
                used_by: need.used_by.clone(),
                have,
            };
            if !have {
                needs.push(view.clone());
            }
            item_needs.push(view);
        }
        items.push(SharePreviewItemView {
            id: item.id.clone(),
            kind: item.kind.as_str().to_owned(),
            name: item.name.clone(),
            version: item.version.clone(),
            knowledge: item.knowledge.clone(),
            permissions_included: item.permissions_included,
            conflict,
            needs: item_needs,
        });
    }
    let mut merged: BTreeMap<String, ShareNeedView> = BTreeMap::new();
    for need in needs {
        let entry = merged
            .entry(need.what.clone())
            .or_insert_with(|| ShareNeedView {
                what: need.what.clone(),
                how: need.how.clone(),
                used_by: String::new(),
                have: need.have,
            });
        merge_used_by(&mut entry.used_by, &need.used_by);
    }
    let needs = merged.into_values().collect::<Vec<_>>();
    Ok(ShareImportPreviewResponse {
        file_name,
        from_name,
        created_at: archive.manifest.created_at,
        format_version: archive.manifest.format_version,
        items,
        missing: u32::try_from(needs.len()).unwrap_or(u32::MAX),
        needs,
        rejected: None,
        template: is_template,
    })
}

fn role_name(teams: &team::RoleStore, role_id: &str) -> Option<String> {
    teams
        .current_version(role_id)
        .ok()
        .flatten()
        .map(|version| version.profile.name)
        .or_else(|| {
            teams
                .draft(role_id)
                .ok()
                .flatten()
                .map(|draft| draft.profile.name)
        })
}

fn need_have(
    _data_dir: &Path,
    manifest: &Manifest,
    what: &str,
    available: &BTreeSet<String>,
    teams: &team::RoleStore,
    skills: &SkillStore,
) -> bool {
    if let Some(connection) = what.strip_prefix("模型 · ") {
        return available.contains(connection.trim());
    }
    if let Some(role_id) = what.strip_prefix("角色 · ") {
        if manifest
            .items
            .iter()
            .any(|item| item.kind == ItemKind::Role && item.id == role_id)
        {
            return true;
        }
        return teams.get(role_id).ok().flatten().is_some();
    }
    if let Some(skill_id) = what.strip_prefix("技能 · ") {
        if manifest
            .items
            .iter()
            .any(|item| item.kind == ItemKind::Skill && item.id == skill_id)
        {
            return true;
        }
        if skills.origin(skill_id).ok().flatten().is_some() {
            return true;
        }
        return bundled_skill(skill_id);
    }
    // MCP/插件等随各自的票；这里认不出来就当还没连上。
    false
}

/// 确认导入。格式版本不对在解析时就拒，什么都不写。
pub(crate) fn import(
    data_dir: &Path,
    identity: Option<&Path>,
    request: &ShareImportRequest,
    now: i64,
) -> Result<(ShareImportResponse, ChangedIds), ServiceError> {
    if request.request_id.trim().is_empty() {
        return Err(share_error("导入要带请求号"));
    }
    let (archive, from_name, file_name, _is_template) =
        resolve_archive(&ShareImportPreviewRequest {
            file_name: request.file_name.clone(),
            data: request.data.clone(),
            template: request.template.clone(),
        })?;
    archive.manifest.check().map_err(share_error)?;
    let modes = choices(&request.choices)?;
    let teams = open_team(data_dir)?;
    let flow_store = open_flows(data_dir)?;
    let skill_store = open_skills(data_dir)?;
    let roles = teams.all().map_err(share_error)?;
    let flows = flow_store.list().map_err(share_error)?;
    let origins = skill_store.list_origins().map_err(share_error)?;

    // 同名的必须先选；选「作为新版本」的，本地版本要和预览时一致。
    for item in &archive.manifest.items {
        let conflict = local_conflict(item, &teams, &roles, &flows, &origins)?;
        if conflict.is_some() {
            let mode = modes.get(&item.id).ok_or_else(|| {
                share_error(format!("「{}」同名，先选另存一份还是作为新版本", item.name))
            })?;
            if *mode == ImportModeChoice::Version {
                let Some(conflict) = conflict else {
                    unreachable!()
                };
                let current = match item.kind {
                    ItemKind::Flow => flows
                        .iter()
                        .find(|flow| flow.id == conflict.local_id)
                        .map(|flow| flow.current_version),
                    ItemKind::Role => roles
                        .iter()
                        .find(|role| role.id == conflict.local_id)
                        .map(|role| role.current_version),
                    ItemKind::Skill => origins
                        .iter()
                        .find(|origin| origin.id == conflict.local_id)
                        .map(|origin| origin.version),
                };
                if current != conflict.version.parse::<u32>().ok() {
                    return Err(share_error(format!(
                        "「{}」在预览之后变了，重新预览再导入",
                        item.name
                    )));
                }
            }
        }
    }

    let mut role_map: BTreeMap<String, String> = BTreeMap::new();
    let mut skill_map: BTreeMap<String, String> = BTreeMap::new();
    let mut batch_items = Vec::new();
    let mut changed_roles = Vec::new();
    let mut changed_flows = Vec::new();
    let mut changed_skills = Vec::new();
    let temp = tempfile::Builder::new()
        .prefix("aios-share-")
        .tempdir_in(data_dir)
        .map_err(share_error)?;

    // 1. 技能先装：角色档案和流程步骤要按本地技能 id 改。
    for item in archive
        .manifest
        .items
        .iter()
        .filter(|item| item.kind == ItemKind::Skill)
    {
        let mode = modes.get(&item.id).copied();
        let existing = origins
            .iter()
            .find(|origin| origin.id == item.name || origin.id == item.id)
            .cloned();
        if existing.is_some() && mode.is_none() {
            return Err(share_error(format!("「{}」同名，先选怎么办", item.name)));
        }
        let choice = match (existing.as_ref(), mode) {
            (Some(_), Some(ImportModeChoice::Version)) => ImportChoice::NewVersion,
            (Some(_), Some(ImportModeChoice::Copy)) => ImportChoice::New,
            (None, _) => ImportChoice::New,
            (Some(_), None) => unreachable!(),
        };
        let wanted = if existing.is_some() && mode == Some(ImportModeChoice::Copy) {
            unique_skill_name(&skill_store, &item.name, &from_name)?
        } else {
            item.name.clone()
        };
        let root = temp.path().join(safe_segment(&item.id));
        extract_skill(&archive, item, &root)?;
        let source = SourceSpec {
            kind: SourceKind::Local,
            repo: None,
            path: Some(format!("aios:{file_name}")),
            git_ref: None,
            commit: None,
            license: None,
        };
        let preview = skill_store
            .start_import(source, &root, now)
            .map_err(share_error)?;
        let skill = preview.skills.first().ok_or_else(|| {
            share_error(format!("技能「{}」里没有能装的入口（SKILL.md）", item.name))
        })?;
        if preview.skills.len() != 1 {
            return Err(share_error(format!(
                "技能「{}」里认出 {} 个技能，一次只能带一个",
                item.name,
                preview.skills.len()
            )));
        }
        let draft_name = if choice == ImportChoice::NewVersion {
            existing
                .as_ref()
                .map(|origin| origin.id.clone())
                .unwrap_or_else(|| wanted.clone())
        } else {
            wanted.clone()
        };
        skill_store
            .save_import_draft(
                preview.id,
                skill.id,
                ImportDraft {
                    name: Some(draft_name.clone()),
                    when_text: Some(skill_when(&root, &file_name)),
                    json: "{}".to_owned(),
                },
                now,
            )
            .map_err(share_error)?;
        let installed = skill_store
            .install_import(
                preview.id,
                &[ImportSelection {
                    skill_id: skill.id,
                    choice,
                    final_name: Some(draft_name.clone()),
                }],
                now,
            )
            .map_err(share_error)?;
        let installed = installed
            .into_iter()
            .next()
            .ok_or_else(|| share_error(format!("技能「{}」没装进来", item.name)))?;
        let local_id = installed.origin_id.clone();
        skill_map.insert(item.id.clone(), local_id.clone());
        let mode = if choice == ImportChoice::NewVersion {
            share::ImportMode::NewVersion
        } else {
            share::ImportMode::Created
        };
        batch_items.push(ShareBatchItem {
            kind: ItemKind::Skill,
            local_id: local_id.clone(),
            source_id: item.id.clone(),
            name: local_id.clone(),
            source_version: item.version.clone(),
            mode,
            before_version: existing.as_ref().map(|origin| origin.version),
            pending_upstream_id: installed.pending_upstream_id,
            needs: item.needs.clone(),
        });
        changed_skills.push(local_id);
    }

    // 2. 角色：新名字先落试岗草稿（不进名册）；作为新版本直接升一版。
    for item in archive
        .manifest
        .items
        .iter()
        .filter(|item| item.kind == ItemKind::Role)
    {
        let file = archive
            .files
            .get(&item.file)
            .ok_or_else(|| share_error(format!("包里没有角色文件：{}", item.file)))?;
        let body: serde_json::Value = serde_json::from_slice(file).map_err(share_error)?;
        let mut profile_value = body
            .get("profile")
            .cloned()
            .ok_or_else(|| share_error(format!("角色「{}」没有档案", item.name)))?;
        remap_value(&mut profile_value, &role_map, &skill_map);
        let mut profile: RoleProfile =
            serde_json::from_value(profile_value).map_err(share_error)?;
        profile.write_files = false;
        profile.run_commands = false;
        profile.knowledge.clear();
        profile.experience.clear();
        let mut profile = profile.normalize().map_err(share_error)?;
        let existing = roles
            .iter()
            .find(|role| {
                role.current_version > 0
                    && role_name(&teams, role.id.as_str()).as_deref() == Some(item.name.as_str())
            })
            .cloned();
        let mode = modes.get(&item.id).copied();
        if existing.is_some() && mode.is_none() {
            return Err(share_error(format!("「{}」同名，先选怎么办", item.name)));
        }
        let (local_id, mode, before_version) = match (existing.as_ref(), mode) {
            (Some(role), Some(ImportModeChoice::Version)) => {
                let version = teams
                    .current_version(&role.id)
                    .map_err(share_error)?
                    .ok_or_else(|| share_error(format!("角色「{}」没有当前版", role.id)))?;
                let receipt = teams
                    .update(
                        &format!("{}:role:{}", request.request_id, item.id),
                        &role.id,
                        version.version,
                        team::RoleUpdate {
                            profile,
                            change: team::ChangeRecord {
                                summary: format!("导入「{file_name}」作为新版本"),
                                reason: format!("来自 {from_name}"),
                                decided_by: team::DecidedBy::User,
                            },
                        },
                        now,
                    )
                    .map_err(share_error)?;
                (
                    receipt.role_id,
                    share::ImportMode::NewVersion,
                    Some(version.version),
                )
            }
            _ => {
                let name = if existing.is_some() {
                    format!("{}（{from_name}）", item.name)
                } else {
                    item.name.clone()
                };
                profile.name = name;
                let receipt = teams
                    .start_probation(
                        &format!("{}:role:{}", request.request_id, item.id),
                        team::NewRole {
                            project_id: None,
                            profile,
                            reason: format!("从「{file_name}」导入"),
                        },
                        now,
                    )
                    .map_err(share_error)?;
                (receipt.role_id, share::ImportMode::Created, None)
            }
        };
        role_map.insert(item.id.clone(), local_id.clone());
        batch_items.push(ShareBatchItem {
            kind: ItemKind::Role,
            local_id: local_id.clone(),
            source_id: item.id.clone(),
            name: item.name.clone(),
            source_version: item.version.clone(),
            mode,
            before_version,
            pending_upstream_id: None,
            needs: item.needs.clone(),
        });
        changed_roles.push(local_id);
    }

    // 3. 流程：图里的角色/技能 id 换成刚导入的本地 id。
    for item in archive
        .manifest
        .items
        .iter()
        .filter(|item| item.kind == ItemKind::Flow)
    {
        let file = archive
            .files
            .get(&item.file)
            .ok_or_else(|| share_error(format!("包里没有流程文件：{}", item.file)))?;
        let body: serde_json::Value = serde_json::from_slice(file).map_err(share_error)?;
        let mut graph_value = body
            .get("graph")
            .cloned()
            .ok_or_else(|| share_error(format!("流程「{}」没有图", item.name)))?;
        remap_value(&mut graph_value, &role_map, &skill_map);
        let graph: flows::FlowGraph = serde_json::from_value(graph_value).map_err(share_error)?;
        let existing = flows.iter().find(|flow| flow.name == item.name).cloned();
        let mode = modes.get(&item.id).copied();
        if existing.is_some() && mode.is_none() {
            return Err(share_error(format!("「{}」同名，先选怎么办", item.name)));
        }
        let (local_id, mode, before_version) = match (existing.as_ref(), mode) {
            (Some(flow), Some(ImportModeChoice::Version)) => {
                let current = flow_store
                    .current_version(&flow.id)
                    .map_err(share_error)?
                    .ok_or_else(|| share_error(format!("流程「{}」没有当前版", flow.name)))?;
                let receipt = flow_store
                    .save(
                        &format!("{}:flow:{}", request.request_id, item.id),
                        &flow.id,
                        current.version,
                        flows::FlowUpdate {
                            name: None,
                            graph,
                            note: format!("导入「{file_name}」作为新版本"),
                            decided_by: flows::DecidedBy::User,
                        },
                        now,
                    )
                    .map_err(share_error)?;
                (
                    receipt.flow_id,
                    share::ImportMode::NewVersion,
                    Some(current.version),
                )
            }
            _ => {
                let name = if existing.is_some() {
                    format!("{}（{from_name}）", item.name)
                } else {
                    item.name.clone()
                };
                let receipt = flow_store
                    .create(
                        &format!("{}:flow:{}", request.request_id, item.id),
                        flows::NewFlow {
                            name,
                            source_kind: flows::FlowSourceKind::Imported,
                            source: format!("导入 · 来自 {from_name} 的「{file_name}」"),
                            graph,
                        },
                        now,
                    )
                    .map_err(share_error)?;
                (receipt.flow_id, share::ImportMode::Created, None)
            }
        };
        batch_items.push(ShareBatchItem {
            kind: ItemKind::Flow,
            local_id: local_id.clone(),
            source_id: item.id.clone(),
            name: item.name.clone(),
            source_version: item.version.clone(),
            mode,
            before_version,
            pending_upstream_id: None,
            needs: item.needs.clone(),
        });
        changed_flows.push(local_id);
    }

    let batch_id = format!("share-{}", uuid::Uuid::new_v4());
    let batch = ShareBatch {
        id: batch_id.clone(),
        file: file_name.clone(),
        from_name: from_name.clone(),
        created_at: now,
        items: batch_items,
    };
    open_share(data_dir)?
        .create_batch(&batch)
        .map_err(share_error)?;
    drop(temp);
    let available = connections(data_dir, identity);
    let mut missing_needs = BTreeSet::new();
    let mut items = Vec::new();
    for item in &batch.items {
        let mut needs = Vec::new();
        for need in &item.needs {
            let have = need_have(
                data_dir,
                &archive.manifest,
                &need.what,
                &available,
                &teams,
                &skill_store,
            );
            if !have {
                missing_needs.insert(need.what.clone());
            }
            needs.push(ShareNeedView {
                what: need.what.clone(),
                how: need.how.clone(),
                used_by: need.used_by.clone(),
                have,
            });
        }
        items.push(ShareImportedItemView {
            id: item.source_id.clone(),
            kind: item.kind.as_str().to_owned(),
            name: item.name.clone(),
            local_id: item.local_id.clone(),
            mode: item.mode.as_str().to_owned(),
            source_version: item.source_version.clone(),
            needs,
        });
    }
    let missing = missing_needs.len();
    let summary = format!(
        "导进来了 {} 项{}",
        batch.items.len(),
        if missing > 0 {
            format!("，{missing} 样还没连上")
        } else {
            String::new()
        }
    );
    Ok((
        ShareImportResponse {
            batch_id,
            items,
            missing: u32::try_from(missing).unwrap_or(u32::MAX),
            summary,
        },
        ChangedIds {
            roles: changed_roles,
            flows: changed_flows,
            skills: changed_skills,
        },
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportModeChoice {
    Copy,
    Version,
}

fn choices(
    input: &[ShareImportChoice],
) -> Result<BTreeMap<String, ImportModeChoice>, ServiceError> {
    let mut out = BTreeMap::new();
    for choice in input {
        let mode = match choice.mode.trim() {
            "copy" => ImportModeChoice::Copy,
            "version" => ImportModeChoice::Version,
            other => return Err(share_error(format!("不认识的处理方式：{other}"))),
        };
        out.insert(choice.item_id.clone(), mode);
    }
    Ok(out)
}

fn local_conflict(
    item: &ManifestItem,
    teams: &team::RoleStore,
    roles: &[team::Role],
    flows: &[flows::Flow],
    origins: &[skillstore::Origin],
) -> Result<Option<ShareConflictView>, ServiceError> {
    Ok(match item.kind {
        ItemKind::Flow => flows
            .iter()
            .find(|flow| flow.name == item.name)
            .map(|flow| ShareConflictView {
                local_id: flow.id.clone(),
                version: flow.current_version.to_string(),
            }),
        ItemKind::Role => roles
            .iter()
            .find(|role| {
                role.current_version > 0
                    && role_name(teams, role.id.as_str()).as_deref() == Some(item.name.as_str())
            })
            .map(|role| ShareConflictView {
                local_id: role.id.clone(),
                version: role.current_version.to_string(),
            }),
        ItemKind::Skill => origins
            .iter()
            .find(|origin| origin.id == item.name || origin.id == item.id)
            .map(|origin| ShareConflictView {
                local_id: origin.id.clone(),
                version: origin.version.to_string(),
            }),
    })
}

fn unique_skill_name(store: &SkillStore, wanted: &str, from: &str) -> Result<String, ServiceError> {
    let base = if wanted.is_empty() { "skill" } else { wanted };
    let suffix = hash_suffix(from);
    for index in 0..100 {
        let name = if index == 0 {
            format!("{base}-{suffix}")
        } else {
            format!("{base}-{suffix}-{index}")
        };
        if store.origin(&name).map_err(share_error)?.is_none() {
            return Ok(name);
        }
    }
    Err(share_error(format!("技能「{wanted}」找不到可用的副本名字")))
}

fn hash_suffix(text: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:06x}", hash & 0xff_ffff)
}

fn extract_skill(
    archive: &share::Archive,
    item: &ManifestItem,
    root: &Path,
) -> Result<(), ServiceError> {
    let prefix = format!("{}/", item.file.trim_end_matches('/'));
    let mut wrote = false;
    for (name, bytes) in &archive.files {
        if !name.starts_with(&prefix) {
            continue;
        }
        let relative = &name[prefix.len()..];
        if relative.is_empty() {
            continue;
        }
        let target = root.join(relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(share_error)?;
        }
        fs::write(&target, bytes).map_err(share_error)?;
        wrote = true;
    }
    if !wrote {
        return Err(share_error(format!("技能「{}」没有文件", item.name)));
    }
    if !root.join(SKILL_FILE).is_file() {
        // 非标准形状由能力库的导入识别 README/唯一 md；这里不替它补。
        let has_entry = fs::read_dir(root)
            .map_err(share_error)?
            .flatten()
            .any(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "md" || ext == "mdc")
            });
        if !has_entry {
            return Err(share_error(format!(
                "技能「{}」没有 SKILL.md 或能识别的正文",
                item.name
            )));
        }
    }
    Ok(())
}

fn skill_when(root: &Path, file_name: &str) -> String {
    let entry = root.join(SKILL_FILE);
    if let Ok(text) = fs::read_to_string(entry) {
        for line in text.lines().take(20) {
            if let Some(value) = line.trim().strip_prefix("description:") {
                let value = value.trim().trim_matches('"').trim();
                if !value.is_empty() {
                    return value.to_owned();
                }
            }
        }
    }
    format!("从「{file_name}」导入")
}

/// 递归把 JSON 里等于来源 id 的字符串换成本地 id；角色/技能在流程里的引用都靠它。
fn remap_value(
    value: &mut serde_json::Value,
    roles: &BTreeMap<String, String>,
    skills: &BTreeMap<String, String>,
) {
    match value {
        serde_json::Value::String(text) => {
            if let Some(local) = roles.get(text).or_else(|| skills.get(text)) {
                *text = local.clone();
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                remap_value(item, roles, skills);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values_mut() {
                remap_value(item, roles, skills);
            }
        }
        _ => {}
    }
}

fn resolve_archive(
    request: &ShareImportPreviewRequest,
) -> Result<(share::Archive, String, String, bool), ServiceError> {
    if let Some(key) = request
        .template
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
    {
        let template = TEMPLATES
            .iter()
            .find(|template| template.key == key)
            .ok_or_else(|| share_error(format!("没有这个内置模板：{key}")))?;
        let archive = share::read_archive(template.bytes).map_err(share_error)?;
        return Ok((
            archive,
            "AIOS 内置模板".to_owned(),
            format!("{}.aios", template.title),
            true,
        ));
    }
    let data = request.data.trim();
    if data.is_empty() {
        return Err(share_error("没有选文件"));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|error| share_error(format!("文件内容读不出来：{error}")))?;
    let archive = share::read_archive(&bytes).map_err(share_error)?;
    let file_name = if request.file_name.trim().is_empty() {
        "分享.aios".to_owned()
    } else {
        request.file_name.trim().to_owned()
    };
    Ok((archive, "对方".to_owned(), file_name, false))
}

/// 读导入过的批次和内置模板。
pub(crate) fn read(
    data_dir: &Path,
    identity: Option<&Path>,
) -> Result<ShareReadResponse, ServiceError> {
    let store = open_share(data_dir)?;
    let stored = store.list_batches().map_err(share_error)?;
    // 没有导入过就不打开角色/流程/技能库：打开能力页不该多出几个空 sqlite。
    if stored.is_empty() {
        return Ok(ShareReadResponse {
            batches: Vec::new(),
            templates: template_views(),
        });
    }
    let teams = open_team(data_dir)?;
    let skills = open_skills(data_dir)?;
    let available = connections(data_dir, identity);
    // 读来源标时只关心本地有没有；文件里带没带已经落成本地事实，不需要再拿清单对照。
    let empty_manifest = Manifest {
        format: share::FORMAT.to_owned(),
        format_version: share::FORMAT_VERSION,
        created_at: 0,
        exported_by: None,
        items: Vec::new(),
        needs: Vec::new(),
    };
    let mut batches: Vec<ShareBatchView> = Vec::new();
    for batch in stored {
        let mut items = Vec::new();
        for item in &batch.items {
            let role_status = if item.kind == ItemKind::Role {
                teams
                    .get(&item.local_id)
                    .map_err(share_error)?
                    .map(|role| match role.status {
                        RoleStatus::Probation => crate::protocol::TeamRoleStatus::Probation,
                        RoleStatus::Active => crate::protocol::TeamRoleStatus::Active,
                        RoleStatus::Disabled => crate::protocol::TeamRoleStatus::Disabled,
                    })
            } else {
                None
            };
            let mut needs = Vec::new();
            for need in &item.needs {
                needs.push(ShareNeedView {
                    what: need.what.clone(),
                    how: need.how.clone(),
                    used_by: need.used_by.clone(),
                    have: need_have(
                        data_dir,
                        &empty_manifest,
                        &need.what,
                        &available,
                        &teams,
                        &skills,
                    ),
                });
            }
            items.push(ShareBatchItemView {
                kind: item.kind.as_str().to_owned(),
                name: item.name.clone(),
                local_id: item.local_id.clone(),
                source_version: item.source_version.clone(),
                mode: item.mode.as_str().to_owned(),
                before_version: item.before_version,
                needs,
                role_status,
            });
        }
        batches.push(ShareBatchView {
            id: batch.id,
            file: batch.file,
            from_name: batch.from_name,
            created_at: batch.created_at,
            items,
        });
    }
    Ok(ShareReadResponse {
        batches,
        templates: template_views(),
    })
}

fn template_views() -> Vec<ShareTemplateView> {
    TEMPLATES
        .iter()
        .map(|template| ShareTemplateView {
            key: template.key.to_owned(),
            title: template.title.to_owned(),
            description: template.description.to_owned(),
        })
        .collect()
}

/// 按来源删一批；只撤这批带进来的，用户自己建的不动。
pub(crate) fn delete(
    data_dir: &Path,
    batch_id: &str,
    now: i64,
) -> Result<(ShareDeleteResponse, ChangedIds), ServiceError> {
    let store = open_share(data_dir)?;
    let batch = store
        .list_batches()
        .map_err(share_error)?
        .into_iter()
        .find(|batch| batch.id == batch_id);
    let Some(batch) = batch else {
        return Ok((
            ShareDeleteResponse {
                batch_id: batch_id.to_owned(),
                deleted: 0,
                summary: "这批已经删过了。".to_owned(),
            },
            ChangedIds::default(),
        ));
    };
    let teams = open_team(data_dir)?;
    let flow_store = open_flows(data_dir)?;
    let skills = open_skills(data_dir)?;
    let mut changed_roles = Vec::new();
    let mut changed_flows = Vec::new();
    let mut changed_skills = Vec::new();
    for item in &batch.items {
        match item.kind {
            ItemKind::Flow => {
                let exists = flow_store
                    .get(&item.local_id)
                    .map_err(share_error)?
                    .is_some();
                if exists {
                    if item.mode == share::ImportMode::Created {
                        flow_store.delete(&item.local_id).map_err(share_error)?;
                    } else if let Some(version) = item.before_version
                        && flow_store
                            .current_version(&item.local_id)
                            .map_err(share_error)?
                            .is_some_and(|current| current.version > version)
                    {
                        flow_store
                            .revert_to(&item.local_id, version, now)
                            .map_err(share_error)?;
                    }
                }
                changed_flows.push(item.local_id.clone());
            }
            ItemKind::Role => {
                let exists = teams.get(&item.local_id).map_err(share_error)?.is_some();
                if exists {
                    if item.mode == share::ImportMode::Created {
                        teams.delete(&item.local_id).map_err(share_error)?;
                    } else if let Some(version) = item.before_version
                        && teams
                            .get(&item.local_id)
                            .map_err(share_error)?
                            .is_some_and(|role| role.current_version > version)
                    {
                        teams
                            .revert_to(&item.local_id, version, now)
                            .map_err(share_error)?;
                    }
                }
                changed_roles.push(item.local_id.clone());
            }
            ItemKind::Skill => {
                if item.mode == share::ImportMode::Created {
                    skills.remove_origin(&item.local_id).map_err(share_error)?;
                } else if let Some(upstream_id) = item.pending_upstream_id {
                    skills
                        .discard_pending_upstream(upstream_id)
                        .map_err(share_error)?;
                }
                changed_skills.push(item.local_id.clone());
            }
        }
    }
    store.delete_batch(batch_id).map_err(share_error)?;
    Ok((
        ShareDeleteResponse {
            batch_id: batch_id.to_owned(),
            deleted: u32::try_from(batch.items.len()).unwrap_or(u32::MAX),
            summary: format!("删掉了「{}」导进来的 {} 项", batch.file, batch.items.len()),
        },
        ChangedIds {
            roles: changed_roles,
            flows: changed_flows,
            skills: changed_skills,
        },
    ))
}
impl RootHost {
    /// 导出到 ~/Downloads；不需要根会话可用。
    pub(crate) fn share_export(
        &self,
        request: ShareExportRequest,
    ) -> Result<ShareExportResponse, ServiceError> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| share_error("找不到 HOME，不能写 ~/Downloads"))?;
        export(
            &self.options.data_dir,
            &home,
            &request,
            crate::projects::now_ms(),
        )
    }

    pub(crate) fn share_import_preview(
        &self,
        request: ShareImportPreviewRequest,
    ) -> Result<ShareImportPreviewResponse, ServiceError> {
        preview(
            &self.options.data_dir,
            self.options.identity.as_deref(),
            &request,
            crate::projects::now_ms(),
        )
    }

    pub(crate) fn share_import(
        &self,
        request: ShareImportRequest,
    ) -> Result<ShareImportResponse, ServiceError> {
        let (response, changed) = import(
            &self.options.data_dir,
            self.options.identity.as_deref(),
            &request,
            crate::projects::now_ms(),
        )?;
        for role_id in changed.roles {
            self.emit_team_changed(&role_id);
        }
        for flow_id in changed.flows {
            self.emit_flow_changed(&flow_id);
        }
        for skill_id in changed.skills {
            self.emit_ability_changed(&skill_id);
        }
        self.emit_share_changed(&response.batch_id);
        Ok(response)
    }

    pub(crate) fn share_read(&self) -> Result<ShareReadResponse, ServiceError> {
        read(&self.options.data_dir, self.options.identity.as_deref())
    }

    pub(crate) fn share_delete(
        &self,
        request: ShareDeleteRequest,
    ) -> Result<ShareDeleteResponse, ServiceError> {
        if request.request_id.trim().is_empty() {
            return Err(share_error("删除要带请求号"));
        }
        let (response, changed) = delete(
            &self.options.data_dir,
            &request.batch_id,
            crate::projects::now_ms(),
        )?;
        for role_id in changed.roles {
            self.emit_team_changed(&role_id);
        }
        for flow_id in changed.flows {
            self.emit_flow_changed(&flow_id);
        }
        for skill_id in changed.skills {
            self.emit_ability_changed(&skill_id);
        }
        if response.deleted > 0 {
            self.emit_share_changed(&response.batch_id);
        }
        Ok(response)
    }
}

//! 导出导入的接缝：往返、格式版本、同名、来源删、知识/权限不带。

use std::fs;
use std::path::Path;

use base64::Engine;
use share::{ItemKind, Manifest};
use skillstore::{ImportChoice, ImportDraft, ImportSelection, SkillStore, SourceKind, SourceSpec};
use team::{KnowledgeMode, KnowledgeRef, NewRole, RoleProfile};

use crate::protocol::{
    ShareExportRequest, ShareImportChoice, ShareImportPreviewRequest, ShareImportRequest, SharePick,
};

fn profile(name: &str) -> RoleProfile {
    RoleProfile {
        name: name.to_owned(),
        color: String::new(),
        summary: "做内容".to_owned(),
        responsible: "负责收集和整理".to_owned(),
        how: "先找一手来源".to_owned(),
        self_check: "每条都有出处".to_owned(),
        not_do: "不编造".to_owned(),
        skills: vec!["demo".to_owned()],
        model: None,
        write_files: true,
        run_commands: true,
        knowledge: vec![KnowledgeRef {
            material_id: "writing-guide".to_owned(),
            mode: KnowledgeMode::Carry,
        }],
        experience: Vec::new(),
    }
}

fn seed_role(data_dir: &Path) -> String {
    seed_role_named(data_dir, "小禾", "req-role")
}

fn seed_role_named(data_dir: &Path, name: &str, request_id: &str) -> String {
    let store = team::RoleStore::open(data_dir.join(team::TEAM_DB_FILE)).unwrap();
    let receipt = store
        .onboard(
            request_id,
            NewRole {
                project_id: None,
                profile: profile(name),
                reason: "招一个做内容的人".to_owned(),
            },
            1_000,
        )
        .unwrap();
    receipt.role_id
}

fn seed_skill(data_dir: &Path) -> String {
    let package = data_dir.join("skill-package");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        package.join("SKILL.md"),
        "---\nname: demo\ndescription: 演示技能\n---\n\n# Demo\n",
    )
    .unwrap();
    let store = SkillStore::open(data_dir).unwrap();
    let preview = store
        .start_import(
            SourceSpec {
                kind: SourceKind::Local,
                repo: None,
                path: Some("test".to_owned()),
                git_ref: None,
                commit: None,
                license: None,
            },
            &package,
            1_000,
        )
        .unwrap();
    let skill = &preview.skills[0];
    store
        .save_import_draft(
            preview.id,
            skill.id,
            ImportDraft {
                name: Some("demo".to_owned()),
                when_text: Some("演示技能".to_owned()),
                json: "{}".to_owned(),
            },
            1_000,
        )
        .unwrap();
    store
        .install_import(
            preview.id,
            &[ImportSelection {
                skill_id: skill.id,
                choice: ImportChoice::New,
                final_name: Some("demo".to_owned()),
            }],
            1_000,
        )
        .unwrap();
    "demo".to_owned()
}

fn seed_flow(data_dir: &Path, role_id: &str, skill_id: &str) -> String {
    let store = flows::FlowStore::open(data_dir.join(flows::FLOWS_DB_FILE)).unwrap();
    let mut graph = flows::starter_graph();
    graph.lines[0].name = "内容运营".to_owned();
    let start = graph.nodes[0].clone();
    let end = graph.nodes[1].clone();
    let mut step = start.clone();
    step.id = "collect".to_owned();
    step.kind = flows::FlowNodeKind::Station;
    step.name = "收集".to_owned();
    step.start = None;
    step.who = vec![role_id.to_owned()];
    step.skills = vec![skill_id.to_owned()];
    step.give = "原始条目".to_owned();
    step.goal.clear();
    step.goal_by = None;
    graph.nodes = vec![start, step, end];
    graph.edges = vec![
        flows::FlowEdge {
            id: "e1".to_owned(),
            source: "start".to_owned(),
            target: "collect".to_owned(),
            line_id: "s1".to_owned(),
            line_ids: None,
            outcome: None,
        },
        flows::FlowEdge {
            id: "e2".to_owned(),
            source: "collect".to_owned(),
            target: "end".to_owned(),
            line_id: "s1".to_owned(),
            line_ids: None,
            outcome: None,
        },
    ];
    let receipt = store
        .create(
            "req-flow",
            flows::NewFlow {
                name: "内容运营".to_owned(),
                source_kind: flows::FlowSourceKind::User,
                source: "你建的".to_owned(),
                graph,
            },
            1_000,
        )
        .unwrap();
    receipt.flow_id
}

fn data_dir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn export(
    data_dir: &Path,
    home: &Path,
    items: Vec<(&str, &str)>,
    request_id: &str,
) -> (crate::protocol::ShareExportResponse, Vec<u8>) {
    let request = ShareExportRequest {
        request_id: request_id.to_owned(),
        items: items
            .into_iter()
            .map(|(kind, id)| SharePick {
                kind: kind.to_owned(),
                id: id.to_owned(),
            })
            .collect(),
    };
    let response = super::share::export(data_dir, home, &request, 2_000).unwrap();
    let bytes = fs::read(&response.path).unwrap();
    (response, bytes)
}

fn preview(
    data_dir: &Path,
    bytes: &[u8],
    file_name: &str,
) -> crate::protocol::ShareImportPreviewResponse {
    super::share::preview(
        data_dir,
        None,
        &ShareImportPreviewRequest {
            file_name: file_name.to_owned(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
            template: None,
        },
        2_000,
    )
    .unwrap()
}

fn import(
    data_dir: &Path,
    bytes: &[u8],
    file_name: &str,
    choices: &[(&str, &str)],
) -> crate::protocol::ShareImportResponse {
    super::share::import(
        data_dir,
        None,
        &ShareImportRequest {
            request_id: "import-req".to_owned(),
            file_name: file_name.to_owned(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
            template: None,
            choices: choices
                .iter()
                .map(|(id, mode)| ShareImportChoice {
                    item_id: (*id).to_owned(),
                    mode: (*mode).to_owned(),
                })
                .collect(),
        },
        3_000,
    )
    .unwrap()
    .0
}

#[test]
fn round_trip_brings_used_role_and_skill_and_drops_knowledge_and_permissions() {
    let source = data_dir();
    let target = data_dir();
    let home = data_dir();
    let role_id = seed_role(source.path());
    let skill_id = seed_skill(source.path());
    let flow_id = seed_flow(source.path(), &role_id, &skill_id);

    let (exported, bytes) = export(
        source.path(),
        home.path(),
        vec![("flow", &flow_id)],
        "export-1",
    );
    assert!(exported.file_name.ends_with(".aios"));
    assert_eq!(exported.items, 3, "流程、用到的角色和技能都带上");

    let archive = share::read_archive(&bytes).unwrap();
    let role_item = archive
        .manifest
        .items
        .iter()
        .find(|item| item.kind == ItemKind::Role)
        .unwrap();
    assert_eq!(role_item.knowledge, vec!["writing-guide".to_owned()]);
    assert!(!role_item.permissions_included);
    let role_file: serde_json::Value =
        serde_json::from_slice(&archive.files[&role_item.file]).unwrap();
    assert_eq!(role_file["profile"]["writeFiles"], false);
    assert_eq!(role_file["profile"]["runCommands"], false);
    assert_eq!(role_file["profile"]["knowledge"], serde_json::json!([]));
    let skill_item = archive
        .manifest
        .items
        .iter()
        .find(|item| item.kind == ItemKind::Skill)
        .unwrap();
    assert!(
        skill_item.used_by.iter().any(|used| used == "角色 · 小禾"),
        "能力的「被谁用到」和 .5 的 usedBy 同一份：{:?}",
        skill_item.used_by
    );
    assert!(
        skill_item
            .used_by
            .iter()
            .any(|used| used.contains("流程「内容运营」› 收集")),
        "流程那一步也算：{:?}",
        skill_item.used_by
    );
    let flow_item = archive
        .manifest
        .items
        .iter()
        .find(|item| item.kind == ItemKind::Flow)
        .unwrap();
    let flow_file: serde_json::Value =
        serde_json::from_slice(&archive.files[&flow_item.file]).unwrap();
    assert!(
        flow_file["graph"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|node| node["skills"] == serde_json::json!(["demo"])),
        "导出的清单能看到步骤配的技能：{flow_file}"
    );

    let previewed = preview(target.path(), &bytes, "内容运营.aios");
    assert!(previewed.rejected.is_none());
    assert_eq!(previewed.items.len(), 3);
    assert_eq!(previewed.missing, 0);

    let imported = import(target.path(), &bytes, "内容运营.aios", &[]);
    assert_eq!(imported.items.len(), 3);
    assert_eq!(imported.missing, 0);
    let read = super::share::read(target.path(), None).unwrap();
    assert_eq!(read.batches.len(), 1);
    let batch = &read.batches[0];
    assert_eq!(batch.items.len(), 3);
    let imported_role = batch.items.iter().find(|item| item.kind == "role").unwrap();
    assert_eq!(
        imported_role.role_status,
        Some(crate::protocol::TeamRoleStatus::Probation),
        "角色先落草稿，不进名册"
    );
    assert_eq!(
        team::RoleStore::open(target.path().join(team::TEAM_DB_FILE))
            .unwrap()
            .list()
            .unwrap()
            .len(),
        0,
        "草稿不在名册"
    );
    let flows = flows::FlowStore::open(target.path().join(flows::FLOWS_DB_FILE))
        .unwrap()
        .list()
        .unwrap();
    assert_eq!(flows.len(), 1);
    assert_eq!(flows[0].name, "内容运营");
    assert_eq!(flows[0].source_kind, flows::FlowSourceKind::Imported);
    assert!(
        skillstore::SkillStore::open(target.path())
            .unwrap()
            .origin("demo")
            .unwrap()
            .is_some(),
        "技能文件到了"
    );

    let (deleted, _) = super::share::delete(target.path(), &imported.batch_id, 4_000).unwrap();
    assert_eq!(deleted.deleted, 3);
    assert!(
        flows::FlowStore::open(target.path().join(flows::FLOWS_DB_FILE))
            .unwrap()
            .list()
            .unwrap()
            .is_empty()
    );
    assert!(
        team::RoleStore::open(target.path().join(team::TEAM_DB_FILE))
            .unwrap()
            .all()
            .unwrap()
            .is_empty()
    );
    assert!(
        skillstore::SkillStore::open(target.path())
            .unwrap()
            .origin("demo")
            .unwrap()
            .is_none()
    );
}

#[test]
fn format_version_mismatch_is_rejected_before_writing() {
    let source = data_dir();
    let target = data_dir();
    let home = data_dir();
    let role_id = seed_role(source.path());
    let skill_id = seed_skill(source.path());
    let flow_id = seed_flow(source.path(), &role_id, &skill_id);
    let (_, bytes) = export(
        source.path(),
        home.path(),
        vec![("flow", &flow_id)],
        "export-bad",
    );
    let mut archive = share::read_archive(&bytes).unwrap();
    archive.manifest.format_version = 0;
    let bad = share::write_archive(&archive.manifest, &archive.files).unwrap_err();
    assert!(matches!(bad, share::ShareError::UnsupportedFormat { .. }));

    // 手写一个坏版本 zip：write_archive 会先 check，所以直接用 zip 写。
    let bad_zip = bad_zip(&archive.manifest);
    let previewed = preview(target.path(), &bad_zip, "老格式.aios");
    assert!(previewed.rejected.is_some());
    assert_eq!(previewed.items.len(), 0);

    let error = super::share::import(
        target.path(),
        None,
        &ShareImportRequest {
            request_id: "bad-import".to_owned(),
            file_name: "老格式.aios".to_owned(),
            data: base64::engine::general_purpose::STANDARD.encode(&bad_zip),
            template: None,
            choices: Vec::new(),
        },
        2_000,
    )
    .unwrap_err();
    assert!(error.to_string().contains("格式版本"));
    assert!(
        fs::read_dir(target.path()).is_err()
            || fs::read_dir(target.path()).unwrap().next().is_none(),
        "什么都没写"
    );
}

fn bad_zip(manifest: &Manifest) -> Vec<u8> {
    use std::io::{Cursor, Write};
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("manifest.json", options).unwrap();
    zip.write_all(serde_json::to_vec(manifest).unwrap().as_slice())
        .unwrap();
    zip.start_file("flows/x.json", options).unwrap();
    zip.write_all(b"{}").unwrap();
    zip.finish().unwrap().into_inner()
}

#[test]
fn same_name_requires_a_choice_and_copy_keeps_both() {
    let source = data_dir();
    let target = data_dir();
    let home = data_dir();
    let role_id = seed_role(source.path());
    let skill_id = seed_skill(source.path());
    let flow_id = seed_flow(source.path(), &role_id, &skill_id);
    let (_, bytes) = export(
        source.path(),
        home.path(),
        vec![("flow", &flow_id)],
        "export-same",
    );

    // 目标先有同名的角色、流程、技能。
    seed_role(target.path());
    seed_skill(target.path());
    let role = team::RoleStore::open(target.path().join(team::TEAM_DB_FILE))
        .unwrap()
        .list()
        .unwrap()
        .remove(0);
    let target_flow = flows::FlowStore::open(target.path().join(flows::FLOWS_DB_FILE))
        .unwrap()
        .create(
            "req-existing",
            flows::NewFlow {
                name: "内容运营".to_owned(),
                source_kind: flows::FlowSourceKind::User,
                source: "你建的".to_owned(),
                graph: flows::starter_graph(),
            },
            1_000,
        )
        .unwrap();

    let previewed = preview(target.path(), &bytes, "内容运营.aios");
    assert!(
        previewed.items.iter().all(|item| item.conflict.is_some()),
        "三项都同名"
    );
    let error = super::share::import(
        target.path(),
        None,
        &ShareImportRequest {
            request_id: "same-import".to_owned(),
            file_name: "内容运营.aios".to_owned(),
            data: base64::engine::general_purpose::STANDARD.encode(&bytes),
            template: None,
            choices: Vec::new(),
        },
        2_000,
    )
    .unwrap_err();
    assert!(error.to_string().contains("同名"));

    let source_items = share::read_archive(&bytes).unwrap().manifest.items;
    let source_role = source_items
        .iter()
        .find(|item| item.kind == ItemKind::Role)
        .unwrap();
    let source_flow = source_items
        .iter()
        .find(|item| item.kind == ItemKind::Flow)
        .unwrap();
    let source_skill = source_items
        .iter()
        .find(|item| item.kind == ItemKind::Skill)
        .unwrap();
    let imported = import(
        target.path(),
        &bytes,
        "内容运营.aios",
        &[
            (&source_role.id, "version"),
            (&source_flow.id, "copy"),
            (&source_skill.id, "copy"),
        ],
    );
    assert_eq!(imported.items.len(), 3);
    let read = super::share::read(target.path(), None).unwrap();
    assert_eq!(read.batches[0].items.len(), 3);
    // 用户自己建的角色升到第 2 版，流程另存一份，技能另存一个新 id。
    let role_after = team::RoleStore::open(target.path().join(team::TEAM_DB_FILE))
        .unwrap()
        .get(&role.id)
        .unwrap()
        .unwrap();
    assert_eq!(role_after.current_version, 2);
    let flows_after = flows::FlowStore::open(target.path().join(flows::FLOWS_DB_FILE))
        .unwrap()
        .list()
        .unwrap();
    assert!(
        flows_after
            .iter()
            .any(|flow| flow.id == target_flow.flow_id)
    );
    assert!(
        flows_after
            .iter()
            .any(|flow| flow.name.contains("内容运营（"))
    );
    assert!(
        skillstore::SkillStore::open(target.path())
            .unwrap()
            .list_origins()
            .unwrap()
            .len()
            >= 2
    );
}

#[test]
fn missing_reference_still_imports_and_is_marked() {
    let source = data_dir();
    let target = data_dir();
    let home = data_dir();
    let flow_store = flows::FlowStore::open(source.path().join(flows::FLOWS_DB_FILE)).unwrap();
    let mut graph = flows::starter_graph();
    let start = graph.nodes[0].clone();
    let end = graph.nodes[1].clone();
    let mut step = start.clone();
    step.id = "orphan".to_owned();
    step.kind = flows::FlowNodeKind::Station;
    step.name = "没人的一步".to_owned();
    step.start = None;
    step.who = vec!["role-gone".to_owned()];
    step.give = "结果".to_owned();
    step.goal.clear();
    step.goal_by = None;
    graph.nodes = vec![start, step, end];
    graph.edges = vec![
        flows::FlowEdge {
            id: "e1".to_owned(),
            source: "start".to_owned(),
            target: "orphan".to_owned(),
            line_id: "s1".to_owned(),
            line_ids: None,
            outcome: None,
        },
        flows::FlowEdge {
            id: "e2".to_owned(),
            source: "orphan".to_owned(),
            target: "end".to_owned(),
            line_id: "s1".to_owned(),
            line_ids: None,
            outcome: None,
        },
    ];
    let receipt = flow_store
        .create(
            "req-orphan",
            flows::NewFlow {
                name: "孤儿流程".to_owned(),
                source_kind: flows::FlowSourceKind::User,
                source: "你建的".to_owned(),
                graph,
            },
            1_000,
        )
        .unwrap();
    let (_, bytes) = export(
        source.path(),
        home.path(),
        vec![("flow", &receipt.flow_id)],
        "export-orphan",
    );
    let previewed = preview(target.path(), &bytes, "孤儿流程.aios");
    assert_eq!(previewed.missing, 1, "缺一个角色");
    assert!(previewed.needs[0].what.contains("role-gone"));
    let imported = import(target.path(), &bytes, "孤儿流程.aios", &[]);
    assert_eq!(imported.missing, 1);
    let flows_after = flows::FlowStore::open(target.path().join(flows::FLOWS_DB_FILE))
        .unwrap()
        .list()
        .unwrap();
    assert_eq!(flows_after.len(), 1);
}

#[test]
fn delete_by_source_leaves_user_created_items_alone() {
    let source = data_dir();
    let target = data_dir();
    let home = data_dir();
    let role_id = seed_role(source.path());
    let skill_id = seed_skill(source.path());
    let flow_id = seed_flow(source.path(), &role_id, &skill_id);
    let (_, bytes) = export(
        source.path(),
        home.path(),
        vec![("flow", &flow_id)],
        "export-del",
    );

    let user_role = seed_role_named(target.path(), "阿青", "req-user-role");
    let user_flow = flows::FlowStore::open(target.path().join(flows::FLOWS_DB_FILE))
        .unwrap()
        .create(
            "req-user",
            flows::NewFlow {
                name: "我自己的流程".to_owned(),
                source_kind: flows::FlowSourceKind::User,
                source: "你建的".to_owned(),
                graph: flows::starter_graph(),
            },
            1_000,
        )
        .unwrap();
    let imported = import(target.path(), &bytes, "内容运营.aios", &[]);
    super::share::delete(target.path(), &imported.batch_id, 3_000).unwrap();
    let flows_after = flows::FlowStore::open(target.path().join(flows::FLOWS_DB_FILE))
        .unwrap()
        .list()
        .unwrap();
    assert_eq!(flows_after.len(), 1);
    assert_eq!(flows_after[0].id, user_flow.flow_id);
    let roles_after = team::RoleStore::open(target.path().join(team::TEAM_DB_FILE))
        .unwrap()
        .all()
        .unwrap();
    assert_eq!(roles_after.len(), 1);
    assert_eq!(roles_after[0].id, user_role);
}

#[test]
fn templates_are_shipped_and_go_through_the_same_preview() {
    let target = data_dir();
    for key in ["content", "writing"] {
        let previewed = super::share::preview(
            target.path(),
            None,
            &ShareImportPreviewRequest {
                file_name: String::new(),
                data: String::new(),
                template: Some(key.to_owned()),
            },
            2_000,
        )
        .unwrap();
        assert!(previewed.template);
        assert!(previewed.rejected.is_none());
        assert!(!previewed.items.is_empty());
        assert!(previewed.items.iter().any(|item| item.kind == "role"));
    }
}
#[test]
fn local_skill_directory_is_registered_and_brought() {
    let source = data_dir();
    let home = data_dir();
    let skill_dir = source.path().join("skills").join("demo-local");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-local\ndescription: 本地技能\n---\n\n# Demo\n",
    )
    .unwrap();
    let role_id = seed_role(source.path());
    let flow_store = flows::FlowStore::open(source.path().join(flows::FLOWS_DB_FILE)).unwrap();
    let mut graph = flows::starter_graph();
    let start = graph.nodes[0].clone();
    let end = graph.nodes[1].clone();
    let mut step = start.clone();
    step.id = "collect".to_owned();
    step.kind = flows::FlowNodeKind::Station;
    step.name = "收集".to_owned();
    step.start = None;
    step.who = vec![role_id];
    step.skills = vec!["demo-local".to_owned()];
    step.give = "条目".to_owned();
    step.goal.clear();
    step.goal_by = None;
    graph.nodes = vec![start, step, end];
    graph.edges = vec![
        flows::FlowEdge {
            id: "e1".to_owned(),
            source: "start".to_owned(),
            target: "collect".to_owned(),
            line_id: "s1".to_owned(),
            line_ids: None,
            outcome: None,
        },
        flows::FlowEdge {
            id: "e2".to_owned(),
            source: "collect".to_owned(),
            target: "end".to_owned(),
            line_id: "s1".to_owned(),
            line_ids: None,
            outcome: None,
        },
    ];
    let receipt = flow_store
        .create(
            "req-local",
            flows::NewFlow {
                name: "本地流程".to_owned(),
                source_kind: flows::FlowSourceKind::User,
                source: "你建的".to_owned(),
                graph,
            },
            1_000,
        )
        .unwrap();
    let (_, bytes) = export(
        source.path(),
        home.path(),
        vec![("flow", &receipt.flow_id)],
        "export-local",
    );
    let archive = share::read_archive(&bytes).unwrap();
    let ids: Vec<_> = archive
        .manifest
        .items
        .iter()
        .map(|item| item.id.as_str())
        .collect();
    assert!(ids.contains(&"demo-local"), "本地技能要带上，实际 {ids:?}");
}
#[test]
fn version_mode_reverts_to_before_on_source_delete() {
    let source = data_dir();
    let target = data_dir();
    let home = data_dir();
    let source_role = seed_role(source.path());
    let skill_id = seed_skill(source.path());
    let source_flow = seed_flow(source.path(), &source_role, &skill_id);
    let (_, bytes) = export(
        source.path(),
        home.path(),
        vec![("flow", &source_flow)],
        "export-version",
    );

    let target_role = seed_role(target.path());
    let target_flow = flows::FlowStore::open(target.path().join(flows::FLOWS_DB_FILE))
        .unwrap()
        .create(
            "req-version-target",
            flows::NewFlow {
                name: "内容运营".to_owned(),
                source_kind: flows::FlowSourceKind::User,
                source: "你建的".to_owned(),
                graph: flows::starter_graph(),
            },
            1_000,
        )
        .unwrap();
    let source_items = share::read_archive(&bytes).unwrap().manifest.items;
    let source_role_item = source_items
        .iter()
        .find(|item| item.kind == ItemKind::Role)
        .unwrap();
    let source_flow_item = source_items
        .iter()
        .find(|item| item.kind == ItemKind::Flow)
        .unwrap();
    let source_skill_item = source_items
        .iter()
        .find(|item| item.kind == ItemKind::Skill)
        .unwrap();
    let imported = import(
        target.path(),
        &bytes,
        "内容运营.aios",
        &[
            (&source_role_item.id, "version"),
            (&source_flow_item.id, "version"),
            (&source_skill_item.id, "copy"),
        ],
    );
    let teams = team::RoleStore::open(target.path().join(team::TEAM_DB_FILE)).unwrap();
    assert_eq!(teams.get(&target_role).unwrap().unwrap().current_version, 2);
    let flows = flows::FlowStore::open(target.path().join(flows::FLOWS_DB_FILE)).unwrap();
    assert_eq!(
        flows
            .get(&target_flow.flow_id)
            .unwrap()
            .unwrap()
            .current_version,
        2
    );

    super::share::delete(target.path(), &imported.batch_id, 3_000).unwrap();
    assert_eq!(
        teams.get(&target_role).unwrap().unwrap().current_version,
        1,
        "删这批退回导入前的版本"
    );
    assert_eq!(
        teams.versions(&target_role).unwrap().len(),
        2,
        "导入的那一版还留着"
    );
    assert_eq!(
        flows
            .get(&target_flow.flow_id)
            .unwrap()
            .unwrap()
            .current_version,
        1,
        "流程也退回导入前的版本"
    );
    assert_eq!(flows.versions(&target_flow.flow_id).unwrap().len(), 2);
}
#[test]
fn template_import_creates_flow_and_a_role_draft() {
    let target = data_dir();
    let imported = super::share::import(
        target.path(),
        None,
        &ShareImportRequest {
            request_id: "template-import".to_owned(),
            file_name: String::new(),
            data: String::new(),
            template: Some("content".to_owned()),
            choices: Vec::new(),
        },
        2_000,
    )
    .unwrap()
    .0;
    assert!(
        imported.items.len() > 2,
        "完整模板带角色和技能，实际 {} 项",
        imported.items.len()
    );
    assert!(imported.items.iter().any(|item| item.kind == "flow"));
    assert!(imported.items.iter().any(|item| item.kind == "role"));
    assert!(imported.items.iter().any(|item| item.kind == "skill"));
    let batch = super::share::read(target.path(), None).unwrap();
    assert_eq!(batch.batches.len(), 1);
    let role = batch.batches[0]
        .items
        .iter()
        .find(|item| item.kind == "role")
        .unwrap();
    assert_eq!(
        role.role_status,
        Some(crate::protocol::TeamRoleStatus::Probation),
        "模板带的角色要用户入职"
    );
    let flows = flows::FlowStore::open(target.path().join(flows::FLOWS_DB_FILE))
        .unwrap()
        .list()
        .unwrap();
    assert_eq!(flows.len(), 1);
    assert_eq!(flows[0].name, "内容运营");
    assert_eq!(flows[0].source_kind, flows::FlowSourceKind::Imported);
    super::share::delete(target.path(), &imported.batch_id, 3_000).unwrap();
    assert!(
        flows::FlowStore::open(target.path().join(flows::FLOWS_DB_FILE))
            .unwrap()
            .list()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn templates_ship_the_prototype_graphs_with_all_roles_and_skills() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let cases = [
        ("content", "内容运营", "content-flow.json"),
        ("writing", "写作与审校", "writing-flow.json"),
    ];
    for (key, title, fixture) in cases {
        let bytes = fs::read(
            manifest_dir
                .join("assets/templates")
                .join(format!("{title}.aios")),
        )
        .expect("模板随产品带");
        let archive = share::read_archive(&bytes).expect("模板是合法的 .aios");
        assert_eq!(archive.manifest.format_version, share::FORMAT_VERSION);
        let item = archive
            .manifest
            .items
            .iter()
            .find(|item| item.kind == ItemKind::Flow)
            .expect("模板里有一张流程");
        assert_eq!(item.name, title);
        let body: serde_json::Value =
            serde_json::from_slice(&archive.files[&item.file]).expect("流程文件是 JSON");
        let shipped = body["graph"].clone();
        let expected: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(manifest_dir.join("../flows/tests/fixtures").join(fixture))
                .expect("原型完整图"),
        )
        .expect("原型完整图是 JSON");
        assert_eq!(shipped, expected, "{key} 模板要和原型完整图一致");
        let graph: flows::FlowGraph = serde_json::from_value(shipped).expect("图能解析");
        assert!(
            flows::checks(&graph).errors.is_empty(),
            "{key} 模板的图要过十三条检查"
        );
        // 图里用到的角色和技能都在清单里，不靠「还没连上」补。
        let role_ids: Vec<&str> = archive
            .manifest
            .items
            .iter()
            .filter(|item| item.kind == ItemKind::Role)
            .map(|item| item.id.as_str())
            .collect();
        let skill_ids: Vec<&str> = archive
            .manifest
            .items
            .iter()
            .filter(|item| item.kind == ItemKind::Skill)
            .map(|item| item.id.as_str())
            .collect();
        for node in &graph.nodes {
            for who in node.who.iter().chain(node.members.iter()) {
                if matches!(who.as_str(), "Kind" | "你" | "程序") {
                    continue;
                }
                assert!(role_ids.contains(&who.as_str()), "{key} 少了角色 {who}");
            }
            for skill in &node.skills {
                if skill == "web" {
                    continue; // 内置技能随 Kind 带，不进包。
                }
                assert!(
                    skill_ids.contains(&skill.as_str()),
                    "{key} 少了技能 {skill}"
                );
            }
        }
    }
}

#[test]
fn reading_sources_on_an_empty_dir_does_not_create_domain_databases() {
    let dir = data_dir();
    let read = super::share::read(dir.path(), None).unwrap();
    assert!(read.batches.is_empty());
    assert!(!read.templates.is_empty());
    assert!(
        !dir.path().join(team::TEAM_DB_FILE).exists(),
        "没导入过不建角色库"
    );
    assert!(
        !dir.path().join(flows::FLOWS_DB_FILE).exists(),
        "没导入过不建流程库"
    );
    assert!(
        !dir.path().join(skillstore::SKILLS_DB_FILE).exists(),
        "没导入过不建技能库"
    );
    assert!(
        dir.path().join(share::SHARE_DB_FILE).exists(),
        "来源库自己可以在"
    );
}

/* ───────────────────────── 卡片动作和页面同一份 ───────────────────────── */

fn action_env<'a>(dir: &'a Path, events: &'a [session::Event]) -> crate::actions::ActionEnv<'a> {
    crate::actions::ActionEnv {
        data_dir: dir,
        identity: None,
        events,
        conversation: Some("conv-share"),
    }
}

#[test]
fn share_actions_are_registered_and_preview_the_same_export() {
    let dir = data_dir();
    let home = data_dir();
    let skill = seed_skill(dir.path());
    let role = seed_role(dir.path());
    let flow = seed_flow(dir.path(), &role, &skill);
    let registry = crate::actions::ActionRegistry::settings(dir.path().to_path_buf(), None);
    for name in ["share_export", "share_import", "share_delete"] {
        let kind = registry
            .get(name)
            .unwrap_or_else(|| panic!("{name} 要登记"));
        assert_eq!(kind.skill(), "aios-flows");
    }

    let action = registry.get("share_export").unwrap();
    let details = action
        .details(&serde_json::json!({
            "requestId": "req-card-export",
            "items": [{"kind": "flow", "id": flow}]
        }))
        .unwrap();
    let facts = action
        .describe(&details, &action_env(dir.path(), &[]))
        .unwrap();
    let file = facts
        .iter()
        .find(|fact| fact.name == "文件")
        .expect("卡上要有文件名");
    assert!(file.value.starts_with("aios-内容运营-"), "{}", file.value);
    assert!(file.value.contains("~/Downloads"));
    let brought = facts
        .iter()
        .find(|fact| fact.name == "带了什么")
        .expect("卡上要有带的东西");
    assert!(brought.value.contains("流程 · 内容运营"));
    assert!(brought.value.contains("角色 · 小禾"));
    assert!(brought.value.contains("技能 · demo"));

    // 页面导出写出的文件名和卡上预览的是同一份（同一个 export_plan）。
    let request = ShareExportRequest {
        request_id: "req-card-export".to_owned(),
        items: vec![SharePick {
            kind: "flow".to_owned(),
            id: flow,
        }],
    };
    let plan = super::share::export_plan(dir.path(), &request, 2_000).unwrap();
    let response = super::share::export(dir.path(), home.path(), &request, 2_000).unwrap();
    assert_eq!(response.file_name, plan.file_name);
    assert_eq!(
        file.value,
        format!("{}（存到 ~/Downloads）", response.file_name)
    );
}

#[test]
fn import_action_previews_the_aios_attachment_from_the_conversation() {
    let source = data_dir();
    let home = data_dir();
    let target = data_dir();
    let skill = seed_skill(source.path());
    let role = seed_role(source.path());
    let flow = seed_flow(source.path(), &role, &skill);
    let (_, bytes) = export(
        source.path(),
        home.path(),
        vec![("flow", flow.as_str())],
        "req-attach",
    );

    let stored = tools::attachments::store(target.path(), "同事的分享.aios", &bytes).unwrap();
    let message = model::UserMessage::with_request_id(
        vec![model::ContentBlock::File {
            attachment_id: stored.id.clone(),
            name: "同事的分享.aios".to_owned(),
            bytes: bytes.len() as u64,
            path: Some(stored.path.display().to_string()),
            mime: Some("application/zip".to_owned()),
        }],
        "req-import-message",
    );
    let events = vec![session::Event::new(
        1,
        1_000,
        session::EventKind::UserMessage {
            turn: 1,
            step: 1,
            message: message.as_message().clone(),
        },
    )];

    let registry = crate::actions::ActionRegistry::settings(target.path().to_path_buf(), None);
    let action = registry.get("share_import").unwrap();
    let details = action
        .details(&serde_json::json!({"requestId": "req-card-import", "mode": "copy"}))
        .unwrap();
    let facts = action
        .describe(&details, &action_env(target.path(), &events))
        .unwrap();
    let file = facts
        .iter()
        .find(|fact| fact.name == "文件")
        .expect("卡上要有文件名");
    assert!(file.value.contains("同事的分享.aios"), "{}", file.value);
    assert!(file.value.contains("格式 1"));
    let brought = facts
        .iter()
        .find(|fact| fact.name == "带了什么")
        .expect("卡上要有带的东西");
    assert!(brought.value.contains("流程 · 内容运营"));
    assert!(brought.value.contains("角色 · 小禾"));
    assert!(brought.value.contains("技能 · demo"));
    assert!(
        facts
            .iter()
            .any(|fact| fact.value.contains("权限没带，自己开"))
    );

    // 页面预览同一份字节，列出的项和卡上一致。
    let page_preview = preview(target.path(), &bytes, "同事的分享.aios");
    for item in &page_preview.items {
        assert!(brought.value.contains(&item.name), "{}", brought.value);
    }

    // 不是 .aios 的附件不会被当成导入文件。
    let other = tools::attachments::store(target.path(), "说明.txt", b"hi").unwrap();
    let other_message = model::UserMessage::with_request_id(
        vec![model::ContentBlock::File {
            attachment_id: other.id,
            name: "说明.txt".to_owned(),
            bytes: 2,
            path: Some(other.path.display().to_string()),
            mime: Some("text/plain".to_owned()),
        }],
        "req-other-message",
    );
    let other_events = vec![session::Event::new(
        1,
        1_001,
        session::EventKind::UserMessage {
            turn: 1,
            step: 1,
            message: other_message.as_message().clone(),
        },
    )];
    let error = action
        .describe(&details, &action_env(target.path(), &other_events))
        .unwrap_err();
    assert!(error.contains(".aios"), "{error}");
}

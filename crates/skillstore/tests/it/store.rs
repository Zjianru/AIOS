use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use skillstore::{
    ChangeAction, ChangeFrom, ChangeInput, JudgedBy, LocalRoot, Place, SkillStore, SkillStoreError,
    UsageTarget, copy_root, origins_root, personal_copies_root, skill_roots, tree,
};

fn write(path: &Path, bytes: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

fn write_skill(root: &Path, id: &str, body: &str) {
    write(
        &root.join(id).join("SKILL.md"),
        &format!("---\nname: {id}\ndescription: {body}\n---\n{body}\n"),
    );
}

/// 和登记口径独立的一份扫描：只看根下的一层，目录要有 SKILL.md，文件要是 .md，跳过点开头。
fn count_skill_entries(root: &Path) -> usize {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                return false;
            };
            if name.starts_with('.') {
                return false;
            }
            let Ok(metadata) = fs::metadata(entry.path()) else {
                return false;
            };
            if metadata.is_dir() {
                entry.path().join("SKILL.md").is_file()
            } else {
                metadata.is_file() && name.ends_with(".md")
            }
        })
        .count()
}

fn open_data() -> (tempfile::TempDir, SkillStore) {
    let data = tempfile::tempdir().unwrap();
    let store = SkillStore::open(data.path()).unwrap();
    (data, store)
}

fn local_root(path: &Path, managed: bool) -> LocalRoot {
    LocalRoot::new(path, managed)
}

#[test]
fn registration_matches_an_independent_scan_and_keeps_content_in_place() {
    let data = tempfile::tempdir().unwrap();
    let data_skills = data.path().join("skills");
    write_skill(&data_skills, "alpha", "Alpha.");
    write_skill(&data_skills, "beta", "Beta.");
    fs::create_dir_all(data_skills.join("not-a-skill")).unwrap();
    write_skill(&data_skills.join(".system"), "hidden", "Hidden.");

    let external = tempfile::tempdir().unwrap();
    write_skill(external.path(), "gamma", "Gamma.");
    write(
        &external.path().join("delta.md"),
        "---\nname: delta\ndescription: Delta.\n---\nDelta.\n",
    );
    symlink("/no/such/skill", external.path().join("broken")).unwrap();

    let expected = count_skill_entries(&data_skills) + count_skill_entries(external.path());
    assert_eq!(expected, 4, "alpha、beta、gamma、delta");

    let store = SkillStore::open(data.path()).unwrap();
    let external_before = tree::tree_hash(&external.path().join("gamma")).unwrap();
    let registration = store
        .register_local_origins(
            &[
                local_root(&data_skills, true),
                local_root(external.path(), false),
            ],
            1_000,
        )
        .unwrap();
    assert_eq!(registration.registered, expected);
    assert_eq!(registration.existing, 0);
    assert_eq!(registration.errors.len(), 1, "断掉的链接读不了，要记一行");
    assert!(
        !data.path().join("skill-records").exists(),
        "登记不复制内容"
    );
    assert_eq!(
        tree::tree_hash(&external.path().join("gamma")).unwrap(),
        external_before,
        "外部内容只读，登记前后不变"
    );

    let origins = store.list_origins().unwrap();
    let ids: Vec<&str> = origins.iter().map(|origin| origin.id.as_str()).collect();
    assert_eq!(ids, vec!["alpha", "beta", "delta", "gamma"]);
    for origin in &origins {
        assert_eq!(origin.version, 1);
        assert_eq!(origin.version_label, "local");
        assert!(origin.note.is_none());
        assert_eq!(origin.source_kind, skillstore::SourceKind::Local);
    }
    assert!(
        origins
            .iter()
            .find(|origin| origin.id == "alpha")
            .unwrap()
            .managed
    );
    assert!(
        !origins
            .iter()
            .find(|origin| origin.id == "gamma")
            .unwrap()
            .managed
    );
    assert_eq!(
        origins
            .iter()
            .find(|origin| origin.id == "delta")
            .unwrap()
            .content_path,
        external.path().join("delta.md")
    );

    let again = store
        .register_local_origins(
            &[
                local_root(&data_skills, true),
                local_root(external.path(), false),
            ],
            2_000,
        )
        .unwrap();
    assert_eq!(again.registered, 0);
    assert_eq!(again.existing, expected);
}

#[test]
fn earlier_root_wins_when_names_collide() {
    let data = tempfile::tempdir().unwrap();
    let managed = data.path().join("skills");
    let external = tempfile::tempdir().unwrap();
    write_skill(&managed, "same", "From data.");
    write_skill(external.path(), "same", "From external.");

    let store = SkillStore::open(data.path()).unwrap();
    let registration = store
        .register_local_origins(
            &[
                local_root(&managed, true),
                local_root(external.path(), false),
            ],
            1_000,
        )
        .unwrap();
    assert_eq!(registration.registered, 1);
    assert_eq!(registration.existing, 1);
    let origin = store.origin("same").unwrap().unwrap();
    assert_eq!(origin.content_path, managed.join("same"));
    assert!(origin.managed);
}

#[test]
fn copy_versions_changes_and_undo() {
    let (data, store) = open_data();
    let managed = data.path().join("skills");
    write_skill(&managed, "foo", "Body v1.");
    write(&managed.join("foo/notes.txt"), "notes");
    write(&managed.join("foo/run.sh"), "#!/bin/sh\n");
    store
        .register_local_origins(&[local_root(&managed, true)], 1_000)
        .unwrap();
    let origin = store.origin("foo").unwrap().unwrap();
    let origin_hash = origin.whole_hash.clone();

    let copy = store.create_copy("foo", Place::Personal, 1_100).unwrap();
    assert_eq!(copy.id, "personal:foo");
    assert_eq!(copy.version, 1);
    assert_eq!(copy.next_version, 2);
    assert_eq!(copy.base_origin_version, 1);
    assert_eq!(
        copy.content_path,
        data.path().join("skill-copies/personal/foo")
    );
    assert_eq!(tree::tree_hash(&copy.content_path).unwrap(), origin_hash);
    assert!(data.path().join("skill-records/origin/foo/1").is_dir());
    assert!(
        data.path()
            .join("skill-records/copy/personal:foo/1")
            .is_dir()
    );

    write(&copy.content_path.join("SKILL.md"), "edited");
    write(&copy.content_path.join("extra.txt"), "extra");
    fs::remove_file(copy.content_path.join("notes.txt")).unwrap();
    let mut permissions = fs::metadata(copy.content_path.join("run.sh"))
        .unwrap()
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(copy.content_path.join("run.sh"), permissions).unwrap();

    let change = store
        .record_change(
            &copy.id,
            ChangeInput {
                what: "改正文，加一页，删旧笔记，脚本可执行".to_owned(),
                why: "用户要求".to_owned(),
                from: ChangeFrom::UserSaid,
                reference: None,
            },
            1_200,
        )
        .unwrap();
    assert_eq!(change.version, 2);
    assert_eq!(change.previous_version, 1);
    let files: Vec<(String, ChangeAction)> = change
        .files
        .iter()
        .map(|file| (file.path.display().to_string(), file.action))
        .collect();
    assert_eq!(
        files,
        vec![
            ("SKILL.md".to_owned(), ChangeAction::Modified),
            ("extra.txt".to_owned(), ChangeAction::Added),
            ("notes.txt".to_owned(), ChangeAction::Deleted),
            ("run.sh".to_owned(), ChangeAction::Permission),
        ]
    );
    let edited = change
        .files
        .iter()
        .find(|file| file.path == Path::new("SKILL.md"))
        .unwrap();
    assert_eq!(
        edited.before.as_ref().unwrap().digest,
        tree::sha256_hex(b"---\nname: foo\ndescription: Body v1.\n---\nBody v1.\n")
    );
    assert_eq!(
        edited.after.as_ref().unwrap().digest,
        tree::sha256_hex(b"edited")
    );
    let deleted = change
        .files
        .iter()
        .find(|file| file.path == Path::new("notes.txt"))
        .unwrap();
    assert!(deleted.after.is_none());
    assert_eq!(deleted.before.as_ref().unwrap().size, 5);

    let stored = store.copy(&copy.id).unwrap().unwrap();
    assert_eq!(stored.version, 2);
    assert_eq!(store.changes(&copy.id).unwrap().len(), 1);
    assert_eq!(
        store.origin("foo").unwrap().unwrap().whole_hash,
        origin_hash
    );

    let reopened = SkillStore::open(data.path()).unwrap();
    assert_eq!(reopened.copy(&copy.id).unwrap().unwrap().version, 2);
    assert_eq!(reopened.changes(&copy.id).unwrap().len(), 1);

    let undo = reopened.undo_last_change(&copy.id, 1_300).unwrap();
    assert_eq!(undo.from_version, 2);
    assert_eq!(undo.to_version, 1);
    assert!(undo.copy_removed);
    assert_eq!(tree::tree_hash(&managed.join("foo")).unwrap(), origin_hash);
    assert!(reopened.copy(&copy.id).unwrap().is_none());
    assert!(!copy.content_path.exists());
    let undo_log = reopened.undo_log(&copy.id).unwrap();
    assert_eq!(undo_log.len(), 1);
    assert_eq!(undo_log[0].change_id, change.id);
    assert_eq!(undo_log[0].what, change.what);
    assert_eq!(
        store.origin("foo").unwrap().unwrap().whole_hash,
        origin_hash
    );
}

#[test]
fn undo_keeps_the_copy_when_older_changes_remain() {
    let (data, store) = open_data();
    let managed = data.path().join("skills");
    write_skill(&managed, "foo", "v1");
    store
        .register_local_origins(&[local_root(&managed, true)], 1_000)
        .unwrap();
    let copy = store.create_copy("foo", Place::Personal, 1_100).unwrap();
    write(&copy.content_path.join("SKILL.md"), "v2");
    store
        .record_change(
            &copy.id,
            ChangeInput {
                what: "第一次改".to_owned(),
                why: "用户要求".to_owned(),
                from: ChangeFrom::UserSaid,
                reference: None,
            },
            1_200,
        )
        .unwrap();
    let v2_snapshot_hash = tree::tree_hash(&copy.content_path).unwrap();
    write(&copy.content_path.join("SKILL.md"), "v3");
    store
        .record_change(
            &copy.id,
            ChangeInput {
                what: "第二次改".to_owned(),
                why: "Kind 问过用户".to_owned(),
                from: ChangeFrom::KindAsked,
                reference: Some("task-1".to_owned()),
            },
            1_300,
        )
        .unwrap();

    let undo = store.undo_last_change(&copy.id, 1_400).unwrap();
    assert!(!undo.copy_removed);
    assert_eq!(undo.to_version, 2);
    assert_eq!(store.copy(&copy.id).unwrap().unwrap().version, 2);
    assert_eq!(store.changes(&copy.id).unwrap().len(), 1);
    assert_eq!(
        tree::tree_hash(&copy.content_path).unwrap(),
        v2_snapshot_hash
    );

    write(&copy.content_path.join("SKILL.md"), "v4");
    let again = store
        .record_change(
            &copy.id,
            ChangeInput {
                what: "撤销后再改".to_owned(),
                why: "用户要求".to_owned(),
                from: ChangeFrom::UserSaid,
                reference: None,
            },
            1_500,
        )
        .unwrap();
    assert_eq!(
        again.version, 4,
        "撤销不回退版本号，免得两段内容共用一个版本"
    );
    assert_eq!(again.previous_version, 2);
    let undo = store.undo_last_change(&copy.id, 1_600).unwrap();
    assert!(!undo.copy_removed);
    assert_eq!(store.copy(&copy.id).unwrap().unwrap().version, 2);

    let last = store.undo_last_change(&copy.id, 1_700).unwrap();
    assert!(last.copy_removed);
    assert!(store.copy(&copy.id).unwrap().is_none());
    assert!(store.changes(&copy.id).unwrap().is_empty());
}

#[test]
fn usage_dedupes_per_attempt_and_counts_returned_once() {
    let (data, store) = open_data();
    let managed = data.path().join("skills");
    write_skill(&managed, "foo", "Body.");
    store
        .register_local_origins(&[local_root(&managed, true)], 1_000)
        .unwrap();
    let origin_target = UsageTarget::origin("foo", 1);

    assert!(
        store
            .record_loaded(&origin_target, "attempt-a", Some("task-a"), 1_100)
            .unwrap()
    );
    assert!(
        !store
            .record_loaded(&origin_target, "attempt-a", Some("task-a"), 1_101)
            .unwrap()
    );
    assert!(
        store
            .record_loaded(&origin_target, "attempt-b", Some("task-b"), 1_102)
            .unwrap()
    );
    let stats = store.usage(&origin_target).unwrap();
    assert_eq!(stats.uses, 2);
    assert_eq!(stats.returned, 0);

    assert_eq!(
        store
            .record_returned("attempt-a", JudgedBy::Gate, 1_200)
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .record_returned("attempt-a", JudgedBy::User, 1_201)
            .unwrap(),
        0
    );
    assert_eq!(
        store
            .record_returned("attempt-b", JudgedBy::User, 1_202)
            .unwrap(),
        1
    );
    let stats = store.usage(&origin_target).unwrap();
    assert_eq!(stats.uses, 2);
    assert_eq!(stats.returned, 2);

    assert!(matches!(
        store.record_loaded(&origin_target, "  ", None, 1_300),
        Err(SkillStoreError::EmptyAttempt)
    ));
    assert!(matches!(
        store.record_loaded(&UsageTarget::origin("foo", 2), "attempt-c", None, 1_301),
        Err(SkillStoreError::OriginVersionNotFound { .. })
    ));

    let copy = store.create_copy("foo", Place::Personal, 1_400).unwrap();
    write(&copy.content_path.join("SKILL.md"), "v2");
    store
        .record_change(
            &copy.id,
            ChangeInput {
                what: "改".to_owned(),
                why: "用户要求".to_owned(),
                from: ChangeFrom::UserSaid,
                reference: None,
            },
            1_500,
        )
        .unwrap();
    let v1 = UsageTarget::copy(copy.id.clone(), 1);
    let v2 = UsageTarget::copy(copy.id.clone(), 2);
    store
        .record_loaded(&v1, "attempt-c", Some("task-c"), 1_600)
        .unwrap();
    store
        .record_loaded(&v2, "attempt-d", Some("task-d"), 1_601)
        .unwrap();
    assert_eq!(store.usage(&v1).unwrap().uses, 1);
    assert_eq!(store.usage(&v2).unwrap().uses, 1);
}

#[test]
fn runtime_roots_follow_place_and_usage_targets_resolve_copies() {
    let (data, store) = open_data();
    let managed = data.path().join("skills");
    write_skill(&managed, "foo", "Origin body.");
    store
        .register_local_origins(&[local_root(&managed, true)], 1_000)
        .unwrap();

    let project = "proj-1".to_owned();
    let project_skills = data.path().join("proj/.agents/skills");
    let configured = PathBuf::from("/configured/skills");
    let project_roots = skill_roots(
        &Place::Project(project.clone()),
        data.path(),
        Some(&project_skills),
        std::slice::from_ref(&configured),
    );
    assert_eq!(
        project_roots,
        vec![
            project_skills.clone(),
            copy_root(data.path(), &Place::Project(project.clone())),
            origins_root(data.path()),
            configured,
        ],
        "项目根在前、项目复制版遮原件、配置根最后"
    );
    assert_eq!(
        skill_roots(&Place::Personal, data.path(), None, &[]),
        vec![personal_copies_root(data.path()), origins_root(data.path())],
        "个人/Kind 只读个人复制版和原件"
    );

    let origin_target = store
        .usage_target_for_path(&managed.join("foo/SKILL.md"))
        .unwrap()
        .unwrap();
    assert_eq!(origin_target, UsageTarget::origin("foo", 1));

    let personal = store.create_copy("foo", Place::Personal, 1_100).unwrap();
    assert_eq!(
        store
            .usage_target_for_path(&personal.content_path.join("SKILL.md"))
            .unwrap(),
        Some(UsageTarget::copy(personal.id.clone(), 1))
    );
    let project_copy = store
        .create_copy("foo", Place::Project(project.clone()), 1_200)
        .unwrap();
    assert_eq!(
        store
            .usage_target_for_path(&project_copy.content_path.join("SKILL.md"))
            .unwrap(),
        Some(UsageTarget::copy(project_copy.id.clone(), 1))
    );
    let external = tempfile::tempdir().unwrap();
    write_skill(external.path(), "bar", "External body.");
    store
        .register_local_origins(&[local_root(external.path(), false)], 1_300)
        .unwrap();
    assert_eq!(
        store
            .usage_target_for_path(&external.path().join("bar/SKILL.md"))
            .unwrap(),
        Some(UsageTarget::origin("bar", 1)),
        "外部只读根登记的原件也记在这一版上"
    );
    assert!(
        store
            .usage_target_for_path(Path::new("/tmp/elsewhere/foo/SKILL.md"))
            .unwrap()
            .is_none(),
        "不认识的根不记用量"
    );
}

#[test]
fn notes_are_an_attribute_of_the_origin_and_survive_reopen() {
    let (data, store) = open_data();
    let managed = data.path().join("skills");
    write_skill(&managed, "foo", "Body.");
    store
        .register_local_origins(&[local_root(&managed, true)], 1_000)
        .unwrap();

    let note = store
        .set_origin_note("foo", Some("  这是 Kind 写的说明。  "), 1_100)
        .unwrap()
        .unwrap();
    assert_eq!(note.text, "这是 Kind 写的说明。");
    assert_eq!(note.written_at, 1_100);
    assert_eq!(
        store.origin("foo").unwrap().unwrap().note.unwrap().text,
        "这是 Kind 写的说明。"
    );

    let reopened = SkillStore::open(data.path()).unwrap();
    assert_eq!(
        reopened
            .origin("foo")
            .unwrap()
            .unwrap()
            .note
            .unwrap()
            .written_at,
        1_100
    );
    assert!(
        reopened
            .set_origin_note("foo", Some("   "), 1_200)
            .unwrap()
            .is_none()
    );
    assert!(reopened.origin("foo").unwrap().unwrap().note.is_none());
    assert!(matches!(
        reopened.set_origin_note("missing", Some("x"), 1_300),
        Err(SkillStoreError::OriginNotFound(_))
    ));
}

#[test]
fn external_origins_can_have_project_copies_but_not_personal_ones() {
    let data = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    write_skill(external.path(), "foo", "Body.");
    let store = SkillStore::open(data.path()).unwrap();
    store
        .register_local_origins(&[local_root(external.path(), false)], 1_000)
        .unwrap();

    assert!(matches!(
        store.create_copy("foo", Place::Personal, 1_100),
        Err(SkillStoreError::ExternalPersonalCopy(_))
    ));
    let copy = store
        .create_copy("foo", Place::Project("project-1".to_owned()), 1_200)
        .unwrap();
    let project_folder = skillstore::project_folder("project-1");
    assert_eq!(
        copy.content_path,
        data.path()
            .join("skill-copies/projects")
            .join(&project_folder)
            .join("foo")
    );
    assert_eq!(copy.base_origin_version, 1);
    assert_eq!(
        tree::tree_hash(&copy.content_path).unwrap(),
        tree::tree_hash(&external.path().join("foo")).unwrap()
    );
    assert!(matches!(
        store.create_copy("foo", Place::Project(String::new()), 1_300),
        Err(SkillStoreError::InvalidPlace)
    ));
}

#[test]
fn a_symlinked_skill_directory_is_followed_at_its_root_for_a_copy() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    write_skill(source.path(), "real", "Body.");
    let external = tempfile::tempdir().unwrap();
    symlink(source.path().join("real"), external.path().join("linked")).unwrap();
    let store = SkillStore::open(data.path()).unwrap();
    store
        .register_local_origins(&[local_root(external.path(), false)], 1_000)
        .unwrap();
    let origin = store.origin("linked").unwrap().unwrap();
    assert!(!origin.managed);
    let copy = store
        .create_copy("linked", Place::Project("p".to_owned()), 1_100)
        .unwrap();
    assert_eq!(
        tree::tree_hash(&origin.content_path).unwrap(),
        tree::tree_hash(&copy.content_path).unwrap()
    );
    assert!(
        !fs::symlink_metadata(&copy.content_path)
            .unwrap()
            .file_type()
            .is_symlink(),
        "复制版落成真文件夹，不跟着留一条链接"
    );
}

#[test]
fn invalid_entries_are_reported_not_silently_skipped() {
    let data = tempfile::tempdir().unwrap();
    let managed = data.path().join("skills");
    write_skill(&managed, "Bad_Name", "Bad.");
    write(&managed.join("notes.txt"), "not a skill");
    write_skill(&managed, "good", "Good.");
    let store = SkillStore::open(data.path()).unwrap();
    let registration = store
        .register_local_origins(&[local_root(&managed, true)], 1_000)
        .unwrap();
    assert_eq!(registration.registered, 1);
    assert_eq!(registration.errors.len(), 1);
    assert_eq!(store.list_origins().unwrap().len(), 1);
}

#[test]
fn a_newer_schema_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let database = data.path().join("skills.sqlite");
    {
        let connection = rusqlite::Connection::open(&database).unwrap();
        connection
            .pragma_update(None, "user_version", 99_i64)
            .unwrap();
    }
    assert!(matches!(
        SkillStore::open(data.path()),
        Err(SkillStoreError::SchemaTooNew { found: 99, .. })
    ));
}

#[test]
fn project_folder_is_stable_and_short() {
    let first = skillstore::project_folder("project-1");
    let second = skillstore::project_folder("project-1");
    let other = skillstore::project_folder("project-2");
    assert_eq!(first, second);
    assert_ne!(first, other);
    assert_eq!(first.len(), 14, "p- 加 12 位十六进制");
    assert!(first.starts_with("p-"));
}

#[test]
fn blank_change_fields_are_refused() {
    let (data, store) = open_data();
    let managed = data.path().join("skills");
    write_skill(&managed, "foo", "Body.");
    store
        .register_local_origins(&[local_root(&managed, true)], 1_000)
        .unwrap();
    let copy = store.create_copy("foo", Place::Personal, 1_100).unwrap();
    write(&copy.content_path.join("SKILL.md"), "changed");
    assert!(matches!(
        store.record_change(
            &copy.id,
            ChangeInput {
                what: " ".to_owned(),
                why: "理由".to_owned(),
                from: ChangeFrom::UserSaid,
                reference: None,
            },
            1_200
        ),
        Err(SkillStoreError::InvalidChange(_))
    ));
    assert!(matches!(
        store.record_change(
            &copy.id,
            ChangeInput {
                what: "改".to_owned(),
                why: "理由".to_owned(),
                from: ChangeFrom::KindAsked,
                reference: None,
            },
            1_200
        ),
        Err(SkillStoreError::InvalidChange(_))
    ));
    assert!(store.changes(&copy.id).unwrap().is_empty());
    let unchanged = store.record_change(
        &copy.id,
        ChangeInput {
            what: "改".to_owned(),
            why: "理由".to_owned(),
            from: ChangeFrom::KindAsked,
            reference: Some("task-1".to_owned()),
        },
        1_200,
    );
    assert!(unchanged.is_ok(), "填齐后同一份改动可以记");
}

#[test]
fn copy_ids_are_unique_per_place_and_origin() {
    let (data, store) = open_data();
    let managed = data.path().join("skills");
    write_skill(&managed, "foo", "Body.");
    store
        .register_local_origins(&[local_root(&managed, true)], 1_000)
        .unwrap();
    let personal = store.create_copy("foo", Place::Personal, 1_100).unwrap();
    assert!(matches!(
        store.create_copy("foo", Place::Personal, 1_200),
        Err(SkillStoreError::CopyExists { .. })
    ));
    let project = store
        .create_copy("foo", Place::Project("p".to_owned()), 1_200)
        .unwrap();
    assert_ne!(personal.id, project.id);
    assert_eq!(store.list_copies("foo").unwrap().len(), 2);
}

#[test]
fn a_copy_of_a_single_file_origin_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    write(
        &external.path().join("flat.md"),
        "---\nname: flat\ndescription: Flat.\n---\nBody.\n",
    );
    let store = SkillStore::open(data.path()).unwrap();
    store
        .register_local_origins(&[local_root(external.path(), true)], 1_000)
        .unwrap();
    assert!(matches!(
        store.create_copy("flat", Place::Personal, 1_100),
        Err(SkillStoreError::NotDirectory(_))
    ));
    assert_eq!(
        store.origin("flat").unwrap().unwrap().content_path,
        external.path().join("flat.md")
    );
}

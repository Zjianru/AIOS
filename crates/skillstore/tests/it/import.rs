use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use skillstore::{
    ImportChoice, ImportDraft, ImportEntryKind, ImportSelection, SkillStore, SkillStoreError,
    SourceKind, SourceSpec, tree,
};

fn write(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

fn local_source() -> SourceSpec {
    SourceSpec {
        kind: SourceKind::Local,
        repo: None,
        path: None,
        git_ref: None,
        commit: None,
        license: None,
    }
}

fn draft(name: &str, when: &str) -> ImportDraft {
    ImportDraft {
        name: Some(name.to_owned()),
        when_text: Some(when.to_owned()),
        json: "{\"acts\":[],\"notes\":[],\"refs\":[]}".to_owned(),
    }
}

fn select(skill_id: i64, choice: ImportChoice, final_name: Option<&str>) -> ImportSelection {
    ImportSelection {
        skill_id,
        choice,
        final_name: final_name.map(str::to_owned),
    }
}

fn open_data() -> (tempfile::TempDir, SkillStore) {
    let data = tempfile::tempdir().unwrap();
    let store = SkillStore::open(data.path()).unwrap();
    (data, store)
}

#[test]
fn a_skill_folder_is_one_candidate_and_previews_files() {
    let package = tempfile::tempdir().unwrap();
    write(
        &package.path().join("foo/SKILL.md"),
        b"---\nname: foo\n---\nBody.\n",
    );
    write(&package.path().join("foo/run.sh"), b"#!/bin/sh\n");
    let mut permissions = fs::metadata(package.path().join("foo/run.sh"))
        .unwrap()
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(package.path().join("foo/run.sh"), permissions).unwrap();
    write(&package.path().join("foo/sub/a.txt"), b"a");

    let (_data, store) = open_data();
    let preview = store
        .start_import(local_source(), package.path(), 1_000)
        .unwrap();
    assert_eq!(preview.skills.len(), 1);
    let skill = &preview.skills[0];
    assert_eq!(skill.kind, ImportEntryKind::SkillMd);
    assert_eq!(skill.scope_path, PathBuf::from("foo"));
    assert_eq!(skill.entry_file, PathBuf::from("SKILL.md"));
    assert_eq!(skill.suggested_name.as_deref(), Some("foo"));
    let paths: Vec<String> = skill
        .files
        .iter()
        .map(|file| file.path.display().to_string())
        .collect();
    assert_eq!(paths, vec!["SKILL.md", "run.sh", "sub/a.txt"]);
    assert_eq!(skill.total_bytes, 24 + 10 + 1);
    assert!(skill.files.iter().all(|file| file.previewable));
    assert!(skill.files.iter().any(|file| file.executable));
    assert!(preview.package_path.is_dir());
    assert_eq!(
        tree::tree_hash(&preview.package_path.join("foo")).unwrap(),
        tree::tree_hash(&package.path().join("foo")).unwrap()
    );

    let file = store
        .import_file_preview(preview.id, skill.id, Path::new("SKILL.md"))
        .unwrap();
    assert_eq!(file.text.as_deref(), Some("---\nname: foo\n---\nBody.\n"));
    assert!(file.previewable);
}

fn sample(shape: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/skill-samples")
        .join(shape)
}

#[test]
fn the_real_samples_are_recognized_by_shape() {
    let (_data, store) = open_data();
    let cases = [
        ("single-file", ImportEntryKind::SkillMd, 1),
        ("script-heavy", ImportEntryKind::SkillMd, 1),
        ("binary", ImportEntryKind::SkillMd, 1),
        ("missing-ref", ImportEntryKind::SkillMd, 1),
        ("no-frontmatter", ImportEntryKind::SkillMd, 1),
        ("oversized-or-nonutf8", ImportEntryKind::SkillMd, 1),
        ("readme-only", ImportEntryKind::Readme, 1),
        ("prompt-md", ImportEntryKind::Markdown, 1),
        ("cursor-mdc", ImportEntryKind::Markdown, 1),
        ("multi-skill", ImportEntryKind::SkillMd, 2),
        ("status-report", ImportEntryKind::SkillMd, 1),
        ("wechat-layout", ImportEntryKind::SkillMd, 1),
    ];
    for (shape, kind, count) in cases {
        let preview = store
            .start_import(local_source(), &sample(shape), 1_000)
            .unwrap_or_else(|error| panic!("{shape} 识别失败: {error}"));
        assert_eq!(preview.skills.len(), count, "{shape} 的技能数");
        assert_eq!(preview.skills[0].kind, kind, "{shape} 的入口形状");
        assert!(!preview.skills[0].files.is_empty(), "{shape} 有文件");
    }
}

#[test]
fn a_no_frontmatter_sample_installs_with_the_kind_draft() {
    let (_data, store) = open_data();
    let content = sample("no-frontmatter");
    let preview = store.start_import(local_source(), &content, 1_000).unwrap();
    let skill = preview.skills[0].clone();
    assert!(
        skill.suggested_name.is_none(),
        "没有 frontmatter，也没有目录名可补"
    );
    store
        .save_import_draft(
            preview.id,
            skill.id,
            draft("claude-api", "问 Claude API 的时候"),
            1_100,
        )
        .unwrap();
    store
        .install_import(
            preview.id,
            &[select(skill.id, ImportChoice::New, Some("claude-api"))],
            1_200,
        )
        .unwrap();
    let origin = store.origin("claude-api").unwrap().unwrap();
    assert_eq!(origin.entry_file.as_deref(), Some("SKILL.md"));
    assert_eq!(origin.when_text.as_deref(), Some("问 Claude API 的时候"));
    assert_eq!(
        tree::tree_hash(&origin.content_path).unwrap(),
        tree::tree_hash(&content).unwrap(),
        "装前后整夹 hash 不变"
    );
}

#[test]
fn a_multi_skill_sample_installs_only_the_checked_entry() {
    let (_data, store) = open_data();
    let preview = store
        .start_import(local_source(), &sample("multi-skill"), 1_000)
        .unwrap();
    assert_eq!(preview.skills.len(), 2);
    let first = preview.skills[0].clone();
    let second = preview.skills[1].clone();
    store
        .save_import_draft(
            preview.id,
            first.id,
            draft("brainstorming", "开始做新东西之前"),
            1_100,
        )
        .unwrap();
    store
        .install_import(
            preview.id,
            &[select(first.id, ImportChoice::New, Some("brainstorming"))],
            1_200,
        )
        .unwrap();
    assert!(store.origin("brainstorming").unwrap().is_some());
    let second_name = second.suggested_name.clone().unwrap();
    assert!(
        store.origin(&second_name).unwrap().is_none(),
        "没勾的 {second_name} 不该装"
    );
}

#[test]
fn readme_and_the_only_markdown_are_nonstandard_entries() {
    let package = tempfile::tempdir().unwrap();
    write(&package.path().join("README.md"), b"readme body");
    write(&package.path().join("notes.txt"), b"x");
    let (_data, store) = open_data();
    let preview = store
        .start_import(local_source(), package.path(), 1_000)
        .unwrap();
    assert_eq!(preview.skills.len(), 1);
    assert_eq!(preview.skills[0].kind, ImportEntryKind::Readme);
    assert_eq!(preview.skills[0].entry_file, PathBuf::from("README.md"));
    assert_eq!(preview.skills[0].scope_path, PathBuf::new());
    let skill = preview.skills[0].clone();
    store
        .save_import_draft(preview.id, skill.id, draft("readme-skill", "读说明"), 1_100)
        .unwrap();
    store
        .install_import(
            preview.id,
            &[select(skill.id, ImportChoice::New, None)],
            1_200,
        )
        .unwrap();
    let origin = store.origin("readme-skill").unwrap().unwrap();
    assert_eq!(origin.whole_hash, tree::tree_hash(package.path()).unwrap());
    assert_eq!(origin.entry_file.as_deref(), Some("README.md"));

    let markdown = tempfile::tempdir().unwrap();
    write(&markdown.path().join("prompt.mdc"), b"prompt");
    let second = store
        .start_import(local_source(), markdown.path(), 1_001)
        .unwrap();
    assert_eq!(second.skills[0].kind, ImportEntryKind::Markdown);
    assert_eq!(second.skills[0].entry_file, PathBuf::from("prompt.mdc"));
    assert_eq!(second.skills[0].suggested_name.as_deref(), Some("prompt"));
}

#[test]
fn multiple_skill_folders_are_listed_separately() {
    let package = tempfile::tempdir().unwrap();
    write(&package.path().join("skills/a/SKILL.md"), b"a");
    write(&package.path().join("skills/b/SKILL.md"), b"b");
    let (_data, store) = open_data();
    let preview = store
        .start_import(local_source(), package.path(), 1_000)
        .unwrap();
    let mut names: Vec<&str> = preview
        .skills
        .iter()
        .map(|skill| skill.suggested_name.as_deref().unwrap_or(""))
        .collect();
    names.sort();
    assert_eq!(names, vec!["a", "b"]);
    assert_eq!(preview.skills.len(), 2);
    let a = preview
        .skills
        .iter()
        .find(|skill| skill.suggested_name.as_deref() == Some("a"))
        .unwrap();
    let b = preview
        .skills
        .iter()
        .find(|skill| skill.suggested_name.as_deref() == Some("b"))
        .unwrap();
    store
        .save_import_draft(preview.id, a.id, draft("skill-a", "用 a"), 1_100)
        .unwrap();
    store
        .save_import_draft(preview.id, b.id, draft("skill-b", "用 b"), 1_100)
        .unwrap();
    store
        .install_import(preview.id, &[select(a.id, ImportChoice::New, None)], 1_200)
        .unwrap();
    assert!(store.origin("skill-a").unwrap().is_some());
    assert!(store.origin("skill-b").unwrap().is_none(), "没勾的不装");
    assert!(store.import_preview(preview.id).unwrap().unwrap().installed);
}

#[test]
fn no_entry_is_an_error() {
    let package = tempfile::tempdir().unwrap();
    write(&package.path().join("notes.txt"), b"x");
    let (_data, store) = open_data();
    assert!(matches!(
        store.start_import(local_source(), package.path(), 1_000),
        Err(SkillStoreError::NoSkillEntry(_))
    ));
}

#[test]
fn binary_and_large_files_are_not_previewable() {
    let package = tempfile::tempdir().unwrap();
    write(&package.path().join("SKILL.md"), b"body");
    write(&package.path().join("font.ttf"), &[0xff, 0x00, 0x01]);
    write(
        &package.path().join("big.txt"),
        &vec![b'a'; skillstore::MAX_IMPORT_PREVIEW + 1],
    );
    let (_data, store) = open_data();
    let preview = store
        .start_import(local_source(), package.path(), 1_000)
        .unwrap();
    let skill = &preview.skills[0];
    let font = skill
        .files
        .iter()
        .find(|file| file.path == Path::new("font.ttf"))
        .unwrap();
    assert!(font.binary);
    assert!(!font.previewable);
    let big = skill
        .files
        .iter()
        .find(|file| file.path == Path::new("big.txt"))
        .unwrap();
    assert!(!big.previewable);
    let read = store
        .import_file_preview(preview.id, skill.id, Path::new("font.ttf"))
        .unwrap();
    assert!(read.text.is_none());
    let read = store
        .import_file_preview(preview.id, skill.id, Path::new("big.txt"))
        .unwrap();
    assert!(read.text.is_none());
}

#[test]
fn install_new_keeps_the_source_bytes_and_hash() {
    let package = tempfile::tempdir().unwrap();
    write(&package.path().join("foo/SKILL.md"), b"body");
    write(&package.path().join("foo/run.sh"), b"#!/bin/sh\n");
    let (_data, store) = open_data();
    let preview = store
        .start_import(local_source(), package.path(), 1_000)
        .unwrap();
    let skill = preview.skills[0].clone();
    store
        .save_import_draft(preview.id, skill.id, draft("demo", "用来演示"), 1_100)
        .unwrap();
    let installed = store
        .install_import(
            preview.id,
            &[select(skill.id, ImportChoice::New, None)],
            1_200,
        )
        .unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].origin_id, "demo");
    assert_eq!(installed[0].version, 1);
    assert!(installed[0].copy_id.is_none());
    let origin = store.origin("demo").unwrap().unwrap();
    assert_eq!(origin.content_path, store.data_dir().join("skills/demo"));
    assert_eq!(
        origin.whole_hash,
        tree::tree_hash(&package.path().join("foo")).unwrap()
    );
    assert_eq!(
        fs::read(origin.content_path.join("SKILL.md")).unwrap(),
        b"body"
    );
    assert_eq!(origin.entry_file.as_deref(), Some("SKILL.md"));
    assert_eq!(origin.source_kind, SourceKind::Local);
    assert!(store.import_preview(preview.id).unwrap().unwrap().installed);
}

#[test]
fn missing_when_cannot_be_installed() {
    let package = tempfile::tempdir().unwrap();
    write(&package.path().join("foo/SKILL.md"), b"body");
    let (_data, store) = open_data();
    let preview = store
        .start_import(local_source(), package.path(), 1_000)
        .unwrap();
    let skill = &preview.skills[0];
    store
        .save_import_draft(
            preview.id,
            skill.id,
            ImportDraft {
                name: Some("demo".to_owned()),
                when_text: None,
                json: "{}".to_owned(),
            },
            1_100,
        )
        .unwrap();
    assert!(matches!(
        store.install_import(
            preview.id,
            &[select(skill.id, ImportChoice::New, None)],
            1_200
        ),
        Err(SkillStoreError::ImportDraftIncomplete(_, _))
    ));
    assert!(store.origin("demo").unwrap().is_none());
}

#[test]
fn same_name_can_save_as_or_become_a_pending_new_version() {
    let package = tempfile::tempdir().unwrap();
    write(&package.path().join("one/SKILL.md"), b"one");
    let (_data, store) = open_data();
    let first = store
        .start_import(local_source(), package.path(), 1_000)
        .unwrap();
    store
        .save_import_draft(first.id, first.skills[0].id, draft("demo", "演示"), 1_100)
        .unwrap();
    store
        .install_import(
            first.id,
            &[select(first.skills[0].id, ImportChoice::New, None)],
            1_200,
        )
        .unwrap();

    let second_package = tempfile::tempdir().unwrap();
    write(&second_package.path().join("two/SKILL.md"), b"two");
    let second = store
        .start_import(local_source(), second_package.path(), 1_300)
        .unwrap();
    store
        .save_import_draft(second.id, second.skills[0].id, draft("demo", "演示"), 1_400)
        .unwrap();
    assert!(matches!(
        store.install_import(
            second.id,
            &[select(second.skills[0].id, ImportChoice::New, None)],
            1_500
        ),
        Err(SkillStoreError::ImportNameTaken(_))
    ));

    let installed = store
        .install_import(
            second.id,
            &[select(
                second.skills[0].id,
                ImportChoice::SaveAs,
                Some("demo-copy"),
            )],
            1_600,
        )
        .unwrap();
    assert_eq!(installed[0].origin_id, "demo-copy");
    assert_eq!(installed[0].copy_id.as_deref(), Some("personal:demo-copy"));
    let copy = store.copy("personal:demo-copy").unwrap().unwrap();
    assert_eq!(
        tree::tree_hash(&copy.content_path).unwrap(),
        tree::tree_hash(&second_package.path().join("two")).unwrap()
    );

    let third_package = tempfile::tempdir().unwrap();
    write(&third_package.path().join("three/SKILL.md"), b"three");
    let third = store
        .start_import(local_source(), third_package.path(), 1_700)
        .unwrap();
    store
        .save_import_draft(third.id, third.skills[0].id, draft("demo", "演示"), 1_800)
        .unwrap();
    let installed = store
        .install_import(
            third.id,
            &[select(third.skills[0].id, ImportChoice::NewVersion, None)],
            1_900,
        )
        .unwrap();
    assert!(installed[0].pending_upstream_id.is_some());
    assert_eq!(store.origin("demo").unwrap().unwrap().version, 1);
    assert_eq!(
        store.pending_upstream("demo").unwrap().unwrap().to_version,
        2
    );
}

#[test]
fn a_v2_database_gains_the_entry_file_column() {
    let data = tempfile::tempdir().unwrap();
    {
        let connection = rusqlite::Connection::open(data.path().join("skills.sqlite")).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE skill_origin (\
                 id TEXT PRIMARY KEY, content_path TEXT NOT NULL, source_kind TEXT NOT NULL, \
                 version INTEGER NOT NULL, version_label TEXT NOT NULL, whole_hash TEXT NOT NULL, \
                 managed INTEGER NOT NULL, note_text TEXT, note_written_at INTEGER, \
                 registered_at INTEGER NOT NULL);\
                 INSERT INTO skill_origin VALUES ('old', '/tmp/old', 'local', 1, 'local', 'hash', 1, NULL, NULL, 1);\
                 PRAGMA user_version = 2;",
            )
            .unwrap();
    }
    let store = SkillStore::open(data.path()).unwrap();
    let origin = store.origin("old").unwrap().unwrap();
    assert!(origin.entry_file.is_none());
    let package = tempfile::tempdir().unwrap();
    write(&package.path().join("foo/SKILL.md"), b"body");
    // 新表也能用。
    store
        .start_import(local_source(), package.path(), 2_000)
        .unwrap();
}

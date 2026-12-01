use std::fs;
use std::path::PathBuf;

use skillstore::{
    ChangeFrom, LocalRoot, MergeContent, MergeFile, MergePlan, MergeWrite, Place, SkillStore,
    SkillStoreError, tree,
};

fn write(path: &std::path::Path, bytes: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

fn setup() -> (tempfile::TempDir, SkillStore, skillstore::Copy) {
    let data = tempfile::tempdir().unwrap();
    let skills = data.path().join("skills");
    write(&skills.join("foo/SKILL.md"), "a\nb\nc\n");
    let store = SkillStore::open(data.path()).unwrap();
    store
        .register_local_origins(&[LocalRoot::new(skills, true)], 1_000)
        .unwrap();
    let copy = store.create_copy("foo", Place::Personal, 1_100).unwrap();
    (data, store, copy)
}

#[test]
fn apply_merge_writes_a_new_copy_version_and_moves_the_base() {
    let (data, store, copy) = setup();
    let base = data.path().join("skill-records/origin/foo/1");
    assert!(base.is_dir());
    let theirs = tempfile::tempdir().unwrap();
    write(&theirs.path().join("SKILL.md"), "a\nb\nD\n");
    let plan = MergePlan::merge(&base, &copy.content_path, theirs.path()).unwrap();
    assert!(plan.conflicts.is_empty());

    let change = store
        .apply_merge(MergeWrite {
            copy_id: &copy.id,
            plan: &plan,
            what: "按新版合并了一处",
            why: "用户确认更新",
            reference: "card-1",
            base_origin_version: 2,
            at: 2_000,
        })
        .unwrap();
    assert_eq!(change.version, 2);
    assert_eq!(change.from, ChangeFrom::KindAsked);
    assert_eq!(change.reference.as_deref(), Some("card-1"));
    assert_eq!(change.files.len(), 1);
    assert_eq!(change.files[0].path, PathBuf::from("SKILL.md"));
    let stored = store.copy(&copy.id).unwrap().unwrap();
    assert_eq!(stored.version, 2);
    assert_eq!(stored.base_origin_version, 2);
    assert_eq!(
        fs::read_to_string(copy.content_path.join("SKILL.md")).unwrap(),
        "a\nb\nD\n"
    );
    assert_eq!(store.origin("foo").unwrap().unwrap().version, 1, "原件不换");
    assert!(
        data.path()
            .join("skill-records/copy/personal:foo/2")
            .is_dir()
    );
}

#[test]
fn unresolved_or_marked_plans_do_not_touch_the_copy() {
    let (_data, store, copy) = setup();
    let before = tree::tree_hash(&copy.content_path).unwrap();

    let base = tempfile::tempdir().unwrap();
    write(&base.path().join("SKILL.md"), "a\n");
    let ours = tempfile::tempdir().unwrap();
    write(&ours.path().join("SKILL.md"), "b\n");
    let theirs = tempfile::tempdir().unwrap();
    write(&theirs.path().join("SKILL.md"), "c\n");
    let conflicted = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    assert!(!conflicted.conflicts.is_empty());
    assert!(matches!(
        store.apply_merge(MergeWrite {
            copy_id: &copy.id,
            plan: &conflicted,
            what: "x",
            why: "y",
            reference: "card",
            base_origin_version: 2,
            at: 2_000,
        }),
        Err(SkillStoreError::UnresolvedMerge(_))
    ));

    let marked = MergePlan {
        files: vec![MergeFile {
            path: PathBuf::from("SKILL.md"),
            content: MergeContent::File(b"<<<<<<< ours\nb\n>>>>>>> theirs\n".to_vec()),
            mode: 0o644,
        }],
        conflicts: Vec::new(),
    };
    assert!(matches!(
        store.apply_merge(MergeWrite {
            copy_id: &copy.id,
            plan: &marked,
            what: "x",
            why: "y",
            reference: "card",
            base_origin_version: 2,
            at: 2_100,
        }),
        Err(SkillStoreError::ConflictMarkersLeft(_))
    ));
    assert_eq!(tree::tree_hash(&copy.content_path).unwrap(), before);
    assert_eq!(store.copy(&copy.id).unwrap().unwrap().version, 1);
}

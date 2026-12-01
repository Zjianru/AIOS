use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use super::*;

fn write_tree(files: &[(&str, &[u8], u32)]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for (path, bytes, mode) in files {
        let target = root.path().join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&target, bytes).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(*mode)).unwrap();
    }
    root
}

fn file<'a>(plan: &'a MergePlan, path: &str) -> &'a MergeFile {
    plan.files
        .iter()
        .find(|file| file.path == Path::new(path))
        .unwrap()
}

fn content(plan: &MergePlan, path: &str) -> Vec<u8> {
    match &file(plan, path).content {
        MergeContent::File(bytes) => bytes.clone(),
        MergeContent::Symlink(_) => panic!("期望普通文件"),
        MergeContent::Absent => panic!("期望普通文件"),
    }
}

#[test]
fn different_line_changes_merge_without_conflict() {
    let base = write_tree(&[("SKILL.md", b"a\nb\nc\nd\ne\n", 0o644)]);
    let ours = write_tree(&[("SKILL.md", b"a\nB\nc\nd\ne\n", 0o644)]);
    let theirs = write_tree(&[("SKILL.md", b"a\nb\nc\nD\ne\n", 0o644)]);
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    assert!(plan.conflicts.is_empty());
    assert_eq!(content(&plan, "SKILL.md"), b"a\nB\nc\nD\ne\n");
    plan.validate().unwrap();
}

#[test]
fn same_change_on_both_sides_is_not_a_conflict() {
    let base = write_tree(&[("SKILL.md", b"a\nb\n", 0o644)]);
    let ours = write_tree(&[("SKILL.md", b"a\nX\n", 0o644)]);
    let theirs = write_tree(&[("SKILL.md", b"a\nX\n", 0o644)]);
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    assert!(plan.conflicts.is_empty());
    assert_eq!(content(&plan, "SKILL.md"), b"a\nX\n");
}

#[test]
fn same_line_change_is_a_conflict_and_resolution_rebuilds_the_file() {
    let base = write_tree(&[("SKILL.md", b"a\n", 0o644)]);
    let ours = write_tree(&[("SKILL.md", b"b\n", 0o644)]);
    let theirs = write_tree(&[("SKILL.md", b"c\n", 0o644)]);
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(plan.conflicts[0].reason, MergeConflictReason::Content);
    assert_eq!(plan.conflicts[0].hunks.len(), 1);
    assert_eq!(plan.conflicts[0].hunks[0].base, "a\n");
    assert_eq!(plan.conflicts[0].hunks[0].ours, "b\n");
    assert_eq!(plan.conflicts[0].hunks[0].theirs, "c\n");

    let resolved = plan
        .resolve(&[MergeResolution {
            path: PathBuf::from("SKILL.md"),
            content: MergeContent::File(b"resolved\n".to_vec()),
            mode: 0o644,
        }])
        .unwrap();
    assert!(resolved.conflicts.is_empty());
    assert_eq!(content(&resolved, "SKILL.md"), b"resolved\n");
    assert!(!has_conflict_marker(&content(&resolved, "SKILL.md")));
}

#[test]
fn delete_modify_is_a_conflict_in_both_directions() {
    let base = write_tree(&[("SKILL.md", b"a\n", 0o644)]);
    let ours = write_tree(&[]);
    let theirs = write_tree(&[("SKILL.md", b"b\n", 0o644)]);
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(plan.conflicts[0].reason, MergeConflictReason::DeletedByUs);

    let plan = MergePlan::merge(base.path(), theirs.path(), ours.path()).unwrap();
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(
        plan.conflicts[0].reason,
        MergeConflictReason::DeletedByTheirs
    );
}

#[test]
fn one_sided_delete_is_clean() {
    let base = write_tree(&[("SKILL.md", b"a\n", 0o644)]);
    let ours = write_tree(&[]);
    let theirs = write_tree(&[("SKILL.md", b"a\n", 0o644)]);
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    assert!(plan.conflicts.is_empty());
    assert!(plan.files.is_empty(), "上游没改，我方删了就是删了");

    let plan = MergePlan::merge(base.path(), theirs.path(), ours.path()).unwrap();
    assert!(plan.conflicts.is_empty());
    assert!(plan.files.is_empty());
}

#[test]
fn both_added_different_content_is_a_conflict() {
    let base = write_tree(&[]);
    let ours = write_tree(&[("new.txt", b"one", 0o644)]);
    let theirs = write_tree(&[("new.txt", b"two", 0o644)]);
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(plan.conflicts[0].reason, MergeConflictReason::BothAdded);
}

#[test]
fn binary_and_oversize_are_conflicts() {
    let base = write_tree(&[("SKILL.md", &[0xff, 0x00, 0x01], 0o644)]);
    let ours = write_tree(&[("SKILL.md", &[0xfe, 0x00, 0x01], 0o644)]);
    let theirs = write_tree(&[("SKILL.md", &[0xfd, 0x00, 0x01], 0o644)]);
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    assert_eq!(plan.conflicts[0].reason, MergeConflictReason::Binary);

    let big = vec![b'a'; MAX_MERGE_BYTES + 1];
    let base = write_tree(&[("SKILL.md", &big, 0o644)]);
    let ours = write_tree(&[("SKILL.md", &[b'b'; 16], 0o644)]);
    let theirs = write_tree(&[("SKILL.md", &[b'c'; 16], 0o644)]);
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    assert_eq!(plan.conflicts[0].reason, MergeConflictReason::Oversize);
}

#[test]
fn permission_changes_merge_when_one_side_changed_them() {
    let base = write_tree(&[("run.sh", b"echo\n", 0o644)]);
    let ours = write_tree(&[("run.sh", b"echo\n", 0o755)]);
    let theirs = write_tree(&[("run.sh", b"echo\n", 0o644)]);
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    assert!(plan.conflicts.is_empty());
    assert_eq!(file(&plan, "run.sh").mode, 0o755);
}

#[test]
fn permission_conflict_when_both_sides_changed_them_differently() {
    let base = write_tree(&[("run.sh", b"echo\n", 0o644)]);
    let ours = write_tree(&[("run.sh", b"echo\n", 0o755)]);
    let theirs = write_tree(&[("run.sh", b"echo\n", 0o600)]);
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(plan.conflicts[0].reason, MergeConflictReason::Permission);
}

#[test]
fn file_and_symlink_swap_is_a_type_conflict() {
    let base = write_tree(&[("thing", b"a\n", 0o644)]);
    let ours = write_tree(&[("thing", b"b\n", 0o644)]);
    let theirs = tempfile::tempdir().unwrap();
    symlink("SKILL.md", theirs.path().join("thing")).unwrap();
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(plan.conflicts[0].reason, MergeConflictReason::Type);
}

#[test]
fn resolution_must_cover_every_conflict_and_no_extra() {
    let base = write_tree(&[("a.txt", b"a\n", 0o644), ("b.txt", b"b\n", 0o644)]);
    let ours = write_tree(&[("a.txt", b"a1\n", 0o644), ("b.txt", b"b1\n", 0o644)]);
    let theirs = write_tree(&[("a.txt", b"a2\n", 0o644), ("b.txt", b"b2\n", 0o644)]);
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    assert_eq!(plan.conflicts.len(), 2);
    assert!(matches!(
        plan.clone().resolve(&[]),
        Err(SkillStoreError::MissingMergeResolution(_))
    ));
    assert!(matches!(
        plan.clone().resolve(&[MergeResolution {
            path: PathBuf::from("a.txt"),
            content: MergeContent::File(b"x".to_vec()),
            mode: 0o644,
        }]),
        Err(SkillStoreError::MissingMergeResolution(_))
    ));
    assert!(matches!(
        plan.resolve(&[
            MergeResolution {
                path: PathBuf::from("a.txt"),
                content: MergeContent::File(b"x".to_vec()),
                mode: 0o644,
            },
            MergeResolution {
                path: PathBuf::from("b.txt"),
                content: MergeContent::File(b"y".to_vec()),
                mode: 0o644,
            },
            MergeResolution {
                path: PathBuf::from("c.txt"),
                content: MergeContent::File(b"z".to_vec()),
                mode: 0o644,
            },
        ]),
        Err(SkillStoreError::UnexpectedMergeResolution(_))
    ));
}

#[test]
fn conflict_markers_are_refused_in_a_resolution() {
    let base = write_tree(&[("SKILL.md", b"a\n", 0o644)]);
    let ours = write_tree(&[("SKILL.md", b"b\n", 0o644)]);
    let theirs = write_tree(&[("SKILL.md", b"c\n", 0o644)]);
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    let error = plan
        .resolve(&[MergeResolution {
            path: PathBuf::from("SKILL.md"),
            content: MergeContent::File(b"<<<<<<< ours\nx\n>>>>>>> theirs\n".to_vec()),
            mode: 0o644,
        }])
        .unwrap_err();
    assert!(matches!(error, SkillStoreError::ConflictMarkersLeft(_)));
}

#[test]
fn write_to_keeps_mode_and_symlink() {
    let base = write_tree(&[("run.sh", b"echo\n", 0o644)]);
    let ours = write_tree(&[("run.sh", b"echo\n", 0o755)]);
    let theirs = tempfile::tempdir().unwrap();
    fs::write(theirs.path().join("run.sh"), b"echo\n").unwrap();
    fs::set_permissions(
        theirs.path().join("run.sh"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    symlink("run.sh", theirs.path().join("alias")).unwrap();
    let plan = MergePlan::merge(base.path(), ours.path(), theirs.path()).unwrap();
    let destination = tempfile::tempdir().unwrap();
    plan.write_to(destination.path()).unwrap();
    let mode = fs::metadata(destination.path().join("run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);
    assert!(
        fs::symlink_metadata(destination.path().join("alias"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

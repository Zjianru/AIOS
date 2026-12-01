use std::any::Any;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use skillstore::{
    CheckReport, FetchedContent, FixtureSource, HunkChoice, LocalRoot, MergeContent,
    MergeResolution, Place, ResolvedUpstream, SkillStore, SkillStoreError, SourceKind, SourceSpec,
    StoredSource, UpstreamApply, UpstreamChoice, UpstreamPlace, UpstreamSource, UpstreamStatus,
    apply_hunk_choices, tree,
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

fn open_data() -> (tempfile::TempDir, SkillStore) {
    let data = tempfile::tempdir().unwrap();
    let store = SkillStore::open(data.path()).unwrap();
    (data, store)
}

fn setup() -> (tempfile::TempDir, SkillStore) {
    let (data, store) = open_data();
    let skills = data.path().join("skills");
    write_skill(&skills, "foo", "v1");
    write(&skills.join("foo/run.sh"), "#!/bin/sh\necho v1\n");
    store
        .register_local_origins(&[LocalRoot::new(skills, true)], 1_000)
        .unwrap();
    (data, store)
}

fn set_github(store: &SkillStore, commit: &str) {
    store
        .set_source(
            "foo",
            SourceSpec {
                kind: SourceKind::GithubRelease,
                repo: Some("owner/repo".to_owned()),
                path: None,
                git_ref: None,
                commit: Some(commit.to_owned()),
                license: Some("MIT".to_owned()),
            },
            1_100,
        )
        .unwrap();
}

fn release(commit: &str) -> ResolvedUpstream {
    ResolvedUpstream {
        version_label: "release".to_owned(),
        release: Some("v1.1.0".to_owned()),
        tag: Some("v1.1.0".to_owned()),
        title: "Version 1.1".to_owned(),
        notes: "release notes".to_owned(),
        commit: Some(commit.to_owned()),
    }
}

fn content(body: &str) -> Arc<tempfile::TempDir> {
    let root = Arc::new(tempfile::tempdir().unwrap());
    write(
        &root.path().join("SKILL.md"),
        &format!("---\nname: foo\ndescription: {body}\n---\n{body}\n"),
    );
    write(&root.path().join("run.sh"), "#!/bin/sh\necho v2\n");
    let mut permissions = fs::metadata(root.path().join("run.sh"))
        .unwrap()
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(root.path().join("run.sh"), permissions).unwrap();
    write(&root.path().join("tool.py"), "print('hi')\n");
    root
}

fn fetched(root: &Arc<tempfile::TempDir>) -> FetchedContent {
    FetchedContent::new(
        root.path().to_path_buf(),
        Some(root.clone() as Arc<dyn Any + Send + Sync>),
    )
}

fn record_copy_change(copy: &skillstore::Copy, store: &SkillStore) {
    write(&copy.content_path.join("run.sh"), "#!/bin/sh\necho copy\n");
    store
        .record_change(
            &copy.id,
            skillstore::ChangeInput {
                what: "改脚本".to_owned(),
                why: "用户要求".to_owned(),
                from: skillstore::ChangeFrom::UserSaid,
                reference: None,
            },
            1_300,
        )
        .unwrap();
}

struct CountingSource {
    inner: FixtureSource,
    resolves: AtomicUsize,
    fetches: AtomicUsize,
}

impl CountingSource {
    fn new(inner: FixtureSource) -> Self {
        Self {
            inner,
            resolves: AtomicUsize::new(0),
            fetches: AtomicUsize::new(0),
        }
    }
}

impl UpstreamSource for CountingSource {
    fn resolve(&self, source: &StoredSource) -> Result<ResolvedUpstream, String> {
        self.resolves.fetch_add(1, Ordering::SeqCst);
        self.inner.resolve(source)
    }

    fn fetch(
        &self,
        source: &StoredSource,
        resolved: &ResolvedUpstream,
    ) -> Result<FetchedContent, String> {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        self.inner.fetch(source, resolved)
    }
}

struct FailingSource;

impl UpstreamSource for FailingSource {
    fn resolve(&self, _source: &StoredSource) -> Result<ResolvedUpstream, String> {
        Err("network down".to_owned())
    }

    fn fetch(
        &self,
        _source: &StoredSource,
        _resolved: &ResolvedUpstream,
    ) -> Result<FetchedContent, String> {
        Err("network down".to_owned())
    }
}

fn pending_with_copy(
    store: &SkillStore,
    body: &str,
) -> (skillstore::UpstreamRecord, Arc<tempfile::TempDir>) {
    set_github(store, "c1");
    store.create_copy("foo", Place::Personal, 1_200).unwrap();
    let content = content(body);
    let fixture = FixtureSource::new(release("c2"), fetched(&content));
    let record = match store.check_origin(&fixture, "foo", 2_000).unwrap() {
        CheckReport::NewVersion(record) => record,
        other => panic!("应该是新版本: {other:?}"),
    };
    (*record, content)
}

#[test]
fn replace_writes_the_copy_and_advances_the_origin() {
    let (_data, store) = setup();
    let (record, content) = pending_with_copy(&store, "v2");
    store
        .decide_upstream(
            record.id,
            UpstreamPlace::Personal,
            UpstreamChoice::Replace,
            2_100,
        )
        .unwrap();
    let outcome = store.apply_upstream(record.id, 2_200).unwrap();
    let UpstreamApply::Applied(applied) = outcome else {
        panic!("应该是直接执行");
    };
    assert_eq!(applied.replaced, vec![UpstreamPlace::Personal]);
    assert_eq!(applied.origin_version, 2);
    let origin = store.origin("foo").unwrap().unwrap();
    assert_eq!(origin.version, 2);
    assert_eq!(origin.whole_hash, tree::tree_hash(content.path()).unwrap());
    let copy = store.copy("personal:foo").unwrap().unwrap();
    assert_eq!(copy.version, 2);
    assert_eq!(copy.base_origin_version, 2);
    assert!(
        fs::read_to_string(copy.content_path.join("SKILL.md"))
            .unwrap()
            .contains("v2")
    );
    assert_eq!(store.changes("personal:foo").unwrap().len(), 1);
    assert!(store.pending_upstream("foo").unwrap().is_none());
    assert_eq!(
        store.upstream(record.id).unwrap().unwrap().status,
        UpstreamStatus::Accepted
    );
}

#[test]
fn skip_keeps_both_old_and_clears_the_pending_row() {
    let (_data, store) = setup();
    let (record, _content) = pending_with_copy(&store, "v2");
    store
        .decide_upstream(
            record.id,
            UpstreamPlace::Personal,
            UpstreamChoice::Skip,
            2_100,
        )
        .unwrap();
    let UpstreamApply::Applied(applied) = store.apply_upstream(record.id, 2_200).unwrap() else {
        panic!("应该是直接执行");
    };
    assert_eq!(applied.origin_version, 1);
    assert_eq!(applied.skipped, vec![UpstreamPlace::Personal]);
    assert_eq!(store.origin("foo").unwrap().unwrap().version, 1);
    assert_eq!(store.copy("personal:foo").unwrap().unwrap().version, 1);
    assert!(store.pending_upstream("foo").unwrap().is_none());
    assert_eq!(
        store.upstream(record.id).unwrap().unwrap().status,
        UpstreamStatus::Rejected
    );
}

#[test]
fn update_keep_without_copy_changes_just_takes_the_new_version() {
    let (_data, store) = setup();
    let (record, _content) = pending_with_copy(&store, "v2");
    store
        .decide_upstream(
            record.id,
            UpstreamPlace::Personal,
            UpstreamChoice::UpdateKeep,
            2_100,
        )
        .unwrap();
    let UpstreamApply::Applied(applied) = store.apply_upstream(record.id, 2_200).unwrap() else {
        panic!("没有改动可保时直接更新");
    };
    assert_eq!(applied.replaced, vec![UpstreamPlace::Personal]);
    assert_eq!(applied.origin_version, 2);
    assert_eq!(store.origin("foo").unwrap().unwrap().version, 2);
    let copy = store.copy("personal:foo").unwrap().unwrap();
    assert_eq!(copy.version, 2);
    assert_eq!(copy.base_origin_version, 2);
    assert_eq!(store.changes("personal:foo").unwrap().len(), 1);
    assert!(store.pending_upstream("foo").unwrap().is_none());
}

#[test]
fn mixed_replace_and_skip_waits_for_the_old_version_pin() {
    let (_data, store) = setup();
    set_github(&store, "c1");
    store.create_copy("foo", Place::Personal, 1_200).unwrap();
    store
        .create_copy("foo", Place::Project("proj-1".to_owned()), 1_200)
        .unwrap();
    let v2 = content("v2");
    let fixture = FixtureSource::new(release("c2"), fetched(&v2));
    let record = match store.check_origin(&fixture, "foo", 2_000).unwrap() {
        CheckReport::NewVersion(record) => record,
        other => panic!("应该是新版本: {other:?}"),
    };
    store
        .decide_upstream(
            record.id,
            UpstreamPlace::Personal,
            UpstreamChoice::Replace,
            2_100,
        )
        .unwrap();
    store
        .decide_upstream(
            record.id,
            UpstreamPlace::Project("proj-1".to_owned()),
            UpstreamChoice::Skip,
            2_200,
        )
        .unwrap();
    let outcome = store.apply_upstream(record.id, 2_300).unwrap();
    assert_eq!(
        outcome,
        UpstreamApply::NeedsPin(vec![UpstreamPlace::Project("proj-1".to_owned())])
    );
    assert_eq!(
        store.origin("foo").unwrap().unwrap().version,
        1,
        "钉完前原件不换"
    );
    assert!(store.pending_upstream("foo").unwrap().is_some());

    store
        .pin_upstream_place(
            record.id,
            &UpstreamPlace::Project("proj-1".to_owned()),
            "项目甲这版先不跟",
            2_400,
        )
        .unwrap();
    let UpstreamApply::Applied(applied) = store.apply_upstream(record.id, 2_500).unwrap() else {
        panic!("钉完应该能换");
    };
    assert_eq!(applied.origin_version, 2);
    assert_eq!(store.origin("foo").unwrap().unwrap().version, 2);
    assert_eq!(store.copy("personal:foo").unwrap().unwrap().version, 2);
    let project_folder = skillstore::project_folder("proj-1");
    let project = store
        .copy(&format!("project:{project_folder}:foo"))
        .unwrap()
        .unwrap();
    assert_eq!(project.version, 1, "留旧版的那处不动");
    assert!(store.pending_upstream("foo").unwrap().is_none());
    assert_eq!(
        store.upstream_pins(record.id).unwrap(),
        vec![UpstreamPlace::Project("proj-1".to_owned())]
    );
}

#[test]
fn decisions_need_every_place_and_never_sticks_across_versions() {
    let (_data, store) = setup();
    set_github(&store, "c1");
    store.create_copy("foo", Place::Personal, 1_200).unwrap();
    let v2 = content("v2");
    let first = FixtureSource::new(release("c2"), fetched(&v2));
    let record = match store.check_origin(&first, "foo", 2_000).unwrap() {
        CheckReport::NewVersion(record) => record,
        other => panic!("应该是新版本: {other:?}"),
    };
    let state = store.upstream_decisions(record.id).unwrap();
    assert_eq!(state.places, vec![UpstreamPlace::Personal]);
    assert!(!state.resolved);

    let state = store
        .decide_upstream(
            record.id,
            UpstreamPlace::Personal,
            UpstreamChoice::Never,
            2_100,
        )
        .unwrap();
    assert!(state.resolved);
    assert_eq!(state.never, vec![UpstreamPlace::Personal]);

    let v3 = content("v3");
    let second = FixtureSource::new(release("c3"), fetched(&v3));
    let next = match store.check_origin(&second, "foo", 2_200).unwrap() {
        CheckReport::NewVersion(record) => record,
        other => panic!("应该再来一个新版本: {other:?}"),
    };
    let state = store.upstream_decisions(next.id).unwrap();
    assert!(state.never.contains(&UpstreamPlace::Personal));
    assert!(state.resolved, "never 的地方不用再问");
}

#[test]
fn the_origin_place_refuses_update_keep_but_accepts_replace() {
    let (_data, store) = setup();
    set_github(&store, "c1");
    let v2 = content("v2");
    let fixture = FixtureSource::new(release("c2"), fetched(&v2));
    let record = match store.check_origin(&fixture, "foo", 2_000).unwrap() {
        CheckReport::NewVersion(record) => record,
        other => panic!("应该是新版本: {other:?}"),
    };
    let state = store.upstream_decisions(record.id).unwrap();
    assert_eq!(state.places, vec![UpstreamPlace::Origin]);
    assert!(matches!(
        store.decide_upstream(
            record.id,
            UpstreamPlace::Origin,
            UpstreamChoice::UpdateKeep,
            2_100,
        ),
        Err(SkillStoreError::InvalidDecision(_))
    ));
    let state = store
        .decide_upstream(
            record.id,
            UpstreamPlace::Origin,
            UpstreamChoice::Replace,
            2_100,
        )
        .unwrap();
    assert!(state.resolved);
    assert_eq!(state.decisions.len(), 1);
    assert_eq!(state.decisions[0].choice, UpstreamChoice::Replace);
}

#[test]
fn two_copies_both_need_a_decision() {
    let (_data, store) = setup();
    set_github(&store, "c1");
    store.create_copy("foo", Place::Personal, 1_200).unwrap();
    store
        .create_copy("foo", Place::Project("proj-1".to_owned()), 1_200)
        .unwrap();
    let v2 = content("v2");
    let fixture = FixtureSource::new(release("c2"), fetched(&v2));
    let record = match store.check_origin(&fixture, "foo", 2_000).unwrap() {
        CheckReport::NewVersion(record) => record,
        other => panic!("应该是新版本: {other:?}"),
    };
    let state = store.upstream_decisions(record.id).unwrap();
    assert_eq!(
        state.places,
        vec![
            UpstreamPlace::Personal,
            UpstreamPlace::Project("proj-1".to_owned())
        ]
    );
    let state = store
        .decide_upstream(
            record.id,
            UpstreamPlace::Personal,
            UpstreamChoice::Replace,
            2_100,
        )
        .unwrap();
    assert!(!state.resolved);
    let state = store
        .decide_upstream(
            record.id,
            UpstreamPlace::Project("proj-1".to_owned()),
            UpstreamChoice::Skip,
            2_200,
        )
        .unwrap();
    assert!(state.resolved);
    assert_eq!(state.decisions.len(), 2);
}

#[test]
fn update_keep_merges_clean_changes_and_advances_the_origin() {
    let (_data, store) = setup();
    set_github(&store, "c1");
    let copy = store.create_copy("foo", Place::Personal, 1_200).unwrap();
    write(&copy.content_path.join("run.sh"), "#!/bin/sh\necho copy\n");
    store
        .record_change(
            &copy.id,
            skillstore::ChangeInput {
                what: "改脚本".to_owned(),
                why: "用户要求".to_owned(),
                from: skillstore::ChangeFrom::UserSaid,
                reference: None,
            },
            1_250,
        )
        .unwrap();
    // 新版只改 SKILL.md；复制版只改 run.sh，能自动合。
    let v2 = Arc::new(tempfile::tempdir().unwrap());
    write(
        &v2.path().join("SKILL.md"),
        "---\nname: foo\ndescription: v2\n---\nv2\n",
    );
    write(&v2.path().join("run.sh"), "#!/bin/sh\necho v1\n");
    let fixture = FixtureSource::new(release("c2"), fetched(&v2));
    let record = match store.check_origin(&fixture, "foo", 2_000).unwrap() {
        CheckReport::NewVersion(record) => record,
        other => panic!("应该是新版本: {other:?}"),
    };
    store
        .decide_upstream(
            record.id,
            UpstreamPlace::Personal,
            UpstreamChoice::UpdateKeep,
            2_100,
        )
        .unwrap();
    let outcome = store.apply_upstream(record.id, 2_200).unwrap();
    let UpstreamApply::Applied(applied) = outcome else {
        panic!("无冲突应该直接合: {outcome:?}");
    };
    assert_eq!(applied.replaced, vec![UpstreamPlace::Personal]);
    assert_eq!(applied.origin_version, 2);
    let origin = store.origin("foo").unwrap().unwrap();
    assert_eq!(origin.version, 2);
    let copy = store.copy("personal:foo").unwrap().unwrap();
    assert_eq!(copy.version, 3);
    assert_eq!(copy.base_origin_version, 2);
    let merged = fs::read_to_string(copy.content_path.join("SKILL.md")).unwrap();
    assert!(merged.contains("v2"), "原件的新内容合进来: {merged}");
    let script = fs::read_to_string(copy.content_path.join("run.sh")).unwrap();
    assert!(script.contains("copy"), "复制版的改动保留: {script}");
    let changes = store.changes("personal:foo").unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[1].what, "更新保留改动");
    assert!(store.pending_upstream("foo").unwrap().is_none());
}

#[test]
fn update_keep_with_a_conflict_writes_nothing_and_waits() {
    let (_data, store) = setup();
    set_github(&store, "c1");
    let copy = store.create_copy("foo", Place::Personal, 1_200).unwrap();
    write(&copy.content_path.join("run.sh"), "#!/bin/sh\necho copy\n");
    store
        .record_change(
            &copy.id,
            skillstore::ChangeInput {
                what: "改脚本".to_owned(),
                why: "用户要求".to_owned(),
                from: skillstore::ChangeFrom::UserSaid,
                reference: None,
            },
            1_250,
        )
        .unwrap();
    let v2 = content("v2");
    let fixture = FixtureSource::new(release("c2"), fetched(&v2));
    let record = match store.check_origin(&fixture, "foo", 2_000).unwrap() {
        CheckReport::NewVersion(record) => record,
        other => panic!("应该是新版本: {other:?}"),
    };
    store
        .decide_upstream(
            record.id,
            UpstreamPlace::Personal,
            UpstreamChoice::UpdateKeep,
            2_100,
        )
        .unwrap();
    let outcome = store.apply_upstream(record.id, 2_200).unwrap();
    assert_eq!(
        outcome,
        UpstreamApply::NeedsMerge(vec![UpstreamPlace::Personal])
    );
    assert_eq!(store.origin("foo").unwrap().unwrap().version, 1);
    let copy_after = store.copy("personal:foo").unwrap().unwrap();
    assert_eq!(copy_after.version, 2, "有冲突一处都不写");
    assert!(store.pending_upstream("foo").unwrap().is_some());
    let changes = store.changes("personal:foo").unwrap();
    assert_eq!(
        changes.len(),
        1,
        "有冲突一处都不写: {:?}",
        changes
            .iter()
            .map(|change| &change.what)
            .collect::<Vec<_>>()
    );
}

#[test]
fn kind_hunk_choices_resolve_conflicts_and_write_once() {
    let data = tempfile::tempdir().unwrap();
    let skills = data.path().join("skills");
    write(&skills.join("foo/SKILL.md"), "a\n");
    write(&skills.join("foo/run.sh"), "echo v1\n");
    write(&skills.join("foo/gone.txt"), "old\n");
    fs::write(skills.join("foo/bin.dat"), [0u8, 1, 2]).unwrap();
    let store = SkillStore::open(data.path()).unwrap();
    store
        .register_local_origins(&[LocalRoot::new(skills, true)], 1_000)
        .unwrap();
    set_github(&store, "c1");
    let copy = store.create_copy("foo", Place::Personal, 1_200).unwrap();
    write(&copy.content_path.join("SKILL.md"), "b\n");
    write(&copy.content_path.join("run.sh"), "echo copy\n");
    fs::remove_file(copy.content_path.join("gone.txt")).unwrap();
    fs::write(copy.content_path.join("bin.dat"), [9u8, 9, 9]).unwrap();
    store
        .record_change(
            &copy.id,
            skillstore::ChangeInput {
                what: "四处都改了".to_owned(),
                why: "测试冲突".to_owned(),
                from: skillstore::ChangeFrom::UserSaid,
                reference: None,
            },
            1_300,
        )
        .unwrap();

    let v2 = tempfile::tempdir().unwrap();
    write(&v2.path().join("SKILL.md"), "c\n");
    write(&v2.path().join("run.sh"), "echo v2\n");
    let mut permissions = fs::metadata(v2.path().join("run.sh"))
        .unwrap()
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(v2.path().join("run.sh"), permissions).unwrap();
    write(&v2.path().join("gone.txt"), "new\n");
    fs::write(v2.path().join("bin.dat"), [7u8, 7, 7]).unwrap();
    let fixture = FixtureSource::new(release("c2"), FetchedContent::new(v2.path(), None));
    let record = match store.check_origin(&fixture, "foo", 2_000).unwrap() {
        CheckReport::NewVersion(record) => record,
        other => panic!("应该是新版本: {other:?}"),
    };
    store
        .decide_upstream(
            record.id,
            UpstreamPlace::Personal,
            UpstreamChoice::UpdateKeep,
            2_100,
        )
        .unwrap();
    assert_eq!(
        store.apply_upstream(record.id, 2_200).unwrap(),
        UpstreamApply::NeedsMerge(vec![UpstreamPlace::Personal]),
        "四处冲突都没解"
    );
    assert_eq!(store.copy("personal:foo").unwrap().unwrap().version, 2);
    assert_eq!(store.origin("foo").unwrap().unwrap().version, 1);

    let source = store
        .merge_source(record.id, &UpstreamPlace::Personal)
        .unwrap();
    let mut reasons: Vec<(String, &'static str)> = source
        .plan
        .conflicts
        .iter()
        .map(|conflict| {
            (
                conflict.path.display().to_string(),
                conflict.reason.as_str(),
            )
        })
        .collect();
    reasons.sort();
    assert_eq!(
        reasons,
        vec![
            ("SKILL.md".to_owned(), "content"),
            ("bin.dat".to_owned(), "binary"),
            ("gone.txt".to_owned(), "deleted_by_us"),
            ("run.sh".to_owned(), "content"),
        ]
    );

    let mut resolutions = Vec::new();
    for conflict in &source.plan.conflicts {
        let path = conflict.path.display().to_string();
        let resolution = match path.as_str() {
            "SKILL.md" => {
                let marked = conflict.marked.as_deref().unwrap();
                let text =
                    apply_hunk_choices(marked, &[HunkChoice::Text("merged\n".to_owned())]).unwrap();
                MergeResolution {
                    path: conflict.path.clone(),
                    content: MergeContent::File(text),
                    mode: 0o644,
                }
            }
            "gone.txt" => MergeResolution {
                path: conflict.path.clone(),
                content: MergeContent::Absent,
                mode: 0,
            },
            "bin.dat" => MergeResolution {
                path: conflict.path.clone(),
                content: MergeContent::File(fs::read(source.ours.join("bin.dat")).unwrap()),
                mode: 0o644,
            },
            "run.sh" => {
                let mode = fs::metadata(source.theirs.join("run.sh"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777;
                MergeResolution {
                    path: conflict.path.clone(),
                    content: MergeContent::File(fs::read(source.theirs.join("run.sh")).unwrap()),
                    mode,
                }
            }
            other => panic!("没准备这一处: {other}"),
        };
        resolutions.push(resolution);
    }
    let outcome = store
        .apply_upstream_with_resolutions(
            record.id,
            &[(UpstreamPlace::Personal, resolutions)],
            "按冲突区间合并",
            2_300,
        )
        .unwrap();
    let UpstreamApply::Applied(applied) = outcome else {
        panic!("回填完整应该落盘: {outcome:?}");
    };
    assert_eq!(applied.origin_version, 2);
    let copy = store.copy("personal:foo").unwrap().unwrap();
    assert_eq!(copy.version, 3);
    assert_eq!(copy.base_origin_version, 2);
    assert_eq!(
        fs::read_to_string(copy.content_path.join("SKILL.md")).unwrap(),
        "merged\n"
    );
    assert!(
        !copy.content_path.join("gone.txt").exists(),
        "选的删除要落盘"
    );
    assert_eq!(
        fs::read(copy.content_path.join("bin.dat")).unwrap(),
        [9, 9, 9]
    );
    assert_eq!(
        fs::read_to_string(copy.content_path.join("run.sh")).unwrap(),
        "echo v2\n"
    );
    assert_eq!(
        fs::metadata(copy.content_path.join("run.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    let changes = store.changes("personal:foo").unwrap();
    assert_eq!(changes.last().unwrap().what, "按冲突区间合并");
    assert!(store.pending_upstream("foo").unwrap().is_none());
}

#[test]
fn a_new_release_records_files_touches_and_risky() {
    let (data, store) = setup();
    set_github(&store, "c1");
    let origin_before = store.origin("foo").unwrap().unwrap();
    let copy = store.create_copy("foo", Place::Personal, 1_200).unwrap();
    record_copy_change(&copy, &store);

    let new_content = content("v2");
    let fixture = FixtureSource::new(release("c2"), fetched(&new_content));
    let report = store.check_origin(&fixture, "foo", 2_000).unwrap();
    let CheckReport::NewVersion(record) = report else {
        panic!("应该记一条新版本: {report:?}");
    };
    assert_eq!(record.from_version, 1);
    assert_eq!(record.to_version, 2);
    assert_eq!(record.from_commit.as_deref(), Some("c1"));
    assert_eq!(record.to_commit.as_deref(), Some("c2"));
    assert_eq!(record.version_label, "release");
    assert_eq!(record.release.as_deref(), Some("v1.1.0"));
    assert_eq!(record.title, "Version 1.1");
    assert_eq!(record.notes, "release notes");
    assert_eq!(record.to_hash, tree::tree_hash(new_content.path()).unwrap());
    assert_eq!(record.status, UpstreamStatus::Pending);
    assert_eq!(record.risky, 2, "run.sh 和 tool.py 都算风险动作");

    let actions: Vec<(String, skillstore::ChangeAction)> = record
        .files
        .iter()
        .map(|file| (file.path.display().to_string(), file.action))
        .collect();
    assert_eq!(
        actions,
        vec![
            ("SKILL.md".to_owned(), skillstore::ChangeAction::Modified),
            ("run.sh".to_owned(), skillstore::ChangeAction::Modified),
            ("tool.py".to_owned(), skillstore::ChangeAction::Added),
        ]
    );
    assert_eq!(record.touches.len(), 1, "只有 run.sh 是复制版也改过的");
    assert_eq!(record.touches[0].copy_id, "personal:foo");
    assert_eq!(record.touches[0].place, Place::Personal);
    assert_eq!(record.touches[0].path, Path::new("run.sh"));

    let pending = store.pending_upstream("foo").unwrap().unwrap();
    assert_eq!(pending.id, record.id);
    let origin_after = store.origin("foo").unwrap().unwrap();
    assert_eq!(origin_after.version, 1, "新版本待决定，原件不换");
    assert_eq!(origin_after.whole_hash, origin_before.whole_hash);
    assert!(
        data.path().join("skill-records/origin/foo/2").is_dir(),
        "新版本内容留了快照"
    );
    let source = store.source("foo").unwrap().unwrap();
    assert_eq!(source.seen_commit.as_deref(), Some("c2"));
    assert!(source.last_error.is_none());
    let checks = store.upstream_checks("foo").unwrap();
    assert_eq!(checks.len(), 1);
    assert!(checks[0].ok);
    assert_eq!(checks[0].outcome, "new_version");
}

#[test]
fn same_commit_is_not_fetched_again() {
    let (_data, store) = setup();
    set_github(&store, "c1");
    let archive = content("v2");
    let first = FixtureSource::new(release("c2"), fetched(&archive));
    assert!(matches!(
        store.check_origin(&first, "foo", 2_000).unwrap(),
        CheckReport::NewVersion(_)
    ));

    let again = content("v3");
    let counting = CountingSource::new(FixtureSource::new(release("c2"), fetched(&again)));
    assert_eq!(
        store.check_origin(&counting, "foo", 2_100).unwrap(),
        CheckReport::Unchanged
    );
    assert_eq!(counting.resolves.load(Ordering::SeqCst), 1);
    assert_eq!(
        counting.fetches.load(Ordering::SeqCst),
        0,
        "commit 没变就不取包"
    );
    assert_eq!(store.upstreams("foo").unwrap().len(), 1);
}

#[test]
fn same_content_only_updates_seen_commit_and_clears_the_pending_one() {
    let (_data, store) = setup();
    set_github(&store, "c1");
    let archive = content("v2");
    let first = FixtureSource::new(release("c2"), fetched(&archive));
    assert!(matches!(
        store.check_origin(&first, "foo", 2_000).unwrap(),
        CheckReport::NewVersion(_)
    ));

    let origin_path = store.origin("foo").unwrap().unwrap().content_path;
    let same = FixtureSource::new(release("c3"), FetchedContent::new(origin_path, None));
    assert_eq!(
        store.check_origin(&same, "foo", 2_100).unwrap(),
        CheckReport::SameContent
    );
    assert!(store.pending_upstream("foo").unwrap().is_none());
    assert!(store.upstreams("foo").unwrap().is_empty());
    let source = store.source("foo").unwrap().unwrap();
    assert_eq!(source.seen_commit.as_deref(), Some("c3"));
    let checks = store.upstream_checks("foo").unwrap();
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[1].outcome, "same_content");
}

#[test]
fn a_newer_upstream_replaces_the_pending_one() {
    let (_data, store) = setup();
    set_github(&store, "c1");
    let v2 = content("v2");
    let first = FixtureSource::new(release("c2"), fetched(&v2));
    let first_record = match store.check_origin(&first, "foo", 2_000).unwrap() {
        CheckReport::NewVersion(record) => record,
        other => panic!("第一条应该是新版本: {other:?}"),
    };

    let v3 = content("v3");
    let second = FixtureSource::new(release("c3"), fetched(&v3));
    let second_record = match store.check_origin(&second, "foo", 2_100).unwrap() {
        CheckReport::NewVersion(record) => record,
        other => panic!("第二条应该是新版本: {other:?}"),
    };
    assert_ne!(first_record.id, second_record.id);
    assert_eq!(store.upstreams("foo").unwrap().len(), 1, "旧未决作废");
    assert_eq!(
        store.pending_upstream("foo").unwrap().unwrap().id,
        second_record.id
    );
    let snapshot = store.data_dir().join("skill-records/origin/foo/2");
    assert_eq!(tree::tree_hash(&snapshot).unwrap(), second_record.to_hash);
    let checks = store.upstream_checks("foo").unwrap();
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[1].outcome, "new_version");
}

#[test]
fn a_failure_is_one_row_and_does_not_block_the_next_check() {
    let (_data, store) = setup();
    set_github(&store, "c1");
    let report = store.check_origin(&FailingSource, "foo", 2_000).unwrap();
    assert_eq!(report, CheckReport::Failed("network down".to_owned()));
    let source = store.source("foo").unwrap().unwrap();
    assert_eq!(source.last_error.as_deref(), Some("network down"));
    let checks = store.upstream_checks("foo").unwrap();
    assert_eq!(checks.len(), 1);
    assert!(!checks[0].ok);
    assert_eq!(checks[0].error.as_deref(), Some("network down"));

    let archive = content("v2");
    let success = FixtureSource::new(release("c2"), fetched(&archive));
    assert!(matches!(
        store.check_origin(&success, "foo", 2_100).unwrap(),
        CheckReport::NewVersion(_)
    ));
    let source = store.source("foo").unwrap().unwrap();
    assert!(source.last_error.is_none());
}

#[test]
fn check_all_only_checks_origins_with_a_source() {
    let (data, store) = setup();
    let skills = data.path().join("skills");
    write_skill(&skills, "bar", "bar");
    store
        .register_local_origins(&[LocalRoot::new(skills, true)], 1_001)
        .unwrap();
    set_github(&store, "c1");
    let archive = content("v2");
    let fixture = FixtureSource::new(release("c2"), fetched(&archive));
    let reports = store.check_all(&fixture, 2_000).unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].0, "foo");
    assert!(matches!(reports[0].1, CheckReport::NewVersion(_)));
}

#[test]
fn a_package_source_compares_content_without_a_commit() {
    let (_data, store) = setup();
    store
        .set_source(
            "foo",
            SourceSpec {
                kind: SourceKind::Bundled,
                repo: None,
                path: None,
                git_ref: None,
                commit: None,
                license: None,
            },
            1_100,
        )
        .unwrap();
    let archive = content("v2");
    let resolved = ResolvedUpstream {
        version_label: "bundled".to_owned(),
        release: None,
        tag: None,
        title: "内置包".to_owned(),
        notes: String::new(),
        commit: None,
    };
    let fixture = FixtureSource::new(resolved, fetched(&archive));
    let report = store.check_origin(&fixture, "foo", 2_000).unwrap();
    let CheckReport::NewVersion(record) = report else {
        panic!("包内容变了应该记新版本: {report:?}");
    };
    assert_eq!(record.version_label, "bundled");
    assert!(record.to_commit.is_none());
    assert_eq!(
        store.origin("foo").unwrap().unwrap().source_kind,
        SourceKind::Bundled
    );
}

#[test]
fn source_specs_are_validated() {
    let (_data, store) = setup();
    assert!(matches!(
        store.set_source(
            "foo",
            SourceSpec {
                kind: SourceKind::GithubRelease,
                repo: None,
                path: None,
                git_ref: None,
                commit: Some("c1".to_owned()),
                license: None,
            },
            1_100,
        ),
        Err(SkillStoreError::InvalidSource(_))
    ));
    assert!(matches!(
        store.set_source(
            "foo",
            SourceSpec {
                kind: SourceKind::Tag,
                repo: Some("owner/repo".to_owned()),
                path: None,
                git_ref: None,
                commit: None,
                license: None,
            },
            1_100,
        ),
        Err(SkillStoreError::InvalidSource(_))
    ));
    assert!(store.source("foo").unwrap().is_none());
}

#[test]
fn a_v1_database_gains_the_upstream_tables_on_open() {
    let (data, store) = setup();
    set_github(&store, "c1");
    let source_before = store.source("foo").unwrap().unwrap();
    drop(store);
    {
        let connection = rusqlite::Connection::open(data.path().join("skills.sqlite")).unwrap();
        connection
            .pragma_update(None, "user_version", 1_i64)
            .unwrap();
    }
    let reopened = SkillStore::open(data.path()).unwrap();
    assert_eq!(
        reopened.source("foo").unwrap().unwrap().spec.repo,
        source_before.spec.repo
    );
    assert!(reopened.upstreams("foo").unwrap().is_empty());
    reopened
        .set_source(
            "foo",
            SourceSpec {
                kind: SourceKind::Branch,
                repo: Some("owner/repo".to_owned()),
                path: None,
                git_ref: Some("main".to_owned()),
                commit: Some("c1".to_owned()),
                license: None,
            },
            1_200,
        )
        .unwrap();
}

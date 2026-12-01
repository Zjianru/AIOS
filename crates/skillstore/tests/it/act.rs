use std::fs;
use std::path::PathBuf;

use skillstore::{
    ActInput, ActOwner, FetchedContent, FixtureSource, LocalRoot, ResolvedUpstream, SkillStore,
    SourceKind, SourceSpec, tree,
};

fn write(path: &std::path::Path, bytes: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

fn setup(content: &str) -> (tempfile::TempDir, SkillStore) {
    let data = tempfile::tempdir().unwrap();
    let skills = data.path().join("skills");
    write(&skills.join("foo/SKILL.md"), content);
    let store = SkillStore::open(data.path()).unwrap();
    store
        .register_local_origins(&[LocalRoot::new(skills, true)], 1_000)
        .unwrap();
    (data, store)
}

fn act(quote: &str) -> ActInput {
    ActInput {
        kind: "run".to_owned(),
        what: "先给用户看结论".to_owned(),
        when_text: Some("用户问进展时".to_owned()),
        file: PathBuf::from("SKILL.md"),
        quote: quote.to_owned(),
        runs: vec!["kind_say".to_owned()],
    }
}

#[test]
fn a_quote_that_is_present_is_accepted_and_read_back() {
    let quote = "常用命令：kind_react";
    let (_data, store) = setup(&format!("# Demo\n\n{quote}\n"));
    let owner = ActOwner::Origin("foo".to_owned());
    let saved = store
        .save_acts(&owner, 1, &[act(quote)], Some("MiniMax"), 1_100)
        .unwrap();
    assert_eq!(saved.accepted, 1);
    assert!(saved.rejected.is_empty());
    let list = store.acts(&owner, 1).unwrap();
    assert_eq!(list.acts.len(), 1);
    assert_eq!(list.acts[0].quote, quote);
    assert_eq!(list.acts[0].runs, vec!["kind_say".to_owned()]);
    assert_eq!(list.acts[0].model.as_deref(), Some("MiniMax"));
    assert!(!list.acts[0].stale);
    assert_eq!(list.rejected_count, 0);
}

#[test]
fn crlf_file_and_lf_quote_are_the_same_text() {
    let (_data, store) = setup("# Demo\r\n\r\n常用命令：kind_react\r\n");
    let owner = ActOwner::Origin("foo".to_owned());
    let saved = store
        .save_acts(&owner, 1, &[act("常用命令：kind_react")], None, 1_100)
        .unwrap();
    assert_eq!(saved.accepted, 1);
}

#[test]
fn changed_word_binary_outside_and_short_quotes_are_rejected() {
    let package = tempfile::tempdir().unwrap();
    write(
        &package.path().join("foo/SKILL.md"),
        "# Demo\n\n常用命令：kind_react\n",
    );
    fs::write(package.path().join("foo/font.ttf"), [0xff, 0x00, 0x01]).unwrap();
    let data = tempfile::tempdir().unwrap();
    let store = SkillStore::open(data.path()).unwrap();
    store
        .register_local_origins(&[LocalRoot::new(package.path(), true)], 1_000)
        .unwrap();
    let owner = ActOwner::Origin("foo".to_owned());
    let mut missing = act("完全不存在的原文内容");
    missing.file = PathBuf::from("SKILL.md");
    let mut binary = act("abcdefgh");
    binary.file = PathBuf::from("font.ttf");
    let mut outside = act("abcdefgh");
    outside.file = PathBuf::from("../outside.txt");
    let short = act("short");
    let saved = store
        .save_acts(&owner, 1, &[missing, binary, outside, short], None, 1_100)
        .unwrap();
    assert_eq!(saved.accepted, 0);
    assert_eq!(saved.rejected.len(), 4);
    let list = store.acts(&owner, 1).unwrap();
    assert!(list.acts.is_empty());
    assert_eq!(list.rejected_count, 4);
}

#[test]
fn read_rechecks_against_the_saved_version_and_hides_bad_quotes() {
    let quote = "常用命令：kind_react";
    let (data, store) = setup(&format!("# Demo\n\n{quote}\n"));
    let owner = ActOwner::Origin("foo".to_owned());
    store
        .save_acts(&owner, 1, &[act(quote)], None, 1_100)
        .unwrap();
    let snapshot = data.path().join("skill-records/origin/foo/1/SKILL.md");
    fs::write(&snapshot, "# Demo\n\n换掉了\n").unwrap();
    let first = store.acts(&owner, 1).unwrap();
    assert!(first.acts.is_empty());
    assert_eq!(first.rejected_count, 1);
    let second = store.acts(&owner, 1).unwrap();
    assert_eq!(second.rejected_count, 1, "重复读不多记一行");
}

#[test]
fn changing_a_copy_file_marks_its_acts_stale() {
    let quote = "常用命令：kind_react";
    let (_data, store) = setup(&format!("# Demo\n\n{quote}\n"));
    let copy = store
        .create_copy("foo", skillstore::Place::Personal, 1_100)
        .unwrap();
    let owner = ActOwner::Copy(copy.id.clone());
    store
        .save_acts(&owner, 1, &[act(quote)], None, 1_200)
        .unwrap();
    write(&copy.content_path.join("SKILL.md"), "# Demo\n\n改了一行\n");
    store
        .record_change(
            &copy.id,
            skillstore::ChangeInput {
                what: "改一行".to_owned(),
                why: "用户要求".to_owned(),
                from: skillstore::ChangeFrom::UserSaid,
                reference: None,
            },
            1_300,
        )
        .unwrap();
    let list = store.acts(&owner, 1).unwrap();
    assert_eq!(list.acts.len(), 1, "引用还在旧版快照里，读得到");
    assert!(list.acts[0].stale);
}

#[test]
fn a_new_origin_version_carries_acts_whose_quote_still_holds() {
    let quote = "常用命令：kind_react";
    let (_data, store) = setup(&format!("# Demo\n\n{quote}\n"));
    let owner = ActOwner::Origin("foo".to_owned());
    store
        .save_acts(&owner, 1, &[act(quote)], None, 1_100)
        .unwrap();
    let package = std::sync::Arc::new(tempfile::tempdir().unwrap());
    write(
        &package.path().join("SKILL.md"),
        &format!("# Demo v2\n\n{quote}\n"),
    );
    let fetched = FetchedContent::new(
        package.path().to_path_buf(),
        Some(package.clone() as std::sync::Arc<dyn std::any::Any + Send + Sync>),
    );
    let resolved = ResolvedUpstream {
        version_label: "bundled".to_owned(),
        release: None,
        tag: None,
        title: "内置包".to_owned(),
        notes: String::new(),
        commit: None,
    };
    let fixture = FixtureSource::new(resolved, fetched);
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
            1_200,
        )
        .unwrap();
    store.check_origin(&fixture, "foo", 1_300).unwrap();
    let list = store.acts(&owner, 2).unwrap();
    assert_eq!(list.acts.len(), 1, "quote 没变，旧动作带到新版");
    assert_eq!(list.acts[0].quote, quote);
    let upstream = &store.upstreams("foo").unwrap()[0];
    assert_eq!(upstream.to_version, 2);
    assert_eq!(tree::tree_hash(package.path()).unwrap(), upstream.to_hash);
}

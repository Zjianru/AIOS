use std::sync::Mutex;

use super::*;

fn stored(kind: SourceKind, repo: &str, path: Option<&str>, git_ref: Option<&str>) -> StoredSource {
    StoredSource {
        spec: SourceSpec {
            kind,
            repo: Some(repo.to_owned()),
            path: path.map(str::to_owned),
            git_ref: git_ref.map(str::to_owned),
            commit: None,
            license: Some("MIT".to_owned()),
        },
        seen_commit: None,
        checked_at: None,
        last_error: None,
    }
}

fn archive_root() -> (Arc<tempfile::TempDir>, FetchedContent, PathBuf) {
    let root = Arc::new(tempfile::tempdir().unwrap());
    std::fs::create_dir_all(root.path().join("skills/foo")).unwrap();
    std::fs::write(root.path().join("skills/foo/SKILL.md"), "body").unwrap();
    let content = FetchedContent::new(
        root.path().to_path_buf(),
        Some(root.clone() as Arc<dyn Any + Send + Sync>),
    );
    let expected = root.path().join("skills/foo");
    (root, content, expected)
}

struct RecordedGitHubApi {
    release: Option<GitHubRelease>,
    tags: Vec<GitHubTag>,
    repository: GitHubRepository,
    commit: GitHubCommit,
    archive: FetchedContent,
    commit_refs: Mutex<Vec<String>>,
    archive_calls: Mutex<Vec<String>>,
}

impl RecordedGitHubApi {
    fn with_archive(archive: FetchedContent) -> Self {
        Self {
            release: None,
            tags: Vec::new(),
            repository: GitHubRepository {
                default_branch: "main".to_owned(),
            },
            commit: GitHubCommit {
                sha: "head-sha".to_owned(),
                message: "head message".to_owned(),
            },
            archive,
            commit_refs: Mutex::new(Vec::new()),
            archive_calls: Mutex::new(Vec::new()),
        }
    }
}

impl GitHubApi for RecordedGitHubApi {
    fn latest_release(&self, _repo: &str) -> Result<Option<GitHubRelease>, String> {
        Ok(self.release.clone())
    }

    fn tags(&self, _repo: &str) -> Result<Vec<GitHubTag>, String> {
        Ok(self.tags.clone())
    }

    fn repository(&self, _repo: &str) -> Result<GitHubRepository, String> {
        Ok(self.repository.clone())
    }

    fn commit(&self, _repo: &str, reference: &str) -> Result<GitHubCommit, String> {
        self.commit_refs.lock().unwrap().push(reference.to_owned());
        Ok(self.commit.clone())
    }

    fn archive(&self, _repo: &str, commit: &str) -> Result<FetchedContent, String> {
        self.archive_calls.lock().unwrap().push(commit.to_owned());
        Ok(self.archive.clone())
    }
}

#[test]
fn release_wins_and_fetches_the_path_inside_the_archive() {
    let (_root, archive, expected) = archive_root();
    let mut api = RecordedGitHubApi::with_archive(archive);
    api.release = Some(GitHubRelease {
        tag: "v1.2.0".to_owned(),
        name: "Version 1.2".to_owned(),
        notes: "release notes".to_owned(),
    });
    api.tags = vec![GitHubTag {
        name: "v9.9.9".to_owned(),
        commit: "tag-sha".to_owned(),
    }];
    api.commit = GitHubCommit {
        sha: "release-sha".to_owned(),
        message: String::new(),
    };
    let source = GitHubSource::new(api);
    let source_spec = stored(
        SourceKind::GithubRelease,
        "owner/repo",
        Some("skills/foo"),
        None,
    );

    let resolved = source.resolve(&source_spec).unwrap();
    assert_eq!(resolved.version_label, "release");
    assert_eq!(resolved.release.as_deref(), Some("v1.2.0"));
    assert_eq!(resolved.tag.as_deref(), Some("v1.2.0"));
    assert_eq!(resolved.title, "Version 1.2");
    assert_eq!(resolved.notes, "release notes");
    assert_eq!(resolved.commit.as_deref(), Some("release-sha"));
    assert_eq!(
        source.api.commit_refs.lock().unwrap().as_slice(),
        ["v1.2.0"]
    );

    let fetched = source.fetch(&source_spec, &resolved).unwrap();
    assert_eq!(fetched.path(), expected);
    assert_eq!(
        source.api.archive_calls.lock().unwrap().as_slice(),
        ["release-sha"]
    );
}

#[test]
fn tags_are_sorted_as_semver_with_stable_above_prerelease() {
    let (_root, archive, _expected) = archive_root();
    let mut api = RecordedGitHubApi::with_archive(archive);
    api.tags = vec![
        GitHubTag {
            name: "v1.9.0".to_owned(),
            commit: "one-nine".to_owned(),
        },
        GitHubTag {
            name: "v2.0.0-rc.1".to_owned(),
            commit: "two-rc".to_owned(),
        },
        GitHubTag {
            name: "v2.0.0".to_owned(),
            commit: "two".to_owned(),
        },
    ];
    let source = GitHubSource::new(api);
    let source_spec = stored(SourceKind::GithubRelease, "owner/repo", None, None);

    let resolved = source.resolve(&source_spec).unwrap();
    assert_eq!(resolved.version_label, "tag");
    assert_eq!(resolved.tag.as_deref(), Some("v2.0.0"));
    assert_eq!(resolved.commit.as_deref(), Some("two"));
    assert!(
        source.api.commit_refs.lock().unwrap().is_empty(),
        "tag 列表已经带 commit，不再多查一次"
    );
}

#[test]
fn default_branch_head_is_the_last_fallback() {
    let (_root, archive, _expected) = archive_root();
    let mut api = RecordedGitHubApi::with_archive(archive);
    api.commit = GitHubCommit {
        sha: "main-sha".to_owned(),
        message: "commit on main".to_owned(),
    };
    let source = GitHubSource::new(api);
    let source_spec = stored(SourceKind::GithubRelease, "owner/repo", None, None);

    let resolved = source.resolve(&source_spec).unwrap();
    assert_eq!(resolved.version_label, "branch");
    assert_eq!(resolved.title, "默认分支 main");
    assert_eq!(resolved.notes, "commit on main");
    assert_eq!(resolved.commit.as_deref(), Some("main-sha"));
    assert_eq!(source.api.commit_refs.lock().unwrap().as_slice(), ["main"]);
}

#[test]
fn tag_and_branch_sources_use_their_ref() {
    let (_root, archive, _expected) = archive_root();
    let mut api = RecordedGitHubApi::with_archive(archive);
    api.commit = GitHubCommit {
        sha: "ref-sha".to_owned(),
        message: "ref message".to_owned(),
    };
    let source = GitHubSource::new(api);

    let tag_source = stored(SourceKind::Tag, "owner/repo", None, Some("v3.0.0"));
    let tag = source.resolve(&tag_source).unwrap();
    assert_eq!(tag.version_label, "tag");
    assert_eq!(tag.tag.as_deref(), Some("v3.0.0"));
    assert_eq!(tag.commit.as_deref(), Some("ref-sha"));

    let branch_source = stored(SourceKind::Branch, "owner/repo", None, Some("dev"));
    let branch = source.resolve(&branch_source).unwrap();
    assert_eq!(branch.version_label, "branch");
    assert_eq!(branch.title, "分支 dev");
    assert_eq!(
        source.api.commit_refs.lock().unwrap().as_slice(),
        ["v3.0.0", "dev"]
    );
}

#[test]
fn repo_path_cannot_escape_the_archive() {
    let (_root, archive, _expected) = archive_root();
    let api = RecordedGitHubApi::with_archive(archive);
    let source = GitHubSource::new(api);
    let source_spec = stored(
        SourceKind::GithubRelease,
        "owner/repo",
        Some("../outside"),
        None,
    );
    let resolved = ResolvedUpstream {
        version_label: "release".to_owned(),
        release: Some("v1".to_owned()),
        tag: Some("v1".to_owned()),
        title: "v1".to_owned(),
        notes: String::new(),
        commit: Some("sha".to_owned()),
    };
    assert!(source.fetch(&source_spec, &resolved).is_err());
}

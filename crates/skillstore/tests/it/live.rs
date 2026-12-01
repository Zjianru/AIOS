//! 本机 `~/.agents/skills` 的只读登记核对；不设 `AIOS_SLOW_TESTS` 时直接返回。
//!
//! 这个测试只读用户目录：算路径和 hash，不复制内容、不改文件。统计只进测试输出。

use std::path::{Path, PathBuf};

use skillstore::{LocalRoot, SkillStore, tree};

fn skill_paths(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Ok(metadata) = std::fs::metadata(entry.path()) else {
            continue;
        };
        if metadata.is_dir() {
            if entry.path().join("SKILL.md").is_file() {
                paths.push(entry.path());
            }
        } else if metadata.is_file() && name.ends_with(".md") {
            paths.push(entry.path());
        }
    }
    paths.sort();
    paths
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Stats {
    skills: usize,
    single_file: usize,
    files: usize,
    bytes: u64,
    symlinks: usize,
    max_bytes: u64,
    over_256k: usize,
}

fn stats(paths: &[PathBuf]) -> Stats {
    let mut stats = Stats::default();
    for path in paths {
        let manifest = tree::tree_manifest(path).unwrap();
        if manifest.entries.len() == 1 {
            stats.single_file += 1;
        }
        for entry in &manifest.entries {
            stats.files += 1;
            match &entry.kind {
                tree::TreeEntryKind::File { size, .. } => {
                    stats.bytes += size;
                    stats.max_bytes = stats.max_bytes.max(*size);
                    if *size > 256 * 1024 {
                        stats.over_256k += 1;
                    }
                }
                tree::TreeEntryKind::Symlink { .. } => {
                    stats.symlinks += 1;
                    // 与 find -L + stat 的同一口径：软链按目标字符串长度算，不跟内容。
                    let size = entry.kind.size();
                    stats.bytes += size;
                    stats.max_bytes = stats.max_bytes.max(size);
                    if size > 256 * 1024 {
                        stats.over_256k += 1;
                    }
                }
            }
        }
    }
    stats.skills = paths.len();
    stats
}

#[test]
fn live_agents_skills_registration_matches_scan() {
    if std::env::var("AIOS_SLOW_TESTS").is_err() {
        return;
    }
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let root = PathBuf::from(home).join(".agents/skills");
    if !root.is_dir() {
        return;
    }
    let data = tempfile::tempdir().unwrap();
    let store = SkillStore::open(data.path()).unwrap();
    let before_paths = skill_paths(&root);
    let before = stats(&before_paths);
    let registration = store
        .register_local_origins(&[LocalRoot::new(root.clone(), false)], 0)
        .unwrap();
    let after_paths = skill_paths(&root);
    let after = stats(&after_paths);
    let root_symlinks = std::fs::read_dir(&root)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| {
                    entry
                        .file_type()
                        .map(|kind| kind.is_symlink())
                        .unwrap_or(false)
                })
                .count()
        })
        .unwrap_or(0);
    println!(
        "live sweep root={} skills={} single_file={} files={} bytes={} symlinks={} root_symlinks={} max_bytes={} over_256k={}",
        root.display(),
        after.skills,
        after.single_file,
        after.files,
        after.bytes,
        after.symlinks,
        root_symlinks,
        after.max_bytes,
        after.over_256k
    );
    println!(
        "live registration registered={} existing={} skipped={} errors={}",
        registration.registered,
        registration.existing,
        registration.skipped.len(),
        registration.errors.len()
    );
    assert_eq!(before, after, "登记期间本机技能目录变了");
    assert_eq!(registration.registered, after.skills);
    assert!(
        registration.errors.is_empty(),
        "有读不了的条目: {:?}",
        registration.errors
    );

    // 库里存的是同一批路径/hash：逐份重算，和同一时刻扫描的数逐项比。
    let origins = store.list_origins().unwrap();
    assert_eq!(origins.len(), after.skills);
    let mut stored = Stats::default();
    for origin in &origins {
        let manifest = tree::tree_manifest(&origin.content_path).unwrap();
        stored.skills += 1;
        if manifest.entries.len() == 1 {
            stored.single_file += 1;
        }
        for entry in &manifest.entries {
            stored.files += 1;
            match &entry.kind {
                tree::TreeEntryKind::File { size, .. } => {
                    stored.bytes += size;
                    stored.max_bytes = stored.max_bytes.max(*size);
                    if *size > 256 * 1024 {
                        stored.over_256k += 1;
                    }
                }
                tree::TreeEntryKind::Symlink { .. } => {
                    stored.symlinks += 1;
                    let size = entry.kind.size();
                    stored.bytes += size;
                    stored.max_bytes = stored.max_bytes.max(size);
                    if size > 256 * 1024 {
                        stored.over_256k += 1;
                    }
                }
            }
        }
    }
    assert_eq!(
        stored, after,
        "库里的文件/字节/软链/大小统计和 find/stat 不一致"
    );
    assert!(
        !data.path().join("skill-records").exists(),
        "只登记不复制内容"
    );
}

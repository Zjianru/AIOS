//! 本机 `~/.agents/skills` 的只读登记核对；不设 `AIOS_SLOW_TESTS` 时直接返回。
//!
//! 这个测试只读用户目录：算路径和 hash，不复制内容、不改文件。统计只进测试输出。

use std::path::{Path, PathBuf};

use skillstore::{LocalRoot, SkillStore};

fn count_skills(root: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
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
            let Ok(metadata) = std::fs::metadata(entry.path()) else {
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
    let before = count_skills(&root);
    let registration = store
        .register_local_origins(&[LocalRoot::new(root.clone(), false)], 0)
        .unwrap();
    let after = count_skills(&root);
    println!(
        "live sweep: root={} scanned={before} scanned_after={after} registered={} existing={} skipped={} errors={}",
        root.display(),
        registration.registered,
        registration.existing,
        registration.skipped.len(),
        registration.errors.len()
    );
    assert_eq!(before, after, "登记期间本机技能目录变了");
    assert_eq!(registration.registered, after);
    assert_eq!(store.list_origins().unwrap().len(), after);
    assert!(
        registration.errors.is_empty(),
        "有读不了的条目: {:?}",
        registration.errors
    );
    assert!(
        !data.path().join("skill-records").exists(),
        "只登记不复制内容"
    );
}

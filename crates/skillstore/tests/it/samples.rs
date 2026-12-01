//! 12 份真实样例夹具的完整性：MANIFEST 逐文件核对，目录形状齐全。

use std::fs;
use std::path::Path;

use ring::digest;

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// 照抄对照取证：打印样例的 AIOS 整份 hash（不跟内容无关的数）。
#[test]
#[ignore = "取证：打印样例整份 hash"]
fn print_sample_tree_hash_for_comparison() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/skill-samples");
    for name in ["script-heavy", "wechat-layout"] {
        let hash = skillstore::tree::tree_hash(&root.join(name)).unwrap();
        println!("{name} {hash}");
    }
}

#[test]
fn sample_fixtures_match_their_manifest() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/skill-samples");
    let manifest = fs::read_to_string(root.join("MANIFEST.sha256")).unwrap();
    let mut checked = 0;
    for line in manifest.lines().filter(|line| !line.trim().is_empty()) {
        let (expected, path) = line.split_once("  ").unwrap();
        let bytes = fs::read(root.join(path)).unwrap();
        let actual = hex(digest::digest(&digest::SHA256, &bytes).as_ref());
        assert_eq!(actual, expected, "样例内容变了: {path}");
        checked += 1;
    }
    assert_eq!(checked, 367, "MANIFEST 行数");

    let mut shapes = fs::read_dir(&root)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.unwrap();
            (entry.file_type().unwrap().is_dir() && entry.file_name() != "_licenses")
                .then(|| entry.file_name().to_string_lossy().into_owned())
        })
        .collect::<Vec<_>>();
    shapes.sort();
    assert_eq!(shapes.len(), 12, "12 个形状: {shapes:?}");
    assert!(shapes.contains(&"multi-skill".to_owned()));
    assert!(shapes.contains(&"missing-ref".to_owned()));
    assert!(shapes.contains(&"oversized-or-nonutf8".to_owned()));
    assert!(root.join("README.md").is_file());
}

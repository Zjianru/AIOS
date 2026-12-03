//! `.aios` 的 zip 读写：清单先校验，路径先收窄，大小有上限。

use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};

use crate::ShareError;
use crate::model::{Manifest, ManifestItem};

/// 一个解开的分享包：清单和按条目名取的文件内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archive {
    pub manifest: Manifest,
    pub files: BTreeMap<String, Vec<u8>>,
}

/// 64 MiB；分享的是流程、档案和技能文件，不是资料原件。
const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
const MANIFEST_FILE: &str = "manifest.json";

/// 读一个包并校验格式；格式不对不返回任何可写的东西。
pub fn read_archive(bytes: &[u8]) -> Result<Archive, ShareError> {
    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(ShareError::TooLarge {
            bytes: bytes.len(),
            limit: MAX_ARCHIVE_BYTES,
        });
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes.to_vec()))
        .map_err(|error| ShareError::NotZip(error.to_string()))?;
    for index in 0..zip.len() {
        let entry = zip
            .by_index(index)
            .map_err(|error| ShareError::NotZip(error.to_string()))?;
        if entry.enclosed_name().is_none() {
            return Err(ShareError::UnsafePath(
                entry.name().unwrap_or_default().into_owned(),
            ));
        }
    }

    let manifest_text = read_manifest(&mut zip)?;
    let manifest: Manifest = serde_json::from_str(&manifest_text)
        .map_err(|error| ShareError::Manifest(error.to_string()))?;
    manifest.check()?;

    let mut files = BTreeMap::new();
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|error| ShareError::NotZip(error.to_string()))?;
        let Some(path) = entry.enclosed_name() else {
            return Err(ShareError::UnsafePath(
                entry.name().unwrap_or_default().into_owned(),
            ));
        };
        if entry.is_dir() {
            continue;
        }
        let name = path.to_string_lossy().replace('\\', "/");
        if name == MANIFEST_FILE {
            continue;
        }
        let mut content = Vec::new();
        entry
            .read_to_end(&mut content)
            .map_err(|error| ShareError::NotZip(error.to_string()))?;
        if files.insert(name.clone(), content).is_some() {
            return Err(ShareError::DuplicateEntry(name));
        }
    }
    check_items_exist(&manifest.items, &files)?;
    Ok(Archive { manifest, files })
}

/// 写一个包；调用方负责先确认清单里的文件都在。
pub fn write_archive(
    manifest: &Manifest,
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<Vec<u8>, ShareError> {
    manifest.check()?;
    check_items_exist(&manifest.items, files)?;
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file(MANIFEST_FILE, options)
        .map_err(|error| ShareError::Manifest(error.to_string()))?;
    let text = serde_json::to_vec_pretty(manifest)
        .map_err(|error| ShareError::Manifest(error.to_string()))?;
    zip.write_all(&text)
        .map_err(|error| ShareError::Manifest(error.to_string()))?;
    for (name, content) in files {
        zip.start_file(name.clone(), options)
            .map_err(|error| ShareError::Manifest(error.to_string()))?;
        zip.write_all(content)
            .map_err(|error| ShareError::Manifest(error.to_string()))?;
    }
    let cursor = zip
        .finish()
        .map_err(|error| ShareError::Manifest(error.to_string()))?;
    Ok(cursor.into_inner())
}

fn read_manifest(zip: &mut zip::ZipArchive<Cursor<Vec<u8>>>) -> Result<String, ShareError> {
    let mut entry = zip
        .by_name(MANIFEST_FILE)
        .map_err(|_| ShareError::Manifest("包里没有 manifest.json".to_owned()))?;
    let mut text = String::new();
    entry
        .read_to_string(&mut text)
        .map_err(|error| ShareError::Manifest(error.to_string()))?;
    Ok(text)
}

fn check_items_exist(
    items: &[ManifestItem],
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<(), ShareError> {
    for item in items {
        if item.file.trim().is_empty() {
            return Err(ShareError::Manifest(format!("「{}」没有写文件", item.name)));
        }
        let present = match item.kind {
            crate::ItemKind::Flow | crate::ItemKind::Role => files.contains_key(&item.file),
            crate::ItemKind::Skill => {
                let prefix = format!("{}/", item.file.trim_end_matches('/'));
                files.keys().any(|name| name.starts_with(&prefix))
            }
        };
        if !present {
            return Err(ShareError::MissingFile(item.file.clone()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FORMAT, FORMAT_VERSION, ItemKind};

    fn manifest() -> Manifest {
        Manifest {
            format: FORMAT.to_owned(),
            format_version: FORMAT_VERSION,
            created_at: 1,
            exported_by: None,
            items: vec![ManifestItem {
                id: "flow-1".to_owned(),
                kind: ItemKind::Flow,
                name: "周报".to_owned(),
                version: "2".to_owned(),
                file: "flows/flow-1.json".to_owned(),
                needs: Vec::new(),
                used_by: Vec::new(),
                knowledge: Vec::new(),
                permissions_included: false,
                brings: Vec::new(),
            }],
            needs: Vec::new(),
        }
    }

    #[test]
    fn round_trip_keeps_manifest_and_files() {
        let mut files = BTreeMap::new();
        files.insert("flows/flow-1.json".to_owned(), b"{}".to_vec());
        let bytes = write_archive(&manifest(), &files).expect("写包");
        let archive = read_archive(&bytes).expect("读包");
        assert_eq!(archive.manifest, manifest());
        assert_eq!(archive.files, files);
    }

    #[test]
    fn format_version_mismatch_rejects_the_whole_file() {
        let mut bad = manifest();
        bad.format_version = 0;
        let mut files = BTreeMap::new();
        files.insert("flows/flow-1.json".to_owned(), b"{}".to_vec());
        let bytes = write_archive(&bad, &files).expect_err("版本不对连写都不写");
        assert!(matches!(bytes, ShareError::UnsupportedFormat { .. }));
    }

    #[test]
    fn path_traversal_is_rejected() {
        let mut bad = manifest();
        bad.items[0].file = "flows/../../evil.json".to_owned();
        let mut files = BTreeMap::new();
        files.insert("flows/../../evil.json".to_owned(), b"x".to_vec());
        let bytes = write_archive(&bad, &files).expect("写包");
        let error = read_archive(&bytes).expect_err("路径要拒");
        assert!(matches!(error, ShareError::UnsafePath(_)), "{error}");
    }

    #[test]
    fn missing_item_file_is_rejected() {
        let bytes = write_archive(&manifest(), &BTreeMap::new()).expect_err("缺文件");
        assert!(matches!(bytes, ShareError::MissingFile(_)));
    }
}

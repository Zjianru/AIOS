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
/// 解压后总量同样是 64 MiB：压缩得很小的包不能靠解压把内存吃满。
const MAX_UNPACKED_BYTES: usize = 64 * 1024 * 1024;
/// 条目数上限：一个流程 + 用到的角色和技能远用不到这么多。
const MAX_ENTRIES: usize = 1024;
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
    if zip.len() > MAX_ENTRIES {
        return Err(ShareError::TooManyEntries {
            count: zip.len(),
            limit: MAX_ENTRIES,
        });
    }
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
    let mut unpacked = 0usize;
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
        // 声明的大小不可信：只读到「还允许的字节数 + 1」，超了立刻整份拒，
        // 不把压缩得很小的包整份解进内存。
        let allowed = MAX_UNPACKED_BYTES - unpacked;
        let mut content = Vec::new();
        entry
            .by_ref()
            .take(allowed as u64 + 1)
            .read_to_end(&mut content)
            .map_err(|error| ShareError::NotZip(error.to_string()))?;
        if content.len() > allowed {
            return Err(ShareError::UnpackedTooLarge {
                limit: MAX_UNPACKED_BYTES,
            });
        }
        unpacked += content.len();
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

    /// 手写一个 zip：清单照要求写，其余条目按名字和字节放。
    fn zip_with(extra: impl IntoIterator<Item = (String, Vec<u8>)>) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file(MANIFEST_FILE, options).unwrap();
        let text = serde_json::to_vec(&Manifest {
            format: crate::model::FORMAT.to_owned(),
            format_version: crate::model::FORMAT_VERSION,
            created_at: 1,
            exported_by: None,
            items: Vec::new(),
            needs: Vec::new(),
        })
        .unwrap();
        zip.write_all(&text).unwrap();
        for (name, content) in extra {
            zip.start_file(name, options).unwrap();
            zip.write_all(&content).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn unpacked_total_over_limit_rejects_the_whole_file() {
        let chunk = vec![0u8; 33 * 1024 * 1024];
        let bytes = zip_with([
            ("a.bin".to_owned(), chunk.clone()),
            ("b.bin".to_owned(), chunk),
        ]);
        assert!(
            bytes.len() < MAX_ARCHIVE_BYTES,
            "压缩后要小于上限，才是在测解压后的大小"
        );
        let error = read_archive(&bytes).expect_err("累计解压超过 64 MiB 要整份拒");
        assert!(
            matches!(error, ShareError::UnpackedTooLarge { .. }),
            "{error}"
        );
        assert!(error.to_string().contains("什么都没写"));
    }

    #[test]
    fn too_many_entries_rejects_the_whole_file() {
        let entries = (0..MAX_ENTRIES).map(|index| (format!("f{index}.txt"), vec![b'x']));
        let error = read_archive(&zip_with(entries)).expect_err("条目数超过上限要拒");
        assert!(
            matches!(error, ShareError::TooManyEntries { count, limit } if count == MAX_ENTRIES + 1 && limit == MAX_ENTRIES),
            "{error}"
        );
    }
}

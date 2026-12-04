//! 整份技能文件夹的清单与哈希、快照、比较。
//!
//! 整份 sha256 = 对一份按路径原始字节排序的二进制清单再算 sha256。清单每项：
//! - 普通文件：类型 `F`、路径、可执行位、字节数、文件 sha256；
//! - 符号链接：类型 `L`、路径、链接目标（不跟链接）。
//!
//! 清单开头带 `aios-skill-tree-v1\n`。隐藏文件算进去，任何一层叫 `.git` 的项都不进。
//! 根的本身是符号链接时按它指的内容算（技能就是这样装的）；树里面的符号链接只记目标。

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use ring::digest::{Context, SHA256};

use crate::SkillStoreError;
use crate::model::{ChangeAction, FileChange};

const MANIFEST_HEADER: &[u8] = b"aios-skill-tree-v1\n";
const READ_CHUNK: usize = 64 * 1024;

/// 清单里的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    /// 相对技能根、用 `/` 分隔的路径。
    pub path: PathBuf,
    pub kind: TreeEntryKind,
}

/// 清单项是文件还是符号链接。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeEntryKind {
    File {
        executable: bool,
        size: u64,
        /// 文件 sha256，小写十六进制。
        digest: String,
    },
    Symlink {
        target: PathBuf,
    },
}

impl TreeEntryKind {
    pub fn file_digest(&self) -> Option<&str> {
        match self {
            Self::File { digest, .. } => Some(digest),
            Self::Symlink { .. } => None,
        }
    }

    pub fn executable(&self) -> bool {
        matches!(
            self,
            Self::File {
                executable: true,
                ..
            }
        )
    }

    pub fn size(&self) -> u64 {
        match self {
            Self::File { size, .. } => *size,
            Self::Symlink { target } => {
                u64::try_from(target.as_os_str().as_bytes().len()).unwrap_or(u64::MAX)
            }
        }
    }

    pub fn is_symlink(&self) -> bool {
        matches!(self, Self::Symlink { .. })
    }
}

/// 一次清单的结果：排序后的逐项事实 + 整份 sha256。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeManifest {
    pub entries: Vec<TreeEntry>,
    pub digest: String,
}

/// 改动里一个文件在某一侧的样子。二进制文件也只记大小和 hash。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMeta {
    /// 普通文件是文件 sha256；符号链接是链接目标字节的 sha256。
    pub digest: String,
    pub size: u64,
    pub executable: bool,
    pub symlink: bool,
    pub target: Option<PathBuf>,
}

impl FileMeta {
    fn from_kind(kind: &TreeEntryKind) -> Self {
        match kind {
            TreeEntryKind::File {
                executable,
                size,
                digest,
            } => Self {
                digest: digest.clone(),
                size: *size,
                executable: *executable,
                symlink: false,
                target: None,
            },
            TreeEntryKind::Symlink { target } => {
                let bytes = target.as_os_str().as_bytes();
                Self {
                    digest: sha256_hex(bytes),
                    size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                    executable: false,
                    symlink: true,
                    target: Some(target.clone()),
                }
            }
        }
    }
}

/// 算一个技能根（文件夹或单个 `.md` 文件）的整份清单。
pub fn tree_manifest(root: &Path) -> Result<TreeManifest, SkillStoreError> {
    let metadata = fs::symlink_metadata(root)?;
    let followed = if metadata.file_type().is_symlink() {
        fs::metadata(root)?
    } else {
        metadata
    };
    let mut entries = Vec::new();
    if followed.is_dir() {
        walk_dir(root, Path::new(""), &mut entries)?;
    } else if followed.is_file() {
        let name = root.file_name().ok_or_else(|| {
            SkillStoreError::CorruptData(format!("技能路径没有文件名: {}", root.display()))
        })?;
        add_file(root, Path::new(name), &followed, &mut entries)?;
    } else {
        return Err(SkillStoreError::NotDirectory(root.to_path_buf()));
    }
    entries.sort_by(|left, right| path_bytes(&left.path).cmp(path_bytes(&right.path)));
    let bytes = encode_manifest(&entries)?;
    Ok(TreeManifest {
        entries,
        digest: sha256_hex(&bytes),
    })
}

/// 只要整份 sha256。
pub fn tree_hash(root: &Path) -> Result<String, SkillStoreError> {
    Ok(tree_manifest(root)?.digest)
}

/// 比较两份内容的逐文件差异；路径按原始字节排序。
///
/// 只有可执行位变化算 `permission`；内容、类型或链接目标变化算 `modified`。
pub fn diff_trees(
    before_root: &Path,
    after_root: &Path,
) -> Result<Vec<FileChange>, SkillStoreError> {
    let before = tree_manifest(before_root)?;
    let after = tree_manifest(after_root)?;
    let before_map: BTreeMap<Vec<u8>, (&PathBuf, &TreeEntryKind)> = before
        .entries
        .iter()
        .map(|entry| (path_bytes(&entry.path).to_vec(), (&entry.path, &entry.kind)))
        .collect();
    let after_map: BTreeMap<Vec<u8>, (&PathBuf, &TreeEntryKind)> = after
        .entries
        .iter()
        .map(|entry| (path_bytes(&entry.path).to_vec(), (&entry.path, &entry.kind)))
        .collect();
    let keys: BTreeSet<Vec<u8>> = before_map.keys().chain(after_map.keys()).cloned().collect();
    let mut changes = Vec::new();
    for key in &keys {
        match (before_map.get(key), after_map.get(key)) {
            (Some((path, before_kind)), Some((_, after_kind))) => {
                let before_meta = FileMeta::from_kind(before_kind);
                let after_meta = FileMeta::from_kind(after_kind);
                if before_meta == after_meta {
                    continue;
                }
                let action = if !before_meta.symlink
                    && !after_meta.symlink
                    && before_meta.digest == after_meta.digest
                    && before_meta.size == after_meta.size
                {
                    ChangeAction::Permission
                } else {
                    ChangeAction::Modified
                };
                changes.push(FileChange {
                    path: (*path).clone(),
                    action,
                    before: Some(before_meta),
                    after: Some(after_meta),
                });
            }
            (Some((path, kind)), None) => changes.push(FileChange {
                path: (*path).clone(),
                action: ChangeAction::Deleted,
                before: Some(FileMeta::from_kind(kind)),
                after: None,
            }),
            (None, Some((path, kind))) => changes.push(FileChange {
                path: (*path).clone(),
                action: ChangeAction::Added,
                before: None,
                after: Some(FileMeta::from_kind(kind)),
            }),
            (None, None) => {}
        }
    }
    Ok(changes)
}

/// 把一份内容复制到还不存在的 `destination`（文件根会落成文件夹里的同名文件）。
pub(crate) fn copy_tree(source: &Path, destination: &Path) -> Result<(), SkillStoreError> {
    if fs::symlink_metadata(destination).is_ok() {
        return Err(SkillStoreError::CorruptData(format!(
            "目标已经存在，不覆盖: {}",
            destination.display()
        )));
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let metadata = fs::symlink_metadata(source)?;
    let followed = if metadata.file_type().is_symlink() {
        fs::metadata(source)?
    } else {
        metadata
    };
    if followed.is_dir() {
        fs::create_dir(destination)?;
        copy_dir_contents(source, destination)?;
        Ok(())
    } else if followed.is_file() {
        fs::create_dir(destination)?;
        let name = source.file_name().ok_or_else(|| {
            SkillStoreError::CorruptData(format!("技能路径没有文件名: {}", source.display()))
        })?;
        copy_file(source, &destination.join(name), &followed)
    } else {
        Err(SkillStoreError::NotDirectory(source.to_path_buf()))
    }
}

/// 一版快照落盘的结果：这次拍的，还是同一版已经被别的调用先拍好了。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SnapshotStatus {
    Created,
    AlreadyPresent,
}

/// 存一版快照。
///
/// 两次读同时给同一版拍快照时，后到的 rename 会撞上先到的非空目录（Directory not empty）。
/// 同一版快照的内容相同，目标已经是目录就保留先拍好的那份、删掉自己的临时目录，当成功。
pub(crate) fn snapshot_tree(
    source: &Path,
    destination: &Path,
) -> Result<SnapshotStatus, SkillStoreError> {
    let parent = destination.parent().ok_or_else(|| {
        SkillStoreError::CorruptData(format!("快照路径没有父目录: {}", destination.display()))
    })?;
    fs::create_dir_all(parent)?;
    let temporary = unique_sibling(parent, destination, "snapshot");
    if let Err(error) = copy_tree(source, &temporary) {
        return Err(with_cleanup(error, &temporary));
    }
    if let Err(error) = fs::rename(&temporary, destination) {
        let coexists = destination.is_dir()
            && matches!(
                error.kind(),
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::DirectoryNotEmpty
            );
        if coexists {
            remove_path(&temporary)?;
            return Ok(SnapshotStatus::AlreadyPresent);
        }
        return Err(with_cleanup(error.into(), &temporary));
    }
    Ok(SnapshotStatus::Created)
}

/// 用快照整份替换一个复制版目录。
pub(crate) fn replace_tree(snapshot: &Path, destination: &Path) -> Result<(), SkillStoreError> {
    let parent = destination.parent().ok_or_else(|| {
        SkillStoreError::CorruptData(format!("复制版路径没有父目录: {}", destination.display()))
    })?;
    fs::create_dir_all(parent)?;
    let temporary = unique_sibling(parent, destination, "restore");
    if let Err(error) = copy_tree(snapshot, &temporary) {
        return Err(with_cleanup(error, &temporary));
    }
    if let Err(error) = remove_path(destination) {
        return Err(with_cleanup(error, &temporary));
    }
    if let Err(error) = fs::rename(&temporary, destination) {
        return Err(with_cleanup(error.into(), &temporary));
    }
    Ok(())
}

/// 删一个文件、符号链接或文件夹；不存在也算成功。
pub(crate) fn remove_path(path: &Path) -> Result<(), SkillStoreError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.is_dir() && !metadata.file_type().is_symlink() {
                fs::remove_dir_all(path)?;
            } else {
                fs::remove_file(path)?;
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// 二进制内容的 sha256，小写十六进制。
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(ring::digest::digest(&SHA256, bytes).as_ref())
}

fn walk_dir(
    root: &Path,
    relative: &Path,
    entries: &mut Vec<TreeEntry>,
) -> Result<(), SkillStoreError> {
    let directory = root.join(relative);
    let mut children: Vec<(OsString, PathBuf)> = fs::read_dir(&directory)?
        .map(|entry| {
            let entry = entry?;
            Ok((entry.file_name(), entry.path()))
        })
        .collect::<Result<_, std::io::Error>>()?;
    children.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    for (name, path) in children {
        if name == OsStr::new(".git") {
            continue;
        }
        let metadata = fs::symlink_metadata(&path)?;
        let child_relative = relative.join(&name);
        if metadata.file_type().is_symlink() {
            let target = fs::read_link(&path)?;
            entries.push(TreeEntry {
                path: child_relative,
                kind: TreeEntryKind::Symlink { target },
            });
        } else if metadata.is_dir() {
            walk_dir(root, &child_relative, entries)?;
        } else if metadata.is_file() {
            add_file(&path, &child_relative, &metadata, entries)?;
        }
    }
    Ok(())
}

fn add_file(
    path: &Path,
    relative: &Path,
    metadata: &Metadata,
    entries: &mut Vec<TreeEntry>,
) -> Result<(), SkillStoreError> {
    let size = metadata.len();
    let executable = metadata.permissions().mode() & 0o111 != 0;
    entries.push(TreeEntry {
        path: relative.to_path_buf(),
        kind: TreeEntryKind::File {
            executable,
            size,
            digest: file_digest(path)?,
        },
    });
    Ok(())
}

fn file_digest(path: &Path) -> Result<String, SkillStoreError> {
    let mut file = fs::File::open(path)?;
    let mut context = Context::new(&SHA256);
    let mut buffer = vec![0_u8; READ_CHUNK];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        context.update(&buffer[..read]);
    }
    Ok(hex(context.finish().as_ref()))
}

fn copy_dir_contents(source: &Path, destination: &Path) -> Result<(), SkillStoreError> {
    let mut children: Vec<(OsString, PathBuf)> = fs::read_dir(source)?
        .map(|entry| {
            let entry = entry?;
            Ok((entry.file_name(), entry.path()))
        })
        .collect::<Result<_, std::io::Error>>()?;
    children.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    for (name, path) in children {
        if name == OsStr::new(".git") {
            continue;
        }
        let metadata = fs::symlink_metadata(&path)?;
        let target = destination.join(&name);
        if metadata.file_type().is_symlink() {
            let link = fs::read_link(&path)?;
            symlink(link, &target)?;
        } else if metadata.is_dir() {
            fs::create_dir(&target)?;
            copy_dir_contents(&path, &target)?;
        } else if metadata.is_file() {
            copy_file(&path, &target, &metadata)?;
        }
    }
    Ok(())
}

fn copy_file(
    source: &Path,
    destination: &Path,
    metadata: &Metadata,
) -> Result<(), SkillStoreError> {
    fs::copy(source, destination)?;
    fs::set_permissions(destination, metadata.permissions())?;
    Ok(())
}

fn encode_manifest(entries: &[TreeEntry]) -> Result<Vec<u8>, SkillStoreError> {
    let mut bytes = MANIFEST_HEADER.to_vec();
    for entry in entries {
        let path = path_bytes(&entry.path);
        match &entry.kind {
            TreeEntryKind::File {
                executable,
                size,
                digest,
            } => {
                bytes.push(b'F');
                put_bytes(&mut bytes, path);
                bytes.push(u8::from(*executable));
                bytes.extend_from_slice(&size.to_be_bytes());
                bytes.extend_from_slice(&decode_hex_32(digest)?);
            }
            TreeEntryKind::Symlink { target } => {
                bytes.push(b'L');
                put_bytes(&mut bytes, path);
                put_bytes(&mut bytes, target.as_os_str().as_bytes());
            }
        }
    }
    Ok(bytes)
}

fn put_bytes(buffer: &mut Vec<u8>, bytes: &[u8]) {
    let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    buffer.extend_from_slice(&length.to_be_bytes());
    buffer.extend_from_slice(bytes);
}

fn decode_hex_32(text: &str) -> Result<[u8; 32], SkillStoreError> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return Err(SkillStoreError::CorruptData(format!(
            "文件 hash 不是 32 字节十六进制: {text}"
        )));
    }
    let mut digest = [0_u8; 32];
    for (index, chunk) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let pair = std::str::from_utf8(chunk.as_slice())
            .map_err(|_| SkillStoreError::CorruptData(format!("文件 hash 不是十六进制: {text}")))?;
        digest[index] = u8::from_str_radix(pair, 16)
            .map_err(|_| SkillStoreError::CorruptData(format!("文件 hash 不是十六进制: {text}")))?;
    }
    Ok(digest)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(DIGITS[(byte >> 4) as usize] as char);
        text.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    text
}

fn path_bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_bytes()
}

/// 临时路径：时间戳 + 进程内递增序号。并发拍快照时两个线程可能取到同一个时间戳，
/// 只靠时间戳会让它们选中同一个临时目录，先到的建好、后到的撞 File exists。
fn unique_sibling(parent: &Path, destination: &Path, label: &str) -> PathBuf {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let name = destination
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tree".to_owned());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    for attempt in 0..1000_u32 {
        let candidate = parent.join(format!(
            ".{name}.{label}-{}-{nanos}-{sequence}-{attempt}",
            std::process::id()
        ));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    parent.join(format!(
        ".{name}.{label}-{}-{nanos}-{sequence}",
        std::process::id()
    ))
}

fn with_cleanup(error: SkillStoreError, temporary: &Path) -> SkillStoreError {
    match remove_path(temporary) {
        Ok(()) => error,
        Err(cleanup) => SkillStoreError::CorruptData(format!(
            "{error}；清理临时路径 {} 也失败: {cleanup}",
            temporary.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn manifest_is_sorted_and_ignores_git() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("b.txt"), b"b");
        write(&root.path().join("a.txt"), b"a");
        write(&root.path().join(".hidden"), b"h");
        write(&root.path().join(".git/config"), b"not included");
        write(&root.path().join("sub/c.txt"), b"c");
        let manifest = tree_manifest(root.path()).unwrap();
        let paths: Vec<String> = manifest
            .entries
            .iter()
            .map(|entry| entry.path.display().to_string())
            .collect();
        assert_eq!(paths, vec![".hidden", "a.txt", "b.txt", "sub/c.txt"]);
        assert!(
            manifest
                .entries
                .iter()
                .all(|entry| !entry.path.to_string_lossy().contains(".git"))
        );
    }

    #[test]
    fn executable_bit_changes_the_whole_hash() {
        let root = tempfile::tempdir().unwrap();
        let script = root.path().join("run.sh");
        write(&script, b"#!/bin/sh\n");
        let before = tree_hash(root.path()).unwrap();
        let mut permissions = fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&script, permissions).unwrap();
        let after = tree_hash(root.path()).unwrap();
        assert_ne!(before, after);
    }

    #[test]
    fn symlinks_are_recorded_not_followed() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write(&outside.path().join("target.txt"), b"outside");
        symlink(outside.path().join("target.txt"), root.path().join("link")).unwrap();
        let before = tree_manifest(root.path()).unwrap();
        let link = before
            .entries
            .iter()
            .find(|entry| entry.path == Path::new("link"))
            .unwrap();
        assert!(matches!(
            link.kind,
            TreeEntryKind::Symlink { ref target } if target == &outside.path().join("target.txt")
        ));
        write(&outside.path().join("target.txt"), b"changed outside");
        let after = tree_manifest(root.path()).unwrap();
        assert_eq!(before.digest, after.digest, "链接目标内容不跟");
    }

    #[test]
    fn diff_reports_add_modify_delete_and_permission() {
        let before = tempfile::tempdir().unwrap();
        let after = tempfile::tempdir().unwrap();
        write(&before.path().join("keep.txt"), b"same");
        write(&after.path().join("keep.txt"), b"same");
        write(&before.path().join("change.txt"), b"old");
        write(&after.path().join("change.txt"), b"new");
        write(&before.path().join("deleted.txt"), b"gone");
        write(&after.path().join("added.txt"), b"new");
        write(&before.path().join("mode.sh"), b"#!/bin/sh\n");
        write(&after.path().join("mode.sh"), b"#!/bin/sh\n");
        let mut permissions = fs::metadata(after.path().join("mode.sh"))
            .unwrap()
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(after.path().join("mode.sh"), permissions).unwrap();

        let changes = diff_trees(before.path(), after.path()).unwrap();
        let actions: Vec<(String, ChangeAction)> = changes
            .iter()
            .map(|change| (change.path.display().to_string(), change.action))
            .collect();
        assert_eq!(
            actions,
            vec![
                ("added.txt".to_owned(), ChangeAction::Added),
                ("change.txt".to_owned(), ChangeAction::Modified),
                ("deleted.txt".to_owned(), ChangeAction::Deleted),
                ("mode.sh".to_owned(), ChangeAction::Permission),
            ]
        );
        let changed = changes
            .iter()
            .find(|change| change.path == Path::new("change.txt"))
            .unwrap();
        assert_eq!(changed.before.as_ref().unwrap().digest, sha256_hex(b"old"));
        assert_eq!(changed.after.as_ref().unwrap().digest, sha256_hex(b"new"));
    }

    #[test]
    fn snapshot_and_replace_keep_executable_and_symlink() {
        let source = tempfile::tempdir().unwrap();
        write(&source.path().join("SKILL.md"), b"body");
        write(&source.path().join("run.sh"), b"#!/bin/sh\n");
        let mut permissions = fs::metadata(source.path().join("run.sh"))
            .unwrap()
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(source.path().join("run.sh"), permissions).unwrap();
        symlink("SKILL.md", source.path().join("readme-link")).unwrap();

        let holding = tempfile::tempdir().unwrap();
        let snapshot = holding.path().join("v1");
        snapshot_tree(source.path(), &snapshot).unwrap();
        let digest = tree_hash(source.path()).unwrap();
        assert_eq!(tree_hash(&snapshot).unwrap(), digest);

        let destination = holding.path().join("copy");
        copy_tree(source.path(), &destination).unwrap();
        assert_eq!(tree_hash(&destination).unwrap(), digest);
        fs::write(destination.join("SKILL.md"), b"edited").unwrap();
        assert_ne!(tree_hash(&destination).unwrap(), digest);

        replace_tree(&snapshot, &destination).unwrap();
        assert_eq!(tree_hash(&destination).unwrap(), digest);
        assert!(
            fs::symlink_metadata(destination.join("readme-link"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let mode = fs::metadata(destination.join("run.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "可执行位要保住");
    }

    #[test]
    fn concurrent_snapshots_of_the_same_tree_both_succeed() {
        let source = tempfile::tempdir().unwrap();
        write(&source.path().join("SKILL.md"), b"body");
        for index in 0..32 {
            write(
                &source.path().join("files").join(format!("{index}.txt")),
                b"body",
            );
        }
        let holding = tempfile::tempdir().unwrap();
        let snapshot = holding.path().join("v1");
        let barrier = std::sync::Barrier::new(2);

        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    barrier.wait();
                    snapshot_tree(source.path(), &snapshot).unwrap();
                });
            }
        });

        assert_eq!(
            tree_hash(&snapshot).unwrap(),
            tree_hash(source.path()).unwrap(),
            "先拍好的那份是完整快照"
        );
        let entries: Vec<OsString> = fs::read_dir(holding.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![OsString::from("v1")], "临时目录要清掉");
    }

    #[test]
    fn single_file_root_hashes_the_file_name() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("only.md");
        write(&file, b"one");
        let manifest = tree_manifest(&file).unwrap();
        assert_eq!(manifest.entries.len(), 1);
        assert_eq!(manifest.entries[0].path, Path::new("only.md"));
        assert_eq!(tree_hash(&file).unwrap(), manifest.digest);
    }

    #[test]
    fn manifest_bytes_have_a_stable_shape() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("SKILL.md"), b"hello\n");
        let manifest = tree_manifest(root.path()).unwrap();
        let mut expected = MANIFEST_HEADER.to_vec();
        expected.push(b'F');
        put_bytes(&mut expected, b"SKILL.md");
        expected.push(0);
        expected.extend_from_slice(&6_u64.to_be_bytes());
        expected.extend_from_slice(&decode_hex_32(&sha256_hex(b"hello\n")).unwrap());
        assert_eq!(sha256_hex(&expected), manifest.digest);
    }
}

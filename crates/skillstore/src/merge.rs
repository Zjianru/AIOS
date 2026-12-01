//! 三路合并：base = 复制版的 base_origin_version，ours = 复制版当前，theirs = 新原件。
//!
//! 纯函数：行级文本合并交给 diffy，冲突区间单独列出来交 Kind 回填；程序只在
//! 回填完整后重组，校验没有冲突标记。二进制、超过 256KiB、权限、删/改、文件与
//! 链接互换都列为冲突，不写冲突标记。

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};

use diffy::{ConflictStyle, IncompleteHunkStyle, MergeOptions};

use crate::SkillStoreError;

/// 参与三路合并的文本上限；超过就列为冲突，不做行级合并。
pub const MAX_MERGE_BYTES: usize = 256 * 1024;

/// 合并稿里一个路径的最终内容：普通文件、符号链接，或删除。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeContent {
    File(Vec<u8>),
    Symlink(PathBuf),
    /// 这一处最终删掉；写合并稿时跳过它。
    Absent,
}

/// 合并稿里一个路径的最终样子。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeFile {
    /// 相对技能根；用原始字节保存。
    pub path: PathBuf,
    pub content: MergeContent,
    /// 权限位（低 9 位）；符号链接按 0。
    pub mode: u32,
}

/// 文本里的一段冲突：base、ours、theirs 三边的原文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeHunk {
    pub base: String,
    pub ours: String,
    pub theirs: String,
}

/// 一处冲突为什么不能自动合。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeConflictReason {
    BothAdded,
    Content,
    DeletedByUs,
    DeletedByTheirs,
    Permission,
    Binary,
    Oversize,
    Type,
}

impl MergeConflictReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BothAdded => "both_added",
            Self::Content => "content",
            Self::DeletedByUs => "deleted_by_us",
            Self::DeletedByTheirs => "deleted_by_theirs",
            Self::Permission => "permission",
            Self::Binary => "binary",
            Self::Oversize => "oversize",
            Self::Type => "type",
        }
    }
}

/// 一处冲突。文本冲突带区间；二进制/权限/删改没有区间，Kind 按事实选。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeConflict {
    pub path: PathBuf,
    pub reason: MergeConflictReason,
    pub hunks: Vec<MergeHunk>,
    /// 文本冲突的 diff3 原文（带冲突标记）；按区间回填时拿它重组。
    /// 非文本冲突是 None。
    pub marked: Option<String>,
}

/// Kind 回填的一处：给整份文件内容或删除；文本冲突也可以先在
/// '[apply_hunk_choices]' 里按区间选好，再拼成整份内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeResolution {
    pub path: PathBuf,
    pub content: MergeContent,
    pub mode: u32,
}

/// 文本冲突里一个区间的选法。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HunkChoice {
    Ours,
    Theirs,
    Text(String),
}

/// 按 Kind 对每个冲突区间的选择重组文件；区间数必须刚好对上。
pub fn apply_hunk_choices(
    marked: &str,
    choices: &[HunkChoice],
) -> Result<Vec<u8>, SkillStoreError> {
    const START: &str = "<<<<<<< ours";
    const MIDDLE: &str = "||||||| original";
    const SEPARATOR: &str = "=======";
    const END: &str = ">>>>>>> theirs";
    let lines: Vec<&str> = marked.split_inclusive('\n').collect();
    let mut output = String::new();
    let mut index = 0;
    let mut used = 0;
    while index < lines.len() {
        if marker(lines[index], START) {
            let start = index + 1;
            let middle = find_marker(&lines, start, MIDDLE)?;
            let separator = find_marker(&lines, middle + 1, SEPARATOR)?;
            let end = find_marker(&lines, separator + 1, END)?;
            let choice = choices.get(used).ok_or_else(|| {
                SkillStoreError::CorruptData("冲突区间比 Kind 回填的多".to_owned())
            })?;
            match choice {
                HunkChoice::Ours => output.push_str(&lines[start..middle].concat()),
                HunkChoice::Theirs => output.push_str(&lines[separator + 1..end].concat()),
                HunkChoice::Text(text) => output.push_str(text),
            }
            used += 1;
            index = end + 1;
        } else if is_marker(lines[index]) {
            return Err(SkillStoreError::CorruptData(
                "合并稿的冲突标记不成对".to_owned(),
            ));
        } else {
            output.push_str(lines[index]);
            index += 1;
        }
    }
    if used != choices.len() {
        return Err(SkillStoreError::CorruptData(
            "Kind 回填的区间比冲突区间多".to_owned(),
        ));
    }
    Ok(output.into_bytes())
}

fn find_marker(lines: &[&str], start: usize, expected: &str) -> Result<usize, SkillStoreError> {
    lines
        .iter()
        .enumerate()
        .skip(start)
        .find(|(_, line)| marker(line, expected))
        .map(|(index, _)| index)
        .ok_or_else(|| SkillStoreError::CorruptData(format!("合并稿里找不到冲突标记 {expected}")))
}

/// 把一份解决完的合并稿写进复制版时带的参数。
#[derive(Debug)]
pub struct MergeWrite<'a> {
    pub copy_id: &'a str,
    pub plan: &'a MergePlan,
    /// Kind 写的一句「改了什么」。
    pub what: &'a str,
    pub why: &'a str,
    /// 确认卡/判定的 id；Kind 问过用户的改动必须记。
    pub reference: &'a str,
    /// 这次合并用的新原件版本。
    pub base_origin_version: u32,
    pub at: i64,
}

/// 一次合并的结果：能自动合的路径在 'files'，不能合的在 'conflicts'。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergePlan {
    pub files: Vec<MergeFile>,
    pub conflicts: Vec<MergeConflict>,
}

impl MergePlan {
    /// 比较三个目录；不读写库，也不写冲突标记。
    pub fn merge(base: &Path, ours: &Path, theirs: &Path) -> Result<Self, SkillStoreError> {
        let base_tree = read_tree(base)?;
        let ours_tree = read_tree(ours)?;
        let theirs_tree = read_tree(theirs)?;
        let mut keys: BTreeSet<Vec<u8>> = BTreeSet::new();
        keys.extend(base_tree.keys().cloned());
        keys.extend(ours_tree.keys().cloned());
        keys.extend(theirs_tree.keys().cloned());
        let mut files = Vec::new();
        let mut conflicts = Vec::new();
        for key in keys {
            let path = path_from_bytes(&key);
            merge_one(
                path,
                base_tree.get(&key),
                ours_tree.get(&key),
                theirs_tree.get(&key),
                &mut files,
                &mut conflicts,
            )?;
        }
        sort_plan(&mut files, &mut conflicts);
        Ok(Self { files, conflicts })
    }

    /// 回填所有冲突；每个冲突路径都要给一份完整内容，多给/少给都拒绝。
    pub fn resolve(mut self, resolutions: &[MergeResolution]) -> Result<Self, SkillStoreError> {
        let conflict_paths: BTreeSet<Vec<u8>> = self
            .conflicts
            .iter()
            .map(|conflict| path_bytes(&conflict.path).to_vec())
            .collect();
        let mut by_path: BTreeMap<Vec<u8>, &MergeResolution> = BTreeMap::new();
        for resolution in resolutions {
            if by_path
                .insert(path_bytes(&resolution.path).to_vec(), resolution)
                .is_some()
            {
                return Err(SkillStoreError::CorruptData(format!(
                    "合并回填有重复路径: {}",
                    resolution.path.display()
                )));
            }
        }
        for path in by_path.keys() {
            if !conflict_paths.contains(path) {
                return Err(SkillStoreError::UnexpectedMergeResolution(path_from_bytes(
                    path,
                )));
            }
        }
        for path in &conflict_paths {
            if !by_path.contains_key(path) {
                return Err(SkillStoreError::MissingMergeResolution(path_from_bytes(
                    path,
                )));
            }
        }
        for resolution in resolutions {
            self.files.push(MergeFile {
                path: resolution.path.clone(),
                content: resolution.content.clone(),
                mode: resolution.mode,
            });
        }
        self.conflicts.clear();
        self.files
            .sort_by(|left, right| path_bytes(&left.path).cmp(path_bytes(&right.path)));
        self.validate()?;
        Ok(self)
    }

    /// 校验已经全部解决、没有冲突标记、路径都在技能文件夹里。
    pub fn validate(&self) -> Result<(), SkillStoreError> {
        if !self.conflicts.is_empty() {
            return Err(SkillStoreError::UnresolvedMerge(self.conflicts.len()));
        }
        let mut seen = BTreeSet::new();
        for file in &self.files {
            validate_relative(&file.path)?;
            if !seen.insert(path_bytes(&file.path).to_vec()) {
                return Err(SkillStoreError::CorruptData(format!(
                    "合并稿有重复路径: {}",
                    file.path.display()
                )));
            }
            if let MergeContent::File(bytes) = &file.content
                && has_conflict_marker(bytes)
            {
                return Err(SkillStoreError::ConflictMarkersLeft(file.path.clone()));
            }
        }
        Ok(())
    }

    /// 把合并稿写成一份文件夹；调用方负责给一个还不存在的临时目录。
    pub(crate) fn write_to(&self, destination: &Path) -> Result<(), SkillStoreError> {
        self.validate()?;
        fs::create_dir_all(destination)?;
        for file in &self.files {
            let target = destination.join(&file.path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            match &file.content {
                MergeContent::File(bytes) => {
                    fs::write(&target, bytes)?;
                    fs::set_permissions(&target, fs::Permissions::from_mode(file.mode & 0o777))?;
                }
                MergeContent::Symlink(link) => symlink(link, &target)?,
                MergeContent::Absent => {}
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Loaded {
    content: MergeContent,
    mode: u32,
}

fn read_tree(root: &Path) -> Result<BTreeMap<Vec<u8>, Loaded>, SkillStoreError> {
    let metadata = fs::metadata(root)?;
    if !metadata.is_dir() {
        return Err(SkillStoreError::CorruptData(format!(
            "合并输入不是文件夹: {}",
            root.display()
        )));
    }
    let mut tree = BTreeMap::new();
    walk_tree(root, Path::new(""), &mut tree)?;
    Ok(tree)
}

fn walk_tree(
    root: &Path,
    relative: &Path,
    tree: &mut BTreeMap<Vec<u8>, Loaded>,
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
            tree.insert(
                path_bytes(&child_relative).to_vec(),
                Loaded {
                    content: MergeContent::Symlink(target),
                    mode: 0,
                },
            );
        } else if metadata.is_dir() {
            walk_tree(root, &child_relative, tree)?;
        } else if metadata.is_file() {
            let bytes = fs::read(&path)?;
            tree.insert(
                path_bytes(&child_relative).to_vec(),
                Loaded {
                    content: MergeContent::File(bytes),
                    mode: metadata.permissions().mode() & 0o777,
                },
            );
        }
    }
    Ok(())
}

fn merge_one(
    path: PathBuf,
    base: Option<&Loaded>,
    ours: Option<&Loaded>,
    theirs: Option<&Loaded>,
    files: &mut Vec<MergeFile>,
    conflicts: &mut Vec<MergeConflict>,
) -> Result<(), SkillStoreError> {
    match (base, ours, theirs) {
        (None, None, None) => Ok(()),
        (None, Some(ours), None) => {
            push_file(files, path, ours);
            Ok(())
        }
        (None, None, Some(theirs)) => {
            push_file(files, path, theirs);
            Ok(())
        }
        (None, Some(ours), Some(theirs)) => {
            if same(ours, theirs) {
                push_file(files, path, ours);
            } else {
                conflicts.push(MergeConflict {
                    path,
                    reason: MergeConflictReason::BothAdded,
                    hunks: Vec::new(),
                    marked: None,
                });
            }
            Ok(())
        }
        (Some(_), None, None) => Ok(()),
        (Some(base), Some(ours), None) => {
            if same(base, ours) {
                Ok(())
            } else {
                conflicts.push(MergeConflict {
                    path,
                    reason: MergeConflictReason::DeletedByTheirs,
                    hunks: Vec::new(),
                    marked: None,
                });
                Ok(())
            }
        }
        (Some(base), None, Some(theirs)) => {
            if same(base, theirs) {
                Ok(())
            } else {
                conflicts.push(MergeConflict {
                    path,
                    reason: MergeConflictReason::DeletedByUs,
                    hunks: Vec::new(),
                    marked: None,
                });
                Ok(())
            }
        }
        (Some(base), Some(ours), Some(theirs)) => {
            if same(ours, theirs) {
                push_file(files, path, ours);
                return Ok(());
            }
            if same(base, ours) {
                push_file(files, path, theirs);
                return Ok(());
            }
            if same(base, theirs) {
                push_file(files, path, ours);
                return Ok(());
            }
            if std::mem::discriminant(&base.content) != std::mem::discriminant(&ours.content)
                || std::mem::discriminant(&ours.content) != std::mem::discriminant(&theirs.content)
            {
                conflicts.push(MergeConflict {
                    path,
                    reason: MergeConflictReason::Type,
                    hunks: Vec::new(),
                    marked: None,
                });
                return Ok(());
            }
            let Some(mode) = merge_mode(base.mode, ours.mode, theirs.mode) else {
                conflicts.push(MergeConflict {
                    path,
                    reason: MergeConflictReason::Permission,
                    hunks: Vec::new(),
                    marked: None,
                });
                return Ok(());
            };
            match (&base.content, &ours.content, &theirs.content) {
                (
                    MergeContent::File(base_bytes),
                    MergeContent::File(our_bytes),
                    MergeContent::File(their_bytes),
                ) => {
                    if base_bytes.len() > MAX_MERGE_BYTES
                        || our_bytes.len() > MAX_MERGE_BYTES
                        || their_bytes.len() > MAX_MERGE_BYTES
                    {
                        conflicts.push(MergeConflict {
                            path,
                            reason: MergeConflictReason::Oversize,
                            hunks: Vec::new(),
                            marked: None,
                        });
                        return Ok(());
                    }
                    if base_bytes.contains(&0) || our_bytes.contains(&0) || their_bytes.contains(&0)
                    {
                        conflicts.push(MergeConflict {
                            path,
                            reason: MergeConflictReason::Binary,
                            hunks: Vec::new(),
                            marked: None,
                        });
                        return Ok(());
                    }
                    let (Ok(base_text), Ok(our_text), Ok(their_text)) = (
                        std::str::from_utf8(base_bytes),
                        std::str::from_utf8(our_bytes),
                        std::str::from_utf8(their_bytes),
                    ) else {
                        conflicts.push(MergeConflict {
                            path,
                            reason: MergeConflictReason::Binary,
                            hunks: Vec::new(),
                            marked: None,
                        });
                        return Ok(());
                    };
                    let mut options = MergeOptions::new();
                    options
                        .set_conflict_style(ConflictStyle::Diff3)
                        .set_incomplete_hunk_style(IncompleteHunkStyle::Git);
                    match options.merge(base_text, our_text, their_text) {
                        Ok(merged) => {
                            files.push(MergeFile {
                                path,
                                content: MergeContent::File(merged.into_bytes()),
                                mode,
                            });
                            Ok(())
                        }
                        Err(marked) => {
                            let hunks = parse_hunks(&marked)?;
                            conflicts.push(MergeConflict {
                                path,
                                reason: MergeConflictReason::Content,
                                hunks,
                                marked: Some(marked),
                            });
                            Ok(())
                        }
                    }
                }
                (MergeContent::Symlink(_), MergeContent::Symlink(_), MergeContent::Symlink(_)) => {
                    conflicts.push(MergeConflict {
                        path,
                        reason: MergeConflictReason::Content,
                        hunks: Vec::new(),
                        marked: None,
                    });
                    Ok(())
                }
                _ => {
                    conflicts.push(MergeConflict {
                        path,
                        reason: MergeConflictReason::Type,
                        hunks: Vec::new(),
                        marked: None,
                    });
                    Ok(())
                }
            }
        }
    }
}

fn push_file(files: &mut Vec<MergeFile>, path: PathBuf, loaded: &Loaded) {
    files.push(MergeFile {
        path,
        content: loaded.content.clone(),
        mode: loaded.mode,
    });
}

fn same(left: &Loaded, right: &Loaded) -> bool {
    left.mode == right.mode && left.content == right.content
}

fn merge_mode(base: u32, ours: u32, theirs: u32) -> Option<u32> {
    if ours == theirs {
        Some(ours)
    } else if ours == base {
        Some(theirs)
    } else if theirs == base {
        Some(ours)
    } else {
        None
    }
}

fn parse_hunks(marked: &str) -> Result<Vec<MergeHunk>, SkillStoreError> {
    const START: &str = "<<<<<<< ours";
    const MIDDLE: &str = "||||||| original";
    const SEPARATOR: &str = "=======";
    const END: &str = ">>>>>>> theirs";
    let lines: Vec<&str> = marked.split_inclusive('\n').collect();
    let mut hunks = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if marker(lines[index], START) {
            index += 1;
            let ours = collect_lines(&lines, &mut index, MIDDLE)?;
            let base = collect_lines(&lines, &mut index, SEPARATOR)?;
            let theirs = collect_lines(&lines, &mut index, END)?;
            hunks.push(MergeHunk { base, ours, theirs });
        } else if is_marker(lines[index]) {
            return Err(SkillStoreError::CorruptData(
                "合并稿的冲突标记不成对".to_owned(),
            ));
        } else {
            index += 1;
        }
    }
    if hunks.is_empty() {
        return Err(SkillStoreError::CorruptData(
            "合并失败但没读到冲突区间".to_owned(),
        ));
    }
    Ok(hunks)
}

fn collect_lines(lines: &[&str], index: &mut usize, end: &str) -> Result<String, SkillStoreError> {
    let start = *index;
    while *index < lines.len() {
        if marker(lines[*index], end) {
            let text = lines[start..*index].concat();
            *index += 1;
            return Ok(text);
        }
        *index += 1;
    }
    Err(SkillStoreError::CorruptData(
        "合并稿的冲突区间没有结束标记".to_owned(),
    ))
}

fn marker(line: &str, expected: &str) -> bool {
    line.trim_end_matches(['\r', '\n']) == expected
}

fn is_marker(line: &str) -> bool {
    marker(line, "<<<<<<< ours")
        || marker(line, "||||||| original")
        || marker(line, "=======")
        || marker(line, ">>>>>>> theirs")
}

fn has_conflict_marker(bytes: &[u8]) -> bool {
    String::from_utf8_lossy(bytes).lines().any(|line| {
        let line = line.trim_end_matches('\r');
        line == "<<<<<<< ours" || line == "||||||| original" || line == ">>>>>>> theirs"
    })
}

fn validate_relative(path: &Path) -> Result<(), SkillStoreError> {
    if path.as_os_str().is_empty()
        || path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::CurDir
                    | Component::ParentDir
                    | Component::RootDir
                    | Component::Prefix(_)
            )
        })
    {
        return Err(SkillStoreError::UnsafeMergePath(path.to_path_buf()));
    }
    Ok(())
}

fn sort_plan(files: &mut [MergeFile], conflicts: &mut [MergeConflict]) {
    files.sort_by(|left, right| path_bytes(&left.path).cmp(path_bytes(&right.path)));
    conflicts.sort_by(|left, right| path_bytes(&left.path).cmp(path_bytes(&right.path)));
}

fn path_bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_bytes()
}

fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    OsString::from_vec(bytes.to_vec()).into()
}

#[cfg(test)]
#[path = "merge_tests.rs"]
mod tests;

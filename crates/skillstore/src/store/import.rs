//! 导入落库：把取来的包复制进数据目录、识别候选、收草稿、装原件。
//!
//! 联网取包不在这个模块；Kind 工具把本地目录交进来，这里只认本地包。

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::SkillStoreError;
use crate::import::{
    ImportChoice, ImportDraft, ImportEntryKind, ImportFile, ImportFilePreview, ImportPreview,
    ImportSelection, ImportSkill, InstalledImport, MAX_IMPORT_PREVIEW,
};
use crate::model::{Place, SourceKind};
use crate::tree;
use crate::upstream::SourceSpec;

use super::{SkillStore, insert_local_origin, is_skill_slug, origins_root, path_text, size_to_db};

impl SkillStore {
    /// 把一个本地包复制进导入临时目录，扫出候选技能；原目录不动。
    pub fn start_import(
        &self,
        source: SourceSpec,
        package: &Path,
        at: i64,
    ) -> Result<ImportPreview, SkillStoreError> {
        let package = std::path::absolute(package)?;
        if !package.is_dir() {
            return Err(SkillStoreError::NotDirectory(package));
        }
        let mut conn = self.lock();
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute(
            "INSERT INTO skill_import \
             (status, source_kind, repo, path, git_ref, commit_sha, license, package_path, created_at) \
             VALUES ('preview', ?1, ?2, ?3, ?4, ?5, ?6, '', ?7)",
            params![
                source.kind.as_str(),
                source.repo.as_deref(),
                source.path.as_deref(),
                source.git_ref.as_deref(),
                source.commit.as_deref(),
                source.license.as_deref(),
                at
            ],
        )?;
        let import_id = transaction.last_insert_rowid();
        transaction.commit()?;
        drop(conn);

        let destination = self.import_package_path(import_id);
        let result = (|| -> Result<ImportPreview, SkillStoreError> {
            tree::copy_tree(&package, &destination)?;
            {
                let conn = self.lock();
                conn.execute(
                    "UPDATE skill_import SET package_path = ?1 WHERE id = ?2",
                    params![path_text(&destination)?, import_id],
                )?;
            }
            let entries = scan_entries(&destination)?;
            self.insert_import_entries(import_id, &entries, at)?;
            self.import_preview(import_id)?
                .ok_or(SkillStoreError::ImportNotFound(import_id))
        })();
        if result.is_err() {
            let conn = self.lock();
            discard_import_in(&conn, import_id)?;
            drop(conn);
            tree::remove_path(&destination)?;
        }
        result
    }

    /// 最近一条还没装完的导入；页面打开时用它接上 Kind 取来的预览。
    pub fn latest_pending_import(&self) -> Result<Option<i64>, SkillStoreError> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id FROM skill_import WHERE status = 'preview' ORDER BY id DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(SkillStoreError::from)
    }

    /// 读一次预览。
    pub fn import_preview(&self, import_id: i64) -> Result<Option<ImportPreview>, SkillStoreError> {
        let conn = self.lock();
        let Some(head) = conn
            .query_row(
                "SELECT status, source_kind, repo, path, git_ref, commit_sha, license, \
                 package_path, created_at FROM skill_import WHERE id = ?1",
                params![import_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, i64>(8)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        let (status, kind_text, repo, path, git_ref, commit, license, package_path, created_at) =
            head;
        let kind = SourceKind::parse(&kind_text).ok_or_else(|| {
            SkillStoreError::CorruptData(format!("导入来源种类不认识: {kind_text}"))
        })?;
        let source = SourceSpec {
            kind,
            repo,
            path,
            git_ref,
            commit,
            license,
        };
        let mut statement = conn.prepare(
            "SELECT id, scope_path, entry_file, entry_kind, suggested_name, draft_name, \
             draft_when, draft_json FROM skill_import_entry WHERE import_id = ?1 ORDER BY id",
        )?;
        let entries = statement.query_map(params![import_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })?;
        let mut skills = Vec::new();
        for entry in entries {
            let (
                entry_id,
                scope_path,
                entry_file,
                entry_kind,
                suggested_name,
                draft_name,
                draft_when,
                draft_json,
            ) = entry?;
            let kind = ImportEntryKind::parse(&entry_kind).ok_or_else(|| {
                SkillStoreError::CorruptData(format!("导入入口种类不认识: {entry_kind}"))
            })?;
            let files = import_files_in(&conn, entry_id)?;
            let total_bytes = files.iter().map(|file| file.size).sum();
            let draft = if draft_name.is_some() || draft_when.is_some() || draft_json.is_some() {
                Some(ImportDraft {
                    name: draft_name,
                    when_text: draft_when,
                    json: draft_json.unwrap_or_else(|| "{}".to_owned()),
                })
            } else {
                None
            };
            skills.push(ImportSkill {
                id: entry_id,
                scope_path: path_from_text(&scope_path),
                entry_file: path_from_text(&entry_file),
                kind,
                suggested_name,
                files,
                total_bytes,
                draft,
            });
        }
        Ok(Some(ImportPreview {
            id: import_id,
            source,
            package_path: path_from_text(&package_path),
            created_at,
            installed: status == "installed",
            skills,
        }))
    }

    /// Kind 写完 name/when/其余草稿后落库。
    pub fn save_import_draft(
        &self,
        import_id: i64,
        skill_id: i64,
        draft: ImportDraft,
        _at: i64,
    ) -> Result<(), SkillStoreError> {
        if let Some(name) = draft.name.as_deref()
            && !name.trim().is_empty()
            && !is_skill_slug(name.trim())
        {
            return Err(SkillStoreError::ImportDraftIncomplete(
                skill_id,
                format!("名字不是 kebab-case: {name}"),
            ));
        }
        if let Some(when) = draft.when_text.as_deref()
            && when.trim().is_empty()
        {
            return Err(SkillStoreError::ImportDraftIncomplete(
                skill_id,
                "什么时候用是空的".to_owned(),
            ));
        }
        let conn = self.lock();
        let status: Option<String> = conn
            .query_row(
                "SELECT status FROM skill_import WHERE id = ?1",
                params![import_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(status) = status else {
            return Err(SkillStoreError::ImportNotFound(import_id));
        };
        if status != "preview" {
            return Err(SkillStoreError::ImportInstalled(import_id));
        }
        let updated = conn.execute(
            "UPDATE skill_import_entry SET draft_name = ?1, draft_when = ?2, draft_json = ?3 \
             WHERE id = ?4 AND import_id = ?5",
            params![
                draft.name.map(|name| name.trim().to_owned()),
                draft.when_text.map(|when| when.trim().to_owned()),
                if draft.json.trim().is_empty() {
                    "{}".to_owned()
                } else {
                    draft.json
                },
                skill_id,
                import_id
            ],
        )?;
        if updated == 0 {
            return Err(SkillStoreError::ImportSkillNotFound(skill_id));
        }
        Ok(())
    }

    /// 按需读一个预览文件；二进制/超过 256KiB/符号链接只回元数据。
    pub fn import_file_preview(
        &self,
        import_id: i64,
        skill_id: i64,
        path: &Path,
    ) -> Result<ImportFilePreview, SkillStoreError> {
        let preview = self
            .import_preview(import_id)?
            .ok_or(SkillStoreError::ImportNotFound(import_id))?;
        let skill = preview
            .skills
            .iter()
            .find(|skill| skill.id == skill_id)
            .ok_or(SkillStoreError::ImportSkillNotFound(skill_id))?;
        let Some(file) = skill.files.iter().find(|file| file.path == path) else {
            return Err(SkillStoreError::ImportFileNotFound(path.to_path_buf()));
        };
        let mut result = ImportFilePreview {
            path: file.path.clone(),
            size: file.size,
            executable: file.executable,
            binary: file.binary,
            symlink: file.symlink,
            previewable: file.previewable,
            text: None,
        };
        if file.previewable {
            let full = preview
                .package_path
                .join(&skill.scope_path)
                .join(&file.path);
            if let Ok(bytes) = fs::read(&full)
                && let Ok(text) = String::from_utf8(bytes)
            {
                result.text = Some(text);
            }
        }
        Ok(result)
    }

    /// 装选中的候选；每个候选一种同名处理。
    pub fn install_import(
        &self,
        import_id: i64,
        selections: &[ImportSelection],
        at: i64,
    ) -> Result<Vec<InstalledImport>, SkillStoreError> {
        let preview = self
            .import_preview(import_id)?
            .ok_or(SkillStoreError::ImportNotFound(import_id))?;
        if preview.installed {
            return Err(SkillStoreError::ImportInstalled(import_id));
        }
        if selections.is_empty() {
            return Ok(Vec::new());
        }
        let mut planned = Vec::new();
        let mut names = std::collections::BTreeSet::new();
        for selection in selections {
            let skill = preview
                .skills
                .iter()
                .find(|skill| skill.id == selection.skill_id)
                .ok_or(SkillStoreError::ImportSkillNotFound(selection.skill_id))?;
            let draft = skill.draft.as_ref().ok_or_else(|| {
                SkillStoreError::ImportDraftIncomplete(skill.id, "还没补名字".to_owned())
            })?;
            let draft_name = draft
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .ok_or_else(|| {
                    SkillStoreError::ImportDraftIncomplete(skill.id, "缺名字".to_owned())
                })?;
            if !is_skill_slug(draft_name) {
                return Err(SkillStoreError::ImportDraftIncomplete(
                    skill.id,
                    format!("名字不是 kebab-case: {draft_name}"),
                ));
            }
            let when = draft
                .when_text
                .as_deref()
                .map(str::trim)
                .filter(|when| !when.is_empty())
                .ok_or_else(|| {
                    SkillStoreError::ImportDraftIncomplete(
                        skill.id,
                        "缺什么时候用，不能勾".to_owned(),
                    )
                })?;
            let final_name = match selection.choice {
                ImportChoice::New => selection
                    .final_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .unwrap_or(draft_name)
                    .to_owned(),
                ImportChoice::SaveAs => selection
                    .final_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| {
                        SkillStoreError::ImportDraftIncomplete(
                            skill.id,
                            "另存一份要给新名字".to_owned(),
                        )
                    })?
                    .to_owned(),
                ImportChoice::NewVersion => draft_name.to_owned(),
            };
            if !is_skill_slug(&final_name) {
                return Err(SkillStoreError::ImportDraftIncomplete(
                    skill.id,
                    format!("目标名字不是 kebab-case: {final_name}"),
                ));
            }
            let origin_exists = self.origin(&final_name)?.is_some();
            match selection.choice {
                ImportChoice::New | ImportChoice::SaveAs if origin_exists => {
                    return Err(SkillStoreError::ImportNameTaken(final_name));
                }
                ImportChoice::NewVersion if !origin_exists => {
                    return Err(SkillStoreError::ImportDraftIncomplete(
                        skill.id,
                        format!("作为新版本要已有原件: {final_name}"),
                    ));
                }
                ImportChoice::New | ImportChoice::SaveAs | ImportChoice::NewVersion => {}
            }
            if !names.insert(final_name.clone()) {
                return Err(SkillStoreError::ImportDraftIncomplete(
                    skill.id,
                    format!("同一次导入里重复的目标名字: {final_name}"),
                ));
            }
            planned.push((
                selection.clone(),
                skill.clone(),
                final_name,
                when.to_owned(),
            ));
        }

        let mut installed = Vec::new();
        for (selection, skill, final_name, when) in planned {
            let content = preview.package_path.join(&skill.scope_path);
            match selection.choice {
                ImportChoice::New | ImportChoice::SaveAs => {
                    let version = self.install_new_origin(
                        &final_name,
                        &content,
                        &skill.entry_file,
                        &when,
                        &preview.source,
                        at,
                    )?;
                    let copy_id = if selection.choice == ImportChoice::SaveAs {
                        Some(self.create_copy(&final_name, Place::Personal, at)?.id)
                    } else {
                        None
                    };
                    installed.push(InstalledImport {
                        origin_id: final_name,
                        version,
                        choice: selection.choice,
                        copy_id,
                        pending_upstream_id: None,
                    });
                }
                ImportChoice::NewVersion => {
                    let record = self.record_import_version(
                        &final_name,
                        &content,
                        import_version_label(&preview.source),
                        "导入了一个新版本",
                        at,
                    )?;
                    installed.push(InstalledImport {
                        origin_id: final_name,
                        version: record.to_version,
                        choice: selection.choice,
                        copy_id: None,
                        pending_upstream_id: Some(record.id),
                    });
                }
            }
        }
        let conn = self.lock();
        conn.execute(
            "UPDATE skill_import SET status = 'installed' WHERE id = ?1",
            params![import_id],
        )?;
        Ok(installed)
    }

    fn install_new_origin(
        &self,
        name: &str,
        content: &Path,
        entry_file: &Path,
        when_text: &str,
        source: &SourceSpec,
        at: i64,
    ) -> Result<u32, SkillStoreError> {
        let destination = origins_root(&self.data_dir).join(name);
        if fs::symlink_metadata(&destination).is_ok() {
            return Err(SkillStoreError::ImportNameTaken(name.to_owned()));
        }
        tree::copy_tree(content, &destination)?;
        let whole_hash = tree::tree_hash(&destination)?;
        let entry = path_text(entry_file)?;
        let conn = self.lock();
        insert_local_origin(&conn, name, &destination, &whole_hash, &entry, true, at)?;
        drop(conn);
        self.set_source(name, source.clone(), at)?;
        let version_label = import_version_label(source);
        let conn = self.lock();
        conn.execute(
            "UPDATE skill_origin SET version_label = ?1, when_text = ?2 WHERE id = ?3",
            params![version_label, when_text, name],
        )?;
        Ok(1)
    }

    fn import_package_path(&self, import_id: i64) -> PathBuf {
        self.data_dir
            .join(crate::SKILL_RECORDS_DIR)
            .join("import")
            .join(import_id.to_string())
            .join("package")
    }

    fn insert_import_entries(
        &self,
        import_id: i64,
        entries: &[EntrySpec],
        at: i64,
    ) -> Result<(), SkillStoreError> {
        let mut conn = self.lock();
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for entry in entries {
            transaction.execute(
                "INSERT INTO skill_import_entry \
                 (import_id, scope_path, entry_file, entry_kind, suggested_name, \
                  draft_name, draft_when, draft_json, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, NULL, ?6)",
                params![
                    import_id,
                    path_text(&entry.scope)?,
                    path_text(&entry.entry_file)?,
                    entry.kind.as_str(),
                    entry.suggested_name.as_deref(),
                    at
                ],
            )?;
            let entry_id = transaction.last_insert_rowid();
            for file in &entry.files {
                transaction.execute(
                    "INSERT INTO skill_import_file \
                     (import_id, entry_id, path, size, executable, binary, symlink) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        import_id,
                        entry_id,
                        file.path.as_os_str().as_bytes().to_vec(),
                        size_to_db(file.size)?,
                        i64::from(u8::from(file.executable)),
                        i64::from(u8::from(file.binary)),
                        i64::from(u8::from(file.symlink))
                    ],
                )?;
            }
        }
        transaction.commit()?;
        Ok(())
    }
}

fn discard_import_in(connection: &Connection, import_id: i64) -> Result<(), SkillStoreError> {
    connection.execute(
        "DELETE FROM skill_import_file WHERE import_id = ?1",
        params![import_id],
    )?;
    connection.execute(
        "DELETE FROM skill_import_entry WHERE import_id = ?1",
        params![import_id],
    )?;
    connection.execute("DELETE FROM skill_import WHERE id = ?1", params![import_id])?;
    Ok(())
}

fn import_files_in(
    connection: &Connection,
    entry_id: i64,
) -> Result<Vec<ImportFile>, SkillStoreError> {
    let mut statement = connection.prepare(
        "SELECT path, size, executable, binary, symlink FROM skill_import_file \
         WHERE entry_id = ?1 ORDER BY path",
    )?;
    let rows = statement.query_map(params![entry_id], |row| {
        let size = u64::try_from(row.get::<_, i64>(1)?)
            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(1, 0))?;
        let binary = row.get::<_, i64>(3)? != 0;
        let symlink = row.get::<_, i64>(4)? != 0;
        Ok(ImportFile {
            path: path_from_blob(row.get::<_, Vec<u8>>(0)?),
            size,
            executable: row.get::<_, i64>(2)? != 0,
            binary,
            symlink,
            previewable: !binary && !symlink && size <= MAX_IMPORT_PREVIEW as u64,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn import_version_label(source: &SourceSpec) -> &'static str {
    match source.kind {
        SourceKind::GithubRelease => "release",
        SourceKind::Tag => "tag",
        SourceKind::Branch => "branch",
        SourceKind::Commit => "commit",
        SourceKind::Bundled => "bundled",
        SourceKind::Plugin => "plugin",
        SourceKind::Local | SourceKind::KindWritten => "local",
    }
}

struct EntrySpec {
    scope: PathBuf,
    entry_file: PathBuf,
    kind: ImportEntryKind,
    suggested_name: Option<String>,
    files: Vec<ScanFile>,
}

struct ScanFile {
    path: PathBuf,
    size: u64,
    executable: bool,
    binary: bool,
    symlink: bool,
}

fn scan_entries(package: &Path) -> Result<Vec<EntrySpec>, SkillStoreError> {
    if package.join("SKILL.md").is_file() {
        return Ok(vec![skill_entry(package, Path::new(""))?]);
    }
    let mut directories = Vec::new();
    collect_skill_dirs(package, Path::new(""), &mut directories)?;
    if !directories.is_empty() {
        let mut entries = Vec::new();
        for relative in directories {
            entries.push(skill_entry(package, &relative)?);
        }
        return Ok(entries);
    }
    if package.join("README.md").is_file() {
        return Ok(vec![readme_entry(
            package,
            Path::new("README.md"),
            ImportEntryKind::Readme,
        )?]);
    }
    let mut markdown = Vec::new();
    for entry in fs::read_dir(package)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file()
            && matches!(
                path.extension().and_then(OsStr::to_str),
                Some("md") | Some("mdc")
            )
        {
            markdown.push(path.file_name().unwrap_or_default().to_owned());
        }
    }
    if markdown.len() == 1 {
        let name = PathBuf::from(markdown.remove(0));
        return Ok(vec![readme_entry(
            package,
            &name,
            ImportEntryKind::Markdown,
        )?]);
    }
    Err(SkillStoreError::NoSkillEntry(package.to_path_buf()))
}

fn collect_skill_dirs(
    package: &Path,
    relative: &Path,
    directories: &mut Vec<PathBuf>,
) -> Result<(), SkillStoreError> {
    let directory = package.join(relative);
    let mut children = Vec::new();
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == OsStr::new(".git") || name.to_string_lossy().starts_with('.') {
            continue;
        }
        if entry.file_type()?.is_dir() {
            children.push(relative.join(name));
        }
    }
    children.sort();
    for child in children {
        if package.join(&child).join("SKILL.md").is_file() {
            directories.push(child);
        } else {
            collect_skill_dirs(package, &child, directories)?;
        }
    }
    Ok(())
}

fn skill_entry(package: &Path, relative: &Path) -> Result<EntrySpec, SkillStoreError> {
    let scope = relative.to_path_buf();
    let entry_file = PathBuf::from("SKILL.md");
    let suggested_name = relative
        .file_name()
        .and_then(OsStr::to_str)
        .filter(|name| is_skill_slug(name))
        .map(str::to_owned);
    let files = scan_scope(package, &scope)?;
    Ok(EntrySpec {
        scope,
        entry_file,
        kind: ImportEntryKind::SkillMd,
        suggested_name,
        files,
    })
}

fn readme_entry(
    package: &Path,
    entry_file: &Path,
    kind: ImportEntryKind,
) -> Result<EntrySpec, SkillStoreError> {
    let suggested_name = entry_file
        .file_stem()
        .and_then(OsStr::to_str)
        .filter(|name| is_skill_slug(name))
        .map(str::to_owned);
    let files = scan_scope(package, Path::new(""))?;
    Ok(EntrySpec {
        scope: PathBuf::new(),
        entry_file: entry_file.to_path_buf(),
        kind,
        suggested_name,
        files,
    })
}

fn scan_scope(package: &Path, scope: &Path) -> Result<Vec<ScanFile>, SkillStoreError> {
    let mut files = Vec::new();
    scan_dir(package, scope, Path::new(""), &mut files)?;
    Ok(files)
}

fn scan_dir(
    package: &Path,
    scope: &Path,
    relative: &Path,
    files: &mut Vec<ScanFile>,
) -> Result<(), SkillStoreError> {
    let directory = package.join(scope).join(relative);
    let mut children = Vec::new();
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == OsStr::new(".git") {
            continue;
        }
        children.push((name, entry.path()));
    }
    children.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    for (name, path) in children {
        let child = relative.join(&name);
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            files.push(ScanFile {
                path: child,
                size: 0,
                executable: false,
                binary: false,
                symlink: true,
            });
        } else if metadata.is_dir() {
            scan_dir(package, scope, &child, files)?;
        } else if metadata.is_file() {
            let bytes = fs::read(&path)?;
            files.push(ScanFile {
                path: child,
                size: metadata.len(),
                executable: metadata.permissions().mode() & 0o111 != 0,
                binary: bytes.contains(&0) || std::str::from_utf8(&bytes).is_err(),
                symlink: false,
            });
        }
    }
    Ok(())
}

fn path_from_text(text: &str) -> PathBuf {
    PathBuf::from(text)
}

fn path_from_blob(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(bytes).into()
}

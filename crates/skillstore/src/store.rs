//! 技能库：一个 SQLite 连接放在锁后；内容是真文件夹，版本快照另存。
//!
//! 写入只有这几个入口：登记本地原件、建复制版、记改动、撤销、记加载/打回、写说明。
//! 所有入口拿 `SkillStore` 的锁；一次写要么全进库，要么全不进。

use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::SkillStoreError;
use crate::model::{
    Change, ChangeAction, ChangeFrom, ChangeInput, Copy, CopyVersion, FileChange, JudgedBy,
    LocalRoot, ObjectNote, Origin, OriginVersion, Place, Registration, SkillUse, SourceKind,
    UndoOutcome, UndoRecord, UsageStats, UsageTarget,
};
use crate::tree::{self, FileMeta};

mod act;
mod import;
mod merge;
mod remove;
mod upstream;

pub use upstream::MergeSource;

/// 元数据文件名，放在数据目录根。
pub const SKILLS_DB_FILE: &str = "skills.sqlite";
/// 原件文件夹的名字（数据目录下）。
pub const SKILLS_DIR: &str = "skills";
/// 复制版文件夹的名字（数据目录下）。
pub const SKILL_COPIES_DIR: &str = "skill-copies";
/// 版本快照文件夹的名字（数据目录下）。
pub const SKILL_RECORDS_DIR: &str = "skill-records";
/// 快照里原件那一层。
pub const ORIGIN_RECORDS_DIR: &str = "origin";
/// 快照里复制版那一层。
pub const COPY_RECORDS_DIR: &str = "copy";
/// 技能入口文件名。
pub const SKILL_FILE: &str = "SKILL.md";
/// 库结构版本；只增，旧程序不打开新库。
pub const SCHEMA_VERSION: i64 = 8;

const CREATE_TABLES: &str = "
CREATE TABLE IF NOT EXISTS skill_origin (
    id TEXT PRIMARY KEY,
    content_path TEXT NOT NULL,
    source_kind TEXT NOT NULL,
    version INTEGER NOT NULL,
    version_label TEXT NOT NULL,
    whole_hash TEXT NOT NULL,
    managed INTEGER NOT NULL,
    note_text TEXT,
    note_written_at INTEGER,
    registered_at INTEGER NOT NULL,
    entry_file TEXT,
    when_text TEXT
);
CREATE TABLE IF NOT EXISTS skill_origin_version (
    origin_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    whole_hash TEXT NOT NULL,
    version_label TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (origin_id, version)
);
CREATE TABLE IF NOT EXISTS skill_copy (
    id TEXT PRIMARY KEY,
    origin_id TEXT NOT NULL,
    slug TEXT NOT NULL,
    place_kind TEXT NOT NULL CHECK (place_kind IN ('personal','project')),
    project_id TEXT NOT NULL DEFAULT '',
    content_path TEXT NOT NULL,
    version INTEGER NOT NULL,
    next_version INTEGER NOT NULL,
    base_origin_version INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (origin_id, place_kind, project_id)
);
CREATE TABLE IF NOT EXISTS skill_copy_version (
    copy_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    whole_hash TEXT NOT NULL,
    base_origin_version INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (copy_id, version)
);
CREATE TABLE IF NOT EXISTS skill_change (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    copy_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    previous_version INTEGER NOT NULL,
    what TEXT NOT NULL,
    why TEXT NOT NULL,
    from_kind TEXT NOT NULL CHECK (from_kind IN ('user_said','kind_asked')),
    reference TEXT,
    at INTEGER NOT NULL,
    UNIQUE (copy_id, version)
);
CREATE TABLE IF NOT EXISTS skill_change_file (
    change_id INTEGER NOT NULL,
    path BLOB NOT NULL,
    action TEXT NOT NULL CHECK (action IN ('added','modified','deleted','permission')),
    before_hash TEXT,
    after_hash TEXT,
    before_size INTEGER,
    after_size INTEGER,
    before_executable INTEGER,
    after_executable INTEGER,
    before_target BLOB,
    after_target BLOB
);
CREATE INDEX IF NOT EXISTS skill_change_file_by_change ON skill_change_file(change_id);
CREATE TABLE IF NOT EXISTS skill_change_undo (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    copy_id TEXT NOT NULL,
    change_id INTEGER NOT NULL,
    what TEXT NOT NULL,
    why TEXT NOT NULL,
    from_kind TEXT NOT NULL,
    reference TEXT,
    from_version INTEGER NOT NULL,
    to_version INTEGER NOT NULL,
    at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS skill_use (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    target_kind TEXT NOT NULL CHECK (target_kind IN ('origin','copy')),
    target_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    attempt_id TEXT NOT NULL,
    task_id TEXT,
    event TEXT NOT NULL CHECK (event IN ('loaded','returned')),
    judged_by TEXT CHECK (judged_by IS NULL OR judged_by IN ('gate','user')),
    at INTEGER NOT NULL,
    UNIQUE (attempt_id, target_kind, target_id, version, event)
);
CREATE INDEX IF NOT EXISTS skill_use_target ON skill_use(target_kind, target_id, version, event);
CREATE TABLE IF NOT EXISTS skill_source (
    origin_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    repo TEXT,
    path TEXT,
    git_ref TEXT,
    commit_sha TEXT,
    license TEXT,
    seen_commit TEXT,
    checked_at INTEGER,
    last_error TEXT
);
CREATE TABLE IF NOT EXISTS skill_upstream (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    origin_id TEXT NOT NULL,
    from_version INTEGER NOT NULL,
    to_version INTEGER NOT NULL,
    from_commit TEXT,
    to_commit TEXT,
    version_label TEXT NOT NULL,
    release_label TEXT,
    tag TEXT,
    title TEXT NOT NULL,
    notes TEXT NOT NULL,
    to_hash TEXT NOT NULL,
    risky INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending','superseded','accepted','rejected')),
    checked_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS skill_upstream_pending ON skill_upstream(origin_id, status);
CREATE TABLE IF NOT EXISTS skill_upstream_file (
    upstream_id INTEGER NOT NULL,
    path BLOB NOT NULL,
    action TEXT NOT NULL,
    before_hash TEXT,
    after_hash TEXT,
    before_size INTEGER,
    after_size INTEGER,
    before_executable INTEGER,
    after_executable INTEGER,
    before_target BLOB,
    after_target BLOB,
    risky INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS skill_upstream_file_by_upstream ON skill_upstream_file(upstream_id);
CREATE TABLE IF NOT EXISTS skill_upstream_touch (
    upstream_id INTEGER NOT NULL,
    copy_id TEXT NOT NULL,
    place_kind TEXT NOT NULL,
    project_id TEXT NOT NULL DEFAULT '',
    path BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS skill_upstream_touch_by_upstream ON skill_upstream_touch(upstream_id);
CREATE TABLE IF NOT EXISTS skill_upstream_check (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    origin_id TEXT NOT NULL,
    checked_at INTEGER NOT NULL,
    ok INTEGER NOT NULL,
    outcome TEXT NOT NULL,
    error TEXT,
    seen_commit TEXT
);
CREATE INDEX IF NOT EXISTS skill_upstream_check_by_origin ON skill_upstream_check(origin_id);
CREATE TABLE IF NOT EXISTS skill_import (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    status TEXT NOT NULL CHECK (status IN ('preview','installed','discarded')),
    source_kind TEXT NOT NULL,
    repo TEXT,
    path TEXT,
    git_ref TEXT,
    commit_sha TEXT,
    license TEXT,
    package_path TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS skill_import_entry (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    import_id INTEGER NOT NULL,
    scope_path TEXT NOT NULL,
    entry_file TEXT NOT NULL,
    entry_kind TEXT NOT NULL CHECK (entry_kind IN ('skill_md','readme','markdown')),
    suggested_name TEXT,
    draft_name TEXT,
    draft_when TEXT,
    draft_json TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS skill_import_entry_by_import ON skill_import_entry(import_id);
CREATE TABLE IF NOT EXISTS skill_import_file (
    import_id INTEGER NOT NULL,
    entry_id INTEGER NOT NULL,
    path BLOB NOT NULL,
    size INTEGER NOT NULL,
    executable INTEGER NOT NULL,
    binary INTEGER NOT NULL,
    symlink INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS skill_import_file_by_entry ON skill_import_file(entry_id);
CREATE TABLE IF NOT EXISTS skill_act (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    owner_kind TEXT NOT NULL CHECK (owner_kind IN ('origin','copy')),
    owner_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    kind TEXT NOT NULL,
    what TEXT NOT NULL,
    when_text TEXT,
    file BLOB,
    quote TEXT NOT NULL,
    runs_json TEXT NOT NULL,
    model TEXT,
    stale INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS skill_act_owner ON skill_act(owner_kind, owner_id, version);
CREATE UNIQUE INDEX IF NOT EXISTS skill_act_unique ON skill_act(owner_kind, owner_id, version, file, quote);
CREATE TABLE IF NOT EXISTS skill_act_reject (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    owner_kind TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    file BLOB,
    quote TEXT NOT NULL,
    reason TEXT NOT NULL,
    at INTEGER NOT NULL,
    UNIQUE (owner_kind, owner_id, version, file, quote, reason)
);
CREATE TABLE IF NOT EXISTS skill_upstream_decision (
    upstream_id INTEGER NOT NULL,
    place_kind TEXT NOT NULL CHECK (place_kind IN ('origin','personal','project')),
    project_id TEXT NOT NULL DEFAULT '',
    choice TEXT NOT NULL CHECK (choice IN ('update_keep','replace','skip','never')),
    at INTEGER NOT NULL,
    UNIQUE (upstream_id, place_kind, project_id)
);
CREATE TABLE IF NOT EXISTS skill_upstream_never (
    origin_id TEXT NOT NULL,
    place_kind TEXT NOT NULL CHECK (place_kind IN ('origin','personal','project')),
    project_id TEXT NOT NULL DEFAULT '',
    at INTEGER NOT NULL,
    UNIQUE (origin_id, place_kind, project_id)
);
CREATE TABLE IF NOT EXISTS skill_write (
    request_id TEXT PRIMARY KEY,
    method TEXT NOT NULL,
    response_json TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS skill_copy_pin (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    origin_id TEXT NOT NULL,
    copy_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    reason TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS skill_upstream_pin (
    upstream_id INTEGER NOT NULL,
    place_kind TEXT NOT NULL CHECK (place_kind IN ('origin','personal','project')),
    project_id TEXT NOT NULL DEFAULT '',
    reason TEXT NOT NULL,
    at INTEGER NOT NULL,
    UNIQUE (upstream_id, place_kind, project_id)
);
";

const SELECT_ORIGIN: &str = "SELECT id, content_path, source_kind, version, version_label, \
     whole_hash, managed, note_text, note_written_at, registered_at, entry_file, when_text FROM skill_origin";

const SELECT_COPY: &str = "SELECT id, origin_id, slug, place_kind, project_id, content_path, \
     version, next_version, base_origin_version, created_at FROM skill_copy";

/// 技能库。元数据在 `<数据目录>/skills.sqlite`，内容在数据目录下的真文件夹。
pub struct SkillStore {
    data_dir: PathBuf,
    conn: Mutex<Connection>,
}

impl SkillStore {
    /// 打开（或建）技能库；没有就建表，库比程序新就拒绝打开。
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self, SkillStoreError> {
        fs::create_dir_all(data_dir.as_ref())?;
        let data_dir = std::path::absolute(data_dir.as_ref())?;
        let conn = Connection::open(data_dir.join(SKILLS_DB_FILE))?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(SkillStoreError::SchemaTooNew {
                found: version,
                supported: SCHEMA_VERSION,
            });
        }
        let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(SkillStoreError::CorruptData(format!(
                "journal_mode={mode}，期望 wal"
            )));
        }
        conn.execute_batch("PRAGMA synchronous=FULL;")?;
        conn.execute_batch(CREATE_TABLES)?;
        if version > 0 && version < SCHEMA_VERSION {
            ensure_column(
                &conn,
                "skill_origin",
                "entry_file",
                "ALTER TABLE skill_origin ADD COLUMN entry_file TEXT",
            )?;
            ensure_column(
                &conn,
                "skill_origin",
                "when_text",
                "ALTER TABLE skill_origin ADD COLUMN when_text TEXT",
            )?;
        }
        if version < SCHEMA_VERSION {
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        Ok(Self {
            data_dir,
            conn: Mutex::new(conn),
        })
    }

    /// 数据目录的绝对路径。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// 登记一个本地技能根里的原件：只记路径和整份 hash，不复制内容、不搬家。
    ///
    /// 根的顺序就是优先级：同一个名字先在前面根里出现，后面的根跳过。外部只读根
    /// 用 `LocalRoot { managed: false }`；它们不能建个人复制版。
    pub fn register_local_origins(
        &self,
        roots: &[LocalRoot],
        at: i64,
    ) -> Result<Registration, SkillStoreError> {
        let mut registration = Registration::default();
        let conn = self.lock();
        for root in roots {
            let root_path = match std::path::absolute(&root.path) {
                Ok(path) => path,
                Err(error) => {
                    registration
                        .errors
                        .push((root.path.clone(), error.to_string()));
                    continue;
                }
            };
            if !root_path.is_dir() {
                registration.skipped.push(root_path);
                continue;
            }
            let mut children: Vec<PathBuf> = match fs::read_dir(&root_path) {
                Ok(entries) => entries
                    .map(|entry| entry.map(|entry| entry.path()))
                    .collect::<Result<_, std::io::Error>>()?,
                Err(error) => {
                    registration
                        .errors
                        .push((root_path.clone(), error.to_string()));
                    continue;
                }
            };
            children.sort_by(|left, right| {
                left.file_name()
                    .map(|name| name.as_bytes().to_vec())
                    .cmp(&right.file_name().map(|name| name.as_bytes().to_vec()))
            });
            for path in children {
                match local_skill_entry(&path) {
                    Ok(Some((id, content_path, entry_file))) => {
                        if origin_in(&conn, &id)?.is_some() {
                            registration.existing += 1;
                            continue;
                        }
                        match tree::tree_hash(&content_path) {
                            Ok(whole_hash) => {
                                insert_local_origin(
                                    &conn,
                                    &id,
                                    &content_path,
                                    &whole_hash,
                                    &entry_file,
                                    root.managed,
                                    at,
                                )?;
                                registration.registered += 1;
                            }
                            Err(error) => {
                                registration.errors.push((path, error.to_string()));
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(error) => registration.errors.push((path, error.to_string())),
                }
            }
        }
        Ok(registration)
    }

    /// 一个原件。
    pub fn origin(&self, id: &str) -> Result<Option<Origin>, SkillStoreError> {
        let conn = self.lock();
        origin_in(&conn, id)
    }

    /// 全部原件，按 id 排序。
    pub fn list_origins(&self) -> Result<Vec<Origin>, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(&format!("{SELECT_ORIGIN} ORDER BY id"))?;
        let rows = statement.query_map([], decode_origin)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 一份复制版。
    pub fn copy(&self, id: &str) -> Result<Option<Copy>, SkillStoreError> {
        let conn = self.lock();
        copy_in(&conn, id)
    }

    /// 一个原件的所有复制版。
    pub fn list_copies(&self, origin_id: &str) -> Result<Vec<Copy>, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(&format!(
            "{SELECT_COPY} WHERE origin_id = ?1 ORDER BY place_kind, project_id"
        ))?;
        let rows = statement.query_map(params![origin_id], decode_copy)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 从原件复制一份，版本从 v1 起；个人/项目各最多一份。
    pub fn create_copy(
        &self,
        origin_id: &str,
        place: Place,
        at: i64,
    ) -> Result<Copy, SkillStoreError> {
        let origin = self.origin_required(origin_id)?;
        self.ensure_origin_snapshot(&origin)?;
        let source = origin.content_path.clone();
        self.create_copy_from(&origin, place, &source, origin.version, at)
    }

    /// 给某处钉一份旧版复制版（D176）：内容取自指定版本快照，记一条原因。
    ///
    /// 只有 Kind 在用户说了「这一处要留旧版」后调用；原件不因此改变，也不改待决定。
    pub fn pin_copy(
        &self,
        origin_id: &str,
        place: Place,
        version: u32,
        reason: &str,
        at: i64,
    ) -> Result<Copy, SkillStoreError> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(SkillStoreError::InvalidChange("钉旧版要给原因".to_owned()));
        }
        let origin = self.origin_required(origin_id)?;
        self.ensure_origin_snapshot(&origin)?;
        let snapshot = self.origin_snapshot_path(origin_id, version);
        if !snapshot.is_dir() {
            return Err(SkillStoreError::MissingSnapshot {
                version,
                path: snapshot,
            });
        }
        let copy = self.create_copy_from(&origin, place, &snapshot, version, at)?;
        let conn = self.lock();
        conn.execute(
            "INSERT INTO skill_copy_pin (origin_id, copy_id, version, reason, at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![origin_id, copy.id, i64::from(version), reason, at],
        )?;
        Ok(copy)
    }

    /// 一个原件上钉旧版的记录，新的在前。
    pub fn copy_pins(
        &self,
        origin_id: &str,
    ) -> Result<Vec<(String, u32, String, i64)>, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT copy_id, version, reason, at FROM skill_copy_pin \
             WHERE origin_id = ?1 ORDER BY at DESC, id DESC",
        )?;
        let rows = statement.query_map(params![origin_id], |row| {
            let version: i64 = row.get(1)?;
            Ok((
                row.get::<_, String>(0)?,
                u32::try_from(version).unwrap_or(0),
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn create_copy_from(
        &self,
        origin: &Origin,
        place: Place,
        source: &Path,
        base_origin_version: u32,
        at: i64,
    ) -> Result<Copy, SkillStoreError> {
        if let Place::Project(project) = &place
            && project.trim().is_empty()
        {
            return Err(SkillStoreError::InvalidPlace);
        }
        if !origin.managed && place.is_personal() {
            return Err(SkillStoreError::ExternalPersonalCopy(origin.id.clone()));
        }
        if fs::metadata(source)?.is_file() {
            return Err(SkillStoreError::NotDirectory(source.to_path_buf()));
        }
        let origin_id = origin.id.as_str();
        let copy_id = copy_id_for(origin_id, &place);
        if self.copy(&copy_id)?.is_some() {
            return Err(SkillStoreError::CopyExists {
                origin: origin_id.to_owned(),
                place: place.label(),
            });
        }
        let content_path = copy_root(&self.data_dir, &place).join(origin_id);
        if fs::symlink_metadata(&content_path).is_ok() {
            return Err(SkillStoreError::CopyExists {
                origin: origin_id.to_owned(),
                place: place.label(),
            });
        }
        if let Err(error) = tree::copy_tree(source, &content_path) {
            tree::remove_path(&content_path)?;
            return Err(error);
        }
        let whole_hash = match tree::tree_hash(&content_path) {
            Ok(hash) => hash,
            Err(error) => {
                tree::remove_path(&content_path)?;
                return Err(error);
            }
        };
        let copy = Copy {
            id: copy_id.clone(),
            origin_id: origin_id.to_owned(),
            slug: origin_id.to_owned(),
            place,
            content_path: content_path.clone(),
            version: 1,
            next_version: 2,
            base_origin_version,
            created_at: at,
        };
        let snapshot_path = self.copy_snapshot_path(&copy_id, 1);
        let snapshot_status = match tree::snapshot_tree(&content_path, &snapshot_path) {
            Ok(status) => status,
            Err(error) => {
                tree::remove_path(&content_path)?;
                return Err(error);
            }
        };
        let mut conn = self.lock();
        let result = insert_copy(&mut conn, &copy, &whole_hash);
        match result {
            Ok(()) => Ok(copy),
            Err(error) => {
                tree::remove_path(&content_path)?;
                // 别人先拍好的同一版快照不归这次删。
                if snapshot_status == tree::SnapshotStatus::Created {
                    tree::remove_path(&snapshot_path)?;
                }
                Err(error)
            }
        }
    }

    /// 一次写命令已有的结果（requestId 幂等）。没有就 None。
    pub fn write_response(&self, request_id: &str) -> Result<Option<String>, SkillStoreError> {
        let conn = self.lock();
        conn.query_row(
            "SELECT response_json FROM skill_write WHERE request_id = ?1",
            params![request_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(SkillStoreError::from)
    }

    /// 记一次写命令的结果；同一个 requestId 先到先得。
    pub fn remember_write(
        &self,
        request_id: &str,
        method: &str,
        response: &str,
        at: i64,
    ) -> Result<(), SkillStoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT OR IGNORE INTO skill_write (request_id, method, response_json, at) \
             VALUES (?1, ?2, ?3, ?4)",
            params![request_id, method, response, at],
        )?;
        Ok(())
    }

    /// 把复制版现在的磁盘内容记成一版改动；没有变化就拒绝。
    pub fn record_change(
        &self,
        copy_id: &str,
        input: ChangeInput,
        at: i64,
    ) -> Result<Change, SkillStoreError> {
        let input = input.validated()?;
        let copy = self.copy_required(copy_id)?;
        if !copy.content_path.is_dir() {
            return Err(SkillStoreError::NotDirectory(copy.content_path));
        }
        let previous_snapshot = self.copy_snapshot_path(copy_id, copy.version);
        if !previous_snapshot.is_dir() {
            return Err(SkillStoreError::MissingSnapshot {
                version: copy.version,
                path: previous_snapshot,
            });
        }
        let files = tree::diff_trees(&previous_snapshot, &copy.content_path)?;
        if files.is_empty() {
            return Err(SkillStoreError::NoChange);
        }
        let version = copy.next_version;
        let new_snapshot = self.copy_snapshot_path(copy_id, version);
        let snapshot_status = tree::snapshot_tree(&copy.content_path, &new_snapshot)?;
        let whole_hash = match tree::tree_hash(&copy.content_path) {
            Ok(hash) => hash,
            Err(error) => {
                if snapshot_status == tree::SnapshotStatus::Created {
                    tree::remove_path(&new_snapshot)?;
                }
                return Err(error);
            }
        };
        let mut conn = self.lock();
        let result = insert_change(&mut conn, &copy, &input, &files, version, &whole_hash, at);
        drop(conn);
        match result {
            Ok(change) => {
                self.mark_copy_acts_stale(copy_id, change.previous_version, &files)?;
                Ok(change)
            }
            Err(error) => {
                // 并发的另一次记改动可能先拍好了同一版快照；不能连它一起删。
                if snapshot_status == tree::SnapshotStatus::Created {
                    tree::remove_path(&new_snapshot)?;
                }
                Err(error)
            }
        }
    }

    /// 原件的版本记录，从旧到新。
    pub fn origin_versions(&self, origin_id: &str) -> Result<Vec<OriginVersion>, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT origin_id, version, whole_hash, version_label, created_at              FROM skill_origin_version WHERE origin_id = ?1 ORDER BY version",
        )?;
        let rows = statement.query_map(params![origin_id], |row| {
            Ok(OriginVersion {
                origin_id: row.get(0)?,
                version: u32_column(row.get(1)?, 1)?,
                whole_hash: row.get(2)?,
                version_label: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 一份复制版的版本记录，从旧到新。
    pub fn copy_versions(&self, copy_id: &str) -> Result<Vec<CopyVersion>, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT copy_id, version, whole_hash, base_origin_version, created_at              FROM skill_copy_version WHERE copy_id = ?1 ORDER BY version",
        )?;
        let rows = statement.query_map(params![copy_id], |row| {
            Ok(CopyVersion {
                copy_id: row.get(0)?,
                version: u32_column(row.get(1)?, 1)?,
                whole_hash: row.get(2)?,
                base_origin_version: u32_column(row.get(3)?, 3)?,
                created_at: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 一个技能所有版本/复制版合计的加载和打回次数。
    pub fn skill_usage(&self, origin_id: &str) -> Result<UsageStats, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT event, COUNT(*) FROM skill_use              WHERE (target_kind = 'origin' AND target_id = ?1)                 OR (target_kind = 'copy' AND target_id IN                     (SELECT id FROM skill_copy WHERE origin_id = ?1))              GROUP BY event",
        )?;
        let rows = statement.query_map(params![origin_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut stats = UsageStats::default();
        for row in rows {
            let (event, count) = row?;
            let count = u64::try_from(count)
                .map_err(|_| SkillStoreError::CorruptData(format!("使用次数是负数: {count}")))?;
            match event.as_str() {
                "loaded" => stats.uses = count,
                "returned" => stats.returned = count,
                other => {
                    return Err(SkillStoreError::CorruptData(format!(
                        "使用记录里有不认识的事件: {other}"
                    )));
                }
            }
        }
        Ok(stats)
    }

    /// 一个技能最近的使用流水，新的在前。
    pub fn recent_uses(
        &self,
        origin_id: &str,
        limit: u32,
    ) -> Result<Vec<SkillUse>, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT at, attempt_id, task_id, target_kind, target_id, version, event, judged_by \
             FROM skill_use \
             WHERE (target_kind = 'origin' AND target_id = ?1) \
                OR (target_kind = 'copy' AND target_id IN \
                    (SELECT id FROM skill_copy WHERE origin_id = ?1)) \
             ORDER BY at DESC, id DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![origin_id, i64::from(limit)], |row| {
            Ok(SkillUse {
                at: row.get(0)?,
                attempt_id: row.get(1)?,
                task_id: row.get(2)?,
                target_kind: row.get(3)?,
                target_id: row.get(4)?,
                version: u32_column(row.get(5)?, 5)?,
                event: row.get(6)?,
                judged_by: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 一份复制版的改动，从旧到新。
    pub fn changes(&self, copy_id: &str) -> Result<Vec<Change>, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT id, copy_id, version, previous_version, what, why, from_kind, reference, at \
             FROM skill_change WHERE copy_id = ?1 ORDER BY version",
        )?;
        let rows = statement.query_map(params![copy_id], decode_change_head)?;
        let mut changes = Vec::new();
        for row in rows {
            changes.push(with_files(&conn, row?)?);
        }
        Ok(changes)
    }

    /// 撤销最后一次改动：内容回上一版，删掉可见的改动行，另写审计；撤到没有改动就删复制版。
    pub fn undo_last_change(&self, copy_id: &str, at: i64) -> Result<UndoOutcome, SkillStoreError> {
        let copy = self.copy_required(copy_id)?;
        let Some(change) = self.last_change(copy_id)? else {
            return Err(SkillStoreError::NothingToUndo);
        };
        let previous_snapshot = self.copy_snapshot_path(copy_id, change.previous_version);
        if !previous_snapshot.is_dir() {
            return Err(SkillStoreError::MissingSnapshot {
                version: change.previous_version,
                path: previous_snapshot,
            });
        }
        tree::replace_tree(&previous_snapshot, &copy.content_path)?;
        let mut conn = self.lock();
        let removed = match undo_in_db(&mut conn, copy_id, &change, at) {
            Ok(removed) => removed,
            Err(error) => {
                let current_snapshot = self.copy_snapshot_path(copy_id, copy.version);
                match tree::replace_tree(&current_snapshot, &copy.content_path) {
                    Ok(()) => return Err(error),
                    Err(restore_error) => {
                        return Err(SkillStoreError::CorruptData(format!(
                            "撤销写库失败（{error}），把内容放回 v{} 也失败（{restore_error}）",
                            copy.version
                        )));
                    }
                }
            }
        };
        drop(conn);
        tree::remove_path(&self.copy_snapshot_path(copy_id, change.version))?;
        if removed {
            tree::remove_path(&copy.content_path)?;
            tree::remove_path(&self.copy_records_root(copy_id))?;
        }
        Ok(UndoOutcome {
            copy_id: copy_id.to_owned(),
            change_id: change.id,
            from_version: change.version,
            to_version: change.previous_version,
            copy_removed: removed,
            at,
        })
    }

    /// 撤销审计，从旧到新。
    pub fn undo_log(&self, copy_id: &str) -> Result<Vec<UndoRecord>, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT id, copy_id, change_id, what, why, from_kind, reference, from_version, \
             to_version, at FROM skill_change_undo WHERE copy_id = ?1 ORDER BY id",
        )?;
        let rows = statement.query_map(params![copy_id], decode_undo)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 一次 Attempt 成功加载某一版算一次；同一个 Attempt 多次加载同一版只算一次。
    ///
    /// 返回 true = 这次真的记了一笔，false = 同一 Attempt 已经记过。
    pub fn record_loaded(
        &self,
        target: &UsageTarget,
        attempt_id: &str,
        task_id: Option<&str>,
        at: i64,
    ) -> Result<bool, SkillStoreError> {
        let attempt_id = attempt_id.trim();
        if attempt_id.is_empty() {
            return Err(SkillStoreError::EmptyAttempt);
        }
        let conn = self.lock();
        ensure_usage_target(&conn, target)?;
        let inserted = conn.execute(
            "INSERT OR IGNORE INTO skill_use \
             (target_kind, target_id, version, attempt_id, task_id, event, judged_by, at) \
             VALUES (?1, ?2, ?3, ?4, ?5, 'loaded', NULL, ?6)",
            params![
                target.kind(),
                target.id(),
                i64::from(target.version()),
                attempt_id,
                task_id,
                at
            ],
        )?;
        Ok(inserted == 1)
    }

    /// 这次 Attempt 的候选被门或用户判了需修正：给它加载过的每一版各记一次打回。
    ///
    /// 同一个 Attempt 只算一次；返回新记下的条数（已经记过的不重复加）。
    pub fn record_returned(
        &self,
        attempt_id: &str,
        judged_by: JudgedBy,
        at: i64,
    ) -> Result<u64, SkillStoreError> {
        let attempt_id = attempt_id.trim();
        if attempt_id.is_empty() {
            return Err(SkillStoreError::EmptyAttempt);
        }
        let conn = self.lock();
        let loaded: Vec<(String, String, i64, Option<String>)> = {
            let mut statement = conn.prepare(
                "SELECT target_kind, target_id, version, task_id FROM skill_use \
                 WHERE attempt_id = ?1 AND event = 'loaded'",
            )?;
            let rows = statement.query_map(params![attempt_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if loaded.is_empty() {
            return Ok(0);
        }
        let transaction = conn.unchecked_transaction()?;
        let mut recorded = 0_u64;
        for (kind, id, version, task_id) in loaded {
            let inserted = transaction.execute(
                "INSERT OR IGNORE INTO skill_use \
                 (target_kind, target_id, version, attempt_id, task_id, event, judged_by, at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 'returned', ?6, ?7)",
                params![
                    kind,
                    id,
                    version,
                    attempt_id,
                    task_id,
                    judged_by.as_str(),
                    at
                ],
            )?;
            recorded += u64::try_from(inserted).expect("一次插入的行数装得进 u64");
        }
        transaction.commit()?;
        Ok(recorded)
    }

    /// 一版被加载/打回的次数。
    pub fn usage(&self, target: &UsageTarget) -> Result<UsageStats, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT event, COUNT(*) FROM skill_use \
             WHERE target_kind = ?1 AND target_id = ?2 AND version = ?3 GROUP BY event",
        )?;
        let rows = statement.query_map(
            params![target.kind(), target.id(), i64::from(target.version())],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )?;
        let mut stats = UsageStats::default();
        for row in rows {
            let (event, count) = row?;
            let count = u64::try_from(count)
                .map_err(|_| SkillStoreError::CorruptData(format!("使用次数是负数: {count}")))?;
            match event.as_str() {
                "loaded" => stats.uses = count,
                "returned" => stats.returned = count,
                other => {
                    return Err(SkillStoreError::CorruptData(format!(
                        "使用记录里有不认识的事件: {other}"
                    )));
                }
            }
        }
        Ok(stats)
    }

    /// 一个已加载技能的入口文件实际落在哪一版（原件/个人复制版/项目复制版）。
    ///
    /// 认 skillstore 管的原件/复制版，以及登记过的外部只读原件（如 `~/.agents/skills`）；
    /// 项目自己的 `.agents/skills`、自带 skill 不记用量。复制版取库里当前的版本号——
    /// 加载和记用量在同一步里，版本不会中途换。路径不认识就 None。
    pub fn usage_target_for_path(
        &self,
        path: &Path,
    ) -> Result<Option<UsageTarget>, SkillStoreError> {
        let Some(base) = path.parent() else {
            return Ok(None);
        };
        if let Ok(relative) = base.strip_prefix(personal_copies_root(&self.data_dir)) {
            let Some(origin_id) = single_normal(relative) else {
                return Ok(None);
            };
            let id = format!("personal:{origin_id}");
            return Ok(self
                .copy(&id)?
                .map(|copy| UsageTarget::copy(copy.id, copy.version)));
        }
        if let Ok(relative) = base.strip_prefix(project_copies_root(&self.data_dir)) {
            let parts: Vec<&std::ffi::OsStr> = relative
                .components()
                .filter_map(|component| match component {
                    std::path::Component::Normal(value) => Some(value),
                    _ => None,
                })
                .collect();
            if parts.len() != 2 {
                return Ok(None);
            }
            let Some(folder) = parts[0].to_str() else {
                return Ok(None);
            };
            let Some(origin_id) = parts[1].to_str() else {
                return Ok(None);
            };
            let id = format!("project:{folder}:{origin_id}");
            return Ok(self
                .copy(&id)?
                .map(|copy| UsageTarget::copy(copy.id, copy.version)));
        }
        if let Ok(relative) = base.strip_prefix(origins_root(&self.data_dir))
            && let Some(origin_id) = single_normal(relative)
        {
            return Ok(self
                .origin(origin_id)?
                .map(|origin| UsageTarget::origin(origin.id, origin.version)));
        }
        // 外部只读根（如 ~/.agents/skills）登记的原件按登记的内容路径精确对上才算；
        // 项目自己的 .agents/skills 没登记，不在这里，也不记用量。
        for origin in self.list_origins()? {
            if origin.content_path == base {
                return Ok(Some(UsageTarget::origin(origin.id, origin.version)));
            }
        }
        Ok(None)
    }

    /// 写/清一个原件的说明（D182）。空文本等于清掉。
    pub fn set_origin_note(
        &self,
        origin_id: &str,
        text: Option<&str>,
        at: i64,
    ) -> Result<Option<ObjectNote>, SkillStoreError> {
        let text = text.map(str::trim).filter(|value| !value.is_empty());
        let conn = self.lock();
        let updated = conn.execute(
            "UPDATE skill_origin SET note_text = ?1, note_written_at = ?2 WHERE id = ?3",
            params![text, text.map(|_| at), origin_id],
        )?;
        if updated == 0 {
            return Err(SkillStoreError::OriginNotFound(origin_id.to_owned()));
        }
        Ok(text.map(|value| ObjectNote {
            text: value.to_owned(),
            written_at: at,
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().expect("技能库锁被毒化")
    }

    fn origin_required(&self, id: &str) -> Result<Origin, SkillStoreError> {
        self.origin(id)?
            .ok_or_else(|| SkillStoreError::OriginNotFound(id.to_owned()))
    }

    fn copy_required(&self, id: &str) -> Result<Copy, SkillStoreError> {
        self.copy(id)?
            .ok_or_else(|| SkillStoreError::CopyNotFound(id.to_owned()))
    }

    fn last_change(&self, copy_id: &str) -> Result<Option<Change>, SkillStoreError> {
        let conn = self.lock();
        let head = conn
            .query_row(
                "SELECT id, copy_id, version, previous_version, what, why, from_kind, reference, at \
                 FROM skill_change WHERE copy_id = ?1 ORDER BY version DESC LIMIT 1",
                params![copy_id],
                decode_change_head,
            )
            .optional()?;
        match head {
            Some(change) => Ok(Some(with_files(&conn, change)?)),
            None => Ok(None),
        }
    }

    /// 当前原件版本的内容快照；没有就按磁盘内容存一份（三路合并的 base 和改动比较都用它）。
    fn ensure_origin_snapshot(&self, origin: &Origin) -> Result<PathBuf, SkillStoreError> {
        let path = self.origin_snapshot_path(&origin.id, origin.version);
        if !path.is_dir() {
            tree::snapshot_tree(&origin.content_path, &path)?;
        }
        Ok(path)
    }

    fn origin_snapshot_path(&self, origin_id: &str, version: u32) -> PathBuf {
        self.data_dir
            .join(SKILL_RECORDS_DIR)
            .join(ORIGIN_RECORDS_DIR)
            .join(origin_id)
            .join(version.to_string())
    }

    fn copy_snapshot_path(&self, copy_id: &str, version: u32) -> PathBuf {
        self.copy_records_root(copy_id).join(version.to_string())
    }

    fn copy_records_root(&self, copy_id: &str) -> PathBuf {
        self.data_dir
            .join(SKILL_RECORDS_DIR)
            .join(COPY_RECORDS_DIR)
            .join(copy_id)
    }
}

/// 数据目录下的原件根。
pub fn origins_root(data_dir: &Path) -> PathBuf {
    data_dir.join(SKILLS_DIR)
}

/// 数据目录下的个人复制版根（含全部个人复制版）。
pub fn personal_copies_root(data_dir: &Path) -> PathBuf {
    data_dir.join(SKILL_COPIES_DIR).join("personal")
}

/// 数据目录下的项目复制版根（含每个项目一层）。
pub fn project_copies_root(data_dir: &Path) -> PathBuf {
    data_dir.join(SKILL_COPIES_DIR).join("projects")
}

/// 某个 place 的复制版根；项目份落在 `projects/p-<hex>`。
pub fn copy_root(data_dir: &Path, place: &Place) -> PathBuf {
    match place {
        Place::Personal => personal_copies_root(data_dir),
        Place::Project(project_id) => {
            project_copies_root(data_dir).join(project_folder(project_id))
        }
    }
}

/// 一次运行该读哪些技能根（顺序即遮蔽优先级：前面的同名技能遮住后面的）。
///
/// - 项目：项目自己的 `.agents/skills`（有项目目录才加）、该项目复制版、原件、已配置根。
/// - 个人/Kind：个人复制版、原件（D117：不读 `~/.agents`，也不给它们建个人复制版）。
///
/// 复制版同名遮住原件；这里只给路径，不读目录、不建库。角色装配按「角色 + 项目」
/// 取 place 后直接调这个函数，运行时根不再由 cwd 猜。
pub fn skill_roots(
    place: &Place,
    data_dir: &Path,
    project_skills: Option<&Path>,
    configured: &[PathBuf],
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    match place {
        Place::Personal => {
            roots.push(personal_copies_root(data_dir));
            roots.push(origins_root(data_dir));
        }
        Place::Project(_) => {
            if let Some(project_skills) = project_skills {
                roots.push(project_skills.to_path_buf());
            }
            roots.push(copy_root(data_dir, place));
            roots.push(origins_root(data_dir));
        }
    }
    for root in configured {
        if !roots.contains(root) {
            roots.push(root.clone());
        }
    }
    roots
}

/// 项目 id 到目录名：`p-` 加 sha256 前 12 位，项目改名/带特殊字符都不影响路径。
pub fn project_folder(project_id: &str) -> String {
    let hash = tree::sha256_hex(project_id.as_bytes());
    format!("p-{}", &hash[..12])
}

/// 技能 id 的路径安全规则：kebab-case，和运行时技能名一致。
pub fn is_skill_slug(value: &str) -> bool {
    !value.is_empty()
        && value.split('-').all(|segment| {
            !segment.is_empty()
                && segment
                    .chars()
                    .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
        })
}

/// 路径只剩一个普通分量时返回它（不接受 `.`/`..`/绝对/多段）。
fn single_normal(path: &Path) -> Option<&str> {
    let mut components = path.components();
    let first = components.next()?;
    if components.next().is_some() {
        return None;
    }
    match first {
        std::path::Component::Normal(value) => value.to_str(),
        _ => None,
    }
}

fn copy_id_for(origin_id: &str, place: &Place) -> String {
    match place {
        Place::Personal => format!("personal:{origin_id}"),
        Place::Project(project_id) => {
            format!("project:{}:{origin_id}", project_folder(project_id))
        }
    }
}

fn local_skill_entry(path: &Path) -> Result<Option<(String, PathBuf, String)>, SkillStoreError> {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return Err(SkillStoreError::NonUtf8Path(path.to_path_buf()));
    };
    if name.starts_with('.') {
        return Ok(None);
    }
    let metadata = fs::metadata(path)?;
    if metadata.is_dir() {
        if !path.join(SKILL_FILE).is_file() {
            return Ok(None);
        }
        if !is_skill_slug(name) {
            return Err(SkillStoreError::InvalidSlug(name.to_owned()));
        }
        Ok(Some((
            name.to_owned(),
            std::path::absolute(path)?,
            SKILL_FILE.to_owned(),
        )))
    } else if metadata.is_file() {
        let Some(id) = name.strip_suffix(".md") else {
            return Ok(None);
        };
        if !is_skill_slug(id) {
            return Err(SkillStoreError::InvalidSlug(id.to_owned()));
        }
        Ok(Some((
            id.to_owned(),
            std::path::absolute(path)?,
            name.to_owned(),
        )))
    } else {
        Ok(None)
    }
}

fn insert_local_origin(
    conn: &Connection,
    id: &str,
    content_path: &Path,
    whole_hash: &str,
    entry_file: &str,
    managed: bool,
    at: i64,
) -> Result<(), SkillStoreError> {
    let content_path = path_text(content_path)?;
    let transaction = conn.unchecked_transaction()?;
    transaction.execute(
        "INSERT INTO skill_origin \
         (id, content_path, source_kind, version, version_label, whole_hash, managed, \
          note_text, note_written_at, registered_at, entry_file) \
         VALUES (?1, ?2, 'local', 1, 'local', ?3, ?4, NULL, NULL, ?5, ?6)",
        params![
            id,
            content_path,
            whole_hash,
            i64::from(managed),
            at,
            entry_file
        ],
    )?;
    transaction.execute(
        "INSERT INTO skill_origin_version \
         (origin_id, version, whole_hash, version_label, created_at) \
         VALUES (?1, 1, ?2, 'local', ?3)",
        params![id, whole_hash, at],
    )?;
    transaction.commit()?;
    Ok(())
}

fn insert_copy(
    conn: &mut Connection,
    copy: &Copy,
    whole_hash: &str,
) -> Result<(), SkillStoreError> {
    let content_path = path_text(&copy.content_path)?;
    let (place_kind, project_id) = match &copy.place {
        Place::Personal => ("personal", String::new()),
        Place::Project(project_id) => ("project", project_id.clone()),
    };
    let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute(
        "INSERT INTO skill_copy \
         (id, origin_id, slug, place_kind, project_id, content_path, version, \
          next_version, base_origin_version, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 2, ?7, ?8)",
        params![
            copy.id.as_str(),
            copy.origin_id.as_str(),
            copy.slug.as_str(),
            place_kind,
            project_id,
            content_path,
            i64::from(copy.base_origin_version),
            copy.created_at
        ],
    )?;
    transaction.execute(
        "INSERT INTO skill_copy_version \
         (copy_id, version, whole_hash, base_origin_version, created_at) \
         VALUES (?1, 1, ?2, ?3, ?4)",
        params![
            copy.id.as_str(),
            whole_hash,
            i64::from(copy.base_origin_version),
            copy.created_at
        ],
    )?;
    transaction.commit()?;
    Ok(())
}

fn insert_change(
    conn: &mut Connection,
    copy: &Copy,
    input: &ChangeInput,
    files: &[FileChange],
    version: u32,
    whole_hash: &str,
    at: i64,
) -> Result<Change, SkillStoreError> {
    let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute(
        "INSERT INTO skill_change \
         (copy_id, version, previous_version, what, why, from_kind, reference, at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            copy.id.as_str(),
            i64::from(version),
            i64::from(copy.version),
            input.what.as_str(),
            input.why.as_str(),
            input.from.as_str(),
            input.reference.as_deref(),
            at
        ],
    )?;
    let change_id = transaction.last_insert_rowid();
    for file in files {
        insert_change_file(&transaction, change_id, file)?;
    }
    let next_version = version
        .checked_add(1)
        .ok_or_else(|| SkillStoreError::CorruptData("复制版版本号溢出".to_owned()))?;
    let updated = transaction.execute(
        "UPDATE skill_copy SET version = ?1, next_version = ?2 WHERE id = ?3 AND version = ?4",
        params![
            i64::from(version),
            i64::from(next_version),
            copy.id.as_str(),
            i64::from(copy.version)
        ],
    )?;
    if updated == 0 {
        return Err(SkillStoreError::CorruptData(format!(
            "复制版 {} 的版本在记改动时变了",
            copy.id
        )));
    }
    transaction.execute(
        "INSERT INTO skill_copy_version \
         (copy_id, version, whole_hash, base_origin_version, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            copy.id.as_str(),
            i64::from(version),
            whole_hash,
            i64::from(copy.base_origin_version),
            at
        ],
    )?;
    transaction.commit()?;
    Ok(Change {
        id: change_id,
        copy_id: copy.id.clone(),
        version,
        previous_version: copy.version,
        what: input.what.clone(),
        why: input.why.clone(),
        from: input.from,
        reference: input.reference.clone(),
        at,
        files: files.to_vec(),
    })
}

fn insert_change_file(
    transaction: &rusqlite::Transaction<'_>,
    change_id: i64,
    file: &FileChange,
) -> Result<(), SkillStoreError> {
    let path = file.path.as_os_str().as_bytes().to_vec();
    transaction.execute(
        "INSERT INTO skill_change_file \
         (change_id, path, action, before_hash, after_hash, before_size, after_size, \
          before_executable, after_executable, before_target, after_target) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            change_id,
            path,
            file.action.as_str(),
            file.before.as_ref().map(|meta| meta.digest.clone()),
            file.after.as_ref().map(|meta| meta.digest.clone()),
            file.before
                .as_ref()
                .map(|meta| size_to_db(meta.size))
                .transpose()?,
            file.after
                .as_ref()
                .map(|meta| size_to_db(meta.size))
                .transpose()?,
            file.before
                .as_ref()
                .map(|meta| i64::from(u8::from(meta.executable))),
            file.after
                .as_ref()
                .map(|meta| i64::from(u8::from(meta.executable))),
            file.before
                .as_ref()
                .and_then(|meta| meta.target.as_ref())
                .map(|target| target.as_os_str().as_bytes().to_vec()),
            file.after
                .as_ref()
                .and_then(|meta| meta.target.as_ref())
                .map(|target| target.as_os_str().as_bytes().to_vec()),
        ],
    )?;
    Ok(())
}

fn undo_in_db(
    conn: &mut Connection,
    copy_id: &str,
    change: &Change,
    at: i64,
) -> Result<bool, SkillStoreError> {
    let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute(
        "DELETE FROM skill_change_file WHERE change_id = ?1",
        params![change.id],
    )?;
    transaction.execute("DELETE FROM skill_change WHERE id = ?1", params![change.id])?;
    transaction.execute(
        "DELETE FROM skill_copy_version WHERE copy_id = ?1 AND version = ?2",
        params![copy_id, i64::from(change.version)],
    )?;
    let updated = transaction.execute(
        "UPDATE skill_copy SET version = ?1 WHERE id = ?2",
        params![i64::from(change.previous_version), copy_id],
    )?;
    if updated == 0 {
        return Err(SkillStoreError::CopyNotFound(copy_id.to_owned()));
    }
    let remaining: i64 = transaction.query_row(
        "SELECT COUNT(*) FROM skill_change WHERE copy_id = ?1",
        params![copy_id],
        |row| row.get(0),
    )?;
    let removed = remaining == 0;
    if removed {
        transaction.execute(
            "DELETE FROM skill_copy_version WHERE copy_id = ?1",
            params![copy_id],
        )?;
        transaction.execute("DELETE FROM skill_copy WHERE id = ?1", params![copy_id])?;
    }
    transaction.execute(
        "INSERT INTO skill_change_undo \
         (copy_id, change_id, what, why, from_kind, reference, from_version, to_version, at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            copy_id,
            change.id,
            change.what.as_str(),
            change.why.as_str(),
            change.from.as_str(),
            change.reference.as_deref(),
            i64::from(change.version),
            i64::from(change.previous_version),
            at
        ],
    )?;
    transaction.commit()?;
    Ok(removed)
}

fn origin_in(conn: &Connection, id: &str) -> Result<Option<Origin>, SkillStoreError> {
    Ok(conn
        .query_row(
            &format!("{SELECT_ORIGIN} WHERE id = ?1"),
            params![id],
            decode_origin,
        )
        .optional()?)
}

fn copy_in(conn: &Connection, id: &str) -> Result<Option<Copy>, SkillStoreError> {
    Ok(conn
        .query_row(
            &format!("{SELECT_COPY} WHERE id = ?1"),
            params![id],
            decode_copy,
        )
        .optional()?)
}

fn decode_origin(row: &rusqlite::Row<'_>) -> rusqlite::Result<Origin> {
    let source_kind_text: String = row.get(2)?;
    let source_kind = SourceKind::parse(&source_kind_text)
        .ok_or_else(|| conversion_error(2, source_kind_text.clone()))?;
    let version = u32_column(row.get(3)?, 3)?;
    let note_text: Option<String> = row.get(7)?;
    let note_written_at: Option<i64> = row.get(8)?;
    let note = note_text.map(|text| ObjectNote {
        text,
        written_at: note_written_at.unwrap_or(0),
    });
    Ok(Origin {
        id: row.get(0)?,
        content_path: path_from_text(row.get::<_, String>(1)?),
        source_kind,
        version,
        version_label: row.get(4)?,
        whole_hash: row.get(5)?,
        managed: row.get::<_, i64>(6)? != 0,
        note,
        registered_at: row.get(9)?,
        entry_file: row.get(10)?,
        when_text: row.get(11)?,
    })
}

fn decode_copy(row: &rusqlite::Row<'_>) -> rusqlite::Result<Copy> {
    let place_kind: String = row.get(3)?;
    let project_id: String = row.get(4)?;
    let place = place_from_row(&place_kind, &project_id)?;
    Ok(Copy {
        id: row.get(0)?,
        origin_id: row.get(1)?,
        slug: row.get(2)?,
        place,
        content_path: path_from_text(row.get::<_, String>(5)?),
        version: u32_column(row.get(6)?, 6)?,
        next_version: u32_column(row.get(7)?, 7)?,
        base_origin_version: u32_column(row.get(8)?, 8)?,
        created_at: row.get(9)?,
    })
}

fn decode_change_head(row: &rusqlite::Row<'_>) -> rusqlite::Result<Change> {
    let from_text: String = row.get(6)?;
    let from =
        ChangeFrom::parse(&from_text).ok_or_else(|| conversion_error(6, from_text.clone()))?;
    Ok(Change {
        id: row.get(0)?,
        copy_id: row.get(1)?,
        version: u32_column(row.get(2)?, 2)?,
        previous_version: u32_column(row.get(3)?, 3)?,
        what: row.get(4)?,
        why: row.get(5)?,
        from,
        reference: row.get(7)?,
        at: row.get(8)?,
        files: Vec::new(),
    })
}

fn with_files(conn: &Connection, mut change: Change) -> Result<Change, SkillStoreError> {
    let mut statement = conn.prepare(
        "SELECT path, action, before_hash, after_hash, before_size, after_size, \
         before_executable, after_executable, before_target, after_target \
         FROM skill_change_file WHERE change_id = ?1 ORDER BY path",
    )?;
    let rows = statement.query_map(params![change.id], |row| {
        let action_text: String = row.get(1)?;
        let action = ChangeAction::parse(&action_text)
            .ok_or_else(|| conversion_error(1, action_text.clone()))?;
        Ok(FileChange {
            path: path_from_blob(row.get::<_, Vec<u8>>(0)?),
            action,
            before: file_meta(row.get(2)?, row.get(4)?, row.get(6)?, row.get(8)?)?,
            after: file_meta(row.get(3)?, row.get(5)?, row.get(7)?, row.get(9)?)?,
        })
    })?;
    change.files = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(change)
}

fn file_meta(
    hash: Option<String>,
    size: Option<i64>,
    executable: Option<i64>,
    target: Option<Vec<u8>>,
) -> rusqlite::Result<Option<FileMeta>> {
    match (hash, size, executable, target) {
        (None, None, None, None) => Ok(None),
        (Some(digest), Some(size), Some(executable), target) => Ok(Some(FileMeta {
            digest,
            size: u64::try_from(size)
                .map_err(|_| conversion_error(4, format!("文件大小是负数: {size}")))?,
            executable: executable != 0,
            symlink: target.is_some(),
            target: target.map(path_from_blob),
        })),
        _ => Err(conversion_error(
            2,
            "改动文件行的前后 hash/大小/权限不完整".to_owned(),
        )),
    }
}

fn decode_undo(row: &rusqlite::Row<'_>) -> rusqlite::Result<UndoRecord> {
    let from_text: String = row.get(5)?;
    let from =
        ChangeFrom::parse(&from_text).ok_or_else(|| conversion_error(5, from_text.clone()))?;
    Ok(UndoRecord {
        id: row.get(0)?,
        copy_id: row.get(1)?,
        change_id: row.get(2)?,
        what: row.get(3)?,
        why: row.get(4)?,
        from,
        reference: row.get(6)?,
        from_version: u32_column(row.get(7)?, 7)?,
        to_version: u32_column(row.get(8)?, 8)?,
        at: row.get(9)?,
    })
}

fn ensure_usage_target(conn: &Connection, target: &UsageTarget) -> Result<(), SkillStoreError> {
    match target {
        UsageTarget::Origin { id, version } => {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM skill_origin_version WHERE origin_id = ?1 AND version = ?2)",
                params![id, i64::from(*version)],
                |row| row.get(0),
            )?;
            if !exists {
                return Err(SkillStoreError::OriginVersionNotFound {
                    origin: id.clone(),
                    version: *version,
                });
            }
            Ok(())
        }
        UsageTarget::Copy { id, version } => {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM skill_copy_version WHERE copy_id = ?1 AND version = ?2)",
                params![id, i64::from(*version)],
                |row| row.get(0),
            )?;
            if !exists {
                return Err(SkillStoreError::CopyVersionNotFound {
                    copy: id.clone(),
                    version: *version,
                });
            }
            Ok(())
        }
    }
}

fn ensure_column(
    conn: &Connection,
    table: &str,
    column: &str,
    ddl: &str,
) -> Result<(), SkillStoreError> {
    let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !names.iter().any(|name| name == column) {
        conn.execute_batch(ddl)?;
    }
    Ok(())
}

fn place_from_row(place_kind: &str, project_id: &str) -> rusqlite::Result<Place> {
    match (place_kind, project_id) {
        ("personal", "") => Ok(Place::Personal),
        ("project", value) if !value.is_empty() => Ok(Place::Project(value.to_owned())),
        _ => Err(conversion_error(
            3,
            format!("place_kind={place_kind}, project_id={project_id}"),
        )),
    }
}

fn path_text(path: &Path) -> Result<String, SkillStoreError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| SkillStoreError::NonUtf8Path(path.to_path_buf()))
}

fn path_from_text(text: String) -> PathBuf {
    PathBuf::from(text)
}

fn path_from_blob(bytes: Vec<u8>) -> PathBuf {
    OsString::from_vec(bytes).into()
}

fn size_to_db(size: u64) -> Result<i64, SkillStoreError> {
    i64::try_from(size)
        .map_err(|_| SkillStoreError::CorruptData(format!("文件太大，记不下大小: {size}")))
}

fn u32_column(value: i64, column: usize) -> rusqlite::Result<u32> {
    u32::try_from(value).map_err(|_| conversion_error(column, format!("版本号不是 u32: {value}")))
}

fn conversion_error(column: usize, value: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        column,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, value)),
    )
}

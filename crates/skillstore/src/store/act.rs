//! 动作落库与每次读的引文核对。

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, params};

use crate::SkillStoreError;
use crate::act::{Act, ActInput, ActList, ActOwner, ActRejection, SaveActs};

use super::{SkillStore, conversion_error};

impl SkillStore {
    /// 给一版写动作；每条引文当场核对，核不上的进 reject，不进动作表。
    pub fn save_acts(
        &self,
        owner: &ActOwner,
        version: u32,
        acts: &[ActInput],
        model: Option<&str>,
        at: i64,
    ) -> Result<SaveActs, SkillStoreError> {
        let snapshot = self.act_snapshot(owner, version)?;
        let mut conn = self.lock();
        let transaction =
            conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut saved = SaveActs::default();
        for act in acts {
            match verify_quote(&snapshot, act) {
                Ok(()) => {
                    let inserted = transaction.execute(
                        "INSERT OR IGNORE INTO skill_act \
                         (owner_kind, owner_id, version, kind, what, when_text, file, quote, \
                          runs_json, model, stale, created_at) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11)",
                        params![
                            owner.kind(),
                            owner.id(),
                            i64::from(version),
                            act.kind.as_str(),
                            act.what.as_str(),
                            act.when_text.as_deref(),
                            act.file.as_os_str().as_bytes().to_vec(),
                            normalize(&act.quote),
                            serde_json::to_string(&act.runs).map_err(|error| {
                                SkillStoreError::CorruptData(format!("runs 序列化失败: {error}"))
                            })?,
                            model,
                            at
                        ],
                    )?;
                    if inserted == 1 {
                        saved.accepted += 1;
                    }
                }
                Err(reason) => {
                    insert_reject(&transaction, owner, version, act, &reason, at)?;
                    saved.rejected.push(ActRejection {
                        file: act.file.clone(),
                        quote: act.quote.clone(),
                        reason,
                    });
                }
            }
        }
        transaction.commit()?;
        Ok(saved)
    }

    /// 读一版动作；每次读都重新核对引文，核不上就隐藏并记 reject。
    pub fn acts(&self, owner: &ActOwner, version: u32) -> Result<ActList, SkillStoreError> {
        let snapshot = self.act_snapshot(owner, version)?;
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT id, version, kind, what, when_text, file, quote, runs_json, model, stale \
             FROM skill_act WHERE owner_kind = ?1 AND owner_id = ?2 AND version = ?3 ORDER BY id",
        )?;
        let rows = statement.query_map(
            params![owner.kind(), owner.id(), i64::from(version)],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Vec<u8>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, i64>(9)? != 0,
                ))
            },
        )?;
        let mut acts = Vec::new();
        for row in rows {
            let (id, version_raw, kind, what, when_text, file, quote, runs_json, model, stale) =
                row?;
            let file = path_from_blob(file);
            let act = ActInput {
                kind,
                what,
                when_text,
                file: file.clone(),
                quote: quote.clone(),
                runs: Vec::new(),
            };
            if let Err(reason) = verify_quote(&snapshot, &act) {
                insert_reject(&conn, owner, version, &act, &reason, 0)?;
                continue;
            }
            let runs = serde_json::from_str::<Vec<String>>(&runs_json).map_err(|error| {
                SkillStoreError::CorruptData(format!("动作 runs 读不出来: {error}"))
            })?;
            acts.push(Act {
                id,
                version: u32::try_from(version_raw)
                    .map_err(|_| conversion_error(0, "动作版本不是 u32".to_owned()))?,
                kind: act.kind,
                what: act.what,
                when_text: act.when_text,
                file,
                quote,
                runs,
                model,
                stale,
            });
        }
        let rejected_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM skill_act_reject \
             WHERE owner_kind = ?1 AND owner_id = ?2 AND version = ?3",
            params![owner.kind(), owner.id(), i64::from(version)],
            |row| row.get(0),
        )?;
        Ok(ActList {
            acts,
            rejected_count: u64::try_from(rejected_count).unwrap_or(0),
        })
    }

    /// 原件出新版时，把仍能在新内容里找到引用的旧动作带过去；找不到的不带。
    pub(super) fn carry_origin_acts(
        &self,
        origin_id: &str,
        from_version: u32,
        to_version: u32,
    ) -> Result<(), SkillStoreError> {
        let from_snapshot = self.origin_snapshot_path(origin_id, from_version);
        let to_snapshot = self.origin_snapshot_path(origin_id, to_version);
        if !from_snapshot.is_dir() || !to_snapshot.is_dir() {
            return Ok(());
        }
        let mut conn = self.lock();
        let transaction =
            conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let acts = {
            let mut statement = transaction.prepare(
                "SELECT kind, what, when_text, file, quote, runs_json, model FROM skill_act \
                 WHERE owner_kind = 'origin' AND owner_id = ?1 AND version = ?2",
            )?;
            let rows = statement.query_map(params![origin_id, i64::from(from_version)], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (kind, what, when_text, file, quote, runs_json, model) in acts {
            let input = ActInput {
                kind: kind.clone(),
                what: what.clone(),
                when_text: when_text.clone(),
                file: path_from_blob(file.clone()),
                quote: quote.clone(),
                runs: Vec::new(),
            };
            if verify_quote(&to_snapshot, &input).is_ok() {
                transaction.execute(
                    "INSERT OR IGNORE INTO skill_act \
                     (owner_kind, owner_id, version, kind, what, when_text, file, quote, \
                      runs_json, model, stale, created_at) \
                     VALUES ('origin', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, 0)",
                    params![
                        origin_id,
                        i64::from(to_version),
                        kind,
                        what,
                        when_text,
                        file,
                        quote,
                        runs_json,
                        model
                    ],
                )?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// 复制版这一版有文件被改到时，把这些文件上的动作标 stale。
    pub(super) fn mark_copy_acts_stale(
        &self,
        copy_id: &str,
        version: u32,
        files: &[crate::model::FileChange],
    ) -> Result<(), SkillStoreError> {
        let conn = self.lock();
        for file in files {
            conn.execute(
                "UPDATE skill_act SET stale = 1 \
                 WHERE owner_kind = 'copy' AND owner_id = ?1 AND version = ?2 AND file = ?3",
                params![
                    copy_id,
                    i64::from(version),
                    file.path.as_os_str().as_bytes().to_vec()
                ],
            )?;
        }
        Ok(())
    }

    fn act_snapshot(&self, owner: &ActOwner, version: u32) -> Result<PathBuf, SkillStoreError> {
        match owner {
            ActOwner::Origin(id) => {
                let origin = self
                    .origin(id)?
                    .ok_or_else(|| SkillStoreError::OriginNotFound(id.clone()))?;
                let path = self.origin_snapshot_path(id, version);
                if !path.is_dir() && origin.version == version {
                    self.ensure_origin_snapshot(&origin)?;
                }
                if !path.is_dir() {
                    return Err(SkillStoreError::MissingSnapshot { version, path });
                }
                Ok(path)
            }
            ActOwner::Copy(id) => {
                let path = self.copy_snapshot_path(id, version);
                if !path.is_dir() {
                    return Err(SkillStoreError::MissingSnapshot { version, path });
                }
                Ok(path)
            }
        }
    }
}

fn verify_quote(snapshot: &Path, act: &ActInput) -> Result<(), String> {
    if act.quote.chars().count() < 8 {
        return Err("quote_too_short".to_owned());
    }
    if act.file.as_os_str().is_empty()
        || act.file.is_absolute()
        || act.file.components().any(|component| {
            matches!(
                component,
                Component::CurDir
                    | Component::ParentDir
                    | Component::RootDir
                    | Component::Prefix(_)
            )
        })
    {
        return Err("file_outside".to_owned());
    }
    let path = snapshot.join(&act.file);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err("missing_file".to_owned());
        }
        Err(_) => return Err("unreadable_file".to_owned()),
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return Err("not_utf8".to_owned());
    };
    if normalize(&text).contains(&normalize(&act.quote)) {
        Ok(())
    } else {
        Err("quote_not_found".to_owned())
    }
}

fn insert_reject(
    conn: &Connection,
    owner: &ActOwner,
    version: u32,
    act: &ActInput,
    reason: &str,
    at: i64,
) -> Result<(), SkillStoreError> {
    conn.execute(
        "INSERT OR IGNORE INTO skill_act_reject \
         (owner_kind, owner_id, version, file, quote, reason, at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            owner.kind(),
            owner.id(),
            i64::from(version),
            act.file.as_os_str().as_bytes().to_vec(),
            normalize(&act.quote),
            reason,
            at
        ],
    )?;
    Ok(())
}

fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
}

fn path_from_blob(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(bytes).into()
}

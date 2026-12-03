//! 角色库：一个 SQLite 连接放在锁后；入职、改版和回执都在事务里写。
//!
//! 期望版本在这层校验：和别人同时改时，旧的那张写入拒绝，库里的正式版本不动。
//! 同一个请求号只生效一次；相同请求号配不同内容报冲突。

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::TeamError;
use crate::model::{
    ChangeRecord, NewRole, ROLE_SCHEMA_VERSION, Role, RoleDraft, RoleProfile, RoleStatus,
    RoleUpdate, RoleVersion, WriteReceipt,
};

/// 角色库 schema 版本；加字段/表时升。2 =  试岗草稿表。
pub const SCHEMA_VERSION: u64 = 2;
const SCHEMA_KEY: &str = "schema_version";

const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS role (
        id TEXT PRIMARY KEY,
        status TEXT NOT NULL,
        project_id TEXT,
        current_version INTEGER NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS role_project ON role(project_id);
    CREATE TABLE IF NOT EXISTS role_version (
        role_id TEXT NOT NULL,
        version INTEGER NOT NULL,
        schema_version INTEGER NOT NULL,
        profile TEXT NOT NULL,
        change TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (role_id, version)
    );
    CREATE TABLE IF NOT EXISTS role_draft (
        role_id TEXT PRIMARY KEY,
        profile TEXT NOT NULL,
        reason TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS write_receipt (
        request_id TEXT PRIMARY KEY,
        action TEXT NOT NULL,
        payload TEXT NOT NULL,
        role_id TEXT NOT NULL,
        version INTEGER NOT NULL,
        created_at INTEGER NOT NULL
    );
";

/// 角色库。
pub struct RoleStore {
    conn: Mutex<Connection>,
}

impl RoleStore {
    /// 打开（或新建）角色库；比这版新的 schema 拒绝打开。
    pub fn open(path: impl AsRef<Path>) -> Result<Self, TeamError> {
        let conn = Connection::open(path)?;
        conn.execute_batch(CREATE_TABLES)?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM kv WHERE key = ?1",
                params![SCHEMA_KEY],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            None => {
                conn.execute(
                    "INSERT INTO kv (key, value) VALUES (?1, ?2)",
                    params![SCHEMA_KEY, encode(SCHEMA_VERSION)?],
                )?;
            }
            Some(raw) => {
                let found: u64 = serde_json::from_str(&raw)
                    .map_err(|error| TeamError::Corrupt(format!("schema 版本读不出来：{error}")))?;
                if found > SCHEMA_VERSION {
                    return Err(TeamError::SchemaTooNew {
                        found,
                        supported: SCHEMA_VERSION,
                    });
                }
                if found < SCHEMA_VERSION {
                    // 只加表/加列的低版本：表已由 CREATE_TABLES 补齐，记下新版本。
                    conn.execute(
                        "UPDATE kv SET value = ?1 WHERE key = ?2",
                        params![encode(SCHEMA_VERSION)?, SCHEMA_KEY],
                    )?;
                }
            }
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, TeamError> {
        self.conn.lock().map_err(|_| TeamError::Poisoned)
    }

    /// 入职：写正式角色和第 1 版（谁定 = 入职，为什么 = 用户原话）。
    pub fn onboard(
        &self,
        request_id: &str,
        new: NewRole,
        at: i64,
    ) -> Result<WriteReceipt, TeamError> {
        let request_id = checked_request_id(request_id)?;
        let reason = new.reason.trim();
        if reason.is_empty() {
            return Err(TeamError::Invalid("入职要写用户的原话".to_owned()));
        }
        let project_id = new
            .project_id
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let profile = new.profile.normalize()?;
        let payload = encode(serde_json::json!({
            "kind": "onboard",
            "projectId": project_id,
            "profile": profile,
            "reason": reason,
        }))?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some((action, existing, receipt)) = receipt_in(&tx, request_id)? {
            if action != "onboard" || existing != payload {
                return Err(TeamError::RequestConflict(request_id.to_owned()));
            }
            tx.commit()?;
            return Ok(receipt);
        }
        let role_id = format!("role-{}", uuid::Uuid::new_v4());
        let change = ChangeRecord {
            summary: "入职".to_owned(),
            reason: reason.to_owned(),
            decided_by: crate::DecidedBy::Onboarding,
        };
        tx.execute(
            "INSERT INTO role (id, status, project_id, current_version, created_at, updated_at)
             VALUES (?1, ?2, ?3, 1, ?4, ?4)",
            params![role_id, RoleStatus::Active.as_str(), project_id, at],
        )?;
        insert_version(&tx, &role_id, 1, &profile, &change, at)?;
        insert_receipt(&tx, request_id, "onboard", &payload, &role_id, 1, at)?;
        tx.commit()?;
        Ok(WriteReceipt {
            request_id: request_id.to_owned(),
            action: "onboard".to_owned(),
            role_id,
            version: 1,
            created_at: at,
        })
    }

    /// 先试岗：写一个草稿角色（状态 probation、没有正式版本）；草稿不进名册。
    ///
    /// 任务把草稿快照抄进自己的行里，所以草稿之后入职或丢掉都不影响已派的活。
    pub fn start_probation(
        &self,
        request_id: &str,
        new: NewRole,
        at: i64,
    ) -> Result<WriteReceipt, TeamError> {
        let request_id = checked_request_id(request_id)?;
        let reason = new.reason.trim();
        if reason.is_empty() {
            return Err(TeamError::Invalid("试岗要写用户的原话".to_owned()));
        }
        let project_id = new
            .project_id
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let profile = new.profile.normalize()?;
        let payload = encode(serde_json::json!({
            "kind": "probation",
            "projectId": project_id,
            "profile": profile,
            "reason": reason,
        }))?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some((action, existing, receipt)) = receipt_in(&tx, request_id)? {
            if action != "probation" || existing != payload {
                return Err(TeamError::RequestConflict(request_id.to_owned()));
            }
            tx.commit()?;
            return Ok(receipt);
        }
        let role_id = format!("role-{}", uuid::Uuid::new_v4());
        tx.execute(
            "INSERT INTO role (id, status, project_id, current_version, created_at, updated_at)
             VALUES (?1, ?2, ?3, 0, ?4, ?4)",
            params![role_id, RoleStatus::Probation.as_str(), project_id, at],
        )?;
        tx.execute(
            "INSERT INTO role_draft (role_id, profile, reason, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![role_id, encode(&profile)?, reason, at],
        )?;
        insert_receipt(&tx, request_id, "probation", &payload, &role_id, 0, at)?;
        tx.commit()?;
        Ok(WriteReceipt {
            request_id: request_id.to_owned(),
            action: "probation".to_owned(),
            role_id,
            version: 0,
            created_at: at,
        })
    }

    /// 试岗成功：草稿写正式第 1 版，状态转在职；草稿行删掉。
    pub fn onboard_draft(
        &self,
        request_id: &str,
        role_id: &str,
        at: i64,
    ) -> Result<WriteReceipt, TeamError> {
        let request_id = checked_request_id(request_id)?;
        let payload = encode(serde_json::json!({
            "kind": "onboard-draft",
            "roleId": role_id,
        }))?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some((action, existing, receipt)) = receipt_in(&tx, request_id)? {
            if action != "onboard-draft" || existing != payload {
                return Err(TeamError::RequestConflict(request_id.to_owned()));
            }
            tx.commit()?;
            return Ok(receipt);
        }
        let role = role_in(&tx, role_id)?.ok_or_else(|| TeamError::NotFound(role_id.to_owned()))?;
        if role.status != RoleStatus::Probation || role.current_version != 0 {
            return Err(TeamError::Invalid(format!(
                "「{role_id}」不在试岗状态，不能按草稿入职"
            )));
        }
        let draft = draft_in(&tx, role_id)?
            .ok_or_else(|| TeamError::Invalid(format!("「{role_id}」的试岗草稿不在了")))?;
        let change = ChangeRecord {
            summary: "入职".to_owned(),
            reason: draft.reason.clone(),
            decided_by: crate::DecidedBy::Onboarding,
        };
        insert_version(&tx, role_id, 1, &draft.profile, &change, at)?;
        tx.execute(
            "UPDATE role SET status = ?1, current_version = 1, updated_at = ?2 WHERE id = ?3",
            params![RoleStatus::Active.as_str(), at, role_id],
        )?;
        tx.execute(
            "DELETE FROM role_draft WHERE role_id = ?1",
            params![role_id],
        )?;
        insert_receipt(&tx, request_id, "onboard-draft", &payload, role_id, 1, at)?;
        tx.commit()?;
        Ok(WriteReceipt {
            request_id: request_id.to_owned(),
            action: "onboard-draft".to_owned(),
            role_id: role_id.to_owned(),
            version: 1,
            created_at: at,
        })
    }

    /// 试岗不要了：草稿和角色行一起丢，不进名册、不留正式版本。
    pub fn discard_draft(
        &self,
        request_id: &str,
        role_id: &str,
        at: i64,
    ) -> Result<WriteReceipt, TeamError> {
        let request_id = checked_request_id(request_id)?;
        let payload = encode(serde_json::json!({
            "kind": "discard-draft",
            "roleId": role_id,
        }))?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some((action, existing, receipt)) = receipt_in(&tx, request_id)? {
            if action != "discard-draft" || existing != payload {
                return Err(TeamError::RequestConflict(request_id.to_owned()));
            }
            tx.commit()?;
            return Ok(receipt);
        }
        let role = role_in(&tx, role_id)?.ok_or_else(|| TeamError::NotFound(role_id.to_owned()))?;
        if role.status != RoleStatus::Probation {
            return Err(TeamError::Invalid(format!(
                "「{role_id}」不是试岗草稿，不能这样丢掉"
            )));
        }
        tx.execute(
            "DELETE FROM role_draft WHERE role_id = ?1",
            params![role_id],
        )?;
        tx.execute("DELETE FROM role WHERE id = ?1", params![role_id])?;
        insert_receipt(&tx, request_id, "discard-draft", &payload, role_id, 0, at)?;
        tx.commit()?;
        Ok(WriteReceipt {
            request_id: request_id.to_owned(),
            action: "discard-draft".to_owned(),
            role_id: role_id.to_owned(),
            version: 0,
            created_at: at,
        })
    }

    /// 一个试岗草稿；没有就 None。
    pub fn draft(&self, role_id: &str) -> Result<Option<RoleDraft>, TeamError> {
        let conn = self.lock()?;
        draft_in(&conn, role_id)
    }

    /// 停用/启用（.3 的页面入口接上之前，域和测试先用这一个状态迁移）。
    ///
    /// 试岗草稿不在这条路上：草稿只有入职或丢掉两种结局。
    pub fn set_status(&self, role_id: &str, status: RoleStatus, at: i64) -> Result<(), TeamError> {
        if status == RoleStatus::Probation {
            return Err(TeamError::Invalid("不能把已有角色改回试岗".to_owned()));
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let role = role_in(&tx, role_id)?.ok_or_else(|| TeamError::NotFound(role_id.to_owned()))?;
        if role.status == RoleStatus::Probation {
            return Err(TeamError::Invalid(
                "试岗草稿不能直接停用/启用；先入职或丢掉".to_owned(),
            ));
        }
        tx.execute(
            "UPDATE role SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![status.as_str(), at, role_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 改一版：先核期望版本；过期的写入拒绝，正式版本保持原样。
    pub fn update(
        &self,
        request_id: &str,
        role_id: &str,
        expected_version: u32,
        update: RoleUpdate,
        at: i64,
    ) -> Result<WriteReceipt, TeamError> {
        let request_id = checked_request_id(request_id)?;
        if update.change.summary.trim().is_empty() {
            return Err(TeamError::Invalid("每一版都要写改了什么".to_owned()));
        }
        if update.change.reason.trim().is_empty() {
            return Err(TeamError::Invalid("每一版都要写为什么".to_owned()));
        }
        let profile = update.profile.normalize()?;
        let change = ChangeRecord {
            summary: update.change.summary.trim().to_owned(),
            reason: update.change.reason.trim().to_owned(),
            decided_by: update.change.decided_by,
        };
        let payload = encode(serde_json::json!({
            "kind": "update",
            "roleId": role_id,
            "expectedVersion": expected_version,
            "profile": profile,
            "change": change,
        }))?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some((action, existing, receipt)) = receipt_in(&tx, request_id)? {
            if action != "update" || existing != payload {
                return Err(TeamError::RequestConflict(request_id.to_owned()));
            }
            tx.commit()?;
            return Ok(receipt);
        }
        let role = role_in(&tx, role_id)?.ok_or_else(|| TeamError::NotFound(role_id.to_owned()))?;
        if role.current_version != expected_version {
            return Err(TeamError::StaleVersion {
                expected: expected_version,
                current: role.current_version,
            });
        }
        let version = role.current_version + 1;
        insert_version(&tx, role_id, version, &profile, &change, at)?;
        tx.execute(
            "UPDATE role SET current_version = ?1, updated_at = ?2 WHERE id = ?3",
            params![version, at, role_id],
        )?;
        insert_receipt(&tx, request_id, "update", &payload, role_id, version, at)?;
        tx.commit()?;
        Ok(WriteReceipt {
            request_id: request_id.to_owned(),
            action: "update".to_owned(),
            role_id: role_id.to_owned(),
            version,
            created_at: at,
        })
    }

    /// 删掉一个角色和它的全部版本/草稿；导入批次撤销用。
    ///
    /// 任务只记角色 id，角色不在了照 id 显示；流程里的旧 id 也不报错。
    pub fn delete(&self, role_id: &str) -> Result<(), TeamError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if role_in(&tx, role_id)?.is_none() {
            return Err(TeamError::NotFound(role_id.to_owned()));
        }
        tx.execute(
            "DELETE FROM role_draft WHERE role_id = ?1",
            params![role_id],
        )?;
        tx.execute(
            "DELETE FROM role_version WHERE role_id = ?1",
            params![role_id],
        )?;
        tx.execute("DELETE FROM role WHERE id = ?1", params![role_id])?;
        tx.commit()?;
        Ok(())
    }

    /// 把当前版退回指定的旧版；版本正文都留着（作为新版本导入的撤销用）。
    pub fn revert_to(&self, role_id: &str, version: u32, at: i64) -> Result<(), TeamError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if role_in(&tx, role_id)?.is_none() {
            return Err(TeamError::NotFound(role_id.to_owned()));
        }
        let exists: bool = tx
            .query_row(
                "SELECT 1 FROM role_version WHERE role_id = ?1 AND version = ?2",
                params![role_id, version],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !exists {
            return Err(TeamError::NotFound(format!("{role_id} 第 {version} 版")));
        }
        tx.execute(
            "UPDATE role SET current_version = ?1, updated_at = ?2 WHERE id = ?3",
            params![version, at, role_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 全部角色，含试岗草稿；导入查同名和撤销时用。
    pub fn all(&self) -> Result<Vec<Role>, TeamError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT id, status, project_id, current_version, created_at, updated_at
             FROM role ORDER BY created_at, id",
        )?;
        let rows = statement.query_map([], role_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// 全部角色（名册用）；按入职时间、id 排。
    pub fn list(&self) -> Result<Vec<Role>, TeamError> {
        let conn = self.lock()?;
        // 名册只有入职/停用的人；试岗草稿不进名册。
        let mut statement = conn.prepare(
            "SELECT id, status, project_id, current_version, created_at, updated_at
             FROM role WHERE status != 'probation' ORDER BY created_at, id",
        )?;
        let rows = statement.query_map([], role_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// 一个角色，找不到返回 None。
    pub fn get(&self, role_id: &str) -> Result<Option<Role>, TeamError> {
        let conn = self.lock()?;
        role_in(&conn, role_id)
    }

    /// 一个角色的全部版本，旧的在前。
    pub fn versions(&self, role_id: &str) -> Result<Vec<RoleVersion>, TeamError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT role_id, version, schema_version, profile, change, created_at
             FROM role_version WHERE role_id = ?1 ORDER BY version",
        )?;
        let rows = statement.query_map(params![role_id], version_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// 一个角色的当前版。
    pub fn current_version(&self, role_id: &str) -> Result<Option<RoleVersion>, TeamError> {
        let role = self.get(role_id)?;
        let Some(role) = role else {
            return Ok(None);
        };
        let conn = self.lock()?;
        let version = conn
            .query_row(
                "SELECT role_id, version, schema_version, profile, change, created_at
                 FROM role_version WHERE role_id = ?1 AND version = ?2",
                params![role_id, role.current_version],
                version_from_row,
            )
            .optional()?;
        Ok(version)
    }

    /// 按请求号读回执；重试时用它核对上次到底写成了什么。
    pub fn receipt(&self, request_id: &str) -> Result<Option<WriteReceipt>, TeamError> {
        let conn = self.lock()?;
        Ok(receipt_in(&conn, request_id)?.map(|(_, _, receipt)| receipt))
    }
}

fn checked_request_id(raw: &str) -> Result<&str, TeamError> {
    let request_id = raw.trim();
    if request_id.is_empty() {
        return Err(TeamError::Invalid("请求号不能为空".to_owned()));
    }
    Ok(request_id)
}

fn encode<T: serde::Serialize>(value: T) -> Result<String, TeamError> {
    serde_json::to_string(&value).map_err(|error| TeamError::Corrupt(error.to_string()))
}

fn insert_version(
    conn: &Connection,
    role_id: &str,
    version: u32,
    profile: &RoleProfile,
    change: &ChangeRecord,
    at: i64,
) -> Result<(), TeamError> {
    conn.execute(
        "INSERT INTO role_version (role_id, version, schema_version, profile, change, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            role_id,
            version,
            ROLE_SCHEMA_VERSION,
            encode(profile)?,
            encode(change)?,
            at
        ],
    )?;
    Ok(())
}

fn insert_receipt(
    conn: &Connection,
    request_id: &str,
    action: &str,
    payload: &str,
    role_id: &str,
    version: u32,
    at: i64,
) -> Result<(), TeamError> {
    conn.execute(
        "INSERT INTO write_receipt (request_id, action, payload, role_id, version, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![request_id, action, payload, role_id, version, at],
    )?;
    Ok(())
}

fn receipt_in(
    conn: &Connection,
    request_id: &str,
) -> Result<Option<(String, String, WriteReceipt)>, TeamError> {
    let row = conn
        .query_row(
            "SELECT action, payload, role_id, version, created_at
             FROM write_receipt WHERE request_id = ?1",
            params![request_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    WriteReceipt {
                        request_id: request_id.to_owned(),
                        action: row.get(0)?,
                        role_id: row.get(2)?,
                        version: row.get(3)?,
                        created_at: row.get(4)?,
                    },
                ))
            },
        )
        .optional()?;
    Ok(row)
}

fn draft_in(conn: &Connection, role_id: &str) -> Result<Option<RoleDraft>, TeamError> {
    conn.query_row(
        "SELECT role_id, profile, reason, created_at FROM role_draft WHERE role_id = ?1",
        params![role_id],
        |row| {
            let profile: String = row.get(1)?;
            Ok(RoleDraft {
                role_id: row.get(0)?,
                profile: serde_json::from_str(&profile).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        1,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?,
                reason: row.get(2)?,
                created_at: row.get(3)?,
            })
        },
    )
    .optional()
    .map_err(TeamError::from)
}

fn role_in(conn: &Connection, role_id: &str) -> Result<Option<Role>, TeamError> {
    Ok(conn
        .query_row(
            "SELECT id, status, project_id, current_version, created_at, updated_at
             FROM role WHERE id = ?1",
            params![role_id],
            role_from_row,
        )
        .optional()?)
}

fn role_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Role> {
    let status: String = row.get(1)?;
    let status = RoleStatus::parse(&status).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(error)),
        )
    })?;
    Ok(Role {
        id: row.get(0)?,
        status,
        project_id: row.get(2)?,
        current_version: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

fn version_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoleVersion> {
    let schema_version: u32 = row.get(2)?;
    if schema_version > ROLE_SCHEMA_VERSION {
        return Err(rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Integer,
            Box::new(std::io::Error::other(format!(
                "角色版本 schema {schema_version} 比这版支持的 {ROLE_SCHEMA_VERSION} 新"
            ))),
        ));
    }
    let profile: String = row.get(3)?;
    let change: String = row.get(4)?;
    let profile: RoleProfile = serde_json::from_str(&profile).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            3,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(error)),
        )
    })?;
    let change: ChangeRecord = serde_json::from_str(&change).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(error)),
        )
    })?;
    Ok(RoleVersion {
        role_id: row.get(0)?,
        version: row.get(1)?,
        schema_version,
        profile,
        change,
        created_at: row.get(5)?,
    })
}

//! 导入来源记录：<数据目录>/share.sqlite。一次导入一批，每项记本地 id 和怎么处理。

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::ShareError;
use crate::model::{ImportMode, ItemKind, ShareBatch, ShareBatchItem};

/// 来源库文件名；和任务库、角色库、流程库同放在数据目录。
pub const SHARE_DB_FILE: &str = "share.sqlite";
const SCHEMA_VERSION: u64 = 1;
const SCHEMA_KEY: &str = "schema_version";
const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS share_batch (
        id TEXT PRIMARY KEY,
        file TEXT NOT NULL,
        from_name TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS share_batch_item (
        batch_id TEXT NOT NULL,
        seq INTEGER NOT NULL,
        kind TEXT NOT NULL,
        local_id TEXT NOT NULL,
        source_id TEXT NOT NULL,
        name TEXT NOT NULL,
        source_version TEXT NOT NULL,
        mode TEXT NOT NULL,
        before_version INTEGER,
        pending_upstream_id INTEGER,
        needs TEXT NOT NULL,
        PRIMARY KEY (batch_id, seq)
    );
";

/// 导入来源库。
pub struct ShareStore {
    conn: Mutex<Connection>,
}

impl ShareStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ShareError> {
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
                    params![SCHEMA_KEY, SCHEMA_VERSION.to_string()],
                )?;
            }
            Some(raw) => {
                let found: u64 = serde_json::from_str(&raw).unwrap_or(0);
                if found > SCHEMA_VERSION {
                    return Err(ShareError::Corrupt(format!(
                        "来源库 schema 是 {found}，这里只认 {SCHEMA_VERSION}"
                    )));
                }
            }
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, ShareError> {
        self.conn
            .lock()
            .map_err(|_| ShareError::Corrupt("来源库锁被毒化".to_owned()))
    }

    /// 记一批；同一 id 重复写是同一批，不改。
    pub fn create_batch(&self, batch: &ShareBatch) -> Result<(), ShareError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO share_batch (id, file, from_name, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![batch.id, batch.file, batch.from_name, batch.created_at],
        )?;
        if inserted == 0 {
            tx.commit()?;
            return Ok(());
        }
        for (seq, item) in batch.items.iter().enumerate() {
            let needs = serde_json::to_string(&item.needs)
                .map_err(|error| ShareError::Corrupt(error.to_string()))?;
            tx.execute(
                "INSERT INTO share_batch_item
                 (batch_id, seq, kind, local_id, source_id, name, source_version, mode,
                  before_version, pending_upstream_id, needs)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    batch.id,
                    i64::try_from(seq).map_err(|_| ShareError::Corrupt("项太多".to_owned()))?,
                    item.kind.as_str(),
                    item.local_id,
                    item.source_id,
                    item.name,
                    item.source_version,
                    item.mode.as_str(),
                    item.before_version.map(i64::from),
                    item.pending_upstream_id,
                    needs,
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 全部导入批次，新的在前。
    pub fn list_batches(&self) -> Result<Vec<ShareBatch>, ShareError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT id, file, from_name, created_at FROM share_batch ORDER BY created_at DESC, id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(ShareBatch {
                id: row.get(0)?,
                file: row.get(1)?,
                from_name: row.get(2)?,
                created_at: row.get(3)?,
                items: Vec::new(),
            })
        })?;
        let mut batches = rows.collect::<Result<Vec<_>, _>>()?;
        for batch in &mut batches {
            batch.items = items_in(&conn, &batch.id)?;
        }
        Ok(batches)
    }

    /// 删一批来源记录；物品由服务层先撤。
    pub fn delete_batch(&self, batch_id: &str) -> Result<(), ShareError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM share_batch_item WHERE batch_id = ?1",
            params![batch_id],
        )?;
        tx.execute("DELETE FROM share_batch WHERE id = ?1", params![batch_id])?;
        tx.commit()?;
        Ok(())
    }
}

fn items_in(conn: &Connection, batch_id: &str) -> Result<Vec<ShareBatchItem>, ShareError> {
    let mut statement = conn.prepare(
        "SELECT kind, local_id, source_id, name, source_version, mode, before_version,
                pending_upstream_id, needs
         FROM share_batch_item WHERE batch_id = ?1 ORDER BY seq",
    )?;
    let rows = statement.query_map(params![batch_id], |row| {
        let kind: String = row.get(0)?;
        let mode: String = row.get(5)?;
        let needs: String = row.get(8)?;
        Ok((
            kind,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            mode,
            row.get::<_, Option<i64>>(6)?,
            row.get::<_, Option<i64>>(7)?,
            needs,
        ))
    })?;
    let mut items = Vec::new();
    for row in rows {
        let (
            kind,
            local_id,
            source_id,
            name,
            source_version,
            mode,
            before_version,
            pending_upstream_id,
            needs,
        ) = row?;
        let kind = ItemKind::parse(&kind)
            .ok_or_else(|| ShareError::Corrupt(format!("不认识的项类型：{kind}")))?;
        let mode = ImportMode::parse(&mode)
            .ok_or_else(|| ShareError::Corrupt(format!("不认识的导入方式：{mode}")))?;
        let needs = serde_json::from_str(&needs)
            .map_err(|error| ShareError::Corrupt(format!("缺项读不出来：{error}")))?;
        items.push(ShareBatchItem {
            kind,
            local_id,
            source_id,
            name,
            source_version,
            mode,
            before_version: before_version.map(|value| u32::try_from(value).unwrap_or(0)),
            pending_upstream_id,
            needs,
        });
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Need;

    fn batch() -> ShareBatch {
        ShareBatch {
            id: "batch-1".to_owned(),
            file: "周报.aios".to_owned(),
            from_name: "小王".to_owned(),
            created_at: 10,
            items: vec![
                ShareBatchItem {
                    kind: ItemKind::Flow,
                    local_id: "flow-imported".to_owned(),
                    source_id: "f1".to_owned(),
                    name: "周报".to_owned(),
                    source_version: "2".to_owned(),
                    mode: ImportMode::Created,
                    before_version: None,
                    pending_upstream_id: None,
                    needs: vec![Need {
                        what: "MCP · 邮件".to_owned(),
                        how: "要授权".to_owned(),
                        used_by: "运营".to_owned(),
                    }],
                },
                ShareBatchItem {
                    kind: ItemKind::Role,
                    local_id: "role-draft".to_owned(),
                    source_id: "r1".to_owned(),
                    name: "运营".to_owned(),
                    source_version: "3".to_owned(),
                    mode: ImportMode::NewVersion,
                    before_version: Some(2),
                    pending_upstream_id: None,
                    needs: Vec::new(),
                },
            ],
        }
    }

    #[test]
    fn batch_round_trips_with_needs_and_versions() {
        let dir = tempfile::tempdir().unwrap();
        let store = ShareStore::open(dir.path().join(SHARE_DB_FILE)).unwrap();
        store.create_batch(&batch()).unwrap();
        let batches = store.list_batches().unwrap();
        assert_eq!(batches, vec![batch()]);
    }

    #[test]
    fn deleting_a_batch_removes_its_items() {
        let dir = tempfile::tempdir().unwrap();
        let store = ShareStore::open(dir.path().join(SHARE_DB_FILE)).unwrap();
        store.create_batch(&batch()).unwrap();
        store.delete_batch("batch-1").unwrap();
        assert!(store.list_batches().unwrap().is_empty());
    }
}

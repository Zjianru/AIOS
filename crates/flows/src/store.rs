//! 流程库：一个 SQLite 连接放在锁后；新建、存新版本、归档/恢复和回执都在事务里写。
//!
//! 期望版本在这层校验：和别人同时改时，旧的那张写入拒绝，库里的正式版本不动。
//! 同一个请求号只生效一次；相同请求号配不同内容报冲突。

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::FlowError;
use crate::model::{
    DecidedBy, FLOW_SCHEMA_VERSION, Flow, FlowGraph, FlowSourceKind, FlowUpdate, FlowVersion,
    NewFlow, WriteReceipt,
};

/// 流程库 schema 版本；加字段/表时升。
pub const SCHEMA_VERSION: u64 = 1;
const SCHEMA_KEY: &str = "schema_version";

const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS flow (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        source_kind TEXT NOT NULL,
        source TEXT NOT NULL,
        draft INTEGER NOT NULL,
        archived INTEGER NOT NULL,
        current_version INTEGER NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS flow_version (
        flow_id TEXT NOT NULL,
        version INTEGER NOT NULL,
        schema_version INTEGER NOT NULL,
        graph TEXT NOT NULL,
        note TEXT NOT NULL,
        decided_by TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (flow_id, version)
    );
    CREATE TABLE IF NOT EXISTS write_receipt (
        request_id TEXT PRIMARY KEY,
        action TEXT NOT NULL,
        payload TEXT NOT NULL,
        flow_id TEXT NOT NULL,
        version INTEGER NOT NULL,
        created_at INTEGER NOT NULL
    );
";

/// 流程库。
pub struct FlowStore {
    conn: Mutex<Connection>,
}

impl FlowStore {
    /// 打开（或新建）流程库；比这版新的 schema 拒绝打开。
    pub fn open(path: impl AsRef<Path>) -> Result<Self, FlowError> {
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
                    .map_err(|error| FlowError::Corrupt(format!("schema 版本读不出来：{error}")))?;
                if found > SCHEMA_VERSION {
                    return Err(FlowError::SchemaTooNew {
                        found,
                        supported: SCHEMA_VERSION,
                    });
                }
                if found < SCHEMA_VERSION {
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

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, FlowError> {
        self.conn.lock().map_err(|_| FlowError::Poisoned)
    }

    /// 新建：写正式流程和第 1 版；草稿 = true，第一次保存后转正。
    pub fn create(
        &self,
        request_id: &str,
        new: NewFlow,
        at: i64,
    ) -> Result<WriteReceipt, FlowError> {
        let request_id = checked_request_id(request_id)?;
        let name = new.name.trim();
        if name.is_empty() {
            return Err(FlowError::Invalid("流程的名字不能为空".to_owned()));
        }
        let source = new.source.trim();
        let mut graph = new.graph;
        graph.normalize()?;
        let payload = encode(serde_json::json!({
            "kind": "create",
            "name": name,
            "sourceKind": new.source_kind,
            "source": source,
            "graph": graph,
        }))?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some((action, existing, receipt)) = receipt_in(&tx, request_id)? {
            if action != "create" || existing != payload {
                return Err(FlowError::RequestConflict(request_id.to_owned()));
            }
            tx.commit()?;
            return Ok(receipt);
        }
        let flow_id = format!("flow-{}", uuid::Uuid::new_v4());
        tx.execute(
            "INSERT INTO flow (id, name, source_kind, source, draft, archived, current_version, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 1, 0, 1, ?5, ?5)",
            params![flow_id, name, new.source_kind.as_str(), source, at],
        )?;
        insert_version(&tx, &flow_id, 1, &graph, "新建", DecidedBy::User, at)?;
        insert_receipt(&tx, request_id, "create", &payload, &flow_id, 1, at)?;
        tx.commit()?;
        Ok(WriteReceipt {
            request_id: request_id.to_owned(),
            action: "create".to_owned(),
            flow_id,
            version: 1,
            created_at: at,
        })
    }

    /// 存一个新版本：先核期望版本；过期的写入拒绝，正式版本保持原样。
    pub fn save(
        &self,
        request_id: &str,
        flow_id: &str,
        expected_version: u32,
        update: FlowUpdate,
        at: i64,
    ) -> Result<WriteReceipt, FlowError> {
        let request_id = checked_request_id(request_id)?;
        let note = update.note.trim();
        if note.is_empty() {
            return Err(FlowError::Invalid("每一版都要写改了什么".to_owned()));
        }
        let mut graph = update.graph;
        graph.normalize()?;
        let name = update
            .name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let payload = encode(serde_json::json!({
            "kind": "save",
            "flowId": flow_id,
            "expectedVersion": expected_version,
            "name": name,
            "graph": graph,
            "note": note,
            "decidedBy": update.decided_by,
        }))?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some((action, existing, receipt)) = receipt_in(&tx, request_id)? {
            if action != "save" || existing != payload {
                return Err(FlowError::RequestConflict(request_id.to_owned()));
            }
            tx.commit()?;
            return Ok(receipt);
        }
        let flow = flow_in(&tx, flow_id)?.ok_or_else(|| FlowError::NotFound(flow_id.to_owned()))?;
        if flow.archived {
            return Err(FlowError::Invalid("这个流程归档了，先恢复再改".to_owned()));
        }
        if flow.current_version != expected_version {
            return Err(FlowError::StaleVersion {
                expected: expected_version,
                current: flow.current_version,
            });
        }
        let version = flow.current_version + 1;
        insert_version(&tx, flow_id, version, &graph, note, update.decided_by, at)?;
        tx.execute(
            "UPDATE flow SET name = COALESCE(?1, name), draft = 0, current_version = ?2, updated_at = ?3 WHERE id = ?4",
            params![name, version, at, flow_id],
        )?;
        insert_receipt(&tx, request_id, "save", &payload, flow_id, version, at)?;
        tx.commit()?;
        Ok(WriteReceipt {
            request_id: request_id.to_owned(),
            action: "save".to_owned(),
            flow_id: flow_id.to_owned(),
            version,
            created_at: at,
        })
    }

    /// 归档/恢复；归档不改版本，只改流程头上的标记。
    pub fn set_archived(
        &self,
        request_id: &str,
        flow_id: &str,
        archived: bool,
        at: i64,
    ) -> Result<WriteReceipt, FlowError> {
        let request_id = checked_request_id(request_id)?;
        let payload = encode(serde_json::json!({
            "kind": "archive",
            "flowId": flow_id,
            "archived": archived,
        }))?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some((action, existing, receipt)) = receipt_in(&tx, request_id)? {
            if action != "archive" || existing != payload {
                return Err(FlowError::RequestConflict(request_id.to_owned()));
            }
            tx.commit()?;
            return Ok(receipt);
        }
        let flow = flow_in(&tx, flow_id)?.ok_or_else(|| FlowError::NotFound(flow_id.to_owned()))?;
        tx.execute(
            "UPDATE flow SET archived = ?1, updated_at = ?2 WHERE id = ?3",
            params![i64::from(archived), at, flow_id],
        )?;
        insert_receipt(
            &tx,
            request_id,
            "archive",
            &payload,
            flow_id,
            flow.current_version,
            at,
        )?;
        tx.commit()?;
        Ok(WriteReceipt {
            request_id: request_id.to_owned(),
            action: "archive".to_owned(),
            flow_id: flow_id.to_owned(),
            version: flow.current_version,
            created_at: at,
        })
    }

    /// 删掉一个流程和它的全部版本；导入批次撤销用。
    ///
    /// 任务里记的 flow id 保持原样：读口找不到流程时照 id 显示，不报错。
    pub fn delete(&self, flow_id: &str) -> Result<(), FlowError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if flow_in(&tx, flow_id)?.is_none() {
            return Err(FlowError::NotFound(flow_id.to_owned()));
        }
        tx.execute(
            "DELETE FROM flow_version WHERE flow_id = ?1",
            params![flow_id],
        )?;
        tx.execute("DELETE FROM flow WHERE id = ?1", params![flow_id])?;
        tx.commit()?;
        Ok(())
    }

    /// 把当前版退回指定的旧版；版本正文都留着（作为新版本导入的撤销用）。
    pub fn revert_to(&self, flow_id: &str, version: u32, at: i64) -> Result<(), FlowError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if flow_in(&tx, flow_id)?.is_none() {
            return Err(FlowError::NotFound(flow_id.to_owned()));
        }
        let exists: bool = tx
            .query_row(
                "SELECT 1 FROM flow_version WHERE flow_id = ?1 AND version = ?2",
                params![flow_id, version],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !exists {
            return Err(FlowError::NotFound(format!("{flow_id} 第 {version} 版")));
        }
        tx.execute(
            "UPDATE flow SET current_version = ?1, draft = 0, updated_at = ?2 WHERE id = ?3",
            params![version, at, flow_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 全部流程；新建的在前（列表页自己排）。
    pub fn list(&self) -> Result<Vec<Flow>, FlowError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT id, name, source_kind, source, draft, archived, current_version, created_at, updated_at
             FROM flow ORDER BY created_at DESC, id",
        )?;
        let rows = statement.query_map([], flow_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// 一个流程，找不到返回 None。
    pub fn get(&self, flow_id: &str) -> Result<Option<Flow>, FlowError> {
        let conn = self.lock()?;
        flow_in(&conn, flow_id)
    }

    /// 一个流程的全部版本，旧的在前。
    pub fn versions(&self, flow_id: &str) -> Result<Vec<FlowVersion>, FlowError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT flow_id, version, schema_version, graph, note, decided_by, created_at
             FROM flow_version WHERE flow_id = ?1 ORDER BY version",
        )?;
        let rows = statement.query_map(params![flow_id], version_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// 一个流程的当前版。
    pub fn current_version(&self, flow_id: &str) -> Result<Option<FlowVersion>, FlowError> {
        let flow = self.get(flow_id)?;
        let Some(flow) = flow else {
            return Ok(None);
        };
        let conn = self.lock()?;
        let version = conn
            .query_row(
                "SELECT flow_id, version, schema_version, graph, note, decided_by, created_at
                 FROM flow_version WHERE flow_id = ?1 AND version = ?2",
                params![flow_id, flow.current_version],
                version_from_row,
            )
            .optional()?;
        Ok(version)
    }

    /// 指定的一版；版本链里点开旧版用。
    pub fn version(&self, flow_id: &str, version: u32) -> Result<Option<FlowVersion>, FlowError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT flow_id, version, schema_version, graph, note, decided_by, created_at
                 FROM flow_version WHERE flow_id = ?1 AND version = ?2",
                params![flow_id, version],
                version_from_row,
            )
            .optional()?)
    }

    /// 按请求号读回执；重试时用它核对上次到底写成了什么。
    pub fn receipt(&self, request_id: &str) -> Result<Option<WriteReceipt>, FlowError> {
        let conn = self.lock()?;
        Ok(receipt_in(&conn, request_id)?.map(|(_, _, receipt)| receipt))
    }
}

fn checked_request_id(raw: &str) -> Result<&str, FlowError> {
    let request_id = raw.trim();
    if request_id.is_empty() {
        return Err(FlowError::Invalid("请求号不能为空".to_owned()));
    }
    Ok(request_id)
}

fn encode<T: serde::Serialize>(value: T) -> Result<String, FlowError> {
    serde_json::to_string(&value).map_err(|error| FlowError::Corrupt(error.to_string()))
}

fn insert_version(
    conn: &Connection,
    flow_id: &str,
    version: u32,
    graph: &FlowGraph,
    note: &str,
    decided_by: DecidedBy,
    at: i64,
) -> Result<(), FlowError> {
    conn.execute(
        "INSERT INTO flow_version (flow_id, version, schema_version, graph, note, decided_by, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            flow_id,
            version,
            FLOW_SCHEMA_VERSION,
            encode(graph)?,
            note,
            decided_by.as_str(),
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
    flow_id: &str,
    version: u32,
    at: i64,
) -> Result<(), FlowError> {
    conn.execute(
        "INSERT INTO write_receipt (request_id, action, payload, flow_id, version, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![request_id, action, payload, flow_id, version, at],
    )?;
    Ok(())
}

fn receipt_in(
    conn: &Connection,
    request_id: &str,
) -> Result<Option<(String, String, WriteReceipt)>, FlowError> {
    let row = conn
        .query_row(
            "SELECT action, payload, flow_id, version, created_at
             FROM write_receipt WHERE request_id = ?1",
            params![request_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    WriteReceipt {
                        request_id: request_id.to_owned(),
                        action: row.get(0)?,
                        flow_id: row.get(2)?,
                        version: row.get(3)?,
                        created_at: row.get(4)?,
                    },
                ))
            },
        )
        .optional()?;
    Ok(row)
}

fn flow_in(conn: &Connection, flow_id: &str) -> Result<Option<Flow>, FlowError> {
    Ok(conn
        .query_row(
            "SELECT id, name, source_kind, source, draft, archived, current_version, created_at, updated_at
             FROM flow WHERE id = ?1",
            params![flow_id],
            flow_from_row,
        )
        .optional()?)
}

fn flow_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Flow> {
    let source_kind: String = row.get(2)?;
    let source_kind = FlowSourceKind::parse(&source_kind).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(error)),
        )
    })?;
    Ok(Flow {
        id: row.get(0)?,
        name: row.get(1)?,
        source_kind,
        source: row.get(3)?,
        draft: row.get(4)?,
        archived: row.get(5)?,
        current_version: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

fn version_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<FlowVersion> {
    let schema_version: u32 = row.get(2)?;
    if schema_version > FLOW_SCHEMA_VERSION {
        return Err(rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Integer,
            Box::new(std::io::Error::other(format!(
                "流程版本 schema {schema_version} 比这版支持的 {FLOW_SCHEMA_VERSION} 新"
            ))),
        ));
    }
    let graph: String = row.get(3)?;
    let graph: FlowGraph = serde_json::from_str(&graph).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            3,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(error)),
        )
    })?;
    let decided_by: String = row.get(5)?;
    let decided_by = DecidedBy::parse(&decided_by).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            5,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(error)),
        )
    })?;
    Ok(FlowVersion {
        flow_id: row.get(0)?,
        version: row.get(1)?,
        schema_version,
        graph,
        note: row.get(4)?,
        decided_by,
        created_at: row.get(6)?,
    })
}

//! 删掉一个原件（导入批次撤销用）和一条待决定的上游版本。
//!
//! 只给导入撤销用：删原件连同它的复制版、版本记录、用量、上游记录和磁盘内容。
//! 任务里记过的技能 id 不退；读不到技能时页面照 id 显示。

use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::SkillStoreError;
use crate::store::SkillStore;

impl SkillStore {
    /// 删掉一个原件和它名下的全部东西；不存在算成功。
    pub fn remove_origin(&self, origin_id: &str) -> Result<(), SkillStoreError> {
        let origin = self.origin(origin_id)?;
        let copy_ids: Vec<String> = {
            let conn = self.lock();
            let mut statement = conn.prepare("SELECT id FROM skill_copy WHERE origin_id = ?1")?;
            let rows = statement.query_map(params![origin_id], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let upstream_ids: Vec<i64> = {
            let conn = self.lock();
            let mut statement =
                conn.prepare("SELECT id FROM skill_upstream WHERE origin_id = ?1")?;
            let rows = statement.query_map(params![origin_id], |row| row.get::<_, i64>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for copy_id in &copy_ids {
            delete_copy_in(&tx, copy_id)?;
        }
        for upstream_id in &upstream_ids {
            delete_upstream_in(&tx, *upstream_id)?;
        }
        tx.execute(
            "DELETE FROM skill_upstream WHERE origin_id = ?1",
            params![origin_id],
        )?;
        tx.execute(
            "DELETE FROM skill_upstream_check WHERE origin_id = ?1",
            params![origin_id],
        )?;
        tx.execute(
            "DELETE FROM skill_upstream_never WHERE origin_id = ?1",
            params![origin_id],
        )?;
        tx.execute(
            "DELETE FROM skill_copy_pin WHERE origin_id = ?1",
            params![origin_id],
        )?;
        tx.execute(
            "DELETE FROM skill_use WHERE target_kind = 'origin' AND target_id = ?1",
            params![origin_id],
        )?;
        tx.execute(
            "DELETE FROM skill_act WHERE owner_kind = 'origin' AND owner_id = ?1",
            params![origin_id],
        )?;
        tx.execute(
            "DELETE FROM skill_act_reject WHERE owner_kind = 'origin' AND owner_id = ?1",
            params![origin_id],
        )?;
        tx.execute(
            "DELETE FROM skill_source WHERE origin_id = ?1",
            params![origin_id],
        )?;
        tx.execute(
            "DELETE FROM skill_origin_version WHERE origin_id = ?1",
            params![origin_id],
        )?;
        tx.execute("DELETE FROM skill_origin WHERE id = ?1", params![origin_id])?;
        tx.commit()?;
        drop(conn);
        if let Some(origin) = origin {
            crate::tree::remove_path(&origin.content_path)?;
            let records = self
                .data_dir
                .join(crate::SKILL_RECORDS_DIR)
                .join(crate::ORIGIN_RECORDS_DIR)
                .join(origin_id);
            crate::tree::remove_path(&records)?;
        }
        Ok(())
    }

    /// 撤掉一条还没定下来的上游版本；不是 pending/不存在算成功，不动已接受的结果。
    pub fn discard_pending_upstream(&self, upstream_id: i64) -> Result<(), SkillStoreError> {
        let head: Option<(String, i64, String)> = {
            let conn = self.lock();
            conn.query_row(
                "SELECT origin_id, to_version, status FROM skill_upstream WHERE id = ?1",
                params![upstream_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
        };
        let Some((origin_id, to_version, status)) = head else {
            return Ok(());
        };
        if status != "pending" {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        delete_upstream_in(&tx, upstream_id)?;
        tx.execute(
            "DELETE FROM skill_upstream WHERE id = ?1",
            params![upstream_id],
        )?;
        tx.commit()?;
        drop(conn);
        let snapshot =
            self.origin_snapshot_path(&origin_id, u32::try_from(to_version).unwrap_or(0));
        crate::tree::remove_path(&snapshot)?;
        Ok(())
    }
}

fn delete_copy_in(conn: &rusqlite::Connection, copy_id: &str) -> Result<(), SkillStoreError> {
    conn.execute(
        "DELETE FROM skill_change_file WHERE change_id IN
         (SELECT id FROM skill_change WHERE copy_id = ?1)",
        params![copy_id],
    )?;
    conn.execute(
        "DELETE FROM skill_change_undo WHERE copy_id = ?1",
        params![copy_id],
    )?;
    conn.execute(
        "DELETE FROM skill_change WHERE copy_id = ?1",
        params![copy_id],
    )?;
    conn.execute(
        "DELETE FROM skill_copy_version WHERE copy_id = ?1",
        params![copy_id],
    )?;
    conn.execute(
        "DELETE FROM skill_use WHERE target_kind = 'copy' AND target_id = ?1",
        params![copy_id],
    )?;
    conn.execute(
        "DELETE FROM skill_copy_pin WHERE copy_id = ?1",
        params![copy_id],
    )?;
    conn.execute(
        "DELETE FROM skill_upstream_touch WHERE copy_id = ?1",
        params![copy_id],
    )?;
    conn.execute("DELETE FROM skill_copy WHERE id = ?1", params![copy_id])?;
    Ok(())
}

fn delete_upstream_in(
    conn: &rusqlite::Connection,
    upstream_id: i64,
) -> Result<(), SkillStoreError> {
    conn.execute(
        "DELETE FROM skill_upstream_file WHERE upstream_id = ?1",
        params![upstream_id],
    )?;
    conn.execute(
        "DELETE FROM skill_upstream_touch WHERE upstream_id = ?1",
        params![upstream_id],
    )?;
    conn.execute(
        "DELETE FROM skill_upstream_decision WHERE upstream_id = ?1",
        params![upstream_id],
    )?;
    conn.execute(
        "DELETE FROM skill_upstream_pin WHERE upstream_id = ?1",
        params![upstream_id],
    )?;
    Ok(())
}

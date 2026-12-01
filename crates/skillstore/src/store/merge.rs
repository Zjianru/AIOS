//! 把合并稿写进复制版：先写临时树，再换内容，最后记一行改动。
//!
//! 只有确认卡确认后调用；这里不判断用户意图，也不碰原件。写库失败时把复制版
//! 内容放回写前那版快照，别让库和磁盘不一致。

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::params;

use crate::SkillStoreError;
use crate::merge::MergeWrite;
use crate::model::{Change, ChangeFrom, ChangeInput};
use crate::tree;

use super::SkillStore;

impl SkillStore {
    /// 把已经解决完的合并稿写成复制版的新一版，并记一行改动。
    ///
    /// 'base_origin_version' 是这次合并用的新原件版本；复制版之后以它为 base。
    pub fn apply_merge(&self, write: MergeWrite<'_>) -> Result<Change, SkillStoreError> {
        let MergeWrite {
            copy_id,
            plan,
            what,
            why,
            reference,
            base_origin_version,
            at,
        } = write;
        plan.validate()?;
        let copy = self.copy_required(copy_id)?;
        let current_snapshot = self.copy_snapshot_path(copy_id, copy.version);
        if !current_snapshot.is_dir() {
            return Err(SkillStoreError::MissingSnapshot {
                version: copy.version,
                path: current_snapshot,
            });
        }
        let temporary = self.merge_temp_path(copy_id);
        if let Err(error) = plan.write_to(&temporary) {
            tree::remove_path(&temporary)?;
            return Err(error);
        }
        if let Err(error) = tree::replace_tree(&temporary, &copy.content_path) {
            tree::remove_path(&temporary)?;
            return Err(error);
        }
        let input = ChangeInput {
            what: what.to_owned(),
            why: why.to_owned(),
            from: ChangeFrom::KindAsked,
            reference: Some(reference.to_owned()),
        };
        match self.record_change(copy_id, input, at) {
            Ok(change) => {
                let updated = {
                    let conn = self.lock();
                    conn.execute(
                        "UPDATE skill_copy SET base_origin_version = ?1 WHERE id = ?2",
                        params![i64::from(base_origin_version), copy_id],
                    )?
                };
                if updated == 0 {
                    return Err(SkillStoreError::CopyNotFound(copy_id.to_owned()));
                }
                tree::remove_path(&temporary)?;
                Ok(change)
            }
            Err(error) => {
                match tree::replace_tree(&current_snapshot, &copy.content_path) {
                    Ok(()) => {}
                    Err(restore) => {
                        return Err(SkillStoreError::CorruptData(format!(
                            "合并写库失败（{error}），把复制版放回 v{} 也失败（{restore}）",
                            copy.version
                        )));
                    }
                }
                tree::remove_path(&temporary)?;
                Err(error)
            }
        }
    }

    fn merge_temp_path(&self, copy_id: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        self.data_dir
            .join(crate::SKILL_RECORDS_DIR)
            .join("merge")
            .join(format!("{copy_id}-{}-{nanos}", std::process::id()))
    }
}

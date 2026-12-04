//! 查新版：解析一步在 'crate::upstream'，这里把结果落库并算改动/touches。
//!
//! 节奏由调用方决定：服务启动时调一次 'check_all'，Kind 按需调 'check_origin'；
//! 这里没有定时器，也没有自定的 24 小时间隔。

use std::collections::BTreeSet;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::SkillStoreError;
use crate::merge::{MergePlan, MergeResolution};
use crate::model::{ChangeAction, ChangeFrom, ChangeInput, Origin, Place, SourceKind};
use crate::tree::{self, FileMeta};
use crate::upstream::{
    CheckReport, ResolvedUpstream, SourceSpec, StoredSource, UpstreamApplied, UpstreamApply,
    UpstreamCheck, UpstreamChoice, UpstreamDecision, UpstreamDecisionState, UpstreamFile,
    UpstreamPlace, UpstreamRecord, UpstreamSource, UpstreamStatus, UpstreamTouch,
};

use super::{
    SkillStore, conversion_error, file_meta, path_from_blob, place_from_row, size_to_db, u32_column,
};

/// 一处复制版做三路合并要的三个目录和当前合并稿；Kind 回填冲突前先读它。
#[derive(Debug, Clone)]
pub struct MergeSource {
    pub origin_id: String,
    pub place: UpstreamPlace,
    pub copy_id: String,
    pub base: PathBuf,
    pub ours: PathBuf,
    pub theirs: PathBuf,
    pub plan: MergePlan,
}

impl SkillStore {
    /// 给原件配来源；查新版只认这里配过的来源。
    pub fn set_source(
        &self,
        origin_id: &str,
        spec: SourceSpec,
        at: i64,
    ) -> Result<StoredSource, SkillStoreError> {
        validate_source(&spec)?;
        let conn = self.lock();
        let updated = conn.execute(
            "UPDATE skill_origin SET source_kind = ?1 WHERE id = ?2",
            params![spec.kind.as_str(), origin_id],
        )?;
        if updated == 0 {
            return Err(SkillStoreError::OriginNotFound(origin_id.to_owned()));
        }
        let seen_commit = spec.commit.clone();
        conn.execute(
            "INSERT INTO skill_source \
             (origin_id, kind, repo, path, git_ref, commit_sha, license, seen_commit, checked_at, last_error) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL) \
             ON CONFLICT(origin_id) DO UPDATE SET \
             kind = excluded.kind, repo = excluded.repo, path = excluded.path, \
             git_ref = excluded.git_ref, commit_sha = excluded.commit_sha, license = excluded.license, \
             seen_commit = excluded.seen_commit, checked_at = excluded.checked_at, last_error = NULL",
            params![
                origin_id,
                spec.kind.as_str(),
                spec.repo.as_deref(),
                spec.path.as_deref(),
                spec.git_ref.as_deref(),
                spec.commit.as_deref(),
                spec.license.as_deref(),
                seen_commit.as_deref(),
                at
            ],
        )?;
        Ok(StoredSource {
            spec,
            seen_commit,
            checked_at: Some(at),
            last_error: None,
        })
    }

    /// 一个原件配过的来源。
    pub fn source(&self, origin_id: &str) -> Result<Option<StoredSource>, SkillStoreError> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                "SELECT kind, repo, path, git_ref, commit_sha, license, seen_commit, checked_at, last_error \
                 FROM skill_source WHERE origin_id = ?1",
                params![origin_id],
                decode_source,
            )
            .optional()?)
    }

    /// 查一个原件的新版。失败也只在库里记一行，不把错误抛给页面。
    pub fn check_origin(
        &self,
        source: &dyn UpstreamSource,
        origin_id: &str,
        at: i64,
    ) -> Result<CheckReport, SkillStoreError> {
        let origin = self
            .origin(origin_id)?
            .ok_or_else(|| SkillStoreError::OriginNotFound(origin_id.to_owned()))?;
        let Some(stored) = self.source(origin_id)? else {
            return Ok(CheckReport::Skipped);
        };
        if !stored.spec.kind.needs_upstream_check() {
            return Ok(CheckReport::Skipped);
        }
        let resolved = match source.resolve(&stored) {
            Ok(resolved) => resolved,
            Err(error) => {
                self.record_failure(origin_id, &error, at)?;
                return Ok(CheckReport::Failed(error));
            }
        };
        if stored.spec.kind.is_github()
            && let (Some(commit), Some(seen)) =
                (resolved.commit.as_deref(), stored.seen_commit.as_deref())
            && commit == seen
        {
            self.record_unchanged(origin_id, at)?;
            return Ok(CheckReport::Unchanged);
        }
        let fetched = match source.fetch(&stored, &resolved) {
            Ok(fetched) => fetched,
            Err(error) => {
                self.record_failure(origin_id, &error, at)?;
                return Ok(CheckReport::Failed(error));
            }
        };
        let whole_hash = match tree::tree_hash(fetched.path()) {
            Ok(hash) => hash,
            Err(error) => {
                let message = error.to_string();
                self.record_failure(origin_id, &message, at)?;
                return Ok(CheckReport::Failed(message));
            }
        };
        if whole_hash == origin.whole_hash {
            self.record_same_content(origin_id, &stored, &resolved, at)?;
            return Ok(CheckReport::SameContent);
        }
        let record =
            self.record_new_upstream(&origin, &stored, &resolved, fetched.path(), &whole_hash, at)?;
        Ok(CheckReport::NewVersion(Box::new(record)))
    }

    /// 本次启动要查的来源都查一遍；本地/Kind 写的不进。
    pub fn check_all(
        &self,
        source: &dyn UpstreamSource,
        at: i64,
    ) -> Result<Vec<(String, CheckReport)>, SkillStoreError> {
        let mut reports = Vec::new();
        for origin in self.list_origins()? {
            if self.source(&origin.id)?.is_none() {
                continue;
            }
            let report = self.check_origin(source, &origin.id, at)?;
            if !matches!(report, CheckReport::Skipped) {
                reports.push((origin.id, report));
            }
        }
        Ok(reports)
    }

    /// 导入的新内容作为待决定的新版本；原件不换，等 .7 的四选一。
    pub(super) fn record_import_version(
        &self,
        origin_id: &str,
        content: &Path,
        version_label: &str,
        notes: &str,
        at: i64,
    ) -> Result<UpstreamRecord, SkillStoreError> {
        let origin = self.origin_required(origin_id)?;
        let stored = self.source(origin_id)?.unwrap_or(StoredSource {
            spec: SourceSpec {
                kind: SourceKind::Local,
                repo: None,
                path: None,
                git_ref: None,
                commit: None,
                license: None,
            },
            seen_commit: None,
            checked_at: None,
            last_error: None,
        });
        let whole_hash = tree::tree_hash(content)?;
        let resolved = ResolvedUpstream {
            version_label: version_label.to_owned(),
            release: None,
            tag: None,
            title: "导入的新版本".to_owned(),
            notes: notes.to_owned(),
            commit: None,
        };
        self.record_new_upstream(&origin, &stored, &resolved, content, &whole_hash, at)
    }

    /// 一个原件的上游记录，新的在前。
    pub fn upstreams(&self, origin_id: &str) -> Result<Vec<UpstreamRecord>, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT id, origin_id, from_version, to_version, from_commit, to_commit, \
             version_label, release_label, tag, title, notes, to_hash, risky, status, checked_at \
             FROM skill_upstream WHERE origin_id = ?1 ORDER BY id DESC",
        )?;
        let rows = statement.query_map(params![origin_id], decode_upstream_head)?;
        let mut records = Vec::new();
        for row in rows {
            records.push(with_upstream_parts(&conn, row?)?);
        }
        Ok(records)
    }

    /// 当前等着用户决定的那一条（最多一条）；没有就是 None。
    pub fn pending_upstream(
        &self,
        origin_id: &str,
    ) -> Result<Option<UpstreamRecord>, SkillStoreError> {
        let conn = self.lock();
        let head = conn
            .query_row(
                "SELECT id, origin_id, from_version, to_version, from_commit, to_commit, \
                 version_label, release_label, tag, title, notes, to_hash, risky, status, checked_at \
                 FROM skill_upstream WHERE origin_id = ?1 AND status = 'pending' \
                 ORDER BY id DESC LIMIT 1",
                params![origin_id],
                decode_upstream_head,
            )
            .optional()?;
        match head {
            Some(record) => Ok(Some(with_upstream_parts(&conn, record)?)),
            None => Ok(None),
        }
    }

    /// 一条上游记录。
    pub fn upstream(&self, upstream_id: i64) -> Result<Option<UpstreamRecord>, SkillStoreError> {
        let conn = self.lock();
        let head = conn
            .query_row(
                "SELECT id, origin_id, from_version, to_version, from_commit, to_commit, \
                 version_label, release_label, tag, title, notes, to_hash, risky, status, checked_at \
                 FROM skill_upstream WHERE id = ?1",
                params![upstream_id],
                decode_upstream_head,
            )
            .optional()?;
        match head {
            Some(record) => Ok(Some(with_upstream_parts(&conn, record)?)),
            None => Ok(None),
        }
    }

    /// 这一版要选的地方 + 已经选了什么。
    pub fn upstream_decisions(
        &self,
        upstream_id: i64,
    ) -> Result<UpstreamDecisionState, SkillStoreError> {
        let conn = self.lock();
        let record = upstream_in(&conn, upstream_id)?
            .ok_or(SkillStoreError::UpstreamNotFound(upstream_id))?;
        decision_state(&conn, upstream_id, &record.origin_id)
    }

    /// 记一处「留旧版」：用户在 Kind 卡上确认后，这处不再挡着原件换新版。
    pub fn pin_upstream_place(
        &self,
        upstream_id: i64,
        place: &UpstreamPlace,
        reason: &str,
        at: i64,
    ) -> Result<(), SkillStoreError> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(SkillStoreError::InvalidChange("钉旧版要给原因".to_owned()));
        }
        let conn = self.lock();
        upstream_in(&conn, upstream_id)?.ok_or(SkillStoreError::UpstreamNotFound(upstream_id))?;
        conn.execute(
            "INSERT INTO skill_upstream_pin (upstream_id, place_kind, project_id, reason, at) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT(upstream_id, place_kind, project_id) DO UPDATE SET \
             reason = excluded.reason, at = excluded.at",
            params![upstream_id, place.kind(), place.project_id(), reason, at],
        )?;
        Ok(())
    }

    /// 这一版已经钉住「留旧版」的地方。
    pub fn upstream_pins(&self, upstream_id: i64) -> Result<Vec<UpstreamPlace>, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT place_kind, project_id FROM skill_upstream_pin WHERE upstream_id = ?1 \
             ORDER BY place_kind, project_id",
        )?;
        let rows = statement.query_map(params![upstream_id], |row| {
            place_from_db(&row.get::<_, String>(0)?, &row.get::<_, String>(1)?)
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 记一处选择；同一个 upstream+place 再选一次覆盖。never 会记到这个原件上，之后不再问这处。
    pub fn decide_upstream(
        &self,
        upstream_id: i64,
        place: UpstreamPlace,
        choice: UpstreamChoice,
        at: i64,
    ) -> Result<UpstreamDecisionState, SkillStoreError> {
        let conn = self.lock();
        let record = upstream_in(&conn, upstream_id)?
            .ok_or(SkillStoreError::UpstreamNotFound(upstream_id))?;
        if record.status != UpstreamStatus::Pending {
            return Err(SkillStoreError::InvalidDecision(
                "这一版已经处理过".to_owned(),
            ));
        }
        if matches!(place, UpstreamPlace::Origin) && choice == UpstreamChoice::UpdateKeep {
            return Err(SkillStoreError::InvalidDecision(
                "直接用原件没有复制版可合，不能选「更新保留改动」".to_owned(),
            ));
        }
        if !upstream_places_in(&conn, &record.origin_id)?.contains(&place) {
            return Err(SkillStoreError::InvalidDecision(format!(
                "这一处不在要决定的地方里: {}",
                place.label()
            )));
        }
        conn.execute(
            "INSERT INTO skill_upstream_decision \
             (upstream_id, place_kind, project_id, choice, at) VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT(upstream_id, place_kind, project_id) DO UPDATE SET \
             choice = excluded.choice, at = excluded.at",
            params![
                upstream_id,
                place.kind(),
                place.project_id(),
                choice.as_str(),
                at
            ],
        )?;
        if choice == UpstreamChoice::Never {
            conn.execute(
                "INSERT INTO skill_upstream_never (origin_id, place_kind, project_id, at) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(origin_id, place_kind, project_id) DO UPDATE SET at = excluded.at",
                params![record.origin_id, place.kind(), place.project_id(), at],
            )?;
        }
        drop(conn);
        self.upstream_decisions(upstream_id)
    }

    /// 一处复制版做三路合并的三个目录和当前合并稿；不写任何东西。
    pub fn merge_source(
        &self,
        upstream_id: i64,
        place: &UpstreamPlace,
    ) -> Result<MergeSource, SkillStoreError> {
        if matches!(place, UpstreamPlace::Origin) {
            return Err(SkillStoreError::InvalidDecision(
                "直接用原件的地方没有合并".to_owned(),
            ));
        }
        let record = self
            .upstream(upstream_id)?
            .ok_or(SkillStoreError::UpstreamNotFound(upstream_id))?;
        if record.status != UpstreamStatus::Pending {
            return Err(SkillStoreError::InvalidDecision(
                "这一版已经处理过".to_owned(),
            ));
        }
        let origin = self
            .origin(&record.origin_id)?
            .ok_or_else(|| SkillStoreError::OriginNotFound(record.origin_id.clone()))?;
        let theirs = self.origin_snapshot_path(&origin.id, record.to_version);
        if !theirs.is_dir() {
            return Err(SkillStoreError::MissingSnapshot {
                version: record.to_version,
                path: theirs,
            });
        }
        let copy_id = Self::copy_id_for_place(&origin.id, place);
        let copy = self
            .copy(&copy_id)?
            .ok_or_else(|| SkillStoreError::CopyNotFound(copy_id.clone()))?;
        let base = self.origin_snapshot_path(&origin.id, copy.base_origin_version);
        if !base.is_dir() {
            return Err(SkillStoreError::MissingSnapshot {
                version: copy.base_origin_version,
                path: base,
            });
        }
        let plan = MergePlan::merge(&base, &copy.content_path, &theirs)?;
        Ok(MergeSource {
            origin_id: origin.id,
            place: place.clone(),
            copy_id,
            base,
            ours: copy.content_path,
            theirs,
            plan,
        })
    }

    /// 执行已经全选完的决议：replace 写复制版/原件；skip/never 不写。
    /// 有 update_keep 的地方先不写，返回 NeedsMerge，由调用方合并后再来。
    pub fn apply_upstream(
        &self,
        upstream_id: i64,
        at: i64,
    ) -> Result<UpstreamApply, SkillStoreError> {
        self.apply_upstream_with_resolutions(upstream_id, &[], "更新保留改动", at)
    }

    /// 同上；Kind 已经对冲突区间回了整份内容时，把这些回填一起算进去。
    /// 'what' 是 Kind 写的一句改了什么；只要还有一处冲突没回填，就一处都不写。
    pub fn apply_upstream_with_resolutions(
        &self,
        upstream_id: i64,
        resolutions: &[(UpstreamPlace, Vec<MergeResolution>)],
        what: &str,
        at: i64,
    ) -> Result<UpstreamApply, SkillStoreError> {
        let state = self.upstream_decisions(upstream_id)?;
        if !state.resolved {
            return Err(SkillStoreError::InvalidDecision("还有地方没选".to_owned()));
        }
        let record = self
            .upstream(upstream_id)?
            .ok_or(SkillStoreError::UpstreamNotFound(upstream_id))?;
        if record.status != UpstreamStatus::Pending {
            return Err(SkillStoreError::InvalidDecision(
                "这一版已经处理过".to_owned(),
            ));
        }
        let origin = self
            .origin(&record.origin_id)?
            .ok_or_else(|| SkillStoreError::OriginNotFound(record.origin_id.clone()))?;
        let snapshot = self.origin_snapshot_path(&origin.id, record.to_version);
        if !snapshot.is_dir() {
            return Err(SkillStoreError::MissingSnapshot {
                version: record.to_version,
                path: snapshot,
            });
        }
        // update_keep 也意味着原件要换新版，只是复制版先把改动合进来。
        let replace_any = state.decisions.iter().any(|decision| {
            matches!(
                decision.choice,
                UpstreamChoice::Replace | UpstreamChoice::UpdateKeep
            )
        });
        if replace_any && !origin.managed {
            return Err(SkillStoreError::InvalidDecision(
                "外部原件只读，不能替换".to_owned(),
            ));
        }

        // 能自动合的合并稿先算出来；有冲突就一处都不写，等 Kind 回填。
        let mut merge_writes: Vec<(UpstreamPlace, crate::merge::MergePlan)> = Vec::new();
        let mut conflicts = Vec::new();
        for decision in &state.decisions {
            if decision.choice != UpstreamChoice::UpdateKeep {
                continue;
            }
            let copy_id = Self::copy_id_for_place(&origin.id, &decision.place);
            let copy = self
                .copy(&copy_id)?
                .ok_or_else(|| SkillStoreError::CopyNotFound(copy_id.clone()))?;
            let base = self.origin_snapshot_path(&origin.id, copy.base_origin_version);
            if !base.is_dir() {
                return Err(SkillStoreError::MissingSnapshot {
                    version: copy.base_origin_version,
                    path: base,
                });
            }
            let plan = crate::merge::MergePlan::merge(&base, &copy.content_path, &snapshot)?;
            if plan.conflicts.is_empty() {
                if resolutions
                    .iter()
                    .any(|(place, _)| place == &decision.place)
                {
                    return Err(SkillStoreError::InvalidDecision(format!(
                        "{} 现在没有冲突，不用回填",
                        decision.place.label()
                    )));
                }
                merge_writes.push((decision.place.clone(), plan));
            } else if let Some((_, given)) = resolutions
                .iter()
                .find(|(place, _)| place == &decision.place)
            {
                merge_writes.push((decision.place.clone(), plan.resolve(given)?));
            } else {
                conflicts.push(decision.place.clone());
            }
        }
        for (place, given) in resolutions {
            let update_keep = state.decisions.iter().any(|decision| {
                &decision.place == place && decision.choice == UpstreamChoice::UpdateKeep
            });
            if !update_keep {
                return Err(SkillStoreError::InvalidDecision(format!(
                    "{} 没有选更新保留改动，不能回填合并",
                    place.label()
                )));
            }
            if given.is_empty() {
                return Err(SkillStoreError::InvalidDecision(format!(
                    "{} 的回填是空的",
                    place.label()
                )));
            }
        }
        if !conflicts.is_empty() {
            return Ok(UpstreamApply::NeedsMerge(conflicts));
        }

        // 一处要新版、一处这次不更新：先让 Kind 把留旧版的那处钉住，原件才换。
        let skip_places: Vec<UpstreamPlace> = state
            .decisions
            .iter()
            .filter(|decision| decision.choice == UpstreamChoice::Skip)
            .map(|decision| decision.place.clone())
            .collect();
        if replace_any && !skip_places.is_empty() {
            let pins = self.upstream_pins(upstream_id)?;
            let unpinned: Vec<UpstreamPlace> = skip_places
                .into_iter()
                .filter(|place| !pins.contains(place))
                .collect();
            if !unpinned.is_empty() {
                return Ok(UpstreamApply::NeedsPin(unpinned));
            }
        }

        let mut replaced = Vec::new();
        let mut skipped = Vec::new();
        let mut never = Vec::new();
        for decision in &state.decisions {
            match decision.choice {
                UpstreamChoice::UpdateKeep => {
                    let index = merge_writes
                        .iter()
                        .position(|(place, _)| place == &decision.place)
                        .ok_or_else(|| {
                            SkillStoreError::CorruptData(format!(
                                "合并稿丢了: {}",
                                decision.place.label()
                            ))
                        })?;
                    let (_, plan) = merge_writes.remove(index);
                    let copy_id = Self::copy_id_for_place(&origin.id, &decision.place);
                    let copy = self
                        .copy(&copy_id)?
                        .ok_or_else(|| SkillStoreError::CopyNotFound(copy_id.clone()))?;
                    let reference = format!("upstream:{}:{}", upstream_id, decision.place.label());
                    self.apply_merge(crate::merge::MergeWrite {
                        copy_id: &copy.id,
                        plan: &plan,
                        what,
                        why: "用户在新版本里选了更新保留改动",
                        reference: &reference,
                        base_origin_version: record.to_version,
                        at,
                    })?;
                    replaced.push(decision.place.clone());
                }
                UpstreamChoice::Skip => skipped.push(decision.place.clone()),
                UpstreamChoice::Never => {
                    never.push(decision.place.clone());
                    skipped.push(decision.place.clone());
                }
                UpstreamChoice::Replace => {
                    if !matches!(decision.place, UpstreamPlace::Origin) {
                        let copy_id = Self::copy_id_for_place(&origin.id, &decision.place);
                        let copy = self
                            .copy(&copy_id)?
                            .ok_or_else(|| SkillStoreError::CopyNotFound(copy_id.clone()))?;
                        let previous = self.copy_snapshot_path(&copy.id, copy.version);
                        tree::replace_tree(&snapshot, &copy.content_path)?;
                        let change = self.record_change(
                            &copy.id,
                            ChangeInput {
                                what: "按新版替换".to_owned(),
                                why: "用户在新版本里选了替换".to_owned(),
                                from: ChangeFrom::KindAsked,
                                reference: Some(format!(
                                    "upstream:{}:{}",
                                    upstream_id,
                                    decision.place.label()
                                )),
                            },
                            at,
                        );
                        if let Err(error) = change {
                            if let Err(restore_error) =
                                tree::replace_tree(&previous, &copy.content_path)
                            {
                                eprintln!("复制版恢复失败：{restore_error}");
                            }
                            return Err(error);
                        }
                        let conn = self.lock();
                        conn.execute(
                            "UPDATE skill_copy SET base_origin_version = ?1 WHERE id = ?2",
                            params![i64::from(record.to_version), copy.id],
                        )?;
                    }
                    replaced.push(decision.place.clone());
                }
            }
        }

        let mut conn = self.lock();
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if replace_any {
            tree::replace_tree(&snapshot, &origin.content_path)?;
            transaction.execute(
                "INSERT OR IGNORE INTO skill_origin_version \
                 (origin_id, version, whole_hash, version_label, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    origin.id,
                    i64::from(record.to_version),
                    record.to_hash,
                    record.version_label,
                    at
                ],
            )?;
            transaction.execute(
                "UPDATE skill_origin SET version = ?1, whole_hash = ?2, version_label = ?3 \
                 WHERE id = ?4",
                params![
                    i64::from(record.to_version),
                    record.to_hash,
                    record.version_label,
                    origin.id
                ],
            )?;
            if let Some(commit) = record.to_commit.as_deref() {
                transaction.execute(
                    "UPDATE skill_source SET commit_sha = ?1 WHERE origin_id = ?2",
                    params![commit, origin.id],
                )?;
            }
        }
        let status = if replace_any {
            UpstreamStatus::Accepted
        } else {
            UpstreamStatus::Rejected
        };
        transaction.execute(
            "UPDATE skill_upstream SET status = ?1 WHERE id = ?2",
            params![status.as_str(), upstream_id],
        )?;
        transaction.commit()?;
        drop(conn);
        Ok(UpstreamApply::Applied(UpstreamApplied {
            upstream_id,
            origin_id: origin.id,
            origin_version: if replace_any {
                record.to_version
            } else {
                origin.version
            },
            replaced,
            skipped,
            never,
        }))
    }

    fn copy_id_for_place(origin_id: &str, place: &UpstreamPlace) -> String {
        match place {
            UpstreamPlace::Origin => origin_id.to_owned(),
            UpstreamPlace::Personal => format!("personal:{origin_id}"),
            UpstreamPlace::Project(project) => {
                format!("project:{}:{origin_id}", crate::project_folder(project))
            }
        }
    }

    /// 一个原件的检查流水，旧到新。
    pub fn upstream_checks(&self, origin_id: &str) -> Result<Vec<UpstreamCheck>, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT id, origin_id, checked_at, ok, outcome, error, seen_commit \
             FROM skill_upstream_check WHERE origin_id = ?1 ORDER BY id",
        )?;
        let rows = statement.query_map(params![origin_id], |row| {
            Ok(UpstreamCheck {
                id: row.get(0)?,
                origin_id: row.get(1)?,
                checked_at: row.get(2)?,
                ok: row.get::<_, i64>(3)? != 0,
                outcome: row.get(4)?,
                error: row.get(5)?,
                seen_commit: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn record_failure(&self, origin_id: &str, error: &str, at: i64) -> Result<(), SkillStoreError> {
        let conn = self.lock();
        let transaction = conn.unchecked_transaction()?;
        transaction.execute(
            "UPDATE skill_source SET checked_at = ?1, last_error = ?2 WHERE origin_id = ?3",
            params![at, error, origin_id],
        )?;
        insert_check(
            &transaction,
            origin_id,
            at,
            false,
            "failed",
            Some(error),
            None,
        )?;
        transaction.commit()?;
        Ok(())
    }

    fn record_unchanged(&self, origin_id: &str, at: i64) -> Result<(), SkillStoreError> {
        let conn = self.lock();
        let transaction = conn.unchecked_transaction()?;
        transaction.execute(
            "UPDATE skill_source SET checked_at = ?1, last_error = NULL WHERE origin_id = ?2",
            params![at, origin_id],
        )?;
        insert_check(&transaction, origin_id, at, true, "unchanged", None, None)?;
        transaction.commit()?;
        Ok(())
    }

    fn record_same_content(
        &self,
        origin_id: &str,
        stored: &StoredSource,
        resolved: &ResolvedUpstream,
        at: i64,
    ) -> Result<(), SkillStoreError> {
        let seen_commit = resolved
            .commit
            .clone()
            .or_else(|| stored.seen_commit.clone());
        let mut conn = self.lock();
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let superseded = supersede_pending_in(&transaction, origin_id)?;
        transaction.execute(
            "UPDATE skill_source SET seen_commit = ?1, checked_at = ?2, last_error = NULL \
             WHERE origin_id = ?3",
            params![seen_commit.as_deref(), at, origin_id],
        )?;
        insert_check(
            &transaction,
            origin_id,
            at,
            true,
            "same_content",
            None,
            seen_commit.as_deref(),
        )?;
        transaction.commit()?;
        drop(conn);
        for (_, version) in superseded {
            tree::remove_path(&self.origin_snapshot_path(origin_id, version))?;
        }
        Ok(())
    }

    fn record_new_upstream(
        &self,
        origin: &Origin,
        stored: &StoredSource,
        resolved: &ResolvedUpstream,
        content: &Path,
        to_hash: &str,
        at: i64,
    ) -> Result<UpstreamRecord, SkillStoreError> {
        let current_snapshot = self.ensure_origin_snapshot(origin)?;
        let files = upstream_files(&current_snapshot, content)?;
        let risky =
            u32::try_from(files.iter().filter(|file| file.risky).count()).unwrap_or(u32::MAX);
        let touches = self.touches_for(&origin.id, &files)?;
        let to_version = origin
            .version
            .checked_add(1)
            .ok_or_else(|| SkillStoreError::CorruptData("原件版本号溢出".to_owned()))?;
        let to_snapshot = self.origin_snapshot_path(&origin.id, to_version);
        let superseded = self.supersede_pending(&origin.id)?;
        for (_, version) in superseded {
            tree::remove_path(&self.origin_snapshot_path(&origin.id, version))?;
        }
        let snapshot_status = tree::snapshot_tree(content, &to_snapshot)?;
        let seen_commit = resolved
            .commit
            .clone()
            .or_else(|| stored.seen_commit.clone());
        let result = self.insert_upstream(
            origin,
            stored,
            resolved,
            to_version,
            to_hash,
            risky,
            &files,
            &touches,
            seen_commit.as_deref(),
            at,
        );
        match result {
            Ok(record) => {
                self.carry_origin_acts(&origin.id, origin.version, to_version)?;
                Ok(record)
            }
            Err(error) => {
                // 并发的另一次上游检查可能先拍好了同一版快照；不能连它一起删。
                if snapshot_status == tree::SnapshotStatus::Created {
                    tree::remove_path(&to_snapshot)?;
                }
                Err(error)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_upstream(
        &self,
        origin: &Origin,
        stored: &StoredSource,
        resolved: &ResolvedUpstream,
        to_version: u32,
        to_hash: &str,
        risky: u32,
        files: &[UpstreamFile],
        touches: &[UpstreamTouch],
        seen_commit: Option<&str>,
        at: i64,
    ) -> Result<UpstreamRecord, SkillStoreError> {
        let mut conn = self.lock();
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute(
            "INSERT INTO skill_upstream \
             (origin_id, from_version, to_version, from_commit, to_commit, version_label, \
              release_label, tag, title, notes, to_hash, risky, status, checked_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'pending', ?13)",
            params![
                origin.id,
                i64::from(origin.version),
                i64::from(to_version),
                stored.spec.commit.as_deref(),
                resolved.commit.as_deref(),
                resolved.version_label.as_str(),
                resolved.release.as_deref(),
                resolved.tag.as_deref(),
                resolved.title.as_str(),
                resolved.notes.as_str(),
                to_hash,
                i64::from(risky),
                at
            ],
        )?;
        let upstream_id = transaction.last_insert_rowid();
        for file in files {
            insert_upstream_file(&transaction, upstream_id, file)?;
        }
        for touch in touches {
            insert_upstream_touch(&transaction, upstream_id, touch)?;
        }
        transaction.execute(
            "UPDATE skill_source SET seen_commit = ?1, checked_at = ?2, last_error = NULL \
             WHERE origin_id = ?3",
            params![seen_commit, at, origin.id],
        )?;
        insert_check(
            &transaction,
            &origin.id,
            at,
            true,
            "new_version",
            None,
            seen_commit,
        )?;
        transaction.commit()?;
        Ok(UpstreamRecord {
            id: upstream_id,
            origin_id: origin.id.clone(),
            from_version: origin.version,
            to_version,
            from_commit: stored.spec.commit.clone(),
            to_commit: resolved.commit.clone(),
            version_label: resolved.version_label.clone(),
            release: resolved.release.clone(),
            tag: resolved.tag.clone(),
            title: resolved.title.clone(),
            notes: resolved.notes.clone(),
            to_hash: to_hash.to_owned(),
            risky,
            status: UpstreamStatus::Pending,
            checked_at: at,
            files: files.to_vec(),
            touches: touches.to_vec(),
        })
    }

    fn supersede_pending(&self, origin_id: &str) -> Result<Vec<(i64, u32)>, SkillStoreError> {
        let mut conn = self.lock();
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let superseded = supersede_pending_in(&transaction, origin_id)?;
        transaction.commit()?;
        Ok(superseded)
    }

    fn touches_for(
        &self,
        origin_id: &str,
        files: &[UpstreamFile],
    ) -> Result<Vec<UpstreamTouch>, SkillStoreError> {
        let changed: BTreeSet<Vec<u8>> = files
            .iter()
            .map(|file| file.path.as_os_str().as_bytes().to_vec())
            .collect();
        let mut touches = Vec::new();
        for copy in self.list_copies(origin_id)? {
            let changed_by_copy = self.change_paths(&copy.id)?;
            for path in changed
                .iter()
                .filter(|path| changed_by_copy.contains(*path))
            {
                touches.push(UpstreamTouch {
                    copy_id: copy.id.clone(),
                    place: copy.place.clone(),
                    path: path_from_blob(path.clone()),
                });
            }
        }
        Ok(touches)
    }

    fn change_paths(&self, copy_id: &str) -> Result<BTreeSet<Vec<u8>>, SkillStoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT DISTINCT file.path FROM skill_change_file file \
             JOIN skill_change change ON change.id = file.change_id \
             WHERE change.copy_id = ?1",
        )?;
        let rows = statement.query_map(params![copy_id], |row| row.get::<_, Vec<u8>>(0))?;
        let mut paths = BTreeSet::new();
        for row in rows {
            paths.insert(row?);
        }
        Ok(paths)
    }
}

fn validate_source(spec: &SourceSpec) -> Result<(), SkillStoreError> {
    match spec.kind {
        SourceKind::GithubRelease | SourceKind::Tag | SourceKind::Branch | SourceKind::Commit => {
            let repo = spec
                .repo
                .as_deref()
                .map(str::trim)
                .filter(|repo| !repo.is_empty());
            if repo.is_none() {
                return Err(SkillStoreError::InvalidSource(
                    "GitHub 来源缺 repo".to_owned(),
                ));
            }
            if matches!(spec.kind, SourceKind::Tag | SourceKind::Commit)
                && spec.git_ref.is_none()
                && spec.commit.is_none()
            {
                return Err(SkillStoreError::InvalidSource(
                    "标签/固定提交来源缺 ref 或 commit".to_owned(),
                ));
            }
        }
        SourceKind::Bundled | SourceKind::Plugin | SourceKind::Local | SourceKind::KindWritten => {}
    }
    Ok(())
}

fn decode_source(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredSource> {
    let kind_text: String = row.get(0)?;
    let kind =
        SourceKind::parse(&kind_text).ok_or_else(|| conversion_error(0, kind_text.clone()))?;
    Ok(StoredSource {
        spec: SourceSpec {
            kind,
            repo: row.get(1)?,
            path: row.get(2)?,
            git_ref: row.get(3)?,
            commit: row.get(4)?,
            license: row.get(5)?,
        },
        seen_commit: row.get(6)?,
        checked_at: row.get(7)?,
        last_error: row.get(8)?,
    })
}

fn upstream_files(
    before_root: &Path,
    after_root: &Path,
) -> Result<Vec<UpstreamFile>, SkillStoreError> {
    let changes = tree::diff_trees(before_root, after_root)?;
    Ok(changes
        .into_iter()
        .map(|change| {
            let risky = is_risky(
                &change.path,
                change.after.as_ref().or(change.before.as_ref()),
            );
            UpstreamFile {
                path: change.path,
                action: change.action,
                before: change.before,
                after: change.after,
                risky,
            }
        })
        .collect())
}

fn is_risky(path: &Path, meta: Option<&FileMeta>) -> bool {
    if meta.is_some_and(|meta| meta.executable) {
        return true;
    }
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "py"
            | "rb"
            | "js"
            | "mjs"
            | "cjs"
            | "ts"
            | "ps1"
            | "bat"
            | "cmd"
            | "applescript"
            | "scpt"
    )
}

fn insert_upstream_file(
    transaction: &rusqlite::Transaction<'_>,
    upstream_id: i64,
    file: &UpstreamFile,
) -> Result<(), SkillStoreError> {
    let path = file.path.as_os_str().as_bytes().to_vec();
    transaction.execute(
        "INSERT INTO skill_upstream_file \
         (upstream_id, path, action, before_hash, after_hash, before_size, after_size, \
          before_executable, after_executable, before_target, after_target, risky) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            upstream_id,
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
            i64::from(u8::from(file.risky)),
        ],
    )?;
    Ok(())
}

fn insert_upstream_touch(
    transaction: &rusqlite::Transaction<'_>,
    upstream_id: i64,
    touch: &UpstreamTouch,
) -> Result<(), SkillStoreError> {
    let (place_kind, project_id) = match &touch.place {
        Place::Personal => ("personal", String::new()),
        Place::Project(project_id) => ("project", project_id.clone()),
    };
    transaction.execute(
        "INSERT INTO skill_upstream_touch \
         (upstream_id, copy_id, place_kind, project_id, path) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            upstream_id,
            touch.copy_id.as_str(),
            place_kind,
            project_id,
            touch.path.as_os_str().as_bytes().to_vec()
        ],
    )?;
    Ok(())
}

fn insert_check(
    connection: &Connection,
    origin_id: &str,
    at: i64,
    ok: bool,
    outcome: &str,
    error: Option<&str>,
    seen_commit: Option<&str>,
) -> Result<(), SkillStoreError> {
    connection.execute(
        "INSERT INTO skill_upstream_check \
         (origin_id, checked_at, ok, outcome, error, seen_commit) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            origin_id,
            at,
            i64::from(u8::from(ok)),
            outcome,
            error,
            seen_commit
        ],
    )?;
    Ok(())
}

fn supersede_pending_in(
    connection: &Connection,
    origin_id: &str,
) -> Result<Vec<(i64, u32)>, SkillStoreError> {
    let pending: Vec<(i64, u32)> = {
        let mut statement = connection.prepare(
            "SELECT id, to_version FROM skill_upstream \
             WHERE origin_id = ?1 AND status = 'pending'",
        )?;
        let rows = statement.query_map(params![origin_id], |row| {
            Ok((row.get::<_, i64>(0)?, u32_column(row.get(1)?, 1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, _) in &pending {
        connection.execute(
            "DELETE FROM skill_upstream_file WHERE upstream_id = ?1",
            params![id],
        )?;
        connection.execute(
            "DELETE FROM skill_upstream_touch WHERE upstream_id = ?1",
            params![id],
        )?;
        connection.execute("DELETE FROM skill_upstream WHERE id = ?1", params![id])?;
    }
    Ok(pending)
}

fn upstream_in(
    conn: &Connection,
    upstream_id: i64,
) -> Result<Option<UpstreamRecord>, SkillStoreError> {
    let head = conn
        .query_row(
            "SELECT id, origin_id, from_version, to_version, from_commit, to_commit, \
             version_label, release_label, tag, title, notes, to_hash, risky, status, checked_at \
             FROM skill_upstream WHERE id = ?1",
            params![upstream_id],
            decode_upstream_head,
        )
        .optional()?;
    match head {
        Some(record) => Ok(Some(with_upstream_parts(conn, record)?)),
        None => Ok(None),
    }
}

fn decision_state(
    conn: &Connection,
    upstream_id: i64,
    origin_id: &str,
) -> Result<UpstreamDecisionState, SkillStoreError> {
    let places = upstream_places_in(conn, origin_id)?;
    let decisions = {
        let mut statement = conn.prepare(
            "SELECT place_kind, project_id, choice, at FROM skill_upstream_decision \
             WHERE upstream_id = ?1 ORDER BY place_kind, project_id",
        )?;
        let rows = statement.query_map(params![upstream_id], |row| {
            let kind: String = row.get(0)?;
            let project: String = row.get(1)?;
            let choice_text: String = row.get(2)?;
            let place = place_from_db(&kind, &project)?;
            let choice = UpstreamChoice::parse(&choice_text)
                .ok_or_else(|| conversion_error(2, choice_text.clone()))?;
            Ok(UpstreamDecision {
                place,
                choice,
                at: row.get(3)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let never = {
        let mut statement = conn.prepare(
            "SELECT place_kind, project_id FROM skill_upstream_never \
             WHERE origin_id = ?1 ORDER BY place_kind, project_id",
        )?;
        let rows = statement.query_map(params![origin_id], |row| {
            place_from_db(&row.get::<_, String>(0)?, &row.get::<_, String>(1)?)
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let resolved = places.iter().all(|place| {
        decisions.iter().any(|decision| &decision.place == place) || never.contains(place)
    });
    Ok(UpstreamDecisionState {
        upstream_id,
        origin_id: origin_id.to_owned(),
        places,
        decisions,
        never,
        resolved,
    })
}

fn upstream_places_in(
    conn: &Connection,
    origin_id: &str,
) -> Result<Vec<UpstreamPlace>, SkillStoreError> {
    let mut places = {
        let mut statement = conn.prepare(
            "SELECT place_kind, project_id FROM skill_copy WHERE origin_id = ?1 \
             ORDER BY place_kind, project_id",
        )?;
        let rows = statement.query_map(params![origin_id], |row| {
            place_from_db(&row.get::<_, String>(0)?, &row.get::<_, String>(1)?)
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if places.is_empty() {
        places.push(UpstreamPlace::Origin);
    }
    places.sort_by_key(place_order);
    Ok(places)
}

fn place_order(place: &UpstreamPlace) -> (u8, String) {
    match place {
        UpstreamPlace::Origin => (0, String::new()),
        UpstreamPlace::Personal => (1, String::new()),
        UpstreamPlace::Project(project) => (2, project.clone()),
    }
}

fn place_from_db(kind: &str, project: &str) -> rusqlite::Result<UpstreamPlace> {
    match (kind, project) {
        ("origin", "") => Ok(UpstreamPlace::Origin),
        ("personal", "") => Ok(UpstreamPlace::Personal),
        ("project", value) if !value.is_empty() => Ok(UpstreamPlace::Project(value.to_owned())),
        _ => Err(conversion_error(
            0,
            format!("place_kind={kind}, project_id={project}"),
        )),
    }
}

fn decode_upstream_head(row: &rusqlite::Row<'_>) -> rusqlite::Result<UpstreamRecord> {
    let status_text: String = row.get(13)?;
    let status = UpstreamStatus::parse(&status_text)
        .ok_or_else(|| conversion_error(13, status_text.clone()))?;
    Ok(UpstreamRecord {
        id: row.get(0)?,
        origin_id: row.get(1)?,
        from_version: u32_column(row.get(2)?, 2)?,
        to_version: u32_column(row.get(3)?, 3)?,
        from_commit: row.get(4)?,
        to_commit: row.get(5)?,
        version_label: row.get(6)?,
        release: row.get(7)?,
        tag: row.get(8)?,
        title: row.get(9)?,
        notes: row.get(10)?,
        to_hash: row.get(11)?,
        risky: u32::try_from(row.get::<_, i64>(12)?)
            .map_err(|_| conversion_error(12, "risky 是负数".to_owned()))?,
        status,
        checked_at: row.get(14)?,
        files: Vec::new(),
        touches: Vec::new(),
    })
}

fn with_upstream_parts(
    connection: &Connection,
    mut record: UpstreamRecord,
) -> Result<UpstreamRecord, SkillStoreError> {
    let mut statement = connection.prepare(
        "SELECT path, action, before_hash, after_hash, before_size, after_size, \
         before_executable, after_executable, before_target, after_target, risky \
         FROM skill_upstream_file WHERE upstream_id = ?1 ORDER BY path",
    )?;
    let rows = statement.query_map(params![record.id], |row| {
        let action_text: String = row.get(1)?;
        let action = ChangeAction::parse(&action_text)
            .ok_or_else(|| conversion_error(1, action_text.clone()))?;
        Ok(UpstreamFile {
            path: path_from_blob(row.get::<_, Vec<u8>>(0)?),
            action,
            before: file_meta(row.get(2)?, row.get(4)?, row.get(6)?, row.get(8)?)?,
            after: file_meta(row.get(3)?, row.get(5)?, row.get(7)?, row.get(9)?)?,
            risky: row.get::<_, i64>(10)? != 0,
        })
    })?;
    record.files = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut statement = connection.prepare(
        "SELECT copy_id, place_kind, project_id, path FROM skill_upstream_touch \
         WHERE upstream_id = ?1 ORDER BY copy_id, path",
    )?;
    let rows = statement.query_map(params![record.id], |row| {
        Ok(UpstreamTouch {
            copy_id: row.get(0)?,
            place: place_from_row(&row.get::<_, String>(1)?, &row.get::<_, String>(2)?)?,
            path: path_from_blob(row.get::<_, Vec<u8>>(3)?),
        })
    })?;
    record.touches = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(record)
}

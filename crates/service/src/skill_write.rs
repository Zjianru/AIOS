//! 能力页的复制版写命令：改一个文本文件、撤销最近一次改动。
//!
//! 只在用户点了确认卡/页面按钮后调用；写盘失败不留下只改了一半的复制版。

use std::fs;
use std::path::{Component, Path, PathBuf};

use skillstore::{ChangeFrom, ChangeInput};

use crate::error::ServiceError;
use crate::protocol::{
    SkillChangeView, SkillCopyChangeRequest, SkillCopyChangeResponse, SkillCopyUndoRequest,
    SkillCopyUndoResponse,
};
use crate::root_lifecycle::RootHost;

/// 页面编辑的文本上限：和预览上限一致，避免把二进制/超大文件塞进输入框。
const MAX_EDIT_BYTES: usize = 256 * 1024;

impl RootHost {
    pub(crate) fn skill_copy_change(
        &self,
        request: SkillCopyChangeRequest,
    ) -> Result<SkillCopyChangeResponse, ServiceError> {
        let store = self.skill_store()?;
        let request_id = request.request_id.trim();
        if request_id.is_empty() {
            return Err(ServiceError::SkillUnavailable(
                "改复制版要带 requestId".to_owned(),
            ));
        }
        if let Some(raw) = store.write_response(request_id).map_err(skill_error)?
            && let Ok(response) = serde_json::from_str::<SkillCopyChangeResponse>(&raw)
        {
            return Ok(response);
        }
        let copy = store
            .copy(&request.copy_id)?
            .ok_or_else(|| ServiceError::SkillUnavailable("复制版不存在".to_owned()))?;
        let origin_id = copy.origin_id.clone();
        let change = write_copy_file(
            &store,
            &copy,
            &request.path,
            &request.text,
            request.what,
            request.why,
            ChangeFrom::UserSaid,
            request.reference,
        )?;
        let response = SkillCopyChangeResponse {
            copy_id: copy.id,
            version: change.version,
            change: change_view(&change),
        };
        let json = serde_json::to_string(&response)
            .map_err(|error| ServiceError::SkillUnavailable(error.to_string()))?;
        store.remember_write(request_id, "skill-copy-change", &json, now_ms())?;
        self.emit_ability_changed(&origin_id);
        Ok(response)
    }

    pub(crate) fn skill_copy_undo(
        &self,
        request: SkillCopyUndoRequest,
    ) -> Result<SkillCopyUndoResponse, ServiceError> {
        let store = self.skill_store()?;
        let request_id = request.request_id.trim();
        if request_id.is_empty() {
            return Err(ServiceError::SkillUnavailable(
                "撤销要带 requestId".to_owned(),
            ));
        }
        if let Some(raw) = store.write_response(request_id).map_err(skill_error)?
            && let Ok(response) = serde_json::from_str::<SkillCopyUndoResponse>(&raw)
        {
            return Ok(response);
        }
        let copy = store
            .copy(&request.copy_id)?
            .ok_or_else(|| ServiceError::SkillUnavailable("复制版不存在".to_owned()))?;
        let origin_id = copy.origin_id.clone();
        let outcome = store
            .undo_last_change(&copy.id, now_ms())
            .map_err(skill_error)?;
        let response = SkillCopyUndoResponse {
            copy_id: copy.id,
            from_version: outcome.from_version,
            to_version: outcome.to_version,
            copy_removed: outcome.copy_removed,
        };
        let json = serde_json::to_string(&response)
            .map_err(|error| ServiceError::SkillUnavailable(error.to_string()))?;
        store.remember_write(request_id, "skill-copy-undo", &json, now_ms())?;
        self.emit_ability_changed(&origin_id);
        Ok(response)
    }
}

/// 改复制版的一个文本文件并记一行改动；页面写命令和确认卡动作共用。
#[allow(clippy::too_many_arguments)]
pub(crate) fn write_copy_file(
    store: &skillstore::SkillStore,
    copy: &skillstore::Copy,
    path: &str,
    text: &str,
    what: String,
    why: String,
    from: ChangeFrom,
    reference: Option<String>,
) -> Result<skillstore::Change, ServiceError> {
    if text.len() > MAX_EDIT_BYTES {
        return Err(ServiceError::SkillUnavailable(
            "这个文件超过 256KiB，页面不编辑".to_owned(),
        ));
    }
    let relative = safe_relative(path)?;
    let full = copy.content_path.join(&relative);
    if let Ok(metadata) = fs::symlink_metadata(&full)
        && metadata.file_type().is_symlink()
    {
        return Err(ServiceError::SkillUnavailable(
            "符号链接不在页面里改".to_owned(),
        ));
    }
    let previous = match fs::read(&full) {
        Ok(bytes) => {
            if bytes == text.as_bytes() {
                return Err(ServiceError::SkillUnavailable("内容没变".to_owned()));
            }
            if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() {
                return Err(ServiceError::SkillUnavailable(
                    "这个文件不是 UTF-8 文本，页面不改".to_owned(),
                ));
            }
            Some(bytes)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(ServiceError::SkillUnavailable(format!(
                "文件读不出来：{error}"
            )));
        }
    };
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| ServiceError::SkillUnavailable(format!("建目录失败：{error}")))?;
    }
    fs::write(&full, text.as_bytes())
        .map_err(|error| ServiceError::SkillUnavailable(format!("写文件失败：{error}")))?;
    match store.record_change(
        &copy.id,
        ChangeInput {
            what,
            why,
            from,
            reference,
        },
        now_ms(),
    ) {
        Ok(change) => Ok(change),
        Err(error) => {
            restore(&full, previous.as_deref());
            Err(skill_error(error))
        }
    }
}

fn safe_relative(path: &str) -> Result<PathBuf, ServiceError> {
    let relative = Path::new(path);
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative.components().any(|component| {
            matches!(
                component,
                Component::CurDir
                    | Component::ParentDir
                    | Component::RootDir
                    | Component::Prefix(_)
            )
        })
    {
        return Err(ServiceError::InvalidPath(path.to_owned()));
    }
    Ok(relative.to_path_buf())
}

fn restore(full: &Path, previous: Option<&[u8]>) {
    let result = match previous {
        Some(bytes) => fs::write(full, bytes),
        None => fs::remove_file(full),
    };
    if let Err(error) = result {
        eprintln!(
            "复制版写库失败后恢复文件也失败（{}）：{error}",
            full.display()
        );
    }
}

fn change_view(change: &skillstore::Change) -> SkillChangeView {
    SkillChangeView {
        version: change.version,
        previous_version: change.previous_version,
        what: change.what.clone(),
        why: change.why.clone(),
        from: change.from.as_str().to_owned(),
        reference: change.reference.clone(),
        at: change.at,
        files: change
            .files
            .iter()
            .map(|file| file.path.display().to_string())
            .collect(),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn skill_error(error: skillstore::SkillStoreError) -> ServiceError {
    ServiceError::SkillUnavailable(error.to_string())
}

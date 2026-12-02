//! 技能用量：只从真实执行路径记（任务 Attempt 的 skill 工具成功加载、门/用户判需修正）。
//!
//! 记的是实际读到的路径落在原件还是哪一份复制版、哪一版；同一个 Attempt 同一版只算一次
//! （去重在 skillstore 的 `skill_use` 唯一键上）。Kind 对话不经过这条钩子，不算用量。

use std::path::Path;

use skillstore::{JudgedBy, SkillStore};
use tasks::{AttemptId, TaskId};
use tools::{ToolCall, ToolResult};

/// 用量的 Attempt 身份：任务 id + 任务内 Attempt 号（AttemptId 每个任务从 1 起，必须带任务）。
pub(crate) fn attempt_key(task_id: &str, attempt: AttemptId) -> String {
    format!("{task_id}#{}", attempt.0)
}

/// skill 工具成功加载后记一次 loaded；路径不认识（项目 .agents、配置根、自带）就不记。
pub(crate) fn on_tool_result(
    data_dir: &Path,
    task_id: &str,
    attempt: AttemptId,
    call: &ToolCall,
    result: &ToolResult,
) {
    if call.name != "skill" || result.is_error {
        return;
    }
    let Some(path) = result
        .meta
        .as_ref()
        .and_then(|meta| meta.get("skill"))
        .and_then(|skill| skill.get("path"))
        .and_then(serde_json::Value::as_str)
    else {
        return;
    };
    let store = match crate::skill_read::open_skill_store(data_dir) {
        Ok(store) => store,
        Err(error) => {
            eprintln!("技能用量没记：技能库打不开：{error}");
            return;
        }
    };
    let target = match store.usage_target_for_path(Path::new(path)) {
        Ok(target) => target,
        Err(error) => {
            eprintln!("技能用量没记：路径 {path} 对不上版本：{error}");
            return;
        }
    };
    let Some(target) = target else {
        return;
    };
    if let Err(error) = store.record_loaded(
        &target,
        &attempt_key(task_id, attempt),
        Some(task_id),
        now_ms(),
    ) {
        eprintln!("技能用量没记进库：{error}");
    }
}

/// 一个 Attempt 的候选被门/用户判需修正：记这个 Attempt 加载过的每一版各一次打回。
pub(crate) fn record_returned_for_attempt(
    data_dir: &Path,
    task_id: &str,
    attempt: AttemptId,
    judged_by: JudgedBy,
) {
    let store = match SkillStore::open(data_dir) {
        Ok(store) => store,
        Err(error) => {
            eprintln!("技能打回没记：技能库打不开：{error}");
            return;
        }
    };
    if let Err(error) = store.record_returned(&attempt_key(task_id, attempt), judged_by, now_ms()) {
        eprintln!("技能打回没记进库：{error}");
    }
}

/// 按被把关任务的一份报告找它所属的 Attempt，再记打回（门判定用）。
pub(crate) fn record_returned_for_report(
    data_dir: &Path,
    task_id: &str,
    report_id: &str,
    judged_by: JudgedBy,
) {
    let Ok(store) = tasks::Store::open(data_dir.join(crate::TASKS_DB_FILE)) else {
        return;
    };
    let Ok(Some(task)) = store.task(&TaskId::from(task_id)) else {
        return;
    };
    let Some(report) = task
        .reports
        .iter()
        .find(|report| report.id.as_str() == report_id)
    else {
        return;
    };
    record_returned_for_attempt(data_dir, task_id, report.attempt_id, judged_by);
}

/// 用户把一张结果卡带进输入框（「要求修改」）：记这个任务最近一次 Attempt 打回。
///
/// 同一 Attempt 只记一次；重复发送同一张卡不会加数。
pub(crate) fn record_returned_for_task(data_dir: &Path, task_id: &str, judged_by: JudgedBy) {
    let Ok(store) = tasks::Store::open(data_dir.join(crate::TASKS_DB_FILE)) else {
        return;
    };
    let Ok(Some(task)) = store.task(&TaskId::from(task_id)) else {
        return;
    };
    let Some(attempt) = task.latest_attempt() else {
        return;
    };
    record_returned_for_attempt(data_dir, task_id, attempt.id, judged_by);
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

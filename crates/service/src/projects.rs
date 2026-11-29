//! 项目领域在服务端的校验与协议视图。创建/更新共用 prepare_project。

use std::path::{Path, PathBuf};

use crate::error::ServiceError;
use crate::protocol::{
    ProjectCreateRequest, ProjectCreateResponse, ProjectListResponse, ProjectUpdateRequest,
    ProjectUpdateResponse, ProjectView, TaskSetProjectRequest, TaskSetProjectResponse,
};

/// 页面来源 path=project:<id> → 项目 id；普通 Kind 轮或别的页面返回 None。
pub(crate) fn project_id_from_page_path(path: &str) -> Option<&str> {
    path.strip_prefix("project:")
        .map(str::trim)
        .filter(|project_id| !project_id.is_empty())
}

pub(crate) fn list(store: &tasks::ProjectStore) -> Result<ProjectListResponse, ServiceError> {
    let projects = store
        .list()
        .map_err(project_error)?
        .iter()
        .map(view)
        .collect();
    Ok(ProjectListResponse { projects })
}

pub(crate) fn create(
    store: &tasks::ProjectStore,
    request: ProjectCreateRequest,
) -> Result<ProjectCreateResponse, ServiceError> {
    let draft = prepare_project(
        store,
        &request.name,
        &request.goal,
        request.dir.as_deref(),
        None,
    )?;
    let project = store.create(draft, now_ms()).map_err(project_error)?;
    Ok(ProjectCreateResponse {
        project: view(&project),
    })
}

/// 工具/动作共用的创建入口；校验和落库只在这里。
pub(crate) fn new_project(
    store: &tasks::ProjectStore,
    name: &str,
    goal: &str,
    dir: Option<&str>,
) -> Result<tasks::Project, ServiceError> {
    let draft = prepare_project(store, name, goal, dir, None)?;
    store.create(draft, now_ms()).map_err(project_error)
}

/// Kind 固定块/程序消息里的项目清单正文；内容变化时由动态固定块整条补。
pub(crate) fn project_block_text(store: &tasks::ProjectStore) -> Option<String> {
    let projects = store.list().ok()?;
    if projects.is_empty() {
        return Some("项目清单：还没有项目。".to_owned());
    }
    let mut text = String::from("项目清单（id | 名字 | 一句目标）：");
    for project in projects {
        text.push_str(&format!(
            "
- {}「{}」；目标：{}",
            project.id, project.name, project.goal
        ));
    }
    Some(text)
}

pub(crate) fn update(
    store: &tasks::ProjectStore,
    request: ProjectUpdateRequest,
) -> Result<ProjectUpdateResponse, ServiceError> {
    let draft = prepare_project(
        store,
        &request.name,
        &request.goal,
        request.dir.as_deref(),
        Some(&request.id),
    )?;
    let project = store
        .update(&request.id, draft, now_ms())
        .map_err(project_error)?;
    Ok(ProjectUpdateResponse {
        project: view(&project),
    })
}

pub(crate) fn set_task_project(
    runtime: &crate::executor::TaskRuntime,
    store: &tasks::ProjectStore,
    request: TaskSetProjectRequest,
) -> Result<TaskSetProjectResponse, ServiceError> {
    if let Some(project_id) = request.project_id.as_deref()
        && store.get(project_id).map_err(project_error)?.is_none()
    {
        return Err(ServiceError::TaskUnavailable(format!(
            "项目不存在：{project_id}"
        )));
    }
    let previous = runtime
        .store()
        .task(&tasks::TaskId::from(request.task_id.as_str()))
        .ok()
        .flatten()
        .and_then(|task| task.project_id);
    let changed = runtime
        .set_task_project(&request.task_id, request.project_id.as_deref())
        .map_err(|error| ServiceError::TaskUnavailable(error.to_string()))?;
    if !changed.is_empty() {
        // 挂/换项目都算「碰过」：新项目与旧项目各记一次（D168）。
        let now = now_ms();
        if let Some(project_id) = request.project_id.as_deref()
            && let Err(error) = store.touch(project_id, now)
        {
            eprintln!("项目 {project_id} 的最近动过没记进库：{error}");
        }
        if let Some(previous) = previous.as_deref()
            && Some(previous) != request.project_id.as_deref()
            && let Err(error) = store.touch(previous, now)
        {
            eprintln!("项目 {previous} 的最近动过没记进库：{error}");
        }
        runtime.notify_projects_changed();
    }
    Ok(TaskSetProjectResponse {
        task_id: request.task_id,
        project_id: request.project_id,
        changed,
    })
}

/// 只校验并规范化字段（不查重）；动作/工具和协议创建共用同一套名字/目录规则。
pub(crate) fn normalize_project_fields(
    name: &str,
    goal: &str,
    dir: Option<&str>,
) -> Result<tasks::NewProject, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("项目名字不能为空".to_owned());
    }
    Ok(tasks::NewProject {
        name: name.to_owned(),
        goal: goal.trim().to_owned(),
        dir: expand_dir(dir).map_err(|error| error.to_string())?,
    })
}

/// 创建和更新共用的唯一校验：名字非空、查重（更新排除自己）、目录 ~ 展开后必须是绝对路径。
pub(crate) fn prepare_project(
    store: &tasks::ProjectStore,
    name: &str,
    goal: &str,
    dir: Option<&str>,
    exclude: Option<&str>,
) -> Result<tasks::NewProject, ServiceError> {
    let draft = normalize_project_fields(name, goal, dir).map_err(ServiceError::TaskUnavailable)?;
    if store
        .name_taken(&draft.name, exclude)
        .map_err(project_error)?
    {
        return Err(ServiceError::TaskUnavailable(format!(
            "已经有一个叫「{}」的项目",
            draft.name
        )));
    }
    Ok(draft)
}

/// 默认目录只要求 ~ 展开后是绝对路径；不要求目录已存在。
fn expand_dir(raw: Option<&str>) -> Result<Option<PathBuf>, ServiceError> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    let home = std::env::var("HOME").unwrap_or_default();
    let expanded = if raw == "~" {
        home
    } else if let Some(rest) = raw.strip_prefix("~/") {
        Path::new(&home).join(rest).to_string_lossy().to_string()
    } else {
        raw.to_owned()
    };
    let path = PathBuf::from(expanded);
    if !path.is_absolute() {
        return Err(ServiceError::TaskUnavailable(format!(
            "默认目录要是绝对路径（可以用 ~）：{raw}"
        )));
    }
    Ok(Some(path))
}

fn view(project: &tasks::Project) -> ProjectView {
    ProjectView {
        id: project.id.clone(),
        name: project.name.clone(),
        goal: project.goal.clone(),
        dir: project
            .dir
            .as_ref()
            .map(|dir| dir.to_string_lossy().to_string()),
        created_at: project.created_at,
        touched_at: project.touched_at,
        color: project.color.clone(),
        note: project
            .note
            .as_ref()
            .map(|note| crate::protocol::ObjectNoteView {
                text: note.text.clone(),
                written_at: note.written_at,
            }),
    }
}

fn project_error(error: tasks::ProjectError) -> ServiceError {
    ServiceError::TaskUnavailable(error.to_string())
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

//! 项目对象的最小存储。内核只存 id/name/goal/dir/created_at；
//! 首字 code、颜色和页面统计都不进库。

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// 项目库文件名（放在 AIOS 数据目录）。
pub const PROJECTS_DB_FILE: &str = "projects.sqlite";

/// 新建项目的默认色（light 主题 --kf-c1..c8 的 hex）：颜色存下来，刷新不变，不按列表序号算。
pub const PROJECT_COLORS: [&str; 8] = [
    "#3987e5", "#d95926", "#199e70", "#c98500", "#d55181", "#008300", "#9085e9", "#e66767",
];

/// 一个项目；旧行没有 dir/touched_at/color 时按回填值读。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<PathBuf>,
    pub created_at: i64,
    /// 最近碰过的时间（D168）：建/改项目、把任务挂到项目、在该项目里建任务都算。
    pub touched_at: i64,
    /// 项目色（hex）；新建时按顺序给一个默认色，之后按存的值显示。
    pub color: String,
}

/// 新建项目。校验在服务端一处做（名字、重名、目录），存储只负责落库。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewProject {
    pub name: String,
    pub goal: String,
    pub dir: Option<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    #[error("项目数据目录或文件不可用: {0}")]
    Io(#[from] std::io::Error),
    #[error("SQLite 错误: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("项目连接锁已中毒")]
    Poisoned,
    #[error("项目名字不能为空")]
    EmptyName,
    #[error("项目名字「{0}」已经存在")]
    DuplicateName(String),
    #[error("项目不存在: {0}")]
    ProjectNotFound(String),
}

/// 项目库；单独一个 SQLite 文件，和任务库同一个数据目录。
pub struct ProjectStore {
    conn: Mutex<Connection>,
}

impl ProjectStore {
    pub fn open(path: std::path::PathBuf) -> Result<Self, ProjectError> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS project (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                goal TEXT NOT NULL,
                dir TEXT,
                created_at INTEGER NOT NULL,
                touched_at INTEGER NOT NULL DEFAULT 0,
                color TEXT NOT NULL DEFAULT ''
            );
            CREATE INDEX IF NOT EXISTS project_created_at ON project(created_at);",
        )?;
        // 旧库补 touched_at/color：touched_at 回填成 created_at，颜色按创建顺序给默认色。
        let _ = conn.execute(
            "ALTER TABLE project ADD COLUMN touched_at INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = conn.execute("ALTER TABLE project ADD COLUMN color TEXT NOT NULL DEFAULT ''", []);
        conn.execute("UPDATE project SET touched_at = created_at WHERE touched_at = 0", [])?;
        let ids: Vec<String> = {
            let mut statement =
                conn.prepare("SELECT id FROM project WHERE color = '' ORDER BY created_at, id")?;
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<_, _>>()?
        };
        for (index, id) in ids.iter().enumerate() {
            conn.execute(
                "UPDATE project SET color = ?1 WHERE id = ?2",
                params![PROJECT_COLORS[index % PROJECT_COLORS.len()], id],
            )?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, ProjectError> {
        self.conn.lock().map_err(|_| ProjectError::Poisoned)
    }

    pub fn list(&self) -> Result<Vec<Project>, ProjectError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT id, name, goal, dir, created_at, touched_at, color
             FROM project ORDER BY touched_at DESC, created_at DESC, id",
        )?;
        let rows = statement.query_map([], row_to_project)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn get(&self, id: &str) -> Result<Option<Project>, ProjectError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT id, name, goal, dir, created_at, touched_at, color
                 FROM project WHERE id = ?1",
                params![id],
                row_to_project,
            )
            .optional()?)
    }

    /// 名字是否已被别的项目占用（改名时排除自己）。
    pub fn name_taken(&self, name: &str, exclude: Option<&str>) -> Result<bool, ProjectError> {
        let conn = self.lock()?;
        let found: Option<String> = conn
            .query_row(
                "SELECT id FROM project WHERE name = ?1 AND id <> COALESCE(?2, '')",
                params![name, exclude],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn create(&self, draft: NewProject, now: i64) -> Result<Project, ProjectError> {
        let name = draft.name.trim().to_owned();
        if name.is_empty() {
            return Err(ProjectError::EmptyName);
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction()?;
        let taken: Option<String> = transaction
            .query_row(
                "SELECT id FROM project WHERE name = ?1",
                params![name],
                |row| row.get(0),
            )
            .optional()?;
        if taken.is_some() {
            return Err(ProjectError::DuplicateName(name));
        }
        let count: i64 =
            transaction.query_row("SELECT COUNT(*) FROM project", [], |row| row.get(0))?;
        let color = PROJECT_COLORS[usize::try_from(count).unwrap_or(0) % PROJECT_COLORS.len()];
        let id: String =
            transaction.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))?;
        transaction.execute(
            "INSERT INTO project (id, name, goal, dir, created_at, touched_at, color)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)",
            params![
                id,
                name,
                draft.goal.trim(),
                draft
                    .dir
                    .as_ref()
                    .map(|dir| dir.to_string_lossy().to_string()),
                now,
                color
            ],
        )?;
        transaction.commit()?;
        Ok(Project {
            id,
            name,
            goal: draft.goal.trim().to_owned(),
            dir: draft.dir,
            created_at: now,
            touched_at: now,
            color: color.to_owned(),
        })
    }

    /// 改项目名字/目标/目录；这也算「碰过」，touched_at 前进。
    pub fn update(&self, id: &str, draft: NewProject, now: i64) -> Result<Project, ProjectError> {
        let name = draft.name.trim().to_owned();
        if name.is_empty() {
            return Err(ProjectError::EmptyName);
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction()?;
        let existing = transaction
            .query_row(
                "SELECT id, name, goal, dir, created_at, touched_at, color
                 FROM project WHERE id = ?1",
                params![id],
                row_to_project,
            )
            .optional()?
            .ok_or_else(|| ProjectError::ProjectNotFound(id.to_owned()))?;
        let taken: Option<String> = transaction
            .query_row(
                "SELECT id FROM project WHERE name = ?1 AND id <> ?2",
                params![name, id],
                |row| row.get(0),
            )
            .optional()?;
        if taken.is_some() {
            return Err(ProjectError::DuplicateName(name));
        }
        transaction.execute(
            "UPDATE project SET name = ?1, goal = ?2, dir = ?3, touched_at = ?4 WHERE id = ?5",
            params![
                name,
                draft.goal.trim(),
                draft
                    .dir
                    .as_ref()
                    .map(|dir| dir.to_string_lossy().to_string()),
                now,
                id
            ],
        )?;
        transaction.commit()?;
        Ok(Project {
            id: existing.id,
            name,
            goal: draft.goal.trim().to_owned(),
            dir: draft.dir,
            created_at: existing.created_at,
            touched_at: now,
            color: existing.color,
        })
    }

    /// 记一次「碰过」（任务挂到项目、在该项目里建任务）；项目不存在时返回 false。
    pub fn touch(&self, id: &str, now: i64) -> Result<bool, ProjectError> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE project SET touched_at = ?1 WHERE id = ?2",
            params![now, id],
        )?;
        Ok(changed > 0)
    }
}

fn row_to_project(row: &rusqlite::Row<'_>) -> Result<Project, rusqlite::Error> {
    let dir: Option<String> = row.get(3)?;
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        goal: row.get(2)?,
        dir: dir.map(PathBuf::from),
        created_at: row.get(4)?,
        touched_at: row.get(5)?,
        color: row.get(6)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, ProjectStore) {
        let directory = tempfile::tempdir().unwrap();
        let store = ProjectStore::open(directory.path().join(PROJECTS_DB_FILE)).unwrap();
        (directory, store)
    }

    fn draft(name: &str) -> NewProject {
        NewProject {
            name: name.to_owned(),
            goal: "做一件事".to_owned(),
            dir: None,
        }
    }

    #[test]
    fn creates_lists_and_updates_a_project() {
        let (_directory, store) = store();
        let created = store.create(draft("清河县农技站"), 100).unwrap();
        assert_eq!(created.name, "清河县农技站");
        assert_eq!(created.created_at, 100);
        assert_eq!(store.list().unwrap(), vec![created.clone()]);
        // 新建给默认色（hex 持久化）；touched_at = created_at。
        assert!(created.color.starts_with('#'), "默认颜色是 hex: {}", created.color);
        assert_eq!(created.touched_at, 100);
        let updated = store
            .update(
                &created.id,
                NewProject {
                    name: "清河农技站".to_owned(),
                    goal: "换一个目标".to_owned(),
                    dir: Some(PathBuf::from("/tmp/项目")),
                },
                200,
            )
            .unwrap();
        assert_eq!(updated.name, "清河农技站");
        assert_eq!(updated.goal, "换一个目标");
        assert_eq!(updated.dir, Some(PathBuf::from("/tmp/项目")));
        assert_eq!(updated.touched_at, 200, "改项目算碰过");
        assert_eq!(updated.color, created.color, "颜色不随改动变");
        assert_eq!(store.get(&created.id).unwrap(), Some(updated));
    }

    #[test]
    fn list_orders_by_last_touched_and_touch_moves_a_project_up() {
        let (_directory, store) = store();
        let first = store.create(draft("先建的"), 100).unwrap();
        let second = store.create(draft("后建的"), 200).unwrap();
        assert_eq!(store.list().unwrap(), vec![second.clone(), first.clone()]);
        // 碰一下旧的：它到最前。
        assert!(store.touch(&first.id, 300).unwrap());
        let listed = store.list().unwrap();
        assert_eq!(listed[0].id, first.id);
        assert_eq!(listed[0].touched_at, 300);
        assert!(store.touch("不存在的项目", 400).unwrap_or(false) == false);
    }

    #[test]
    fn duplicate_and_empty_names_are_rejected() {
        let (_directory, store) = store();
        store.create(draft("同名"), 1).unwrap();
        assert!(matches!(
            store.create(draft("同名"), 2),
            Err(ProjectError::DuplicateName(_))
        ));
        assert!(matches!(
            store.create(draft("  "), 3),
            Err(ProjectError::EmptyName)
        ));
        let other = store.create(draft("别的"), 4).unwrap();
        assert!(matches!(
            store.update(&other.id, draft("同名"), 5),
            Err(ProjectError::DuplicateName(_))
        ));
        // 改名成自己现有的名字允许。
        store.update(&other.id, draft("别的"), 6).unwrap();
    }
}

#[cfg(test)]
mod task_project_tests {
    use crate::{ConversationId, ModelChoice, NewGraph, NewSubtask, NewTask, Store, TaskPolicy};

    fn task(cwd: &std::path::Path, title: &str) -> NewTask {
        NewTask {
            quote: None,
            quote_source: None,
            kind_note: None,
            project_id: None,
            cwd_source: None,
            title: title.to_owned(),
            requirement: "做".to_owned(),
            dod: "做完".to_owned(),
            cwd: cwd.to_path_buf(),
            conversation: ConversationId::new("kind-project-test"),
            model: ModelChoice {
                connection: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                effort_wanted: "high".to_owned(),
            },
            tools: vec!["read".to_owned()],
        }
    }

    fn sub(cwd: &std::path::Path, title: &str) -> NewSubtask {
        NewSubtask {
            task: task(cwd, title),
            policy: TaskPolicy {
                write_scope: None,
                worktree: false,
                bash: false,
            },
            after: Vec::new(),
            milestone: false,
            program_gate: Vec::new(),
        }
    }

    #[test]
    fn task_project_is_optional_and_graph_children_follow_the_root() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path().join("tasks.sqlite")).unwrap();
        let single = store
            .create_task(task(directory.path(), "个人"), 1)
            .unwrap();
        assert_eq!(single.project_id, None, "旧/默认任务归个人");

        let graph = store
            .create_graph(
                NewGraph {
                    root: task(directory.path(), "总任务"),
                    subtasks: vec![sub(directory.path(), "甲"), sub(directory.path(), "乙")],
                },
                2,
            )
            .unwrap();
        let children = store.children(&graph.id).unwrap();
        assert_eq!(children.len(), 2);
        store.set_project(&graph.id, Some("p1")).unwrap();
        let root = store.task(&graph.id).unwrap().unwrap();
        assert_eq!(root.project_id.as_deref(), Some("p1"));
        for child in store.children(&graph.id).unwrap() {
            assert_eq!(child.project_id.as_deref(), Some("p1"), "子任务继承总任务");
        }

        // 改任一子任务，整张图一起改；单派任务不动。
        let child = children[0].id.clone();
        store.set_project(&child, Some("p2")).unwrap();
        assert_eq!(
            store.task(&child).unwrap().unwrap().project_id.as_deref(),
            Some("p2")
        );
        assert_eq!(
            store
                .task(&graph.id)
                .unwrap()
                .unwrap()
                .project_id
                .as_deref(),
            Some("p2")
        );
        assert_eq!(store.task(&single.id).unwrap().unwrap().project_id, None);
        store.set_project(&graph.id, None).unwrap();
        for child in store.children(&graph.id).unwrap() {
            assert_eq!(child.project_id, None, "清空也整张图");
        }
    }
}

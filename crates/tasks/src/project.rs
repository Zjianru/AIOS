//! 项目对象的最小存储。内核存 id/name/goal/dir/created_at/touched_at/color/note；
//! 首字 code 和页面统计不进库。

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::task::ObjectNote;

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
    /// 项目说明（D182）：Kind 按实际情况写的一句人话，加写的时间；旧行按 None 读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<ObjectNote>,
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
    /// D182：写说明的 request id 不能为空。
    #[error("写说明的 request id 不能为空")]
    EmptyNoteRequestId,
}

/// 写项目说明的结果：写没写（同一个 request id 重复发时 false）和写后的项目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectNoteWritten {
    pub project: Project,
    pub created: bool,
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
                color TEXT NOT NULL DEFAULT '',
                note_text TEXT NOT NULL DEFAULT '',
                note_written_at INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS project_created_at ON project(created_at);
            CREATE TABLE IF NOT EXISTS project_note_write (
                request_id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                at INTEGER NOT NULL
            );",
        )?;
        // 旧库补列：touched_at 回填成 created_at，颜色按创建顺序给默认色，说明为空。
        // 列是否已在由 PRAGMA 判断，不靠吞掉「duplicate column」错误；其它迁移错误照常上抛。
        ensure_column(&conn, "touched_at", "touched_at INTEGER NOT NULL DEFAULT 0")?;
        ensure_column(&conn, "color", "color TEXT NOT NULL DEFAULT ''")?;
        ensure_column(&conn, "note_text", "note_text TEXT NOT NULL DEFAULT ''")?;
        ensure_column(
            &conn,
            "note_written_at",
            "note_written_at INTEGER NOT NULL DEFAULT 0",
        )?;
        conn.execute(
            "UPDATE project SET touched_at = created_at WHERE touched_at = 0",
            [],
        )?;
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
            "SELECT id, name, goal, dir, created_at, touched_at, color, note_text, note_written_at
             FROM project ORDER BY touched_at DESC, created_at DESC, id",
        )?;
        let rows = statement.query_map([], row_to_project)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn get(&self, id: &str) -> Result<Option<Project>, ProjectError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT id, name, goal, dir, created_at, touched_at, color, note_text, note_written_at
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
            note: None,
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
                "SELECT id, name, goal, dir, created_at, touched_at, color, note_text, note_written_at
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
            note: existing.note,
        })
    }

    /// D182：给一个项目写说明。request id 幂等：同一个 id 重复发返回原说明、不再改写。
    pub fn write_note(
        &self,
        id: &str,
        text: &str,
        request_id: &str,
        now: i64,
    ) -> Result<ProjectNoteWritten, ProjectError> {
        // 空文字=清掉说明（情况变了，Kind 要能拿掉旧说明），不算错误。
        let text = text.trim();
        let request_id = request_id.trim();
        if request_id.is_empty() {
            return Err(ProjectError::EmptyNoteRequestId);
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<String> = transaction
            .query_row(
                "SELECT project_id FROM project_note_write WHERE request_id = ?1",
                params![request_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(project_id) = existing {
            let project = transaction
                .query_row(
                    "SELECT id, name, goal, dir, created_at, touched_at, color, note_text, note_written_at
                     FROM project WHERE id = ?1",
                    params![project_id],
                    row_to_project,
                )
                .optional()?
                .ok_or_else(|| ProjectError::ProjectNotFound(project_id.clone()))?;
            transaction.commit()?;
            return Ok(ProjectNoteWritten {
                project,
                created: false,
            });
        }
        let mut project = transaction
            .query_row(
                "SELECT id, name, goal, dir, created_at, touched_at, color, note_text, note_written_at
                 FROM project WHERE id = ?1",
                params![id],
                row_to_project,
            )
            .optional()?
            .ok_or_else(|| ProjectError::ProjectNotFound(id.to_owned()))?;
        project.note = (!text.is_empty()).then(|| ObjectNote {
            text: text.to_owned(),
            written_at: now,
        });
        transaction.execute(
            "UPDATE project SET note_text = ?1, note_written_at = ?2 WHERE id = ?3",
            params![
                project
                    .note
                    .as_ref()
                    .map(|note| note.text.as_str())
                    .unwrap_or(""),
                project
                    .note
                    .as_ref()
                    .map(|note| note.written_at)
                    .unwrap_or(0),
                id
            ],
        )?;
        transaction.execute(
            "INSERT INTO project_note_write (request_id, project_id, at) VALUES (?1, ?2, ?3)",
            params![request_id, id, now],
        )?;
        transaction.commit()?;
        Ok(ProjectNoteWritten {
            project,
            created: true,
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

/// 旧库补一列：只有 PRAGMA 里确实没有才 ALTER，别的迁移错误照常返回。
fn ensure_column(conn: &Connection, name: &str, definition: &str) -> Result<(), ProjectError> {
    let mut statement = conn.prepare("PRAGMA table_info(project)")?;
    let columns: Vec<String> = statement
        .query_map([], |row| row.get(1))?
        .collect::<Result<_, _>>()?;
    if !columns.iter().any(|column| column == name) {
        conn.execute(&format!("ALTER TABLE project ADD COLUMN {definition}"), [])?;
    }
    Ok(())
}

fn row_to_project(row: &rusqlite::Row<'_>) -> Result<Project, rusqlite::Error> {
    let dir: Option<String> = row.get(3)?;
    let note_text: String = row.get(7)?;
    let note_written_at: i64 = row.get(8)?;
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        goal: row.get(2)?,
        dir: dir.map(PathBuf::from),
        created_at: row.get(4)?,
        touched_at: row.get(5)?,
        color: row.get(6)?,
        note: (!note_text.trim().is_empty()).then(|| ObjectNote {
            text: note_text,
            written_at: note_written_at,
        }),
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
        assert!(
            created.color.starts_with('#'),
            "默认颜色是 hex: {}",
            created.color
        );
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

    #[test]
    fn writes_reads_and_clears_a_project_note_once_per_request_id() {
        let (_directory, store) = store();
        let project = store.create(draft("有说明的项目"), 100).unwrap();
        assert_eq!(project.note, None, "新项目没有说明");

        let written = store
            .write_note(&project.id, "  等你确认授权范围  ", "req-note-1", 200)
            .unwrap();
        assert!(written.created);
        assert_eq!(
            written.project.note.as_ref().map(|note| note.text.as_str()),
            Some("等你确认授权范围")
        );
        assert_eq!(
            store
                .get(&project.id)
                .unwrap()
                .unwrap()
                .note
                .as_ref()
                .map(|note| note.written_at),
            Some(200)
        );

        // 同一个 request id 重复发：只生效一次，也不覆盖已有说明。
        let again = store
            .write_note(&project.id, "换一句", "req-note-1", 300)
            .unwrap();
        assert!(!again.created);
        assert_eq!(
            again.project.note.as_ref().map(|note| note.text.as_str()),
            Some("等你确认授权范围")
        );

        // 改项目本身不丢说明。
        let renamed = store
            .update(&project.id, draft("改过名的项目"), 400)
            .unwrap();
        assert_eq!(
            renamed.note.as_ref().map(|note| note.text.as_str()),
            Some("等你确认授权范围")
        );

        // 情况变了：空文字清掉旧说明（不算错误）。
        let cleared = store
            .write_note(&project.id, "   ", "req-note-2", 500)
            .unwrap();
        assert!(cleared.created);
        assert_eq!(cleared.project.note, None);
        assert_eq!(store.get(&project.id).unwrap().unwrap().note, None);
    }

    #[test]
    fn project_note_rejects_unknown_projects_and_missing_request_ids() {
        let (_directory, store) = store();
        let project = store.create(draft("有说明的项目"), 100).unwrap();
        assert!(matches!(
            store.write_note(&project.id, "说明", "  ", 200),
            Err(ProjectError::EmptyNoteRequestId)
        ));
        assert!(matches!(
            store.write_note("不存在的项目", "说明", "req-note-3", 200),
            Err(ProjectError::ProjectNotFound(_))
        ));
    }

    #[test]
    fn opens_an_old_database_and_adds_the_project_fact_columns() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(PROJECTS_DB_FILE);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE project (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL UNIQUE,
                    goal TEXT NOT NULL,
                    dir TEXT,
                    created_at INTEGER NOT NULL
                );
                INSERT INTO project (id, name, goal, dir, created_at)
                VALUES ('old-project', '旧项目', '旧目标', NULL, 50);",
            )
            .unwrap();
        }

        let store = ProjectStore::open(path.clone()).unwrap();
        let project = store.get("old-project").unwrap().expect("旧行还在");
        assert_eq!(project.touched_at, 50, "补列后 touched_at 回填 created_at");
        assert!(project.color.starts_with('#'), "补列后按顺序给默认色");
        assert_eq!(project.note, None, "旧行没有说明");

        drop(store);
        // 第二次打开不再补列：不靠吞 duplicate column 错误，重复打开要照常成功。
        let reopened = ProjectStore::open(path).unwrap();
        assert_eq!(reopened.get("old-project").unwrap(), Some(project));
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
            authorized: None,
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
            flow: None,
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

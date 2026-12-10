//! SQLite 存储：一个连接放在锁后，同步接口；建任务和排 launch、写报告和排 relay 各在一个事务里。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::Stage;
use crate::TaskError;
use crate::effect::{
    EffectClaim, EffectHealth, EffectKind, EffectPayload, EffectState, FAILURES_BEFORE_ERROR,
};
use crate::id::{AttemptId, BootId, ConversationId, InputId, ReportId, TaskId};
use crate::ledger::{LedgerNote, LedgerNoteCounts, LedgerNoteKind, NewLedgerNote};
use crate::task::{
    AcceptBatch, AcceptOutcome, Acceptance, Arrangement, Attempt, AttemptEnd, AttemptStop,
    AttemptTrigger, Cancellation, CancellationReason, CancellationSettlement,
    CancellationSettlementState, CancellationSource, Confirmation, FrozenPolicy, GateCandidate,
    GateCheckItem, GateCheckVersion, GateChecks, GateConclusion, GateVerdict, Handoff, Input,
    InputAttachment, InputSource, LeftoverProcess, MilestoneGate, MissingItem, Need, NewGraph,
    NewInput, NewReport, NewSubtask, NewTask, RedLinePause, RedLinePauseResult, RedLineSettings,
    Report, ReportOrigin, ReportState, RequirementVersion, Run, SayOutcome, Task, TaskCancellation,
    TaskPolicy, TaskRole, VerdictSource, VersionSource, Worktree, resolve_write_scope,
};

/// 任务库 schema 版本；比这新的库拒绝打开。
pub const SCHEMA_VERSION: u64 = 2;

/// kv 表里记 schema 版本的键。
pub(crate) const SCHEMA_KEY: &str = "schema_version";

const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS task (id TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS effect (
        kind TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, seq INTEGER NOT NULL,
        generation INTEGER NOT NULL DEFAULT 0, attempts INTEGER NOT NULL DEFAULT 0,
        error TEXT NOT NULL DEFAULT '', due INTEGER NOT NULL, since INTEGER NOT NULL,
        PRIMARY KEY (kind, key)
    );
    CREATE INDEX IF NOT EXISTS effect_due ON effect(kind, due, seq);
    CREATE TABLE IF NOT EXISTS ledger_note (
        id TEXT PRIMARY KEY,
        task_id TEXT NOT NULL,
        attempt_id INTEGER NOT NULL,
        kind TEXT NOT NULL,
        topic TEXT NOT NULL,
        text TEXT NOT NULL,
        at INTEGER NOT NULL,
        closed_at INTEGER,
        closed_why TEXT
    );
    CREATE INDEX IF NOT EXISTS ledger_note_task ON ledger_note(task_id, at);
    -- D182：写说明的 request id 去重（重复发只生效一次）；旧库打开时补建。
    CREATE TABLE IF NOT EXISTS note_write (
        request_id TEXT PRIMARY KEY,
        task_id TEXT NOT NULL,
        at INTEGER NOT NULL
    );
    -- 写步骤结果（哪种/理由）的 request id 去重；旧库打开时补建。
    CREATE TABLE IF NOT EXISTS flow_result_write (
        request_id TEXT PRIMARY KEY,
        task_id TEXT NOT NULL,
        at INTEGER NOT NULL
    );
    -- 任务 trace：派工/Attempt 的 trace 连接；Task 行的 JSON 形状不动。
    CREATE TABLE IF NOT EXISTS task_trace (
        task_id TEXT PRIMARY KEY,
        trace_id TEXT NOT NULL,
        origin_trace_id TEXT,
        dispatch_call_id TEXT
    );
    CREATE TABLE IF NOT EXISTS attempt_trace (
        task_id TEXT NOT NULL,
        attempt_id INTEGER NOT NULL,
        trace_id TEXT NOT NULL,
        origin_trace_id TEXT,
        dispatch_call_id TEXT,
        PRIMARY KEY (task_id, attempt_id)
    );
";

/// 任务 trace：一次派工/Attempt 的 trace 连接。任务库单独存，不改 Task 行的 JSON 形状。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TraceLink {
    pub trace_id: String,
    /// 不是 Kind 一句话直接引起的 Attempt：指回原 trace。
    pub origin_trace_id: Option<String>,
    /// 派工那条 execute_tool 的 callId；Attempt 的 invoke_agent 父 span。
    pub dispatch_call_id: Option<String>,
}

/// 任务库写入后的变化通知（任务 id）。
pub type TaskChangedCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// 立即停在库里的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopAttempt {
    /// 这次写下了 stopped，并排了一条停止 relay。
    Stopped,
    /// 之前已经停过；没有重排第二条 relay。
    AlreadyStopped,
    /// 这次 Attempt 已经以别的理由结束；没有改动。
    AlreadyEnded,
}

/// T053：门判定的结果；同一份门报告重复判定时 duplicate 为真，不重复记。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateJudgeOutcome {
    pub verdict: GateVerdict,
    pub duplicate: bool,
    /// 通过时这次放出的下游标题（relay 的「已自动开跑」）。
    pub released: Vec<String>,
}

/// 启动扫描的结果：这次启动认出哪些没结束的 Attempt，各自怎么收尾。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BootScan {
    /// 在跑、没交出结果（或报告后又有了新输入）的 Attempt，已记 interrupted 并排 restart。
    pub interrupted: Vec<TaskId>,
    /// 已经交出报告、之后没有新输入的 Attempt，已记 reported 结束。
    pub reported: Vec<TaskId>,
    /// 崩溃前没开出会话的 Attempt，已记 not_opened 收尾。
    pub not_opened: Vec<TaskId>,
}

/// 任务库。一个 SQLite 连接放在锁后；所有方法同步。
/// 谁在写里程碑检查：开着的写检查 Attempt，还是 Kind 按用户要求直接改一版。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GateCheckWriter {
    Attempt,
    Kind,
}

pub struct Store {
    pub(crate) conn: Mutex<Connection>,
    /// 任务事实写入的唯一出口回调（服务挂 changed 广播）。
    on_changed: Mutex<Option<TaskChangedCallback>>,
    /// 效果行队列位置，进程内单调；重开时从表里的最大 seq 续上。
    seq: AtomicI64,
}

impl Store {
    /// 打开或创建任务库；新建时写入 schema 版本。
    pub fn open(path: impl AsRef<Path>) -> Result<Self, TaskError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::configure(conn)
    }

    fn configure(conn: Connection) -> Result<Self, TaskError> {
        let mut conn = conn;
        let version = stored_schema_version(&conn)?;
        if let Some(version) = version {
            if version > SCHEMA_VERSION {
                return Err(TaskError::SchemaTooNew {
                    found: version,
                    supported: SCHEMA_VERSION,
                });
            }
            // v1 → v2 是账本表迁移；比 v1 更老的库没有迁移路径。
            if version < 1 {
                return Err(TaskError::SchemaUnsupported {
                    found: version,
                    supported: SCHEMA_VERSION,
                });
            }
        }
        let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(TaskError::StorageConfig(format!(
                "journal_mode={mode}，期望 wal"
            )));
        }
        conn.execute_batch("PRAGMA synchronous=FULL;")?;
        let synchronous: i64 = conn.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
        if synchronous != 2 {
            return Err(TaskError::StorageConfig(format!(
                "synchronous={synchronous}，期望 2（FULL）"
            )));
        }
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        if version.is_none() {
            conn.execute(
                "INSERT INTO kv (key, value) VALUES (?1, ?2)",
                params![SCHEMA_KEY, serde_json::to_string(&SCHEMA_VERSION)?],
            )?;
        }
        conn.execute_batch(CREATE_TABLES)?;
        if version == Some(1) {
            // T056.2 schema v1→v2：建账本表 + 写版本，一个事务。
            let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            transaction.execute_batch(
                "CREATE TABLE IF NOT EXISTS ledger_note (
                    id TEXT PRIMARY KEY,
                    task_id TEXT NOT NULL,
                    attempt_id INTEGER NOT NULL,
                    kind TEXT NOT NULL,
                    topic TEXT NOT NULL,
                    text TEXT NOT NULL,
                    at INTEGER NOT NULL,
                    closed_at INTEGER,
                    closed_why TEXT
                );
                CREATE INDEX IF NOT EXISTS ledger_note_task ON ledger_note(task_id, at);",
            )?;
            transaction.execute(
                "UPDATE kv SET value = ?1 WHERE key = ?2",
                params![serde_json::to_string(&SCHEMA_VERSION)?, SCHEMA_KEY],
            )?;
            transaction.commit()?;
        }
        let seq: i64 = conn.query_row("SELECT IFNULL(MAX(seq), 0) FROM effect", [], |row| {
            row.get(0)
        })?;
        Ok(Self {
            conn: Mutex::new(conn),
            on_changed: Mutex::new(None),
            seq: AtomicI64::new(seq),
        })
    }

    /// T056.2：在当前 Attempt 上记一批叙述条；同 kind+topic 的旧开条先关掉。
    pub fn add_ledger_notes(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        entries: &[NewLedgerNote],
        now: i64,
    ) -> Result<LedgerNoteCounts, TaskError> {
        for entry in entries {
            if entry.topic.trim().is_empty() {
                return Err(TaskError::EmptyLedgerTopic);
            }
            if entry.text.trim().is_empty() {
                return Err(TaskError::EmptyLedgerText);
            }
            let length = entry.text.chars().count();
            if length > 400 {
                return Err(TaskError::LedgerTextTooLong(length));
            }
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task_required(&transaction, task_id)?;
        if task.is_gate() {
            return Err(TaskError::LedgerOnGateTask);
        }
        let attempt = task
            .attempt(attempt_id)
            .ok_or_else(|| TaskError::AttemptNotFound {
                task: task_id.to_string(),
                attempt: attempt_id.0,
            })?;
        if attempt.ended_at.is_some() {
            return Err(TaskError::LedgerAttemptEnded {
                task: task_id.to_string(),
                attempt: attempt_id.0,
            });
        }
        for entry in entries {
            transaction.execute(
                "UPDATE ledger_note SET closed_at = ?1, closed_why = ?2
                 WHERE task_id = ?3 AND kind = ?4 AND topic = ?5 AND closed_at IS NULL",
                params![
                    now,
                    "被新的一条替换",
                    task_id.as_str(),
                    entry.kind.as_str(),
                    entry.topic.trim()
                ],
            )?;
            let id = generate_id(&transaction)?;
            transaction.execute(
                "INSERT INTO ledger_note
                    (id, task_id, attempt_id, kind, topic, text, at, closed_at, closed_why)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL)",
                params![
                    id,
                    task_id.as_str(),
                    i64::try_from(attempt_id.0).unwrap_or(i64::MAX),
                    entry.kind.as_str(),
                    entry.topic.trim(),
                    entry.text.trim(),
                    now
                ],
            )?;
        }
        let counts = ledger_note_counts(&transaction, task_id)?;
        transaction.commit()?;
        Ok(counts)
    }

    /// T056.2：这个任务全部叙述条（新的在前，含已关闭的历史）。
    pub fn ledger_notes(&self, task_id: &TaskId) -> Result<Vec<LedgerNote>, TaskError> {
        let conn = self.lock()?;
        ledger_notes_in(&conn, task_id)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, TaskError> {
        self.conn.lock().map_err(|_| TaskError::Poisoned)
    }

    /// 挂任务事实变化的唯一出口；服务用来推 task-changed。
    pub fn set_on_changed(&self, callback: TaskChangedCallback) {
        *self.on_changed.lock().expect("任务 changed 锁被毒化") = Some(callback);
    }

    fn task_changed(&self, id: &TaskId) {
        let callback = self
            .on_changed
            .lock()
            .expect("任务 changed 锁被毒化")
            .clone();
        if let Some(callback) = callback {
            callback(id.as_str());
        }
    }

    fn next_seq(&self) -> i64 {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// 建任务并在同一个事务里排 launch。
    pub fn create_task(&self, draft: NewTask, now: i64) -> Result<Task, TaskError> {
        self.create_task_with(draft, TaskPolicy::default(), now)
    }

    /// 建任务，带创建时冻结的执行策略（写入范围、bash 开关、工作树）。
    pub fn create_task_with(
        &self,
        draft: NewTask,
        policy: TaskPolicy,
        now: i64,
    ) -> Result<Task, TaskError> {
        self.create_task_with_constraints(draft, policy, Vec::new(), now)
    }

    /// T056.2：建任务并把用户原话里的约束放进第一条要求版本。
    pub fn create_task_with_constraints(
        &self,
        draft: NewTask,
        policy: TaskPolicy,
        constraints: Vec<String>,
        now: i64,
    ) -> Result<Task, TaskError> {
        draft.validate()?;
        let frozen = policy.freeze(&draft.cwd)?;
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = self.insert_task_in_with_constraints(
            &transaction,
            draft,
            &frozen,
            constraints,
            None,
            now,
        )?;
        transaction.commit()?;
        self.task_changed(&task.id);
        Ok(task)
    }

    /// 在已有父任务下追加一个子任务（不带 needs）。给两层图夹具用；
    /// 生产里「Kind 往下再拆」的入口等拆票再接，这里先把事实形状建好。
    #[doc(hidden)]
    pub fn append_subtask(
        &self,
        parent: &TaskId,
        draft: NewTask,
        policy: TaskPolicy,
        now: i64,
    ) -> Result<Task, TaskError> {
        draft.validate()?;
        let frozen = policy.freeze(&draft.cwd)?;
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        load_task_required(&transaction, parent)?;
        let task = task_row(
            &transaction,
            None,
            draft,
            &frozen,
            now,
            Some(parent.clone()),
            Vec::new(),
            None,
            None,
            None,
            Vec::new(),
        )?;
        insert_task_row(&transaction, &task)?;
        transaction.commit()?;
        self.task_changed(&task.id);
        Ok(task)
    }

    /// T052：把一张任务图在一个事务里落库：总任务 + 子任务 + needs。
    ///
    /// 图不在这里开跑：确认卡上点「确认」才把没有 needs 的子任务放进 launch 队列。
    pub fn create_graph(&self, graph: NewGraph, now: i64) -> Result<Task, TaskError> {
        self.create_graph_with_constraints(graph, Vec::new(), now)
    }

    /// T056.2：建图并把用户原话里的约束放进总任务的第一条要求版本（子任务只继承不存）。
    pub fn create_graph_with_constraints(
        &self,
        graph: NewGraph,
        constraints: Vec<String>,
        now: i64,
    ) -> Result<Task, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let root = self.create_graph_in(&transaction, graph, constraints, &[], now)?;
        transaction.commit()?;
        self.task_changed(&root.id);
        Ok(root)
    }

    /// T053：按提议的 call id 幂等建图：同一个 call id 再来返回同一张图，不建第二张。
    pub fn create_graph_once(
        &self,
        graph: NewGraph,
        call_id: &str,
        now: i64,
    ) -> Result<(Task, bool), TaskError> {
        self.create_graph_once_with_constraints(graph, Vec::new(), call_id, now)
    }

    /// T056.2：按 call id 幂等建图，并给总任务第一条要求版本带上约束。
    pub fn create_graph_once_with_constraints(
        &self,
        graph: NewGraph,
        constraints: Vec<String>,
        call_id: &str,
        now: i64,
    ) -> Result<(Task, bool), TaskError> {
        self.create_graph_once_with_roles(graph, constraints, &[], call_id, now)
    }

    /// 按 call id 幂等建图，并给每个子任务冻结它派的角色（下标对齐 subtasks）。
    pub fn create_graph_once_with_roles(
        &self,
        graph: NewGraph,
        constraints: Vec<String>,
        roles: &[Option<TaskRole>],
        call_id: &str,
        now: i64,
    ) -> Result<(Task, bool), TaskError> {
        if call_id.trim().is_empty() {
            return Err(TaskError::EmptyAcceptKey);
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = format!("graph-propose:{call_id}");
        let existing: Option<String> = transaction
            .query_row("SELECT value FROM kv WHERE key = ?1", params![key], |row| {
                row.get(0)
            })
            .optional()?;
        if let Some(id) = existing {
            let root = load_task_required(&transaction, &TaskId::from(id))?;
            transaction.commit()?;
            return Ok((root, false));
        }
        let root = self.create_graph_in(&transaction, graph, constraints, roles, now)?;
        transaction.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2)",
            params![key, root.id.as_str()],
        )?;
        transaction.commit()?;
        self.task_changed(&root.id);
        Ok((root, true))
    }

    /// 在一个已有事务里落一张图（校验 + 总任务 + 子任务 + needs）。
    fn create_graph_in(
        &self,
        transaction: &Connection,
        graph: NewGraph,
        constraints: Vec<String>,
        roles: &[Option<TaskRole>],
        now: i64,
    ) -> Result<Task, TaskError> {
        graph.root.validate()?;
        for subtask in &graph.subtasks {
            subtask.task.validate()?;
        }
        let frozen = graph
            .subtasks
            .iter()
            .map(|subtask| subtask.policy.freeze(&subtask.task.cwd))
            .collect::<Result<Vec<_>, _>>()?;
        validate_graph(&graph.subtasks, &frozen)?;
        let root = task_row(
            transaction,
            None,
            graph.root,
            &FrozenPolicy {
                write_scope: None,
                bash: false,
                worktree: false,
            },
            now,
            None,
            Vec::new(),
            Some(Arrangement {
                version: 1,
                confirmed: None,
                cancelled: None,
            }),
            None,
            None,
            constraints,
        )?;
        insert_task_row(transaction, &root)?;
        let ids = (0..graph.subtasks.len())
            .map(|_| generate_id(transaction).map(TaskId::from))
            .collect::<Result<Vec<_>, _>>()?;
        for (index, subtask) in graph.subtasks.iter().enumerate() {
            let needs = subtask
                .after
                .iter()
                .map(|after| Need {
                    from: ids[*after].clone(),
                    handoff: None,
                })
                .collect();
            let task = task_row(
                transaction,
                Some(ids[index].clone()),
                subtask.task.clone(),
                &frozen[index],
                now,
                Some(root.id.clone()),
                needs,
                None,
                if subtask.milestone {
                    if subtask.program_gate.is_empty() {
                        Some(MilestoneGate::default())
                    } else {
                        Some(MilestoneGate {
                            commands: subtask.program_gate.clone(),
                            commands_version: 1,
                            checks: None,
                        })
                    }
                } else {
                    None
                },
                roles.get(index).cloned().flatten(),
                Vec::new(),
            )?;
            insert_task_row(transaction, &task)?;
        }
        Ok(root)
    }

    /// 确认前把图里建议的检查里程碑整项删掉（D184：用户删掉建议就不放）。
    ///
    /// 只删门子任务的行；图校验保证没有别的子任务 after 指向门，不用改依赖。
    /// 图已确认/已取消时拒；返回删掉的门数（0 表示图里本来就没有门）。
    pub fn drop_graph_gates(&self, root: &TaskId) -> Result<usize, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let removed = drop_graph_gates_in(&transaction, root)?;
        transaction.commit()?;
        Ok(removed)
    }

    /// T053：取消一张任务图；同一个原因重复取消返回已有的取消记录。
    pub fn cancel_graph(
        &self,
        root: &TaskId,
        reason: CancellationReason,
        now: i64,
    ) -> Result<Cancellation, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, root)?;
        let Some(arrangement) = task.arrangement.clone() else {
            return Err(TaskError::NotGraphRoot);
        };
        if let Some(existing) = arrangement.cancelled {
            transaction.commit()?;
            return Ok(existing);
        }
        if arrangement.confirmed.is_some() {
            return Err(TaskError::GraphAlreadyConfirmed);
        }
        let cancellation = Cancellation { at: now, reason };
        task.arrangement = Some(Arrangement {
            version: arrangement.version,
            confirmed: None,
            cancelled: Some(cancellation.clone()),
        });
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(cancellation)
    }

    /// T052：总任务的子任务（按落库顺序）。
    pub fn children(&self, parent: &TaskId) -> Result<Vec<Task>, TaskError> {
        let conn = self.lock()?;
        children_in(&conn, parent)
    }

    /// T052：这个子任务的上游是不是都有了 ready 报告（阶段派生和 launch 入口共用）。
    pub fn needs_ready(&self, task: &Task) -> Result<bool, TaskError> {
        let conn = self.lock()?;
        needs_ready_in(&conn, task)
    }

    /// T052：确认任务图：同一个事务里记确认，并把没有 needs 的子任务放进 launch 队列。
    pub fn confirm_graph(&self, root: &TaskId, now: i64) -> Result<usize, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let launched = self.confirm_graph_in(&transaction, root, now)?;
        transaction.commit()?;
        Ok(launched)
    }

    /// 用户选了「不要检查里程碑」：同一个事务里删掉建议门再确认图。
    ///
    /// 删门与确认必须同事务（D184）：分两个事务时，两步之间崩溃或并发确认会留下
    /// 「门已删、图未确认」或「图已确认、门还在」。返回（删掉的门数，先开跑的子任务数）。
    pub fn confirm_graph_without_gates(
        &self,
        root: &TaskId,
        now: i64,
    ) -> Result<(usize, usize), TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let dropped = drop_graph_gates_in(&transaction, root)?;
        let launched = self.confirm_graph_in(&transaction, root, now)?;
        transaction.commit()?;
        Ok((dropped, launched))
    }

    /// 已有事务里的确认：记确认并把没有 needs 的子任务排进 launch。
    fn confirm_graph_in(
        &self,
        connection: &Connection,
        root: &TaskId,
        now: i64,
    ) -> Result<usize, TaskError> {
        let mut root_task = load_task_required(connection, root)?;
        let Some(arrangement) = root_task.arrangement.clone() else {
            return Err(TaskError::NotGraphRoot);
        };
        if arrangement.confirmed.is_some() {
            return Err(TaskError::GraphAlreadyConfirmed);
        }
        if arrangement.cancelled.is_some() {
            return Err(TaskError::GraphCancelled);
        }
        root_task.arrangement = Some(Arrangement {
            version: arrangement.version,
            confirmed: Some(Confirmation {
                version: arrangement.version,
                at: now,
            }),
            cancelled: None,
        });
        save_task(Some(self), connection, &root_task)?;
        let mut launched = 0_usize;
        for child in children_in(connection, root)? {
            if child.needs.is_empty() {
                self.enqueue_effect_in(
                    connection,
                    &EffectPayload::Launch {
                        task_id: child.id.clone(),
                    },
                    now,
                )?;
                launched += 1;
            }
        }
        Ok(launched)
    }

    /// T052：这个子任务的 ready 报告落库后，放出上游全有 ready 结果的下游。
    ///
    /// 只处理同一个总任务下的兄弟；交接（报告 id、要求版本、摘要）写进下游的 needs，
    /// launch 效果在同一个事务里排（恰好一次由效果表的键保证）。
    fn release_downstream_in(
        &self,
        connection: &Connection,
        task: &Task,
        now: i64,
    ) -> Result<Vec<String>, TaskError> {
        let Some(parent) = &task.parent else {
            return Ok(Vec::new());
        };
        let mut released = Vec::new();
        for mut child in children_in(connection, parent)? {
            if !child.needs.iter().any(|need| need.from == task.id) {
                continue;
            }
            let mut handoffs = Vec::with_capacity(child.needs.len());
            let mut ready = true;
            for need in &child.needs {
                let upstream = load_task_required(connection, &need.from)?;
                let Some(report) = upstream.latest_report() else {
                    ready = false;
                    break;
                };
                if report.state != ReportState::Ready {
                    ready = false;
                    break;
                }
                handoffs.push(Handoff {
                    report_id: report.id.clone(),
                    requirement_version: report.version,
                    summary: report.summary.clone(),
                });
            }
            if !ready {
                continue;
            }
            // 首次交接才放出下游：上游第二次 ready 只刷新交接（下游以后的 Attempt 按最新结果走），
            // 不重新放 launch、也不再重复说「已自动开跑」。
            let first_release = child.needs.iter().any(|need| need.handoff.is_none());
            for (need, handoff) in child.needs.iter_mut().zip(handoffs) {
                need.handoff = Some(handoff);
            }
            save_task(Some(self), connection, &child)?;
            if first_release {
                self.enqueue_effect_in(
                    connection,
                    &EffectPayload::Launch {
                        task_id: child.id.clone(),
                    },
                    now,
                )?;
                released.push(child.title.clone());
            }
        }
        Ok(released)
    }

    /// T053：上游任务当前可放行的报告（没门=最新 ready；有门=最新判通过的候选；还没判通过=None）。
    pub fn releasable_report(&self, id: &TaskId) -> Result<Option<Report>, TaskError> {
        let conn = self.lock()?;
        let task = load_task_required(&conn, id)?;
        releasable_report_in(&conn, &task)
    }

    /// T053：这个任务最近 ready 报告是否要按上游新结果重评（D95 事实派生）。
    pub fn needs_reevaluation(&self, id: &TaskId) -> Result<bool, TaskError> {
        let conn = self.lock()?;
        let task = load_task_required(&conn, id)?;
        needs_reevaluation_in(&conn, &task)
    }

    /// T053：按当前可放行报告生成这次 Attempt 的交接（上游还没可放行报告时跳过那一项）。
    pub fn current_handoffs(&self, task: &Task) -> Result<Vec<Handoff>, TaskError> {
        let conn = self.lock()?;
        let mut handoffs = Vec::with_capacity(task.needs.len());
        for need in &task.needs {
            let upstream = load_task_required(&conn, &need.from)?;
            if let Some(report) = releasable_report_in(&conn, &upstream)? {
                handoffs.push(Handoff {
                    report_id: report.id.clone(),
                    requirement_version: report.version,
                    summary: report.summary.clone(),
                });
            }
        }
        Ok(handoffs)
    }

    /// T053：这个任务被哪个门把关（Kind 的 task_continue 认原因用）。
    pub fn guarding_gate(&self, id: &TaskId) -> Result<Option<Task>, TaskError> {
        let conn = self.lock()?;
        let task = load_task_required(&conn, id)?;
        gate_for_guarded(&conn, &task)
    }

    /// T053：上游有了新可放行结果，已有结果的下游需重评时同事务排一条 relay 给 Kind（D95）。
    fn notify_upstream_changed_in(
        &self,
        connection: &Connection,
        upstream: &Task,
        report_id: &ReportId,
        now: i64,
    ) -> Result<(), TaskError> {
        let Some(parent) = &upstream.parent else {
            return Ok(());
        };
        for downstream in children_in(connection, parent)? {
            if downstream.id == upstream.id || downstream.is_gate() {
                continue;
            }
            if !downstream.needs.iter().any(|need| need.from == upstream.id) {
                continue;
            }
            if downstream.latest_attempt().is_none()
                || downstream.latest_report().map(|report| report.state) != Some(ReportState::Ready)
            {
                continue;
            }
            if !needs_reevaluation_in(connection, &downstream)? {
                continue;
            }
            self.enqueue_effect_in(
                connection,
                &EffectPayload::UpstreamChanged {
                    upstream_task: upstream.id.clone(),
                    downstream_task: downstream.id.clone(),
                    upstream_report: report_id.clone(),
                },
                now,
            )?;
        }
        Ok(())
    }

    /// T053：ready 报告落库后放出下一站，返回 relay 给 Kind 的「已自动开跑」标题。
    fn release_ready_in(
        &self,
        connection: &Connection,
        task: &Task,
        report_id: &ReportId,
        now: i64,
    ) -> Result<Vec<String>, TaskError> {
        if task.is_gate() {
            self.after_gate_report_in(connection, task, now)?;
            return Ok(Vec::new());
        }
        if let Some(mut gate) = gate_for_guarded(connection, task)? {
            let report = task
                .reports
                .iter()
                .find(|report| &report.id == report_id)
                .ok_or(TaskError::GateReportChanged)?;
            let handoff = Handoff {
                report_id: report.id.clone(),
                requirement_version: report.version,
                summary: report.summary.clone(),
            };
            gate.needs[0].handoff = Some(handoff);
            save_task(Some(self), connection, &gate)?;
            // 门正在跑：只记下这份交接，等门这次 Attempt 结束后再放一次。
            let running = gate
                .latest_attempt()
                .is_some_and(|attempt| attempt.ended_at.is_none());
            if !running {
                self.enqueue_effect_in(
                    connection,
                    &EffectPayload::Launch {
                        task_id: gate.id.clone(),
                    },
                    now,
                )?;
                return Ok(vec![gate.title.clone()]);
            }
            return Ok(Vec::new());
        }
        self.release_downstream_in(connection, task, now)
    }

    /// T053：门报回一份 ready 报告后，被把关任务已经有更新的 ready 候选时再放一轮门。
    fn after_gate_report_in(
        &self,
        connection: &Connection,
        gate: &Task,
        now: i64,
    ) -> Result<(), TaskError> {
        let Some(need) = gate.needs.first() else {
            return Ok(());
        };
        let guarded = load_task_required(connection, &need.from)?;
        let Some(latest_ready) = guarded
            .latest_report()
            .filter(|report| report.state == ReportState::Ready)
        else {
            return Ok(());
        };
        let last_candidate = gate
            .latest_attempt()
            .and_then(|attempt| attempt.handoffs.first())
            .map(|handoff| handoff.report_id.clone());
        if last_candidate.as_ref() == Some(&latest_ready.id) {
            return Ok(());
        }
        let mut gate_task = load_task_required(connection, &gate.id)?;
        gate_task.needs[0].handoff = Some(Handoff {
            report_id: latest_ready.id.clone(),
            requirement_version: latest_ready.version,
            summary: latest_ready.summary.clone(),
        });
        save_task(Some(self), connection, &gate_task)?;
        self.enqueue_effect_in(
            connection,
            &EffectPayload::Launch {
                task_id: gate.id.clone(),
            },
            now,
        )?;
        Ok(())
    }

    /// T053：用户在门结果卡上判定。
    ///
    /// 同一个事务：核对门的最近报告和它那次 Attempt 的候选、去重、记判定、排 relay；
    /// 通过时放下被把关任务的其他下游（交接判通过的那份）。
    pub fn judge_gate(
        &self,
        gate_id: &TaskId,
        gate_report: &ReportId,
        conclusion: GateConclusion,
        note: Option<String>,
        now: i64,
    ) -> Result<GateJudgeOutcome, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut gate = load_task_required(&transaction, gate_id)?;
        ensure_not_cancelled(&transaction, &gate)?;
        if !gate.is_gate() {
            return Err(TaskError::NotMilestoneGate);
        }
        if gate.is_program_gate() {
            return Err(TaskError::ProgramGateCannotBeJudgedByUser);
        }
        // 任务包错误（Package）不是 ThinAgent 交出的候选：找「最近一份报告」时要跳过它，
        // 但卡钉的必须是最近一份真实（非 Package）门报告。钉 Package 报告就回「已经变了」、
        // 不记判定——不能悄悄换成别的报告再记（D118：卡上是哪一版，判的就是哪一版）。
        let requested_report = gate
            .reports
            .iter()
            .find(|report| &report.id == gate_report)
            .cloned()
            .ok_or(TaskError::GateReportChanged)?;
        let latest_gate_report = gate
            .reports
            .iter()
            .rev()
            .find(|report| report.origin != ReportOrigin::Package)
            .cloned()
            .ok_or(TaskError::GateReportChanged)?;
        if requested_report.origin == ReportOrigin::Package || gate_report != &latest_gate_report.id
        {
            return Err(TaskError::GateReportChanged);
        }
        if let Some(existing) = gate.verdict_for_gate_report(gate_report).cloned() {
            transaction.commit()?;
            return Ok(GateJudgeOutcome {
                verdict: existing,
                duplicate: true,
                released: Vec::new(),
            });
        }
        let need = gate.needs.first().ok_or(TaskError::GateReportChanged)?;
        let guarded_id = need.from.clone();
        let guarded = load_task_required(&transaction, &guarded_id)?;
        let candidate_report = guarded
            .latest_report()
            .filter(|report| report.state == ReportState::Ready)
            .ok_or(TaskError::GateReportChanged)?;
        // 用这份报告所属的 Attempt，而不是 latest（后面可能是没打开的 package 失败 Attempt）。
        let attempt = gate
            .runs
            .iter()
            .flat_map(|run| &run.attempts)
            .find(|attempt| attempt.id == latest_gate_report.attempt_id)
            .cloned()
            .ok_or(TaskError::GateReportChanged)?;
        // 重启恢复的 Attempt 可能没复制 handoffs；门开始时记录在 needs 里的 upstream
        // handoff 是同一个候选，不能因此让用户已有的判定卡失效。
        let candidate_handoff = attempt
            .handoffs
            .first()
            .cloned()
            .or_else(|| need.handoff.clone())
            .ok_or(TaskError::GateReportChanged)?;
        if candidate_handoff.report_id != candidate_report.id {
            return Err(TaskError::GateReportChanged);
        }
        // 用户原话原样存；空白当没有。
        let note = note.filter(|note| !note.trim().is_empty());
        let verdict = GateVerdict {
            gate_report: gate_report.clone(),
            candidate: GateCandidate {
                report_id: candidate_handoff.report_id.clone(),
                requirement_version: candidate_handoff.requirement_version,
            },
            conclusion,
            note,
            judged_by: VerdictSource::User,
            commands_version: 0,
            at: now,
        };
        let released =
            self.apply_gate_verdict_in(&transaction, &mut gate, &verdict, &candidate_handoff, now)?;
        transaction.commit()?;
        Ok(GateJudgeOutcome {
            verdict,
            duplicate: false,
            released,
        })
    }

    /// T057：用户判和程序判共用的唯一判定事务（T053 的放行/relay 行为不变）。
    fn apply_gate_verdict_in(
        &self,
        transaction: &Connection,
        gate: &mut Task,
        verdict: &GateVerdict,
        candidate_handoff: &Handoff,
        now: i64,
    ) -> Result<Vec<String>, TaskError> {
        gate.verdicts.push(verdict.clone());
        save_task(Some(self), transaction, gate)?;
        let need = gate.needs.first().ok_or(TaskError::GateReportChanged)?;
        let guarded_id = need.from.clone();
        let guarded = load_task_required(transaction, &guarded_id)?;
        let mut released = Vec::new();
        if verdict.conclusion == GateConclusion::Pass {
            let Some(parent) = gate.parent.clone() else {
                return Err(TaskError::GateReportChanged);
            };
            for mut child in children_in(transaction, &parent)? {
                if child.is_gate() || !child.needs.iter().any(|need| need.from == guarded_id) {
                    continue;
                }
                for need in &mut child.needs {
                    if need.from == guarded_id {
                        need.handoff = Some(candidate_handoff.clone());
                    }
                }
                save_task(Some(self), transaction, &child)?;
                // 放过的再遇到新的通过候选不算首次放行（D95 需重评，T053.3 处理），不新开 launch。
                if child.latest_attempt().is_none() {
                    self.enqueue_effect_in(
                        transaction,
                        &EffectPayload::Launch {
                            task_id: child.id.clone(),
                        },
                        now,
                    )?;
                    released.push(child.title.clone());
                }
            }
        }
        if verdict.conclusion == GateConclusion::Pass {
            // T053：判通过让被把关任务有了新可放行结果，已有结果的下游要按新结果核对。
            self.notify_upstream_changed_in(
                transaction,
                &guarded,
                &verdict.candidate.report_id,
                now,
            )?;
        }
        self.enqueue_effect_in(
            transaction,
            &EffectPayload::GateVerdict {
                gate_task: gate.id.clone(),
                gate_report: verdict.gate_report.clone(),
            },
            now,
        )?;
        Ok(released)
    }

    /// T057：程序门一次检查的结果：报告 + checks、判定、结束 Attempt、放行/relay 同一事务。
    pub fn record_program_gate_result(
        &self,
        gate_id: &TaskId,
        attempt_id: AttemptId,
        summary: String,
        checks: Vec<crate::task::GateCheck>,
        conclusion: GateConclusion,
        now: i64,
    ) -> Result<crate::task::ProgramGateOutcome, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut gate = load_task_required(&transaction, gate_id)?;
        ensure_not_cancelled(&transaction, &gate)?;
        if !gate.is_gate() {
            return Err(TaskError::NotMilestoneGate);
        }
        if !gate.is_program_gate() {
            return Err(TaskError::NotProgramGate);
        }
        let attempt = gate
            .latest_attempt()
            .filter(|attempt| attempt.id == attempt_id)
            .cloned()
            .ok_or(TaskError::GateReportChanged)?;
        let candidate_handoff = attempt
            .handoffs
            .first()
            .cloned()
            .ok_or(TaskError::GateReportChanged)?;
        let need = gate.needs.first().ok_or(TaskError::GateReportChanged)?;
        let guarded = load_task_required(&transaction, &need.from)?;
        let candidate_report = guarded
            .latest_report()
            .filter(|report| report.state == ReportState::Ready)
            .ok_or(TaskError::GateReportChanged)?;
        let candidate_changed = candidate_handoff.report_id != candidate_report.id;
        let report_id = ReportId::from(generate_id(&transaction)?);
        gate.reports.push(Report {
            id: report_id.clone(),
            attempt_id,
            state: ReportState::Ready,
            origin: ReportOrigin::Program,
            summary,
            question: None,
            at: now,
            version: gate.requirement_version(),
            checks,
            changed_count: None,
            outside: Vec::new(),
            leftover_processes: Vec::new(),
        });
        if let Some(attempt) = gate
            .runs
            .iter_mut()
            .flat_map(|run| run.attempts.iter_mut())
            .find(|attempt| attempt.id == attempt_id)
            && attempt.ended_at.is_none()
        {
            attempt.ended_at = Some(now);
            attempt.end = Some(AttemptEnd::Reported);
        }
        save_task(Some(self), &transaction, &gate)?;
        // T057 F1：门在跑时候选变了。照常收下这份报告和 checks，Attempt 记 Reported；
        // 不写判定、不放行、不 relay，交给 after_gate_report_in 对最新候选再排一次。
        if candidate_changed {
            self.after_gate_report_in(&transaction, &gate, now)?;
            transaction.commit()?;
            return Ok(crate::task::ProgramGateOutcome {
                report_id,
                verdict: None,
                released: Vec::new(),
            });
        }
        let verdict = GateVerdict {
            gate_report: report_id.clone(),
            candidate: GateCandidate {
                report_id: candidate_handoff.report_id.clone(),
                requirement_version: candidate_handoff.requirement_version,
            },
            conclusion,
            note: None,
            judged_by: VerdictSource::Program,
            commands_version: gate.commands_version(),
            at: now,
        };
        let released =
            self.apply_gate_verdict_in(&transaction, &mut gate, &verdict, &candidate_handoff, now)?;
        self.enqueue_effect_in(
            &transaction,
            &EffectPayload::Relay {
                task_id: gate_id.clone(),
                report_id: report_id.clone(),
                released: released.clone(),
            },
            now,
        )?;
        transaction.commit()?;
        Ok(crate::task::ProgramGateOutcome {
            report_id,
            verdict: Some(verdict),
            released,
        })
    }

    /// T057：整张列表换程序门命令，版本 +1；门在跑时拒（调用方先停）。
    pub fn update_gate_commands(
        &self,
        gate_id: &TaskId,
        commands: Vec<crate::task::GateCommand>,
        now: i64,
    ) -> Result<Task, TaskError> {
        let mut commands = commands;
        if commands.is_empty() {
            return Err(TaskError::EmptyGateCommand);
        }
        for command in &mut commands {
            command.command = command.command.trim().to_owned();
        }
        crate::task::validate_gate_commands(&commands)?;
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut gate = load_task_required(&transaction, gate_id)?;
        ensure_not_cancelled(&transaction, &gate)?;
        if !gate.is_gate() {
            return Err(TaskError::NotMilestoneGate);
        }
        if !gate.is_program_gate() {
            return Err(TaskError::NotProgramGate);
        }
        if gate
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_none())
        {
            return Err(TaskError::GateWhileRunning);
        }
        let Some(data) = gate.gate.clone() else {
            return Err(TaskError::NotProgramGate);
        };
        if data.commands == commands {
            return Err(TaskError::GateCommandsUnchanged);
        }
        gate.gate = Some(crate::task::MilestoneGate {
            commands,
            commands_version: data.commands_version.saturating_add(1),
            checks: data.checks,
        });
        save_task(Some(self), &transaction, &gate)?;
        transaction.commit()?;
        let _ = now;
        Ok(gate)
    }

    /// 写/改里程碑的检查。第一版由写检查 Attempt 写；改检查记理由、版本加一，旧版留着。
    ///
    /// 检查绑被把关任务当前的要求版本；要求版本对不上要重写一版而不是硬改。
    /// 核验 Attempt（带候选 handoff）开始后不能再改检查；写检查 Attempt 开着时也不许再写。
    pub fn write_gate_checks(
        &self,
        gate_id: &TaskId,
        requirement_version: u32,
        items: Vec<GateCheckItem>,
        reason: &str,
        now: i64,
    ) -> Result<Task, TaskError> {
        self.write_gate_checks_in(
            gate_id,
            requirement_version,
            items,
            reason,
            GateCheckWriter::Attempt,
            now,
        )
    }

    /// Kind 按用户要求改一版检查：记理由、版本加一、旧版留着。
    ///
    /// 不走写检查 Attempt（用户已经说了要改哪），但核验 Attempt 在跑时同样拒，理由必填。
    pub fn rewrite_gate_checks(
        &self,
        gate_id: &TaskId,
        requirement_version: u32,
        items: Vec<GateCheckItem>,
        reason: &str,
        now: i64,
    ) -> Result<Task, TaskError> {
        self.write_gate_checks_in(
            gate_id,
            requirement_version,
            items,
            reason,
            GateCheckWriter::Kind,
            now,
        )
    }

    fn write_gate_checks_in(
        &self,
        gate_id: &TaskId,
        requirement_version: u32,
        items: Vec<GateCheckItem>,
        reason: &str,
        writer: GateCheckWriter,
        now: i64,
    ) -> Result<Task, TaskError> {
        let mut items = items;
        for item in &mut items {
            item.text = item.text.trim().to_owned();
            if let Some(command) = item.command.as_mut() {
                *command = command.trim().to_owned();
            }
        }
        crate::task::validate_gate_check_items(&items)?;
        let reason = reason.trim();
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut gate = load_task_required(&transaction, gate_id)?;
        if !gate.is_gate() {
            return Err(TaskError::NotMilestoneGate);
        }
        if gate.is_program_gate() {
            return Err(TaskError::ProgramGateHasNoChecks);
        }
        match writer {
            // 写检查 Attempt：只有开着的那个能写；核验 Attempt（带候选 handoff）开始后、
            // 或写检查 Attempt 已经结束，检查就冻住了。
            GateCheckWriter::Attempt => {
                if let Some(latest) = gate.latest_attempt() {
                    let write_check_open = latest.trigger == AttemptTrigger::GateCheckWrite
                        && latest.ended_at.is_none();
                    if !write_check_open {
                        if latest
                            .handoffs
                            .first()
                            .is_some_and(|handoff| !handoff.report_id.as_str().is_empty())
                        {
                            return Err(TaskError::GateChecksInVerification);
                        }
                        return Err(TaskError::GateChecksFrozen);
                    }
                }
            }
            // Kind 直接改版：必须先有一版冻住的检查；门在跑就先停或用 gate_check_again 那类路径。
            GateCheckWriter::Kind => {
                if gate
                    .gate
                    .as_ref()
                    .and_then(|data| data.checks.as_ref())
                    .is_none()
                {
                    return Err(TaskError::GateChecksMissing);
                }
                if gate
                    .latest_attempt()
                    .is_some_and(|attempt| attempt.ended_at.is_none())
                {
                    return Err(TaskError::GateWhileRunning);
                }
            }
        }
        let need = gate
            .needs
            .first()
            .cloned()
            .ok_or(TaskError::NotMilestoneGate)?;
        let guarded = load_task_required(&transaction, &need.from)?;
        let current_requirement = guarded.requirement_version();
        if requirement_version != current_requirement {
            return Err(TaskError::GateChecksRequirementStale {
                wrote: requirement_version,
                current: current_requirement,
            });
        }
        let existing = gate.gate.as_ref().and_then(|data| data.checks.clone());
        let version = match &existing {
            None => GateCheckVersion {
                version: 1,
                requirement_version,
                items,
                reason: String::new(),
                at: now,
            },
            Some(checks) => {
                if reason.is_empty() {
                    return Err(TaskError::EmptyGateCheckReason);
                }
                GateCheckVersion {
                    version: checks.version.saturating_add(1),
                    requirement_version,
                    items,
                    reason: reason.to_owned(),
                    at: now,
                }
            }
        };
        let mut versions = existing.map(|checks| checks.versions).unwrap_or_default();
        versions.push(version.clone());
        let checks = GateChecks {
            version: version.version,
            requirement_version,
            frozen_at: now,
            versions,
        };
        let Some(data) = gate.gate.as_mut() else {
            return Err(TaskError::NotMilestoneGate);
        };
        data.checks = Some(checks);
        save_task(Some(self), &transaction, &gate)?;
        transaction.commit()?;
        Ok(gate)
    }

    /// 从任务和效果表派生阶段。
    pub fn stage(&self, id: &TaskId) -> Result<Stage, TaskError> {
        let conn = self.lock()?;
        let task = load_task_required(&conn, id)?;
        stage_with_graph(&conn, &task)
    }

    /// T077：取消一项。取消记录和立即停效果在同一个事务里；不改事件日志，不等资源收束。
    pub fn cancel(
        &self,
        id: &TaskId,
        source: CancellationSource,
        from: Option<TaskId>,
        now: i64,
    ) -> Result<TaskCancellation, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        if let Some(existing) = &task.cancelled {
            transaction.commit()?;
            return Ok(existing.clone());
        }
        if stage_with_graph(&transaction, &task)? == Stage::Closed {
            return Err(TaskError::AlreadyClosed);
        }
        let cancelled = self.mark_cancelled(&transaction, &mut task, source, from, now, None)?;
        transaction.commit()?;
        Ok(cancelled)
    }

    /// T077.5：取消范围（目标 + 未关闭下游 + 把关这些任务的门）只算一次；
    /// 预览和执行共用，每条带 from，执行时原样写进取消记录。
    fn cancellation_scope(
        connection: &Connection,
        id: &TaskId,
        root_from: Option<TaskId>,
    ) -> Result<Vec<(Task, Option<TaskId>)>, TaskError> {
        let all = load_all_tasks(connection)?;
        let by_id: HashMap<&str, &Task> = all.iter().map(|task| (task.id.as_str(), task)).collect();
        let target = by_id
            .get(id.as_str())
            .ok_or_else(|| TaskError::TaskNotFound(id.to_string()))?;
        if target.cancelled.is_none() && stage_with_graph(connection, target)? == Stage::Closed {
            return Err(TaskError::AlreadyClosed);
        }
        let mut order: Vec<(TaskId, Option<TaskId>)> = vec![(id.clone(), root_from)];
        let mut seen: HashSet<String> = HashSet::from([id.as_str().to_owned()]);
        let mut index = 0;
        while index < order.len() {
            let (current, _) = order[index].clone();
            index += 1;
            for candidate in &all {
                if candidate.cancelled.is_some() || seen.contains(candidate.id.as_str()) {
                    continue;
                }
                let needs_current = candidate
                    .needs
                    .iter()
                    .any(|need| need.from.as_str() == current.as_str())
                    || candidate.is_gate()
                        && candidate
                            .needs
                            .first()
                            .is_some_and(|need| need.from.as_str() == current.as_str());
                if !needs_current {
                    continue;
                }
                if stage_with_graph(connection, candidate).ok() == Some(Stage::Closed) {
                    continue;
                }
                seen.insert(candidate.id.as_str().to_owned());
                order.push((candidate.id.clone(), Some(current.clone())));
            }
        }
        Ok(order
            .into_iter()
            .filter_map(|(task_id, from)| {
                by_id
                    .get(task_id.as_str())
                    .map(|task| ((*task).clone(), from))
            })
            .collect())
    }

    /// T077.5：只读预览取消范围（目标 + 未关闭下游 + 把关这些任务的门），不写库。
    pub fn cancel_scope(&self, id: &TaskId) -> Result<Vec<Task>, TaskError> {
        let conn = self.lock()?;
        Ok(Self::cancellation_scope(&conn, id, None)?
            .into_iter()
            .map(|(task, _)| task)
            .collect())
    }

    /// 取消总任务图时的完整范围：目标、未关闭后代、依赖下游和把关这些任务的门。
    /// 已交付关闭的成员保留；范围按加载顺序稳定，供确认预览和执行重核共用。
    pub fn cancel_scope_preview(&self, ids: &[TaskId]) -> Result<Vec<Task>, TaskError> {
        let conn = self.lock()?;
        Ok(Self::cancellation_scope_with_descendants(&conn, ids, None)?
            .into_iter()
            .map(|(task, _)| task)
            .collect())
    }

    fn cancellation_scope_with_descendants(
        connection: &Connection,
        ids: &[TaskId],
        root_from: Option<TaskId>,
    ) -> Result<Vec<(Task, Option<TaskId>)>, TaskError> {
        let all = load_all_tasks(connection)?;
        let by_id: HashMap<&str, &Task> = all.iter().map(|task| (task.id.as_str(), task)).collect();
        let mut targets = Vec::new();
        for id in ids {
            let target = by_id
                .get(id.as_str())
                .ok_or_else(|| TaskError::TaskNotFound(id.to_string()))?;
            if target.cancelled.is_none() && stage_with_graph(connection, target)? == Stage::Closed
            {
                return Err(TaskError::AlreadyClosed);
            }
            targets.push(*target);
        }
        // 后代按真正的 parent 链收，穿过已关闭的中间成员找后面还没关的。
        let mut descendant_ids: HashSet<String> = targets
            .iter()
            .map(|task| task.id.as_str().to_owned())
            .collect();
        loop {
            let mut changed = false;
            for candidate in &all {
                let Some(parent) = &candidate.parent else {
                    continue;
                };
                if descendant_ids.contains(parent.as_str())
                    && descendant_ids.insert(candidate.id.as_str().to_owned())
                {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut included: Vec<(TaskId, Option<TaskId>)> = Vec::new();
        let mut included_ids: HashSet<String> = HashSet::new();
        let mut push = |task: &Task, from: Option<TaskId>| {
            if task.cancelled.is_some() || !included_ids.insert(task.id.as_str().to_owned()) {
                return;
            }
            included.push((task.id.clone(), from));
        };
        for target in &targets {
            push(target, root_from.clone());
        }
        for candidate in &all {
            if descendant_ids.contains(candidate.id.as_str())
                && stage_with_graph(connection, candidate).ok() != Some(Stage::Closed)
            {
                let from = candidate
                    .parent
                    .as_ref()
                    .map(|parent| TaskId::from(parent.as_str()));
                push(candidate, from);
            }
        }
        // 依赖下游和门：从已进范围的每个任务沿原 needs 关系继续走；已关闭的不穿过。
        let mut index = 0;
        while index < included.len() {
            let current = included[index].0.clone();
            index += 1;
            for candidate in &all {
                if candidate.cancelled.is_some()
                    || included_ids.contains(candidate.id.as_str())
                    || stage_with_graph(connection, candidate).ok() == Some(Stage::Closed)
                {
                    continue;
                }
                let needs_current = candidate
                    .needs
                    .iter()
                    .any(|need| need.from.as_str() == current.as_str())
                    || candidate.is_gate()
                        && candidate
                            .needs
                            .first()
                            .is_some_and(|need| need.from.as_str() == current.as_str());
                if !needs_current {
                    continue;
                }
                included_ids.insert(candidate.id.as_str().to_owned());
                included.push((candidate.id.clone(), Some(current.clone())));
            }
        }
        Ok(included
            .into_iter()
            .filter_map(|(task_id, from)| {
                by_id
                    .get(task_id.as_str())
                    .map(|task| ((*task).clone(), from))
            })
            .collect())
    }

    /// T077.4：沿 needs 递归取消还没关闭的下游，顺手取消把关这些任务的里程碑/程序门。
    /// 目标、下游、门各排一条 cancel 效果；总任务不单独记，阶段仍由子任务派生。
    pub fn cancel_with_downstream(
        &self,
        id: &TaskId,
        source: CancellationSource,
        from: Option<TaskId>,
        now: i64,
    ) -> Result<Vec<(TaskId, TaskCancellation)>, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let scope = Self::cancellation_scope(&transaction, id, from)?;
        let mut cancellations = Vec::new();
        for (mut task, from) in scope {
            if task.cancelled.is_some() {
                continue;
            }
            if task.id != *id && stage_with_graph(&transaction, &task).ok() == Some(Stage::Closed) {
                continue;
            }
            let cancellation =
                self.mark_cancelled(&transaction, &mut task, source, from, now, None)?;
            cancellations.push((task.id.clone(), cancellation));
        }
        transaction.commit()?;
        Ok(cancellations)
    }

    /// 用户确认过范围后执行取消：预览和执行共用同一套范围规则，事务内按实际身份集合
    /// 重核；范围变了整笔拒绝、一条都不写。目标任务的取消记录带上这次确认的范围。
    pub fn cancel_with_scope(
        &self,
        targets: &[TaskId],
        confirmed_scope: &[TaskId],
        source: CancellationSource,
        from: Option<TaskId>,
        now: i64,
    ) -> Result<Vec<(TaskId, TaskCancellation)>, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let scope = Self::cancellation_scope_with_descendants(&transaction, targets, from.clone())?;
        let scope_ids: Vec<TaskId> = scope.iter().map(|(task, _)| task.id.clone()).collect();
        let mut actual: Vec<String> = scope_ids.iter().map(|id| id.as_str().to_owned()).collect();
        let mut expected: Vec<String> = confirmed_scope
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect();
        actual.sort();
        expected.sort();
        expected.dedup();
        if actual != expected {
            return Err(TaskError::CancelScopeChanged);
        }
        let mut cancellations = Vec::new();
        for (mut task, from) in scope {
            if task.cancelled.is_some() {
                continue;
            }
            let scope = targets.contains(&task.id).then(|| scope_ids.clone());
            let cancellation =
                self.mark_cancelled(&transaction, &mut task, source, from, now, scope)?;
            cancellations.push((task.id.clone(), cancellation));
        }
        transaction.commit()?;
        Ok(cancellations)
    }

    /// 取消 owner 写收束结果：只认这一次取消、原取消时间与原 Attempt。
    ///
    /// 已取消是终态；未确认只能在后来拿到正式证据时升级为已取消，不重复改写。
    /// 返回 false 表示不是这次取消/这个 Attempt，或没有必要改。
    pub fn settle_cancellation(
        &self,
        id: &TaskId,
        cancellation_at: i64,
        attempt_id: AttemptId,
        state: CancellationSettlementState,
        reason: Option<String>,
        now: i64,
    ) -> Result<bool, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        let Some(cancelled) = task.cancelled.as_mut() else {
            transaction.commit()?;
            return Ok(false);
        };
        if cancelled.at != cancellation_at {
            transaction.commit()?;
            return Ok(false);
        }
        let Some(settlement) = cancelled.settlement.as_ref() else {
            transaction.commit()?;
            return Ok(false);
        };
        if settlement.attempt_id != Some(attempt_id) {
            transaction.commit()?;
            return Ok(false);
        }
        match (settlement.state, state) {
            (CancellationSettlementState::Cancelled, _) => {
                transaction.commit()?;
                return Ok(false);
            }
            (CancellationSettlementState::Unconfirmed, CancellationSettlementState::Cancelled) => {}
            (CancellationSettlementState::Unconfirmed, _) => {
                transaction.commit()?;
                return Ok(false);
            }
            (CancellationSettlementState::Settling, CancellationSettlementState::Settling) => {
                transaction.commit()?;
                return Ok(false);
            }
            (CancellationSettlementState::Settling, _) => {}
        }
        cancelled.settlement = Some(CancellationSettlement {
            state,
            at: now,
            reason,
            attempt_id: Some(attempt_id),
        });
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(true)
    }

    fn mark_cancelled(
        &self,
        connection: &Connection,
        task: &mut Task,
        source: CancellationSource,
        from: Option<TaskId>,
        now: i64,
        scope: Option<Vec<TaskId>>,
    ) -> Result<TaskCancellation, TaskError> {
        // 只要这个任务有过 Attempt，就可能有报告后保留的受管后台：Attempt 的正式结束
        // 只能说明那一轮对话结束，不能证明后台命令和宿主已停。先记收束中并绑定原
        // Attempt，由取消 owner 按原宿主/原 job 的正式结果收束；从未开跑的才没有要停的执行。
        let attempt = task.latest_attempt().map(|attempt| attempt.id);
        let settlement = CancellationSettlement {
            state: match attempt {
                Some(_) => CancellationSettlementState::Settling,
                None => CancellationSettlementState::Cancelled,
            },
            at: now,
            reason: None,
            attempt_id: attempt,
        };
        let cancelled = TaskCancellation {
            at: now,
            source,
            from,
            scope,
            settlement: Some(settlement),
        };
        task.cancelled = Some(cancelled.clone());
        save_task(Some(self), connection, task)?;
        // 取消后不再起跑：把还没被领走的 launch 一起收掉，避免效果泵反复试一个已取消任务。
        connection.execute(
            "DELETE FROM effect WHERE kind = ?1 AND key = ?2",
            params![EffectKind::Launch.as_str(), task.id.as_str()],
        )?;
        connection.execute(
            "DELETE FROM effect WHERE kind = ?1 AND key LIKE ?2",
            params![
                EffectKind::UsageResume.as_str(),
                format!("usage-resume:{}:%", task.id)
            ],
        )?;
        self.enqueue_effect_in(
            connection,
            &EffectPayload::Cancel {
                task_id: task.id.clone(),
            },
            now,
        )?;
        Ok(cancelled)
    }

    /// 按受理幂等键建任务：同一个键再来返回同一个任务，不建第二行、不重排效果。
    /// 建任务和记下键在同一个事务里，崩在中间不会留下「任务建了但键没记」。
    pub fn create_task_once(
        &self,
        draft: NewTask,
        accept_key: &str,
        now: i64,
    ) -> Result<(Task, bool), TaskError> {
        self.create_task_once_with(draft, TaskPolicy::default(), accept_key, now)
    }

    /// 同 `create_task_once`，并冻结创建时的执行策略。
    pub fn create_task_once_with(
        &self,
        draft: NewTask,
        policy: TaskPolicy,
        accept_key: &str,
        now: i64,
    ) -> Result<(Task, bool), TaskError> {
        self.create_task_once_with_constraints(draft, policy, Vec::new(), accept_key, now)
    }

    /// T056.2：幂等建任务，并把用户原话里的约束放进第一条要求版本。
    pub fn create_task_once_with_constraints(
        &self,
        draft: NewTask,
        policy: TaskPolicy,
        constraints: Vec<String>,
        accept_key: &str,
        now: i64,
    ) -> Result<(Task, bool), TaskError> {
        self.create_task_once_with_role(draft, policy, constraints, None, accept_key, now)
    }

    /// 幂等建任务，并把派给的角色（正式 id@版本或试岗快照）冻结在任务行上。
    pub fn create_task_once_with_role(
        &self,
        draft: NewTask,
        policy: TaskPolicy,
        constraints: Vec<String>,
        role: Option<TaskRole>,
        accept_key: &str,
        now: i64,
    ) -> Result<(Task, bool), TaskError> {
        draft.validate()?;
        if accept_key.trim().is_empty() {
            return Err(TaskError::EmptyAcceptKey);
        }
        let frozen = policy.freeze(&draft.cwd)?;
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = format!("task-accept:{accept_key}");
        let existing: Option<String> = transaction
            .query_row("SELECT value FROM kv WHERE key = ?1", params![key], |row| {
                row.get(0)
            })
            .optional()?;
        if let Some(id) = existing {
            let task = load_task_required(&transaction, &TaskId::from(id))?;
            transaction.commit()?;
            return Ok((task, false));
        }
        let task = self.insert_task_in_with_constraints(
            &transaction,
            draft,
            &frozen,
            constraints,
            role,
            now,
        )?;
        transaction.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2)",
            params![key, task.id.as_str()],
        )?;
        transaction.commit()?;
        self.task_changed(&task.id);
        Ok((task, true))
    }

    /// 服务建约定到点的触发任务：幂等，但不排 launch、不开 Attempt、不写报告。
    pub fn create_trigger_task_once(
        &self,
        draft: NewTask,
        accept_key: &str,
        now: i64,
    ) -> Result<(Task, bool), TaskError> {
        draft.validate()?;
        if accept_key.trim().is_empty() {
            return Err(TaskError::EmptyAcceptKey);
        }
        let frozen = TaskPolicy::default().freeze(&draft.cwd)?;
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = format!("task-accept:{accept_key}");
        let existing: Option<String> = transaction
            .query_row("SELECT value FROM kv WHERE key = ?1", params![key], |row| {
                row.get(0)
            })
            .optional()?;
        if let Some(id) = existing {
            let task = load_task_required(&transaction, &TaskId::from(id))?;
            transaction.commit()?;
            return Ok((task, false));
        }
        let task = task_row(
            &transaction,
            None,
            draft,
            &frozen,
            now,
            None,
            Vec::new(),
            None,
            None,
            None,
            Vec::new(),
        )?;
        insert_task_row(&transaction, &task)?;
        transaction.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2)",
            params![key, task.id.as_str()],
        )?;
        transaction.commit()?;
        self.task_changed(&task.id);
        Ok((task, true))
    }

    fn insert_task_in_with_constraints(
        &self,
        connection: &Connection,
        draft: NewTask,
        policy: &FrozenPolicy,
        constraints: Vec<String>,
        role: Option<TaskRole>,
        now: i64,
    ) -> Result<Task, TaskError> {
        let task = task_row(
            connection,
            None,
            draft,
            policy,
            now,
            None,
            Vec::new(),
            None,
            None,
            role,
            constraints,
        )?;
        insert_task_row(connection, &task)?;
        self.enqueue_effect_in(
            connection,
            &EffectPayload::Launch {
                task_id: task.id.clone(),
            },
            now,
        )?;
        Ok(task)
    }

    /// 列出全部任务 id（启动扫描与诊断用；不按创建时间排序）。
    pub fn task_ids(&self) -> Result<Vec<TaskId>, TaskError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare("SELECT id FROM task")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(TaskId::from(row?));
        }
        Ok(ids)
    }

    /// 读一个任务。
    pub fn task(&self, id: &TaskId) -> Result<Option<Task>, TaskError> {
        let conn = self.lock()?;
        load_task(&conn, id)
    }

    /// 红线准入的同步读口：沿真实 `parent` 链找到无父根；链上任一行已暂停就明确拒绝。
    ///
    /// 父链读失败按现有 `TaskError` 原样返回，成环按数据错误拒绝，不兜底成「没有暂停」。
    pub fn red_line_admission_root(&self, id: &TaskId) -> Result<TaskId, TaskError> {
        let conn = self.lock()?;
        let task = load_task_required(&conn, id)?;
        red_line_admission_root_in(&conn, &task)
    }

    /// 给任务写来源（建触发任务/那一轮派出时调用）；旧任务没有 origin。
    pub fn set_origin(
        &self,
        id: &TaskId,
        origin: crate::task::AppointmentOrigin,
    ) -> Result<(), TaskError> {
        let connection = self.lock()?;
        let mut task = load_task_required(&connection, id)?;
        task.origin = Some(origin);
        save_task(Some(self), &connection, &task)
    }

    /// 改任务归属。单派任务只改自己；任务图里改任一任务都整张图一起改
    /// （总任务 + 全部子任务），返回实际改到的 id。
    pub fn set_project(
        &self,
        id: &TaskId,
        project_id: Option<&str>,
    ) -> Result<Vec<TaskId>, TaskError> {
        self.set_placement(id, project_id, None)
    }

    /// 建任务/图时一次写归属和目录来源；图里整张一起写。
    pub fn set_project_and_cwd_source(
        &self,
        id: &TaskId,
        project_id: Option<&str>,
        cwd_source: Option<&str>,
    ) -> Result<Vec<TaskId>, TaskError> {
        self.set_placement(id, project_id, Some(cwd_source))
    }

    fn set_placement(
        &self,
        id: &TaskId,
        project_id: Option<&str>,
        cwd_source: Option<Option<&str>>,
    ) -> Result<Vec<TaskId>, TaskError> {
        let connection = self.lock()?;
        let all = load_all_tasks(&connection)?;
        let target = all
            .iter()
            .find(|task| task.id == *id)
            .ok_or_else(|| TaskError::TaskNotFound(id.to_string()))?;
        let root_id = target.parent.clone().unwrap_or_else(|| target.id.clone());
        let root_is_graph = all
            .iter()
            .find(|task| task.id == root_id)
            .is_some_and(|task| task.arrangement.is_some());
        let mut changed = Vec::new();
        for task in &all {
            let in_scope = if root_is_graph {
                task.id == root_id || task.parent.as_ref() == Some(&root_id)
            } else {
                task.id == *id
            };
            if !in_scope {
                continue;
            }
            let mut task = task.clone();
            let next = project_id.map(str::to_owned);
            let next_source = cwd_source.map(|source| source.map(str::to_owned));
            if task.project_id == next
                && next_source
                    .as_ref()
                    .is_none_or(|source| *source == task.cwd_source)
            {
                continue;
            }
            task.project_id = next;
            if let Some(source) = next_source {
                task.cwd_source = source;
            }
            save_task(Some(self), &connection, &task)?;
            changed.push(task.id);
        }
        Ok(changed)
    }

    /// 给触发任务写那一轮结束的事实（幂等；已有就不改）。
    pub fn set_round_end(
        &self,
        id: &TaskId,
        round_end: crate::task::RoundEnd,
    ) -> Result<(), TaskError> {
        let connection = self.lock()?;
        let mut task = load_task_required(&connection, id)?;
        if task.round_end.is_none() {
            task.round_end = Some(round_end);
            save_task(Some(self), &connection, &task)?;
        }
        Ok(())
    }

    /// 记下这一份模型选择每项从哪来；已有来源不改（同一个受理 key 重试不换）。
    pub fn set_model_sources_if_absent(
        &self,
        id: &TaskId,
        sources: &crate::task::ModelSources,
    ) -> Result<(), TaskError> {
        let connection = self.lock()?;
        let mut task = load_task_required(&connection, id)?;
        if task.model_sources.is_none() {
            task.model_sources = Some(sources.clone());
            save_task(Some(self), &connection, &task)?;
        }
        Ok(())
    }

    /// T055：全表任务，按创建时间升序（同时间按 id）；看板和「现在」用。
    pub fn all_tasks(&self) -> Result<Vec<Task>, TaskError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare("SELECT value FROM task")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(serde_json::from_str::<Task>(&row?)?);
        }
        tasks.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.id.as_str().cmp(right.id.as_str()))
        });
        Ok(tasks)
    }

    /// T055：任务关闭的时间（unix 毫秒）；没关闭 / 总任务返回 None。
    ///
    /// 没门的任务取当前版本被接受那条 acceptance 的 at；门任务取它把关的任务的 closed_at。
    pub fn closed_at(&self, id: &TaskId) -> Result<Option<i64>, TaskError> {
        let conn = self.lock()?;
        closed_at_in(&conn, id)
    }

    /// 在库锁里读-改-写一个任务的线事实；Kind 改线、到线暂停、越线提醒、结束结算都走它。
    pub fn update_red_line(
        &self,
        id: &TaskId,
        change: impl FnOnce(&mut RedLineSettings),
    ) -> Result<Task, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        change(&mut task.red_line);
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(task)
    }

    /// 到线暂停请求：条件全部成立才把请求身份一起写进任务这一行。
    ///
    /// 条件：目标仍是无父任务（图根或无父单派）、未取消/关闭、有线（两条限额
    /// 至少一条）；调用方当初观察到的两条限额现在没变；这一行还没有暂停或正向
    /// 续接记录。变更只在 Immediate 事务里读-改-写，不覆盖已有暂停。返回 Some
    /// 只表示请求已保存，不表示任何资源已经结束；返回 None 表示没创建（条件
    /// 不成立或 request id 为空），这一支不写库也不发 task-changed。
    pub fn request_red_line_pause(
        &self,
        id: &TaskId,
        cause: &str,
        observed_cost_limit_cents: Option<i64>,
        observed_deadline_at: Option<i64>,
        request_id: &str,
        now: i64,
    ) -> Result<Option<RedLinePause>, TaskError> {
        let request_id = request_id.trim();
        if request_id.is_empty() {
            return Ok(None);
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        // 红线根是没有父任务的那一行：图根与无父单派都要能暂停；有父的图成员
        // 不单独写请求，沿用图根这一行。
        if task.parent.is_some()
            || stage_with_graph(&transaction, &task)? == Stage::Closed
            || !task.red_line.has_line()
            || task.red_line.cost_limit_cents != observed_cost_limit_cents
            || task.red_line.deadline_at != observed_deadline_at
            || task.red_line.paused.is_some()
            || task.red_line.resumed_at.is_some()
        {
            return Ok(None);
        }
        let pause = RedLinePause {
            cause: cause.to_owned(),
            at: now,
            request_id: Some(request_id.to_owned()),
            result: None,
        };
        task.red_line.paused = Some(pause.clone());
        save_task(None, &transaction, &task)?;
        transaction.commit()?;
        drop(conn);
        self.task_changed(id);
        Ok(Some(pause))
    }

    /// 给已保存的到线暂停写同一操作的正式收束结果。
    ///
    /// 条件：目标仍是无父红根、暂停仍是同一个非空 request id、这一行还没有结果。
    /// 变更只在 Immediate 事务里读-改-写；原行其他字段不变；晚到、重复或别的请求
    /// 不覆盖。返回 Some 只表示这次结果已保存；返回 None 表示条件不成立，这一支
    /// 不写库也不发 task-changed。旧 {cause,at} 行没有 request id，不补签结果。
    pub fn record_red_line_pause_result(
        &self,
        id: &TaskId,
        request_id: &str,
        result: RedLinePauseResult,
    ) -> Result<Option<RedLinePause>, TaskError> {
        let request_id = request_id.trim();
        if request_id.is_empty() {
            return Ok(None);
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        if task.parent.is_some() {
            return Ok(None);
        }
        let Some(pause) = task.red_line.paused.as_mut() else {
            return Ok(None);
        };
        if pause.request_id.as_deref() != Some(request_id) || pause.result.is_some() {
            return Ok(None);
        }
        pause.result = Some(result);
        save_task(None, &transaction, &task)?;
        transaction.commit()?;
        drop(conn);
        self.task_changed(id);
        Ok(task.red_line.paused)
    }

    /// D182：给一个任务写说明。request id 幂等：同一个 id 重复发返回原说明、不再改写。
    pub fn write_note(
        &self,
        id: &TaskId,
        text: &str,
        request_id: &str,
        now: i64,
    ) -> Result<crate::error::NoteWritten, TaskError> {
        // 空文字=清掉说明（情况变了，Kind 要能拿掉旧说明），不算错误。
        let text = text.trim();
        let request_id = request_id.trim();
        if request_id.is_empty() {
            return Err(TaskError::EmptyNoteRequestId);
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<String> = transaction
            .query_row(
                "SELECT task_id FROM note_write WHERE request_id = ?1",
                params![request_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(task_id) = existing {
            let task = load_task_required(&transaction, &TaskId::from(task_id.as_str()))?;
            transaction.commit()?;
            return Ok(crate::error::NoteWritten {
                task,
                created: false,
            });
        }
        let mut task = load_task_required(&transaction, id)?;
        task.note = (!text.is_empty()).then(|| crate::task::ObjectNote {
            text: text.to_owned(),
            written_at: now,
        });
        save_task(Some(self), &transaction, &task)?;
        transaction.execute(
            "INSERT INTO note_write (request_id, task_id, at) VALUES (?1, ?2, ?3)",
            params![request_id, id.as_str(), now],
        )?;
        transaction.commit()?;
        Ok(crate::error::NoteWritten {
            task,
            created: true,
        })
    }

    /// Kind 在这一步任务上记走哪种结果、为什么；只存不判。
    ///
    /// 返回写后的任务和这次是不是新写（同一个 request id 重复发只生效一次）。
    /// 程序不解释 outcome；「其他」、没接线、超上限由 Kind 停下来问用户。
    pub fn write_flow_result(
        &self,
        id: &TaskId,
        outcome: &str,
        reason: &str,
        request_id: &str,
        now: i64,
    ) -> Result<(Task, bool), TaskError> {
        let outcome = outcome.trim();
        let reason = reason.trim();
        let request_id = request_id.trim();
        if request_id.is_empty() {
            return Err(TaskError::EmptyFlowResultRequestId);
        }
        if outcome.is_empty() {
            return Err(TaskError::EmptyFlowResultOutcome);
        }
        if reason.is_empty() {
            return Err(TaskError::EmptyFlowResultReason);
        }
        let outcome_length = outcome.chars().count();
        if outcome_length > crate::task::FLOW_RESULT_OUTCOME_MAX_CHARS {
            return Err(TaskError::FlowResultOutcomeTooLong(outcome_length));
        }
        let reason_length = reason.chars().count();
        if reason_length > crate::task::FLOW_RESULT_REASON_MAX_CHARS {
            return Err(TaskError::FlowResultReasonTooLong(reason_length));
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<String> = transaction
            .query_row(
                "SELECT task_id FROM flow_result_write WHERE request_id = ?1",
                params![request_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(task_id) = existing {
            let task = load_task_required(&transaction, &TaskId::from(task_id.as_str()))?;
            transaction.commit()?;
            return Ok((task, false));
        }
        let mut task = load_task_required(&transaction, id)?;
        if task
            .flow
            .as_ref()
            .and_then(|flow| flow.step_id.as_ref())
            .is_none()
        {
            return Err(TaskError::NotAFlowStepTask);
        }
        task.flow_result = Some(crate::task::FlowStepResult {
            outcome: outcome.to_owned(),
            reason: reason.to_owned(),
            at: now,
        });
        save_task(Some(self), &transaction, &task)?;
        transaction.execute(
            "INSERT INTO flow_result_write (request_id, task_id, at) VALUES (?1, ?2, ?3)",
            params![request_id, id.as_str(), now],
        )?;
        transaction.commit()?;
        self.task_changed(id);
        Ok((task, true))
    }

    /// 排一条效果；同一个键还在等的时候合并，保留原来的 seq。
    pub fn enqueue_effect(&self, payload: EffectPayload, now: i64) -> Result<(), TaskError> {
        let conn = self.lock()?;
        self.enqueue_effect_in(&conn, &payload, now)
    }

    fn enqueue_effect_in(
        &self,
        conn: &Connection,
        payload: &EffectPayload,
        now: i64,
    ) -> Result<(), TaskError> {
        self.enqueue_effect_due_in(conn, payload, now, now)
    }

    fn enqueue_effect_due_in(
        &self,
        conn: &Connection,
        payload: &EffectPayload,
        due: i64,
        now: i64,
    ) -> Result<(), TaskError> {
        let seq = self.next_seq();
        conn.execute(
            "INSERT INTO effect (kind, key, value, seq, due, since) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(kind, key) DO UPDATE SET
                 value = excluded.value,
                 generation = generation + 1,
                 attempts = 0,
                 error = '',
                 due = excluded.due",
            params![
                payload.kind().as_str(),
                payload.key(),
                serde_json::to_string(payload)?,
                seq,
                due,
                now
            ],
        )?;
        Ok(())
    }

    /// 任务进入用量等待。一个事务里写 waiting 报告、结束 Attempt（Deferred）并排到点效果；
    /// 不排 relay，因此不会叫醒 Kind。重复调用同一等待幂等。
    pub fn begin_usage_wait(
        &self,
        id: &TaskId,
        attempt_id: AttemptId,
        resume_at: i64,
        connection: &str,
        now: i64,
    ) -> Result<(), TaskError> {
        if connection.trim().is_empty() {
            return Err(TaskError::EmptyConversation);
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        ensure_not_cancelled(&transaction, &task)?;
        let Some(latest) = task.latest_attempt() else {
            return Err(TaskError::AttemptNotFound {
                task: id.to_string(),
                attempt: attempt_id.0,
            });
        };
        if latest.id != attempt_id {
            return Err(TaskError::AttemptEnded {
                task: id.to_string(),
                attempt: attempt_id.0,
            });
        }
        if latest.end == Some(AttemptEnd::Deferred) {
            return self
                .enqueue_effect_due_in(
                    &transaction,
                    &EffectPayload::UsageResume {
                        task_id: id.clone(),
                        attempt_id,
                        resume_at,
                        connection: connection.to_owned(),
                    },
                    resume_at,
                    now,
                )
                .and_then(|()| transaction.commit().map_err(TaskError::from));
        }
        if latest.ended_at.is_some() || latest.end.is_some() {
            return Err(TaskError::AttemptEnded {
                task: id.to_string(),
                attempt: attempt_id.0,
            });
        }
        if task.reports.iter().any(|report| report.state.is_terminal()) {
            return Err(TaskError::AttemptEnded {
                task: id.to_string(),
                attempt: attempt_id.0,
            });
        }
        // 报告结构不变；只写 waiting 报告，不排 relay，因此不会叫醒 Kind。
        let report_id = ReportId::from(generate_id(&transaction)?);
        task.reports.push(Report {
            id: report_id,
            attempt_id,
            state: ReportState::Waiting,
            origin: ReportOrigin::Executor,
            summary: "模型用量到上限，等恢复时间后自动接着做".to_owned(),
            question: None,
            at: now,
            version: task.requirement_version(),
            checks: Vec::new(),
            changed_count: None,
            outside: Vec::new(),
            leftover_processes: Vec::new(),
        });
        let attempt = task
            .runs
            .iter_mut()
            .flat_map(|run| run.attempts.iter_mut())
            .find(|attempt| attempt.id == attempt_id)
            .expect("上面已核对最新 Attempt");
        attempt.end = Some(AttemptEnd::Deferred);
        attempt.ended_at = Some(now);
        save_task(Some(self), &transaction, &task)?;
        self.enqueue_effect_due_in(
            &transaction,
            &EffectPayload::UsageResume {
                task_id: id.clone(),
                attempt_id,
                resume_at,
                connection: connection.to_owned(),
            },
            resume_at,
            now,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// 用量等待中停止：在同一个 Attempt 追加 stops，删掉 UsageResume；不改 end/时间/会话/报告。
    pub fn stop_usage_wait(
        &self,
        id: &TaskId,
        attempt_id: AttemptId,
        now: i64,
    ) -> Result<bool, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        ensure_not_cancelled(&transaction, &task)?;
        let Some(latest) = task.latest_attempt().cloned() else {
            return Err(TaskError::AttemptNotFound {
                task: id.to_string(),
                attempt: attempt_id.0,
            });
        };
        if latest.id != attempt_id || latest.end != Some(AttemptEnd::Deferred) {
            transaction.commit()?;
            return Ok(false);
        }
        if !latest.stops.is_empty() {
            transaction.commit()?;
            return Ok(false);
        }
        let attempt = task
            .runs
            .iter_mut()
            .flat_map(|run| run.attempts.iter_mut())
            .find(|attempt| attempt.id == attempt_id)
            .expect("上面已核对最新 Attempt");
        attempt.stops.push(AttemptStop {
            at: now,
            reason: "已停止".to_owned(),
        });
        let key = format!("usage-resume:{id}:{}", attempt_id.0);
        transaction.execute(
            "DELETE FROM effect WHERE kind = ?1 AND key = ?2",
            params![EffectKind::UsageResume.as_str(), key],
        )?;
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(true)
    }

    /// 用户提前继续：只删尚未领取的 UsageResume，不写停止标记、不改 Attempt 事实。
    ///
    /// 删除按旧 Attempt 认键；会话/席位已经成功打开后再调，不能拿最新的 Attempt 认。
    pub fn clear_usage_wait_for(
        &self,
        id: &TaskId,
        attempt_id: AttemptId,
    ) -> Result<bool, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task_required(&transaction, id)?;
        let Some(attempt) = task.attempt(attempt_id) else {
            return Err(TaskError::AttemptNotFound {
                task: id.to_string(),
                attempt: attempt_id.0,
            });
        };
        if attempt.end != Some(AttemptEnd::Deferred) || !attempt.stops.is_empty() {
            transaction.commit()?;
            return Ok(false);
        }
        let key = format!("usage-resume:{id}:{}", attempt_id.0);
        let removed = transaction.execute(
            "DELETE FROM effect WHERE kind = ?1 AND key = ?2",
            params![EffectKind::UsageResume.as_str(), key],
        )?;
        transaction.commit()?;
        Ok(removed > 0)
    }

    /// 用户提前继续：只删尚未领取的 UsageResume，不写停止标记、不改 Attempt 事实。
    pub fn clear_usage_wait(&self, id: &TaskId) -> Result<bool, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task_required(&transaction, id)?;
        let Some(attempt) = task.latest_attempt() else {
            transaction.commit()?;
            return Ok(false);
        };
        if attempt.end != Some(AttemptEnd::Deferred) {
            transaction.commit()?;
            return Ok(false);
        }
        let key = format!("usage-resume:{id}:{}", attempt.id.0);
        let removed = transaction.execute(
            "DELETE FROM effect WHERE kind = ?1 AND key = ?2",
            params![EffectKind::UsageResume.as_str(), key],
        )?;
        transaction.commit()?;
        Ok(removed > 0)
    }

    /// 读一条还在的效果载荷；没有返回 None。
    pub fn pending_effect(
        &self,
        kind: EffectKind,
        key: &str,
    ) -> Result<Option<EffectPayload>, TaskError> {
        let conn = self.lock()?;
        let value = conn
            .query_row(
                "SELECT value FROM effect WHERE kind = ?1 AND key = ?2",
                params![kind.as_str(), key],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        value
            .map(|value| serde_json::from_str(&value).map_err(TaskError::from))
            .transpose()
    }

    /// 席位满时泵需要把 UsageResume 的 due 排除在可醒时间外，等 release_seat 叫醒。
    pub fn next_effect_due_excluding(&self, kind: EffectKind) -> Result<Option<i64>, TaskError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT MIN(due) FROM effect WHERE kind <> ?1",
            params![kind.as_str()],
            |row| row.get(0),
        )
        .map_err(TaskError::from)
    }

    /// 其它种类（Launch、UsageResume 和 Delivery 各自按自己的准入与队头看）的最近到期时间。
    pub fn next_effect_due_excluding_launch_usage_and_delivery(
        &self,
    ) -> Result<Option<i64>, TaskError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT MIN(due) FROM effect WHERE kind NOT IN (?1, ?2, ?3)",
            params![
                EffectKind::Launch.as_str(),
                EffectKind::UsageResume.as_str(),
                EffectKind::Delivery.as_str()
            ],
            |row| row.get(0),
        )
        .map_err(TaskError::from)
    }

    /// 所有 Launch 效果的键和 due，按 `effect_due` 索引的 (due, seq) 顺序。
    ///
    /// 只读键和 due，不解析业务载荷；启动唤醒逐个按同一准入筛。
    pub fn launch_effect_due_candidates(&self) -> Result<Vec<(String, i64)>, TaskError> {
        let conn = self.lock()?;
        let mut statement =
            conn.prepare("SELECT key, due FROM effect WHERE kind = ?1 ORDER BY due, seq")?;
        let rows = statement.query_map(params![EffectKind::Launch.as_str()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut candidates = Vec::new();
        for row in rows {
            candidates.push(row?);
        }
        Ok(candidates)
    }

    pub fn next_effect_due_of(&self, kind: EffectKind) -> Result<Option<i64>, TaskError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT MIN(due) FROM effect WHERE kind = ?1",
            params![kind.as_str()],
            |row| row.get(0),
        )
        .map_err(TaskError::from)
    }

    /// 领一条到期的效果（同一种类里按队列位置最先的到期行）。
    pub fn claim_effect(
        &self,
        kind: EffectKind,
        now: i64,
    ) -> Result<Option<EffectClaim>, TaskError> {
        let conn = self.lock()?;
        claim_effect_in(&conn, kind, now, false)
    }

    /// 按 ordered 语义领一条效果：先看这条种类里队列最前的一行，没到期就谁也不领，
    /// 某一类效果里现在到期的全部行（按 seq 排），调用方自己挑一个领。
    ///
    /// 只读不占：和 claim_effect 一样，真正的完成/推迟由调用方按 seq+generation 写回。
    pub fn due_effects(&self, kind: EffectKind, now: i64) -> Result<Vec<EffectClaim>, TaskError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT key, value, seq, generation, attempts, due, since
             FROM effect WHERE kind = ?1 AND due <= ?2 ORDER BY seq",
        )?;
        let rows = statement.query_map(params![kind.as_str(), now], effect_row)?;
        let mut claims = Vec::new();
        for row in rows {
            let (key, value, seq, generation, attempts, due, since) = row?;
            let payload: EffectPayload = serde_json::from_str(&value)?;
            if payload.kind() != kind || payload.key() != key {
                return Err(TaskError::CorruptEffect {
                    kind: kind.as_str(),
                    key,
                });
            }
            claims.push(EffectClaim {
                payload,
                key,
                seq,
                generation,
                attempts: attempts as u32,
                due,
                since,
            });
        }
        Ok(claims)
    }

    /// 后面的行不能越队（照 DSH effects 的 ordered 处理）。
    pub fn claim_effect_ordered(
        &self,
        kind: EffectKind,
        now: i64,
    ) -> Result<Option<EffectClaim>, TaskError> {
        let conn = self.lock()?;
        claim_effect_in(&conn, kind, now, true)
    }

    /// 效果表里最近的到期时间（所有种类）；泵用它决定下一次醒来的上限，退避重试不会睡过头。
    pub fn next_effect_due(&self) -> Result<Option<i64>, TaskError> {
        let conn = self.lock()?;
        conn.query_row("SELECT MIN(due) FROM effect", [], |row| row.get(0))
            .optional()
            .map_err(TaskError::from)
    }

    /// 测试钩子：把一条未领效果的 due 拨到指定时刻（不新增生产定时器）。
    #[doc(hidden)]
    pub fn reschedule_effect(
        &self,
        kind: EffectKind,
        key: &str,
        due: i64,
    ) -> Result<(), TaskError> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE effect SET due = ?3 WHERE kind = ?1 AND key = ?2",
            params![kind.as_str(), key, due],
        )?;
        Ok(())
    }

    /// 撤掉一条还没领的效果（换轮/停止时作废旧到点）。
    pub fn remove_effect(&self, kind: EffectKind, key: &str) -> Result<bool, TaskError> {
        let conn = self.lock()?;
        let removed = conn.execute(
            "DELETE FROM effect WHERE kind = ?1 AND key = ?2",
            params![kind.as_str(), key],
        )?;
        Ok(removed > 0)
    }

    /// 这个键的效果还在不在排队。
    pub fn effect_pending(&self, kind: EffectKind, key: &str) -> Result<bool, TaskError> {
        let conn = self.lock()?;
        effect_pending_in(&conn, kind, key)
    }

    /// 这个任务有没有一条还没送出去的 restart 汇报。
    ///
    /// 启动扫描把要报的任务并进同一次启动的一条效果；旧库里的行没有任务名单时按
    /// 「全部还被打断的」算（和投递方的回退一致），不能因为缺字段漏掉待核实。
    pub fn restart_pending(&self, id: &TaskId) -> Result<bool, TaskError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare("SELECT value FROM effect WHERE kind = ?1")?;
        let rows = statement.query_map(params![EffectKind::Restart.as_str()], |row| {
            row.get::<_, String>(0)
        })?;
        for row in rows {
            let payload: EffectPayload = serde_json::from_str(&row?)?;
            let EffectPayload::Restart { task_ids, .. } = payload else {
                continue;
            };
            if task_ids.is_empty() || task_ids.contains(id) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// 记执行者在起跑前查到的任务包缺项；空表示包齐。
    pub fn record_package_check(
        &self,
        id: &TaskId,
        missing: Vec<MissingItem>,
    ) -> Result<(), TaskError> {
        if missing.iter().any(|item| item.as_str().trim().is_empty()) {
            return Err(TaskError::EmptyMissing);
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        task.missing = missing;
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(())
    }

    /// 开一个新的 Attempt（没有 Run 时先开 Run）；默认 trigger=Launch、没有上游交接。
    pub fn begin_attempt(&self, id: &TaskId, now: i64) -> Result<AttemptId, TaskError> {
        self.begin_attempt_with(id, now, AttemptTrigger::Launch, Vec::new())
    }

    /// 同 begin_attempt，触发原因和开跑时实际拿到的上游报告由调用方给（T053 门重检/接续用）。
    pub fn begin_attempt_with(
        &self,
        id: &TaskId,
        now: i64,
        trigger: AttemptTrigger,
        handoffs: Vec<Handoff>,
    ) -> Result<AttemptId, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        ensure_not_cancelled(&transaction, &task)?;
        // T052：总任务没有执行承载，任何路径都不能给它开 Attempt。
        if task.is_graph_root() {
            return Err(TaskError::GraphRootCannotRun);
        }
        ensure_red_line_admission_open(&transaction, &task)?;
        if let Some(open) = task
            .runs
            .iter()
            .flat_map(|run| run.attempts.iter())
            .find(|attempt| attempt.ended_at.is_none())
        {
            return Err(TaskError::AttemptStillOpen {
                task: id.to_string(),
                attempt: open.id.0,
            });
        }
        let attempt_id = AttemptId(
            task.runs
                .iter()
                .map(|run| run.attempts.len() as u64)
                .sum::<u64>()
                + 1,
        );
        let attempt = Attempt {
            id: attempt_id,
            conversation: None,
            trigger,
            handoffs,
            started_at: now,
            ended_at: None,
            end: None,
            stops: Vec::new(),
            meta: None,
            role: None,
        };
        if let Some(run) = task.runs.last_mut() {
            run.attempts.push(attempt);
        } else {
            task.runs.push(Run {
                id: crate::RunId(1),
                started_at: now,
                attempts: vec![attempt],
            });
        }
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(attempt_id)
    }

    /// 任务 trace：记下一次派工的 trace 和 callId（幂等覆盖）。
    pub fn set_task_trace(&self, id: &TaskId, trace: &TraceLink) -> Result<(), TaskError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO task_trace (task_id, trace_id, origin_trace_id, dispatch_call_id)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(task_id) DO UPDATE SET
                 trace_id = excluded.trace_id,
                 origin_trace_id = excluded.origin_trace_id,
                 dispatch_call_id = excluded.dispatch_call_id",
            params![
                id.as_str(),
                trace.trace_id,
                trace.origin_trace_id,
                trace.dispatch_call_id
            ],
        )?;
        Ok(())
    }

    /// 一次派工的 trace；旧任务或不是 Kind 派出的任务没有。
    pub fn task_trace(&self, id: &TaskId) -> Result<Option<TraceLink>, TaskError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT trace_id, origin_trace_id, dispatch_call_id FROM task_trace WHERE task_id = ?1",
                params![id.as_str()],
                |row| {
                    Ok(TraceLink {
                        trace_id: row.get(0)?,
                        origin_trace_id: row.get(1)?,
                        dispatch_call_id: row.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    /// 任务 trace：记下一次 Attempt 用的 trace（启动/续跑时写）。
    pub fn set_attempt_trace(
        &self,
        task: &TaskId,
        attempt: AttemptId,
        trace: &TraceLink,
    ) -> Result<(), TaskError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO attempt_trace (task_id, attempt_id, trace_id, origin_trace_id, dispatch_call_id)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(task_id, attempt_id) DO UPDATE SET
                 trace_id = excluded.trace_id,
                 origin_trace_id = excluded.origin_trace_id,
                 dispatch_call_id = excluded.dispatch_call_id",
            params![
                task.as_str(),
                attempt.0 as i64,
                trace.trace_id,
                trace.origin_trace_id,
                trace.dispatch_call_id
            ],
        )?;
        Ok(())
    }

    /// 一次 Attempt 用的 trace；旧 Attempt 没有。
    pub fn attempt_trace(
        &self,
        task: &TaskId,
        attempt: AttemptId,
    ) -> Result<Option<TraceLink>, TaskError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT trace_id, origin_trace_id, dispatch_call_id FROM attempt_trace
                 WHERE task_id = ?1 AND attempt_id = ?2",
                params![task.as_str(), attempt.0 as i64],
                |row| {
                    Ok(TraceLink {
                        trace_id: row.get(0)?,
                        origin_trace_id: row.get(1)?,
                        dispatch_call_id: row.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    /// 用户在任务对话里说一句：在一个事务里记输入、排 delivery 和 notice；
    /// 上一 Attempt 已结束了就接着开一次 Attempt（会话不变）。
    pub fn say(&self, id: &TaskId, text: &str, now: i64) -> Result<SayOutcome, TaskError> {
        self.say_with_attachments(id, text, &[], now)
    }

    /// 和 say 一样，再记下随这句话一起发来的附件；只有附件、没有文字也算一句。
    pub fn say_with_attachments(
        &self,
        id: &TaskId,
        text: &str,
        attachments: &[InputAttachment],
        now: i64,
    ) -> Result<SayOutcome, TaskError> {
        self.say_input(
            id,
            NewInput {
                text: text.to_owned(),
                pastes: Vec::new(),
                attachments: attachments.to_vec(),
                object_refs: Vec::new(),
                quotes: Vec::new(),
            },
            now,
        )
    }

    /// 记下用户在任务对话里说的一句话（文字、粘贴段、附件）。
    ///
    /// 输入、delivery 和 notice 同事务；上一 Attempt 已结束了就接着开一次 Attempt（会话不变）。
    pub fn say_input(
        &self,
        id: &TaskId,
        input: NewInput,
        now: i64,
    ) -> Result<SayOutcome, TaskError> {
        // 只有粘贴或只有附件、没有文字，也算一句；空粘贴段和空白文字不算内容。
        if input.text.trim().is_empty()
            && input.pastes.iter().all(String::is_empty)
            && input.attachments.is_empty()
            && input.object_refs.is_empty()
            && input.quotes.is_empty()
        {
            return Err(TaskError::EmptyInput);
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        ensure_not_cancelled(&transaction, &task)?;
        let input_id = InputId::from(generate_id(&transaction)?);
        task.inputs.push(Input {
            id: input_id.clone(),
            at: now,
            source: InputSource::User,
            text: input.text,
            pastes: input.pastes,
            attachments: input.attachments,
            object_refs: input.object_refs,
            quotes: input.quotes,
        });
        // 只回报「接着做会开第几次 Attempt」；Attempt 行等投递真的接上会话再落，
        // 免得投递只 Later 时留下一个没有会话的空 Attempt。
        let new_attempt = followup_preview(&task);
        save_task(Some(self), &transaction, &task)?;
        self.enqueue_effect_in(
            &transaction,
            &EffectPayload::Delivery {
                task_id: task.id.clone(),
            },
            now,
        )?;
        self.enqueue_effect_in(
            &transaction,
            &EffectPayload::Notice {
                task_id: task.id.clone(),
                input_id: input_id.clone(),
            },
            now,
        )?;
        transaction.commit()?;
        Ok(SayOutcome {
            input_id,
            new_attempt,
        })
    }

    /// 投递接上原会话之后，再落一条「接着做」的 Attempt（会话不变）。
    ///
    /// 返回 None：没有可接着做的 Attempt（还在跑、没开成会话、或没有上一个）。
    /// 放在投递成功路径上，是为了不出现「Attempt 已开、会话却没接上」的空行。
    pub fn begin_followup(&self, id: &TaskId, now: i64) -> Result<Option<AttemptId>, TaskError> {
        self.begin_followup_with(id, AttemptTrigger::UserMessage, now)
    }

    /// 同 begin_followup，触发原因由调用方给：说话接续是 user_message，确认卡接续是 resume。
    pub fn begin_followup_with(
        &self,
        id: &TaskId,
        trigger: AttemptTrigger,
        now: i64,
    ) -> Result<Option<AttemptId>, TaskError> {
        self.begin_followup_with_handoffs(id, trigger, Vec::new(), now)
    }

    /// 同 begin_followup_with，并记下这次接续实际拿到的上游报告（T053 门重检/核对用）。
    pub fn begin_followup_with_handoffs(
        &self,
        id: &TaskId,
        trigger: AttemptTrigger,
        handoffs: Vec<Handoff>,
        now: i64,
    ) -> Result<Option<AttemptId>, TaskError> {
        self.begin_followup_with_handoffs_inner(id, trigger, handoffs, now, false)
    }

    /// 最新 Attempt 是「没开成会话」的缺项 Attempt 时，用户改好后接着做
    /// 仍要在更早的原会话里开新 Attempt；别的拒绝条件照旧。
    pub fn begin_followup_with_handoffs_after_not_opened(
        &self,
        id: &TaskId,
        trigger: AttemptTrigger,
        handoffs: Vec<Handoff>,
        now: i64,
    ) -> Result<Option<AttemptId>, TaskError> {
        self.begin_followup_with_handoffs_inner(id, trigger, handoffs, now, true)
    }

    fn begin_followup_with_handoffs_inner(
        &self,
        id: &TaskId,
        trigger: AttemptTrigger,
        handoffs: Vec<Handoff>,
        now: i64,
        allow_after_not_opened: bool,
    ) -> Result<Option<AttemptId>, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        ensure_not_cancelled(&transaction, &task)?;
        // 停止标记落下后，到点自动续跑不能再开 Attempt；用户主动接着做不受影响。
        if trigger == AttemptTrigger::UsageResume
            && task
                .latest_attempt()
                .is_some_and(|attempt| !attempt.stops.is_empty())
        {
            transaction.commit()?;
            return Ok(None);
        }
        ensure_red_line_admission_open(&transaction, &task)?;
        let Some(attempt_id) =
            begin_followup_attempt(&mut task, trigger, handoffs, now, allow_after_not_opened)
        else {
            transaction.commit()?;
            return Ok(None);
        };
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(Some(attempt_id))
    }

    /// 会话真的开出来之后，把会话 id 写回 Attempt。
    pub fn attach_session(
        &self,
        id: &TaskId,
        attempt_id: AttemptId,
        conversation: ConversationId,
    ) -> Result<(), TaskError> {
        if conversation.as_str().trim().is_empty() {
            return Err(TaskError::EmptyConversation);
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        let attempt = task
            .runs
            .iter_mut()
            .flat_map(|run| run.attempts.iter_mut())
            .find(|attempt| attempt.id == attempt_id)
            .ok_or_else(|| TaskError::AttemptNotFound {
                task: id.to_string(),
                attempt: attempt_id.0,
            })?;
        if attempt.ended_at.is_some() {
            return Err(TaskError::AttemptEnded {
                task: id.to_string(),
                attempt: attempt_id.0,
            });
        }
        match &attempt.conversation {
            Some(existing) if existing == &conversation => return Ok(()),
            Some(existing) => {
                return Err(TaskError::AttemptSessionConflict {
                    attempt: attempt_id.0,
                    existing: existing.to_string(),
                    requested: conversation.to_string(),
                });
            }
            None => attempt.conversation = Some(conversation),
        }
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(())
    }

    /// 记下第一次 Attempt 起跑前开出来的工作树；已经记过时保持原样（重试幂等）。
    pub fn attach_worktree(&self, id: &TaskId, worktree: Worktree) -> Result<Task, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        if task.worktree_state.is_none() {
            task.worktree_state = Some(worktree);
            save_task(Some(self), &transaction, &task)?;
        }
        transaction.commit()?;
        Ok(task)
    }

    /// 结束一个 Attempt；已经结束的再结束一次不产生变化。
    pub fn end_attempt(
        &self,
        id: &TaskId,
        attempt_id: AttemptId,
        now: i64,
        end: AttemptEnd,
    ) -> Result<(), TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        let attempt = task
            .runs
            .iter_mut()
            .flat_map(|run| run.attempts.iter_mut())
            .find(|attempt| attempt.id == attempt_id)
            .ok_or_else(|| TaskError::AttemptNotFound {
                task: id.to_string(),
                attempt: attempt_id.0,
            })?;
        if attempt.ended_at.is_none() {
            attempt.ended_at = Some(now);
            attempt.end = Some(end);
            save_task(Some(self), &transaction, &task)?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// 立即停：在一个事务里把 Attempt 记成 stopped，并排一条停止 relay。
    ///
    /// 已经停过时不再排第二条；已经以别的理由结束时不改动，交调用方按「没在跑」处理。
    pub fn stop_attempt(
        &self,
        id: &TaskId,
        attempt_id: AttemptId,
        now: i64,
    ) -> Result<StopAttempt, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        let attempt = task
            .runs
            .iter_mut()
            .flat_map(|run| run.attempts.iter_mut())
            .find(|attempt| attempt.id == attempt_id)
            .ok_or_else(|| TaskError::AttemptNotFound {
                task: id.to_string(),
                attempt: attempt_id.0,
            })?;
        // 旧库可能只有 ended_at、没有 end（end 是后加的值）；那样也算已经结束，不再改写。
        if attempt.ended_at.is_some() {
            let outcome = if attempt.end == Some(AttemptEnd::Stopped) {
                StopAttempt::AlreadyStopped
            } else {
                StopAttempt::AlreadyEnded
            };
            transaction.commit()?;
            return Ok(outcome);
        }
        attempt.ended_at = Some(now);
        attempt.end = Some(AttemptEnd::Stopped);
        save_task(Some(self), &transaction, &task)?;
        self.enqueue_effect_in(
            &transaction,
            &EffectPayload::Stop {
                task_id: id.clone(),
                attempt_id,
            },
            now,
        )?;
        transaction.commit()?;
        Ok(StopAttempt::Stopped)
    }

    /// 启动扫描：效果循环开始之前把上次启动留下、没收尾的 Attempt 收掉。
    ///
    /// 最近 Attempt 没结束的任务分三路：交了报告且之后没有新输入的记 reported；崩溃前
    /// 没开出会话的记 not_opened；其余的记 interrupted，并在同一个事务里排一条 restart
    /// 效果（键是启动 id，同一次启动的任务合成一条）。
    pub fn scan_at_boot(&self, boot_id: &BootId, now: i64) -> Result<BootScan, TaskError> {
        if boot_id.as_str().trim().is_empty() {
            return Err(TaskError::EmptyBootId);
        }
        let mut scan = BootScan::default();
        for task_id in self.task_ids()? {
            self.scan_task_at_boot(&task_id, boot_id, now, &mut scan)?;
        }
        Ok(scan)
    }

    /// 扫一个任务：只收尾最近一次 Attempt；每个任务和它的 restart 效果在同一个事务里。
    fn scan_task_at_boot(
        &self,
        id: &TaskId,
        boot_id: &BootId,
        now: i64,
        scan: &mut BootScan,
    ) -> Result<(), TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(mut task) = load_task(&transaction, id)? else {
            transaction.commit()?;
            return Ok(());
        };
        // 旧库可能只有 ended_at、没有 end；没有 end 的 Attempt 按没结束读。
        let Some(attempt) = task
            .latest_attempt()
            .filter(|attempt| attempt.end.is_none())
        else {
            transaction.commit()?;
            return Ok(());
        };
        let attempt_id = attempt.id;
        // T057：程序门没有会话，但开着 Attempt 就是「跑着被重启打断」，不能记 not_opened。
        let opened = attempt.conversation.is_some() || task.is_program_gate();
        let report_at = task.latest_report().map(|report| report.at);
        let decision = if !opened {
            Decision::NotOpened
        } else if let Some(report_at) = report_at {
            // 报告之后又记下了输入：那次输入还没送进去，这次 Attempt 不能记「已交结果」。
            if task.inputs.iter().any(|input| input.at >= report_at) {
                Decision::Interrupted
            } else {
                Decision::Reported
            }
        } else {
            Decision::Interrupted
        };
        let attempt = task
            .runs
            .iter_mut()
            .flat_map(|run| run.attempts.iter_mut())
            .find(|attempt| attempt.id == attempt_id)
            .ok_or_else(|| TaskError::AttemptNotFound {
                task: id.to_string(),
                attempt: attempt_id.0,
            })?;
        if attempt.ended_at.is_none() {
            attempt.ended_at = Some(now);
        }
        attempt.end = Some(decision.end());
        save_task(Some(self), &transaction, &task)?;
        if decision == Decision::Interrupted {
            // 同一次启动只合并一条 restart：把这次扫到的任务并进去，投递时只报这些。
            let existing: Option<String> = transaction
                .query_row(
                    "SELECT value FROM effect WHERE kind = ?1 AND key = ?2",
                    params![EffectKind::Restart.as_str(), boot_id.to_string()],
                    |row| row.get(0),
                )
                .optional()?;
            let mut task_ids = match existing {
                Some(value) => match serde_json::from_str(&value)? {
                    EffectPayload::Restart { task_ids, .. } => task_ids,
                    _ => Vec::new(),
                },
                None => Vec::new(),
            };
            task_ids.push(id.clone());
            self.enqueue_effect_in(
                &transaction,
                &EffectPayload::Restart {
                    boot_id: boot_id.clone(),
                    task_ids,
                },
                now,
            )?;
        }
        transaction.commit()?;
        match decision {
            Decision::Interrupted => scan.interrupted.push(id.clone()),
            Decision::Reported => scan.reported.push(id.clone()),
            Decision::NotOpened => scan.not_opened.push(id.clone()),
        }
        Ok(())
    }

    /// 收尾崩溃留下的、没有会话 id 的 Attempt；返回收尾了几个。
    pub fn close_unopened_attempts(&self, id: &TaskId, now: i64) -> Result<usize, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        let mut closed = 0;
        for attempt in task.runs.iter_mut().flat_map(|run| run.attempts.iter_mut()) {
            if attempt.conversation.is_none() && attempt.ended_at.is_none() {
                attempt.ended_at = Some(now);
                attempt.end = Some(AttemptEnd::NotOpened);
                closed += 1;
            }
        }
        if closed > 0 {
            save_task(Some(self), &transaction, &task)?;
        }
        transaction.commit()?;
        Ok(closed)
    }

    /// 记一份报告并在同一个事务里排 relay。
    pub fn record_report(
        &self,
        id: &TaskId,
        attempt_id: AttemptId,
        report: NewReport,
        now: i64,
    ) -> Result<ReportId, TaskError> {
        self.record_report_in(id, attempt_id, report, Vec::new(), now)
            .map(|(report_id, _)| report_id)
    }

    /// 带检查逐条结果的报告（里程碑核验用）：和 record_report 同一事务语义。
    pub fn record_report_with_checks(
        &self,
        id: &TaskId,
        attempt_id: AttemptId,
        report: NewReport,
        checks: Vec<crate::task::GateCheck>,
        now: i64,
    ) -> Result<ReportId, TaskError> {
        self.record_report_in(id, attempt_id, report, checks, now)
            .map(|(report_id, _)| report_id)
    }

    /// 交回专用：同一个事务里写报告并排 relay，返回报告 id 和「这次是否新写」。
    /// 同一个 Attempt 已有同态报告时不再写、也不再排 relay；交回靠它把第二次变成「已交回」。
    pub fn record_handback_report(
        &self,
        id: &TaskId,
        attempt_id: AttemptId,
        report: NewReport,
        now: i64,
    ) -> Result<(ReportId, bool), TaskError> {
        self.record_report_in(id, attempt_id, report, Vec::new(), now)
    }

    fn record_report_in(
        &self,
        id: &TaskId,
        attempt_id: AttemptId,
        report: NewReport,
        checks: Vec<crate::task::GateCheck>,
        now: i64,
    ) -> Result<(ReportId, bool), TaskError> {
        report.validate()?;
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        let attempt = task
            .attempt(attempt_id)
            .ok_or_else(|| TaskError::AttemptNotFound {
                task: id.to_string(),
                attempt: attempt_id.0,
            })?;
        // 停止之后这次 Attempt 的结果已经定死，晚到的报告一律拒绝。
        if attempt.end == Some(AttemptEnd::Stopped) {
            return Err(TaskError::AttemptEnded {
                task: id.to_string(),
                attempt: attempt_id.0,
            });
        }
        // 合成的 waiting 之后，同一个 Attempt 还能报终态：报告按时间追加，最新的那条
        // 决定阶段。终态另起一条报告：relay 的键是报告 id，复用 waiting 的 id 会被下游
        // 按 request id 去重，终态就送不出去。只有旧、新都是终态且不同才冲突；同态幂等。
        let existing = task
            .reports
            .iter()
            .rev()
            .find(|existing| existing.attempt_id == attempt_id);
        if let Some(existing) = existing {
            if existing.state == report.state {
                let id = existing.id.clone();
                transaction.commit()?;
                return Ok((id, false));
            }
            if existing.state.is_terminal() && report.state.is_terminal() {
                return Err(TaskError::ReportConflict {
                    attempt: attempt_id.0,
                    existing: existing.state,
                    requested: report.state,
                });
            }
        }
        let report_state = report.state;
        let report_id = ReportId::from(generate_id(&transaction)?);
        task.reports.push(Report {
            id: report_id.clone(),
            attempt_id,
            state: report.state,
            origin: report.origin,
            summary: report.summary,
            question: report.question,
            at: now,
            version: task.requirement_version(),
            checks,
            changed_count: None,
            outside: report.outside,
            leftover_processes: Vec::new(),
        });
        save_task(Some(self), &transaction, &task)?;
        // T056.2：ready 报告关掉「下一步」叙述条（它意味着这个下一步已经走到了）。
        if report_state == ReportState::Ready {
            close_ledger_notes(
                &transaction,
                id,
                Some(LedgerNoteKind::Next),
                &format!("第 {} 次交了结果", attempt_id.0),
                now,
            )?;
        }
        // T052/T053：ready 报告落库的同一个事务里放出该放的下一站：
        // 普通上游放下游；被把关任务放它的门（只记交接）；门报回时按需再放一次门。
        // 效果表键保证崩溃重放恰好一次。
        // 取消后的迟到报告只留在原历史：不再放出下游，也不通知下游重评。
        let cancelled = cancelled_ancestor(&transaction, &task)?.is_some();
        let released = if report_state == ReportState::Ready && !cancelled {
            let released = self.release_ready_in(&transaction, &task, &report_id, now)?;
            // T053：这条新可放行结果让已有结果的下游「需重评」时，同事务排一条 relay 给 Kind。
            self.notify_upstream_changed_in(&transaction, &task, &report_id, now)?;
            released
        } else {
            Vec::new()
        };
        self.enqueue_effect_in(
            &transaction,
            &EffectPayload::Relay {
                task_id: id.clone(),
                report_id: report_id.clone(),
                released,
            },
            now,
        )?;
        transaction.commit()?;
        Ok((report_id, true))
    }

    /// 用户接受卡上的那份报告：绑报告和要求版本，追加进接受历史（03 篇 5.1、5.4；T054）。
    ///
    /// 顺序：找不到/不是 ready → 拒；门任务自己 → 拒；不是最近报告 → 「已经变了」；
    /// 版本不是当前 → 「要求改过了」；有门但门没对这份判通过 → 拒；同一报告重复接受幂等。
    /// 报告落库后补这个 Attempt 的改动文件数（工作快照只读这个数，不再读日志）。
    pub fn set_report_changed_count(
        &self,
        id: &TaskId,
        report_id: &ReportId,
        changed_count: u32,
    ) -> Result<(), TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        let Some(report) = task
            .reports
            .iter_mut()
            .find(|report| &report.id == report_id)
        else {
            return Err(TaskError::ReportNotFound(report_id.to_string()));
        };
        report.changed_count = Some(changed_count);
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(())
    }

    /// 记这次任务结束时没收掉的进程，挂在交付的那份报告上；Kind 读交付记录时照实说。
    pub fn set_report_leftover_processes(
        &self,
        id: &TaskId,
        report_id: &ReportId,
        processes: Vec<LeftoverProcess>,
    ) -> Result<(), TaskError> {
        crate::task::validate_leftover_processes(&processes)?;
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        let Some(report) = task
            .reports
            .iter_mut()
            .find(|report| &report.id == report_id)
        else {
            return Err(TaskError::ReportNotFound(report_id.to_string()));
        };
        report.leftover_processes = processes;
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(())
    }

    pub fn accept(
        &self,
        id: &TaskId,
        report_id: &ReportId,
        now: i64,
    ) -> Result<Acceptance, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        let acceptance = accept_task(&transaction, &mut task, report_id, now)?;
        close_ledger_notes(&transaction, id, None, "任务已关闭", now)?;
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(acceptance)
    }

    /// T055.2：组接受——一个事务里逐项走 accept 的同一套校验，通过的一起记，
    /// 没通过的只回 refused（原话照 T054）；同一报告同一版本第二次是幂等的。
    pub fn accept_many(
        &self,
        picks: &[(TaskId, ReportId)],
        now: i64,
    ) -> Result<AcceptBatch, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut outcomes = Vec::with_capacity(picks.len());
        for (id, report_id) in picks {
            match load_task_required(&transaction, id) {
                Ok(mut task) => {
                    let title = task.title.clone();
                    match accept_task(&transaction, &mut task, report_id, now) {
                        Ok(_) => {
                            close_ledger_notes(&transaction, id, None, "任务已关闭", now)?;
                            save_task(Some(self), &transaction, &task)?;
                            outcomes.push(AcceptOutcome {
                                task_id: id.clone(),
                                title,
                                refused: None,
                            });
                        }
                        Err(error) => outcomes.push(AcceptOutcome {
                            task_id: id.clone(),
                            title,
                            refused: Some(error.to_string()),
                        }),
                    }
                }
                Err(error) => outcomes.push(AcceptOutcome {
                    task_id: id.clone(),
                    title: id.as_str().to_owned(),
                    refused: Some(error.to_string()),
                }),
            }
        }
        transaction.commit()?;
        Ok(AcceptBatch {
            accepted_at: now,
            outcomes,
        })
    }

    /// task_update：把写入范围换成新的并追加一条要求版本（D16）；返回更新后的任务。
    /// D83 只允许改写入范围：用户同意后先换范围并追加版本，不在这里改要求文本或别的事实。
    pub fn update_write_scope(
        &self,
        id: &TaskId,
        write_scope: &str,
        now: i64,
    ) -> Result<Task, TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        ensure_not_cancelled(&transaction, &task)?;
        let Some(scope) = resolve_write_scope(&task.cwd, Some(write_scope))? else {
            return Err(TaskError::EmptyWriteScope);
        };
        // 工作树任务的新范围必须还在原仓库里，否则换算后落不到工作树里。
        if let Some(worktree) = &task.worktree_state
            && !scope.starts_with(&worktree.repo)
        {
            return Err(TaskError::WriteScopeOutsideWorktree(
                scope.display().to_string(),
            ));
        }
        task.write_scope = Some(scope.clone());
        // T054.2：旧版本先回填全文，只改写集的版本照抄上一版要求与 DoD。
        backfill_requirement_text(&mut task);
        let constraints = task.current_constraints().to_vec();
        let (requirement, dod) = task
            .versions
            .last()
            .map(|version| (version.requirement.clone(), version.dod.clone()))
            .unwrap_or((Some(task.requirement.clone()), Some(task.dod.clone())));
        task.versions.push(RequirementVersion {
            write_scope: Some(scope),
            at: now,
            source: VersionSource::UserAgreed,
            quote: None,
            quote_source: None,
            kind_note: None,
            requirement,
            dod,
            constraints,
        });
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(task)
    }

    /// T054.2：改要求和 DoD（Kind 的 update_task_requirement 确认后）：一个事务里先回填
    /// 所有没有全文的旧版本，再追加第 N+1 版（写集照旧、来源 UserAgreed），最后改 Task。
    ///
    /// 在跑或在排队拒绝；要求和 DoD 都没变也拒绝。已关闭的任务照样能改（旧接受留历史）。
    pub fn update_requirement(
        &self,
        id: &TaskId,
        requirement: &str,
        dod: Option<&str>,
        now: i64,
    ) -> Result<Task, TaskError> {
        self.update_requirement_with_constraints(id, requirement, dod, None, now)
    }

    /// T056.2：改要求时可选带新的约束；None = 沿用上一版约束。
    pub fn update_requirement_with_constraints(
        &self,
        id: &TaskId,
        requirement: &str,
        dod: Option<&str>,
        constraints: Option<Vec<String>>,
        now: i64,
    ) -> Result<Task, TaskError> {
        self.update_requirement_with_quote(id, requirement, dod, constraints, None, None, None, now)
    }

    /// 改要求并追加版本；quote 只属于这一版，kind_note 是 Kind 的补充。
    pub fn update_requirement_with_quote(
        &self,
        id: &TaskId,
        requirement: &str,
        dod: Option<&str>,
        constraints: Option<Vec<String>>,
        quote: Option<&str>,
        quote_source: Option<crate::QuoteSource>,
        kind_note: Option<&str>,
        now: i64,
    ) -> Result<Task, TaskError> {
        self.update_requirement_with_quote_inner(
            id,
            requirement,
            dod,
            constraints,
            quote,
            quote_source,
            kind_note,
            now,
            false,
        )
    }

    /// 运行中改要求：不拒这一轮，只追加版本；调用方把新要求 Steer 进当前这一轮，
    /// 不开新 Attempt（D191）。
    pub fn update_requirement_while_running_with_quote(
        &self,
        id: &TaskId,
        requirement: &str,
        dod: Option<&str>,
        constraints: Option<Vec<String>>,
        quote: Option<&str>,
        quote_source: Option<crate::QuoteSource>,
        kind_note: Option<&str>,
        now: i64,
    ) -> Result<Task, TaskError> {
        self.update_requirement_with_quote_inner(
            id,
            requirement,
            dod,
            constraints,
            quote,
            quote_source,
            kind_note,
            now,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn update_requirement_with_quote_inner(
        &self,
        id: &TaskId,
        requirement: &str,
        dod: Option<&str>,
        constraints: Option<Vec<String>>,
        quote: Option<&str>,
        quote_source: Option<crate::QuoteSource>,
        kind_note: Option<&str>,
        now: i64,
        allow_running: bool,
    ) -> Result<Task, TaskError> {
        let requirement = requirement.trim();
        if requirement.is_empty() {
            return Err(TaskError::EmptyRequirement);
        }
        let quote = quote.map(str::trim).filter(|quote| !quote.is_empty());
        let kind_note = kind_note.map(str::trim).filter(|note| !note.is_empty());
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        ensure_not_cancelled(&transaction, &task)?;
        if effect_pending_in(&transaction, EffectKind::Launch, id.as_str())? {
            return Err(TaskError::RequirementWhileQueued);
        }
        if !allow_running
            && task
                .latest_attempt()
                .is_some_and(|attempt| attempt.ended_at.is_none())
        {
            return Err(TaskError::RequirementWhileRunning);
        }
        let next_dod = dod
            .map(str::trim)
            .filter(|dod| !dod.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| task.dod.clone());
        if requirement == task.requirement && next_dod == task.dod {
            return Err(TaskError::RequirementUnchanged);
        }
        backfill_requirement_text(&mut task);
        let constraints = constraints.unwrap_or_else(|| task.current_constraints().to_vec());
        let write_scope = task.write_scope.clone();
        task.versions.push(RequirementVersion {
            write_scope,
            at: now,
            source: VersionSource::UserAgreed,
            quote: quote.map(str::to_owned),
            quote_source,
            kind_note: kind_note.map(str::to_owned),
            requirement: Some(requirement.to_owned()),
            dod: Some(next_dod.clone()),
            constraints,
        });
        task.requirement = requirement.to_owned();
        task.dod = next_dod;
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(task)
    }

    /// 给一件任务加一项能力授权；只动这一件。旧任务没有授权字段（None = 全开）时
    /// 保持全开，不算新增。运行中也能加：下一次请求按新名单拼工具表和技能目录（D191）。
    pub fn add_capability(&self, id: &TaskId, capability: &str) -> Result<Task, TaskError> {
        if !crate::CAPABILITIES.contains(&capability) {
            return Err(TaskError::UnknownCapability(capability.to_owned()));
        }
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, id)?;
        ensure_not_cancelled(&transaction, &task)?;
        let Some(capabilities) = task.authorized.as_mut() else {
            transaction.commit()?;
            return Ok(task);
        };
        if !capabilities.iter().any(|name| name == capability) {
            capabilities.push(capability.to_owned());
            save_task(Some(self), &transaction, &task)?;
        }
        transaction.commit()?;
        Ok(task)
    }

    /// 删除一条与 claim 的 seq/generation 仍相等的效果行；返回是否删到。
    pub fn complete_effect(&self, claim: &EffectClaim) -> Result<bool, TaskError> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "DELETE FROM effect WHERE kind = ?1 AND key = ?2 AND seq = ?3 AND generation = ?4",
            params![
                claim.payload.kind().as_str(),
                claim.key,
                claim.seq,
                claim.generation
            ],
        )?;
        Ok(changed > 0)
    }

    /// 记一次失败：连续失败次数 +1，按指数退避排下一次。
    pub fn fail_effect(
        &self,
        claim: &EffectClaim,
        error: &str,
        now: i64,
    ) -> Result<bool, TaskError> {
        let (initial, maximum) = claim.payload.kind().retry();
        let delay = initial
            .saturating_mul(1_i64 << claim.attempts.min(16))
            .min(maximum);
        let due = now.saturating_add(delay);
        let error: String = error.chars().take(1000).collect();
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE effect SET attempts = attempts + 1, error = ?1, due = ?2
             WHERE kind = ?3 AND key = ?4 AND seq = ?5 AND generation = ?6",
            params![
                error,
                due,
                claim.payload.kind().as_str(),
                claim.key,
                claim.seq,
                claim.generation
            ],
        )?;
        Ok(changed > 0)
    }

    /// 现在不能跑：不算失败，按初值推迟。
    pub fn defer_effect(&self, claim: &EffectClaim, now: i64) -> Result<bool, TaskError> {
        let (initial, _) = claim.payload.kind().retry();
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE effect SET due = ?1
             WHERE kind = ?2 AND key = ?3 AND seq = ?4 AND generation = ?5",
            params![
                now.saturating_add(initial),
                claim.payload.kind().as_str(),
                claim.key,
                claim.seq,
                claim.generation
            ],
        )?;
        Ok(changed > 0)
    }

    /// 从 effect 表现算一个种类的健康状态。
    pub fn effect_health(&self, kind: EffectKind) -> Result<EffectHealth, TaskError> {
        let conn = self.lock()?;
        let (waiting, since, attempts, last_error) = conn.query_row(
            "SELECT COUNT(*), MIN(since), MAX(attempts),
                    (SELECT error FROM effect WHERE kind = ?1 AND attempts > 0
                     ORDER BY seq DESC LIMIT 1)
             FROM effect WHERE kind = ?1",
            params![kind.as_str()],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )?;
        let waiting = u32::try_from(waiting).unwrap_or(u32::MAX);
        let attempts = u32::try_from(attempts.unwrap_or(0)).unwrap_or(u32::MAX);
        // quiet 的种类（delivery）失败已经在任务上体现，不把健康项标成 error。
        let state = if waiting > 0 && attempts >= FAILURES_BEFORE_ERROR && !kind.quiet() {
            EffectState::Error
        } else {
            EffectState::Ready
        };
        Ok(EffectHealth {
            state,
            waiting,
            attempts,
            since,
            last_error: if attempts > 0 { last_error } else { None },
        })
    }
}

/// 启动扫描对一个没结束的 Attempt 的收尾方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    /// 在跑、没交出结果，或报告之后又有了新输入。
    Interrupted,
    /// 报告之后没有新输入：这次 Attempt 已经交出结果。
    Reported,
    /// 崩溃前没开出会话。
    NotOpened,
}

impl Decision {
    fn end(self) -> AttemptEnd {
        match self {
            Self::Interrupted => AttemptEnd::Interrupted,
            Self::Reported => AttemptEnd::Reported,
            Self::NotOpened => AttemptEnd::NotOpened,
        }
    }
}

/// 上一 Attempt 已结束时，在同一个会话里接着开一次 Attempt。
///
/// 旧库可能只有 ended_at、没有 end；那也是已结束，照样接着做。没开成的 Attempt
/// 没有会话可送，不算「可以接着做」。
fn followup_preview(task: &Task) -> Option<AttemptId> {
    let latest = task.latest_attempt()?;
    if latest.ended_at.is_none() || latest.end == Some(AttemptEnd::NotOpened) {
        return None;
    }
    Some(AttemptId(
        task.runs
            .iter()
            .map(|run| run.attempts.len() as u64)
            .sum::<u64>()
            + 1,
    ))
}

fn begin_followup_attempt(
    task: &mut Task,
    trigger: AttemptTrigger,
    handoffs: Vec<Handoff>,
    now: i64,
    allow_after_not_opened: bool,
) -> Option<AttemptId> {
    let latest = task.latest_attempt()?;
    if latest.ended_at.is_none()
        || (latest.end == Some(AttemptEnd::NotOpened) && !allow_after_not_opened)
    {
        return None;
    }
    let conversation = latest.conversation.clone();
    let attempt_id = AttemptId(
        task.runs
            .iter()
            .map(|run| run.attempts.len() as u64)
            .sum::<u64>()
            + 1,
    );
    let attempt = Attempt {
        id: attempt_id,
        conversation,
        trigger,
        handoffs,
        started_at: now,
        ended_at: None,
        end: None,
        stops: Vec::new(),
        meta: None,
        role: None,
    };
    match task.runs.last_mut() {
        Some(run) => run.attempts.push(attempt),
        None => task.runs.push(Run {
            id: crate::RunId(1),
            started_at: now,
            attempts: vec![attempt],
        }),
    }
    Some(attempt_id)
}

/// T052：按聚合字段建一行 Task（不落库）；单派与建图共用。
#[allow(clippy::too_many_arguments)]
fn task_row(
    connection: &Connection,
    id: Option<TaskId>,
    draft: NewTask,
    policy: &FrozenPolicy,
    now: i64,
    parent: Option<TaskId>,
    needs: Vec<Need>,
    arrangement: Option<Arrangement>,
    gate: Option<MilestoneGate>,
    role: Option<TaskRole>,
    constraints: Vec<String>,
) -> Result<Task, TaskError> {
    let versions = vec![RequirementVersion {
        write_scope: policy.write_scope.clone(),
        at: now,
        source: VersionSource::TaskAccept,
        quote: draft.quote.clone(),
        quote_source: draft.quote_source.clone(),
        kind_note: draft.kind_note.clone(),
        requirement: Some(draft.requirement.clone()),
        dod: Some(draft.dod.clone()),
        constraints,
    }];
    let id = match id {
        Some(id) => id,
        None => TaskId::from(generate_id(connection)?),
    };
    Ok(Task {
        id,
        title: draft.title,
        requirement: draft.requirement,
        dod: draft.dod,
        cwd: draft.cwd,
        conversation: draft.conversation,
        model: draft.model,
        model_sources: None,
        tools: draft.tools,
        authorized: draft.authorized,
        role,
        write_scope: policy.write_scope.clone(),
        bash: policy.bash,
        worktree: policy.worktree,
        worktree_state: None,
        writes: Vec::new(),
        code_mode: false,
        runs: Vec::new(),
        reports: Vec::new(),
        inputs: Vec::new(),
        versions,
        acceptances: Vec::new(),
        cancelled: None,
        parent,
        project_id: draft.project_id,
        cwd_source: draft.cwd_source,
        needs,
        arrangement,
        gate,
        verdicts: Vec::new(),
        missing: Vec::new(),
        created_at: now,
        origin: None,
        round_end: None,
        red_line: RedLineSettings::default(),
        note: None,
        flow: draft.flow,
        flow_result: None,
    })
}

fn insert_task_row(connection: &Connection, task: &Task) -> Result<(), TaskError> {
    connection.execute(
        "INSERT INTO task (id, value) VALUES (?1, ?2)",
        params![task.id.as_str(), serde_json::to_string(task)?],
    )?;
    Ok(())
}

/// T052：任务图的提议校验：至少两项、after 只指本次提议、无环（Kahn）、
/// 没有先后关系的两项写入范围不能重叠（会同时跑，D15 单写者）。
fn validate_graph(subtasks: &[NewSubtask], frozen: &[FrozenPolicy]) -> Result<(), TaskError> {
    if subtasks.len() < 2 {
        return Err(TaskError::GraphTooFewSubtasks(subtasks.len()));
    }
    // deps[i] = 第 i 项等哪些项（i 依赖它们）。
    let mut deps: Vec<Vec<usize>> = vec![Vec::new(); subtasks.len()];
    for (index, subtask) in subtasks.iter().enumerate() {
        for after in &subtask.after {
            if *after >= subtasks.len() {
                return Err(TaskError::GraphAfterOutOfRange {
                    subtask: index,
                    after: *after,
                });
            }
            if !deps[index].contains(after) {
                deps[index].push(*after);
            }
        }
    }
    // T053：里程碑校验——只读、after 恰好一项、不能有门链/双门、别人 after 不能指门。
    let mut guarded_by: Vec<Option<usize>> = vec![None; subtasks.len()];
    for (index, subtask) in subtasks.iter().enumerate() {
        if !subtask.milestone {
            if !subtask.program_gate.is_empty() {
                return Err(TaskError::GraphProgramGateNotMilestone { subtask: index });
            }
            continue;
        }
        crate::task::validate_gate_commands(&subtask.program_gate)?;
        if frozen[index].write_scope.is_some() {
            return Err(TaskError::GraphMilestoneHasWriteScope { subtask: index });
        }
        if frozen[index].worktree {
            return Err(TaskError::GraphMilestoneHasWorktree { subtask: index });
        }
        if subtask.after.len() != 1 {
            return Err(TaskError::GraphMilestoneAfterNotOne {
                subtask: index,
                count: subtask.after.len(),
            });
        }
        let guarded = subtask.after[0];
        if subtasks[guarded].milestone {
            return Err(TaskError::GraphMilestoneAfterIsMilestone { subtask: index });
        }
        if let Some(first) = guarded_by[guarded] {
            return Err(TaskError::GraphTwoMilestonesForGuarded {
                first,
                second: index,
            });
        }
        guarded_by[guarded] = Some(index);
    }
    for (index, subtask) in subtasks.iter().enumerate() {
        if subtask.milestone {
            continue;
        }
        if subtask.after.iter().any(|after| subtasks[*after].milestone) {
            return Err(TaskError::GraphMilestoneCannotBeDependency { subtask: index });
        }
    }
    // Kahn 拓扑排序：处理不完就是有环。
    let mut indegree: Vec<usize> = deps.iter().map(Vec::len).collect();
    let mut ready: Vec<usize> = (0..subtasks.len())
        .filter(|index| indegree[*index] == 0)
        .collect();
    let mut seen = 0_usize;
    while let Some(node) = ready.pop() {
        seen += 1;
        for (index, node_deps) in deps.iter().enumerate() {
            if node_deps.contains(&node) {
                indegree[index] -= 1;
                if indegree[index] == 0 {
                    ready.push(index);
                }
            }
        }
    }
    if seen != subtasks.len() {
        return Err(TaskError::GraphHasCycle);
    }
    // 传递闭包：a 是不是（间接）等 b。
    let depends_on = |a: usize, b: usize| -> bool {
        let mut stack = vec![a];
        let mut visited = vec![false; subtasks.len()];
        while let Some(node) = stack.pop() {
            for dep in &deps[node] {
                if *dep == b {
                    return true;
                }
                if !visited[*dep] {
                    visited[*dep] = true;
                    stack.push(*dep);
                }
            }
        }
        false
    };
    for a in 0..subtasks.len() {
        for b in (a + 1)..subtasks.len() {
            if depends_on(a, b) || depends_on(b, a) {
                continue;
            }
            let (Some(scope_a), Some(scope_b)) = (
                frozen[a].write_scope.as_ref(),
                frozen[b].write_scope.as_ref(),
            ) else {
                continue;
            };
            if scope_a == scope_b || scope_a.starts_with(scope_b) || scope_b.starts_with(scope_a) {
                return Err(TaskError::GraphWriteScopeOverlap {
                    a,
                    b,
                    scope_a: scope_a.display().to_string(),
                    scope_b: scope_b.display().to_string(),
                });
            }
        }
    }
    Ok(())
}

/// T052：总任务的子任务（按落库顺序；图很小，扫全表）。
/// 已有事务里删掉图里建议的检查里程碑；图已确认/已取消时拒。
///
/// 只删门子任务的行；图校验保证没有别的子任务 after 指向门，不用改依赖。
fn drop_graph_gates_in(connection: &Connection, root: &TaskId) -> Result<usize, TaskError> {
    let root_task = load_task_required(connection, root)?;
    let Some(arrangement) = root_task.arrangement.as_ref() else {
        return Err(TaskError::NotGraphRoot);
    };
    if arrangement.confirmed.is_some() {
        return Err(TaskError::GraphAlreadyConfirmed);
    }
    if arrangement.cancelled.is_some() {
        return Err(TaskError::GraphCancelled);
    }
    let mut removed = 0;
    for child in children_in(connection, root)? {
        if !child.is_gate() {
            continue;
        }
        connection.execute("DELETE FROM task WHERE id = ?1", params![child.id.as_str()])?;
        removed += 1;
    }
    Ok(removed)
}

fn children_in(connection: &Connection, parent: &TaskId) -> Result<Vec<Task>, TaskError> {
    let mut statement = connection.prepare("SELECT value FROM task ORDER BY rowid")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    let mut children = Vec::new();
    for row in rows {
        let task: Task = serde_json::from_str(&row?)?;
        if task.parent.as_ref() == Some(parent) {
            children.push(task);
        }
    }
    Ok(children)
}

/// T052：上游是不是都有 ready 报告（交接能否解析、下游能不能放出）。
fn needs_ready_in(connection: &Connection, task: &Task) -> Result<bool, TaskError> {
    for need in &task.needs {
        let upstream = load_task_required(connection, &need.from)?;
        let Some(latest) = upstream
            .latest_report()
            .filter(|report| report.state == ReportState::Ready)
        else {
            return Ok(false);
        };
        // T053：上游有门时，要门对「上游当前最新 ready 报告」判了通过才算可放行；
        // 门任务自己等被把关任务时不要求自己先通过。
        if let Some(gate) = gate_for_guarded(connection, &upstream)?
            && gate.id != task.id
            && !gate.passed(&latest.id)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// T053：上游当前可放行的报告（没门=最近 ready；有门=最近判通过的候选）。
fn releasable_report_in(connection: &Connection, task: &Task) -> Result<Option<Report>, TaskError> {
    if let Some(gate) = gate_for_guarded(connection, task)? {
        let passed = gate
            .verdicts
            .iter()
            .rev()
            .find(|verdict| verdict.conclusion == GateConclusion::Pass)
            .and_then(|verdict| {
                task.reports
                    .iter()
                    .find(|report| report.id == verdict.candidate.report_id)
            })
            .cloned();
        return Ok(passed);
    }
    Ok(task
        .latest_report()
        .filter(|report| report.state == ReportState::Ready)
        .cloned())
}

/// T053：需重评派生——最近 ready 报告那次的 Attempt.handoffs 与上游当前可放行报告比对。
fn needs_reevaluation_in(connection: &Connection, task: &Task) -> Result<bool, TaskError> {
    let Some(attempt) = task.latest_attempt() else {
        return Ok(false);
    };
    if task.needs.is_empty() {
        return Ok(false);
    }
    if task.latest_report().map(|report| report.state) != Some(ReportState::Ready) {
        return Ok(false);
    }
    for (index, need) in task.needs.iter().enumerate() {
        let upstream = load_task_required(connection, &need.from)?;
        let current = releasable_report_in(connection, &upstream)?;
        match (attempt.handoffs.get(index), current) {
            (Some(handoff), Some(report)) if handoff.report_id == report.id => {}
            _ => return Ok(true),
        }
    }
    Ok(false)
}

/// T053：这个任务被哪个门把关（同一总任务下 needs 恰好指向它的里程碑）。
/// T055.2：accept 与 accept_many 共用的校验（幂等在前、门任务、最新报告、当前版本、门判通过），
/// 通过时只把 Acceptance 追加进内存里的 task，落库由调用方在本事务里做。
fn accept_task(
    connection: &Connection,
    task: &mut Task,
    report_id: &ReportId,
    now: i64,
) -> Result<Acceptance, TaskError> {
    ensure_not_cancelled(connection, task)?;
    // 同一报告同版本幂等：重复点返回已有接受，不改时间。
    if let Some(existing) = task.acceptance_for(report_id) {
        return Ok(existing.clone());
    }
    let Some(report) = task
        .reports
        .iter()
        .find(|report| &report.id == report_id)
        .cloned()
    else {
        return Err(TaskError::ReportNotReady);
    };
    if report.state != ReportState::Ready {
        return Err(TaskError::ReportNotReady);
    }
    if task.is_gate() {
        return Err(TaskError::GateTaskCannotAccept);
    }
    let Some(latest) = task.latest_report() else {
        return Err(TaskError::NoReportToAccept);
    };
    if latest.id != *report_id {
        return Err(TaskError::ReportNotLatest);
    }
    let current = task.requirement_version();
    if report.version != current {
        return Err(TaskError::ReportNotCurrentVersion {
            report: report.version,
            current,
        });
    }
    if let Some(gate) = gate_for_guarded(connection, task)?
        && !gate.passed(report_id)
    {
        return Err(TaskError::GateNotPassed);
    }
    let acceptance = Acceptance {
        version: current,
        report_id: report_id.clone(),
        at: now,
    };
    task.acceptances.push(acceptance.clone());
    Ok(acceptance)
}

fn gate_for_guarded(connection: &Connection, task: &Task) -> Result<Option<Task>, TaskError> {
    let Some(parent) = &task.parent else {
        return Ok(None);
    };
    for sibling in children_in(connection, parent)? {
        if sibling.is_gate()
            && sibling
                .needs
                .first()
                .is_some_and(|need| need.from == task.id)
        {
            return Ok(Some(sibling));
        }
    }
    Ok(None)
}

/// T052：阶段派生（含图）：总任务按子任务汇总；子任务图没确认/上游没结果 = 待补足条件。
fn stage_with_graph(connection: &Connection, task: &Task) -> Result<Stage, TaskError> {
    // T077：取消事实最先判；图/门/接受都盖不过它。
    if task.cancelled.is_some() {
        return Ok(Stage::Closed);
    }
    if task.is_graph_root() {
        let children = children_in(connection, &task.id)?;
        let mut aggregate: Option<Stage> = None;
        for child in &children {
            let stage = stage_with_graph(connection, child)?;
            aggregate = Some(match aggregate {
                Some(current) if current.rank() <= stage.rank() => current,
                _ => stage,
            });
        }
        return Ok(aggregate.unwrap_or(Stage::Pending));
    }
    if let Some(parent) = &task.parent {
        let root = load_task_required(connection, parent)?;
        // T053：取消的图不进任何阶段推进（子任务不显示成排队）。
        if root
            .arrangement
            .as_ref()
            .and_then(|arrangement| arrangement.cancelled.as_ref())
            .is_some()
        {
            return Ok(Stage::NeedsConditions);
        }
        let confirmed = root
            .arrangement
            .as_ref()
            .and_then(|arrangement| arrangement.confirmed.as_ref())
            .is_some();
        if !confirmed || !needs_ready_in(connection, task)? {
            return Ok(Stage::NeedsConditions);
        }
    }
    let launch_queued = effect_pending_in(connection, EffectKind::Launch, task.id.as_str())?;
    let stage = task.stage(launch_queued);
    // T054：接受后的「已关闭」（门任务跟着被把关任务关；总任务由 children 的 rank 汇总到 Closed）。
    if closed_in(connection, task)? {
        return Ok(Stage::Closed);
    }
    // T053：门任务和被把关任务的阶段覆盖（03 篇 5.1 新增「任务要求已满足」）。
    if let Some(parent) = &task.parent {
        let siblings = children_in(connection, parent)?;
        if task.is_gate() {
            if let Some(latest) = task
                .latest_report()
                .filter(|report| report.state == ReportState::Ready)
            {
                return Ok(match task.verdict_for_gate_report(&latest.id) {
                    Some(verdict) if verdict.conclusion == GateConclusion::Undetermined => {
                        Stage::NeedsConditions
                    }
                    Some(_) => Stage::RequirementMet,
                    None => Stage::ReadyForReview,
                });
            }
            return Ok(stage);
        }
        let gate_for_task = siblings.iter().find(|sibling| {
            sibling.is_gate()
                && sibling
                    .needs
                    .first()
                    .is_some_and(|need| need.from == task.id)
        });
        if let Some(gate) = gate_for_task
            && let Some(latest) = task
                .latest_report()
                .filter(|report| report.state == ReportState::Ready)
        {
            return Ok(if gate.passed(&latest.id) {
                Stage::RequirementMet
            } else {
                Stage::ReadyForReview
            });
        }
    }
    Ok(stage)
}

// T054：按事实派生「已关闭」——当前版本的最新 ready 报告被接受（有门的还要门判通过）；
// 门任务在被把关任务关闭后关闭。总任务的全关闭由 stage_with_graph 的 rank 汇总得到。
fn closed_in(connection: &Connection, task: &Task) -> Result<bool, TaskError> {
    // 约定到点的触发任务没有报告/接受；那一轮结束（round_end）即已关闭。
    if task
        .origin
        .as_ref()
        .is_some_and(|origin| origin.role == crate::task::AppointmentRole::Trigger)
    {
        return Ok(task.round_end.is_some());
    }
    if task.is_gate() {
        let Some(need) = task.needs.first() else {
            return Ok(false);
        };
        let guarded = load_task_required(connection, &need.from)?;
        return Ok(stage_with_graph(connection, &guarded)? == Stage::Closed);
    }
    if task.is_graph_root() {
        return Ok(false);
    }
    let Some(latest) = task
        .latest_report()
        .filter(|report| report.state == ReportState::Ready)
    else {
        return Ok(false);
    };
    if latest.version != task.requirement_version() {
        return Ok(false);
    }
    if task.acceptance_for(&latest.id).is_none() {
        return Ok(false);
    }
    if let Some(gate) = gate_for_guarded(connection, task)?
        && !gate.passed(&latest.id)
    {
        return Ok(false);
    }
    Ok(true)
}

/// T055：关闭时间的派生（阶段 Closed 的那条 acceptance 的 at；门任务跟被把关任务）。
fn closed_at_in(connection: &Connection, id: &TaskId) -> Result<Option<i64>, TaskError> {
    let task = load_task_required(connection, id)?;
    if let Some(cancelled) = &task.cancelled {
        return Ok(Some(cancelled.at));
    }
    if task.is_graph_root() {
        return Ok(None);
    }
    if task.is_gate() {
        let Some(need) = task.needs.first() else {
            return Ok(None);
        };
        return closed_at_in(connection, &need.from);
    }
    let Some(latest) = task
        .latest_report()
        .filter(|report| report.state == ReportState::Ready)
    else {
        return Ok(None);
    };
    if latest.version != task.requirement_version() {
        return Ok(None);
    }
    let Some(acceptance) = task.acceptance_for(&latest.id) else {
        return Ok(None);
    };
    if let Some(gate) = gate_for_guarded(connection, &task)?
        && !gate.passed(&latest.id)
    {
        return Ok(None);
    }
    Ok(Some(acceptance.at))
}

/// T054.2：把旧行没有全文的版本用当前 Task 的文本回填（第一次改要求时做）。
fn backfill_requirement_text(task: &mut Task) {
    for version in &mut task.versions {
        if version.requirement.is_none() {
            version.requirement = Some(task.requirement.clone());
        }
        if version.dod.is_none() {
            version.dod = Some(task.dod.clone());
        }
    }
}

fn generate_id(connection: &Connection) -> Result<String, TaskError> {
    let id = connection.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))?;
    Ok(id)
}

/// T056.2：关开着的叙述条；kind=None 关全部（任务接受/关闭）。
fn close_ledger_notes(
    connection: &Connection,
    task_id: &TaskId,
    kind: Option<LedgerNoteKind>,
    why: &str,
    now: i64,
) -> Result<usize, TaskError> {
    let changed = match kind {
        Some(kind) => connection.execute(
            "UPDATE ledger_note SET closed_at = ?1, closed_why = ?2
             WHERE task_id = ?3 AND kind = ?4 AND closed_at IS NULL",
            params![now, why, task_id.as_str(), kind.as_str()],
        )?,
        None => connection.execute(
            "UPDATE ledger_note SET closed_at = ?1, closed_why = ?2
             WHERE task_id = ?3 AND closed_at IS NULL",
            params![now, why, task_id.as_str()],
        )?,
    };
    Ok(changed)
}

fn ledger_notes_in(
    connection: &Connection,
    task_id: &TaskId,
) -> Result<Vec<LedgerNote>, TaskError> {
    let mut statement = connection.prepare(
        "SELECT id, task_id, attempt_id, kind, topic, text, at, closed_at, closed_why
         FROM ledger_note WHERE task_id = ?1 ORDER BY at DESC, id DESC",
    )?;
    let rows = statement.query_map(params![task_id.as_str()], |row| {
        let kind: String = row.get(3)?;
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            kind,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, Option<i64>>(7)?,
            row.get::<_, Option<String>>(8)?,
        ))
    })?;
    let mut notes = Vec::new();
    for row in rows {
        let (id, task_id, attempt_id, kind, topic, text, at, closed_at, closed_why) = row?;
        let Some(kind) = LedgerNoteKind::parse(&kind) else {
            continue;
        };
        notes.push(LedgerNote {
            id,
            task_id: TaskId::from(task_id),
            attempt_id: AttemptId(attempt_id.unsigned_abs()),
            kind,
            topic,
            text,
            at,
            closed_at,
            closed_why,
        });
    }
    Ok(notes)
}

fn ledger_note_counts(
    connection: &Connection,
    task_id: &TaskId,
) -> Result<LedgerNoteCounts, TaskError> {
    let mut counts = LedgerNoteCounts {
        rejected: 0,
        next: 0,
    };
    for kind in [LedgerNoteKind::Rejected, LedgerNoteKind::Next] {
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM ledger_note
             WHERE task_id = ?1 AND kind = ?2 AND closed_at IS NULL",
            params![task_id.as_str(), kind.as_str()],
            |row| row.get(0),
        )?;
        match kind {
            LedgerNoteKind::Rejected => counts.rejected = count.unsigned_abs(),
            LedgerNoteKind::Next => counts.next = count.unsigned_abs(),
        }
    }
    Ok(counts)
}

fn load_task(connection: &Connection, id: &TaskId) -> Result<Option<Task>, TaskError> {
    let value: Option<String> = connection
        .query_row(
            "SELECT value FROM task WHERE id = ?1",
            params![id.as_str()],
            |row| row.get(0),
        )
        .optional()?;
    match value {
        Some(value) => Ok(Some(serde_json::from_str(&value)?)),
        None => Ok(None),
    }
}

fn load_all_tasks(connection: &Connection) -> Result<Vec<Task>, TaskError> {
    let mut statement = connection.prepare("SELECT value FROM task")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    let mut tasks = Vec::new();
    for row in rows {
        tasks.push(serde_json::from_str::<Task>(&row?)?);
    }
    Ok(tasks)
}

fn load_task_required(connection: &Connection, id: &TaskId) -> Result<Task, TaskError> {
    load_task(connection, id)?.ok_or_else(|| TaskError::TaskNotFound(id.to_string()))
}

/// 取消准入：自己或真实父链上任一任务已取消，就用同一句话拒绝所有写入口。
///
/// 只看真正的 `parent` 链，不看兄弟；父链成环是数据错误，不兜底成「没有取消」。
fn ensure_not_cancelled(connection: &Connection, task: &Task) -> Result<(), TaskError> {
    if cancelled_ancestor(connection, task)?.is_some() {
        return Err(TaskError::Cancelled);
    }
    Ok(())
}

/// 这个任务或它的真实父链上有没有已登记的取消；返回最近的那个任务 id。
fn cancelled_ancestor(connection: &Connection, task: &Task) -> Result<Option<TaskId>, TaskError> {
    let mut current = task.clone();
    let mut seen = vec![current.id.clone()];
    loop {
        if current.cancelled.is_some() {
            return Ok(Some(current.id));
        }
        let Some(parent) = current.parent.clone() else {
            return Ok(None);
        };
        if seen.contains(&parent) {
            return Err(TaskError::ParentChainCycle {
                task: current.id.to_string(),
            });
        }
        seen.push(parent.clone());
        current = load_task_required(connection, &parent)?;
    }
}

/// 红线根暂停后，同一棵树的真实 Attempt 写入点统一关闭准入。
///
/// 只看自己和 `parent` 链（真正的父子关系，不看兄弟或无关任务）：任一行已有
/// `red_line.paused`（旧行没有操作 ID 也算）就返回带根 ID 的明确拒绝，供上层
/// 和普通失败分流。读失败/不存在按现有 TaskError 原样返回；父链成环是数据
/// 错误，直接报错，不兜底成「没有暂停」。
fn ensure_red_line_admission_open(connection: &Connection, task: &Task) -> Result<(), TaskError> {
    red_line_admission_root_in(connection, task).map(|_| ())
}

/// 同一条真实父链的统一走法：返回无父根；链上已有暂停或成环就拒绝。
fn red_line_admission_root_in(connection: &Connection, task: &Task) -> Result<TaskId, TaskError> {
    let mut current = task.clone();
    let mut seen = vec![current.id.clone()];
    loop {
        if current.red_line.paused.is_some() {
            return Err(TaskError::RedLineAdmissionClosed {
                root: current.id.to_string(),
            });
        }
        let Some(parent) = current.parent.clone() else {
            return Ok(current.id.clone());
        };
        if seen.contains(&parent) {
            return Err(TaskError::ParentChainCycle {
                task: task.id.to_string(),
            });
        }
        let ancestor = load_task_required(connection, &parent)?;
        seen.push(parent);
        current = ancestor;
    }
}

fn save_task(store: Option<&Store>, connection: &Connection, task: &Task) -> Result<(), TaskError> {
    let changed = connection.execute(
        "UPDATE task SET value = ?1 WHERE id = ?2",
        params![serde_json::to_string(task)?, task.id.as_str()],
    )?;
    if changed != 1 {
        return Err(TaskError::TaskNotFound(task.id.to_string()));
    }
    if let Some(store) = store {
        store.task_changed(&task.id);
    }
    Ok(())
}

type EffectRow = (String, String, i64, i64, i64, i64, i64);

fn effect_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EffectRow> {
    Ok((
        row.get::<_, String>(0)?,
        row.get::<_, String>(1)?,
        row.get::<_, i64>(2)?,
        row.get::<_, i64>(3)?,
        row.get::<_, i64>(4)?,
        row.get::<_, i64>(5)?,
        row.get::<_, i64>(6)?,
    ))
}

fn claim_effect_in(
    connection: &Connection,
    kind: EffectKind,
    now: i64,
    ordered: bool,
) -> Result<Option<EffectClaim>, TaskError> {
    // ordered 种类先只按队列位置取最前一行；它还没到期时整队都不动。
    let row = if ordered {
        connection
            .query_row(
                "SELECT key, value, seq, generation, attempts, due, since
                 FROM effect WHERE kind = ?1 ORDER BY seq LIMIT 1",
                params![kind.as_str()],
                effect_row,
            )
            .optional()?
    } else {
        connection
            .query_row(
                "SELECT key, value, seq, generation, attempts, due, since
                 FROM effect WHERE kind = ?1 AND due <= ?2 ORDER BY seq LIMIT 1",
                params![kind.as_str(), now],
                effect_row,
            )
            .optional()?
    };
    let Some((key, value, seq, generation, attempts, due, since)) = row else {
        return Ok(None);
    };
    if due > now {
        return Ok(None);
    }
    let payload: EffectPayload = serde_json::from_str(&value)?;
    if payload.kind() != kind || payload.key() != key {
        return Err(TaskError::CorruptEffect {
            kind: kind.as_str(),
            key,
        });
    }
    Ok(Some(EffectClaim {
        payload,
        key,
        seq,
        generation,
        attempts: attempts as u32,
        due,
        since,
    }))
}

fn effect_pending_in(
    connection: &Connection,
    kind: EffectKind,
    key: &str,
) -> Result<bool, TaskError> {
    let pending: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM effect WHERE kind = ?1 AND key = ?2)",
        params![kind.as_str(), key],
        |row| row.get(0),
    )?;
    Ok(pending)
}

fn stored_schema_version(conn: &Connection) -> Result<Option<u64>, TaskError> {
    let has_kv: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'kv')",
        [],
        |row| row.get(0),
    )?;
    if !has_kv {
        return Ok(None);
    }
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM kv WHERE key = ?1",
            params![SCHEMA_KEY],
            |row| row.get(0),
        )
        .optional()?;
    let Some(value) = value else {
        return Ok(None);
    };
    serde_json::from_str(&value)
        .map(Some)
        .map_err(|_| TaskError::CorruptSchema(value))
}

#[cfg(test)]
#[path = "attempt_report_tests.rs"]
mod attempt_report_tests;
#[cfg(test)]
#[path = "boot_scan_tests.rs"]
mod boot_scan_tests;
#[cfg(test)]
#[path = "effect_tests.rs"]
mod effect_tests;
#[cfg(test)]
#[path = "graph_tests.rs"]
mod graph_tests;
#[cfg(test)]
#[path = "say_tests.rs"]
mod say_tests;
#[cfg(test)]
#[path = "scope_tests.rs"]
mod scope_tests;
#[cfg(test)]
#[path = "stage_tests.rs"]
mod stage_tests;
#[cfg(test)]
#[path = "stop_tests.rs"]
mod stop_tests;
#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "work_tests.rs"]
mod work_tests;

#[cfg(test)]
#[path = "accept_many_tests.rs"]
mod accept_many_tests;

#[cfg(test)]
#[path = "ledger_tests.rs"]
mod ledger_tests;

#[cfg(test)]
#[path = "program_gate_tests.rs"]
mod program_gate_tests;

impl Store {
    /// 开跑时写这次 Attempt 解析到的角色用版；旧 Attempt 不写（None）。
    pub fn set_attempt_role(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        role: Option<crate::AttemptRole>,
    ) -> Result<(), TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, task_id)?;
        let Some(attempt) = task
            .runs
            .iter_mut()
            .flat_map(|run| run.attempts.iter_mut())
            .find(|attempt| attempt.id == attempt_id)
        else {
            return Err(TaskError::AttemptNotFound {
                task: task_id.to_string(),
                attempt: attempt_id.0,
            });
        };
        // 同一个 Attempt 只记一次：已经有记录就不覆盖（同一个 Attempt 不换版）。
        if attempt.role.is_none() {
            attempt.role = role;
            save_task(Some(self), &transaction, &task)?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// 运行开始时写规则版本/id；旧 Attempt 不写（None）。
    pub fn set_attempt_meta(
        &self,
        task_id: &TaskId,
        attempt_id: AttemptId,
        meta: Option<crate::AttemptMeta>,
    ) -> Result<(), TaskError> {
        let mut conn = self.lock()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = load_task_required(&transaction, task_id)?;
        let Some(attempt) = task
            .runs
            .iter_mut()
            .flat_map(|run| run.attempts.iter_mut())
            .find(|attempt| attempt.id == attempt_id)
        else {
            return Err(TaskError::AttemptNotFound {
                task: task_id.to_string(),
                attempt: attempt_id.0,
            });
        };
        attempt.meta = meta;
        save_task(Some(self), &transaction, &task)?;
        transaction.commit()?;
        Ok(())
    }
}

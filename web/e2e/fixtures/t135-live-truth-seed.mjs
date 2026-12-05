// T135.14m e2e 夹具：用真任务库写「今天关闭」的正式事实，覆盖跨日、无采样、停止、失败、昨天关闭。
//
// 只造任务事实和会话日志；名单/金额/阶段一律由真 serve 现算，页面不读固定回包。
// 时间按运行当天算：今天关闭的任务 closed_at 落在本地今天零点之后；跨日那条的会话事件全在昨天。
import { spawnSync } from 'node:child_process';
import { copyFile, mkdir, rename, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;

const TASKS = {
  crossDay: {
    id: 'a1000000000000000000000000000001',
    title: '跨日完成的任务',
    projectId: 'p-live-truth',
    session: '00000000-0000-4000-8000-00000000000a',
    inputTokens: 1_000_000,
    outputTokens: 0,
  },
  today: {
    id: 'a1000000000000000000000000000002',
    title: '今天完成的任务',
    projectId: null,
    session: '00000000-0000-4000-8000-00000000000b',
    inputTokens: 2_000_000,
    outputTokens: 100_000,
  },
  noSample: {
    id: 'a1000000000000000000000000000003',
    title: '没有采样的任务',
    projectId: null,
  },
  stopped: {
    id: 'a1000000000000000000000000000004',
    title: '停掉的任务',
    projectId: null,
    session: '00000000-0000-4000-8000-00000000000c',
    inputTokens: 3_000_000,
    outputTokens: 0,
  },
  failed: {
    id: 'a1000000000000000000000000000005',
    title: '失败的任务',
    projectId: 'p-live-truth',
    session: '00000000-0000-4000-8000-00000000000d',
    inputTokens: 4_000_000,
    outputTokens: 0,
  },
  yesterday: {
    id: 'a1000000000000000000000000000006',
    title: '昨天完成的任务',
    projectId: null,
    session: '00000000-0000-4000-8000-00000000000e',
    inputTokens: 5_000_000,
    outputTokens: 0,
  },
};

async function rmIfExists(file) {
  await rm(file, { force: true });
}

function quote(value) {
  return "'" + String(value).replaceAll("'", "''") + "'";
}

function reportId(taskId) {
  return 'b' + taskId.slice(1);
}

function attemptOf({ startedAt, endedAt, end, session }) {
  return {
    id: 1,
    conversation: session ?? null,
    trigger: 'launch',
    handoffs: [],
    started_at: startedAt,
    ended_at: endedAt,
    end,
  };
}

function reportOf(taskId, at, state) {
  return {
    id: reportId(taskId),
    attempt_id: 1,
    state,
    origin: 'agent',
    summary: '夹具：这一次的结论',
    question: null,
    at,
    version: 1,
  };
}

function taskOf({ id, title, projectId, createdAt, startedAt, endedAt, end, session, reportAt, reportState, acceptedAt }) {
  const report = reportAt == null ? null : reportOf(id, reportAt, reportState ?? 'ready');
  const task = {
    id,
    title,
    requirement: title + '：要做到可核对',
    dod: title + ' 的 DoD',
    cwd: '/tmp',
    project_id: projectId ?? null,
    conversation: 'kind-live-truth',
    model: { connection: 'deepseek', model: 'deepseek-flash', effort_wanted: 'high' },
    tools: [],
    write_scope: null,
    bash: false,
    worktree: false,
    worktree_state: null,
    writes: [],
    code_mode: false,
    runs: [{ id: 1, started_at: startedAt, attempts: [attemptOf({ startedAt, endedAt, end, session })] }],
    reports: report == null ? [] : [report],
    inputs: [],
    versions: [
      {
        write_scope: null,
        at: createdAt,
        source: 'task_accept',
        requirement: title + '：要做到可核对',
        dod: title + ' 的 DoD',
      },
    ],
    needs: [],
    verdicts: [],
    missing: [],
    created_at: createdAt,
  };
  if (acceptedAt != null && report != null) {
    task.acceptances = [{ version: 1, report_id: report.id, at: acceptedAt }];
  }
  return task;
}

function sessionLines({ id, at, inputTokens, outputTokens, cwd }) {
  const header = { type: 'session', version: 24, id, createdAt: at, cwd };
  const rows = [
    header,
    { type: 'turn/start', seq: 1, time: at + 1, data: { turn: 1 } },
    { type: 'step/start', seq: 2, time: at + 2, data: { step: 1, turn: 1 } },
    {
      type: 'assistant/message',
      seq: 3,
      time: at + 3,
      data: {
        turn: 1,
        step: 1,
        usage: { inputTokens, outputTokens },
        message: {
          id: 'msg-' + id,
          role: 'assistant',
          source: { kind: 'model', provider: 'deepseek', model: 'deepseek-flash' },
          content: [{ type: 'text', text: '夹具回复' }],
        },
        stream: [],
      },
    },
    { type: 'turn/end', seq: 4, time: at + 4, data: { turn: 1, reason: { kind: 'completed' } } },
  ];
  return rows.map((row) => JSON.stringify(row)).join(String.fromCharCode(10)) + String.fromCharCode(10);
}

async function seedTasks(dataDir, facts) {
  // 先写到旁路文件再改名：run 中补种子时，正在跑的 serve 还握着旧 inode。
  const db = path.join(dataDir, 'tasks.seed.sqlite');
  await copyFile(path.join(HERE, 'object-note-task.sqlite'), db);
  const rows = facts.map((task) => `INSERT INTO task (id, value) VALUES (${quote(task.id)}, ${quote(JSON.stringify(task))});`).join(String.fromCharCode(10));
  const sql = [
    'DELETE FROM task;',
    'DELETE FROM effect;',
    'DELETE FROM ledger_note;',
    rows,
  ].join(String.fromCharCode(10));
  const done = spawnSync('sqlite3', [db], { input: sql, encoding: 'utf8' });
  if (done.status !== 0) throw new Error('seed tasks failed: ' + (done.stderr || done.stdout));
  await rename(db, path.join(dataDir, 'tasks.sqlite'));
  // 正在跑的 serve 可能留下旧库的 WAL/SHM；新库不能带着旧旁路再启动。
  for (const suffix of ['-wal', '-shm', '-journal']) {
    await rm(path.join(dataDir, 'tasks.sqlite' + suffix), { force: true });
  }
}

async function seedProjects(dataDir, now) {
  const db = path.join(dataDir, 'projects.seed.sqlite');
  await rmIfExists(db);
  const sql = [
    'CREATE TABLE IF NOT EXISTS project (',
    '  id TEXT PRIMARY KEY,',
    '  name TEXT NOT NULL UNIQUE,',
    '  goal TEXT NOT NULL,',
    '  dir TEXT,',
    '  created_at INTEGER NOT NULL,',
    '  touched_at INTEGER NOT NULL DEFAULT 0,',
    "  color TEXT NOT NULL DEFAULT '',",
    "  note_text TEXT NOT NULL DEFAULT '',",
    '  note_written_at INTEGER NOT NULL DEFAULT 0',
    ');',
    `INSERT INTO project (id, name, goal, created_at, touched_at, color) VALUES ('p-live-truth', '项目甲', '看实时名单', ${now}, ${now}, '#3366ff');`,
  ].join(String.fromCharCode(10));
  const done = spawnSync('sqlite3', [db], { input: sql, encoding: 'utf8' });
  if (done.status !== 0) throw new Error('seed projects failed: ' + (done.stderr || done.stdout));
  await rename(db, path.join(dataDir, 'projects.sqlite'));
  for (const suffix of ['-wal', '-shm', '-journal']) {
    await rm(path.join(dataDir, 'projects.sqlite' + suffix), { force: true });
  }
}

export async function seedT135LiveTruth(dataDir) {
  await mkdir(path.join(dataDir, 'sessions'), { recursive: true });

  const now = Date.now();
  const midnight = new Date(now);
  midnight.setHours(0, 0, 0, 0);
  const t0 = midnight.getTime();
  const early = Math.min(now, Math.max(t0, now - 3 * MINUTE));
  const late = Math.min(now, Math.max(t0, now - 2 * MINUTE));
  const latest = Math.min(now, Math.max(t0, now - MINUTE));
  const yesterday = t0 - 30 * MINUTE;
  const accepted = (offset) => Math.min(now, Math.max(t0, offset));

  const facts = [
    // 跨日：会话请求全在昨天 23:30，Attempt 今天才结束并接受；正式关闭时间在今天。
    taskOf({
      ...TASKS.crossDay,
      createdAt: yesterday - HOUR,
      startedAt: yesterday - 10 * MINUTE,
      endedAt: accepted(early + 1_000),
      end: 'reported',
      session: TASKS.crossDay.session,
      reportAt: accepted(early),
      acceptedAt: accepted(early + 1_000),
    }),
    taskOf({
      ...TASKS.today,
      createdAt: t0 + 1,
      startedAt: accepted(late - MINUTE),
      endedAt: accepted(late),
      end: 'reported',
      session: TASKS.today.session,
      reportAt: accepted(late - 1_000),
      acceptedAt: accepted(late),
    }),
    // 无采样：正式关闭今天，但整个任务没有会话/用量。
    taskOf({
      ...TASKS.noSample,
      createdAt: t0 + 2,
      startedAt: accepted(latest - 2 * MINUTE),
      endedAt: accepted(latest - MINUTE),
      end: 'reported',
      session: null,
      reportAt: accepted(latest - MINUTE),
      acceptedAt: accepted(latest),
    }),
    // 停止：最新 Attempt 今天以 stopped 结束，没有报告/接受；阶段是待补足条件，不是完成。
    taskOf({
      ...TASKS.stopped,
      createdAt: t0 + 3,
      startedAt: accepted(latest - 2 * MINUTE),
      endedAt: accepted(latest - MINUTE),
      end: 'stopped',
      session: TASKS.stopped.session,
      reportAt: null,
      acceptedAt: null,
    }),
    // 失败：最新报告 failed，没有接受；同样不是完成。
    taskOf({
      ...TASKS.failed,
      createdAt: t0 + 4,
      startedAt: accepted(latest - 2 * MINUTE),
      endedAt: accepted(latest - MINUTE),
      end: 'reported',
      session: TASKS.failed.session,
      reportAt: accepted(latest - MINUTE),
      reportState: 'failed',
      acceptedAt: null,
    }),
    // 昨天关闭：正式关闭时间在昨天，不能算今天。
    taskOf({
      ...TASKS.yesterday,
      createdAt: yesterday - 2 * HOUR,
      startedAt: yesterday - HOUR,
      endedAt: yesterday - 30 * MINUTE,
      end: 'reported',
      session: TASKS.yesterday.session,
      reportAt: yesterday - 40 * MINUTE,
      acceptedAt: yesterday - 30 * MINUTE,
    }),
  ];

  await seedTasks(dataDir, facts);
  await seedProjects(dataDir, now);

  const sessions = [
    { id: TASKS.crossDay.session, at: yesterday, inputTokens: TASKS.crossDay.inputTokens, outputTokens: TASKS.crossDay.outputTokens },
    { id: TASKS.today.session, at: accepted(late - 2 * MINUTE), inputTokens: TASKS.today.inputTokens, outputTokens: TASKS.today.outputTokens },
    { id: TASKS.stopped.session, at: accepted(latest - 2 * MINUTE), inputTokens: TASKS.stopped.inputTokens, outputTokens: TASKS.stopped.outputTokens },
    { id: TASKS.failed.session, at: accepted(latest - 2 * MINUTE), inputTokens: TASKS.failed.inputTokens, outputTokens: TASKS.failed.outputTokens },
    { id: TASKS.yesterday.session, at: yesterday - HOUR, inputTokens: TASKS.yesterday.inputTokens, outputTokens: TASKS.yesterday.outputTokens },
  ];
  for (const session of sessions) {
    await writeFile(
      path.join(dataDir, 'sessions', session.id + '.jsonl'),
      sessionLines({ ...session, cwd: dataDir }),
    );
  }
}

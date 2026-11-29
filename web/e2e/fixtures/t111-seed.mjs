// 项目页夹具：预置项目事实与项目范围记忆（页面读的是真内核事实，只是数据先放进库里）。
// 项目 id 固定，记忆条目的 project_id 才能对上；规则由用例通过 rule_save 现写。
import { spawnSync } from 'node:child_process';
import path from 'node:path';

const T0 = 1_700_000_000_000;

const MEMORY_COLUMNS = [
  'id', 'layer', 'binding', 'scope', 'project_id', 'role_id', 'title', 'summary', 'body',
  'source_kind', 'source_ref', 'created_at', 'updated_at', 'deleted_at', 'purge_after',
  'status', 'current_revision', 'pinned', 'valid_from', 'valid_until', 'invalid_reason',
  'superseded_by', 'possibly_stale',
];

const MEMORY_SCHEMA = `CREATE TABLE memory (
  id TEXT PRIMARY KEY,
  layer TEXT NOT NULL,
  binding TEXT NOT NULL,
  scope TEXT NOT NULL,
  project_id TEXT,
  role_id TEXT,
  title TEXT NOT NULL,
  summary TEXT NOT NULL,
  body TEXT NOT NULL,
  source_kind TEXT NOT NULL,
  source_ref TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER,
  purge_after INTEGER,
  status TEXT NOT NULL,
  current_revision INTEGER NOT NULL DEFAULT 1,
  pinned INTEGER NOT NULL DEFAULT 0,
  valid_from INTEGER NOT NULL DEFAULT 0,
  valid_until INTEGER,
  invalid_reason TEXT,
  superseded_by TEXT,
  possibly_stale INTEGER NOT NULL DEFAULT 0
);`;

function runSqlite(dbPath, sql) {
  const result = spawnSync('sqlite3', [dbPath], { input: sql, encoding: 'utf8' });
  if (result.status !== 0) {
    throw new Error('sqlite3 生成项目页夹具失败：' + (result.stderr || result.stdout));
  }
}

function quote(value) {
  return "'" + String(value).replaceAll("'", "''") + "'";
}

/** 两个项目：一个带项目说明、一个有 2 条项目记忆；另一个都没有（空态对照）。 */
export const T111_PROJECT_WITH_FACTS = 'p-t111-facts';
export const T111_PROJECT_PLAIN = 'p-t111-plain';

export async function seedT111ProjectCarries(dataDir) {
  const projectsSql = [
    'CREATE TABLE project (',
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
    `INSERT INTO project (id, name, goal, dir, created_at, touched_at, color, note_text, note_written_at) VALUES (${quote(T111_PROJECT_WITH_FACTS)}, '带事实的项目', '把项目页的计数和说明读出来', NULL, ${T0}, ${T0}, '#3987e5', '等你确认授权范围', ${T0 + 2000});`,
    `INSERT INTO project (id, name, goal, dir, created_at, touched_at, color, note_text, note_written_at) VALUES (${quote(T111_PROJECT_PLAIN)}, '空项目', '还没有规则和记忆', NULL, ${T0}, ${T0 + 1000}, '#d95926', '', 0);`,
  ].join('\n');
  runSqlite(path.join(dataDir, 'projects.sqlite'), projectsSql);

  const memoryRows = [
    ['mem-t111-binding', 'about_you', 'binding', 'project', '你定的做法', '先问清楚再动手'],
    ['mem-t111-entry', 'entry', 'fallible', 'project', '上次的结论', '先看设备再报价'],
    // 个人范围、只打这个项目的标签（D189）：项目页计数也要算上。
    ['mem-t111-note', 'note', 'fallible', 'personal', 'Kind 的笔记', '这个项目先做数据'],
  ].map(([id, layer, binding, scope, title, body]) =>
    `INSERT INTO memory (${MEMORY_COLUMNS.join(',')}) VALUES (` +
    [
      quote(id), quote(layer), quote(binding), quote(scope), quote(T111_PROJECT_WITH_FACTS), 'NULL',
      quote(title), quote(''), quote(body), quote('user'), quote('u-' + id),
      String(T0), String(T0), 'NULL', 'NULL', "'active'", '1', '0', '0', 'NULL', 'NULL', 'NULL', '0',
    ].join(',') + ');',
  );
  const memorySql = [
    'PRAGMA journal_mode=WAL;',
    'CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);',
    "INSERT INTO kv VALUES ('schema_version','3'), ('version','1');",
    MEMORY_SCHEMA,
    ...memoryRows,
  ].join('\n');
  runSqlite(path.join(dataDir, 'memory.sqlite'), memorySql);
}

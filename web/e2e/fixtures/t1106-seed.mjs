// T110.6 用流程夹具：一个已知 id 的项目 + 一张检查全过、谁做都写 Kind 的流程。
// 流程 id 固定在脚本里，Kind 的回放才能照 id 建图；项目 id 固定，项目页右栏才对得上。
import { spawnSync } from 'node:child_process';
import path from 'node:path';

const T0 = 1_700_000_000_000;

/** 测试里直接用的固定 id。 */
export const T1106_PROJECT = 'p-t1106';
export const T1106_FLOW = 'flow-t1106-demo';

const FLOW_GRAPH = {
  lines: [{ id: 's1', index: 1, name: '内容运营', what: '每天一轮', color: '#1AA3BA' }],
  nodes: [
    {
      id: 'start',
      kind: 'start',
      name: '起点',
      lines: ['s1'],
      start: 'manual',
      goal: '核对定价',
      goalBy: 'kind',
    },
    {
      id: 'c1',
      kind: 'station',
      name: '收集',
      lines: ['s1'],
      who: ['Kind'],
      skills: [],
      recv: '来源清单',
      give: '对比表',
      dod: [{ text: '三家价格都有出处', auto: false }],
    },
    {
      id: 'c2',
      kind: 'station',
      name: '复核',
      lines: ['s1'],
      who: ['Kind'],
      skills: [],
      recv: '对比表',
      give: '结论',
      dod: [{ text: '结论能对上对比表', auto: false }],
    },
    {
      id: 'end',
      kind: 'end',
      name: '终点',
      lines: ['s1'],
      result: [{ name: '对比表' }],
    },
  ],
  edges: [
    { id: 'e1', source: 'start', target: 'c1', lineId: 's1' },
    { id: 'e2', source: 'c1', target: 'c2', lineId: 's1' },
    { id: 'e3', source: 'c2', target: 'end', lineId: 's1' },
  ],
};

function quote(value) {
  return "'" + String(value).replaceAll("'", "''") + "'";
}

function runSqlite(dbPath, sql) {
  const result = spawnSync('sqlite3', [dbPath], { input: sql, encoding: 'utf8' });
  if (result.status !== 0) {
    throw new Error('sqlite3 生成 T110.6 夹具失败：' + (result.stderr || result.stdout));
  }
}

/** 项目库：一个项目，名字在回放原话里出现。 */
export async function seedT1106Project(dataDir) {
  const sql = [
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
    `INSERT INTO project (id, name, goal, dir, created_at, touched_at, color, note_text, note_written_at) VALUES (${quote(T1106_PROJECT)}, '市场研究', '核对竞品公开定价', NULL, ${T0}, ${T0}, '#3987e5', '', 0);`,
  ].join('\n');
  runSqlite(path.join(dataDir, 'projects.sqlite'), sql);
}

/** 流程库：一张存过版的流程（draft=0），检查全过；谁做都写 Kind，不依赖角色夹具。 */
export async function seedT1106Flow(dataDir) {
  const graph = JSON.stringify(FLOW_GRAPH).replaceAll("'", "''");
  const sql = [
    'CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);',
    'CREATE TABLE flow (',
    '  id TEXT PRIMARY KEY, name TEXT NOT NULL, source_kind TEXT NOT NULL, source TEXT NOT NULL,',
    '  draft INTEGER NOT NULL, archived INTEGER NOT NULL, current_version INTEGER NOT NULL,',
    '  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);',
    'CREATE INDEX flow_project ON flow(id);',
    'CREATE TABLE flow_version (',
    '  flow_id TEXT NOT NULL, version INTEGER NOT NULL, schema_version INTEGER NOT NULL,',
    '  graph TEXT NOT NULL, note TEXT NOT NULL, decided_by TEXT NOT NULL, created_at INTEGER NOT NULL,',
    '  PRIMARY KEY (flow_id, version));',
    'CREATE TABLE write_receipt (',
    '  request_id TEXT PRIMARY KEY, action TEXT NOT NULL, payload TEXT NOT NULL, flow_id TEXT NOT NULL,',
    '  version INTEGER NOT NULL, created_at INTEGER NOT NULL);',
    `INSERT INTO flow (id, name, source_kind, source, draft, archived, current_version, created_at, updated_at) VALUES (${quote(T1106_FLOW)}, '内容运营', 'user', '你建的', 0, 0, 1, ${T0}, ${T0});`,
    `INSERT INTO flow_version (flow_id, version, schema_version, graph, note, decided_by, created_at) VALUES (${quote(T1106_FLOW)}, 1, 1, '${graph}', '新建', 'user', ${T0});`,
  ].join('\n');
  runSqlite(path.join(dataDir, 'flows.sqlite'), sql);
}

/** 夹具入口：项目 + 流程。 */
export async function seedT1106(dataDir) {
  await seedT1106Project(dataDir);
  await seedT1106Flow(dataDir);
}

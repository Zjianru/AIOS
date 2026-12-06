// 后台/做梦展示用例的夹具：预置两条做梦记录（一次成功带用量、一次失败带厂商原文）。
// 默认最新一次成功、更早一次失败；latestFailed 把时间对调，最新一次失败，验失败行取数。
// 只造页面要读的事实；金额仍由真服务按 usage_json + 目录价现算。
// 时间按 production 的毫秒语义写（memory store 的 now() 是毫秒）。
import { spawnSync } from 'node:child_process';
import path from 'node:path';

const quote = (value) => "'" + String(value).replaceAll("'", "''") + "'";

export function seedT135Dream(dataDir, { latestFailed = false } = {}) {
  const db = path.join(dataDir, 'memory.sqlite');
  const now = Date.now();
  const okStarted = now - (latestFailed ? 60 : 5) * 60 * 1000;
  const failStarted = now - (latestFailed ? 5 : 60) * 60 * 1000;
  const lastAttemptAt = latestFailed ? failStarted + 1000 : okStarted + 3000;
  const vendorError = '400 invalid_request_error: thinking budget 24000 is greater than max_tokens 2048';
  const usage = JSON.stringify({ inputTokens: 1_000_000, outputTokens: 0 });
  const sql = `
    CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS dream_run (
      id TEXT PRIMARY KEY,
      started_at INTEGER NOT NULL,
      ended_at INTEGER NOT NULL,
      outcome TEXT NOT NULL,
      model TEXT NOT NULL,
      usage_json TEXT NOT NULL,
      report_json TEXT NOT NULL,
      error TEXT NOT NULL DEFAULT ''
    );
    DELETE FROM dream_run;
    INSERT INTO dream_run (id, started_at, ended_at, outcome, model, usage_json, report_json, error)
      VALUES ('dream-ok', ${okStarted}, ${okStarted + 3000}, 'done', 'deepseek-flash', ${quote(usage)}, '{"effort":"high","purpose":"dream","connection":"deepseek"}', '');
    INSERT INTO dream_run (id, started_at, ended_at, outcome, model, usage_json, report_json, error)
      VALUES ('dream-fail', ${failStarted}, ${failStarted + 1000}, 'failed', 'MiniMax-M2.7', '{}', '{"effort":"high","purpose":"dream"}', ${quote(vendorError)});
    INSERT OR REPLACE INTO kv (key, value) VALUES ('dream.enabled', 'true');
    INSERT OR REPLACE INTO kv (key, value) VALUES ('dream.permit', 'true');
    INSERT OR REPLACE INTO kv (key, value) VALUES ('dream.interval_hours', '24');
    INSERT OR REPLACE INTO kv (key, value) VALUES ('dream.last_success_at', '${okStarted + 3000}');
    INSERT OR REPLACE INTO kv (key, value) VALUES ('dream.last_attempt_at', '${lastAttemptAt}');
  `;
  const done = spawnSync('sqlite3', [db], { input: sql, encoding: 'utf8' });
  if (done.status !== 0) {
    throw new Error('seed dream failed: ' + (done.stderr || done.stdout));
  }
}

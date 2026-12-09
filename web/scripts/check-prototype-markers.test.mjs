// 标记检查回归：成品缺失、成品为空、成品含实际命中标记必须分别 EXIT 非零。
// 夹具从当前 web 的完整有效源快照复制（src 与 index.html），失败原因不得来自
// 稀疏源（例如缺 src/pages）或过期的页面字符串例外。
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const webRoot = path.resolve(import.meta.dirname, '..');
const checker = path.join(webRoot, 'scripts', 'check-prototype-markers.mjs');

function makeFixture() {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'aios-markers-'));
  cpSync(path.join(webRoot, 'src'), path.join(dir, 'src'), { recursive: true });
  cpSync(path.join(webRoot, 'index.html'), path.join(dir, 'index.html'));
  return dir;
}

function withFixture(run) {
  const dir = makeFixture();
  try {
    return run(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function runChecker(cwd) {
  return spawnSync(process.execPath, [checker], { cwd, encoding: 'utf8' });
}

// 1. 缺 dist：源快照完整、干净，仍必须因成品缺失失败，且不打印完整通过。
withFixture((dir) => {
  const result = runChecker(dir);
  assert.equal(result.status, 1, 'dist 缺失必须 EXIT 1');
  assert.match(result.stderr, /成品检查失败：dist 不存在/);
  assert.ok(!result.stdout.includes('原型专属标记 0 处'), '缺成品不得报完整通过');
});

// 2. dist 存在但没有可检查的成品文件：与「缺失」各报各的原因。
withFixture((dir) => {
  mkdirSync(path.join(dir, 'dist'));
  const result = runChecker(dir);
  assert.equal(result.status, 1, '空 dist 必须 EXIT 1');
  assert.match(result.stderr, /成品检查失败：dist 里没有可检查的成品文件/);
  assert.ok(!result.stderr.includes('dist 不存在'), '空成品不得报成缺失');
});

// 3. dist 含实际命中的原型标记：只报命中，不摊到成品缺失或为空。
withFixture((dir) => {
  mkdirSync(path.join(dir, 'dist', 'assets'), { recursive: true });
  writeFileSync(
    path.join(dir, 'dist', 'assets', 'probe.js'),
    "export const probe = '原型：成品里的真实命中';\n",
  );
  const result = runChecker(dir);
  assert.equal(result.status, 1, '成品含标记必须 EXIT 1');
  assert.match(result.stderr, /dist\/assets\/probe\.js: 原型：/);
  assert.match(result.stderr, /原型专属标记 1 处（应为 0）/);
  assert.ok(!result.stderr.includes('成品检查失败'), '命中不得报成成品缺失或为空');
});

// 4. 对照：完整源 + 干净成品必须 EXIT 0，并报告源与成品的实际覆盖。
withFixture((dir) => {
  mkdirSync(path.join(dir, 'dist', 'assets'), { recursive: true });
  writeFileSync(path.join(dir, 'dist', 'assets', 'app.js'), 'export const ok = true;\n');
  const result = runChecker(dir);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /检查覆盖：src \d+ 个文件；index\.html 1 个文件；dist 1 个文件/);
  assert.match(result.stdout, /原型专属标记 0 处；页面字符串原型说明 0 处/);
});

console.log('check-prototype-markers.test.mjs: all assertions passed');

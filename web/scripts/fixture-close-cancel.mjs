// 真实内核夹具的收口与取消控制脚本：只产证据，不进产品测试。
// 用法：node --experimental-strip-types web/scripts/fixture-close-cancel.mjs [close|cancel|all]
//
// close：起真实 startKernelFixture + 一个等读端的写端，调 close，核写端先退出、dataDir 后删。
// cancel：子进程跑同一装配并等在写端上，父进程发 SIGINT，核退出码 130、无孤儿、目录已删。

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { rm } from 'node:fs/promises';
import { registerHooks } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

// e2e 的源码用打包器的无扩展名相对导入；裸 node 跑真夹具时补 .ts。
registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier.startsWith('.') && !/\.[a-z]+$/.test(specifier)) {
      try {
        return nextResolve(specifier + '.ts', context);
      } catch {
        // 不是 .ts：按原样继续。
      }
    }
    return nextResolve(specifier, context);
  },
});

const SELF = fileURLToPath(import.meta.url);
const FIXTURE = new URL('../e2e/service-fixture.ts', import.meta.url).href;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** FIFO 路径上的写端进程；进程表是取消证据本身，不是就绪信号。 */
function writersFor(fifo) {
  const found = spawnSync('pgrep', ['-f', fifo], { encoding: 'utf8' });
  if (found.status !== 0) return [];
  return found.stdout.trim().split('\n').filter(Boolean);
}

async function waitFor(check, label, timeoutMs = 60_000) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const value = check();
    if (value) return value;
    if (Date.now() > deadline) throw new Error('等不到：' + label);
    await sleep(20);
  }
}

async function normalClose() {
  const { startKernelFixture, createFifo } = await import(FIXTURE);
  const fixture = await startKernelFixture({});
  const fifo = path.join(fixture.dataDir, '.aios-gate-fifo');
  await createFifo(fifo);
  // 不 await：写端会一直等在 FIFO 上，close 正是要在这种状态下收口。
  const pending = fixture.releaseFifo(fifo, 'go\n', 60_000).then(
    () => null,
    (error) => error,
  );
  const waiting = await waitFor(() => {
    const found = writersFor(fifo);
    return found.length > 0 ? found : null;
  }, 'close 前写端等在 FIFO 上');
  console.log('[close] before writers=' + String(waiting.length) + ' pid=' + waiting[0]);
  await fixture.close();
  const after = writersFor(fifo);
  const dirRemoved = !existsSync(fixture.dataDir);
  const settlement = await pending;
  console.log('[close] after writers=' + String(after.length) + ' dataDirRemoved=' + String(dirRemoved));
  console.log('[close] pending release=' + String(settlement?.message ?? 'unexpected handshake'));
  for (const line of fixture.closeJournal) console.log('[close] ' + line);
  assert.deepEqual(after, [], 'close 后不能留写端');
  assert.equal(dirRemoved, true, 'close 后 dataDir 要删');
  assert.ok(settlement instanceof Error, '等读端的写端不能握手');
  assert.match(settlement.message, /没握手/);
  const settledAt = fixture.closeJournal.findIndex((line) => line.startsWith('close.writers-settled'));
  const removedAt = fixture.closeJournal.findIndex((line) => line.startsWith('close.dataDir-removed'));
  assert.ok(settledAt >= 0, 'close 要记录写端收口');
  assert.ok(removedAt > settledAt, '顺序：写端先退出，再删 dataDir');
  console.log('[close] order=writer-exit(' + String(settledAt) + ')->dataDir-removed(' + String(removedAt) + ')');
}

async function cancelVictim(statePath) {
  const { startKernelFixture, createFifo } = await import(FIXTURE);
  const fixture = await startKernelFixture({});
  const fifo = path.join(fixture.dataDir, '.aios-gate-fifo');
  await createFifo(fifo);
  fixture.releaseFifo(fifo, 'go\n', 60_000).catch(() => {});
  writeFileSync(statePath, JSON.stringify({ dataDir: fixture.dataDir, fifo, victim: process.pid }));
  // 保持到 SIGINT：写端子和夹具都靠信号路径收口。
  await new Promise(() => {});
}

async function cancelParent(root) {
  const statePath = path.join(root, 'cancel-state.json');
  const victim = spawn(
    process.execPath,
    ['--experimental-strip-types', SELF, 'cancel-victim', statePath],
    { stdio: 'inherit' },
  );
  const exited = new Promise((resolve) => {
    victim.once('exit', (code, signal) => resolve({ code, signal }));
  });
  const state = await waitFor(() => {
    try {
      return JSON.parse(readFileSync(statePath, 'utf8'));
    } catch {
      return null;
    }
  }, '取消 victim 的状态文件');
  const waiting = await waitFor(() => {
    const found = writersFor(state.fifo);
    return found.length > 0 ? found : null;
  }, '取消前写端等在 FIFO 上');
  console.log('[cancel] victim=' + String(state.victim) + ' writer=' + waiting[0] + ' waiting=true');
  victim.kill('SIGINT');
  const end = await exited;
  console.log('[cancel] victim exit code=' + String(end.code) + ' signal=' + String(end.signal));
  assert.equal(end.code, 130, 'SIGINT 收口后以 130 退出');
  const after = writersFor(state.fifo);
  const dirRemoved = !existsSync(state.dataDir);
  console.log('[cancel] orphan=' + String(after.length) + ' dataDirRemoved=' + String(dirRemoved));
  assert.deepEqual(after, [], '取消后不能留孤儿写端');
  assert.equal(dirRemoved, true, '取消后 dataDir 要删');
}

const mode = process.argv[2] ?? 'all';
if (mode === 'cancel-victim') {
  await cancelVictim(process.argv[3]);
} else {
  const root = mkdtempSync(path.join(tmpdir(), 'aios-fixture-close-'));
  try {
    if (mode === 'all' || mode === 'close') await normalClose();
    if (mode === 'all' || mode === 'cancel') await cancelParent(root);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
  console.log('CONTROL OK');
}

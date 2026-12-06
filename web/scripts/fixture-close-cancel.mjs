// 真实内核夹具的收口与取消控制脚本：只产证据，不进产品测试。
// 用法：node --experimental-strip-types web/scripts/fixture-close-cancel.mjs [close|cancel|abort|all]
//
// close：起真实 startKernelFixture + 一个等读端的写端。releaseFifo 同步起写端并登记，
//        调用后直接 close；closeJournal 的 writers-pending/writers-settled 证明 close
//        看到了写端，并在删 dataDir 前等它退出。
// cancel：子进程跑同一装配，写端登记后 process.send；父进程等 message、发 SIGINT、
//         等 exit，再断言退出码 130、无孤儿、目录已删。
// abort：失败路径自检。在 close 前、SIGINT 前各注入一次异常；两处 finally 都必须回收
//        serve/写端/victim，并在退出后断言无残留。注入的异常会被捕获并确认传播，脚本以 0 退出。
//
// 就绪只认事件（IPC message、子进程 exit、closeJournal）；没有定时轮询。
// 单次 deadline 只在失败兜底时用（挂住的 victim 要能杀掉收尸），不用来等就绪。

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { existsSync } from 'node:fs';
import { registerHooks } from 'node:module';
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
const START_TIMEOUT_MS = 120_000;
const EXIT_TIMEOUT_MS = 60_000;

/** 失败路径的注入标记：只有它算「按预期失败」，其它错误照常冒出。 */
class InjectedFailure extends Error {}

/** 只用于退出后的残留断言：不是就绪信号，也不拿它等写端。 */
function writersFor(fifo) {
  const found = spawnSync('pgrep', ['-f', fifo], { encoding: 'utf8' });
  if (found.status !== 0) return [];
  return found.stdout.trim().split('\n').filter(Boolean);
}

/** 单次 deadline：只给挂住的子进程兜底，不参与启动/退出判断。 */
function within(promise, ms, label) {
  let timer;
  const timeout = new Promise((resolve, reject) => {
    timer = setTimeout(() => reject(new Error('超时：' + label)), ms);
  });
  return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
}

function isRunning(child) {
  return child.pid !== undefined && child.exitCode === null && child.signalCode === null;
}

/** 只发一次 SIGINT，等退出；到点还没退再 SIGKILL，并等到 exit 收尸。 */
async function reapVictim(victim, exited, label) {
  if (isRunning(victim)) {
    console.log('[cancel] signal=SIGINT pid=' + String(victim.pid));
    victim.kill('SIGINT');
  }
  try {
    return await within(exited, EXIT_TIMEOUT_MS, label);
  } catch (error) {
    if (isRunning(victim)) victim.kill('SIGKILL');
    const end = await exited;
    console.log('[cancel] forced reap code=' + String(end.code) + ' signal=' + String(end.signal));
    throw error;
  }
}

async function normalClose({ injectFailure = false } = {}) {
  const { startKernelFixture, createFifo } = await import(FIXTURE);
  let fixture = null;
  let fifo = null;
  let pending = null;
  try {
    fixture = await startKernelFixture({});
    fifo = path.join(fixture.dataDir, '.aios-gate-fifo');
    await createFifo(fifo);
    // releaseFifo 在第一个 await 前同步 spawn 写端并登记；不 await，close 立刻能看到它。
    pending = fixture.releaseFifo(fifo, 'go\n', 60_000).then(
      () => null,
      (error) => error,
    );
    if (injectFailure) throw new InjectedFailure('close 之前注入的失败');
    await fixture.close();
  } finally {
    if (fixture) {
      // 失败路径也走这里：close 幂等，会先等登记写端退出，再停 serve/replay、删 dataDir。
      await fixture.close();
      if (pending) {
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
        const pendingAt = fixture.closeJournal.findIndex((line) => line.startsWith('close.writers-pending'));
        const settledAt = fixture.closeJournal.findIndex((line) => line.startsWith('close.writers-settled'));
        const removedAt = fixture.closeJournal.findIndex((line) => line.startsWith('close.dataDir-removed'));
        assert.ok(pendingAt >= 0, 'close 要记录看到写端');
        assert.match(fixture.closeJournal[pendingAt], /^close\.writers-pending=1$/, 'close 要看到 1 个在等写端');
        assert.ok(settledAt > pendingAt, 'close 要记录写端收口');
        assert.match(fixture.closeJournal[settledAt], /signal=SIGKILL/, '写端由 close 发 SIGKILL');
        assert.ok(removedAt > settledAt, '顺序：写端先退出，再删 dataDir');
        console.log(
          '[close] order=writers-pending(' +
            String(pendingAt) +
            ')->writers-settled(' +
            String(settledAt) +
            ')->dataDir-removed(' +
            String(removedAt) +
            ')',
        );
      }
    }
  }
}

async function cancelVictim() {
  const { startKernelFixture, createFifo } = await import(FIXTURE);
  const fixture = await startKernelFixture({});
  const fifo = path.join(fixture.dataDir, '.aios-gate-fifo');
  await createFifo(fifo);
  fixture.releaseFifo(fifo, 'go\n', 60_000).catch(() => {});
  // 写端已登记；启动就绪由父进程的 message 事件确认，不报进程表。
  process.send?.({ victim: process.pid, fifo, dataDir: fixture.dataDir });
  await new Promise(() => {});
}

async function cancelParent({ injectFailure = false } = {}) {
  const victim = spawn(
    process.execPath,
    ['--experimental-strip-types', SELF, 'cancel-victim'],
    { stdio: ['ignore', 'inherit', 'inherit', 'ipc'] },
  );
  const exited = new Promise((resolve) => {
    victim.once('exit', (code, signal) => resolve({ code, signal }));
    victim.once('error', (error) => resolve({ code: null, signal: null, error }));
  });
  let started = null;
  try {
    const first = await within(
      Promise.race([
        once(victim, 'message').then(([message]) => ({ kind: 'message', message })),
        exited.then((end) => ({ kind: 'exit', end })),
      ]),
      START_TIMEOUT_MS,
      'victim 启动信号',
    );
    if (first.kind !== 'message') {
      throw new Error(
        'victim 启动前退出：code=' +
          String(first.end.code) +
          ' signal=' +
          String(first.end.signal) +
          (first.end.error ? ' error=' + first.end.error.message : ''),
      );
    }
    started = first.message;
    console.log('[cancel] victim=' + String(started.victim) + ' fifo=' + started.fifo);
    if (injectFailure) throw new InjectedFailure('SIGINT 之前注入的失败');
  } finally {
    const end = await reapVictim(victim, exited, 'victim 退出');
    if (started) {
      const after = writersFor(started.fifo);
      const dirRemoved = !existsSync(started.dataDir);
      console.log('[cancel] victim exit code=' + String(end.code) + ' signal=' + String(end.signal));
      console.log('[cancel] orphan=' + String(after.length) + ' dataDirRemoved=' + String(dirRemoved));
      assert.equal(end.code, 130, 'SIGINT 收口后以 130 退出');
      assert.deepEqual(after, [], '取消后不能留孤儿写端');
      assert.equal(dirRemoved, true, '取消后 dataDir 要删');
    }
  }
}

async function abortMode() {
  const cases = [
    ['close', () => normalClose({ injectFailure: true })],
    ['cancel', () => cancelParent({ injectFailure: true })],
  ];
  let injected = 0;
  for (const [label, run] of cases) {
    try {
      await run();
      throw new Error('注入的失败没有传播：' + label);
    } catch (error) {
      if (!(error instanceof InjectedFailure)) throw error;
      injected += 1;
      console.log('[abort] ' + label + ' 注入失败已传播，清理与断言通过：' + error.message);
    }
  }
  assert.equal(injected, cases.length, '两处注入都应传播');
  console.log('[abort] injected=' + String(injected) + ' cleanup=verified');
  console.log('ABORT OK');
}

const mode = process.argv[2] ?? 'all';
if (mode === 'cancel-victim') {
  await cancelVictim();
} else {
  if (mode === 'all' || mode === 'close') await normalClose();
  if (mode === 'all' || mode === 'cancel') await cancelParent();
  if (mode === 'all' || mode === 'abort') await abortMode();
  console.log('CONTROL OK');
}

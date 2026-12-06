//! 测试先建的隔离 FIFO 与可取消写端。
//!
//! 写端打开 FIFO 会一直等到读端出现，所以「写入成功且退出码 0」才叫握手：
//! 读端已经到了，放行那一行已经被读走。失败或信号退出（超时、取消、无读端）
//! 都不是放行。所有子进程与隔离目录都登记，收到 SIGINT/SIGTERM 时先等写端真的
//! 退出，再跑登记的清理（含 fixture 的 dataDir），测试取消时不留孤儿。

import { spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { rmSync } from 'node:fs';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

export interface FifoExit {
  code: number | null;
  signal: NodeJS.Signals | null;
}

export interface FifoWriter {
  /** 写端子进程 pid；起了就非空。 */
  pid: number | undefined;
  /** 写端结束（成功、失败、被杀都算）；不会拒绝。 */
  done: Promise<FifoExit>;
  /** 取消：SIGKILL 并等回收。 */
  cancel: () => Promise<FifoExit>;
}

export interface IsolatedFifo {
  dir: string;
  path: string;
  dispose: () => Promise<void>;
}

const writers = new Set<ChildProcess>();
const dirs = new Set<string>();
const cleanups = new Set<() => Promise<void> | void>();
let cleanupInstalled = false;

function killWriters(): void {
  for (const child of writers) {
    try {
      child.kill('SIGKILL');
    } catch {
      // 已经退出：没有可收的。
    }
  }
  writers.clear();
}

function removeDirs(): void {
  for (const dir of dirs) {
    try {
      rmSync(dir, { recursive: true, force: true });
    } catch {
      // 已清或不可写：退出路径上尽力而为。
    }
  }
  dirs.clear();
}

let shuttingDown = false;

/** 信号收口：先等写端退出，再跑登记的清理，最后删隔离目录。 */
async function shutdown(code: number): Promise<void> {
  if (shuttingDown) return;
  shuttingDown = true;
  await settleWriters();
  for (const cleanup of [...cleanups]) {
    try {
      await cleanup();
    } catch {
      // 退出路径上尽力而为。
    }
  }
  removeDirs();
  process.exit(code);
}

function installCleanup(): void {
  if (cleanupInstalled) return;
  cleanupInstalled = true;
  process.once('exit', () => {
    // exit 处理器不能 await：只做同步兜底，等写端退出由信号路径负责。
    killWriters();
    removeDirs();
  });
  for (const signal of ['SIGINT', 'SIGTERM'] as const) {
    process.once(signal, () => {
      void shutdown(signal === 'SIGINT' ? 130 : 143);
    });
  }
}

/** 登记一个信号收口时的异步清理；返回注销函数。 */
export function registerCleanup(cleanup: () => Promise<void> | void): () => void {
  installCleanup();
  cleanups.add(cleanup);
  return () => {
    cleanups.delete(cleanup);
  };
}

/** 测试先建一个 FIFO：脚本里的 `mkfifo ... || true` 变成无害的重复名。 */
export async function createFifo(fifoPath: string): Promise<void> {
  const made = spawnSync('mkfifo', ['-m', '600', fifoPath], { encoding: 'utf8' });
  if (made.status !== 0) {
    const reason = made.stderr || made.error?.message || String(made.status);
    throw new Error(`建 FIFO 失败（${fifoPath}）：${reason}`);
  }
}

/** 一次测试自己的隔离目录 + FIFO；dispose 时连同目录一起清掉。 */
export async function isolatedFifo(prefix = 'aios-fifo-'): Promise<IsolatedFifo> {
  installCleanup();
  const dir = await mkdtemp(path.join(tmpdir(), prefix));
  dirs.add(dir);
  const fifo = path.join(dir, 'gate');
  await createFifo(fifo);
  return {
    dir,
    path: fifo,
    dispose: async () => {
      await settleWriters();
      dirs.delete(dir);
      await rm(dir, { recursive: true, force: true });
    },
  };
}

/** 起一个写端；超过 timeoutMs 没握手就 SIGKILL 并回收。 */
export function writeFifo(fifoPath: string, text = 'go\n', timeoutMs = 5000): FifoWriter {
  installCleanup();
  const child = spawn(
    'bash',
    ['-c', 'printf %s "$1" > "$2"', 'aios-fifo-writer', text, fifoPath],
    { stdio: 'ignore' },
  );
  writers.add(child);
  let cancelled = false;
  const done = new Promise<FifoExit>((resolve) => {
    const timer = setTimeout(() => {
      cancelled = true;
      try {
        child.kill('SIGKILL');
      } catch {
        // 已经退出：下面 exit 回调照常收口。
      }
    }, timeoutMs);
    child.once('exit', (code, signal) => {
      clearTimeout(timer);
      writers.delete(child);
      resolve({ code, signal });
    });
  });
  return {
    pid: child.pid,
    done,
    cancel: async () => {
      if (!cancelled) {
        cancelled = true;
        try {
          child.kill('SIGKILL');
        } catch {
          // 已经退出：done 会在 exit 回调里收口。
        }
      }
      return done;
    },
  };
}

/** 等一个写端收口：成功写入且退出 0 才算握手，否则报出退出码/信号。 */
export async function awaitHandshake(fifoPath: string, writer: FifoWriter): Promise<FifoExit> {
  const exit = await writer.done;
  if (exit.code !== 0) {
    throw new Error(
      `FIFO 放行没握手（${fifoPath}）：code=${String(exit.code)} signal=${String(exit.signal)}`,
    );
  }
  return exit;
}

/** 放行一次：成功写入且退出 0 才算握手，否则报出退出码/信号。 */
export async function releaseFifo(
  fifoPath: string,
  text = 'go\n',
  timeoutMs = 5000,
): Promise<FifoExit> {
  return awaitHandshake(fifoPath, writeFifo(fifoPath, text, timeoutMs));
}

/** 等所有在跑写端收口，再清隔离目录。 */
export async function settleWriters(): Promise<void> {
  const pending = [...writers].map(
    (child) =>
      new Promise<void>((resolve) => {
        if (child.exitCode !== null || child.signalCode !== null) {
          resolve();
          return;
        }
        child.once('exit', () => resolve());
        try {
          child.kill('SIGKILL');
        } catch {
          resolve();
        }
      }),
  );
  await Promise.all(pending);
}

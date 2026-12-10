import { execFileSync, spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';
import { observeRootWire, waitForDispatchedTaskId } from './support/root-wire';

/** 任务对话停这一轮：在途轮与在途命令都退出，回执按页面所见轮绑定，原任务还能接着做。 */

const urlOf = (fixture: { baseUrl: string; token: string }, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

/** 从 FIFO 读一个 pid：读端是子进程，deadline 到就 SIGKILL 并等 close 回收。 */
async function readFifoPid(fifoPath: string, timeoutMs = 5_000): Promise<number> {
  const child = spawn(
    'bash',
    ['-c', 'IFS= read -r line < "$1"; printf %s "$line"', 'aios-fifo-reader', fifoPath],
    { stdio: ['ignore', 'pipe', 'pipe'] },
  );
  let stdout = '';
  let stderr = '';
  child.stdout?.on('data', (chunk: Buffer) => {
    stdout += chunk.toString();
  });
  child.stderr?.on('data', (chunk: Buffer) => {
    stderr += chunk.toString();
  });
  let timer: NodeJS.Timeout | undefined;
  let timedOut = false;
  const closed = new Promise<{ code: number | null; signal: NodeJS.Signals | null }>(
    (resolve, reject) => {
      child.once('error', reject);
      child.once('close', (code, signal) => resolve({ code, signal }));
      timer = setTimeout(() => {
        timedOut = true;
        child.kill('SIGKILL');
      }, timeoutMs);
    },
  );
  try {
    const exit = await closed;
    if (timedOut) {
      throw new Error(
        `等不到 FIFO 写入（${fifoPath}，${timeoutMs}ms）：读端 pid=${String(child.pid)} 已杀并回收 code=${String(exit.code)} signal=${String(exit.signal)}`,
      );
    }
    if (exit.code !== 0) {
      throw new Error(
        `FIFO 读端退出失败（code=${String(exit.code)} signal=${String(exit.signal)}）：${stderr.trim()}`,
      );
    }
    const pid = Number(stdout.trim());
    if (!Number.isInteger(pid) || pid <= 0) {
      throw new Error(`FIFO 读到的不是 pid：${JSON.stringify(stdout)}`);
    }
    return pid;
  } finally {
    if (timer) clearTimeout(timer);
  }
}

function pgidAlive(pid: number): boolean {
  try {
    // kill -0 -pid：进程组在则以 0 退出，不在则抛错。
    execFileSync('kill', ['-0', String(-pid)], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
}

test('任务对话停止在途轮与命令：回执绑定原轮，命令退出，原任务还能接着做', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t030: 'stop' });
  const rootWire = observeRootWire(page);
  try {
    const enabled = await apiPost(request, fixture, { method: 'settings-update', bash: true });
    expect(enabled.ok()).toBeTruthy();
    const pidFile = path.join(fixture.dataDir, 'task-stop-pid');
    // 命令把 shell pid 写进 FIFO：读到数据即命令已启动，不按间隔查文件。
    execFileSync('mkfifo', [pidFile]);
    await page.goto(urlOf(fixture));
    const { sessionId } = await rootWire.waitForReady();
    const cursor = rootWire.cursor();
    await page.getByPlaceholder('和 Kind 说…').fill('用 bash 看一下 hello.txt，再慢慢做');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    // 任务身份取 Kind 根流正式的 task_accept 回执，不读会话文件轮询。
    const taskId = await waitForDispatchedTaskId(rootWire, sessionId, cursor);

    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    const stop = page.locator('[data-kind="task-stop-turn"]');
    await expect(stop).toBeVisible({ timeout: 30_000 });
    await expect(stop).toHaveAttribute('aria-label', '停下这一轮');

    let pid = 0;
    try {
      pid = await readFifoPid(pidFile, 5_000);
    } catch (error) {
      // 读端已按 deadline 杀并回收；对应这一轮命令走页面正式停入口收掉，再抛原错误。
      const cleanup = page
        .waitForResponse(
          (response) =>
            response.url().endsWith('/api') &&
            (response.request().postData() ?? '').includes('"method":"task-interrupt"'),
          { timeout: 10_000 },
        )
        .catch(() => null);
      await stop.click().catch(() => undefined);
      await cleanup;
      throw error;
    }
    expect(pid, '命令 pid 读得出来').toBeGreaterThan(0);
    expect(pgidAlive(pid), '后台命令要先起来').toBe(true);

    // ThinAgent 的第二步已经流出：回放请求已被领取，停止后“接着做”才会拿到下一行脚本。
    const pane = page.locator('[data-pane="task-conversation"]');
    await expect(pane.getByText('还在做。').first()).toBeVisible({ timeout: 30_000 });

    const interrupt = page.waitForResponse(
      (response) =>
        response.url().endsWith('/api') &&
        (response.request().postData() ?? '').includes('"method":"task-interrupt"'),
    );
    await stop.click();
    const response = await interrupt;
    const body = (await response.json()) as {
      interrupted?: boolean;
      stop?: { turn?: number; settlement?: string; jobs?: { id: string; outcome: string }[] };
    };
    expect(body.interrupted).toBe(true);
    expect(body.stop?.turn).toBe(1);
    expect(body.stop?.settlement).toBe('stopped');
    expect(body.stop?.jobs).toHaveLength(1);
    expect(body.stop?.jobs?.[0]?.outcome).toBe('terminated');
    // 正式结算（stopped + terminated）已到：独立核原进程组已经不存在，不再轮询。
    expect(pgidAlive(pid), '正式结算后原进程组已经不存在').toBe(false);
    expect(existsSync(path.join(fixture.dataDir, 'task-stop-done')), '命令收到 TERM').toBe(true);
    await expect(stop).toHaveCount(0, { timeout: 30_000 });

    // 原任务还能接着做：同一 Attempt 开下一轮，回放给第三行。
    await pane
      .getByPlaceholder('和 ThinAgent 说，它就接着做…')
      .fill('接着做');
    await pane.locator('[data-kind="task-send"]').click();
    await expect(pane.getByText('接着做完了。', { exact: false })).toBeVisible({
      timeout: 30_000,
    });
  } finally {
    await fixture.close();
  }
});

test('FIFO 读端：写端不写/不闭时按 deadline 报错并回收读端与命令', async () => {
  test.setTimeout(20_000);
  const dir = await mkdtemp(path.join(tmpdir(), 'aios-fifo-deadline-'));
  try {
    const fifoPath = path.join(dir, 'pid.fifo');
    execFileSync('mkfifo', [fifoPath]);

    // 写端从未打开：读端子进程到 deadline 被杀死并回收（close 已到）。
    const started = Date.now();
    await expect(readFifoPid(fifoPath, 250)).rejects.toThrow(
      /等不到 FIFO 写入.*已杀并回收/,
    );
    expect(Date.now() - started, '无写端时自身 deadline 内失败').toBeLessThan(2_000);

    // 写端打开但不写、不关：同上；对应命令也 SIGKILL 并等 close 回收。
    const writer = spawn(
      'bash',
      ['-c', 'exec 3>"$1"; while :; do :; done', 'aios-fifo-writer', fifoPath],
      { stdio: 'ignore' },
    );
    const writerClosed = new Promise<{ code: number | null; signal: NodeJS.Signals | null }>(
      (resolve, reject) => {
        writer.once('error', reject);
        writer.once('close', (code, signal) => resolve({ code, signal }));
      },
    );
    try {
      const openStarted = Date.now();
      await expect(readFifoPid(fifoPath, 250)).rejects.toThrow(
        /等不到 FIFO 写入.*已杀并回收/,
      );
      expect(Date.now() - openStarted, '写端不写不闭时自身 deadline 内失败').toBeLessThan(
        2_000,
      );
    } finally {
      writer.kill('SIGKILL');
      const exit = await writerClosed;
      expect(exit.signal, '写端命令已被杀并回收').toBe('SIGKILL');
    }
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

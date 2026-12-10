import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';
import { observeRootWire, waitForDispatchedTaskId } from './support/root-wire';

/** 任务对话停这一轮：在途轮与在途命令都退出，回执按页面所见轮绑定，原任务还能接着做。 */

const urlOf = (fixture: { baseUrl: string; token: string }, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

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

    const pid = Number((await readFile(pidFile, 'utf8')).trim());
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

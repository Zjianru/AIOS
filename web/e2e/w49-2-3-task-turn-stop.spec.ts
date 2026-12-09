import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

/** 任务对话停这一轮：在途轮与在途命令都退出，回执按页面所见轮绑定，原任务还能接着做。 */

const urlOf = (fixture: { baseUrl: string; token: string }, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

/** 任务库只在任务收尾时落盘；在途任务 id 从 Kind 根会话的 task_accept 回执里取。 */
async function taskIdFromRoot(fixture: { dataDir: string }): Promise<string | null> {
  const root = JSON.parse(
    await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
  ) as { sessionId: string };
  const log = await readFile(
    path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl'),
    'utf8',
  );
  const match = /已派出任务 ([0-9a-f]+)。/.exec(log);
  return match ? match[1] : null;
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
  try {
    const enabled = await apiPost(request, fixture, { method: 'settings-update', bash: true });
    expect(enabled.ok()).toBeTruthy();
    await page.goto(urlOf(fixture));
    await page.getByPlaceholder('和 Kind 说…').fill('用 bash 看一下 hello.txt，再慢慢做');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    let taskId: string | null = null;
    await expect
      .poll(
        async () => {
          taskId = await taskIdFromRoot(fixture);
          return taskId;
        },
        { timeout: 30_000 },
      )
      .not.toBeNull();

    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    const stop = page.locator('[data-kind="task-stop-turn"]');
    await expect(stop).toBeVisible({ timeout: 30_000 });
    await expect(stop).toHaveAttribute('aria-label', '停下这一轮');

    const pidFile = path.join(fixture.dataDir, 'task-stop-pid');
    await expect.poll(() => existsSync(pidFile), { timeout: 30_000 }).toBe(true);
    const pid = Number(readFileSync(pidFile, 'utf8').trim());
    expect(pgidAlive(pid), '后台命令要先起来').toBe(true);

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
    await expect.poll(() => pgidAlive(pid), { timeout: 5_000 }).toBe(false);
    expect(existsSync(path.join(fixture.dataDir, 'task-stop-done')), '命令收到 TERM').toBe(true);
    await expect(stop).toHaveCount(0, { timeout: 30_000 });

    // 原任务还能接着做：同一 Attempt 开下一轮，回放给第三行。
    const pane = page.locator('[data-pane="task-conversation"]');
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

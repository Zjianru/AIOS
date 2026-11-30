import { test, expect, type Page } from '@playwright/test';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startKernelFixture } from './service-fixture';

const TITLE = '查一下新闻归档里重复链接的判重规则和影响范围';
const FINAL = '已经上报。';

const urlOf = (fixture: { baseUrl: string; token: string }) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind';

async function send(page: Page, text: string) {
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
}

async function taskIdOf(fixture: { dataDir: string }): Promise<string> {
  for (let attempt = 0; attempt < 400; attempt += 1) {
    try {
      const root = JSON.parse(
        await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
      ) as { sessionId: string };
      const text = await readFile(
        path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl'),
        'utf8',
      );
      const match = /已派出任务 ([0-9a-f]+)。/.exec(text);
      if (match) return match[1];
    } catch {}
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  throw new Error('根会话日志里等不到 task_accept 的任务 id');
}

test('walkthrough：首页、和 Kind 说一句、开一个任务对话', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ taskResult: 'live' });
  try {
    // 首页是「现在」，不是 Kind。
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#now');
    await expect(page.locator('[data-scene-page="now"]')).toBeVisible({ timeout: 20_000 });
    await page.screenshot({ path: 'test-results/t130-home.png', fullPage: true });

    // 和 Kind 说一句：Kind 页只在对话里用。
    await page.goto(urlOf(fixture));
    await expect(page.getByPlaceholder('和 Kind 说…')).toBeVisible({ timeout: 20_000 });
    await send(page, TITLE);
    const taskId = await taskIdOf(fixture);
    for (let attempt = 0; attempt < 200; attempt += 1) {
      const response = await apiPost(request, fixture, { method: 'task-read', taskId });
      if (response.ok()) break;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    await page.goto(fixture.baseUrl + '/#taskchat:' + taskId);
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({
      timeout: 20_000,
    });
    await expect(page.locator('[data-kind="task-full-title"]')).toHaveText(TITLE, {
      timeout: 20_000,
    });
    await expect(
      page.locator('[data-pane="task-conversation"]').getByText(FINAL, { exact: true }),
    ).toHaveCount(1, { timeout: 30_000 });
    await page.screenshot({
      path: 'test-results/t130-taskchat.png',
      fullPage: true,
    });
  } finally {
    await fixture.close();
  }
});

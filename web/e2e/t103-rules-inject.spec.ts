import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

test('T103.3 规则注入 Kind 上下文', async ({ page, request }) => {
  test.setTimeout(90_000);
  const fixture = await startKernelFixture();
  try {
    const saved = await apiPost(request, fixture, {
      method: 'rule-save',
      rule: {
        id: 'g-inject',
        rev: 0,
        scope: 'global',
        category: '动作',
        target: '删除文件',
        strictness: 'ask',
        text: '删除文件先问我',
        source: '用户',
      },
    });
    expect(saved.ok()).toBe(true);
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await page.getByPlaceholder('和 Kind 说…').fill('你好');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await expect(page.locator('[data-kind="assistant-answer"]').last()).toBeVisible({ timeout: 30_000 });
    await expect(page.getByRole('button', { name: '停止', exact: true })).toHaveCount(0, { timeout: 60_000 });
    const root = JSON.parse(await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8')) as { sessionId: string };
    const events = await readFile(path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl'), 'utf8');
    expect(events).toContain('删除文件先问我');
  } finally {
    await fixture.close();
  }
});

import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

const urlOf = (fixture: { baseUrl: string; token: string }) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#settings:rules';

test('T109 设置变化推送：改规则后规则页不刷新也重读', async ({ page, request }) => {
  test.setTimeout(60_000);
  const fixture = await startKernelFixture();
  try {
    await page.goto(urlOf(fixture));
    const section = page.locator('[data-settings="rules"]');
    await expect(section).toBeVisible({ timeout: 30_000 });
    await expect(section).not.toContainText('删除文件先问我');
    const saved = await apiPost(request, fixture, {
      method: 'rule-save',
      rule: {
        id: 'r-t109', rev: 0, scope: 'global', category: '动作',
        target: '删除文件', strictness: 'ask', text: '删除文件先问我', source: '用户',
      },
    });
    expect(saved.ok()).toBe(true);
    await expect(section).toContainText('删除文件先问我', { timeout: 10_000 });
  } finally {
    await fixture.close();
  }
});

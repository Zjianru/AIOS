import { expect, test } from '@playwright/test';
import { startKernelFixture } from './service-fixture';

test('T103.3 规则卡 replay：Kind 提议→确认→source=采用的提议', async ({ page }) => {
  test.setTimeout(90_000);
  const fixture = await startKernelFixture({ t103RuleCard: true });
  try {
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await page.getByPlaceholder('和 Kind 说…').fill('加一条规则：删除文件要问我');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const card = page.locator('[data-kind="confirm-card"]').filter({ hasText: '规则' }).last();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card).toHaveAttribute('data-state', 'pending');
    await card.locator('[data-action="card-confirm"]').click();
    await expect(page.locator('[data-kind="confirm-receipt"]').last()).toContainText('规则保存了', { timeout: 30_000 });
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#settings:rules');
    await expect(page.locator('[data-settings="rules"]')).toContainText('删除文件要问我');
    await expect(page.locator('[data-settings="rules"]')).toContainText('采用的提议');
  } finally {
    await fixture.close();
  }
});

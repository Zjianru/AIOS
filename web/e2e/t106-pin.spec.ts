import { test, expect } from '@playwright/test';
import { startKernelFixture } from './service-fixture';

/** T106.7：钉旧版是用户的判断：卡第一行写明，点了才建复制版。 */
test('T106.7 钉旧版卡：第一行「这是你的判断」，确认后出现复制版', async ({ page }) => {
  const fixture = await startKernelFixture({ skillPinCard: true });
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    await page.getByPlaceholder('和 Kind 说…').fill('把 demo 的个人份先留在 v1');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const card = page.locator('[data-kind="confirm-card"]').first();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card).toContainText('这是你的判断');
    await expect(card).toContainText('这一处要留在旧版');
    await expect(card).toContainText('v1');
    await card.locator('[data-action="card-confirm"]').click();
    await expect(card).toHaveAttribute('data-state', 'done', { timeout: 20_000 });

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability:demo',
    );
    await page.locator('[data-skill-tab="versions"]').click();
    await expect(page.locator('[data-kind="skill-copy"]')).toContainText('personal · v1');
    await expect(page.locator('[data-kind="skill-copy"]')).toContainText('base v1');
    await expect(page.locator('[data-copy-undo="personal:demo"]')).toBeDisabled();
  } finally {
    await fixture.close();
  }
});

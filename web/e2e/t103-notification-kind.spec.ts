import { expect, test } from '@playwright/test';
import { startD78KernelFixture } from './service-fixture';

test.skip(!process.env.MINIMAX_API_KEY, '需要 MINIMAX_API_KEY（D78）');
test.setTimeout(120_000);

test('T103.4 通知 PageKind 卡：确认后开关进设置', async ({ page }) => {
  const fixture = await startD78KernelFixture();
  try {
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#settings:model');
    await page.locator('[data-kind="page-kind-open"]').click();
    await page.locator('[data-kind="page-kind-suggestion"]', { hasText: '打开系统通知' }).click();
    const card = page.locator('[data-kind="confirm-card"]').filter({ hasText: '系统通知' }).last();
    await expect(card).toBeVisible({ timeout: 90_000 });
    await card.locator('[data-action="card-confirm"]').click();
    await expect(page.locator('[data-kind="confirm-receipt"]').last()).toContainText('通知设置改好了', { timeout: 30_000 });
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#settings:notify');
    await expect(page.locator('[data-notify-system]')).toBeChecked({ timeout: 30_000 });
  } finally {
    await fixture.close();
  }
});

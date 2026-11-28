import { expect, test } from '@playwright/test';
import { startKernelFixture } from './service-fixture';

test('T102 右栏八块：一轮之后显示真实 token，不再占位', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  try {
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    const rail = page.locator('[data-pane="rail"]');
    await expect(rail.getByText('Kind 现在带着', { exact: true })).toBeVisible();
    await expect(rail.getByText('还没有分块估算')).toHaveCount(8);
    await page.getByPlaceholder('和 Kind 说…').fill('你好');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await expect(page.locator('[data-kind="assistant-answer"]').last()).toBeVisible({ timeout: 30_000 });
    await expect(rail.getByText('还没有分块估算')).toHaveCount(0, { timeout: 30_000 });
    await expect(rail.getByText(/token/).first()).toBeVisible();
  } finally {
    await fixture.close();
  }
});

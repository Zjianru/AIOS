import { expect, test } from '@playwright/test';
import { startKernelFixture } from './service-fixture';

test('T102 未知路由回现在：settings 死组与删掉的路由', async ({ page }) => {
  test.setTimeout(60_000);
  const fixture = await startKernelFixture();
  try {
    for (const hash of ['#settings:privacy', '#health']) {
      await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash);
      await expect(page.locator('[data-scene-page="now"]')).toBeVisible({ timeout: 30_000 });
    }
  } finally {
    await fixture.close();
  }
});

import { expect, test } from '@playwright/test';
import { startKernelFixture } from './service-fixture';

const urlOf = (fixture: { baseUrl: string; token: string }) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#settings:about';

test('T103.3 关于：确认前不能导出；导出到 ~/Downloads 并给打开位置', async ({ page }) => {
  const fixture = await startKernelFixture();
  try {
    await page.goto(urlOf(fixture));
    const section = page.locator('[data-settings="about"]');
    await expect(section).toBeVisible({ timeout: 30_000 });
    await expect(section.locator('[data-about-version]')).not.toHaveText('读取中');
    await expect(section.locator('[data-about-data-dir]')).not.toHaveText('读取中');
    await expect(section.locator('[data-about-logs]')).toContainText('monitor');
    await expect(section.locator('[data-about-license-text]')).not.toHaveText('读取中');
    await expect(section.locator('[data-diagnostics-export]')).toBeDisabled();
    await section.locator('[data-diagnostics-logs]').check();
    await section.locator('[data-diagnostics-confirm]').check();
    await section.locator('[data-diagnostics-export]').click();
    const result = section.locator('[data-diagnostics-result]');
    await expect(result).toContainText('~/Downloads', { timeout: 20_000 }).catch(async () => {
      await expect(result).toContainText('Downloads', { timeout: 20_000 });
    });
    await expect(result.locator('[data-diagnostics-open]')).toBeVisible();
  } finally {
    await fixture.close();
  }
});

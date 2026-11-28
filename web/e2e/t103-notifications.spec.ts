import { readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test } from '@playwright/test';
import { startKernelFixture } from './service-fixture';

const urlOf = (fixture: { baseUrl: string; token: string }) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#settings:notify';

test('T103.4 通知：总开关默认关，子开关默认值，权限不弹框', async ({ page }) => {
  const fixture = await startKernelFixture();
  try {
    await page.goto(urlOf(fixture));
    const section = page.locator('[data-settings="notifications"]');
    await expect(section).toBeVisible({ timeout: 30_000 });
    await expect(section.locator('[data-notify-system]')).not.toBeChecked();
    await expect(section.locator('[data-notify-decide]')).toBeChecked();
    await expect(section.locator('[data-notify-decide]')).toBeDisabled();
    await expect(section.locator('[data-notify-state]')).toContainText('总开关关');
    await section.locator('[data-notify-check]').click();
    await expect(section.locator('[data-notify-state]')).toContainText('总开关关');
    await section.locator('[data-notify-system]').click();
    await expect(section.locator('[data-notify-system]')).toBeChecked({ timeout: 20_000 });
    await expect(section.locator('[data-notify-permission]')).toHaveText('未询问');
    await expect(section.locator('[data-notify-decide]')).toBeEnabled();
    await expect(section.locator('[data-notify-know]')).toBeEnabled();
    await section.locator('[data-notify-decide]').click();
    await page.reload();
    await expect(section.locator('[data-notify-system]')).toBeChecked();
    await expect(section.locator('[data-notify-decide]')).not.toBeChecked();

    const writeNotifications = async (patch: Record<string, unknown>) => {
      const file = path.join(fixture.dataDir, 'settings.json');
      const settings = JSON.parse(await readFile(file, 'utf8')) as Record<string, any>;
      settings.notifications = { ...settings.notifications, ...patch };
      await writeFile(file, JSON.stringify(settings));
      await page.reload();
    };
    await writeNotifications({ system: true, permission: 'granted' });
    await expect(section.locator('[data-notify-permission]')).toHaveText('已授权');
    await writeNotifications({ permission: 'denied' });
    await expect(section.locator('[data-notify-permission]')).toHaveText('已拒绝');
    await writeNotifications({ system: false, permission: 'granted' });
    await expect(section.locator('[data-notify-permission]')).toHaveText('总开关关');
  } finally {
    await fixture.close();
  }
});

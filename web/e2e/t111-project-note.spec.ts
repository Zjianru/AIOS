import { test, expect } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';
import { T111_PROJECT_PLAIN, T111_PROJECT_WITH_FACTS } from './fixtures/t111-seed.mjs';

/**
 * 项目说明（D182）：Kind 写的一句说明存在项目事实里，项目项下面用正文槽显示；
 * 没有说明不显示那一行，刷新还在。真 Kind 写说明的另一条在 t111-real-key.spec.ts。
 */

const urlOf = (fixture: { baseUrl: string; token: string }, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

test('项目说明：显示在项目项下、刷新还在；没说明不显示', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t111Carries: true });
  try {
    await page.goto(urlOf(fixture, '#project:' + T111_PROJECT_WITH_FACTS));
    await expect(page.locator('[data-page="project"]')).toBeVisible({ timeout: 30_000 });
    const note = page.locator('[data-kind="project-note"]');
    await expect(note).toBeVisible({ timeout: 20_000 });
    await expect(note).toHaveText('等你确认授权范围');

    // 刷新还在（事实落库，页面从项目读接口读回）。
    await page.reload();
    await expect(page.locator('[data-kind="project-note"]')).toHaveText('等你确认授权范围', {
      timeout: 30_000,
    });

    // 没说明的项目：不显示那一行（不写空行、不写默认文案）。
    await page.goto(urlOf(fixture, '#project:' + T111_PROJECT_PLAIN));
    await expect(page.locator('[data-page="project"]')).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('[data-kind="project-note"]')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

test('项目事实变了靠推送更新：别处改项目名，项目页不刷新也跟上', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t111Carries: true });
  try {
    await page.goto(urlOf(fixture, '#project:' + T111_PROJECT_PLAIN));
    await expect(page.locator('[data-page="project"]')).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('[data-kind="project-name"]')).toContainText('空项目');

    const updated = await apiPost(request, fixture, {
      method: 'project_update',
      id: T111_PROJECT_PLAIN,
      name: '空项目改了名',
      goal: '还没有规则和记忆',
    });
    expect(updated.ok()).toBeTruthy();
    await expect(page.locator('[data-kind="project-name"]')).toContainText('空项目改了名', {
      timeout: 20_000,
    });
  } finally {
    await fixture.close();
  }
});

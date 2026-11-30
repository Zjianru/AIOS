//! T129.15：联网搜索来源写 health 后，设置页不刷新就出现「冷却到」。
//!
//! 真内核 + 真设置读口：假 Exa 回 429，Kind 这一搜把 Exa 推到冷却；
//! 设置页开着（另一个标签）收到 settings/changed 后当场重读来源行。
import { readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { test, expect, type Page } from '@playwright/test';
import { startKernelFixture, type KernelFixture } from './service-fixture';

const EXA_KEY = 'exa-search-e2e-key-0123456789';

const urlOf = (fixture: { baseUrl: string; token: string }, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

async function saveExaKeyForCooldown(page: Page, fixture: KernelFixture): Promise<void> {
  await page.goto(urlOf(fixture, '#kind'));
  await page.getByRole('button', { name: '设置', exact: true }).click();
  const section = page.locator('[data-settings="web-search"]');
  await expect(section).toBeVisible({ timeout: 20_000 });
  await section.locator('[data-web-toggle="exa"]').click();
  await expect(section.locator('[data-web-toggle="exa"]')).toHaveText('开');
  await section.locator('[data-web-host]').fill(fixture.exa!.baseUrl);
  await section.locator('[data-web-host-save]').click();
  await section.locator('[data-web-key-input]').fill(EXA_KEY);
  await section.locator('[data-web-key-save]').click();
  // 假 Exa 一直 429：这里不等「能用」，只等 key 存好。
  await expect(section).toContainText('key 已存', { timeout: 20_000 });
}

/// 把 Exa 的连败数预置成 2：下一次真实搜索失败就是第 3 次，进 10 分钟冷却。
async function seedTwoFailures(dataDir: string): Promise<void> {
  const file = path.join(dataDir, 'settings.json');
  const settings = JSON.parse(await readFile(file, 'utf8')) as {
    web_search: { health?: Record<string, unknown> };
  };
  settings.web_search.health = {
    exa: { failures: 2, cooldownUntil: 0, lastFailure: null },
  };
  await writeFile(file, JSON.stringify(settings));
}

test('搜索来源冷却：设置页开着，429 之后不刷新出现「冷却到」', async ({ page, context }) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ t014Search: true, fakeExa: true, fakeExaRateLimited: true });
  try {
    await saveExaKeyForCooldown(page, fixture);
    await seedTwoFailures(fixture.dataDir);

    // 设置页单独开一个标签，停在联网搜索来源清单上。
    const settingsPage = await context.newPage();
    await settingsPage.goto(urlOf(fixture, '#settings:model'));
    const section = settingsPage.locator('[data-settings="web-search"]');
    await expect(section).toBeVisible({ timeout: 20_000 });
    await expect(section).toContainText('Exa', { timeout: 20_000 });
    await expect(section).not.toContainText('冷却到');

    // Kind 搜一次：假 Exa 429，第 3 次失败进冷却；页面不刷新。
    await page.goto(urlOf(fixture, '#kind'));
    await page.getByPlaceholder('和 Kind 说…').fill('帮我搜一下 AIOS 的原生工具');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await expect(page.locator('[data-kind="assistant-answer"]').last()).toContainText(
      '（T014.7 e2e 回放）搜到了',
      { timeout: 90_000 },
    );
    await expect(page.getByRole('button', { name: '停止', exact: true })).toHaveCount(0, {
      timeout: 60_000,
    });
    expect((fixture.exa?.requests() ?? []).length, 'Kind 这一搜真的打到假 Exa').toBeGreaterThanOrEqual(2);

    await expect(section).toContainText('冷却到', { timeout: 20_000 });
  } finally {
    await fixture.close();
  }
});

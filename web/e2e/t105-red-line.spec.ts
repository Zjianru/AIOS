/**
 * T105：总任务两条红线（D155/D160/D175）的端到端。
 *
 * 两层图夹具直接预置任务库：work/task-read 全部由真内核现算（不 page.route 假造内核响应）。
 * 总任务 → 3 个子任务，其中一个再拆 2 个：叶子 4 个、关 1 个 → 做到 1/4；再拆一个 → 1/5。
 * 单派任务没有分步 → 「没分步」。
 */

import { test, expect } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

const urlOf = (fixture: { baseUrl: string; token: string }, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

test('T105 两层图：做到 1/4、单派没分步、线在卡上', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t105TwoLayer: 4 });
  try {
    await page.goto(urlOf(fixture, '#now'));
    const card = page
      .locator('[data-kind="now-advancing-card"]')
      .filter({ hasText: '两层图' })
      .first();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card.locator('[data-kind="now-progress"]')).toHaveText('做到 1/4');
    // 线：上限 $5、时间线一成多（默认 33% 绿）；卡上写出两条线各用掉几成。
    await expect(card).toHaveAttribute('data-zone', 'green');
    const line = card.locator('[data-kind="now-line"]');
    await expect(line).toContainText('变黄 33%');
    await expect(line).toContainText('变红 67%');
    await expect(line).toContainText('时间线');
    await expect(line).toContainText('花费');

    const single = page
      .locator('[data-kind="now-advancing-card"]')
      .filter({ hasText: '单派的一件事' })
      .first();
    await expect(single).toBeVisible();
    await expect(single.locator('[data-kind="now-progress"]')).toHaveText('没分步');
    await expect(page.getByText('还需', { exact: false })).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

test('T105 两层图：再拆一个后分母变 5', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t105TwoLayer: 5 });
  try {
    await page.goto(urlOf(fixture, '#now'));
    const card = page
      .locator('[data-kind="now-advancing-card"]')
      .filter({ hasText: '两层图' })
      .first();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card.locator('[data-kind="now-progress"]')).toHaveText('做到 1/5');
  } finally {
    await fixture.close();
  }
});

test('T105 D175：改设置默认阈值，没单独改过的在跑任务当场变', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t105TwoLayer: 4 });
  try {
    await page.goto(urlOf(fixture, '#now'));
    const card = page
      .locator('[data-kind="now-advancing-card"]')
      .filter({ hasText: '两层图' })
      .first();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card).toHaveAttribute('data-zone', 'green');

    // 改设置「执行」默认：33/67 → 10/67。页面不刷新，靠 settings/changed 推着重读。
    const updated = await apiPost(request, fixture, {
      method: 'exec-lines-update',
      yellowPct: 10,
      redPct: 67,
    });
    expect(updated.ok()).toBeTruthy();
    await expect(card).toHaveAttribute('data-zone', 'yellow', { timeout: 15_000 });
    await expect(card.locator('[data-kind="now-line"]')).toContainText('变黄 10%');
    await expect(card.locator('[data-kind="now-line"]')).toContainText('黄');
  } finally {
    await fixture.close();
  }
});

test('T105 设置›执行：默认阈值和两个开关能保存并回读', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({});
  try {
    await page.goto(urlOf(fixture, '#settings:exec'));
    const section = page.locator('[data-kind="exec-settings"]');
    await expect(section).toBeVisible({ timeout: 30_000 });
    const yellow = page.locator('[data-kind="yellow-pct"]');
    await expect(yellow).toHaveValue('33');
    await yellow.fill('20');
    await yellow.blur();
    await expect(yellow).toHaveValue('20');
    const red = page.locator('[data-kind="red-pct"]');
    await expect(red).toHaveValue('67');
    // 两个开关：默认变色开、提醒关；点了存下去，刷新后还是新值。
    await page.locator('[data-kind="line-notify"]').click();
    await page.reload();
    await expect(page.locator('[data-kind="yellow-pct"]')).toHaveValue('20');
    await expect(page.locator('[data-kind="line-notify"]')).toHaveAttribute('aria-checked', 'true');
  } finally {
    await fixture.close();
  }
});

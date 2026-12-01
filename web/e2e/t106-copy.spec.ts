import { test, expect } from '@playwright/test';
import { startKernelFixture } from './service-fixture';

/** T106.6：Kind 出 skill_copy_change 确认卡；点了才建复制版并记新一版，撤销回原件。 */
test('T106.6 复制版改动卡：确认后版本+1，撤销回上一版', async ({ page }) => {
  const fixture = await startKernelFixture({ skillCopyCard: true });
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    await page.getByPlaceholder('和 Kind 说…').fill('把 demo 的正文改掉');
    await page.getByRole('button', { name: '发送', exact: true }).click();

    const card = page.locator('[data-kind="confirm-card"]').first();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card).toContainText('把 demo 的正文改掉');
    await expect(card).toContainText('SKILL.md');
    await expect(card).toContainText('还没有；点确认会先建这一处的复制版');
    await card.locator('[data-action="card-confirm"]').click();
    await expect(card).toHaveAttribute('data-state', 'done', { timeout: 20_000 });
    await expect(card).toHaveAttribute('data-receipt', 'success');

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability:demo',
    );
    await expect(page.locator('[data-kind="skill-detail"]')).toBeVisible({ timeout: 20_000 });
    await page.locator('[data-skill-tab="versions"]').click();
    await expect(page.locator('[data-kind="skill-copy"]')).toContainText('personal · v2');
    await expect(page.locator('[data-kind="skill-copy"]')).toContainText('把正文改成「改过的正文」');
    await expect(page.locator('[data-kind="skill-copy"]')).toContainText('SKILL.md');

    // 原文还在复制版里；撤销最近一次改动，复制版撤到没有改动就删掉。
    await page.locator('[data-copy-undo="personal:demo"]').click();
    await expect(page.locator('[data-copy-undo-notice]')).toContainText('复制版删掉了');
    await expect(page.locator('[data-kind="skill-versions"]')).toContainText('还没有复制版');
  } finally {
    await fixture.close();
  }
});

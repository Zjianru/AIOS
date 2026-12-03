//! 真模型 MiniMax：团队页说一句要什么样的人，Kind 起草档案并出 team_onboard 卡；
//! 用户点入职后名册出现这个人。没有 MINIMAX_API_KEY 时跳过（不 mock）。
import { expect, test } from '@playwright/test';
import { startD78KernelFixture } from './service-fixture';

test.skip(!process.env.MINIMAX_API_KEY, '需要 MINIMAX_API_KEY（D78）');
test.setTimeout(300_000);

test('真 MiniMax：团队页招一个人，入职后进名册', async ({ page }) => {
  const fixture = await startD78KernelFixture();
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team',
    );
    await expect(page.locator('[data-kind="team-page"]')).toBeVisible({ timeout: 60_000 });
    await page.locator('[data-kind="new-role"]').click();
    await page
      .locator('[data-kind="new-role-sentence"]')
      .fill('招一个帮我查竞品定价、把结果写成对比表的人');
    await page.locator('[data-kind="new-role-draft-submit"]').click();

    const draft = page.locator('[data-kind="new-role-draft"]');
    try {
      await expect(draft).toBeVisible({ timeout: 180_000 });
    } catch (error) {
      const dialog = await page.locator('[data-kind="new-role-dialog"]').innerText();
      throw new Error('Kind 没有出 team_onboard 卡；对话框：' + dialog.slice(0, 3000));
    }
    await expect(page.locator('[data-kind="new-role-name"]')).not.toHaveValue('');
    await page.locator('[data-kind="new-role-onboard"]').click();

    await expect(page.locator('[data-kind="team-row"]')).toHaveCount(1, { timeout: 60_000 });
    await expect(page.locator('[data-kind="team-row"]')).toContainText('空着');
  } finally {
    await fixture.close();
  }
});

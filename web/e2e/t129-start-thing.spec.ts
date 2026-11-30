import { test, expect } from '@playwright/test';
import { startKernelFixture } from './service-fixture';

/** T129.9：工作页「交给 Kind 一件事」= 一个输入框 + 发给 Kind；不再让人选档。 */
test('交给 Kind 一件事：发给 Kind 直接进 Kind 对话，不选档', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({});
  try {
    const url = fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#work';
    await page.goto(url);
    await page.getByRole('button', { name: '交给 Kind 一件事' }).click();
    await expect(page.getByRole('heading', { name: '交给 Kind 一件事' })).toBeVisible();
    // 不再有分档卡。
    await expect(page.getByText('这次按哪档做')).toHaveCount(0);
    await expect(page.getByText('配对档')).toHaveCount(0);
    await page
      .getByPlaceholder('例如：把这周的会议纪要整理成一页')
      .fill('把这周的会议纪要整理成一页');
    await page.getByRole('button', { name: '发给 Kind' }).click();
    await expect(page).toHaveURL(/#kind/);
    await expect(page.getByText('把这周的会议纪要整理成一页').first()).toBeVisible({
      timeout: 30_000,
    });
  } finally {
    await fixture.close();
  }
});

import { expect, test } from '@playwright/test';
import { startKernelFixture } from './service-fixture';

test('T107 旧任务页删掉：#task 打开任务对话，不出现地铁线/这件事的账', async ({ page }) => {
  test.setTimeout(60_000);
  const fixture = await startKernelFixture();
  try {
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#task:no-such-task');
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({ timeout: 30_000 });
    await expect(page.getByText('这件事的账')).toHaveCount(0);
    await expect(page.getByText('地铁线')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

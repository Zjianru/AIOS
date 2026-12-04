//! T110.9 真 MiniMax：跟流程页 Kind 说「把内容运营导出给同事」，出 share_export 卡；
//! 确认后文件落到 ~/Downloads。没有 MINIMAX_API_KEY 时跳过（不 mock）。
import { readdir } from 'node:fs/promises';
import path from 'node:path';

import { expect, test } from '@playwright/test';
import { startD78KernelFixture } from './service-fixture';

test.skip(!process.env.MINIMAX_API_KEY, '需要 MINIMAX_API_KEY（D78）');
test.setTimeout(420_000);

test('真 MiniMax：把内容运营导出给同事，卡上确认后文件落到 Downloads', async ({
  page,
}, testInfo) => {
  const fixture = await startD78KernelFixture({ t1106: true });
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow',
    );
    await expect(page.locator('[data-kind="flow-row"]')).toHaveCount(1, {
      timeout: 60_000,
    });
    await page.locator('[data-kind="page-kind-open"]').click();
    await page.locator('[data-kind="page-kind-input"]').fill('把内容运营导出给同事');
    await page.locator('[data-kind="page-kind-send"]').click();

    const card = page.locator('[data-kind="confirm-card"]').last();
    try {
      await expect(card).toBeVisible({ timeout: 300_000 });
    } catch (error) {
      const body = await page.locator('body').innerText();
      throw new Error('Kind 没有出导出卡；页面：' + body.slice(0, 4000));
    }
    await expect(card).toContainText('内容运营');
    await expect(card).toContainText('文件');
    await expect(card).toContainText('带了什么');
    await card.screenshot({ path: testInfo.outputPath('00-export-card.png') });
    await card.locator('[data-action="card-confirm"]').click();

    const receipt = page.locator('[data-kind="confirm-receipt"]').last();
    await expect(receipt).toContainText('导出好了', { timeout: 120_000 });
    await receipt.screenshot({ path: testInfo.outputPath('01-export-receipt.png') });

    const downloads = path.join(fixture.homeDir ?? fixture.dataDir, 'Downloads');
    const files = (await readdir(downloads)).filter((name) => name.endsWith('.aios'));
    expect(files).toHaveLength(1);
    expect(files[0]).toContain('内容运营');
  } finally {
    await fixture.close();
  }
});

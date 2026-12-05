import { test, expect } from '@playwright/test';
import { startKernelFixture } from './service-fixture';
import { waitForKindReady } from './support/kind-ready';

/** 工作页「交给 Kind 一件事」= 一个输入框 + 发给 Kind；不再让人选档。 */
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

/** Kind 忙（一轮还在跑）时发送失败：字留在框里不丢；恢复后再发就进对话。 */
test('Kind 忙时字留在框里：失败不丢，恢复后再发进对话', async ({ page }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ slowMs: 6000 });
  const url = (hash: string) =>
    fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;
  const text = '把这周的会议纪要整理成一页';
  try {
    // 先让 Kind 跑一轮长回答，停止按钮可见 = 正在忙。
    await page.goto(url('#kind'));
    await waitForKindReady(page);
    await page.getByPlaceholder('和 Kind 说…').fill('先讲一个长一点的故事');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await expect(page.getByRole('button', { name: '停止', exact: true })).toBeVisible({
      timeout: 30_000,
    });

    // 忙的时候去工作页交一件事；这次发送在传输层失败，走「字留在框里」分支。
    await page.goto(url('#work'));
    await page.getByRole('button', { name: '交给 Kind 一件事' }).click();
    await page.getByPlaceholder('例如：把这周的会议纪要整理成一页').fill(text);
    let aborted = false;
    const failSend = async (route: import('@playwright/test').Route) => {
      let isSend = false;
      try {
        const body = JSON.parse(route.request().postData() ?? '{}') as { method?: string };
        isSend = body.method === 'send';
      } catch {
        isSend = false;
      }
      if (!aborted && isSend) {
        aborted = true;
        await route.abort();
        return;
      }
      await route.continue();
    };
    await page.route(/\/api(\?|$)/, failSend);
    await page.getByRole('button', { name: '发给 Kind' }).click();
    await expect(page.getByRole('heading', { name: '交给 Kind 一件事' })).toBeVisible();
    await expect(page.getByPlaceholder('例如：把这周的会议纪要整理成一页')).toHaveValue(text);
    await expect(page.getByText('没发出去')).toBeVisible();
    expect(aborted, '确实拦到一次 send').toBe(true);

    // 恢复后同一条发出去：进 Kind 对话，原话出现在会话里。
    await page.unroute(/\/api(\?|$)/);
    await page.getByRole('button', { name: '发给 Kind' }).click();
    await expect(page).toHaveURL(/#kind/);
    await expect(page.getByText(text).first()).toBeVisible({ timeout: 60_000 });
  } finally {
    await fixture.close();
  }
});

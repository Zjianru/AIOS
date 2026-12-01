import { test, expect } from '@playwright/test';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { startKernelFixture } from './service-fixture';

/**
 * 结果卡「改了 N 个文件 +a −b」：点开就地弹浮框，每个文件一份差异。
 *
 * 真 serve + 真任务：Kind 派写任务，ThinAgent 真改 hello.txt；浮框的差异来自
 * task-delivery 的同一份开始快照对比，不是页面自己从工具事件算的。
 */

test('结果卡改动行：点开浮框看到文件差异（Office 只说改了）', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t030: 'write' });
  try {
    const url =
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind';
    await page.goto(url);
    await page.getByPlaceholder('和 Kind 说…').fill('把 hello.txt 的判重改成按 url');
    await page.getByRole('button', { name: '发送', exact: true }).click();

    const card = page.locator('[data-kind="task-result"][data-state="review"]').last();
    await expect(card).toBeVisible({ timeout: 60_000 });
    const changed = card.locator('[data-kind="task-diff"]');
    await expect(changed).toContainText('改了 1 个文件 +1 −0');

    await changed.click();
    const pop = page.locator('[data-kind="task-diff-pop"]');
    await expect(pop).toBeVisible();
    await expect(pop).toContainText('和任务开始时比');

    const file = pop.locator('[data-kind="task-diff-file"]');
    await expect(file).toHaveCount(1);
    await expect(file).toHaveAttribute('data-path', 'hello.txt');
    await expect(file).toContainText('hello.txt');
    await expect(file).toContainText('url: https://example.com/1');
    await expect(pop).not.toContainText('Office 文件');

    // 关掉浮框后改动行仍在，卡上没有另列文件清单。
    await page.keyboard.press('Escape');
    await expect(pop).toBeHidden();
    await expect(card.locator('[data-kind="task-diff"]')).toContainText('改了 1 个文件');

    // 交付后再改工作树：浮框读交付时定下的那份（D197 ④），不跟工作树走。
    await writeFile(
      path.join(fixture.dataDir, 'hello.txt'),
      'hello from fixture\nurl: https://example.com/1\nafter delivery\n',
    );
    await writeFile(path.join(fixture.dataDir, 'later.txt'), 'later\n');
    await changed.click();
    const frozen = page.locator('[data-kind="task-diff-pop"]');
    await expect(frozen).toBeVisible();
    const frozenFiles = frozen.locator('[data-kind="task-diff-file"]');
    await expect(frozenFiles).toHaveCount(1);
    await expect(frozenFiles).toHaveAttribute('data-path', 'hello.txt');
    await expect(frozen).not.toContainText('later.txt');
    await expect(frozen).not.toContainText('after delivery');
    await expect(card.locator('[data-kind="task-diff"]')).toContainText('改了 1 个文件 +1 −0');
  } finally {
    await fixture.close();
  }
});

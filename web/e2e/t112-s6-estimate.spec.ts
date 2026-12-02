import { test, expect } from '@playwright/test';
import { startKernelFixture } from './service-fixture';
import { eventsOf, sendKindMessage, summaryContext, urlOf } from './support/t112-compact';

/**
 * T112.S6：压缩后那一刻右栏/圈的 used 是压缩后估算，页面必须照实说；下一条带 usage
 * 的回答到了再换回服务商报的数。这张卡的选项说明不出内部说法，动作身份带卡的 callId。
 *
 * 真内核（aios-dev + aios-replay）：压缩、事件、页面都是真的，回放只给模型流。
 * 窗口 30000，长回答约 7k 估算 token，summary 的 usage 是 20000（压缩前 67%）。
 */

test('T112.S6.1 压缩后估算：页脚和弹层写「估算」，下一条回答后换回服务商报的数', async ({
  page,
  request,
}) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ t112Compress: 'button', contextWindow: 30000 });
  try {
    await page.goto(urlOf(fixture));
    const rail = page.locator('[data-block="carrying"]');
    await expect(rail).toBeVisible();

    await sendKindMessage(page, '先聊一段，把上下文撑起来。');
    await sendKindMessage(page, '再来一句。');
    await page.locator('[data-kind="context-meter"]').click();
    const popover = page.locator('[data-kind="context-popover"]');
    await expect(popover).toBeVisible();
    await popover.locator('[data-kind="compact"]').click();

    const { context } = await summaryContext(request, fixture);
    const usedText = context.used.toLocaleString('en-US');
    await expect(rail.locator('[data-context-used]')).toHaveAttribute(
      'data-context-used',
      String(context.used),
    );
    const footer = rail.locator('footer');
    await expect(footer).toHaveText(
      '已用 ' + usedText + ' 是压缩后按字数估的，Kind 下一次回答后换成服务商报的数。',
    );

    // 圈弹层同一句：这一行是「已用（压缩后估算）」。
    await page.keyboard.press('Escape');
    await page.locator('[data-kind="context-meter"]').click();
    await expect(popover).toBeVisible();
    const usedRow = popover.locator('[data-context-row="used"]');
    await expect(usedRow).toContainText('已用（压缩后估算）');
    await expect(usedRow).toContainText(usedText);
    await page.keyboard.press('Escape');

    // 刷新从日志重建：最后一条带 usage 的是成功的压缩 summary，仍然是估算。
    await page.reload();
    await expect(rail).toBeVisible();
    await expect(page.locator('[data-kind="answer"]')).toHaveCount(2, { timeout: 30_000 });
    await expect(rail.locator('footer')).toContainText('是压缩后按字数估的');
    await page.locator('[data-kind="context-meter"]').click();
    await expect(popover).toBeVisible();
    await expect(popover.locator('[data-context-row="used"]')).toContainText('已用（压缩后估算）');
    await page.keyboard.press('Escape');

    // 下一条带 usage 的回答到了：页脚和弹层都换回服务商报的数。
    await sendKindMessage(page, '压缩后再说一句。');
    const events = await eventsOf(request, fixture);
    const lastAnswer = [...events]
      .reverse()
      .find((event) => event.type === 'assistant/message' && event.data.usage);
    expect(lastAnswer).toBeTruthy();
    const usage = lastAnswer!.data.usage as {
      inputTokens?: number;
      cacheReadTokens?: number;
      cacheWriteTokens?: number;
    };
    const providerUsed =
      (usage.inputTokens ?? 0) + (usage.cacheReadTokens ?? 0) + (usage.cacheWriteTokens ?? 0);
    await expect(rail.locator('[data-context-used]')).toHaveAttribute(
      'data-context-used',
      String(providerUsed),
    );
    await expect(rail.locator('footer')).toContainText('是服务商报的，以它为准。');
    await expect(rail.locator('footer')).not.toContainText('压缩后按字数估的');
    await page.locator('[data-kind="context-meter"]').click();
    await expect(popover).toBeVisible();
    await expect(popover.locator('[data-context-row="used"]')).toContainText('已用');
    await expect(popover.locator('[data-context-row="used"]')).not.toContainText('压缩后估算');
  } finally {
    await fixture.close();
  }
});

test('T112.S6.3/S6.4 压缩卡：选项说明照普通按钮，动作 command_id 带这张卡的 callId', async ({
  page,
  request,
}) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t112Compress: 'card', contextWindow: 30000 });
  try {
    await page.goto(urlOf(fixture));
    const rail = page.locator('[data-block="carrying"]');
    await expect(rail).toBeVisible();

    await sendKindMessage(page, '先聊一段，把上下文撑起来。');
    await sendKindMessage(page, '现在压缩');
    const card = page
      .locator('[data-kind="confirm-card"]')
      .filter({ hasText: '现在压缩' })
      .last();
    await expect(card).toBeVisible({ timeout: 30_000 });

    // S6.3：选项说明只说和圈里的按钮一样，不出「内核路径」。
    const option = card.locator('[data-action="card-option"]');
    await expect(option).toContainText('和输入框下圈里的「现在压缩」一样。');
    await expect(option).not.toContainText('内核路径');

    await card.locator('[data-action="card-confirm"]').click();
    const { events } = await summaryContext(request, fixture);
    const starts = events.filter((event) => event.type === 'compaction/start');
    expect(starts).toHaveLength(1);
    const commandId = String(starts[0]!.data.sourceCommandId ?? '');
    // S6.4：不再是同一会话共用的 kind-compact-{pid}-{session}，带上这张卡的 callId。
    expect(commandId.startsWith('kind-compact-')).toBe(true);
    expect(commandId.endsWith('-call-t112-compact')).toBe(true);
  } finally {
    await fixture.close();
  }
});

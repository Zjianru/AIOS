import { test, expect } from '@playwright/test';
import { startKernelFixture } from './service-fixture';
import { setModelContextWindow } from './support/model-window';
import {
  contextOf,
  eventsOf,
  percentText,
  sendKindMessage as send,
  summaryContext,
  urlOf,
} from './support/t112-compact';

/**
 * T112.S4：Kind 说「现在压缩」出 D118 确认卡；取消不压；确认后右栏/圆环在压缩完成
 * 瞬间一起变小（不等下一条 assistant）。圈里的按钮照旧直接压，不出卡。
 * T112.S6 在同一夹具上补压缩后估算说法与卡动作身份。
 *
 * 真内核（aios-dev + aios-replay）：压缩、事件、页面都是真的，回放只给模型流。
 * 窗口 30000、长回答约 7k 估算 token；summary 的 usage 是 20000，压缩前 67%。
 * 24000 是自动压缩点（S5 起触发跟随服务商用量），手动压缩场景要停在它下面。
 */

test('T112.S4 压缩卡：Kind 说现在压缩出卡，取消不压', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t112Compress: 'card' });
  try {
    await setModelContextWindow(request, fixture, 30000);
    await page.goto(urlOf(fixture));
    const rail = page.locator('[data-block="carrying"]');
    await expect(rail).toBeVisible();

    await send(page, '先聊一段，把上下文撑起来。');
    await send(page, '现在压缩');
    const before = await contextOf(page);
    expect(before.used).toBe(20000);
    expect(before.window).toBe(30000);
    expect(before.percent).toBe(percentText(20000, 30000));
    expect(before.ringPercent).toBe(before.percent);

    const card = page
      .locator('[data-kind="confirm-card"]')
      .filter({ hasText: '现在压缩' })
      .last();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card).toContainText('把较早的对话换成一份摘要');
    await card.locator('[data-action="card-dismiss"]').click();
    await expect(card).toContainText('你点了「暂不」，什么都没执行', { timeout: 30_000 });

    // 取消不压：日志里没有压缩，右栏/圆环的数一个都不动。
    const events = await eventsOf(request, fixture);
    expect(events.some((event) => event.type === 'compaction/summary')).toBe(false);
    expect(events.some((event) => event.type === 'compaction/end')).toBe(false);
    const after = await contextOf(page);
    expect(after.used).toBe(before.used);
    expect(after.percent).toBe(before.percent);
    expect(after.ringPercent).toBe(before.ringPercent);
  } finally {
    await fixture.close();
  }
});

test('T112.S4 压缩卡：确认后右栏和圆环在压缩完成瞬间一起小（不等下一条 assistant）', async ({
  page,
  request,
}) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t112Compress: 'card' });
  try {
    await setModelContextWindow(request, fixture, 30000);
    await page.goto(urlOf(fixture));
    const rail = page.locator('[data-block="carrying"]');
    await expect(rail).toBeVisible();

    await send(page, '先聊一段，把上下文撑起来。');
    await send(page, '现在压缩');
    const before = await contextOf(page);
    expect(before.percent).toBe(percentText(20000, 30000));

    const card = page
      .locator('[data-kind="confirm-card"]')
      .filter({ hasText: '现在压缩' })
      .last();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await card.locator('[data-action="card-confirm"]').click();

    // 压缩完成（compaction/end）时页面就用 summary.context 缩；不等下一句回答。
    const { events, summary, context } = await summaryContext(request, fixture);
    expect(context.used).toBeLessThan(before.used);
    expect(context.window).toBe(30000);
    expect(
      events.some((event) => event.seq > summary.seq && event.type === 'assistant/message'),
      '确认压缩后不该再发模型请求',
    ).toBe(false);

    await expect(rail.locator('[data-context-used]')).toHaveAttribute(
      'data-context-used',
      String(context.used),
    );
    await expect(rail.locator('[data-context-window]')).toHaveAttribute('data-context-window', '30000');
    const percent = percentText(context.used, context.window);
    await expect(rail.locator('[data-context-percent]')).toHaveAttribute('data-context-percent', percent);
    await expect(page.locator('[data-kind="context-meter"]')).toHaveAttribute(
      'data-context-percent',
      percent,
    );

    const divider = page.locator('[data-kind="compaction"]').last();
    await expect(divider).toBeVisible({ timeout: 30_000 });
    await expect(divider).toHaveAttribute('data-compaction-before-used', '20000');
    await expect(divider).toHaveAttribute('data-compaction-after-used', String(context.used));
    await expect(divider).toHaveAttribute('data-compaction-after-window', '30000');
    await expect(divider.locator('button')).toContainText(
      '占用 ' + percentText(20000, 30000) + ' → ' + percent,
    );

    // 刷新：ready 从服务那份压缩后 context 恢复，分隔条从日志重建，数不漂。
    await page.reload();
    await expect(rail).toBeVisible();
    await expect(rail.locator('[data-context-used]')).toHaveAttribute(
      'data-context-used',
      String(context.used),
    );
    await expect(page.locator('[data-kind="compaction"]').last()).toHaveAttribute(
      'data-compaction-after-used',
      String(context.used),
    );
  } finally {
    await fixture.close();
  }
});

test('T112.S4 圈里的按钮：直接压、不出卡，右栏和圆环一起小', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t112Compress: 'button' });
  try {
    await setModelContextWindow(request, fixture, 30000);
    await page.goto(urlOf(fixture));
    const rail = page.locator('[data-block="carrying"]');
    await expect(rail).toBeVisible();

    await send(page, '先聊一段，把上下文撑起来。');
    await send(page, '再来一句。');
    const before = await contextOf(page);
    expect(before.percent).toBe(percentText(20000, 30000));

    await page.locator('[data-kind="context-meter"]').click();
    const popover = page.locator('[data-kind="context-popover"]');
    await expect(popover).toBeVisible();
    await popover.locator('[data-kind="compact"]').click();
    // 圈里的按钮直接压：整条路径没有确认卡。
    await expect(page.locator('[data-kind="confirm-card"]')).toHaveCount(0);

    const { events, summary, context } = await summaryContext(request, fixture);
    expect(context.used).toBeLessThan(before.used);
    expect(
      events.some((event) => event.seq > summary.seq && event.type === 'assistant/message'),
      '按钮压缩后不该再发模型请求',
    ).toBe(false);

    await expect(rail.locator('[data-context-used]')).toHaveAttribute(
      'data-context-used',
      String(context.used),
    );
    const percent = percentText(context.used, context.window);
    await expect(rail.locator('[data-context-percent]')).toHaveAttribute('data-context-percent', percent);
    await expect(page.locator('[data-kind="context-meter"]')).toHaveAttribute(
      'data-context-percent',
      percent,
    );

    const divider = page.locator('[data-kind="compaction"]').last();
    await expect(divider).toBeVisible({ timeout: 30_000 });
    await expect(divider).toHaveAttribute('data-compaction-after-used', String(context.used));
    await expect(divider.locator('button')).toContainText(
      '占用 ' + percentText(20000, 30000) + ' → ' + percent,
    );
  } finally {
    await fixture.close();
  }
});

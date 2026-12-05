import { test, expect, type APIRequestContext } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';
import { setModelContextWindow } from './support/model-window';

async function waitForBootstrap(page: import('@playwright/test').Page) {
  // 首屏 refreshStats() 是异步的：它和 turn/end 触发的刷新是两次独立请求，
  // 首屏那次（turns=0/contextUsed=0）可能后到并覆盖新值，压缩按钮就一直禁用。
  // 模型名从演示占位换成目录名 = 首屏那次 status 已经落地，此时再发消息。
  await expect(page.locator('[data-kind="model-picker"]')).toContainText(/DeepSeek V4/, {
    timeout: 30_000,
  });
}

async function openAndSend(page: import('@playwright/test').Page, fixture: KernelFixture, text: string) {
  await waitForBootstrap(page);
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送' }).click();
  await expect(page.getByText('（T007 e2e 假回放）').last()).toBeVisible({ timeout: 30_000 });
}

async function followEvents(request: APIRequestContext, fixture: KernelFixture) {
  const response = await apiPost(request, fixture, { method: 'follow', lastSeq: 0 });
  return (await response.json()).events as {
    type: string;
    seq: number;
    data: Record<string, unknown>;
  }[];
}

/// T007.8 清单 6：手动压缩 → 对话里出现分隔线，点开看摘要。
test('手动压缩：分隔线出现，点开是摘要', async ({ page, request }) => {
  // 记忆工具进了 Kind 工具表后请求估算更大：窗口放大，避免这一轮结束先自动压缩。
  // T135.13b：T135.7 起每轮窗口按模型设置解析，--context-window 只影响启动/重开时的
  // 初始窗口（ready/status）；压窗改走模型设置（目录里仍是 1M，页面/压缩必须用这里设的窗口）。
  const fixture = await startKernelFixture({ highUsage: true });
  try {
    await setModelContextWindow(request, fixture, 100000);
    await page.goto(`${fixture.baseUrl}/?token=${encodeURIComponent(fixture.token)}#kind`);
    await openAndSend(page, fixture, '写点东西，我要手动压缩');
    // 等这一轮真的结束：压缩按钮在该轮跑着时是禁用的、文案也不同。
    await expect(page.getByRole('button', { name: '停止', exact: true })).toHaveCount(0, { timeout: 60_000 });
    // T012.9：压缩入口在输入框下的上下文圆环里。
    await page.locator('[data-kind="context-meter"]').click();
    const compact = page.locator('[data-kind="compact"]');
    await expect(compact).toBeEnabled({ timeout: 15_000 });
    await compact.click();
    // 先等压缩事件到（分隔线来自 live 事件），再读一次日志断言 summary；
    // 点击后立刻 follow 会抢在落盘之前。
    const divider = page.locator('[data-kind="compaction"]').last();
    await expect(divider).toBeVisible({ timeout: 20_000 });
    const events = await followEvents(request, fixture);
    expect(events.filter((event) => event.type === 'compaction/summary').length).toBeGreaterThanOrEqual(1);
    await expect(divider.getByText('你手动', { exact: false })).toBeVisible();
    // T112.S4：手动压缩在 compaction/end 就用 summary.context 显示「压缩后」，不等下一次请求。
    const summary = [...events].reverse().find((event) => event.type === 'compaction/summary') as
      | { data: { context?: { used: number; window: number } } }
      | undefined;
    expect(summary?.data.context, 'summary 要带压缩后 context').toBeTruthy();
    await expect(divider.locator('button')).toContainText('占用');
    await expect(divider).toHaveAttribute(
      'data-compaction-after-used',
      String(summary!.data.context!.used),
    );
    await divider.getByRole('button').click();
    await expect(divider.getByText('（T007 e2e 假回放）', { exact: false })).toBeVisible();
  } finally {
    await fixture.close();
  }
});

/// T007.8 清单 6：自动压缩 → 分隔线出现（快满了，自动），点开是摘要。
test('自动压缩：分隔线出现', async ({ page, request }) => {
  const fixture = await startKernelFixture({ highUsage: true });
  try {
    await setModelContextWindow(request, fixture, 5000);
    await page.goto(`${fixture.baseUrl}/?token=${encodeURIComponent(fixture.token)}#kind`);
    await openAndSend(page, fixture, '先把上下文撑大');
    await openAndSend(page, fixture, '再发一条，触发自动压缩');
    const events = await followEvents(request, fixture);
    expect(events.filter((event) => event.type === 'compaction/summary').length).toBeGreaterThanOrEqual(1);
    const divider = page.locator('[data-kind="compaction"]').last();
    await expect(divider).toBeVisible({ timeout: 30_000 });
    await expect(divider.getByText('快满了，自动', { exact: false })).toBeVisible();
    // T010.4：前=摘要请求 context÷窗口、后=压缩后第一条 assistant/message context÷窗口（窗口来自模型设置）。
    await expect(divider.getByText(/占用 \d+% → \d+%/)).toBeVisible();
  } finally {
    await fixture.close();
  }
});

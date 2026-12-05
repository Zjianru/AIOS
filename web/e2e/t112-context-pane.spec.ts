import { test, expect, type Page, type APIRequestContext } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';
import { setModelContextWindow } from './support/model-window';

/**
 * T112.S2：Kind 右栏、圆环、压缩分隔条只读同一份 context 事实。
 *
 * 真内核（aios-dev + aios-replay）：ready 和 assistant/message 都由内核算；
 * 页面不另存百分比、不用 70/90 阈值；窗口取内核预算，不拿模型目录的窗口现配。
 */

const urlOf = (fixture: { baseUrl: string; token: string }) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind';

function percentText(used: number, window: number): string {
  if (!(window > 0) || used <= 0) return '0%';
  const percent = (used / window) * 100;
  if (percent < 1) return '不到 1%';
  return Math.min(100, Math.round(percent)) + '%';
}

/** 分隔条的口径：不截到 100%（5000 窗口夹具里上下文本就比窗口大）。 */
function pairPercentText(used: number, window: number): string {
  if (!(window > 0)) return '0%';
  return Math.round((used / window) * 100) + '%';
}

function contextTokens(usage: unknown): number {
  if (!usage || typeof usage !== 'object') return 0;
  const row = usage as Record<string, unknown>;
  const value = (name: string) => (typeof row[name] === 'number' ? (row[name] as number) : 0);
  return value('inputTokens') + value('cacheReadTokens') + value('cacheWriteTokens');
}

/** 捕获页面自己那条 WebSocket 的 ready 帧；刷新后还会再推一条。 */
function captureReady(page: Page): () => unknown[] {
  const frames: unknown[] = [];
  page.on('websocket', (socket) => {
    socket.on('framereceived', (frame) => {
      try {
        const data = JSON.parse(String(frame.payload)) as { type?: string; context?: unknown };
        if (data.type === 'ready' && data.context) frames.push(data.context);
      } catch {
        // 非 JSON 帧不归这里。
      }
    });
  });
  return () => frames;
}

async function eventsOf(request: APIRequestContext, fixture: KernelFixture) {
  const response = await apiPost(request, fixture, { method: 'follow', lastSeq: 0 });
  return (await response.json()).events as {
    type: string;
    seq: number;
    data: Record<string, unknown>;
  }[];
}

async function send(page: Page, text: string) {
  const answers = page.locator('[data-kind="answer"]');
  const before = await answers.count();
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
  await expect(answers).toHaveCount(before + 1, { timeout: 60_000 });
  await expect(page.getByRole('button', { name: '停止', exact: true })).toHaveCount(0, { timeout: 60_000 });
}

async function railSnapshot(rail: import('@playwright/test').Locator) {
  const attr = async (selector: string, name: string) =>
    (await rail.locator(selector).first().getAttribute(name)) ?? '';
  const tokens: string[] = [];
  const blocks = rail.locator('button[data-context-block]');
  for (let index = 0; index < (await blocks.count()); index += 1) {
    tokens.push((await blocks.nth(index).getAttribute('data-context-block-tokens')) ?? '');
  }
  return {
    used: await attr('[data-context-used]', 'data-context-used'),
    window: await attr('[data-context-window]', 'data-context-window'),
    percent: await attr('[data-context-percent]', 'data-context-percent'),
    estimated: await attr('[data-context-estimated]', 'data-context-estimated'),
    compactAt: await attr('[data-context-compact-at]', 'data-context-compact-at'),
    maxOutput: await attr('[data-context-max-output]', 'data-context-max-output'),
    tokens,
  };
}

test('T112.S2 右栏/圆环同源：与 ready、assistant contextParts 同数，刷新不漂移', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  try {
    const readyFrames = captureReady(page);
    await page.goto(urlOf(fixture));
    const rail = page.locator('[data-block="carrying"]');
    await expect(rail).toBeVisible();
    await expect.poll(() => readyFrames().length).toBeGreaterThan(0);
    const ready = readyFrames()[0] as { used: number; window: number; compactAt?: number; maxOutput?: number };
    const ring = page.locator('[data-kind="context-meter"]');

    // 首屏：右栏顶和圆环同一份 ready。
    await expect(rail.locator('[data-context-used]')).toHaveAttribute('data-context-used', String(ready.used));
    await expect(rail.locator('[data-context-window]')).toHaveAttribute('data-context-window', String(ready.window));
    await expect(rail.locator('[data-context-percent]')).toHaveAttribute(
      'data-context-percent',
      percentText(ready.used, ready.window),
    );
    await expect(ring).toHaveAttribute('data-context-percent', percentText(ready.used, ready.window));

    await send(page, '你好');
    await expect(rail).toHaveAttribute('data-context-has-sections', 'true', { timeout: 30_000 });
    const events = await eventsOf(request, fixture);
    const assistant = [...events]
      .reverse()
      .find((event) => event.type === 'assistant/message' && event.data.contextParts) as
      | { data: { contextParts: Record<string, unknown> } }
      | undefined;
    expect(assistant).toBeTruthy();
    const parts = assistant!.data.contextParts as {
      used: number;
      window: number;
      compactAt?: number;
      maxOutput?: number;
      estimated?: number;
      sections: { key: string; tokens: number; count?: number; items?: { label: string; tokens?: number }[] }[];
    };

    // 右栏的 used/window/estimated/compactAt/maxOutput 与事件里的同一份逐项。
    await expect(rail.locator('[data-context-used]')).toHaveAttribute('data-context-used', String(parts.used));
    await expect(rail.locator('[data-context-window]')).toHaveAttribute('data-context-window', String(parts.window));
    await expect(rail.locator('[data-context-estimated]')).toHaveAttribute(
      'data-context-estimated',
      String(parts.estimated ?? ''),
    );
    await expect(rail.locator('[data-context-compact-at]')).toHaveAttribute(
      'data-context-compact-at',
      String(parts.compactAt ?? ''),
    );
    await expect(rail.locator('[data-context-max-output]')).toHaveAttribute(
      'data-context-max-output',
      String(parts.maxOutput ?? ''),
    );
    await expect(rail.locator('[data-context-percent]')).toHaveAttribute(
      'data-context-percent',
      percentText(parts.used, parts.window),
    );
    await expect(ring).toHaveAttribute('data-context-percent', percentText(parts.used, parts.window));

    // 八块逐项：按钮顺序、token、展开 items 都来自 sections。
    const blocks = rail.locator('button[data-context-block]');
    await expect(blocks).toHaveCount(parts.sections.length);
    for (let index = 0; index < parts.sections.length; index += 1) {
      const section = parts.sections[index];
      await expect(blocks.nth(index)).toHaveAttribute('data-context-block', section.key);
      await expect(blocks.nth(index)).toHaveAttribute('data-context-block-tokens', String(section.tokens));
    }
    // DoD1：色条八块 / 差额 / 空着 / 压缩点之后都在，竖线一条；八块 + 差额 = used。
    const segmentKeys = await rail
      .locator('[data-context-segment]')
      .evaluateAll((nodes) => nodes.map((node) => node.getAttribute('data-context-segment')));
    for (const key of ['basic', 'capability', 'role', 'memory', 'material', 'annotations', 'history', 'toolResults']) {
      expect(segmentKeys).toContain(key);
    }
    if (parts.compactAt !== undefined) {
      expect(segmentKeys).toContain('free');
      expect(segmentKeys).toContain('reserved');
    }
    const domTokens = await blocks.evaluateAll((nodes) =>
      nodes.map((node) => Number(node.getAttribute('data-context-block-tokens') ?? 0)),
    );
    const blockSum = domTokens.reduce((total, tokens) => total + tokens, 0);
    if (parts.estimated !== undefined) expect(blockSum).toBe(parts.estimated);
    if (parts.used > (parts.estimated ?? 0)) {
      const gap = Number(
        await rail.locator('[data-context-difference]').getAttribute('data-context-difference'),
      );
      expect(blockSum + gap).toBe(parts.used);
      expect(segmentKeys).toContain('gap');
    } else {
      await expect(rail.locator('[data-context-difference]')).toHaveCount(0);
    }

    const withItems = parts.sections.find((section) => (section.items?.length ?? 0) > 0);
    expect(withItems).toBeTruthy();
    await rail.locator('button[data-context-block="' + withItems!.key + '"]').click();
    const detail = rail.locator('[data-context-block-detail="' + withItems!.key + '"]');
    await expect(detail).toBeVisible();
    await expect(detail).toContainText(withItems!.items![0].label);
    if (withItems!.count !== undefined) {
      await expect(detail.locator('[data-context-block-count]')).toHaveAttribute(
        'data-context-block-count',
        String(withItems!.count),
      );
    }

    // 压缩点竖线在色条里；有 compactAt 就有。
    if (parts.compactAt !== undefined) {
      await expect(rail.locator('[data-context-compact-line]')).toHaveCount(1);
    }

    // 圆环弹层：已用 / 到这里自动压缩 / 窗口 + 压缩点，同一个数。
    await ring.click();
    const popover = page.locator('[data-kind="context-popover"]');
    await expect(popover).toBeVisible();
    await expect(popover.locator('[data-context-row="used"]')).toContainText(parts.used.toLocaleString('en-US'));
    if (parts.compactAt !== undefined) {
      await expect(popover.locator('[data-context-row="compact-at"]')).toContainText(
        parts.compactAt.toLocaleString('en-US'),
      );
      await expect(popover.locator('[data-context-compact-line]')).toHaveCount(1);
    }
    await expect(popover.locator('[data-context-row="window"]')).toContainText(
      parts.window.toLocaleString('en-US'),
    );
    await page.keyboard.press('Escape');

    // 刷新：ready 从同一份日志恢复，右栏八块/数字不漂移。
    const beforeReload = await railSnapshot(rail);
    const readyBefore = readyFrames().length;
    await page.reload();
    await expect(rail).toBeVisible();
    await expect.poll(() => readyFrames().length).toBeGreaterThan(readyBefore);
    await expect(rail).toHaveAttribute('data-context-has-sections', 'true');
    const afterReload = await railSnapshot(rail);
    expect(afterReload).toEqual(beforeReload);
    await expect(ring).toHaveAttribute('data-context-percent', beforeReload.percent);
  } finally {
    await fixture.close();
  }
});

test('T112.S2 窗口取内核预算不假报；圆环按压缩点提醒；分隔条同源且刷新不丢', async ({ page, request }) => {
  test.setTimeout(180_000);
  // 模型目录里的窗口是 1M；模型设置把这一轮窗口压到 5000：页面必须显示 5000，
  // 不能拿目录现配。T135.13b：T135.7 起压窗走模型设置，--context-window 只影响启动/重开时的
  // 初始窗口（ready/status）。
  const fixture = await startKernelFixture({ highUsage: true });
  try {
    await setModelContextWindow(request, fixture, 5000);
    const readyFrames = captureReady(page);
    await page.goto(urlOf(fixture));
    const rail = page.locator('[data-block="carrying"]');
    const ring = page.locator('[data-kind="context-meter"]');
    await expect(rail).toBeVisible();
    await send(page, '先把上下文撑大');
    await expect(page.getByRole('button', { name: '停止', exact: true })).toHaveCount(0, { timeout: 60_000 });
    await expect(rail.locator('[data-context-window]')).toHaveAttribute('data-context-window', '5000');
    await expect(ring).toHaveAttribute('data-context-percent', '90%');
    await expect(ring).toHaveAttribute('data-context-warning', 'true');
    expect(await ring.getAttribute('class')).toContain('text-wait');
    expect(await ring.getAttribute('class')).not.toContain('text-fail');

    await send(page, '再发一条，触发自动压缩');
    const divider = page.locator('[data-kind="compaction"]').last();
    await expect(divider).toBeVisible({ timeout: 30_000 });
    const beforeUsed = Number(await divider.getAttribute('data-compaction-before-used'));
    const beforeWindow = Number(await divider.getAttribute('data-compaction-before-window'));
    const afterUsed = Number(await divider.getAttribute('data-compaction-after-used'));
    const afterWindow = Number(await divider.getAttribute('data-compaction-after-window'));
    expect(beforeUsed).toBeGreaterThan(0);
    expect(beforeWindow).toBe(5000);
    expect(afterUsed).toBeGreaterThan(0);
    expect(afterWindow).toBe(5000);

    // 分隔条前后数来自日志：前 = compaction/summary 的 usage + 同一窗口；
    // 后 = summary 自带的压缩后 context（T112.S4：压缩完成瞬间就有，不等下一条 assistant）。
    const events = await eventsOf(request, fixture);
    const summary = [...events].reverse().find((event) => event.type === 'compaction/summary');
    expect(summary).toBeTruthy();
    expect(beforeUsed).toBe(contextTokens(summary!.data.usage));
    const summaryContext = summary!.data.context as { used: number; window: number } | undefined;
    expect(summaryContext, 'summary 要带压缩后 context').toBeTruthy();
    expect(afterUsed).toBe(summaryContext!.used);
    expect(afterWindow).toBe(summaryContext!.window);
    await expect(divider.locator('button')).toContainText(
      '占用 ' + pairPercentText(beforeUsed, beforeWindow) + ' → ' + pairPercentText(afterUsed, afterWindow),
    );

    // 这一轮随后的 assistant/message 仍把右栏/圆环带到它自己的实际用量（同一份 context）。
    const next = events.find(
      (event) =>
        event.seq > summary!.seq &&
        event.type === 'assistant/message' &&
        (event.data.contextParts as { used?: number } | undefined)?.used !== undefined,
    );
    expect(next).toBeTruthy();
    const nextParts = next!.data.contextParts as { used: number; window: number };
    await expect(rail.locator('[data-context-used]')).toHaveAttribute('data-context-used', String(nextParts.used));
    await expect(rail.locator('[data-context-window]')).toHaveAttribute('data-context-window', String(nextParts.window));
    await expect(ring).toHaveAttribute('data-context-percent', percentText(nextParts.used, nextParts.window));

    // 刷新：分隔条的前后 used/window 从日志重建，不丢也不变成百分比。
    await page.reload();
    await expect(rail).toBeVisible();
    await expect(page.locator('[data-kind="compaction"]').last()).toBeVisible({ timeout: 30_000 });
    const again = page.locator('[data-kind="compaction"]').last();
    await expect(again).toHaveAttribute('data-compaction-before-used', String(beforeUsed));
    await expect(again).toHaveAttribute('data-compaction-before-window', String(beforeWindow));
    await expect(again).toHaveAttribute('data-compaction-after-used', String(afterUsed));
    await expect(again).toHaveAttribute('data-compaction-after-window', String(afterWindow));
    await expect(again.locator('button')).toContainText(
      '占用 ' + pairPercentText(beforeUsed, beforeWindow) + ' → ' + pairPercentText(afterUsed, afterWindow),
    );
  } finally {
    await fixture.close();
  }
});

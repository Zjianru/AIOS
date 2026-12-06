import { expect, test, type APIRequestContext } from '@playwright/test';
import { createServer } from 'node:http';

import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * 主会话的一次失败尝试在厂商边界已经报过用量：零内容块、只报 50/3，六次重试
 * 用尽后这一轮照旧失败。监控的每日柱、模型排行、Token/花费 KPI 都读同一份
 * MonitorSnapshot，金额和请求数来自会话日志里的 assistant/attempt，不是页面自算。
 */

type AnyJson = Record<string, any>;

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

type Event = { type: string; seq: number; data: AnyJson };

async function call<T = AnyJson>(
  fixture: KernelFixture,
  request: APIRequestContext,
  body: unknown,
): Promise<T> {
  const response = await apiPost(request, fixture, body as AnyJson);
  if (!response.ok()) throw new Error(await response.text());
  return (await response.json()) as T;
}

/** 零内容块、只报用量的厂商回包：适配器先交 usage 帧，再报空响应错误。 */
function emptyContentUsageSse(): string {
  return (
    'event: message_start\n' +
    'data: ' +
    JSON.stringify({
      type: 'message_start',
      message: {
        id: 'msg-attempt-usage',
        type: 'message',
        role: 'assistant',
        model: 'deepseek-flash',
        content: [],
        usage: { input_tokens: 50, output_tokens: 1 },
      },
    }) +
    '\n\n' +
    'event: message_delta\n' +
    'data: ' +
    JSON.stringify({
      type: 'message_delta',
      delta: { stop_reason: 'end_turn' },
      usage: { output_tokens: 3 },
    }) +
    '\n\n' +
    'event: message_stop\n' +
    'data: ' +
    JSON.stringify({ type: 'message_stop' }) +
    '\n\n'
  );
}

interface Vendor {
  url: string;
  posts: number;
  close: () => Promise<void>;
}

async function startVendor(): Promise<Vendor> {
  let posts = 0;
  const server = createServer((request, response) => {
    if (request.method !== 'POST') {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ data: [] }));
      return;
    }
    request.resume();
    request.on('end', () => {
      posts += 1;
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      response.end(emptyContentUsageSse());
    });
  });
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => resolve());
  });
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('厂商 mock 没拿到端口');
  return {
    get url() {
      return 'http://127.0.0.1:' + String(address.port);
    },
    get posts() {
      return posts;
    },
    close: () =>
      new Promise<void>((resolve, reject) =>
        server.close((error) => (error ? reject(error) : resolve())),
      ),
  };
}

async function allEvents(fixture: KernelFixture, request: APIRequestContext): Promise<Event[]> {
  const response = await call<{ events?: Event[] }>(fixture, request, {
    method: 'follow',
    lastSeq: 0,
  });
  return response.events ?? [];
}

async function waitTurn(fixture: KernelFixture, request: APIRequestContext, turn: number) {
  await expect
    .poll(
      async () =>
        (await allEvents(fixture, request)).some(
          (event) => event.type === 'turn/end' && event.data.turn === turn,
        ),
      { timeout: 120_000 },
    )
    .toBe(true);
}

test('监控分项含失败尝试用量：日柱、模型排行与 Token KPI 同数', async ({ page, request }) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture();
  const vendor = await startVendor();
  try {
    await call(fixture, request, {
      method: 'connection-save',
      id: 'vendor',
      name: 'vendor',
      model: 'deepseek-flash',
      endpoint: vendor.url,
      apiKey: 'test-key',
      preset: 'deepseek',
      models: [{ id: 'deepseek-flash', priceInput: 2, priceOutput: 3 }],
    });
    await call(fixture, request, {
      method: 'session-model-select',
      connection: 'vendor',
      model: 'deepseek-flash',
      effortWanted: 'high',
    });
    await call(fixture, request, {
      method: 'send',
      requestId: 'failed-attempt-usage',
      content: '这一轮会失败，但厂商已经报过用量',
      delivery: 'follow-up',
    });
    await waitTurn(fixture, request, 1);
    expect(vendor.posts, '六次重试各一次出站，没有静默复用').toBe(6);

    const snapshot = await call<AnyJson>(fixture, request, {
      method: 'monitor-snapshot',
      range: 'today',
      timezone: 'Asia/Shanghai',
    });
    const expected = (300 * 2 + 18 * 3) / 1e6;
    const row = (snapshot.models as AnyJson[]).find(
      (item) => item.key === 'deepseek-flash' && !item.isDream,
    );
    expect(row, '模型排行一行').toBeTruthy();
    expect(row!.requests).toBe(6);
    expect(row!.inputTokens).toBe(300);
    expect(row!.outputTokens).toBe(18);
    expect(Number(row!.costUsd)).toBeCloseTo(expected, 12);
    expect(row!.unpriced).toBe(false);

    const day = (snapshot.days as AnyJson[]).find((item) => item.requests === 6);
    expect(day, '当天日组').toBeTruthy();
    expect(day!.inputTokens).toBe(300);
    expect(day!.outputTokens).toBe(18);
    expect(Number(day!.costUsd)).toBeCloseTo(expected, 12);
    const kind = (day!.groups as AnyJson[]).find((group) => group.label === 'Kind 对话');
    expect(kind, 'Kind 日组').toBeTruthy();
    expect(Number(kind!.costUsd)).toBeCloseTo(expected, 12);
    expect(snapshot.rings.tokens).toBe(318);
    expect(Number(snapshot.rings.costUsd)).toBeCloseTo(expected, 12);

    await page.setViewportSize({ width: 1440, height: 1100 });
    await page.goto(urlOf(fixture, '#monitor?tab=cost'));
    await expect(page.locator('[data-kind="cost-daily"]')).toBeVisible({ timeout: 30_000 });
    const dayBar = page.locator('[data-kind="cost-day"][data-day="' + day!.day + '"]');
    await expect(dayBar).toHaveAttribute('title', /请求 6/);
    const rank = page.locator('[data-kind="rank-row"]').filter({ hasText: 'deepseek-flash' });
    await expect(rank).toBeVisible();
    await expect(rank).toContainText('×6');
    await expect(rank).toContainText('$0.001');
    const tokenKpi = page.locator('[data-kind="kpi"]').filter({ hasText: 'Token' });
    await expect(tokenKpi).toContainText('318');
    await expect(tokenKpi).toContainText('输入 300');
    await expect(tokenKpi).toContainText('输出 18');
    const spendKpi = page.locator('[data-kind="kpi"]').filter({ hasText: '花费' });
    await expect(spendKpi).toContainText('$0.001');
    await page.screenshot({ path: 'test-results/t13514an-d190-monitor-1440.png' });

    await page.setViewportSize({ width: 640, height: 900 });
    await page.reload();
    await expect(page.locator('[data-kind="cost-daily"]')).toBeVisible({ timeout: 30_000 });
    await expect(
      page.locator('[data-kind="cost-day"][data-day="' + day!.day + '"]'),
    ).toHaveAttribute('title', /请求 6/);
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth,
    );
    expect(overflow, '没有横向溢出').toBeLessThanOrEqual(0);
    await page.screenshot({ path: 'test-results/t13514an-d190-monitor-640.png' });
  } finally {
    await vendor.close();
    await fixture.close();
  }
});

import { expect, test, type APIRequestContext, type Page, type WebSocket } from '@playwright/test';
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

type WireEvent = { type: string; seq: number; data: AnyJson };
type WireFrame = { type?: string; event?: WireEvent; url?: string };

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

interface Wire {
  frames: WireFrame[];
  waitFor(
    match: (frame: WireFrame) => boolean,
    label: string,
    timeoutMs?: number,
  ): Promise<WireFrame>;
}

/**
 * 旁听页面自己连的根 WS：在页面脚本之前给 WebSocket 挂一个只读帧记录器，把每条帧送回
 * Node。和 t13514ah-bg-facts.spec.ts 的 installWire 同一做法：根连接在 goto 时就连上，
 * 先开页面、等 ready 再发，短回合的 turn/end 不会漏在连接之前；等待由帧触发，不另发
 * follow，也不按固定间隔查文件。
 */
async function installRootWire(page: Page): Promise<Wire> {
  const frames: WireFrame[] = [];
  const waiters: {
    match: (frame: WireFrame) => boolean;
    resolve: (frame: WireFrame) => void;
    timer: ReturnType<typeof setTimeout>;
  }[] = [];
  await page.exposeFunction('__aiosWireFrame', (url: string, payload: string) => {
    if (url.includes('task=') || url.includes('monitor=')) return;
    let frame: WireFrame;
    try {
      frame = JSON.parse(payload) as WireFrame;
    } catch {
      return;
    }
    frames.push({ ...frame, url });
    for (let index = waiters.length - 1; index >= 0; index -= 1) {
      if (!waiters[index].match(frame)) continue;
      clearTimeout(waiters[index].timer);
      const waiter = waiters.splice(index, 1)[0];
      waiter.resolve(frame);
    }
  });
  await page.addInitScript(() => {
    const Original = window.WebSocket;
    window.WebSocket = class extends Original {
      constructor(url: string | URL, protocols?: string | string[]) {
        super(url, protocols);
        this.addEventListener('message', (event) => {
          const push = (
            window as unknown as {
              __aiosWireFrame?: (url: string, payload: string) => void;
            }
          ).__aiosWireFrame;
          if (!push) return;
          try {
            push(String(url), String(event.data));
          } catch {
            // 记帧失败不打断页面。
          }
        });
      }
    } as typeof WebSocket;
  });
  return {
    frames,
    waitFor(
      match: (frame: WireFrame) => boolean,
      label: string,
      timeoutMs = 120_000,
    ): Promise<WireFrame> {
      const found = frames.find(match);
      if (found) return Promise.resolve(found);
      return new Promise<WireFrame>((resolve, reject) => {
        const timer = setTimeout(() => {
          reject(new Error('等不到 WS 帧：' + label));
        }, timeoutMs);
        waiters.push({ match, resolve, timer });
      });
    },
  };
}

/** 根 WS 里收日志事件的那条连接（kindStore，lastSeq 不是 MAX）ready 的条数；liveRoot 的 MAX 连接不算。 */
function rootLogReadyCount(wire: Wire): number {
  return wire.frames.filter(
    (frame) =>
      frame.type === 'ready' &&
      frame.url !== undefined &&
      !frame.url.includes('9007199254740991'),
  ).length;
}

/** 等根 WS 的收日志连接 ready；发送前等到它，短回合的 turn/end 才不会漏在连接之前。 */
async function waitRootReady(wire: Wire, at: number): Promise<void> {
  await wire.waitFor(() => rootLogReadyCount(wire) >= at, '根 WS 首连 ready');
}

/** 等根会话第 n 轮真的收尾（目标 WS 的 turn/end，不轮询 follow）。 */
async function waitRootTurnEnd(wire: Wire, turn: number): Promise<WireEvent> {
  const frame = await wire.waitFor(
    (candidate) =>
      candidate.type === 'event' &&
      candidate.event?.type === 'turn/end' &&
      candidate.event.data.turn === turn,
    '根会话 turn ' + String(turn) + ' 收尾',
  );
  return frame.event!;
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
    // 先开页面挂根 WS：收日志的根连接 ready 再发，这一轮的 turn/end 不会漏在连接之前。
    const root = await installRootWire(page);
    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.getByPlaceholder('和 Kind 说…')).toBeVisible({ timeout: 30_000 });
    await waitRootReady(root, 1);

    await call(fixture, request, {
      method: 'send',
      requestId: 'failed-attempt-usage',
      content: '这一轮会失败，但厂商已经报过用量',
      delivery: 'follow-up',
    });
    // 等待由页面根 WS 的目标轮 turn/end 帧触发；六次重试用尽，这一轮照旧失败。
    const turnEnd = await waitRootTurnEnd(root, 1);
    expect(turnEnd.data.reason?.kind, '六次重试用尽这一轮照旧失败').toBe('error');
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

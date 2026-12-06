import { expect, test, type APIRequestContext, type Page, type WebSocket } from '@playwright/test';
import { createServer } from 'node:http';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';

import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * 后台事实余项：真 serve + 本地厂商 HTTP 边界。
 *
 * - 空闲换到异价连接、不新开一轮就压缩：摘要按实际连接入原账；
 * - 摘要收到用量后失败：这笔钱仍记原会话；没有用量不造；
 * - 看图 ≤2048：不把配置 low 记成实发档；描述失败但已收到用量也入账；
 * - 真任务跑起来后自动压缩：浏览器里运行中的任务卡金额当场变，不拿结束后摘要替代。
 *
 * 正证只看实际出站（厂商收到的请求体）、会话日志里的正式用量事实和正式读面；
 * 金额按测试自己写的字面价复算，不读页面/结束摘要反推。
 */

type AnyJson = Record<string, any>;
type WireEvent = { type: string; seq: number; data: AnyJson };
type WireFrame = { type?: string; taskId?: string; event?: WireEvent; url?: string };

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

interface Wire {
  frames: WireFrame[];
  waitFor(
    match: (frame: WireFrame) => boolean,
    label: string,
    timeoutMs?: number,
  ): Promise<WireFrame>;
}

/**
 * 旁听页面自己连的 WS：在页面脚本之前给 WebSocket 挂一个只读帧记录器，把每条帧送回
 * Node。这样 ready 也不会漏在 page.on('websocket') 的挂载之前；等待由帧触发，不另发
 * follow/work/task-read，也不按固定间隔查文件。root 用 /ws?lastSeq=，监控用 /ws?monitor=1。
 */
async function installWire(
  page: Page,
  accept: (url: string) => boolean,
): Promise<Wire> {
  const frames: WireFrame[] = [];
  const waiters: {
    match: (frame: WireFrame) => boolean;
    resolve: (frame: WireFrame) => void;
    timer: ReturnType<typeof setTimeout>;
  }[] = [];
  await page.exposeFunction('__aiosWireFrame', (url: string, payload: string) => {
    if (!accept(url)) return;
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

const rootWire = (page: Page): Promise<Wire> =>
  installWire(page, (url) => !url.includes('task=') && !url.includes('monitor='));
const monitorWire = (page: Page): Promise<Wire> =>
  installWire(page, (url) => url.includes('monitor='));

function rootEvents(root: Wire): WireEvent[] {
  return root.frames
    .filter((frame) => frame.type === 'event' && frame.event)
    .map((frame) => frame.event!);
}

function taskEvents(monitor: Wire, taskId: string): WireEvent[] {
  return monitor.frames
    .filter(
      (frame) =>
        frame.type === 'task-event' && frame.taskId === taskId && frame.event,
    )
    .map((frame) => frame.event!);
}

/** 收日志事件的根连接（kindStore）已经 ready 的条数；liveRoot 的 MAX 连接不算。 */
function rootLogReadyCount(root: Wire): number {
  return root.frames.filter(
    (frame) =>
      frame.type === 'ready' &&
      frame.url !== undefined &&
      !frame.url.includes('9007199254740991'),
  ).length;
}

/** 等根 WS 的首帧/重连 ready；发送前等到它，短回合的 turn/end 才不会漏在连接之前。 */
async function waitRootReady(
  root: Wire,
  at: number,
  label = '根 WS ready',
): Promise<void> {
  // liveRoot 用 Number.MAX_SAFE_INTEGER 连接、只收 agent 帧；它先 ready 不代表
  // 收日志事件的 kindStore 连接也接上了。只认后者（lastSeq 不是 MAX）的 ready。
  await root.waitFor(() => rootLogReadyCount(root) >= at, label);
}

/** 等根会话第 n 轮真的收尾（目标 WS 的 turn/end，不轮询 follow）。 */
async function waitRootTurn(root: Wire, turn: number): Promise<void> {
  await root.waitFor(
    (frame) =>
      frame.type === 'event' &&
      frame.event?.type === 'turn/end' &&
      frame.event.data.turn === turn,
    '根会话 turn ' + String(turn) + ' 收尾',
  );
}

/** 从根 WS 的 task_accept 正式回执里拿派出去的任务 id；不轮询 work。 */
function waitDispatchedTaskId(page: Page): Promise<string> {
  return new Promise((resolve, reject) => {
    let settled = false;
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      page.off('websocket', onWebSocket);
      reject(new Error('等不到 task_accept 的派出回执'));
    }, 60_000);
    const onWebSocket = (socket: WebSocket) => {
      const url = socket.url();
      if (url.includes('task=') || url.includes('monitor=')) return;
      socket.on('framereceived', (event) => {
        if (settled) return;
        const match = /已派出任务 ([0-9a-f]+)。/.exec(String(event.payload));
        if (!match) return;
        settled = true;
        clearTimeout(timer);
        page.off('websocket', onWebSocket);
        resolve(match[1]);
      });
    };
    page.on('websocket', onWebSocket);
  });
}

async function call<T = AnyJson>(
  fixture: KernelFixture,
  request: APIRequestContext,
  body: unknown,
): Promise<T> {
  const response = await apiPost(request, fixture, body as AnyJson);
  if (!response.ok()) throw new Error(await response.text());
  return (await response.json()) as T;
}

async function post(
  fixture: KernelFixture,
  request: APIRequestContext,
  body: unknown,
) {
  return apiPost(request, fixture, body as AnyJson);
}

interface Vendor {
  url: string;
  requests: AnyJson[];
  close: () => Promise<void>;
}

function sseEvent(event: string, data: AnyJson): string {
  return 'event: ' + event + '\ndata: ' + JSON.stringify(data) + '\n\n';
}

/** 一段正常文字 + 用量。 */
function sseText(input: number, output: number, text: string): string {
  return (
    sseEvent('message_start', {
      type: 'message_start',
      message: {
        id: 'msg-t13514ah',
        type: 'message',
        role: 'assistant',
        model: 'deepseek-flash',
        content: [],
        usage: { input_tokens: input, output_tokens: 1 },
      },
    }) +
    sseEvent('content_block_start', {
      type: 'content_block_start',
      index: 0,
      content_block: { type: 'text', text: '' },
    }) +
    sseEvent('content_block_delta', {
      type: 'content_block_delta',
      index: 0,
      delta: { type: 'text_delta', text },
    }) +
    sseEvent('content_block_stop', { type: 'content_block_stop', index: 0 }) +
    sseEvent('message_delta', {
      type: 'message_delta',
      delta: { stop_reason: 'end_turn' },
      usage: { output_tokens: output },
    }) +
    sseEvent('message_stop', { type: 'message_stop' })
  );
}

/** 只报用量、没有文字（只有思考块）：描述/摘要因空正文失败，但钱已经花了。 */
function sseUsageOnly(input: number, output: number): string {
  return (
    sseEvent('message_start', {
      type: 'message_start',
      message: {
        id: 'msg-t13514ah-empty',
        type: 'message',
        role: 'assistant',
        model: 'deepseek-flash',
        content: [],
        usage: { input_tokens: input, output_tokens: 1 },
      },
    }) +
    sseEvent('content_block_start', {
      type: 'content_block_start',
      index: 0,
      content_block: { type: 'thinking', thinking: '' },
    }) +
    sseEvent('content_block_delta', {
      type: 'content_block_delta',
      index: 0,
      delta: { type: 'thinking_delta', thinking: '想一想' },
    }) +
    sseEvent('content_block_stop', { type: 'content_block_stop', index: 0 }) +
    sseEvent('message_delta', {
      type: 'message_delta',
      delta: { stop_reason: 'end_turn' },
      usage: { output_tokens: output },
    }) +
    sseEvent('message_stop', { type: 'message_stop' })
  );
}

/** 连用量都没有的空响应：适配器报 EMPTY_RESPONSE，这次没有可记的量。 */
function sseNoUsage(): string {
  return (
    sseEvent('message_start', {
      type: 'message_start',
      message: {
        id: 'msg-t13514ah-no-usage',
        type: 'message',
        role: 'assistant',
        model: 'deepseek-flash',
        content: [],
      },
    }) +
    sseEvent('message_delta', {
      type: 'message_delta',
      delta: { stop_reason: 'end_turn' },
    }) +
    sseEvent('message_stop', { type: 'message_stop' })
  );
}

/** 假厂商：GET 回模型列表；POST 按测试给的 handler 回 SSE，并记下每个请求体。 */
async function startVendor(
  handler: (body: AnyJson, requests: AnyJson[]) => string,
): Promise<Vendor> {
  const requests: AnyJson[] = [];
  const server = createServer((request, response) => {
    if (request.method === 'GET') {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(
        JSON.stringify({
          data: [
            { id: 'deepseek-flash', display_name: 'DeepSeek V4.1 Flash' },
            { id: 'vision-model', display_name: 'Vision Model' },
          ],
        }),
      );
      return;
    }
    let body = '';
    request.on('data', (chunk: Buffer) => {
      body += chunk.toString();
    });
    request.on('end', () => {
      let parsed: AnyJson = {};
      try {
        parsed = JSON.parse(body) as AnyJson;
      } catch {
        parsed = { raw: body };
      }
      requests.push(parsed);
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      response.end(handler(parsed, requests));
    });
  });
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => resolve());
  });
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('厂商 mock 没拿到端口');
  return {
    url: 'http://127.0.0.1:' + String(address.port),
    requests,
    close: () =>
      new Promise<void>((resolve, reject) =>
        server.close((error) => (error ? reject(error) : resolve())),
      ),
  };
}

async function saveConnection(
  fixture: KernelFixture,
  request: APIRequestContext,
  input: {
    id: string;
    model: string;
    endpoint: string;
    preset?: string;
    models: AnyJson[];
  },
) {
  await call(fixture, request, {
    method: 'connection-save',
    id: input.id,
    name: input.id,
    model: input.model,
    endpoint: input.endpoint,
    apiKey: 'test-key',
    preset: input.preset ?? 'custom',
    models: input.models,
  });
}

async function select(
  fixture: KernelFixture,
  request: APIRequestContext,
  connection: string,
  model: string,
  effortWanted: string,
) {
  await call(fixture, request, {
    method: 'session-model-select',
    connection,
    model,
    effortWanted,
  });
}

async function send(
  fixture: KernelFixture,
  request: APIRequestContext,
  requestId: string,
  content: string,
) {
  await call(fixture, request, {
    method: 'send',
    requestId,
    content,
    delivery: 'follow-up',
  });
}

async function statusCost(
  fixture: KernelFixture,
  request: APIRequestContext,
): Promise<{ cost: number | null; input: number; output: number }> {
  const status = await call<{ stats?: AnyJson }>(fixture, request, {
    method: 'status',
  });
  return {
    cost: status.stats?.costUsd ?? null,
    input: status.stats?.inputTokens ?? 0,
    output: status.stats?.outputTokens ?? 0,
  };
}


const SUMMARY_REPLY = '压缩摘要：保留事实';

test('空闲换异价 B 后不新开一轮就压缩：摘要按实际 B 入原账', async ({ page, request }) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture();
  const vendorA = await startVendor(() => sseText(50, 3, 'A 的回答'));
  const vendorB = await startVendor((body) =>
    JSON.stringify(body).includes('compaction engine')
      ? sseText(131, 23, SUMMARY_REPLY)
      : sseText(40, 2, 'B 的回答'),
  );
  try {
    await saveConnection(fixture, request, {
      id: 'conn-a',
      model: 'deepseek-flash',
      endpoint: vendorA.url,
      preset: 'deepseek',
      models: [{ id: 'deepseek-flash', priceInput: 2, priceOutput: 3 }],
    });
    await saveConnection(fixture, request, {
      id: 'conn-b',
      model: 'deepseek-flash',
      endpoint: vendorB.url,
      preset: 'deepseek',
      models: [{ id: 'deepseek-flash', priceInput: 10, priceOutput: 30 }],
    });
    // 先把会话选到 A，再开页面；根 WS 的 ready 到了才发，短回合的 turn/end 不会漏在连接前。
    await select(fixture, request, 'conn-a', 'deepseek-flash', 'high');
    const root = await rootWire(page);
    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.getByPlaceholder('和 Kind 说…')).toBeVisible({ timeout: 30_000 });
    await waitRootReady(root, 1, '根 WS 首连 ready');

    // A 真跑一轮。
    await send(fixture, request, 'ah-b-a-turn', 'A 这一句先跑一轮');
    await waitRootTurn(root, 1);
    expect(vendorA.requests.length, 'A 只收到那一轮').toBe(1);

    // 空闲换到异价 B：跨连接会重开根会话，旧页面的 WS 会断开重连。为免等旧连接，
    // 换完开一张新页面接新宿主的根 WS；摘要的 live 帧从这张上等。
    await page.close();
    await select(fixture, request, 'conn-b', 'deepseek-flash', 'low');
    const pageB = await page.context().newPage();
    const rootB = await rootWire(pageB);
    await pageB.goto(urlOf(fixture, '#kind'));
    await expect(pageB.getByPlaceholder('和 Kind 说…')).toBeVisible({ timeout: 30_000 });
    await waitRootReady(rootB, 1, '换连接后的根 WS ready');
    const compact = await call<{ compacted?: AnyJson | null }>(fixture, request, {
      method: 'compact',
      commandId: 't13514ah-manual-b',
    });
    expect(compact.compacted).toBeTruthy();
    expect(vendorB.requests.length, '摘要按实际连接出站到 B').toBe(1);
    expect(JSON.stringify(vendorB.requests[0]), 'B 收到的是摘要请求').toContain(
      'compaction engine',
    );
    expect(vendorB.requests[0].model).toBe('deepseek-flash');

    const summaryFrame = await rootB.waitFor(
      (frame) =>
        frame.type === 'event' && frame.event?.type === 'compaction/summary',
      '这次压缩的摘要事件',
    );
    const summary = summaryFrame.event!;
    expect(summary.data.connection, '事件记实际连接 B').toBe('conn-b');
    expect(summary.data.model).toBe('deepseek-flash');
    expect(summary.data.usage).toEqual({ inputTokens: 131, outputTokens: 23 });

    // 真实读面按字面价复算：A 那轮 50/3 @2/3 + 摘要 131/23 @10/30。
    const expected = (50 * 2 + 3 * 3 + 131 * 10 + 23 * 30) / 1e6;
    const wrongWithA = (50 * 2 + 3 * 3 + 131 * 2 + 23 * 3) / 1e6;
    const stats = await statusCost(fixture, request);
    expect(stats.cost, '会话合计').toBeCloseTo(expected, 12);
    expect(stats.cost, '不能拿旧 A 的价算摘要').not.toBeCloseTo(wrongWithA, 12);
  } finally {
    await vendorA.close();
    await vendorB.close();
    await fixture.close();
  }
});

test('摘要收到用量后失败：归原账；没有用量不造', async ({ page, request }) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture();
  let summaries = 0;
  const vendor = await startVendor((body) => {
    if (!JSON.stringify(body).includes('compaction engine')) {
      return sseText(50, 3, '先跑一轮');
    }
    summaries += 1;
    // 第一次：厂商已报 131/23，但只有思考块，摘要空正文失败。
    // 第二次：连用量都没有，失败但这次没有可记的量。
    return summaries === 1 ? sseUsageOnly(131, 23) : sseNoUsage();
  });
  try {
    await saveConnection(fixture, request, {
      id: 'conn-fail',
      model: 'deepseek-flash',
      endpoint: vendor.url,
      preset: 'deepseek',
      models: [{ id: 'deepseek-flash', priceInput: 2, priceOutput: 3 }],
    });
    await select(fixture, request, 'conn-fail', 'deepseek-flash', 'high');
    const root = await rootWire(page);
    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.getByPlaceholder('和 Kind 说…')).toBeVisible({ timeout: 30_000 });
    await waitRootReady(root, 1, '根 WS 首连 ready');
    await send(fixture, request, 'ah-fail-turn', '先跑一轮再压');
    await waitRootTurn(root, 1);

    const first = await post(fixture, request, {
      method: 'compact',
      commandId: 't13514ah-fail-1',
    });
    expect(first.ok(), '空正文摘要照实失败').toBe(false);
    expect(await first.text()).toContain('摘要');

    // 等这次压缩自己的 end 事件从目标 WS 到达；用量事实与它同段，不另读日志。
    await root.waitFor(
      (frame) =>
        frame.type === 'event' &&
        frame.event?.type === 'compaction/end' &&
        frame.event.data.sourceCommandId === 't13514ah-fail-1',
      '第一次压缩失败结束',
    );
    let events = rootEvents(root);
    const failedUsage = events.filter(
      (event) =>
        event.type === 'background/usage' && event.data.purpose === 'compaction',
    );
    expect(failedUsage.length, '失败前已收到的用量记一次').toBe(1);
    expect(failedUsage[0].data.connection).toBe('conn-fail');
    expect(failedUsage[0].data.model).toBe('deepseek-flash');
    expect(failedUsage[0].data.usage).toEqual({ inputTokens: 131, outputTokens: 23 });
    expect(
      events.some(
        (event) =>
          event.type === 'compaction/end' && event.data.error != null,
      ),
      '失败照实写进 compaction/end',
    ).toBe(true);
    expect(
      events.some((event) => event.type === 'compaction/summary'),
      '失败摘要不造 summary 事件',
    ).toBe(false);

    const expected = (50 * 2 + 3 * 3 + 131 * 2 + 23 * 3) / 1e6;
    const afterFirst = await statusCost(fixture, request);
    expect(afterFirst.cost, '失败前已收到的用量入原账').toBeCloseTo(expected, 12);

    // 第二次：没有用量，金额不能变，也不能多一条用量事实。
    const second = await post(fixture, request, {
      method: 'compact',
      commandId: 't13514ah-fail-2',
    });
    expect(second.ok()).toBe(false);
    await root.waitFor(
      (frame) =>
        frame.type === 'event' &&
        frame.event?.type === 'compaction/end' &&
        frame.event.data.sourceCommandId === 't13514ah-fail-2',
      '第二次压缩失败结束',
    );
    events = rootEvents(root);
    expect(
      events.filter(
        (event) =>
          event.type === 'background/usage' && event.data.purpose === 'compaction',
      ).length,
      '没有用量不造',
    ).toBe(1);
    const afterSecond = await statusCost(fixture, request);
    expect(afterSecond.cost, '没有用量的失败不动金额').toBeCloseTo(expected, 12);
  } finally {
    await vendor.close();
    await fixture.close();
  }
});

test('看图：≤2048 记实发档 none；失败前已收到的用量也入原账', async ({ page, request }) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture();
  let images = 0;
  const vision = await startVendor((body) => {
    const hasImage = JSON.stringify(body).includes('"type":"image"');
    if (!hasImage) return sseText(10, 3, '主模型回答');
    images += 1;
    // 第一张：已报 50/3，但没有正文，描述失败。
    // 第二张：正常描述；这一条按要求调到 4096，实发 low。
    return images === 1 ? sseUsageOnly(50, 3) : sseText(40, 2, '红色按钮在右上角');
  });
  try {
    // 主模型声明只认文字，才会走看图链。
    await call(fixture, request, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: fixture.fakeEndpoint,
      model: 'deepseek-flash',
      preset: 'deepseek',
      models: [
        {
          id: 'deepseek-flash',
          input: ['text'],
          priceInput: 1,
          priceOutput: 1,
        },
      ],
    });
    await saveConnection(fixture, request, {
      id: 'vision-conn',
      model: 'vision-model',
      endpoint: vision.url,
      preset: 'custom',
      models: [
        {
          id: 'vision-model',
          input: ['text', 'image'],
          priceInput: 2,
          priceOutput: 2,
        },
      ],
    });
    // 根宿主打开时按 Keyring 算主模型能不能看图；改完连接后要重开同一会话，
    // 让下一轮从同一份 Keyring 重新算（跨连接空闲切换走正式重开路径）。
    await saveConnection(fixture, request, {
      id: 'reopen-conn',
      model: 'deepseek-flash',
      endpoint: fixture.fakeEndpoint,
      preset: 'deepseek',
      models: [{ id: 'deepseek-flash', input: ['text'] }],
    });
    await select(fixture, request, 'reopen-conn', 'deepseek-flash', 'high');
    await select(fixture, request, 'deepseek', 'deepseek-flash', 'high');
    await call(fixture, request, {
      method: 'settings-update',
      visionModels: [{ connection: 'vision-conn', model: 'vision-model' }],
    });
    const root = await rootWire(page);
    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.getByPlaceholder('和 Kind 说…')).toBeVisible({ timeout: 30_000 });
    await waitRootReady(root, 1, '根 WS 首连 ready');

    // 两张内容不同的真 PNG：附件按内容去重，同一张会沿用第一张的失败旁注。
    const pngRed =
      'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC';
    const pngGreen =
      'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNg+M8AAAICAQB7CYF4AAAAAElFTkSuQmCC';
    const put = await call<{ id?: string; bytes?: number }>(fixture, request, {
      method: 'attachment-put',
      name: 'shot-1.png',
      data: pngRed,
    });
    expect(put.id).toBeTruthy();
    await call(fixture, request, {
      method: 'send',
      requestId: 'ah-vision-1',
      content: '看一下这张图',
      delivery: 'follow-up',
      attachments: [
        { id: put.id, name: 'shot-1.png', bytes: put.bytes ?? 0, mime: 'image/png' },
      ],
    });
    await waitRootTurn(root, 1);
    expect(images, '第一张真的发了看图请求').toBe(1);
    const firstRequest = vision.requests.find((body) =>
      JSON.stringify(body).includes('"type":"image"'),
    );
    expect(firstRequest, '看图请求体').toBeTruthy();
    expect(firstRequest!.max_tokens, '缺省 1024 生效').toBe(1024);
    expect(
      firstRequest!.thinking,
      '≤2048 不发思考：请求体没有 thinking',
    ).toBeUndefined();
    expect(firstRequest!.output_config).toBeUndefined();

    // 调到 4096：同一模型，实发 low 带思考。
    await call(fixture, request, {
      method: 'settings-update',
      visionModels: [
        {
          connection: 'vision-conn',
          model: 'vision-model',
          effort: 'low',
          maxTokens: 4096,
        },
      ],
    });
    const put2 = await call<{ id?: string; bytes?: number }>(fixture, request, {
      method: 'attachment-put',
      name: 'shot-2.png',
      data: pngGreen,
    });
    await call(fixture, request, {
      method: 'send',
      requestId: 'ah-vision-2',
      content: '再看一下这张',
      delivery: 'follow-up',
      attachments: [
        { id: put2.id, name: 'shot-2.png', bytes: put2.bytes ?? 0, mime: 'image/png' },
      ],
    });
    await waitRootTurn(root, 2);
    expect(images).toBe(2);
    const imageRequests = vision.requests.filter((body) =>
      JSON.stringify(body).includes('"type":"image"'),
    );
    expect(imageRequests[1].max_tokens).toBe(4096);
    expect(imageRequests[1].thinking, '4096 时思考字段真发').toMatchObject({
      type: 'enabled',
    });
    expect(imageRequests[1].output_config).toMatchObject({ effort: 'low' });

    const visionUsage = () =>
      rootEvents(root).filter(
        (event) => event.type === 'background/usage' && event.data.purpose === 'vision',
      );
    await root.waitFor(() => visionUsage().length >= 2, '两次看图用量');
    const usageEvents = visionUsage();
    expect(usageEvents.length, '两次看图各一条用量事实').toBe(2);
    expect(usageEvents[0].data.usage).toEqual({ inputTokens: 50, outputTokens: 3 });
    expect(usageEvents[0].data.effort, '≤2048 实发档是 none，不是配置 low').toBe(
      'none',
    );
    expect(usageEvents[1].data.usage).toEqual({ inputTokens: 40, outputTokens: 2 });
    expect(usageEvents[1].data.effort, '4096 实发 low').toBe('low');

    // 主模型两轮 10/3 @1/1 + 看图两次 @2/2，全部按字面价。
    const expected =
      (10 * 1 + 3 * 1 + 50 * 2 + 3 * 2 + 10 * 1 + 3 * 1 + 40 * 2 + 2 * 2) / 1e6;
    const stats = await statusCost(fixture, request);
    expect(stats.cost, '看图失败前已收到的用量也入原账').toBeCloseTo(expected, 12);
  } finally {
    await vision.close();
    await fixture.close();
  }
});

const TASK_TITLE = 'T135AH 任务卡金额';

test('运行中任务卡：压缩摘要金额当场进卡（不看结束摘要）', async ({ page, request }) => {
  test.setTimeout(300_000);
  const fixture = await startKernelFixture({ t13514ahTaskCard: true });
  try {
    // 任务连接的字面价：每 token 1 美元，卡上金额才看得见。
    await call(fixture, request, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: fixture.fakeEndpoint,
      model: 'deepseek-flash',
      preset: 'deepseek',
      models: [
        { id: 'deepseek-flash', priceInput: 1_000_000, priceOutput: 1_000_000 },
      ],
    });

    // 根 WS 的 task_accept 正式回执里拿任务 id；不轮询 work。发之前等 ready，
    // 否则派出回执可能落在连接建立之前。
    const root = await rootWire(page);
    const dispatched = waitDispatchedTaskId(page);
    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.getByPlaceholder('和 Kind 说…')).toBeVisible({ timeout: 30_000 });
    await waitRootReady(root, 1, '根 WS 首连 ready');
    await page.getByPlaceholder('和 Kind 说…').fill('看一下 hello.txt，按我给的做');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const taskId = await dispatched;

    // 监控页是卡所在的页面；它的 WS 带任务 live 事件和 task-changed 通知。
    const monitorPage = await page.context().newPage();
    const monitor = await monitorWire(monitorPage);
    await monitorPage.goto(urlOf(fixture, '#monitor?tab=cost'));
    await expect(monitorPage.locator('[data-page="monitor"]')).toBeVisible({ timeout: 30_000 });
    const card = monitorPage.locator('[data-kind="task-card"]', { hasText: TASK_TITLE });
    await expect(card).toBeVisible({ timeout: 60_000 });
    await expect(card).toContainText('在跑');
    const beforeCard = await card.innerText();
    expect(beforeCard, '压缩前卡上已经有金额').toContain('$');

    // 任务第一次请求的上下文估计就在目标 WS 的 assistant/message 里；不另读 task-read。
    // 压缩点 ≈ 估计 + 2.5 段大输出（每段 1 万 token），触发点落在第四段大输出前，只压一次。
    const firstFrame = await monitor.waitFor(
      (frame) =>
        frame.type === 'task-event' &&
        frame.taskId === taskId &&
        frame.event?.type === 'assistant/message' &&
        frame.event.data.turn === 1 &&
        frame.event.data.step === 1 &&
        typeof frame.event.data.contextParts?.estimated === 'number',
      '任务第一次请求的上下文估计',
    );
    const baseline = firstFrame.event!.data.contextParts.estimated as number;
    expect(baseline, '基线在合理范围').toBeLessThan(150_000);
    const windowSize = Math.ceil((baseline + 25_000) * 1.25);
    const shrink = await call<{ applied: string[] }>(fixture, request, {
      method: 'model-settings-update',
      connection: 'deepseek',
      model: 'deepseek-flash',
      requestId: 't13514ah-task-window',
      changes: { contextWindow: windowSize },
    });
    expect(shrink.applied).toContain('contextWindow');

    // 第一条命令已经从目标 WS 发出；还没收轮，任务在跑（不查 ready 文件）。
    await monitor.waitFor(
      (frame) =>
        frame.type === 'task-event' &&
        frame.taskId === taskId &&
        frame.event?.type === 'tool/call' &&
        String(frame.event.data.arguments).includes('.aios-gate-fifo'),
      '任务开始第一条命令',
    );
    expect(
      taskEvents(monitor, taskId).some((event) => event.type === 'turn/end'),
      '压窗口时任务还在跑',
    ).toBe(false);

    // 放开第一条管道：同一件任务继续，攒大上下文后自动压缩，再停在第二条管道。
    await writeFile(path.join(fixture.dataDir, '.aios-gate-fifo'), 'go\n');

    // 第二条停住命令发出时，四段大输出、自动压缩都已走过；任务仍停在 FIFO 上。
    await monitor.waitFor(
      (frame) =>
        frame.type === 'task-event' &&
        frame.taskId === taskId &&
        frame.event?.type === 'tool/call' &&
        String(frame.event.data.arguments).includes('.aios-hold-fifo'),
      '压缩后停在第二条管道',
    );
    const summaryFrame = await monitor.waitFor(
      (frame) =>
        frame.type === 'task-event' &&
        frame.taskId === taskId &&
        frame.event?.type === 'compaction/summary',
      '这次压缩摘要',
    );
    const summaryIndex = monitor.frames.indexOf(summaryFrame);
    // 摘要先落盘，用量通知随其后；等一条排在这次摘要之后的同一任务 task-changed，
    // 不用压缩前就有的任务注册通知充数。
    await monitor.waitFor(
      () =>
        monitor.frames.some(
          (frame, index) =>
            index > summaryIndex &&
            frame.type === 'task-changed' &&
            frame.taskId === taskId,
        ),
      '压缩用量通知（摘要之后）',
    );

    // 压缩后、任务仍运行（还没交报告）：7 条助手消息 10/2 + 摘要 5000/100，字面价 1/1。
    const expectedWhileRunning = '$' + String(7 * (10 + 2) + 5000 + 100);
    await expect(card).toContainText(expectedWhileRunning, { timeout: 30_000 });
    await expect(card).toContainText('在跑', '金额变化发生在运行中的卡上');

    // 一次正式读写面确认：任务还在跑，摘要事件记了实际连接和用量，只压了一次。
    const during = await call<{ task: { running: boolean }; events: AnyJson[] }>(
      fixture,
      request,
      { method: 'task-read', taskId },
    );
    expect(during.task.running, '卡上的变化是在跑的时候看到的').toBe(true);
    const summary = during.events.find((event) => event.type === 'compaction/summary');
    expect(summary, '会话里有这次压缩摘要').toBeTruthy();
    expect(summary!.data.connection).toBe('deepseek');
    expect(summary!.data.usage).toEqual({ inputTokens: 5000, outputTokens: 100 });
    expect(
      during.events.filter((event) => event.type === 'compaction/summary').length,
      '只压了一次',
    ).toBe(1);
    expect(summaryFrame.event!.data.usage).toEqual({
      inputTokens: 5000,
      outputTokens: 100,
    });

    // D190：运行中卡的 1440/640 截图，两档无横向溢出。
    const evidence = process.env.AIOS_D190_EVIDENCE ?? 'test-results';
    await mkdir(evidence, { recursive: true });
    for (const viewport of [
      { width: 1440, height: 1100 },
      { width: 640, height: 900 },
    ]) {
      await monitorPage.setViewportSize(viewport);
      await expect(card).toBeVisible();
      // 截图框住运行中卡本身：金额和「在跑」都在画面里。
      await card.scrollIntoViewIfNeeded();
      await monitorPage.screenshot({
        path: path.join(
          evidence,
          't13514ah-running-task-card-' + String(viewport.width) + '.png',
        ),
      });
      const overflow = await monitorPage.evaluate(
        () =>
          document.documentElement.scrollWidth -
          document.documentElement.clientWidth,
      );
      expect(overflow, String(viewport.width) + ' 宽没有横向溢出').toBeLessThanOrEqual(0);
    }

    // 放开第二条管道。任务收尾不拿结束金额证明运行中的变化：等同一任务的
    // task-changed 通知（报告/收尾由服务端主动推），再用一次正式读核终态。
    const doneMark = monitor.frames.filter(
      (frame) => frame.type === 'task-changed' && frame.taskId === taskId,
    ).length;
    await writeFile(path.join(fixture.dataDir, '.aios-hold-fifo'), 'ok\n');
    await monitor.waitFor(
      () =>
        monitor.frames.filter(
          (frame) => frame.type === 'task-changed' && frame.taskId === taskId,
        ).length > doneMark,
      '任务收尾通知',
    );
    const done = await call<{
      task: { running: boolean; report?: { state?: string } | null };
    }>(fixture, request, { method: 'task-read', taskId });
    expect(done.task.running, '任务收尾后不在跑').toBe(false);
    expect(done.task.report?.state, '任务交了 ready 报告').toBe('ready');
  } finally {
    await fixture.close();
  }
});

import { expect, test, type APIRequestContext } from '@playwright/test';
import { createServer } from 'node:http';
import { access, mkdir, writeFile } from 'node:fs/promises';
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

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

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

type Event = { type: string; seq: number; data: AnyJson };

async function allEvents(
  fixture: KernelFixture,
  request: APIRequestContext,
): Promise<Event[]> {
  const response = await call<{ events?: Event[] }>(fixture, request, {
    method: 'follow',
    lastSeq: 0,
  });
  return response.events ?? [];
}

async function waitTurn(
  fixture: KernelFixture,
  request: APIRequestContext,
  turn: number,
) {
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

async function exists(file: string): Promise<boolean> {
  try {
    await access(file);
    return true;
  } catch {
    return false;
  }
}

const SUMMARY_REPLY = '压缩摘要：保留事实';

test('空闲换异价 B 后不新开一轮就压缩：摘要按实际 B 入原账', async ({ request }) => {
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
    // A 真跑一轮。
    await select(fixture, request, 'conn-a', 'deepseek-flash', 'high');
    await send(fixture, request, 'ah-b-a-turn', 'A 这一句先跑一轮');
    await waitTurn(fixture, request, 1);
    expect(vendorA.requests.length, 'A 只收到那一轮').toBe(1);

    // 空闲换到异价 B；不发新消息，直接手动压缩。
    await select(fixture, request, 'conn-b', 'deepseek-flash', 'low');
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

    const events = await allEvents(fixture, request);
    const summary = events.find((event) => event.type === 'compaction/summary');
    expect(summary, '有这次摘要的正式事件').toBeTruthy();
    expect(summary!.data.connection, '事件记实际连接 B').toBe('conn-b');
    expect(summary!.data.model).toBe('deepseek-flash');
    expect(summary!.data.usage).toEqual({ inputTokens: 131, outputTokens: 23 });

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

test('摘要收到用量后失败：归原账；没有用量不造', async ({ request }) => {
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
    await send(fixture, request, 'ah-fail-turn', '先跑一轮再压');
    await waitTurn(fixture, request, 1);

    const first = await post(fixture, request, {
      method: 'compact',
      commandId: 't13514ah-fail-1',
    });
    expect(first.ok(), '空正文摘要照实失败').toBe(false);
    expect(await first.text()).toContain('摘要');

    let events = await allEvents(fixture, request);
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
    events = await allEvents(fixture, request);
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

test('看图：≤2048 记实发档 none；失败前已收到的用量也入原账', async ({ request }) => {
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
    await waitTurn(fixture, request, 1);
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
    await waitTurn(fixture, request, 2);
    expect(images).toBe(2);
    const imageRequests = vision.requests.filter((body) =>
      JSON.stringify(body).includes('"type":"image"'),
    );
    expect(imageRequests[1].max_tokens).toBe(4096);
    expect(imageRequests[1].thinking, '4096 时思考字段真发').toMatchObject({
      type: 'enabled',
    });
    expect(imageRequests[1].output_config).toMatchObject({ effort: 'low' });

    const events = await allEvents(fixture, request);
    const usageEvents = events.filter(
      (event) => event.type === 'background/usage' && event.data.purpose === 'vision',
    );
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

    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.getByPlaceholder('和 Kind 说…')).toBeVisible({ timeout: 30_000 });
    await page.getByPlaceholder('和 Kind 说…').fill('看一下 hello.txt，按我给的做');
    await page.getByRole('button', { name: '发送', exact: true }).click();

    // 真任务在跑；等第一条命令写完锚点、停在命名管道上。
    let taskId = '';
    await expect
      .poll(
        async () => {
          const work = await call<{ tasks: AnyJson[] }>(fixture, request, {
            method: 'work',
          });
          const fact = work.tasks.find((task) => task.title === TASK_TITLE);
          taskId = fact?.id ?? '';
          return Boolean(fact?.running);
        },
        { timeout: 120_000 },
      )
      .toBe(true);
    await expect
      .poll(() => exists(path.join(fixture.dataDir, '.aios-gate-ready')), {
        timeout: 120_000,
      })
      .toBe(true);

    // 从真实读面带出这次任务的上下文估计（不是页面自算），据此压窗口：
    // 压缩点 ≈ 估计 + 2.5 段大输出（每段 1 万 token），触发点落在第四段大输出前，只压一次。
    const before = await call<{
      task: { running: boolean };
      events: AnyJson[];
    }>(fixture, request, { method: 'task-read', taskId });
    expect(before.task.running, '压窗口时任务还在跑').toBe(true);
    const assistant = before.events.filter(
      (event) => event.type === 'assistant/message',
    );
    const baseline = assistant.at(-1)?.data?.contextParts?.estimated;
    expect(typeof baseline, '任务第一次请求带上下文估计').toBe('number');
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

    // 打开监控 › 消耗：运行中卡。先记下压缩前的金额。
    await page.goto(urlOf(fixture, '#monitor?tab=cost'));
    await expect(page.locator('[data-page="monitor"]')).toBeVisible({ timeout: 30_000 });
    const card = page.locator('[data-kind="task-card"]', { hasText: TASK_TITLE });
    await expect(card).toBeVisible({ timeout: 60_000 });
    await expect(card).toContainText('在跑');
    const beforeCard = await card.innerText();
    expect(beforeCard, '压缩前卡上已经有金额').toContain('$');

    // 放开第一条管道：同一件任务继续，攒大上下文后自动压缩，再停在第二条管道。
    await writeFile(path.join(fixture.dataDir, '.aios-gate-fifo'), 'go\n');
    await expect
      .poll(() => exists(path.join(fixture.dataDir, '.aios-hold-ready')), {
        timeout: 180_000,
      })
      .toBe(true);

    // 压缩后、任务仍运行（还没交报告）：7 条助手消息 10/2 + 摘要 5000/100，字面价 1/1。
    const expectedWhileRunning = '$' + String(7 * (10 + 2) + 5000 + 100);
    await expect(card).toContainText(expectedWhileRunning, { timeout: 30_000 });
    await expect(card).toContainText('在跑', '金额变化发生在运行中的卡上');
    // 真实读面同时确认：任务还在跑，摘要事件记了实际连接和用量。
    const during = await call<{
      task: { running: boolean };
      events: AnyJson[];
    }>(fixture, request, { method: 'task-read', taskId });
    expect(during.task.running, '卡上的变化是在跑的时候看到的').toBe(true);
    const summary = during.events.find(
      (event) => event.type === 'compaction/summary',
    );
    expect(summary, '会话里有这次压缩摘要').toBeTruthy();
    expect(summary!.data.connection).toBe('deepseek');
    expect(summary!.data.usage).toEqual({ inputTokens: 5000, outputTokens: 100 });
    expect(
      during.events.filter((event) => event.type === 'compaction/summary').length,
      '只压了一次',
    ).toBe(1);

    // D190：运行中卡的 1440/640 截图，两档无横向溢出。
    const evidence = process.env.AIOS_D190_EVIDENCE ?? 'test-results';
    await mkdir(evidence, { recursive: true });
    for (const viewport of [
      { width: 1440, height: 1100 },
      { width: 640, height: 900 },
    ]) {
      await page.setViewportSize(viewport);
      await expect(card).toBeVisible();
      // 截图框住运行中卡本身：金额和「在跑」都在画面里。
      await card.scrollIntoViewIfNeeded();
      await page.screenshot({
        path: path.join(
          evidence,
          't13514ah-running-task-card-' + String(viewport.width) + '.png',
        ),
      });
      const overflow = await page.evaluate(
        () =>
          document.documentElement.scrollWidth -
          document.documentElement.clientWidth,
      );
      expect(overflow, String(viewport.width) + ' 宽没有横向溢出').toBeLessThanOrEqual(0);
    }

    // 放开第二条管道，任务收尾；结束后的金额是另一份事实，不用它证明运行中的变化。
    await writeFile(path.join(fixture.dataDir, '.aios-hold-fifo'), 'ok\n');
    await expect
      .poll(
        async () => {
          const read = await call<{ task: AnyJson }>(fixture, request, {
            method: 'task-read',
            taskId,
          });
          return read.task.report?.state ?? null;
        },
        { timeout: 120_000 },
      )
      .toBe('ready');
    await expect
      .poll(
        async () => {
          const read = await call<{ task: AnyJson }>(fixture, request, {
            method: 'task-read',
            taskId,
          });
          return read.task.running;
        },
        { timeout: 120_000 },
      )
      .toBe(false);
  } finally {
    await fixture.close();
  }
});

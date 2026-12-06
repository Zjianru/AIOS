import { expect, test, type APIRequestContext, type Page } from '@playwright/test';
import { createServer } from 'node:http';

import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * 后台请求的用量与计价事实：自动压缩日记和摘要各记一条、手动压缩按刚切换的模型/档出站、
 * 做梦记实际连接并让记忆页和监控按那条连接计价。
 *
 * 真 serve + 本地厂商 HTTP 边界；请求/用量都从正式会话事件和正式读面取，不看页面金额互抄。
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

function sseWithUsage(input: number, output: number, text: string): string {
  return (
    'event: message_start\n' +
    'data: ' +
    JSON.stringify({
      type: 'message_start',
      message: {
        id: 'msg-t13514ad',
        type: 'message',
        role: 'assistant',
        model: 'deepseek-flash',
        content: [],
        usage: { input_tokens: input, output_tokens: 1 },
      },
    }) +
    '\n\n' +
    'event: content_block_start\n' +
    'data: ' +
    JSON.stringify({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } }) +
    '\n\n' +
    'event: content_block_delta\n' +
    'data: ' +
    JSON.stringify({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text } }) +
    '\n\n' +
    'event: content_block_stop\n' +
    'data: ' +
    JSON.stringify({ type: 'content_block_stop', index: 0 }) +
    '\n\n' +
    'event: message_delta\n' +
    'data: ' +
    JSON.stringify({ type: 'message_delta', delta: { stop_reason: 'end_turn' }, usage: { output_tokens: output } }) +
    '\n\n' +
    'event: message_stop\n' +
    'data: ' +
    JSON.stringify({ type: 'message_stop' }) +
    '\n\n' +
    '\n'
  );
}

interface Vendor {
  url: string;
  requests: AnyJson[];
  close: () => Promise<void>;
}

/** 假厂商：按请求体区分日记/摘要/普通对话，各回固定用量；记下每个 POST 请求体。 */
async function startVendor(): Promise<Vendor> {
  const requests: AnyJson[] = [];
  const server = createServer((request, response) => {
    if (request.method === 'GET') {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(
        JSON.stringify({
          data: [
            { id: 'deepseek-flash', display_name: 'DeepSeek V4.1 Flash' },
            { id: 'deepseek-v4-pro', display_name: 'DeepSeek V4 Pro' },
            { id: 'MiniMax-M2.7', display_name: 'MiniMax M2.7' },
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
      const text = JSON.stringify(parsed);
      const sse = text.includes('整理成一条简短日记')
        ? sseWithUsage(83, 17, '日记：先给结论')
        : text.includes('compaction engine')
          ? sseWithUsage(131, 23, '压缩摘要：保留事实')
          : sseWithUsage(50, 3, '（T007 e2e 假回放）');
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      response.end(sse);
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
  input: { id: string; model: string; endpoint: string; preset: string; models: AnyJson[] },
) {
  await call(fixture, request, {
    method: 'connection-save',
    id: input.id,
    name: input.id,
    model: input.model,
    endpoint: input.endpoint,
    apiKey: 'test-key',
    preset: input.preset,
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

async function allEvents(fixture: KernelFixture, request: APIRequestContext): Promise<Event[]> {
  const response = await call<{ events?: Event[] }>(fixture, request, { method: 'follow', lastSeq: 0 });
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

test('自动压缩：日记与摘要各一份用量进会话事实，统计按实际连接计价', async ({ request }) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture();
  const vendor = await startVendor();
  try {
    await saveConnection(fixture, request, {
      id: 'vendor',
      model: 'deepseek-flash',
      endpoint: vendor.url,
      preset: 'deepseek',
      models: [
        { id: 'deepseek-flash', priceInput: 2, priceOutput: 3 },
      ],
    });
    await select(fixture, request, 'vendor', 'deepseek-flash', 'high');
    await send(fixture, request, 'early', 'EARLY-BIG ' + 'x'.repeat(200_000));
    await waitTurn(fixture, request, 1);
    const shrink = await call<{ applied: string[] }>(fixture, request, {
      method: 'model-settings-update',
      connection: 'vendor',
      model: 'deepseek-flash',
      requestId: 'shrink',
      changes: { contextWindow: 1000 },
    });
    expect(shrink.applied).toContain('contextWindow');
    await send(fixture, request, 'after', 'AFTER-SHRINK');
    await waitTurn(fixture, request, 2);

    const events = await allEvents(fixture, request);
    const diary = events.filter(
      (event) => event.type === 'background/usage' && event.data.purpose === 'compaction',
    );
    expect(diary.length, '日记出站后要有后台用量事实').toBeGreaterThan(0);
    for (const event of diary) {
      expect(event.data.connection).toBe('vendor');
      expect(event.data.model).toBe('deepseek-flash');
      expect(event.data.usage).toEqual({ inputTokens: 83, outputTokens: 17 });
    }
    const summaries = events.filter(
      (event) =>
        event.type === 'compaction/summary' &&
        event.data.usage?.inputTokens === 131 &&
        event.data.usage?.outputTokens === 23,
    );
    expect(summaries.length, '摘要用量另记').toBeGreaterThan(0);
    expect(summaries[0].data.model).toBe('deepseek-flash');

    // 正式读面：状态统计从同一份会话日志加总用量，价格按实际连接（字面价 2/3）算。
    let input = 0;
    let output = 0;
    for (const event of events) {
      const usage =
        event.type === 'assistant/message' || event.type === 'compaction/summary' || event.type === 'background/usage'
          ? event.data.usage
          : null;
      if (!usage) continue;
      input += usage.inputTokens ?? 0;
      output += usage.outputTokens ?? 0;
    }
    expect(input).toBeGreaterThanOrEqual(83 + 131);
    const status = await call<{ stats?: AnyJson }>(fixture, request, { method: 'status' });
    expect(status.stats?.inputTokens).toBe(input);
    expect(status.stats?.outputTokens).toBe(output);
    expect(status.stats?.costUsd).toBeCloseTo((input * 2 + output * 3) / 1e6, 12);
  } finally {
    await vendor.close();
    await fixture.close();
  }
});

test('手动压缩：空闲同连接换模型和档后，摘要按新值出站并记实际模型', async ({ request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  const vendor = await startVendor();
  try {
    await saveConnection(fixture, request, {
      id: 'vendor',
      model: 'deepseek-flash',
      endpoint: vendor.url,
      preset: 'deepseek',
      models: [
        { id: 'deepseek-flash', priceInput: 2, priceOutput: 3 },
        { id: 'deepseek-v4-pro', priceInput: 4, priceOutput: 6 },
      ],
    });
    await select(fixture, request, 'vendor', 'deepseek-flash', 'high');
    await send(fixture, request, 'first', '第一句');
    await waitTurn(fixture, request, 1);
    await select(fixture, request, 'vendor', 'deepseek-v4-pro', 'low');

    const compact = await call<{ compacted?: AnyJson | null }>(fixture, request, {
      method: 'compact',
      commandId: 't13514ad-manual',
    });
    expect(compact.compacted).toBeTruthy();

    const summary = vendor.requests.find((body) =>
      JSON.stringify(body).includes('compaction engine'),
    );
    expect(summary, '手动压缩要真发摘要请求').toBeTruthy();
    expect(summary!.model).toBe('deepseek-v4-pro');
    expect(summary!.output_config?.effort).toBe('low');
    expect(summary!.thinking?.budget_tokens).toBe(4096);

    const events = await allEvents(fixture, request);
    const summaryEvent = events.find((event) => event.type === 'compaction/summary');
    expect(summaryEvent?.data.model).toBe('deepseek-v4-pro');
    expect(summaryEvent?.data.usage?.inputTokens).toBe(131);
    expect(summaryEvent?.data.usage?.outputTokens).toBe(23);
  } finally {
    await vendor.close();
    await fixture.close();
  }
});

test('做梦：记录实际连接，记忆页和监控按那条连接计价', async ({ page, request }) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ t135DreamSeed: true });
  const vendor = await startVendor();
  try {
    await saveConnection(fixture, request, {
      id: 'dream-a',
      model: 'MiniMax-M2.7',
      endpoint: vendor.url,
      preset: 'custom',
      models: [{ id: 'MiniMax-M2.7', priceInput: 2, priceOutput: 3 }],
    });
    await saveConnection(fixture, request, {
      id: 'dream-b',
      model: 'MiniMax-M2.7',
      endpoint: vendor.url,
      preset: 'custom',
      models: [{ id: 'MiniMax-M2.7', priceInput: 10, priceOutput: 30 }],
    });
    await call(fixture, request, {
      method: 'background-models-update',
      dream: { mode: 'model', connection: 'dream-b', model: 'MiniMax-M2.7', effort: 'high' },
    });
    const before = await call<{ dream: { runs: AnyJson[] } }>(fixture, request, {
      method: 'memory-read',
    });
    const beforeRuns = before.dream.runs.length;
    const started = await call<{ message: string }>(fixture, request, {
      method: 'memory-action',
      action: { kind: 'dream-now' },
    });
    expect(started.message).toBe('开始整理');

    let run: AnyJson | undefined;
    await expect
      .poll(
        async () => {
          const read = await call<{ dream: { runs: AnyJson[] } }>(fixture, request, {
            method: 'memory-read',
          });
          run = read.dream.runs.find(
            (item) =>
              item.model === 'MiniMax-M2.7' && item.outcome !== 'running' && item.costUsd != null,
          );
          return run ? String(run.outcome) : 'running';
        },
        { timeout: 120_000 },
      )
      .toBe('done');
    expect(run, '这次做梦记录').toBeTruthy();
    const report = JSON.parse(String(run!.reportJson)) as AnyJson;
    expect(report.connection).toBe('dream-b');
    const dreamRequests = vendor.requests.length;
    expect(dreamRequests).toBeGreaterThan(0);
    const expected = (dreamRequests * 50 * 10 + dreamRequests * 3 * 30) / 1e6;
    const pageCost = Number(run!.costUsd);
    expect(pageCost).toBeCloseTo(expected, 12);
    expect(pageCost).not.toBeCloseTo((dreamRequests * 50 * 2 + dreamRequests * 3 * 3) / 1e6, 12);

    const snapshot = await call<{
      models: { key: string; isDream: boolean; costUsd?: number | null }[];
    }>(fixture, request, { method: 'monitor-snapshot', range: 'today', timezone: 'Asia/Shanghai' });
    const row = snapshot.models.find((item) => item.isDream && item.key === 'MiniMax-M2.7');
    expect(row, '监控有这次做梦的一行').toBeTruthy();
    expect(Number(row!.costUsd)).toBeCloseTo(pageCost, 12);
    expect(beforeRuns).toBeGreaterThanOrEqual(1);

    // D190：页面只显示读面。做梦卡是范围合计，记忆页那一次是本次花费。
    const shownRun = '$' + pageCost.toFixed(3);
    const dreamTotal = snapshot.models
      .filter((item) => item.isDream)
      .reduce((sum, item) => sum + Number(item.costUsd ?? 0), 0);
    const shownTotal = '$' + dreamTotal.toFixed(3);
    await page.setViewportSize({ width: 1440, height: 1100 });
    await page.goto(urlOf(fixture, '#monitor?tab=cost'));
    await expect(page.locator('[data-kind="dream-card"]')).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('[data-kind="dream-card-cost"]')).toHaveText(shownTotal);
    await page.screenshot({ path: 'test-results/t13514ad-d190-monitor-1440.png' });
    await page.locator('[data-kind="dream-card"]').click();
    await expect(page.locator('#mem-dream')).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('#mem-dream')).toContainText('本次花费 ' + shownRun);
    await page.screenshot({ path: 'test-results/t13514ad-d190-memory-1440.png' });
    await page.setViewportSize({ width: 640, height: 900 });
    await page.goto(urlOf(fixture, '#monitor?tab=cost'));
    await expect(page.locator('[data-kind="dream-card"]')).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('[data-kind="dream-card-cost"]')).toHaveText(shownTotal);
    await page.screenshot({ path: 'test-results/t13514ad-d190-monitor-640.png' });
  } finally {
    await vendor.close();
    await fixture.close();
  }
});

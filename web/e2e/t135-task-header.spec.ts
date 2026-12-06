import { test, expect, type APIRequestContext, type Locator, type Page } from '@playwright/test';
import { gunzipSync } from 'node:zlib';
import { mkdir, readdir, readFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { apiPostTo, startKernelFixture } from './service-fixture';
import { formatCost } from '../src/lib/numbers.ts';
import { money } from '../src/data/redLines.ts';

const urlOf = (fixture: { baseUrl: string; token: string }, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

async function d190Shot(page: Page, target: Locator, name: string): Promise<void> {
  const dir = process.env.AIOS_D190_EVIDENCE;
  if (!dir) return;
  await mkdir(dir, { recursive: true });
  await target.scrollIntoViewIfNeeded();
  await page.evaluate(
    () =>
      new Promise<void>((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
      ),
  );
  await page.screenshot({ path: path.join(dir, name) });
}

async function sendKind(page: Page, text: string) {
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
}

async function apiJson(
  request: APIRequestContext,
  baseUrl: string,
  token: string,
  body: Record<string, unknown>,
) {
  const response = await apiPostTo(request, baseUrl, token, body);
  if (!response.ok()) {
    throw new Error(body.method + ' 失败：' + response.status() + ' ' + (await response.text()));
  }
  return (await response.json()) as Record<string, unknown>;
}

type ReadResponse = {
  task: {
    id: string;
    attempts: number;
    cancelledAt?: number | null;
    usage?: { tokens: number; costCents?: number | null; costUnknown: number } | null;
  };
  events: { seq: number; type: string; data?: { message?: { content?: { text?: string }[] } } }[];
  lastSeq: number;
  stats?: { costUsd?: number | null; unpriced: boolean } | null;
  ledger: { constraints: unknown[]; notes: unknown[]; history: unknown[] };
  view?: string | null;
};

async function taskRead(
  request: APIRequestContext,
  fixture: { directBaseUrl: string; token: string },
  taskId: string,
  view?: 'header',
): Promise<ReadResponse> {
  return (await apiJson(request, fixture.directBaseUrl, fixture.token, {
    method: 'task-read',
    taskId,
    ...(view ? { view } : {}),
  })) as unknown as ReadResponse;
}

type WorkTask = {
  id: string;
  title: string;
  stage: string;
  attempts: number;
  running: boolean;
  closedAt?: number | null;
  cancelledAt?: number | null;
};

async function workTasks(
  request: APIRequestContext,
  fixture: { directBaseUrl: string; token: string },
): Promise<WorkTask[]> {
  const work = (await apiJson(request, fixture.directBaseUrl, fixture.token, {
    method: 'work',
  })) as unknown as { tasks: WorkTask[] };
  return work.tasks;
}

async function workFact(
  request: APIRequestContext,
  fixture: { directBaseUrl: string; token: string },
  taskId: string,
) {
  return (await workTasks(request, fixture)).find((task) => task.id === taskId);
}

function costText(cents: number, unknown = 0): string {
  return formatCost(cents / 100, unknown > 0);
}

const PROBE = () => {
  const Original = window.WebSocket;
  const state = {
    sockets: [] as { url: string; socket: WebSocket }[],
    events: [] as { kind: 'created' | 'open' | 'close'; at: number; code?: number }[],
    frames: [] as { type: string | null; taskId: string | null; at: number }[],
    /** 任务 WS（/ws?task=）收到的帧；它会收到整库任务 id 的 changed。 */
    taskFrames: [] as { type: string | null; taskId: string | null; at: number }[],
    /** 页面发起的 task-read（请求级）。 */
    requests: [] as ReadFact[],
    /** 页面自己的 json() 解析完的 task-read（消费级；回包原样，不 clone、不代解析）。 */
    parsed: [] as ReadFact[],
    inFlight: 0,
    blockRoot: false,
  };
  const probeWindow = window as unknown as {
    __aiosProbe: typeof state;
    __aiosCloseRoot: () => void;
    __aiosCloseTask: () => void;
  };
  probeWindow.__aiosProbe = state;
  const isRoot = (url: string) => !url.includes('monitor=1') && !url.includes('task=');
  const now = () => performance.now();
  probeWindow.__aiosCloseRoot = () => {
    for (const entry of state.sockets) {
      if (!isRoot(entry.url)) continue;
      try {
        entry.socket.close();
      } catch {
        // 已经断了。
      }
    }
  };
  probeWindow.__aiosCloseTask = () => {
    for (const entry of state.sockets) {
      if (!entry.url.includes('task=')) continue;
      try {
        entry.socket.close();
      } catch {
        // 已经断了。
      }
    }
  };
  window.WebSocket = class extends Original {
    constructor(url: string | URL, protocols?: string | string[]) {
      super(url, protocols);
      const target = String(url);
      state.sockets.push({ url: target, socket: this });
      if (isRoot(target)) {
        state.events.push({ kind: 'created', at: now() });
        this.addEventListener('open', () => state.events.push({ kind: 'open', at: now() }));
        this.addEventListener('close', (event) =>
          state.events.push({ kind: 'close', at: now(), code: event.code }),
        );
        this.addEventListener('message', (event) => {
          let type: string | null = null;
          let taskId: string | null = null;
          try {
            const frame = JSON.parse(String(event.data)) as { type?: unknown; taskId?: unknown };
            type = typeof frame.type === 'string' ? frame.type : null;
            taskId = typeof frame.taskId === 'string' ? frame.taskId : null;
          } catch {
            type = null;
          }
          state.frames.push({ type, taskId, at: now() });
        });
        if (state.blockRoot) {
          queueMicrotask(() => {
            try {
              this.close();
            } catch {
              // 已经断了。
            }
          });
        }
      }
      if (target.includes('task=')) {
        this.addEventListener('message', (event) => {
          let type: string | null = null;
          let taskId: string | null = null;
          try {
            const frame = JSON.parse(String(event.data)) as { type?: unknown; taskId?: unknown };
            type = typeof frame.type === 'string' ? frame.type : null;
            taskId = typeof frame.taskId === 'string' ? frame.taskId : null;
          } catch {
            type = null;
          }
          state.taskFrames.push({ type, taskId, at: now() });
        });
      }
    }
  };
  const originalFetch = window.fetch;
  window.fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
    let body: { method?: unknown; taskId?: unknown; view?: unknown } | null = null;
    try {
      body = typeof init?.body === 'string' ? JSON.parse(init.body) : null;
    } catch {
      body = null;
    }
    if (body?.method !== 'task-read') return originalFetch.call(window, input, init);
    const taskId = typeof body.taskId === 'string' ? body.taskId : null;
    const requestView = typeof body.view === 'string' ? body.view : null;
    state.inFlight += 1;
    state.requests.push({
      taskId,
      view: requestView,
      costCents: null,
      tokens: null,
      lastSeq: null,
      statsCostUsd: null,
      statsUnpriced: null,
      at: now(),
    });
    try {
      const response = await originalFetch.call(window, input, init);
      // .15c 的观察法：包生产响应的 json()，页面代码自己解析时才记一笔。
      // 不 clone、不替页面解析；回包内容和送达都不动。
      const pageJson = response.json.bind(response);
      response.json = async () => {
        const value = await pageJson();
        const read = value as {
          view?: string | null;
          lastSeq?: number;
          task?: { usage?: { costCents?: number | null; tokens?: number } | null };
          stats?: { costUsd?: number | null; unpriced?: boolean } | null;
        };
        state.parsed.push({
          taskId,
          view: read.view ?? requestView,
          costCents: read.task?.usage?.costCents ?? null,
          tokens: read.task?.usage?.tokens ?? null,
          lastSeq: read.lastSeq ?? null,
          statsCostUsd: read.stats?.costUsd ?? null,
          statsUnpriced: read.stats?.unpriced ?? null,
          at: now(),
        });
        return value;
      };
      return response;
    } finally {
      state.inFlight -= 1;
    }
  };
};

type ReadFact = {
  taskId: string | null;
  view: string | null;
  costCents: number | null;
  tokens: number | null;
  /** 回包自带的正式日志末端；请求级观察为 null。 */
  lastSeq: number | null;
  /** 回包 stats 的花费（美元）；只有完整读有。 */
  statsCostUsd: number | null;
  statsUnpriced: boolean | null;
  at: number;
};

type FrameFact = { type: string | null; taskId: string | null; at: number };

type ProbeSnapshot = {
  rootOpen: number;
  rootCreated: number;
  events: { kind: 'created' | 'open' | 'close'; at: number; code?: number }[];
  /** 根 WS 的帧（liveRoot 的共享头部读者吃这一路）。 */
  frames: FrameFact[];
  /** 任务 WS 的帧（changed 是整库广播，不按任务筛）。 */
  taskFrames: FrameFact[];
  requests: ReadFact[];
  parsed: ReadFact[];
  inFlight: number;
};

async function probeSnapshot(page: Page): Promise<ProbeSnapshot> {
  return page.evaluate(() => {
    const state = (
      window as unknown as {
        __aiosProbe: {
          sockets: { url: string; socket: WebSocket }[];
          events: { kind: 'created' | 'open' | 'close'; at: number; code?: number }[];
          frames: { type: string | null; taskId: string | null; at: number }[];
          taskFrames: { type: string | null; taskId: string | null; at: number }[];
          requests: { taskId: string | null; view: string | null; costCents: number | null; tokens: number | null; at: number }[];
          parsed: { taskId: string | null; view: string | null; costCents: number | null; tokens: number | null; at: number }[];
          inFlight: number;
        };
      }
    ).__aiosProbe;
    const roots = state.sockets.filter(
      (entry) => !entry.url.includes('monitor=1') && !entry.url.includes('task='),
    );
    return {
      rootOpen: roots.filter((entry) => entry.socket.readyState === WebSocket.OPEN).length,
      rootCreated: roots.length,
      events: state.events,
      frames: state.frames,
      taskFrames: state.taskFrames,
      requests: state.requests,
      parsed: state.parsed,
      inFlight: state.inFlight,
    };
  });
}

type UsageFact = { kind: 'assistant' | 'summary' | 'background'; model: string; input: number; output: number };
type SessionFacts = { usages: UsageFact[]; summaries: UsageFact[]; tokens: number };

function tokensOf(usage: { inputTokens?: number; outputTokens?: number } | undefined) {
  return { input: usage?.inputTokens ?? 0, output: usage?.outputTokens ?? 0 };
}

type SessionRow = {
  type?: string;
  data?: Record<string, unknown>;
};

/** 找到任务会话那份落盘日志并逐行解析（尾部正在写的不完整行跳过）。 */
async function taskSessionRows(dataDir: string): Promise<SessionRow[]> {
  const dir = path.join(dataDir, 'sessions');
  const names = await readdir(dir);
  for (const name of names) {
    if (!name.endsWith('.jsonl')) continue;
    const text = await readFile(path.join(dir, name), 'utf8');
    if (!text.includes('"name":"task_report"')) continue;
    const rows: SessionRow[] = [];
    for (const line of text.split('\n')) {
      if (line.trim() === '') continue;
      try {
        rows.push(JSON.parse(line) as SessionRow);
      } catch {
        // 尾部还没写完的一行：这一轮不算，等下次读。
      }
    }
    return rows;
  }
  throw new Error('找不到任务会话日志');
}

/** 任务这一轮真的收尾（最后一行是 turn/end）；尾部那句话落盘以后才取写前基线。 */
async function waitTaskTurnSettled(dataDir: string): Promise<void> {
  await expect
    .poll(async () => (await taskSessionRows(dataDir)).at(-1)?.type ?? '', { timeout: 30_000 })
    .toBe('turn/end');
}

/** 从任务会话落盘日志取用量事实；不经过服务的算价。 */
async function taskSessionFacts(dataDir: string): Promise<SessionFacts> {
  const usages: UsageFact[] = [];
  const summaries: UsageFact[] = [];
  for (const row of await taskSessionRows(dataDir)) {
    const data = (row.data ?? {}) as {
      usage?: { inputTokens?: number; outputTokens?: number };
      model?: string;
      message?: { source?: { model?: string } };
    };
    if (!data.usage) continue;
    const tokens = tokensOf(data.usage);
    if (row.type === 'assistant/message') {
      usages.push({ kind: 'assistant', model: data.message?.source?.model ?? '', ...tokens });
    } else if (row.type === 'compaction/summary') {
      const fact: UsageFact = { kind: 'summary', model: data.model ?? '', ...tokens };
      usages.push(fact);
      summaries.push(fact);
    } else if (row.type === 'background/usage') {
      usages.push({ kind: 'background', model: data.model ?? '', ...tokens });
    }
  }
  return {
    usages,
    summaries,
    tokens: usages.reduce((sum, fact) => sum + fact.input + fact.output, 0),
  };
}

let pricePromise: Promise<{ input: number; output: number }> | null = null;
/** 目录里 deepseek-flash 的生效价（美元/百万 token）；这是产品目录自带的同一份价。 */
function flashPrice(): Promise<{ input: number; output: number }> {
  pricePromise ??= (async () => {
    const catalogPath = path.resolve(
      path.dirname(fileURLToPath(import.meta.url)),
      '../../crates/model/src/catalog/models.dev.json.gz',
    );
    const catalog = JSON.parse(gunzipSync(await readFile(catalogPath)).toString('utf8')) as {
      deepseek: { models: Record<string, { cost: { input: number; output: number } }> };
    };
    const cost = catalog.deepseek.models['deepseek-flash'].cost;
    return { input: cost.input, output: cost.output };
  })();
  return pricePromise;
}

function rawCost(facts: SessionFacts, price: { input: number; output: number }): number {
  return facts.usages.reduce(
    (sum, fact) => sum + fact.input * price.input + fact.output * price.output,
    0,
  ) / 1_000_000;
}

function rawCostOf(usage: UsageFact, price: { input: number; output: number }): number {
  return (usage.input * price.input + usage.output * price.output) / 1_000_000;
}

function centsOf(usd: number): number {
  return Math.round(usd * 100);
}

function assertFixedPriceUsage(facts: SessionFacts): void {
  for (const fact of facts.usages) {
    if (fact.model !== 'deepseek-flash') {
      throw new Error('回放用量换了模型，价目失去固定出处：' + JSON.stringify(fact));
    }
  }
}

/** 等落盘的摘要事件出现（写回执之后，文件里真的多了一条带用量的摘要）。 */
async function waitForSummary(dataDir: string, count: number): Promise<SessionFacts> {
  await expect
    .poll(async () => (await taskSessionFacts(dataDir)).summaries.length, { timeout: 30_000 })
    .toBeGreaterThanOrEqual(count);
  return taskSessionFacts(dataDir);
}

function exactSummaryIncrement(input: {
  before: SessionFacts;
  after: SessionFacts;
  price: { input: number; output: number };
  beforeCents: number;
  afterCents: number;
  beforeTokens: number;
  afterTokens: number;
  attempts: number;
}): { afterCents: number; deltaCents: number } {
  assertFixedPriceUsage(input.before);
  assertFixedPriceUsage(input.after);
  expect(input.attempts, '一次 Attempt 才按一次分单位舍入').toBe(1);
  expect(input.after.summaries.length).toBe(input.before.summaries.length + 1);
  expect(input.after.usages.length).toBe(input.before.usages.length + 1);
  const summary = input.after.summaries[input.after.summaries.length - 1];
  expect(summary.input).toBe(1_000_000);
  expect(summary.output).toBe(3);
  expect(input.after.tokens - input.before.tokens).toBe(1_000_003);
  expect(input.afterTokens - input.beforeTokens).toBe(1_000_003);
  const beforeRaw = rawCost(input.before, input.price);
  const afterRaw = rawCost(input.after, input.price);
  expect(Math.abs(afterRaw - beforeRaw - rawCostOf(summary, input.price))).toBeLessThan(1e-9);
  const beforeCents = centsOf(beforeRaw);
  const afterCents = centsOf(afterRaw);
  expect(input.beforeCents, '服务写的写前金额等于日志独立算的').toBe(beforeCents);
  expect(input.afterCents, '服务写的写后金额等于日志独立算的').toBe(afterCents);
  // 不含「只按摘要价再舍入一次」的误差：这里直接按整段日志的前后差算。
  expect(input.afterCents - input.beforeCents).toBe(afterCents - beforeCents);
  return { afterCents, deltaCents: afterCents - beforeCents };
}

function findUserEvent(before: ReadResponse, text: string) {
  return [...before.events].reverse().find(
    (event) =>
      event.type === 'user/message' &&
      (event.data?.message?.content ?? []).some((block) => block.text?.includes(text)),
  );
}

/**
 * 正常入口：Kind 派一个任务，任务跑起来后在任务对话里说一句（真实用户消息），
 * 等它交 ready 再接受关闭。监控「今天跑完的」只列已关闭任务。
 */
async function finishWriteTask(
  page: Page,
  fixture: { baseUrl: string; directBaseUrl: string; token: string },
  request: APIRequestContext,
): Promise<string> {
  const beforeIds = new Set((await workTasks(request, fixture)).map((task) => task.id));
  await page.goto(urlOf(fixture, '#kind'));
  // 回放脚本的 task_accept 原话是「查一下」；任务标题/要求来自同一份脚本。
  await sendKind(page, '查一下');
  await expect
    .poll(
      async () => (await workTasks(request, fixture)).find((task) => !beforeIds.has(task.id))?.id ?? '',
      { timeout: 20_000 },
    )
    .not.toBe('');
  const taskId = (await workTasks(request, fixture)).find((task) => !beforeIds.has(task.id))!.id;
  await expect
    .poll(async () => (await workFact(request, fixture, taskId))?.running === true, {
      timeout: 20_000,
    })
    .toBe(true);
  // 任务在跑时用户自己的话：结束后总结要选的就是这一句。
  await apiJson(request, fixture.directBaseUrl, fixture.token, {
    method: 'task-say',
    taskId,
    text: '先只看新闻归档',
  });
  const card = page.locator('[data-kind="task-result"]').last();
  await expect(card).toBeVisible({ timeout: 60_000 });
  await card.getByRole('button', { name: '接受', exact: true }).click();
  await expect(card.locator('[data-kind="task-accepted"]')).toHaveText(/你接受了/, {
    timeout: 30_000,
  });
  return taskId;
}

/**
 * 正常入口派一件写任务，等到结果卡出现但**先不点接受**。
 * 账本夹具在结果卡之前记一条 rejected；接受前它必须还在用。
 */
async function createReportedTask(
  page: Page,
  fixture: { baseUrl: string; directBaseUrl: string; token: string },
  request: APIRequestContext,
): Promise<{ taskId: string; card: Locator }> {
  const beforeIds = new Set((await workTasks(request, fixture)).map((task) => task.id));
  await page.goto(urlOf(fixture, '#kind'));
  await sendKind(page, '查一下');
  await expect
    .poll(
      async () => (await workTasks(request, fixture)).find((task) => !beforeIds.has(task.id))?.id ?? '',
      { timeout: 20_000 },
    )
    .not.toBe('');
  const taskId = (await workTasks(request, fixture)).find((task) => !beforeIds.has(task.id))!.id;
  await expect
    .poll(async () => (await workFact(request, fixture, taskId))?.running === true, {
      timeout: 20_000,
    })
    .toBe(true);
  const card = page.locator('[data-kind="task-result"]').last();
  await expect(card).toBeVisible({ timeout: 60_000 });
  await waitTaskTurnSettled(fixture.dataDir);
  await expect
    .poll(async () => (await workFact(request, fixture, taskId))?.running === false, {
      timeout: 30_000,
    })
    .toBe(true);
  return { taskId, card };
}

async function openFinishedRow(
  page: Page,
  fixture: { baseUrl: string; token: string },
  taskId: string,
) {
  await page.goto(urlOf(fixture, '#monitor?tab=live'));
  await expect(page.locator('[data-page="monitor"]')).toBeVisible({ timeout: 30_000 });
  const row = page.locator('[data-kind="live-row"][data-task-id="' + taskId + '"]');
  await expect(row).toBeVisible({ timeout: 30_000 });
  const cost = row.locator('[data-kind="live-row-cost"]');
  await expect(cost).not.toHaveText('…', { timeout: 30_000 });
  return { row, cost, taskId };
}

test('任务头部投影：结束后总结让监控行的金额当场更新，两形态头部一致', async ({
  page,
  request,
}) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t135TaskHeader: true });
  try {
    const taskId = await finishWriteTask(page, fixture, request);
    await waitTaskTurnSettled(fixture.dataDir);
    const { row, cost } = await openFinishedRow(page, fixture, taskId);

    const before = await taskRead(request, fixture, taskId);
    const beforeFacts = await taskSessionFacts(fixture.dataDir);
    const price = await flashPrice();
    const beforeCents = before.task.usage?.costCents;
    expect(beforeCents).not.toBeNull();
    const beforeWork = await workFact(request, fixture, taskId);
    expect(before.events.length).toBeGreaterThan(0, '缺省形态仍有事件页');
    expect(await workFact(request, fixture, taskId)).toEqual(beforeWork);

    // 页面不重挂：结束前放一个标记，更新后仍在。
    await page.evaluate(() => {
      (window as unknown as { __t135NoReload: string }).__t135NoReload = 'kept';
    });
    const rowIdsBefore = await page.locator('[data-kind="live-row"]').evaluateAll((nodes) =>
      nodes.map((node) => node.getAttribute('data-task-id')),
    );

    const beforeText = (await cost.textContent()) ?? '';
    const userEvent = findUserEvent(before, '先只看新闻归档');
    expect(userEvent, '任务会话里有用户自己说的那句话').toBeTruthy();
    const rewind = await apiJson(request, fixture.directBaseUrl, fixture.token, {
      method: 'rewind',
      action: 'summarize-from',
      fromSeq: userEvent!.seq,
      taskId,
    });
    expect(rewind.applied, '结束后总结要有写入回执').toBeTruthy();

    await expect
      .poll(async () => (await cost.textContent()) ?? '', { timeout: 30_000 })
      .not.toBe(beforeText);
    // 等它真的变成新金额，而不是中间态。
    const after = await taskRead(request, fixture, taskId);
    const afterFacts = await waitForSummary(fixture.dataDir, beforeFacts.summaries.length + 1);
    const afterCents = after.task.usage?.costCents;
    expect(afterCents).not.toBeNull();
    const exact = exactSummaryIncrement({
      before: beforeFacts,
      after: afterFacts,
      price,
      beforeCents: beforeCents!,
      afterCents: afterCents!,
      beforeTokens: before.task.usage!.tokens,
      afterTokens: after.task.usage!.tokens,
      attempts: after.task.attempts,
    });
    expect(exact.deltaCents).toBeGreaterThan(0);
    console.log('task-header exact', JSON.stringify({
      beforeCents: beforeCents!,
      afterCents: exact.afterCents,
      deltaCents: exact.deltaCents,
      beforeTokens: before.task.usage!.tokens,
      afterTokens: after.task.usage!.tokens,
    }));
    await expect(cost).toHaveText(costText(exact.afterCents, after.task.usage!.costUnknown), {
      timeout: 30_000,
    });

    // 正式任务读与实时行相等；视图没有重挂、关闭时间和 Attempt 没变。
    const header = await taskRead(request, fixture, taskId, 'header');
    expect(header.view).toBe('header');
    expect(header.events).toEqual([]);
    expect(header.stats).toBeUndefined();
    expect(header.ledger).toEqual({ constraints: [], notes: [], history: [] });
    expect(header.lastSeq).toBe(after.lastSeq);
    expect(header.task.usage).toEqual(after.task.usage);
    expect(await page.evaluate(() => (window as unknown as { __t135NoReload?: string }).__t135NoReload)).toBe('kept');
    expect(after.task.attempts).toBe(before.task.attempts);
    expect(after.task.cancelledAt).toBe(before.task.cancelledAt);
    const afterWork = await workFact(request, fixture, taskId);
    expect(afterWork?.closedAt).toBe(beforeWork?.closedAt);
    expect(afterWork?.stage).toBe(beforeWork?.stage);
    expect(
      await page.locator('[data-kind="live-row"]').evaluateAll((nodes) =>
        nodes.map((node) => node.getAttribute('data-task-id')),
      ),
    ).toEqual(rowIdsBefore);
    await expect(row).toBeVisible();
    // D190：同一页在宽/窄两档的实际排版，金额是服务端算出的同一份。
    await page.setViewportSize({ width: 1440, height: 900 });
    await d190Shot(page, page.locator('[data-kind="live-today-total"]'), 'd190-task-header-1440.png');
    await page.setViewportSize({ width: 640, height: 900 });
    await d190Shot(page, page.locator('[data-kind="live-today-total"]'), 'd190-task-header-640.png');
  } finally {
    await fixture.close();
  }
});

test('任务头部投影：只断该浏览器根 WS，另一入口再写，重连 ready 后原页补读', async ({
  page,
  request,
}) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ t135TaskHeader: true });
  try {
    const taskId = await finishWriteTask(page, fixture, request);
    await waitTaskTurnSettled(fixture.dataDir);
    await page.addInitScript(PROBE);
    const { cost } = await openFinishedRow(page, fixture, taskId);
    const before = await taskRead(request, fixture, taskId);
    const beforeFacts = await taskSessionFacts(fixture.dataDir);
    const price = await flashPrice();
    const beforeCents = before.task.usage?.costCents;
    expect(beforeCents).not.toBeNull();
    const beforeText = (await cost.textContent()) ?? '';
    expect(beforeText).toContain('$');
    const beforeWork = await workFact(request, fixture, taskId);
    await page.evaluate(() => {
      (window as unknown as { __t135NoReload: string }).__t135NoReload = 'kept';
    });
    const rowIdsBefore = await page.locator('[data-kind="live-row"]').evaluateAll((nodes) =>
      nodes.map((node) => node.getAttribute('data-task-id')),
    );

    // 初始读落地：根 WS 真的连上过、收到过 ready，且没有在途的 task-read。
    await expect
      .poll(async () => (await probeSnapshot(page)).frames.some((frame) => frame.type === 'ready'), {
        timeout: 20_000,
      })
      .toBe(true);
    await expect.poll(async () => (await probeSnapshot(page)).inFlight, { timeout: 20_000 }).toBe(0);

    // 只断根 WS（monitor=1 / task= 的 socket 不动），并让重连先连不上。
    const disconnectMark = (await probeSnapshot(page)).events.length;
    const disconnectFrameMark = (await probeSnapshot(page)).frames.length;
    await page.evaluate(() => {
      const state = (window as unknown as { __aiosProbe: { blockRoot: boolean } }).__aiosProbe;
      state.blockRoot = true;
      (window as unknown as { __aiosCloseRoot: () => void }).__aiosCloseRoot();
    });
    // 真的关掉了：有 close 事件，没有 OPEN 的根 socket，而且重连尝试确实被挡住。
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).events
            .slice(disconnectMark)
            .filter((event) => event.kind === 'close').length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(0);
    await expect.poll(async () => (await probeSnapshot(page)).rootOpen, { timeout: 20_000 }).toBe(0);
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).events
            .slice(disconnectMark)
            .filter((event) => event.kind === 'created').length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(1);
    await expect.poll(async () => (await probeSnapshot(page)).rootOpen, { timeout: 5_000 }).toBe(0);

    const userEvent = findUserEvent(before, '先只看新闻归档');
    expect(userEvent, '任务会话里有用户自己说的那句话').toBeTruthy();
    const rewind = await apiJson(request, fixture.directBaseUrl, fixture.token, {
      method: 'rewind',
      action: 'summarize-from',
      fromSeq: userEvent!.seq,
      taskId,
    });
    expect(rewind.applied, '断线期间的写入要有回执').toBeTruthy();
    // 持久化可回读：文件里真的多了一条带用量的摘要，金额按这条独立算。
    const afterFacts = await waitForSummary(fixture.dataDir, beforeFacts.summaries.length + 1);
    const after = await taskRead(request, fixture, taskId);
    const afterCents = after.task.usage?.costCents;
    expect(afterCents).not.toBeNull();
    const exact = exactSummaryIncrement({
      before: beforeFacts,
      after: afterFacts,
      price,
      beforeCents: beforeCents!,
      afterCents: afterCents!,
      beforeTokens: before.task.usage!.tokens,
      afterTokens: after.task.usage!.tokens,
      attempts: after.task.attempts,
    });
    expect(exact.deltaCents).toBeGreaterThan(0);
    console.log('task-header disconnect exact', JSON.stringify({
      beforeCents: beforeCents!,
      afterCents: exact.afterCents,
      deltaCents: exact.deltaCents,
      beforeTokens: before.task.usage!.tokens,
      afterTokens: after.task.usage!.tokens,
    }));

    // 断线期间页面没有收到任何根帧，也没有在途 task-read；金额先不动。
    const disconnected = await probeSnapshot(page);
    expect(disconnected.frames.slice(disconnectFrameMark)).toEqual([]);
    expect(disconnected.inFlight).toBe(0);
    expect((await cost.textContent()) ?? '').toBe(beforeText);

    // 放行重连：等实际 open 和 ready，不按固定时间赌。
    const releaseMark = (await probeSnapshot(page)).events.length;
    const releaseFrameMark = (await probeSnapshot(page)).frames.length;
    const releaseReadMark = (await probeSnapshot(page)).parsed.length;
    await page.evaluate(() => {
      (window as unknown as { __aiosProbe: { blockRoot: boolean } }).__aiosProbe.blockRoot = false;
    });
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).events
            .slice(releaseMark)
            .some((event) => event.kind === 'open'),
        { timeout: 30_000 },
      )
      .toBe(true);
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).frames
            .slice(releaseFrameMark)
            .some((frame) => frame.type === 'ready'),
        { timeout: 30_000 },
      )
      .toBe(true);
    // ready 之后共享读者真的补了一次投影，页面跟着到新金额。
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).parsed.slice(releaseReadMark).filter(
            (read) => read.view === 'header' && read.costCents === exact.afterCents,
          ).length,
        { timeout: 30_000 },
      )
      .toBeGreaterThan(0);
    await expect(cost).toHaveText(costText(exact.afterCents, after.task.usage!.costUnknown), {
      timeout: 30_000,
    });
    expect(after.task.attempts).toBe(before.task.attempts);
    expect(after.task.cancelledAt).toBe(before.task.cancelledAt);
    expect(
      await page.evaluate(() => (window as unknown as { __t135NoReload?: string }).__t135NoReload),
    ).toBe('kept');
    const afterWork = await workFact(request, fixture, taskId);
    expect(afterWork?.closedAt).toBe(beforeWork?.closedAt);
    expect(afterWork?.stage).toBe(beforeWork?.stage);
    expect(
      await page.locator('[data-kind="live-row"]').evaluateAll((nodes) =>
        nodes.map((node) => node.getAttribute('data-task-id')),
      ),
    ).toEqual(rowIdsBefore);
    await expect(page.locator('[data-page="monitor"]')).toBeVisible();
  } finally {
    await fixture.close();
  }
});

test('任务头部投影：旧完整包晚到且页面解析后，金额仍是新投影（生产 json() 观察）', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t135TaskHeader: true });
  try {
    const taskId = await finishWriteTask(page, fixture, request);
    await waitTaskTurnSettled(fixture.dataDir);
    await page.addInitScript(PROBE);
    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    const usage = page.locator('[data-kind="task-usage"]');
    await expect(usage).toBeVisible({ timeout: 30_000 });

    const before = await taskRead(request, fixture, taskId);
    const beforeFacts = await taskSessionFacts(fixture.dataDir);
    const price = await flashPrice();
    const beforeCents = before.task.usage?.costCents;
    expect(beforeCents).not.toBeNull();
    const beforeUsageText = '花费 ' + money(beforeCents);
    await expect(usage).toContainText(beforeUsageText, { timeout: 30_000 });
    // 挂载时的完整读和投影都落地，之后扣住的才是写前旧包。
    await expect.poll(async () => (await probeSnapshot(page)).inFlight, { timeout: 20_000 }).toBe(0);
    // 首屏这次挂载只为这一页取一次：完整读自带头部，不再另发一条窄读。
    const mounted = await probeSnapshot(page);
    const mountReads = mounted.requests.filter((read) => read.taskId === taskId);
    expect(mountReads.map((read) => read.view), '首屏只发一次完整读，不另发窄读').toEqual([null]);
    expect(
      mounted.parsed.filter((read) => read.taskId === taskId).length,
      '这条完整读由页面自己的 json() 解析',
    ).toBeGreaterThan(0);

    let held = 0;
    let releaseHeld: (() => void) | null = null;
    let heldSeen: () => void = () => {};
    const heldSeenPromise = new Promise<void>((resolve) => {
      heldSeen = resolve;
    });
    const heldGate = new Promise<void>((resolve) => {
      releaseHeld = resolve;
    });
    let armed = false;
    let heldWasFull = false;
    let heldCents: number | null = null;
    await page.route('**/api', async (route) => {
      const requestBody = route.request().postData();
      let body: { method?: string; view?: string } | null = null;
      try {
        body = requestBody ? (JSON.parse(requestBody) as { method?: string; view?: string }) : null;
      } catch {
        body = null;
      }
      if (armed && held === 0 && body?.method === 'task-read' && body.view == null) {
        // 真服务先算好这份写前快照，只把送达扣在浏览器这一侧；回包原样放行。
        const response = await route.fetch();
        const status = response.status();
        const headers = response.headers();
        const payload = await response.text();
        try {
          heldCents = (JSON.parse(payload) as { task?: { usage?: { costCents?: number | null } | null } })
            .task?.usage?.costCents ?? null;
        } catch {
          heldCents = null;
        }
        held += 1;
        heldWasFull = true;
        heldSeen();
        await heldGate;
        await route.fulfill({ status, headers, body: payload });
        return;
      }
      await route.continue();
    });
    armed = true;
    // 翻页（滚到顶）会触发页面自己的完整 task-read（带 beforeSeq）；真回包扣在浏览器侧，
    // 两个 WS 都不动，后面的 task-changed 还能进来。翻页本来就该完整读，不是由 changed 触发的。
    await page.locator('[data-kind="task-scroll"]').evaluate((element) => {
      element.scrollTop = 0;
      element.dispatchEvent(new Event('scroll', { bubbles: true }));
    });
    await heldSeenPromise;
    expect(heldWasFull, '扣住的是页面的完整 task-read').toBe(true);
    expect(held, '只扣住这一份旧包').toBe(1);
    expect(heldCents, '扣住的是写前金额').toBe(beforeCents);
    // 扣住的请求发生在这条线之前；清空观察，只看写入之后页面为同一条变化取了几路。
    await page.evaluate(() => {
      const state = (
        window as unknown as { __aiosProbe: { requests: unknown[]; parsed: unknown[] } }
      ).__aiosProbe;
      state.requests = [];
      state.parsed = [];
    });
    const frameMark = (await probeSnapshot(page)).frames.length;
    const taskFrameMark = (await probeSnapshot(page)).taskFrames.length;

    const userEvent = findUserEvent(before, '先只看新闻归档');
    expect(userEvent, '任务会话里有用户自己说的那句话').toBeTruthy();
    const rewind = await apiJson(request, fixture.directBaseUrl, fixture.token, {
      method: 'rewind',
      action: 'summarize-from',
      fromSeq: userEvent!.seq,
      taskId,
    });
    expect(rewind.applied, '写入要有回执').toBeTruthy();
    const afterFacts = await waitForSummary(fixture.dataDir, beforeFacts.summaries.length + 1);
    const after = await taskRead(request, fixture, taskId);
    const afterCents = after.task.usage?.costCents;
    expect(afterCents).not.toBeNull();
    const exact = exactSummaryIncrement({
      before: beforeFacts,
      after: afterFacts,
      price,
      beforeCents: beforeCents!,
      afterCents: afterCents!,
      beforeTokens: before.task.usage!.tokens,
      afterTokens: after.task.usage!.tokens,
      attempts: after.task.attempts,
    });
    const afterUsageText = '花费 ' + money(exact.afterCents);
    // 被扣住的还是写前旧包；新投影先落地，页面到新值（等页面自己的 json() 解析过）。
    await expect(usage).toContainText(afterUsageText, { timeout: 30_000 });
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).parsed.filter(
            (read) => read.view === 'header' && read.costCents === exact.afterCents,
          ).length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(0);

    // 同一条 changed 两路都到了：根 WS 走共享投影；任务 WS 只是整库广播
    // （旧实现在这里直接完整读本页）。头部金额仍只由共享投影负责。
    const during = await probeSnapshot(page);
    const rootSameIdFrames = during.frames
      .slice(frameMark)
      .filter((frame) => frame.type === 'task-changed' && frame.taskId === taskId).length;
    const taskSameIdFrames = during.taskFrames
      .slice(taskFrameMark)
      .filter((frame) => frame.type === 'task-changed' && frame.taskId === taskId).length;
    expect(rootSameIdFrames, '同 id 的 changed 真的从根 WS 来了').toBeGreaterThan(0);
    expect(taskSameIdFrames, '任务 WS 也广播了同一条 changed（旧双取的入口）').toBeGreaterThan(0);
    // 结束总结让会话日志多了一条带用量的事件：这是真会话缺口，页面补一次完整读
    // 把事件/账本/统计带回来（统计条的花费追上服务端 stats），不是为头部再取一遍。
    const afterStats = after.stats;
    expect(afterStats?.costUsd ?? null, '写后 task-read 带目录价统计').not.toBeNull();
    const expectedStatsCost = formatCost(afterStats!.costUsd!, afterStats!.unpriced);
    const statsCost = page.locator('[data-kind="task-stats"] [data-kind="stats-cost"]');
    await expect(statsCost).toContainText(expectedStatsCost, { timeout: 30_000 });
    console.log('task-header single refresh', JSON.stringify({
      rootSameIdFrames,
      taskSameIdFrames,
      statsCost: expectedStatsCost,
    }));

    // 放行写前旧包：它要在新投影之后才被页面解析。
    releaseHeld?.();
    releaseHeld = null;
    await expect
      .poll(
        async () => {
          const reads = (await probeSnapshot(page)).parsed;
          let newest = -1;
          let stale = -1;
          for (let index = 0; index < reads.length; index += 1) {
            const read = reads[index];
            if (read.view === 'header' && read.costCents === exact.afterCents) newest = index;
            if (read.view == null && read.costCents === beforeCents) stale = index;
          }
          return newest >= 0 && stale > newest;
        },
        { timeout: 30_000 },
      )
      .toBe(true);
    // 等到的是页面自己的 json() 解析（不是观察者 clone、不是两帧布局）；解析完金额仍是新值。
    await expect(usage).toContainText(afterUsageText);
    await expect(usage).not.toContainText(money(beforeCents));
    console.log('task-header late full', JSON.stringify({
      heldCents,
      afterCents: exact.afterCents,
      deltaCents: exact.deltaCents,
      staleParsedAfterNew: true,
    }));

    // D190：这一页宽/窄两档的实际排版，金额是共享事实里的同一个新值。
    await page.setViewportSize({ width: 1440, height: 900 });
    await d190Shot(page, page.locator('[data-pane="task-conversation"]'), 'd190-taskchat-1440.png');
    await page.setViewportSize({ width: 640, height: 900 });
    await d190Shot(page, usage, 'd190-taskchat-640.png');

    const header = await taskRead(request, fixture, taskId, 'header');
    expect(header.task.usage).toEqual(after.task.usage);
    expect(after.task.attempts).toBe(before.task.attempts);
    expect(after.task.cancelledAt).toBe(before.task.cancelledAt);
  } finally {
    await fixture.close();
  }
});

test('任务对话：别的任务的 changed 不触发本页完整读', async ({ page, request }) => {
  test.setTimeout(180_000);
  // 预置任务库给出「别的任务」：同一真服务、真任务行，不是另造回包。
  const fixture = await startKernelFixture({ t135TaskHeader: true, t062TaskGraphs: true });
  try {
    const taskId = await finishWriteTask(page, fixture, request);
    await waitTaskTurnSettled(fixture.dataDir);
    await page.addInitScript(PROBE);
    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    const usage = page.locator('[data-kind="task-usage"]');
    await expect(usage).toBeVisible({ timeout: 30_000 });
    // 挂载读完、任务 WS 也连上以后再看别的任务的变化。
    await expect.poll(async () => (await probeSnapshot(page)).inFlight, { timeout: 20_000 }).toBe(0);
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).taskFrames.filter((frame) => frame.type === 'ready').length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(0);

    const other = (await workTasks(request, fixture)).find((task) => task.id !== taskId);
    expect(other, '任务库里另有一件真任务').toBeTruthy();
    // 真项目（改归属要有去处）；建项目自己也走 task-changed 空 id，先做掉再记起点。
    const created = await apiJson(request, fixture.directBaseUrl, fixture.token, {
      method: 'project_create',
      name: 'T135.14q 别的任务',
      goal: '证明别的 id 的 changed 不触发本页完整读',
    });
    const projectId = (created.project as { id: string }).id;

    // ③ 一次同 id 的 changed（只改归属、不写会话事件）：金额/头部只由共享投影取一次。
    const sameIdParsedMark = (await probeSnapshot(page)).parsed.length;
    const sameIdRequestMark = (await probeSnapshot(page)).requests.length;
    const sameIdFrameMark = (await probeSnapshot(page)).frames.length;
    const sameIdTaskFrameMark = (await probeSnapshot(page)).taskFrames.length;
    await apiJson(request, fixture.directBaseUrl, fixture.token, {
      method: 'task_set_project',
      taskId,
      projectId,
    });
    // 这一条真的被页面解析过（共享投影）；解析前后都没有别的 task-read 混进来。
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).parsed
            .slice(sameIdParsedMark)
            .filter((read) => read.taskId === taskId && read.view === 'header').length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(0);
    const sameId = await probeSnapshot(page);
    const sameIdReads = sameId.requests
      .slice(sameIdRequestMark)
      .filter((read) => read.taskId === taskId);
    const sameIdRootFrames = sameId.frames
      .slice(sameIdFrameMark)
      .filter((frame) => frame.type === 'task-changed' && frame.taskId === taskId).length;
    const sameIdTaskFrames = sameId.taskFrames
      .slice(sameIdTaskFrameMark)
      .filter((frame) => frame.type === 'task-changed' && frame.taskId === taskId).length;
    expect(sameIdRootFrames, '同 id 的 changed 真的从根 WS 来了').toBeGreaterThan(0);
    expect(sameIdTaskFrames, '任务 WS 也广播了同一条 changed（旧双取的入口）').toBeGreaterThan(0);
    expect(sameIdReads.every((read) => read.view === 'header'), '只为头部取投影，不另发完整读').toBe(true);
    expect(sameIdReads.length, '每条同 id 通知只发一条头部投影读').toBe(sameIdRootFrames);
    console.log('task-header same id', JSON.stringify({
      rootSameIdFrames: sameIdRootFrames,
      taskSameIdFrames: sameIdTaskFrames,
      headerReads: sameIdReads.length,
      fullReads: sameIdReads.filter((read) => read.view == null).length,
    }));

    const requestMark = (await probeSnapshot(page)).requests.length;
    const taskFrameMark = (await probeSnapshot(page)).taskFrames.length;

    // 外部改另一件任务的归属：真服务写任务库，并广播它的 task-changed。
    await apiJson(request, fixture.directBaseUrl, fixture.token, {
      method: 'task_set_project',
      taskId: other!.id,
      projectId,
    });
    // 本页的任务 WS 真的收到了别的 id 的 changed（旧实现会在这里完整读本页）。
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).taskFrames
            .slice(taskFrameMark)
            .filter((frame) => frame.type === 'task-changed' && frame.taskId === other!.id).length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(0);

    // 帧到达时页面自己的处理器已经同步跑完；这时本页不该为别的 id 发起任何 task-read。
    const after = await probeSnapshot(page);
    const pageReads = after.requests.slice(requestMark).filter((read) => read.taskId === taskId);
    expect(pageReads, '别的 id 的 changed 不触发本页的完整读或投影读').toEqual([]);
    await expect(usage).toBeVisible();
    await expect(page.locator('[data-kind="task-full-title"]')).toBeVisible();
    const otherFrames = after.taskFrames
      .slice(taskFrameMark)
      .filter((frame) => frame.type === 'task-changed' && frame.taskId === other!.id).length;
    expect(otherFrames, '别的 id 的 changed 确实到过本页任务 WS').toBeGreaterThan(0);
    console.log('task-header other id', JSON.stringify({
      otherTaskId: other!.id,
      pageReads: pageReads.length,
      otherIdFrames: otherFrames,
    }));
  } finally {
    await fixture.close();
  }
});

test('任务账本：外部接受结果后，在用叙述条转历史（同页与重开）', async ({ page, request }) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ t135TaskHeader: true });
  try {
    const { taskId, card } = await createReportedTask(page, fixture, request);
    // 真服务回执：接受前这条叙述还在用，历史为空。
    const before = await taskRead(request, fixture, taskId);
    expect(before.task.accepted).toBe(false);
    expect(before.ledger.notes, '接受前有一条在用叙述').toHaveLength(1);
    expect(before.ledger.history, '接受前没有历史').toHaveLength(0);
    expect((before.ledger.notes[0] as { text: string }).text).toContain('缓存不可行');

    // 第二个标签页打开任务对话；接受从另一个页面的结果卡点。
    const taskPage = await page.context().newPage();
    await taskPage.addInitScript(PROBE);
    await taskPage.goto(urlOf(fixture, '#taskchat:' + taskId));
    await expect(taskPage.locator('[data-pane="task-conversation"]')).toBeVisible({
      timeout: 30_000,
    });
    // 页面已经接上根 WS：接受后的同 id 头部投影要能被这页收到。
    await expect
      .poll(
        async () =>
          (await probeSnapshot(taskPage)).frames.some((frame) => frame.type === 'ready'),
        { timeout: 20_000 },
      )
      .toBe(true);
    await expect.poll(async () => (await probeSnapshot(taskPage)).inFlight, { timeout: 20_000 }).toBe(0);
    const ledger = taskPage.locator('[data-kind="task-ledger"]');
    await expect(ledger).toBeVisible({ timeout: 30_000 });
    await ledger.locator('[data-kind="task-ledger-toggle"]').click();
    await expect(ledger.locator('[data-kind="ledger-rejected"]')).toContainText('缓存不可行');
    await taskPage.evaluate(() => {
      (window as unknown as { __t135NoReload: string }).__t135NoReload = 'kept';
    });
    const mark = await probeSnapshot(taskPage);

    // 真服务、真结果卡：接受会关掉全部在用叙述条，但不写会话事件、金额也不变。
    await card.getByRole('button', { name: '接受', exact: true }).click();
    await expect(card.locator('[data-kind="task-accepted"]')).toHaveText(/你接受了/, {
      timeout: 30_000,
    });
    await expect
      .poll(async () => (await taskRead(request, fixture, taskId)).task.accepted, {
        timeout: 20_000,
      })
      .toBe(true);
    const after = await taskRead(request, fixture, taskId);
    expect(after.ledger.notes, '服务账本：接受后没有在用条目').toHaveLength(0);
    expect(after.ledger.history, '服务账本：条目进历史').toHaveLength(1);
    expect((after.ledger.history[0] as { closedWhy?: string }).closedWhy).toBe('任务已关闭');

    // 已打开的页不重挂：账本跟着同 id 通知换成正式读回的账本。
    await expect(ledger.locator('[data-kind="ledger-rejected"]')).toHaveCount(0);
    const historyToggle = ledger.locator('[data-kind="ledger-history-toggle"]');
    await expect(historyToggle).toContainText('历史 1 条');
    await historyToggle.click();
    await expect(ledger.locator('[data-kind="ledger-history"]')).toContainText('缓存不可行');
    await expect(ledger.locator('[data-kind="ledger-history"]')).toContainText('任务已关闭');
    expect(
      await taskPage.evaluate(() => (window as unknown as { __t135NoReload?: string }).__t135NoReload),
    ).toBe('kept');

    const reads = (await probeSnapshot(taskPage)).requests
      .slice(mark.requests.length)
      .filter((read) => read.taskId === taskId);
    const headerReads = reads.filter((read) => read.view === 'header').length;
    const fullReads = reads.filter((read) => read.view == null).length;
    // 普通改归属仍是只投影（前一条用例）；接受这条确实变了账本，才允许一次正式读回。
    expect(headerReads, '同 id 通知仍先走共享头部投影').toBeGreaterThan(0);
    expect(fullReads, '接受后用正式 task-read 换账本').toBeGreaterThan(0);
    console.log(
      'task-header accept ledger',
      JSON.stringify({
        beforeNotes: before.ledger.notes.length,
        afterNotes: after.ledger.notes.length,
        afterHistory: after.ledger.history.length,
        headerReads,
        fullReads,
      }),
    );

    await taskPage.setViewportSize({ width: 1440, height: 900 });
    await d190Shot(taskPage, ledger, 'd190-task-ledger-history-1440.png');
    await taskPage.setViewportSize({ width: 640, height: 900 });
    await d190Shot(taskPage, ledger, 'd190-task-ledger-history-640.png');

    // 重开：从正式 task-read 读回同一份账本，不是靠上一页内存。
    await taskPage.reload();
    await expect(taskPage.locator('[data-pane="task-conversation"]')).toBeVisible({
      timeout: 30_000,
    });
    const again = taskPage.locator('[data-kind="task-ledger"]');
    await expect(again).toBeVisible({ timeout: 30_000 });
    await again.locator('[data-kind="task-ledger-toggle"]').click();
    await expect(again.locator('[data-kind="ledger-rejected"]')).toHaveCount(0);
    const againHistory = again.locator('[data-kind="ledger-history-toggle"]');
    await expect(againHistory).toContainText('历史 1 条');
    await againHistory.click();
    await expect(again.locator('[data-kind="ledger-history"]')).toContainText('缓存不可行');
    await expect(again.locator('[data-kind="ledger-history"]')).toContainText('任务已关闭');
    await taskPage.close();
  } finally {
    await fixture.close();
  }
});

test('任务正文：旧末页在途、新投影先到时，分隔与统计补齐（重开一致）', async ({
  page,
  request,
}) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ t135TaskHeader: true });
  try {
    const taskId = await finishWriteTask(page, fixture, request);
    await waitTaskTurnSettled(fixture.dataDir);
    await page.addInitScript(PROBE);

    let held = 0;
    let heldLastSeq: number | null = null;
    let heldCents: number | null = null;
    let heldSeen: () => void = () => {};
    const heldSeenPromise = new Promise<void>((resolve) => {
      heldSeen = resolve;
    });
    let releaseHeld: (() => void) | null = null;
    const heldGate = new Promise<void>((resolve) => {
      releaseHeld = resolve;
    });
    await page.route('**/api', async (route) => {
      const post = route.request().postData();
      let body: { method?: string; view?: string; taskId?: string } | null = null;
      try {
        body = post ? (JSON.parse(post) as { method?: string; view?: string; taskId?: string }) : null;
      } catch {
        body = null;
      }
      if (held === 0 && body?.method === 'task-read' && body.view == null && body.taskId === taskId) {
        // 真服务先算好这份写前末页，只把送达扣在浏览器侧；回包原样放行。
        const response = await route.fetch();
        const status = response.status();
        const headers = response.headers();
        const payload = await response.text();
        const value = JSON.parse(payload) as ReadResponse;
        heldLastSeq = value.lastSeq;
        heldCents = value.task.usage?.costCents ?? null;
        held += 1;
        heldSeen();
        await heldGate;
        await route.fulfill({ status, headers, body: payload });
        return;
      }
      await route.continue();
    });

    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    await heldSeenPromise;
    expect(held, '扣住首屏那条完整读（末页）').toBe(1);
    // 投影走根 WS：等它真的连上再写，避免把「页面还没订阅」当成产品缺口。
    await expect
      .poll(async () => (await probeSnapshot(page)).frames.some((frame) => frame.type === 'ready'), {
        timeout: 20_000,
      })
      .toBe(true);

    const before = await taskRead(request, fixture, taskId);
    const beforeFacts = await taskSessionFacts(fixture.dataDir);
    const price = await flashPrice();
    const beforeCents = before.task.usage?.costCents;
    expect(beforeCents).not.toBeNull();
    expect(heldCents, '扣住的回包是写前金额').toBe(beforeCents);
    expect(heldLastSeq, '扣住的是写前日志末端').toBe(before.lastSeq);

    const userEvent = findUserEvent(before, '先只看新闻归档');
    expect(userEvent, '任务会话里有用户自己说的那句话').toBeTruthy();
    const rewind = await apiJson(request, fixture.directBaseUrl, fixture.token, {
      method: 'rewind',
      action: 'summarize-from',
      fromSeq: userEvent!.seq,
      taskId,
    });
    expect(rewind.applied, '结束后的总结要有写入回执').toBeTruthy();
    const afterFacts = await waitForSummary(fixture.dataDir, beforeFacts.summaries.length + 1);
    const after = await taskRead(request, fixture, taskId);
    const afterCents = after.task.usage?.costCents;
    expect(afterCents).not.toBeNull();
    const exact = exactSummaryIncrement({
      before: beforeFacts,
      after: afterFacts,
      price,
      beforeCents: beforeCents!,
      afterCents: afterCents!,
      beforeTokens: before.task.usage!.tokens,
      afterTokens: after.task.usage!.tokens,
      attempts: after.task.attempts,
    });
    const afterUsageText = '花费 ' + money(exact.afterCents);
    expect(after.lastSeq, '总结事件推进正式日志末端').toBeGreaterThan(before.lastSeq);

    // 新投影先到：金额和正式 lastSeq 都已在共享事实里，而旧末页还扣着。
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).parsed.filter(
            (read) =>
              read.view === 'header' &&
              read.costCents === exact.afterCents &&
              read.lastSeq === after.lastSeq,
          ).length,
        { timeout: 30_000 },
      )
      .toBeGreaterThan(0);
    await expect(page.locator('[data-kind="task-loading"]')).toBeVisible();
    expect((await probeSnapshot(page)).inFlight, '旧完整读还扣在浏览器侧').toBeGreaterThan(0);
    await page.evaluate(() => {
      (window as unknown as { __t135NoReload: string }).__t135NoReload = 'kept';
    });

    releaseHeld?.();
    releaseHeld = null;
    const conversation = page.locator('[data-pane="task-conversation"]');
    await expect(conversation).toBeVisible({ timeout: 30_000 });
    // 旧包落地之后，页面按正式 lastSeq 补一次正文（不是拿金额或历史页代签）。
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).parsed.filter(
            (read) => read.view == null && (read.lastSeq ?? 0) >= after.lastSeq,
          ).length,
        { timeout: 30_000 },
      )
      .toBeGreaterThan(0);
    const divider = conversation.locator('[data-kind="compaction"][data-manual="from"]');
    await expect(divider).toBeVisible({ timeout: 30_000 });
    expect(after.stats, '写后 task-read 带目录价统计').toBeTruthy();
    const expectedStatsCost = formatCost(after.stats!.costUsd!, after.stats!.unpriced);
    const statsCost = page.locator('[data-kind="task-stats"] [data-kind="stats-cost"]');
    await expect(statsCost).toContainText(expectedStatsCost, { timeout: 30_000 });
    await expect(page.locator('[data-kind="task-usage"]')).toContainText(afterUsageText);
    expect(
      await page.evaluate(() => (window as unknown as { __t135NoReload?: string }).__t135NoReload),
    ).toBe('kept');
    const filled = (await probeSnapshot(page)).parsed.filter(
      (read) => read.view == null && (read.lastSeq ?? 0) >= after.lastSeq,
    );
    console.log(
      'task-header old-page fill',
      JSON.stringify({
        heldCents,
        heldLastSeq,
        beforeLastSeq: before.lastSeq,
        afterLastSeq: after.lastSeq,
        fillReads: filled.length,
        statsCost: expectedStatsCost,
        divider: true,
      }),
    );

    await page.setViewportSize({ width: 1440, height: 900 });
    await d190Shot(page, conversation, 'd190-task-divider-1440.png');
    await page.setViewportSize({ width: 640, height: 900 });
    await d190Shot(page, statsCost, 'd190-task-divider-640.png');

    // 重开：同一份日志读回分隔和统计，不靠上一页的补读结果。
    await page.unroute('**/api');
    await page.reload();
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({
      timeout: 30_000,
    });
    await expect(page.locator('[data-kind="compaction"][data-manual="from"]')).toBeVisible({
      timeout: 30_000,
    });
    await expect(
      page.locator('[data-kind="task-stats"] [data-kind="stats-cost"]'),
    ).toContainText(expectedStatsCost, { timeout: 30_000 });
    await expect(page.locator('[data-kind="task-usage"]')).toContainText(afterUsageText);
  } finally {
    await fixture.close();
  }
});

test('任务正文：已打开页的旧末页在途、新投影先到，补分隔/统计', async ({ page, request }) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ t135TaskHeader: true });
  try {
    const taskId = await finishWriteTask(page, fixture, request);
    await waitTaskTurnSettled(fixture.dataDir);
    await page.addInitScript(PROBE);
    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    const usage = page.locator('[data-kind="task-usage"]');
    await expect(usage).toBeVisible({ timeout: 30_000 });
    await expect.poll(async () => (await probeSnapshot(page)).inFlight, { timeout: 20_000 }).toBe(0);
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).taskFrames.filter((frame) => frame.type === 'ready').length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(0);

    const before = await taskRead(request, fixture, taskId);
    const beforeFacts = await taskSessionFacts(fixture.dataDir);
    const price = await flashPrice();
    const beforeCents = before.task.usage?.costCents;
    expect(beforeCents).not.toBeNull();
    const statsCost = page.locator('[data-kind="task-stats"] [data-kind="stats-cost"]');
    const beforeStatsCost = formatCost(before.stats!.costUsd!, before.stats!.unpriced);
    await expect(statsCost).toContainText(beforeStatsCost, { timeout: 30_000 });

    // 断开任务 WS：onclose 和重连 onopen 各触发一次 refreshHeader（都是旧末页完整读）。
    // 根 WS 不动，所以后面的投影仍能到页面。
    let armed = true;
    const held: { lastSeq: number | null; cents: number | null }[] = [];
    let release: (() => void) | null = null;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    await page.route('**/api', async (route) => {
      const post = route.request().postData();
      let body: { method?: string; view?: string; taskId?: string } | null = null;
      try {
        body = post ? (JSON.parse(post) as { method?: string; view?: string; taskId?: string }) : null;
      } catch {
        body = null;
      }
      if (armed && body?.method === 'task-read' && body.view == null && body.taskId === taskId) {
        const response = await route.fetch();
        const status = response.status();
        const headers = response.headers();
        const payload = await response.text();
        const value = JSON.parse(payload) as ReadResponse;
        held.push({
          lastSeq: value.lastSeq,
          cents: value.task.usage?.costCents ?? null,
        });
        await gate;
        await route.fulfill({ status, headers, body: payload });
        return;
      }
      await route.continue();
    });
    const taskFrameMark = (await probeSnapshot(page)).taskFrames.length;
    await page.evaluate(() => {
      (window as unknown as { __aiosCloseTask: () => void }).__aiosCloseTask();
    });
    await expect.poll(async () => held.length, { timeout: 20_000 }).toBeGreaterThanOrEqual(2);
    // 重连真的开了：第二条 refreshHeader 的入口存在（不是只扣到 onclose 那条）。
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).taskFrames
            .slice(taskFrameMark)
            .filter((frame) => frame.type === 'ready').length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(0);
    for (const fact of held) {
      expect(fact.lastSeq, '扣住的是写前日志末端').toBe(before.lastSeq);
      expect(fact.cents, '扣住的回包是写前金额').toBe(beforeCents);
    }
    const heldBeforeWrite = held.length;

    const userEvent = findUserEvent(before, '先只看新闻归档');
    expect(userEvent, '任务会话里有用户自己说的那句话').toBeTruthy();
    const rewind = await apiJson(request, fixture.directBaseUrl, fixture.token, {
      method: 'rewind',
      action: 'summarize-from',
      fromSeq: userEvent!.seq,
      taskId,
    });
    expect(rewind.applied, '结束后的总结要有写入回执').toBeTruthy();
    const afterFacts = await waitForSummary(fixture.dataDir, beforeFacts.summaries.length + 1);
    const after = await taskRead(request, fixture, taskId);
    const afterCents = after.task.usage?.costCents;
    expect(afterCents).not.toBeNull();
    const exact = exactSummaryIncrement({
      before: beforeFacts,
      after: afterFacts,
      price,
      beforeCents: beforeCents!,
      afterCents: afterCents!,
      beforeTokens: before.task.usage!.tokens,
      afterTokens: after.task.usage!.tokens,
      attempts: after.task.attempts,
    });
    const afterUsageText = '花费 ' + money(exact.afterCents);
    expect(after.lastSeq).toBeGreaterThan(before.lastSeq);

    // 新投影先到（金额和正式 lastSeq 都已到页面），旧末页仍扣着。
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).parsed.filter(
            (read) =>
              read.view === 'header' &&
              read.costCents === exact.afterCents &&
              read.lastSeq === after.lastSeq,
          ).length,
        { timeout: 30_000 },
      )
      .toBeGreaterThan(0);
    await expect(usage).toContainText(afterUsageText, { timeout: 30_000 });

    // 放行写前旧包；页面只应把它当作旧正文，补读追上统计/分隔。
    armed = false;
    release?.();
    release = null;
    const expectedStatsCost = formatCost(after.stats!.costUsd!, after.stats!.unpriced);
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).parsed.filter(
            (read) => read.view == null && read.statsCostUsd === after.stats!.costUsd,
          ).length,
        { timeout: 30_000 },
      )
      .toBeGreaterThan(0);
    const divider = page.locator('[data-kind="compaction"][data-manual="from"]');
    await expect(divider).toBeVisible({ timeout: 30_000 });
    await expect(statsCost).toContainText(expectedStatsCost, { timeout: 30_000 });
    await expect(usage).toContainText(afterUsageText);
    console.log(
      'task-header refreshed old tail',
      JSON.stringify({
        heldBeforeWrite,
        heldLastSeqs: held.map((fact) => fact.lastSeq),
        beforeLastSeq: before.lastSeq,
        afterLastSeq: after.lastSeq,
        statsCost: expectedStatsCost,
        divider: true,
      }),
    );

    await page.unroute('**/api');
    await page.reload();
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({
      timeout: 30_000,
    });
    await expect(page.locator('[data-kind="compaction"][data-manual="from"]')).toBeVisible({
      timeout: 30_000,
    });
    await expect(
      page.locator('[data-kind="task-stats"] [data-kind="stats-cost"]'),
    ).toContainText(expectedStatsCost, { timeout: 30_000 });
    await expect(page.locator('[data-kind="task-usage"]')).toContainText(afterUsageText);
  } finally {
    await fixture.close();
  }
});

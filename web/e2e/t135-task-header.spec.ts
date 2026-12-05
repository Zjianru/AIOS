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
  stats?: unknown;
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
    frames: [] as { type: string | null; at: number }[],
    reads: [] as { view: string | null; costCents: number | null; tokens: number | null; at: number }[],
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
          try {
            type = String((JSON.parse(String(event.data)) as { type?: unknown }).type ?? '');
          } catch {
            type = null;
          }
          state.frames.push({ type, at: now() });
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
    }
  };
  const originalFetch = window.fetch;
  window.fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
    let isTaskRead = false;
    try {
      const body = typeof init?.body === 'string' ? JSON.parse(init.body) : null;
      isTaskRead = (body as { method?: unknown } | null)?.method === 'task-read';
    } catch {
      isTaskRead = false;
    }
    if (isTaskRead) state.inFlight += 1;
    try {
      const response = await originalFetch.call(window, input, init);
      if (isTaskRead) {
        const copy = response.clone();
        void copy
          .json()
          .then((data: unknown) => {
            const read = data as {
              view?: string | null;
              task?: { usage?: { costCents?: number | null; tokens?: number } | null };
            };
            state.reads.push({
              view: read.view ?? null,
              costCents: read.task?.usage?.costCents ?? null,
              tokens: read.task?.usage?.tokens ?? null,
              at: now(),
            });
          })
          .catch(() => {
            // 不是 JSON 就不记；不影响页面自己的读。
          });
      }
      return response;
    } finally {
      if (isTaskRead) state.inFlight -= 1;
    }
  };
};

type ProbeSnapshot = {
  rootOpen: number;
  rootCreated: number;
  events: { kind: 'created' | 'open' | 'close'; at: number; code?: number }[];
  frames: { type: string | null; at: number }[];
  reads: { view: string | null; costCents: number | null; tokens: number | null; at: number }[];
  inFlight: number;
};

async function probeSnapshot(page: Page): Promise<ProbeSnapshot> {
  return page.evaluate(() => {
    const state = (
      window as unknown as {
        __aiosProbe: {
          sockets: { url: string; socket: WebSocket }[];
          events: { kind: 'created' | 'open' | 'close'; at: number; code?: number }[];
          frames: { type: string | null; at: number }[];
          reads: { view: string | null; costCents: number | null; tokens: number | null; at: number }[];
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
      reads: state.reads,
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
    const releaseReadMark = (await probeSnapshot(page)).reads.length;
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
          (await probeSnapshot(page)).reads.slice(releaseReadMark).filter(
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

test('任务头部投影：旧完整包晚到，不能把新投影的金额盖回去', async ({ page, request }) => {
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
    await page.evaluate(() => {
      const state = (window as unknown as { __aiosProbe: { reads: unknown[] } }).__aiosProbe;
      state.reads = [];
    });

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
    // 断任务 WS 会触发页面自己的完整 task-read；不碰根 WS，后面的 task-changed 还能进来。
    await page.evaluate(() => {
      (window as unknown as { __aiosCloseTask: () => void }).__aiosCloseTask();
    });
    await heldSeenPromise;
    expect(heldWasFull, '扣住的是页面的完整 task-read').toBe(true);
    expect(held, '只扣住这一份旧包').toBe(1);
    expect(heldCents, '扣住的是写前金额').toBe(beforeCents);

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
    // 被扣住的还是写前旧包；新投影已经先落地，页面到新值。
    await expect(usage).toContainText(afterUsageText, { timeout: 30_000 });
    await expect
      .poll(
        async () =>
          (await probeSnapshot(page)).reads.filter(
            (read) => read.view === 'header' && read.costCents === exact.afterCents,
          ).length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(0);

    // 放行写前旧包：它要在新投影之后才被页面解析。
    releaseHeld?.();
    releaseHeld = null;
    await expect
      .poll(
        async () => {
          const reads = (await probeSnapshot(page)).reads;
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
    // 等页面把这份旧包真的解析完（两帧布局屏障），金额仍是新值。
    await page.evaluate(
      () =>
        new Promise<void>((resolve) =>
          requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
        ),
    );
    await expect(usage).toContainText(afterUsageText);
    await expect(usage).not.toContainText(money(beforeCents));
    console.log('task-header late full', JSON.stringify({
      heldCents,
      afterCents: exact.afterCents,
      deltaCents: exact.deltaCents,
      staleParsedAfterNew: true,
    }));

    const header = await taskRead(request, fixture, taskId, 'header');
    expect(header.task.usage).toEqual(after.task.usage);
    expect(after.task.attempts).toBe(before.task.attempts);
    expect(after.task.cancelledAt).toBe(before.task.cancelledAt);
  } finally {
    await fixture.close();
  }
});

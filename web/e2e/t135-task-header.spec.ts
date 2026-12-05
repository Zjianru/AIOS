import { test, expect, type APIRequestContext, type Locator, type Page } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import path from 'node:path';
import { apiPostTo, startKernelFixture } from './service-fixture';
import { formatCost } from '../src/lib/numbers.ts';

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

/** 只有该浏览器里的根 WS 断开；HTTP 和监控 WS 不动，也不伪造任何 API 回包。 */
const DROP_ROOT_WS = () => {
  const Original = window.WebSocket;
  const sockets: { url: string; socket: WebSocket }[] = [];
  (window as unknown as { __aiosSockets: typeof sockets }).__aiosSockets = sockets;
  (window as unknown as { __aiosBlockRoot: boolean }).__aiosBlockRoot = false;
  window.WebSocket = class extends Original {
    constructor(url: string | URL, protocols?: string | string[]) {
      super(url, protocols);
      sockets.push({ url: String(url), socket: this });
      const blocked = (window as unknown as { __aiosBlockRoot: boolean }).__aiosBlockRoot;
      if (blocked && !String(url).includes('monitor=1') && !String(url).includes('task=')) {
        queueMicrotask(() => {
          try {
            this.close();
          } catch {
            // 已经断了。
          }
        });
      }
    }
  };
};

test('任务头部投影：结束后总结让监控行的金额当场更新，两形态头部一致', async ({
  page,
  request,
}) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t135TaskHeader: true });
  try {
    const taskId = await finishWriteTask(page, fixture, request);
    const { row, cost } = await openFinishedRow(page, fixture, taskId);

    const before = await taskRead(request, fixture, taskId);
    const beforeWork = await workFact(request, fixture, taskId);
    expect(before.events.length).toBeGreaterThan(0, '缺省形态仍有事件页');
    expect(before.task.usage?.costCents).not.toBeNull();
    expect(await workFact(request, fixture, taskId)).toEqual(beforeWork);

    // 页面不重挂：结束前放一个标记，更新后仍在。
    await page.evaluate(() => {
      (window as unknown as { __t135NoReload: string }).__t135NoReload = 'kept';
    });
    const rowIdsBefore = await page.locator('[data-kind="live-row"]').evaluateAll((nodes) =>
      nodes.map((node) => node.getAttribute('data-task-id')),
    );

    const beforeText = (await cost.textContent()) ?? '';
    const userEvent = [...before.events].reverse().find(
      (event) =>
        event.type === 'user/message' &&
        (event.data?.message?.content ?? []).some((block) =>
          block.text?.includes('先只看新闻归档'),
        ),
    );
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
    const afterCents = after.task.usage?.costCents;
    expect(afterCents).not.toBeNull();
    expect(afterCents!).toBeGreaterThan(before.task.usage!.costCents!);
    // 独立定价：摘要报 1,000,000 输入 token，DeepSeek Flash 0.15 美元/百万，
    // 至少 10 美分的非零增量（不靠页面自己反推）。
    expect(afterCents! - before.task.usage!.costCents!).toBeGreaterThanOrEqual(10);
    await expect(cost).toHaveText(costText(afterCents!, after.task.usage!.costUnknown), {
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
    // 监控页开始前装好 WS 观察器：只包浏览器的 WebSocket，不改 HTTP 回包。
    await page.addInitScript(DROP_ROOT_WS);
    const { cost } = await openFinishedRow(page, fixture, taskId);
    const beforeText = (await cost.textContent()) ?? '';
    expect(beforeText).toContain('$');
    const before = await taskRead(request, fixture, taskId);
    const beforeWork = await workFact(request, fixture, taskId);
    await page.evaluate(() => {
      (window as unknown as { __t135NoReload: string }).__t135NoReload = 'kept';
    });
    const rowIdsBefore = await page.locator('[data-kind="live-row"]').evaluateAll((nodes) =>
      nodes.map((node) => node.getAttribute('data-task-id')),
    );

    // 只断根 WS（monitor=1 / task= 的 socket 不动），并让重连先连不上。
    await page.evaluate(() => {
      const state = window as unknown as {
        __aiosBlockRoot: boolean;
        __aiosSockets: { url: string; socket: WebSocket }[];
      };
      state.__aiosBlockRoot = true;
      for (const entry of state.__aiosSockets) {
        if (!entry.url.includes('monitor=1') && !entry.url.includes('task=')) {
          entry.socket.close();
        }
      }
    });
    await expect
      .poll(
        () =>
          page.evaluate(
            () =>
              (window as unknown as { __aiosSockets: { url: string }[] }).__aiosSockets.filter(
                (entry) => !entry.url.includes('monitor=1') && !entry.url.includes('task='),
              ).length,
          ),
        { timeout: 15_000 },
      )
      .toBeGreaterThan(1);

    const userEvent = [...before.events].reverse().find(
      (event) =>
        event.type === 'user/message' &&
        (event.data?.message?.content ?? []).some((block) =>
          block.text?.includes('先只看新闻归档'),
        ),
    );
    expect(userEvent, '任务会话里有用户自己说的那句话').toBeTruthy();
    await apiJson(request, fixture.directBaseUrl, fixture.token, {
      method: 'rewind',
      action: 'summarize-from',
      fromSeq: userEvent!.seq,
      taskId,
    });
    // 断线期间页面拿不到 task-changed：金额先不动。
    await page.waitForTimeout(1500);
    expect((await cost.textContent()) ?? '').toBe(beforeText);

    // 放行重连：下一次退避重连成功，ready 让共享头部读者作废旧读并补取。
    await page.evaluate(() => {
      (window as unknown as { __aiosBlockRoot: boolean }).__aiosBlockRoot = false;
    });
    const after = await taskRead(request, fixture, taskId);
    const afterCents = after.task.usage?.costCents;
    expect(afterCents).not.toBeNull();
    expect(afterCents!).toBeGreaterThan(before.task.usage!.costCents!);
    // 独立定价：摘要报 1,000,000 输入 token，DeepSeek Flash 0.15 美元/百万，
    // 至少 10 美分的非零增量（不靠页面自己反推）。
    expect(afterCents! - before.task.usage!.costCents!).toBeGreaterThanOrEqual(10);
    await expect(cost).toHaveText(costText(afterCents!, after.task.usage!.costUnknown), {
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

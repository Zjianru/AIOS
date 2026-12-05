import { test, expect, type Page, type APIRequestContext, type Response, type TestInfo } from '@playwright/test';
import { mkdir, readdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * 任务对话的两种总结：分隔按选中句的边界落位。
 *
 * 到这里为止在选中句之前，从这里起在选中句之后；live 和刷新后都要保持
 * 选中句、分隔、另一句三者的先后。真实 serve + 回放假模型 + 真页面。
 */

const TITLE = '删掉 sub 再恢复';
const LINE_A = '把 sub 删掉，然后我退回这一步之前';
const LINE_B = '第二句：总结到这里为止的靶子';

const urlOf = (fixture: KernelFixture, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

const taskPane = (page: Page) => page.locator('[data-pane="task-conversation"]');
const input = (page: Page) => taskPane(page).locator('[data-kind="composer-input"]');
const menu = (page: Page) => page.locator('[data-kind="rewind-menu"]');

const dividerOf = (page: Page, action: 'from' | 'upTo') =>
  taskPane(page).locator('[data-kind="compaction"][data-manual="' + action + '"]');

async function sendKind(page: Page, text: string) {
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
}

async function waitFor<T>(label: string, check: () => Promise<T | null | false>): Promise<T> {
  let lastError: unknown = null;
  for (let attempt = 0; attempt < 600; attempt += 1) {
    try {
      const value = await check();
      if (value) return value;
    } catch (error) {
      lastError = error;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error('等不到：' + label + (lastError ? '（最后错误：' + String(lastError) + '）' : ''));
}

async function taskIdOf(fixture: KernelFixture): Promise<string> {
  const root = JSON.parse(
    await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
  ) as { sessionId: string };
  const log = path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl');
  return waitFor('Kind 日志里派出任务', async () => {
    const match = /已派出任务 ([0-9a-f]+)。/.exec(await readFile(log, 'utf8'));
    return match ? match[1] : null;
  });
}

interface TaskHeader {
  attempts: number;
  running: boolean;
  stopped: boolean;
}

async function taskHeader(
  request: APIRequestContext,
  fixture: KernelFixture,
  taskId: string,
): Promise<TaskHeader> {
  const response = await apiPost(request, fixture, { method: 'task-read', taskId });
  if (!response.ok()) {
    throw new Error('task-read ' + response.status() + '：' + (await response.text()));
  }
  return (await response.json()).task as TaskHeader;
}

interface SessionEvent {
  type?: string;
  seq?: number;
  data?: any;
}

async function taskSessionPath(fixture: KernelFixture): Promise<string> {
  const dir = path.join(fixture.dataDir, 'sessions');
  const names = (await readdir(dir)).filter((name) => name.endsWith('.jsonl'));
  for (const name of names) {
    const file = path.join(dir, name);
    const text = await readFile(file, 'utf8');
    if (text.includes('"name":"task_report"')) return file;
  }
  throw new Error('找不到任务会话（没有 task_report 的日志）');
}

function sessionEvents(text: string): SessionEvent[] {
  return text
    .split(String.fromCharCode(10))
    .filter((line) => line.trim().length > 0)
    .map((line) => JSON.parse(line) as SessionEvent);
}

function textOfMessage(message: any): string {
  const blocks = message?.content;
  if (!Array.isArray(blocks)) return '';
  return blocks
    .filter((block) => block?.type === 'text')
    .map((block) => String(block.text ?? ''))
    .join('');
}

function userLineSeq(events: SessionEvent[], line: string): number {
  const found = events.find(
    (event) =>
      event.type === 'user/message' &&
      event.data?.message?.source?.kind === 'user' &&
      textOfMessage(event.data.message) === line,
  );
  if (!found || typeof found.seq !== 'number') throw new Error('会话里找不到用户原话：' + line);
  return found.seq;
}

async function doubleEsc(page: Page): Promise<void> {
  await page.keyboard.press('Escape');
  await expect(page.locator('[data-kind="task-esc-hint"]')).toBeVisible({ timeout: 5_000 });
  await page.keyboard.press('Escape');
  await expect(menu(page)).toBeVisible({ timeout: 10_000 });
  await expect(menu(page)).toHaveAttribute('data-phase', 'list');
}

async function pointConnectionAt(
  request: APIRequestContext,
  fixture: KernelFixture,
  endpoint: string,
): Promise<void> {
  const response = await apiPost(request, fixture, {
    method: 'connection-update',
    id: 'deepseek',
    endpoint,
    model: 'deepseek-flash',
    models: [{ id: 'deepseek-flash' }],
  });
  if (!response.ok()) {
    throw new Error('connection-update 换回放失败：' + response.status() + ' ' + (await response.text()));
  }
}

async function useSummaryReplay(
  request: APIRequestContext,
  fixture: KernelFixture,
): Promise<void> {
  if (!fixture.switchReplay) throw new Error('fixture 没有 switchReplay');
  const endpoint = await fixture.switchReplay('t13513h-routes.json');
  await pointConnectionAt(request, fixture, endpoint);
}

async function specifyCompaction(request: APIRequestContext, fixture: KernelFixture): Promise<void> {
  const response = await apiPost(request, fixture, {
    method: 'background-models-update',
    compaction: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash' },
  });
  expect(response.ok()).toBe(true);
  await expect
    .poll(async () => {
      const read = await apiPost(request, fixture, { method: 'model-settings' });
      const json = (await read.json()) as any;
      const choice = json.backgroundModels?.compaction;
      return choice ? [choice.mode, choice.connection, choice.model, choice.problem ?? null].join('|') : 'missing';
    }, { timeout: 20_000 })
    .toBe('model|deepseek|deepseek-flash|');
}

async function finishTaskWithLines(page: Page, request: APIRequestContext, fixture: KernelFixture) {
  await mkdir(path.join(fixture.dataDir, 'sub'), { recursive: true });
  await writeFile(path.join(fixture.dataDir, 'sub', 'a.txt'), 'one\n');
  await writeFile(path.join(fixture.dataDir, 'sub', 'nested.bin'), Buffer.from([0, 1, 2, 255]));

  const saved = await apiPost(request, fixture, { method: 'settings-update', bash: true });
  expect(saved.ok()).toBe(true);

  await page.goto(urlOf(fixture));
  await sendKind(page, LINE_A);
  const taskId = await taskIdOf(fixture);

  await page.goto(urlOf(fixture, '#taskchat:' + taskId));
  const pane = taskPane(page);
  await expect(pane.locator('[data-kind="task-full-title"]')).toHaveText(TITLE, { timeout: 20_000 });
  await expect(pane.locator('[data-kind="task-state"]')).toHaveText('执行中', { timeout: 20_000 });

  await input(page).fill(LINE_A);
  await input(page).press('Enter');
  await expect(
    pane.locator('[data-kind="user-bubble"]').filter({ hasText: LINE_A }),
  ).toHaveCount(1, { timeout: 20_000 });
  // 第一轮说完、不报结果就先停住：第二句落进新的一轮，两句才各占一个气泡。
  await expect(pane.getByText('先记下了。', { exact: true })).toBeVisible({ timeout: 30_000 });

  await input(page).fill(LINE_B);
  await input(page).press('Enter');
  await expect(
    pane.locator('[data-kind="user-bubble"]').filter({ hasText: LINE_B }),
  ).toHaveCount(1, { timeout: 20_000 });

  await waitFor('任务结束（宿主撤掉）', async () => {
    const header = await taskHeader(request, fixture, taskId);
    return header.running ? null : header;
  });
  await expect
    .poll(
      async () => {
        const response = await apiPost(request, fixture, { method: 'status' });
        return (await response.json()).running as boolean;
      },
      { timeout: 30_000 },
    )
    .toBe(false);

  // 收尾的 turn/end 可能在 socket 关闭后才落盘：刷新一次，页面按日志重算在跑状态。
  await page.reload();
  await expect(pane.locator('[data-kind="task-full-title"]')).toHaveText(TITLE, { timeout: 20_000 });
  await expect(pane.locator('[data-kind="task-state"]')).toHaveText(/待你核|有结果/, {
    timeout: 30_000,
  });
  await expect(page.locator('[data-kind="offline"]')).toHaveCount(0, { timeout: 30_000 });

  return { taskId };
}

async function applySummary(page: Page, action: 'from' | 'upTo'): Promise<void> {
  const target = action === 'from' ? LINE_A : LINE_B;
  await doubleEsc(page);
  const row = menu(page).locator('[data-kind="rewind-row"]').filter({ hasText: target }).first();
  await expect(row).toHaveCount(1);
  await row.click();
  await expect(menu(page)).toHaveAttribute('data-phase', 'actions');
  const button = menu(page).locator(
    action === 'from'
      ? '[data-kind="rewind-action"][data-action="summarize-from"]'
      : '[data-kind="rewind-action"][data-action="summarize-up-to"]',
  );
  await button.click();
  await expect(menu(page)).toHaveCount(0, { timeout: 20_000 });
  await expect(input(page)).toHaveValue(target);
  await expect(dividerOf(page, action)).toHaveCount(1, { timeout: 20_000 });
}

async function waitSummaryEvent(
  fixture: KernelFixture,
  action: 'from' | 'upTo',
  targetSeq: number,
): Promise<SessionEvent> {
  const file = await taskSessionPath(fixture);
  return waitFor('会话日志里的总结标记', async () => {
    const events = sessionEvents(await readFile(file, 'utf8'));
    const source = action === 'from' ? 'rewind:from:' + targetSeq : 'rewind:up-to:' + targetSeq;
    return (
      events.find(
        (event) =>
          event.type === 'compaction/summary' && event.data?.sourceCommandId === source,
      ) ?? null
    );
  });
}

function orderOf(page: Page) {
  return taskPane(page)
    .locator('[data-kind="compaction"][data-manual], [data-kind="user-bubble"]')
    .evaluateAll((nodes) =>
      nodes.map((node) => ({
        kind: node.getAttribute('data-kind'),
        manual: node.getAttribute('data-manual'),
        text: node.textContent ?? '',
      })),
    );
}

function assertDividerBetween(
  order: { kind: string | null; manual: string | null; text: string }[],
  action: 'from' | 'upTo',
): void {
  const dividerIndex = order.findIndex(
    (node) => node.kind === 'compaction' && node.manual === action,
  );
  const aIndex = order.findIndex((node) => node.kind === 'user-bubble' && node.text.includes(LINE_A));
  const bIndex = order.findIndex((node) => node.kind === 'user-bubble' && node.text.includes(LINE_B));
  expect(aIndex).toBeGreaterThanOrEqual(0);
  expect(bIndex).toBeGreaterThan(aIndex);
  expect(dividerIndex).toBeGreaterThan(aIndex);
  expect(dividerIndex).toBeLessThan(bIndex);
}

const lineBubble = (page: Page, text: string) =>
  taskPane(page).locator('[data-kind="user-bubble"]').filter({ hasText: text });

const scrollPane = (page: Page) => taskPane(page).locator('[data-kind="task-scroll"]');

function isOlderPageResponse(response: Response): boolean {
  if (!response.url().endsWith('/api') || response.request().method() !== 'POST') return false;
  let body: { method?: unknown; beforeSeq?: unknown };
  try {
    body = response.request().postDataJSON() as { method?: unknown; beforeSeq?: unknown };
  } catch {
    return false;
  }
  return body.method === 'task-read' && typeof body.beforeSeq === 'number';
}

/**
 * 把目标两句滚进视口。
 *
 * 目标轮次还没插入时，滚真实滚动容器到顶，等产品的 task-read(beforeSeq) 回包，
 * 再用「插入后容器长高」和「目标轮次可见」作为完成证据；不按固定等待时间猜。
 * 目标已经在列表里（这一页够长）就直接滚到它，可见性由 Playwright 自动等布局。
 */
async function scrollBackToLines(page: Page, action: 'from' | 'upTo'): Promise<void> {
  const scroller = scrollPane(page);
  const lineA = lineBubble(page, LINE_A);
  const lineB = lineBubble(page, LINE_B);

  for (let pages = 0; pages < 12; pages += 1) {
    if ((await lineA.count()) > 0 && (await lineB.count()) > 0) break;
    const height = await scroller.evaluate((node) => node.scrollHeight);
    const pageLoaded = page.waitForResponse(isOlderPageResponse, { timeout: 20_000 });
    await scroller.evaluate((node) => node.scrollTo({ top: 0, behavior: 'auto' }));
    const response = await pageLoaded;
    expect(response.ok()).toBe(true);
    const payload = (await response.json()) as { events?: unknown[] };
    if (!payload.events || payload.events.length === 0) {
      throw new Error('翻页没有更早的记录，目标轮次仍未出现');
    }
    // setEvents 插入新页、恢复阅读位置之后容器才长高；这是正式回包已落进页面的完成证据。
    await expect
      .poll(() => scroller.evaluate((node) => node.scrollHeight), { timeout: 20_000 })
      .toBeGreaterThan(height);
  }

  await expect(lineA).toHaveCount(1, { timeout: 20_000 });
  await expect(lineB).toHaveCount(1, { timeout: 20_000 });
  await lineA.first().scrollIntoViewIfNeeded();
  await expect(lineA).toBeInViewport();
  await lineB.first().scrollIntoViewIfNeeded();
  await expect(lineB).toBeInViewport();
  await dividerOf(page, action).scrollIntoViewIfNeeded();
  await expect(dividerOf(page, action)).toBeInViewport();
}

async function afterReload(page: Page, fixture: KernelFixture, action: 'from' | 'upTo') {
  await page.reload();
  await expect(taskPane(page).locator('[data-kind="task-full-title"]')).toHaveText(TITLE, {
    timeout: 20_000,
  });
  await expect(dividerOf(page, action)).toHaveCount(1, { timeout: 20_000 });
  await expect(page.locator('[data-kind="offline"]')).toHaveCount(0, { timeout: 30_000 });
  await scrollBackToLines(page, action);
  return orderOf(page);
}

async function shot(page: Page, testInfo: TestInfo, name: string): Promise<void> {
  const file = testInfo.outputPath(name + '.png');
  await taskPane(page).screenshot({ path: file });
  await testInfo.attach(name, { path: file, contentType: 'image/png' });
}

test('任务对话从这里起总结：live 和刷新后都是选中句、分隔、另一句', async ({ page, request }, testInfo) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t132Rewind: true });
  try {
    await useSummaryReplay(request, fixture);
    const { taskId } = await finishTaskWithLines(page, request, fixture);
    const before = await taskHeader(request, fixture, taskId);
    const file = await taskSessionPath(fixture);
    const seq = userLineSeq(sessionEvents(await readFile(file, 'utf8')), LINE_A);

    await specifyCompaction(request, fixture);
    await applySummary(page, 'from');

    await scrollBackToLines(page, 'from');
    assertDividerBetween(await orderOf(page), 'from');
    await expect(dividerOf(page, 'from')).toContainText('你选的那句到这里');
    await shot(page, testInfo, 'from-live');

    await waitSummaryEvent(fixture, 'from', seq);
    assertDividerBetween(await afterReload(page, fixture, 'from'), 'from');

    const after = await taskHeader(request, fixture, taskId);
    expect(after.attempts).toBe(before.attempts);
    expect(after.running).toBe(false);
    expect(after.stopped).toBe(false);
  } finally {
    await fixture.close();
  }
});

test('任务对话总结到这里为止：live 和刷新后都是选中句之前', async ({ page, request }, testInfo) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t132Rewind: true });
  try {
    await useSummaryReplay(request, fixture);
    const { taskId } = await finishTaskWithLines(page, request, fixture);
    const before = await taskHeader(request, fixture, taskId);
    const file = await taskSessionPath(fixture);
    const seq = userLineSeq(sessionEvents(await readFile(file, 'utf8')), LINE_B);

    await specifyCompaction(request, fixture);
    await applySummary(page, 'upTo');

    await scrollBackToLines(page, 'upTo');
    assertDividerBetween(await orderOf(page), 'upTo');
    await expect(dividerOf(page, 'upTo')).toContainText('你选的那句之前');
    await shot(page, testInfo, 'upTo-live');

    await waitSummaryEvent(fixture, 'upTo', seq);
    assertDividerBetween(await afterReload(page, fixture, 'upTo'), 'upTo');

    const after = await taskHeader(request, fixture, taskId);
    expect(after.attempts).toBe(before.attempts);
    expect(after.running).toBe(false);
    expect(after.stopped).toBe(false);
  } finally {
    await fixture.close();
  }
});

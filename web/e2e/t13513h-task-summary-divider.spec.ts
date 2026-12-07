import { test, expect, type Page, type APIRequestContext, type Response, type TestInfo } from '@playwright/test';
import { mkdir, readdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { apiPost, createFifo, startKernelFixture, type KernelFixture } from './service-fixture';
import { waitForKindReady } from './support/kind-ready';
import { observeRootWire } from './support/root-wire';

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

async function dispatchFromKind(page: Page, fixture: KernelFixture, text: string): Promise<string> {
  const wire = observeRootWire(page);
  await page.goto(urlOf(fixture));
  const { sessionId } = await wire.waitForReady();
  await waitForKindReady(page);
  const cursor = wire.cursor();
  const composer = page.getByPlaceholder('和 Kind 说…');
  await composer.fill(text);
  await composer.press('Enter');
  const receipt = await wire.waitForEvent(sessionId, cursor, (event) =>
    event.type === 'tool/result' && /已派出任务 ([0-9a-f]+)。/.test(JSON.stringify(event.data)), '派出任务回执');
  return /已派出任务 ([0-9a-f]+)。/.exec(JSON.stringify(receipt.data))![1];
}

interface TaskHeader {
  id: string;
  attempts: number;
  running: boolean;
  stopped: boolean;
  reportedAt?: number | null;
  report?: { attempt: number; state: string } | null;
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

interface TaskReadPage {
  task: TaskHeader;
  events: SessionEvent[];
  lastSeq: number;
}

/** 正式 task-read（不带 beforeSeq = 首屏；带 beforeSeq = 旧游标往回一页）。 */
async function taskReadPage(
  request: APIRequestContext,
  fixture: KernelFixture,
  taskId: string,
  beforeSeq?: number,
): Promise<TaskReadPage> {
  const response = await apiPost(request, fixture, {
    method: 'task-read',
    taskId,
    ...(beforeSeq === undefined ? {} : { beforeSeq }),
  });
  if (!response.ok()) {
    throw new Error('task-read ' + response.status() + '：' + (await response.text()));
  }
  return (await response.json()) as TaskReadPage;
}

/** 这一页里有没有这句用户原话（和服务端分页的 events 同形）。 */
function pageHasUserLine(page: { events: SessionEvent[] }, line: string): boolean {
  return page.events.some(
    (event) => event.type === 'user/message' && textOfMessage(event.data?.message) === line,
  );
}

function messageCountOf(page: { events: SessionEvent[] }): number {
  return page.events.filter(
    (event) => event.type === 'user/message' || event.type === 'assistant/message',
  ).length;
}

function pageHasSummary(page: { events: SessionEvent[] }, source: string): boolean {
  return page.events.some((event) =>
    event.type === 'compaction/summary' && event.data?.sourceCommandId === source,
  );
}

const fromAction = (page: Page) => menu(page).locator('[data-kind="rewind-action"][data-action="summarize-from"]');

async function selectSummaryLine(page: Page, line: string) {
  await doubleEsc(page);
  const row = menu(page).locator('[data-kind="rewind-row"]').filter({ hasText: line }).first();
  await expect(row).toHaveCount(1);
  await row.click();
  await expect(menu(page)).toHaveAttribute('data-phase', 'actions');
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
  heldTurn?: { fifo: string },
): Promise<void> {
  if (!fixture.switchReplay) throw new Error('fixture 没有 switchReplay');
  let routes = 't13513h-routes.json';
  if (heldTurn) {
    const preset = new URL('./fixtures/t13513h-routes.json', import.meta.url);
    const config = JSON.parse(await readFile(preset, 'utf8')) as { routes: { file: string }[] };
    for (const route of config.routes) route.file = fileURLToPath(new URL(route.file, preset));
    const thin = config.routes[2];
    const events = sessionEvents(await readFile(thin.file, 'utf8'));
    const call = events.find((event) => event.data?.message?.content?.[0]?.id === 'call-t13513h-rm');
    if (!call) throw new Error('回放缺少第二轮命令');
    const args = JSON.stringify({
      description: '等测试放行再删 sub',
      command: 'IFS= read -r line < ' + path.basename(heldTurn.fifo) + ' && rm -rf sub',
      timeoutMs: 30_000,
    });
    call.data.message.content[0].arguments = args;
    for (const item of call.data.stream) {
      if (item.type === 'tool-call-chunks') item.args = [args];
      if (item.chunk?.type === 'block-end') item.chunk.block.arguments = args;
    }
    thin.file = path.join(fixture.dataDir, 'held-thin.jsonl');
    await writeFile(thin.file, events.map((event) => JSON.stringify(event)).join('\n') + '\n');
    routes = path.join(fixture.dataDir, 'held-routes.json');
    await writeFile(routes, JSON.stringify(config));
  }
  const endpoint = await fixture.switchReplay(routes);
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

async function finishTaskWithLines(
  page: Page, request: APIRequestContext, fixture: KernelFixture,
  heldTurn?: { fifo: string },
) {
  await mkdir(path.join(fixture.dataDir, 'sub'), { recursive: true });
  await writeFile(path.join(fixture.dataDir, 'sub', 'a.txt'), 'one\n');
  await writeFile(path.join(fixture.dataDir, 'sub', 'nested.bin'), Buffer.from([0, 1, 2, 255]));

  const saved = await apiPost(request, fixture, { method: 'settings-update', bash: true });
  expect(saved.ok()).toBe(true);

  const taskId = await dispatchFromKind(page, fixture, LINE_A);

  type TaskFrame = { type: string; event?: SessionEvent };
  const firstUserTurn = (event: SessionEvent) =>
    event.type === 'user/message' && event.data?.message?.source?.kind === 'user' &&
    textOfMessage(event.data.message) === LINE_A;
  let firstLine: SessionEvent | undefined;
  let latestUser: SessionEvent | undefined;
  const firstEnd = Promise.withResolvers<SessionEvent>();
  const secondTool = Promise.withResolvers<SessionEvent>();
  const wireEnds = new Set<number>();
  const observeTask = (socket: import('@playwright/test').WebSocket) => {
    if (new URL(socket.url()).searchParams.get('task') !== taskId) return;
    socket.on('framereceived', ({ payload }) => {
      let frame: TaskFrame;
      try { frame = JSON.parse(String(payload)) as TaskFrame; } catch { return; }
      if (frame.type !== 'event' || !frame.event) return;
      const event = frame.event;
      if (!firstLine && firstUserTurn(event)) firstLine = event;
      if (event.type === 'user/message' && event.data?.message?.source?.kind === 'user' &&
          textOfMessage(event.data.message) === LINE_B) latestUser = event;
      if (event.type === 'turn/end' && typeof event.data?.turn === 'number') {
        wireEnds.add(event.data.turn);
        if (firstLine && event.data.turn === firstLine.data?.turn && Number(event.seq) > Number(firstLine.seq)) {
          firstEnd.resolve(event);
        }
      }
      if (latestUser && event.type === 'tool/call' && event.data?.turn === latestUser.data?.turn &&
          (event.data.callId ?? event.data.call_id) === 'call-t13513h-rm') secondTool.resolve(event);
    });
  };
  page.on('websocket', observeTask);
  await page.goto(urlOf(fixture, '#taskchat:' + taskId));
  const pane = taskPane(page);
  await expect(pane.locator('[data-kind="task-full-title"]')).toHaveText(TITLE, { timeout: 20_000 });
  await expect(pane.locator('[data-kind="task-state"]')).toHaveText('执行中', { timeout: 20_000 });

  await input(page).fill(LINE_A);
  await input(page).press('Enter');
  await expect(
    pane.locator('[data-kind="user-bubble"]').filter({ hasText: LINE_A }),
  ).toHaveCount(1, { timeout: 20_000 });
  // 这句文字不是结束信号。等任务页收到同一轮的正式结束帧后再发第二句。
  const afterFirstLine = AbortSignal.timeout(30_000);
  await expect(pane.getByText('先记下了。', { exact: true })).toBeVisible({ timeout: 30_000 });
  const end = await Promise.race([firstEnd.promise, new Promise<never>((_, reject) => {
    const expired = () => reject(new Error('任务页没有收到第一句所在轮的结束帧'));
    if (afterFirstLine.aborted) expired();
    else afterFirstLine.addEventListener('abort', expired, { once: true });
  })]);
  expect(end.data?.reason).toEqual({ kind: 'completed' });
  if (heldTurn) await selectSummaryLine(page, LINE_A);

  // 只等页面按原路径收到这次正式报告；不刷新、不代页面查询后台宿主是否结束。
  const reported = page.waitForResponse(async (response) => {
    if (!response.ok() || response.request().method() !== 'POST' || !response.url().endsWith('/api')) return false;
    const body = response.request().postDataJSON();
    if (body?.method !== 'task-read' || body.taskId !== taskId) return false;
    const { task } = (await response.json()) as TaskReadPage;
    return task.id === taskId && !task.running && task.reportedAt != null && task.report?.attempt === task.attempts;
  }, { timeout: 30_000 });
  if (heldTurn) await sayToTask(request, fixture, taskId, LINE_B);
  else {
    await input(page).fill(LINE_B);
    await input(page).press('Enter');
  }
  await expect(
    pane.locator('[data-kind="user-bubble"]').filter({ hasText: LINE_B }),
  ).toHaveCount(1, { timeout: 20_000 });
  if (heldTurn) {
    const timer = AbortSignal.timeout(20_000);
    await Promise.race([secondTool.promise, new Promise<never>((_, reject) => {
      timer.addEventListener('abort', () => reject(new Error('第二轮没进入等待放行的命令')), { once: true });
    })]);
    expect((await taskHeader(request, fixture, taskId)).running).toBe(true);
    await fromAction(page).click();
    await expect(menu(page).locator('[data-kind="rewind-notice"]')).toHaveText('任务正在做事。先点停止，再选。');
    await expect(dividerOf(page, 'from')).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expect(menu(page)).toHaveCount(0);
    await fixture.releaseFifo(heldTurn.fifo, '继续\n', 10_000);
  }
  const { task, events } = (await (await reported).json()) as TaskReadPage;
  page.off('websocket', observeTask);
  expect(latestUser?.data?.turn).toBeGreaterThan(firstLine?.data?.turn);
  const turn = latestUser!.data.turn as number;
  console.log('[任务报告] task=' + taskId + ' attempt=' + task.attempts + ' turn=' + turn +
    ' wsEnd=' + wireEnds.has(turn) + ' httpEnd=' + Boolean(events?.some((event) => event.type === 'turn/end' && event.data?.turn === turn)));
  await expect(pane.locator('[data-kind="task-state"]')).toHaveText(/待你核|有结果/, {
    timeout: 30_000,
  });
  await expect(page.locator('[data-kind="offline"]')).toHaveCount(0, { timeout: 30_000 });

  return { taskId };
}

async function applySummary(page: Page, taskId: string, action: 'from' | 'upTo', targetSeq: number) {
  const target = action === 'from' ? LINE_A : LINE_B;
  await selectSummaryLine(page, target);
  const actionName = action === 'from' ? 'summarize-from' : 'summarize-up-to';
  const applied = page.waitForResponse((response) => {
    if (!response.url().endsWith('/api') || response.request().method() !== 'POST') return false;
    const request = response.request().postDataJSON();
    return request?.method === 'rewind' && request.taskId === taskId && request.action === actionName && request.fromSeq === targetSeq;
  }, { timeout: 20_000 });
  await menu(page).locator('[data-kind="rewind-action"][data-action="' + actionName + '"]').click();
  // 菜单收起还不够：正式服务必须回这次写入的 checkpoint 位置。
  const response = await applied;
  expect(response.ok(), await response.text()).toBe(true);
  const checkpointSeq = (await response.json()).applied?.checkpointSeq;
  expect(checkpointSeq).toBeGreaterThan(targetSeq);
  await expect(menu(page)).toHaveCount(0, { timeout: 20_000 });
  await expect(input(page)).toHaveValue(target);
  await expect(dividerOf(page, action)).toHaveCount(1, { timeout: 20_000 });
  return checkpointSeq as number;
}

/**
 * 真实翻页样本：任务结束后按正式 task-say 接着说话，把目标两句推到更早的页。
 *
 * 分页是产品的 task-read(beforeSeq)，这里不替换回包、不改产品；续话走页面的同一个
 * task-say 命令。分两批、中间等这一批真的收轮，保证目标后面至少跨两轮、够一页。
 */
const EXTRA_PREFIX = '翻页样本第';

function extraLine(index: number): string {
  return EXTRA_PREFIX + String(index) + '句';
}

async function sayToTask(
  request: APIRequestContext,
  fixture: KernelFixture,
  taskId: string,
  text: string,
): Promise<void> {
  const response = await apiPost(request, fixture, { method: 'task-say', taskId, text });
  if (!response.ok()) {
    throw new Error('task-say ' + response.status() + '：' + (await response.text()));
  }
}

async function extendTaskConversation(
  request: APIRequestContext,
  fixture: KernelFixture,
  taskId: string,
  lines: string[],
): Promise<void> {
  for (const line of lines) await sayToTask(request, fixture, taskId, line);
}

interface TaskWireFrame {
  type?: string;
  taskId?: string;
  event?: SessionEvent;
}

/**
 * 等这一批续话真的收轮：订阅任务 WS，认最后一句所在轮的 turn/end。
 *
 * 任务没在跑时 /ws?task= 只发补齐/任务事实变化，不出 live 帧；收到 task-changed
 * （新 Attempt 登记在跑后由服务端发出）就重开一条 lastSeq=0 的连接，已经落盘的
 * 事件从 0 补齐、之后的事件走 live。完成信号只是这一轮结束的帧，不按固定间隔
 * 重读文件或任务快照。
 */
async function waitForBatchTurnEnd(
  page: Page,
  taskId: string,
  lastLine: string,
): Promise<void> {
  await page.evaluate(
    async ({ taskId, lastLine }) => {
      const textOf = (message: any): string => {
        const blocks = message?.content;
        if (!Array.isArray(blocks)) return '';
        return blocks
          .filter((block) => block?.type === 'text')
          .map((block) => String(block.text ?? ''))
          .join('');
      };
      await new Promise<void>((resolve, reject) => {
        let socket: WebSocket | null = null;
        let turn: number | null = null;
        let lastSeq: number | null = null;
        let done = false;
        const timer = setTimeout(() => {
          done = true;
          socket?.close();
          reject(new Error('等不到续话批次的收轮帧：' + lastLine));
        }, 60_000);
        const finish = () => {
          if (done) return;
          done = true;
          clearTimeout(timer);
          socket?.close();
          resolve();
        };
        const connect = () => {
          socket?.close();
          const ws = new WebSocket(
            (location.protocol === 'https:' ? 'wss://' : 'ws://') +
              location.host +
              '/ws?task=' +
              encodeURIComponent(taskId) +
              '&lastSeq=0',
          );
          socket = ws;
          ws.onmessage = (message) => {
            if (done || socket !== ws) return;
            let frame: TaskWireFrame;
            try {
              frame = JSON.parse(String(message.data)) as TaskWireFrame;
            } catch {
              return;
            }
            // 没在跑的任务连接只会收到任务事实变化：这一刻新 Attempt 已登记在跑，
            // 重开一条才能接上 live；如果这一批已经跑完，补齐会带回整段日志。
            if (frame.type === 'task-changed') {
              if (turn === null) connect();
              return;
            }
            if (frame.type !== 'event' || !frame.event) return;
            const event = frame.event;
            if (
              event.type === 'user/message' &&
              textOf(event.data?.message) === lastLine &&
              typeof event.seq === 'number' &&
              typeof event.data?.turn === 'number'
            ) {
              lastSeq = event.seq;
              turn = event.data.turn;
              return;
            }
            if (
              event.type === 'turn/end' &&
              turn !== null &&
              lastSeq !== null &&
              typeof event.seq === 'number' &&
              event.seq > lastSeq &&
              event.data?.turn === turn
            ) {
              finish();
            }
          };
        };
        connect();
      });
    },
    { taskId, lastLine },
  );
}

/** 收轮后再正式读一次任务页，核这一批每一句都写进了同一份会话。 */
async function waitForBatchDelivered(
  page: Page,
  request: APIRequestContext,
  fixture: KernelFixture,
  taskId: string,
  lines: string[],
): Promise<void> {
  await waitForBatchTurnEnd(page, taskId, lines[lines.length - 1]);
  const readback = await taskReadPage(request, fixture, taskId);
  for (const line of lines) {
    expect(pageHasUserLine(readback, line), '续话没写进任务会话：' + line).toBe(true);
  }
}

async function assertStoredSummary(
  request: APIRequestContext, fixture: KernelFixture, taskId: string,
  action: 'from' | 'upTo', targetSeq: number, checkpointSeq: number,
) {
  const readBack = await taskReadPage(request, fixture, taskId);
  const source = 'rewind:' + (action === 'from' ? 'from' : 'up-to') + ':' + targetSeq;
  expect(pageHasSummary(readBack, source)).toBe(true);
  expect(readBack.events.find((event) => event.seq === checkpointSeq)?.data?.message?.source)
    .toMatchObject({ kind: 'compact-checkpoint', sourceCommandId: source });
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

interface OlderPageExpectation {
  taskId: string;
  /** 首屏页首的 seq（页面 loadOlder 用的旧游标）。 */
  beforeSeq: number;
  /** 目标分隔在会话日志里的 sourceCommandId（这页要带回分隔和两句原话）。 */
  summarySource: string;
}

interface OlderPageEvidence {
  pages: number;
  targetOnOlderPage: boolean;
  summaryOnOlderPage: boolean;
}

/**
 * 把目标两句滚进视口。
 *
 * 目标轮次还没插入时，滚真实滚动容器到顶，等产品的 task-read(beforeSeq) 回包，
 * 再用「插入后容器长高」和「目标轮次可见」作为完成证据；不按固定等待时间猜。
 * 目标已经在列表里（这一页够长）就直接滚到它，可见性由 Playwright 自动等布局。
 *
 * 给 firstOlderPage 时，第一份正式回包必须同任务 id、同旧游标，并且这一页要带回
 * 目标两句和总结标记；不先等分隔出现（分隔本身可能在更早页），由目标缺失驱动翻页。
 */
async function scrollBackToLines(
  page: Page,
  action: 'from' | 'upTo',
  firstOlderPage?: OlderPageExpectation,
): Promise<OlderPageEvidence> {
  const scroller = scrollPane(page);
  const lineA = lineBubble(page, LINE_A);
  const lineB = lineBubble(page, LINE_B);
  let expected = firstOlderPage;
  let pages = 0;
  let targetOnOlderPage = false;
  let summaryOnOlderPage = false;

  for (let attempt = 0; attempt < 12; attempt += 1) {
    if ((await lineA.count()) > 0 && (await lineB.count()) > 0) break;
    const height = await scroller.evaluate((node) => node.scrollHeight);
    const pageLoaded = page.waitForResponse(isOlderPageResponse, { timeout: 20_000 });
    await scroller.evaluate((node) => node.scrollTo({ top: 0, behavior: 'auto' }));
    const response = await pageLoaded;
    expect(response.ok()).toBe(true);
    if (expected) {
      const body = response.request().postDataJSON() as {
        taskId?: unknown;
        beforeSeq?: unknown;
      };
      expect(body.taskId).toBe(expected.taskId);
      expect(body.beforeSeq).toBe(expected.beforeSeq);
      expected = undefined;
    }
    const payload = (await response.json()) as { events?: SessionEvent[] };
    if (!payload.events || payload.events.length === 0) {
      throw new Error('翻页没有更早的记录，目标轮次仍未出现');
    }
    pages += 1;
    const pageEvents = { events: payload.events };
    if (pageHasUserLine(pageEvents, LINE_A) && pageHasUserLine(pageEvents, LINE_B)) {
      targetOnOlderPage = true;
    }
    if (
      firstOlderPage &&
      payload.events.some(
        (event) =>
          event.type === 'compaction/summary' &&
          event.data?.sourceCommandId === firstOlderPage.summarySource,
      )
    ) {
      summaryOnOlderPage = true;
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
  return { pages, targetOnOlderPage, summaryOnOlderPage };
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

/**
 * 真实翻页后的刷新：首屏可以连分隔一起缺；不先等分隔，先滚到顶触发正式分页。
 */
async function afterReloadPaged(
  page: Page,
  fixture: KernelFixture,
  action: 'from' | 'upTo',
  firstOlderPage: OlderPageExpectation,
): Promise<OlderPageEvidence> {
  await page.reload();
  await expect(taskPane(page).locator('[data-kind="task-full-title"]')).toHaveText(TITLE, {
    timeout: 20_000,
  });
  await expect(page.locator('[data-kind="offline"]')).toHaveCount(0, { timeout: 30_000 });
  return scrollBackToLines(page, action, firstOlderPage);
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
    const heldTurn = { fifo: path.join(fixture.dataDir, '.summary-hold') };
    await createFifo(heldTurn.fifo);
    await useSummaryReplay(request, fixture, heldTurn);
    const { taskId } = await finishTaskWithLines(page, request, fixture, heldTurn);
    const before = await taskHeader(request, fixture, taskId);
    const file = await taskSessionPath(fixture);
    const seq = userLineSeq(sessionEvents(await readFile(file, 'utf8')), LINE_A);

    await specifyCompaction(request, fixture);
    const checkpoint = await applySummary(page, taskId, 'from', seq);

    await scrollBackToLines(page, 'from');
    assertDividerBetween(await orderOf(page), 'from');
    await expect(dividerOf(page, 'from')).toContainText('你选的那句到这里');
    await shot(page, testInfo, 'from-live');

    await assertStoredSummary(request, fixture, taskId, 'from', seq, checkpoint);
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
    const checkpoint = await applySummary(page, taskId, 'upTo', seq);

    await scrollBackToLines(page, 'upTo');
    assertDividerBetween(await orderOf(page), 'upTo');
    await expect(dividerOf(page, 'upTo')).toContainText('你选的那句之前');
    await shot(page, testInfo, 'upTo-live');

    await assertStoredSummary(request, fixture, taskId, 'upTo', seq, checkpoint);
    assertDividerBetween(await afterReload(page, fixture, 'upTo'), 'upTo');

    const after = await taskHeader(request, fixture, taskId);
    expect(after.attempts).toBe(before.attempts);
    expect(after.running).toBe(false);
    expect(after.stopped).toBe(false);
  } finally {
    await fixture.close();
  }
});

test('任务对话真实翻页：首屏缺目标，beforeSeq 取回更早页后再核 A/分隔/B', async ({ page, request }, testInfo) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ t132Rewind: true });
  try {
    await useSummaryReplay(request, fixture);
    const { taskId } = await finishTaskWithLines(page, request, fixture);
    const file = await taskSessionPath(fixture);
    const seq = userLineSeq(sessionEvents(await readFile(file, 'utf8')), LINE_A);
    const summarySource = 'rewind:from:' + seq;

    // 先在同一页写总结（原同页强断言已覆盖）；随后按正式 task-say 续话，
    // 把总结标记和目标两句一起推到更早的页，首屏只剩较新的续话。
    await specifyCompaction(request, fixture);
    const checkpoint = await applySummary(page, taskId, 'from', seq);
    await expect(dividerOf(page, 'from')).toContainText('你选的那句到这里');
    await assertStoredSummary(request, fixture, taskId, 'from', seq, checkpoint);

    const firstBatch = Array.from({ length: 30 }, (_, index) => extraLine(index + 1));
    const secondBatch = Array.from({ length: 30 }, (_, index) => extraLine(index + 31));
    await extendTaskConversation(request, fixture, taskId, firstBatch);
    await waitForBatchDelivered(page, request, fixture, taskId, firstBatch);
    await extendTaskConversation(request, fixture, taskId, secondBatch);
    await waitForBatchDelivered(page, request, fixture, taskId, secondBatch);

    // 正式 task-read 证明首屏缺目标：>=50 条消息的一页里没有 A、B，也没有分隔。
    const firstPage = await taskReadPage(request, fixture, taskId);
    expect(messageCountOf(firstPage)).toBeGreaterThanOrEqual(50);
    expect(pageHasUserLine(firstPage, LINE_A)).toBe(false);
    expect(pageHasUserLine(firstPage, LINE_B)).toBe(false);
    expect(pageHasSummary(firstPage, summarySource)).toBe(false);
    const beforeSeq = firstPage.events[0]?.seq;
    if (typeof beforeSeq !== 'number') throw new Error('首屏没有页首 seq');
    console.log(
      '[真实翻页] 首屏 events=' +
        String(firstPage.events.length) +
        ' messages=' +
        String(messageCountOf(firstPage)) +
        ' beforeSeq=' +
        String(beforeSeq) +
        ' A=' +
        String(pageHasUserLine(firstPage, LINE_A)) +
        ' B=' +
        String(pageHasUserLine(firstPage, LINE_B)) +
        ' summary=' +
        String(pageHasSummary(firstPage, summarySource)),
    );

    // 同一个正式读口用旧游标回翻：这一页才带回目标两句和分隔（和页面 loadOlder 同一条）。
    const olderPage = await taskReadPage(request, fixture, taskId, beforeSeq);
    expect(pageHasUserLine(olderPage, LINE_A)).toBe(true);
    expect(pageHasUserLine(olderPage, LINE_B)).toBe(true);
    expect(pageHasSummary(olderPage, summarySource)).toBe(true);

    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    await expect(taskPane(page).locator('[data-kind="task-full-title"]')).toHaveText(TITLE, {
      timeout: 20_000,
    });
    // 首屏确实没有目标、也没有分隔：不先等分隔出现，直接滚到顶触发正式分页。
    await expect(lineBubble(page, LINE_A)).toHaveCount(0);
    await expect(lineBubble(page, LINE_B)).toHaveCount(0);
    await expect(dividerOf(page, 'from')).toHaveCount(0);

    const live = await scrollBackToLines(page, 'from', { taskId, beforeSeq, summarySource });
    expect(live.pages).toBeGreaterThanOrEqual(1);
    expect(live.targetOnOlderPage).toBe(true);
    expect(live.summaryOnOlderPage).toBe(true);
    console.log(
      '[真实翻页] 即时 pages=' +
        String(live.pages) +
        ' 目标在这页=' +
        String(live.targetOnOlderPage) +
        ' 分隔在这页=' +
        String(live.summaryOnOlderPage),
    );
    assertDividerBetween(await orderOf(page), 'from');
    await expect(dividerOf(page, 'from')).toContainText('你选的那句到这里');
    await shot(page, testInfo, 'from-live-paged');

    // 刷新后同样从缺目标的首屏开始，再由 beforeSeq 取回目标轮次。
    const refreshed = await afterReloadPaged(page, fixture, 'from', {
      taskId,
      beforeSeq,
      summarySource,
    });
    expect(refreshed.pages).toBeGreaterThanOrEqual(1);
    expect(refreshed.targetOnOlderPage).toBe(true);
    expect(refreshed.summaryOnOlderPage).toBe(true);
    console.log(
      '[真实翻页] 刷新后 pages=' +
        String(refreshed.pages) +
        ' 目标在这页=' +
        String(refreshed.targetOnOlderPage) +
        ' 分隔在这页=' +
        String(refreshed.summaryOnOlderPage),
    );
    assertDividerBetween(await orderOf(page), 'from');
    await shot(page, testInfo, 'from-refresh-paged');

    const after = await taskHeader(request, fixture, taskId);
    expect(after.running).toBe(false);
    expect(after.stopped).toBe(false);
  } finally {
    await fixture.close();
  }
});

import { expect, test, type APIRequestContext, type Page } from '@playwright/test';
import { existsSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';

import {
  apiPost, createFifo, startKernelFixture, type KernelFixture,
} from './service-fixture';
import { splicedRpcIds, watchTaskWire, type TaskWire } from './support/task-wire';

/**
 * T135.14af：只删模型行、连接和钥匙还在时，已结束任务的纯恢复照旧；
 * 两种总结和开跑要模型，照实拒绝，不向被删的模型出站。
 *
 * 真 serve + 厂商回放；删模型行走正式设置命令。等待用任务页的通知和真事件，
 * 不反复 work/task-read/memory-read。
 */

const TITLE = '模型行删了也能恢复';
const USER_LINE = '把 sub 删掉，然后我退回这一步之前';
/** 第二句只用来让「总结到这里为止」有前文可选；恢复目标仍是第一句。 */
const SECOND_LINE = '再看一眼 nested.bin';
const MODEL = 'MiniMax-M5';

type AnyJson = Record<string, any>;

const urlOf = (fixture: { baseUrl: string; token: string }, hash: string) =>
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

async function setPaused(fixture: KernelFixture, request: APIRequestContext, paused: boolean) {
  await call(fixture, request, { method: 'settings-update', paused });
}

async function saveConnection(
  fixture: KernelFixture,
  request: APIRequestContext,
  id: string,
  model: string,
  models: { id: string }[],
) {
  await call(fixture, request, {
    method: 'connection-save',
    id,
    name: id,
    model,
    endpoint: fixture.fakeEndpoint,
    apiKey: 'test-key',
    preset: 'custom',
    models,
  });
}

async function updateConnection(
  fixture: KernelFixture,
  request: APIRequestContext,
  id: string,
  model: string,
  models: { id: string }[],
) {
  await call(fixture, request, {
    method: 'connection-update',
    id,
    endpoint: fixture.fakeEndpoint,
    model,
    models,
  });
}

async function requests(fixture: KernelFixture, request: APIRequestContext) {
  const response = await request.get(fixture.fakeEndpoint + '/__replay/requests');
  expect(response.ok()).toBe(true);
  return ((await response.json()) as { requests?: AnyJson[] }).requests ?? [];
}

function modelRequests(bodies: AnyJson[], model: string) {
  return bodies.filter((body) => body.model === model);
}

async function sendKind(page: Page, fixture: KernelFixture, text: string) {
  await page.goto(urlOf(fixture, '#kind'));
  const input = page.getByPlaceholder('和 Kind 说…');
  await expect(input).toBeVisible({ timeout: 30_000 });
  await input.fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
  await expect(page.getByText('派好了。').first()).toBeVisible({ timeout: 30_000 });
}

/** 等 Kind 的派出回执（真工具结果），拿任务 id；不轮询 work。 */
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

function taskPane(page: Page) {
  return page.locator('[data-pane="task-conversation"]');
}

const input = (page: Page) => taskPane(page).locator('[data-kind="composer-input"]');
const menu = (page: Page) => page.locator('[data-kind="rewind-menu"]');

async function openTask(page: Page, fixture: KernelFixture, taskId: string) {
  await page.goto(urlOf(fixture, '#taskchat:' + taskId));
  await expect(page.locator('[data-kind="task-full-title"]')).toHaveText(TITLE, {
    timeout: 30_000,
  });
}

/** 在任务页说一句；按页面自己这声 task-say 的 inputId 等目标 WS 的投递。 */
async function sayAndWait(
  taskWire: TaskWire,
  page: Page,
  pane: ReturnType<typeof taskPane>,
  taskId: string,
  line: string,
): Promise<void> {
  const sayDone = page.waitForResponse((response) => {
    if (!response.url().endsWith('/api')) return false;
    let body: { method?: string; taskId?: string; text?: string } | null = null;
    try {
      body = response.request().postDataJSON() as {
        method?: string;
        taskId?: string;
        text?: string;
      };
    } catch {
      return false;
    }
    return body?.method === 'task-say' && body.taskId === taskId && body.text === line;
  });
  await input(page).fill(line);
  await input(page).press('Enter');
  await expect(
    pane.locator('[data-kind="task-queued"]').filter({ hasText: line }),
  ).toHaveCount(1, { timeout: 20_000 });
  const sayReply = await sayDone;
  const inputId = ((await sayReply.json()) as { inputId: string }).inputId;
  await taskWire.waitFor(
    (event) => splicedRpcIds(event).includes('task-say:' + inputId),
    '任务收到这句（task-say:' + inputId + '）',
  );
}

interface TaskHead {
  attempts: number;
  running: boolean;
  stopped: boolean;
  missing?: string[];
  reportedAt?: number | null;
  report?: {
    state?: string;
    origin?: string;
    summary?: string;
    attempt?: number;
  } | null;
}

interface TaskSnapshot {
  task: TaskHead;
  /** 当前 Attempt 会话日志末端；总结被拒不该在会话里写任何事件。 */
  lastSeq: number;
  events: AnyJson[];
}

async function taskRead(
  fixture: KernelFixture,
  request: APIRequestContext,
  taskId: string,
): Promise<TaskSnapshot> {
  const response = await call<{ task: TaskHead; lastSeq: number; events?: AnyJson[] }>(
    fixture,
    request,
    {
      method: 'task-read',
      taskId,
    },
  );
  return { task: response.task, lastSeq: response.lastSeq, events: response.events ?? [] };
}

/** 页面可见的 task-say 用户原话；同一轮两条只渲染最后一条，但日志两条都在。 */
function visibleUserLines(snapshot: TaskSnapshot): string[] {
  return snapshot.events
    .filter(
      (event) =>
        event.type === 'user/message' &&
        String(event.data?.message?.source?.rpcId ?? '').startsWith('task-say:'),
    )
    .map((event) => {
      const content = (event.data?.message?.content ?? []) as AnyJson[];
      return content.map((block) => String(block?.text ?? '')).join('');
    });
}

/** 两种总结被拒后，原会话、报告身份、状态和现有 Attempt 都要原样。 */
function expectTaskFactsUnchanged(before: TaskSnapshot, after: TaskSnapshot): void {
  expect(after.task.report).toEqual(before.task.report);
  expect(after.task.reportedAt).toBe(before.task.reportedAt);
  expect(after.task.attempts).toBe(before.task.attempts);
  expect(after.task.running).toBe(false);
  expect(after.task.stopped).toBe(false);
  expect(after.task.report?.attempt).toBe(before.task.report?.attempt);
  expect(after.lastSeq).toBe(before.lastSeq);
}

async function expectSummaryRejected(
  page: Page,
  fixture: KernelFixture,
  request: APIRequestContext,
  taskId: string,
  line: string,
  action: 'summarize-from' | 'summarize-up-to',
  before: TaskSnapshot,
  requestMark: number,
): Promise<void> {
  await doubleEsc(page);
  const row = menu(page).locator('[data-kind="rewind-row"]').filter({ hasText: line }).first();
  await expect(row).toHaveCount(1);
  await row.click();
  await expect(menu(page)).toHaveAttribute('data-phase', 'actions');
  const button = menu(page).locator('[data-kind="rewind-action"][data-action="' + action + '"]');
  await expect(button).not.toHaveAttribute('aria-disabled', 'true');
  await button.click();
  await expect(page.locator('[data-kind="rewind-notice"]')).toContainText(
    '不在连接 custom 的可用列表里',
    { timeout: 20_000 },
  );
  // 真实任务页状态仍是原来那个，没因为被拒开新 Attempt 或收起对话。
  await expect(taskPane(page).locator('[data-kind="task-state"]')).toHaveText(/待你核|有结果/);
  expectTaskFactsUnchanged(before, await taskRead(fixture, request, taskId));
  expect((await requests(fixture, request)).length).toBe(requestMark);
  await page.keyboard.press('Escape');
  await expect(menu(page)).toHaveCount(0);
}

async function doubleEsc(page: Page): Promise<void> {
  await page.keyboard.press('Escape');
  await expect(page.locator('[data-kind="task-esc-hint"]')).toBeVisible({ timeout: 5_000 });
  await page.keyboard.press('Escape');
  await expect(menu(page)).toBeVisible({ timeout: 10_000 });
  await expect(menu(page)).toHaveAttribute('data-phase', 'list');
}

/** D190：同一页宽/窄两档的实际排版；任务页自身不横向溢出。 */
async function d190(page: Page, name: string) {
  const pane = taskPane(page);
  const dir = process.env.AIOS_D190_EVIDENCE;
  await expect(pane).toBeVisible();
  expect(await pane.evaluate((element) => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(0);
  const shot = async (suffix: string) => {
    if (dir) {
      await mkdir(dir, { recursive: true });
      await pane.screenshot({ path: path.join(dir, name + '-' + suffix + '.png') });
      return;
    }
    await pane.screenshot({ path: test.info().outputPath(name + '-' + suffix + '.png') });
  };
  await page.setViewportSize({ width: 1440, height: 900 });
  await shot('1440');
  await page.setViewportSize({ width: 640, height: 900 });
  await shot('640');
  expect(await pane.evaluate((element) => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(0);
}

test('只删模型行：纯恢复照退文件和对话，总结与开跑照实拒绝', async ({ page, request }) => {
  test.setTimeout(180_000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture({
    t13514af: true,
    vendorModels: ['MiniMax-M4', 'MiniMax-M5'],
  });
  try {
    // 测试先建隔离 FIFO：脚本里的 mkfifo 变成无害的重复名，读端不会撞上普通文件。
    const gate = path.join(fixture.dataDir, '.aios-gate-fifo');
    await createFifo(gate);
    const sub = path.join(fixture.dataDir, 'sub');
    await mkdir(sub, { recursive: true });
    await writeFile(path.join(sub, 'a.txt'), 'one\n');
    await writeFile(path.join(sub, 'nested.bin'), Buffer.from([0, 1, 2, 255]));
    await saveConnection(fixture, request, 'custom', MODEL, [{ id: MODEL }]);
    await call(fixture, request, { method: 'settings-update', bash: true });
    await setPaused(fixture, request, true);

    const dispatched = waitDispatchedTaskId(page);
    await sendKind(page, fixture, USER_LINE);
    const taskId = await dispatched;

    await openTask(page, fixture, taskId);
    await setPaused(fixture, request, false);
    const pane = taskPane(page);
    await expect(pane.locator('[data-kind="task-state"]')).toHaveText('执行中', {
      timeout: 30_000,
    });
    // 独立任务 WS（lastSeq=0）：按每声 task-say 的 inputId 等这次输入的投递。
    const taskWire = await watchTaskWire(page, taskId);
    // 两句都先经正式 task-say 进任务；第二句只给「总结到这里为止」做前文。
    await sayAndWait(taskWire, page, pane, taskId, USER_LINE);
    await sayAndWait(taskWire, page, pane, taskId, SECOND_LINE);
    // 两句的正式投递都到了才放行夹具；写端成功写入且 exit 0 才算读端到了。
    await fixture.releaseFifo(gate, 'ok\n', 30_000);
    // 这条测试连接握着的宿主也放掉；恢复前只留页面自己那条连接。
    await taskWire.close();

    // 同一轮里的两条用户话在页面上只渲染最后一条；第一条仍是回退候选（rewind list 读日志）。
    await expect(
      pane.locator('[data-kind="user-bubble"]').filter({ hasText: SECOND_LINE }),
    ).toHaveCount(1, { timeout: 20_000 });
    await expect(pane.locator('[data-kind="task-state"]')).toHaveText(/待你核|有结果/, {
      timeout: 90_000,
    });
    await expect(readFile(path.join(sub, 'a.txt'))).rejects.toThrow();

    // 任务报回会叫醒 Kind 收尾；等这条真回复再算请求数。
    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.getByText('收到，结果到我这儿了。').first()).toBeVisible({
      timeout: 30_000,
    });
    await openTask(page, fixture, taskId);
    await expect(pane.locator('[data-kind="task-state"]')).toHaveText(/待你核|有结果/);

    const before = await taskRead(fixture, request, taskId);
    expect(before.task.running).toBe(false);
    const beforeLines = visibleUserLines(before);
    expect(beforeLines.some((line) => line.includes(USER_LINE))).toBe(true);
    expect(beforeLines.some((line) => line.includes(SECOND_LINE))).toBe(true);
    const requestMark = (await requests(fixture, request)).length;
    const m5Mark = modelRequests(await requests(fixture, request), MODEL).length;

    // 只删模型行，连接和钥匙还在。
    await updateConnection(fixture, request, 'custom', 'MiniMax-M4', [{ id: 'MiniMax-M4' }]);

    // 总结要模型：两种总结都照实拒绝，不出站；核原会话、报告身份、状态和现有 Attempt。
    await expectSummaryRejected(
      page,
      fixture,
      request,
      taskId,
      USER_LINE,
      'summarize-from',
      before,
      requestMark,
    );
    await expectSummaryRejected(
      page,
      fixture,
      request,
      taskId,
      SECOND_LINE,
      'summarize-up-to',
      before,
      requestMark,
    );

    // 纯恢复不调模型：文件逐字节回来，原 Attempt/状态/报告不变，对话收起。
    await doubleEsc(page);
    await menu(page)
      .locator('[data-kind="rewind-row"]')
      .filter({ hasText: USER_LINE })
      .first()
      .click();
    await expect(menu(page)).toHaveAttribute('data-phase', 'actions');
    await menu(page).locator('[data-kind="rewind-action"][data-action="restore"]').click();
    await expect(menu(page)).toHaveCount(0, { timeout: 20_000 });
    expect(await readFile(path.join(sub, 'a.txt'), 'utf8')).toBe('one\n');
    expect([...(await readFile(path.join(sub, 'nested.bin')))]).toEqual([0, 1, 2, 255]);
    await expect(
      pane.locator('[data-kind="user-bubble"]').filter({ hasText: SECOND_LINE }),
    ).toHaveCount(0, { timeout: 20_000 });
    const after = await taskRead(fixture, request, taskId);
    // 目标那句和它后面的第二句都从页面可见会话里收起；日志里仍有，故按 task-read 的可见事件核。
    const afterLines = visibleUserLines(after);
    expect(afterLines.some((line) => line.includes(USER_LINE))).toBe(false);
    expect(afterLines.some((line) => line.includes(SECOND_LINE))).toBe(false);
    expect(after.task.attempts).toBe(before.task.attempts);
    expect(after.task.running).toBe(false);
    expect(after.task.stopped).toBe(false);
    expect(after.task.report).toEqual(before.task.report);
    expect(after.task.reportedAt).toBe(before.task.reportedAt);
    expect((await requests(fixture, request)).length).toBe(requestMark);

    // 开跑要模型：再说一句只能停，不向被删的模型出站。
    await input(page).fill('再做一点');
    await input(page).press('Enter');
    await expect(pane.locator('[data-kind="task-state"]')).toHaveText('没开跑', {
      timeout: 30_000,
    });
    // 卡住的正式读：缺项写实际原因；被删的模型收不到新请求。
    const afterStart = await taskRead(fixture, request, taskId);
    expect((afterStart.task.missing ?? []).join('；')).toContain(MODEL);
    expect(modelRequests(await requests(fixture, request), MODEL).length).toBe(m5Mark);

    await d190(page, 't13514af-recovery');
    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

test('gate 工具先失败：releaseFifo 不握手，close 仍收口', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({
    t13514af: true,
    vendorModels: ['MiniMax-M4', 'MiniMax-M5'],
  });
  let taskWire: TaskWire | null = null;
  let removed = false;
  try {
    // 真实任务带着 bash gate 工具；这次不打开 bash，工具在开门前就被产品拒绝。
    const gate = path.join(fixture.dataDir, '.aios-gate-fifo');
    await createFifo(gate);
    await saveConnection(fixture, request, 'custom', MODEL, [{ id: MODEL }]);
    await setPaused(fixture, request, true);
    const dispatched = waitDispatchedTaskId(page);
    await sendKind(page, fixture, USER_LINE);
    const taskId = await dispatched;
    // 页面还停在 Kind；派出后即可从同源开这条任务 WS。lastSeq=0 会回放已经写进
    // 会话日志的事件，所以不用先 openTask，也不反复读任务。
    taskWire = await watchTaskWire(page, taskId);
    await setPaused(fixture, request, false);

    // 正式推送：真实任务的 gate 那次 bash 调用以 TOOL_NOT_FOUND 失败，读端没打开。
    // watchTaskWire 只转 type==='event' 的事件帧（task-changed 会被丢）；这里认
    // tool/result 帧的 toolCallId 和错误码，不靠 task-changed，也不轮询。
    const failed = await taskWire.waitFor(
      (event) =>
        event.type === 'tool/result' &&
        event.data?.message?.toolCallId === 'call-t132-hold' &&
        event.data?.error?.code === 'TOOL_NOT_FOUND',
      'gate 工具以 TOOL_NOT_FOUND 失败',
      60_000,
    );
    expect(failed.type).toBe('tool/result');
    expect(failed.data?.message?.toolCallId).toBe('call-t132-hold');
    expect(failed.data?.error?.code).toBe('TOOL_NOT_FOUND');
    console.log(
      '[gate-fail] failed frame=' +
        JSON.stringify({
          type: failed.type,
          toolCallId: failed.data?.message?.toolCallId,
          code: failed.data?.error?.code,
        }),
    );

    // 收尾：task_report 的 execute 先落报告、结束 Attempt，并把宿主移出在跑表；
    // 它的 tool/result 就是这次收尾的正式会话事件（终态报告后日志可能没有 turn/end）。
    // 等到它之后再正式读一次核 running 已落，不把这一次读当轮询。
    const reported = await taskWire.waitFor(
      (event) =>
        event.type === 'tool/result' &&
        event.data?.message?.toolCallId === 'call-t132-report' &&
        !event.data?.error,
      '任务以 task_report 收尾',
      60_000,
    );
    console.log(
      '[gate-fail] reported frame=' +
        JSON.stringify({
          type: reported.type,
          toolCallId: reported.data?.message?.toolCallId,
          code: reported.data?.error?.code ?? null,
        }),
    );
    expect((await taskRead(fixture, request, taskId)).task.running).toBe(false);

    // 门工具已经失败：写端等不到读端，按没握手收口。
    const rejected = await fixture.releaseFifo(gate, 'go\n', 500).then(
      () => null,
      (error: Error) => error,
    );
    expect(rejected, 'gate 工具先失败时 releaseFifo 不能握手').not.toBeNull();
    expect(rejected?.message).toMatch(/没握手/);
    expect(rejected?.message, '写端被 SIGKILL 回收').toMatch(/signal=SIGKILL/);
    console.log('[gate-fail] release=' + String(rejected?.message));
  } finally {
    // 这条连接握着会话宿主：断言失败时也要先放掉，再收夹具，否则影响恢复/页面重连。
    try {
      await taskWire?.close();
    } finally {
      await fixture.close();
      removed = !existsSync(fixture.dataDir);
    }
  }
  console.log('[gate-fail] dataDir removed=' + String(removed));
  expect(removed, 'close 收口后 dataDir 已删').toBe(true);
});

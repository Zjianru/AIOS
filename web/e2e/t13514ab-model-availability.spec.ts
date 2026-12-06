import { expect, test, type APIRequestContext, type Page } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import path from 'node:path';

import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T135.14ab：任务指定/角色继承/后台指定的模型不可用时不出站、卡上写原因；
 * 连接「跟厂商走」时以同一份可用列表判断，不把没发现参数的模型当成不存在。
 *
 * 真 serve + 厂商回放；不替换内核回包。删连接/删模型都从正式设置命令走。
 * 等待用任务页/记忆页自己的通知和真事件；不反复 work/task-read/memory-read。
 */

const TITLE = '模型不可用的任务';
const ROLE_TITLE = '角色装配第一件';
const DREAM_MODEL = 'MiniMax-M4.1';

const urlOf = (fixture: { baseUrl: string; token: string }, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

type AnyJson = Record<string, any>;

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

async function deleteConnection(fixture: KernelFixture, request: APIRequestContext, id: string) {
  await call(fixture, request, { method: 'connection-delete', id });
}

async function requests(fixture: KernelFixture, request: APIRequestContext) {
  const response = await request.get(fixture.fakeEndpoint + '/__replay/requests');
  expect(response.ok()).toBe(true);
  return ((await response.json()) as { requests?: AnyJson[] }).requests ?? [];
}

function thinRequests(bodies: AnyJson[]) {
  return bodies.filter((body) => JSON.stringify(body).includes('You are a ThinAgent'));
}

function modelRequests(bodies: AnyJson[], model: string) {
  return bodies.filter((body) => body.model === model);
}

function taskPane(page: Page) {
  return page.locator('[data-pane="task-conversation"]');
}

const input = (page: Page) => taskPane(page).locator('[data-kind="composer-input"]');

async function sendKind(page: Page, fixture: KernelFixture, text: string) {
  await page.goto(urlOf(fixture, '#kind'));
  const field = page.getByPlaceholder('和 Kind 说…');
  await expect(field).toBeVisible({ timeout: 30_000 });
  await field.fill(text);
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

async function openTask(page: Page, fixture: KernelFixture, taskId: string, title: string) {
  await page.goto(urlOf(fixture, '#taskchat:' + taskId));
  await expect(page.locator('[data-kind="task-full-title"]')).toHaveText(title, {
    timeout: 30_000,
  });
}

interface TaskHead {
  attempts: number;
  running: boolean;
  stopped: boolean;
  missing?: string[];
  modelChoice?: AnyJson | null;
  report?: { state: string; origin: string; summary?: string } | null;
}

async function taskRead(
  fixture: KernelFixture,
  request: APIRequestContext,
  taskId: string,
): Promise<TaskHead> {
  const response = await call<{ task: TaskHead }>(fixture, request, {
    method: 'task-read',
    taskId,
  });
  return response.task;
}

async function expectBlocked(
  page: Page,
  fixture: KernelFixture,
  request: APIRequestContext,
  taskId: string,
  reason: string,
): Promise<TaskHead> {
  const pane = taskPane(page);
  await expect(pane.locator('[data-kind="task-state"]')).toHaveText('没开跑', {
    timeout: 60_000,
  });
  // 页头状态是实时信号；再正式读一次任务（重载页面），缺项行才带完整头部。
  await page.reload();
  await expect(pane.locator('[data-kind="task-state"]')).toHaveText('没开跑', {
    timeout: 30_000,
  });
  await expect(pane.locator('[data-kind="task-arrangement"]')).toContainText(reason);
  return taskRead(fixture, request, taskId);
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

test('任务指定的连接被删：不开跑、不出站、卡上写原因', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({
    t13514ab: true,
    vendorModels: ['MiniMax-M4', 'MiniMax-M5'],
  });
  try {
    await saveConnection(fixture, request, 'custom', 'MiniMax-M5', [{ id: 'MiniMax-M5' }]);
    await setPaused(fixture, request, true);
    const dispatched = waitDispatchedTaskId(page);
    await sendKind(page, fixture, '按指定的模型读一下 hello.txt');
    const taskId = await dispatched;
    await openTask(page, fixture, taskId, TITLE);
    await expect(taskPane(page).locator('[data-kind="task-state"]')).toHaveText('等待中');

    await deleteConnection(fixture, request, 'custom');
    await setPaused(fixture, request, false);
    const read = await expectBlocked(page, fixture, request, taskId, '连接 custom 不存在');
    expect(read.modelChoice).toMatchObject({
      connection: 'custom',
      model: 'MiniMax-M5',
      connectionSource: 'specified',
      modelSource: 'specified',
    });
    const missing = (read.missing ?? []).join('；');
    expect(missing).toContain('连接 custom 不存在');
    expect(thinRequests(await requests(fixture, request))).toHaveLength(0);
    await d190(page, 't13514ab-deleted-connection');
  } finally {
    await fixture.close();
  }
});

test('任务指定的模型从连接里移除：不开跑、不出站、卡上写原因', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({
    t13514ab: true,
    vendorModels: ['MiniMax-M4', 'MiniMax-M5'],
  });
  try {
    await saveConnection(fixture, request, 'custom', 'MiniMax-M5', [
      { id: 'MiniMax-M4' },
      { id: 'MiniMax-M5' },
    ]);
    await setPaused(fixture, request, true);
    const dispatched = waitDispatchedTaskId(page);
    await sendKind(page, fixture, '按指定的模型读一下 hello.txt');
    const taskId = await dispatched;
    await openTask(page, fixture, taskId, TITLE);
    await expect(taskPane(page).locator('[data-kind="task-state"]')).toHaveText('等待中');

    await updateConnection(fixture, request, 'custom', 'MiniMax-M4', [{ id: 'MiniMax-M4' }]);
    await setPaused(fixture, request, false);
    const read = await expectBlocked(
      page,
      fixture,
      request,
      taskId,
      '模型 MiniMax-M5 不在连接 custom 的可用列表里',
    );
    expect(read.modelChoice).toMatchObject({ connection: 'custom', model: 'MiniMax-M5' });
    const missing = (read.missing ?? []).join('；');
    expect(missing).toContain('模型 MiniMax-M5 不在连接 custom 的可用列表里');
    expect(thinRequests(await requests(fixture, request))).toHaveLength(0);
  } finally {
    await fixture.close();
  }
});

test('角色继承的模型不可用：不换 Kind 的模型、不开跑、卡上写原因', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({
    t1102Dispatch: true,
    vendorModels: ['MiniMax-M4', 'MiniMax-M5'],
  });
  try {
    await saveConnection(fixture, request, 'custom', 'MiniMax-M5', [{ id: 'MiniMax-M5' }]);
    const role = await call<{ roleId: string }>(fixture, request, {
      method: 'team-action',
      action: 'onboard',
      requestId: 'req-t13514ab-role',
      name: '小禾',
      summary: '查公开资料',
      responsible: '核对公开资料',
      how: '先找一手来源',
      selfCheck: '每条带来源',
      notDo: '不编造',
      skills: [],
      model: { connection: 'custom', model: 'MiniMax-M5', effort: 'high' },
      writeFiles: false,
      runCommands: false,
      knowledge: [],
      projectId: null,
      originalWords: '招一个帮我核对资料的人',
    });
    await setPaused(fixture, request, true);
    const dispatched = waitDispatchedTaskId(page);
    await sendKind(page, fixture, '请派角色任务给第一件（角色 ' + role.roleId + '）');
    const taskId = await dispatched;
    await openTask(page, fixture, taskId, ROLE_TITLE);
    await expect(taskPane(page).locator('[data-kind="task-state"]')).toHaveText('等待中');

    await updateConnection(fixture, request, 'custom', 'MiniMax-M4', [{ id: 'MiniMax-M4' }]);
    await setPaused(fixture, request, false);
    const read = await expectBlocked(
      page,
      fixture,
      request,
      taskId,
      '模型 MiniMax-M5 不在连接 custom 的可用列表里',
    );
    expect(read.modelChoice).toMatchObject({
      connection: 'custom',
      model: 'MiniMax-M5',
      connectionSource: 'role',
      modelSource: 'role',
    });
    const missing = (read.missing ?? []).join('；');
    expect(missing).toContain('模型 MiniMax-M5 不在连接 custom 的可用列表里');
    expect(thinRequests(await requests(fixture, request))).toHaveLength(0);
  } finally {
    await fixture.close();
  }
});

test('跟厂商走：模型只在厂商列表里照常跑；从列表移除后停下写原因', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({
    t13514ab: true,
    vendorModels: ['MiniMax-M4', 'MiniMax-M5'],
  });
  try {
    await saveConnection(fixture, request, 'custom', 'MiniMax-M5', []);
    await setPaused(fixture, request, true);
    const dispatched = waitDispatchedTaskId(page);
    await sendKind(page, fixture, '按指定的模型读一下 hello.txt');
    const taskId = await dispatched;
    await openTask(page, fixture, taskId, TITLE);
    await expect(taskPane(page).locator('[data-kind="task-state"]')).toHaveText('等待中');
    await setPaused(fixture, request, false);
    await expect(taskPane(page).locator('[data-kind="task-state"]')).toHaveText(/有结果|待你核/, {
      timeout: 90_000,
    });
    const first = await taskRead(fixture, request, taskId);
    expect(first.modelChoice).toMatchObject({ connection: 'custom', model: 'MiniMax-M5' });
    const afterFirst = await requests(fixture, request);
    expect(modelRequests(afterFirst, 'MiniMax-M5').length).toBeGreaterThanOrEqual(1);

    // 显式列表里只剩 M4：M5 从「跟厂商走」的可用列表消失，下一次接手不能出站。
    await updateConnection(fixture, request, 'custom', 'MiniMax-M4', [{ id: 'MiniMax-M4' }]);
    await input(page).fill('再读一次 hello.txt');
    await input(page).press('Enter');
    const read = await expectBlocked(
      page,
      fixture,
      request,
      taskId,
      '模型 MiniMax-M5 不在连接 custom 的可用列表里',
    );
    const missing = (read.missing ?? []).join('；');
    expect(missing).toContain('模型 MiniMax-M5 不在连接 custom 的可用列表里');
    expect(modelRequests(await requests(fixture, request), 'MiniMax-M5')).toHaveLength(
      modelRequests(afterFirst, 'MiniMax-M5').length,
    );
  } finally {
    await fixture.close();
  }
});

test('后台指定做梦模型被移除：走同一可用列表、失败卡写原因、不出站', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t13514ab: true, t135DreamSeed: true });
  try {
    await saveConnection(fixture, request, 'dream-conn', DREAM_MODEL, [{ id: DREAM_MODEL }]);
    await call(fixture, request, {
      method: 'background-models-update',
      dream: { mode: 'model', connection: 'dream-conn', model: DREAM_MODEL, effort: 'high' },
    });
    await page.goto(urlOf(fixture, '#memory'));
    await expect(page.locator('[data-kind="memory-page"]')).toBeVisible({ timeout: 30_000 });
    const runs = page.locator('[data-kind="dream-run"]');
    await expect(runs).toHaveCount(2, { timeout: 30_000 });

    // 第一次：模型还在，真跑完；记忆页收到 memory/changed 后重读，第一行是这次。
    await page.locator('[data-action="dream-now"]').click();
    await expect(runs).toHaveCount(3, { timeout: 90_000 });
    await expect(runs.first()).toContainText('整理完了');
    await expect(runs.first()).toContainText(DREAM_MODEL);
    const done = await call<{ dream: { runs: AnyJson[] } }>(fixture, request, {
      method: 'memory-read',
    });
    expect(done.dream.runs[0]).toMatchObject({ model: DREAM_MODEL, outcome: 'done' });
    const afterDone = await requests(fixture, request);
    expect(modelRequests(afterDone, DREAM_MODEL)).toHaveLength(1);
    expect(modelRequests(afterDone, 'deepseek-flash')).toHaveLength(0);

    // 第二次：只删模型行，连接还在；做梦照实失败，页面红条写原因。
    await updateConnection(fixture, request, 'dream-conn', 'MiniMax-M4', [{ id: 'MiniMax-M4' }]);
    await expect(page.locator('[data-action="dream-now"]')).toBeVisible({ timeout: 60_000 });
    await page.locator('[data-action="dream-now"]').click();
    await expect(runs).toHaveCount(4, { timeout: 90_000 });
    await expect(runs.first()).toContainText('没跑成');
    await expect(runs.first().locator('[data-kind="dream-run-error"]')).toContainText(
      '不在连接 dream-conn 的可用列表里',
      { timeout: 30_000 },
    );
    const failed = await call<{ dream: { runs: AnyJson[] } }>(fixture, request, {
      method: 'memory-read',
    });
    const failedRun = failed.dream.runs.find(
      (item) => item.model === DREAM_MODEL && item.outcome === 'failed',
    );
    expect(failedRun).toBeTruthy();
    expect(failedRun!.error).toContain('不在连接 dream-conn 的可用列表里');
    // 同一份可用事实：删掉后不再发 M4.1 的请求，也不换 Kind 的模型顶上。
    expect(modelRequests(await requests(fixture, request), DREAM_MODEL)).toHaveLength(1);
    expect(modelRequests(await requests(fixture, request), 'deepseek-flash')).toHaveLength(0);
  } finally {
    await fixture.close();
  }
});

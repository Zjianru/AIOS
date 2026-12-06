import { expect, test, type APIRequestContext, type Page } from '@playwright/test';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';

import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T135.14af：只删模型行、连接和钥匙还在时，已结束任务的纯恢复照旧；
 * 两种总结和开跑要模型，照实拒绝，不向被删的模型出站。
 *
 * 真 serve + 厂商回放；删模型行走正式设置命令。等待用任务页的通知和真事件，
 * 不反复 work/task-read/memory-read。
 */

const TITLE = '模型行删了也能恢复';
const USER_LINE = '把 sub 删掉，然后我退回这一步之前';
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

interface TaskHead {
  attempts: number;
  running: boolean;
  stopped: boolean;
  report?: { state?: string } | null;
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
    await input(page).fill(USER_LINE);
    await input(page).press('Enter');
    await expect(
      pane.locator('[data-kind="user-bubble"]').filter({ hasText: USER_LINE }),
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
    expect(before.running).toBe(false);
    const requestMark = (await requests(fixture, request)).length;
    const m5Mark = modelRequests(await requests(fixture, request), MODEL).length;

    // 只删模型行，连接和钥匙还在。
    await updateConnection(fixture, request, 'custom', 'MiniMax-M4', [{ id: 'MiniMax-M4' }]);

    // 总结要模型：照实拒绝，不出站；菜单还开着，原因写在红条里。
    await doubleEsc(page);
    const row = menu(page)
      .locator('[data-kind="rewind-row"]')
      .filter({ hasText: USER_LINE })
      .first();
    await expect(row).toHaveCount(1);
    await row.click();
    await expect(menu(page)).toHaveAttribute('data-phase', 'actions');
    await menu(page)
      .locator('[data-kind="rewind-action"][data-action="summarize-from"]')
      .click();
    await expect(page.locator('[data-kind="rewind-notice"]')).toContainText(
      '不在连接 custom 的可用列表里',
      { timeout: 20_000 },
    );
    expect((await requests(fixture, request)).length).toBe(requestMark);
    await page.keyboard.press('Escape');
    await expect(menu(page)).toHaveCount(0);

    // 纯恢复不调模型：文件逐字节回来，原 Attempt/状态不变，对话收起。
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
      pane.locator('[data-kind="user-bubble"]').filter({ hasText: USER_LINE }),
    ).toHaveCount(0, { timeout: 20_000 });
    const after = await taskRead(fixture, request, taskId);
    expect(after.attempts).toBe(before.attempts);
    expect(after.running).toBe(false);
    expect(after.stopped).toBe(false);
    expect((await requests(fixture, request)).length).toBe(requestMark);

    // 开跑要模型：再说一句只能停，不向被删的模型出站。
    await input(page).fill('再做一点');
    await input(page).press('Enter');
    await expect(pane.locator('[data-kind="task-state"]')).toHaveText('没开跑', {
      timeout: 30_000,
    });
    // 卡住的正式读：缺项写实际原因；被删的模型收不到新请求。
    const afterStart = await taskRead(fixture, request, taskId);
    expect((afterStart.missing ?? []).join('；')).toContain(MODEL);
    expect(modelRequests(await requests(fixture, request), MODEL).length).toBe(m5Mark);

    await d190(page, 't13514af-recovery');
    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

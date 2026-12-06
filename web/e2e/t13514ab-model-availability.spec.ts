import { expect, test, type APIRequestContext, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T135.14ab：任务指定/角色继承/后台指定的模型不可用时不出站、卡上写原因；
 * 连接「跟厂商走」时以同一份可用列表判断，不把没发现参数的模型当成不存在。
 *
 * 真 serve + 厂商回放；不替换内核回包。删连接/删模型都从正式设置命令走。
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

async function work(fixture: KernelFixture, request: APIRequestContext) {
  return call<{ tasks: { id: string; title: string; running: boolean; stage: string }[] }>(
    fixture,
    request,
    { method: 'work' },
  );
}

async function taskRead(fixture: KernelFixture, request: APIRequestContext, taskId: string) {
  return call<{
    task: {
      id: string;
      attempts: number;
      running: boolean;
      missing?: string[];
      modelChoice?: AnyJson | null;
      report?: { state: string; origin: string; summary?: string } | null;
    };
  }>(fixture, request, { method: 'task-read', taskId });
}

async function taskByTitle(
  fixture: KernelFixture,
  request: APIRequestContext,
  title: string,
  timeout = 60_000,
) {
  let taskId = '';
  await expect
    .poll(
      async () => {
        const fact = (await work(fixture, request)).tasks.find((item) => item.title === title);
        taskId = fact?.id ?? '';
        return Boolean(taskId);
      },
      { timeout },
    )
    .toBe(true);
  return taskId;
}

async function waitBlocked(fixture: KernelFixture, request: APIRequestContext, taskId: string) {
  await expect
    .poll(
      async () => (await taskRead(fixture, request, taskId)).task.report?.state ?? 'none',
      { timeout: 60_000 },
    )
    .toBe('blocked');
  return taskRead(fixture, request, taskId);
}

async function waitReady(fixture: KernelFixture, request: APIRequestContext, taskId: string) {
  await expect
    .poll(
      async () => (await taskRead(fixture, request, taskId)).task.report?.state ?? 'none',
      { timeout: 90_000 },
    )
    .toBe('ready');
  return taskRead(fixture, request, taskId);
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

async function sendKind(page: Page, fixture: KernelFixture, text: string) {
  await page.goto(urlOf(fixture, '#kind'));
  const input = page.getByPlaceholder('和 Kind 说…');
  await expect(input).toBeVisible({ timeout: 30_000 });
  await input.fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
  await expect(page.getByText('派好了。').first()).toBeVisible({ timeout: 30_000 });
}

async function openTask(page: Page, fixture: KernelFixture, taskId: string) {
  await page.goto(urlOf(fixture, '#taskchat:' + taskId));
  await expect(page.locator('[data-kind="task-state"]')).toHaveText('没开跑', {
    timeout: 30_000,
  });
  await expect(page.locator('[data-kind="task-arrangement"]')).toContainText('待安排');
}

/** D190：同一页宽/窄两档的实际排版；任务页自身不横向溢出。 */
async function d190(page: Page, name: string) {
  const pane = page.locator('[data-pane="task-conversation"]');
  await expect(pane).toBeVisible();
  expect(await pane.evaluate((element) => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(0);
  await page.setViewportSize({ width: 1440, height: 900 });
  await pane.screenshot({ path: test.info().outputPath(name + '-1440.png') });
  await page.setViewportSize({ width: 640, height: 900 });
  await pane.screenshot({ path: test.info().outputPath(name + '-640.png') });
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
    await sendKind(page, fixture, '按指定的模型读一下 hello.txt');
    const taskId = await taskByTitle(fixture, request, TITLE);
    expect(thinRequests(await requests(fixture, request))).toHaveLength(0);

    await deleteConnection(fixture, request, 'custom');
    await setPaused(fixture, request, false);
    const read = await waitBlocked(fixture, request, taskId);
    expect(read.task.modelChoice).toMatchObject({
      connection: 'custom',
      model: 'MiniMax-M5',
      connectionSource: 'specified',
      modelSource: 'specified',
    });
    const missing = (read.task.missing ?? []).join('；');
    expect(missing).toContain('连接 custom 不存在');
    expect(thinRequests(await requests(fixture, request))).toHaveLength(0);

    await openTask(page, fixture, taskId);
    await expect(page.locator('[data-kind="task-arrangement"]')).toContainText('连接 custom 不存在');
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
    await sendKind(page, fixture, '按指定的模型读一下 hello.txt');
    const taskId = await taskByTitle(fixture, request, TITLE);

    await updateConnection(fixture, request, 'custom', 'MiniMax-M4', [{ id: 'MiniMax-M4' }]);
    await setPaused(fixture, request, false);
    const read = await waitBlocked(fixture, request, taskId);
    expect(read.task.modelChoice).toMatchObject({ connection: 'custom', model: 'MiniMax-M5' });
    const missing = (read.task.missing ?? []).join('；');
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
    await sendKind(page, fixture, '请派角色任务给第一件（角色 ' + role.roleId + '）');
    const taskId = await taskByTitle(fixture, request, ROLE_TITLE);

    await updateConnection(fixture, request, 'custom', 'MiniMax-M4', [{ id: 'MiniMax-M4' }]);
    await setPaused(fixture, request, false);
    const read = await waitBlocked(fixture, request, taskId);
    expect(read.task.modelChoice).toMatchObject({
      connection: 'custom',
      model: 'MiniMax-M5',
      connectionSource: 'role',
      modelSource: 'role',
    });
    const missing = (read.task.missing ?? []).join('；');
    expect(missing).toContain('模型 MiniMax-M5 不在连接 custom 的可用列表里');
    expect(thinRequests(await requests(fixture, request))).toHaveLength(0);

    await openTask(page, fixture, taskId);
    await expect(page.locator('[data-kind="task-arrangement"]')).toContainText('MiniMax-M5');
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
    await sendKind(page, fixture, '按指定的模型读一下 hello.txt');
    const taskId = await taskByTitle(fixture, request, TITLE);
    const first = await waitReady(fixture, request, taskId);
    expect(first.task.modelChoice).toMatchObject({ connection: 'custom', model: 'MiniMax-M5' });
    const afterFirst = await requests(fixture, request);
    expect(modelRequests(afterFirst, 'MiniMax-M5').length).toBeGreaterThanOrEqual(1);

    // 显式列表里只剩 M4：M5 从「跟厂商走」的可用列表消失，下一次接手不能出站。
    await updateConnection(fixture, request, 'custom', 'MiniMax-M4', [{ id: 'MiniMax-M4' }]);
    const said = await call<{ newAttempt?: number }>(fixture, request, {
      method: 'task-say',
      taskId,
      text: '再读一次 hello.txt',
    });
    expect(said.newAttempt).toBeTruthy();
    const read = await waitBlocked(fixture, request, taskId);
    const missing = (read.task.missing ?? []).join('；');
    expect(missing).toContain('模型 MiniMax-M5 不在连接 custom 的可用列表里');
    expect(modelRequests(await requests(fixture, request), 'MiniMax-M5')).toHaveLength(
      modelRequests(afterFirst, 'MiniMax-M5').length,
    );
  } finally {
    await fixture.close();
  }
});

test('后台指定做梦模型被移除：走同一可用列表、失败卡写原因、不出站', async ({ request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t13514ab: true, t135DreamSeed: true });
  try {
    await saveConnection(fixture, request, 'dream-conn', DREAM_MODEL, [{ id: DREAM_MODEL }]);
    await call(fixture, request, {
      method: 'background-models-update',
      dream: { mode: 'model', connection: 'dream-conn', model: DREAM_MODEL, effort: 'high' },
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
    await expect
      .poll(
        async () => {
          const read = await call<{ dream: { runs: AnyJson[] } }>(fixture, request, {
            method: 'memory-read',
          });
          return read.dream.runs.length > beforeRuns
            ? String(read.dream.runs[0]?.outcome)
            : 'running';
        },
        { timeout: 90_000 },
      )
      .toBe('done');
    const done = await call<{ dream: { runs: AnyJson[] } }>(fixture, request, {
      method: 'memory-read',
    });
    expect(done.dream.runs[0]).toMatchObject({ model: DREAM_MODEL, outcome: 'done' });
    const afterDone = await requests(fixture, request);
    expect(modelRequests(afterDone, DREAM_MODEL)).toHaveLength(1);
    expect(modelRequests(afterDone, 'deepseek-flash')).toHaveLength(0);

    await updateConnection(fixture, request, 'dream-conn', 'MiniMax-M4', [{ id: 'MiniMax-M4' }]);
    const again = await call<{ message: string }>(fixture, request, {
      method: 'memory-action',
      action: { kind: 'dream-now' },
    });
    expect(again.message).toBe('开始整理');
    await expect
      .poll(
        async () => {
          const read = await call<{ dream: { runs: AnyJson[] } }>(fixture, request, {
            method: 'memory-read',
          });
          const run = read.dream.runs.find((item) => item.model === DREAM_MODEL && item.outcome !== 'running');
          return run ? String(run.error) : 'running';
        },
        { timeout: 90_000 },
      )
      .toContain('不在连接 dream-conn 的可用列表里');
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

import { test, expect, type Page } from '@playwright/test';
import { readFile } from 'node:fs/promises';
import path from 'node:path';

import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T135.14t：任务流判据。
 *
 * 一件任务在派发窗口还没开跑时打开任务对话，这条 /ws?task= 只拿快照、没有 live。
 * 普通任务事实变化（改归属）也发同 id 的 task-changed，不能为它拆掉连接；
 * 只有任务库真的开了新 Attempt（服务端 running_for 才有东西可挂）才重开一条接 live，
 * 并沿用原来的 lastSeq 补齐。真实 follow 补帧里的 turn/start 只是历史，不是「已接实时」。
 */

const TITLE = '删掉 sub 再恢复';
const USER_LINE = '把 sub 删掉，然后我退回这一步之前';

const urlOf = (fixture: KernelFixture, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

function taskPane(page: Page) {
  return page.locator('[data-pane="task-conversation"]');
}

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
    await new Promise((resolve) => setTimeout(resolve, 50));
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
  reportedAt?: number | null;
}

async function taskHeader(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  taskId: string,
): Promise<TaskHeader> {
  const response = await apiPost(request, fixture, { method: 'task-read', taskId });
  if (!response.ok()) {
    throw new Error('task-read ' + response.status() + '：' + (await response.text()));
  }
  return (await response.json()).task as TaskHeader;
}

function frameType(payload: string): string | null {
  try {
    return (JSON.parse(payload) as { type?: string }).type ?? null;
  } catch {
    return null;
  }
}

test('任务流判据：等候任务普通改归属不拆连接，真开跑才接 live、按原 seq 补齐', async ({
  page,
  request,
}) => {
  test.setTimeout(120_000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture({ t132Rewind: true });
  try {
    await apiPost(request, fixture, { method: 'settings-update', bash: true });
    const paused = await apiPost(request, fixture, { method: 'settings-update', paused: true });
    expect(paused.ok()).toBe(true);
    const created = await apiPost(request, fixture, {
      method: 'project_create',
      name: '任务流判据项目',
      goal: '普通改归属不拆连接',
    });
    expect(created.ok()).toBe(true);
    const projectId = (await created.json()).project.id as string;

    await page.goto(urlOf(fixture));
    await sendKind(page, USER_LINE);
    const taskId = await taskIdOf(fixture);

    const taskFrames: string[] = [];
    const taskSockets: string[] = [];
    page.on('websocket', (socket) => {
      if (!socket.url().includes('task=')) return;
      taskSockets.push(socket.url());
      socket.on('framereceived', (event) => taskFrames.push(String(event.payload)));
    });
    const headerReads: string[] = [];
    const fullReads: string[] = [];
    page.on('request', (requestEvent) => {
      if (!requestEvent.url().endsWith('/api')) return;
      let body: { method?: string; taskId?: string; view?: string } | null = null;
      try {
        body = requestEvent.postDataJSON() as { method?: string; taskId?: string; view?: string };
      } catch {
        return;
      }
      if (body?.method !== 'task-read' || body.taskId !== taskId) return;
      if (body.view === 'header') headerReads.push(requestEvent.postData() ?? '');
      else fullReads.push(requestEvent.postData() ?? '');
    });

    const readyCount = () => taskFrames.filter((frame) => frameType(frame) === 'ready').length;

    // 暂停时派出、页面先连上：这条任务 WS 只有快照，没有 live。
    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    const pane = taskPane(page);
    await expect(pane.locator('[data-kind="task-full-title"]')).toHaveText(TITLE, {
      timeout: 20_000,
    });
    await expect(pane.locator('[data-kind="task-state"]')).toHaveText('等待中', {
      timeout: 20_000,
    });
    await expect.poll(readyCount, { timeout: 20_000 }).toBe(1);
    expect(taskSockets.length, '首屏只有一条任务 WS').toBe(1);
    expect(fullReads.length, '首屏一次完整读').toBe(1);

    const socketMark = taskSockets.length;
    // 两次普通改归属：服务端都发同 id 的 task-changed，但没开新 Attempt。
    const firstHeaderMark = headerReads.length;
    await apiPost(request, fixture, { method: 'task_set_project', taskId, projectId });
    await expect
      .poll(() => headerReads.length, { timeout: 20_000 })
      .toBeGreaterThan(firstHeaderMark);
    const secondHeaderMark = headerReads.length;
    await apiPost(request, fixture, { method: 'task_set_project', taskId, projectId: null });
    await expect
      .poll(() => headerReads.length, { timeout: 20_000 })
      .toBeGreaterThan(secondHeaderMark);
    // 第二条 changed 的头部投影已经落地；若第一次变化拆过连接，新 socket/ready 早已出现。
    expect(taskSockets.length, '普通改归属不重开任务 WS').toBe(socketMark);
    expect(readyCount(), '普通改归属不另拿 ready').toBe(1);
    expect(fullReads.length, '普通改归属不补完整读').toBe(1);
    console.log(
      '[等候改归属] sockets=' +
        String(taskSockets.length) +
        ' ready=' +
        String(readyCount()) +
        ' headerReads=' +
        String(headerReads.length) +
        ' fullReads=' +
        String(fullReads.length),
    );

    // 开闸：真开跑。服务端在同一条任务 WS 上按 last 补齐并接 live；
    // 页面不拆连接、不另发完整读，开跑这一轮的 turn/start 必须从这条 WS 到。
    const frameMark = taskFrames.length;
    const resumed = await apiPost(request, fixture, { method: 'settings-update', paused: false });
    expect(resumed.ok()).toBe(true);
    await expect(pane.locator('[data-kind="task-state"]')).toHaveText('执行中', {
      timeout: 20_000,
    });
    await expect
      .poll(
        () =>
          taskFrames
            .slice(frameMark)
            .filter((frame) => frameType(frame) === 'event' && frame.includes('"type":"turn/start"'))
            .length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(0);
    expect(taskSockets.length, '真开跑接 live 不重开任务 WS').toBe(socketMark);
    expect(readyCount(), '真开跑不另拿 ready').toBe(1);
    expect(fullReads.length, '开跑靠 live 帧接上，不补完整读').toBe(1);
    console.log(
      '[真开跑接 live] sockets=' +
        String(taskSockets.length) +
        ' ready=' +
        String(readyCount()) +
        ' fullReads=' +
        String(fullReads.length),
    );

    // D190：同一页宽/窄两档；任务页自身不横向溢出。
    const overflow = await pane.evaluate((element) => element.scrollWidth - element.clientWidth);
    expect(overflow).toBeLessThanOrEqual(0);
    await page.setViewportSize({ width: 1440, height: 900 });
    await pane.screenshot({ path: test.info().outputPath('t13514t-taskchat-1440.png') });
    await page.setViewportSize({ width: 640, height: 900 });
    await pane.screenshot({ path: test.info().outputPath('t13514t-taskchat-640.png') });
    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

test('任务流判据：历史补帧的 turn/start 不算已接实时，后来的真开跑仍接 live', async ({
  page,
  request,
}) => {
  test.setTimeout(180_000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture({ t132Rewind: true });
  try {
    await apiPost(request, fixture, { method: 'settings-update', bash: true });
    const paused = await apiPost(request, fixture, { method: 'settings-update', paused: true });
    expect(paused.ok()).toBe(true);

    await page.goto(urlOf(fixture));
    await sendKind(page, USER_LINE);
    const taskId = await taskIdOf(fixture);

    const taskFrames: string[] = [];
    const taskSockets: string[] = [];
    page.on('websocket', (socket) => {
      if (!socket.url().includes('task=')) return;
      taskSockets.push(socket.url());
      socket.on('framereceived', (event) => taskFrames.push(String(event.payload)));
    });
    const fullReads: string[] = [];
    page.on('request', (requestEvent) => {
      if (!requestEvent.url().endsWith('/api')) return;
      let body: { method?: string; taskId?: string; view?: string } | null = null;
      try {
        body = requestEvent.postDataJSON() as { method?: string; taskId?: string; view?: string };
      } catch {
        return;
      }
      if (body?.method === 'task-read' && body.taskId === taskId && body.view == null) {
        fullReads.push(requestEvent.postData() ?? '');
      }
    });

    // 扣住首屏那条完整读：真服务先算好写前包（lastSeq=0、attempts=0、reportedAt=null），
    // 浏览器侧晚点再放行，让页面拿着旧快照连一条「已经落后」的任务 WS。
    let held = 0;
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
      let body: { method?: string; taskId?: string; view?: string } | null = null;
      try {
        body = post ? (JSON.parse(post) as { method?: string; taskId?: string; view?: string }) : null;
      } catch {
        body = null;
      }
      if (held === 0 && body?.method === 'task-read' && body.taskId === taskId && body.view == null) {
        const response = await route.fetch();
        const status = response.status();
        const headers = response.headers();
        const payload = await response.text();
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
    expect(held, '扣住的是首屏完整读（写前包）').toBe(1);

    // 开闸让第一轮真的开跑，再立即停：Attempt 结束、宿主撤掉，这条 WS 不会挂 live。
    const resumed = await apiPost(request, fixture, { method: 'settings-update', paused: false });
    expect(resumed.ok()).toBe(true);
    await expect
      .poll(async () => (await taskHeader(request, fixture, taskId)).running, { timeout: 30_000 })
      .toBe(true);
    const stopped = await apiPost(request, fixture, { method: 'task-stop', taskId, mode: 'now' });
    expect(stopped.ok()).toBe(true);
    await expect
      .poll(async () => (await taskHeader(request, fixture, taskId)).stopped, { timeout: 30_000 })
      .toBe(true);

    // 放行写前包：页面按 lastSeq=0 连接，服务端只补历史（含这一轮的 turn/start），没有 live。
    const replayMark = taskFrames.length;
    releaseHeld?.();
    releaseHeld = null;
    const pane = taskPane(page);
    await expect(pane.locator('[data-kind="task-full-title"]')).toHaveText(TITLE, {
      timeout: 20_000,
    });
    await expect(pane.locator('[data-kind="task-state"]')).toHaveText('已停止', {
      timeout: 20_000,
    });
    await expect
      .poll(
        () =>
          taskFrames
            .slice(replayMark)
            .filter((frame) => frame.includes('"type":"turn/start"')).length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(0);
    // 历史 turn/end 会触发一次尾部完整读（既有恢复路径）；先等它落地再开始数。
    await expect.poll(() => fullReads.length, { timeout: 20_000 }).toBeGreaterThan(1);
    const fullReadsBeforeStart = fullReads.length;
    const socketsBeforeStart = taskSockets.length;
    const startFrameMark = taskFrames.length;

    // 真开跑：从另一处说一句，服务端在原会话开新 Attempt。宿主就绪后服务端在同一条
    // 任务 WS 上补 follow、接 live；页面不因为历史 turn/start 或新 changed 重开连接。
    const said = await apiPost(request, fixture, { method: 'task-say', taskId, text: '接着做' });
    expect(said.ok()).toBe(true);
    await expect(pane.locator('[data-kind="task-state"]')).toHaveText('执行中', {
      timeout: 30_000,
    });
    await expect
      .poll(
        () =>
          taskFrames
            .slice(startFrameMark)
            .filter((frame) => frame.includes('"type":"turn/start"')).length,
        { timeout: 30_000 },
      )
      .toBeGreaterThan(0);
    expect(taskSockets.length, '真开跑在原任务 WS 上接 live，不重开').toBe(socketsBeforeStart);
    expect(fullReads.length, '真开跑接 live，不靠另一次完整读').toBe(fullReadsBeforeStart);
    console.log(
      '[历史补帧 turn/start] sockets=' +
        String(taskSockets.length) +
        ' fullReads=' +
        String(fullReads.length) +
        ' 新开跑有 turn/start=true',
    );
    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

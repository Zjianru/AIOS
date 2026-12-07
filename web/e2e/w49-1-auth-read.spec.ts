import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { chmodSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';

import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

const TITLE = '查一下新闻归档里重复链接的判重规则和影响范围';
const REASON = '暂时无法确认这项任务的授权';
const EXA_KEY = 'w49-1-exa-test-key';
const WEB_TOOLS = ['web_search_sources', 'web_search', 'web_fetch'];
const WEB_SKILL = 'Inspect search sources, search the web for current information';

type ServiceEvent = {
  seq: number;
  type: string;
  data?: {
    turn?: number;
    reason?: { kind?: string; error?: { code?: string; message?: string } };
  };
  cause?: string;
};

type TaskReadBody = {
  task: {
    id: string;
    requirement: string;
    tools: string[];
    attempts: number;
    running: boolean;
    report?: { state?: string; summary?: string; attempt?: number } | null;
    accepted?: boolean;
    stopped?: boolean;
    interrupted?: boolean;
  };
  events: ServiceEvent[];
  lastSeq: number;
};

type Frame = { type: string; event?: ServiceEvent };

type ReplayRequest = { tools?: { name?: string }[] };

const urlOf = (fixture: { baseUrl: string; token: string }, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

function taskPane(page: Page) {
  return page.locator('[data-pane="task-conversation"]');
}

async function sendKind(request: APIRequestContext, fixture: KernelFixture, text: string) {
  const response = await apiPost(request, fixture, {
    method: 'send',
    requestId: 'w49-1-kind-' + String(Date.now()) + '-' + String(Math.random()).slice(2),
    content: text,
    delivery: 'follow-up',
  });
  expect(response.ok(), 'Kind 受理 ' + text).toBeTruthy();
}

async function taskIdOf(fixture: KernelFixture): Promise<string> {
  for (let attempt = 0; attempt < 400; attempt += 1) {
    try {
      const root = JSON.parse(
        await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
      ) as { sessionId: string };
      const text = await readFile(
        path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl'),
        'utf8',
      );
      const match = /已派出任务 ([0-9a-f]+)。/.exec(text);
      if (match) return match[1];
    } catch {
      // 根会话还没写出来；继续等。
    }
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  throw new Error('根会话日志里等不到 task_accept 的任务 id');
}

async function dispatchTask(request: APIRequestContext, fixture: KernelFixture): Promise<string> {
  await sendKind(request, fixture, '帮我查一下新闻归档里的判重规则');
  return taskIdOf(fixture);
}

async function readTask(
  request: APIRequestContext,
  fixture: KernelFixture,
  taskId: string,
): Promise<TaskReadBody> {
  const response = await apiPost(request, fixture, { method: 'task-read', taskId });
  if (!response.ok()) {
    throw new Error('task-read ' + response.status() + '：' + (await response.text()));
  }
  return (await response.json()) as TaskReadBody;
}

async function waitTaskReadable(
  request: APIRequestContext,
  fixture: KernelFixture,
  taskId: string,
) {
  for (let attempt = 0; attempt < 300; attempt += 1) {
    const response = await apiPost(request, fixture, { method: 'task-read', taskId });
    if (response.ok()) return;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  throw new Error('task-read 一直打不开：' + taskId);
}

async function waitForTurnEnd(
  request: APIRequestContext,
  fixture: KernelFixture,
  taskId: string,
  predicate: (event: ServiceEvent, read: TaskReadBody) => boolean,
  label: string,
  timeoutMs = 30_000,
): Promise<{ read: TaskReadBody; event: ServiceEvent }> {
  const deadline = Date.now() + timeoutMs;
  let last: TaskReadBody | null = null;
  while (Date.now() < deadline) {
    try {
      const read = await readTask(request, fixture, taskId);
      last = read;
      const event = read.events.filter((item) => item.type === 'turn/end').find((item) => predicate(item, read));
      if (event) return { read, event };
    } catch {
      // 故障窗口里读口可能短暂失败；继续等。
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  throw new Error(
    label + ' 超时；最后事件=' + JSON.stringify(last?.events?.slice(-10) ?? null),
  );
}

async function sayTask(
  request: APIRequestContext,
  fixture: KernelFixture,
  taskId: string,
  text: string,
) {
  const response = await apiPost(request, fixture, { method: 'task-say', taskId, text });
  expect(response.ok(), 'task-say 受理 ' + text).toBeTruthy();
  return (await response.json()) as { inputId: string; newAttempt?: number };
}

async function enableExa(request: APIRequestContext, fixture: KernelFixture) {
  const open = await apiPost(request, fixture, { method: 'web-search-open', id: 'exa' });
  expect(open.ok(), '开 Exa').toBeTruthy();
  const host = await apiPost(request, fixture, {
    method: 'web-search-host-set',
    id: 'exa',
    host: fixture.exa!.baseUrl,
  });
  expect(host.ok(), 'Exa 地址').toBeTruthy();
  const key = await apiPost(request, fixture, {
    method: 'web-search-key-save',
    id: 'exa',
    key: EXA_KEY,
  });
  expect(key.ok(), 'Exa key').toBeTruthy();
  const read = await apiPost(request, fixture, { method: 'web-search-read' });
  expect(read.ok(), '读 Exa 状态').toBeTruthy();
  const view = (await read.json()) as { providers: { id: string; keySaved: boolean; missing?: string | null }[] };
  const exa = view.providers.find((provider) => provider.id === 'exa');
  expect(exa?.keySaved, 'Exa key 已存').toBe(true);
  expect(exa?.missing ?? null, 'Exa 没有缺项').toBeNull();
}

async function thinRequests(
  request: APIRequestContext,
  fixture: KernelFixture,
): Promise<ReplayRequest[]> {
  const response = await request.get(fixture.fakeEndpoint + '/__replay/requests');
  expect(response.ok(), '读回放请求').toBeTruthy();
  const body = (await response.json()) as { requests?: ReplayRequest[] };
  return (body.requests ?? []).filter((item) =>
    (item.tools ?? []).some((tool) => tool.name === 'task_report'),
  );
}

/** 把真实任务记录的 authorized 字段删掉：旧任务/合法未指定不是显式空名单。 */
function clearTaskAuthorization(dataDir: string, taskId: string) {
  const file = path.join(dataDir, 'tasks.sqlite');
  for (let attempt = 0; attempt < 80; attempt += 1) {
    const db = new DatabaseSync(file);
    try {
      db.exec('PRAGMA busy_timeout = 2000');
      const row = db.prepare('SELECT value FROM task WHERE id = ?').get(taskId) as
        | { value: string }
        | undefined;
      expect(row, '任务记录还在').toBeTruthy();
      const task = JSON.parse(row!.value) as Record<string, unknown>;
      delete task.authorized;
      db.prepare('UPDATE task SET value = ? WHERE id = ?').run(JSON.stringify(task), taskId);
      return;
    } catch {
      // serve 占着库时重试。
    } finally {
      db.close();
    }
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
  }
  throw new Error('改任务库的 authorized 写不进去');
}

async function openTaskChat(page: Page, fixture: KernelFixture, taskId: string) {
  await page.goto(urlOf(fixture, '#taskchat:' + taskId));
  const pane = taskPane(page);
  await expect(pane).toBeVisible({ timeout: 20_000 });
  await expect(pane.locator('[data-kind="task-full-title"]')).toHaveText(TITLE, {
    timeout: 20_000,
  });
  return pane;
}

function watchTaskWire(page: Page): ServiceEvent[] {
  const events: ServiceEvent[] = [];
  page.on('websocket', (socket) => {
    const url = new URL(socket.url());
    if (url.pathname !== '/ws' || !url.searchParams.has('task')) return;
    socket.on('framereceived', ({ payload }) => {
      let frame: Frame;
      try {
        frame = JSON.parse(String(payload)) as Frame;
      } catch {
        return;
      }
      if (frame.type === 'event' && frame.event) events.push(frame.event);
    });
  });
  return events;
}

test('正常任务：授权与就绪交集决定实际请求的联网工具', async ({ request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ taskResult: 'chat', fakeExa: true });
  try {
    await enableExa(request, fixture);
    const taskId = await dispatchTask(request, fixture);
    await waitTaskReadable(request, fixture, taskId);
    const done = await waitForTurnEnd(
      request,
      fixture,
      taskId,
      (event) => event.data?.reason?.kind === 'completed',
      '正常任务第一轮完成',
    );
    expect(done.read.task.tools).toEqual(expect.arrayContaining(WEB_TOOLS));
    expect(JSON.stringify((await thinRequests(request, fixture)).at(-1))).toContain(WEB_SKILL);
  } finally {
    await fixture.close();
  }
});

test('合法未指定：旧任务记录没有授权字段时保留基础工具', async ({ request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ taskResult: 'resume', fakeExa: true });
  try {
    await enableExa(request, fixture);
    const taskId = await dispatchTask(request, fixture);
    await waitTaskReadable(request, fixture, taskId);
    const first = await waitForTurnEnd(
      request,
      fixture,
      taskId,
      (event) => event.data?.reason?.kind === 'completed',
      '显式空名单的第一轮完成',
    );
    expect(first.read.task.tools).not.toEqual(expect.arrayContaining(WEB_TOOLS));
    expect(JSON.stringify((await thinRequests(request, fixture)).at(-1))).not.toContain(
      WEB_SKILL,
    );

    clearTaskAuthorization(fixture.dataDir, taskId);
    const baselineSeq = first.read.lastSeq;
    const baselineRequests = (await thinRequests(request, fixture)).length;
    await sayTask(request, fixture, taskId, '接着做吧');
    const second = await waitForTurnEnd(
      request,
      fixture,
      taskId,
      (event, read) => event.seq > baselineSeq && event.data?.reason?.kind === 'completed',
      '合法未指定下接续完成',
    );
    expect(second.read.task.tools).toEqual(expect.arrayContaining(WEB_TOOLS));
    expect(second.read.task.report?.state ?? null).toBe('ready');
    expect((await thinRequests(request, fixture)).length).toBeGreaterThan(baselineRequests);
    expect(JSON.stringify((await thinRequests(request, fixture)).at(-1))).toContain(WEB_SKILL);
  } finally {
    await fixture.close();
  }
});

test('授权不可确认：页端原因稳定、无新模型请求；恢复后从输入框接续', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ taskResult: 'resume', fakeExa: true, proxy: true });
  const dbFile = path.join(fixture.dataDir, 'tasks.sqlite');
  let restricted = false;
  try {
    await enableExa(request, fixture);
    const taskId = await dispatchTask(request, fixture);
    await waitTaskReadable(request, fixture, taskId);
    const first = await waitForTurnEnd(
      request,
      fixture,
      taskId,
      (event) => event.data?.reason?.kind === 'completed',
      '显式空名单的第一轮完成',
    );
    expect(first.read.task.tools).not.toEqual(expect.arrayContaining(WEB_TOOLS));
    expect(JSON.stringify((await thinRequests(request, fixture)).at(-1))).not.toContain(
      WEB_SKILL,
    );

    const wire = watchTaskWire(page);
    const pane = await openTaskChat(page, fixture, taskId);
    await expect(pane.locator('[data-kind="failure"]')).toHaveCount(0);

    const before = first.read.task;
    const baselineSeq = first.read.lastSeq;
    const baselineRequests = (await thinRequests(request, fixture)).length;
    chmodSync(dbFile, 0o000);
    restricted = true;
    // 同一文件语义下，新的 sqlite 连接已经打不开；root store 的读写仍可用（下一行）。
    expect(
      () => {
        const probe = new DatabaseSync(dbFile);
        probe.prepare('select 1').get();
        probe.close();
      },
      'chmod 后新连接打不开 tasks.sqlite',
    ).toThrow();
    const accepted = await sayTask(request, fixture, taskId, '接着做吧');
    expect(accepted.inputId, 'task-say 已受理（root 写还可用）').toBeTruthy();

    const failed = await waitForTurnEnd(
      request,
      fixture,
      taskId,
      (event) => event.seq > baselineSeq && event.cause === 'task-authorization-unavailable',
      '授权不可确认的同轮失败',
      30_000,
    );
    expect(failed.event.data?.reason?.kind).toBe('error');
    expect(failed.event.data?.reason?.error?.code).toBe('TASK_AUTHORIZATION');
    expect(failed.event.data?.reason?.error?.message).toBe(REASON);
    expect(failed.event.data?.reason?.error?.message).not.toContain('/');
    expect((await thinRequests(request, fixture)).length, '失败轮不能发新模型请求').toBe(
      baselineRequests,
    );
    expect(failed.read.task.running).toBe(false);
    expect(failed.read.task.requirement).toBe(before.requirement);
    expect(failed.read.task.tools).toEqual(before.tools);
    expect(failed.read.task.report ?? null).toEqual(before.report ?? null);
    expect(failed.read.task.accepted ?? false).toBe(before.accepted ?? false);
    expect(failed.read.task.attempts).toBe(2);

    const failure = pane.locator('[data-kind="failure"]');
    await expect(failure).toHaveCount(1, { timeout: 20_000 });
    await expect(failure).toContainText('这一轮没做完：' + REASON);
    await expect(failure).not.toContainText('换模型');
    await expect(failure).not.toContainText('重试');
    await expect(failure).not.toContainText('再发一次');
    await expect(failure).not.toContainText('去设置');
    await expect(failure).not.toContainText('tasks.sqlite');
    await expect(failure).not.toContainText('/Users/');
    await expect(
      pane.locator('[data-kind="user-bubble"]').filter({ hasText: '接着做吧' }),
    ).toHaveCount(1);
    await expect(pane.locator('[data-kind="task-attempt"]')).toContainText('第 2 次 Attempt');

    // 同一失败：任务 WS 的帧与完整 task-read 是同一投影，按 task/Attempt/轮次/序号绑定。
    await expect.poll(() => wire.some((event) => event.seq === failed.event.seq), {
      timeout: 10_000,
    }).toBe(true);
    const wsEvent = wire.find((event) => event.seq === failed.event.seq);
    expect(wsEvent, '任务 WS 上有同一失败帧').toEqual(failed.event);
    expect(failed.read.task.id).toBe(taskId);
    expect(failed.read.task.attempts).toBe(2);
    expect(failed.event.data?.turn).toBeGreaterThan(0);

    // 刷新后仍指同一轮、同一条失败。
    await page.reload();
    const reloaded = taskPane(page);
    await expect(reloaded.locator('[data-kind="task-full-title"]')).toHaveText(TITLE, {
      timeout: 20_000,
    });
    await expect(reloaded.locator('[data-kind="failure"]')).toHaveCount(1, { timeout: 20_000 });
    await expect(reloaded.locator('[data-kind="failure"]')).toContainText(REASON);
    await expect(
      reloaded.locator('[data-kind="user-bubble"]').filter({ hasText: '接着做吧' }),
    ).toHaveCount(1);
    const afterReload = await waitForTurnEnd(
      request,
      fixture,
      taskId,
      (event) => event.seq === failed.event.seq,
      '刷新后读回同一失败轮',
    );
    expect(afterReload.event).toEqual(failed.event);

    // 断线接回：服务端事实不变，页面重连后仍显示同一轮失败。
    await fixture.dropProxy?.();
    await page.waitForTimeout(1200);
    await fixture.restoreProxy?.();
    await expect(reloaded.locator('[data-kind="failure"]')).toHaveCount(1, { timeout: 30_000 });
    await expect(reloaded.locator('[data-kind="failure"]')).toContainText(REASON);

    // 读恢复后从输入框重新接续；按当前（显式空名单）授权继续。
    chmodSync(dbFile, 0o644);
    restricted = false;
    const recoveryInput = reloaded.locator('[data-kind="composer-input"]');
    await recoveryInput.fill('接着做吧');
    await recoveryInput.press('Enter');
    const recovered = await waitForTurnEnd(
      request,
      fixture,
      taskId,
      (event) => event.seq > failed.event.seq && event.data?.reason?.kind === 'completed',
      '恢复后的接续完成',
      40_000,
    );
    expect(recovered.read.task.tools).not.toEqual(expect.arrayContaining(WEB_TOOLS));
    expect(recovered.read.task.report?.state).toBe('ready');
    expect(recovered.read.task.report?.summary ?? '').toContain(
      '照你在任务对话里说的补上了',
    );
    expect(recovered.read.task.attempts).toBe(2);
    expect((await thinRequests(request, fixture)).length).toBeGreaterThan(baselineRequests);
    expect(JSON.stringify((await thinRequests(request, fixture)).at(-1))).not.toContain(WEB_SKILL);
    await expect(
      reloaded.locator('[data-kind="user-bubble"]').filter({ hasText: '接着做吧' }),
    ).toHaveCount(2, { timeout: 20_000 });
  } finally {
    if (restricted) chmodSync(dbFile, 0o644);
    await fixture.close();
  }
});

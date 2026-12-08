import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { renameSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';

import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

const TITLE = '查一下新闻归档里重复链接的判重规则和影响范围';
const REASON = '暂时无法确认这项任务的授权';
const EXA_KEY = 'w49-1-exa-test-key';
const WEB_TOOLS = ['web_search_sources', 'web_search', 'web_fetch'];
const WEB_SKILL = 'Inspect search sources, search the web for current information';

type EventMessage = {
  id?: string;
  source?: { kind?: string; rpcId?: string };
  content?: { type?: string; text?: string }[];
};

type ServiceEvent = {
  seq: number;
  type: string;
  data?: {
    turn?: number;
    step?: number;
    message?: EventMessage;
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

type Frame = { type: string; event?: ServiceEvent; protocolVersion?: number };

type TaskWire = {
  events: ServiceEvent[];
  closes: number;
  readies: number;
  lastReadyProtocol?: number;
};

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

type DeliveryLine = { text: string; tone: string; at?: number };
type DeliveryWhat = {
  summary: string;
  at: number;
  attempt: number;
  version: number;
  attention: unknown[];
  changed?: string[] | null;
  changedLine?: string | null;
  leftoverLine?: string | null;
  bash: boolean;
};
type DeliveryRecord = {
  attempt: number;
  version: number;
  word: DeliveryLine;
  what: DeliveryWhat;
  missing: DeliveryLine[];
  where: DeliveryLine;
  accepted: { state: DeliveryLine; revisions?: DeliveryLine[] };
  history: unknown[];
};

/** 全量回放请求（含轮内摘要这类非 task_report 的模型请求），不只数 thin 一路。 */
async function allRequests(
  request: APIRequestContext,
  fixture: KernelFixture,
): Promise<ReplayRequest[]> {
  const response = await request.get(fixture.fakeEndpoint + '/__replay/requests');
  expect(response.ok(), '读回放请求').toBeTruthy();
  const body = (await response.json()) as { requests?: ReplayRequest[] };
  return body.requests ?? [];
}

async function thinRequests(
  request: APIRequestContext,
  fixture: KernelFixture,
): Promise<ReplayRequest[]> {
  return (await allRequests(request, fixture)).filter((item) =>
    (item.tools ?? []).some((tool) => tool.name === 'task_report'),
  );
}

/** 公开 task-delivery：正式交付锚点，不是 task-read.report 的当前 Attempt 进展。 */
async function taskDelivery(
  request: APIRequestContext,
  fixture: KernelFixture,
  taskId: string,
): Promise<DeliveryRecord> {
  const response = await apiPost(request, fixture, { method: 'task-delivery', taskId });
  expect(response.ok(), 'task-delivery 读交付').toBeTruthy();
  const body = (await response.json()) as { delivery?: DeliveryRecord | null };
  expect(body.delivery, '任务有正式交付记录').toBeTruthy();
  return body.delivery!;
}

/**
 * 从正式 task-read 的 user/message 绑定已接纳输入。
 * 公开绑定键：task-say 返回的 inputId → user/message.message.source.rpcId = `task-say:<inputId>`。
 * 不读库、不依赖内部表。旧日志若不写 rpcId，只能退化为「唯一文字 + 序号边界 + 该 task 的 turn」，
 * 那只能证明同一轮里有这段文字、不能证明就是这个 inputId；本用例的实际日志走公开 rpcId 强绑定。
 */
function acceptedUserMessage(
  read: TaskReadBody,
  inputId: string,
  taskId: string,
  expectedText: string,
): ServiceEvent {
  expect(read.task.id, '读回的是同一个任务').toBe(taskId);
  const requestId = 'task-say:' + inputId;
  const matches = read.events.filter(
    (event) =>
      event.type === 'user/message' &&
      event.data?.message?.source?.kind === 'user' &&
      event.data?.message?.source?.rpcId === requestId,
  );
  expect(matches, '已接纳输入在正式 task-read 里恰好一条 user/message').toHaveLength(1);
  const message = matches[0]!;
  expect(
    JSON.stringify(message.data?.message?.content ?? []),
    '消息正文就是这次已接纳的输入',
  ).toContain(expectedText);
  return message;
}

/** 真实模型请求里的工具名：核授权收缩落在请求上，不只核任务记录或 skill 介绍文案。 */
function requestedToolNames(request: ReplayRequest | undefined): string[] {
  return (request?.tools ?? []).map((tool) => tool.name ?? '');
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

function watchTaskWire(page: Page): TaskWire {
  const wire: TaskWire = { events: [], closes: 0, readies: 0 };
  page.on('websocket', (socket) => {
    const url = new URL(socket.url());
    if (url.pathname !== '/ws' || !url.searchParams.has('task')) return;
    socket.on('close', () => {
      wire.closes += 1;
    });
    socket.on('framereceived', ({ payload }) => {
      let frame: Frame;
      try {
        frame = JSON.parse(String(payload)) as Frame;
      } catch {
        return;
      }
      if (frame.type === 'ready') {
        wire.readies += 1;
        wire.lastReadyProtocol = frame.protocolVersion;
        return;
      }
      if (frame.type === 'event' && frame.event) wire.events.push(frame.event);
    });
  });
  return wire;
}

test('正常任务：授权与就绪交集决定实际请求的联网工具', async ({ request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({
    taskResult: 'chat',
    fakeExa: true,
    routeModel: 'replay-uncatalogued-model',
  });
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
    const firstRequest = (await thinRequests(request, fixture)).at(-1);
    expect(JSON.stringify(firstRequest)).toContain(WEB_SKILL);
    for (const tool of WEB_TOOLS) {
      expect(done.read.task.tools, '正常任务的任务工具表含 ' + tool).toContain(tool);
      expect(requestedToolNames(firstRequest), '正常任务的真实请求含 ' + tool).toContain(tool);
    }
  } finally {
    await fixture.close();
  }
});

test('合法未指定：旧任务记录没有授权字段时保留基础工具', async ({ request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({
    taskResult: 'resume',
    fakeExa: true,
    routeModel: 'replay-uncatalogued-model',
  });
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
    const emptyRequest = (await thinRequests(request, fixture)).at(-1);
    expect(JSON.stringify(emptyRequest)).not.toContain(WEB_SKILL);
    for (const tool of WEB_TOOLS) {
      expect(first.read.task.tools, '显式空名单的任务工具表不含 ' + tool).not.toContain(tool);
      expect(requestedToolNames(emptyRequest), '显式空名单的真实请求不含 ' + tool).not.toContain(
        tool,
      );
    }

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
    const resumedRequests = await thinRequests(request, fixture);
    expect(resumedRequests.length).toBeGreaterThan(baselineRequests);
    const resumedRequest = resumedRequests.at(-1);
    expect(JSON.stringify(resumedRequest)).toContain(WEB_SKILL);
    for (const tool of WEB_TOOLS) {
      expect(second.read.task.tools, '合法未指定的任务工具表含 ' + tool).toContain(tool);
      expect(
        requestedToolNames(resumedRequest),
        '合法未指定的真实请求含 ' + tool,
      ).toContain(tool);
    }
  } finally {
    await fixture.close();
  }
});

test('授权不可确认：页端原因稳定、无新模型请求；恢复后从输入框接续', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({
    taskResult: 'resume',
    fakeExa: true,
    proxy: true,
    routeModel: 'replay-uncatalogued-model',
    taskDbSymlink: true,
  });
  const dbFile = path.join(fixture.dataDir, 'tasks.sqlite');
  // T058.5：新隔离真服务测试目录。tasks.sqlite 是指向 store/tasks.sqlite 的 symlink；
  // 受控期只重命名目标目录，root store 已有 fd（WAL 模式）仍可用，每步新 open 才失败。
  const storeDir = path.join(fixture.dataDir, 'store');
  const offlineDir = path.join(fixture.dataDir, 'store.offline');
  let restricted = false;
  const restrict = () => {
    if (restricted) return;
    renameSync(storeDir, offlineDir);
    restricted = true;
  };
  const restore = () => {
    if (!restricted) return;
    renameSync(offlineDir, storeDir);
    restricted = false;
  };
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
    const emptyRequest = (await thinRequests(request, fixture)).at(-1);
    expect(JSON.stringify(emptyRequest)).not.toContain(WEB_SKILL);
    for (const tool of WEB_TOOLS) {
      expect(first.read.task.tools, '显式空名单的任务工具表不含 ' + tool).not.toContain(tool);
      expect(requestedToolNames(emptyRequest), '显式空名单的真实请求不含 ' + tool).not.toContain(
        tool,
      );
    }

    const wire = watchTaskWire(page);
    const pane = await openTaskChat(page, fixture, taskId);
    await expect(pane.locator('[data-kind="failure"]')).toHaveCount(0);

    // 先做无业务对照：同一隔离目录里新连接在受控期打不开、既有 root 存储可读、恢复无损。
    const storageBefore = await readTask(request, fixture, taskId);
    restrict();
    try {
      expect(
        () => {
          const probe = new DatabaseSync(dbFile);
          probe.prepare('select 1').get();
          probe.close();
        },
        '受控期新连接打不开 tasks.sqlite',
      ).toThrow();
      const storageDuring = await readTask(request, fixture, taskId);
      expect(storageDuring.task.id).toBe(storageBefore.task.id);
      expect(storageDuring.task.requirement).toEqual(storageBefore.task.requirement);
    } finally {
      restore();
    }
    const storageAfter = await readTask(request, fixture, taskId);
    expect(storageAfter.task.id).toBe(storageBefore.task.id);
    expect(storageAfter.task.requirement).toEqual(storageBefore.task.requirement);

    const before = first.read.task;
    const beforeDelivery = await taskDelivery(request, fixture, taskId);
    const baselineSeq = first.read.lastSeq;
    const baselineRequests = (await thinRequests(request, fixture)).length;
    const baselineAll = (await allRequests(request, fixture)).length;
    restrict();
    // 同一存储前提：symlink 目标目录不可用，新连接打不开；root store 的 fd 仍可用。
    expect(
      () => {
        const probe = new DatabaseSync(dbFile);
        probe.prepare('select 1').get();
        probe.close();
      },
      '受控期新连接打不开 tasks.sqlite',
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
    expect((await allRequests(request, fixture)).length, '失败轮不能发新依赖请求（全量）').toBe(
      baselineAll,
    );
    expect(failed.read.task.running).toBe(false);
    expect(failed.read.task.requirement).toBe(before.requirement);
    expect(failed.read.task.tools).toEqual(before.tools);
    // 已接纳输入的归属：正式 task-read 里按公开 rpcId 绑定 inputId，轮次等于授权失败轮。
    const boundInput = acceptedUserMessage(failed.read, accepted.inputId, taskId, '接着做吧');
    expect(boundInput.data?.turn, '已接纳输入归属授权失败的那一轮').toBe(
      failed.event.data?.turn,
    );
    expect(boundInput.seq, '已接纳输入在失败轮之前落日志').toBeGreaterThan(baselineSeq);
    expect(boundInput.seq).toBeLessThan(failed.event.seq);
    // 公开 task-delivery 的完整前后比较（含 missing）：失败轮的 Executor/Waiting 报告按既有
    // 合同不进 delivery.missing；不拿 Waiting 文案冒充交付，也不要求 missing 含授权错误。
    const afterDelivery = await taskDelivery(request, fixture, taskId);
    expect(afterDelivery, '失败轮不改变任何既有交付事实').toEqual(beforeDelivery);
    expect(afterDelivery.missing, '含 missing 对照').toEqual(beforeDelivery.missing);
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
    // 账本进展不能把上一段的旧回复冒充本次 Waiting 的成功。
    await pane.locator('[data-kind="task-ledger-toggle"]').click();
    await expect(pane.locator('[data-kind="ledger-progress"]')).not.toContainText('已经上报');
    await expect(pane.locator('[data-kind="ledger-progress"]')).toContainText(REASON);
    expect(failed.read.task.report?.summary ?? '', '当前 Attempt 进展要如实').not.toContain(
      '已经上报',
    );
    expect(failed.read.task.report?.summary ?? '').toContain(REASON);

    // 同一失败：任务 WS 的帧与完整 task-read 是同一投影，按 task/Attempt/轮次/序号绑定。
    await expect.poll(() => wire.events.some((event) => event.seq === failed.event.seq), {
      timeout: 10_000,
    }).toBe(true);
    const wsEvent = wire.events.find((event) => event.seq === failed.event.seq);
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
    const reloadedInput = acceptedUserMessage(
      afterReload.read,
      accepted.inputId,
      taskId,
      '接着做吧',
    );
    expect(reloadedInput, '刷新后仍是同一条已接纳输入事件').toEqual(boundInput);
    expect(reloadedInput.data?.turn, '刷新后归属仍是同一个失败轮').toBe(
      failed.event.data?.turn,
    );

    // 断线接回：服务端事实不变，页面重连后仍显示同一轮失败。
    // 用任务 WS 的真实断开与新连接的 ready 帧作信号，不用固定等待。
    const closesBefore = wire.closes;
    await fixture.dropProxy?.();
    await expect.poll(() => wire.closes, { timeout: 15_000 }).toBeGreaterThan(closesBefore);
    const readiesAfterDrop = wire.readies;
    await fixture.restoreProxy?.();
    await expect
      .poll(() => wire.readies, { timeout: 30_000 })
      .toBeGreaterThan(readiesAfterDrop);
    expect(typeof wire.lastReadyProtocol, '重连后收到 ready 帧').toBe('number');
    await expect(reloaded.locator('[data-kind="failure"]')).toHaveCount(1, { timeout: 30_000 });
    await expect(reloaded.locator('[data-kind="failure"]')).toContainText(REASON);
    const afterReconnect = await waitForTurnEnd(
      request,
      fixture,
      taskId,
      (event) => event.seq === failed.event.seq,
      '断线接回后读回同一失败轮',
    );
    expect(afterReconnect.event).toEqual(failed.event);
    const reconnectedInput = acceptedUserMessage(
      afterReconnect.read,
      accepted.inputId,
      taskId,
      '接着做吧',
    );
    expect(reconnectedInput, '真重连后仍是同一条已接纳输入事件').toEqual(boundInput);
    expect(reconnectedInput.data?.turn, '真重连后归属仍是同一个失败轮').toBe(
      failed.event.data?.turn,
    );

    // 读恢复后从输入框重新接续；按当前（显式空名单）授权继续。
    restore();
    // 恢复动作之后、发送恢复输入之前复读：既有交付事实完整不变。
    const beforeRecoveryDelivery = await taskDelivery(request, fixture, taskId);
    expect(beforeRecoveryDelivery, '恢复发送前交付事实仍完整不变').toEqual(beforeDelivery);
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
    const recoveredRequests = await thinRequests(request, fixture);
    expect(recoveredRequests.length).toBeGreaterThan(baselineRequests);
    const recoveredRequest = recoveredRequests.at(-1);
    expect(JSON.stringify(recoveredRequest)).not.toContain(WEB_SKILL);
    for (const tool of WEB_TOOLS) {
      expect(
        recovered.read.task.tools,
        '恢复后仍按显式空名单，任务工具表不含 ' + tool,
      ).not.toContain(tool);
      expect(
        requestedToolNames(recoveredRequest),
        '恢复后仍按显式空名单，真实请求不含 ' + tool,
      ).not.toContain(tool);
    }
    await expect(
      reloaded.locator('[data-kind="user-bubble"]').filter({ hasText: '接着做吧' }),
    ).toHaveCount(2, { timeout: 20_000 });
  } finally {
    if (restricted) restore();
    await fixture.close();
  }
});

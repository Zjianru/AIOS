import { test, expect, type APIRequestContext, type Page, type Request } from '@playwright/test';
import { DatabaseSync } from 'node:sqlite';
import path from 'node:path';

import { apiPost, processStartProtocolVersion, startKernelFixture, type KernelFixture } from './service-fixture';
import type { WorkResponse } from '../src/data/generated/WorkResponse';
import { plainText } from '../src/lib/plain';
import { observeRootWire } from './support/root-wire';
import { observeWorkRootWire } from './support/root-wire';

const TITLE = '查一下新闻归档里重复链接的判重规则和影响范围';
const TASK_SEND = '帮我查一下新闻归档里的判重规则';

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

function localDeadline(at: number): string {
  const date = new Date(at);
  const pad = (value: number) => String(value).padStart(2, '0');
  return (
    date.getFullYear() +
    '-' +
    pad(date.getMonth() + 1) +
    '-' +
    pad(date.getDate()) +
    ' ' +
    pad(date.getHours()) +
    ':' +
    pad(date.getMinutes())
  );
}

function storedTask(dataDir: string, taskId: string): Record<string, any> {
  const db = new DatabaseSync(path.join(dataDir, 'tasks.sqlite'), { readOnly: true });
  try {
    db.exec('PRAGMA busy_timeout = 5000');
    const row = db.prepare('SELECT value FROM task WHERE id = ?').get(taskId) as
      | { value: string }
      | undefined;
    expect(row, '任务记录还在').toBeTruthy();
    return JSON.parse(row!.value) as Record<string, any>;
  } finally {
    db.close();
  }
}

/** 夹具里的任务 id（按标题找；只读隔离数据目录，不猜 id）。 */
function taskIdByTitle(dataDir: string, title: string): string {
  const db = new DatabaseSync(path.join(dataDir, 'tasks.sqlite'), { readOnly: true });
  try {
    db.exec('PRAGMA busy_timeout = 5000');
    const rows = db.prepare('SELECT value FROM task ORDER BY rowid').all() as {
      value: string;
    }[];
    for (const row of rows) {
      const task = JSON.parse(row.value) as { id: string; title: string };
      if (task.title === title) return task.id;
    }
  } finally {
    db.close();
  }
  throw new Error('夹具里找不到任务：' + title);
}

function pausedControl(body: WorkResponse, rootId: string) {
  return body.controls?.find((control) => control.rootTaskId === rootId && control.state === 'paused');
}

async function createProject(
  request: APIRequestContext,
  fixture: KernelFixture,
  name: string,
): Promise<string> {
  const created = await apiPost(request, fixture, {
    method: 'project_create',
    name,
    goal: 'W49 同根项目对照',
  });
  expect(created.ok(), '正式建项目').toBeTruthy();
  return ((await created.json()) as { project: { id: string } }).project.id;
}

function pausedWait(body: WorkResponse, rootId: string) {
  return body.wait.find((item) => item.taskId === rootId && item.kind === 'paused');
}

function pausedRow(page: Page, rootId: string) {
  return page.locator(
    '[data-kind="wait-item"][data-wait-kind="paused"][data-task-id="' + rootId + '"]',
  ).first();
}

function workReadOf(response: {
  request(): { method(): string; postDataJSON(): unknown };
  url(): string;
}): boolean {
  if (response.request().method() !== 'POST') return false;
  if (new URL(response.url()).pathname !== '/api') return false;
  try {
    return (response.request().postDataJSON() as { method?: string })?.method === 'work';
  } catch {
    return false;
  }
}

/** 旁听页面自己发出的正式 Work 读回包（不是页面 DOM、不是另发读）。 */
function watchWorkReads(page: Page) {
  const reads: { at: number; body: WorkResponse }[] = [];
  const failures: { at: number; error: string }[] = [];
  const readListeners = new Set<() => void>();
  const failureListeners = new Set<() => void>();

  page.on('response', (response) => {
    if (!workReadOf(response)) return;
    void response
      .json()
      .then((body) => {
        reads.push({ at: Date.now(), body: body as WorkResponse });
        for (const listener of readListeners) listener();
      })
      .catch(() => undefined);
  });
  page.on('requestfailed', (request) => {
    if (request.method() !== 'POST') return;
    if (new URL(request.url()).pathname !== '/api') return;
    let post: unknown;
    try {
      post = request.postDataJSON();
    } catch {
      return;
    }
    if ((post as { method?: string })?.method !== 'work') return;
    failures.push({ at: Date.now(), error: request.failure()?.errorText ?? '请求失败' });
    for (const listener of failureListeners) listener();
  });

  function waitFor<T>(
    list: T[],
    listeners: Set<() => void>,
    after: number,
    match: (item: T) => boolean,
    label: string,
    timeout: number,
  ): Promise<T> {
    const found = list.slice(after).find(match);
    if (found) return Promise.resolve(found);
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        listeners.delete(onChange);
        reject(new Error('等不到页面的正式 Work 读：' + label));
      }, timeout);
      function onChange() {
        const next = list.slice(after).find(match);
        if (!next) return;
        clearTimeout(timer);
        listeners.delete(onChange);
        resolve(next);
      }
      listeners.add(onChange);
    });
  }

  return {
    get reads() {
      return reads;
    },
    get failures() {
      return failures;
    },
    waitForRead(after: number, match: (read: { at: number; body: WorkResponse }) => boolean, label: string, timeout = 20_000) {
      return waitFor(reads, readListeners, after, match, label, timeout);
    },
    waitForFailure(after: number, label: string, timeout = 20_000) {
      return waitFor(failures, failureListeners, after, () => true, label, timeout);
    },
  };
}

async function readWork(request: APIRequestContext, fixture: KernelFixture): Promise<WorkResponse> {
  const response = await apiPost(request, fixture, { method: 'work' });
  expect(response.ok(), '正式 Work 读').toBeTruthy();
  return (await response.json()) as WorkResponse;
}

async function dispatchTask(
  page: Page,
  request: APIRequestContext,
  fixture: KernelFixture,
): Promise<string> {
  const root = observeRootWire(page);
  await page.goto(urlOf(fixture, '#kind'));
  const { sessionId } = await root.waitForReady();
  const cursor = root.cursor();
  const sent = await apiPost(request, fixture, {
    method: 'send',
    requestId: 'w49-2-kind-' + String(Date.now()) + '-' + String(Math.random()).slice(2),
    content: TASK_SEND,
    delivery: 'follow-up',
  });
  expect(sent.ok(), 'Kind 受理派活').toBeTruthy();
  const receipt = await root.waitForEvent(
    sessionId,
    cursor,
    (event) =>
      event.type === 'tool/result' &&
      /已派出任务 ([0-9a-f]+)。/.test(JSON.stringify(event.data)),
    'task_accept 派出回执',
    60_000,
  );
  const match = /已派出任务 ([0-9a-f]+)。/.exec(JSON.stringify(receipt.data));
  expect(match, 'task_accept 回执带任务 id').toBeTruthy();
  return match![1];
}

test('W49.2.2：页面从同一 Work 根读到已暂停，刷新/断线不冒充当前，去看只导航', async ({
  page,
  request,
}) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ taskResult: 'chat', proxy: true });
  const readyProtocolVersion = await processStartProtocolVersion(fixture);
  const workWire = observeWorkRootWire(page);
  const workReads = watchWorkReads(page);
  const changingCalls = new Set([
    'send',
    'task-say',
    'card-act',
    'action-act',
    'exec-lines-update',
    'settings-update',
    'task-stop',
    'task-interrupt',
    'answer',
    'cancel',
    'compact',
    'rewind-apply',
  ]);
  const changing: string[] = [];
  page.on('request', (request) => {
    if (request.method() !== 'POST') return;
    if (new URL(request.url()).pathname !== '/api') return;
    let post: unknown;
    try {
      post = request.postDataJSON();
    } catch {
      return;
    }
    const { method, ...fields } = (post ?? {}) as { method?: string } & Record<string, unknown>;
    if (!method || !changingCalls.has(method)) return;
    // settings-update 的空请求只是读当前设置；带字段才是写。
    if (method === 'settings-update' && Object.values(fields).every((value) => value === undefined)) {
      return;
    }
    changing.push(method);
  });

  try {
    // 夹具设置：正式全局暂停挡住 Launch，让根在到线前从未建立 Attempt（同 F1 的 never-started 形状）。
    const paused = await apiPost(request, fixture, { method: 'settings-update', paused: true });
    expect(paused.ok(), '正式设置全局暂停').toBeTruthy();

    const rootId = await dispatchTask(page, request, fixture);
    expect(storedTask(fixture.dataDir, rootId).runs ?? [], '派出后尚未开始执行').toHaveLength(0);

    // 页面既有导航进 Work；共享 Work 根必须是 lastSeq=MAX_SAFE_INTEGER 的真连接，ready 版本与 process-start 正本一致。
    await page.locator('[data-nav="work"]').click();
    await expect(page.locator('[data-scene-page="work"]')).toBeVisible({ timeout: 20_000 });
    const protocol = await workWire.waitForReady(0, 'Work 根 ready');
    expect(protocol, 'Work 根 ready 版本与 process-start 正本一致').toBe(readyProtocolVersion);
    expect(workWire.urls.length, '观察到了共享 Work 根连接').toBeGreaterThan(0);
    for (const url of workWire.urls) {
      const parsed = new URL(url);
      expect(parsed.searchParams.get('lastSeq'), 'Work 根用 MAX_SAFE_INTEGER 重读').toBe(
        String(Number.MAX_SAFE_INTEGER),
      );
      expect(parsed.searchParams.has('task'), '不是任务 WS').toBe(false);
      expect(parsed.searchParams.has('monitor'), '不是监控 WS').toBe(false);
    }
    const initialRead = await workReads.waitForRead(
      0,
      (read) => read.body.tasks.some((task) => task.id === rootId),
      '页面首屏 Work 读含该根',
    );
    expect(
      initialRead.body.controls?.some((control) => control.rootTaskId === rootId) ?? false,
      '到线前没有控制摘要',
    ).toBe(false);

    // 正式改线与现算：同根 task-changed 后页面自己重读；页面回包必须是 paused + 同一请求。
    const frameCursor = workWire.cursor();
    const readsBeforePause = workReads.reads.length;
    const line = await apiPost(request, fixture, {
      method: 'action-act',
      action: 'task_red_lines',
      details: {
        task_id: rootId,
        deadline_local: localDeadline(Date.now() - 60_000),
      },
    });
    expect(line.ok(), '正式改硬期限').toBeTruthy();
    const updated = await apiPost(request, fixture, { method: 'exec-lines-update' });
    expect(updated.ok(), '正式触发红线现算').toBeTruthy();

    await workWire.waitForTaskChanged(rootId, frameCursor, '同根 task-changed');
    const pausedRead = await workReads.waitForRead(
      readsBeforePause,
      (read) => Boolean(pausedControl(read.body, rootId)),
      '页面重读同一暂停请求',
    );
    const control = pausedControl(pausedRead.body, rootId)!;
    const wait = pausedWait(pausedRead.body, rootId)!;
    expect(control.requestId, '控制摘要带请求身份').toBeTruthy();
    expect(control.cause, '过线原因').toBe('deadline');
    expect(control.state, '控制状态').toBe('paused');
    expect(wait.need, '已暂停等待项').toContain('已暂停');
    expect(wait.at, '等待项与摘要同一触发时刻').toBe(control.at);

    await expect(pausedRow(page, rootId)).toBeVisible({ timeout: 20_000 });
    const row = pausedRow(page, rootId);
    await expect(row.locator('[data-kind="wait-word"]')).toHaveText('已暂停');
    await expect(row.locator('[data-kind="wait-body"]')).toContainText('到了硬期限');
    await expect(row).toHaveAttribute('data-control-state', 'paused');
    await expect(row).toHaveAttribute('data-control-request', control.requestId!);
    await expect(row).toHaveAttribute('data-control-cause', 'deadline');

    // 不靠全局暂停：开闸后再用同一正式入口现算一遍，原请求和从未起跑都还在。
    const unpaused = await apiPost(request, fixture, { method: 'settings-update', paused: false });
    expect(unpaused.ok(), '正式解除全局暂停').toBeTruthy();
    const recheck = await apiPost(request, fixture, { method: 'exec-lines-update' });
    expect(recheck.ok(), '开闸后正式现算').toBeTruthy();
    const apiWork = await readWork(request, fixture);
    const apiControl = pausedControl(apiWork, rootId)!;
    expect(apiControl.requestId).toBe(control.requestId);
    expect(apiControl.cause).toBe('deadline');
    expect(apiControl.state).toBe('paused');
    expect(pausedWait(apiWork, rootId), '正式读回同一等待项').toBeTruthy();
    const afterUnpause = storedTask(fixture.dataDir, rootId);
    expect(afterUnpause.runs ?? [], '开闸后仍没有起跑').toHaveLength(0);
    expect(afterUnpause.red_line.paused.requestId, '持久请求身份不变').toBe(control.requestId);
    expect(afterUnpause.red_line.paused.result.outcome, '持久结论是已暂停').toBe('paused');

    // 「现在」和工作页读同一 store/同一次请求。
    await page.locator('[data-nav="now"]').click();
    await expect(page.locator('[data-scene-page="now"]')).toBeVisible({ timeout: 20_000 });
    const nowRow = pausedRow(page, rootId);
    await expect(nowRow).toBeVisible({ timeout: 20_000 });
    await expect(nowRow.locator('[data-kind="wait-word"]')).toHaveText('已暂停');
    await expect(nowRow).toHaveAttribute('data-control-state', 'paused');
    await expect(nowRow).toHaveAttribute('data-control-request', control.requestId!);
    await expect(nowRow).toHaveAttribute('data-control-cause', 'deadline');

    // 刷新：仍是同一请求、同一状态。
    const readsBeforeReload = workReads.reads.length;
    await page.reload();
    const reloadedRead = await workReads.waitForRead(
      readsBeforeReload,
      (read) => Boolean(pausedControl(read.body, rootId)),
      '刷新后的正式 Work 读',
    );
    expect(pausedControl(reloadedRead.body, rootId)!.requestId).toBe(control.requestId);
    await expect(pausedRow(page, rootId)).toBeVisible({ timeout: 20_000 });
    await expect(pausedRow(page, rootId)).toHaveAttribute(
      'data-control-request',
      control.requestId!,
    );

    // 断线：共享 Work 根真断开；离线进入工作页触发一次失败的正式 Work 读。
    await page.locator('[data-nav="kind"]').click();
    const closesBefore = workWire.closes;
    const readiesBefore = workWire.readies;
    const failuresBefore = workReads.failures.length;
    const readsBeforeRestore = workReads.reads.length;
    await fixture.dropProxy?.();
    await workWire.waitForClose(closesBefore, 'Work 根断开');
    await page.locator('[data-nav="work"]').click();
    await expect(page.locator('[data-scene-page="work"]')).toBeVisible({ timeout: 20_000 });
    await workReads.waitForFailure(failuresBefore, '断线时的正式 Work 读失败');
    const feedback = page.locator('[data-kind="work-read-feedback"]').first();
    await expect(feedback).toBeVisible({ timeout: 20_000 });
    await expect(feedback).toContainText('上次已知');
    await expect(feedback).toContainText('不代表当前');
    // 缓存里的暂停行还在，但页面明确标了上次已知，不冒充当前。
    await expect(pausedRow(page, rootId)).toBeVisible();
    await expect(pausedRow(page, rootId)).toHaveAttribute(
      'data-control-request',
      control.requestId!,
    );

    // 恢复：实际 Work 根重新 ready（版本同上），随后页面自己发正式 Work 读，读回同一请求。
    await fixture.restoreProxy?.();
    const reconnected = await workWire.waitForReady(readiesBefore, 'Work 根重连 ready');
    expect(reconnected, '重连 ready 版本与 process-start 正本一致').toBe(readyProtocolVersion);
    const reconnectedRead = await workReads.waitForRead(
      readsBeforeRestore,
      (read) => Boolean(pausedControl(read.body, rootId)),
      '重连后页面正式 Work 读',
    );
    expect(pausedControl(reconnectedRead.body, rootId)!.requestId).toBe(control.requestId);
    expect(pausedControl(reconnectedRead.body, rootId)!.cause).toBe('deadline');
    expect(pausedControl(reconnectedRead.body, rootId)!.state).toBe('paused');
    await expect(page.locator('[data-kind="work-read-feedback"]')).toHaveCount(0, {
      timeout: 20_000,
    });
    await expect(pausedRow(page, rootId)).toHaveAttribute(
      'data-control-request',
      control.requestId!,
    );

    // 去看：只导航到原总任务并正式读取；不提交写命令、不启动新执行。
    const changingBeforeOpen = changing.length;
    await pausedRow(page, rootId).locator('[data-action="wait-open"]').click();
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({ timeout: 20_000 });
    await expect(page.locator('[data-kind="task-full-title"]')).toHaveText(TITLE, {
      timeout: 20_000,
    });
    expect(new URL(page.url()).hash).toBe('#taskchat:' + rootId);
    expect(changing.slice(changingBeforeOpen), '「去看」之后没有写命令').toEqual([]);
    const afterOpen = storedTask(fixture.dataDir, rootId);
    expect(afterOpen.parent ?? null, '打开的是总任务本身').toBeNull();
    expect(afterOpen.runs ?? [], '「去看」没有启动新执行').toHaveLength(0);
    expect(afterOpen.red_line.paused.requestId, '「去看」不改暂停请求').toBe(control.requestId);
    expect(afterOpen.red_line.paused.result.outcome, '「去看」不改暂停结论').toBe('paused');
  } finally {
    await fixture.close();
  }
});
test('W49.2.2：收束未确认的「控制结果待确认」与已暂停共用同一等待行', async ({
  page,
  request,
}) => {
  test.setTimeout(120_000);
  // 现有两层图夹具里有未结束的原 Attempt / 已结束但不等于正式收束的资源：真到线后按原 owner
  // 只能读作未确认。这里不造后端结果，只核页面与正式 Work/任务库同一请求。
  const fixture = await startKernelFixture({ t105TwoLayer: 4 });
  try {
    const root = storedTask(
      fixture.dataDir,
      taskIdByTitle(fixture.dataDir, '两层图：先把范围拆开'),
    );
    const line = await apiPost(request, fixture, {
      method: 'action-act',
      action: 'task_red_lines',
      details: {
        task_id: root.id,
        deadline_local: localDeadline(Date.now() - 60_000),
      },
    });
    expect(line.ok(), '正式改硬期限').toBeTruthy();
    const updated = await apiPost(request, fixture, { method: 'exec-lines-update' });
    expect(updated.ok(), '正式触发红线现算').toBeTruthy();

    const apiWork = await readWork(request, fixture);
    const control = apiWork.controls?.find(
      (candidate) => candidate.rootTaskId === root.id,
    );
    expect(control, '正式 Work 有原根控制摘要').toBeTruthy();
    expect(control!.cause).toBe('deadline');
    expect(control!.state).toBe('failedToSettle');
    expect(control!.requestId, '控制摘要带请求身份').toBeTruthy();
    const wait = apiWork.wait.find(
      (item) => item.taskId === root.id && item.kind === 'control',
    );
    expect(wait, '收束未确认读作控制结果待确认').toBeTruthy();
    expect(wait!.need).toBe('控制结果待确认');

    const workReads = watchWorkReads(page);
    await page.goto(urlOf(fixture, '#work'));
    const row = page
      .locator(
        '[data-kind="wait-item"][data-wait-kind="control"][data-task-id="' + root.id + '"]',
      )
      .first();
    await expect(row).toBeVisible({ timeout: 20_000 });
    // 正文对页面自己这次正式 Work 读里的同一等待项：原因不写死 executor 的兜底句子。
    const pageRead = await workReads.waitForRead(
      0,
      (read) =>
        read.body.wait.some((item) => item.taskId === root.id && item.kind === 'control'),
      '页面自己的正式 Work 读',
    );
    const pageWait = pageRead.body.wait.find(
      (item) => item.taskId === root.id && item.kind === 'control',
    )!;
    expect(
      pageRead.body.controls?.find((candidate) => candidate.rootTaskId === root.id)?.requestId,
      '页面读回同一请求',
    ).toBe(control!.requestId);
    await expect(row.locator('[data-kind="wait-word"]')).toHaveText('控制结果待确认');
    await expect(row.locator('[data-kind="wait-need"]')).toHaveText(pageWait.need);
    await expect(row.locator('[data-kind="wait-body"]')).toHaveText(plainText(pageWait.body));
    await expect(row).toHaveAttribute('data-control-state', 'failedToSettle');
    await expect(row).toHaveAttribute('data-control-request', control!.requestId!);
    await expect(row).toHaveAttribute('data-control-cause', 'deadline');
    await expect(row).not.toContainText('已暂停');
    await expect(row).not.toContainText('程序把它停了');

    const stored = storedTask(fixture.dataDir, root.id);
    expect(stored.red_line.paused.requestId, '页面与持久请求同一身份').toBe(
      control!.requestId,
    );
    expect(stored.red_line.paused.result.outcome, '持久结论仍是未确认').toBe(
      'failedToSettle',
    );

    // 项目对照：经正式 task_set_project 把总任务图归到甲项目。总任务本身不在任务行里，
    // 页面按项目筛选时，同一正式 wait 只在甲项目可见；乙项目和个人都看不到。
    const projectA = await createProject(request, fixture, '红线甲');
    const projectB = await createProject(request, fixture, '红线乙');
    const assigned = await apiPost(request, fixture, {
      method: 'task_set_project',
      taskId: root.id,
      projectId: projectA,
    });
    expect(assigned.ok(), '正式改归属').toBeTruthy();
    const assignedWork = await readWork(request, fixture);
    expect(
      assignedWork.tasks.some((task) => task.id === root.id),
      '总任务本身不在任务行里',
    ).toBe(false);
    expect(
      assignedWork.tasks.some((task) => task.projectId === projectA),
      '图成员随正式归属进甲项目',
    ).toBe(true);
    expect(
      assignedWork.controls?.find((candidate) => candidate.rootTaskId === root.id)?.requestId,
      '归属不改暂停请求',
    ).toBe(control!.requestId);

    const projectReads = watchWorkReads(page);
    await page.goto(urlOf(fixture, '#work?p=' + encodeURIComponent(projectA)));
    const projectRead = await projectReads.waitForRead(
      0,
      (read) =>
        read.body.wait.some((item) => item.taskId === root.id && item.kind === 'control'),
      '甲项目筛选下的页面正式 Work 读',
    );
    expect(
      projectRead.body.tasks.some((task) => task.id === root.id),
      '页面读里总任务也不是任务行',
    ).toBe(false);
    await expect(row).toBeVisible({ timeout: 20_000 });
    await expect(row.locator('[data-kind="wait-body"]')).toHaveText(
      plainText(
        projectRead.body.wait.find(
          (item) => item.taskId === root.id && item.kind === 'control',
        )!.body,
      ),
    );

    // 乙项目与个人：同一原根不可见；页面已加载完（看板在）仍没有这条等待行。
    for (const other of [encodeURIComponent(projectB), 'personal']) {
      await page.goto(urlOf(fixture, '#work?p=' + other));
      await expect(page.locator('[data-kind="work-board"]')).toBeVisible({ timeout: 20_000 });
      await expect(
        page.locator('[data-kind="wait-item"][data-task-id="' + root.id + '"]'),
      ).toHaveCount(0);
    }
  } finally {
    await fixture.close();
  }
});

/**
 * W49 W1：真首次无缓存读错时，「等你」栏只显示一处读失败。
 *
 * 服务端 Work 读走 `all_tasks()`；在隔离任务库里写一条坏行，会让它按原 owner
 * 反序列化失败并回真实 `task/unavailable`，不是 page.route 伪回包、也不是全站断线。
 * 删掉坏行后，用同一个用户入口重新进入 Work，正式读恢复并显示成功空。
 */
function withTaskDb<T>(dataDir: string, action: (db: DatabaseSync) => T): T {
  const db = new DatabaseSync(path.join(dataDir, 'tasks.sqlite'));
  try {
    db.exec('PRAGMA busy_timeout = 5000');
    return action(db);
  } finally {
    db.close();
  }
}

test('W49 W1：首次无缓存 Work 读失败只显示一处，恢复后回到成功空', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ proxy: true });
  // Kind 的 FocusPane 会同步挂 useWorkPolling，不能证明冷启动；用设置场景做真正的冷入口。
  // 这个请求监听是同步的：只认正式 POST /api + method=work，不靠异步 body 数组的即时零值。
  const workRequests: Request[] = [];
  page.on('request', (request) => {
    if (request.method() !== 'POST') return;
    try {
      if (new URL(request.url()).pathname !== '/api') return;
      if ((request.postDataJSON() as { method?: string }).method !== 'work') return;
    } catch {
      return;
    }
    workRequests.push(request);
  });
  const brokenId = 'w1-work-read-broken';
  try {
    // 从设置场景进：这里不挂 Work store，Work 导航仍 ready，才是真正的首次无缓存入口。
    await page.goto(urlOf(fixture, '#settings:model'));
    await expect(page.locator('[data-scene-page="settings"]')).toBeVisible({ timeout: 20_000 });
    await expect(page.locator('[data-nav="work"]')).toBeVisible({ timeout: 20_000 });
    expect(workRequests, '进 Work 前没有正式 Work 请求').toHaveLength(0);

    // 真实存储故障：服务端 all_tasks() 读到坏行后必然失败。
    const inserted = withTaskDb(fixture.dataDir, (db) =>
      db.prepare('INSERT INTO task (id, value) VALUES (?, ?)').run(brokenId, '{not-json'),
    );
    expect(Number(inserted.changes), '坏行已写进隔离任务库').toBe(1);

    const failedRead = page.waitForResponse(
      (response) => workReadOf(response) && !response.ok(),
      { timeout: 20_000 },
    );
    await page.locator('[data-nav="work"]').click();
    await expect(page).toHaveURL(/#work$/, { timeout: 20_000 });
    await expect(page.locator('[data-pane="waiting"]')).toBeVisible({ timeout: 20_000 });
    const failed = await failedRead;
    expect(failed.status(), '页面自己的正式 Work 读被真实服务错误拒绝').toBe(502);
    const failedBody = (await failed.json()) as { code?: string };
    expect(failedBody.code, '真实服务错误码').toBe('task/unavailable');
    expect(workRequests, '首次点击 Work 只发一条正式 Work 请求').toHaveLength(1);
    expect(failed.request(), '502 对应首次实际 Work 请求').toBe(workRequests[0]);

    // 同一「等你」栏：首次读失败只出现一处；不出现健康空，也没有「上次已知」。
    const waiting = page.locator('[data-pane="waiting"]');
    await expect(waiting.locator('[data-kind="work-read-feedback"]')).toHaveCount(1, {
      timeout: 20_000,
    });
    await expect(waiting).toContainText('读取失败：');
    await expect(waiting).not.toContainText('上次已知');
    await expect(waiting).not.toContainText('正在取');
    await expect(waiting).not.toContainText('没有要你的事');
    await expect(waiting.locator('[data-kind="wait-list"]')).toHaveCount(0);
    // 真实 502 与 WorkFeedback 都已出现后，对整栏只读一次并断言总次数：
    // 不重试、不轮询；正文若额外渲染一处，这里会直接得到 2。
    const failureText = await waiting.innerText();
    expect(
      failureText.split('读取失败：').length - 1,
      '首次读失败在等你栏只显示一处',
    ).toBe(1);

    // 先切回设置页，确认这次场景切换没有发出 Work 请求，再恢复真实存储。
    await page.locator('[data-nav="settings"]').click();
    await expect(page).toHaveURL(/#settings:model$/, { timeout: 20_000 });
    await expect(page.locator('[data-scene-page="settings"]')).toBeVisible({ timeout: 20_000 });
    expect(workRequests, '回到设置后没有新的 Work 请求').toHaveLength(1);

    // 恢复真实存储后，同一用户入口重新进入 Work：页面自己的正式读成功。
    const removed = withTaskDb(fixture.dataDir, (db) =>
      db.prepare('DELETE FROM task WHERE id = ?').run(brokenId),
    );
    expect(Number(removed.changes), '坏行已删除').toBe(1);
    const okRead = page.waitForResponse(
      (response) => workReadOf(response) && response.ok(),
      { timeout: 20_000 },
    );
    await page.locator('[data-nav="work"]').click();
    const ok = await okRead;
    expect(ok.status(), '恢复后页面自己的正式 Work 读成功').toBe(200);
    expect(workRequests, '恢复只发一条新的正式 Work 请求').toHaveLength(2);
    expect(ok.request(), '200 对应恢复导航实际 Work 请求').toBe(workRequests[1]);
    const waitingAfter = page.locator('[data-pane="waiting"]');
    await expect(waitingAfter).toContainText('没有要你的事。', { timeout: 20_000 });
    await expect(waitingAfter).not.toContainText('读取失败');
    await expect(page.locator('[data-kind="work-read-feedback"]')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

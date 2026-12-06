import { test, expect, type Page, type WebSocket } from '@playwright/test';
import { readFile, stat } from 'node:fs/promises';
import { utimesSync } from 'node:fs';
import { DatabaseSync } from 'node:sqlite';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T135.14u：已结束任务的普通同 id 变化不能把关闭的会话日志整份重新读一遍。
 *
 * 14t 的无 live 分支在每条同任务 task-changed 上都重新 task_stream；任务结束后
 * （running_for 没有宿主）这条路径会 open_read_only + parse_log 整份历史。
 * 现在先看任务执行者的正式宿主是否登记：没登记就只转发 changed，不读日志。
 *
 * 浏览器 task-read 计数看不见内核这条分支；这里用会话 JSONL 的 atime 做真读探针：
 * 先把 atime 拨到一天前（mtime 不变），读一次会把 atime 拨到现在；普通变化后不动 =
 * 内核没读。再用另开一条任务 WS（已结束任务必然读一次）做正对照，证明探针能看见读。
 */

const urlOf = (fixture: { baseUrl: string; token: string }, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

async function sendKind(page: Page, text: string) {
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
}

/**
 * 从根 WS 的 task_accept 正式回执里认任务 id。
 *
 * 回执正文带「已派出任务 <id>。」，是服务推给页面的真事件；在结果卡出来以前就
 * 认到 id，才能赶在任务收轮前接上任务 WS，而不是等卡出来后再猜会话写完没有。
 */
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

async function apiJson(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  body: Record<string, unknown>,
) {
  const response = await apiPost(request, fixture, body);
  if (!response.ok()) {
    throw new Error(String(body.method) + ' 失败：' + response.status() + ' ' + (await response.text()));
  }
  return (await response.json()) as Record<string, unknown>;
}

interface TaskHeader {
  attempts: number;
  running: boolean;
  reportedAt?: number | null;
  accepted: boolean;
}

async function taskRead(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  taskId: string,
): Promise<{ task: TaskHeader; events: { type: string }[]; lastSeq: number }> {
  return (await apiJson(request, fixture, { method: 'task-read', taskId })) as unknown as {
    task: TaskHeader;
    events: { type: string }[];
    lastSeq: number;
  };
}

interface RawTask {
  id: string;
  title: string;
  runs?: { attempts?: { conversation?: string | null }[] }[];
  attempts?: { conversation?: string | null }[];
}

function taskRows(fixture: KernelFixture): RawTask[] {
  const db = new DatabaseSync(path.join(fixture.dataDir, 'tasks.sqlite'), { readOnly: true });
  try {
    const rows = db.prepare('SELECT value FROM task ORDER BY rowid').all() as { value: string }[];
    return rows.map((row) => JSON.parse(row.value) as RawTask);
  } finally {
    db.close();
  }
}

/**
 * 等任务会话真的收轮：在页面里接任务 WS，收到这一轮真实的 turn/end 就关掉。
 *
 * task-report 只说报告落了库，执行者还要写完最后一段回答、再写 turn/end；这条
 * 连接收的就是那个正式事件。收到之后不再翻文件，下一次 task-read 就是正式读。
 */
async function waitTaskTurnEnd(page: Page, taskId: string): Promise<number> {
  return page.evaluate(
    ({ taskId }) =>
      new Promise<number>((resolve, reject) => {
        const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
        const socket = new WebSocket(
          scheme +
            '://' +
            location.host +
            '/ws?task=' +
            encodeURIComponent(taskId) +
            '&lastSeq=0',
        );
        let settled = false;
        const timer = window.setTimeout(() => {
          settled = true;
          socket.close();
          reject(new Error('等不到任务会话收轮（turn/end）：' + taskId));
        }, 30_000);
        const finish = (seq: number) => {
          if (settled) return;
          settled = true;
          window.clearTimeout(timer);
          socket.close();
          resolve(seq);
        };
        socket.addEventListener('message', (event) => {
          try {
            const frame = JSON.parse(String(event.data)) as {
              type?: string;
              event?: { type?: string; seq?: number };
            };
            if (frame.type === 'event' && frame.event?.type === 'turn/end') {
              finish(typeof frame.event.seq === 'number' ? frame.event.seq : 0);
            }
          } catch {
            // 非 JSON 帧不参与这次等待。
          }
        });
        socket.addEventListener('error', () => {
          if (settled) return;
          settled = true;
          window.clearTimeout(timer);
          reject(new Error('任务 WS 打不开：' + socket.url));
        });
        socket.addEventListener('close', (event) => {
          if (settled) return;
          settled = true;
          window.clearTimeout(timer);
          reject(new Error('任务 WS 提前关了：' + String(event.code) + ' ' + event.reason));
        });
      }),
    { taskId },
  );
}

/**
 * 等任务真的交完报告并收轮。
 *
 * 结果卡由 task-report 正式回执派生（真通知）；卡到 ready 时报告已落库。收轮接
 * 任务 WS 上的真 turn/end，随后只做一次正式 task-read：正式读的末事件和末序号
 * 必须就是刚才那个收轮事件。不按固定间隔翻会话文件。
 */
async function waitForFinishedTask(
  page: Page,
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  taskIdReady: Promise<string>,
): Promise<{ taskId: string; lastSeq: number; sessionFile: string }> {
  const taskId = await taskIdReady;
  const turnEnd = waitTaskTurnEnd(page, taskId);
  const card = page.locator('[data-kind="task-result"]').last();
  await expect(card).toBeVisible({ timeout: 60_000 });
  await expect(card.locator('[data-kind="task-title"]')).toContainText('查一下新闻归档');
  await expect(card).toHaveAttribute('data-state', 'ready', { timeout: 60_000 });
  const sessionFile = sessionFileOf(fixture, taskId);
  const turnEndSeq = await turnEnd;
  const read = await taskRead(request, fixture, taskId);
  expect(read.task.reportedAt, '正式报告已落库').not.toBeNull();
  expect(read.task.running, '收轮后任务不在跑').toBe(false);
  expect(read.events.at(-1)?.type, '正式读读到会话收轮').toBe('turn/end');
  expect(read.lastSeq, '正式读与收轮事件同一末端').toBe(turnEndSeq);
  return { taskId, lastSeq: read.lastSeq, sessionFile };
}

function sessionFileOf(fixture: KernelFixture, taskId: string): string {
  const row = taskRows(fixture).find((task) => task.id === taskId);
  const attempts = row?.runs?.flatMap((run) => run.attempts ?? []) ?? row?.attempts ?? [];
  const conversation = attempts.find((attempt) => attempt.conversation)?.conversation;
  if (!conversation) throw new Error('任务还没有会话：' + taskId);
  return path.join(fixture.dataDir, 'sessions', conversation + '.jsonl');
}

/** 把 atime 拨到一天前（mtime 不动）；下一次真正读文件才会把它拨到现在。 */
async function rewindAtime(file: string): Promise<number> {
  const before = await stat(file);
  utimesSync(file, new Date(before.mtimeMs - 86_400_000), new Date(before.mtimeMs));
  return (await stat(file)).atimeMs;
}

/** 显式用 /connect 的 set-cookie 给页面上下文装信任 cookie（不依赖 Kind 页换令牌的时点）。 */
async function ensurePageCookie(
  page: Page,
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
): Promise<void> {
  const response = await request.get(
    fixture.baseUrl + '/connect?token=' + encodeURIComponent(fixture.token),
    { maxRedirects: 0 },
  );
  const header = response.headers()['set-cookie'];
  if (!header) throw new Error('connect 没有 set-cookie');
  const pair = header.split(';', 1)[0];
  const at = pair.indexOf('=');
  await page.context().addCookies([
    {
      name: pair.slice(0, at),
      value: pair.slice(at + 1),
      domain: '127.0.0.1',
      path: '/',
    },
  ]);
}

/**
 * 切到一个空白的同源页再开任务 WS：不跑应用（没有页头投影/任务卡状态同步来读会话日志），
 * 也不吃 /canvas-frame.html 的 CSP（那里 connect-src 只放字体地址，WebSocket 会被拦）。
 */
async function openBlankPage(page: Page, fixture: KernelFixture): Promise<void> {
  // 静态资源由服务直接返回（没有页面 CSP），只借它的同源 origin 开 WS；不跑应用。
  const index = await readFile(
    fileURLToPath(new URL('../dist/index.html', import.meta.url)),
    'utf8',
  );
  const asset = /src="([^"]+\.js)"/.exec(index)?.[1] ?? '/assets/index.js';
  await page.goto(fixture.baseUrl + asset);
}

/** 在空白页里开一条任务 WS（同源 cookie 已在 Kind 页/connect 拿到）；只记录帧类型。 */
async function openTaskSocket(page: Page, taskId: string, lastSeq: number): Promise<void> {
  await page.evaluate(
    ({ taskId: id, lastSeq: seq }) =>
      new Promise<void>((resolve, reject) => {
        const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
        const socket = new WebSocket(
          scheme + '://' + location.host + '/ws?task=' + encodeURIComponent(id) + '&lastSeq=' + String(seq),
        );
        const state = {
          frames: [] as { type: string; taskId?: string; eventType?: string }[],
        };
        const holder = window as unknown as {
          __t13514uSockets?: { socket: WebSocket; state: typeof state }[];
        };
        holder.__t13514uSockets = [...(holder.__t13514uSockets ?? []), { socket, state }];
        socket.addEventListener('message', (event) => {
          try {
            const frame = JSON.parse(String(event.data)) as {
              type?: string;
              taskId?: string;
              event?: { type?: string };
            };
            state.frames.push({
              type: String(frame.type ?? ''),
              taskId: frame.taskId,
              eventType: frame.event?.type,
            });
            if (frame.type === 'ready') resolve();
          } catch {
            state.frames.push({ type: 'unparsed' });
          }
        });
        socket.addEventListener('error', () => reject(new Error('任务 WS 打不开：' + socket.url)));
        socket.addEventListener('close', (event) => {
          if (event.code !== 1000) {
            reject(new Error('任务 WS 被关了：' + String(event.code) + ' ' + event.reason + ' ' + socket.url));
          }
        });
      }),
    { taskId, lastSeq },
  );
}

async function socketFrames(page: Page) {
  return page.evaluate(() => {
    const holder = window as unknown as {
      __t13514uSockets?: { state: { frames: { type: string; taskId?: string; eventType?: string }[] } }[];
    };
    return (holder.__t13514uSockets ?? []).flatMap((entry) => entry.state.frames);
  });
}

async function socketCount(page: Page): Promise<number> {
  return page.evaluate(() => {
    const holder = window as unknown as { __t13514uSockets?: unknown[] };
    return (holder.__t13514uSockets ?? []).length;
  });
}

test('已结束任务：普通同 id 改归属不重读关闭的会话日志（atime 真读探针）', async ({
  page,
  request,
}) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ t135TaskHeader: true });
  try {
    const dispatched = waitDispatchedTaskId(page);
    await page.goto(urlOf(fixture));
    await sendKind(page, '查一下');
    const { taskId, lastSeq, sessionFile } = await waitForFinishedTask(
      page,
      request,
      fixture,
      dispatched,
    );

    // 切成静态页再去开任务 WS：Kind 页的 root WS 和任务页都不在，避免页面自己的
    // header 投影读把探针拨动；这里量的是 ws_task_session 这条分支。
    await ensurePageCookie(page, request, fixture);
    await openBlankPage(page, fixture);
    await openTaskSocket(page, taskId, lastSeq);
    await expect
      .poll(async () => (await socketFrames(page)).some((frame) => frame.type === 'ready'), {
        timeout: 20_000,
      })
      .toBe(true);

    const project = await apiJson(request, fixture, {
      method: 'project_create',
      name: '任务读探针',
      goal: '普通改归属不重读日志',
    });
    const projectId = (project.project as { id: string }).id;

    // 首开已经读过一次文件；把 atime 拨回一天前，普通变化之后必须还没被动过。
    const baseline = await rewindAtime(sessionFile);
    const before = await stat(sessionFile);
    const mark = (await socketFrames(page)).length;
    await apiJson(request, fixture, { method: 'task_set_project', taskId, projectId });
    await apiJson(request, fixture, { method: 'task_set_project', taskId, projectId: null });
    await expect
      .poll(
        async () =>
          (await socketFrames(page))
            .slice(mark)
            .filter((frame) => frame.type === 'task-changed' && frame.taskId === taskId).length,
        { timeout: 20_000 },
      )
      .toBeGreaterThanOrEqual(2);

    const after = await stat(sessionFile);
    expect(after.atimeMs, '普通同 id 变化没有读会话日志').toBe(baseline);
    expect(after.mtimeMs, '普通变化也不写会话日志').toBe(before.mtimeMs);

    // 正对照：另开一条任务 WS。已结束任务没有宿主可接，只会走读日志的补齐分支，
    // 探针必须被拨到现在——证明上面的「没动」不是探针失灵。
    const controlBaseline = await rewindAtime(sessionFile);
    await openTaskSocket(page, taskId, lastSeq);
    await expect
      .poll(
        async () =>
          (await socketFrames(page)).filter((frame) => frame.type === 'ready').length,
        { timeout: 20_000 },
      )
      .toBeGreaterThanOrEqual(2);
    await expect
      .poll(async () => (await stat(sessionFile)).atimeMs, { timeout: 20_000 })
      .toBeGreaterThan(controlBaseline + 60_000);

    const sockets = await socketCount(page);
    console.log(
      't13514u closed-log read',
      JSON.stringify({
        sockets,
        baselineAtime: baseline,
        afterAtime: after.atimeMs,
        controlAtime: (await stat(sessionFile)).atimeMs,
        changedFrames: (await socketFrames(page))
          .slice(mark)
          .filter((frame) => frame.type === 'task-changed' && frame.taskId === taskId).length,
      }),
    );
    expect(sockets).toBe(2);
  } finally {
    await fixture.close();
  }
});

test('等候任务：普通同 id 改归属不重读，开闸后同一条任务 WS 接 live', async ({
  page,
  request,
}) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t132Rewind: true });
  try {
    await apiJson(request, fixture, { method: 'settings-update', bash: true });
    await apiJson(request, fixture, { method: 'settings-update', paused: true });
    await page.goto(urlOf(fixture));
    await sendKind(page, '把 sub 删掉，然后我退回这一步之前');
    const root = JSON.parse(
      await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
    ) as { sessionId: string };
    const rootLog = path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl');
    let taskId = '';
    await expect
      .poll(
        async () => {
          const text = await readFile(rootLog, 'utf8');
          taskId = /已派出任务 ([0-9a-f]+)。/.exec(text)?.[1] ?? '';
          return taskId;
        },
        { timeout: 20_000 },
      )
      .not.toBe('');

    await ensurePageCookie(page, request, fixture);
    await openBlankPage(page, fixture);
    await openTaskSocket(page, taskId, 0);
    await expect
      .poll(async () => (await socketFrames(page)).some((frame) => frame.type === 'ready'), {
        timeout: 20_000,
      })
      .toBe(true);

    const project = await apiJson(request, fixture, {
      method: 'project_create',
      name: '等候任务探针',
      goal: '普通改归属不拆连接',
    });
    const projectId = (project.project as { id: string }).id;
    const mark = (await socketFrames(page)).length;
    await apiJson(request, fixture, { method: 'task_set_project', taskId, projectId });
    await apiJson(request, fixture, { method: 'task_set_project', taskId, projectId: null });
    await expect
      .poll(
        async () =>
          (await socketFrames(page))
            .slice(mark)
            .filter((frame) => frame.type === 'task-changed' && frame.taskId === taskId).length,
        { timeout: 20_000 },
      )
      .toBeGreaterThanOrEqual(2);
    expect(await socketCount(page), '普通变化不另开任务 WS').toBe(1);

    // 开闸：宿主登记后的同 id 变化才重开 task_stream，在同一条连接上补帧并接 live。
    const startMark = (await socketFrames(page)).length;
    await apiJson(request, fixture, { method: 'settings-update', paused: false });
    await expect
      .poll(
        async () =>
          (await socketFrames(page))
            .slice(startMark)
            .filter((frame) => frame.type === 'event' && frame.eventType === 'turn/start').length,
        { timeout: 30_000 },
      )
      .toBeGreaterThan(0);
    expect(await socketCount(page), '真开跑仍用同一条任务 WS').toBe(1);
    expect(
      (await socketFrames(page)).filter((frame) => frame.type === 'ready').length,
      '只有首开那一次 ready',
    ).toBe(1);
    console.log(
      't13514u live attach',
      JSON.stringify({
        sockets: await socketCount(page),
        readyFrames: (await socketFrames(page)).filter((frame) => frame.type === 'ready').length,
        turnStarts: (await socketFrames(page)).filter(
          (frame) => frame.type === 'event' && frame.eventType === 'turn/start',
        ).length,
      }),
    );
  } finally {
    await fixture.close();
  }
});

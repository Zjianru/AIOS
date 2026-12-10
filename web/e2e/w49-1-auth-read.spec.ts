import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { renameSync } from 'node:fs';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';

import { apiPost, processStartProtocolVersion, startKernelFixture, type KernelFixture } from './service-fixture';
import { observeRootWire } from './support/root-wire';
import { observeTaskWire, watchTaskWire, type TaskWireEvent } from './support/task-wire';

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

/**
 * 派任务：从根 WS 的 task_accept 正式回执（tool/result）拿任务 id，不扫根会话文件。
 * 回执在 runtime.accept 返回 Ok((task, true)) 之后才发出，说明任务已落库并 launch；
 * 收到回执后一次正式 task-read 就能读到任务，不按固定间隔重读任务库。
 */
async function dispatchTask(
  page: Page,
  request: APIRequestContext,
  fixture: KernelFixture,
): Promise<string> {
  const root = observeRootWire(page);
  await page.goto(urlOf(fixture, '#kind'));
  const { sessionId } = await root.waitForReady();
  const cursor = root.cursor();
  await sendKind(request, fixture, '帮我查一下新闻归档里的判重规则');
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

type TurnWire = {
  waitFor(
    match: (event: TaskWireEvent) => boolean,
    label: string,
    timeoutMs?: number,
  ): Promise<TaskWireEvent>;
};

/**
 * 等任务 WS 的真 turn/end，再只做一次正式 task-read。
 * 正式读必须回读到同一个 type/seq；不按固定间隔重读任务库。
 */
async function waitTurn(
  wire: TurnWire,
  request: APIRequestContext,
  fixture: KernelFixture,
  taskId: string,
  predicate: (event: TaskWireEvent) => boolean,
  label: string,
  timeoutMs = 30_000,
): Promise<{ read: TaskReadBody; event: ServiceEvent; frame: TaskWireEvent }> {
  const frame = await wire.waitFor(
    (event) => event.type === 'turn/end' && predicate(event),
    label,
    timeoutMs,
  );
  const read = await readTask(request, fixture, taskId);
  const event = read.events.find((item) => item.type === 'turn/end' && item.seq === frame.seq);
  expect(event, '正式 task-read 读回同一个 ' + label).toEqual(frame as unknown as ServiceEvent);
  return { read, event: event!, frame };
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

/** 把真实任务记录的 authorized 字段删掉：旧任务/合法未指定不是显式空名单。只做一次阻塞写，不重试。 */
function clearTaskAuthorization(dataDir: string, taskId: string) {
  const db = new DatabaseSync(path.join(dataDir, 'tasks.sqlite'));
  try {
    db.exec('PRAGMA busy_timeout = 5000');
    const row = db.prepare('SELECT value FROM task WHERE id = ?').get(taskId) as
      | { value: string }
      | undefined;
    expect(row, '任务记录还在').toBeTruthy();
    const task = JSON.parse(row!.value) as Record<string, unknown>;
    delete task.authorized;
    db.prepare('UPDATE task SET value = ? WHERE id = ?').run(JSON.stringify(task), taskId);
  } finally {
    db.close();
  }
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

/** A2 证明记录头：冻结 SHA 与本次实际输入哈希（由运行命令传进来；缺省写 unknown）。 */
function a2Header(): Record<string, string> {
  return {
    sha: process.env.A2_SHA ?? 'unknown',
    tree: process.env.A2_TREE ?? 'unknown',
    aiosBinSha256: process.env.A2_BIN_SHA ?? 'unknown',
    replaySha256: process.env.A2_REPLAY_SHA ?? 'unknown',
    webDistSha256: process.env.A2_DIST_SHA ?? 'unknown',
    evidenceDir: process.env.A2_EVIDENCE_DIR ?? 'unset',
  };
}

/** 失败时留最小可区分原件，成功时写精简证明；写失败不打断测试。 */
async function writeA2Proof(proof: Record<string, any>): Promise<void> {
  const dir = process.env.A2_EVIDENCE_DIR;
  if (!dir) return;
  try {
    await mkdir(dir, { recursive: true });
    await writeFile(path.join(dir, 'a2-proof.json'), JSON.stringify(proof, null, 2) + '\n');
  } catch (error) {
    console.error('A2 证明写入失败：' + String(error));
  }
}

/** 页面可见状态；取不到就记错误，不打断证明。 */
async function captureA2Page(
  pane: ReturnType<typeof taskPane>,
  recoveryText: string,
): Promise<Record<string, unknown>> {
  try {
    return {
      userBubblesFullText: await pane
        .locator('[data-kind="user-bubble"]')
        .filter({ hasText: recoveryText })
        .count(),
      userBubblesPrefix: await pane
        .locator('[data-kind="user-bubble"]')
        .filter({ hasText: '接着做吧' })
        .count(),
      failureCount: await pane.locator('[data-kind="failure"]').count(),
      failureText: (await pane.locator('[data-kind="failure"]').allInnerTexts())
        .join(' | ')
        .slice(0, 2_000),
      composerVisible: await pane.locator('[data-kind="composer-input"]').isVisible(),
      title: await pane.locator('[data-kind="task-full-title"]').innerText(),
    };
  } catch (error) {
    return { error: String(error) };
  }
}

type RecoveryProof = {
  read: TaskReadBody;
  input: ServiceEvent | TaskWireEvent;
  terminal: TaskWireEvent | ServiceEvent;
  taskRequests: ReplayRequest[];
};

type RecoveryProofArgs = {
  page: Page;
  request: APIRequestContext;
  fixture: KernelFixture;
  taskWire: ReturnType<typeof observeTaskWire>;
  pane: ReturnType<typeof taskPane>;
  taskId: string;
  failedSeq: number;
  failedTurn: number;
  failedRunning: boolean;
  baselineAll: number;
  recoveryText: string;
};

/**
 * A2 唯一正式证明路径：页面 task-say → inputId/rpcId → 同轮终态 → 正式读回。
 * 只用正式回包、task-read 或任务 WS 已到帧；不轮询、不 sleep、不伪造。
 * 失败按类抛出并留最小原件；成功写精简证明。
 */
async function proveRecovery(args: RecoveryProofArgs): Promise<RecoveryProof> {
  const proof: Record<string, any> = {
    header: a2Header(),
    taskId: args.taskId,
    failed: { seq: args.failedSeq, turn: args.failedTurn, runningAtRead: args.failedRunning },
    classification: 'send',
  };
  const eventTail = () =>
    args.taskWire.events
      .filter((event) => event.seq >= args.failedSeq)
      .slice(-20)
      .map((event) => ({
        type: event.type,
        seq: event.seq,
        turn: event.data?.turn ?? null,
        cause: event.cause ?? null,
        reasonKind: event.data?.reason?.kind ?? null,
        reasonError: event.data?.reason?.error ?? null,
        rpcId: event.data?.message?.source?.rpcId ?? null,
      }));
  const fail = async (classification: string, detail: string): Promise<never> => {
    proof.classification = classification;
    proof.error = detail;
    proof.eventTail = eventTail();
    proof.page = await captureA2Page(args.pane, args.recoveryText);
    await writeA2Proof(proof);
    throw new Error('A2 ' + classification + '：' + detail);
  };
  try {
    const sayPromise = args.page
      .waitForResponse(
        (response) => {
          if (response.request().method() !== 'POST') return false;
          if (new URL(response.url()).pathname !== '/api') return false;
          try {
            const body = response.request().postDataJSON() as {
              method?: string;
              taskId?: string;
              text?: string;
            };
            return (
              body.method === 'task-say' &&
              body.taskId === args.taskId &&
              body.text === args.recoveryText
            );
          } catch {
            return false;
          }
        },
        { timeout: 15_000 },
      )
      .catch(() => null);
    const composer = args.pane.locator('[data-kind="composer-input"]');
    await composer.fill(args.recoveryText);
    await composer.press('Enter');
    const say = await sayPromise;
    if (!say) return await fail('no-request', '没有等到页面自己的 task-say 回包');
    proof.taskSay = { status: say.status() };
    if (!say.ok()) {
      proof.taskSay.error = (await say.text()).slice(0, 2_000);
      return await fail('not-accepted', 'task-say 非 2xx（' + String(say.status()) + '）');
    }
    const sayBody = (await say.json()) as { inputId?: string; newAttempt?: number };
    proof.taskSay = {
      status: say.status(),
      inputId: sayBody.inputId ?? null,
      newAttempt: sayBody.newAttempt ?? null,
    };
    if (!sayBody.inputId) return await fail('not-accepted', 'task-say 200 没有 inputId');
    const inputId = sayBody.inputId!;
    const rpcId = 'task-say:' + inputId;

    const afterSay = await readTask(args.request, args.fixture, args.taskId);
    expect(afterSay.task.id, '读回的是同一个任务').toBe(args.taskId);
    const fromRead = afterSay.events.find(
      (event) =>
        event.type === 'user/message' &&
        event.data?.message?.source?.kind === 'user' &&
        event.data?.message?.source?.rpcId === rpcId,
    );
    const fromWire = fromRead
      ? null
      : await args.taskWire
          .waitFor(
            (event) =>
              event.type === 'user/message' &&
              event.seq > args.failedSeq &&
              event.data?.message?.source?.rpcId === rpcId,
            '恢复输入在任务 WS 落账',
            15_000,
          )
          .catch(() => null);
    const input = fromRead ?? fromWire;
    proof.input = input
      ? {
          seq: input.seq,
          turn: input.data?.turn ?? null,
          rpcId,
          source: fromRead ? 'task-read' : 'task-wire',
        }
      : null;
    if (!input) {
      return await fail(
        'accepted-not-landed',
        'inputId=' + inputId + ' 已受理，但正式读回与任务 WS 都未见同一 rpcId',
      );
    }
    const inputText = JSON.stringify(input.data?.message?.content ?? []);
    const turn = input.data?.turn;
    if (!inputText.includes(args.recoveryText)) {
      return await fail('input-mismatch', '绑定的 user/message 没有完整恢复输入');
    }
    if (typeof turn !== 'number' || turn <= args.failedTurn || input.seq <= args.failedSeq) {
      return await fail(
        'input-mismatch',
        '输入 seq=' + String(input.seq) + ' turn=' + String(turn) + ' 不在失败轮之后的新轮',
      );
    }
    const boundTurn = turn;

    const wsTerminal = await args.taskWire
      .waitFor(
        (event) =>
          event.type === 'turn/end' &&
          event.seq > args.failedSeq &&
          event.data?.turn === boundTurn,
        '恢复后的同轮终态',
        40_000,
      )
      .catch(() => null);
    let terminal: TaskWireEvent | ServiceEvent;
    let read: TaskReadBody;
    let terminalSource: 'task-wire' | 'task-read-timeout';
    if (wsTerminal) {
      read = await readTask(args.request, args.fixture, args.taskId);
      const terminalEvent = read.events.find(
        (event) => event.type === 'turn/end' && event.seq === wsTerminal.seq,
      );
      if (!terminalEvent) {
        return await fail(
          'observation-channel-gap',
          '任务 WS 见到 turn/end seq=' + String(wsTerminal.seq) + '，正式 task-read 未读回',
        );
      }
      expect(terminalEvent, '正式 task-read 读回同一条同轮终态').toEqual(
        wsTerminal as unknown as ServiceEvent,
      );
      terminal = wsTerminal;
      terminalSource = 'task-wire';
    } else {
      // 页面 WS 未在界内送达同轮终态：一次正式 task-read 区分观察通道缺口与真的未结。
      read = await readTask(args.request, args.fixture, args.taskId);
      const persisted = read.events.find(
        (event) =>
          event.type === 'turn/end' &&
          event.seq > args.failedSeq &&
          event.data?.turn === boundTurn,
      );
      const timeoutNew = (await allRequests(args.request, args.fixture)).slice(args.baselineAll);
      proof.timeout = {
        readLastSeq: read.lastSeq,
        attempts: read.task.attempts,
        running: read.task.running,
        newRequestCount: timeoutNew.length,
        taskRequestCount: timeoutNew.filter((request) =>
          requestedToolNames(request).includes('task_report'),
        ).length,
      };
      if (!persisted) {
        return await fail(
          'landed-not-settled',
          'inputId=' + inputId + '；turn=' + String(boundTurn) +
            '；WS 未送达且正式读回无同轮 turn/end',
        );
      }
      terminal = persisted;
      terminalSource = 'task-read-timeout';
      proof.observationGap = '页面任务 WS 未在界内送达同轮 turn/end；正式 task-read 读回了同一轮终态';
    }
    const kind = terminal.data?.reason?.kind ?? null;
    const reasonError = terminal.data?.reason?.error ?? null;
    proof.terminal = {
      seq: terminal.seq,
      turn: terminal.data?.turn ?? null,
      kind,
      reasonError,
      source: terminalSource,
    };
    proof.read = {
      lastSeq: read.lastSeq,
      attempts: read.task.attempts,
      running: read.task.running,
      reportState: read.task.report?.state ?? null,
      reportSummary: read.task.report?.summary ?? null,
    };
    const inRead = acceptedUserMessage(read, inputId, args.taskId, args.recoveryText);
    expect(inRead.seq, '终态读回包含同一接纳输入').toBe(input.seq);
    expect(inRead.data?.turn, '终态读回的输入属于同一轮').toBe(boundTurn);
    if (kind === 'error') {
      return await fail('true-error', '同轮终态是 error（code=' + String(reasonError?.code) + '）');
    }
    if (kind !== 'completed') {
      return await fail('terminal-unclassified', '同轮终态原因不是 completed/error');
    }

    const allNew = (await allRequests(args.request, args.fixture)).slice(args.baselineAll);
    // 任务轮的身份沿用原测试的公开筛选：请求带 task_report 工具。Kind/root 角色另列，
    // 不拿它们的工具表或正文冒充任务恢复请求；角色已按已保存的回放工具表/路由核过。
    const taskRequests = allNew.filter((request) =>
      requestedToolNames(request).includes('task_report'),
    );
    const otherRequests = allNew.filter(
      (request) => !requestedToolNames(request).includes('task_report'),
    );
    proof.newRequests = {
      total: allNew.length,
      note: 'task = task_report 角色（与原 thinRequests 同一公开身份）；other = Kind/root 角色，不冒充任务轮',
      task: taskRequests.map((request) => ({
        tools: requestedToolNames(request),
        containsInput: JSON.stringify(request).includes(args.recoveryText),
      })),
      other: otherRequests.map((request) => {
        const tools = requestedToolNames(request);
        return {
          toolCount: tools.length,
          containsInput: JSON.stringify(request).includes(args.recoveryText),
          hasRejectedTool: tools.some((tool) => WEB_TOOLS.includes(tool)),
        };
      }),
    };
    if (taskRequests.length === 0) {
      return await fail('no-task-request', '恢复轮 completed 后没有新增 task_report 角色请求');
    }
    for (const [index, request] of taskRequests.entries()) {
      if (!JSON.stringify(request).includes(args.recoveryText)) {
        return await fail(
          'request-without-new-input',
          '任务 replay 请求 #' + String(index) + ' 不含完整恢复输入',
        );
      }
      const rejected = requestedToolNames(request).filter((tool) => WEB_TOOLS.includes(tool));
      if (rejected.length > 0) {
        return await fail(
          'request-with-rejected-tool',
          '任务 replay 请求 #' + String(index) + ' 带被拒工具 ' + rejected.join(','),
        );
      }
    }
    proof.classification = 'completed';
    proof.page = await captureA2Page(args.pane, args.recoveryText);
    await writeA2Proof(proof);
    return { read, input, terminal, taskRequests };
  } catch (error) {
    if (!proof.error) {
      proof.classification = proof.classification === 'send' ? 'exception' : proof.classification;
      proof.error = String(error);
      proof.eventTail = eventTail();
      proof.page = await captureA2Page(args.pane, args.recoveryText);
      await writeA2Proof(proof);
    }
    throw error;
  }
}

test('正常任务：授权与就绪交集决定实际请求的联网工具', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({
    taskResult: 'chat',
    fakeExa: true,
    routeModel: 'replay-uncatalogued-model',
  });
  try {
    await enableExa(request, fixture);
    const taskId = await dispatchTask(page, request, fixture);
    const wire = await watchTaskWire(page, taskId);
    const done = await waitTurn(
      wire,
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
    await wire.close();
  } finally {
    await fixture.close();
  }
});

test('合法未指定：旧任务记录没有授权字段时保留基础工具', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({
    taskResult: 'resume',
    fakeExa: true,
    routeModel: 'replay-uncatalogued-model',
  });
  try {
    await enableExa(request, fixture);
    const taskId = await dispatchTask(page, request, fixture);
    const wire = await watchTaskWire(page, taskId);
    const first = await waitTurn(
      wire,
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

    await wire.close();
    clearTaskAuthorization(fixture.dataDir, taskId);
    const baselineSeq = first.read.lastSeq;
    const baselineRequests = (await thinRequests(request, fixture)).length;
    await sayTask(request, fixture, taskId, '接着做吧');
    const secondWire = await watchTaskWire(page, taskId);
    const second = await waitTurn(
      secondWire,
      request,
      fixture,
      taskId,
      (event) => event.seq > baselineSeq && event.data?.reason?.kind === 'completed',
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
    await secondWire.close();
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
  const readyProtocolVersion = await processStartProtocolVersion(fixture);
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
    const taskId = await dispatchTask(page, request, fixture);
    const first = await (async () => {
      const firstWire = await watchTaskWire(page, taskId);
      try {
        return await waitTurn(
          firstWire,
          request,
          fixture,
          taskId,
          (event) => event.data?.reason?.kind === 'completed',
          '显式空名单的第一轮完成',
        );
      } finally {
        await firstWire.close();
      }
    })();
    expect(first.read.task.tools).not.toEqual(expect.arrayContaining(WEB_TOOLS));
    const emptyRequest = (await thinRequests(request, fixture)).at(-1);
    expect(JSON.stringify(emptyRequest)).not.toContain(WEB_SKILL);
    for (const tool of WEB_TOOLS) {
      expect(first.read.task.tools, '显式空名单的任务工具表不含 ' + tool).not.toContain(tool);
      expect(requestedToolNames(emptyRequest), '显式空名单的真实请求不含 ' + tool).not.toContain(
        tool,
      );
    }

    const taskWire = observeTaskWire(page, taskId);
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

    const failed = await waitTurn(
      taskWire,
      request,
      fixture,
      taskId,
      (event) =>
        event.seq > baselineSeq && event.cause === 'task-authorization-unavailable',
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
    await expect(failure).not.toContainText('已经做的留着');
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
    expect(failed.frame, '任务 WS 上有同一失败帧').toEqual(failed.event);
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
    const afterReload = await readTask(request, fixture, taskId);
    const afterReloadEvent = afterReload.events.find(
      (event) => event.type === 'turn/end' && event.seq === failed.event.seq,
    );
    expect(afterReloadEvent, '刷新后读回同一失败轮').toEqual(failed.event);
    const reloadedInput = acceptedUserMessage(
      afterReload,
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
    const closesBefore = taskWire.closes;
    await fixture.dropProxy?.();
    await taskWire.waitForClose(closesBefore, '任务 WS 断开', 15_000);
    const readiesAfterDrop = taskWire.readies;
    await fixture.restoreProxy?.();
    const readyProtocol = await taskWire.waitForReady(
      readiesAfterDrop,
      '任务 WS 重连 ready',
      30_000,
    );
    expect(readyProtocol, '重连后收到与 process-start 正本一致的 ready 帧').toBe(
      readyProtocolVersion,
    );
    await expect(reloaded.locator('[data-kind="failure"]')).toHaveCount(1, { timeout: 30_000 });
    await expect(reloaded.locator('[data-kind="failure"]')).toContainText(REASON);
    const afterReconnect = await readTask(request, fixture, taskId);
    const afterReconnectEvent = afterReconnect.events.find(
      (event) => event.type === 'turn/end' && event.seq === failed.event.seq,
    );
    expect(afterReconnectEvent, '断线接回后读回同一失败轮').toEqual(failed.event);
    const reconnectedInput = acceptedUserMessage(
      afterReconnect,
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

    // 独立完整正文仍命中原 replay 的 contains；正式绑定只看新输入的 inputId/rpcId/新 turn。
    const recoveryText = '接着做吧，继续核对恢复输入。';
    const proof = await proveRecovery({
      page,
      request,
      fixture,
      taskWire,
      pane: reloaded,
      taskId,
      failedSeq: failed.event.seq,
      failedTurn: failed.event.data?.turn ?? 0,
      failedRunning: failed.read.task.running,
      baselineAll,
      recoveryText,
    });
    const recovered = { read: proof.read, input: proof.input, terminal: proof.terminal };
    expect(proof.input.data?.turn, '恢复输入与终态属于同一轮').toBe(
      proof.terminal.data?.turn,
    );
    expect(proof.input.data?.turn, '恢复输入是失败轮之后的新轮').toBeGreaterThan(
      failed.event.data?.turn ?? 0,
    );
    expect(proof.taskRequests.length, '恢复轮有实际新增任务 replay 请求').toBeGreaterThan(0);

    // 原有结果断言：工具表、报告、Attempt、请求计数和任务页气泡，绑同一终态读回。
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
    await expect(
      reloaded.locator('[data-kind="user-bubble"]').filter({ hasText: recoveryText }),
    ).toHaveCount(1, { timeout: 20_000 });
  } finally {
    if (restricted) restore();
    await fixture.close();
  }
});

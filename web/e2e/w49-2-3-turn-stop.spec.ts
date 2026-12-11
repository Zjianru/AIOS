import { expect, test, type APIRequestContext, type Request } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';
import { waitForKindReady } from './support/kind-ready';
import { observeRootWire } from './support/root-wire';

/** 当前轮停止的按轮回执：页面绑定自己看到的那一轮，响应给出原轮正式结局，停止不吞下一句。 */

interface LoggedEvent {
  seq: number;
  type: string;
  data?: Record<string, unknown>;
}

async function rootEvents(request: APIRequestContext, fixture: KernelFixture): Promise<LoggedEvent[]> {
  const response = await apiPost(request, fixture, { method: 'follow', lastSeq: 0 });
  expect(response.ok()).toBeTruthy();
  return ((await response.json()) as { events?: LoggedEvent[] }).events ?? [];
}

function endReason(events: LoggedEvent[], turn: number) {
  const end = events.find((event) => event.type === 'turn/end' && event.data?.turn === turn);
  return end?.data?.reason;
}

type RootWire = ReturnType<typeof observeRootWire>;

/** 等这句真的进了 next-turn 队列的 splice；连页面根流，不按间隔读日志。 */
async function waitNextTurnSpliced(
  wire: RootWire,
  sessionId: string,
  after: number,
  text: string,
  timeout = 30_000,
) {
  await wire.waitForEvent(
    sessionId,
    after,
    (event) =>
      event.type === 'agent/inbox/spliced' &&
      event.data?.target === 'next-turn' &&
      JSON.stringify(event.data?.inserted ?? []).includes(text),
    'next-turn splice：' + text,
    timeout,
  );
}

async function waitTurnStart(
  wire: RootWire,
  sessionId: string,
  after: number,
  turn: number,
  timeout = 15_000,
) {
  await wire.waitForEvent(
    sessionId,
    after,
    (event) => event.type === 'turn/start' && event.data?.turn === turn,
    `第 ${turn} 轮 turn/start`,
    timeout,
  );
}

async function waitUserMessage(
  wire: RootWire,
  sessionId: string,
  after: number,
  text: string,
  turn: number,
  timeout = 15_000,
) {
  await wire.waitForEvent(
    sessionId,
    after,
    (event) =>
      event.type === 'user/message' &&
      event.data?.turn === turn &&
      JSON.stringify(event.data ?? {}).includes(text),
    `第 ${turn} 轮 user/message：${text}`,
    timeout,
  );
}

/** 等到该轮真实 turn/end；不按期望原因过滤，原因由调用方立即断言。 */
async function waitTurnEnd(
  wire: RootWire,
  sessionId: string,
  after: number,
  turn: number,
  timeout = 20_000,
) {
  return wire.waitForEvent(
    sessionId,
    after,
    (event) => event.type === 'turn/end' && event.data?.turn === turn,
    `第 ${turn} 轮 turn/end`,
    timeout,
  );
}

/** 日志里领取了这句话的轮号（user/message 的 turn）。 */
function userMessageTurns(events: LoggedEvent[], text: string): number[] {
  return events
    .filter(
      (event) =>
        event.type === 'user/message' && JSON.stringify(event.data ?? {}).includes(text),
    )
    .map((event) => Number(event.data?.turn));
}

function canceledUserSplices(events: LoggedEvent[]): number {
  return events.filter(
    (event) => event.type === 'agent/inbox/spliced' && event.data?.outcome === 'canceled',
  ).length;
}

test('Kind 停止：回执绑定页面看到的那一轮，原轮以 aborted 落账，下一句照常走', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ slowMs: 6000 });
  try {
    const wire = observeRootWire(page);
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await waitForKindReady(page);
    const ready = await wire.waitForReady();
    const sessionId = ready.sessionId!;
    const input = page.locator('[data-kind="composer-input"]');
    const stop = page.locator('[data-kind="stop"]');
    await input.fill('停一下看回执');
    const firstCursor = wire.cursor();
    await page.locator('[data-kind="send"]').click();
    await waitNextTurnSpliced(wire, sessionId, firstCursor, '停一下看回执');
    await waitTurnStart(wire, sessionId, firstCursor, 1);
    await waitUserMessage(wire, sessionId, firstCursor, '停一下看回执', 1);
    await expect(stop).toBeVisible({ timeout: 30_000 });

    const receipt = page.waitForResponse(
      (response) =>
        response.url().endsWith('/api') &&
        (response.request().postData() ?? '').includes('"method":"cancel"'),
    );
    const stopCursor = wire.cursor();
    await stop.click();
    const response = await receipt;
    const requestBody = JSON.parse(response.request().postData() ?? '{}') as { turn?: number };
    expect(requestBody.turn, '页面带上正在显示的那一轮').toBe(1);
    const body = (await response.json()) as {
      cancelled?: boolean;
      stop?: { turn?: number; settlement?: string; message?: string; jobs?: unknown[] };
    };
    expect(body.cancelled).toBe(true);
    expect(body.stop?.turn).toBe(1);
    expect(body.stop?.settlement).toBe('stopped');
    // 空命令表按协议省略；没有在跑的命令由结论和说明正面给出。
    expect(body.stop?.jobs).toBeUndefined();
    expect(body.stop?.message).toContain('已停下这一轮（第 1 轮）');
    expect(body.stop?.message).toContain('没有在跑的命令');

    const ended1 = await waitTurnEnd(wire, sessionId, stopCursor, 1);
    expect(ended1.data?.reason).toEqual({ kind: 'aborted', reason: { kind: 'user' } });
    await expect(stop).toHaveCount(0, { timeout: 15_000 });
    await expect(page.getByText('停下了这一轮', { exact: false })).toHaveCount(1);

    // 停止只结束原轮：输入框仍可用，下一轮正常开始并完成。
    await input.fill('接着做完了');
    const secondCursor = wire.cursor();
    await page.locator('[data-kind="send"]').click();
    await waitNextTurnSpliced(wire, sessionId, secondCursor, '接着做完了');
    await waitTurnStart(wire, sessionId, secondCursor, 2);
    await waitUserMessage(wire, sessionId, secondCursor, '接着做完了', 2);
    const ended2 = await waitTurnEnd(wire, sessionId, secondCursor, 2);
    expect(ended2.data?.reason).toEqual({ kind: 'completed' });

    // 完成信号后单次正式 follow 读回：严格检查整段轮次与结局。
    const finalEvents = await rootEvents(request, fixture);
    expect(endReason(finalEvents, 1)).toEqual({ kind: 'aborted', reason: { kind: 'user' } });
    expect(endReason(finalEvents, 2)).toEqual({ kind: 'completed' });
    expect(userMessageTurns(finalEvents, '停一下看回执')).toEqual([1]);
    expect(userMessageTurns(finalEvents, '接着做完了')).toEqual([2]);
  } finally {
    await fixture.close();
  }
});

test('Kind 迟到取消：页面带 Turn(1) 的停止不碰后继轮的排队输入', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ slowMs: 6000 });
  let releaseCancel: () => void = () => {};
  try {
    const wire = observeRootWire(page);
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await waitForKindReady(page);
    const ready = await wire.waitForReady();
    const sessionId = ready.sessionId!;
    const input = page.locator('[data-kind="composer-input"]');
    const stop = page.locator('[data-kind="stop"]');

    await input.fill('第一轮');
    const firstCursor = wire.cursor();
    await page.keyboard.press('Enter');
    await waitNextTurnSpliced(wire, sessionId, firstCursor, '第一轮');
    await waitTurnStart(wire, sessionId, firstCursor, 1);
    await waitUserMessage(wire, sessionId, firstCursor, '第一轮', 1);
    await expect(stop).toBeVisible({ timeout: 30_000 });

    // 截住页面自己的停止请求（页面此刻看到第 1 轮）；排队消息在请求截住后
    // 用 Enter 进入 next-turn，仍由后继轮领取。
    let heldCancel: () => void = () => {};
    let heldRequest: Request | null = null;
    const cancelHeld = new Promise<void>((resolve) => {
      heldCancel = resolve;
    });
    const cancelReleased = new Promise<void>((resolve) => {
      releaseCancel = resolve;
    });
    await page.route('**/api', async (route) => {
      const body = route.request().postData() ?? '';
      if (!body.includes('"method":"cancel"')) {
        await route.continue();
        return;
      }
      heldRequest = route.request();
      heldCancel();
      await cancelReleased;
      await route.continue();
    });
    await stop.click();
    await cancelHeld;

    // 第一轮还在跑：排队的一句进 next-turn，随后由后继轮领取。
    // 只延迟传输，不改请求体/回包：页面看到的是第 1 轮，服务收到时已是第 2 轮。
    await input.fill('排队的一句');
    const queuedCursor = wire.cursor();
    await page.keyboard.press('Enter');
    await waitNextTurnSpliced(wire, sessionId, queuedCursor, '排队的一句');

    // 第一轮自然结束，后继轮开跑并领取排队的一句。
    const ended1 = await waitTurnEnd(wire, sessionId, firstCursor, 1);
    expect(ended1.data?.reason).toEqual({ kind: 'completed' });
    await waitTurnStart(wire, sessionId, queuedCursor, 2);
    await waitUserMessage(wire, sessionId, queuedCursor, '排队的一句', 2);

    // 后继轮运行中再排一句，随后放行迟到的 Turn(1) 取消。
    await input.fill('第三句');
    const thirdCursor = wire.cursor();
    await page.keyboard.press('Enter');
    await waitNextTurnSpliced(wire, sessionId, thirdCursor, '第三句');
    // 回执只认被截住的那一条 Request；页面若在同一窗口再发 cancel 也不会串。
    const receipt = page.waitForResponse((response) => response.request() === heldRequest);
    releaseCancel();
    const response = await receipt;
    const requestBody = JSON.parse(response.request().postData() ?? '{}') as { turn?: number };
    expect(requestBody.turn, '页面停止时看到的是第 1 轮').toBe(1);
    const body = (await response.json()) as {
      cancelled?: boolean;
      stop?: { turn?: number; settlement?: string };
    };
    expect(body.cancelled).toBe(true);
    expect(body.stop?.turn).toBe(1);
    expect(body.stop?.settlement).toBe('turn-ended');
    await expect(page.getByText('这一轮已经结束', { exact: true })).toHaveCount(1);

    // 后继轮照常完成，第 3 轮领走第三句；没有任何 canceled splice。
    const ended2 = await waitTurnEnd(wire, sessionId, queuedCursor, 2);
    expect(ended2.data?.reason).toEqual({ kind: 'completed' });
    await waitTurnStart(wire, sessionId, thirdCursor, 3);
    await waitUserMessage(wire, sessionId, thirdCursor, '第三句', 3);
    const ended3 = await waitTurnEnd(wire, sessionId, thirdCursor, 3);
    expect(ended3.data?.reason).toEqual({ kind: 'completed' });

    // 完成信号后单次正式 follow 读回：严格轮次、结局与否定断言。
    const finalEvents = await rootEvents(request, fixture);
    expect(endReason(finalEvents, 1)).toEqual({ kind: 'completed' });
    expect(endReason(finalEvents, 2)).toEqual({ kind: 'completed' });
    expect(endReason(finalEvents, 3)).toEqual({ kind: 'completed' });
    expect(userMessageTurns(finalEvents, '第一轮')).toEqual([1]);
    expect(userMessageTurns(finalEvents, '排队的一句')).toEqual([2]);
    expect(userMessageTurns(finalEvents, '第三句')).toEqual([3]);
    expect(
      canceledUserSplices(finalEvents),
      '迟到旧目标不能留下 canceled splice',
    ).toBe(0);
  } finally {
    releaseCancel();
    try {
      await page.unroute('**/api');
    } catch {
      // 页面已因失败关闭：路由随上下文一起释放。
    }
    await fixture.close();
  }
});

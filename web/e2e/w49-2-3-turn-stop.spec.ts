import { expect, test, type APIRequestContext, type Request } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';
import { waitForKindReady } from './support/kind-ready';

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

/** 等这句真的进了 next-turn 队列的 splice，再继续后续动作。 */
async function waitQueued(request: APIRequestContext, fixture: KernelFixture, text: string) {
  await expect
    .poll(
      async () =>
        (await rootEvents(request, fixture)).some(
          (event) =>
            event.type === 'agent/inbox/spliced' &&
            event.data?.target === 'next-turn' &&
            JSON.stringify(event.data?.inserted ?? []).includes(text),
        ),
      { timeout: 30_000 },
    )
    .toBe(true);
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
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await waitForKindReady(page);
    const input = page.locator('[data-kind="composer-input"]');
    await input.fill('停一下看回执');
    await page.locator('[data-kind="send"]').click();
    const stop = page.locator('[data-kind="stop"]');
    await expect(stop).toBeVisible({ timeout: 30_000 });

    const receipt = page.waitForResponse(
      (response) =>
        response.url().endsWith('/api') &&
        (response.request().postData() ?? '').includes('"method":"cancel"'),
    );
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

    await expect
      .poll(async () => endReason(await rootEvents(request, fixture), 1), { timeout: 15_000 })
      .toEqual({ kind: 'aborted', reason: { kind: 'user' } });
    await expect(stop).toHaveCount(0, { timeout: 15_000 });
    await expect(page.getByText('停下了这一轮', { exact: false })).toHaveCount(1);

    // 停止只结束原轮：输入框仍可用，下一轮正常开始并完成。
    await input.fill('接着做完了');
    await page.locator('[data-kind="send"]').click();
    await expect
      .poll(
        async () =>
          (await rootEvents(request, fixture)).some(
            (event) => event.type === 'turn/start' && event.data?.turn === 2,
          ),
        { timeout: 15_000 },
      )
      .toBe(true);
    await expect
      .poll(async () => endReason(await rootEvents(request, fixture), 2), { timeout: 20_000 })
      .toEqual({ kind: 'completed' });
  } finally {
    await fixture.close();
  }
});

test('Kind 迟到取消：页面带 Turn(1) 的停止不碰后继轮的排队输入', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ slowMs: 6000 });
  let releaseCancel: () => void = () => {};
  try {
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await waitForKindReady(page);
    const input = page.locator('[data-kind="composer-input"]');
    const stop = page.locator('[data-kind="stop"]');

    await input.fill('第一轮');
    await page.keyboard.press('Enter');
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
    await page.keyboard.press('Enter');
    await waitQueued(request, fixture, '排队的一句');

    // 第一轮自然结束，后继轮开跑并领取排队的一句。
    await expect
      .poll(
        async () =>
          (await rootEvents(request, fixture)).some(
            (event) => event.type === 'turn/start' && event.data?.turn === 2,
          ),
        { timeout: 30_000 },
      )
      .toBe(true);
    await expect
      .poll(async () => userMessageTurns(await rootEvents(request, fixture), '排队的一句'), {
        timeout: 30_000,
      })
      .toEqual([2]);

    // 后继轮运行中再排一句，随后放行迟到的 Turn(1) 取消。
    await input.fill('第三句');
    await page.keyboard.press('Enter');
    await waitQueued(request, fixture, '第三句');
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
    await expect
      .poll(async () => endReason(await rootEvents(request, fixture), 2), { timeout: 30_000 })
      .toEqual({ kind: 'completed' });
    await expect
      .poll(async () => userMessageTurns(await rootEvents(request, fixture), '第三句'), {
        timeout: 30_000,
      })
      .toEqual([3]);
    await expect
      .poll(async () => endReason(await rootEvents(request, fixture), 3), { timeout: 30_000 })
      .toEqual({ kind: 'completed' });
    expect(
      canceledUserSplices(await rootEvents(request, fixture)),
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

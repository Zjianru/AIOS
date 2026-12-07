import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';
import { waitForKindReady } from './support/kind-ready';

// T135.14bd：刷新/打开落在进行中的轮时，停止入口必须从首屏投影恢复（同一份日志 + 已收实时尾帧），
// 第一下 Esc 和按钮各走原 cancel。验收认同一会话、这一轮的正式 turn/end：
// data.reason.kind=aborted 且 data.reason.reason.kind=user；不看 interrupted/自然结束/按钮消失代签。

interface LoggedEvent {
  seq: number;
  type: string;
  data?: Record<string, unknown>;
}

const input = (page: Page) => page.locator('[data-kind="composer-input"]');
const stop = (page: Page) => page.locator('[data-kind="stop"]');

async function eventLog(
  request: APIRequestContext,
  fixture: KernelFixture,
): Promise<LoggedEvent[]> {
  const response = await apiPost(request, fixture, { method: 'follow', lastSeq: 0 });
  const body = (await response.json()) as { events?: LoggedEvent[] };
  return body.events ?? [];
}

/** 真服务里的本轮正式开始：本轮的用户消息和 turn/start 都已落日志，才 reload。 */
async function waitForTurnStarted(
  request: APIRequestContext,
  fixture: KernelFixture,
  text: string,
): Promise<number> {
  let started = 0;
  await expect
    .poll(
      async () => {
        const log = await eventLog(request, fixture);
        const user = log.find(
          (event) => event.type === 'user/message' && JSON.stringify(event.data).includes(text),
        );
        const turn = Number(user?.data?.turn ?? 0);
        const start = log.find(
          (event) => event.type === 'turn/start' && Number(event.data?.turn) === turn,
        );
        // tool/registry 是模型回答开始流之前最后一条日志：快照越过它以后，首屏之后
        // 不会再有 live 事件从别的路径把停止入口带出来（14bb harness 的红边界）。
        const registry = log.find(
          (event) => event.type === 'tool/registry' && (start?.seq ?? 0) < event.seq,
        );
        started = user && start && registry ? turn : 0;
        return started;
      },
      { timeout: 15_000 },
    )
    .not.toBe(0);
  const log = await eventLog(request, fixture);
  const user = log.find(
    (event) => event.type === 'user/message' && JSON.stringify(event.data).includes(text),
  );
  const start = log.find(
    (event) => event.type === 'turn/start' && Number(event.data?.turn) === started,
  );
  const registry = log.find(
    (event) => event.type === 'tool/registry' && (start?.seq ?? 0) < event.seq,
  );
  console.log(
    'TURN/START',
    JSON.stringify({
      turn: started,
      userSeq: user?.seq,
      startSeq: start?.seq,
      registrySeq: registry?.seq,
    }),
  );
  return started;
}

/** 根会话 id：刷新前后应是同一个会话。 */
async function sessionId(request: APIRequestContext, fixture: KernelFixture): Promise<string> {
  const response = await apiPost(request, fixture, { method: 'status' });
  const body = (await response.json()) as { object?: { sessionId?: string } };
  return body.object?.sessionId ?? '';
}

/** 本轮正式终帧的原因；还没结束时返回 null。 */
async function turnEndReason(
  request: APIRequestContext,
  fixture: KernelFixture,
  turn: number,
): Promise<unknown> {
  const end = (await eventLog(request, fixture)).find(
    (event) => event.type === 'turn/end' && Number(event.data?.turn) === turn,
  );
  return end?.data?.reason ?? null;
}

async function waitForTurnEnd(
  request: APIRequestContext,
  fixture: KernelFixture,
  turn: number,
): Promise<unknown> {
  await expect
    .poll(() => turnEndReason(request, fixture, turn), { timeout: 15_000 })
    .not.toBeNull();
  const end = (await eventLog(request, fixture)).find(
    (event) => event.type === 'turn/end' && Number(event.data?.turn) === turn,
  );
  console.log('TURN/END', JSON.stringify(end));
  return end?.data?.reason ?? null;
}

/** reload 后等页面重新订阅（ready 帧写回上下文窗口）和首屏那页渲染出来。 */
async function waitForReloadedSnapshot(page: Page, text: string): Promise<void> {
  await waitForKindReady(page);
  await expect(
    page.locator('[data-kind="user-bubble"]').filter({ hasText: text }),
  ).toBeVisible({ timeout: 10_000 });
}

test('刷新落在进行中轮：首屏停止按钮在，第一下 Esc 取消这一轮', async ({ page, request }) => {
  const fixture = await startKernelFixture({ slowMs: 6000 });
  try {
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await waitForKindReady(page);
    const session = await sessionId(request, fixture);
    console.log('SESSION', session);
    const text = '首屏停止：Esc';
    await input(page).fill(text);
    await page.keyboard.press('Enter');
    const turn = await waitForTurnStarted(request, fixture, text);
    expect(await turnEndReason(request, fixture, turn)).toBeNull();

    await page.reload();
    await waitForReloadedSnapshot(page, text);
    expect(await sessionId(request, fixture)).toBe(session);
    // 首屏事件已含 turn/start：停止入口必须随首屏视图一起出现，不靠之后的新 live 帧。
    await expect(stop(page)).toBeVisible({ timeout: 1000 });
    await page.keyboard.press('Escape');
    expect(await waitForTurnEnd(request, fixture, turn)).toEqual({
      kind: 'aborted',
      reason: { kind: 'user' },
    });
    await expect(stop(page)).toHaveCount(0, { timeout: 10_000 });
    await expect(page.getByText('停下了这一轮', { exact: false })).toHaveCount(1);
    await expect(input(page)).toBeEnabled();
  } finally {
    await fixture.close();
  }
});

test('刷新落在进行中轮：首屏停止按钮在，点按钮取消这一轮', async ({ page, request }) => {
  const fixture = await startKernelFixture({ slowMs: 6000 });
  try {
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await waitForKindReady(page);
    const session = await sessionId(request, fixture);
    console.log('SESSION', session);
    const text = '首屏停止：按钮';
    await input(page).fill(text);
    await page.keyboard.press('Enter');
    const turn = await waitForTurnStarted(request, fixture, text);
    expect(await turnEndReason(request, fixture, turn)).toBeNull();

    await page.reload();
    await waitForReloadedSnapshot(page, text);
    expect(await sessionId(request, fixture)).toBe(session);
    await expect(stop(page)).toBeVisible({ timeout: 1000 });
    await stop(page).click();
    expect(await waitForTurnEnd(request, fixture, turn)).toEqual({
      kind: 'aborted',
      reason: { kind: 'user' },
    });
    await expect(stop(page)).toHaveCount(0, { timeout: 10_000 });
    await expect(page.getByText('停下了这一轮', { exact: false })).toHaveCount(1);
    await expect(input(page)).toBeEnabled();
  } finally {
    await fixture.close();
  }
});

test('首屏本已结束：不误报 running，停止入口不在、发送入口在', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  try {
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await waitForKindReady(page);
    const text = '已经结束的一轮';
    await input(page).fill(text);
    await page.keyboard.press('Enter');
    const turn = await waitForTurnStarted(request, fixture, text);
    expect(await waitForTurnEnd(request, fixture, turn)).toEqual({ kind: 'completed' });

    await page.reload();
    await waitForReloadedSnapshot(page, text);
    await expect(page.locator('[data-kind="answer"]').last()).toContainText('（T007 e2e 假回放）', {
      timeout: 10_000,
    });
    await expect(stop(page)).toHaveCount(0);
    await expect(page.locator('[data-kind="send"]')).toBeVisible();
    await expect(input(page)).toBeEnabled();
  } finally {
    await fixture.close();
  }
});

test('刷新落在进行中轮后自然结束：live turn/end 收口，不把首屏旧快照留成 running', async ({
  page,
  request,
}) => {
  const fixture = await startKernelFixture({ slowMs: 6000 });
  try {
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await waitForKindReady(page);
    const session = await sessionId(request, fixture);
    console.log('SESSION', session);
    const text = '首屏快照后自然结束';
    await input(page).fill(text);
    await page.keyboard.press('Enter');
    const turn = await waitForTurnStarted(request, fixture, text);

    await page.reload();
    await waitForReloadedSnapshot(page, text);
    expect(await sessionId(request, fixture)).toBe(session);
    // 首屏旧快照里的这一轮还在跑：有停止入口；随后同轮 live turn/end 到达必须收起。
    await expect(stop(page)).toBeVisible({ timeout: 1000 });
    expect(await waitForTurnEnd(request, fixture, turn)).toEqual({ kind: 'completed' });
    await expect(stop(page)).toHaveCount(0, { timeout: 10_000 });
    await expect(page.locator('[data-kind="send"]')).toBeVisible();
    await expect(input(page)).toBeEnabled();
  } finally {
    await fixture.close();
  }
});

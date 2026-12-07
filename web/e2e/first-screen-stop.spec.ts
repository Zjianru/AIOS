import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';
import { waitForKindReady } from './support/kind-ready';
import { observeRootWire, type RootEvent } from './support/root-wire';

const input = (page: Page) => page.locator('[data-kind="composer-input"]');
const stop = (page: Page) => page.locator('[data-kind="stop"]');
const send = (page: Page) => page.locator('[data-kind="send"]');
const isEnd = (turn: number) => (event: RootEvent) =>
  event.type === 'turn/end' && event.data?.turn === turn;
type Wire = ReturnType<typeof observeRootWire>;

async function eventsAfter(request: APIRequestContext, fixture: KernelFixture, seq: number) {
  const response = await apiPost(request, fixture, { method: 'follow', lastSeq: seq });
  expect(response.ok()).toBe(true);
  const body = (await response.json()) as { events: RootEvent[] };
  return body.events;
}

async function start(page: Page, request: APIRequestContext, fixture: KernelFixture, text: string) {
  const wire = observeRootWire(page);
  await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
  const { sessionId, connection } = await wire.waitForReady();
  await waitForKindReady(page);
  const cursor = wire.cursor();
  await input(page).fill(text);
  await page.keyboard.press('Enter');
  const startedAt = Date.now();
  const remaining = () => Math.max(0, 15_000 - (Date.now() - startedAt));
  const user = await wire.waitForEvent(sessionId, cursor, (event) =>
    event.type === 'user/message' && JSON.stringify(event.data).includes(text), 'submitted message', remaining());
  const turn = Number(user.data?.turn);
  expect(turn).toBeGreaterThan(0);
  const started = await wire.waitForEvent(sessionId, cursor, (event) =>
    event.type === 'turn/start' && event.data?.turn === turn, 'turn/start', remaining());
  // Wait until the model is about to stream: the first page should already contain the
  // registry and cannot rely on a subsequent setup frame to reveal the stop control.
  const registry = await wire.waitForEvent(sessionId, cursor, (event) =>
    event.type === 'tool/registry' && event.seq > Math.max(user.seq, started.seq), 'tool/registry', remaining());
  const stored = await eventsAfter(request, fixture, Math.min(user.seq, started.seq) - 1);
  expect(stored.map((event) => event.seq)).toEqual(expect.arrayContaining([user.seq, started.seq, registry.seq]));
  return { wire, sessionId, connection, turn, cursor, alreadyEnded: stored.some(isEnd(turn)) };
}

type Started = Awaited<ReturnType<typeof start>>;

async function reload(page: Page, { wire, sessionId, connection }: Started, text: string) {
  const previous = Math.max(connection, wire.connection());
  await page.reload();
  expect((await wire.waitForReady(previous)).sessionId).toBe(sessionId);
  await waitForKindReady(page);
  await expect(page.locator('[data-kind="user-bubble"]').filter({ hasText: text })).toBeVisible({ timeout: 10_000 });
}

async function endReason(request: APIRequestContext, fixture: KernelFixture, state: Started) {
  const terminal = await state.wire.waitForEvent(state.sessionId, state.cursor, isEnd(state.turn), 'turn/end');
  const stored = (await eventsAfter(request, fixture, terminal.seq - 1))
    .find((event) => isEnd(state.turn)(event) && event.seq === terminal.seq);
  expect(stored?.data?.reason).toEqual(terminal.data?.reason);
  return stored?.data?.reason;
}

for (const route of ['Esc', '按钮'] as const) {
  test('刷新落在进行中轮：首屏停止按钮在，' + (route === 'Esc' ? '第一下 Esc ' : '点按钮') + '取消这一轮', async ({ page, request }) => {
    const fixture = await startKernelFixture({ slowMs: 6000 });
    try {
      const text = '首屏停止：' + route;
      const state = await start(page, request, fixture, text);
      expect(state.alreadyEnded).toBe(false);
      await reload(page, state, text);
      await expect(stop(page)).toBeVisible({ timeout: 1000 });
      if (route === 'Esc') await page.keyboard.press('Escape');
      else await stop(page).click();
      expect(await endReason(request, fixture, state)).toEqual({ kind: 'aborted', reason: { kind: 'user' } });
      await expect(stop(page)).toHaveCount(0, { timeout: 10_000 });
      await expect(page.getByText('停下了这一轮', { exact: false })).toHaveCount(1);
      await expect(input(page)).toBeEnabled();
    } finally {
      await fixture.close();
    }
  });
}

test('首屏本已结束：不误报 running，停止入口不在、发送入口在', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  try {
    const text = '已经结束的一轮';
    const state = await start(page, request, fixture, text);
    expect(await endReason(request, fixture, state)).toEqual({ kind: 'completed' });
    await reload(page, state, text);
    await expect(page.locator('[data-kind="answer"]').last()).toContainText('（T007 e2e 假回放）', { timeout: 10_000 });
    await expect(stop(page)).toHaveCount(0);
    await expect(send(page)).toBeVisible();
    await expect(input(page)).toBeEnabled();
  } finally {
    await fixture.close();
  }
});

test('刷新落在进行中轮后自然结束：live turn/end 收口，不把首屏旧快照留成 running', async ({ page, request }) => {
  const fixture = await startKernelFixture({ slowMs: 6000 });
  try {
    const text = '首屏快照后自然结束';
    const state = await start(page, request, fixture, text);
    await reload(page, state, text);
    await expect(stop(page)).toBeVisible({ timeout: 1000 });
    expect(await endReason(request, fixture, state)).toEqual({ kind: 'completed' });
    await expect(stop(page)).toHaveCount(0, { timeout: 10_000 });
    await expect(send(page)).toBeVisible();
    await expect(input(page)).toBeEnabled();
  } finally {
    await fixture.close();
  }
});

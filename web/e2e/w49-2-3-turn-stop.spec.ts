import { expect, test, type APIRequestContext } from '@playwright/test';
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

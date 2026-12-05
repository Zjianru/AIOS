import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';
import { waitForKindReady } from './support/kind-ready';

/**
 * D181：停止后放回只认用户手打的消息；排队消息只有引用或 @对象时也不能静默丢掉。
 * 这里排两条（一条只有引用、一条只有 @对象），停止后应各放回成卡片，刷新后还在。
 * 来源判读走消息 origin（用户发送=user），不按 rpcId 猜。
 */

interface LoggedEvent {
  seq: number;
  type: string;
  data?: Record<string, unknown>;
}

/** 折叠 next-turn 队列插入的消息 JSON（两条消息的块都在里面）。 */
function queuedBlocks(events: LoggedEvent[]): string {
  return JSON.stringify(
    events
      .filter((event) => event.type === 'agent/inbox/spliced' && event.data?.target === 'next-turn')
      .flatMap((event) => (event.data?.inserted as unknown[] | undefined) ?? []),
  );
}

async function events(request: APIRequestContext, fixture: KernelFixture): Promise<LoggedEvent[]> {
  const response = await apiPost(request, fixture, { method: 'follow', lastSeq: 0 });
  const body = (await response.json()) as { events?: LoggedEvent[] };
  return body.events ?? [];
}

const input = (page: Page) => page.locator('[data-kind="composer-input"]');

const QUOTE_TEXT = '判重规则写在原始链接上';
const QUOTE_SOURCE_TITLE = '判重报告';
const OBJECT_TITLE = '核对任务清单';

test('排队只有引用和 @对象：停止后放回成卡片，刷新还在', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ slowMs: 6000 });
  try {
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await waitForKindReady(page);
    await input(page).fill('第一句');
    await page.keyboard.press('Enter');
    await expect(page.getByRole('button', { name: '停止', exact: true })).toBeVisible({
      timeout: 15_000,
    });

    // 运行中排两条：一条只有带来源的引用，一条只有 @对象；正文都为空。
    const quoteResponse = await apiPost(request, fixture, {
      method: 'send',
      requestId: 't122-quote-' + String(Date.now()) + '-' + String(Math.random()).slice(2),
      content: '',
      delivery: 'follow-up',
      quotes: [
        {
          text: QUOTE_TEXT,
          source: {
            kind: 'report',
            id: 'report-1',
            title: QUOTE_SOURCE_TITLE,
            version: 2,
            taskId: 'task-1',
          },
        },
      ],
    });
    expect(quoteResponse.ok()).toBeTruthy();
    const objectResponse = await apiPost(request, fixture, {
      method: 'send',
      requestId: 't122-object-' + String(Date.now()) + '-' + String(Math.random()).slice(2),
      content: '',
      delivery: 'follow-up',
      objectRefs: [{ kind: 'task', id: 'task-object-1', title: OBJECT_TITLE, version: 3 }],
    });
    expect(objectResponse.ok()).toBeTruthy();
    await expect
      .poll(
        async () => {
          const queued = queuedBlocks(await events(request, fixture));
          return queued.includes(QUOTE_TEXT) && queued.includes(OBJECT_TITLE);
        },
        { timeout: 20_000 },
      )
      .toBe(true);

    await page.getByRole('button', { name: '停止', exact: true }).click();

    const cards = page.locator('[data-kind="composer-cards"]');
    const quote = cards.locator('[data-kind="quote-card"]');
    await expect(quote).toHaveCount(1, { timeout: 15_000 });
    await expect(quote).toContainText(QUOTE_TEXT);
    await expect(quote.locator('[data-kind="quote-source"]')).toContainText(QUOTE_SOURCE_TITLE);
    const objectRef = cards.locator('[data-kind="attachment-object"][data-object-type="task"]');
    await expect(objectRef).toHaveCount(1, { timeout: 15_000 });
    await expect(objectRef).toContainText(OBJECT_TITLE);
    // 只有卡片回来，不把引用/对象拼成正文。
    await expect(input(page)).toHaveValue('');

    await page.reload();
    const reloaded = page.locator('[data-kind="composer-cards"]');
    await expect(reloaded.locator('[data-kind="quote-card"]')).toHaveCount(1, { timeout: 15_000 });
    await expect(reloaded.locator('[data-kind="quote-card"]')).toContainText(QUOTE_TEXT);
    await expect(
      reloaded.locator('[data-kind="attachment-object"][data-object-type="task"]'),
    ).toHaveCount(1);
    await expect(
      reloaded.locator('[data-kind="attachment-object"][data-object-type="task"]'),
    ).toContainText(OBJECT_TITLE);
    await expect(input(page)).toHaveValue('');
  } finally {
    await fixture.close();
  }
});

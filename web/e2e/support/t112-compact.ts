import { expect, type Page, type APIRequestContext } from '@playwright/test';
import { apiPost, type KernelFixture } from '../service-fixture';

/** Kind 页地址（token 进 query，再跳 #kind）。 */
export const urlOf = (fixture: { baseUrl: string; token: string }) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind';

/** 和页面顶栏同一句的整数百分比。 */
export function percentText(used: number, window: number): string {
  if (!(window > 0) || used <= 0) return '0%';
  const percent = (used / window) * 100;
  if (percent < 1) return '不到 1%';
  return Math.min(100, Math.round(percent)) + '%';
}

export async function eventsOf(request: APIRequestContext, fixture: KernelFixture) {
  const response = await apiPost(request, fixture, { method: 'follow', lastSeq: 0 });
  return (await response.json()).events as {
    type: string;
    seq: number;
    data: Record<string, unknown>;
  }[];
}

export async function sendKindMessage(page: Page, text: string) {
  const answers = page.locator('[data-kind="answer"]');
  const before = await answers.count();
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
  await expect(answers).toHaveCount(before + 1, { timeout: 90_000 });
  await expect(page.getByRole('button', { name: '停止', exact: true })).toHaveCount(0, { timeout: 90_000 });
}

export async function contextOf(page: Page) {
  const rail = page.locator('[data-block="carrying"]');
  const ring = page.locator('[data-kind="context-meter"]');
  return {
    rail,
    ring,
    used: Number(await rail.locator('[data-context-used]').getAttribute('data-context-used')),
    window: Number(await rail.locator('[data-context-window]').getAttribute('data-context-window')),
    percent: (await rail.locator('[data-context-percent]').getAttribute('data-context-percent')) ?? '',
    ringPercent: (await ring.getAttribute('data-context-percent')) ?? '',
  };
}

export async function summaryContext(request: APIRequestContext, fixture: KernelFixture) {
  const events = await eventsOf(request, fixture);
  const summary = [...events].reverse().find((event) => event.type === 'compaction/summary');
  expect(summary).toBeTruthy();
  const context = summary!.data.context as { used: number; window: number } | undefined;
  expect(context, 'summary 要带压缩后 context').toBeTruthy();
  return { events, summary: summary!, context: context! };
}

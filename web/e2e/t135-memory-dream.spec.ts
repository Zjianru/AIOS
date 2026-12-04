import { test, expect, type APIRequestContext } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';
import { formatCost } from '../src/lib/numbers.ts';

/**
 * 记忆 › 做梦：最近一次运行的花费、失败行原话；和监控「做梦」同一笔金额。
 * 只读真服务的 MemoryRead + MonitorSnapshot，页面不自己算价。
 */

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

type MemoryDream = {
  runs: {
    id: string;
    outcome: string;
    error: string;
    model: string;
    effort: string;
    costUsd?: number | null;
    unpriced: boolean;
  }[];
};

async function memoryOf(fixture: KernelFixture, request: APIRequestContext): Promise<MemoryDream> {
  const response = await apiPost(request, fixture, { method: 'memory-read' });
  expect(response.ok()).toBe(true);
  const json = (await response.json()) as { dream: MemoryDream };
  return json.dream;
}

async function dreamRowCost(fixture: KernelFixture, request: APIRequestContext) {
  const response = await apiPost(request, fixture, {
    method: 'monitor-snapshot',
    range: 'month',
    timezone: 'Asia/Shanghai',
  });
  expect(response.ok()).toBe(true);
  const json = (await response.json()) as {
    models: { isDream: boolean; costUsd?: number | null }[];
  };
  return json.models.find((row) => row.isDream)?.costUsd ?? null;
}

test('记忆做梦：最近一次运行显示该次花费，和监控做梦同额；失败行厂商原话', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t135DreamSeed: true });
  try {
    const dream = await memoryOf(fixture, request);
    expect(dream.runs.length).toBeGreaterThanOrEqual(2);
    const latest = dream.runs[0]!;
    const failed = dream.runs.find((run) => run.outcome === 'failed')!;
    expect(latest.outcome).toBe('done');
    expect(latest.costUsd).toBeGreaterThan(0);
    const monitorCost = await dreamRowCost(fixture, request);
    expect(monitorCost).not.toBeNull();
    expect(monitorCost!).toBeCloseTo(latest.costUsd!, 9);

    await page.goto(urlOf(fixture, '#memory'));
    const section = page.locator('#mem-dream');
    await expect(section).toBeVisible({ timeout: 30_000 });
    await section.scrollIntoViewIfNeeded();
    const rows = page.locator('[data-kind="dream-run"]');
    await expect(rows.first()).toBeVisible({ timeout: 20_000 });

    // 最近一次运行卡显示这次花费（和监控「做梦」同一笔）。
    const latestRow = rows.first();
    await expect(latestRow.locator('[data-kind="dream-run-cost"]')).toContainText(
      formatCost(latest.costUsd!, latest.unpriced),
    );
    await expect(latestRow.locator('[data-kind="dream-run-cost"]')).toContainText('本次花费');
    await expect(latestRow.locator('[data-kind="dream-run-model"]')).toContainText(latest.model);

    // 失败行写厂商原话，不改写。
    const failedRow = page
      .locator('[data-kind="dream-run"]')
      .filter({ hasText: failed.model })
      .filter({ hasText: '没跑成' })
      .first();
    await expect(failedRow.locator('[data-kind="dream-run-error"]')).toHaveText(failed.error);
    await expect(failedRow.locator('[data-kind="dream-run-error"]')).toHaveText(
      '400 invalid_request_error: thinking budget 24000 is greater than max_tokens 2048',
    );

    // 同一范围（本月）下，监控做梦卡的金额和这里最近一次一样。
    await page.goto(urlOf(fixture, '#monitor?tab=cost'));
    await expect(page.locator('[data-tab="cost"]')).toBeVisible({ timeout: 30_000 });
    const dreamCardCost = page.locator('[data-kind="dream-card-cost"]');
    await expect(dreamCardCost).toHaveText(
      formatCost(monitorCost!, false),
      { timeout: 30_000 },
    );
  } finally {
    await fixture.close();
  }
});

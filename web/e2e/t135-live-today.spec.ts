import { test, expect, type Page } from '@playwright/test';
import { startKernelFixture } from './service-fixture';

/**
 * T135.14i：实时「今天跑完的」列表固定今天范围，不跟消耗页所选范围；
 * 每行显示该条已有的花费事实（不重算、不汇总）。
 *
 * 读面用 route 固定成两天的任务行，原因：真内核任务库没有 API 把一条任务的
 * endedAt 写到昨天，而本票要证的是「范围切换后页面仍按 endedAt 取今天」和
 * 「行上读 costUsd」，不是范围聚合本身。快照字段形状与真服务一致。
 */

const urlOf = (fixture: { baseUrl: string; token: string }, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

const dayKey = (offset: number) => {
  const date = new Date();
  date.setDate(date.getDate() - offset);
  return date.toLocaleDateString('sv-SE');
};

const startOfToday = () => {
  const date = new Date();
  date.setHours(0, 0, 0, 0);
  return date.getTime();
};

const yesterdayEnd = () => startOfToday() - 3_600_000;

const taskOf = (overrides: Record<string, unknown>) => ({
  taskId: 'task-today',
  title: '今天的任务',
  state: 'closed',
  model: 'deepseek-flash',
  projectId: null,
  attemptId: 1,
  running: false,
  startedAt: Date.now() - 3_600_000,
  endedAt: Math.max(Date.now(), startOfToday() + 1),
  requests: 3,
  inputTokens: 2_000,
  outputTokens: 300,
  costUsd: 0.123,
  unpriced: false,
  toolCalls: 1,
  contextUsed: 1_000,
  contextWindow: 200_000,
  ...overrides,
});

const dayOf = (offset: number, costUsd: number | null, label: string) => ({
  day: dayKey(offset),
  costUsd,
  unpriced: 0,
  inputTokens: 2_000,
  outputTokens: 300,
  requests: 3,
  toolCalls: 1,
  commandCalls: 0,
  groups: [{ projectId: null, label, isDream: false, costUsd, unpriced: 0 }],
});

const todayTask = taskOf({});
const unpricedTask = taskOf({
  taskId: 'task-unpriced',
  title: '今天没价的任务',
  startedAt: Date.now() - 7_200_000,
  endedAt: Math.max(Date.now() - 60_000, startOfToday() + 1),
  costUsd: null,
  unpriced: true,
});
const yesterdayTask = taskOf({
  taskId: 'task-yesterday',
  title: '昨天的任务',
  startedAt: yesterdayEnd() - 600_000,
  endedAt: yesterdayEnd(),
  costUsd: 0.456,
});

const emptyRings = {
  costUsd: 0,
  unpriced: false,
  busyMs: 0,
  requestMs: 0,
  toolMs: 0,
  commandMs: 0,
  tokens: 0,
};

function snapshotOf(range: 'today' | 'last7-days' | 'month', tasks: unknown[], days: unknown[]) {
  return {
    range,
    timezone: 'Asia/Shanghai',
    generatedAt: Date.now(),
    days,
    tasks,
    projects: [],
    models: [],
    tools: [],
    commands: [],
    rings: emptyRings,
    personalRings: emptyRings,
    projectRings: [],
    anomalies: [],
    running: { seats: 2, running: 0, queue: 0, anomalous: 0, tasks: [] },
    queue: [],
  };
}

async function mockMonitor(page: Page) {
  const today = snapshotOf(
    'today',
    [todayTask, unpricedTask],
    [dayOf(0, 12.34, '项目甲')],
  );
  // 消耗页切到近 7 天后读到的快照：任务行里确实还有昨天跑完的那条。
  const last7 = snapshotOf(
    'last7-days',
    [todayTask, unpricedTask, yesterdayTask],
    [dayOf(0, 12.34, '项目甲'), dayOf(1, 0.5, '项目甲'), dayOf(5, 0.2, '项目甲')],
  );
  const month = snapshotOf(
    'month',
    [todayTask, unpricedTask, yesterdayTask],
    Array.from({ length: 8 }, (_, index) => dayOf(index, index === 0 ? 12.34 : 0.2, '项目甲')),
  );
  await page.route('**/api', async (route) => {
    let body: { method?: string; range?: string } = {};
    try {
      body = route.request().postDataJSON() as { method?: string; range?: string };
    } catch {
      // 非 JSON 请求原样放行。
    }
    if (body.method !== 'monitor-snapshot') {
      await route.continue();
      return;
    }
    const response =
      body.range === 'last7-days' ? last7 : body.range === 'month' ? month : today;
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(response),
    });
  });
}

test('实时今天列表：消耗页选非今天范围仍只列今天，逐行读已有花费', async ({ page }) => {
  test.setTimeout(60_000);
  const fixture = await startKernelFixture();
  try {
    await mockMonitor(page);
    await page.goto(urlOf(fixture, '#monitor?tab=cost'));
    await expect(page.locator('[data-tab="cost"]')).toBeVisible({ timeout: 30_000 });

    // 先在消耗页切到近 7 天：这一份快照里确实有昨天的日事实和昨天的任务行。
    await page.getByRole('button', { name: '近 7 天', exact: true }).click();
    await expect(page.locator('[data-kind="cost-day"][data-day="' + dayKey(1) + '"]')).toBeVisible({
      timeout: 20_000,
    });

    await page.locator('[data-tab-key="live"]').click();
    const card = page.locator('[data-kind="live-today-total"]');
    await expect(card).toBeVisible({ timeout: 30_000 });

    const rows = card.locator('[data-kind="live-row"]');
    await expect(rows).toHaveCount(2);
    const todayRow = rows.filter({ hasText: '今天的任务' });
    const unpricedRow = rows.filter({ hasText: '今天没价的任务' });
    await expect(todayRow).toHaveCount(1);
    await expect(unpricedRow).toHaveCount(1);
    // 昨天那条在近 7 天快照里，但不在「今天跑完的」列表。
    await expect(rows.filter({ hasText: '昨天的任务' })).toHaveCount(0);

    // 每行读该条已有的 costUsd；不是日合计，也不是页面另算的数。
    await expect(todayRow.locator('[data-kind="live-row-cost"]')).toHaveText('$0.123');
    await expect(unpricedRow.locator('[data-kind="live-row-cost"]')).toContainText('没采到');
    await expect(card).toContainText('今天花费合计 $12.34');
  } finally {
    await fixture.close();
  }
});

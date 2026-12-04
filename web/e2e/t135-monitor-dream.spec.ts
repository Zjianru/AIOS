import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * 监控 › 消耗的做梦一类：KPI、每日柱、环、模型排行、做梦卡；在跑的今天合计含做梦一次。
 * 金额来自真服务的 MonitorSnapshot；页面只显示读面。
 */

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

function formatUsd(value: number | null | undefined, partial = false): string {
  if (value == null) return '没采到';
  const text = value >= 100 ? value.toFixed(0) : value >= 1 ? value.toFixed(2) : value.toFixed(3);
  return '$' + text + (partial ? '+' : '');
}

type Snapshot = {
  range: string;
  days: {
    day: string;
    costUsd?: number | null;
    unpriced: number;
    groups: {
      label: string;
      projectId?: string | null;
      isDream: boolean;
      costUsd?: number | null;
      unpriced: number;
    }[];
  }[];
  models: {
    key: string;
    label: string;
    isKind: boolean;
    isDream: boolean;
    requests: number;
    costUsd?: number | null;
  }[];
  rings: { costUsd?: number | null };
  personalRings?: { costUsd?: number | null };
  projectRings?: { rings: { costUsd?: number | null } }[];
};

async function snapshotOf(
  fixture: KernelFixture,
  request: APIRequestContext,
  range: 'today' | 'month' = 'today',
): Promise<Snapshot> {
  const response = await apiPost(request, fixture, { method: 'monitor-snapshot', range, timezone: 'Asia/Shanghai' });
  expect(response.ok()).toBe(true);
  return (await response.json()) as Snapshot;
}

async function sendHello(page: Page, fixture: KernelFixture) {
  await page.goto(urlOf(fixture, '#kind'));
  await expect(page.locator('[data-kind="model-picker"]')).toContainText(/DeepSeek V4/, { timeout: 30_000 });
  await page.getByPlaceholder('和 Kind 说…').fill('记一句今天的事');
  await page.getByRole('button', { name: '发送', exact: true }).click();
  await expect(page.getByText('（T007 e2e 假回放）').last()).toBeVisible({ timeout: 60_000 });
}

test('监控消耗：KPI/每日柱/环/模型排行/做梦卡都有做梦，金额和读面一致', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t135DreamSeed: true });
  try {
    await sendHello(page, fixture);
    await expect
      .poll(async () => {
        const snapshot = await snapshotOf(fixture, request);
        return snapshot.models.some((row) => row.isDream);
      }, { timeout: 30_000 })
      .toBe(true);

    const snapshot = await snapshotOf(fixture, request);
    const dreamRow = snapshot.models.find((row) => row.isDream);
    expect(dreamRow, '模型排行里的做梦行').toBeTruthy();
    expect(dreamRow!.key).toBe('deepseek-flash');
    const dreamCost = dreamRow!.costUsd ?? null;
    expect(dreamCost).toBeGreaterThan(0);
    const dreamGroups = snapshot.days.flatMap((day) => day.groups).filter((group) => group.isDream);
    expect(dreamGroups.length).toBeGreaterThan(0);
    expect(dreamGroups.reduce((sum, group) => sum + (group.costUsd ?? 0), 0)).toBeCloseTo(dreamCost!, 9);

    await page.goto(urlOf(fixture, '#monitor?tab=cost'));
    await expect(page.locator('[data-tab="cost"]')).toBeVisible({ timeout: 30_000 });

    // KPI：其中 Kind 对话 x · 做梦 y。
    const spendKpi = page.locator('[data-kind="kpis"] [data-kind="kpi"]').filter({ hasText: '花费' });
    await expect(spendKpi).toContainText('其中 Kind 对话');
    await expect(spendKpi).toContainText('· 做梦 ' + formatUsd(dreamCost));

    // 每日柱：做梦一色 + 图例；柱注写压缩/看图算进触发它的对话或任务。
    await expect(page.locator('[data-kind="cost-daily"] [data-project-id="dream"]').first()).toBeVisible();
    await expect(page.locator('[data-kind="cost-daily"]')).toContainText('做梦');
    await expect(page.getByText('压缩、看图算进触发它的对话或任务').first()).toBeVisible();

    // 钱花在哪：环里有做梦这一片。
    const moneyRing = page.locator('[data-kind="donut"]').filter({ hasText: '钱花在哪' });
    await expect(moneyRing).toContainText('做梦');

    // 模型排行：「… · 做梦」一行，金额同读面。
    const modelCard = page.locator('section').filter({ hasText: '模型' }).filter({ hasText: '请求次数 · 花费' }).first();
    const dreamRank = modelCard.locator('[data-kind="rank-row"]').filter({ hasText: '做梦' });
    await expect(dreamRank).toBeVisible();
    await expect(dreamRank).toContainText('做梦');
    await expect(dreamRank).toContainText(formatUsd(dreamCost));

    // 做梦卡：范围内金额。
    const dreamCard = page.locator('[data-kind="dream-card"]');
    await expect(dreamCard).toBeVisible();
    await expect(dreamCard.locator('[data-kind="dream-card-cost"]')).toHaveText(formatUsd(dreamCost));

    // 故意把读面的做梦金额改成 9.99：页面显示读面值，不自己按 0.15 重算。
    await page.route('**/api', async (route) => {
      let call: { method?: string } = {};
      try {
        call = JSON.parse(route.request().postData() ?? '{}') as typeof call;
      } catch {
        call = {};
      }
      if (call.method !== 'monitor-snapshot') {
        await route.continue();
        return;
      }
      const response = await route.fetch();
      const json = (await response.json()) as Snapshot;
      for (const day of json.days) {
        for (const group of day.groups) {
          if (group.isDream) group.costUsd = 9.99;
        }
      }
      for (const row of json.models) {
        if (row.isDream) row.costUsd = 9.99;
      }
      if (json.rings) json.rings.costUsd = 9.99;
      if (json.personalRings) json.personalRings.costUsd = 9.99;
      for (const project of json.projectRings ?? []) project.rings.costUsd = 9.99;
      await route.fulfill({ response, json });
    });
    await page.reload();
    await expect(page.locator('[data-tab="cost"]')).toBeVisible({ timeout: 30_000 });
    const fakeDream = formatUsd(9.99);
    await expect(
      page.locator('[data-kind="kpis"] [data-kind="kpi"]').filter({ hasText: '花费' }),
    ).toContainText('· 做梦 ' + fakeDream);
    await expect(page.locator('[data-kind="dream-card"]').locator('[data-kind="dream-card-cost"]')).toHaveText(fakeDream);
    await expect(
      page.locator('[data-kind="rank-row"]').filter({ hasText: '做梦' }),
    ).toContainText(fakeDream);
    await expect(page.locator('[data-tab="cost"]')).not.toContainText(formatUsd(dreamCost));

    // 点进记忆页。
    await page.locator('[data-kind="dream-card"]').click();
    await expect(page.locator('#mem-dream')).toBeVisible({ timeout: 20_000 });
  } finally {
    await fixture.close();
  }
});

test('在跑的今天合计含做梦且只算一次：等于今天读面合计，也等于分项相加', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t135DreamSeed: true });
  try {
    await sendHello(page, fixture);
    const snapshot = await snapshotOf(fixture, request);
    const today = new Date().toLocaleDateString('sv-SE');
    const day = snapshot.days.find((row) => row.day === today);
    expect(day, '今天的日事实').toBeTruthy();
    const groupSum = day!.groups.reduce((sum, group) => sum + (group.costUsd ?? 0), 0);
    const dreamCost = snapshot.models.find((row) => row.isDream)?.costUsd ?? 0;
    const kindCost = day!.groups
      .filter((group) => group.label === 'Kind 对话')
      .reduce((sum, group) => sum + (group.costUsd ?? 0), 0);
    // 读面的今天合计已经含做梦：等于分项相加，也等于全站环。
    expect(day!.costUsd ?? 0).toBeCloseTo(groupSum, 9);
    expect(groupSum).toBeCloseTo(kindCost + dreamCost, 9);
    expect(snapshot.rings.costUsd ?? 0).toBeCloseTo(day!.costUsd ?? 0, 9);

    await page.goto(urlOf(fixture, '#monitor?tab=live'));
    const total = page.locator('[data-kind="live-today-total"]');
    await expect(total).toBeVisible({ timeout: 30_000 });
    await expect(total).toContainText('今天花费合计');
    await expect(total).toContainText(formatUsd(day!.costUsd ?? null, day!.unpriced > 0));
    // 分项只加一次：Kind + 做梦 就是显示的那一个数。
    await expect(total).not.toContainText(formatUsd((kindCost + dreamCost) * 2, false));
  } finally {
    await fixture.close();
  }
});

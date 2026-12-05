import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';
import { seedT135LiveTruth } from './fixtures/t135-live-truth-seed.mjs';

/**
 * T135.14m：「今天跑完的」名单/金额不跟消耗页所选范围。
 *
 * 真服务 + 真任务库：跨日关闭（会话全在昨天）、无采样关闭、今天停止、今天失败、昨天关闭五类都在
 * 任务库里；成员按 work 正式任务事实（stage=closed、closed_at 今天、非取消）现算，行金额按
 * task-read 头部的任务用量现算。页面不替换 monitor-snapshot 回包。
 */

const urlOf = (fixture: { baseUrl: string; token: string }, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

const timezone = Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';

const startOfToday = () => {
  const date = new Date();
  date.setHours(0, 0, 0, 0);
  return date.getTime();
};

interface WorkTask {
  id: string;
  title: string;
  stage: string;
  projectId?: string | null;
  attempts: number;
  closedAt?: number | null;
  cancelledAt?: number | null;
}

interface TaskUsage {
  tokens: number;
  costCents?: number | null;
  costUnknown: number;
  busyMs: number;
}

interface TaskReadBody {
  task: { id: string; usage?: TaskUsage | null };
  events: { time: number; type: string }[];
}

const TITLES = {
  crossDay: '跨日完成的任务',
  today: '今天完成的任务',
  noSample: '没有采样的任务',
  stopped: '停掉的任务',
  failed: '失败的任务',
  yesterday: '昨天完成的任务',
} as const;

async function workOf(request: APIRequestContext, fixture: KernelFixture): Promise<WorkTask[]> {
  const response = await apiPost(request, fixture, { method: 'work' });
  expect(response.ok(), 'work 读面').toBeTruthy();
  return ((await response.json()) as { tasks: WorkTask[] }).tasks;
}

async function readOf(
  request: APIRequestContext,
  fixture: KernelFixture,
  taskId: string,
): Promise<TaskReadBody> {
  const response = await apiPost(request, fixture, { method: 'task-read', taskId });
  expect(response.ok(), 'task-read ' + taskId).toBeTruthy();
  return (await response.json()) as TaskReadBody;
}

function costText(usage: TaskUsage | null | undefined): string {
  if (!usage || usage.costCents == null) return '没采到';
  const usd = usage.costCents / 100;
  const text = usd >= 100 ? usd.toFixed(0) : usd >= 1 ? usd.toFixed(2) : usd.toFixed(3);
  return '$' + text + (usage.costUnknown > 0 ? '+' : '');
}

function byTitle(tasks: WorkTask[], title: string): WorkTask {
  const task = tasks.find((item) => item.title === title);
  expect(task, '任务事实里有「' + title + '」').toBeTruthy();
  return task as WorkTask;
}

const rowsOf = (page: Page) =>
  page.locator('[data-kind="live-today-total"] [data-kind="live-row"]');

async function openLive(page: Page, fixture: KernelFixture, query = '') {
  await page.goto(urlOf(fixture, '#monitor?tab=live' + query));
  await expect(page.locator('[data-tab="live"]')).toBeVisible({ timeout: 30_000 });
  await expect(page.locator('[data-kind="live-today-total"]')).toBeVisible({ timeout: 30_000 });
}

async function expectRows(
  page: Page,
  expected: { id: string; title: string; cost: string }[],
) {
  const rows = rowsOf(page);
  await expect(rows).toHaveCount(expected.length, { timeout: 30_000 });
  for (const item of expected) {
    const row = rows.filter({ hasText: item.title });
    await expect(row, item.title + ' 只出现一行').toHaveCount(1);
    await expect(row.locator('[data-kind="live-row-cost"]'), item.title + ' 的行金额').toContainText(
      item.cost,
      { timeout: 20_000 },
    );
    await expect(row).toHaveAttribute('data-task-id', item.id);
  }
}

/** 只取名单与行金额：标题、任务 id、花费文字；顺序另比。 */
async function listOf(page: Page) {
  return rowsOf(page).evaluateAll((rows) =>
    rows.map((row) => ({
      id: row.getAttribute('data-task-id') ?? '',
      title: (row.querySelector('span')?.textContent ?? '').trim(),
      cost: (row.querySelector('[data-kind="live-row-cost"]')?.textContent ?? '').trim(),
    })),
  );
}

async function stableList(page: Page) {
  return (await listOf(page)).sort((left, right) => left.id.localeCompare(right.id));
}

async function switchRange(page: Page, label: string, range: string) {
  await page.locator('[data-tab-key="cost"]').click();
  await expect(page.locator('[data-tab="cost"]')).toBeVisible({ timeout: 20_000 });
  const button = page.getByRole('button', { name: label, exact: true });
  const landed = page.waitForResponse((response) => {
    if (!response.url().endsWith('/api') || response.request().method() !== 'POST') return false;
    try {
      const body = response.request().postDataJSON() as { method?: string; range?: string };
      return body.method === 'monitor-snapshot' && body.range === range;
    } catch {
      return false;
    }
  });
  await button.click();
  await expect(button).toHaveClass(/bg-active/);
  await landed;
  await page.locator('[data-tab-key="live"]').click();
  await expect(page.locator('[data-tab="live"]')).toBeVisible({ timeout: 20_000 });
}

test('实时今天名单按正式任务事实：跨日/无采样列出，停止/失败/昨天不列，切消耗范围名单金额不变', async ({ page, request }) => {
  test.setTimeout(180_000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture({ realCatalog: true });
  try {
    // 真任务库在 serve 起后落盘，再重启同一个数据目录让内核读新库（不换页面回包）。
    await seedT135LiveTruth(fixture.dataDir);
    await fixture.restart();

    const todayStart = startOfToday();
    const tasks = await workOf(request, fixture);
    const cross = byTitle(tasks, TITLES.crossDay);
    const today = byTitle(tasks, TITLES.today);
    const noSample = byTitle(tasks, TITLES.noSample);
    const stopped = byTitle(tasks, TITLES.stopped);
    const failed = byTitle(tasks, TITLES.failed);
    const yesterday = byTitle(tasks, TITLES.yesterday);

    // 正式任务事实：完成 = closed，日期 = closed_at；停止/失败停在待补足条件，昨天关闭不在今天。
    expect(cross.stage).toBe('closed');
    expect(cross.closedAt ?? 0).toBeGreaterThanOrEqual(todayStart);
    expect(today.stage).toBe('closed');
    expect(today.closedAt ?? 0).toBeGreaterThanOrEqual(todayStart);
    expect(noSample.stage).toBe('closed');
    expect(noSample.closedAt ?? 0).toBeGreaterThanOrEqual(todayStart);
    expect(stopped.stage).toBe('needs_conditions');
    expect(stopped.closedAt ?? null).toBeNull();
    expect(failed.stage).toBe('needs_conditions');
    expect(failed.closedAt ?? null).toBeNull();
    expect(yesterday.stage).toBe('closed');
    expect(yesterday.closedAt ?? 0).toBeLessThan(todayStart);

    // 跨日那条：正式用量有金额，但会话事件全在昨天。
    const crossRead = await readOf(request, fixture, cross.id);
    expect(crossRead.task.usage?.costCents ?? 0).toBeGreaterThan(0);
    expect(crossRead.events.length).toBeGreaterThan(0);
    for (const event of crossRead.events) expect(event.time).toBeLessThan(todayStart);
    const todayRead = await readOf(request, fixture, today.id);
    const noSampleRead = await readOf(request, fixture, noSample.id);
    expect(noSampleRead.task.usage?.costCents ?? null).toBeNull();
    expect(noSampleRead.events).toHaveLength(0);
    const stoppedRead = await readOf(request, fixture, stopped.id);
    expect(stoppedRead.task.usage?.costCents ?? 0).toBeGreaterThan(0);

    // 反证：今天快照会丢跨日/无采样，却带着今天停止/失败的两条；页面不能拿它当名单。
    const todaySnapshotResponse = await apiPost(request, fixture, {
      method: 'monitor-snapshot',
      range: 'today',
      timezone,
    });
    const todaySnapshot = (await todaySnapshotResponse.json()) as {
      tasks: { taskId: string; state: string; costUsd?: number | null }[];
    };
    const snapshotIds = todaySnapshot.tasks.map((item) => item.taskId);
    expect(snapshotIds).not.toContain(cross.id);
    expect(snapshotIds).not.toContain(noSample.id);
    expect(snapshotIds).toContain(stopped.id);
    expect(snapshotIds).toContain(failed.id);

    const crossCost = costText(crossRead.task.usage);
    const todayCost = costText(todayRead.task.usage);
    expect(crossCost).not.toBe('没采到');
    expect(todayCost).not.toBe('没采到');

    // 项目范围：只列这个项目今天关闭的跨日任务。
    expect(cross.projectId).toBeTruthy();
    await openLive(page, fixture, '&p=' + encodeURIComponent(cross.projectId as string));
    const projectExpected = [
      { id: cross.id, title: TITLES.crossDay, cost: crossCost },
    ];
    await expectRows(page, projectExpected);
    const projectBaseline = await stableList(page);
    await switchRange(page, '近 7 天', 'last7-days');
    await expectRows(page, projectExpected);
    expect(await stableList(page)).toEqual(projectBaseline);
    await switchRange(page, '本月', 'month');
    await expectRows(page, projectExpected);
    expect(await stableList(page)).toEqual(projectBaseline);

    // 个人范围：无采样今天关闭的照实列出（没采到），今天关闭的照实给金额；停止/昨天不出现。
    await openLive(page, fixture, '&p=personal');
    const personalExpected = [
      { id: noSample.id, title: TITLES.noSample, cost: '没采到' },
      { id: today.id, title: TITLES.today, cost: todayCost },
    ];
    await expectRows(page, personalExpected);
    const personalBaseline = await stableList(page);
    await switchRange(page, '今天', 'today');
    await expectRows(page, personalExpected);
    expect(await stableList(page)).toEqual(personalBaseline);
    await switchRange(page, '近 7 天', 'last7-days');
    await expectRows(page, personalExpected);
    expect(await stableList(page)).toEqual(personalBaseline);

    // 全部范围：三条今天关闭都在；停止/失败/昨天都不以「完成」出现。
    await openLive(page, fixture);
    const allExpected = [
      { id: cross.id, title: TITLES.crossDay, cost: crossCost },
      { id: today.id, title: TITLES.today, cost: todayCost },
      { id: noSample.id, title: TITLES.noSample, cost: '没采到' },
    ];
    await expectRows(page, allExpected);
    const allBaseline = await stableList(page);
    await switchRange(page, '本月', 'month');
    await expectRows(page, allExpected);
    expect(await stableList(page)).toEqual(allBaseline);
    await switchRange(page, '今天', 'today');
    await expectRows(page, allExpected);
    expect(await stableList(page)).toEqual(allBaseline);
    await expect(rowsOf(page).filter({ hasText: TITLES.stopped })).toHaveCount(0);
    await expect(rowsOf(page).filter({ hasText: TITLES.failed })).toHaveCount(0);
    await expect(rowsOf(page).filter({ hasText: TITLES.yesterday })).toHaveCount(0);

    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

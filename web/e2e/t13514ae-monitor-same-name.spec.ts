//! T135.14ae：真内核里项目名撞「Kind 对话」时，监控消耗仍按 projectId 分开。
//!
//! 真 serve + 真任务库/会话日志/监控快照；页面只显示读面。截图同时作 D190 走查
//! （1440/640，无新增布局）。
import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

const TITLE = '用 bash 看一下 hello.txt 再改判重';
const USER_TEXT = '用 bash 看一下 hello.txt 再改判重';

type AnyJson = Record<string, any>;

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

function formatUsd(value: number | null | undefined, partial = false): string {
  if (value == null) return '没采到';
  const text = value >= 100 ? value.toFixed(0) : value >= 1 ? value.toFixed(2) : value.toFixed(3);
  return '$' + text + (partial ? '+' : '');
}

async function call<T = AnyJson>(
  fixture: KernelFixture,
  request: APIRequestContext,
  body: unknown,
): Promise<T> {
  const response = await apiPost(request, fixture, body as AnyJson);
  if (!response.ok()) throw new Error(await response.text());
  return (await response.json()) as T;
}

async function sendKind(page: Page, text: string) {
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
}

interface Snapshot {
  days: {
    day: string;
    groups: {
      projectId?: string | null;
      label: string;
      isDream: boolean;
      costUsd?: number | null;
      unpriced: number;
    }[];
  }[];
  tasks: { taskId: string; projectId?: string | null; costUsd?: number | null }[];
}

async function snapshotOf(
  fixture: KernelFixture,
  request: APIRequestContext,
): Promise<Snapshot> {
  return call<Snapshot>(fixture, request, {
    method: 'monitor-snapshot',
    range: 'today',
    timezone: 'Asia/Shanghai',
  });
}

test('监控同名项目：真内核里项目叫「Kind 对话」也不被算进 Kind（D190 1440/640）', async ({
  page,
  request,
}) => {
  test.setTimeout(300_000);
  const fixture = await startKernelFixture({ t030: 'bash' });
  try {
    // bash 任务要开执行开关；这只影响接下来派的任务。
    await call(fixture, request, { method: 'settings-update', bash: true });
    // 把价抬高到读面能按美分区分（字面价照旧走连接事实），不然 3 位小数都显示 $0.000。
    await call(fixture, request, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: fixture.fakeEndpoint,
      model: 'deepseek-flash',
      preset: 'deepseek',
      models: [{ id: 'deepseek-flash', priceInput: 1_000_000, priceOutput: 1_000_000 }],
    });

    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.getByPlaceholder('和 Kind 说…')).toBeVisible({ timeout: 30_000 });
    await sendKind(page, USER_TEXT);
    await expect(page.locator('[data-kind="task-result"][data-state="review"]').first()).toBeVisible({
      timeout: 120_000,
    });
    await expect(page.getByRole('button', { name: '停止', exact: true })).toHaveCount(0, {
      timeout: 120_000,
    });

    const work = await call<{ tasks: { id: string; title: string }[] }>(fixture, request, {
      method: 'work',
    });
    const task = work.tasks.find((item) => item.title === TITLE);
    expect(task, '真任务在 work 快照里').toBeTruthy();

    const created = await call<{ project: { id: string } }>(fixture, request, {
      method: 'project_create',
      name: 'Kind 对话',
      goal: '同名项目监控',
    });
    const projectId = created.project.id;
    await call(fixture, request, {
      method: 'task_set_project',
      taskId: task!.id,
      projectId,
    });

    // 等这个项目的任务用量和 Kind 用量都进同一份监控读面。
    let projectGroup: Snapshot['days'][number]['groups'][number] | undefined;
    let kindGroup: Snapshot['days'][number]['groups'][number] | undefined;
    await expect
      .poll(
        async () => {
          const snapshot = await snapshotOf(fixture, request);
          const groups = snapshot.days.flatMap((day) => day.groups);
          projectGroup = groups.find(
            (group) => group.projectId === projectId && group.label === 'Kind 对话',
          );
          kindGroup = groups.find(
            (group) => !group.projectId && !group.isDream && group.label === 'Kind 对话',
          );
          return Boolean(
            projectGroup && (projectGroup.costUsd ?? 0) > 0 && kindGroup && (kindGroup.costUsd ?? 0) > 0,
          );
        },
        { timeout: 60_000 },
      )
      .toBe(true);

    const snapshot = await snapshotOf(fixture, request);
    const groups = snapshot.days.flatMap((day) => day.groups);
    const projectCost = groups
      .filter((group) => group.projectId === projectId && !group.isDream)
      .reduce((sum, group) => sum + (group.costUsd ?? 0), 0);
    const kindCost = groups
      .filter((group) => !group.projectId && !group.isDream && group.label === 'Kind 对话')
      .reduce((sum, group) => sum + (group.costUsd ?? 0), 0);
    expect(projectCost, '同名项目有自己的花费').toBeGreaterThan(0);
    expect(kindCost, '真 Kind 对话也有花费').toBeGreaterThan(0);
    expect(projectCost).not.toBeCloseTo(kindCost, 9);

    await page.goto(urlOf(fixture, '#monitor?tab=cost'));
    await expect(page.locator('[data-tab="cost"]')).toBeVisible({ timeout: 30_000 });
    const spendKpi = page
      .locator('[data-kind="kpis"] [data-kind="kpi"]')
      .filter({ hasText: '花费' });
    await expect(spendKpi).toContainText('其中 Kind 对话 ' + formatUsd(kindCost));
    expect(formatUsd(kindCost)).not.toBe(formatUsd(projectCost + kindCost));

    const today = new Date().toLocaleDateString('sv-SE');
    const todayBar = page.locator('[data-kind="cost-day"][data-day="' + today + '"]');
    await expect(todayBar).toHaveCount(1);
    await expect(
      todayBar.locator('[data-kind="cost-bar-group"][data-project-id="' + projectId + '"]'),
    ).toHaveAttribute('title', /Kind 对话 \$/);
    await expect(
      todayBar.locator('[data-kind="cost-bar-group"][data-project-id="kind"]'),
    ).toHaveAttribute('title', /Kind 对话 \$/);

    // 选这个同名项目：只算 projectId 命中的组；真 Kind 和做梦不进筛选。
    await page.locator('[data-kind="monitor-project-tag"][data-project="' + projectId + '"]').click();
    await expect(page.locator('[data-kind="project-scope-note"]')).toHaveText(
      '选了项目时，每天的花费、排行、在忙和时间环都只算这个项目。',
    );
    await expect(spendKpi).toContainText(formatUsd(projectCost));
    await expect(spendKpi).not.toContainText('其中 Kind 对话');
    await expect(
      page.locator('[data-kind="cost-day"] [data-kind="cost-bar-group"][data-project-id="filter"]'),
    ).toHaveAttribute('title', '这个项目 ' + formatUsd(projectCost));
    await expect(
      page.locator('[data-kind="cost-bar-group"][data-project-id="kind"]'),
    ).toHaveCount(0);

    // D190：1440/640 两档走查，页面只显示读面，没有新增布局或按钮。
    await page.setViewportSize({ width: 1440, height: 1100 });
    await page.goto(urlOf(fixture, '#monitor?tab=cost'));
    await expect(page.locator('[data-kind="kpis"]')).toBeVisible({ timeout: 30_000 });
    await page.screenshot({ path: 'test-results/t13514ae-d190-monitor-1440.png' });
    await page.setViewportSize({ width: 640, height: 900 });
    await page.goto(urlOf(fixture, '#monitor?tab=cost'));
    await expect(page.locator('[data-kind="kpis"]')).toBeVisible({ timeout: 30_000 });
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth,
    );
    expect(overflow, '640 宽没有横向溢出').toBeLessThanOrEqual(1);
    await page.screenshot({ path: 'test-results/t13514ae-d190-monitor-640.png' });
  } finally {
    await fixture.close();
  }
});

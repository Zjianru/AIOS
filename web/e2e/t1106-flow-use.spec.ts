//! T110.6 用流程（真内核 + 假模型流）：
//! Kind 读流程 → 照图用 task_graph_propose 建图 → 卡上可核 → 流程页在跑 +1 → 项目页右栏 →
//! 两步都完成后在跑 0、用过 1、「上次运行」和「在途/这周交出」都从任务推。
import { writeFile } from 'node:fs/promises';
import { expect, test } from '@playwright/test';
import type { Page, TestInfo } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';
import type { KernelFixture } from './service-fixture';
import { T1106_FLOW, T1106_PROJECT } from './fixtures/t1106-seed.mjs';

const pageErrors = new WeakMap<Page, string[]>();

test.beforeEach(async ({ page }) => {
  pageErrors.set(page, []);
  page.on('pageerror', (error) => pageErrors.get(page)!.push(error.message));
});

test.afterEach(async ({ page }) => {
  expect(pageErrors.get(page) ?? []).toEqual([]);
});

const urlOf = (fixture: KernelFixture, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

interface WorkTask {
  id: string;
  title: string;
  parent?: string;
  stage: string;
  version: number;
  latest?: { reportId?: string; state?: string; summary?: string };
}

async function workTasks(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
): Promise<WorkTask[]> {
  const response = await apiPost(request, fixture, { method: 'work' });
  expect(response.ok()).toBeTruthy();
  return ((await response.json()) as { tasks: WorkTask[] }).tasks;
}

async function acceptTask(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  task: WorkTask,
): Promise<void> {
  expect(task.latest?.reportId).toBeTruthy();
  const response = await apiPost(request, fixture, {
    method: 'task-accept-many',
    picks: [{ taskId: task.id, reportId: task.latest!.reportId, version: task.version }],
  });
  expect(response.ok(), await response.text()).toBeTruthy();
}

interface TaskHeader {
  task: {
    id: string;
    title: string;
    parentId?: string | null;
    flow?: { flowId: string; flowName: string; version: number; stepId?: string | null; stepName?: string | null } | null;
    flowResult?: { outcome: string; reason: string } | null;
  };
}

async function taskHeader(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  taskId: string,
): Promise<TaskHeader['task']> {
  const response = await apiPost(request, fixture, { method: 'task-read', taskId });
  expect(response.ok()).toBeTruthy();
  return ((await response.json()) as TaskHeader).task;
}

async function sendKind(page: Page, text: string): Promise<void> {
  const input = page.getByPlaceholder('和 Kind 说…');
  await expect(input).toBeVisible({ timeout: 20_000 });
  await input.fill(text);
  await page.getByRole('button', { name: '发送' }).click();
}

/** 截图 + 页面原文（L49 的原型对照要能读文字，不只看图）。 */
async function shot(
  page: Page,
  testInfo: TestInfo,
  name: string,
  scope = page.locator('body'),
): Promise<void> {
  await scope.screenshot({ path: testInfo.outputPath(name + '.png') });
  await writeFile(testInfo.outputPath(name + '.txt'), (await scope.innerText()) + '\n', 'utf8');
}

test('用流程：Kind 照图建图、在跑 +1、项目页两行、完成后 0/1/上次运行', async ({
  page,
  request,
}, testInfo) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t1106: 'use-flow' });
  try {
    // 1. Kind 读流程 + 检查，照图建图并出确认卡；卡上每步的来源/谁做/等谁都可核。
    await page.goto(urlOf(fixture, '#kind'));
    await sendKind(page, '把内容运营用到市场研究项目上');
    const card = page.locator('[data-kind="confirm-card"]').last();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card).toContainText('内容运营');
    await expect(card).toContainText('第 1 版');
    await expect(card).toContainText('市场研究');
    await expect(card).toContainText('来自流程「内容运营」第 1 版 › 「收集」');
    await expect(card).toContainText('来自流程「内容运营」第 1 版 › 「复核」');
    await expect(card).toContainText('等：收集');
    await expect(card).toContainText('确认并开跑');
    await shot(page, testInfo, '00-kind-card', card);
    await card.getByRole('button', { name: '确认' }).click();

    // 2. 确认后建出两张步骤任务，来源写在任务上（总任务记实例来源，子任务记步骤）。
    let children: WorkTask[] = [];
    await expect
      .poll(
        async () => {
          children = (await workTasks(request, fixture)).filter((task) =>
            ['收集', '复核'].includes(task.title),
          );
          return children.length;
        },
        { timeout: 60_000 },
      )
      .toBe(2);
    const collect = children.find((task) => task.title === '收集')!;
    const review = children.find((task) => task.title === '复核')!;
    const collectHeader = await taskHeader(request, fixture, collect.id);
    expect(collectHeader.flow).toMatchObject({
      flowId: T1106_FLOW,
      flowName: '内容运营',
      version: 1,
      stepId: 'c1',
      stepName: '收集',
    });
    const rootHeader = await taskHeader(request, fixture, rootOf(children)!);
    expect(rootHeader.flow?.stepId ?? null).toBeNull();
    expect((review.parent ?? null) === (collect.parent ?? null)).toBeTruthy();

    // 3. 流程页在跑 +1；项目页右栏两行。
    await page.goto(urlOf(fixture, '#flow'));
    const row = page.locator('[data-kind="flow-row"]', { hasText: '内容运营' });
    await expect(row).toBeVisible({ timeout: 20_000 });
    await expect(row).toContainText('在跑 1 轮');
    await expect(row).toContainText('用过 0 次');
    await shot(page, testInfo, '01-flow-list-running', row);

    await page.goto(urlOf(fixture, '#project:' + T1106_PROJECT));
    const flows = page.locator('[data-kind="carry-flows"]');
    await expect(flows).toHaveAttribute('data-project-flows', '1', { timeout: 20_000 });
    await expect(flows).toContainText('1 个');
    await expect(flows).toContainText('内容运营');
    const roles = page.locator('[data-kind="carry-roles"]');
    await expect(roles).toHaveAttribute('data-project-roles', '0');
    await expect(roles).toContainText('没有');
    await shot(page, testInfo, '02-project-carries', page.locator('[data-kind="project-carries"]'));

    // 点右栏进流程页只看这个项目。
    await flows.click();
    await expect(page).toHaveURL(/flow\?p=p-t1106/);
    await expect(page.locator('[data-kind="flow-filter"]')).toContainText('只看：项目「市场研究」');

    // 4. 两步都报 ready 并接受：在跑 0、用过 +1。
    await expect
      .poll(
        async () =>
          (await workTasks(request, fixture)).filter(
            (task) => ['收集', '复核'].includes(task.title) && task.latest?.state === 'ready',
          ).length,
        { timeout: 60_000 },
      )
      .toBe(2);
    const ready = (await workTasks(request, fixture)).filter((task) =>
      ['收集', '复核'].includes(task.title),
    );
    for (const task of ready) await acceptTask(request, fixture, task);

    await page.goto(urlOf(fixture, '#flow'));
    const doneRow = page.locator('[data-kind="flow-row"]', { hasText: '内容运营' });
    await expect(doneRow).toContainText('没有在跑', { timeout: 30_000 });
    await expect(doneRow).toContainText('用过 1 次');
    await shot(page, testInfo, '03-flow-list-done', doneRow);

    // 5. 实例态：一轮已完成；在途 0、这周交出 2 件；上次运行是任务交出的摘要。
    await doneRow.click();
    await expect(page.locator('[data-flow-editor]')).toContainText('内容运营', { timeout: 20_000 });
    await page.locator('[data-kind="flow-tab-instances"]').click();
    const instance = page.locator('[data-kind="flow-instance"]');
    await expect(instance).toHaveCount(1);
    await expect(instance).toHaveAttribute('data-state', 'done');
    await expect(instance).toContainText('已完成');
    await expect(page.locator('[data-kind="flow-values"]')).toContainText('这周交出');
    await expect(page.locator('[data-kind="flow-values"]')).toContainText('2');
    await expect(page.locator('[data-kind="flow-values"]')).toContainText('在途');
    await shot(page, testInfo, '04-instance-and-counts', page.locator('[data-flow-editor]'));

    await page.locator('[data-kind="flow-node"]', { hasText: '收集' }).first().click();
    const panel = page.locator('[data-step-panel]');
    await panel.getByRole('tab', { name: '上次运行' }).click();
    const lastRun = page.locator('[data-kind="last-run"]');
    await expect(lastRun).toBeVisible();
    await expect(lastRun).toContainText('交出');
    await expect(lastRun).toContainText('判重用的是原始链接');
    await expect(lastRun).toContainText('还没记走哪条。');
    await shot(page, testInfo, '05-last-run', lastRun);
  } finally {
    await fixture.close();
  }
});

function rootOf(tasks: WorkTask[]): string | undefined {
  return tasks.find((task) => task.parent)?.parent;
}

//! T110.9 补 8：D149 全站「← 来处」和 ⌘[。
//! 项目页点任务、任务页点角色都记一步；连按两次 ⌘[ 回到项目页；侧栏点走是另起一头。
import { expect, test } from '@playwright/test';
import type { Page } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';
import type { KernelFixture } from './service-fixture';

const ROLE = {
  color: '#7C5CF5',
  summary: '查竞品定价，写对比表',
  responsible: '公开定价的收集和核对',
  how: '先找一手页面',
  selfCheck: '价格带来源',
  notDo: '不编造价格',
  model: null,
  writeFiles: false,
  runCommands: false,
  knowledge: [] as { materialId: string; mode: string }[],
};

async function createRole(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
): Promise<string> {
  const response = await apiPost(request, fixture, {
    method: 'team-action',
    action: 'onboard',
    requestId: 'req-t1109-back-role',
    name: '小禾',
    ...ROLE,
    skills: [],
    projectId: null,
    originalWords: '招一个帮我查竞品定价、写对比表的人',
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  return ((await response.json()) as { roleId: string }).roleId;
}

async function workTasks(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
): Promise<Array<{ id: string; title: string }>> {
  const response = await apiPost(request, fixture, { method: 'work' });
  expect(response.ok()).toBeTruthy();
  return ((await response.json()) as { tasks: Array<{ id: string; title: string }> }).tasks;
}

async function waitTask(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  title: string,
): Promise<string> {
  for (let attempt = 0; attempt < 200; attempt += 1) {
    const task = (await workTasks(request, fixture)).find((one) => one.title === title);
    if (task) return task.id;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error('等不到任务：' + title);
}

function sendKind(page: Page, text: string): Promise<void> {
  return (async () => {
    const input = page.getByPlaceholder('和 Kind 说…');
    await expect(input).toBeVisible({ timeout: 20_000 });
    await input.fill(text);
    await page.getByRole('button', { name: '发送', exact: true }).click();
  })();
}

test('D149：项目页→任务→角色，连按两次 ⌘[ 回项目页；侧栏另起一头', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t1102Dispatch: true });
  try {
    const created = await apiPost(request, fixture, {
      method: 'project_create',
      name: '来处测试项目',
      goal: '验证顶栏来处',
    });
    expect(created.ok()).toBeTruthy();
    const projectId = ((await created.json()) as { project: { id: string } }).project.id;
    const roleId = await createRole(request, fixture);

    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await sendKind(page, '请派角色任务给第一件（角色 ' + roleId + '）');
    const taskId = await waitTask(request, fixture, '角色装配第一件');

    // 任务归到这个项目，项目页的任务区才列得出来。
    const moved = await apiPost(request, fixture, {
      method: 'task_set_project',
      taskId,
      projectId,
    });
    expect(moved.ok(), await moved.text()).toBeTruthy();

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#project:' + projectId,
    );
    const row = page.locator('[data-kind="project-task"][data-task-id="' + taskId + '"]');
    await expect(row).toBeVisible({ timeout: 30_000 });
    await row.click();
    await expect(page).toHaveURL(new RegExp('#taskchat:' + taskId));
    // 顶栏「← 来处」写项目名，不是页的类别。
    await expect(page.locator('[data-kind="nav-back-label"]')).toHaveText('来处测试项目', {
      timeout: 20_000,
    });

    // 任务页的「谁做」点进角色：来处是任务名。
    await page.locator('[data-kind="task-brief-toggle"]').click();
    const roleLink = page.locator('[data-kind="task-role"]');
    await expect(roleLink).toContainText('小禾', { timeout: 20_000 });
    await roleLink.click();
    await expect(page).toHaveURL(new RegExp('#role:' + roleId));
    await expect(page.locator('[data-kind="role-page"]')).toBeVisible({ timeout: 20_000 });
    await expect(page.locator('[data-kind="nav-back-label"]')).toHaveText('角色装配第一件');

    // ⌘[ 两次：角色 → 任务 → 项目页。
    await page.keyboard.press('Meta+BracketLeft');
    await expect(page).toHaveURL(new RegExp('#taskchat:' + taskId));
    await expect(page.locator('[data-kind="nav-back-label"]')).toHaveText('来处测试项目');
    await page.keyboard.press('Meta+BracketLeft');
    await expect(page).toHaveURL(new RegExp('#project:' + projectId));
    await expect(page.locator('[data-kind="nav-back"]')).toHaveCount(0);

    // 浏览器后退等于点返回：任务页按浏览器后退回项目页，返回点跟着消掉。
    await row.click();
    await expect(page).toHaveURL(new RegExp('#taskchat:' + taskId));
    await page.goBack();
    await expect(page).toHaveURL(new RegExp('#project:' + projectId));
    await expect(page.locator('[data-kind="nav-back"]')).toHaveCount(0);

    // 侧栏点走是另起一头：再进一次任务，点侧栏团队，顶栏没有「← 来处」。
    await row.click();
    await expect(page).toHaveURL(new RegExp('#taskchat:' + taskId));
    await expect(page.locator('[data-kind="nav-back"]')).toBeVisible();
    await page.locator('[data-nav="team"]').click();
    await expect(page).toHaveURL(/#team/);
    await expect(page.locator('[data-kind="team-page"]')).toBeVisible({ timeout: 20_000 });
    await expect(page.locator('[data-kind="nav-back"]')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

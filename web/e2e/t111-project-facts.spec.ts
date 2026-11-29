import { test, expect, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * 项目事实：记忆页从项目跳入按项目过滤（D168 项目事实的一部分）。
 * 项目页右栏的「项目记忆」链接带 scope=project:<id>，记忆页直接落在该项目范围；
 * 没记忆时给原因（空/加载中/失败）而不是空白。
 */

const urlOf = (fixture: KernelFixture, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

async function createProject(page: Page, name: string, goal: string): Promise<string> {
  await page.locator('[data-kind="new-project"]').click();
  await expect(page.locator('[data-kind="new-project-dialog"]')).toBeVisible();
  await page.locator('[data-kind="new-project-name"]').fill(name);
  await page.locator('[data-kind="new-project-goal"]').fill(goal);
  await page.locator('[data-kind="new-project-submit"]').click();
  await expect(page.locator('[data-page="project"]')).toBeVisible({ timeout: 20_000 });
  return new URL(page.url()).hash.slice('#project:'.length);
}

test('从项目点进记忆页：带项目过滤、空态写原因、可切回个人', async ({ page }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t030: 'write' });
  try {
    await page.goto(urlOf(fixture));
    const projectId = await createProject(page, '清河县农技站', '把农技站的事管起来');
    expect(projectId).toBeTruthy();

    // 项目页的「项目记忆」入口带着项目 scope 进记忆页。
    await page.locator('[data-kind="project-memory-link"]').click();
    await expect(page).toHaveURL(/#memory/);
    expect(page.url()).toContain('scope=project');
    await expect(page.locator('[data-memory-section="entries"]')).toBeVisible({ timeout: 30_000 });
    // 过滤可见：显示只看哪个项目，而不是默默按个人范围显示。
    await expect(page.locator('[data-kind="memory-scope-filter"]')).toContainText('清河县农技站');
    // 空态写原因，不是空白。
    await expect(page.locator('[data-kind="memory-empty-reason"]')).toContainText(
      '这个项目还没有记忆',
    );
    await expect(page.locator('[data-kind="memory-empty-reason"]')).toContainText('记住');

    // 切回个人：过滤行消失，仍是可读的空态。
    await page.locator('[data-scope="personal"]').click();
    await expect(page.locator('[data-kind="memory-scope-filter"]')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});


test('项目颜色 hex 持久、touchedAt 随改动更新（页面只读事实）', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t030: 'write' });
  try {
    await page.goto(urlOf(fixture));
    const projectId = await createProject(page, '颜色与碰过', '看颜色和最近动过');
    expect(projectId).toBeTruthy();
    const color = await page.locator('[data-kind="project-color"]').getAttribute('data-color');
    expect(color).toMatch(/^#[0-9a-f]{6}$/i);
    await expect(page.locator('[data-kind="project-touched-at"]')).toBeVisible();

    // 刷新颜色不变（存在项目事实里，不按列表序号生成）。
    await page.reload();
    await expect(page.locator('[data-kind="project-color"]')).toHaveAttribute('data-color', color!, {
      timeout: 20_000,
    });

    // 改目标算「碰过」：项目读接口的 touchedAt 前进。
    const readTouched = async () => {
      const response = await apiPost(request, fixture, { method: 'project_list' });
      const body = (await response.json()) as { projects: { id: string; touchedAt: number }[] };
      return body.projects.find((project) => project.id === projectId)?.touchedAt ?? 0;
    };
    const before = await readTouched();
    expect(before).toBeGreaterThan(0);
    await page.locator('button[data-kind="project-edit-goal"]').click();
    const goal = page.locator('input[data-kind="project-edit-goal"]');
    await goal.fill('换个目标再看看');
    await goal.press('Enter');
    await expect(page.locator('[data-kind="project-goal"]')).toContainText('换个目标再看看', {
      timeout: 20_000,
    });
    await expect
      .poll(readTouched, { timeout: 20_000 })
      .toBeGreaterThan(before);
  } finally {
    await fixture.close();
  }
});

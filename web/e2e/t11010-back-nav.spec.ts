//! T110.10：来处名字照原型补全（设置带项目、能力读技能名）；「装技能」在当前页打开 Kind。
import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

const ROLE = {
  color: '#7C5CF5',
  summary: '核对公开定价，写对比表',
  responsible: '负责公开定价的收集和核对',
  how: '先找一手页面，再交叉核对',
  selfCheck: '每个价格带来源和抓取日期',
  notDo: '不编造价格',
  model: null,
  writeFiles: false,
  runCommands: false,
  knowledge: [] as { materialId: string; mode: string }[],
};

async function createRole(
  request: Parameters<typeof apiPost>[0],
  fixture: Awaited<ReturnType<typeof startKernelFixture>>,
): Promise<string> {
  const response = await apiPost(request, fixture, {
    method: 'team-action',
    action: 'onboard',
    requestId: 'req-t11010-role',
    name: '小禾',
    ...ROLE,
    skills: ['demo'],
    projectId: null,
    originalWords: '招一个帮我核对公开定价、写对比表的人',
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  return ((await response.json()) as { roleId: string }).roleId;
}

test('设置带项目范围：点进别处，返回写「设置 › 组 · 项目名」', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({});
  try {
    const created = await apiPost(request, fixture, {
      method: 'project_create',
      name: '来处项目',
      goal: '验证来处名字',
    });
    expect(created.ok(), await created.text()).toBeTruthy();
    const projectId = ((await created.json()) as { project: { id: string } }).project.id;

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#project:' + projectId,
    );
    const rules = page.locator('[data-kind="carry-rules"]');
    await expect(rules).toBeVisible({ timeout: 30_000 });
    await rules.click();
    await expect(page).toHaveURL(/#settings:rules\?s=/);
    await expect(page.locator('[data-rules-scope-tab="project:' + projectId + '"]')).toHaveAttribute(
      'aria-pressed',
      'true',
    );

    await page.getByRole('button', { name: '模型与连接', exact: true }).click();
    await expect(page).toHaveURL(/#settings:model/);
    await expect(page.locator('[data-kind="nav-back-label"]')).toHaveText(
      '设置 › 规则 · 来处项目',
    );
  } finally {
    await fixture.close();
  }
});

test('记忆带项目范围：点「回 Kind 对话」，返回写「记忆 · 项目名」', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({});
  try {
    const created = await apiPost(request, fixture, {
      method: 'project_create',
      name: '记忆项目',
      goal: '验证记忆来处',
    });
    expect(created.ok(), await created.text()).toBeTruthy();
    const projectId = ((await created.json()) as { project: { id: string } }).project.id;

    await page.goto(
      fixture.baseUrl +
        '/?token=' +
        encodeURIComponent(fixture.token) +
        '#memory?scope=' +
        encodeURIComponent('project:' + projectId),
    );
    await expect(page.locator('[data-kind="memory-page"]')).toBeVisible({ timeout: 30_000 });
    await page.locator('[data-kind="memory-back-kind"]').click();
    await expect(page).toHaveURL(/#kind/);
    await expect(page.locator('[data-kind="nav-back-label"]')).toHaveText('记忆 · 记忆项目');
  } finally {
    await fixture.close();
  }
});

test('能力详情来处写技能名；装技能在当前页打开 Kind 并带草稿', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ skillStore: true });
  try {
    const roleId = await createRole(request, fixture);

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability:demo',
    );
    const role = page.locator('[data-kind="skill-used-role"]', { hasText: '小禾' });
    await expect(role).toBeVisible({ timeout: 30_000 });
    await role.click();
    await expect(page).toHaveURL(new RegExp('#role:' + roleId));
    await expect(page.locator('[data-kind="nav-back-label"]')).toHaveText('demo');

    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability');
    await expect(page.locator('[data-kind="skill-row"]').first()).toBeVisible({ timeout: 30_000 });
    await page.locator('[data-action="skill-install"]').click();
    await expect(page).toHaveURL(/#ability$/);
    const panel = page.locator('[data-kind="page-kind"]');
    await expect(panel).toBeVisible();
    await expect(panel.locator('[data-kind="page-kind-input"]')).toHaveValue('装技能：');
    await expect(page).not.toHaveURL(/#kind/);
  } finally {
    await fixture.close();
  }
});

//! T110.9 补 7：能力页「给角色配上…」浮层照原型 PickDialog（D149）。
//! 上面搜名字或职责，下面常驻/项目专属分组，每行「第 N 版」，已配着的标灰，可多选；
//! 选完仍走同一个 team_revise 改档动作，每个人各出一张卡、各升一版。
import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';
import type { KernelFixture } from './service-fixture';

const ROLE = {
  color: '#7C5CF5',
  responsible: '公开定价的收集和核对',
  how: '先找一手页面，再交叉核对',
  selfCheck: '每个价格带来源',
  notDo: '不编造价格',
  model: null,
  writeFiles: false,
  runCommands: false,
  knowledge: [] as { materialId: string; mode: string }[],
};

async function createRole(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  input: {
    requestId: string;
    name: string;
    summary: string;
    skills: string[];
    projectId: string | null;
  },
): Promise<string> {
  const response = await apiPost(request, fixture, {
    method: 'team-action',
    action: 'onboard',
    requestId: input.requestId,
    name: input.name,
    summary: input.summary,
    ...ROLE,
    skills: input.skills,
    projectId: input.projectId,
    originalWords: '招一个帮我' + input.summary + '的人',
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  return ((await response.json()) as { roleId: string }).roleId;
}

async function roleVersion(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  roleId: string,
) {
  const response = await apiPost(request, fixture, { method: 'team-read', roleId });
  expect(response.ok(), await response.text()).toBeTruthy();
  return ((await response.json()) as {
    role: {
      currentVersion: number;
      versions: Array<{ version: number; skills: string[]; change: { reason: string } }>;
    };
  }).role;
}

test('能力页给角色配上：常驻/项目专属分组、搜职责、已配灰、多选后各升一版', async ({
  page,
  request,
}) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ skillStore: true });
  try {
    const created = await apiPost(request, fixture, {
      method: 'project_create',
      name: '定价研究',
      goal: '盯住竞品价格带',
    });
    expect(created.ok()).toBeTruthy();
    const projectId = ((await created.json()) as { project: { id: string } }).project.id;

    const residentId = await createRole(request, fixture, {
      requestId: 'req-t1109-give-resident',
      name: '小禾',
      summary: '收集公开定价，写对比表',
      skills: [],
      projectId: null,
    });
    const projectRoleId = await createRole(request, fixture, {
      requestId: 'req-t1109-give-project',
      name: '定价助手',
      summary: '盯住竞品的价格带',
      skills: [],
      projectId,
    });
    const takenId = await createRole(request, fixture, {
      requestId: 'req-t1109-give-taken',
      name: '老手',
      summary: '已经会用演示技能',
      skills: ['demo'],
      projectId: null,
    });

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability:demo',
    );
    // 老手已经配着 demo：列表里先写着它。
    await expect(page.locator('[data-kind="skill-used-by"]')).toContainText('老手', {
      timeout: 20_000,
    });

    await page.locator('[data-action="skill-give-role"]').click();
    const dialog = page.locator('[data-kind="pick-dialog"]');
    await expect(dialog).toBeVisible({ timeout: 20_000 });
    await expect(dialog).toContainText('给角色配上「demo」');
    await expect(dialog.locator('[data-kind="pick-input"]')).toHaveAttribute(
      'placeholder',
      '搜名字或职责…',
    );

    // 分组：常驻两个人，项目专属一个人；每行写当前第几版。
    const residentGroup = dialog.locator('[data-pick-group="常驻"]');
    const projectGroup = dialog.locator('[data-pick-group="项目专属"]');
    await expect(residentGroup).toContainText('小禾');
    await expect(residentGroup).toContainText('老手');
    await expect(projectGroup).toContainText('定价助手');
    await expect(dialog.locator('[data-row="' + residentId + '"]')).toContainText('第 1 版');
    await expect(dialog.locator('[data-row="' + projectRoleId + '"]')).toContainText('第 1 版');

    // 已配着的灰掉、写「已有」，点不动。
    const takenRow = dialog.locator('[data-row="' + takenId + '"]');
    await expect(takenRow).toHaveAttribute('aria-disabled', 'true');
    await expect(takenRow).toContainText('已有');

    // 搜职责只留下对得上的那一行。
    const search = dialog.locator('[data-kind="pick-input"]');
    await search.fill('价格带');
    await expect(dialog.locator('[data-kind="pick-row"]')).toHaveCount(1);
    await expect(dialog.locator('[data-kind="pick-row"]')).toContainText('定价助手');
    await search.fill('小禾');
    await expect(dialog.locator('[data-kind="pick-row"]')).toHaveCount(1);
    await expect(dialog.locator('[data-kind="pick-row"]')).toContainText('小禾');
    await search.fill('');

    // 多选两个人，提交。
    await dialog.locator('[data-row="' + residentId + '"]').click();
    await dialog.locator('[data-row="' + projectRoleId + '"]').click();
    await expect(dialog.locator('[data-row="' + residentId + '"]')).toHaveAttribute(
      'data-picked',
      'true',
    );
    await expect(dialog.locator('[data-row="' + projectRoleId + '"]')).toHaveAttribute(
      'data-picked',
      'true',
    );
    await expect(dialog).toContainText('已选 2');
    await dialog.locator('[data-kind="pick-commit"]').click();

    // 每个人各一张 team_revise 卡，各升一版；为什么由用户填。
    const first = page.locator('[data-kind="role-save-card"]');
    await expect(first).toBeVisible({ timeout: 20_000 });
    await expect(first).toContainText('给「小禾」配上「demo」');
    await expect(first).toContainText('（1/2）');
    await expect(first).toContainText('第 1 版 → 第 2 版');
    await page.locator('[data-kind="role-save-why"]').fill('e2e：给小禾配上 demo');
    await page.locator('[data-kind="role-save-confirm"]').click();

    await expect(first).toContainText('给「定价助手」配上「demo」', { timeout: 20_000 });
    await expect(first).toContainText('（2/2）');
    await expect(first).toContainText('第 1 版 → 第 2 版');
    await page.locator('[data-kind="role-save-why"]').fill('e2e：给定价助手配上 demo');
    await page.locator('[data-kind="role-save-confirm"]').click();
    await expect(first).toHaveCount(0, { timeout: 20_000 });

    // 谁在用马上多出两个人；老手没被动过。
    const holders = page.locator('[data-kind="skill-used-by"]');
    await expect(holders).toContainText('小禾', { timeout: 20_000 });
    await expect(holders).toContainText('定价助手');

    const resident = await roleVersion(request, fixture, residentId);
    expect(resident.currentVersion).toBe(2);
    const residentLast = resident.versions[resident.versions.length - 1];
    expect(residentLast.skills).toContain('demo');
    expect(residentLast.change.reason).toBe('e2e：给小禾配上 demo');

    const projectRole = await roleVersion(request, fixture, projectRoleId);
    expect(projectRole.currentVersion).toBe(2);
    const projectLast = projectRole.versions[projectRole.versions.length - 1];
    expect(projectLast.skills).toContain('demo');
    expect(projectLast.change.reason).toBe('e2e：给定价助手配上 demo');

    const taken = await roleVersion(request, fixture, takenId);
    expect(taken.currentVersion).toBe(1);
  } finally {
    await fixture.close();
  }
});

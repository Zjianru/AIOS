//! 团队页真内核 + 假模型流：Kind 起草角色、页面改名字、入职写第 1 版进名册。
import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

test('团队页：Kind 起草 → 改名字 → 入职进名册，刷新还在', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture({ teamOnboard: true });
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team',
    );
    await expect(page.locator('[data-kind="team-page"]')).toBeVisible();
    await expect(page.locator('[data-nav="team"]')).toBeVisible();
    await expect(page.locator('[data-kind="team-empty"]')).toBeVisible();

    await page.locator('[data-kind="new-role"]').click();
    await expect(page.locator('[data-kind="new-role-dialog"]')).toBeVisible();
    await expect(page.locator('[data-kind="new-role-dialog"]')).not.toContainText('先试岗');
    await expect(page.locator('[data-kind="new-role-onboard"]')).toHaveCount(0);

    await page
      .locator('[data-kind="new-role-sentence"]')
      .fill('招一个帮我查竞品定价、写对比表的人');
    await page.locator('[data-kind="new-role-draft-submit"]').click();

    await expect(page.locator('[data-kind="new-role-draft"]')).toBeVisible({ timeout: 20_000 });
    await expect(page.locator('[data-kind="new-role-draft"]')).toContainText('查竞品定价，写对比表');
    await expect(page.locator('[data-kind="new-role-draft"]')).toContainText('每个价格带来源和抓取日期');
    await page.locator('[data-kind="new-role-name"]').fill('小禾');
    await page.locator('[data-kind="new-role-onboard"]').click();

    const row = page.locator('[data-kind="team-row"]');
    await expect(row).toHaveCount(1, { timeout: 20_000 });
    await expect(row).toContainText('小禾');
    await expect(page.locator('[data-kind="team-count"]')).toContainText('1 个人，0 个在做事');
    await expect(row.locator('[data-kind="team-work"]')).toHaveText('空着');
    await expect(row.locator('[data-kind="team-recent"]')).toHaveText('还没交过东西');
    await expect(row.locator('[data-kind="team-skill"]')).toContainText('web');
    await expect(page.locator('[data-kind="team-group"]')).toContainText('常驻');

    await page.reload();
    await expect(page.locator('[data-kind="team-row"]')).toHaveCount(1, { timeout: 20_000 });
    await expect(page.locator('[data-kind="team-row"]')).toContainText('小禾');
    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

test('团队页：?p=项目只看项目专属，签子能回全部', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  try {
    const created = await apiPost(request, fixture, {
      method: 'project_create',
      name: '市场研究',
      goal: '看竞品',
    });
    const project = (await created.json()) as { project: { id: string } };

    const base = {
      originalWords: '只在市场研究里帮忙',
      summary: '公开定价的收集和核对',
      responsible: '负责市场研究的资料',
      how: '先找一手页面',
      selfCheck: '价格带来源',
      notDo: '不编造',
      skills: [],
      writeFiles: false,
      runCommands: false,
      knowledge: [],
    };
    await apiPost(request, fixture, {
      method: 'team-action',
      requestId: 'req-project-role',
      name: '项目助手',
      projectId: project.project.id,
      ...base,
    });
    await apiPost(request, fixture, {
      method: 'team-action',
      requestId: 'req-resident-role',
      name: '常驻助手',
      projectId: null,
      ...base,
      originalWords: '常驻帮忙',
    });

    await page.goto(
      fixture.baseUrl +
        '/?token=' +
        encodeURIComponent(fixture.token) +
        '#team?p=' +
        encodeURIComponent(project.project.id),
    );
    await expect(page.locator('[data-kind="team-row"]')).toHaveCount(1);
    await expect(page.locator('[data-kind="team-row"]')).toContainText('项目助手');
    await expect(page.locator('[data-kind="team-filter"]')).toContainText('市场研究');
    await expect(page.locator('[data-kind="team-filter-residents"]')).toHaveText(
      '另有 1 个常驻的人，哪个项目都能派。',
    );

    await page.locator('[data-action="team-filter-clear"]').click();
    await expect(page.locator('[data-kind="team-row"]')).toHaveCount(2);
    await expect(page.locator('[data-kind="team-filter"]')).toHaveCount(0);
    await expect(page.locator('[data-kind="team-group"][data-group="常驻"]')).toContainText('常驻助手');
    await expect(page.locator('[data-kind="team-group"][data-group="项目专属"]')).toContainText('项目助手');
  } finally {
    await fixture.close();
  }
});


test('Kind 对话里确认同一张入职卡，团队页也出现这个人', async ({ page }) => {
  const fixture = await startKernelFixture({ teamOnboard: true });
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    const input = page.getByPlaceholder('和 Kind 说…');
    await expect(input).toBeVisible({ timeout: 20_000 });
    await input.fill('招一个帮我查竞品定价、写对比表的人');
    await page.getByRole('button', { name: '发送' }).click();

    const card = page.locator('[data-kind="confirm-card"]').last();
    await expect(card).toBeVisible({ timeout: 20_000 });
    await card.locator('[data-action="card-confirm"]').click();
    await expect(page.locator('[data-kind="confirm-receipt"]').last()).toContainText(
      '入职了，第 1 版',
      { timeout: 20_000 },
    );

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team',
    );
    await expect(page.locator('[data-kind="team-row"]')).toHaveCount(1, { timeout: 20_000 });
    await expect(page.locator('[data-kind="team-row"]')).toContainText('小禾');
  } finally {
    await fixture.close();
  }
});

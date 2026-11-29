import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

const urlOf = (fixture: { baseUrl: string; token: string }) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#settings:rules';

test('规则：新建/编辑/真冲突/删除持久化', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  try {
    const created = await apiPost(request, fixture, { method: 'project_create', name: '项目一', goal: '测试' });
    const project = (await created.json()) as { project: { id: string } };
    await page.goto(urlOf(fixture));
    const section = page.locator('[data-settings="rules"]');
    await expect(section).toBeVisible({ timeout: 30_000 });
    const make = async (id: string, scope: string, strictness: string) => {
      await section.locator('[data-rule-id-input]').fill(id);
      await section.locator('[data-rule-scope]').selectOption(scope);
      await section.locator('[data-rule-strictness]').selectOption(strictness);
      await section.locator('[data-rule-category-input]').fill('动作');
      await section.locator('[data-rule-text]').fill('删除文件要问我');
      await section.locator('[data-rule-save]').click();
      await expect(section.locator('[data-rule-id="' + id + '"]')).toBeVisible();
    };
    await make('g-deny', 'global', 'deny');
    await expect(section).toContainText('当前版本 v1');
    await section.locator('[data-rule-edit="g-deny"]').click();
    await section.locator('[data-rule-text]').fill('删除文件先问我');
    await section.locator('[data-rule-save]').click();
    await expect(section.locator('[data-rule-id="g-deny"]')).toContainText('删除文件先问我');
    await page.reload();
    const rules = page.locator('[data-settings="rules"]');
    await expect(rules).toContainText('当前版本 v2');
    await rules.locator('[data-rules-scope-tab="project:' + project.project.id + '"]').click();
    await make('p-allow', 'project:' + project.project.id, 'allow');
    await expect(rules.locator('[data-rules-conflicts]')).toContainText('p-allow');
    await expect(rules).toContainText('当前版本 v3');
    await page.reload();
    await expect(page.locator('[data-settings="rules"]')).toContainText('当前版本 v3');
    // 刷新后仍在项目范围（URL 带 ?s=）；切回全局才看得到全局规则。
    await page.locator('[data-rules-scope-tab="global"]').click();
    await expect(
      page.locator('[data-rules-scope-tab="global"]'),
    ).toHaveAttribute('aria-pressed', 'true');
    await page.locator('[data-rule-delete="g-deny"]').click();
    await expect(page.locator('[data-rule-id="g-deny"]')).toHaveCount(0);
    await expect(page.locator('[data-settings="rules"]')).toContainText('当前版本 v4');
  } finally {
    await fixture.close();
  }
});

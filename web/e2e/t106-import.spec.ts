import { test, expect } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

/** T106.4：导入预览是 Kind 取包/补全后的确认卡：多技能勾选、缺 when 不能勾、
 * 同名两选、二进制/超大不能预览、确认后整份安装。页面没有取包命令。 */
test('T106.4 导入确认卡：多技能、缺 when、同名、二进制/超大、确认安装', async ({
  page,
  request,
}) => {
  const fixture = await startKernelFixture({ skillImport: true });
  try {
    const sent = await apiPost(request, fixture, {
      method: 'send',
      requestId: 't106-import-' + String(Date.now()),
      content: '装一下这个本地技能包',
      delivery: 'follow-up',
    });
    expect(sent.ok()).toBeTruthy();

    let preview: any = null;
    for (let index = 0; index < 60; index += 1) {
      const response = await apiPost(request, fixture, { method: 'skill-import-read' });
      const raw = await response.text();
      expect(response.ok(), raw).toBeTruthy();
      const body = JSON.parse(raw);
      if (
        body.preview?.skills?.length === 3 &&
        body.preview.skills.filter((skill: any) => skill.draft).length === 2
      ) {
        preview = body.preview;
        break;
      }
      await page.waitForTimeout(500);
    }
    expect(preview, 'Kind 取包并补完两个草稿').toBeTruthy();
    expect(preview.skills.filter((skill: any) => skill.draft).map((skill: any) => skill.draft.name)).toEqual([
      'alpha-import',
      'demo',
    ]);

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability',
    );
    const card = page.locator('[data-kind="skill-import"]');
    await expect(card).toBeVisible({ timeout: 20_000 });
    await expect(card).toContainText('3 个候选');

    // 有草稿的能勾；同名 beta 草稿同名 demo；gamma 没有草稿不能勾。
    await expect(page.locator('[data-import-check="1"]')).toBeEnabled();
    await expect(page.locator('[data-import-check="2"]')).toBeEnabled();
    await expect(page.locator('[data-import-check="3"]')).toBeDisabled();
    await expect(page.locator('[data-import-when-missing="3"]')).toContainText('不能装');
    await expect(page.locator('[data-import-same-name="2"]')).toBeVisible();
    const beta = page.locator('[data-import-skill="2"]');
    await expect(beta.locator('[data-import-choice="save_as"]')).toBeVisible();
    await expect(beta.locator('[data-import-choice="new_version"]')).toBeVisible();

    // 二进制/超大不能预览。
    const alpha = page.locator('[data-import-skill="1"]');
    await expect(alpha.locator('[data-import-file="1:big.md"]')).toContainText('不能预览');
    await alpha.locator('[data-import-file="1:big.md"]').click();
    await expect(page.locator('[data-import-file-meta="true"]')).toContainText('超过 256KiB');
    await alpha.locator('[data-import-file="1:bin.dat"]').click();
    await expect(page.locator('[data-import-file-meta="true"]')).toContainText('二进制');
    await alpha.locator('[data-import-file="1:SKILL.md"]').click();
    await expect(page.locator('[data-import-preview] pre')).toContainText('# Alpha');

    // 勾两个：alpha 新装；beta 同名 demo，作为 demo 的新版本（进等你决定）。
    await page.locator('[data-import-check="1"]').check();
    await page.locator('[data-import-check="2"]').check();
    await beta.locator('[data-import-choice="new_version"]').check();
    await page.locator('[data-import-install="true"]').click();
    await expect(page.locator('[data-import-notice]')).toContainText('alpha-import');
    await expect(card).toBeHidden({ timeout: 20_000 });
    await expect(
      page.locator('[data-kind="skill-row"]').filter({ hasText: 'alpha-import' }),
    ).toBeVisible({ timeout: 20_000 });
    // 同名 demo 原来的技能还在，并有了待决定的新版本。
    const demoRow = page.locator('[data-kind="skill-row"]').filter({ hasText: 'demo' }).first();
    await expect(demoRow).toBeVisible();
    await demoRow.click();
    await expect(page.locator('[data-kind="skill-upstream"]')).toContainText('有新版');
    await expect(page.locator('[data-skill-choice="update_keep"]')).toBeDisabled();
    await expect(page.locator('[data-skill-choice="replace"]')).toBeEnabled();
    await expect(page.locator('[data-skill-choice="skip"]')).toBeEnabled();
    await expect(page.locator('[data-skill-choice="never"]')).toBeEnabled();
    await page.locator('[data-skill-choice="skip"]').click();
    await expect(page.locator('[data-kind="skill-decision-notice"]')).toContainText('这次不更新');
    await expect(page.locator('[data-kind="skill-upstream"]')).toBeHidden({ timeout: 20_000 });
    await page.locator('[data-action="skill-back"]').click();

    // 引文核对：一条过、一条核不上；核不上的不显示，页面写「另有 1 条」。
    await page
      .locator('[data-kind="skill-row"]')
      .filter({ hasText: 'alpha-import' })
      .click();
    await expect(page.locator('[data-kind="skill-acts"]')).toContainText('跑脚本');
    await expect(page.locator('[data-kind="skill-acts"]')).toContainText('另有 1 条没列出来');
    await expect(page.locator('[data-kind="skill-acts"]')).not.toContainText('读一段不存在的原文');
  } finally {
    await fixture.close();
  }
});

import { test, expect } from '@playwright/test';
import { readFile, readdir } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startKernelFixture } from './service-fixture';

/** 混合选择：个人份替换、项目份这次不更新。程序先不换原件；
 * Kind 在卡上钉旧版后才换，项目份留在旧版。 */
test('混合选择：needs_pin 后钉旧版，原件才换', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ skillUpstreamMixed: true });
  const url = fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token);
  const send = async (text: string) => {
    await page.goto(url + '#kind');
    await page.getByPlaceholder('和 Kind 说…').fill(text);
    await page.getByRole('button', { name: '发送', exact: true }).click();
  };
  const pendingCard = () =>
    page
      .locator('[data-kind="confirm-card"]')
      .filter({ has: page.locator('[data-action="card-confirm"]') })
      .last();
  const confirm = async () => {
    const card = pendingCard();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await card.locator('[data-action="card-confirm"]').click();
    await expect(card.locator('[data-action="card-confirm"]')).toHaveCount(0, {
      timeout: 20_000,
    });
  };
  try {
    await send('给个人份加一条笔记');
    await confirm();
    await send('给项目 p1 加一条笔记');
    await confirm();

    await send('再取一个 demo 的新版');
    let preview: any = null;
    for (let index = 0; index < 60; index += 1) {
      const response = await apiPost(request, fixture, { method: 'skill-import-read' });
      const body = JSON.parse(await response.text());
      if (body.preview?.skills?.[0]?.draft?.when) {
        preview = body.preview;
        break;
      }
      await page.waitForTimeout(500);
    }
    expect(preview, '同名新版预览').toBeTruthy();
    const installed = await apiPost(request, fixture, {
      method: 'skill-import-install',
      requestId: 'mixed-install',
      importId: preview.importId,
      selections: [{ skillId: preview.skills[0].skillId, choice: 'new_version' }],
    });
    expect(installed.ok(), await installed.text()).toBeTruthy();

    await page.goto(url + '#ability:demo');
    await expect(page.locator('[data-kind="skill-upstream"]')).toContainText('有新版');
    await page.locator('[data-skill-place="personal"] [data-skill-choice="replace"]').click();
    await page.locator('[data-skill-place="project:p1"] [data-skill-choice="skip"]').click();
    await expect(page.locator('[data-kind="skill-decision-notice"]')).toContainText(
      '几处选择不一致',
    );
    const originBefore = await readFile(
      path.join(fixture.dataDir, 'skills', 'demo', 'SKILL.md'),
      'utf8',
    );
    expect(originBefore).toContain('原文');

    await send('把项目那份钉在 v1');
    const pin = pendingCard();
    await expect(pin).toBeVisible({ timeout: 30_000 });
    await expect(pin).toContainText('这是你的判断');
    await expect(pin).toContainText('项目 p1');
    await pin.locator('[data-action="card-confirm"]').click();

    let originAfter = '';
    for (let index = 0; index < 40; index += 1) {
      originAfter = await readFile(
        path.join(fixture.dataDir, 'skills', 'demo', 'SKILL.md'),
        'utf8',
      );
      if (originAfter.includes('新版正文')) break;
      await page.waitForTimeout(250);
    }
    expect(originAfter).toContain('新版正文');
    const personal = await readFile(
      path.join(fixture.dataDir, 'skill-copies', 'personal', 'demo', 'SKILL.md'),
      'utf8',
    );
    expect(personal).toContain('新版正文');
    const folders = await readdir(path.join(fixture.dataDir, 'skill-copies', 'projects'));
    expect(folders.length).toBe(1);
    const project = await readFile(
      path.join(
        fixture.dataDir,
        'skill-copies',
        'projects',
        folders[0],
        'demo',
        'SKILL.md',
      ),
      'utf8',
    );
    expect(project).toContain('原文');
  } finally {
    await fixture.close();
  }
});

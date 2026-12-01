import { test, expect } from '@playwright/test';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startKernelFixture } from './service-fixture';

/** T106.7：复制版改过后导入同名新版（作为新版本）→ 页面四选一；
 * update_keep 走三路合并，复制版保留 notes.md、原件换新版。 */
test('T106.7 上游新版：update_keep 合并落盘', async ({ page, request }) => {
  const fixture = await startKernelFixture({ skillUpstream: true });
  try {
    const url = fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token);
    await page.goto(url + '#kind');
    await page.getByPlaceholder('和 Kind 说…').fill('给 demo 加一条笔记');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const card = page.locator('[data-kind="confirm-card"]').first();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await card.locator('[data-action="card-confirm"]').click();
    await expect(card).toHaveAttribute('data-state', 'done', { timeout: 20_000 });

    await page.getByPlaceholder('和 Kind 说…').fill('再取一个 demo 的新版');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    let preview: any = null;
    for (let index = 0; index < 60; index += 1) {
      const response = await apiPost(request, fixture, { method: 'skill-import-read' });
      const raw = await response.text();
      expect(response.ok(), raw).toBeTruthy();
      const body = JSON.parse(raw);
      if (body.preview?.skills?.[0]?.draft?.when) {
        preview = body.preview;
        break;
      }
      await page.waitForTimeout(500);
    }
    expect(preview, '同名新版预览').toBeTruthy();
    const installed = await apiPost(request, fixture, {
      method: 'skill-import-install',
      requestId: 't106-upstream-install',
      importId: preview.importId,
      selections: [{ skillId: preview.skills[0].skillId, choice: 'new_version' }],
    });
    const installedRaw = await installed.text();
    expect(installed.ok(), installedRaw).toBeTruthy();

    await page.goto(url + '#ability:demo');
    await expect(page.locator('[data-kind="skill-upstream"]')).toContainText('有新版');
    await expect(page.locator('[data-skill-choice="update_keep"]')).toBeEnabled();
    await page.locator('[data-skill-choice="update_keep"]').click();
    await expect(page.locator('[data-kind="skill-decision-notice"]')).toContainText('已按新版更新');
    await expect(page.locator('[data-kind="skill-upstream"]')).toBeHidden({ timeout: 20_000 });

    await page.locator('[data-skill-tab="versions"]').click();
    await expect(page.locator('[data-kind="skill-versions"]')).toContainText('v2');
    await expect(page.locator('[data-kind="skill-copy"]')).toContainText('v3');
    await expect(page.locator('[data-kind="skill-copy"]')).toContainText('更新保留改动');
    // 复制版的 notes.md 还在，原件换成新版正文。
    const notes = await readFile(
      path.join(fixture.dataDir, 'skill-copies', 'personal', 'demo', 'notes.md'),
      'utf8',
    );
    expect(notes).toContain('用户要求加的一条笔记');
    const originFile = await readFile(path.join(fixture.dataDir, 'skills', 'demo', 'SKILL.md'), 'utf8');
    expect(originFile).toContain('新版正文');
    await page.locator('[data-skill-tab="files"]').click();
    await expect(page.locator('[data-skill-file="SKILL.md"]')).toBeVisible();
  } finally {
    await fixture.close();
  }
});

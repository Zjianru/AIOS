import { test, expect } from '@playwright/test';
import { readdir, stat } from 'node:fs/promises';
import path from 'node:path';
import { startKernelFixture } from './service-fixture';

/** 能力页：真 SkillStore 的列表、详情三标签、文件正文/缺文件/夹外。 */

test('能力页：列表、三标签、文件正文、缺文件和夹外引用', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture({ skillStore: true });
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability',
    );
    const row = page.locator('[data-kind="skill-row"]').filter({ hasText: 'demo' });
    await expect(row).toBeVisible({ timeout: 20_000 });
    await expect(row).toContainText('演示技能');

    await row.click();
    await expect(page).toHaveURL(/#ability:demo/);
    await expect(page.locator('[data-kind="skill-detail"]')).toBeVisible();
    await expect(page.locator('[data-kind="skill-overview"]')).toContainText('演示技能');
    await expect(page.locator('[data-kind="skill-overview"]')).toContainText('还没配给谁');

    await page.locator('[data-skill-tab="files"]').click();
    const skillDir = path.join(fixture.dataDir, 'skills', 'demo');
    const names = await readdir(skillDir);
    let total = 0;
    for (const name of names) total += (await stat(path.join(skillDir, name))).size;
    const shown =
      total < 1024
        ? total + ' B'
        : total < 1024 * 1024
          ? (total / 1024).toFixed(1) + ' KiB'
          : (total / 1024 / 1024).toFixed(1) + ' MiB';
    await expect(page.locator('[data-kind="skill-file-count"]')).toHaveText(
      names.length + ' 个文件 · 共 ' + shown,
    );
    await expect(page.locator('[data-skill-file="SKILL.md"]')).toBeVisible();
    await expect(page.locator('[data-kind="skill-file-text"]')).toContainText('# Demo');
    await expect(page.locator('[data-kind="skill-missing"]')).toContainText('missing.md');
    await expect(page.locator('[data-kind="skill-outside"]')).toContainText('../outside.md');

    await page.locator('[data-skill-file="notes.md"]').click();
    await expect(page.locator('[data-kind="skill-file-text"]')).toContainText('notes');

    await page.locator('[data-skill-file="big.md"]').click();
    await expect(page.locator('[data-kind="skill-file-meta"]')).toContainText('超过 256KiB');
    await page.locator('[data-skill-file="bin.dat"]').click();
    await expect(page.locator('[data-kind="skill-file-meta"]')).toContainText('二进制');

    await page.locator('[data-skill-tab="versions"]').click();
    await expect(page.locator('[data-kind="skill-versions"]')).toContainText('原件');
    await expect(page.locator('[data-kind="skill-versions"]')).toContainText('还没有复制版');

    // 切到版本再回来，文件选择不丢。
    await page.locator('[data-skill-tab="files"]').click();
    await expect(page.locator('[data-skill-file="bin.dat"]')).toHaveAttribute('data-selected', 'true');

    await page.locator('[data-action="skill-back"]').click();
    await expect(page.locator('[data-kind="skill-row"]').first()).toBeVisible();
    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

/**
 * 对象说明的正文槽（任务先接；资料类等 spec 裁定）。
 *
 * 任务库夹具直接预置：一个有 Kind 写的说明、一个没有；task-read/work 全由真内核现算，
 * 不 page.route 假造内核响应。
 */

import { test, expect } from '@playwright/test';
import { DatabaseSync } from 'node:sqlite';
import path from 'node:path';
import { startKernelFixture } from './service-fixture';

const urlOf = (fixture: { baseUrl: string; token: string }, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

function taskIdOf(dataDir: string, title: string): string {
  const db = new DatabaseSync(path.join(dataDir, 'tasks.sqlite'), { readOnly: true });
  try {
    const rows = db.prepare('SELECT value FROM task').all() as { value: string }[];
    for (const row of rows) {
      const task = JSON.parse(row.value) as { id: string; title: string };
      if (task.title === title) return task.id;
    }
  } finally {
    db.close();
  }
  throw new Error('夹具里没有任务：' + title);
}

test('任务页正文槽：Kind 写的说明显示、刷新还在；没说明不显示那一行', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t118TaskNote: true });
  try {
    const withNote = taskIdOf(fixture.dataDir, '有说明的任务');
    await page.goto(urlOf(fixture, '#taskchat:' + withNote));
    const note = page.locator('[data-kind="task-note"]');
    await expect(note).toBeVisible({ timeout: 30_000 });
    await expect(note).toContainText('等你确认颜色');
    // 刷新后还在（事实落库，页面从 task-read 读回）。
    await page.reload();
    await expect(page.locator('[data-kind="task-note"]')).toContainText('等你确认颜色', {
      timeout: 30_000,
    });

    const withoutNote = taskIdOf(fixture.dataDir, '没说明的任务');
    await page.goto(urlOf(fixture, '#taskchat:' + withoutNote));
    await expect(page.locator('[data-kind="task-diagnose"]')).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('[data-kind="task-note"]')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

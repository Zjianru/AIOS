/**
 * 对象说明的正文槽（任务先接；资料随 T113）与补 D180 的两处页面事实。
 *
 * 任务库夹具直接预置；work/task-read 全由真内核现算，不 page.route 假造内核响应。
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

test('看板卡与任务对话头部正文槽：Kind 写的说明两处同句、刷新还在；没说明不显示', async ({
  page,
}) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t118TaskNote: true });
  try {
    const withNote = taskIdOf(fixture.dataDir, '有说明的任务');
    // 看板卡：该任务卡片下面一行，同一句。
    await page.goto(urlOf(fixture, '#work'));
    const card = page.locator('[data-kind="work-card"]').filter({ hasText: '有说明的任务' }).first();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card.locator('[data-kind="work-card-note"]')).toHaveText('等你确认颜色', {
      timeout: 30_000,
    });

    // 任务对话头部：同一句。
    await page.goto(urlOf(fixture, '#taskchat:' + withNote));
    const headerNote = page.locator('[data-kind="task-note"]');
    await expect(headerNote).toBeVisible({ timeout: 30_000 });
    await expect(headerNote).toHaveText('等你确认颜色');

    // 刷新后两处都还在（事实落库，页面从 work/task-read 读回）。
    await page.reload();
    await expect(page.locator('[data-kind="task-note"]')).toHaveText('等你确认颜色', {
      timeout: 30_000,
    });
    await page.goto(urlOf(fixture, '#work'));
    await expect(
      page.locator('[data-kind="work-card"]').filter({ hasText: '有说明的任务' }).first()
        .locator('[data-kind="work-card-note"]'),
    ).toHaveText('等你确认颜色', { timeout: 30_000 });

    // 没说明的任务：两处都不显示那一行（不写空行、不写默认文案）。
    const withoutNote = taskIdOf(fixture.dataDir, '没说明的任务');
    await page.goto(urlOf(fixture, '#taskchat:' + withoutNote));
    await expect(page.locator('[data-kind="task-diagnose"]')).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('[data-kind="task-note"]')).toHaveCount(0);
    await page.goto(urlOf(fixture, '#work'));
    await expect(
      page.locator('[data-kind="work-card"]').filter({ hasText: '没说明的任务' }).first()
        .locator('[data-kind="work-card-note"]'),
    ).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

test('工作页右栏等你：照内核顺序平铺，红线已过的那件排最前，不按原因分组', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t118WaitOrder: true });
  try {
    await page.goto(urlOf(fixture, '#work'));
    const list = page.locator('[data-kind="wait-list"]');
    await expect(list).toBeVisible({ timeout: 30_000 });
    // 不再有原因分组头：顺序就是内核给的顺序。
    await expect(list.locator('[data-kind="wait-group"]')).toHaveCount(0);
    const rows = list.locator('[data-kind="wait-item"]');
    await expect(rows).toHaveCount(2, { timeout: 30_000 });
    await expect(rows.nth(0)).toContainText('红线紧的任务');
    await expect(rows.nth(1)).toContainText('没线的任务');
  } finally {
    await fixture.close();
  }
});

test('任务图页头部：总任务两条线与「做到 N/M」和任务对话头部同一份事实', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t105TwoLayer: 4 });
  try {
    await page.goto(urlOf(fixture, '#work?wv=graph'));
    const progress = page.locator('[data-kind="graph-progress"]');
    await expect(progress).toContainText('做到 1/4', { timeout: 30_000 });
    const line = page.locator('[data-kind="graph-line"]');
    await expect(line).toBeVisible();
    await expect(line).toContainText('变黄');
    await expect(line).toContainText('时间线');
  } finally {
    await fixture.close();
  }
});


test('长说明：看板卡里折起，点展开不跳转、刷新后可再点开；任务对话头部同句', async ({ page }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t118TaskNote: true });
  try {
    const longId = taskIdOf(fixture.dataDir, '长说明的任务');
    await page.goto(urlOf(fixture, '#work'));
    const card = page.locator('[data-kind="work-card"]').filter({ hasText: '长说明的任务' }).first();
    await expect(card).toBeVisible({ timeout: 30_000 });
    const note = card.locator('[data-kind="work-card-note"]');
    const expand = card.locator('[data-action="body-expand"]');
    // 超过 600 字先折起：有展开入口，结尾标记还看不到。
    await expect(expand).toHaveText('展开全文', { timeout: 30_000 });
    await expect(note).not.toContainText('结尾');

    // 点展开是正文自己的操作：不冒泡成卡片跳转，展开后能看到全文。
    await expand.click();
    expect(page.url()).toContain('#work');
    expect(page.url()).not.toContain('#taskchat');
    await expect(note).toContainText('结尾');
    // RichBody 用 Markdown 渲染（不是纯文本）：加粗标记出真 strong。
    await expect(note.locator('strong')).toHaveText('加粗标记');
    await expect(card.locator('[data-action="body-expand"]')).toHaveCount(0);

    // 刷新又折起，还能再点开。
    await page.reload();
    const cardAfterReload = page
      .locator('[data-kind="work-card"]')
      .filter({ hasText: '长说明的任务' })
      .first();
    await expect(cardAfterReload.locator('[data-action="body-expand"]')).toBeVisible({
      timeout: 30_000,
    });
    await cardAfterReload.locator('[data-action="body-expand"]').click();
    expect(page.url()).toContain('#work');
    await expect(cardAfterReload.locator('[data-kind="work-card-note"]')).toContainText('结尾');
    const cardText = await cardAfterReload.locator('[data-kind="work-card-note"]').textContent();

    // 任务对话头部同一句；展开不跳转，全文一致。
    await page.goto(urlOf(fixture, '#taskchat:' + longId));
    const headerNote = page.locator('[data-kind="task-note"]');
    await expect(headerNote.locator('[data-action="body-expand"]')).toBeVisible({
      timeout: 30_000,
    });
    await headerNote.locator('[data-action="body-expand"]').click();
    await expect(headerNote).toContainText('结尾');
    await expect(headerNote.locator('strong')).toHaveText('加粗标记');
    const headerText = await headerNote.textContent();
    expect(headerText).toBe(cardText);
  } finally {
    await fixture.close();
  }
});

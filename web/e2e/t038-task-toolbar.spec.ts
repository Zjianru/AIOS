import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { test, expect } from '@playwright/test';
import { startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T038.2：任务对话页顶栏是「任务对话 › 任务标题」，不出现原始 task id；点顶栏回 Kind。
 * D149 合并后页内不再另留「回 Kind 对话」，返回只在顶栏一处。
 */

const TITLE = '把 hello.txt 的判重改成按 url';

const urlOf = (fixture: KernelFixture, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

async function rootLogText(fixture: KernelFixture): Promise<string> {
  const root = JSON.parse(
    await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
  ) as { sessionId: string };
  return readFile(path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl'), 'utf8');
}

/** 根会话日志里 task_accept 回执带的任务 id（等 Kind 真的派出任务）。 */
async function taskIdOf(fixture: KernelFixture): Promise<string> {
  for (let attempt = 0; attempt < 600; attempt += 1) {
    const match = /已派出任务 ([0-9a-f]+)。/.exec(await rootLogText(fixture));
    if (match) return match[1];
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  throw new Error('等不到 Kind 派出任务');
}

test('任务对话顶栏显示任务标题、可点回 Kind，不出现 task id', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t030: 'write' });
  try {
    await page.goto(urlOf(fixture));
    await page.getByPlaceholder('和 Kind 说…').fill('把 hello.txt 的判重改成按 url');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const taskId = await taskIdOf(fixture);

    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({
      timeout: 30_000,
    });
    const toolbar = page.locator('header').first();
    // 顶栏：有任务标题、没有原始 id。
    await expect(toolbar).toContainText(TITLE, { timeout: 30_000 });
    await expect(toolbar).not.toContainText(taskId);
    // 点顶栏回 Kind 主页面。
    await page.locator('[data-kind="toolbar-back"]').click();
    await expect(page).toHaveURL(/#kind/);
    await expect(page.getByPlaceholder('和 Kind 说…')).toBeVisible();
  } finally {
    await fixture.close();
  }
});

test('任务菜单取消任务：产品确认框（无原生 confirm），取消后输入框灰、菜单已关闭项灰', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t030: 'write' });
  try {
    await page.goto(urlOf(fixture));
    await page.getByPlaceholder('和 Kind 说…').fill('把 hello.txt 的判重改成按 url');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const taskId = await taskIdOf(fixture);
    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({ timeout: 30_000 });
    // 等这一轮报告落地（页头「待你核」）：这是「已报告、原宿主已放掉」的取消接缝，
    // 不是仍在跑的宿主被正常停下。状态由内核事实决定，不用固定等待代替。
    await expect(page.locator('[data-kind="task-state"]')).toContainText('待你核', {
      timeout: 60_000,
    });
    let nativeDialog = false;
    page.on('dialog', async (dialog) => {
      nativeDialog = true;
      await dialog.dismiss();
    });
    await page.locator('[data-kind="task-menu"]').click();
    await page.locator('[data-kind="task-cancel"]').click();
    // 产品确认框（照原型 CancelTaskDialog）：标题/说明原文，不用浏览器原生 confirm。
    const dialog = page.locator('[data-kind="cancel-task-dialog"]');
    await expect(dialog).toBeVisible({ timeout: 30_000 });
    await expect(dialog).toContainText('取消「' + TITLE + '」？');
    await expect(dialog).toContainText('放弃后续推进');
    expect(nativeDialog).toBe(false);
    await dialog.locator('[data-kind="cancel-task-confirm"]').click();
    await page.waitForTimeout(2000);
    const footer = page.locator('[data-kind="task-cancelled-input"]');
    await expect(footer).toBeVisible({ timeout: 30_000 });
    // 已报告、原宿主已放掉的执行没有同一执行的正式收束结果：按实际状态报未确认。
    await expect(footer).toHaveAttribute('data-state', 'unconfirmed', { timeout: 30_000 });
    await expect(footer).toContainText('取消已登记');
    await expect(footer).not.toContainText('已确认取消');
    await expect(page.locator('[data-pane="task-conversation"]')).not.toContainText('和 ThinAgent 说');
  } finally {
    await fixture.close();
  }
});


/** 取消任务的产品确认框要列出会一起取消的下游（照任务图事实）。 */
async function taskIdByTitle(dataDir: string, title: string): Promise<string> {
  const { DatabaseSync } = await import('node:sqlite');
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

test('取消任务确认框列出一起取消的下游，确认后下游也取消', async ({ page }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t062TaskGraphs: true });
  try {
    const upstream = await taskIdByTitle(fixture.dataDir, '查 A');
    const downstream = await taskIdByTitle(fixture.dataDir, '写 C');
    await page.goto(urlOf(fixture, '#taskchat:' + upstream));
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({ timeout: 30_000 });
    let nativeDialog = false;
    page.on('dialog', async (dialog) => {
      nativeDialog = true;
      await dialog.dismiss();
    });
    await page.locator('[data-kind="task-menu"]').click();
    await page.locator('[data-kind="task-cancel"]').click();
    const dialog = page.locator('[data-kind="cancel-task-dialog"]');
    await expect(dialog).toBeVisible({ timeout: 30_000 });
    const list = dialog.locator('[data-kind="cancel-downstream"]');
    await expect(list).toBeVisible();
    await expect(list).toContainText('写 C');
    await expect(list).toContainText('一起取消');
    expect(nativeDialog).toBe(false);
    await dialog.locator('[data-kind="cancel-task-confirm"]').click();
    // 本任务与列出的下游都取消：两页都显示取消后的固定说明。
    await expect(page.locator('[data-kind="task-cancelled-input"]')).toBeVisible({ timeout: 30_000 });
    await page.goto(urlOf(fixture, '#taskchat:' + downstream));
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('[data-kind="task-cancelled-input"]')).toBeVisible({ timeout: 30_000 });
  } finally {
    await fixture.close();
  }
});

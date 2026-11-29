import { test, expect } from '@playwright/test';
import { DatabaseSync } from 'node:sqlite';
import path from 'node:path';
import { startKernelFixture } from './service-fixture';

/** T120：里程碑先写检查——结果卡逐条结果、任务页两版检查（差异 + 理由）。 */

const urlOf = (fixture: { baseUrl: string; token: string }, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

const resultCard = (page: import('@playwright/test').Page, title: string) =>
  page
    .locator('[data-kind="task-result"]')
    .filter({ has: page.locator('[data-kind="task-title"]', { hasText: title }) })
    .first();

type CheckVersionItem = { kind: string; text: string; command?: string };

/** 读任务库里门任务的行（测试直接给库加一版检查，页面照 task-read 现算）。 */
function findGate(dataDir: string): { id: string; title: string } {
  const db = new DatabaseSync(path.join(dataDir, 'tasks.sqlite'), { readOnly: true });
  try {
    const rows = db.prepare('SELECT value FROM task ORDER BY rowid').all() as { value: string }[];
    for (const row of rows) {
      const task = JSON.parse(row.value) as {
        id: string;
        title: string;
        gate?: { checks?: unknown } | null;
      };
      if (task.title === '独立核查' && task.gate) {
        return { id: task.id, title: task.title };
      }
    }
  } finally {
    db.close();
  }
  throw new Error('没找到里程碑门任务');
}

/** 直接改任务库给门追加第 2 版检查。 */
function appendSecondVersion(dataDir: string, gateId: string, items: CheckVersionItem[]) {
  const file = path.join(dataDir, 'tasks.sqlite');
  for (let attempt = 0; attempt < 40; attempt += 1) {
    const db = new DatabaseSync(file);
    try {
      db.exec('PRAGMA busy_timeout = 2000');
      const rows = db.prepare('SELECT id, value FROM task').all() as {
        id: string;
        value: string;
      }[];
      let changed = false;
      for (const row of rows) {
        if (row.id !== gateId) continue;
        const task = JSON.parse(row.value) as {
          gate?: { checks?: { version: number; requirement_version: number; frozen_at: number; versions: unknown[] } };
        };
        const checks = task.gate?.checks;
        if (!checks || checks.version !== 1) continue;
        checks.version = 2;
        checks.frozen_at = Date.now();
        checks.versions.push({
          version: 2,
          requirement_version: checks.requirement_version,
          items,
          reason: '用户说漏了交付检查',
          at: Date.now(),
        });
        db.prepare('UPDATE task SET value = ? WHERE id = ?').run(JSON.stringify(task), row.id);
        changed = true;
      }
      if (changed) return;
    } catch {
      // 库被 serve 占着时重试。
    } finally {
      db.close();
    }
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
  }
  throw new Error('改任务库写不进第 2 版检查');
}

test('里程碑先写检查：结果卡逐条退出码，任务页两版检查/差异/理由', async ({ page }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t053Gate: true });
  try {
    await page.goto(urlOf(fixture, '#kind'));
    await page
      .getByPlaceholder('和 Kind 说…')
      .fill('先查 notes.md 有几行，改完找个独立的核查看一眼，我来拍板，过了再写结果');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const confirm = page.locator('[data-kind="confirm-card"]').first();
    await expect(confirm).toBeVisible({ timeout: 40_000 });
    await confirm.locator('[data-action="card-option"]').first().click();
    await confirm.locator('[data-action="card-confirm"]').click();
    await expect(confirm).toHaveAttribute('data-state', 'done', { timeout: 40_000 });

    // 门卡：检查逐条结果（两条可执行项，退出码 0），版本链第一版。
    const gateCard = resultCard(page, '独立核查');
    await expect(gateCard).toBeVisible({ timeout: 90_000 });
    const rows = gateCard.locator('[data-kind="gate-check-result"]');
    await expect(rows).toHaveCount(2, { timeout: 60_000 });
    await expect(rows.first()).toHaveAttribute('data-exit', '0');
    await expect(rows.first()).toHaveAttribute('data-passed', 'true');
    await gateCard.locator('[data-kind="gate-checks-versions-toggle"]').click();
    await expect(gateCard.locator('[data-kind="gate-check-version"]')).toHaveCount(1);
    await expect(gateCard.locator('[data-kind="gate-check-version"]').first()).toContainText(
      '第 1 版检查',
    );

    // 给门任务库加第 2 版检查（页面从 task-read 读版本链，不需要新接口）。
    const gate = findGate(fixture.dataDir);
    appendSecondVersion(fixture.dataDir, gate.id, [
      { kind: 'executable', text: '输出 ok', command: 'true' },
      { kind: 'executable', text: '再跑一次也过', command: 'true' },
      { kind: 'criteria', text: '交付里有 README' },
    ]);

    await page.goto(urlOf(fixture, '#taskchat:' + gate.id));
    const versions = page.locator('[data-kind="review-check-version"]');
    await expect(versions).toHaveCount(2, { timeout: 60_000 });
    await expect(versions.first()).toContainText('第 1 版检查');
    await expect(versions.last()).toContainText('第 2 版检查');
    await expect(versions.last()).toContainText('理由：用户说漏了交付检查');
    await expect(page.locator('[data-kind="review-check-version-diff"]')).toContainText(
      '新增 交付里有 README',
    );
    // 旧版保留：第 1 版仍是两条可执行项。
    await expect(versions.first().locator('[data-kind="review-check-items"] li')).toHaveCount(2);
  } finally {
    await fixture.close();
  }
});
test('Kind 建议检查里程碑：卡上两行选项，选不带里程碑就删掉不放', async ({ page }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t053Gate: true });
  try {
    await page.goto(urlOf(fixture, '#kind'));
    await page
      .getByPlaceholder('和 Kind 说…')
      .fill('先查 notes.md 有几行，改完找个独立的核查看一眼，我来拍板，过了再写结果');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const confirm = page.locator('[data-kind="confirm-card"]').first();
    await expect(confirm).toBeVisible({ timeout: 40_000 });
    // 建议列在卡上：里程碑那行照实写；另给一行「不要检查里程碑」。
    await expect(confirm).toContainText('里程碑，结果由你判');
    const options = confirm.locator('[data-action="card-option"]');
    await expect(options).toHaveCount(2);
    await expect(options.nth(1)).toContainText('不要检查里程碑，直接开跑');
    await options.nth(1).click();
    await confirm.locator('[data-action="card-confirm"]').click();
    await expect(confirm).toHaveAttribute('data-state', 'done', { timeout: 40_000 });
    await expect(confirm).toContainText('没放检查里程碑');
    // 图里没有里程碑：任务库里没有门任务，也没有「独立核查」卡。
    const db = new DatabaseSync(path.join(fixture.dataDir, 'tasks.sqlite'), { readOnly: true });
    let gates = 0;
    let roots = 0;
    try {
      const rows = db.prepare('SELECT value FROM task ORDER BY rowid').all() as {
        value: string;
      }[];
      for (const row of rows) {
        const task = JSON.parse(row.value) as { gate?: unknown; parent?: string | null };
        if (task.gate) gates += 1;
        if (!task.parent) roots += 1;
      }
    } finally {
      db.close();
    }
    expect(gates).toBe(0);
    expect(roots).toBe(1);
    await expect(resultCard(page, '独立核查')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

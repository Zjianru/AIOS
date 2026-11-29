import { test, expect, type APIRequestContext } from '@playwright/test';
import { DatabaseSync } from 'node:sqlite';
import path from 'node:path';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T123.4：改执行默认（阈值/变色/提醒）后，五个显示面都当场按新默认变。
 * 现在页、图页头部两条线、任务对话头部、Kind 对话任务卡、工作页右栏等你排序；
 * 内核 exec-lines-update 发 settings/changed + 受影响总任务的 task-changed（D175）。
 */

interface StoredTask {
  id: string;
  title: string;
  created_at: number;
}

function tasksOf(dataDir: string): StoredTask[] {
  const db = new DatabaseSync(path.join(dataDir, 'tasks.sqlite'), { readOnly: true });
  try {
    const rows = db.prepare('SELECT value FROM task ORDER BY rowid').all() as { value: string }[];
    return rows.map((row) => JSON.parse(row.value) as StoredTask);
  } finally {
    db.close();
  }
}

function taskIdOf(dataDir: string, title: string): string {
  const task = tasksOf(dataDir).find((row) => row.title === title);
  if (!task) throw new Error('找不到任务：' + title);
  return task.id;
}

/** 本地时间「YYYY-MM-DD HH:MM」：与内核 deadline_local 的解析口径一致。 */
function localDeadline(at: number): string {
  const date = new Date(at);
  const pad = (value: number) => String(value).padStart(2, '0');
  return (
    date.getFullYear() +
    '-' +
    pad(date.getMonth() + 1) +
    '-' +
    pad(date.getDate()) +
    ' ' +
    pad(date.getHours()) +
    ':' +
    pad(date.getMinutes())
  );
}

async function setDefaultYellowPct(request: APIRequestContext, fixture: KernelFixture, pct: number) {
  const updated = await apiPost(request, fixture, { method: 'exec-lines-update', yellowPct: pct });
  expect(updated.ok()).toBeTruthy();
}

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

test('改执行默认：现在页那一行当场按新阈值变', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t105TwoLayer: 4 });
  try {
    await page.goto(urlOf(fixture, '#now'));
    const line = page
      .locator('[data-kind="now-advancing-card"]')
      .filter({ hasText: '两层图' })
      .first()
      .locator('[data-kind="now-line"]');
    await expect(line).toContainText('变黄 33%', { timeout: 30_000 });
    await setDefaultYellowPct(request, fixture, 10);
    await expect(line).toContainText('变黄 10%', { timeout: 15_000 });
  } finally {
    await fixture.close();
  }
});

test('改执行默认：图页头部两条线当场变', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t105TwoLayer: 4 });
  try {
    await page.goto(urlOf(fixture, '#work?wv=graph'));
    const line = page.locator('[data-kind="graph-line"]');
    await expect(line).toContainText('变黄 33%', { timeout: 30_000 });
    await setDefaultYellowPct(request, fixture, 10);
    await expect(line).toContainText('变黄 10%', { timeout: 15_000 });
  } finally {
    await fixture.close();
  }
});

test('改执行默认：任务对话头部那一行当场变', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t105TwoLayer: 4 });
  try {
    const rootId = taskIdOf(fixture.dataDir, '两层图：先把范围拆开');
    await page.goto(urlOf(fixture, '#taskchat:' + rootId));
    const line = page.locator('[data-kind="task-line"]').first();
    await expect(line).toContainText('变黄 33%', { timeout: 30_000 });
    await setDefaultYellowPct(request, fixture, 10);
    await expect(line).toContainText('变黄 10%', { timeout: 15_000 });
  } finally {
    await fixture.close();
  }
});

test('改执行默认：Kind 对话里的任务卡当场变', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ taskResult: 'live' });
  try {
    await page.goto(urlOf(fixture, '#kind'));
    await page.getByPlaceholder('和 Kind 说…').fill('帮我查一下新闻归档里的判重规则');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const line = page.locator('[data-kind="task-dispatch-lines"]').last();
    await expect(line).toContainText('变黄 33%', { timeout: 30_000 });
    await setDefaultYellowPct(request, fixture, 10);
    await expect(line).toContainText('变黄 10%', { timeout: 15_000 });
  } finally {
    await fixture.close();
  }
});

test('改执行默认：工作页右栏等你排序按新线当场变', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t123WaitLinePush: true });
  try {
    const tasks = tasksOf(fixture.dataDir);
    const plain = tasks.find((task) => task.title === '跟默认的任务');
    const owned = tasks.find((task) => task.title === '单独改过阈值的任务');
    expect(plain).toBeTruthy();
    expect(owned).toBeTruthy();
    const now = Date.now();
    // 跟默认的那件：用掉约 50% 时间线（默认 33/67 → 黄）；单独改过的那件：45%，并自己定 10/90。
    const plainDeadline = plain!.created_at + 2 * (now - plain!.created_at);
    const ownedDeadline = owned!.created_at + (now - owned!.created_at) / 0.45;
    const lineOf = async (task: StoredTask, extra: Record<string, number>, deadline: number) => {
      const details: Record<string, unknown> = { task_id: task.id, ...extra, deadline_local: localDeadline(deadline) };
      const response = await apiPost(request, fixture, { method: 'action-act', action: 'task_red_lines', details });
      expect(response.ok()).toBeTruthy();
    };
    await lineOf(plain!, {}, plainDeadline);
    await lineOf(owned!, { yellow_pct: 10, red_pct: 90 }, ownedDeadline);

    await page.goto(urlOf(fixture, '#work'));
    const items = page.locator('[data-kind="wait-list"] [data-kind="wait-item"]');
    await expect(items).toHaveCount(2, { timeout: 30_000 });
    // 初始：两件都按各自线算；单独改过的那件越过黄点多，排前面。
    await expect(items.nth(0)).toContainText('单独改过阈值的任务', { timeout: 15_000 });
    await expect(items.nth(1)).toContainText('跟默认的任务');

    // 改默认变红 67 → 40：跟默认的那件时间线约 50% 直接变红，排序当场换。
    const updated = await apiPost(request, fixture, { method: 'exec-lines-update', redPct: 40 });
    expect(updated.ok()).toBeTruthy();
    await expect(items.nth(0)).toContainText('跟默认的任务', { timeout: 15_000 });
    await expect(items.nth(1)).toContainText('单独改过阈值的任务');
  } finally {
    await fixture.close();
  }
});

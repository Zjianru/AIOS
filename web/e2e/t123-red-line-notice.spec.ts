import { test, expect } from '@playwright/test';
import { DatabaseSync } from 'node:sqlite';
import path from 'node:path';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T123.5：越过红线阈值按 D156 发「只要知道」提醒——只有开了提醒的总任务发；
 * 进通知（页面显示）并记进根会话；内核每次越过只发一次，页面只负责显示。
 */

interface StoredTask {
  id: string;
  title: string;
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

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

test('越过红线阈值：Kind 页显示「只要知道」，根会话记一条，只发一次', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ taskResult: 'live' });
  try {
    await page.goto(urlOf(fixture, '#kind'));
    await page.getByPlaceholder('和 Kind 说…').fill('帮我查一下新闻归档里的判重规则');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await expect(page.locator('[data-kind="task-result"]').last()).toBeVisible({ timeout: 30_000 });
    const task = tasksOf(fixture.dataDir).find((row) => row.title.includes('判重规则'));
    expect(task).toBeTruthy();

    // 用户给硬期限 + 打开提醒（直接给值）；随后把默认变黄阈值调到 1%，立刻越过。
    const line = await apiPost(request, fixture, {
      method: 'action-act',
      action: 'task_red_lines',
      details: {
        task_id: task!.id,
        deadline_local: localDeadline(Date.now() + 120_000),
        notify: true,
      },
    });
    expect(line.ok()).toBeTruthy();
    const updated = await apiPost(request, fixture, { method: 'exec-lines-update', yellowPct: 1 });
    expect(updated.ok()).toBeTruthy();

    const notice = page.locator('[data-kind="just-know-notice"]');
    await expect(notice).toHaveCount(1, { timeout: 30_000 });
    await expect(notice).toContainText('越过黄点');

    // 记进根会话（只要知道的历史），用红线索专用的 requestId。
    const follow = await apiPost(request, fixture, { method: 'follow', lastSeq: 0 });
    const events = await follow.text();
    expect(events).toContain('red-line-notice:');
    expect(events).toContain('red_line_notice');
    await expect(notice).toHaveCount(1);
  } finally {
    await fixture.close();
  }
});

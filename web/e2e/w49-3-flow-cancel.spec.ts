import { existsSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

/** W49.3：取消总任务图——预览同一范围；在跑的真停或如实未确认；Flow/Task 读回同一结算，已交付可回看。 */

const urlOf = (fixture: { baseUrl: string; token: string }, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

async function findTask(dataDir: string, title: string): Promise<Record<string, any>> {
  const db = new DatabaseSync(path.join(dataDir, 'tasks.sqlite'), { readOnly: true });
  try {
    const rows = db.prepare('SELECT value FROM task ORDER BY rowid').all() as { value: string }[];
    for (const row of rows) {
      const task = JSON.parse(row.value) as Record<string, any>;
      if (task.title === title) return task;
    }
  } finally {
    db.close();
  }
  throw new Error('找不到任务：' + title);
}

test('取消总任务图：预览同源、原交付保留、在跑真停、Flow 与 Task 读回已取消', async ({
  page,
  request,
}) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ w493: true });
  try {
    const enabled = await apiPost(request, fixture, { method: 'settings-update', bash: true });
    expect(enabled.ok()).toBeTruthy();
    await page.goto(urlOf(fixture));
    await page
      .getByPlaceholder('和 Kind 说…')
      .fill(
        '把内容运营用到这个项目上：先收集三家竞品的公开定价，再对照收集交出的对比表复核，把结果写进 notes.md。',
      );
    await page.getByRole('button', { name: '发送', exact: true }).click();

    const confirm = page.locator('[data-kind="confirm-card"]').first();
    await expect(confirm).toBeVisible({ timeout: 60_000 });
    await expect(confirm).toContainText('收集', { timeout: 20_000 });
    await confirm.locator('[data-action="card-option"]').first().click();
    await confirm.locator('[data-action="card-confirm"]').click();
    await expect(confirm).toHaveAttribute('data-state', 'done', { timeout: 60_000 });

    // 第一件真跑完并接受；第二件随后开跑，停在 bash 信号上。
    const collected = page
      .locator('[data-kind="task-result"]')
      .filter({ has: page.locator('[data-kind="task-title"]', { hasText: '收集' }) })
      .first();
    await expect(collected).toBeVisible({ timeout: 90_000 });
    await collected.locator('[data-kind="task-accept"]').click();
    await expect(collected.locator('[data-kind="task-accepted"]')).toBeVisible({
      timeout: 20_000,
    });

    const root = await findTask(fixture.dataDir, '内容运营 · W493');
    const collectedTask = await findTask(fixture.dataDir, '收集');
    const reviewTask = await findTask(fixture.dataDir, '复核');
    await expect
      .poll(
        () => existsSync(path.join(reviewTask.cwd, 'c2-started')) && Boolean(reviewTask.cwd),
        { timeout: 60_000 },
      )
      .toBe(true);

    // 任务页取消：预览只列还没关闭的复核；已交付的收集不连带。
    await page.goto(urlOf(fixture, '#taskchat:' + root.id));
    await page.locator('[data-kind="task-menu"]').click();
    const cancelItem = page.locator('[data-kind="task-cancel"]');
    await expect(cancelItem).toBeEnabled({ timeout: 30_000 });
    await cancelItem.click();
    const dialog = page.locator('[data-kind="cancel-task-dialog"]');
    await expect(dialog).toBeVisible({ timeout: 30_000 });
    const downstream = dialog.locator('[data-kind="cancel-downstream"]');
    await expect(downstream).toContainText('复核');
    await expect(downstream).not.toContainText('收集');
    await dialog.locator('[data-kind="cancel-task-confirm"]').click();

    // 原 owner 真停第二件后，页头读回已取消。
    const cancelled = page.locator('[data-kind="task-cancelled-input"]');
    await expect(cancelled).toHaveAttribute('data-state', 'cancelled', { timeout: 60_000 });
    await expect(cancelled).toContainText('已确认取消');
    await expect(page.locator('[data-kind="task-cancelled-input"]')).not.toHaveAttribute(
      'data-state',
      'unconfirmed',
    );
    const reviewNow = await findTask(fixture.dataDir, '复核');
    const reviewAttempt = (reviewNow.runs ?? []).flatMap((run: any) => run.attempts ?? []).at(-1);
    expect(reviewAttempt?.end, '在跑的复核 Attempt 要写正式停止终态').toBe('stopped');
    expect(reviewAttempt?.ended_at, '停止要有时间').toBeTruthy();
    expect(
      (reviewNow.reports ?? []).length,
      '取消后不应再有新报告',
    ).toBe(0);
    expect(reviewNow.cancelled?.settlement?.state).toBe('cancelled');

    // 同一轮在 Flow 页读回同一结算；已交付的收集仍在。
    await page.goto(urlOf(fixture, '#flow'));
    const flowRow = page.locator('[data-kind="flow-row"]').filter({ hasText: '内容运营' }).first();
    await expect(flowRow).toBeVisible({ timeout: 30_000 });
    await flowRow.click();
    await page.locator('[data-kind="flow-tab-instances"]').click();
    const instance = page.locator(
      '[data-kind="flow-instance"][data-instance-id="' + root.id + '"]',
    );
    await expect(instance).toBeVisible({ timeout: 30_000 });
    await expect(instance).toHaveAttribute('data-state', 'done');
    await expect(instance).toContainText('已取消');
    await expect(instance).not.toContainText('收束中');
    await expect(instance).not.toContainText('未确认');
    await expect(instance).not.toContainText('已完成');

    // 已交付成果仍能打开：收集页保留交付记录，并且没有取消页脚。
    await page.goto(urlOf(fixture, '#taskchat:' + collectedTask.id));
    const delivery = page.locator('[data-kind="task-delivery"]');
    await expect(delivery).toBeVisible({ timeout: 30_000 });
    await expect(delivery).toContainText('你接受了');
    await expect(page.locator('[data-kind="task-cancelled-input"]')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

test('Kind 取消卡：真确认后内核停掉在跑成员，任务页读回同一保存事实', async ({
  page,
  request,
}) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ w493: true });
  try {
    const enabled = await apiPost(request, fixture, { method: 'settings-update', bash: true });
    expect(enabled.ok()).toBeTruthy();
    await page.goto(urlOf(fixture));
    await page
      .getByPlaceholder('和 Kind 说…')
      .fill(
        '把内容运营用到这个项目上：先收集三家竞品的公开定价，再对照收集交出的对比表复核，把结果写进 notes.md。',
      );
    await page.getByRole('button', { name: '发送', exact: true }).click();

    const confirm = page.locator('[data-kind="confirm-card"]').first();
    await expect(confirm).toBeVisible({ timeout: 60_000 });
    await expect(confirm).toContainText('收集', { timeout: 20_000 });
    await confirm.locator('[data-action="card-option"]').first().click();
    await confirm.locator('[data-action="card-confirm"]').click();
    await expect(confirm).toHaveAttribute('data-state', 'done', { timeout: 60_000 });

    const collected = page
      .locator('[data-kind="task-result"]')
      .filter({ has: page.locator('[data-kind="task-title"]', { hasText: '收集' }) })
      .first();
    await expect(collected).toBeVisible({ timeout: 90_000 });
    await collected.locator('[data-kind="task-accept"]').click();
    await expect(collected.locator('[data-kind="task-accepted"]')).toBeVisible({
      timeout: 20_000,
    });

    // 第二件真跑起来：Flow 实例读「在途 1」，不靠查库或假造执行。
    await page.goto(urlOf(fixture, '#flow'));
    const flowRow = page.locator('[data-kind="flow-row"]').filter({ hasText: '内容运营' }).first();
    await expect(flowRow).toBeVisible({ timeout: 30_000 });
    await flowRow.click();
    await page.locator('[data-kind="flow-tab-instances"]').click();
    const instance = page.locator('[data-kind="flow-instance"]').first();
    await expect(instance).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('[data-kind="flow-value"]').first()).toContainText('在途 1', {
      timeout: 30_000,
    });

    // 回 Kind，等收集的 relay 轮先结束，再让 Kind 出取消卡。
    await page.goto(urlOf(fixture));
    await expect(page.getByText('收到结果了。').first()).toBeVisible({ timeout: 60_000 });
    await page.getByPlaceholder('和 Kind 说…').fill('把刚才那组任务取消掉');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const cancelCard = page
      .locator('[data-kind="confirm-card"]')
      .filter({ hasText: '取消任务图' })
      .last();
    await expect(cancelCard).toBeVisible({ timeout: 60_000 });
    await expect(cancelCard).toContainText('复核');
    await expect(cancelCard).not.toContainText('收集');
    await cancelCard.locator('[data-action="card-option"]').first().click();
    await cancelCard.locator('[data-action="card-confirm"]').click();
    // Kind 卡确实提交了正式取消动作：回执说登记结果。
    await expect(cancelCard).toHaveAttribute('data-state', 'done', { timeout: 60_000 });
    await expect(cancelCard).toContainText('取消已登记');

    // 内核收束后，同一实例在 Flow 与任务页读回同一份已保存结算。
    await page.goto(urlOf(fixture, '#flow'));
    await expect(flowRow).toBeVisible({ timeout: 30_000 });
    await flowRow.click();
    await page.locator('[data-kind="flow-tab-instances"]').click();
    await expect(instance).toBeVisible({ timeout: 30_000 });
    await expect(instance).toHaveAttribute('data-state', 'done', { timeout: 60_000 });
    await expect(instance).toContainText('已取消');
    await expect(instance).not.toContainText('收束中');
    await expect(instance).not.toContainText('未确认');
    await expect(page.locator('[data-kind="flow-value"]').first()).toContainText('在途 0');
    await instance.getByRole('button', { name: '任务', exact: true }).click();
    await expect(page).toHaveURL(/#taskchat:/);
    const footer = page.locator('[data-kind="task-cancelled-input"]');
    await expect(footer).toHaveAttribute('data-state', 'cancelled', { timeout: 60_000 });
    await expect(footer).toContainText('已确认取消，受影响的工作不再推进。');
  } finally {
    await fixture.close();
  }
});

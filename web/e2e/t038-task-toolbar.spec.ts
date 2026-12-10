import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { test, expect, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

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

type SavedCancellation = {
  at?: number;
  from?: unknown;
  source?: unknown;
  scope?: unknown;
  settlement?: unknown;
} | null;

/** 整份已保存取消对象：登记事实是 at/scope/source；settlement 由既有异步 owner 合法推进。 */
async function cancelledOf(dataDir: string, taskId: string): Promise<SavedCancellation> {
  const { DatabaseSync } = await import('node:sqlite');
  const db = new DatabaseSync(path.join(dataDir, 'tasks.sqlite'), { readOnly: true });
  try {
    const row = db.prepare('SELECT value FROM task WHERE id = ?').get(taskId) as
      | { value: string }
      | undefined;
    if (!row) throw new Error('夹具里没有任务：' + taskId);
    const task = JSON.parse(row.value) as { cancelled?: SavedCancellation };
    return task.cancelled ?? null;
  } finally {
    db.close();
  }
}

function countOf(text: string, needle: string): number {
  return text.split(needle).length - 1;
}

async function stripCancellationShape(dataDir: string, taskId: string): Promise<void> {
  const { DatabaseSync } = await import('node:sqlite');
  const db = new DatabaseSync(path.join(dataDir, 'tasks.sqlite'));
  try {
    const row = db.prepare('SELECT value FROM task WHERE id = ?').get(taskId) as
      | { value: string }
      | undefined;
    if (!row) throw new Error('夹具里没有任务：' + taskId);
    const task = JSON.parse(row.value) as { cancelled?: Record<string, unknown> };
    if (!task.cancelled) throw new Error('夹具里任务没有取消记录：' + taskId);
    delete task.cancelled.scope;
    delete task.cancelled.settlement;
    db.prepare('UPDATE task SET value = ? WHERE id = ?').run(JSON.stringify(task), taskId);
  } finally {
    db.close();
  }
}

/**
 * 把同一次真实取消退回它登记事务里自己写过的「收束中」形状（保留原 at 和原 Attempt）；
 * 读面仍由内核按存储事实现算。这是已保存事实的投影，不是观测到的状态迁移，
 * 用来稳定覆盖菜单在 settling 的措辞，不抢异步收束的时间窗。
 */
async function rewindSettlementToSettling(dataDir: string, taskId: string): Promise<void> {
  const { DatabaseSync } = await import('node:sqlite');
  const db = new DatabaseSync(path.join(dataDir, 'tasks.sqlite'));
  try {
    const row = db.prepare('SELECT value FROM task WHERE id = ?').get(taskId) as
      | { value: string }
      | undefined;
    if (!row) throw new Error('夹具里没有任务：' + taskId);
    const task = JSON.parse(row.value) as {
      cancelled?: {
        at?: number;
        settlement?: { state?: string; at?: number; attempt_id?: number };
      };
    };
    const cancelled = task.cancelled;
    if (!cancelled || typeof cancelled.at !== 'number') {
      throw new Error('夹具里任务没有取消时间：' + taskId);
    }
    if (typeof cancelled.settlement?.attempt_id !== 'number') {
      throw new Error('夹具里这次取消没有原 Attempt：' + taskId);
    }
    cancelled.settlement = {
      state: 'settling',
      at: cancelled.at,
      attempt_id: cancelled.settlement.attempt_id,
    };
    db.prepare('UPDATE task SET value = ? WHERE id = ?').run(JSON.stringify(task), taskId);
  } finally {
    db.close();
  }
}

/** 菜单里的取消说明与页脚是同一句：开启菜单前先等上一次菜单退场。 */
async function openCancelMenu(page: Page) {
  await expect(page.locator('[role="menu"]')).toHaveCount(0);
  await page.locator('[data-kind="task-menu"]').click();
  const item = page.locator('[data-kind="task-cancel"]');
  await expect(item).toBeVisible();
  return item;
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
    // 菜单读同一条取消事实：登记未确认时只说登记，不再报「已经取消了」。
    const unconfirmedItem = await openCancelMenu(page);
    await expect(unconfirmedItem).toHaveAttribute('data-disabled', '');
    await expect(unconfirmedItem).not.toContainText('已经取消了');
    await expect(unconfirmedItem).toContainText('取消已登记');
    await expect(unconfirmedItem.locator('[data-kind="task-cancel-note"]')).toHaveText(
      (await footer.innerText()).trim(),
    );
    await page.keyboard.press('Escape');
    await expect(page.locator('[data-pane="task-conversation"]')).not.toContainText('和 ThinAgent 说');
  } finally {
    await fixture.close();
  }
});

test('取消确认框预览后任务已被取消：0 项不报登记、保留原因且不新增写入', async ({
  page,
  request,
}) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t030: 'write' });
  try {
    await page.goto(urlOf(fixture));
    await page.getByPlaceholder('和 Kind 说…').fill('把 hello.txt 的判重改成按 url');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const taskId = await taskIdOf(fixture);
    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({ timeout: 30_000 });

    await page.locator('[data-kind="task-menu"]').click();
    const describedResponse = page.waitForResponse(
      (response) =>
        response.request().method() === 'POST' &&
        response.url().endsWith('/api') &&
        (response.request().postData() ?? '').includes('"action-describe"'),
    );
    await page.locator('[data-kind="task-cancel"]').click();
    const dialog = page.locator('[data-kind="cancel-task-dialog"]');
    await expect(dialog).toBeVisible({ timeout: 30_000 });
    const described = (await (await describedResponse).json()) as {
      details?: { task_ids?: string[]; scope?: string[] };
    };
    const effectiveDetails = described.details ?? { task_ids: [taskId] };

    // 预览后由另一入口取消同一任务，确认时真实返回 0 项。
    const external = await apiPost(request, fixture, {
      method: 'action-act',
      action: 'cancel_tasks',
      details: { task_ids: [taskId] },
    });
    expect(external.ok()).toBeTruthy();
    const before = await cancelledOf(fixture.dataDir, taskId);
    expect(before).not.toBeNull();
    expect(typeof before?.at, '登记 at 是真实数值').toBe('number');
    expect(before?.at).toBeGreaterThan(0);

    // 绑住点击确认这一次真正发出的 action-act，并核它带的真实目标。
    const [confirmed] = await Promise.all([
      page.waitForResponse((response) => {
        if (response.request().method() !== 'POST' || !response.url().endsWith('/api')) {
          return false;
        }
        try {
          const body = JSON.parse(response.request().postData() ?? '{}') as {
            method?: string;
            action?: string;
          };
          return body.method === 'action-act' && body.action === 'cancel_tasks';
        } catch {
          return false;
        }
      }),
      dialog.locator('[data-kind="cancel-task-confirm"]').click(),
    ]);
    const confirmRequest = JSON.parse(confirmed.request().postData() ?? '{}') as {
      method?: string;
      action?: string;
      details?: { task_ids?: string[]; scope?: string[] };
    };
    expect(confirmRequest.method, '确认请求是 action-act').toBe('action-act');
    expect(confirmRequest.action, '确认请求动作是 cancel_tasks').toBe('cancel_tasks');
    expect(confirmRequest.details?.task_ids, '确认请求含真实目标 taskId').toContain(taskId);
    expect(confirmRequest.details, '确认请求沿用 describe 的完整目标范围').toEqual(effectiveDetails);
    const outcome = (await confirmed.json()) as {
      summary: string;
      data?: { cancelled?: unknown[]; refused?: { reason?: string }[] };
    };
    expect(outcome.data?.cancelled, '本次确认没有新增取消').toEqual([]);
    expect(outcome.summary, '服务 summary 保留已有取消事实').toContain('已确认取消');
    expect(outcome.summary).toContain('没取消');

    const cancelToasts = page
      .locator('[data-sonner-toast]')
      .filter({ hasText: /没取消|取消已登记/ });
    await expect(cancelToasts, '本次动作只产生一条取消结果').toHaveCount(1, {
      timeout: 30_000,
    });
    const text = (await cancelToasts.innerText()).trim();
    expect(text, 'toast 必须与本次 action-act summary 同源').toBe(outcome.summary);
    expect(countOf(text, '没取消'), '本次没取消只显示一次').toBe(1);
    await expect(cancelToasts).not.toContainText('取消已登记');

    // 既有取消状态从正式 task-read 读口确认；登记 at/scope/source 不变，settlement 可合法推进。
    const readResponse = await apiPost(request, fixture, { method: 'task-read', taskId });
    expect(readResponse.ok()).toBeTruthy();
    const read = (await readResponse.json()) as {
      task: {
        cancelledAt?: number | null;
        cancellation?: { state?: string; message?: string };
      };
    };
    expect(read.task.cancelledAt, '正式读口仍保留原取消时间').toBe(before?.at);
    expect(read.task.cancellation?.state, '正式读口是服务已有的确认取消').toBe('cancelled');
    expect(read.task.cancellation?.message).toContain('已确认取消');

    const after = await cancelledOf(fixture.dataDir, taskId);
    // 0 项确认本身不写；原执行 owner 的既有异步收束只推进 settlement，
    // 登记时间/范围/来源（本次验收口径）都不应变。
    expect(after?.at, '确认 0 项不改原取消时间').toBe(before?.at);
    expect(after?.scope, '确认 0 项不改原取消范围').toEqual(before?.scope);
    expect(after?.source, '确认 0 项不改原取消来源').toBe(before?.source);
  } finally {
    await fixture.close();
  }
});

test('任务对话旧取消记录：只报登记与原执行未确认，仍不可再推进', async ({
  page,
  request,
}) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t030: 'write' });
  try {
    await page.goto(urlOf(fixture));
    await page.getByPlaceholder('和 Kind 说…').fill('把 hello.txt 的判重改成按 url');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const taskId = await taskIdOf(fixture);
    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('[data-kind="task-state"]')).toContainText('待你核', {
      timeout: 60_000,
    });

    const external = await apiPost(request, fixture, {
      method: 'action-act',
      action: 'cancel_tasks',
      details: { task_ids: [taskId] },
    });
    expect(external.ok()).toBeTruthy();
    const footer = page.locator('[data-kind="task-cancelled-input"]');
    await expect(footer).toHaveAttribute('data-state', 'unconfirmed', { timeout: 30_000 });
    // 未确认时菜单也只报登记，和页脚同义。
    const unconfirmedItem = await openCancelMenu(page);
    await expect(unconfirmedItem).toHaveAttribute('data-disabled', '');
    await expect(unconfirmedItem).not.toContainText('已经取消了');
    await expect(unconfirmedItem.locator('[data-kind="task-cancel-note"]')).toHaveText(
      (await footer.innerText()).trim(),
    );
    await page.keyboard.press('Escape');

    // 同一次取消登记时先写的是收束中（绑定原 Attempt）；退回这份已保存投影再读，
    // 菜单与页脚仍须同一句。
    await rewindSettlementToSettling(fixture.dataDir, taskId);
    await page.reload();
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({ timeout: 30_000 });
    await expect(footer).toHaveAttribute('data-state', 'settling', { timeout: 30_000 });
    await expect(footer).toContainText('取消已登记');
    await expect(footer).toContainText('收束');
    const settlingItem = await openCancelMenu(page);
    await expect(settlingItem).toHaveAttribute('data-disabled', '');
    await expect(settlingItem).not.toContainText('已经取消了');
    await expect(settlingItem.locator('[data-kind="task-cancel-note"]')).toHaveText(
      (await footer.innerText()).trim(),
    );
    await page.keyboard.press('Escape');

    // 收窄成旧记录后重开同一任务：登记保留，结算未证，不补终态。
    await stripCancellationShape(fixture.dataDir, taskId);
    await page.reload();
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({ timeout: 30_000 });
    await expect(footer).toHaveAttribute('data-state', 'legacy', { timeout: 30_000 });
    await expect(footer).toContainText('取消已登记');
    await expect(footer).toContainText('原执行未确认');
    await expect(footer).not.toContainText('已经取消了');
    const legacyItem = await openCancelMenu(page);
    await expect(legacyItem).toHaveAttribute('data-disabled', '');
    await expect(legacyItem).not.toContainText('已经取消了');
    await expect(legacyItem.locator('[data-kind="task-cancel-note"]')).toHaveText(
      (await footer.innerText()).trim(),
    );
    await page.keyboard.press('Escape');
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
    const upstreamFooter = page.locator('[data-kind="task-cancelled-input"]');
    await expect(upstreamFooter).toBeVisible({ timeout: 30_000 });
    // 上游已报告、原宿主已不在：只报登记和未确认，菜单同义。
    await expect(upstreamFooter).toHaveAttribute('data-state', 'unconfirmed', { timeout: 30_000 });
    const upstreamItem = await openCancelMenu(page);
    await expect(upstreamItem).toHaveAttribute('data-disabled', '');
    await expect(upstreamItem).not.toContainText('已经取消了');
    await expect(upstreamItem.locator('[data-kind="task-cancel-note"]')).toHaveText(
      (await upstreamFooter.innerText()).trim(),
    );
    await page.keyboard.press('Escape');
    await page.goto(urlOf(fixture, '#taskchat:' + downstream));
    await expect(page.locator('[data-pane="task-conversation"]')).toBeVisible({ timeout: 30_000 });
    // 下游从未开跑：登记事务直接结算成已取消；只有这时菜单与页脚才报终态。
    const downstreamFooter = page.locator('[data-kind="task-cancelled-input"]');
    await expect(downstreamFooter).toBeVisible({ timeout: 30_000 });
    await expect(downstreamFooter).toHaveAttribute('data-state', 'cancelled', { timeout: 30_000 });
    await expect(downstreamFooter).toContainText('已确认取消');
    const confirmedItem = await openCancelMenu(page);
    await expect(confirmedItem).toHaveAttribute('data-disabled', '');
    const confirmedNote = confirmedItem.locator('[data-kind="task-cancel-note"]');
    await expect(confirmedNote).toHaveText((await downstreamFooter.innerText()).trim());
    await expect(confirmedNote).toContainText('已确认取消');
    await expect(confirmedNote).not.toContainText('取消已登记');
    await page.keyboard.press('Escape');
  } finally {
    await fixture.close();
  }
});

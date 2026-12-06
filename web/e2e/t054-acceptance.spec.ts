import { test, expect, type Locator, type Page } from '@playwright/test';
import { DatabaseSync } from 'node:sqlite';
import { mkdir, readFile } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T054.1：接受与已关闭。
 * 故事 1+2（写任务接受 → 你接受了 · 时间、任务已关闭、刷新/任务页一致）、
 * 3（调查任务也能接受）、7（旧卡不显示接受；直接点旧卡由服务端回「已经变了」）、
 * 8（有门任务门判通过后才出接受；接受后关闭）、11（刷新重建一致）。
 */

const WRITE_TITLE = '把 hello.txt 的判重改成按 url';
/** 卡上的标题槽只显示前 20 字。 */
const WRITE_CARD_TITLE = '判重改成按';

const urlOf = (fixture: { baseUrl: string; token: string }) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind';

const resultCards = (page: Page, title: string) =>
  page
    .locator('[data-kind="task-result"]')
    .filter({ has: page.locator('[data-kind="task-title"]', { hasText: title }) });

const resultCard = (page: Page, title: string) => resultCards(page, title).first();
const lastResultCard = (page: Page, title: string) => resultCards(page, title).last();

const reviewCard = (page: Page) =>
  page.locator('[data-kind="task-result"][data-state="review"]').last();

async function sendKind(page: Page, text: string) {
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
}

interface TaskRow {
  id: string;
  title: string;
  requirement?: string;
  acceptances?: { version: number; report_id: string }[];
  versions?: { requirement?: string }[];
  reports?: { id: string; state: string }[];
  verdicts?: unknown[];
}

function taskRows(fixture: KernelFixture): TaskRow[] {
  const db = new DatabaseSync(path.join(fixture.dataDir, 'tasks.sqlite'), { readOnly: true });
  try {
    const rows = db.prepare('SELECT value FROM task ORDER BY rowid').all() as { value: string }[];
    return rows.map((row) => JSON.parse(row.value) as TaskRow);
  } finally {
    db.close();
  }
}

function taskOf(fixture: KernelFixture, title: string): TaskRow {
  const task = taskRows(fixture).find((row) => row.title === title);
  expect(task, '任务 ' + title).toBeTruthy();
  return task as TaskRow;
}

/** Kind 日志里 task-report relay 的 request id（按到达顺序）。 */
async function relayIds(fixture: KernelFixture): Promise<string[]> {
  const root = JSON.parse(
    await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
  ) as { sessionId: string };
  const text = await readFile(
    path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl'),
    'utf8',
  );
  const ids: string[] = [];
  for (const match of text.matchAll(/"rpcId":"(task-report:[^"]+)"/g)) ids.push(match[1]);
  return [...new Set(ids)];
}

test('写任务：结果卡「待你核」有接受/要求修改；接受后「你接受了 · 时间」+已关闭，刷新和任务页一致', async ({
  page,
}) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t030: 'write' });
  try {
    await page.goto(urlOf(fixture));
    await sendKind(page, '把 hello.txt 的判重改成按 url');
    const card = reviewCard(page);
    await expect(card).toBeVisible({ timeout: 40_000 });
    await expect(card.locator('[data-kind="task-title"]')).toContainText(WRITE_CARD_TITLE);
    await expect(card.locator('[data-kind="task-state"]')).toContainText('待你核');
    await expect(card.getByRole('button', { name: '接受', exact: true })).toBeVisible();
    await expect(
      card.getByRole('button', { name: '要求修改', exact: true }),
    ).toBeVisible();

    await card.getByRole('button', { name: '接受', exact: true }).click();
    await expect(card.locator('[data-kind="task-accepted"]')).toContainText('你接受了 · ');
    await expect(card.locator('[data-kind="task-closed-note"]')).toHaveText(
      '任务已关闭；要再改，跟 Kind 说',
    );
    await expect(card.locator('[data-kind="task-state"]')).toHaveText('已关闭');
    await expect(card.locator('[data-kind="task-accept"]')).toHaveCount(0);
    await expect(card).not.toContainText('完成');

    // 刷新重建：回执、状态、没有按钮都一样。
    await page.reload();
    const again = reviewCard(page);
    await expect(again).toBeVisible({ timeout: 40_000 });
    await expect(again.locator('[data-kind="task-accepted"]')).toContainText('你接受了 · ');
    await expect(again.locator('[data-kind="task-state"]')).toHaveText('已关闭');

    // 任务页页头同一个词。
    const task = taskOf(fixture, WRITE_TITLE);
    await page.goto(urlOf(fixture).replace('#kind', '#taskchat:' + task.id));
    await expect(
      page.locator('[data-pane="task-conversation"] [data-kind="task-state"]'),
    ).toHaveText('已关闭', { timeout: 30_000 });

    // 任务库：一条接受，绑当前版本和这份报告。
    expect(task.acceptances?.length).toBe(1);
    expect(task.acceptances?.[0]?.version).toBe(1);
    expect(task.reports?.some((report) => report.id === task.acceptances?.[0]?.report_id)).toBe(
      true,
    );
  } finally {
    await fixture.close();
  }
});

test('调查任务：有结果的卡也有接受/要求修改；接受后已关闭', async ({ page }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t054: 'investigation' });
  try {
    await page.goto(urlOf(fixture));
    await sendKind(page, '查一下 notes.md 有几行');
    const card = resultCard(page, '查 notes 有几行');
    await expect(card).toBeVisible({ timeout: 40_000 });
    await expect(card.locator('[data-kind="task-state"]')).toContainText('有结果');
    await expect(card.getByRole('button', { name: '接受', exact: true })).toBeVisible();
    await expect(card.getByRole('button', { name: '要求修改', exact: true })).toBeVisible();

    await card.locator('[data-kind="task-accept"]').click();
    await expect(card.locator('[data-kind="task-accepted"]')).toHaveText(/你接受了/);
    await expect(card.locator('[data-kind="task-state"]')).toHaveText('已关闭');

    await page.reload();
    const again = resultCard(page, '查 notes 有几行');
    await expect(again.locator('[data-kind="task-accepted"]')).toHaveText(/你接受了/, {
      timeout: 40_000,
    });
    await expect(again.locator('[data-kind="task-state"]')).toHaveText('已关闭');
    expect(taskOf(fixture, '查 notes 有几行').acceptances?.length).toBe(1);
  } finally {
    await fixture.close();
  }
});

test('旧卡：同一任务交第二份结果后，旧卡没有接受；直接点旧卡回「已经变了」不记', async ({
  page,
  request,
}) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t054: 'oldCard' });
  try {
    await page.goto(urlOf(fixture));
    await sendKind(page, '把 hello.txt 的判重改成按 url');
    await expect(reviewCard(page)).toBeVisible({ timeout: 40_000 });
    const task = taskOf(fixture, WRITE_TITLE);

    // 让同一任务再开一次 Attempt 并交第二份 ready 报告。
    await apiPost(request, fixture, {
      method: 'task-say',
      taskId: task.id,
      text: '再核对一遍',
    });
    await expect(resultCards(page, WRITE_CARD_TITLE)).toHaveCount(2, {
      timeout: 60_000,
    });

    // 旧卡只剩「打开任务对话」，新卡才有接受。
    const oldCard = resultCard(page, WRITE_CARD_TITLE);
    const newCard = lastResultCard(page, WRITE_CARD_TITLE);
    await expect(oldCard.locator('[data-kind="task-accept"]')).toHaveCount(0);
    await expect(oldCard.locator('[data-kind="open-task"]')).toBeVisible();
    await expect(newCard.locator('[data-kind="task-accept"]')).toBeVisible();

    // 模拟用户点了旧卡（正常按钮不出，服务端再挡一次）。
    const ids = await relayIds(fixture);
    expect(ids.length).toBeGreaterThanOrEqual(2);
    const response = await apiPost(request, fixture, {
      method: 'card-act',
      callId: ids[0],
      verb: 'confirm',
    });
    const body = (await response.json()) as {
      decision?: { phase?: string; data?: { summary?: string } };
    };
    expect(body.decision?.phase).toBe('refused');
    expect(String(body.decision?.data?.summary)).toContain('已经变了');
    expect(taskRows(fixture).find((row) => row.id === task.id)?.acceptances?.length ?? 0).toBe(0);
  } finally {
    await fixture.close();
  }
});

test('有门任务：判通过前没有接受；通过后出接受，接受后已关闭；下游同样关闭', async ({
  page,
}) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ t053Gate: true });
  try {
    await page.goto(urlOf(fixture));
    await sendKind(page, '先查 notes.md 有几行，改完找个独立的核查看一眼，我来拍板，过了再写结果');
    const confirm = page.locator('[data-kind="confirm-card"]').first();
    await expect(confirm).toBeVisible({ timeout: 40_000 });
    await confirm.locator('[data-action="card-option"]').first().click();
    await confirm.locator('[data-action="card-confirm"]').click();
    await expect(confirm).toHaveAttribute('data-state', 'done', { timeout: 40_000 });

    const guardedCard = resultCard(page, '先查行数');
    await expect(guardedCard).toBeVisible({ timeout: 60_000 });
    await expect(guardedCard.locator('[data-kind="task-state"]')).toContainText('等核查');
    // 门判通过之前没有接受。
    await expect(guardedCard.locator('[data-kind="task-accept"]')).toHaveCount(0);

    const gateCard = resultCard(page, '独立核查');
    await expect(gateCard).toBeVisible({ timeout: 60_000 });
    await gateCard.locator('[data-kind="gate-pass"]').click();
    await expect(gateCard.locator('[data-kind="gate-verdict"]')).toContainText('你判了通过');

    // 判通过后：被把关任务卡「任务要求已满足」且出现接受；下游 C 开跑。
    await expect(resultCard(page, '先查行数').locator('[data-kind="task-state"]')).toContainText(
      '任务要求已满足',
    );
    await expect(resultCard(page, '先查行数').locator('[data-kind="task-accept"]')).toBeVisible();
    await expect(resultCard(page, '再写结果')).toBeVisible({ timeout: 90_000 });

    // 接受被把关任务 → 已关闭。
    await resultCard(page, '先查行数').locator('[data-kind="task-accept"]').click();
    await expect(resultCard(page, '先查行数').locator('[data-kind="task-state"]')).toHaveText(
      '已关闭',
      { timeout: 30_000 },
    );
    await expect(resultCard(page, '先查行数').locator('[data-kind="task-accepted"]')).toHaveText(
      /你接受了/,
    );

    // 下游 C 也接受 → 已关闭；刷新都还在。
    const cCard = resultCard(page, '再写结果');
    await expect(cCard.locator('[data-kind="task-accept"]')).toBeVisible();
    await cCard.locator('[data-kind="task-accept"]').click();
    await expect(cCard.locator('[data-kind="task-state"]')).toHaveText('已关闭', {
      timeout: 30_000,
    });
    await page.reload();
    await expect(resultCard(page, '先查行数').locator('[data-kind="task-state"]')).toHaveText(
      '已关闭',
      { timeout: 40_000 },
    );
    await expect(resultCard(page, '再写结果').locator('[data-kind="task-state"]')).toHaveText(
      '已关闭',
    );

    // 被把关任务和下游各一条接受；门的判定记录还在。
    const guarded = taskOf(fixture, '先查行数');
    const downstream = taskOf(fixture, '再写结果');
    const gate = taskOf(fixture, '独立核查');
    expect(guarded.acceptances?.length).toBe(1);
    expect(downstream.acceptances?.length).toBe(1);
    expect(gate.verdicts?.length).toBe(1);
  } finally {
    await fixture.close();
  }
});


test('写任务：点「要求修改」→ 卡进输入框 → 带一句话发出去 → Kind 出改要求确认卡 → 确认后第 2 版要求的结果卡，刷新还在', async ({
  page,
}) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ t054: 'update' });
  try {
    await page.goto(urlOf(fixture));
    await sendKind(page, '把 hello.txt 的判重改成按 url');

    // 第一版结果卡：待你核，接受/要求修改两个按钮。
    const first = reviewCard(page);
    await expect(first).toBeVisible({ timeout: 60_000 });
    await expect(first.locator('[data-kind="task-accept"]')).toBeVisible();
    await expect(first.locator('[data-kind="task-said-line"]')).toContainText(
      '你说的「把 hello.txt 的判重改成按 url」',
    );
    const modify = first.locator('[data-kind="task-modify-requirement"]');
    await expect(modify).toBeVisible();
    await expect(first).not.toContainText('第 1 版要求');

    // 点「要求修改」：卡进输入框，占位话变了，焦点在输入框。
    await modify.click();
    const composerCard = page.locator('[data-kind="composer"] [data-kind="result-card-chip"]');
    await expect(composerCard).toBeVisible();
    await expect(composerCard).toContainText('第 1 版的结果');
    const input = page.locator('[data-kind="composer-input"]');
    await expect(input).toHaveAttribute(
      'placeholder',
      '要改什么？Kind 会按你说的出一版新要求给你确认',
    );
    // 故事 11：输入框里这张卡跟着草稿存；刷新后还在（占位还是改要求那句）。
    await expect
      .poll(() =>
        page.evaluate(() =>
          Object.keys(localStorage).some(
            (key) =>
              key.startsWith('aios.kind.draft.') &&
              (localStorage.getItem(key) ?? '').includes('"resultCard"'),
          ),
        ),
      )
      .toBe(true);
    await page.reload();
    await expect(composerCard).toBeVisible({ timeout: 30_000 });
    await expect(composerCard).toContainText('第 1 版的结果');
    await expect(input).toHaveAttribute(
      'placeholder',
      '要改什么？Kind 会按你说的出一版新要求给你确认',
    );
    await input.fill('标题也拿不到的别丢，用域名加路径当键');
    await page.getByRole('button', { name: '发送', exact: true }).click();

    // 发出去以后气泡上还画着这张卡。
    await expect(
      page.locator('[data-kind="user-message-row"] [data-kind="result-card-chip"]').last(),
    ).toContainText('第 1 版的结果');

    // Kind 出改要求确认卡：你这次说的、Kind 的理解改前→改后、版本。
    const confirm = page.locator('[data-kind="confirm-card"]').last();
    await expect(confirm).toBeVisible({ timeout: 60_000 });
    const facts = confirm.locator('[data-kind="confirm-fact"]');
    await expect(facts).toHaveCount(3);
    await expect(facts.nth(0)).toContainText('你这次说的');
    await expect(facts.nth(0)).toContainText('标题也拿不到的别丢，用域名加路径当键');
    await expect(facts.nth(1)).toContainText('要求（Kind 的理解）');
    await expect(facts.nth(1)).toContainText('把 hello.txt 里按整条链接判重的写法改成按 url');
    await expect(facts.nth(1)).toContainText('标题也拿不到的别丢，用域名加路径当键');
    await expect(facts.nth(2)).toContainText('第 1 版 → 第 2 版');
    await confirm.locator('[data-action="card-option"]').first().click();
    await confirm.locator('[data-action="card-confirm"]').click();
    await expect(confirm).toHaveAttribute('data-state', 'done', { timeout: 40_000 });

    // T054.2 F1：回执一到、新版本结果卡还没出来时，旧卡就已经不能接受/要求修改。
    const oldFirst = resultCards(page, WRITE_CARD_TITLE).first();
    await expect(oldFirst.locator('[data-kind="task-accept"]')).toHaveCount(0);
    await expect(oldFirst.locator('[data-kind="task-modify-requirement"]')).toHaveCount(0);

    // 第 2 版要求的结果卡出现；旧卡不再有接受按钮，标题带「· 第 2 版要求」。
    const second = lastResultCard(page, WRITE_CARD_TITLE);
    await expect(second).toContainText('第 2 版要求', { timeout: 60_000 });
    await expect(second).toHaveAttribute('data-state', 'review', { timeout: 60_000 });
    await expect(second.locator('[data-kind="task-accept"]')).toBeVisible();
    await expect(second).toContainText('空标题也不丢了');
    await expect(second.locator('[data-kind="task-said-line"]')).toContainText(
      '第 2 版：标题也拿不到的别丢，用域名加路径当键',
    );
    const oldCard = resultCards(page, WRITE_CARD_TITLE).first();
    await expect(oldCard.locator('[data-kind="task-accept"]')).toHaveCount(0);
    await expect(oldCard.locator('[data-kind="task-modify-requirement"]')).toHaveCount(0);

    // DB：第 2 版文本进了版本历史，第 1 版原文还在。
    await expect
      .poll(() => (taskOf(fixture, WRITE_TITLE).versions ?? []).length, { timeout: 30_000 })
      .toBe(2);
    const task = taskOf(fixture, WRITE_TITLE);
    expect(task.versions?.[0]?.requirement).toContain('把 hello.txt 里按整条链接判重');
    // 任务页：「你说的」+ 第 2 版；Kind 的理解折叠标题 + Kind 的补充。
    await page.goto(urlOf(fixture).replace('#kind', '#taskchat:' + task.id));
    await expect(page.locator('[data-kind="task-said"]')).toContainText('把 hello.txt 的判重改成按 url');
    await expect(page.locator('[data-kind="task-said-later"]')).toContainText(
      '第 2 版',
    );
    await expect(page.getByText('Kind 的理解：要求和 DoD')).toBeVisible();
    await page.getByText('Kind 的理解：要求和 DoD').click();
    await expect(page.locator('[data-kind="task-kind-note"]')).toContainText(
      'Kind 补充：只动 hello.txt，判重入口在 dedupe()。',
    );
    await expect(page.locator('[data-kind="task-kind-note"]')).toContainText('不算你的要求');
    await page.reload();
    await expect(page.locator('[data-kind="task-said"]')).toContainText('把 hello.txt 的判重改成按 url');
    expect(task.versions?.[1]?.requirement).toContain('标题也拿不到的别丢，用域名加路径当键');
    expect(task.requirement).toContain('标题也拿不到的别丢，用域名加路径当键');

    // 刷新：两张卡都还在，第 2 版仍在，输入框里没有残留的卡。
    await page.goto(urlOf(fixture));
    await page.reload();
    await expect(lastResultCard(page, WRITE_CARD_TITLE)).toContainText('第 2 版要求', {
      timeout: 60_000,
    });
    await expect(
      lastResultCard(page, WRITE_CARD_TITLE).locator('[data-kind="task-accept"]'),
    ).toBeVisible();
    await expect(page.locator('[data-kind="composer"] [data-kind="result-card-chip"]')).toHaveCount(0);

    // 接受第 2 版：你接受了 · 时间 / 任务已关闭。
    await lastResultCard(page, WRITE_CARD_TITLE).locator('[data-kind="task-accept"]').click();
    await expect(lastResultCard(page, WRITE_CARD_TITLE)).toContainText('你接受了', {
      timeout: 40_000,
    });
    await expect(lastResultCard(page, WRITE_CARD_TITLE)).toContainText('任务已关闭；要再改，跟 Kind 说');
  } finally {
    await fixture.close();
  }
});

test('已关闭的任务再改要求：卡上没有按钮也从 Kind 说一句，出同样的确认卡；旧接受留历史', async ({
  page,
}) => {
  test.setTimeout(300_000);
  const fixture = await startKernelFixture({ t054: 'update' });
  try {
    await page.goto(urlOf(fixture));
    await sendKind(page, '把 hello.txt 的判重改成按 url');

    // 先改一版：要求修改 → 带一句发出去 → 确认 → 第 2 版结果卡。
    const first = reviewCard(page);
    await expect(first).toBeVisible({ timeout: 60_000 });
    await first.locator('[data-kind="task-modify-requirement"]').click();
    const input = page.locator('[data-kind="composer-input"]');
    await input.fill('标题也拿不到的别丢，用域名加路径当键');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const updateConfirm = page.locator('[data-kind="confirm-card"]').last();
    await expect(updateConfirm).toBeVisible({ timeout: 60_000 });
    await updateConfirm.locator('[data-action="card-option"]').first().click();
    await updateConfirm.locator('[data-action="card-confirm"]').click();
    await expect(updateConfirm).toHaveAttribute('data-state', 'done', { timeout: 40_000 });
    const second = lastResultCard(page, WRITE_CARD_TITLE);
    await expect(second).toContainText('第 2 版要求', { timeout: 60_000 });
    await expect(second).toHaveAttribute('data-state', 'review', { timeout: 60_000 });

    // 接受第 2 版：已关闭，卡上不再有接受/要求修改。
    await second.locator('[data-kind="task-accept"]').click();
    await expect(second).toContainText('你接受了', { timeout: 40_000 });
    await expect(second.locator('[data-kind="task-accept"]')).toHaveCount(0);
    await expect(second.locator('[data-kind="task-modify-requirement"]')).toHaveCount(0);
    expect(taskOf(fixture, WRITE_TITLE).acceptances).toHaveLength(1);

    // 已关闭卡上没有按钮：跟 Kind 说一句再改一点，Kind 仍然出确认卡。
    await page.getByPlaceholder('和 Kind 说…').fill('再改一点：按域名归并');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const confirm = page.locator('[data-kind="confirm-card"]').last();
    await expect(confirm).toBeVisible({ timeout: 60_000 });
    const facts = confirm.locator('[data-kind="confirm-fact"]');
    await expect(facts).toHaveCount(3);
    await expect(facts.nth(0)).toContainText('再改一点：按域名归并');
    await expect(facts.nth(2)).toContainText('第 2 版 → 第 3 版');
    await confirm.locator('[data-action="card-option"]').first().click();
    await confirm.locator('[data-action="card-confirm"]').click();
    await expect(confirm).toHaveAttribute('data-state', 'done', { timeout: 40_000 });

    const third = lastResultCard(page, WRITE_CARD_TITLE);
    await expect(third).toContainText('第 3 版要求', { timeout: 60_000 });
    await expect(third).toHaveAttribute('data-state', 'review', { timeout: 60_000 });
    await expect(third.locator('[data-kind="task-accept"]')).toBeVisible();
    await expect(third).toContainText('按域名归并好了');

    await expect
      .poll(() => (taskOf(fixture, WRITE_TITLE).versions ?? []).length, { timeout: 30_000 })
      .toBe(3);
    const task = taskOf(fixture, WRITE_TITLE);
    expect(task.acceptances).toHaveLength(1);
    expect(task.acceptances?.[0]?.version).toBe(2);
    expect(task.requirement).toContain('按域名归并');
    expect(task.versions?.[0]?.requirement).toContain('把 hello.txt 里按整条链接判重');
  } finally {
    await fixture.close();
  }
});

test('F1 窗口：确认改要求后、新结果卡出来前，旧卡已经不能接受/要求修改', async ({ page }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t054: 'updateWindow' });
  try {
    await page.goto(urlOf(fixture));
    await sendKind(page, '把 hello.txt 的判重改成按 url');
    const first = reviewCard(page);
    await expect(first).toBeVisible({ timeout: 60_000 });
    await expect(first.locator('[data-kind="task-accept"]')).toBeVisible();
    await first.locator('[data-kind="task-modify-requirement"]').click();
    const input = page.locator('[data-kind="composer-input"]');
    await input.fill('标题也拿不到的别丢，用域名加路径当键');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const confirm = page.locator('[data-kind="confirm-card"]').last();
    await expect(confirm).toBeVisible({ timeout: 60_000 });
    await confirm.locator('[data-action="card-option"]').first().click();
    await confirm.locator('[data-action="card-confirm"]').click();
    await expect(confirm).toHaveAttribute('data-state', 'done', { timeout: 40_000 });

    // 第 2 版这次 Attempt 的 ThinAgent 回放被卡住：新结果卡不会出来，窗口是稳定的。
    await expect(first.locator('[data-kind="task-accept"]')).toHaveCount(0);
    await expect(first.locator('[data-kind="task-modify-requirement"]')).toHaveCount(0);
    await expect(first.locator('[data-kind="open-task"]')).toBeVisible();

    // 刷新重建同一条派生：旧卡还是只剩打开任务对话。
    await page.reload();
    await expect(first).toBeVisible({ timeout: 30_000 });
    await expect(first.locator('[data-kind="task-accept"]')).toHaveCount(0);
    await expect(first.locator('[data-kind="task-modify-requirement"]')).toHaveCount(0);
    await page.waitForTimeout(500);
    await expect(page.locator('[data-kind="task-result"]')).toHaveCount(1);
    expect((taskOf(fixture, WRITE_TITLE).versions ?? []).length).toBe(2);
  } finally {
    await fixture.close();
  }
});

test('F1 第二窗口：第二次确认改要求后、v3 结果卡出来前，v2 卡两个按钮消失', async ({ page }) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ t054: 'updateWindow2' });
  try {
    await page.goto(urlOf(fixture));
    await sendKind(page, '把 hello.txt 的判重改成按 url');

    // 第一次改要求：第 2 版结果卡正常出来。
    const first = reviewCard(page);
    await expect(first).toBeVisible({ timeout: 60_000 });
    await first.locator('[data-kind="task-modify-requirement"]').click();
    const input = page.locator('[data-kind="composer-input"]');
    await input.fill('标题也拿不到的别丢，用域名加路径当键');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const confirm1 = page.locator('[data-kind="confirm-card"]').last();
    await expect(confirm1).toBeVisible({ timeout: 60_000 });
    await confirm1.locator('[data-action="card-option"]').first().click();
    await confirm1.locator('[data-action="card-confirm"]').click();
    await expect(confirm1).toHaveAttribute('data-state', 'done', { timeout: 40_000 });
    const second = lastResultCard(page, WRITE_CARD_TITLE);
    await expect(second).toContainText('第 2 版要求', { timeout: 60_000 });
    await expect(second.locator('[data-kind="task-accept"]')).toBeVisible();

    // 第二次改要求：Kind 出同样的卡；确认后这次第 3 版 Attempt 的回放被卡住。
    await second.locator('[data-kind="task-modify-requirement"]').click();
    await expect(page.locator('[data-kind="composer"] [data-kind="result-card-chip"]')).toContainText(
      '第 2 版的结果',
    );
    await input.fill('再改一点：按域名归并');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const confirm2 = page.locator('[data-kind="confirm-card"]').last();
    await expect(confirm2).toBeVisible({ timeout: 60_000 });
    await expect(confirm2.locator('[data-kind="confirm-fact"]').nth(0)).toContainText(
      '再改一点：按域名归并',
    );
    await expect(confirm2.locator('[data-kind="confirm-fact"]').nth(2)).toContainText(
      '第 2 版 → 第 3 版',
    );
    await confirm2.locator('[data-action="card-option"]').first().click();
    await confirm2.locator('[data-action="card-confirm"]').click();
    await expect(confirm2).toHaveAttribute('data-state', 'done', { timeout: 40_000 });

    // 窗口：v3 卡不会出来；v2 卡（上一版）也不再能接受/要求修改。
    await expect(second.locator('[data-kind="task-accept"]')).toHaveCount(0);
    await expect(second.locator('[data-kind="task-modify-requirement"]')).toHaveCount(0);
    await expect(second.locator('[data-kind="open-task"]')).toBeVisible();
    await page.waitForTimeout(1000);
    await expect(page.locator('[data-kind="task-result"]')).toHaveCount(2);
    expect((taskOf(fixture, WRITE_TITLE).versions ?? []).length).toBe(3);
  } finally {
    await fixture.close();
  }
});


/** T135.14u：任务页账本测试用的 1440/640 截图（D190；只在本机设了证据目录时落盘）。 */
async function d190Shot(page: Page, target: Locator, name: string): Promise<void> {
  const dir = process.env.AIOS_D190_EVIDENCE;
  if (!dir) return;
  await mkdir(dir, { recursive: true });
  await target.scrollIntoViewIfNeeded();
  await page.screenshot({ path: path.join(dir, name) });
}

interface LedgerRead {
  lastSeq: number;
  events: { type: string }[];
  task: {
    accepted: boolean;
    running: boolean;
    requirement: string;
    reportedAt?: number | null;
    report?: { attempt: number } | null;
  };
  ledger: {
    notes: { text: string }[];
    history: { text: string; closedWhy?: string }[];
  };
}

async function readLedger(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  taskId: string,
): Promise<LedgerRead> {
  const response = await apiPost(request, fixture, { method: 'task-read', taskId });
  if (!response.ok()) throw new Error('task-read ' + response.status() + '：' + (await response.text()));
  return (await response.json()) as LedgerRead;
}

type PageTaskRead = {
  taskId: string;
  lastSeq: number;
  lastEvent: string | null;
  accepted: boolean;
  running: boolean;
  reportedAt: number | null;
  reportAttempt: number | null;
  notes: number;
  history: number;
};

type PageReadWant = {
  taskId: string;
  minLastSeq?: number;
  accepted?: boolean;
  minHistory?: number;
  lastEvent?: string;
  timeoutMs?: number;
};

/**
 * 页面正式读探针：只包页面自己的完整 task-read 回包解析，回包原样交还页面，
 * 不 clone、不代解析、不改产品。记录的是一页正式读真的读到哪个末端、哪份账本、
 * 哪一轮接受身份——固定等待证不了「在途完整读已结束」，这个点能。
 */
const TASK_READ_PROBE = () => {
  type Waiter = {
    want: PageReadWant;
    resolve: (fact: PageTaskRead) => void;
    timer: number;
  };
  const state = { reads: [] as PageTaskRead[], waiters: [] as Waiter[] };
  const holder = window as unknown as {
    __t13514vTaskReads: typeof state;
    __t13514vWaitTaskRead: (want: PageReadWant) => Promise<PageTaskRead>;
  };
  holder.__t13514vTaskReads = state;
  const matches = (fact: PageTaskRead, want: PageReadWant) =>
    fact.taskId === want.taskId &&
    (want.minLastSeq === undefined || fact.lastSeq >= want.minLastSeq) &&
    (want.accepted === undefined || fact.accepted === want.accepted) &&
    (want.minHistory === undefined || fact.history >= want.minHistory) &&
    (want.lastEvent === undefined || fact.lastEvent === want.lastEvent);
  const settle = () => {
    for (const waiter of [...state.waiters]) {
      const hit = state.reads.find((fact) => matches(fact, waiter.want));
      if (!hit) continue;
      state.waiters = state.waiters.filter((entry) => entry !== waiter);
      window.clearTimeout(waiter.timer);
      waiter.resolve(hit);
    }
  };
  holder.__t13514vWaitTaskRead = (want) =>
    new Promise<PageTaskRead>((resolve, reject) => {
      const hit = state.reads.find((fact) => matches(fact, want));
      if (hit) {
        resolve(hit);
        return;
      }
      const waiter: Waiter = {
        want,
        resolve,
        timer: window.setTimeout(() => {
          state.waiters = state.waiters.filter((entry) => entry !== waiter);
          reject(new Error('等不到页面的正式读：' + JSON.stringify(want)));
        }, want.timeoutMs ?? 30_000),
      };
      state.waiters.push(waiter);
    });
  const originalFetch = window.fetch.bind(window);
  window.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    let body: { method?: unknown; taskId?: unknown; view?: unknown } | null = null;
    try {
      body = typeof init?.body === 'string' ? JSON.parse(init.body) : null;
    } catch {
      body = null;
    }
    // 只记完整读：头部投影不带账本，和这里要证的账本换新无关。
    if (body?.method !== 'task-read' || body.view === 'header') {
      return originalFetch(input, init);
    }
    const taskId = typeof body.taskId === 'string' ? body.taskId : '';
    const response = await originalFetch(input, init);
    // 页面自己解析回包时才算这一读完成。
    const pageJson = response.json.bind(response);
    response.json = async () => {
      const value = await pageJson();
      const read = value as {
        lastSeq?: number;
        events?: { type?: string }[];
        task?: {
          accepted?: boolean;
          running?: boolean;
          reportedAt?: number | null;
          report?: { attempt?: number } | null;
        };
        ledger?: { notes?: unknown[]; history?: unknown[] };
      };
      const events = Array.isArray(read.events) ? read.events : [];
      const fact: PageTaskRead = {
        taskId,
        lastSeq: typeof read.lastSeq === 'number' ? read.lastSeq : 0,
        lastEvent: events.length > 0 ? String(events[events.length - 1]?.type ?? '') : null,
        accepted: read.task?.accepted === true,
        running: read.task?.running === true,
        reportedAt: typeof read.task?.reportedAt === 'number' ? read.task.reportedAt : null,
        reportAttempt:
          typeof read.task?.report?.attempt === 'number' ? read.task.report.attempt : null,
        notes: read.ledger?.notes?.length ?? 0,
        history: read.ledger?.history?.length ?? 0,
      };
      state.reads.push(fact);
      settle();
      return value;
    };
    return response;
  }) as typeof window.fetch;
};

async function waitPageTaskRead(page: Page, want: PageReadWant): Promise<PageTaskRead> {
  return page.evaluate((criteria) => {
    const holder = window as unknown as {
      __t13514vWaitTaskRead?: (value: PageReadWant) => Promise<PageTaskRead>;
    };
    if (!holder.__t13514vWaitTaskRead) throw new Error('页面正式读探针没装上');
    return holder.__t13514vWaitTaskRead(criteria);
  }, want);
}

/** 页面这一读看到的接受身份：报告 Attempt + 报告时间（和页面自己的接受判据同一份事实）。 */
const pageAcceptanceOf = (read: PageTaskRead): string =>
  String(read.reportAttempt ?? '') + ':' + String(read.reportedAt ?? 0);

test('已关闭的任务改要求后再接受：新一版账本跟着换（同页与重开）', async ({ page, request }) => {
  test.setTimeout(300_000);
  await page.context().addInitScript(TASK_READ_PROBE);
  const fixture = await startKernelFixture({ t054: 'reaccept' });
  try {
    await page.goto(urlOf(fixture));
    await sendKind(page, '把 hello.txt 的判重改成按 url');
    const first = reviewCard(page);
    await expect(first).toBeVisible({ timeout: 60_000 });

    // 第一次改要求走结果卡上的「要求修改」：这一发同时把结果卡块留在 Kind 历史里，
    // 等任务关闭后再从 Kind 说一句改要求时，回放才换得到任务 id。
    await first.locator('[data-kind="task-modify-requirement"]').click();
    const input = page.locator('[data-kind="composer-input"]');
    await input.fill('标题也拿不到的别丢，用域名加路径当键');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const firstUpdate = page.locator('[data-kind="confirm-card"]').last();
    await expect(firstUpdate).toBeVisible({ timeout: 60_000 });
    await firstUpdate.locator('[data-action="card-option"]').first().click();
    await firstUpdate.locator('[data-action="card-confirm"]').click();
    await expect(firstUpdate).toHaveAttribute('data-state', 'done', { timeout: 40_000 });
    const second = lastResultCard(page, WRITE_CARD_TITLE);
    await expect(second).toContainText('第 2 版要求', { timeout: 60_000 });
    await expect(second).toHaveAttribute('data-state', 'review', { timeout: 60_000 });
    const taskId = taskOf(fixture, WRITE_TITLE).id;

    // 第二个标签页打开同一件任务：整个流程不重挂。
    const taskPage = await page.context().newPage();
    await taskPage.goto(urlOf(fixture).replace('#kind', '#taskchat:' + taskId));
    await expect(taskPage.locator('[data-pane="task-conversation"]')).toBeVisible({
      timeout: 30_000,
    });
    const ledger = taskPage.locator('[data-kind="task-ledger"]');
    await expect(ledger).toBeVisible({ timeout: 30_000 });
    await ledger.locator('[data-kind="task-ledger-toggle"]').click();

    // 第 1 版改要求时记的叙述条 + 第 2 版这次记的，两条都在用；还没接受，历史为空。
    await expect(ledger.locator('[data-kind="ledger-rejected"]')).toContainText('缓存不可行');
    await expect(ledger.locator('[data-kind="ledger-rejected"]')).toContainText('空标题直接丢');
    await expect(ledger.locator('[data-kind="ledger-history-toggle"]')).toHaveCount(0);
    await taskPage.evaluate(() => {
      (window as unknown as { __t13514uNoReload: string }).__t13514uNoReload = 'kept';
    });

    // 第一次接受（第 2 版）：两条在用都关账，进历史。
    await second.getByRole('button', { name: '接受', exact: true }).click();
    await expect(second.locator('[data-kind="task-accepted"]')).toHaveText(/你接受了/, {
      timeout: 30_000,
    });
    // 接受的真回执带回一页页面自己的正式读；等这一读完成再取服务事实，不按固定间隔重查。
    const firstApplied = await waitPageTaskRead(taskPage, {
      taskId,
      accepted: true,
      minHistory: 2,
    });
    expect(firstApplied.reportAttempt, '第一次接受绑第 2 次 Attempt 的报告').toBe(2);
    const firstAccepted = await readLedger(request, fixture, taskId);
    // 第一次接受发生在这轮收尾之前也可能：正式的接受读不必是最后一个末端，
    // 只要服务现状不比它旧（后面第二接受前另有正文收轮屏障）。
    expect(firstAccepted.lastSeq, '服务现状不比页面接受读旧').toBeGreaterThanOrEqual(
      firstApplied.lastSeq,
    );
    expect(firstAccepted.task.accepted, '服务也认这次接受').toBe(true);
    expect(firstAccepted.ledger.notes, '第一次接受关掉两条在用').toHaveLength(0);
    expect(firstAccepted.ledger.history.map((note) => note.text).sort()).toEqual(
      ['缓存不可行，改手工', '空标题直接丢，不补域名'].sort(),
    );
    await expect(ledger.locator('[data-kind="ledger-rejected"]')).toHaveCount(0, { timeout: 30_000 });
    await expect(ledger.locator('[data-kind="ledger-history-toggle"]')).toContainText('历史 2 条', {
      timeout: 30_000,
    });

    // 已关闭的任务从 Kind 改要求：第 3 版接着做。历史里的结果卡块让回放换得到任务 id。
    await page.getByPlaceholder('和 Kind 说…').fill('再改一点：按域名归并');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const updateConfirm = page.locator('[data-kind="confirm-card"]').last();
    await expect(updateConfirm).toBeVisible({ timeout: 60_000 });
    await updateConfirm.locator('[data-action="card-option"]').first().click();
    await updateConfirm.locator('[data-action="card-confirm"]').click();
    await expect(updateConfirm).toHaveAttribute('data-state', 'done', { timeout: 40_000 });
    const third = lastResultCard(page, WRITE_CARD_TITLE);
    await expect(third).toContainText('第 3 版要求', { timeout: 60_000 });
    await expect(third).toHaveAttribute('data-state', 'review', { timeout: 60_000 });

    // 第 3 版新叙述条在用；上一轮接受留在历史（2 条）。
    await expect(ledger.locator('[data-kind="ledger-rejected"]')).toContainText('按域名归并会误合', {
      timeout: 30_000,
    });
    await expect(ledger.locator('[data-kind="ledger-history-toggle"]')).toContainText('历史 2 条');
    const thirdLedger = await readLedger(request, fixture, taskId);
    expect(thirdLedger.task.accepted, '第 3 版结果还没接受').toBe(false);
    expect(thirdLedger.ledger.notes.map((note) => note.text)).toEqual(['按域名归并会误合，不用']);
    expect(thirdLedger.ledger.history).toHaveLength(2);
    // 正文收轮：三句收尾已经上屏，再等页面自己的正式读把 turn/end 和这份账本读回来
    // （回包是生产 task-read，解析由页面完成）。这一读结束之后再接受：账本再换只可能
    // 由新的接受身份引发，不会靠「正文还有缺口」的完整读顺带带新。
    await expect(taskPage.getByText('好。', { exact: true })).toHaveCount(3, { timeout: 30_000 });
    const bodySettled = await waitPageTaskRead(taskPage, {
      taskId,
      accepted: false,
      minHistory: 2,
      minLastSeq: thirdLedger.lastSeq,
      lastEvent: 'turn/end',
    });
    const settledRead = await readLedger(request, fixture, taskId);
    expect(settledRead.lastSeq, '页面正式读与任务读同一末端').toBe(bodySettled.lastSeq);
    expect(settledRead.events.at(-1)?.type, '正文读到 turn/end').toBe('turn/end');
    expect(settledRead.ledger.notes, '第三版叙述条在用').toHaveLength(1);
    expect(settledRead.task.accepted, '第三版还没接受').toBe(false);

    // 再接受一次：页面上一轮已经应用过 accepted；新一轮接受换了报告身份，账本要再换一次。
    await third.getByRole('button', { name: '接受', exact: true }).click();
    await expect(third.locator('[data-kind="task-accepted"]')).toHaveText(/你接受了/, {
      timeout: 30_000,
    });
    // 这次接受带回的页面正式读：接受身份换成第 3 次 Attempt 的报告，正文末端和上一读
    // 一样（接受不写会话日志）——账本换新只能由新的接受身份解释。
    const secondApplied = await waitPageTaskRead(taskPage, {
      taskId,
      accepted: true,
      minHistory: 3,
      minLastSeq: bodySettled.lastSeq,
    });
    expect(secondApplied.lastSeq, '接受不带来新正文').toBe(bodySettled.lastSeq);
    expect(secondApplied.reportAttempt, '第二次接受绑第 3 次 Attempt 的报告').toBe(3);
    expect(pageAcceptanceOf(secondApplied), '第二次接受换了正式身份').not.toBe(
      pageAcceptanceOf(firstApplied),
    );
    const applied = await readLedger(request, fixture, taskId);
    expect(applied.lastSeq, '页面正式读与任务读同一末端').toBe(secondApplied.lastSeq);
    expect(applied.ledger.notes, '第 3 版叙述条也关账').toHaveLength(0);
    expect(applied.ledger.history.map((note) => note.text).sort()).toEqual(
      ['缓存不可行，改手工', '空标题直接丢，不补域名', '按域名归并会误合，不用'].sort(),
    );
    expect(applied.ledger.history.every((note) => note.closedWhy === '任务已关闭')).toBe(true);

    await expect(ledger.locator('[data-kind="ledger-rejected"]')).toHaveCount(0, { timeout: 30_000 });
    const secondHistory = ledger.locator('[data-kind="ledger-history-toggle"]');
    await expect(secondHistory).toContainText('历史 3 条', { timeout: 30_000 });
    await secondHistory.click();
    await expect(ledger.locator('[data-kind="ledger-history"]')).toContainText('缓存不可行');
    await expect(ledger.locator('[data-kind="ledger-history"]')).toContainText('空标题直接丢');
    await expect(ledger.locator('[data-kind="ledger-history"]')).toContainText('按域名归并会误合');
    expect(
      await taskPage.evaluate(
        () => (window as unknown as { __t13514uNoReload?: string }).__t13514uNoReload,
      ),
      '两次接受都在同一页落账，不重挂',
    ).toBe('kept');

    // 任务库：两次接受绑两份不同的报告，版本 2 → 3。
    const settled = taskOf(fixture, WRITE_TITLE);
    expect(settled.acceptances).toHaveLength(2);
    expect(settled.acceptances?.map((acceptance) => acceptance.version)).toEqual([2, 3]);
    expect(new Set(settled.acceptances?.map((acceptance) => acceptance.report_id)).size).toBe(2);
    expect(settled.requirement).toContain('按域名归并');
    expect((settled.versions ?? []).length).toBe(3);

    await taskPage.setViewportSize({ width: 1440, height: 900 });
    await d190Shot(taskPage, ledger, 'd190-task-ledger-reaccept-1440.png');
    await taskPage.setViewportSize({ width: 640, height: 900 });
    await d190Shot(taskPage, ledger, 'd190-task-ledger-reaccept-640.png');
    const overflow = await ledger.evaluate((element) => element.scrollWidth - element.clientWidth);
    expect(overflow, '窄屏账本不横向溢出').toBeLessThanOrEqual(0);
    const paneOverflow = await taskPage
      .locator('[data-pane="task-conversation"]')
      .evaluate((element) => element.scrollWidth - element.clientWidth);
    expect(paneOverflow, '窄屏任务页不横向溢出').toBeLessThanOrEqual(0);

    // 重开：从正式 task-read 读回同一份账本（历史 3 条），不是上一页内存。
    await taskPage.reload();
    await expect(taskPage.locator('[data-pane="task-conversation"]')).toBeVisible({
      timeout: 30_000,
    });
    const again = taskPage.locator('[data-kind="task-ledger"]');
    await expect(again).toBeVisible({ timeout: 30_000 });
    await again.locator('[data-kind="task-ledger-toggle"]').click();
    await expect(again.locator('[data-kind="ledger-rejected"]')).toHaveCount(0);
    const againHistory = again.locator('[data-kind="ledger-history-toggle"]');
    await expect(againHistory).toContainText('历史 3 条', { timeout: 30_000 });
    await againHistory.click();
    await expect(again.locator('[data-kind="ledger-history"]')).toContainText('缓存不可行');
    await expect(again.locator('[data-kind="ledger-history"]')).toContainText('空标题直接丢');
    await expect(again.locator('[data-kind="ledger-history"]')).toContainText('按域名归并会误合');
    await taskPage.close();

    console.log(
      'task-reaccept ledger',
      JSON.stringify({
        firstAcceptHistory: firstAccepted.ledger.history.length,
        thirdReportNotes: thirdLedger.ledger.notes.length,
        secondAcceptNotes: applied.ledger.notes.length,
        secondAcceptHistory: applied.ledger.history.length,
        firstAcceptIdentity: pageAcceptanceOf(firstApplied),
        secondAcceptIdentity: pageAcceptanceOf(secondApplied),
        pageBodyLastSeq: bodySettled.lastSeq,
        pageBodyLastEvent: bodySettled.lastEvent,
        secondAcceptLastSeq: secondApplied.lastSeq,
        acceptances: settled.acceptances?.length,
        versions: settled.acceptances?.map((acceptance) => acceptance.version),
      }),
    );
  } finally {
    await fixture.close();
  }
});

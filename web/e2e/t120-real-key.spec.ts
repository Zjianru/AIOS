// T120.7 真 Kind（MiniMax）：里程碑先写检查、后核候选；缺陷候选判「需修正」并指出没过那条；
// 第二份候选仍用同一版检查；改一版检查后结果卡看到两版与理由；可执行检查全程无确认卡、逐条带退出码。
// 无 key 时跳过，由 MiniMax 真 key 环境跑；401 停手报，不换厂商。
import { expect, test, type Page } from '@playwright/test';
import { readFile, rm, writeFile } from 'node:fs/promises';
import { DatabaseSync } from 'node:sqlite';
import path from 'node:path';
import { apiPost, startD78KernelFixture } from './service-fixture';

test.skip(!process.env.MINIMAX_API_KEY, '需要 MINIMAX_API_KEY（T120 真 Kind）');
test.setTimeout(1_500_000);

const urlOf = (fixture: { baseUrl: string; token: string }, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

// 真 Kind 的 task_graph_propose 要求 write_scope 照用户原话抄、以 / 或 ~/ 开头；
// 用户话里给绝对路径，Kind 才会直接出带检查里程碑的图确认卡，而不是先出「确认写范围」卡。
const NOTE_LINE = 'T120 真 Kind 改好了';

type CheckItem = { kind: string; text: string; command?: string };
type CheckVersion = { version: number; requirement_version: number; reason: string; items: CheckItem[] };
type GateChecks = { version: number; requirement_version: number; frozen_at: number; versions: CheckVersion[] };
type Attempt = {
  id: string;
  conversation?: string | null;
  trigger: unknown;
  handoffs?: { report_id: string; summary: string }[];
  started_at: number;
  ended_at?: number | null;
};
type TaskRow = {
  id: string;
  title: string;
  requirement: string;
  gate?: { commands?: unknown[]; checks?: GateChecks } | null;
  runs?: { attempts?: Attempt[] }[];
  reports?: { id: string; state: string; summary: string }[];
  needs?: { from: string }[];
  verdicts?: { conclusion: string }[];
};

function readTasks(dataDir: string): TaskRow[] {
  const db = new DatabaseSync(path.join(dataDir, 'tasks.sqlite'), { readOnly: true });
  try {
    const rows = db.prepare('SELECT value FROM task ORDER BY rowid').all() as { value: string }[];
    return rows.map((row) => JSON.parse(row.value) as TaskRow);
  } finally {
    db.close();
  }
}

const triggerKey = (trigger: unknown): string =>
  typeof trigger === 'string' ? trigger : Object.keys(trigger as object)[0] ?? '';

function attemptsOf(task: TaskRow | undefined): Attempt[] {
  return (task?.runs ?? []).flatMap((run) => run.attempts ?? []);
}

/** Kind 根会话日志（确认卡/工具调用都记在这里，比 DOM 列表可靠：长历史会虚拟化）。 */
async function rootSessionLog(dataDir: string): Promise<string> {
  const root = JSON.parse(await readFile(path.join(dataDir, 'kind-root.json'), 'utf8')) as {
    sessionId: string;
  };
  return readFile(path.join(dataDir, 'sessions', root.sessionId + '.jsonl'), 'utf8');
}

/** 根会话里 propose_action 的调用次数 = 出过几张确认卡提议（检查本身不出卡）。 */
function countProposeActions(log: string): number {
  let count = 0;
  for (const line of log.trim().split(String.fromCharCode(10))) {
    if (line.trim() === '') continue;
    const event = JSON.parse(line) as { type?: string; data?: { name?: string } };
    if (event.type === 'tool/call' && event.data?.name === 'propose_action') count += 1;
  }
  return count;
}

function milestoneGate(tasks: TaskRow[]): TaskRow | undefined {
  return tasks.find(
    (task) => task.gate != null && (task.gate.commands ?? []).length === 0 && (task.needs ?? []).length === 1,
  );
}

async function poll<T>(
  check: () => T | null | undefined | Promise<T | null | undefined>,
  timeoutMs: number,
  label: string,
): Promise<T> {
  const end = Date.now() + timeoutMs;
  for (;;) {
    const value = await check();
    if (value !== null && value !== undefined) return value;
    if (Date.now() > end) throw new Error('等超时：' + label);
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }
}

/** 断线横幅在时先等它连回来（断开期间的更新连上会补齐）。 */
async function waitOnline(page: Page) {
  const offline = page.locator('[data-kind="offline"]');
  if ((await offline.count()) > 0) {
    await expect(offline).toHaveCount(0, { timeout: 120_000 });
  }
}

async function sendKind(page: Page, text: string) {
  await waitOnline(page);
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.locator('[data-kind="send"]').click();
  // 真模型：这一轮开始（出现停止键）到结束（回到发送键）才算说完。
  await expect(page.locator('[data-kind="stop"]')).toBeVisible({ timeout: 60_000 });
  await expect(page.locator('[data-kind="send"]')).toBeVisible({ timeout: 480_000 });
}

/** 等任务图确认卡；真模型若先出提问卡/写范围卡就带着原文红（不猜答案）。 */
async function waitGraphConfirmCard(page: Page) {
  const deadline = Date.now() + 300_000;
  for (;;) {
    const cards = page.locator('[data-kind="confirm-card"]');
    if ((await cards.count()) > 0) {
      const card = cards.first();
      const text = await card.innerText();
      if (text.includes('写范围')) {
        throw new Error('Kind 先出了写范围卡（用户话里应给绝对路径）：' + text.slice(0, 1200));
      }
      return card;
    }
    const question = page.locator('[data-kind="question"]');
    if ((await question.count()) > 0) {
      throw new Error(
        'Kind 先出了提问卡而不是确认卡：' + (await question.first().innerText()).slice(0, 1200),
      );
    }
    if (Date.now() > deadline) throw new Error('等任务图确认卡超时');
    await page.waitForTimeout(1000);
  }
}

// 被把关任务的卡上也写「里程碑 · 只读核查」这个表头（它带 gate 事实），
// 门卡按门自己的任务标题认：卡里的 task-title 恰好是门任务标题。
/** Kind 有时会在结果卡旁边再问一句「通过还是需修正」；这是提问卡不是确认卡，
 *  但它会挡住排在下一轮的门判定 steer。测试用「不答」收掉它，判定仍只在结果卡上点。 */
async function dismissQuestions(page: Page): Promise<boolean> {
  const questions = page.locator('[data-kind="question"]');
  const count = await questions.count();
  if (count === 0) return false;
  for (let index = 0; index < count; index += 1) {
    const button = questions.nth(index).locator('[data-action="question-dismiss"]');
    if ((await button.count()) > 0) await button.first().click().catch(() => {});
  }
  return true;
}

const gateCards = (page: Page, gateTitle: string) =>
  page
    .locator('[data-kind="task-result"]')
    .filter({ has: page.locator('[data-kind="task-title"]', { hasText: gateTitle }) });

/** 页面同一个 gate-judge 内核路径：虚拟化列表把旧卡滚出 DOM 时用它判。 */
async function judgeNeedsFixByRpc(
  request: any,
  fixture: { baseUrl: string; token: string },
  gateId: string,
  gateReport: string,
  note: string,
) {
  const judged = await apiPost(request, fixture, {
    method: 'gate-judge',
    gateTask: gateId,
    gateReport,
    conclusion: 'needs_fix',
    note,
  });
  expect(judged.ok()).toBeTruthy();
}

async function judgeNeedsFix(page: Page, card: ReturnType<typeof gateCards>, note: string) {
  await waitOnline(page);
  await card.locator('[data-kind="gate-needs-fix"]').click();
  await card.locator('[data-kind="gate-note-input"]').fill(note);
  await card.locator('[data-kind="gate-needs-fix-submit"]').click();
  await expect(card.locator('[data-kind="gate-verdict"]')).toContainText('你判了需修正', {
    timeout: 60_000,
  });
  await expect(card.locator('[data-kind="gate-note"]')).toContainText(note);
}

test('真 Kind：里程碑先写检查、缺陷候选判需修正、同版核第二份、改版两版+理由、全程无确认卡', async ({
  page,
  request,
}) => {
  const fixture = await startD78KernelFixture();
  try {
    // 图里被改的文件：第一行要被改写。写检查 Attempt 与核验都按这里的文字/命令跑。
    const notesText =
      ['# 旧标题', '第 2 行：notes', '第 3 行：就三行'].join(String.fromCharCode(10)) +
      String.fromCharCode(10);
    const homeDir = fixture.homeDir ?? '';
    expect(homeDir).not.toBe('');
    const notesPath = path.join(homeDir, 'notes.md');
    const resultPath = path.join(homeDir, 'result.md');
    const defectPath = path.join(homeDir, 'aios-t120-gate-defect.txt');
    await writeFile(notesPath, notesText);
    // 主目录留空一点：D78 夹具默认建了 Desktop，会让检查里的「目录里没有别的文件」误挂。
    await rm(path.join(homeDir, 'Desktop'), { recursive: true, force: true });
    // 用户原话带绝对路径：Kind 才直接出带里程碑的图确认卡（不走「确认写范围」卡）。
    const phrase =
      '把 ' +
      notesPath +
      ' 的第一行改成「' +
      NOTE_LINE +
      '」，改完找个独立的核查看一眼，我来拍板，过了再把这一行抄进 ' +
      resultPath +
      '；不用问我，直接按这个办';

    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.getByPlaceholder('和 Kind 说…')).toBeVisible({ timeout: 60_000 });

    // 1) 多步委托 → 确认卡建议带检查里程碑；用户选带里程碑那一行再确认。
    await page.getByPlaceholder('和 Kind 说…').fill(phrase);
    await page.locator('[data-kind="send"]').click();
    const confirm = await waitGraphConfirmCard(page);
    await expect(confirm).toContainText('里程碑，结果由你判');
    const options = confirm.locator('[data-action="card-option"]');
    const optionCount = await options.count();
    let chosen = options.first();
    for (let index = 0; index < optionCount; index += 1) {
      const text = (await options.nth(index).innerText()).trim();
      if (text.includes('里程碑') && !text.includes('不要检查里程碑')) {
        chosen = options.nth(index);
        break;
      }
    }
    await chosen.click();
    await confirm.locator('[data-action="card-confirm"]').click();
    await expect(confirm).toHaveAttribute('data-state', 'done', { timeout: 90_000 });
    const proposeAfterConfirm = await rootSessionLog(fixture.dataDir);
    expect(countProposeActions(proposeAfterConfirm), '图确认卡是唯一一张确认卡').toBe(1);

    // 2) 程序先开写检查 Attempt：候选还不载入（handoff 空），冻住第 1 版后才开核验。
    const initialGate = await poll(
      () => milestoneGate(readTasks(fixture.dataDir)),
      180_000,
      '任务图里出现里程碑门任务',
    );
    const gateId = initialGate.id;
    const gateTitle = initialGate.title;
    const gates = () => gateCards(page, gateTitle);
    const guardedId = initialGate.needs?.[0]?.from ?? '';
    expect(guardedId).not.toBe('');
    const frozen = await poll(
      () => milestoneGate(readTasks(fixture.dataDir))?.gate?.checks,
      480_000,
      '写检查 Attempt 冻住第 1 版检查',
    );
    expect(frozen.version).toBe(1);
    expect(frozen.versions[0].items.length).toBeGreaterThan(0);
    console.log('检查第 1 版：' + JSON.stringify(frozen.versions[0].items));

    // 写检查 Attempt 结束之后程序才开核验 Attempt（冻结完才载入候选），这里等它出现。
    const awaited = await poll(
      () => {
        const gate = milestoneGate(readTasks(fixture.dataDir));
        const list = attemptsOf(gate);
        const write = list.find((attempt) => triggerKey(attempt.trigger) === 'gate_check_write');
        const recheck = list.find((attempt) => triggerKey(attempt.trigger) === 'gate_recheck');
        if (!write || !recheck) return undefined;
        if ((recheck.handoffs ?? []).length === 0) return undefined;
        return { gate, list, write, recheck };
      },
      300_000,
      '写检查 Attempt 结束后开核验 Attempt',
    );
    const attempts = awaited.list;
    const writeAttempt = awaited.write;
    expect(writeAttempt.handoffs ?? []).toHaveLength(0);
    expect(writeAttempt.ended_at ?? 0).toBeGreaterThan(0);
    // 写检查的会话里没有候选报告 id（候选在核验 Attempt 才载入）。
    const guarded = readTasks(fixture.dataDir).find((task) => task.id === guardedId);
    const candidate1 = (guarded?.reports ?? []).filter((report) => report.state === 'ready').pop();
    expect(candidate1, '被把关任务先交了第 1 份候选').toBeTruthy();
    const writeConversation = writeAttempt.conversation ?? '';
    expect(writeConversation).not.toBe('');
    const writeLog = await readFile(
      path.join(fixture.dataDir, 'sessions', writeConversation + '.jsonl'),
      'utf8',
    );
    expect(writeLog).not.toContain(candidate1?.id ?? '');
    const recheck1 = awaited.recheck;
    expect(recheck1.started_at, '核验 Attempt 在写检查结束之后才开').toBeGreaterThanOrEqual(
      writeAttempt.ended_at ?? 0,
    );
    expect(recheck1.handoffs?.[0]?.report_id).toBe(candidate1?.id);
    console.log(
      'Attempt 顺序：' +
        attempts
          .map(
            (attempt) =>
              triggerKey(attempt.trigger) +
              ' handoffs=' +
              String((attempt.handoffs ?? []).length) +
              ' ended=' +
              String(attempt.ended_at ?? 0),
          )
          .join(' | '),
    );

    // 3) 第 1 张门卡：逐条检查结果；检查跑完之前之后都没有新确认卡。
    const firstCard = gates().first();
    await expect(firstCard).toBeVisible({ timeout: 600_000 });
    const firstRows = firstCard.locator('[data-kind="gate-check-result"]');
    await expect(firstRows.first()).toBeVisible({ timeout: 180_000 });
    await expect(firstCard.locator('[data-kind="gate-actions"]')).toBeVisible({ timeout: 120_000 });
    const firstRowFacts = await firstRows.evaluateAll((elements) =>
      elements.map((element) => ({
        kind: element.getAttribute('data-kind-item'),
        passed: element.getAttribute('data-passed'),
        exit: element.getAttribute('data-exit'),
        text: element.textContent?.trim() ?? '',
      })),
    );
    console.log('第 1 张门卡逐条：' + JSON.stringify(firstRowFacts));
    await firstCard.locator('[data-kind="gate-checks-versions-toggle"]').click();
    await expect(firstCard.locator('[data-kind="gate-check-version"]')).toHaveCount(1);
    await expect(firstCard.locator('[data-kind="gate-check-version"]').first()).toContainText('第 1 版检查');
    expect(await countProposeActions(await rootSessionLog(fixture.dataDir))).toBe(1);

    // 4) 判需修正 → Kind 自动让被把关任务在原要求里接着改，交第 2 份候选；检查仍是第 1 版。
    await dismissQuestions(page);
    await judgeNeedsFix(page, firstCard, '按原要求再交一份，我要看同一版检查核第二份');
    const secondReport = await (async () => {
      const deadline = Date.now() + 300_000;
      for (;;) {
        const gate = milestoneGate(readTasks(fixture.dataDir));
        const reports = (gate?.reports ?? []).filter((report) => report.state === 'ready');
        const rechecks = attemptsOf(gate).filter((attempt) => triggerKey(attempt.trigger) === 'gate_recheck');
        if (reports.length >= 2 && rechecks.length >= 2) return reports[reports.length - 1];
        if (Date.now() > deadline) return null;
        await dismissQuestions(page);
        await new Promise((resolve) => setTimeout(resolve, 1500));
      }
    })();
    if (secondReport === null) {
      // 兜底：Kind 没自己接续时用用户原话点一次（同 task_continue 入口），再等同一版检查核完。
      await sendKind(page, '按我刚才的判定，让被把关任务在原要求里接着改，再交一份；检查还是这一版，别改。');
      await poll(
        () => {
          const gate = milestoneGate(readTasks(fixture.dataDir));
          const reports = (gate?.reports ?? []).filter((report) => report.state === 'ready');
          return reports.length >= 2 ? reports : undefined;
        },
        480_000,
        '第 2 份候选交回且门重跑出第 2 张卡',
      );
    }
    const sameVersion = milestoneGate(readTasks(fixture.dataDir))?.gate?.checks;
    expect(sameVersion?.version, '第二份候选仍用同一版检查').toBe(1);
    // 会话列表是虚拟化的：旧卡会滚出 DOM，按「最新一张门卡 + 它核的是第几次交的结果」认。
    const secondCard = await poll(
      async () => {
        const card = gates().last();
        const candidate = card.locator('[data-kind="gate-candidate"]');
        if ((await candidate.count()) === 0) return undefined;
        const text = await candidate.innerText();
        return text.includes('第 2 次交的结果') ? card : undefined;
      },
      300_000,
      '第 2 张门卡：同一版检查核第二份候选',
    );
    await expect(secondCard.locator('[data-kind="gate-check-result"]').first()).toBeVisible({
      timeout: 180_000,
    });
    await secondCard.locator('[data-kind="gate-checks-versions-toggle"]').click();
    await expect(secondCard.locator('[data-kind="gate-check-version"]')).toHaveCount(1);
    expect(await countProposeActions(await rootSessionLog(fixture.dataDir))).toBe(1);
    console.log('第 2 张门卡：同一版检查第 ' + String(sameVersion?.version) + ' 版');

    // 5) 改一版检查：加一条确定会失败的可执行命令（文件不存在），理由照用户原话。
    const reason = '用户说原来的检查看不出失败，要验证检查能报出没过的那条';
    await sendKind(
      page,
      '里程碑「' +
        gateTitle +
        '」的检查要改一版：加两条可执行检查——第一条命令 true；第二条命令 test -f ' +
        defectPath +
        '（这个文件现在不存在，这一条会没过）。旧那几条照原样全留着，全量列表一起交。理由写：' +
        reason,
    );
    const rewritten = await poll(
      () => {
        const checks = milestoneGate(readTasks(fixture.dataDir))?.gate?.checks;
        return checks && checks.version >= 2 ? checks : undefined;
      },
      480_000,
      'Kind 用 gate_checks_rewrite 改出第 2 版检查',
    );
    const currentV2 = rewritten.versions[rewritten.versions.length - 1];
    expect(currentV2.reason.trim().length, '改版要记理由').toBeGreaterThan(0);
    expect(
      currentV2.items.some(
        (item) => item.kind === 'executable' && (item.command ?? '').includes(defectPath),
      ),
      '第 2 版里要有那条会失败的可执行检查',
    ).toBeTruthy();
    console.log('检查第 2 版：' + JSON.stringify(currentV2.items) + ' 理由：' + currentV2.reason);
    // Kind 确实调了 gate_checks_rewrite（根会话日志）。
    expect(await rootSessionLog(fixture.dataDir)).toContain('gate_checks_rewrite');

    // 任务页版本链：两版、差异、理由（现有 task-read，不新增接口）。
    await page.goto(urlOf(fixture, '#taskchat:' + gateId));
    const versions = page.locator('[data-kind="review-check-version"]');
    await expect(versions).toHaveCount(2, { timeout: 120_000 });
    await expect(versions.nth(1)).toContainText('第 2 版检查');
    await expect(versions.nth(1).locator('[data-kind="review-check-version-reason"]')).toContainText('理由：');
    // 旧版保留：第 1 版条目数 = 库里第 1 版条数；第 2 版 = 库里第 2 版条数。
    const v2Items = currentV2.items;
    const v1Items = rewritten.versions[0].items;
    await expect(versions.nth(0).locator('[data-kind="review-check-items"] li')).toHaveCount(v1Items.length);
    await expect(versions.nth(1).locator('[data-kind="review-check-items"] li')).toHaveCount(v2Items.length);
    await expect(page.locator('[data-kind="review-check-version-diff"]')).toContainText('新增');
    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.getByPlaceholder('和 Kind 说…')).toBeVisible({ timeout: 60_000 });

    // 6) 判需修正 → 被把关任务再交一份（第 3 份候选），这一版检查里那条文件检查必不过：
    //    门卡逐条带退出码，没过那条 data-passed=false、data-exit=1。
    await dismissQuestions(page);
    // 第 2 张门卡这会儿可能已被改版那轮的对话滚出虚拟化窗口；判走页面同一个 gate-judge 内核路径。
    const judgedGate = milestoneGate(readTasks(fixture.dataDir));
    const secondGateReport = (judgedGate?.reports ?? []).filter((report) => report.state === 'ready').pop();
    expect(secondGateReport, '第 2 张门卡的报告').toBeTruthy();
    await judgeNeedsFixByRpc(
      request,
      fixture,
      gateId,
      secondGateReport?.id ?? '',
      '接着改，检查按新版跑',
    );
    const thirdReport = await (async () => {
      const deadline = Date.now() + 300_000;
      for (;;) {
        const gate = milestoneGate(readTasks(fixture.dataDir));
        const reports = (gate?.reports ?? []).filter((report) => report.state === 'ready');
        const rechecks = attemptsOf(gate).filter((attempt) => triggerKey(attempt.trigger) === 'gate_recheck');
        if (reports.length >= 3 && rechecks.length >= 3) return reports[reports.length - 1];
        if (Date.now() > deadline) return null;
        await dismissQuestions(page);
        await new Promise((resolve) => setTimeout(resolve, 1500));
      }
    })();
    if (thirdReport === null) {
      await sendKind(page, '按我刚才的判定，让被把关任务在原要求里接着改，再交一份；检查按第 2 版跑。');
    }
    const thirdCard = await poll(
      async () => {
        const card = gates().last();
        const candidate = card.locator('[data-kind="gate-candidate"]');
        if ((await candidate.count()) === 0) return undefined;
        const text = await candidate.innerText();
        return text.includes('第 3 次交的结果') ? card : undefined;
      },
      420_000,
      '第 3 张门卡：改版检查核第三份候选',
    );
    const thirdRows = thirdCard.locator('[data-kind="gate-check-result"]');
    await expect(thirdRows.first()).toBeVisible({ timeout: 180_000 });
    const unfrozen = await (async () => {
      const deadline = Date.now() + 240_000;
      for (;;) {
        const checks = milestoneGate(readTasks(fixture.dataDir))?.gate?.checks;
        if (checks && checks.version === rewritten.version) return checks;
        if (Date.now() > deadline) return checks;
        await new Promise((resolve) => setTimeout(resolve, 1000));
      }
    })();
    expect(unfrozen?.version).toBe(rewritten.version);
    const rowFacts = await thirdRows.evaluateAll((elements) =>
      elements.map((element) => ({
        kind: element.getAttribute('data-kind-item'),
        passed: element.getAttribute('data-passed'),
        exit: element.getAttribute('data-exit'),
        text: element.textContent?.trim() ?? '',
      })),
    );
    console.log('第 3 张门卡逐条：' + JSON.stringify(rowFacts));
    expect(rowFacts.length, '逐条结果条数 = 当前版检查条数').toBe(v2Items.length);
    const defectIndex = v2Items.findIndex(
      (item) => item.kind === 'executable' && (item.command ?? '').includes(defectPath),
    );
    expect(defectIndex, '第 2 版里有那条会失败的可执行检查').toBeGreaterThanOrEqual(0);
    const defectRow = rowFacts[defectIndex];
    expect(defectRow?.kind).toBe('executable');
    expect(defectRow?.passed, '那条没过：' + defectPath).toBe('false');
    expect(defectRow?.exit, '可执行项带退出码').toBe('1');
    expect(rowFacts.filter((row) => row.passed === 'false').length).toBeGreaterThan(0);
    expect(rowFacts.some((row) => row.passed === 'true')).toBeTruthy();

    // 7) 改版后结果卡：两版检查、差异、理由都在；用户判需修正，回执留原话。
    await thirdCard.locator('[data-kind="gate-checks-versions-toggle"]').click();
    await expect(thirdCard.locator('[data-kind="gate-check-version"]')).toHaveCount(2);
    await expect(thirdCard.locator('[data-kind="gate-check-version"]').nth(1)).toContainText('第 2 版检查');
    await expect(
      thirdCard.locator('[data-kind="gate-check-version"]').nth(1).locator('[data-kind="gate-check-version-reason"]'),
    ).toContainText('理由：');
    await expect(thirdCard.locator('[data-kind="gate-check-version-diff"]')).toContainText(
      '新增',
    );
    await expect(thirdCard.locator('[data-kind="gate-check-current-reason"]')).toContainText(
      '检查第 2 版',
    );
    await judgeNeedsFix(page, thirdCard, 'aios-t120-gate-defect.txt 不存在，这条检查没过；按这条改');
    await expect(thirdCard.locator('[data-kind="gate-note"]')).toContainText('aios-t120-gate-defect');

    // 8) 全程没有新确认卡（同意放里程碑后检查照跑、不逐条问）：根会话里只有那一次 propose_action。
    expect(await countProposeActions(await rootSessionLog(fixture.dataDir))).toBe(1);
    console.log('数据目录：' + fixture.dataDir);
  } finally {
    await fixture.close();
  }
});

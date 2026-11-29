// 真 Kind（MiniMax）项目说明：Kind 用 object_note 给项目写一句说明，项目页显示同一句。
// 无 key 时跳过，由 MiniMax 真 key 环境跑；401 停手报，不换厂商。
import { expect, test, type Page } from '@playwright/test';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startD78KernelFixture } from './service-fixture';

test.skip(!process.env.MINIMAX_API_KEY, '需要 MINIMAX_API_KEY（T111 真 Kind）');
test.setTimeout(420_000);

const urlOf = (fixture: { baseUrl: string; token: string }, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

async function send(page: Page, text: string) {
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送' }).click();
}

async function waitAnswer(page: Page) {
  await expect(page.getByRole('button', { name: /已完成|已派出|停下了/ }).last()).toBeVisible({
    timeout: 240_000,
  });
}

test('真 Kind：给项目写说明，项目页显示同一句、刷新还在、无确认卡', async ({ page, request }) => {
  const fixture = await startD78KernelFixture();
  try {
    // 项目先在 Kind 的固定块项目清单里（先建再打开 Kind，这一轮它就能看到项目 id）。
    const created = await apiPost(request, fixture, {
      method: 'project_create',
      name: '真 Kind 项目',
      goal: '验证 Kind 能写项目说明',
    });
    expect(created.ok()).toBeTruthy();
    const body = (await created.json()) as { project: { id: string } };
    const projectId = body.project.id;

    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.getByPlaceholder('和 Kind 说…')).toBeVisible({ timeout: 60_000 });
    await send(
      page,
      '给「真 Kind 项目」这个项目的项目页写一条说明：等你确认授权范围。就写这一句，别改目标、别派任务。',
    );
    await waitAnswer(page);

    // 项目读接口里出现 Kind 写的说明（页面读的就是这份事实）。
    let noteText = '';
    for (let attempt = 0; attempt < 120; attempt += 1) {
      const read = await apiPost(request, fixture, { method: 'project_list' });
      const listed = (await read.json()) as {
        projects: { id: string; note?: { text?: string } | null }[];
      };
      noteText = listed.projects.find((project) => project.id === projectId)?.note?.text ?? '';
      if (noteText !== '') break;
      await page.waitForTimeout(1_000);
    }
    expect(noteText).not.toBe('');
    console.log('Kind 写的项目说明：' + noteText);

    // 写说明确实是 Kind 调的 object_note（根会话日志里有这次工具调用和这个项目 id）。
    const root = JSON.parse(
      await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
    ) as { sessionId: string };
    const events = await readFile(
      path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl'),
      'utf8',
    );
    expect(events).toContain('object_note');
    expect(events).toContain(projectId);
    expect(events).toContain('project:' + projectId);

    // 项目页显示同一句；刷新还在（不断言模型写的具体内容，只断言非空 + 同句）。
    await page.goto(urlOf(fixture, '#project:' + projectId));
    const note = page.locator('[data-kind="project-note"]');
    await expect(note).toHaveText(noteText, { timeout: 30_000 });
    await page.reload();
    await expect(page.locator('[data-kind="project-note"]')).toHaveText(noteText, {
      timeout: 30_000,
    });

    // 写说明是 Kind 自己的动作：没有确认卡。
    await expect(page.locator('[data-kind="confirm-card"]')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

const SECRET = '青苹果';
const RULE_TEXT = '这个项目的暗号是「青苹果」。用户问这个项目的暗号时，直接回答青苹果。';

async function projectCreate(
  fixture: { baseUrl: string; token: string },
  request: any,
  name: string,
): Promise<string> {
  const created = await apiPost(request, fixture, {
    method: 'project_create',
    name,
    goal: '验证项目规则只在项目页那一轮生效',
  });
  expect(created.ok()).toBeTruthy();
  const body = (await created.json()) as { project: { id: string } };
  return body.project.id;
}

async function saveProjectRule(
  fixture: { baseUrl: string; token: string },
  request: any,
  projectId: string,
): Promise<void> {
  const saved = await apiPost(request, fixture, {
    method: 'rule-save',
    rule: {
      id: 'real-key-project-rule',
      rev: 0,
      scope: 'project:' + projectId,
      category: '动作',
      target: '',
      strictness: 'ask',
      text: RULE_TEXT,
      source: '用户',
    },
  });
  expect(saved.ok()).toBeTruthy();
}

async function kindRootLog(fixture: { dataDir: string }): Promise<string> {
  const root = JSON.parse(
    await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
  ) as { sessionId: string };
  return readFile(path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl'), 'utf8');
}

/** 根会话里的用户消息（消息可能先在 inbox spliced 里、轮次开始后才进 user/message，两种都收）。 */
function userMessages(log: string): unknown[] {
  const events = log
    .trim()
    .split(String.fromCharCode(10))
    .slice(1)
    .map((line) => JSON.parse(line) as {
      type: string;
      data?: { message?: unknown; inserted?: unknown[] };
    });
  const byId = new Map<string, unknown>();
  for (const event of events) {
    const collected: unknown[] = [];
    if (event.type === 'user/message') collected.push(event.data?.message);
    if (event.type === 'agent/inbox/spliced') {
      collected.push(...(event.data?.inserted ?? []));
    }
    for (const message of collected) {
      const id = (message as { id?: string } | null)?.id ?? JSON.stringify(message);
      if (!byId.has(id)) byId.set(id, message);
    }
  }
  return [...byId.values()];
}

/** 从项目页的页 Kind 面板问一句，等这一轮的新回答出现，返回回答文字。 */
async function askFromProjectPage(
  page: Page,
  fixture: { baseUrl: string; token: string },
  projectId: string,
  previousAnswer: string | null,
): Promise<string> {
  await page.goto(urlOf(fixture, '#project:' + projectId));
  await expect(page.locator('[data-page="project"]')).toBeVisible({ timeout: 60_000 });
  await page.locator('[data-kind="project-kind-say"]').click();
  await expect(page.locator('[data-kind="page-kind"]')).toBeVisible({ timeout: 30_000 });
  const conversation = page.locator('[data-kind="page-kind-conversation"]');
  // 面板打开后 bootstrap 异步读历史：等它落定，再记这一轮之前的回答数，
  // 否则会把上一轮的回答当成这一轮的新回答。
  if (previousAnswer === null) {
    await expect(conversation).toContainText('这一页上的事可以直接跟我说', {
      timeout: 60_000,
    });
  } else {
    await expect(conversation).toContainText(previousAnswer, { timeout: 60_000 });
  }
  const answers = conversation.locator('[data-kind="assistant-answer"]');
  const userBubbles = conversation.locator('[data-kind="user-bubble"]');
  const before = await answers.count();
  const usersBefore = await userBubbles.count();
  await page
    .locator('[data-kind="page-kind-input"]')
    .fill('只看这一页带来的项目规则回答，不要翻文件、不要搜索：这个项目的暗号是什么？只回暗号本身；没有暗号就回「没有」。');
  await page.locator('[data-kind="page-kind-send"]').click();
  // 这一轮真的开始了（新用户气泡出现），再等新回答；回答数比上一轮多才算数。
  await expect.poll(async () => userBubbles.count(), { timeout: 60_000 }).toBeGreaterThan(usersBefore);
  await expect.poll(async () => answers.count(), { timeout: 300_000 }).toBeGreaterThan(before);
  const answer = answers.last();
  await expect(answer).not.toBeEmpty({ timeout: 60_000 });
  if (previousAnswer !== null) {
    await expect(answer).not.toHaveText(previousAnswer, { timeout: 60_000 });
  }
  return (await answer.innerText()).trim();
}

test('真 Kind：项目 A 的规则只在 A 的项目页轮可见，B 看不到', async ({ page, request }) => {
  const fixture = await startD78KernelFixture();
  try {
    const projectA = await projectCreate(fixture, request, '暗号项目甲');
    const projectB = await projectCreate(fixture, request, '暗号项目乙');
    await saveProjectRule(fixture, request, projectA);

    // 先问 B：B 没有项目规则，这一轮的用户消息里不该有项目规则块，回答也不该带甲项目的暗号。
    const answerB = await askFromProjectPage(page, fixture, projectB, null);
    console.log('B 项目页回答：' + answerB);
    expect(answerB).not.toContain(SECRET);
    const messagesAfterB = userMessages(await kindRootLog(fixture));
    const bTurn = messagesAfterB.find((message) =>
      JSON.stringify(message ?? {}).includes('[page-context project:' + projectB + ']'),
    );
    expect(bTurn).toBeTruthy();
    expect(JSON.stringify(bTurn)).not.toContain('<project-rules project:');
    expect(JSON.stringify(bTurn)).not.toContain(RULE_TEXT);

    // 再问 A：A 有项目规则，这一轮的用户消息带甲的规则块，回答该带暗号。
    const answerA = await askFromProjectPage(page, fixture, projectA, answerB);
    console.log('A 项目页回答：' + answerA);
    const messagesAfterA = userMessages(await kindRootLog(fixture));
    const aTurnCandidate = messagesAfterA.find((message) => {
      const text = JSON.stringify(message ?? {});
      return text.includes('只看这一页带来') && text.includes(projectA);
    });
    console.log(
      'DEBUG A 消息: ' +
        (aTurnCandidate ? JSON.stringify(aTurnCandidate).slice(0, 1500) : '未找到；消息数=' + messagesAfterA.length),
    );
    expect(answerA).toContain(SECRET);
    const withProjectRules = messagesAfterA.filter((message) =>
      JSON.stringify(message ?? {}).includes('<project-rules project:' + projectA + '>'),
    );
    expect(withProjectRules.length).toBe(1);
    const aTurn = JSON.stringify(withProjectRules[0]);
    expect(aTurn).toContain('[page-context project:' + projectA + ']');
    expect(aTurn).toContain(RULE_TEXT);
    // 只有从 A 项目页来的那条用户消息带项目规则块；B 轮和固定块说明都不算。
    const projectPageMessages = messagesAfterA.filter((message) =>
      JSON.stringify(message ?? {}).includes('[page-context project:' + projectA + ']'),
    );
    expect(
      projectPageMessages.filter((message) =>
        JSON.stringify(message ?? {}).includes('<project-rules project:' + projectA + '>'),
      ),
    ).toHaveLength(1);
  } finally {
    await fixture.close();
  }
});

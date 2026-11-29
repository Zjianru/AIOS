import { test, expect } from '@playwright/test';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';
import { T111_PROJECT_WITH_FACTS } from './fixtures/t111-seed.mjs';

/**
 * 项目页「跟 Kind 说」：打开的是同一页 Kind 面板（不新造会话），来源路径是
 * project:<项目 id>；这一轮的用户消息块带这个项目的规则（只这一轮）。
 */

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

const RULE_TEXT = '项目规则：回答带上青苹果';

async function ruleSave(fixture: KernelFixture, request: any, scope: string, text: string) {
  const saved = await apiPost(request, fixture, {
    method: 'rule-save',
    rule: {
      id: 'p-kind-rule',
      rev: 0,
      scope,
      category: '动作',
      target: '',
      strictness: 'ask',
      text,
      source: '用户',
    },
  });
  expect(saved.ok()).toBeTruthy();
}

/** 项目读接口里的最近动过时间。 */
async function touchedAt(
  fixture: KernelFixture,
  request: any,
  projectId: string,
): Promise<number> {
  const response = await apiPost(request, fixture, { method: 'project_list' });
  const body = (await response.json()) as { projects: { id: string; touchedAt: number }[] };
  return body.projects.find((project) => project.id === projectId)?.touchedAt ?? 0;
}

/** 根 Kind 会话日志（用户消息块、页面来源、项目规则都在里面）。 */
async function rootLog(fixture: KernelFixture): Promise<string> {
  const root = JSON.parse(
    await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
  ) as { sessionId: string };
  return readFile(path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl'), 'utf8');
}

test('项目页跟 Kind 说：打开页 Kind 面板，来源是 project:<id>，这一轮带项目规则', async ({
  page,
  request,
}) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t111Carries: true });
  try {
    await ruleSave(fixture, request, 'project:' + T111_PROJECT_WITH_FACTS, RULE_TEXT);
    await page.goto(urlOf(fixture, '#project:' + T111_PROJECT_WITH_FACTS));
    await expect(page.locator('[data-page="project"]')).toBeVisible({ timeout: 30_000 });

    // 「跟 Kind 说」打开的是页 Kind 面板，不是跳去 Kind 页。
    await page.locator('[data-kind="project-kind-say"]').click();
    const panel = page.locator('[data-kind="page-kind"]');
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(panel).toHaveAttribute('data-page-kind', 'project');
    await expect(panel).toContainText('在看：项目 · 带事实的项目');
    await expect(page.locator('[data-kind="page-kind-input"]')).toHaveAttribute(
      'placeholder',
      /跟 Kind 说项目 · 带事实的项目的事/,
    );

    const touchedBefore = await touchedAt(fixture, request, T111_PROJECT_WITH_FACTS);
    expect(touchedBefore).toBeGreaterThan(0);

    await page.locator('[data-kind="page-kind-input"]').fill('这个项目的规则是什么？');
    await page.locator('[data-kind="page-kind-send"]').click();
    await expect
      .poll(async () => (await rootLog(fixture)).includes(RULE_TEXT), { timeout: 60_000 })
      .toBe(true);

    // 这一轮的用户消息块：页面来源 + 这个项目的规则（模型看得到，页面不画成用户气泡）。
    // 消息可能先在 inbox 的 spliced 事件里、轮次开始后才进 user/message；两种都收，按条数块。
    const events = (await rootLog(fixture))
      .trim()
      .split(String.fromCharCode(10))
      .slice(1)
      .map((line) => JSON.parse(line) as {
        type: string;
        data?: { message?: unknown; inserted?: unknown[] };
      });
    const messages: unknown[] = [];
    for (const event of events) {
      if (event.type === 'user/message') messages.push(event.data?.message);
      if (event.type === 'agent/inbox/spliced') {
        for (const message of event.data?.inserted ?? []) messages.push(message);
      }
    }
    const userBubble = messages.find((message) =>
      JSON.stringify(message ?? {}).includes('这个项目的规则是什么？'),
    );
    expect(userBubble).toBeTruthy();
    const bubble = JSON.stringify(userBubble);
    expect(bubble).toContain('[page-context project:' + T111_PROJECT_WITH_FACTS + ']');
    expect(bubble).toContain('<project-rules project:' + T111_PROJECT_WITH_FACTS + '>');
    expect(bubble).toContain(RULE_TEXT);
    // 只注入这一轮一次：这条用户消息里只有一个项目规则块。
    expect(bubble.match(/<project-rules project:/g)?.length).toBe(1);
    // 程序块不画进用户气泡。
    await expect(panel.locator('[data-kind="page-kind-conversation"]')).not.toContainText(
      RULE_TEXT,
    );
    // 项目页上跟 Kind 说话算「动过」：新消息受理后 touchedAt 前进（09 篇第 9 节）。
    await expect
      .poll(() => touchedAt(fixture, request, T111_PROJECT_WITH_FACTS), { timeout: 20_000 })
      .toBeGreaterThan(touchedBefore);

    // 关上不新造会话：Kind 页还是原来那条根会话（面板关掉、页还在项目页）。
    await page.locator('[data-kind="page-kind"] [aria-label="关上"]').click();
    await expect(page.locator('[data-kind="page-kind"]')).toHaveCount(0);
    await expect(page).toHaveURL(/#project:/);
  } finally {
    await fixture.close();
  }
});

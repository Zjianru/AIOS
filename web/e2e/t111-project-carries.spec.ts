import { test, expect, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';
import { T111_PROJECT_PLAIN, T111_PROJECT_WITH_FACTS } from './fixtures/t111-seed.mjs';

/**
 * 项目页右栏「这个项目带着的」（D144）：五类各一行。
 * 规则、记忆有内核事实：读一次，之后只跟现有推送（settings/changed、memory/changed）更新；
 * wiki/角色/流程还没有内核事实，页面不编数，写清还没做的原因。
 */

const urlOf = (fixture: KernelFixture, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

/** 页面发出的 /api 里，按方法名计数；用来证明计数靠推送而不是轮询。 */
function countReads(page: Page) {
  const counts = { rules: 0, memory: 0 };
  page.on('request', (request) => {
    if (request.method() !== 'POST' || !request.url().endsWith('/api')) return;
    let body: { method?: string } | null = null;
    try {
      body = request.postDataJSON();
    } catch {
      return;
    }
    if (body?.method === 'rules-read') counts.rules += 1;
    if (body?.method === 'memory-read') counts.memory += 1;
  });
  return counts;
}

const rule = (id: string, scope: string, strictness: string, text: string) => ({
  id,
  rev: 0,
  scope,
  category: '动作',
  target: '',
  strictness,
  text,
  source: '用户',
});

test('右栏五类：规则/记忆/角色/流程读内核事实；wiki 写还没做；闲置不轮询', async ({
  page,
}) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t111Carries: true });
  try {
    const reads = countReads(page);
    await page.goto(urlOf(fixture, '#project:' + T111_PROJECT_WITH_FACTS));
    const carries = page.locator('[data-kind="project-carries"]');
    await expect(carries).toBeVisible({ timeout: 30_000 });
    // 五类各一行（原型 ProjectCarries 的行名）。
    for (const kind of ['carry-rules', 'carry-wiki', 'carry-memory', 'carry-roles', 'carry-flows']) {
      await expect(carries.locator('[data-kind="' + kind + '"]')).toBeVisible();
    }
    await expect(carries).toContainText('这个项目带着的');
    await expect(carries).toContainText('项目专属的角色');
    await expect(carries).toContainText('用到的流程');

    // 规则数读的是规则事实：夹具里这个项目 0 条、全局 0 条。
    const rules = carries.locator('[data-kind="carry-rules"]');
    await expect(rules).toHaveAttribute('data-project-rules', '0', { timeout: 20_000 });
    await expect(rules).toHaveAttribute('data-global-rules', '0');
    await expect(rules).toContainText('没有');
    await expect(rules).toContainText('另守全局的 0 条');

    // 记忆数读的是记忆事实：1 条你定的 + 1 条项目条目 + 1 条打了项目标签的个人笔记（D189）。
    const memory = carries.locator('[data-kind="carry-memory"]');
    await expect(memory).toHaveAttribute('data-project-memory-mine', '1', { timeout: 20_000 });
    await expect(memory).toHaveAttribute('data-project-memory-kinds', '2');
    await expect(memory).toContainText('3 条');
    await expect(memory).toContainText('你定的 1 条 · Kind 记的 2 条');

    // wiki 没有事实来源：原因写清楚。角色/流程已有事实来源：空项目写空的原因，数字不编。
    await expect(carries.locator('[data-kind="carry-wiki"]')).toContainText('wiki 还没做');
    await expect(carries.locator('[data-kind="carry-roles"]')).toContainText(
      '常驻的人都能来这个项目做事',
    );
    await expect(carries.locator('[data-kind="carry-flows"]')).toContainText(
      '把一个流程用到这个项目上',
    );

    // 页面不轮询：读完后静置 2.5 秒，规则/记忆的读请求数不变。
    const before = { ...reads };
    await page.waitForTimeout(2_500);
    expect(reads.rules).toBe(before.rules);
    expect(reads.memory).toBe(before.memory);
  } finally {
    await fixture.close();
  }
});

test('规则变化靠推送更新，点击规则行到设置›规则只看这个项目', async ({ page, request }) => {
  test.setTimeout(150_000);
  const fixture = await startKernelFixture({ t111Carries: true });
  try {
    const reads = countReads(page);
    await page.goto(urlOf(fixture, '#project:' + T111_PROJECT_WITH_FACTS));
    const rules = page.locator('[data-kind="carry-rules"]');
    await expect(rules).toHaveAttribute('data-project-rules', '0', { timeout: 30_000 });
    const readsBefore = reads.rules;

    // 内核里写一条项目规则：设置页会收到 settings/changed，项目页不刷新也该变 1 条。
    const saved = await apiPost(request, fixture, {
      method: 'rule-save',
      rule: rule('p-t111-rule', 'project:' + T111_PROJECT_WITH_FACTS, 'ask', '删除文件先问我'),
    });
    expect(saved.ok()).toBeTruthy();
    await expect(rules).toHaveAttribute('data-project-rules', '1', { timeout: 20_000 });
    await expect(rules).toContainText('1 条');
    expect(reads.rules).toBe(readsBefore + 1);

    // 全局规则也数上：另守全局的 1 条。
    const global = await apiPost(request, fixture, {
      method: 'rule-save',
      rule: rule('g-t111-rule', 'global', 'deny', '删除文件要问我'),
    });
    expect(global.ok()).toBeTruthy();
    await expect(rules).toHaveAttribute('data-global-rules', '1', { timeout: 20_000 });
    await expect(rules).toContainText('另守全局的 1 条');

    // 点规则行：到设置›规则，范围直接落在这个项目上。
    await rules.click();
    await expect(page).toHaveURL(/settings:rules\?s=project/);
    await expect(page.locator('[data-settings="rules"]')).toBeVisible({ timeout: 20_000 });
    const tab = page.locator('[data-rules-scope-tab="project:' + T111_PROJECT_WITH_FACTS + '"]');
    await expect(tab).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('[data-rule-id="p-t111-rule"]')).toBeVisible();
  } finally {
    await fixture.close();
  }
});

test('记忆变化靠推送更新；点击记忆行到记忆页只看这个项目', async ({ page, request }) => {
  test.setTimeout(150_000);
  const fixture = await startKernelFixture({ t111Carries: true });
  try {
    const reads = countReads(page);
    await page.goto(urlOf(fixture, '#project:' + T111_PROJECT_WITH_FACTS));
    const memory = page.locator('[data-kind="carry-memory"]');
    await expect(memory).toHaveAttribute('data-project-memory-mine', '1', { timeout: 30_000 });
    await expect(memory).toHaveAttribute('data-project-memory-kinds', '2');
    const readsBefore = reads.memory;

    // 内核里删掉一条项目记忆：memory/changed 推过来，页面不刷新就该少一条。
    const deleted = await apiPost(request, fixture, {
      method: 'memory-action',
      action: { kind: 'delete', id: 'mem-t111-entry' },
    });
    expect(deleted.ok()).toBeTruthy();
    await expect(memory).toHaveAttribute('data-project-memory-kinds', '1', { timeout: 20_000 });
    await expect(memory).toContainText('你定的 1 条 · Kind 记的 1 条');
    expect(reads.memory).toBe(readsBefore + 1);

    // 刷新后仍是事实值（不是只在内存里改）。
    await page.reload();
    await expect(page.locator('[data-kind="carry-memory"]')).toHaveAttribute(
      'data-project-memory-mine',
      '1',
      { timeout: 30_000 },
    );
    await expect(page.locator('[data-kind="carry-memory"]')).toHaveAttribute(
      'data-project-memory-kinds',
      '1',
    );

    // 点击记忆行：记忆页带着项目 scope 打开。
    await page.locator('[data-kind="carry-memory"]').click();
    await expect(page).toHaveURL(/#memory/);
    expect(page.url()).toContain('scope=project');
    await expect(page.locator('[data-kind="memory-scope-filter"]')).toContainText('带事实的项目');
    // 个人范围、带这个项目标签的笔记也在这个项目的筛选里（D189）。
    const note = page.locator('[data-kind="memory-item"][data-id="mem-t111-note"]');
    await expect(note).toBeVisible();
    await expect(note).toHaveAttribute('data-scope', 'personal');
  } finally {
    await fixture.close();
  }
});

test('空项目：规则/记忆给空的原因，不是空白', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t111Carries: true });
  try {
    await page.goto(urlOf(fixture, '#project:' + T111_PROJECT_PLAIN));
    const carries = page.locator('[data-kind="project-carries"]');
    await expect(carries).toBeVisible({ timeout: 30_000 });
    const rules = carries.locator('[data-kind="carry-rules"]');
    await expect(rules).toHaveAttribute('data-project-rules', '0', { timeout: 20_000 });
    await expect(rules).toContainText('没有');
    const memory = carries.locator('[data-kind="carry-memory"]');
    await expect(memory).toHaveAttribute('data-project-memory-mine', '0', { timeout: 20_000 });
    await expect(memory).toContainText('还没有');
    await expect(memory).toContainText('聊到这个项目时 Kind 记下的会出现在这里');
  } finally {
    await fixture.close();
  }
});

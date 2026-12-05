//! T110.5 能力「谁在用」与配技能（真内核 + 假模型流）：
//! a 流程步骤配技能 → 能力页出现「流程「X」› 那一步」；b 能力页给角色配技能 → 升一版；
//! c 角色改名 → 能力页/流程步骤面板显示新名；最近用到第二行项目+角色、更早日期不带钟点。
import { expect, test } from '@playwright/test';
import type { Page } from '@playwright/test';
import { DatabaseSync } from 'node:sqlite';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startKernelFixture } from './service-fixture';
import type { KernelFixture } from './service-fixture';

const pageErrors = new WeakMap<Page, string[]>();

test.beforeEach(async ({ page }) => {
  pageErrors.set(page, []);
  page.on('pageerror', (error) => pageErrors.get(page)!.push(error.message));
});

test.afterEach(async ({ page }) => {
  expect(pageErrors.get(page) ?? []).toEqual([]);
});

const ROLE = {
  color: '#7C5CF5',
  summary: '核对公开定价，写对比表',
  responsible: '负责公开定价的收集和核对',
  how: '先找一手页面，再交叉核对',
  selfCheck: '每个价格带来源和抓取日期',
  notDo: '不编造价格',
  model: null,
  writeFiles: false,
  runCommands: false,
  knowledge: [] as { materialId: string; mode: string }[],
};

async function createRole(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  requestId: string,
  skills: string[],
): Promise<string> {
  const response = await apiPost(request, fixture, {
    method: 'team-action',
    action: 'onboard',
    requestId,
    name: '小禾',
    ...ROLE,
    skills,
    projectId: null,
    originalWords: '招一个帮我核对公开定价、写对比表的人',
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  return ((await response.json()) as { roleId: string }).roleId;
}

async function renameRole(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  roleId: string,
  name: string,
  skills: string[],
  requestId: string,
): Promise<void> {
  const response = await apiPost(request, fixture, {
    method: 'team-action',
    action: 'update',
    requestId,
    roleId,
    expectedVersion: 1,
    name,
    ...ROLE,
    skills,
    projectId: null,
    changeSummary: '改了名字',
    changeReason: 'e2e：改名后读新名',
    originalWords: '',
  });
  expect(response.ok(), await response.text()).toBeTruthy();
}

async function createFlow(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  roleId: string,
  requestId: string,
): Promise<string> {
  const response = await apiPost(request, fixture, {
    method: 'flow-action',
    action: 'create',
    requestId,
    name: '定价流程',
    graph: {
      lines: [{ id: 's1', index: 1, name: '一件事', what: '', color: '#1AA3BA' }],
      nodes: [
        { id: 'start', kind: 'start', name: '起点', lines: ['s1'], start: 'manual', goal: '核对定价', goalBy: 'kind' },
        { id: 'a', kind: 'station', name: '收集', lines: ['s1'], who: [roleId], skills: ['demo'], give: '条目' },
        // 引用一个已经没有的角色：面板照 id 显示，不报错（删了照 id）。
        { id: 'b', kind: 'station', name: '复核', lines: ['s1'], who: ['role-gone'] },
        { id: 'end', kind: 'end', name: '终点', lines: ['s1'], result: [{ name: '对比表' }] },
      ],
      edges: [
        { id: 'e1', source: 'start', target: 'a', lineId: 's1' },
        { id: 'e2', source: 'a', target: 'b', lineId: 's1' },
        { id: 'e3', source: 'b', target: 'end', lineId: 's1' },
      ],
    },
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  return ((await response.json()) as { flowId: string }).flowId;
}

async function setPaused(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  paused: boolean,
): Promise<void> {
  const response = await apiPost(request, fixture, {
    method: 'action-act',
    action: 'set_paused',
    details: { paused },
  });
  expect(response.ok(), await response.text()).toBeTruthy();
}

async function sendKind(page: Page, text: string): Promise<void> {
  const input = page.getByPlaceholder('和 Kind 说…');
  await expect(input).toBeVisible({ timeout: 20_000 });
  await input.fill(text);
  await page.getByRole('button', { name: '发送' }).click();
}

interface WorkTask {
  id: string;
  title: string;
  stage: string;
}

async function workTasks(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
): Promise<WorkTask[]> {
  const response = await apiPost(request, fixture, { method: 'work' });
  expect(response.ok(), await response.text()).toBeTruthy();
  return ((await response.json()) as { tasks: WorkTask[] }).tasks;
}

async function waitTask(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  title: string,
): Promise<string> {
  let found = '';
  await expect
    .poll(
      async () => {
        const task = (await workTasks(request, fixture)).find((item) => item.title === title);
        found = task?.id ?? '';
        return found;
      },
      { timeout: 30_000 },
    )
    .not.toBe('');
  return found;
}

async function waitReady(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  taskId: string,
): Promise<void> {
  await expect
    .poll(
      async () => {
        const response = await apiPost(request, fixture, { method: 'task-read', taskId });
        const body = (await response.json()) as { task?: { report?: { state?: string } } };
        return body.task?.report?.state ?? 'missing';
      },
      { timeout: 60_000 },
    )
    .toBe('ready');
}

async function createProject(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
): Promise<string> {
  const response = await apiPost(request, fixture, {
    method: 'project_create',
    name: '定价研究',
    goal: '看竞品定价',
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  const body = (await response.json()) as { project: { id: string } };
  return body.project.id;
}

async function attachProject(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  taskId: string,
  projectId: string,
): Promise<void> {
  const response = await apiPost(request, fixture, {
    method: 'task_set_project',
    taskId,
    projectId,
  });
  expect(response.ok(), await response.text()).toBeTruthy();
}

test('a/c 谁在用：流程步骤出现、改名读新名、点它进流程、查不到照 id', async ({
  page,
  request,
}) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ skillStore: true });
  try {
    // Kind 自带的技能：heldBy 写「Kind」，不是配给谁。
    const guide = path.join(fixture.dataDir, 'skills', 'aios-guide');
    await mkdir(guide, { recursive: true });
    await writeFile(
      path.join(guide, 'SKILL.md'),
      '---\nname: aios-guide\ndescription: 指南\n---\n\n# Guide\n',
    );

    const roleId = await createRole(request, fixture, 'req-t1105-a-role', ['demo']);
    const flowId = await createFlow(request, fixture, roleId, 'req-t1105-a-flow');

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability:aios-guide',
    );
    await expect(page.locator('[data-kind="skill-used-held"]')).toHaveText('Kind', {
      timeout: 20_000,
    });
    await expect(page.locator('[data-kind="skill-used-by"]')).not.toContainText('还没配给谁');

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability:demo',
    );
    const used = page.locator('[data-kind="skill-used-by"]');
    await expect(used).toBeVisible({ timeout: 20_000 });
    await expect(used).toContainText('小禾');
    await expect(used).toContainText('流程「定价流程」› 收集');

    // 点角色进档案。
    await page.locator('[data-kind="skill-used-role"]', { hasText: '小禾' }).click();
    await expect(page).toHaveURL(new RegExp('#role:' + roleId));
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability:demo',
    );

    // 点「流程「X」› 那一步」进那张流程（不要求步骤高亮）。
    await page.locator('[data-kind="skill-used-step"]').click();
    await expect(page).toHaveURL(new RegExp('#flow:' + flowId));
    await expect(page.locator('[data-flow-editor]')).toContainText('定价流程', { timeout: 20_000 });

    // React Flow 的小地图在右下角盖住节点时，真实指针会先落到它上面（T135.13b 全量已知 flake）。
    // 用页面自己的开关把小地图关掉再点节点；开关是用户可见的产品路径，不改产品。
    const minimap = page.getByRole('button', { name: '小地图', exact: true });
    await expect(minimap).toBeVisible({ timeout: 20_000 });
    if ((await minimap.getAttribute('aria-pressed')) === 'true') await minimap.click();
    await expect(minimap).toHaveAttribute('aria-pressed', 'false');

    // 步骤面板：谁做显示角色名，技能显示 demo；引用一个没了的角色照 id，不报错。
    await page.locator('[data-kind="flow-node"]', { hasText: '收集' }).first().click();
    const panel = page.locator('[data-step-panel]');
    await expect(panel).toContainText('小禾');
    await expect(panel).toContainText('demo');
    await page.locator('[data-kind="flow-node"]', { hasText: '复核' }).first().click();
    await expect(panel).toContainText('role-gone');

    // 改名：流程卡/步骤面板/能力页/usedBy 都读新名，旧名不缓存。
    await renameRole(request, fixture, roleId, '小禾改', ['demo'], 'req-t1105-a-rename');
    await expect(panel).toContainText('小禾改', { timeout: 20_000 });

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability:demo',
    );
    await expect(page.locator('[data-kind="skill-used-role"]')).toHaveText('小禾改', {
      timeout: 20_000,
    });

    // 列表行也写谁用，不是只有详情。
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability');
    const row = page.locator('[data-kind="skill-row"]').filter({ hasText: 'demo' });
    await expect(row.locator('[data-kind="skill-used-by-row"]')).toContainText('小禾改');
    await expect(row.locator('[data-kind="skill-used-by-row"]')).toContainText('定价流程 › 收集');
  } finally {
    await fixture.close();
  }
});

test('b 能力页给角色配上技能：就地浮层 → 改档卡 → 升一版、名册/谁在用一起变', async ({
  page,
  request,
}) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ skillStore: true });
  try {
    const roleId = await createRole(request, fixture, 'req-t1105-b-role', []);
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability:demo',
    );
    await expect(page.locator('[data-kind="skill-used-by"]')).toContainText('还没配给谁', {
      timeout: 20_000,
    });

    await page.locator('[data-action="skill-give-role"]').click();
    const dialog = page.locator('[data-kind="pick-dialog"]');
    await expect(dialog).toBeVisible();
    await expect(dialog).toContainText('小禾');
    // 只列技能/MCP：Kind/默认角色自己用的不在这里配（heldBy）。
    await expect(dialog.locator('[data-kind="pick-row"]')).toHaveCount(1);
    await dialog.locator('[data-kind="pick-row"]', { hasText: '小禾' }).click();
    await dialog.locator('[data-kind="pick-commit"]').click();

    const card = page.locator('[data-kind="role-save-card"]');
    await expect(card).toBeVisible({ timeout: 20_000 });
    await expect(card).toContainText('给「小禾」配上「demo」');
    await expect(card).toContainText('第 1 版 → 第 2 版');
    await page.locator('[data-kind="role-save-why"]').fill('e2e：能力页给它配上 demo');
    await page.locator('[data-kind="role-save-confirm"]').click();
    await expect(card).toHaveCount(0, { timeout: 20_000 });

    // 谁在用马上多出它。
    await expect(page.locator('[data-kind="skill-used-role"]')).toHaveText('小禾', {
      timeout: 20_000,
    });

    // 档案升到第 2 版、技能里多了 demo；名册行也能看到。
    const read = await apiPost(request, fixture, {
      method: 'team-read',
      roleId,
    });
    expect(read.ok(), await read.text()).toBeTruthy();
    const body = (await read.json()) as {
      role: { currentVersion: number; versions: Array<{ version: number; skills: string[]; change: { reason: string } }> };
    };
    expect(body.role.currentVersion).toBe(2);
    const last = body.role.versions[body.role.versions.length - 1];
    expect(last.skills).toContain('demo');
    expect(last.change.reason).toBe('e2e：能力页给它配上 demo');

    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team');
    const roster = page.locator('[data-kind="team-row"]').filter({ hasText: '小禾' });
    await expect(roster).toContainText('demo', { timeout: 20_000 });
  } finally {
    await fixture.close();
  }
});

test('两处 nit：最近用到第二行项目+角色，最近一条带钟点、更早只写日期', async ({
  page,
  request,
}) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ skillStore: true, t1105: 'recents' });
  try {
    const roleId = await createRole(request, fixture, 'req-t1105-c-role', ['demo']);
    const projectId = await createProject(request, fixture);
    await setPaused(request, fixture, true);
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');

    await sendKind(page, '请派技能任务给第一件（角色 ' + roleId + '）');
    const first = await waitTask(request, fixture, '用技能第一件');
    await setPaused(request, fixture, false);
    await waitReady(request, fixture, first);
    // 结果通知进 Kind 之后才能发第二件；否则回放的下一条会错位。
    await expect(page.getByText('结果到了。').first()).toBeVisible({ timeout: 30_000 });

    await setPaused(request, fixture, true);
    await sendKind(page, '请派技能任务给第二件（角色 ' + roleId + '）');
    const second = await waitTask(request, fixture, '用技能第二件');
    await setPaused(request, fixture, false);
    await waitReady(request, fixture, second);

    await attachProject(request, fixture, first, projectId);
    await attachProject(request, fixture, second, projectId);

    // 把第一件那次 Attempt 的用时挪到更早：页面只该写日期，不写钟点。
    const db = new DatabaseSync(path.join(fixture.dataDir, 'skills.sqlite'));
    const oldAt = new Date('2025-11-26T09:04:00+08:00').getTime();
    const changes = db
      .prepare('UPDATE skill_use SET at = ? WHERE attempt_id = ?')
      .run(oldAt, first + '#1');
    expect(changes.changes).toBeGreaterThan(0);
    db.close();

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability:demo',
    );
    const uses = page.locator('[data-kind="skill-use"]');
    await expect(uses).toHaveCount(2, { timeout: 20_000 });
    // 新的在前：第二件是今天、带钟点；第一件是更早的 11 月 26 日，不带钟点。
    await expect(uses.nth(0)).toContainText('用技能第二件');
    await expect(uses.nth(0).locator('[data-kind="skill-use-when"]')).toHaveText(
      /^今天 \d{2}:\d{2}$/,
    );
    await expect(uses.nth(0).locator('[data-kind="skill-use-meta"]')).toHaveText('定价研究 · 小禾');
    await expect(uses.nth(1)).toContainText('用技能第一件');
    await expect(uses.nth(1).locator('[data-kind="skill-use-when"]')).toHaveText('11 月 26 日');
    await expect(uses.nth(1).locator('[data-kind="skill-use-meta"]')).toHaveText('定价研究 · 小禾');

    // 列表行也写谁用。
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability');
    const row = page.locator('[data-kind="skill-row"]').filter({ hasText: 'demo' });
    await expect(row.locator('[data-kind="skill-used-by-row"]')).toContainText('小禾');
  } finally {
    await fixture.close();
  }
});

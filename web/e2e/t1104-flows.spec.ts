//! T110.4 流程页（真内核 + 假模型流）：列表 → 编辑器、13 条检查挡住 → 一键补 → 存新版本 → 归档/恢复；Kind 改图三色。
import { expect, test } from '@playwright/test';
import type { Page } from '@playwright/test';
import { DatabaseSync } from 'node:sqlite';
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

function brokenGraph() {
  return {
    lines: [{ id: 's1', index: 1, name: '一件事', what: '', color: '#1AA3BA' }],
    nodes: [
      { id: 'start', kind: 'start', name: '起点', lines: ['s1'], start: 'manual', goal: '核对定价', goalBy: 'kind' },
      { id: 'a', kind: 'station', name: '收集', lines: ['s1'] },
      { id: 'end', kind: 'end', name: '终点', lines: ['s1'], result: [{ name: '对比表' }] },
    ],
    edges: [
      { id: 'e1', source: 'start', target: 'a', lineId: 's1' },
      { id: 'e2', source: 'a', target: 'end', lineId: 's1' },
    ],
  };
}

async function createBrokenFlow(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
): Promise<string> {
  const response = await apiPost(request, fixture, {
    method: 'flow-action',
    action: 'create',
    requestId: 'req-t1104-broken',
    name: '要补的流程',
    graph: brokenGraph(),
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  return ((await response.json()) as { flowId: string }).flowId;
}

test('流程列表 → 编辑器：检查挡住、一键补、存 v2、归档/恢复', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t1104: 'seed' });
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow',
    );
    await expect(page.locator('[data-nav="flow"]')).toBeVisible({ timeout: 20_000 });
    await expect(page.locator('[data-nav="team"]')).toBeVisible();
    await expect(page.locator('[data-nav="ability"]')).toBeVisible();
    const row = page.locator('[data-kind="flow-row"]');
    await expect(row).toHaveCount(1, { timeout: 20_000 });
    await expect(row).toContainText('内容运营');
    await expect(row).toContainText('v1');
    await expect(row).toContainText('能做成 2 件事');
    await expect(row).toContainText('没有在跑');
    await expect(row).toContainText('用过 0 次');

    await row.click();
    const editor = page.locator('[data-flow-editor]');
    await expect(editor).toBeVisible({ timeout: 20_000 });
    await expect(editor).toContainText('内容运营');
    await expect(editor).toContainText('检查都过了');
    await expect(page.locator('[data-flow-editor]')).toContainText('已保存');
    await expect(page.locator('[data-kind="flow-values"]')).toContainText('能做成 2 件事');

    // 起点的「接下来 5 次」由 flow-check 在 Rust 里算：小时和 cron 都给 5 条，页面不自己算。
    await page.locator('[data-kind="flow-node"]', { hasText: '攒素材' }).first().click();
    const nextRuns = page.locator('[data-step-panel] [data-kind="next-runs"]');
    await expect(nextRuns.locator('li')).toHaveCount(5, { timeout: 20_000 });
    const freq = page
      .locator('[data-step-panel] select', { has: page.locator('option[value="cron"]') })
      .first();
    await freq.selectOption('cron');
    await page.locator('[data-step-panel] input[placeholder="0 9 * * 1-5"]').fill('0 9 * * 1-5');
    await expect(nextRuns.locator('li')).toHaveCount(5, { timeout: 20_000 });
    const nextRunTexts = await nextRuns.locator('li').allTextContents();
    expect(nextRunTexts.every((text) => /^\d{2}-\d{2} 周[一二三四五六日] \d{2}:\d{2}$/.test(text))).toBe(true);

    // 步骤面板：设置 + 上次运行先空状态。
    await page.locator('[data-kind="flow-node"]', { hasText: '收集' }).first().click();
    const panel = page.locator('[data-step-panel]');
    await expect(panel).toBeVisible();
    await expect(panel).toContainText('做什么');
    await expect(panel).toContainText('输入');
    await expect(panel).toContainText('输出');
    await expect(panel).toContainText('结果分几种');
    // 输出改名：下游的引用跟着改；删被引用的输出先确认。
    await page.locator('[data-kind="flow-node"]', { hasText: '收集' }).first().click();
    const outputName = page.locator('[data-step-panel] [data-step-row="out"] input').first();
    await expect(outputName).toHaveValue('原始条目');
    await outputName.fill('原始条目改');
    await page.locator('[data-kind="flow-node"]', { hasText: '清洗排序' }).first().click();
    await expect(
      page.locator('[data-step-panel] [data-step-row="in"] select').first().locator('option:checked'),
    ).toContainText('收集.原始条目改');

    page.once('dialog', (dialog) => void dialog.dismiss());
    await page.locator('[data-kind="flow-node"]', { hasText: '收集' }).first().click();
    await page.locator('[data-step-panel] button[aria-label="去掉原始条目改"]').click();
    await expect(page.locator('[data-step-panel] [data-step-row="out"] input').first()).toHaveValue('原始条目改');

    await page.locator('[data-step-panel] button', { hasText: '上次运行' }).first().click();
    await expect(panel).toContainText('还没跑过');

    // 画布：小地图开关在；整理后位置仍在本机（localStorage），不写进流程版本。
    const minimap = page.locator('button[title="小地图开关"]');
    await expect(minimap).toBeVisible();
    await expect(minimap).toHaveAttribute('aria-pressed', 'true');
    await minimap.click();
    await expect(minimap).toHaveAttribute('aria-pressed', 'false');
    await minimap.click();
    await expect(minimap).toHaveAttribute('aria-pressed', 'true');
    await page.locator('button', { hasText: '整理' }).first().click();
    await expect(page.locator('[data-kind="flow-node"]').first()).toBeVisible({ timeout: 20_000 });
    await expect
      .poll(async () =>
        page.evaluate(() => Object.keys(localStorage).filter((key) => key.startsWith('aios-v14-flow-pos2:')).length),
      )
      .toBe(1);

    // 新建一张有问题的图：检查挡住保存和「用流程」。
    const brokenId = await createBrokenFlow(request, fixture);
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow:' + brokenId,
    );
    await expect(page.locator('[data-flow-editor]')).toContainText('要补的流程', { timeout: 20_000 });
    await expect(page.locator('[data-kind="flow-issues"]')).toContainText('要补的 2 处', { timeout: 20_000 });
    await expect(page.locator('[data-kind="flow-save"]')).toHaveCount(0);
    await expect(page.locator('[data-kind="flow-use"]')).toBeDisabled();

    await page.locator('[data-kind="flow-fix-all"]').click();
    await expect(page.locator('[data-kind="flow-issues"]')).toContainText('检查都过了', { timeout: 20_000 });
    await expect(page.locator('[data-kind="flow-save"]')).toBeVisible({ timeout: 20_000 });
    await expect(page.locator('[data-kind="flow-use"]')).toBeEnabled();

    await page.locator('[data-kind="flow-save"]').click();
    await expect(page.locator('[data-kind="flow-confirm-dialog"]')).toBeVisible();
    await expect(page.locator('[data-kind="flow-confirm-dialog"]')).toContainText('第 1 版 → 第 2 版');
    await page.locator('[data-kind="flow-confirm-act"]').click();
    await expect(page.locator('[data-kind="flow-version"]')).toHaveText('v2', { timeout: 20_000 });
    await expect(page.locator('[data-kind="flow-confirm-dialog"]')).toHaveCount(0);

    // 归档/恢复
    await page.locator('[data-flow-editor] button[aria-label="更多"]').click();
    await page.locator('[data-kind="flow-archive"]').click();
    await expect(page.locator('[data-kind="flow-confirm-dialog"]')).toContainText('归档这个流程');
    await page.locator('[data-kind="flow-confirm-act"]').click();
    await expect(page.locator('[data-flow-editor]')).toContainText('已归档', { timeout: 20_000 });
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow',
    );
    await expect(page.locator('[data-kind="flow-row"]', { hasText: '要补的流程' })).toContainText('已归档');
  } finally {
    await fixture.close();
  }
});

test('Kind 改图：图上方绿红蓝、接受才存 v2', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t1104: 'kind' });
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow:flow-t1104-demo',
    );
    await expect(page.locator('[data-flow-editor]')).toContainText('内容运营', { timeout: 20_000 });
    await expect(page.locator('[data-flow-editor]')).toContainText('v1');

    await page.locator('[data-kind="page-kind-open"]').click();
    await expect(page.locator('[data-kind="page-kind"]')).toBeVisible({ timeout: 20_000 });
    await page.locator('[data-kind="page-kind-input"]').fill('把收集改名，加一步复核，去掉一路分发');
    await page.locator('[data-kind="page-kind-send"]').click();

    const proposal = page.locator('[data-kind="flow-proposal"]');
    await expect(proposal).toBeVisible({ timeout: 30_000 });
    await expect(proposal).toContainText('+3');
    await expect(proposal).toContainText('−4');
    await expect(proposal).toContainText('~2');
    await expect(proposal).toContainText('接受，存为 v2');
    await expect(page.locator('[data-kind="flow-node"]', { hasText: '复核' })).toBeVisible();
    await expect(page.locator('[data-kind="flow-node"]', { hasText: '收集（改）' })).toBeVisible();

    await page.locator('[data-kind="flow-proposal-accept"]').click();
    await expect(page.locator('[data-kind="flow-proposal"]')).toHaveCount(0, { timeout: 20_000 });
    await expect(page.locator('[data-kind="flow-version"]')).toHaveText('v2', { timeout: 20_000 });
    await expect(page.locator('[data-kind="flow-node"]', { hasText: '收集（改）' })).toBeVisible();

    await page.reload();
    await expect(page.locator('[data-kind="flow-version"]')).toHaveText('v2', { timeout: 20_000 });
    await expect(page.locator('[data-kind="flow-node"]', { hasText: '复核' })).toBeVisible();
  } finally {
    await fixture.close();
  }
});

test('新建流程、换角色、按建议补上：都走同一个写口', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t1104: 'seed' });
  try {
    const role = await apiPost(request, fixture, {
      method: 'team-action',
      action: 'onboard',
      requestId: 'req-t1104-role',
      name: '小禾',
      summary: '核对公开定价',
      responsible: '负责核对',
      how: '先找一手来源',
      selfCheck: '每条有出处',
      notDo: '不编造',
      originalWords: '招一个核对定价的人',
      skills: [],
      writeFiles: false,
      runCommands: false,
      knowledge: [],
      projectId: null,
      color: '',
    });
    expect(role.ok(), await role.text()).toBeTruthy();
    const roleId = ((await role.json()) as { roleId: string }).roleId;

    // 新建流程：先选来源（空白），写名字，进编辑器就是 v1；检查都过了。
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow',
    );
    await page.locator('[data-kind="flow-new"]').click();
    await expect(page.locator('[data-kind="flow-new-dialog"]')).toBeVisible();
    await page.locator('[data-kind="flow-new-source-blank"]').click();
    await page.locator('[data-kind="flow-new-name"]').fill('新的一条线');
    await page.locator('[data-kind="flow-new-create"]').click();
    await expect(page.locator('[data-kind="flow-title"]')).toHaveText('新的一条线', { timeout: 20_000 });
    await expect(page.locator('[data-kind="flow-version"]')).toHaveText('草稿');
    await expect(page.locator('[data-kind="flow-issues"]')).toContainText('检查都过了');

    // 换角色：页面菜单出卡，点了才写；存成新版本，节点上显示新名字。
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow:flow-t1104-demo',
    );
    await expect(page.locator('[data-flow-editor]')).toContainText('内容运营', { timeout: 20_000 });
    await page.locator('[data-flow-editor] button[aria-label="更多"]').click();
    await page.locator('[data-kind="flow-replace-role"]').click();
    await expect(page.getByText('把哪个角色换掉')).toBeVisible();
    await page.locator('select').first().selectOption('news');
    await page.locator('select').nth(1).selectOption(roleId);
    await page.getByRole('button', { name: '换角色并存为新版本' }).click();
    await expect(page.locator('[data-kind="flow-version"]')).toHaveText('v2', { timeout: 20_000 });
    await page.locator('[data-kind="flow-node"]', { hasText: '收集' }).first().click();
    await expect(page.locator('[data-step-panel]')).toContainText('小禾');

    // 角色改名：流程页订 team/changed，步骤面板显示新名字，不缓存旧名。
    const renamed = await apiPost(request, fixture, {
      method: 'team-action',
      action: 'update',
      requestId: 'req-t1104-role-rename',
      roleId,
      expectedVersion: 1,
      name: '小禾二',
      summary: '核对公开定价',
      responsible: '负责核对',
      how: '先找一手来源',
      selfCheck: '每条有出处',
      notDo: '不编造',
      originalWords: '',
      skills: [],
      writeFiles: false,
      runCommands: false,
      knowledge: [],
      projectId: null,
      color: '',
      changeSummary: '改名',
      changeReason: 'e2e 看流程页跟着改名',
      decidedBy: 'user',
    });
    expect(renamed.ok(), await renamed.text()).toBeTruthy();
    await expect(page.locator('[data-step-panel]')).toContainText('小禾二', { timeout: 20_000 });

    // 按建议补上：也是页面卡 + 同一个动作，补完存新版本。
    const broken = await apiPost(request, fixture, {
      method: 'flow-action',
      action: 'create',
      requestId: 'req-t1104-fix-card',
      name: '又要补的流程',
      graph: brokenGraph(),
    });
    expect(broken.ok(), await broken.text()).toBeTruthy();
    const brokenId = ((await broken.json()) as { flowId: string }).flowId;
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow:' + brokenId,
    );
    await expect(page.locator('[data-kind="flow-issues"]')).toContainText('要补的 2 处', { timeout: 20_000 });
    await page.locator('[data-flow-editor] button[aria-label="更多"]').click();
    await page.locator('[data-kind="flow-apply-fixes"]').click();
    await expect(page.locator('[data-kind="flow-confirm-dialog"]')).toContainText('按建议补上');
    await page.locator('[data-kind="flow-confirm-act"]').click();
    await expect(page.locator('[data-kind="flow-version"]')).toHaveText('v2', { timeout: 20_000 });
    await expect(page.locator('[data-kind="flow-issues"]')).toContainText('检查都过了', { timeout: 20_000 });
  } finally {
    await fixture.close();
  }
});

test('过期保存：页面草稿保留，保存被拒绝', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t1104: 'seed' });
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow:flow-t1104-demo',
    );
    await expect(page.locator('[data-flow-editor]')).toContainText('内容运营', { timeout: 20_000 });
    await page.locator('[aria-label="流程名"]').fill('我改的名字');
    await expect(page.locator('[data-kind="flow-title"]')).toHaveText('我改的名字');

    const read = await apiPost(request, fixture, {
      method: 'flow-read',
      flowId: 'flow-t1104-demo',
    });
    expect(read.ok(), await read.text()).toBeTruthy();
    const graph = ((await read.json()) as { flow: { graph: Record<string, unknown> } }).flow.graph;
    const saved = await apiPost(request, fixture, {
      method: 'flow-action',
      action: 'save',
      requestId: 'req-t1104-elsewhere',
      flowId: 'flow-t1104-demo',
      expectedVersion: 1,
      name: '内容运营（别处改的）',
      note: '别处的写入',
      graph,
    });
    expect(saved.ok(), await saved.text()).toBeTruthy();

    await expect(page.getByText('流程在别处更新了；你的改动还在，保存会被拒绝')).toBeVisible({ timeout: 20_000 });
    await expect(page.locator('[data-kind="flow-title"]')).toHaveText('我改的名字');
    await page.locator('[data-kind="flow-save"]').click();
    await expect(page.locator('[data-kind="flow-confirm-dialog"]')).toBeVisible();
    await page.locator('[data-kind="flow-confirm-act"]').click();
    await expect(page.locator('[data-kind="flow-confirm-dialog"]')).toContainText('第 2 版', { timeout: 20_000 });
    await expect(page.locator('[data-kind="flow-confirm-dialog"]')).toContainText('草稿没保存');
    await expect(page.locator('[data-kind="flow-title"]')).toHaveText('我改的名字');
  } finally {
    await fixture.close();
  }
});

test('任务库读失败：流程列表与详情沿 flow-read 报错，不回零实例', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t1104: 'seed' });
  try {
    const tasksDb = new DatabaseSync(path.join(fixture.dataDir, 'tasks.sqlite'));
    tasksDb.exec('PRAGMA busy_timeout = 5000');
    tasksDb.exec('CREATE TABLE IF NOT EXISTS task (id TEXT PRIMARY KEY, value TEXT NOT NULL)');
    tasksDb
      .prepare('INSERT OR REPLACE INTO task (id, value) VALUES (?, ?)')
      .run('broken-task', '{not-json');
    tasksDb.close();

    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow');
    await expect(
      page.getByText('流程打不开（流程库没开、读写失败或写入被拒）', { exact: true }).first(),
    ).toBeVisible({ timeout: 20_000 });
    await expect(page.locator('[data-kind="flow-empty"]')).toHaveCount(0);
    await expect(page.locator('[data-kind="flow-row"]')).toHaveCount(0);

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow:flow-t1104-demo',
    );
    await expect(page.locator('[data-flow-editor]')).toContainText(
      '流程没读回来：流程打不开（流程库没开、读写失败或写入被拒）',
      { timeout: 20_000 },
    );
    await expect(page.locator('[data-kind="flow-title"]')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

//! T110.3 员工档案六页（真内核 + 假模型流）：
//! 名册五列、六页、改档升版与过期草稿、停用启用、聊聊无残留、试岗重做、Kind 改档卡。
import { expect, test } from '@playwright/test';
import type { Page } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';
import type { KernelFixture } from './service-fixture';

/** 每个用例都收 pageerror；页面自己的异常不能靠断言漏过去。 */
const pageErrors = new WeakMap<Page, string[]>();

test.beforeEach(async ({ page }) => {
  pageErrors.set(page, []);
  page.on('pageerror', (error) => pageErrors.get(page)!.push(error.message));
});

test.afterEach(async ({ page }) => {
  expect(pageErrors.get(page) ?? []).toEqual([]);
});

const PROFILE = {
  color: '#7C5CF5',
  summary: '核对公开定价，写对比表',
  responsible: '负责公开定价的收集和核对',
  how: '先找一手页面，再交叉核对',
  selfCheck: '每个价格带来源和抓取日期',
  notDo: '不编造价格',
  skills: ['demo'],
  model: null,
  writeFiles: false,
  runCommands: false,
  knowledge: [] as { materialId: string; mode: string }[],
  originalWords: '招一个帮我核对公开定价、写对比表的人',
};

async function createRole(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  requestId = 'req-t1103-role',
): Promise<string> {
  const response = await apiPost(request, fixture, {
    method: 'team-action',
    action: 'onboard',
    requestId,
    name: '小禾',
    ...PROFILE,
    projectId: null,
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  return ((await response.json()) as { roleId: string }).roleId;
}

async function updateRole(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  roleId: string,
  requestId: string,
  next: { how?: string; writeFiles?: boolean; runCommands?: boolean },
  expectedVersion: number,
): Promise<void> {
  const response = await apiPost(request, fixture, {
    method: 'team-action',
    action: 'update',
    requestId,
    roleId,
    expectedVersion,
    name: '小禾',
    ...PROFILE,
    how: next.how ?? PROFILE.how,
    writeFiles: next.writeFiles ?? PROFILE.writeFiles,
    runCommands: next.runCommands ?? PROFILE.runCommands,
    projectId: null,
    changeSummary: 'e2e 改档',
    changeReason: 'e2e 制造一个更新的版本',
    originalWords: '',
  });
  expect(response.ok(), await response.text()).toBeTruthy();
}

async function saveRule(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
): Promise<void> {
  const response = await apiPost(request, fixture, {
    method: 'rule-save',
    rule: {
      id: 'rule-t1103-delete',
      scope: 'global',
      category: '动作',
      target: '删除文件',
      strictness: 'ask',
      text: '删除文件前先问我',
      source: '用户',
    },
  });
  expect(response.ok(), await response.text()).toBeTruthy();
}

interface WorkItem {
  id: string;
  title: string;
  stage: string;
  version: number;
  latest?: { reportId?: string; summary?: string };
}

async function workTasks(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
): Promise<WorkItem[]> {
  const response = await apiPost(request, fixture, { method: 'work' });
  expect(response.ok()).toBeTruthy();
  return ((await response.json()) as { tasks: WorkItem[] }).tasks;
}

async function acceptTask(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  taskId: string,
): Promise<void> {
  const task = (await workTasks(request, fixture)).find((item) => item.id === taskId);
  expect(task).toBeTruthy();
  expect(task!.latest?.reportId).toBeTruthy();
  const response = await apiPost(request, fixture, {
    method: 'task-accept-many',
    picks: [{ taskId, reportId: task!.latest!.reportId, version: task!.version }],
  });
  expect(response.ok(), await response.text()).toBeTruthy();
}

async function taskHeader(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  taskId: string,
) {
  const response = await apiPost(request, fixture, { method: 'task-read', taskId });
  expect(response.ok()).toBeTruthy();
  return ((await response.json()) as {
    task: {
      title: string;
      requirement: string;
      dod: string;
      role?: { id: string; name: string; version?: number; draft: boolean };
      report?: { state: string; summary?: string };
    };
  }).task;
}

async function sendKind(page: Page, text: string): Promise<void> {
  const input = page.getByPlaceholder('和 Kind 说…');
  await expect(input).toBeVisible({ timeout: 20_000 });
  await input.fill(text);
  await page.getByRole('button', { name: '发送' }).click();
}

async function setThinGate(endpoint: string, hold: boolean): Promise<void> {
  const response = await fetch(endpoint + '/__replay/hold-thin', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ hold }),
  });
  expect(response.ok).toBeTruthy();
  if (!hold) {
    const released = await fetch(endpoint + '/__replay/release-thin', { method: 'POST' });
    expect(released.ok).toBeTruthy();
  }
}

async function openRole(page: Page, fixture: KernelFixture, roleId: string): Promise<void> {
  await page.goto(
    fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#role:' + roleId,
  );
  await expect(page.locator('[data-kind="role-page"]')).toBeVisible({ timeout: 20_000 });
}

async function openTab(page: Page, tab: string): Promise<void> {
  await page.locator('[data-kind="role-tab"][data-tab="' + tab + '"]').click();
}

test('名册五列、六页、派活后在做什么和履历/计数从任务推', async ({ page, request }) => {
  test.setTimeout(150_000);
  const fixture = await startKernelFixture({ t1103: 'profile', skillStore: true });
  try {
    await saveRule(request, fixture);
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team',
    );
    await expect(page.locator('[data-kind="team-empty"]')).toBeVisible({ timeout: 20_000 });
    await expect(page.locator('[data-kind="team-empty"]')).toContainText('还没有人。');
    await expect(page.locator('[data-kind="team-empty"]')).toContainText(
      '说一句要什么样的人，Kind 起草档案；你看过点「入职」，它才进名册。',
    );

    const roleId = await createRole(request, fixture);
    const row = page.locator('[data-kind="team-row"]');
    await expect(row).toHaveCount(1, { timeout: 20_000 });
    await expect(row).toContainText('小禾');
    await expect(row).toContainText('核对公开定价，写对比表');
    await expect(row.locator('[data-kind="team-work"]')).toContainText('空着');
    await expect(row.locator('[data-kind="team-skill"]')).toContainText('demo');
    await expect(row.locator('[data-kind="team-recent"]')).toContainText('还没交过东西');
    await expect(page.locator('[data-kind="team-count"]')).toContainText('1 个人，0 个在做事');

    await row.click();
    await expect(page.locator('[data-kind="role-page"]')).toBeVisible();
    await expect(page.locator('[data-kind="role-name"]')).toHaveText('小禾');
    await expect(page.locator('[data-kind="role-version"]')).toHaveText('第 1 版');
    await expect(page.locator('[data-kind="role-summary"]')).toHaveText('核对公开定价，写对比表');
    await expect(page.locator('[data-kind="role-joined"]')).toContainText('入职');
    await expect(page.locator('[data-kind="role-tag"]')).toHaveText('常驻');

    for (const tab of ['概况', '工作方式', '装备', '知识', '成长与版本', '履历']) {
      await expect(page.locator('[data-kind="role-tab"][data-tab="' + tab + '"]')).toBeVisible();
    }
    await openTab(page, '概况');
    await expect(page.locator('[data-kind="role-overview"]')).toContainText('做完的事');
    await expect(page.locator('[data-kind="role-overview"]')).toContainText('交出去的');
    await expect(page.locator('[data-kind="role-overview"]')).toContainText('被打回过');
    await expect(page.locator('[data-kind="role-overview"]')).toContainText(
      '空着。点右上「派活给它」，或者在流程里选它做某一步。',
    );

    await openTab(page, '工作方式');
    await expect(page.locator('[data-kind="role-way"]')).toContainText('负责什么');
    await expect(page.locator('[data-kind="role-way"]')).toContainText('怎么做');
    await expect(page.locator('[data-kind="role-way"]')).toContainText('交付前自查');
    await expect(page.locator('[data-kind="role-way"]')).toContainText('不做什么');
    await expect(page.locator('[data-kind="role-way"]')).toContainText('没有。知识里选了「带」的资料会出现在这里。');
    await expect(page.locator('[data-kind="role-developer"] pre')).toHaveCount(0);
    await page.locator('[data-kind="role-developer"] button').click();
    await expect(page.locator('[data-kind="role-developer"] pre')).toContainText('你是小禾');
    await expect(page.locator('[data-kind="role-developer"] pre')).toContainText('## 负责');

    await openTab(page, '装备');
    await expect(page.locator('[data-kind="role-skills"]')).toContainText('demo');
    await expect(page.locator('[data-kind="role-skills"]')).toContainText('你装的');
    await expect(page.locator('[data-kind="role-model"]')).toContainText('跟着 Kind');
    await expect(page.locator('[data-kind="role-perm-write"]')).toBeVisible();
    await expect(page.locator('[data-kind="role-perm-bash"]')).toBeVisible();
    await expect(page.locator('[data-kind="role-rules"]')).toContainText('它要遵守的规则');
    await expect(page.locator('[data-kind="role-rules"]')).toContainText('删除文件前先问我');

    await openTab(page, '知识');
    await expect(page.locator('[data-kind="role-materials-empty"]')).toContainText(
      '没有。在资料页把文件「放到」它身上。',
    );
    await expect(page.locator('[data-kind="role-experience-empty"]')).toContainText('还没有。');

    await openTab(page, '成长与版本');
    await expect(page.locator('[data-kind="role-versions"]')).toContainText('第 1 版');
    await expect(page.locator('[data-kind="role-versions"]')).toContainText('入职');
    await expect(page.locator('[data-kind="role-versions"]')).toContainText(PROFILE.originalWords);
    await expect(page.locator('[data-kind="role-versions"]')).toContainText('现在用的');

    await openTab(page, '履历');
    await expect(page.locator('[data-kind="role-history-empty"]')).toContainText('还没做过事。');

    // 派一件：先按住 ThinAgent，让任务停在做；放开后履历和计数不用刷新就会出现。
    await setThinGate(fixture.fakeEndpoint, true);
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    await sendKind(page, '派一件给它：角色 id ' + roleId + '，核对竞品定价。');
    // 派出时还没开跑，卡片只写名字；开跑后任务读口写接手用的那一版。
    await expect(page.locator('[data-kind="task-assignee"]').last()).toContainText(
      '谁做：小禾',
      { timeout: 20_000 },
    );
    await expect(page.getByText('派好了。').first()).toBeVisible({ timeout: 20_000 });
    await expect.poll(async () => (await workTasks(request, fixture)).length, {
      timeout: 20_000,
    }).toBe(1);

    await openRole(page, fixture, roleId);
    await expect(page.locator('[data-kind="role-active"]')).toContainText('核对竞品定价', {
      timeout: 20_000,
    });
    await expect(page.locator('[data-kind="role-active"]')).toContainText('在做');

    await setThinGate(fixture.fakeEndpoint, false);
    await expect.poll(async () => {
      const tasks = await workTasks(request, fixture);
      return tasks[0]?.latest?.state ?? 'missing';
    }, { timeout: 30_000 }).toBe('ready');
    await acceptTask(request, fixture, (await workTasks(request, fixture))[0].id);
    await expect(
      page.locator('[data-kind="role-stat"][data-stat="做完的事"]'),
    ).toContainText('1', { timeout: 30_000 });
    await expect(
      page.locator('[data-kind="role-stat"][data-stat="交出去的"]'),
    ).toContainText('1');
    await openTab(page, '履历');
    const work = page.locator('[data-kind="role-work"]');
    await expect(work).toHaveCount(1, { timeout: 30_000 });
    await expect(work).toContainText('核对竞品定价');
    await expect(work).toContainText('通过');
    await expect(work).toContainText('判重用的是原始链接');
    await openTab(page, '概况');
    await expect(page.locator('[data-kind="role-recent"]')).toContainText('判重用的是原始链接');

    const tasks = await workTasks(request, fixture);
    expect(tasks).toHaveLength(1);
    const header = await taskHeader(request, fixture, tasks[0].id);
    expect(header.role?.id).toBe(roleId);
    expect(header.role?.version).toBe(1);
    expect(header.requirement).toBe('把三家竞品的公开定价核对完');
    expect(header.dod).toBe('三家的价格和来源都在');
  } finally {
    await fixture.close();
  }
});

test('页面改档升版：保存卡必填为什么，过期拒绝后草稿还在', async ({ page, request }) => {
  test.setTimeout(150_000);
  const fixture = await startKernelFixture({ t1103: 'profile', skillStore: true });
  try {
    const roleId = await createRole(request, fixture);
    await openRole(page, fixture, roleId);
    await openTab(page, '装备');

    // 打开跑命令：出保存卡，点了才写。
    await page.locator('[data-kind="role-perm-bash"]').click();
    const card = page.locator('[data-kind="role-save-card"]');
    await expect(card).toBeVisible();
    await expect(card).toContainText('跑命令');
    await expect(card).toContainText('不能 → 能');
    await expect(card).toContainText('第 1 版 → 第 2 版');
    await card.locator('[data-kind="role-save-why"]').fill('你说要它能跑脚本');
    await card.locator('[data-kind="role-save-confirm"]').click();
    await expect(page.locator('[data-kind="role-version"]')).toHaveText('第 2 版', {
      timeout: 20_000,
    });
    await openTab(page, '成长与版本');
    await expect(page.locator('[data-kind="role-versions"]')).toContainText('第 2 版');
    await expect(page.locator('[data-kind="role-versions"]')).toContainText('你改的');
    await expect(page.locator('[data-kind="role-versions"]')).toContainText('打开跑命令');
    await expect(page.locator('[data-kind="role-versions"]')).toContainText('你说要它能跑脚本');

    // 页面停在旧版时被后端抢先改了一版：保存被拒绝，卡和草稿都在。
    await openTab(page, '装备');
    await page.locator('[data-kind="role-perm-write"]').click();
    await expect(card).toBeVisible();
    await updateRole(request, fixture, roleId, 'req-t1103-bump', { writeFiles: true }, 2);
    await expect(page.locator('[data-kind="role-version"]')).toHaveText('第 3 版', {
      timeout: 20_000,
    });
    await card.locator('[data-kind="role-save-why"]').fill('你说要它能写文件');
    await card.locator('[data-kind="role-save-confirm"]').click();
    await expect(card.locator('[data-kind="role-save-error"]')).toContainText('第 3 版', {
      timeout: 20_000,
    });
    await expect(card.locator('[data-kind="role-save-error"]')).toContainText('第 2 版');
    await expect(card.locator('[data-kind="role-save-error"]')).toContainText('草稿没保存');
    await expect(card).toBeVisible();

    // 重读最新版本、保留这份改动：基于第 3 版保存成第 4 版。
    await card.locator('[data-kind="role-save-reload"]').click();
    await card.locator('[data-kind="role-save-why"]').fill('你说要它能写文件');
    await card.locator('[data-kind="role-save-confirm"]').click();
    await expect(page.locator('[data-kind="role-version"]')).toHaveText('第 4 版', {
      timeout: 20_000,
    });
    const read = await apiPost(request, fixture, {
      method: 'team-read',
      roleId,
    });
    const view = (await read.json()) as {
      role: { currentVersion: number; versions: { change: { summary: string; reason: string } }[] };
    };
    expect(view.role.currentVersion).toBe(4);
    expect(view.role.versions[3].change.summary).toContain('打开写文件');
    expect(view.role.versions[3].change.reason).toBe('你说要它能写文件');
  } finally {
    await fixture.close();
  }
});


test('装备浮层加技能：和改档同一个保存卡，升一版', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t1103: 'profile', skillStore: true });
  try {
    const roleId = await createRole(request, fixture);
    await openRole(page, fixture, roleId);
    await openTab(page, '装备');
    await page.locator('[data-kind="role-add-skill"]').click();
    const picker = page.locator('[data-kind="role-skill-picker"]');
    await expect(picker).toBeVisible({ timeout: 20_000 });
    await expect(picker).toContainText('demo-two', { timeout: 20_000 });
    await picker.locator('[data-kind="role-skill-option"]').filter({ hasText: 'demo-two' }).click();
    await picker.locator('[data-kind="role-skill-add"]').click();

    const card = page.locator('[data-kind="role-save-card"]');
    await expect(card).toBeVisible();
    await expect(card).toContainText('第 1 版 → 第 2 版');
    await expect(card).toContainText('demo-two');
    await card.locator('[data-kind="role-save-why"]').fill('你说这个活要用它');
    await card.locator('[data-kind="role-save-confirm"]').click();
    await expect(page.locator('[data-kind="role-version"]')).toHaveText('第 2 版', {
      timeout: 20_000,
    });
    await expect(page.locator('[data-kind="role-skills"]')).toContainText('demo-two');
    await expect(page.locator('[data-kind="role-skills"]')).toContainText('你装的');

    const read = await apiPost(request, fixture, { method: 'team-read', roleId });
    const view = (await read.json()) as {
      role: { currentVersion: number; versions: { skills: string[] }[] };
    };
    expect(view.role.currentVersion).toBe(2);
    expect(view.role.versions[1].skills).toContain('demo-two');
    expect(view.role.versions[1].skills).toContain('demo');
  } finally {
    await fixture.close();
  }
});

test('停用进停用了组、新派活被挡；重新启用回常驻', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t1103: 'profile', skillStore: true });
  try {
    const roleId = await createRole(request, fixture);
    await openRole(page, fixture, roleId);
    await page.locator('[data-kind="role-status"]').click();
    const card = page.locator('[data-kind="role-save-card"]');
    await expect(card).toContainText('停用「小禾」');
    await expect(card).toContainText('在岗 → 停用');
    await card.locator('[data-kind="role-save-confirm"]').click();
    await expect(page.locator('[data-kind="role-status"]')).toContainText('重新启用', {
      timeout: 20_000,
    });

    // 停用了：派活对话框先提示，提交按钮禁用。
    await page.locator('[data-kind="role-assign"]').click();
    await expect(page.locator('[data-kind="role-assign-dialog"]')).toContainText(
      '它停用了：派之前先重新启用。',
    );
    await expect(page.locator('[data-kind="role-assign-submit"]')).toBeDisabled();
    await page
      .locator('[data-kind="role-assign-dialog"]')
      .getByRole('button', { name: '取消' })
      .click();

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team',
    );
    const row = page.locator('[data-kind="team-row"]');
    await expect(page.locator('[data-kind="team-group"][data-group="停用了"]')).toContainText('小禾');
    await expect(row.locator('[data-kind="team-work"]')).toContainText('停用了');
    await expect(page.locator('[data-kind="team-count"]')).toContainText('0 个在做事');

    // 重新启用：回到常驻组。
    await row.click();
    await expect(page.locator('[data-kind="role-status"]')).toContainText('重新启用');
    await page.locator('[data-kind="role-status"]').click();
    await expect(page.locator('[data-kind="role-save-card"]')).toContainText('重新启用「小禾」');
    await page.locator('[data-kind="role-save-confirm"]').click();
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team',
    );
    await expect(page.locator('[data-kind="team-group"][data-group="常驻"]')).toContainText('小禾', {
      timeout: 20_000,
    });
    await expect(page.locator('[data-kind="team-row"]').locator('[data-kind="team-work"]')).toContainText('空着');
  } finally {
    await fixture.close();
  }
});

test('聊聊关掉就结束、不建任务；试岗重做最近一件进履历', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t1103: 'profile', skillStore: true });
  try {
    const roleId = await createRole(request, fixture);
    await setThinGate(fixture.fakeEndpoint, true);
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    await sendKind(page, '派一件给它：角色 id ' + roleId + '，核对竞品定价。');
    await expect(page.locator('[data-kind="task-assignee"]').last()).toContainText(
      '谁做：小禾',
      { timeout: 20_000 },
    );
    await expect(page.getByText('派好了。').first()).toBeVisible({ timeout: 20_000 });
    await setThinGate(fixture.fakeEndpoint, false);
    await expect.poll(async () => {
      const tasks = await workTasks(request, fixture);
      return tasks[0]?.latest?.summary ?? 'missing';
    }, { timeout: 30_000 }).toContain('判重用的是原始链接');

    await openRole(page, fixture, roleId);
    await openTab(page, '概况');
    await expect(page.locator('[data-kind="role-active"]')).toContainText('判重用的是原始链接');

    const before = (await workTasks(request, fixture)).length;
    await page.locator('[data-kind="role-talk"]').click();
    await expect(page.locator('[data-kind="role-talk-dialog"]')).toBeVisible();
    await page.getByRole('button', { name: '「核对竞品定价」你是怎么做的？' }).click();
    await page.locator('[data-kind="role-talk-send"]').click();
    await expect(page.locator('[data-kind="role-talk-dialog"]')).toContainText(
      '上一件「核对竞品定价」我是这么做的：先找一手页面，再交叉核对',
    );
    await page.keyboard.press('Escape');
    await expect(page.locator('[data-kind="role-talk-dialog"]')).toHaveCount(0);
    expect((await workTasks(request, fixture)).length, '聊聊不建任务').toBe(before);

    // 试岗：选最近一件，按原要求和 DoD 再派一次。
    await page.locator('[data-kind="role-try-again"]').click();
    const dialog = page.locator('[data-kind="role-try-again-dialog"]');
    await expect(dialog).toBeVisible();
    await expect(dialog).toContainText('核对竞品定价');
    await dialog.locator('[data-kind="role-try-again-submit"]').click();

    // 送出去的那句话带着原要求和 DoD，Kind 才有得比、有得照。
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    await expect(page.getByText('原要求：把三家竞品的公开定价核对完').first()).toBeVisible({
      timeout: 20_000,
    });
    await expect(page.getByText('DoD：三家的价格和来源都在').first()).toBeVisible();

    await expect.poll(async () => {
      const tasks = await workTasks(request, fixture);
      return tasks.find((task) => task.title === '重做：核对竞品定价')?.latest?.summary ?? 'missing';
    }, { timeout: 30_000 }).toContain('判重用的是原始链接');

    const tasks = await workTasks(request, fixture);
    const redo = tasks.find((task) => task.title === '重做：核对竞品定价');
    expect(redo).toBeTruthy();
    const header = await taskHeader(request, fixture, redo!.id);
    expect(header.role?.id).toBe(roleId);
    expect(header.requirement).toBe('把三家竞品的公开定价核对完');
    expect(header.dod).toBe('三家的价格和来源都在');

    await openRole(page, fixture, roleId);
    await openTab(page, '履历');
    await expect(page.locator('[data-kind="role-work"]')).toHaveCount(2, { timeout: 30_000 });
    await expect(page.locator('[data-kind="role-history"]')).toContainText('重做：核对竞品定价');
  } finally {
    await fixture.close();
  }
});

test('Kind 出改档卡和页面保存是同一个动作', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t1103: 'revise' });
  try {
    const roleId = await createRole(request, fixture);
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    await sendKind(page, '把小禾的做法改成先看二手来源再回头核一手；角色 id ' + roleId + '。');
    const card = page.locator('[data-kind="confirm-card"]').last();
    await expect(card).toContainText('保存小禾的第 2 版', { timeout: 20_000 });
    await expect(card).toContainText('改了「怎么做」');
    await card.locator('[data-action="card-confirm"]').click();
    await expect(page.locator('[data-kind="confirm-receipt"]').last()).toContainText(
      '改到第 2 版',
      { timeout: 20_000 },
    );

    await openRole(page, fixture, roleId);
    await expect(page.locator('[data-kind="role-version"]')).toHaveText('第 2 版');
    await openTab(page, '工作方式');
    await expect(page.locator('[data-kind="role-way"]')).toContainText('先看二手来源再回头核一手');
    await openTab(page, '成长与版本');
    await expect(page.locator('[data-kind="role-versions"]')).toContainText('Kind 起草，你点头');
    await expect(page.locator('[data-kind="role-versions"]')).toContainText('改了「怎么做」');
    await expect(page.locator('[data-kind="role-versions"]')).toContainText(
      '你说要先看别人怎么讲，再回头核一手',
    );
  } finally {
    await fixture.close();
  }
});

test('只看项目没有专属的人：照原型两句，不出空卡片', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  try {
    const created = await apiPost(request, fixture, {
      method: 'project_create',
      name: '市场研究',
      goal: '看竞品',
    });
    const project = (await created.json()) as { project: { id: string } };
    await createRole(request, fixture, 'req-t1103-resident');

    await page.goto(
      fixture.baseUrl +
        '/?token=' +
        encodeURIComponent(fixture.token) +
        '#team?p=' +
        encodeURIComponent(project.project.id),
    );
    await expect(page.locator('[data-kind="team-filter-empty"]')).toHaveText(
      '这个项目没有专属的人。常驻的人都能来这个项目做事。',
    );
    await expect(page.locator('[data-kind="team-filter-residents"]')).toHaveText(
      '另有 1 个常驻的人，哪个项目都能派。',
    );
    await expect(page.locator('[data-kind="team-row"]')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

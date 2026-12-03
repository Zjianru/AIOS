//! T110.2 派活与按角色装配（真内核 + 假模型流）：
//! 派角色打「谁做」、开跑时解析当前版（暂停中改档，开跑用新版）、停用后任务没开跑、先试岗草稿不占第 1 版。
import { expect, test } from '@playwright/test';
import type { Page } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';
import type { KernelFixture } from './service-fixture';

const PROFILE = {
  color: '',
  summary: '查竞品定价，写对比表',
  responsible: '公开定价的收集和核对',
  how: '先找一手页面，再交叉核对',
  selfCheck: '每个价格带来源',
  notDo: '不编造价格',
  skills: [] as string[],
  model: null,
  writeFiles: false,
  runCommands: false,
  knowledge: [] as { materialId: string; mode: string }[],
  originalWords: '招一个帮我查竞品定价、写对比表的人',
};

async function createRole(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  requestId: string,
): Promise<string> {
  const response = await apiPost(request, fixture, {
    method: 'team-action',
    action: 'onboard',
    requestId,
    name: '小禾',
    ...PROFILE,
    projectId: null,
  });
  expect(response.ok()).toBeTruthy();
  return ((await response.json()) as { roleId: string }).roleId;
}

async function updateRole(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  roleId: string,
): Promise<void> {
  const response = await apiPost(request, fixture, {
    method: 'team-action',
    action: 'update',
    requestId: 'req-t1102-update',
    roleId,
    expectedVersion: 1,
    name: '小禾',
    summary: PROFILE.summary,
    responsible: PROFILE.responsible,
    how: '先看二手来源再回头核一手',
    selfCheck: PROFILE.selfCheck,
    notDo: PROFILE.notDo,
    skills: [],
    model: null,
    writeFiles: false,
    runCommands: false,
    knowledge: [],
    projectId: null,
    changeSummary: '换了做法',
    changeReason: 'e2e：改档不换版',
    originalWords: '',
  });
  expect(response.ok()).toBeTruthy();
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
  expect(response.ok()).toBeTruthy();
}

interface WorkTask {
  id: string;
  title: string;
  stage: string;
  latest?: { summary?: string };
}

async function workTasks(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
): Promise<WorkTask[]> {
  const response = await apiPost(request, fixture, { method: 'work' });
  expect(response.ok()).toBeTruthy();
  return ((await response.json()) as { tasks: WorkTask[] }).tasks;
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

test('派角色：任务只记角色 id，开跑时解析当前版；暂停中改档，开跑就用新版', async ({
  page,
  request,
}) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t1102Dispatch: true });
  try {
    const roleId = await createRole(request, fixture, 'req-t1102-role-1');
    await setPaused(request, fixture, true);
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    await sendKind(page, '请派角色任务给第一件（角色 ' + roleId + '）');
    const first = page.locator('[data-kind="task-assignee"]').last();
    // 还没开跑：卡片只写名字；用哪一版等接手时解析。
    await expect(first).toContainText('谁做：小禾', { timeout: 20_000 });
    await expect(first).not.toContainText('第 1 版');
    await expect(page.getByText('派好了。').first()).toBeVisible({ timeout: 20_000 });

    // 暂停中改档：任务行不冻版本，放开后第一次接手解析到第 2 版。
    await updateRole(request, fixture, roleId);
    await setPaused(request, fixture, false);
    await expect(page.getByText('结果到了。').first()).toBeVisible({ timeout: 30_000 });

    const firstTask = (await workTasks(request, fixture)).find(
      (task) => task.title === '角色装配第一件',
    );
    expect(firstTask).toBeTruthy();
    const header1 = await taskHeader(request, fixture, firstTask!.id);
    expect(header1.role?.id).toBe(roleId);
    expect(header1.role?.version).toBe(2);

    await setPaused(request, fixture, true);
    await sendKind(page, '请派角色任务给第二件（角色 ' + roleId + '）');
    await expect(page.locator('[data-kind="task-assignee"]').last()).toContainText(
      '谁做：小禾',
      { timeout: 20_000 },
    );
    const secondTask = (await workTasks(request, fixture)).find(
      (task) => task.title === '角色装配第二件',
    );
    expect(secondTask).toBeTruthy();
    await setPaused(request, fixture, false);
    await expect
      .poll(
        async () => {
          const header = await taskHeader(request, fixture, secondTask!.id);
          return header.role?.version ?? 'missing';
        },
        { timeout: 30_000 },
      )
      .toBe(2);
  } finally {
    await fixture.close();
  }
});

test('停用角色：已派的任务没开跑写原因，不换人', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t1102Dispatch: true });
  try {
    const roleId = await createRole(request, fixture, 'req-t1102-role-disabled');
    await setPaused(request, fixture, true);
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    await sendKind(page, '请派角色任务给第一件（角色 ' + roleId + '）');
    await expect(page.locator('[data-kind="task-assignee"]').last()).toContainText(
      '谁做：小禾',
      { timeout: 20_000 },
    );
    const response = await apiPost(request, fixture, {
      method: 'team-action',
      action: 'set-status',
      requestId: 'req-t1102-disable',
      roleId,
      status: 'disabled',
    });
    expect(response.ok(), await response.text()).toBeTruthy();
    await setPaused(request, fixture, false);

    const task = (await workTasks(request, fixture)).find(
      (item) => item.title === '角色装配第一件',
    );
    expect(task).toBeTruthy();
    await expect
      .poll(async () => {
        const current = (await workTasks(request, fixture)).find(
          (item) => item.id === task!.id,
        );
        return current ? current.stage + '|' + (current.latest?.summary ?? '') : 'missing';
      }, { timeout: 30_000 })
      .toContain('停用了');
    const current = (await workTasks(request, fixture)).find(
      (item) => item.id === task!.id,
    );
    expect(current?.stage).toBe('needs_conditions');
    const header = await taskHeader(request, fixture, task!.id);
    expect(header.role?.name).toBe('小禾');
    // 没开成会话的 Attempt 没有用版；任务行也不写版本。
    expect(header.role?.version).toBeUndefined();

    // 页头写「没开跑」，原因行另写「待安排」和缺口，不把停用说成普通卡住。
    await page.goto(
      fixture.baseUrl +
        '/?token=' +
        encodeURIComponent(fixture.token) +
        '#taskchat:' +
        task!.id,
    );
    await expect(page.locator('[data-kind="task-state"]')).toHaveText('没开跑', {
      timeout: 20_000,
    });
    await expect(page.locator('[data-kind="task-arrangement"]')).toContainText('停用了');
  } finally {
    await fixture.close();
  }
});

test('先试岗：草稿不进名册，跑完出入职/不要了，入职才写第 1 版', async ({
  page,
  request,
}) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t1102Trial: true });
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team',
    );
    await expect(page.locator('[data-kind="team-empty"]')).toBeVisible();
    await page.locator('[data-kind="new-role"]').click();
    await page
      .locator('[data-kind="new-role-sentence"]')
      .fill('招一个帮我查竞品定价、写对比表的人');
    await page.locator('[data-kind="new-role-draft-submit"]').click();
    await expect(page.locator('[data-kind="new-role-draft"]')).toBeVisible({
      timeout: 20_000,
    });

    // 照原型：对话框里没有「先做的一件小事」输入框；点了先试岗就关窗，只提示一句。
    await expect(page.locator('[data-kind="new-role-trial"]')).toHaveCount(0);
    await expect(page.locator('[data-kind="new-role-trial-sentence"]')).toHaveCount(0);
    await setThinGate(fixture.fakeEndpoint, true);
    await page.locator('[data-kind="new-role-probation"]').click();
    await expect(page.getByText('试岗派出去了：做完 Kind 叫你看，再定入不入职')).toBeVisible({
      timeout: 20_000,
    });
    await expect(page.locator('[data-kind="new-role-dialog"]')).toHaveCount(0);

    // 草稿不进名册；Kind 收到草稿职责和用户原话，自己挑了一件小事派出去。
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team',
    );
    await expect(page.locator('[data-kind="team-empty"]')).toBeVisible();
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    await expect(
      page.getByText('用户原话：「招一个帮我查竞品定价、写对比表的人」').first(),
    ).toBeVisible({ timeout: 20_000 });
    await expect(
      page.getByText('负责什么：公开定价的收集和核对').first(),
    ).toBeVisible();
    // 任务卡写的是试岗草稿。
    await expect(page.locator('[data-kind="task-assignee"]').last()).toContainText(
      '谁做：小禾（试岗草稿）',
      { timeout: 30_000 },
    );
    await expect(page.getByText('派出去了。').first()).toBeVisible({
      timeout: 20_000,
    });

    await setThinGate(fixture.fakeEndpoint, false);
    const card = page.locator('[data-kind="confirm-card"]').last();
    await expect(card).toContainText('入职', { timeout: 30_000 });
    await expect(card).toContainText('不要了');
    await card.locator('[data-action="card-option"][data-option-id="onboard"]').click();
    await card.locator('[data-action="card-confirm"]').click();
    await expect(page.locator('[data-kind="confirm-receipt"]').last()).toContainText(
      '入职了，第 1 版',
      { timeout: 20_000 },
    );

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team',
    );
    const row = page.locator('[data-kind="team-row"]');
    await expect(row).toHaveCount(1, { timeout: 20_000 });
    await expect(row).toContainText('小禾');

    const task = (await workTasks(request, fixture)).find(
      (item) => item.title === '先试一件小事',
    );
    expect(task).toBeTruthy();
    const header = await taskHeader(request, fixture, task!.id);
    expect(header.role?.draft).toBe(true);
    expect(header.role?.version).toBeUndefined();
  } finally {
    await fixture.close();
  }
});

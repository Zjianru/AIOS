//! T110.3 reply-t 真 MiniMax：改档后同一件任务重开，新 Attempt 用新版（D26、04 篇 8.2）。
//!
//! 真模型只跑「Kind 认角色派活」和「同一任务再说一句」；改档由域命令写，
//! 不依赖模型起草。没有 MINIMAX_API_KEY 时跳过（不 mock）。
import { writeFile } from 'node:fs/promises';
import path from 'node:path';

import { expect, test } from '@playwright/test';
import { apiPost, startD78KernelFixture } from './service-fixture';

test.skip(!process.env.MINIMAX_API_KEY, '需要 MINIMAX_API_KEY（D78）');
test.setTimeout(360_000);

interface TaskReadBody {
  task: {
    id: string;
    title: string;
    attempts: number;
    report?: { state: string; summary?: string };
    role?: { id: string; name: string; version?: number; draft: boolean };
  };
}

async function readTask(
  request: Parameters<typeof apiPost>[0],
  fixture: Awaited<ReturnType<typeof startD78KernelFixture>>,
  taskId: string,
): Promise<TaskReadBody['task']> {
  const read = await apiPost(request, fixture, { method: 'task-read', taskId });
  expect(read.ok(), await read.text()).toBeTruthy();
  return ((await read.json()) as TaskReadBody).task;
}

test('真 MiniMax：改档后同一件任务重开，新 Attempt 用新版', async ({ page, request }, testInfo) => {
  const fixture = await startD78KernelFixture();
  try {
    const hello = path.join(fixture.dataDir, 'hello.txt');
    await writeFile(hello, 'T110.3 f2 real-key: 新版小禾看到了这行字。' + String.fromCharCode(10));

    // 角色与第一次派活：角色先用域命令入职（本测试不测真模型起草）。
    const created = await apiPost(request, fixture, {
      method: 'team-action',
      action: 'onboard',
      requestId: 'req-t1103-f2-role',
      name: '小禾',
      summary: '核对本地资料',
      responsible: '读本地文件并说出内容',
      how: '先读文件再回答，回答里带原文',
      selfCheck: '回答里有原文',
      notDo: '不编造',
      skills: [],
      model: null,
      writeFiles: false,
      runCommands: false,
      knowledge: [],
      projectId: null,
      originalWords: '招一个帮我读本地资料的人',
    });
    expect(created.ok(), await created.text()).toBeTruthy();
    const role = (await created.json()) as { roleId: string; version: number };

    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    const input = page.getByPlaceholder('和 Kind 说…');
    await expect(input).toBeVisible({ timeout: 90_000 });
    await input.fill(
      '让小禾（角色 id ' +
        role.roleId +
        '）读一下 ' +
        hello +
        '，告诉我里面写了什么。',
    );
    await page.getByRole('button', { name: '发送' }).click();
    const assignee = page.locator('[data-kind="task-assignee"]').last();
    await expect(assignee).toContainText('谁做：小禾', { timeout: 180_000 });
    await assignee.scrollIntoViewIfNeeded();
    await assignee.screenshot({ path: testInfo.outputPath('00-kind-dispatch.png') });

    const response = await apiPost(request, fixture, { method: 'work' });
    expect(response.ok()).toBeTruthy();
    const work = (await response.json()) as { tasks: Array<{ id: string; title: string }> };
    expect(work.tasks.length).toBeGreaterThan(0);
    const task = work.tasks[0];

    // 第一版跑完。
    await expect
      .poll(
        async () => {
          const header = await readTask(request, fixture, task.id);
          return header.report?.state ?? 'running';
        },
        { timeout: 240_000 },
      )
      .not.toBe('running');
    const first = await readTask(request, fixture, task.id);
    expect(first.role?.id).toBe(role.roleId);
    expect(first.role?.version).toBe(1);
    expect(first.report?.summary ?? '').toContain('新版小禾看到了这行字');
    await writeFile(
      testInfo.outputPath('01-task-read-v1.json'),
      JSON.stringify(first, null, 2),
    );

    // 改档到第 2 版：同一任务行只记角色 id，不冻版本。
    const revised = await apiPost(request, fixture, {
      method: 'team-action',
      action: 'update',
      requestId: 'req-t1103-f2-revise',
      roleId: role.roleId,
      expectedVersion: 1,
      name: '小禾',
      summary: '核对本地资料',
      responsible: '读本地文件并说出内容',
      how: '先读文件，再把原文逐字复述，最后说一句来源；这是第 2 版的新做法',
      selfCheck: '回答里有原文和来源',
      notDo: '不编造',
      skills: [],
      model: null,
      writeFiles: false,
      runCommands: false,
      knowledge: [],
      projectId: null,
      changeSummary: '换了做法：先复述原文再说来源',
      changeReason: '用户要求下一次接手按新版做',
      originalWords: '',
    });
    expect(revised.ok(), await revised.text()).toBeTruthy();

    // 同一件任务再说一句：新 Attempt 开跑，解析到第 2 版并记在这次 Attempt 上。
    const said = await apiPost(request, fixture, {
      method: 'task-say',
      taskId: task.id,
      text: '再用你现在的工作方式读一次 ' + hello + '，说出里面写了什么；做完用 task_report 报 ready。',
    });
    expect(said.ok(), await said.text()).toBeTruthy();
    await expect
      .poll(
        async () => {
          const header = await readTask(request, fixture, task.id);
          return header.attempts + ':' + (header.role?.version ?? 'none');
        },
        { timeout: 240_000 },
      )
      .toContain('2:2');
    // 第二次接手也要真的跑出结果（ready / waiting / blocked 都算跑过，不按模型用词判）。
    await expect
      .poll(
        async () => {
          const header = await readTask(request, fixture, task.id);
          return header.attempts >= 2 && header.report ? header.report.state : 'none';
        },
        { timeout: 180_000 },
      )
      .not.toBe('none');
    const second = await readTask(request, fixture, task.id);
    expect(second.attempts).toBe(2);
    expect(second.role?.id).toBe(role.roleId);
    expect(second.role?.version).toBe(2);
    expect(second.report?.state).toBeTruthy();
    await writeFile(
      testInfo.outputPath('02-task-read-v2.json'),
      JSON.stringify(second, null, 2),
    );

    // 任务页读同一份事实：谁做写最近一次接手用的那一版。
    await page.goto(
      fixture.baseUrl +
        '/?token=' +
        encodeURIComponent(fixture.token) +
        '#taskchat:' +
        task.id,
    );
    await page.locator('[data-kind="task-brief-toggle"]').click();
    await expect(page.locator('[data-kind="task-role"]')).toContainText('小禾 第 2 版', {
      timeout: 60_000,
    });
    await page.screenshot({ path: testInfo.outputPath('03-task-v2.png'), fullPage: true });
  } finally {
    await fixture.close();
  }
});

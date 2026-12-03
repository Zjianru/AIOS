//! 真模型 MiniMax 的派活一条：Kind 认人（角色 id）→ task_accept 带 role →
//! 任务按这一版装配并由执行者跑完。没有 MINIMAX_API_KEY 时跳过（不 mock）。
import { writeFile } from 'node:fs/promises';
import path from 'node:path';

import { expect, test } from '@playwright/test';
import { apiPost, startD78KernelFixture } from './service-fixture';

test.skip(!process.env.MINIMAX_API_KEY, '需要 MINIMAX_API_KEY（D78）');
test.setTimeout(300_000);

interface TeamReadBody {
  people: Array<{ id: string; name: string; currentVersion: number }>;
}

interface TaskReadBody {
  task: {
    id: string;
    title: string;
    report?: { state: string; summary?: string };
    role?: { id: string; name: string; version?: number; draft: boolean };
  };
}

test('真 MiniMax：说让小禾做，Kind 带角色 id 派活，任务按第 1 版跑完', async ({
  page,
  request,
}, testInfo) => {
  const fixture = await startD78KernelFixture();
  try {
    const hello = path.join(fixture.dataDir, 'hello.txt');
    await writeFile(hello, 'T110.2 real-key: 小禾看到了这行字。' + String.fromCharCode(10));

    // 角色先由域写入（本票不测真模型起草），真模型这一条只测「认人派活」。
    const created = await apiPost(request, fixture, {
      method: 'team-action',
      action: 'onboard',
      requestId: 'req-t1102-real-role',
      name: '小禾',
      summary: '核对本地资料',
      responsible: '读本地文件并说出内容',
      how: '先读文件再回答',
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
    expect(created.ok()).toBeTruthy();
    const role = (await created.json()) as { roleId: string; version: number };
    const roster = await apiPost(request, fixture, { method: 'team-read' });
    const rosterBody = (await roster.json()) as TeamReadBody;
    expect(rosterBody.people).toHaveLength(1);
    expect(rosterBody.people[0].id).toBe(role.roleId);

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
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
    try {
      await expect(assignee).toContainText('谁做：小禾 第 1 版', { timeout: 180_000 });
    } catch (error) {
      const text = await page.locator('[data-kind="kind-scene"], body').first().innerText();
      throw new Error('Kind 没有带角色派活；页面：' + text.slice(0, 3000));
    }
    await assignee.scrollIntoViewIfNeeded();
    await assignee.screenshot({ path: testInfo.outputPath('00-assignee.png') });

    const response = await apiPost(request, fixture, { method: 'work' });
    expect(response.ok()).toBeTruthy();
    const work = (await response.json()) as { tasks: Array<{ id: string; title: string }> };
    expect(work.tasks.length).toBeGreaterThan(0);
    const task = work.tasks[0];
    let header: TaskReadBody['task'] | null = null;
    await expect
      .poll(
        async () => {
          const read = await apiPost(request, fixture, {
            method: 'task-read',
            taskId: task.id,
          });
          if (!read.ok()) return 'unreadable';
          header = ((await read.json()) as TaskReadBody).task;
          return header.report?.state ?? 'running';
        },
        { timeout: 240_000 },
      )
      .not.toBe('running');

    expect(header).toBeTruthy();
    expect(header!.role?.id).toBe(role.roleId);
    expect(header!.role?.name).toBe('小禾');
    expect(header!.role?.version).toBe(1);
    expect(header!.role?.draft).toBe(false);
    expect(header!.report?.state).toBe('ready');
    expect(header!.report?.summary ?? '').toContain('小禾看到了这行字');

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team',
    );
    const row = page.locator('[data-kind="team-row"]').first();
    await expect(row).toBeVisible({ timeout: 60_000 });
    await expect(row).toContainText('小禾');
    await expect(row.locator('[data-kind="team-recent"]')).toContainText('在等你看', {
      timeout: 60_000,
    });
    await page.screenshot({ path: testInfo.outputPath('01-roster-recent.png'), fullPage: true });
    await assertReport(request, fixture, task.id, testInfo);
  } finally {
    await fixture.close();
  }
});

async function assertReport(
  request: Parameters<typeof apiPost>[0],
  fixture: Awaited<ReturnType<typeof startD78KernelFixture>>,
  taskId: string,
  testInfo: { outputPath: (name: string) => string },
): Promise<void> {
  const read = await apiPost(request, fixture, { method: 'task-read', taskId });
  const body = await read.text();
  await writeFile(testInfo.outputPath('02-task-read.json'), body);
}

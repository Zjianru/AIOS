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

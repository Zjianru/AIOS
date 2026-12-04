//! T110.9：Kind 侧分享、导入对话附件、还没连上、从做过的事提炼（真内核假模型）。
import { readFile, readdir } from 'node:fs/promises';
import path from 'node:path';

import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

const graph = (roleId: string, skillId: string) => ({
  lines: [{ id: 's1', index: 1, name: '内容运营', what: '', color: '#1AA3BA' }],
  nodes: [
    { id: 'start', kind: 'start', name: '起点', lines: ['s1'], start: 'manual', goal: '攒素材', goalBy: 'kind' },
    {
      id: 'collect',
      kind: 'station',
      name: '收集',
      lines: ['s1'],
      who: [roleId],
      skills: [skillId],
      give: '原始条目',
    },
    { id: 'end', kind: 'end', name: '终点', lines: ['s1'] },
  ],
  edges: [
    { id: 'e1', source: 'start', target: 'collect', lineId: 's1' },
    { id: 'e2', source: 'collect', target: 'end', lineId: 's1' },
  ],
});

test('Kind 说导出：出 share_export 卡，确认后文件落到 Downloads', async ({ page, request }) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture({ t1106: true, t1109: 'export' });
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow',
    );
    await expect(page.locator('[data-kind="flow-row"]')).toHaveCount(1, { timeout: 20_000 });
    await page.locator('[data-kind="page-kind-open"]').click();
    await page.locator('[data-kind="page-kind-input"]').fill('把内容运营导出给同事');
    await page.locator('[data-kind="page-kind-send"]').click();

    const card = page.locator('[data-kind="confirm-card"]').last();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card).toContainText('文件');
    await expect(card).toContainText('aios-内容运营-');
    await expect(card).toContainText('带了什么');
    await expect(card).toContainText('流程 · 内容运营');
    await expect(card).toContainText('key、权限、角色的知识不带');
    await card.locator('[data-action="card-confirm"]').click();
    const receipt = page.locator('[data-kind="confirm-receipt"]').last();
    await expect(receipt).toContainText('导出好了', { timeout: 30_000 });

    const downloads = path.join(fixture.dataDir, 'Downloads');
    const files = (await readdir(downloads)).filter((name) => name.endsWith('.aios'));
    expect(files).toHaveLength(1);
    expect(files[0]).toContain('内容运营');
    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

test('Kind 导入对话里的 .aios 附件：出与页面同一份预览卡，确认后导入', async ({
  page,
  request,
}) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture({ t1106: true, t1109: 'import' });
  try {
    const exported = await apiPost(request, fixture, {
      method: 'share-export',
      requestId: 'req-t1109-page-export',
      items: [{ kind: 'flow', id: 'flow-t1106-demo' }],
    });
    expect(exported.ok(), await exported.text()).toBeTruthy();
    const exportedBody = (await exported.json()) as { path: string };
    const bytes = await readFile(exportedBody.path);

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    // 等内核连上：断线时输入框是「连上之后再发…」且发送按钮不可用。
    const input = page.getByPlaceholder('和 Kind 说…');
    await expect(input).toBeVisible({ timeout: 60_000 });
    await page.locator('[data-kind="composer-file-input"]').setInputFiles({
      name: '同事的分享.aios',
      mimeType: 'application/zip',
      buffer: bytes,
    });
    await expect(page.locator('[data-kind="attachment-binary"]')).toHaveCount(1, {
      timeout: 20_000,
    });
    await input.fill('导入我刚放进来的这个文件，同名的另存一份');
    await page.getByRole('button', { name: '发送' }).click();

    const card = page.locator('[data-kind="confirm-card"]').last();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card).toContainText('文件');
    await expect(card).toContainText('同事的分享.aios');
    await expect(card).toContainText('带了什么');
    await expect(card).toContainText('同名');
    await expect(card).toContainText('权限没带，自己开');
    await expect(card).toContainText('要连什么');
    await card.locator('[data-action="card-confirm"]').click();
    const receipt = page.locator('[data-kind="confirm-receipt"]').last();
    await expect(receipt).toContainText('导进来了 1 项', { timeout: 30_000 });

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow',
    );
    await expect(page.locator('[data-kind="flow-row"]')).toHaveCount(2, {
      timeout: 20_000,
    });
    await expect(
      page.locator('[data-kind="flow-row"] [data-kind="import-origin"]'),
    ).toHaveCount(1);
    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

test('点「还没连上」：打开当页 Kind，缺项和去处一条消息带全', async ({ page, request }) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture({ t1109: 'missing' });
  try {
    const created = await apiPost(request, fixture, {
      method: 'flow-action',
      action: 'create',
      requestId: 'req-t1109-ghost-flow',
      name: '内容运营',
      graph: graph('ghost-role', 'ghost-skill'),
    });
    expect(created.ok(), await created.text()).toBeTruthy();
    const flowId = ((await created.json()) as { flowId: string }).flowId;

    const exported = await apiPost(request, fixture, {
      method: 'share-export',
      requestId: 'req-t1109-ghost-export',
      items: [{ kind: 'flow', id: flowId }],
    });
    expect(exported.ok(), await exported.text()).toBeTruthy();
    const exportedBody = (await exported.json()) as { path: string };
    const data = (await readFile(exportedBody.path)).toString('base64');
    const imported = await apiPost(request, fixture, {
      method: 'share-import',
      requestId: 'req-t1109-ghost-import',
      fileName: '对方的分享.aios',
      data,
      choices: [{ itemId: flowId, mode: 'copy' }],
    });
    expect(imported.ok(), await imported.text()).toBeTruthy();

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow',
    );
    const mark = page.locator('[data-kind="flow-row"] [data-kind="import-missing"]').last();
    await expect(mark).toBeVisible({ timeout: 20_000 });
    await mark.click();

    const panel = page.locator('[data-kind="page-kind"]');
    await expect(panel).toBeVisible({ timeout: 20_000 });
    const bubble = page.locator('[data-kind="user-bubble"]').last();
    await expect(bubble).toContainText('还没连上');
    await expect(bubble).toContainText('角色 · ghost-role');
    await expect(bubble).toContainText('技能 · ghost-skill');
    await expect(bubble).toContainText('入职或换人');
    await expect(bubble).toContainText('技能导入');
    await expect(panel).toContainText('缺角色：入职或换人', { timeout: 30_000 });
    await expect(panel).toContainText('设置 › 模型与连接');
    await expect(panel).toContainText('技能导入');
    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

test('从做过的事提炼：页面只发一句话，Kind 读台账出选择卡，点一件再起草', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture({ t1109: 'distil' });
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow',
    );
    await page.locator('[data-kind="flow-new"]').click();
    await expect(page.locator('[data-kind="flow-new-dialog"]')).toBeVisible();
    await page.locator('[data-kind="flow-new-source-distil"]').click();
    await expect(page.locator('[data-kind="flow-new-dialog"]')).toHaveCount(0);
    // 点了就展开流程页 Kind，并把这句发进同一条会话。
    await expect(page.locator('[data-kind="page-kind"]')).toBeVisible({ timeout: 20_000 });
    await expect(
      page.locator('[data-kind="page-kind"] [data-kind="user-bubble"]'),
    ).toContainText('读台账');

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    await expect(page.locator('[data-kind="user-bubble"]').last()).toContainText(
      '从做过的事里提炼一个流程',
    );
    await expect(page.locator('[data-kind="user-bubble"]').last()).toContainText('读台账');
    await expect(page.locator('[data-kind="user-bubble"]').last()).toContainText(
      '别按任务标题自己数',
    );

    const question = page.locator('[data-kind="question"]').last();
    await expect(question).toBeVisible({ timeout: 30_000 });
    await expect(question).toContainText('收集竞品定价');
    await question.getByRole('radio', { name: /收集竞品定价/ }).click();
    await question.locator('[data-action="question-answer"]').click();

    const card = page.locator('[data-kind="confirm-card"]').last();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card).toContainText('从「收集竞品定价」起草新流程');
    await expect(card).toContainText('新建草稿');
    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

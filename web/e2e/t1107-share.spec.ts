//! 导出导入真内核：导出 → 同名预览 → 导入（另存一份）→ 入职 → 按来源删。
import { readFile, readdir } from 'node:fs/promises';
import path from 'node:path';

import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

const graph = (roleId: string) => ({
  lines: [{ id: 's1', index: 1, name: '内容运营', what: '', color: '#1AA3BA' }],
  nodes: [
    { id: 'start', kind: 'start', name: '起点', lines: ['s1'], start: 'manual', goal: '攒素材', goalBy: 'kind' },
    {
      id: 'collect',
      kind: 'station',
      name: '收集',
      lines: ['s1'],
      who: [roleId],
      skills: ['demo'],
      give: '原始条目',
    },
    { id: 'end', kind: 'end', name: '终点', lines: ['s1'] },
  ],
  edges: [
    { id: 'e1', source: 'start', target: 'collect', lineId: 's1' },
    { id: 'e2', source: 'collect', target: 'end', lineId: 's1' },
  ],
});

test('导出、预览、同名另存、角色入职、按来源删', async ({ page, request }) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture({ skillStore: true });
  try {
    const role = await apiPost(request, fixture, {
      method: 'team-action',
      requestId: 'req-share-role',
      name: '小禾',
      summary: '做内容',
      responsible: '负责收集',
      how: '先找一手来源',
      selfCheck: '每条都有出处',
      notDo: '不编造',
      skills: ['demo'],
      writeFiles: true,
      runCommands: true,
      knowledge: [{ materialId: 'writing-guide', mode: 'carry' }],
      originalWords: '招一个做内容的人',
    });
    const roleId = ((await role.json()) as { roleId: string }).roleId;
    const flow = await apiPost(request, fixture, {
      method: 'flow-action',
      action: 'create',
      requestId: 'req-share-flow',
      name: '内容运营',
      graph: graph(roleId),
    });
    const flowId = ((await flow.json()) as { flowId: string }).flowId;
    expect(flowId).toBeTruthy();

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow',
    );
    await expect(page.locator('[data-kind="flow-row"]')).toHaveCount(1, { timeout: 20_000 });

    // 导出：选这一张流程；用到的角色和技能一起带上。
    await page.locator('[data-kind="share-export-flow"]').click();
    await expect(page.locator('[data-kind="share-export-dialog"]')).toBeVisible();
    await page.locator('[data-kind="share-export-item"] input[type="checkbox"]').check();
    await page.locator('[data-kind="share-export-save"]').click();
    await expect(page.getByText('存好了：')).toBeVisible({ timeout: 20_000 });

    const downloads = path.join(fixture.dataDir, 'Downloads');
    const files = (await readdir(downloads)).filter((name) => name.endsWith('.aios'));
    expect(files.length).toBe(1);
    const bytes = await readFile(path.join(downloads, files[0]));

    // 导入：同一台机器上三项都同名，先看预览，全选「另存一份」。
    await page.locator('[data-kind="share-import-flow"]').click();
    await expect(page.locator('[data-kind="share-import-dialog"]')).toBeVisible();
    await page.locator('[data-kind="share-import-file"]').setInputFiles({
      name: '内容运营.aios',
      mimeType: 'application/zip',
      buffer: bytes,
    });
    await expect(page.locator('[data-kind="share-preview-item"]')).toHaveCount(3, {
      timeout: 20_000,
    });
    await expect(page.locator('[data-kind="share-import-dialog"]')).toContainText('权限没带，自己开');
    await expect(page.locator('[data-kind="share-import-dialog"]')).toContainText('知识：');
    for (const choice of await page.locator('[data-kind="share-choice-copy"]').all()) {
      await choice.click();
    }
    await page.locator('[data-kind="share-import-confirm"]').click();
    await expect(page.locator('[data-kind="share-import-result"]')).toContainText('导进来了 3 项', {
      timeout: 20_000,
    });

    // 角色先草稿、不进名册：团队页只有原来一个人。
    await page.locator('[data-kind="share-import-dialog"] [data-slot="dialog-close"]').click();
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team');
    await expect(page.locator('[data-kind="team-row"]')).toHaveCount(1, { timeout: 20_000 });

    // 回流程页，在「导入过的」里给角色入职，再删掉这批。
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow');
    await expect(page.locator('[data-kind="flow-row"]')).toHaveCount(2, { timeout: 20_000 });
    await expect(
      page.locator('[data-kind="flow-row"]').filter({ hasText: '导入 · 来自 对方' }),
    ).toHaveCount(1);
    await page.locator('[data-kind="share-import-flow"]').click();
    const onboard = page.locator('[data-kind="share-import-history"] [data-kind="share-onboard"]').first();
    await expect(onboard).toBeVisible();
    await onboard.click();
    await expect(page.getByText('入职了，第 1 版。')).toBeVisible({ timeout: 20_000 });
    await page.locator('[data-kind="share-import-dialog"] [data-slot="dialog-close"]').click();

    // 三页都标来源：团队/能力/流程。
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team');
    await expect(page.locator('[data-kind="team-row"]')).toHaveCount(2, { timeout: 20_000 });
    await expect(page.locator('[data-kind="team-row"] [data-kind="import-origin"]')).toHaveCount(1);
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability');
    await expect(page.locator('[data-kind="skill-row"]')).toHaveCount(2, { timeout: 20_000 });
    await expect(page.locator('[data-kind="skill-row"] [data-kind="import-origin"]')).toHaveCount(1);

    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow');
    await page.locator('[data-kind="share-import-flow"]').click();
    await page.locator('[data-kind="share-delete-batch"]').first().click();
    await page.locator('[data-kind="share-delete-confirm"]').click();
    await expect(page.getByText('删掉了「内容运营.aios」导进来的 3 项')).toBeVisible({
      timeout: 20_000,
    });
    await page.locator('[data-kind="share-import-dialog"] [data-slot="dialog-close"]').click();

    // 只撤这批带进来的：自己的流程和角色还在。
    await expect(page.locator('[data-kind="flow-row"]')).toHaveCount(1, { timeout: 20_000 });
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team');
    await expect(page.locator('[data-kind="team-row"]')).toHaveCount(1, { timeout: 20_000 });
    await expect(page.locator('[data-kind="team-row"]')).toContainText('小禾');
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability');
    await expect(page.locator('[data-kind="skill-row"]')).toHaveCount(1, { timeout: 20_000 });
    await expect(page.locator('[data-kind="skill-row"]')).toContainText('demo');

    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});
test('新建流程五张来源卡、列表第二段、模板走同一预览', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture();
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow',
    );
    await expect(
      page.getByText('自己拖、让 Kind 生成、从做过的任务沉淀，或者导入别人发来的文件，都进编辑器、存成版本。'),
    ).toBeVisible({ timeout: 20_000 });

    await page.locator('[data-kind="flow-new"]').click();
    await expect(page.locator('[data-kind="flow-new-sources"] button')).toHaveCount(5);
    await expect(page.locator('[data-kind="flow-new-source-blank"]')).toContainText('空白开始');
    await expect(page.locator('[data-kind="flow-new-source-say"]')).toContainText('跟 Kind 说');
    await expect(page.locator('[data-kind="flow-new-source-distil"]')).toContainText('从做过的事提炼');
    await expect(page.locator('[data-kind="flow-new-source-template"]')).toContainText('从模板');
    await expect(page.locator('[data-kind="flow-new-source-import"]')).toContainText('导入');

    // 模板：走同一个导入预览，带的角色由用户入职。
    await page.locator('[data-kind="flow-new-source-template"]').click();
    await page.locator('[data-kind="flow-new-template-content"]').click();
    await expect(page.locator('[data-kind="share-import-dialog"]')).toBeVisible();
    // 内置模板换成了原型完整图：内容运营带 7 个角色和 3 个技能。
    await expect(page.locator('[data-kind="share-preview-item"]')).toHaveCount(11, {
      timeout: 20_000,
    });
    await expect(page.locator('[data-kind="share-import-dialog"]')).toContainText('资讯员');
    await expect(page.locator('[data-kind="share-import-dialog"]')).toContainText('权限没带，自己开');
    await page.locator('[data-kind="share-import-dialog"] [data-slot="dialog-close"]').click();

    // 跟 Kind 说：一句给流程页 Kind，不本地造卡。
    await page.locator('[data-kind="flow-new"]').click();
    await page.locator('[data-kind="flow-new-source-say"]').click();
    await expect(page.locator('[data-kind="flow-new-say"]')).toBeVisible();
    await page.locator('[data-kind="flow-new-dialog"] [data-slot="dialog-close"]').click();

    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

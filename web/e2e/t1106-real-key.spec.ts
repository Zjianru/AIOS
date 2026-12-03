//! T110.6 真 MiniMax 一条「用流程」：Kind 读流程、过检查、照图建任务图，出确认卡；
//! 确认后流程页在跑 +1、项目页有它、任务上记着流程 id@版本 › 步骤 id。
//! 没有 MINIMAX_API_KEY 时跳过（不 mock）。
import { expect, test } from '@playwright/test';
import { apiPost, startD78KernelFixture } from './service-fixture';
import { T1106_FLOW, T1106_PROJECT } from './fixtures/t1106-seed.mjs';

test.skip(!process.env.MINIMAX_API_KEY, '需要 MINIMAX_API_KEY（D78）');
test.setTimeout(600_000);

interface WorkTask {
  id: string;
  title: string;
  parent?: string;
  stage: string;
}

interface TaskHeader {
  task: {
    flow?: { flowId: string; flowName: string; version: number; stepId?: string | null; stepName?: string | null } | null;
  };
}

test('真 MiniMax：把内容运营用到市场研究项目上，Kind 照图建图、在跑 +1', async ({
  page,
  request,
}, testInfo) => {
  const fixture = await startD78KernelFixture({ t1106: true });
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    const input = page.getByPlaceholder('和 Kind 说…');
    await expect(input).toBeVisible({ timeout: 90_000 });
    await input.fill('把内容运营用到市场研究项目上');
    await page.getByRole('button', { name: '发送' }).click();

    // 流程第一步要查公开定价；真 key 环境没有联网搜索 provider，Kind 按约定先问。
    // 选「先开跑，不带联网搜索」，这一条测的是用流程，不是联网。
    const question = page.locator('[data-kind="question"]').last();
    const card = page.locator('[data-kind="confirm-card"]').last();
    await expect
      .poll(
        async () => (await card.isVisible()) || (await question.isVisible()),
        { timeout: 300_000 },
      )
      .toBe(true);
    if (await question.isVisible()) {
      // 在下方输入框直接回一句：这个约定有 e2e 覆盖（d78-real-key），比点单选稳。
      await page.getByPlaceholder('和 Kind 说…').fill('先开跑，不带联网搜索');
      await page.keyboard.press('Enter');
      await expect(question).toHaveCount(0, { timeout: 120_000 });
    }
    try {
      await expect(card).toBeVisible({ timeout: 300_000 });
    } catch (error) {
      const text = await page.locator('body').innerText();
      throw new Error('Kind 没有出建图卡；页面：' + text.slice(0, 4000));
    }
    await expect(card).toContainText('内容运营');
    await expect(card).toContainText('市场研究');
    await expect(card).toContainText('来自流程「内容运营」');
    await card.screenshot({ path: testInfo.outputPath('00-kind-card.png') });
    await card.getByRole('button', { name: '确认' }).click();

    let children: WorkTask[] = [];
    await expect
      .poll(
        async () => {
          const response = await apiPost(request, fixture, { method: 'work' });
          if (!response.ok()) return -1;
          const body = (await response.json()) as { tasks: WorkTask[] };
          children = body.tasks.filter((task) => task.parent);
          return children.length;
        },
        { timeout: 120_000 },
      )
      .toBeGreaterThanOrEqual(2);

    // 每个子任务记着流程 id@版本 › 步骤 id；步骤对得上流程图里的两步。
    const steps: string[] = [];
    for (const child of children) {
      const response = await apiPost(request, fixture, {
        method: 'task-read',
        taskId: child.id,
      });
      expect(response.ok(), await response.text()).toBeTruthy();
      const header = ((await response.json()) as TaskHeader).task;
      expect(header.flow?.flowId).toBe(T1106_FLOW);
      expect(header.flow?.version).toBe(1);
      expect(header.flow?.flowName).toBe('内容运营');
      expect(['c1', 'c2']).toContain(header.flow?.stepId ?? '');
      steps.push(header.flow!.stepId!);
    }
    expect(new Set(steps).size).toBe(2);

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#flow',
    );
    const row = page.locator('[data-kind="flow-row"]', { hasText: '内容运营' });
    await expect(row).toBeVisible({ timeout: 30_000 });
    await expect(row).toContainText('在跑 1 轮', { timeout: 20_000 });
    await row.screenshot({ path: testInfo.outputPath('01-flow-running.png') });

    await page.goto(
      fixture.baseUrl +
        '/?token=' +
        encodeURIComponent(fixture.token) +
        '#project:' +
        T1106_PROJECT,
    );
    const flows = page.locator('[data-kind="carry-flows"]');
    await expect(flows).toHaveAttribute('data-project-flows', '1', { timeout: 30_000 });
    await expect(flows).toContainText('内容运营');
    await flows.screenshot({ path: testInfo.outputPath('02-project-carries.png') });
  } finally {
    await fixture.close();
  }
});

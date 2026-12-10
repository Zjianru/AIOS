import { test, expect } from '@playwright/test';
import { readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T046：未声明 addition-only 的路由（工具表全量固定）——这里用 e2e 真实请求体做回归。
 * 夹具连接被指到 aios-replay（假厂商 HTTP 端点），请求体就是 model crate 序列化器拼的；
 * /__replay/last-request 能拿到最近一次请求体，直接读 tools[].name。
 *
 * 预期（T046 + T050：全量固定，但 D73 的 key 条件仍在——没填 Exa key 时 web_* 不进表）：
 * - 无 Exa key：Kind 53、ThinAgent 只读 23（去掉两件 web）；
 * - 存了 Exa key：Kind 56、ThinAgent 26，含 web_search/web_fetch；
 * - 两种情况下都无 write/edit/bash/job_*（角色边界）；工具表跨轮、加载 skill 前后不变。
 */

// T050：没填 Exa key 时全量表里没有 web_*（D73）。
const KIND_FULL = [
  'read',
  'glob',
  'grep',
  'skill',
  'todo_write',
  'ask_user_question',
  'canvas',
  'kind_react',
  'kind_say',
  'aios_query',
  'propose_action',
  'compact_thread',
  'project_create',
  'skill_import_fetch',
  'skill_import_draft',
  'skill_upstream_check',
  'skill_merge_resolve',
  'vision_describe',
  'vision_bootstrap',
  'vision_ground',
  'vision_detect',
  'vision_crop',
  'vision_pixel_diff',
  'vision_colors',
  'vision_ocr',
  'vision_long_screenshot_ocr',
  'vision_trace',
  'vision_extract_foreground',
  'vision_html_screenshot',
  'vision_screenshot',
  'vision_present',
  'task_accept',
  'task_say',
  'task_status',
  'task_delivery',
  'task_stop',
  'task_update',
  'task_graph_propose',
  'task_continue',
  'gate_check_again',
  'gate_checks_rewrite',
  'appointment_cancel',
  'object_note',
  'flow_step_result',
  'memory_remember',
  'memory_note',
  'memory_about_draft',
  'memory_search',
  'memory_read',
  'memory_diary',
  'memory_dream_now',
  'memory_undo_dream',
  'memory_delete_note',
];

// 存了 Exa key：无 key 的全量再加 web_search_sources/web_search/web_fetch。
const KIND_FULL_WITH_KEY = [
  'read',
  'glob',
  'grep',
  'skill',
  'todo_write',
  'ask_user_question',
  'canvas',
  'kind_react',
  'kind_say',
  'aios_query',
  'propose_action',
  'compact_thread',
  'project_create',
  'skill_import_fetch',
  'skill_import_draft',
  'skill_upstream_check',
  'skill_merge_resolve',
  'web_search_sources',
  'web_search',
  'web_fetch',
  'vision_describe',
  'vision_bootstrap',
  'vision_ground',
  'vision_detect',
  'vision_crop',
  'vision_pixel_diff',
  'vision_colors',
  'vision_ocr',
  'vision_long_screenshot_ocr',
  'vision_trace',
  'vision_extract_foreground',
  'vision_html_screenshot',
  'vision_screenshot',
  'vision_present',
  'task_accept',
  'task_say',
  'task_status',
  'task_delivery',
  'task_stop',
  'task_update',
  'task_graph_propose',
  'task_continue',
  'gate_check_again',
  'gate_checks_rewrite',
  'appointment_cancel',
  'object_note',
  'flow_step_result',
  'memory_remember',
  'memory_note',
  'memory_about_draft',
  'memory_search',
  'memory_read',
  'memory_diary',
  'memory_dream_now',
  'memory_undo_dream',
  'memory_delete_note',
];

// W495-CONTROL-SHARED-START
const THIN_READ_FULL = [
  'read',
  'glob',
  'grep',
  'skill',
  'todo_write',
  'task_report',
  'task_handback',
  'task_ledger_note',
  'task_ledger_history',
  'vision_describe',
  'vision_bootstrap',
  'vision_ground',
  'vision_detect',
  'vision_crop',
  'vision_pixel_diff',
  'vision_colors',
  'vision_ocr',
  'vision_long_screenshot_ocr',
  'vision_trace',
  'vision_extract_foreground',
  'vision_html_screenshot',
  'vision_screenshot',
  'vision_present',
];
// W495-CONTROL-SHARED-END

const THIN_READ_WITH_KEY = [
  'read',
  'glob',
  'grep',
  'skill',
  'todo_write',
  'web_search_sources',
  'web_search',
  'web_fetch',
  'task_report',
  'task_handback',
  'task_ledger_note',
  'task_ledger_history',
  'vision_describe',
  'vision_bootstrap',
  'vision_ground',
  'vision_detect',
  'vision_crop',
  'vision_pixel_diff',
  'vision_colors',
  'vision_ocr',
  'vision_long_screenshot_ocr',
  'vision_trace',
  'vision_extract_foreground',
  'vision_html_screenshot',
  'vision_screenshot',
  'vision_present',
];

const urlOf = (fixture: { baseUrl: string; token: string }, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

interface LastRequest {
  request?: { tools?: { name?: string }[] };
}

async function lastToolNames(request: import('@playwright/test').APIRequestContext, fixture: { fakeEndpoint: string }): Promise<string[]> {
  const response = await request.get(fixture.fakeEndpoint + '/__replay/last-request');
  const body = (await response.json()) as LastRequest;
  return (body.request?.tools ?? []).map((tool) => String(tool.name ?? ''));
}

async function allToolNames(
  request: import('@playwright/test').APIRequestContext,
  fixture: { fakeEndpoint: string },
): Promise<string[][]> {
  const response = await request.get(fixture.fakeEndpoint + '/__replay/requests');
  const body = (await response.json()) as { requests?: LastRequest['request'][] };
  return (body.requests ?? []).map((item) =>
    (item?.tools ?? []).map((tool) => String(tool.name ?? '')),
  );
}

interface ReplayRequest {
  messages?: { role?: string; content?: { type?: string; text?: string }[] }[];
  tools?: { name?: string }[];
}

interface TaskBrief {
  task_id?: string;
  title?: string;
  requirement?: string;
  dod?: string;
  cwd?: string;
}

/**
 * 只认 user 文本块里解析出的完整任务书（task_id/title/requirement/dod/cwd 都在）。
 * 生产 assignment JSON 一定带 title（executor/ledger.rs）；不按被测工具表筛，
 * 也不认 Kind 报回或别处 JSON 里单独出现的 task id。
 */
function fullTaskBrief(request: ReplayRequest): TaskBrief | null {
  for (const message of request.messages ?? []) {
    if (message.role !== 'user') continue;
    for (const block of message.content ?? []) {
      if (block.type !== 'text' || typeof block.text !== 'string') continue;
      let parsed: unknown;
      try {
        parsed = JSON.parse(block.text);
      } catch {
        continue;
      }
      if (parsed === null || typeof parsed !== 'object') continue;
      const brief = parsed as TaskBrief;
      if (
        typeof brief.task_id === 'string' &&
        typeof brief.title === 'string' &&
        typeof brief.requirement === 'string' &&
        typeof brief.dod === 'string' &&
        typeof brief.cwd === 'string'
      ) {
        return brief;
      }
    }
  }
  return null;
}

/** 同一任务书串起来的请求工具表序列；身份只取完整任务书里的 task_id。 */
function taskRequestToolLists(requests: ReplayRequest[], taskId: string): string[][] {
  return requests
    .filter((request) => fullTaskBrief(request)?.task_id === taskId)
    .map((request) => (request.tools ?? []).map((tool) => String(tool.name ?? '')));
}

// W495-CONTROL-ASSERT-START
/**
 * 先断同一任务的请求至少两条，再逐条独立比对固定只读全量。
 * expect 由调用方传入，隔离副本负对照用同一段代码跑。
 * @param {typeof expect} expectFn
 * @param {string} label
 * @param {string[][]} series
 */
function expectTaskRequestSeries(expectFn, label, series) {
  expectFn(
    series.length,
    `${label}：同一任务的模型请求至少两条，实际 ${series.length} 条`,
  ).toBeGreaterThanOrEqual(2);
  series.forEach((tools, index) => {
    expectFn(tools, `${label}：第 ${index + 1} 条请求的工具表`).toEqual(THIN_READ_FULL);
  });
}
// W495-CONTROL-ASSERT-END

/** 根会话日志里的 task_accept 回执带任务 id：这是正式派出事实，不是回放 JSON 里的偶然值。 */
async function waitForDispatchedTaskId(fixture: KernelFixture): Promise<string> {
  for (let attempt = 0; attempt < 200; attempt += 1) {
    try {
      const root = JSON.parse(
        await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
      ) as { sessionId: string };
      const text = await readFile(
        path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl'),
        'utf8',
      );
      const match = /已派出任务 ([0-9a-f]+)。/.exec(text);
      if (match) return match[1];
    } catch {
      // 会话文件还没写出来；继续等。
    }
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  throw new Error('根会话日志里等不到 task_accept 的任务 id');
}

/** 任务刚开始时会话日志可能还没建好：先用正式 task-read 探到能打开。 */
async function waitUntilTaskReadable(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  taskId: string,
): Promise<void> {
  for (let attempt = 0; attempt < 200; attempt += 1) {
    const response = await apiPost(request, fixture, { method: 'task-read', taskId });
    if (response.ok()) return;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  throw new Error('TaskRead 一直打不开：' + taskId);
}

test('Kind：无 Exa key 时全量 53（不含 web_* / write / edit / bash / job_*）', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ routeModel: 'replay-uncatalogued-model' });
  try {
    await page.goto(urlOf(fixture));
    await page.getByPlaceholder('和 Kind 说…').fill('你好');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await page.getByText('（T007 e2e 假回放）').last().waitFor({ state: 'visible', timeout: 30_000 });
    await expect
      .poll(async () => (await lastToolNames(request, fixture)).length, { timeout: 20_000 })
      .toBeGreaterThan(0);
    const tools = await lastToolNames(request, fixture);
    expect(tools).toEqual(KIND_FULL);
    for (const forbidden of ['write', 'edit', 'bash', 'job_output', 'job_list', 'job_kill']) {
      expect(tools).not.toContain(forbidden);
    }
  } finally {
    await fixture.close();
  }
});

test('ThinAgent：无 Exa key 时只读全量 23（不含 web_*），跨请求一致', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ taskResult: 'live', routeModel: 'replay-uncatalogued-model' });
  try {
    await page.goto(urlOf(fixture));
    await page.getByPlaceholder('和 Kind 说…').fill('查一下新闻归档里重复链接的判重规则和影响范围');
    await page.getByRole('button', { name: '发送', exact: true }).click();

    // 目标任务 id 取正式派出回执；工具表是被测结果，回放 JSON 里出现的 task id 都不算身份。
    const taskId = await waitForDispatchedTaskId(fixture);
    await waitUntilTaskReadable(request, fixture, taskId);

    // 任务对话真实完成（t024-task-live.spec.ts:111-123 的同一组信号）；不以计时、请求数或 task_report 出现当完成。
    const pane = page.locator('[data-pane="task-conversation"]');
    await page.goto(fixture.baseUrl + '/#taskchat:' + taskId);
    await expect(pane).toBeVisible({ timeout: 20_000 });
    await expect(pane.locator('[data-kind="task-full-title"]')).toHaveText(
      '查一下新闻归档里重复链接的判重规则和影响范围',
      { timeout: 20_000 },
    );
    await expect(pane.getByText('已经上报。', { exact: true })).toHaveCount(1, {
      timeout: 30_000,
    });
    await expect(pane.getByText('工作中')).toHaveCount(0, { timeout: 30_000 });
    const processView = pane.locator('[data-kind="process"]').first();
    await expect(processView).toContainText('已完成', { timeout: 20_000 });

    // 完成后从这次运行实际使用的回放 URL 一次读全量；只按 user 文本里的完整任务书挑同一任务。
    const replayUrl = fixture.fakeEndpoint;
    const response = await request.get(replayUrl + '/__replay/requests');
    expect(response.ok(), '读回放请求记录').toBe(true);
    const recorded = ((await response.json()) as { requests?: ReplayRequest[] }).requests ?? [];
    const series = taskRequestToolLists(recorded, taskId);
    expectTaskRequestSeries(expect, '无 key ThinAgent 跨请求', series);

    // 正例观察只留任务 id、实际回放 URL、请求条数与每次的工具表（不含对话原文），供隔离副本负对照复跑同一段断言。
    const observation = { taskId, replayUrl, requestCount: recorded.length, series };
    if (process.env.AIOS_W495_OBSERVATION) {
      await writeFile(process.env.AIOS_W495_OBSERVATION, JSON.stringify(observation) + '\n');
    }
  } finally {
    await fixture.close();
  }
});

test('存了 Exa key：Kind 56 / ThinAgent 26，含 web_*（D73 key 后出现）', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({
    taskResult: 'live',
    fakeExa: true,
    routeModel: 'replay-uncatalogued-model',
  });
  try {
    // 先存假 Exa key（设置页真实走的同一个服务方法）；下一轮起两件联网工具才进表。
    const saved = await apiPost(request, fixture, {
      method: 'web-search-key-save',
      id: 'exa',
      key: 'exa-t050-e2e-key',
    });
    expect(saved.ok()).toBe(true);
    const selected = await apiPost(request, fixture, {
      method: 'web-search-open',
      id: 'exa',
    });
    expect(selected.ok()).toBe(true);
    await page.goto(urlOf(fixture));
    await page.getByPlaceholder('和 Kind 说…').fill('查一下新闻归档里重复链接的判重规则和影响范围');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    // Kind 第一轮：全量 + web_*。两个会话的请求会交错，按工具表认 Kind（含 kind_say），
    // 不能拿「最后一条请求」当 Kind。
    await expect
      .poll(
        async () => (await allToolNames(request, fixture)).some((tools) => tools.includes('kind_say')),
        { timeout: 30_000 },
      )
      .toBe(true);
    const kindTools = await allToolNames(request, fixture);
    expect(kindTools.find((tools) => tools.includes('kind_say'))).toEqual(KIND_FULL_WITH_KEY);
    // ThinAgent（只读任务）：全量 + web_*。
    await expect
      .poll(
        async () => (await allToolNames(request, fixture)).some((tools) => tools.includes('task_report')),
        { timeout: 30_000 },
      )
      .toBe(true);
    const thinTools = (await allToolNames(request, fixture)).find((tools) => tools.includes('task_report'));
    expect(thinTools).toEqual(THIN_READ_WITH_KEY);
  } finally {
    await fixture.close();
  }
});

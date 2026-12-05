import { test, expect, type APIRequestContext } from '@playwright/test';
import { writeFile } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T135.14b F3（DoD5，spec:130）：同一件仍在执行的任务、同一服务进程，改模型设置后
 * 让任务继续下一轮；在真实请求证据里核新输出上限、新档表；窗口对照任务真实预算读面。
 *
 * 做法：Kind 真派一件写任务；ThinAgent 第一条命令是「等数据目录里的 .aios-gate」，
 * 在它执行期间用 model-settings-update 改当前模型（输出上限、窗口、当前档的请求体）；
 * 写 gate 后同一件任务继续下一轮。断言：同一 task id、attempts 仍 1、task-read 的
 * stats.contextWindow 变成新值；回放记录里第一条 ThinAgent 请求是旧值，后面的是新值。
 * 不重开任务、不换服务进程、不替换回包。
 */

const TITLE = '把 hello.txt 判重改成按 url（等信号）';
const REQUIREMENT_MARK = '先跑一条命令等我发信号';
const OLD_MAX_TOKENS = 256_000;
const NEW_MAX_TOKENS = 4_096;
const NEW_WINDOW = 900_000;
const NEW_BUDGET = 12_345;
const NEW_TEMPERATURE = 0.42;

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

type Variant = { name: string; body: Record<string, unknown>; headers: Record<string, string> };
type Settings = {
  resolvedModels?: {
    connection: string;
    model: string;
    resolution: {
      maxTokens: { value: number };
      contextWindow: { value: number };
      effortTable: { variants: Variant[] };
    };
  }[];
};
type TaskRead = {
  task: {
    id: string;
    title: string;
    attempts: number;
    running: boolean;
    modelChoice?: { connection: string; model: string; effort: string } | null;
    report?: { state: string; summary?: string } | null;
  };
  stats?: { contextWindow: number; contextUsed: number; effortWanted: string } | null;
};
type Work = { tasks: { id: string; title: string; running: boolean; attempts: number }[] };

async function call<T>(fixture: KernelFixture, request: APIRequestContext, body: unknown): Promise<T> {
  const response = await apiPost(request, fixture, body as Record<string, unknown>);
  expect(response.ok()).toBe(true);
  return (await response.json()) as T;
}

async function requestsOf(fixture: KernelFixture, request: APIRequestContext) {
  const response = await request.get(fixture.fakeEndpoint + '/__replay/requests');
  expect(response.ok()).toBe(true);
  return ((await response.json()) as { requests?: Record<string, unknown>[] }).requests ?? [];
}

test('真内核：同一件在跑的任务，改设置后下一轮用新输出上限和新档表；窗口读面同步', async ({ page, request }) => {
  test.setTimeout(300_000);
  const fixture = await startKernelFixture({ t135TaskTurn: true });
  try {
    const initial = await call<Settings>(fixture, request, { method: 'model-settings' });
    const before = initial.resolvedModels?.find(
      (row) => row.connection === 'deepseek' && row.model === 'deepseek-flash',
    );
    expect(before, '读面要有 deepseek/deepseek-flash').toBeTruthy();
    expect(before!.resolution.maxTokens.value).toBe(OLD_MAX_TOKENS);
    const variants = before!.resolution.effortTable.variants;
    const currentEffort = 'high';

    // Kind 派写任务；任务第一条命令卡在 gate 上。
    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.getByPlaceholder('和 Kind 说…')).toBeVisible({ timeout: 30_000 });
    await page.getByPlaceholder('和 Kind 说…').fill('把 hello.txt 的判重改成按 url；先等我信号');
    await page.getByRole('button', { name: '发送', exact: true }).click();

    // 任务事实出现并真的在跑（不是排队）。
    let taskId = '';
    await expect
      .poll(async () => {
        const work = await call<Work>(fixture, request, { method: 'work' });
        const fact = work.tasks.find((item) => item.title === TITLE);
        taskId = fact?.id ?? '';
        return Boolean(fact?.running);
      }, { timeout: 90_000 })
      .toBe(true);
    let firstRead: TaskRead | null = null;
    await expect
      .poll(async () => {
        const read = await call<TaskRead>(fixture, request, { method: 'task-read', taskId });
        firstRead = read;
        return read.task.running && read.task.attempts === 1;
      }, { timeout: 90_000 })
      .toBe(true);
    expect(firstRead!.task.modelChoice?.effort).toBe(currentEffort);

    // 第一条 ThinAgent 请求已经到回放：它拿的是旧输出上限；bash gate 正在跑。
    let firstThin: Record<string, unknown> | null = null;
    await expect
      .poll(async () => {
        const bodies = await requestsOf(fixture, request);
        firstThin = bodies.find((body) => JSON.stringify(body).includes(REQUIREMENT_MARK)) ?? null;
        return Boolean(firstThin);
      }, { timeout: 90_000 })
      .toBe(true);
    expect(firstThin!.max_tokens).toBe(OLD_MAX_TOKENS);

    // 此刻改设置：输出上限、窗口、当前档的请求体。同一服务进程，不重启。
    const table = variants.map((variant) => {
      if (variant.name !== currentEffort) return variant;
      const body = variant.body as Record<string, unknown>;
      return {
        name: variant.name,
        headers: variant.headers,
        body: {
          ...body,
          temperature: NEW_TEMPERATURE,
          output_config: { effort: currentEffort },
          thinking: { type: 'enabled', budget_tokens: NEW_BUDGET },
        },
      };
    });
    const updated = await call<{
      applied: string[];
      resolution: { maxTokens: { value: number }; contextWindow: { value: number } };
    }>(fixture, request, {
      method: 'model-settings-update',
      connection: 'deepseek',
      model: 'deepseek-flash',
      requestId: 't135.14b-task-next-turn',
      changes: {
        maxTokens: NEW_MAX_TOKENS,
        contextWindow: NEW_WINDOW,
        effortTable: table,
      },
    });
    expect(updated.applied.sort()).toEqual(['contextWindow', 'effortTable', 'maxTokens']);
    expect(updated.resolution.maxTokens.value).toBe(NEW_MAX_TOKENS);
    expect(updated.resolution.contextWindow.value).toBe(NEW_WINDOW);

    // 任务仍在跑、还是同一件：task-read 的窗口读面立刻是新值（活读面，不是缓存）。
    let during: TaskRead | null = null;
    await expect
      .poll(async () => {
        const read = await call<TaskRead>(fixture, request, { method: 'task-read', taskId });
        during = read;
        return read.task.id === taskId && read.task.running && read.task.attempts === 1
          ? read.stats?.contextWindow ?? null
          : null;
      }, { timeout: 90_000 })
      .toBe(NEW_WINDOW);
    expect(during!.stats?.effortWanted).toBe(currentEffort);

    // 放开 gate：同一件任务继续下一轮。
    await writeFile(path.join(fixture.dataDir, '.aios-gate'), 'go\n');

    let done: TaskRead | null = null;
    await expect
      .poll(async () => {
        const read = await call<TaskRead>(fixture, request, { method: 'task-read', taskId });
        done = read;
        return read.task.report?.state ?? null;
      }, { timeout: 120_000 })
      .toBe('ready');
    expect(done!.task.id).toBe(taskId);
    expect(done!.task.attempts).toBe(1);
    expect(done!.task.report?.summary).toContain('hello.txt');

    // 回放里的任务请求：第一条旧值，放开 gate 后的请求都是新值。
    const thinBodies = (await requestsOf(fixture, request)).filter(
      (body) =>
        JSON.stringify(body).includes(REQUIREMENT_MARK) &&
        JSON.stringify(body.system ?? '').includes("AIOS's executor"),
    );
    expect(thinBodies.length, '至少三条任务请求（bash/read/report）').toBeGreaterThanOrEqual(3);
    expect(thinBodies[0]!.max_tokens).toBe(OLD_MAX_TOKENS);
    const afterGate = thinBodies.slice(1);
    for (const body of afterGate) {
      expect(body.max_tokens).toBe(NEW_MAX_TOKENS);
      expect(body.temperature).toBe(NEW_TEMPERATURE);
      expect(body.output_config).toMatchObject({ effort: currentEffort });
      expect(body.thinking).toMatchObject({ type: 'enabled', budget_tokens: NEW_BUDGET });
    }

    // 仍然是那一件任务：工作页只有它，attempts 没涨。
    const work = await call<Work>(fixture, request, { method: 'work' });
    const mine = work.tasks.filter((fact) => fact.id === taskId);
    expect(mine).toHaveLength(1);
    expect(mine[0]!.attempts).toBe(1);
  } finally {
    await fixture.close();
  }
});

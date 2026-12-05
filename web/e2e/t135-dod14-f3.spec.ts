import { access, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { test, expect, type APIRequestContext } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T135.14b F3（DoD5，spec:130），T135.14g 修正：同一件仍在执行的任务、同一服务进程，
 * 改模型设置后让任务继续下一轮；在任务自己的会话日志里核下一轮**实际**使用的窗口/
 * 压缩点，而不是只把 task-read 的即时设置读面当执行证据。输出上限和档字段另从回放
 * 请求体核（那里是实际发出去的 max_tokens/temperature/thinking）。
 *
 * 做法：Kind 真派一件写任务；ThinAgent 第一条命令先写 .aios-gate-ready 锚点，再阻塞在
 * 一个命名管道上等完成信号（不轮询文件、不 sleep）。命令等在那里时用
 * model-settings-update 改当前模型（输出上限、窗口、当前档的请求体）；测试往管道写
 * 一行后同一件任务继续下一轮。断言同一条任务日志里：改设置前的第一条 assistant/message
 * 记的是旧窗口/旧输出上限（负控：旧请求不被新值追溯）；放开信号后的请求记的是
 * 900000 窗口，压缩点随新窗口变化；请求体里是新 max_tokens 和同档字段。
 * 不重开任务、不换服务进程、不替换回包。
 */

const TITLE = '把 hello.txt 判重改成按 url（等信号）';
const REQUIREMENT_MARK = '先跑一条命令等我发信号';
const GATE_READY = '.aios-gate-ready';
const GATE_FIFO = '.aios-gate-fifo';
const OLD_MAX_TOKENS = 256_000;
const NEW_MAX_TOKENS = 4_096;
const NEW_WINDOW = 900_000;
const NEW_BUDGET = 12_345;
const NEW_TEMPERATURE = 0.42;
// 压缩阈值（AgentConfig 缺省策略）：min(窗口 × 0.8, 窗口 − 输出上限 − 65536)。
// 旧一轮 1048576/256000 → 727040；改设置后 900000/4096 → 720000。
// 578464 是输出上限没刷新时的旧值；830368 只是 4096 时的消息预算，
// 0.8 × 900000 = 720000 更小，阈值取它。
const compactAtOf = (window: number, maxOutput: number) =>
  Math.min(Math.floor(window * 0.8), window - maxOutput - 65_536);
const NEW_COMPACT_AT = 720_000;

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
type ContextParts = {
  estimated?: number;
  used?: number;
  window?: number;
  compactAt?: number;
  maxOutput?: number;
};
type TaskEvent = {
  seq: number;
  type: string;
  data?: {
    turn?: number;
    step?: number;
    contextParts?: ContextParts;
  };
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
  events?: TaskEvent[];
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

async function exists(file: string): Promise<boolean> {
  try {
    await access(file);
    return true;
  } catch {
    return false;
  }
}

/** 会话日志里每次真实模型请求落下的上下文预算事实。 */
function executedContext(events: TaskEvent[] | undefined): ContextParts[] {
  return (events ?? [])
    .filter((event) => event.type === 'assistant/message' && event.data?.contextParts)
    .map((event) => event.data!.contextParts!);
}

test('真内核：同一件在跑的任务，改设置后下一轮实际用新窗口/新输出上限/新档表', async ({ page, request }) => {
  test.setTimeout(300_000);
  const fixture = await startKernelFixture({ t135TaskTurn: true });
  try {
    const initial = await call<Settings>(fixture, request, { method: 'model-settings' });
    const before = initial.resolvedModels?.find(
      (row) => row.connection === 'deepseek' && row.model === 'deepseek-flash',
    );
    expect(before, '读面要有 deepseek/deepseek-flash').toBeTruthy();
    expect(before!.resolution.maxTokens.value).toBe(OLD_MAX_TOKENS);
    const beforeWindow = before!.resolution.contextWindow.value;
    expect(beforeWindow).toBeGreaterThan(0);
    expect(beforeWindow).not.toBe(NEW_WINDOW);
    const variants = before!.resolution.effortTable.variants;
    const currentEffort = 'high';

    // Kind 派写任务；任务第一条命令先落锚点再阻塞在命名管道上。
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

    // 第一条 ThinAgent 请求已经到回放：它拿的是旧输出上限。
    let firstThin: Record<string, unknown> | null = null;
    await expect
      .poll(async () => {
        const bodies = await requestsOf(fixture, request);
        firstThin = bodies.find((body) => JSON.stringify(body).includes(REQUIREMENT_MARK)) ?? null;
        return Boolean(firstThin);
      }, { timeout: 90_000 })
      .toBe(true);
    expect(firstThin!.max_tokens).toBe(OLD_MAX_TOKENS);

    // 锚点：第一条命令已经写 .aios-gate-ready，正阻塞在管道上等信号。
    // 不用「文件存在就 sleep 再查」的轮询，读锚点本身是完成条件。
    await expect
      .poll(() => exists(path.join(fixture.dataDir, GATE_READY)), { timeout: 90_000 })
      .toBe(true);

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
      requestId: 't135.14g-task-next-turn',
      changes: {
        maxTokens: NEW_MAX_TOKENS,
        contextWindow: NEW_WINDOW,
        effortTable: table,
      },
    });
    expect(updated.applied.sort()).toEqual(['contextWindow', 'effortTable', 'maxTokens']);
    expect(updated.resolution.maxTokens.value).toBe(NEW_MAX_TOKENS);
    expect(updated.resolution.contextWindow.value).toBe(NEW_WINDOW);

    // 读面（只证明设置页/任务页的即时读面会变，**不是**下一轮的执行证据）：
    // 任务仍在跑、还是同一件，task-read 的窗口立刻是新值。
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

    // 完成信号：往管道写一行，阻塞的 read 返回，同一件任务继续下一轮。
    await writeFile(path.join(fixture.dataDir, GATE_FIFO), 'go\n');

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
    // 完成信号本身：命令拿到了管道里的一行、正常走到写出文件，不是超时或被拒。
    expect(await readFile(path.join(fixture.dataDir, 'gate-output.txt'), 'utf8')).toContain(
      'gate released',
    );

    // 执行证据：任务 Attempt 自己的会话日志，每次真实请求都带 contextParts。
    // 第一条是改设置前发的（负控：旧窗口/旧输出上限/旧压缩点仍生效，不被新值追溯）；
    // 放开信号后的第二条起，实际请求的窗口、输出上限和压缩点都换成新值。
    // 输出上限和回放请求体的 max_tokens 是同一份值（T135.14h 前这里还记装配时的 256000）。
    // 压缩点按 min(0.8×窗口, 窗口−输出上限−65536) 算：578464 是旧输出上限 256000 下的值；
    // 4096 时消息预算是 830368，但 0.8×900000=720000 更小，所以新压缩点是 720000。
    const oldCompactAt = compactAtOf(beforeWindow, OLD_MAX_TOKENS);
    const executed = executedContext(done!.events);
    expect(executed.length, '同一 Attempt 的任务日志至少三次请求（bash/read/report）').toBeGreaterThanOrEqual(3);
    const oldTurn = executed[0]!;
    expect(oldTurn.window, '改设置前的请求按旧窗口执行').toBe(beforeWindow);
    expect(oldTurn.window, '负控：旧请求不能记成新窗口').not.toBe(NEW_WINDOW);
    expect(oldTurn.maxOutput, '负控：旧请求仍记旧输出上限').toBe(OLD_MAX_TOKENS);
    expect(oldTurn.compactAt, '旧请求的压缩点也按旧预算算').toBe(oldCompactAt);

    for (const part of executed.slice(1)) {
      expect(part.window, '下一轮真实请求用的窗口').toBe(NEW_WINDOW);
      expect(part.window).not.toBe(beforeWindow);
      expect(part.maxOutput, '下一轮真实请求用的输出上限').toBe(NEW_MAX_TOKENS);
      expect(part.compactAt, '压缩点按新窗口/新输出上限算').toBe(NEW_COMPACT_AT);
    }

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

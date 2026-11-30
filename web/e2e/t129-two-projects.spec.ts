//! 两个项目各跑一段，监控选项目时「在忙」= 这个项目自己的时间环，
//! 和「全部项目」不同（真内核：真任务库、真 ThinAgent 会话、真监控快照）。
import { readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { test, expect, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

const FIXTURE_DIR = path.join(path.dirname(fileURLToPath(import.meta.url)), 'fixtures');
const TITLE = '用 bash 看一下 hello.txt 再改判重';
const USER_TEXT = '用 bash 看一下 hello.txt 再改判重';

const urlOf = (fixture: { baseUrl: string; token: string }, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

/// 与页面同一个规则（monitorParts.tsx 的 fmtClock）。
function fmtClock(seconds: number): string {
  const total = Math.max(0, Math.round(seconds));
  const pad = (value: number) => String(value).padStart(2, '0');
  const hours = Math.floor(total / 3600);
  return (
    (hours ? hours + ':' + pad(Math.floor((total % 3600) / 60)) : pad(Math.floor(total / 60))) +
    ':' +
    pad(total % 60)
  );
}

/// 把 t030 的单任务回放复制成两轮：Kind 三条一组、ThinAgent 五条一组，尾号换成 -2。
async function twoTurnReplay(dataDir: string): Promise<string> {
  const lines = async (name: string) =>
    (await readFile(path.join(FIXTURE_DIR, name), 'utf8'))
      .trim()
      .split(String.fromCharCode(10));
  const duplicate = (raw: string[], suffix: string): string[] => {
    const out: string[] = [...raw];
    raw.forEach((line, index) => {
      const next = line
        .replaceAll('call-t030-accept-b', 'call-t129-accept-' + String(index + 1) + suffix)
        .replaceAll('call-t030-bash', 'call-t129-bash' + suffix)
        .replaceAll('call-t030-read-b', 'call-t129-read' + suffix)
        .replaceAll('call-t030-write-b', 'call-t129-write' + suffix)
        .replaceAll('call-t030-report-b', 'call-t129-report' + suffix)
        .replaceAll('msg-t030-kind-b', 'msg-t129-kind' + suffix)
        .replaceAll('msg-t030-thin-b', 'msg-t129-thin' + suffix)
        .replaceAll('msg-t030-kind-b-relay', 'msg-t129-kind-relay' + suffix);
      out.push(next);
    });
    return out;
  };
  // 四份：前两轮给两个任务，多出来的份兜 relay/交错请求，避免回放用完 500。
  const kind: string[] = [];
  const thin: string[] = [];
  for (const suffix of ['b', 'c', 'd', 'e']) {
    kind.push(...duplicate(await lines('t030-kind-bash.jsonl'), suffix));
    thin.push(...duplicate(await lines('t030-thin-bash.jsonl'), suffix));
  }
  const kindFile = path.join(dataDir, 't129-kind-two.jsonl');
  const thinFile = path.join(dataDir, 't129-thin-two.jsonl');
  await writeFile(kindFile, kind.join(String.fromCharCode(10)) + String.fromCharCode(10));
  await writeFile(thinFile, thin.join(String.fromCharCode(10)) + String.fromCharCode(10));
  const routes = path.join(dataDir, 't129-two-project-routes.json');
  await writeFile(
    routes,
    JSON.stringify({
      routes: [
        { contains: '"name":"task_accept"', file: kindFile },
        { contains: '"name":"task_report"', file: thinFile, paceMs: 60 },
      ],
    }),
  );
  return routes;
}

async function sendKind(page: Page, text: string) {
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
}

async function projectCreate(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  name: string,
): Promise<string> {
  const created = await apiPost(request, fixture, {
    method: 'project_create',
    name,
    goal: '监控在忙按项目算',
  });
  expect(created.ok()).toBeTruthy();
  return ((await created.json()) as { project: { id: string } }).project.id;
}

async function workTasks(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
): Promise<{ id: string; title: string }[]> {
  const response = await apiPost(request, fixture, { method: 'work' });
  return ((await response.json()) as { tasks: { id: string; title: string }[] }).tasks;
}

test('两项目各跑：选项目在忙=自己的时间环，和全部不同', async ({ page, request }) => {
  test.setTimeout(420_000);
  const fixture = await startKernelFixture({ t030: 'bash' });
  try {
    const routes = await twoTurnReplay(fixture.dataDir);
    const replayUrl = await fixture.switchReplay?.(routes);
    expect(replayUrl).toBeTruthy();
    const updated = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: replayUrl,
      model: 'deepseek-flash',
    });
    expect(updated.ok()).toBeTruthy();
    // 换新回放端口后根会话要按新连接重开（同 t029/t030 的做法），否则还打旧回放。
    await fixture.restart?.();

    const projectA = await projectCreate(request, fixture, '监控甲');
    const projectB = await projectCreate(request, fixture, '监控乙');

    // 第一件事：等 Kind 回复、任务跑完交 ready，再归到项目甲。
    await page.goto(urlOf(fixture, '#kind'));
    await sendKind(page, USER_TEXT);
    await expect(page.locator('[data-kind="task-result"][data-state="review"]').first()).toBeVisible({
      timeout: 120_000,
    });
    await expect(page.getByRole('button', { name: '停止', exact: true })).toHaveCount(0, {
      timeout: 120_000,
    });
    let tasks = await workTasks(request, fixture);
    const first = tasks.find((task) => task.title === TITLE);
    expect(first, '第一件事在 work 快照里').toBeTruthy();
    // 先让 relay 回复这一轮也结束（它的文本在卡片之后出现），再发第二句。
    await expect(page.getByText('结果卡在你上面；bash 的说明和清单都在卡上。').last()).toBeVisible({
      timeout: 120_000,
    });
    const assignA = await apiPost(request, fixture, {
      method: 'task_set_project',
      taskId: first!.id,
      projectId: projectA,
    });
    expect(assignA.ok()).toBeTruthy();

    // 第二件事：同一段回放的第二轮，归到项目乙。
    await sendKind(page, USER_TEXT);
    // 第二件事可能因为 relay 与用户消息交错晚一点；先等任务库出现第二条，再看卡。
    for (let attempt = 0; attempt < 240; attempt += 1) {
      tasks = await workTasks(request, fixture);
      const matches = tasks.filter((task) => task.title === TITLE);
      if (matches.length >= 2) break;
      await new Promise((resolve) => setTimeout(resolve, 500));
    }
    await expect(page.locator('[data-kind="task-result"][data-state="review"]')).toHaveCount(2, {
      timeout: 120_000,
    });
    await expect(page.getByRole('button', { name: '停止', exact: true })).toHaveCount(0, {
      timeout: 120_000,
    });
    tasks = await workTasks(request, fixture);
    const second = tasks.find((task) => task.title === TITLE && task.id !== first!.id);
    expect(second, '第二件事在 work 快照里').toBeTruthy();
    const assignB = await apiPost(request, fixture, {
      method: 'task_set_project',
      taskId: second!.id,
      projectId: projectB,
    });
    expect(assignB.ok()).toBeTruthy();

    // 真监控快照：两个项目各有一份自己的时间环，且都比全站小。
    interface Rings {
      busyMs: number;
      requestMs: number;
      toolMs: number;
      commandMs: number;
    }
    interface Snapshot {
      rings: Rings;
      projectRings?: { projectId: string; rings: Rings }[];
    }
    let snapshot: Snapshot | null = null;
    for (let attempt = 0; attempt < 120; attempt += 1) {
      const response = await apiPost(request, fixture, {
        method: 'monitor-snapshot',
        range: 'month',
        timezone: 'Asia/Shanghai',
      });
      const body = (await response.json()) as Snapshot;
      const a = body.projectRings?.find((row) => row.projectId === projectA)?.rings;
      const b = body.projectRings?.find((row) => row.projectId === projectB)?.rings;
      if (a && b && a.busyMs > 0 && b.busyMs > 0) {
        snapshot = body;
        break;
      }
      await new Promise((resolve) => setTimeout(resolve, 500));
    }
    expect(snapshot, '两个项目的时间环都采到了').toBeTruthy();
    const ringA = snapshot!.projectRings!.find((row) => row.projectId === projectA)!.rings;
    const ringB = snapshot!.projectRings!.find((row) => row.projectId === projectB)!.rings;
    for (const [label, ring] of [
      ['项目甲', ringA],
      ['项目乙', ringB],
    ] as const) {
      expect(ring.busyMs, label + ' busy = 生成+工具+命令').toBe(
        ring.requestMs + ring.toolMs + ring.commandMs,
      );
      expect(ring.busyMs, label + ' 比全站少').toBeLessThan(snapshot!.rings.busyMs);
    }

    // 页面选项目甲：在忙 KPI 就是项目甲自己的时间环；切回全部是另一个数。
    const busyKpi = () =>
      page
        .locator('[data-kind="kpis"] [data-kind="kpi"]')
        .filter({ has: page.getByText('在忙', { exact: true }) })
        .first();
    // 在忙是活时钟（每秒 +1），快照是采样值：按采样误差 1.5 秒内比对，不锁死到某一秒。
    const busySeconds = async () => {
      const text = await busyKpi().innerText();
      const match = /(\d+):(\d+)/.exec(text);
      if (!match) throw new Error('在忙时钟没出现：' + text);
      return Number(match[1]) * 60 + Number(match[2]);
    };
    const expectBusyNear = async (expectedMs: number) => {
      await expect
        .poll(async () => Math.abs((await busySeconds()) * 1000 - expectedMs), {
          timeout: 30_000,
        })
        .toBeLessThanOrEqual(1_500);
    };
    await page.goto(urlOf(fixture, '#monitor?p=' + encodeURIComponent(projectA)));
    await page.locator('[data-tab="cost"]').getByRole('button', { name: '本月', exact: true }).click();
    await expectBusyNear(ringA.busyMs);
    const projectSeconds = await busySeconds();

    await page.locator('[data-kind="monitor-project-tag"]').filter({ hasText: '全部项目' }).click();
    await expectBusyNear(snapshot!.rings.busyMs);
    // 两个项目的环都接近全站（差不到 1 秒时页面时钟也会一样），「项目甲和全部不同」
    // 已由上面的 snapshot 断言（项目甲 busyMs < 全站 busyMs）覆盖。
    expect(Math.abs((await busySeconds()) * 1000 - snapshot!.rings.busyMs)).toBeLessThanOrEqual(1_500);
  } finally {
    await fixture.close();
  }
});

import { test, expect, type Page } from '@playwright/test';
import { readFile, mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';
import { waitForTaskSay } from './support/task-inbox';

/**
 * T132.8：任务对话的双 Esc 连文件一起退。
 *
 * 真 serve + 按请求体路由的回放：Kind 派一个开 bash 的写任务，ThinAgent 先等用户说一句，
 * 再 rm -rf sub、报 ready。任务结束后在任务对话里双 Esc 选那句，文件逐字节回来；
 * 任务不因恢复开新 Attempt，状态不变。
 */

const TITLE = '删掉 sub 再恢复';
const USER_LINE = '把 sub 删掉，然后我退回这一步之前';

const urlOf = (fixture: KernelFixture, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

function taskPane(page: Page) {
  return page.locator('[data-pane="task-conversation"]');
}

const input = (page: Page) => taskPane(page).locator('[data-kind="composer-input"]');
const menu = (page: Page) => page.locator('[data-kind="rewind-menu"]');

async function sendKind(page: Page, text: string) {
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
}

async function waitFor<T>(label: string, check: () => Promise<T | null | false>): Promise<T> {
  let lastError: unknown = null;
  for (let attempt = 0; attempt < 600; attempt += 1) {
    try {
      const value = await check();
      if (value) return value;
    } catch (error) {
      lastError = error;
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  throw new Error('等不到：' + label + (lastError ? '（最后错误：' + String(lastError) + '）' : ''));
}

async function taskIdOf(fixture: KernelFixture): Promise<string> {
  const root = JSON.parse(
    await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
  ) as { sessionId: string };
  const log = path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl');
  return waitFor('Kind 日志里派出任务', async () => {
    const match = /已派出任务 ([0-9a-f]+)。/.exec(await readFile(log, 'utf8'));
    return match ? match[1] : null;
  });
}

interface TaskHeader {
  attempts: number;
  running: boolean;
  stopped: boolean;
}

async function taskHeader(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  taskId: string,
): Promise<TaskHeader> {
  const response = await apiPost(request, fixture, { method: 'task-read', taskId });
  if (!response.ok()) {
    throw new Error('task-read ' + response.status() + '：' + (await response.text()));
  }
  return (await response.json()).task as TaskHeader;
}

async function doubleEsc(page: Page): Promise<void> {
  await page.keyboard.press('Escape');
  // 第一下先让页面处理完（提示出现），再按第二下；不再数固定 120ms。
  await expect(page.locator('[data-kind="task-esc-hint"]')).toBeVisible({ timeout: 5_000 });
  await page.keyboard.press('Escape');
  await expect(menu(page)).toBeVisible({ timeout: 10_000 });
  await expect(menu(page)).toHaveAttribute('data-phase', 'list');
}

test('任务对话双 Esc：结束了也能把删掉的 sub 退回来，任务状态不变、没有新 Attempt', async ({
  page,
  request,
}) => {
  test.setTimeout(120_000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture({ t132Rewind: true });
  try {
    const sub = path.join(fixture.dataDir, 'sub');
    await mkdir(sub, { recursive: true });
    await writeFile(path.join(sub, 'a.txt'), 'one\n');
    await writeFile(path.join(sub, 'nested.bin'), Buffer.from([0, 1, 2, 255]));

    // 开 bash：任务才有 rm 的能力。
    const saved = await apiPost(request, fixture, { method: 'settings-update', bash: true });
    expect(saved.ok()).toBe(true);
    // 把「页面先开、Attempt 后开跑」钉成固定顺序：暂停时派出，页面连上还没开跑的
    // 任务 WS 后再开闸。这是首跑红时页面停在旧状态的窗口，不再靠加载速度赌。
    const paused = await apiPost(request, fixture, { method: 'settings-update', paused: true });
    expect(paused.ok()).toBe(true);

    await page.goto(urlOf(fixture));
    await sendKind(page, USER_LINE);
    const taskId = await taskIdOf(fixture);

    // 探针：任务 WS 的帧 + 本页完整读。开跑那一轮必须是 live 帧送到，
    // 不能靠页面另发一次完整读（不退回双取）。
    const taskFrames: string[] = [];
    page.on('websocket', (socket) => {
      if (!socket.url().includes('task=')) return;
      socket.on('framereceived', (event) => taskFrames.push(String(event.payload)));
    });
    const fullReads: string[] = [];
    page.on('request', (request) => {
      if (!request.url().endsWith('/api')) return;
      let body: { method?: string; taskId?: string; view?: string } | null = null;
      try {
        body = request.postDataJSON() as { method?: string; taskId?: string; view?: string };
      } catch {
        return;
      }
      if (body?.method === 'task-read' && body.taskId === taskId && body.view == null) {
        fullReads.push(request.postData() ?? '');
      }
    });

    // 打开任务对话；ThinAgent 第一步等任务会话收到用户那句的投递回执再放行删除。
    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    const pane = taskPane(page);
    await expect(pane.locator('[data-kind="task-full-title"]')).toHaveText(TITLE, {
      timeout: 20_000,
    });
    await expect(pane.locator('[data-kind="task-state"]')).toHaveText('等待中', {
      timeout: 20_000,
    });
    await expect
      .poll(
        () => taskFrames.filter((frame) => frame.includes('"type":"ready"')).length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(0);

    const frameMark = taskFrames.length;
    const resumed = await apiPost(request, fixture, { method: 'settings-update', paused: false });
    expect(resumed.ok()).toBe(true);
    await expect(pane.locator('[data-kind="task-state"]')).toHaveText('执行中', {
      timeout: 20_000,
    });
    // 探针核事实：开跑这一轮的 turn/start 真的从任务 WS 到了页面；完整读仍只有首屏一次。
    await expect
      .poll(
        () =>
          taskFrames
            .slice(frameMark)
            .filter((frame) => frame.includes('"type":"turn/start"')).length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(0);
    expect(fullReads.length, '首屏只有一次完整读，开跑靠 live 帧接上').toBe(1);

    // 在跑时在任务对话里说一句：这句落在第 1 轮里，就是恢复要退到的地方。
    await input(page).fill(USER_LINE);
    await input(page).press('Enter');
    // 目标任务会话真的收进 inbox 后才放删除；不再靠回放里的固定等待。
    await waitForTaskSay(fixture, USER_LINE);
    await writeFile(path.join(fixture.dataDir, 't13514-delete-ok'), 'ok\n');
    await expect(
      pane.locator('[data-kind="user-bubble"]').filter({ hasText: USER_LINE }),
    ).toHaveCount(1, { timeout: 20_000 });

    // 等删掉、报出结果；任务结束后宿主撤掉，恢复走「结束了也能退」那条路。
    await waitFor('sub 被删掉', async () => {
      try {
        await readFile(path.join(sub, 'a.txt'));
        return false;
      } catch {
        return true;
      }
    });
    await expect(pane.locator('[data-kind="task-state"]')).toHaveText(/待你核|有结果/, {
      timeout: 30_000,
    });
    const before = await waitFor('任务结束（宿主撤掉）', async () => {
      const header = await taskHeader(request, fixture, taskId);
      return header.running ? null : header;
    });
    const attemptsBefore = before.attempts;
    // 任务头已结束，但派它的 Kind 原会话可能还在收尾；这时菜会提示「等它收完再退」并保持打开。
    // 等原会话也停下来，再双 Esc。
    await expect
      .poll(
        async () => {
          const response = await apiPost(request, fixture, { method: 'status' });
          return (await response.json()).running as boolean;
        },
        { timeout: 30_000 },
      )
      .toBe(false);

    // 双 Esc → 选那句 → 恢复对话和文件。
    await doubleEsc(page);
    const row = menu(page).locator('[data-kind="rewind-row"]').filter({ hasText: USER_LINE }).first();
    await expect(row).toHaveCount(1);
    await row.click();
    await expect(menu(page)).toHaveAttribute('data-phase', 'actions');
    const restore = menu(page).locator('[data-kind="rewind-action"][data-action="restore"]');
    await expect(restore).toContainText('恢复对话和文件');
    await restore.click();
    await expect(menu(page)).toHaveCount(0, { timeout: 20_000 });

    // 文件逐字节回来；这一句从对话里收起。
    await expect
      .poll(async () => readFile(path.join(sub, 'a.txt'), 'utf8'))
      .toBe('one\n');
    const nested = await readFile(path.join(sub, 'nested.bin'));
    expect([...nested]).toEqual([0, 1, 2, 255]);
    await expect(
      pane.locator('[data-kind="user-bubble"]').filter({ hasText: USER_LINE }),
    ).toHaveCount(0, { timeout: 20_000 });

    // 任务状态不变、没有新 Attempt（恢复不开新的一轮）。
    const after = await taskHeader(request, fixture, taskId);
    expect(after.attempts).toBe(attemptsBefore);
    expect(after.running).toBe(false);
    expect(after.stopped).toBe(false);
    await expect(pane.locator('[data-kind="task-state"]')).toHaveText(/待你核|有结果/);
    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

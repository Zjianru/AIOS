import { test, expect, type Page } from '@playwright/test';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T132.6：结果卡第二层的世界外一行 +「去做」。
 *
 * 真 serve + 按请求体路由的回放：ThinAgent 报 ready 时带一条 outside；
 * 结果卡出「它在世界外面没改、建议…」和「去做」。点了替用户给 Kind 发一条消息，
 * Kind 的下一轮按回放派一件写任务，写入范围就是那个路径；按钮原地变「已交给 Kind」。
 */

const OUTSIDE = '/tmp/aios-t132-outside.txt';
const TITLE = '改 hello.txt 的判重';

const urlOf = (fixture: KernelFixture, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

async function sendKind(page: Page, text: string) {
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
}

interface RootEvent {
  type: string;
  seq: number;
  data?: Record<string, any>;
}

async function rootEvents(fixture: KernelFixture): Promise<RootEvent[]> {
  const root = JSON.parse(
    await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
  ) as { sessionId: string };
  const text = await readFile(path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl'), 'utf8');
  return text
    .trim()
    .split(String.fromCharCode(10))
    .slice(1)
    .map((line) => JSON.parse(line) as RootEvent);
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

interface StoredTask {
  write_scope?: string;
  title?: string;
}

function taskRow(fixture: KernelFixture, taskId: string): StoredTask {
  const db = new DatabaseSync(path.join(fixture.dataDir, 'tasks.sqlite'), { readOnly: true });
  try {
    const row = db.prepare('SELECT value FROM task WHERE id = ?').get(taskId) as
      | { value: string }
      | undefined;
    if (!row) throw new Error('任务库里没有 ' + taskId);
    return JSON.parse(row.value) as StoredTask;
  } finally {
    db.close();
  }
}

test('世界外一行带建议和「去做」：点了 Kind 派一件写集为该路径的任务，按钮变已交给 Kind', async ({
  page,
  request,
}) => {
  test.setTimeout(120_000);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const fixture = await startKernelFixture({ t132Outside: true });
  try {
    await page.goto(urlOf(fixture));
    await sendKind(page, '把 hello.txt 的判重改成按 url');

    const card = page.locator('[data-kind="task-result"][data-state="review"]').last();
    await expect(card).toBeVisible({ timeout: 30_000 });
    const outside = card.locator('[data-kind="task-attention-outside"]');
    await expect(outside).toContainText(OUTSIDE);
    await expect(outside).toContainText('在任务的世界外面，没改。它建议：');
    await expect(outside).toContainText('把日志级别从 debug 改成 info');
    const doButton = outside.locator('[data-kind="task-attention-do"]');
    await expect(doButton).toHaveText('去做');

    // 暂停：Kind 派出的新任务只建不跑（回放没有它的脚本）。
    const paused = await apiPost(request, fixture, { method: 'settings-update', paused: true });
    expect(paused.ok()).toBeTruthy();
    await doButton.click();
    await expect(outside.locator('[data-kind="task-attention-sent"]')).toHaveText('已交给 Kind', {
      timeout: 20_000,
    });
    await expect(outside.locator('[data-kind="task-attention-do"]')).toHaveCount(0);

    // Kind 收到的是「哪件任务交付里的哪一条」，并真的派了一件写集为该路径的任务。
    const accepted = await waitFor('Kind 派第二件任务', async () => {
      const events = await rootEvents(fixture);
      const said = events.find(
        (event) =>
          event.type === 'user/message' &&
          JSON.stringify(event.data?.message?.content ?? '').includes(
            '去做「' + TITLE + '」交付里的这条：' + OUTSIDE,
          ),
      );
      const call = events
        .filter((event) => event.type === 'tool/call' && event.data?.name === 'task_accept')
        .map((event) => String(event.data?.arguments ?? ''))
        .find((args) => args.includes(OUTSIDE));
      return said && call ? { said, call } : null;
    });
    const acceptArgs = JSON.parse(accepted.call) as { write_scope?: string };
    expect(acceptArgs.write_scope).toBe(OUTSIDE);

    const newTaskId = await waitFor('新任务 id', async () => {
      const events = await rootEvents(fixture);
      const results: string[] = [];
      for (const event of events) {
        if (event.type !== 'tool/result') continue;
        const text = (event.data?.message?.content ?? [])
          .map((block: { text?: string }) => block.text ?? '')
          .join('');
        results.push(text);
        const match = /已派出任务 ([0-9a-f]+)。/.exec(text);
        if (match) {
          const row = taskRow(fixture, match[1]);
          if (row.write_scope?.endsWith('/aios-t132-outside.txt')) return match[1];
        }
      }
      throw new Error('回执：' + results.slice(-3).join(' | '));
    });
    const row = taskRow(fixture, newTaskId);
    expect(row.write_scope).toMatch(/\/aios-t132-outside\.txt$/);
    expect(row.title).toContain(OUTSIDE);
    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

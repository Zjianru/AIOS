import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { DatabaseSync } from 'node:sqlite';
import path from 'node:path';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T123.1：三个设置读者改听内核推送（settings/changed）。
 * ① 输入框看图链：Kind 卡改看图模型 → 开着的输入框当场换链。
 * ② Office 插件开关：Kind 卡开插件 → 开着的输入框文件卡当场变（共享开关不靠调用方手刷）。
 * ③ 任务对话暂停横幅：设置改全局暂停 → 开着的任务对话当场换横幅。
 */

const ONE_PIXEL_PNG =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

async function sendKind(page: Page, text: string) {
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
}

function taskIdOf(dataDir: string, title: string): string {
  const db = new DatabaseSync(path.join(dataDir, 'tasks.sqlite'), { readOnly: true });
  try {
    const rows = db.prepare('SELECT value FROM task ORDER BY rowid').all() as { value: string }[];
    for (const row of rows) {
      const task = JSON.parse(row.value) as { id: string; title: string };
      if (task.title === title) return task.id;
    }
  } finally {
    db.close();
  }
  throw new Error('找不到任务：' + title);
}

test('Kind 卡改看图模型：开着的输入框看图链当场变', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t123SettingsCard: true });
  try {
    // replay 环境没有真厂商目录：先把这个模型写进连接（声明能看图），设置校验才放行。
    const settingsResponse = await apiPost(request, fixture, { method: 'model-settings' });
    const settings = (await settingsResponse.json()) as {
      settings: { connections: { id: string; endpoint: string; preset?: string }[] };
    };
    const connection = settings.settings.connections.find((item) => item.id === 'deepseek');
    expect(connection).toBeTruthy();
    const updated = await apiPost(request, fixture, {
      method: 'connection-update',
      id: connection!.id,
      endpoint: connection!.endpoint,
      preset: connection!.preset,
      model: 'deepseek-flash',
      // 主模型仍是只看文字的 flash；v4-pro 只是填进看图链的候选。
      models: [
        { id: 'deepseek-flash', input: ['text'] },
        { id: 'deepseek-v4-pro', input: ['text', 'image'] },
      ],
    });
    if (!updated.ok()) {
      throw new Error('connection-update 失败：' + updated.status() + ' ' + (await updated.text()));
    }
    await apiPost(request, fixture, { method: 'recheck' });

    await page.goto(urlOf(fixture, '#kind'));
    await sendKind(page, '给我的看图模型加一个');
    const card = page.locator('[data-kind="confirm-card"]').last();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await card.locator('[data-action="card-confirm"]').click();
    await expect(page.locator('[data-kind="confirm-receipt"]').last()).toContainText(
      '设置改好了',
      { timeout: 15_000 },
    );

    // 卡确认后往输入框放一张图：看图链为空时提示没有看图能力，换链后提示转述模型。
    await page.locator('input[type="file"]').first().setInputFiles({
      name: 'shot.png',
      mimeType: 'image/png',
      buffer: Buffer.from(ONE_PIXEL_PNG, 'base64'),
    });
    const paraphrase = page.locator('[data-kind="paraphrase"]');
    await expect(paraphrase).toContainText('deepseek-v4-pro', { timeout: 15_000 });
    await expect(page.locator('[data-kind="no-vision"]')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

test('Kind 卡开 Office：开着的输入框文件卡当场变', async ({ page }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t123PluginCard: true });
  try {
    await page.goto(urlOf(fixture, '#kind'));
    await page.locator('input[type="file"]').first().setInputFiles({
      name: 'book.xlsx',
      mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
      buffer: Buffer.from([0x50, 0x4b, 0x03, 0x04]),
    });
    // Office 文件不是纯文本，FileCard 的 data-kind 是 attachment-binary。
    const fileCard = page.locator('[data-kind="attachment-binary"]').filter({ hasText: 'book.xlsx' });
    await expect(fileCard).toContainText('Office 插件没开', { timeout: 20_000 });

    await sendKind(page, '把 Office 插件打开');
    const card = page.locator('[data-kind="confirm-card"]').last();
    await expect(card).toBeVisible({ timeout: 30_000 });
    await card.locator('[data-action="card-confirm"]').click();

    // 卡片区里的 Office 开关读者听 settings/changed(plugins)，当场重读。
    await expect(fileCard).not.toContainText('Office 插件没开', { timeout: 15_000 });
  } finally {
    await fixture.close();
  }
});

test('设置改全局暂停：开着的任务对话暂停横幅当场变', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t030: 'write' });
  try {
    await page.goto(urlOf(fixture, '#kind'));
    await sendKind(page, '把 hello.txt 的判重改成按 url');
    await expect(page.locator('[data-kind="task-result"]').last()).toBeVisible({ timeout: 30_000 });
    const taskId = taskIdOf(fixture.dataDir, '把 hello.txt 的判重改成按 url');
    await page.goto(urlOf(fixture, '#taskchat:' + taskId));
    const pane = page.locator('[data-pane="task-conversation"]');
    await expect(pane).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('[data-kind="paused"]')).toHaveCount(0);

    const paused = await apiPost(request, fixture, { method: 'settings-update', paused: true });
    expect(paused.ok()).toBe(true);
    await expect(page.locator('[data-kind="paused"]')).toBeVisible({ timeout: 15_000 });

    const resumed = await apiPost(request, fixture, { method: 'settings-update', paused: false });
    expect(resumed.ok()).toBe(true);
    await expect(page.locator('[data-kind="paused"]')).toHaveCount(0, { timeout: 15_000 });
  } finally {
    await fixture.close();
  }
});

import { test, expect, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T135 页面收口：DoD14 的真内核 e2e。
 *
 * 这里只用真 serve + 假厂商回放，不替换内核回包；页面渲染读面的
 * 哨兵反例在 web/seam/t135-frontend-seams.spec.ts（前端接缝，不作为真内核证据）。
 */

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

async function openModelSettings(page: Page, fixture: KernelFixture) {
  await page.goto(urlOf(fixture, '#settings:model'));
  await expect(page.locator('[data-settings="model"]')).toBeVisible({ timeout: 30_000 });
}

async function openEditor(page: Page, connection: string, ready = '[data-settings="row-settings"]') {
  const row = page.locator('[data-connection="' + connection + '"]');
  await expect(row).toBeVisible({ timeout: 30_000 });
  await row.getByRole('button', { name: '编辑', exact: true }).click();
  const editor = page.locator('[data-settings="editor"]');
  await expect(editor).toBeVisible();
  const catalog = editor.getByRole('button', { name: '自定义设置', exact: true });
  if ((await catalog.getAttribute('aria-expanded')) !== 'true') await catalog.click();
  await expect(editor.locator(ready).first()).toBeVisible({ timeout: 20_000 });
  return editor;
}

type AnyJson = Record<string, any>;

test('设置模型保存：只写草稿动过的项，expected 是打开时的读面；恢复只写 null', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  try {
    const update = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: fixture.fakeEndpoint,
      model: 'deepseek-flash',
      models: [{ id: 'deepseek-flash' }, { id: 'deepseek-v4-pro' }],
    });
    expect(update.ok()).toBe(true);
    const settingsOf = async () => {
      const response = await apiPost(request, fixture, { method: 'model-settings' });
      expect(response.ok()).toBe(true);
      return (await response.json()) as AnyJson;
    };
    const before = (await settingsOf()).resolvedModels.find(
      (row: AnyJson) => row.connection === 'deepseek' && row.model === 'deepseek-flash',
    ).resolution;

    await openModelSettings(page, fixture);
    const editor = await openEditor(page, 'deepseek');
    await editor.locator('[data-settings="row-settings"][data-model="deepseek-flash"]').click();
    const sheet = page.locator('[data-settings="model-sheet"]');
    const field = (name: string) => sheet.locator('[data-settings="sheet-field"][data-field="' + name + '"]');

    const writes: AnyJson[] = [];
    page.on('request', (event) => {
      if (event.method() !== 'POST' || !event.url().endsWith('/api')) return;
      try {
        const body = JSON.parse(event.postData() ?? '{}') as AnyJson;
        if (body.method === 'model-settings-update') writes.push(body);
      } catch {
        // 不是 JSON 的请求不管。
      }
    });

    await field('name').locator('input').fill('草稿名字');
    await field('name').locator('input').press('Tab');
    await field('contextWindow').locator('[data-settings="window"]').fill('888000');
    await field('contextWindow').locator('[data-settings="window"]').press('Tab');
    await field('maxTokens').locator('[data-settings="max-tokens"]').fill('244000');
    await field('maxTokens').locator('[data-settings="max-tokens"]').press('Tab');
    await sheet.locator('[data-settings="price-priceInput"]').fill('9.99');
    await sheet.locator('[data-settings="price-priceInput"]').press('Tab');
    await field('images').getByRole('radio', { name: '不能', exact: true }).click();

    // 完成只关单，不写。
    await expect(editor.locator('[data-settings="prefs-pending"]')).toContainText('模型设置改了 1 个模型');
    await sheet.locator('[data-settings="sheet-done"]').click();
    await expect(sheet).toHaveCount(0);
    expect(writes).toHaveLength(0);

    // 保存：一次写只带这 5 项，expected 是打开时读面的值。
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);
    expect(writes).toHaveLength(1);
    const write = writes[0]!;
    expect(write.connection).toBe('deepseek');
    expect(write.model).toBe('deepseek-flash');
    expect(write.by).toBe('you');
    expect(Object.keys(write.changes as AnyJson).sort()).toEqual([
      'contextWindow', 'images', 'maxTokens', 'name', 'priceInput',
    ]);
    expect((write.expected as AnyJson).contextWindow).toBe(before.contextWindow.value);
    expect((write.expected as AnyJson).maxTokens).toBe(before.maxTokens.value);
    expect((write.expected as AnyJson).name).toBe(before.name.value);
    expect((write.expected as AnyJson).images).toBe(before.images.value);
    expect((write.expected as AnyJson).priceInput).toBe(before.price.input.value);

    const saved = (await settingsOf()).resolvedModels.find(
      (row: AnyJson) => row.connection === 'deepseek' && row.model === 'deepseek-flash',
    ).resolution;
    expect(saved.contextWindow).toEqual({ value: 888_000, source: 'user' });
    expect(saved.maxTokens).toEqual({ value: 244_000, source: 'user' });
    expect(saved.name).toEqual({ value: '草稿名字', source: 'user' });
    expect(saved.price.input).toEqual({ value: 9.99, source: 'user' });
    expect(saved.images).toEqual({ value: false, source: 'user' });

    // 重新打开：有覆盖的项有恢复成目录的…；恢复只写 null，读面回目录值。
    const reopened = await openEditor(page, 'deepseek');
    await reopened.locator('[data-settings="row-settings"][data-model="deepseek-flash"]').click();
    const sheetAgain = page.locator('[data-settings="model-sheet"]');
    const fieldAgain = (name: string) => sheetAgain.locator('[data-settings="sheet-field"][data-field="' + name + '"]');
    await expect(fieldAgain('contextWindow').locator('[data-settings="restore"]')).toContainText('恢复成目录的');
    await expect(fieldAgain('name').locator('[data-settings="restore"]')).toContainText('恢复成目录的');
    await fieldAgain('contextWindow').locator('[data-settings="restore"]').click();
    await fieldAgain('name').locator('[data-settings="restore"]').click();
    await sheetAgain.locator('[data-settings="sheet-done"]').click();
    const writesBeforeRestore = writes.length;
    await reopened.getByRole('button', { name: '保存', exact: true }).click();
    await expect(reopened).toHaveCount(0);
    expect(writes.length).toBe(writesBeforeRestore + 1);
    const restoreWrite = writes[writes.length - 1]!;
    expect(restoreWrite.changes).toEqual({ name: null, contextWindow: null });
    const restored = (await settingsOf()).resolvedModels.find(
      (row: AnyJson) => row.connection === 'deepseek' && row.model === 'deepseek-flash',
    ).resolution;
    expect(restored.contextWindow.source).not.toBe('user');
    expect(restored.name.source).not.toBe('user');
    expect(restored.contextWindow.value).toBeGreaterThan(888_000);
  } finally {
    await page.close().catch(() => {});
    await fixture.close();
  }
});


test('M3.1-Flash 真内核：目录来源、窗口改到 1,000 出先压缩、下一轮真先压缩', async ({ page, request }) => {
  test.setTimeout(300_000);
  const fixture = await startKernelFixture({ t135HighContext: true });
  try {
    const minimax = await apiPost(request, fixture, {
      method: 'connection-save',
      id: 'minimax-cn',
      name: 'MiniMax（国内站）',
      model: 'MiniMax-M3.1-Flash',
      endpoint: fixture.fakeEndpoint,
      apiKey: 'test-key',
      preset: 'minimax-cn',
      models: [{ id: 'MiniMax-M3.1-Flash' }],
    });
    expect(minimax.ok()).toBe(true);
    const selected = await apiPost(request, fixture, {
      method: 'session-model-select',
      connection: 'minimax-cn',
      model: 'MiniMax-M3.1-Flash',
      effortWanted: 'low',
    });
    expect(selected.ok()).toBe(true);

    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.locator('[data-kind="model-picker"]')).toContainText(/MiniMax-M3.1-Flash/, {
      timeout: 30_000,
    });
    await page.getByPlaceholder('和 Kind 说…').fill('先把上下文撑起来');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await expect(page.getByText('（T007 e2e 假回放）').last()).toBeVisible({ timeout: 60_000 });

    let used = 0;
    await expect
      .poll(async () => {
        const response = await apiPost(request, fixture, { method: 'status' });
        const json = (await response.json()) as { stats?: { contextUsed?: number } };
        used = json.stats?.contextUsed ?? 0;
        return used;
      }, { timeout: 30_000 })
      .toBeGreaterThan(1000);

    await openModelSettings(page, fixture);
    const editor = await openEditor(page, 'minimax-cn');
    await editor.locator('[data-settings="row-settings"][data-model="MiniMax-M3.1-Flash"]').click();
    const sheet = page.locator('[data-settings="model-sheet"]');
    // DoD14：M3.1-Flash 设置面板每项来源是「目录」；没有价格的格写「没有价格」。
    const tags = await sheet.locator('[data-settings="source"]').allTextContents();
    expect(tags.length).toBeGreaterThan(6);
    for (const tag of tags) expect(['目录', '没有价格']).toContain(tag.trim());
    await expect(sheet.locator('[data-settings="think-kind"]')).toHaveValue('effort');

    // 窗口改到 1,000（小于已用）：出现「比这段对话已用的 N 小，下一轮发之前先压缩」。
    const windowInput = sheet.locator('[data-settings="sheet-field"][data-field="contextWindow"] [data-settings="window"]');
    await windowInput.fill('1000');
    await windowInput.press('Tab');
    await expect(sheet.locator('[data-settings="window-warn"]')).toContainText('比这段对话已用的');
    await expect(sheet.locator('[data-settings="window-warn"]')).toContainText('小，下一轮发之前先压缩');
    await sheet.locator('[data-settings="sheet-done"]').click();
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);

    const afterSave = await apiPost(request, fixture, { method: 'model-settings' });
    const saved = ((await afterSave.json()) as AnyJson).resolvedModels.find(
      (row: AnyJson) => row.connection === 'minimax-cn' && row.model === 'MiniMax-M3.1-Flash',
    ).resolution;
    expect(saved.contextWindow).toEqual({ value: 1000, source: 'user' });

    // 下一轮：真内核先压缩再发；顺序 step/start → compaction/start → assistant/message。
    await page.goto(urlOf(fixture, '#kind'));
    await page.getByPlaceholder('和 Kind 说…').fill('再发一条');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    type FollowEvent = { type: string; seq: number; data: { turn?: number } };
    let events: FollowEvent[] = [];
    await expect
      .poll(async () => {
        const response = await apiPost(request, fixture, { method: 'follow', lastSeq: 0 });
        events = ((await response.json()) as { events?: FollowEvent[] }).events ?? [];
        return events.some((event) => event.type === 'turn/end' && event.data.turn === 2);
      }, { timeout: 120_000 })
      .toBe(true);
    const start = events.find((event) => event.type === 'turn/start' && event.data.turn === 2);
    const end = events.find((event) => event.type === 'turn/end' && event.data.turn === 2);
    expect(start, '第二轮 turn/start').toBeTruthy();
    expect(end, '第二轮 turn/end').toBeTruthy();
    const within = events.filter((event) => event.seq > start!.seq && event.seq <= end!.seq);
    const stepStart = within.find((event) => event.type === 'step/start');
    const compaction = within.find((event) => event.type === 'compaction/start');
    const assistant = within.find((event) => event.type === 'assistant/message');
    expect(stepStart).toBeTruthy();
    expect(compaction).toBeTruthy();
    expect(assistant).toBeTruthy();
    expect(stepStart!.seq).toBeLessThan(compaction!.seq);
    expect(compaction!.seq).toBeLessThan(assistant!.seq);
    expect(
      within.filter((event) => event.seq < compaction!.seq && event.type === 'assistant/message'),
      '压缩前没有 assistant/message',
    ).toHaveLength(0);

    // 压缩请求真的发到假厂商，且用的是这段对话的 M3.1-Flash。
    const replay = await request.get(fixture.fakeEndpoint + '/__replay/requests');
    const bodies = ((await replay.json()) as { requests?: AnyJson[] }).requests ?? [];
    const compactionBody = bodies.find((body) => JSON.stringify(body).includes('compaction engine'));
    expect(compactionBody, '压缩请求要发到假厂商').toBeTruthy();
    expect(compactionBody!.model).toBe('MiniMax-M3.1-Flash');
  } finally {
    await page.close().catch(() => {});
    await fixture.close();
  }
});


test('M3.1-Flash 真内核：测试按钮回思考 token 和用时，测的是草稿当前值', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t135TestReasoning: true });
  try {
    const minimax = await apiPost(request, fixture, {
      method: 'connection-save',
      id: 'minimax-cn',
      name: 'MiniMax（国内站）',
      model: 'MiniMax-M3.1-Flash',
      endpoint: fixture.fakeEndpoint,
      apiKey: 'test-key',
      preset: 'minimax-cn',
      models: [{ id: 'MiniMax-M3.1-Flash' }],
    });
    expect(minimax.ok()).toBe(true);
    const selected = await apiPost(request, fixture, {
      method: 'session-model-select',
      connection: 'minimax-cn',
      model: 'MiniMax-M3.1-Flash',
      effortWanted: 'low',
    });
    expect(selected.ok()).toBe(true);

    await openModelSettings(page, fixture);
    const editor = await openEditor(page, 'minimax-cn');
    await editor.locator('[data-settings="row-settings"][data-model="MiniMax-M3.1-Flash"]').click();
    const sheet = page.locator('[data-settings="model-sheet"]');
    await expect(sheet.locator('[data-settings="test"]')).toBeEnabled();
    const testEffort = sheet.locator('[data-settings="test-effort"]');
    expect(await testEffort.locator('option').count()).toBeGreaterThan(0);
    await testEffort.selectOption('low');
    await sheet.locator('[data-settings="test"]').click();
    await expect(sheet.locator('[data-settings="test-result"]')).toContainText('思考 3 token', {
      timeout: 30_000,
    });
    await expect(sheet.locator('[data-settings="test-result"]')).toContainText('秒');
    const testRequest = await fixture.lastRequest();
    expect(testRequest?.model).toBe('MiniMax-M3.1-Flash');
  } finally {
    await page.close().catch(() => {});
    await fixture.close();
  }
});

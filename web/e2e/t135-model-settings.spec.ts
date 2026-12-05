import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * 设置 › 模型：连接卡摘要、每模型设置单、草稿保存与冲突、测试、Kind 卡。
 * 页面只显示读面给的值/来源/恢复值；这里故意改读面，让页面没机会自己算。
 */

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

async function openModelSettings(page: Page, fixture: KernelFixture) {
  await page.goto(urlOf(fixture, '#settings:model'));
  await expect(page.locator('[data-settings="model"]')).toBeVisible({ timeout: 30_000 });
}

async function openEditor(
  page: Page,
  connection: string,
  ready = '[data-settings="row-settings"]',
) {
  const row = page.locator('[data-connection="' + connection + '"]');
  await expect(row).toBeVisible({ timeout: 30_000 });
  await row.getByRole('button', { name: '编辑', exact: true }).click();
  const editor = page.locator('[data-settings="editor"]');
  await expect(editor).toBeVisible();
  const catalog = editor.getByRole('button', { name: '自定义设置', exact: true });
  if ((await catalog.getAttribute('aria-expanded')) !== 'true') await catalog.click();
  await expect(editor.locator(ready).first()).toBeVisible({
    timeout: 20_000,
  });
  return editor;
}

async function modelSettings(fixture: KernelFixture, request: APIRequestContext) {
  const response = await apiPost(request, fixture, { method: 'model-settings' });
  return (await response.json()) as {
    resolvedModels?: {
      connection: string;
      model: string;
      resolution: {
        contextWindow: { value: number; source: string };
        maxTokens: { value: number; source: string };
        name: { value: string; source: string };
        reasoning: { kind: string; source: string };
        effortTable: { edited: number; source: string; variants: { name: string; body: unknown }[] };
        by?: Record<string, string>;
      };
    }[];
  };
}

function resolved(res: Awaited<ReturnType<typeof modelSettings>>, connection: string, model: string) {
  const row = (res.resolvedModels ?? []).find(
    (item) => item.connection === connection && item.model === model,
  );
  expect(row, connection + '/' + model + ' 要在读面里').toBeTruthy();
  return row!;
}

test('连接卡摘要读读面；设置单的来源/恢复/档位表恢复也从读面来', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  try {
    // 连接行先存一个和读面不同的窗口：页面若拿 ModelRow 拼摘要就会露馅。
    const update = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: fixture.fakeEndpoint,
      model: 'deepseek-flash',
      models: [{ id: 'deepseek-flash', contextWindow: 123456 }],
    });
    expect(update.ok()).toBe(true);

    // 故意把读数面的窗口改掉，ModelRow.contextWindow 仍是 123456。
    await page.route('**/api', async (route) => {
      let call: { method?: string } = {};
      try {
        call = JSON.parse(route.request().postData() ?? '{}') as typeof call;
      } catch {
        call = {};
      }
      if (call.method !== 'model-settings') {
        await route.continue();
        return;
      }
      const response = await route.fetch();
      const json = (await response.json()) as {
        resolvedModels?: { connection: string; model: string; resolution: { contextWindow: { value: number } } }[];
      };
      for (const row of json.resolvedModels ?? []) {
        if (row.connection === 'deepseek' && row.model === 'deepseek-flash') {
          row.resolution.contextWindow.value = 777000;
        }
      }
      await route.fulfill({ response, json });
    });

    await openModelSettings(page, fixture);
    const editor = await openEditor(page, 'deepseek');
    // 连接卡只留 ID、摘要和屏蔽：表头照原型，旧五列和价格弹层都不在。
    await expect(editor.getByText('设置（点开改）')).toBeVisible();
    await expect(editor.locator('[data-settings="model-price"]')).toHaveCount(0);
    await expect(editor.locator('[data-settings="model-input"]')).toHaveCount(0);
    await expect(editor.locator('[data-settings="price-help"]')).toHaveCount(0);
    const summary = editor.locator('[data-settings="row-settings"][data-model="deepseek-flash"]');
    await expect(summary).toContainText('777k 窗口');
    await expect(summary).not.toContainText('123k 窗口');
    // 读面里 contextWindow 是用户改的：摘要按钮上写「改了 N 项」。
    await expect(summary).toContainText('改了 1 项');
    await summary.click();

    const sheet = page.locator('[data-settings="model-sheet"]');
    await expect(sheet).toBeVisible();
    const windowField = sheet.locator('[data-settings="sheet-field"][data-field="contextWindow"]');
    await expect(windowField.locator('input')).toHaveValue('777000');
    await expect(windowField.locator('[data-settings="source"]')).toHaveText('你改的');
    await expect(windowField.locator('[data-settings="restore"]')).toContainText('恢复成目录的 1049k');

    // 每项有来源标签；档数来自读面。
    expect(await sheet.locator('[data-settings="source"]').count()).toBeGreaterThan(6);
    const tableField = sheet.locator('[data-settings="sheet-field"][data-field="effortTable"]');
    await expect(tableField.locator('[data-settings="effort-edited"]')).toContainText('改了 0 档');

    // 加一档 huge，带自己的请求体；完成只关单。
    await tableField.locator('[data-settings="variant-add"]').click();
    const variantEdit = tableField.locator('[data-settings="variant-edit"]');
    await variantEdit.locator('input').first().fill('huge');
    await variantEdit.locator('textarea').first().fill('{"thinking":{"type":"enabled","budget_tokens":40000}}');
    await variantEdit.getByRole('button', { name: '好', exact: true }).click();
    await expect(tableField.locator('[data-settings="variant-row"][data-variant="huge"]')).toBeVisible();
    await expect(editor.locator('[data-settings="prefs-pending"]')).toContainText('改了 1 个模型');
    await sheet.locator('[data-settings="sheet-done"]').click();
    await expect(sheet).toHaveCount(0);

    const untouched = await modelSettings(fixture, request);
    expect(resolved(untouched, 'deepseek', 'deepseek-flash').resolution.effortTable.edited).toBe(0);

    // 保存后才写；重新打开读面里 edited=1。
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);
    const saved = await modelSettings(fixture, request);
    expect(resolved(saved, 'deepseek', 'deepseek-flash').resolution.effortTable.edited).toBe(1);

    const reopened = await openEditor(page, 'deepseek');
    await reopened.locator('[data-settings="row-settings"][data-model="deepseek-flash"]').click();
    const tableAgain = page
      .locator('[data-settings="model-sheet"] [data-settings="sheet-field"][data-field="effortTable"]');
    await expect(tableAgain.locator('[data-settings="effort-edited"]')).toContainText('改了 1 档');
    await expect(tableAgain.locator('[data-settings="variant-row"][data-variant="huge"]')).toBeVisible();
    await expect(tableAgain.locator('[data-settings="source"]')).toHaveText('你改的');

    // 恢复目录的档位表：写入 null，读面回到 edited=0、huge 没了。
    await tableAgain.locator('[data-settings="restore"]').click();
    await page.locator('[data-settings="model-sheet"] [data-settings="sheet-done"]').click();
    await reopened.getByRole('button', { name: '保存', exact: true }).click();
    await expect(reopened).toHaveCount(0);
    const restored = await modelSettings(fixture, request);
    const row = resolved(restored, 'deepseek', 'deepseek-flash');
    expect(row.resolution.effortTable.edited).toBe(0);
    expect(row.resolution.effortTable.variants.map((variant) => variant.name)).not.toContain('huge');
  } finally {
    await fixture.close();
  }
});

test('保存只发草稿里动过的项；Kind 改过的项不写，其他项照写', async ({ page, request }) => {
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

    await openModelSettings(page, fixture);
    const editor = await openEditor(page, 'deepseek');
    await editor.locator('[data-settings="row-settings"][data-model="deepseek-flash"]').click();
    const sheet = page.locator('[data-settings="model-sheet"]');
    const windowInput = sheet.locator('[data-settings="sheet-field"][data-field="contextWindow"] input');
    const maxInput = sheet.locator('[data-settings="sheet-field"][data-field="maxTokens"] input');
    await windowInput.fill('500000');
    await windowInput.press('Tab');
    await maxInput.fill('32000');
    await maxInput.press('Tab');
    await expect(editor.locator('[data-settings="prefs-pending"]')).toContainText('改了 1 个模型');

    // 完成只关单：读面还是目录值。
    await sheet.locator('[data-settings="sheet-done"]').click();
    const afterDone = await modelSettings(fixture, request);
    const beforeRow = resolved(afterDone, 'deepseek', 'deepseek-flash');
    expect(beforeRow.resolution.contextWindow.value).toBe(1_048_576);
    expect(beforeRow.resolution.maxTokens.value).toBe(256_000);

    // 卡片开着时，Kind 改了输出上限和显示名称；页面没碰名称。
    const kindWrite = await apiPost(request, fixture, {
      method: 'model-settings-update',
      connection: 'deepseek',
      model: 'deepseek-flash',
      requestId: 't135-kind-conflict',
      changes: { maxTokens: 30000, name: 'Kind 名字' },
      by: 'kind',
    });
    expect(kindWrite.ok()).toBe(true);

    const updates: Record<string, unknown>[] = [];
    page.on('request', (requestEvent) => {
      if (requestEvent.method() !== 'POST' || !requestEvent.url().endsWith('/api')) return;
      try {
        const body = JSON.parse(requestEvent.postData() ?? '{}') as { method?: string };
        if (body.method === 'model-settings-update') updates.push(body as Record<string, unknown>);
      } catch {
        // 不是 JSON 的请求不管。
      }
    });

    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor.locator('[data-settings="save-conflict"]')).toContainText(
      '没有存：输出上限已经变了',
    );

    const saved = await modelSettings(fixture, request);
    const row = resolved(saved, 'deepseek', 'deepseek-flash');
    expect(row.resolution.contextWindow.value).toBe(500_000);
    expect(row.resolution.maxTokens.value).toBe(30_000);
    expect(row.resolution.name.value).toBe('Kind 名字');
    expect(row.resolution.by?.contextWindow).toBe('you');
    expect(row.resolution.by?.maxTokens).toBe('kind');

    // 一次写、只带动过的两项，expected 是打开时的值；没动的模型不写。
    expect(updates).toHaveLength(1);
    const body = updates[0] as {
      connection: string;
      model: string;
      changes: Record<string, unknown>;
      expected: Record<string, unknown>;
      by?: string;
    };
    expect(body.connection).toBe('deepseek');
    expect(body.model).toBe('deepseek-flash');
    expect(Object.keys(body.changes).sort()).toEqual(['contextWindow', 'maxTokens']);
    expect(body.expected.contextWindow).toBe(1_048_576);
    expect(body.expected.maxTokens).toBe(256_000);
    expect(body.by).toBe('you');

    // 重新打开卡片/设置单：Kind 改的和自己改的标签分开显示。
    await editor.getByRole('button', { name: '取消', exact: true }).click();
    await expect(editor).toHaveCount(0);
    const reopened = await openEditor(page, 'deepseek');
    await reopened.locator('[data-settings="row-settings"][data-model="deepseek-flash"]').click();
    const reopenedSheet = page.locator('[data-settings="model-sheet"]');
    await expect(
      reopenedSheet
        .locator('[data-settings="sheet-field"][data-field="maxTokens"] [data-settings="source"]'),
    ).toHaveText('Kind 改的');
    await expect(
      reopenedSheet
        .locator('[data-settings="sheet-field"][data-field="contextWindow"] [data-settings="source"]'),
    ).toHaveText('你改的');
    await expect(
      reopenedSheet
        .locator('[data-settings="sheet-field"][data-field="name"] [data-settings="source"]'),
    ).toHaveText('Kind 改的');
  } finally {
    await fixture.close();
  }
});

test('窗口改到小于已用：设置单提示，下一轮真内核先压缩', async ({ page, request }) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ t135HighContext: true });
  try {
    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.locator('[data-kind="model-picker"]')).toContainText(/DeepSeek V4/, {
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
    const editor = await openEditor(page, 'deepseek');
    await editor.locator('[data-settings="row-settings"][data-model="deepseek-flash"]').click();
    const sheet = page.locator('[data-settings="model-sheet"]');
    const windowInput = sheet.locator('[data-settings="sheet-field"][data-field="contextWindow"] input');
    await windowInput.fill('1000');
    await windowInput.press('Tab');
    const warn = sheet.locator('[data-settings="window-warn"]');
    await expect(warn).toContainText('比这段对话已用的');
    await expect(warn).toContainText('小，下一轮发之前先压缩');
    await sheet.locator('[data-settings="sheet-done"]').click();
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);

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
      }, { timeout: 60_000 })
      .toBe(true);

    const start = events.find((event) => event.type === 'turn/start' && event.data.turn === 2);
    const end = events.find((event) => event.type === 'turn/end' && event.data.turn === 2);
    expect(start, '第二轮 turn/start').toBeTruthy();
    expect(end, '第二轮 turn/end').toBeTruthy();
    const within = events.filter(
      (event) => event.seq > start!.seq && event.seq <= end!.seq,
    );
    const stepStart = within.find((event) => event.type === 'step/start');
    const compaction = within.find((event) => event.type === 'compaction/start');
    const assistant = within.find((event) => event.type === 'assistant/message');
    expect(stepStart, 'step/start').toBeTruthy();
    expect(compaction, 'compaction/start').toBeTruthy();
    expect(assistant, 'assistant/message').toBeTruthy();
    expect(stepStart!.seq).toBeLessThan(compaction!.seq);
    expect(compaction!.seq).toBeLessThan(assistant!.seq);
    expect(
      within.filter((event) => event.seq < compaction!.seq && event.type === 'assistant/message'),
      '压缩前没有 assistant/message',
    ).toHaveLength(0);
  } finally {
    await fixture.close();
  }
});

test('思考类型换表：有改过的档先问；换了以后提示缓存失效', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  try {
    await openModelSettings(page, fixture);
    let editor = await openEditor(page, 'deepseek');
    await editor.locator('[data-settings="row-settings"][data-model="deepseek-flash"]').click();
    let sheet = page.locator('[data-settings="model-sheet"]');
    let table = sheet.locator('[data-settings="sheet-field"][data-field="effortTable"]');
    await table.locator('[data-settings="variant-add"]').click();
    let edit = table.locator('[data-settings="variant-edit"]');
    await edit.locator('input').first().fill('huge');
    await edit.locator('textarea').first().fill('{"thinking":{"type":"enabled","budget_tokens":40000}}');
    await edit.getByRole('button', { name: '好', exact: true }).click();
    await sheet.locator('[data-settings="sheet-done"]').click();
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);

    editor = await openEditor(page, 'deepseek');
    await editor.locator('[data-settings="row-settings"][data-model="deepseek-flash"]').click();
    sheet = page.locator('[data-settings="model-sheet"]');
    const thinkField = sheet.locator('[data-settings="sheet-field"][data-field="reasoningKind"]');
    const kind = thinkField.locator('[data-settings="think-kind"]');
    await kind.selectOption('toggle');
    const confirm = thinkField.locator('[data-settings="kind-confirm"]');
    await expect(confirm).toContainText('你改过的 1 档会被换掉');
    await confirm.getByRole('button', { name: '不换', exact: true }).click();
    await expect(confirm).toHaveCount(0);
    await expect(kind).toHaveValue('effort');

    await kind.selectOption('toggle');
    await thinkField.getByRole('button', { name: '换', exact: true }).click();
    await expect(kind).toHaveValue('toggle');
    await expect(sheet.locator('[data-settings="cache-note"]')).toContainText('下一轮消息缓存会失效');
    await expect(sheet.locator('[data-settings="variant-row"]')).toHaveCount(0);

    await sheet.locator('[data-settings="sheet-done"]').click();
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);
    const saved = await modelSettings(fixture, request);
    const row = resolved(saved, 'deepseek', 'deepseek-flash');
    expect(row.resolution.reasoning.kind).toBe('toggle');
    // 只开关的默认表就是开关两档；读面重生成，不是沿用用户改过的档。
    expect(row.resolution.effortTable.variants.map((variant) => variant.name)).toEqual([
      'none',
      'thinking',
    ]);
  } finally {
    await fixture.close();
  }
});

test('测试按钮：没有 key 时禁用并写提示', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  try {
    await apiPost(request, fixture, { method: 'connection-revoke', id: 'deepseek' });
    await openModelSettings(page, fixture);
    const editor = await openEditor(page, 'deepseek');
    await editor.locator('[data-settings="row-settings"][data-model="deepseek-flash"]').click();
    const sheet = page.locator('[data-settings="model-sheet"]');
    const testButton = sheet.locator('[data-settings="test"]');
    await expect(testButton).toBeVisible();
    await expect(testButton).toBeDisabled();
    await expect(sheet.locator('[data-settings="test-result"]')).toContainText(
      '先在上面存一把密钥才能测',
    );
  } finally {
    await fixture.close();
  }
});

test('测试按钮：有 key 时测草稿当前值；厂商没单列思考数就只报输出和原因', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  try {
    await openModelSettings(page, fixture);
    const editor = await openEditor(page, 'deepseek');
    await editor.locator('[data-settings="row-settings"][data-model="deepseek-flash"]').click();
    const sheet = page.locator('[data-settings="model-sheet"]');
    const maxInput = sheet.locator('[data-settings="sheet-field"][data-field="maxTokens"] input');
    await maxInput.fill('32000');
    await maxInput.press('Tab');
    await sheet.locator('[data-settings="test"]').click();
    await expect(sheet.locator('[data-settings="test-result"]')).toContainText(
      '输出 3 token，厂商没单独给思考数',
      { timeout: 30_000 },
    );
    await expect(sheet.locator('[data-settings="test-result"]')).not.toContainText('思考 3');
    await expect(sheet.locator('[data-settings="test-result"]')).toContainText('秒');
    const request = await fixture.lastRequest();
    expect(request?.max_tokens).toBe(32000);
  } finally {
    await fixture.close();
  }
});

test('测试按钮：厂商单独回思考数时报思考 token，不写「没单独给」', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t135TestReasoning: true });
  try {
    await openModelSettings(page, fixture);
    const editor = await openEditor(page, 'deepseek');
    await editor.locator('[data-settings="row-settings"][data-model="deepseek-flash"]').click();
    const sheet = page.locator('[data-settings="model-sheet"]');
    await sheet.locator('[data-settings="test"]').click();
    await expect(sheet.locator('[data-settings="test-result"]')).toContainText('思考 3 token', {
      timeout: 30_000,
    });
    await expect(sheet.locator('[data-settings="test-result"]')).toContainText('秒');
    await expect(sheet.locator('[data-settings="test-result"]')).not.toContainText(
      '厂商没单独给思考数',
    );
  } finally {
    await fixture.close();
  }
});

test('测试失败：显示厂商原文', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t135TestBad: true });
  try {
    await openModelSettings(page, fixture);
    const editor = await openEditor(page, 'deepseek');
    await editor.locator('[data-settings="row-settings"][data-model="deepseek-flash"]').click();
    const sheet = page.locator('[data-settings="model-sheet"]');
    await sheet.locator('[data-settings="test"]').click();
    await expect(sheet.locator('[data-settings="test-result"]')).toContainText(
      'max_tokens must be greater than thinking.budget_tokens',
      { timeout: 30_000 },
    );
  } finally {
    await fixture.close();
  }
});

test('目录来的 M3.1-Flash 标「目录」；借来的 M2.7 标「借别家同名」且只开关', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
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
    const relay = await apiPost(request, fixture, {
      method: 'connection-save',
      id: 'relay',
      name: '中转',
      model: 'MiniMax-M2.7',
      endpoint: fixture.fakeEndpoint + '/custom',
      apiKey: 'test-key',
      models: [{ id: 'MiniMax-M2.7' }],
    });
    expect(relay.ok()).toBe(true);

    await openModelSettings(page, fixture);
    let editor = await openEditor(page, 'minimax-cn');
    await editor.locator('[data-settings="row-settings"][data-model="MiniMax-M3.1-Flash"]').click();
    let sheet = page.locator('[data-settings="model-sheet"]');
    let windowField = sheet.locator('[data-settings="sheet-field"][data-field="contextWindow"]');
    await expect(windowField.locator('[data-settings="source"]')).toHaveText('目录');
    let tableField = sheet.locator('[data-settings="sheet-field"][data-field="effortTable"]');
    await expect(tableField.locator('[data-settings="source"]')).toHaveText('目录');
    let thinkField = sheet.locator('[data-settings="sheet-field"][data-field="reasoningKind"]');
    await expect(thinkField.locator('[data-settings="source"]')).toHaveText('目录');
    await expect(thinkField.locator('[data-settings="think-kind"]')).toHaveValue('effort');
    // 目录里有的每一项都标「目录」；缓存写没有价，单独写「没有价格」。
    const tags = await sheet.locator('[data-settings="source"]').allTextContents();
    expect(tags.length).toBeGreaterThan(6);
    for (const tag of tags) {
      expect(['目录', '没有价格']).toContain(tag.trim());
    }
    await sheet.locator('[data-settings="sheet-done"]').click();
    await editor.getByRole('button', { name: '取消', exact: true }).click();
    await expect(editor).toHaveCount(0);

    editor = await openEditor(page, 'relay');
    await editor.locator('[data-settings="row-settings"][data-model="MiniMax-M2.7"]').click();
    sheet = page.locator('[data-settings="model-sheet"]');
    windowField = sheet.locator('[data-settings="sheet-field"][data-field="contextWindow"]');
    await expect(windowField.locator('[data-settings="source"]')).toHaveText('借别家同名');
    thinkField = sheet.locator('[data-settings="sheet-field"][data-field="reasoningKind"]');
    await expect(thinkField.locator('[data-settings="source"]')).toHaveText('借别家同名');
    await expect(thinkField.locator('[data-settings="think-kind"]')).toHaveValue('toggle');
    tableField = sheet.locator('[data-settings="sheet-field"][data-field="effortTable"]');
    // 只开关的默认表是 none/thinking 两档，来源也标借来的。
    await expect(tableField.locator('[data-settings="variant-row"]')).toHaveCount(2);
    await expect(tableField.locator('[data-settings="variant-row"]').first()).toContainText('none');
    await expect(tableField.locator('[data-settings="source"]')).toHaveText('借别家同名');
  } finally {
    await fixture.close();
  }
});

test('读面没有这个模型：行上显示空状态，不拿 ModelRow 拼来源', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  try {
    await page.route('**/api', async (route) => {
      let call: { method?: string } = {};
      try {
        call = JSON.parse(route.request().postData() ?? '{}') as typeof call;
      } catch {
        call = {};
      }
      if (call.method !== 'model-settings') {
        await route.continue();
        return;
      }
      const response = await route.fetch();
      const json = (await response.json()) as { resolvedModels?: unknown[] };
      json.resolvedModels = [];
      await route.fulfill({ response, json });
    });
    await openModelSettings(page, fixture);
    const editor = await openEditor(
      page,
      'deepseek',
      '[data-settings="row-settings-empty"]',
    );
    await expect(editor.locator('[data-settings="row-settings-empty"]').first()).toContainText(
      '这一轮还没有取值',
    );
    await expect(editor.locator('[data-settings="row-settings"]')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

test('Kind 卡 1/3：显示改前改后和缓存；卡后表变了回「没有执行」；测试回结果', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t135ModelCards: true });
  try {
    const update = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: fixture.fakeEndpoint,
      model: 'deepseek-flash',
      models: [{ id: 'deepseek-flash' }, { id: 'deepseek-v4-pro' }],
    });
    expect(update.ok()).toBe(true);

    await page.goto(urlOf(fixture, '#kind'));
    await page.getByPlaceholder('和 Kind 说…').fill('给 v4 pro 加一档');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await expect(page.getByText('加档的卡在下面', { exact: false })).toBeVisible({
      timeout: 30_000,
    });
    const addCard = page.locator('[data-kind="confirm-card"][data-state="pending"]').filter({
      hasText: '加一档 huge',
    });
    await expect(addCard).toBeVisible();
    await expect(addCard).toContainText('Kind 提议，你点了才做');
    await expect(addCard).toContainText('给 DeepSeek V4 Pro 加一档 huge');
    const addFacts = addCard.locator('[data-kind="confirm-facts"]');
    await expect(addFacts).toContainText('档位');
    await expect(addFacts).toContainText('huge');
    await expect(addFacts).toContainText('思考预算 10,000，effort 写 huge');
    await expect(addFacts).toContainText('消息缓存');
    await expect(addFacts).not.toContainText('请求体');

    // 卡开着的时候表被改了：卡带着打开时的 expected，点的时候只回「已经变了」。
    const kindWrite = await apiPost(request, fixture, {
      method: 'model-settings-update',
      connection: 'deepseek',
      model: 'deepseek-v4-pro',
      requestId: 't135-card-table-changed',
      changes: { efforts: ['low', 'high', 'max', 'kind-level'] },
      by: 'kind',
    });
    expect(kindWrite.ok()).toBe(true);
    await addCard.locator('[data-action="card-confirm"]').click();
    await expect(page.getByText('没有执行：已经变了', { exact: false })).toBeVisible({
      timeout: 20_000,
    });
    const afterConflict = await modelSettings(fixture, request);
    expect(
      resolved(afterConflict, 'deepseek', 'deepseek-v4-pro').resolution.effortTable.variants.map(
        (variant) => variant.name,
      ),
    ).toContain('kind-level');

    // 一轮只能有一张卡：上一张卡决定完，再发第二条。
    await page.getByPlaceholder('和 Kind 说…').fill('测一下 v4 pro');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await expect(page.getByText('测试卡在下面', { exact: false })).toBeVisible({ timeout: 30_000 });
    const testCard = page.locator('[data-kind="confirm-card"][data-state="pending"]').filter({
      hasText: '测试 DeepSeek V4 Pro',
    });
    await expect(testCard).toBeVisible();
    await expect(testCard).toContainText('测试 DeepSeek V4 Pro 的 high 档');
    const testFacts = testCard.locator('[data-kind="confirm-facts"]');
    await expect(testFacts).toContainText('DeepSeek V4 Pro · DeepSeek');
    await expect(testFacts).toContainText('high');
    await expect(testFacts).toContainText('预算 24,000 token');
    await expect(testFacts).not.toContainText('deepseek / deepseek-v4-pro');
    await testCard.locator('[data-action="card-confirm"]').click();
    await expect(
      page.getByText('输出 37 token，厂商没单独给思考数', { exact: false }),
    ).toBeVisible({
      timeout: 30_000,
    });
    await expect(page.getByText('思考 37 token', { exact: false })).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

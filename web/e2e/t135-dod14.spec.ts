import { test, expect, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T135.13 页面收口：DoD14 证据。
 *
 * 页面只显示读面给的值/来源/恢复值：这里把 model-settings / memory-read /
 * monitor-snapshot / status 的读面改成和 ModelRow、目录、真实合计都不同的一组
 * 哨兵值，页面仍然显示哨兵值才算过（D181）。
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

async function closeEditor(editor: ReturnType<Page['locator']>) {
  await editor.getByRole('button', { name: '取消', exact: true }).click();
  await expect(editor).toHaveCount(0);
}

type AnyJson = Record<string, any>;

async function interceptApi(
  page: Page,
  handlers: Record<string, (json: AnyJson, call: AnyJson) => void>,
) {
  await page.route('**/api', async (route) => {
    let call: AnyJson = {};
    try {
      call = JSON.parse(route.request().postData() ?? '{}') as AnyJson;
    } catch {
      call = {};
    }
    const handler = typeof call.method === 'string' ? handlers[call.method] : undefined;
    if (!handler) {
      await route.continue();
      return;
    }
    const response = await route.fetch();
    const json = (await response.json()) as AnyJson;
    handler(json, call);
    await route.fulfill({ response, json });
  });
}

function variants(names: string[], source = 'catalog') {
  return {
    source,
    edited: 2,
    variants: names.map((name) => ({
      name,
      body: { marker: name },
      headers: { 'x-marker': name },
    })),
  };
}

function restoreOf() {
  return {
    name: { value: '恢复名', source: 'catalog' },
    contextWindow: { value: 1_049_000, source: 'catalog' },
    maxTokens: { value: 256_000, source: 'catalog' },
    priceInput: { value: 1.11, source: 'catalog' },
    priceOutput: { value: 2.22, source: 'catalog' },
    priceCacheRead: { value: 3.33, source: 'catalog' },
    priceCacheWrite: { value: 4.44, source: 'catalog' },
    images: { value: false, source: 'catalog' },
    reasoningKind: { kind: 'toggle', efforts: ['none', 'thinking'], source: 'catalog' },
    efforts: { kind: 'toggle', efforts: ['none', 'thinking'], source: 'catalog' },
    effortTable: {
      source: 'catalog',
      edited: 0,
      variants: [
        { name: 'none', body: {}, headers: {} },
        { name: 'thinking', body: {}, headers: {} },
      ],
    },
  };
}

function setSentinelResolution(row: AnyJson, opts: {
  name: string;
  window: number;
  maxTokens: number;
  sources: { name: string; window: string; maxTokens: string; images: string; reasoning: string; efforts: string };
  kinds?: string[];
  by?: Record<string, string>;
  withRestore?: boolean;
}) {
  const names = opts.kinds ?? ['sentinel-a', 'sentinel-b', 'sentinel-c', 'sentinel-d', 'sentinel-e'];
  row.resolution = {
    name: { value: opts.name, source: opts.sources.name },
    contextWindow: { value: opts.window, source: opts.sources.window },
    maxTokens: { value: opts.maxTokens, source: opts.sources.maxTokens },
    price: {
      input: { value: 11.5, source: 'user' },
      output: { value: 22.5, source: 'catalog' },
      cacheRead: { value: 33.5, source: 'catalog' },
      cacheWrite: { value: null, source: null },
    },
    images: { value: true, source: opts.sources.images },
    reasoning: { kind: 'effort', efforts: names, source: opts.sources.reasoning },
    effortTable: variants(names, opts.sources.efforts),
    by: opts.by,
  };
  if (opts.withRestore) row.restore = restoreOf();
}

test('设置模型 45 行 §1/§2：元素在场、读的就是 model-settings 的哨兵值（D181）', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  try {
    // 连接行先存一个和读面不同的窗口：页面若拿 ModelRow 拼摘要就会露馅。
    const update = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: fixture.fakeEndpoint,
      model: 'deepseek-flash',
      models: [
        { id: 'deepseek-flash', contextWindow: 123456 },
        { id: 'deepseek-v4-pro' },
      ],
    });
    expect(update.ok()).toBe(true);

    // 跟着厂商列表走的连接：验证 vendor-model-settings 小标签也能打开设置单。
    const vendor = await apiPost(request, fixture, {
      method: 'connection-save',
      id: 'ds-vendor',
      name: 'DeepSeek 厂商列表',
      model: 'deepseek-flash',
      endpoint: fixture.fakeEndpoint,
      apiKey: 'test-key',
      preset: 'deepseek',
      models: [],
    });
    expect(vendor.ok()).toBe(true);

    await interceptApi(page, {
      status: (json) => {
        json.stats = {
          ...(json.stats ?? {}),
          contextUsed: 999_999,
          contextWindow: 1_000_000,
          connection: 'deepseek',
          model: 'deepseek-flash',
          effortActual: 'sentinel-effort',
          effortWanted: 'sentinel-effort',
        };
      },
      'model-settings': (json) => {
        for (const row of json.resolvedModels ?? []) {
          if (row.connection === 'deepseek' && row.model === 'deepseek-flash') {
            setSentinelResolution(row, {
              name: '读面名字甲',
              window: 777_000,
              maxTokens: 555_000,
              sources: {
                name: 'user', window: 'user', maxTokens: 'user',
                images: 'default', reasoning: 'catalog', efforts: 'catalog',
              },
              by: { name: 'kind', contextWindow: 'kind', maxTokens: 'you' },
              withRestore: true,
            });
          } else if (row.connection === 'deepseek' && row.model === 'deepseek-v4-pro') {
            setSentinelResolution(row, {
              name: '读面名字乙',
              window: 888_000,
              maxTokens: 244_000,
              sources: {
                name: 'borrowed', window: 'borrowed', maxTokens: 'borrowed',
                images: 'borrowed', reasoning: 'borrowed', efforts: 'borrowed',
              },
              kinds: ['borrowed-a', 'borrowed-b'],
              withRestore: true,
            });
          } else if (row.connection === 'ds-vendor') {
            setSentinelResolution(row, {
              name: '厂商列表模型',
              window: 666_000,
              maxTokens: 333_000,
              sources: {
                name: 'catalog', window: 'catalog', maxTokens: 'catalog',
                images: 'catalog', reasoning: 'catalog', efforts: 'catalog',
              },
              kinds: ['catalog-a', 'catalog-b', 'catalog-c'],
              withRestore: true,
            });
          }
        }
        json.cacheInvalidation = {
          notice: '下一轮消息缓存会失效',
          fields: ['reasoningKind', 'effortTable'],
          models: [{ connection: 'deepseek', model: 'deepseek-flash', fields: ['reasoningKind', 'effortTable'] }],
        };
      },
    });

    await openModelSettings(page, fixture);

    // §1 row-settings：摘要读 RM 的窗口/输出/档数；ModelRow 的 123456 不出现。
    const editor = await openEditor(page, 'deepseek');
    const summary = editor.locator('[data-settings="row-settings"][data-model="deepseek-flash"]');
    await expect(summary).toContainText('读面名字甲');
    await expect(summary).toContainText('777k 窗口 · 555k 输出 · 5 档');
    await expect(summary).not.toContainText('123k');
    await expect(editor.locator('[data-settings="open-sheet"]')).toBeVisible();

    // §1 open-sheet + §2 sheet-model：搜索、一次展开一个。
    await editor.locator('[data-settings="open-sheet"]').click();
    let sheet = page.locator('[data-settings="model-sheet"]');
    await expect(sheet).toBeVisible();
    await expect(sheet.locator('[data-model="deepseek-flash"]')).toBeVisible();
    await expect(sheet.locator('[data-model="deepseek-v4-pro"]')).toBeVisible();
    await sheet.locator('[data-settings="sheet-search"]').fill('v4');
    await expect(sheet.locator('[data-model="deepseek-v4-pro"]')).toBeVisible();
    await expect(sheet.locator('[data-model="deepseek-flash"]')).toHaveCount(0);
    await sheet.locator('[data-settings="sheet-search"]').fill('');
    await sheet.locator('[data-model="deepseek-v4-pro"] button').first().click();
    await expect(sheet.locator('[data-model="deepseek-v4-pro"] button').first()).toHaveAttribute('aria-expanded', 'true');
    await sheet.locator('[data-model="deepseek-flash"] button').first().click();
    await expect(sheet.locator('[data-model="deepseek-v4-pro"] button').first()).toHaveAttribute('aria-expanded', 'false');
    await expect(sheet.locator('[data-model="deepseek-flash"] button').first()).toHaveAttribute('aria-expanded', 'true');
    await sheet.locator('[data-settings="sheet-done"]').click();
    await expect(sheet).toHaveCount(0);

    // §2 每个字段：值/来源/恢复文案都读 RM+restore。
    await summary.click();
    sheet = page.locator('[data-settings="model-sheet"]');
    const field = (name: string) => sheet.locator('[data-settings="sheet-field"][data-field="' + name + '"]');

    const nameField = field('name');
    await expect(nameField.locator('input')).toHaveValue('读面名字甲');
    await expect(nameField.locator('[data-settings="source"]')).toHaveText('Kind 改的');
    await expect(nameField.locator('[data-settings="restore"]')).toContainText('恢复成目录的 恢复名');

    const windowField = field('contextWindow');
    await expect(windowField.locator('[data-settings="window"]')).toHaveValue('777000');
    await expect(windowField.locator('[data-settings="source"]')).toHaveText('Kind 改的');
    await expect(windowField.locator('[data-settings="restore"]')).toContainText('恢复成目录的 1049k');
    // 当前对话的已用 999,999 大于草稿里的 777,000：窗口警告用 status 的 used。
    await expect(windowField.locator('[data-settings="window-warn"]')).toContainText('比这段对话已用的 1000k 小');

    const maxField = field('maxTokens');
    await expect(maxField.locator('[data-settings="max-tokens"]')).toHaveValue('555000');
    await expect(maxField.locator('[data-settings="source"]')).toHaveText('你改的');
    await expect(maxField.locator('[data-settings="restore"]')).toContainText('恢复成目录的 256k');

    // 价格四格：值、来源、恢复文案；没有价格的格写「没有价格」。
    await expect(sheet.locator('[data-settings="price-priceInput"]')).toHaveValue('11.5');
    await expect(sheet.locator('[data-settings="price-priceOutput"]')).toHaveValue('22.5');
    await expect(sheet.locator('[data-settings="price-priceCacheRead"]')).toHaveValue('33.5');
    await expect(sheet.locator('[data-settings="price-priceCacheWrite"]')).toHaveValue('');
    const priceSources = sheet.locator('[data-settings="price"] [data-settings="source"]');
    await expect(priceSources).toHaveText(['你改的', '目录', '目录', '没有价格']);
    await expect(field('priceInput').locator('[data-settings="restore"]')).toContainText('恢复成目录的价格 $1.11 / $2.22 / $3.33 / $4.44');

    const imagesField = field('images');
    await expect(imagesField.getByRole('radio', { name: '能', exact: true })).toHaveAttribute('aria-checked', 'true');
    await expect(imagesField.locator('[data-settings="source"]')).toHaveText('缺省');

    const think = field('reasoningKind');
    await expect(think.locator('[data-settings="think-kind"]')).toHaveValue('effort');
    await expect(think.locator('[data-settings="source"]')).toHaveText('目录');

    const table = field('effortTable');
    await expect(table.locator('[data-settings="source"]')).toHaveText('目录');
    await expect(table.locator('[data-settings="effort-edited"]')).toContainText('和目录比改了 2 档');
    await expect(table.locator('[data-settings="variant-row"]')).toHaveCount(5);
    await expect(table.locator('[data-settings="variant-row"]').first()).toHaveAttribute('data-variant', 'sentinel-a');
    await expect(table.locator('[data-settings="variant-row"]').last()).toHaveAttribute('data-variant', 'sentinel-e');
    // 读面 cacheInvalidation 里列了本模型：打开单就看到缓存提示。
    await expect(sheet.locator('[data-settings="cache-note"]')).toContainText('下一轮消息缓存会失效');
    await expect(sheet).toContainText('改完下一轮就用上，不用重启。');

    // §2 测试：有 key 时可用，档选项来自读面的 variants。
    await expect(sheet.locator('[data-settings="test"]')).toBeEnabled();
    const testEffort = sheet.locator('[data-settings="test-effort"]');
    await expect(testEffort.locator('option')).toHaveText(['sentinel-a', 'sentinel-b', 'sentinel-c', 'sentinel-d', 'sentinel-e']);

    await sheet.locator('[data-settings="sheet-done"]').click();
    await closeEditor(editor);

    // §1 vendor-model-settings：跟厂商列表走的小标签也能打开那个模型。
    const vendorEditor = await openEditor(page, 'ds-vendor', '[data-settings="vendor-model-settings"]');
    const chip = vendorEditor.locator('[data-settings="vendor-model-settings"]').first();
    await expect(chip).toBeVisible();
    await chip.click();
    const focused = page.locator('[data-settings="model-sheet"]');
    await expect(focused).toBeVisible();
    await expect(focused).toContainText('模型设置 ·');
    await focused.locator('[data-settings="sheet-done"]').click();
    await closeEditor(vendorEditor);
  } finally {
    await page.close().catch(() => {});
    await fixture.close();
  }
});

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


test('后台/看图 45 行 §3/§4：读 backgroundModels/visionModels/memory-read 的哨兵值，写对应命令', async ({ page, request }) => {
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
      endpoint: fixture.fakeEndpoint + '/relay',
      apiKey: 'test-key',
      models: [{ id: 'MiniMax-M2.7', input: ['text', 'image'] }],
    });
    expect(relay.ok()).toBe(true);
    const chain = await apiPost(request, fixture, {
      method: 'settings-update',
      visionModels: [
        { connection: 'deepseek', model: 'deepseek-flash' },
        { connection: 'relay', model: 'MiniMax-M2.7' },
      ],
    });
    expect(chain.ok()).toBe(true);

    await interceptApi(page, {
      'model-settings': (json) => {
        const rows = json.resolvedModels ?? [];
        for (const row of rows) {
          const name = row.connection + '/' + row.model;
          if (name === 'deepseek/deepseek-flash') {
            setSentinelResolution(row, {
              name: '对话模型哨兵', window: 777_000, maxTokens: 244_000,
              sources: { name: 'catalog', window: 'catalog', maxTokens: 'catalog', images: 'catalog', reasoning: 'catalog', efforts: 'catalog' },
              kinds: ['low', 'high'],
            });
          } else if (name === 'deepseek/deepseek-v4-pro') {
            setSentinelResolution(row, {
              name: '压缩候选哨兵', window: 888_000, maxTokens: 244_000,
              sources: { name: 'catalog', window: 'catalog', maxTokens: 'catalog', images: 'catalog', reasoning: 'catalog', efforts: 'catalog' },
              kinds: ['sentinel-high', 'sentinel-low'],
            });
          } else if (name === 'minimax-cn/MiniMax-M3.1-Flash') {
            setSentinelResolution(row, {
              name: '目录 M3.1 哨兵', window: 999_000, maxTokens: 244_000,
              sources: { name: 'catalog', window: 'catalog', maxTokens: 'catalog', images: 'catalog', reasoning: 'catalog', efforts: 'catalog' },
              kinds: ['m-low', 'm-medium', 'm-high'],
            });
          } else if (name === 'relay/MiniMax-M2.7') {
            setSentinelResolution(row, {
              name: '借来的 M2.7 哨兵', window: 666_000, maxTokens: 244_000,
              sources: { name: 'borrowed', window: 'borrowed', maxTokens: 'borrowed', images: 'borrowed', reasoning: 'borrowed', efforts: 'borrowed' },
              kinds: ['none', 'thinking'],
            });
            row.resolution.reasoning = { kind: 'none', efforts: [], source: 'borrowed' };
            row.resolution.effortTable = { source: 'borrowed', edited: 0, variants: [] };
          }
        }
        json.backgroundModels = {
          compaction: {
            mode: 'model', connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'sentinel-high',
            currentConnection: 'minimax-cn', currentModel: 'MiniMax-M3.1-Flash', currentEffort: 'sentinel-current',
            cacheNote: '这次用不上对话缓存', problem: null,
          },
          dream: {
            mode: 'model', connection: 'relay', model: 'MiniMax-M2.7', effort: 'toggle',
            currentConnection: 'relay', currentModel: 'MiniMax-M2.7', currentEffort: 'toggle',
            cacheNote: null, problem: null,
          },
        };
        json.visionModels = [
          { connection: 'deepseek', model: 'deepseek-flash', effort: 'high', maxTokens: 4096, effortSource: 'user', maxTokensSource: 'user' },
          { connection: 'relay', model: 'MiniMax-M2.7', effort: null, maxTokens: 1024, effortSource: 'default', maxTokensSource: 'default' },
        ];
      },
      'memory-read': (json) => {
        json.dream = {
          ...(json.dream ?? {}),
          enabled: true,
          intervalHours: 7,
          running: false,
          runs: [{
            id: 'sentinel-failed-run',
            startedAt: 1_797_000_000_000,
            endedAt: 1_797_000_001_000,
            outcome: 'failed',
            error: '哨兵厂商原文 400：budget 太大',
            model: 'MiniMax-M2.7',
            effort: 'toggle',
            costUsd: null,
            unpriced: false,
            reportJson: '',
            changes: [],
          }],
        };
      },
      status: (json) => {
        json.stats = {
          ...(json.stats ?? {}),
          contextUsed: 0,
          connection: 'deepseek',
          model: 'deepseek-flash',
        };
      },
    });

    await openModelSettings(page, fixture);
    const section = page.locator('[data-settings="background-models"]');
    const compact = section.locator('[data-settings="background-compact"]');
    const dream = section.locator('[data-settings="background-dream"]');

    // §3 压缩：指定一个，模型/档/缓存句都读 backgroundModels。
    await expect(compact.locator('[role="radio"]').filter({ hasText: '指定一个' })).toHaveAttribute('aria-checked', 'true');
    await expect(compact.locator('[data-settings="background-model"]')).toHaveValue('deepseek/deepseek-v4-pro');
    await expect(compact.locator('[data-settings="background-effort"]')).toHaveValue('sentinel-high');
    await expect(compact.locator('[data-settings="background-cache-note"]')).toContainText('这次用不上对话缓存');

    // §3 做梦：指定一个；失败行读 memory-read 的 runs[0] 原话/模型/时间。
    await expect(dream.locator('[role="radio"]').filter({ hasText: '指定一个' })).toHaveAttribute('aria-checked', 'true');
    await expect(dream.locator('[data-settings="background-model"]')).toHaveValue('relay/MiniMax-M2.7');
    const problem = dream.locator('[data-settings="background-problem"]');
    await expect(problem).toContainText('上次做梦没跑成');
    await expect(problem).toContainText('哨兵厂商原文 400：budget 太大');
    await expect(problem).toContainText('模型 MiniMax-M2.7');
    await expect(problem).toContainText('不会换别的模型顶上');
    await expect(dream.locator('[data-settings="dream-settings"]')).toContainText('每 7 小时一次');

    // §3 dream-link：跳到记忆 › 做梦。
    await section.locator('[data-settings="dream-link"]').click();
    await expect(page.locator('#mem-dream')).toBeVisible({ timeout: 20_000 });
    await openModelSettings(page, fixture);

    // §4 看图：档/上限/来源从 visionModels + RM 来；第二行不思考。
    const visionRows = page.locator('[data-settings="vision"] [data-kind="vision-model"]');
    await expect(visionRows).toHaveCount(2);
    const first = visionRows.first();
    await expect(first.locator('[data-kind="vision-effort"]')).toHaveValue('high');
    await expect(first.locator('[data-kind="vision-max-tokens"]')).toHaveValue('4,096');
    await expect(first.locator('[data-kind="vision-source"]')).toHaveText(['你改的', '你改的']);
    await expect(visionRows.nth(1).locator('[data-kind="vision-no-effort"]')).toHaveText('不思考，不带档');
    await expect(visionRows.nth(1).locator('[data-kind="vision-max-tokens"]')).toHaveValue('1,024');
    await expect(visionRows.nth(1).locator('[data-kind="vision-source"]')).toHaveText(['缺省']);

    // §3 写：改压缩模型当场发 background-models-update；改看图档/上限发 settings-update。
    const backgroundWrites: AnyJson[] = [];
    const settingsWrites: AnyJson[] = [];
    page.on('request', (event) => {
      if (event.method() !== 'POST' || !event.url().endsWith('/api')) return;
      try {
        const body = JSON.parse(event.postData() ?? '{}') as AnyJson;
        if (body.method === 'background-models-update') backgroundWrites.push(body);
        if (body.method === 'settings-update') settingsWrites.push(body);
      } catch {
        // 不是 JSON 的请求不管。
      }
    });

    const compactAgain = page.locator('[data-settings="background-compact"]');
    await compactAgain.locator('[data-settings="background-model"]').selectOption('deepseek/deepseek-flash');
    await expect.poll(() => backgroundWrites.length).toBeGreaterThan(0);
    const compactWrite = backgroundWrites.find((body) => body.compaction) as AnyJson;
    expect(compactWrite.compaction.mode).toBe('model');
    expect(compactWrite.compaction.connection).toBe('deepseek');
    expect(compactWrite.compaction.model).toBe('deepseek-flash');

    await first.locator('[data-kind="vision-effort"]').selectOption('low');
    await expect.poll(() => settingsWrites.length).toBeGreaterThan(0);
    const visionWrite = settingsWrites.find((body) => body.visionModels) as AnyJson;
    expect(visionWrite.visionModels[0]).toMatchObject({
      connection: 'deepseek', model: 'deepseek-flash', effort: 'low',
    });
  } finally {
    await page.close().catch(() => {});
    await fixture.close();
  }
});


test('监控/记忆 45 行 §5：做梦 KPI/柱/环/排行/卡/今天合计只读读面，金额和记忆同额（D181）', async ({ page }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  try {
    const today = new Date().toLocaleDateString('sv-SE');
    const now = Date.now();
    const dreamCost = 9.99;
    const totalCost = 12.34;
    const snapshot = {
      range: 'today', timezone: 'Asia/Shanghai', generatedAt: now,
      days: [{
        day: today, costUsd: totalCost, unpriced: 0, inputTokens: 1_000, outputTokens: 100,
        requests: 3, toolCalls: 1, commandCalls: 0,
        groups: [
          { projectId: null, label: 'Kind 对话', isDream: false, costUsd: 1.0, unpriced: 0 },
          { projectId: null, label: '做梦', isDream: true, usageKind: 'dream', costUsd: dreamCost, unpriced: 0 },
          { projectId: 'p-sentinel', label: '项目哨兵', isDream: false, costUsd: 1.35, unpriced: 0 },
        ],
      }],
      tasks: [], projects: [],
      models: [
        { key: 'kind-model', label: 'Kind 模型', isKind: true, isDream: false, requests: 2, inputTokens: 900, outputTokens: 80, cacheReadTokens: 0, cacheWriteTokens: 0, costUsd: 2.35, unpriced: false },
        { key: 'dream-model', label: '做梦模型', isKind: false, isDream: true, usageKind: 'dream', requests: 1, inputTokens: 100, outputTokens: 20, cacheReadTokens: 0, cacheWriteTokens: 0, costUsd: dreamCost, unpriced: false },
      ],
      tools: [], commands: [],
      rings: { costUsd: totalCost, unpriced: false, busyMs: 120_000, requestMs: 90_000, toolMs: 20_000, commandMs: 10_000, tokens: 1_100 },
      personalRings: { costUsd: 1.35, unpriced: false, busyMs: 60_000, requestMs: 40_000, toolMs: 10_000, commandMs: 0, tokens: 100 },
      projectRings: [],
      anomalies: [],
      running: { seats: 0, running: 0, queue: 0, anomalous: 0, tasks: [] },
      queue: [],
    };
    const runs = [
      { id: 'dream-latest', startedAt: now - 60_000, endedAt: now - 59_000, outcome: 'done', error: '', model: 'deepseek-flash', effort: 'high', costUsd: dreamCost, unpriced: false, reportJson: '', changes: [] },
      { id: 'dream-earlier', startedAt: now - 120_000, endedAt: now - 119_000, outcome: 'failed', error: '哨兵失败原文 429', model: 'MiniMax-M2.7', effort: 'toggle', costUsd: null, unpriced: false, reportJson: '', changes: [] },
    ];

    await interceptApi(page, {
      'monitor-snapshot': (json) => {
        Object.assign(json, snapshot);
      },
      'memory-read': (json) => {
        json.dream = {
          ...(json.dream ?? {}),
          enabled: true, intervalHours: 24, running: false,
          lastSuccessAt: now - 59_000,
          runs,
        };
      },
    });

    // §5 监控›消耗：KPI、每日柱、环、模型排行、做梦卡都读同一份 monitor-snapshot。
    await page.goto(urlOf(fixture, '#monitor?tab=cost'));
    await expect(page.locator('[data-tab="cost"]')).toBeVisible({ timeout: 30_000 });
    const spendKpi = page.locator('[data-kind="kpis"] [data-kind="kpi"]').filter({ hasText: '花费' });
    await expect(spendKpi).toContainText('其中 Kind 对话 $1.00 · 做梦 $9.99');
    await expect(page.locator('[data-kind="cost-daily"] [data-project-id="dream"]').first()).toBeVisible();
    await expect(page.locator('[data-kind="cost-daily"]')).toContainText('做梦');
    await expect(page.getByText('压缩、看图算进触发它的对话或任务').first()).toBeVisible();
    const moneyRing = page.locator('[data-kind="donut"]').filter({ hasText: '钱花在哪' });
    await expect(moneyRing).toContainText('做梦');
    const dreamRank = page.locator('[data-kind="rank-row"]').filter({ hasText: '做梦' });
    await expect(dreamRank).toContainText('$9.99');
    const dreamCard = page.locator('[data-kind="dream-card"]');
    await expect(dreamCard.locator('[data-kind="dream-card-cost"]')).toHaveText('$9.99');
    await expect(dreamCard).toContainText('最近 2 次记录');

    // §5 记忆›做梦：最新一次运行的花费和监控做梦卡同额；失败行原话。
    await dreamCard.click();
    await expect(page.locator('#mem-dream')).toBeVisible({ timeout: 20_000 });
    const runRows = page.locator('[data-kind="dream-run"]');
    await expect(runRows.first().locator('[data-kind="dream-run-cost"]')).toContainText('$9.99');
    await expect(runRows.first().locator('[data-kind="dream-run-model"]')).toContainText('deepseek-flash · high');
    await expect(
      page.locator('[data-kind="dream-run-error"]'),
    ).toHaveText('哨兵失败原文 429');

    // §5 实时›今天合计：读 MonitorDay.costUsd（已含做梦），不按分项再加一遍。
    await page.goto(urlOf(fixture, '#monitor?tab=live'));
    const total = page.locator('[data-kind="live-today-total"]');
    await expect(total).toBeVisible({ timeout: 30_000 });
    await expect(total).toContainText('今天花费合计');
    await expect(total).toContainText('$12.34');
    await expect(total).toContainText('含做梦一次');
    await expect(total).not.toContainText('$22.33');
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


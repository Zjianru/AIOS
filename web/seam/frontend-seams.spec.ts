import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from '../e2e/service-fixture';
import { startSeamProxy } from './seam-proxy';

/**
 * DoD14 前端接缝：页面读的就是读面字段，不自己算来源/档数/恢复值/金额。
 *
 * 做法：真 serve 托管页面并承载其它读面；在页面 ↔ 服务的 HTTP 边界上只替换测试点名的
 * 读面方法（model-settings / monitor-snapshot / memory-read / status），塞进与 ModelRow、
 * 目录、真实合计都不同的一组哨兵值。页面仍显示哨兵值才算过（D181）。
 *
 * 边界：这个目录不是 e2e 真内核证据；DoD14 的真内核读写证据在 web/e2e 的页面 spec 里，
 * 那些用例不用这里的替身、也不替换内核回包。
 */

type AnyJson = Record<string, any>;

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

async function startSeam(
  fixture: KernelFixture,
  handlers: Record<string, (json: AnyJson, call: AnyJson) => void>,
) {
  const proxy = await startSeamProxy(fixture.baseUrl, (method, json) => {
    const handler = handlers[method];
    if (!handler) return false;
    handler(json as AnyJson, { method });
    return true;
  });
  const routed: KernelFixture = { ...fixture, baseUrl: proxy.baseUrl };
  return { proxy, fixture: routed };
}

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

test('接缝 设置模型 §1/§2：摘要/设置单/测试档位读 model-settings 哨兵，不读 ModelRow', async ({ page, request }) => {
  test.setTimeout(180_000);
  const kernel = await startKernelFixture();
  let seam: Awaited<ReturnType<typeof startSeam>> | null = null;
  try {
    // 连接行先存一个和读面不同的窗口：页面若拿 ModelRow 拼摘要就会露馅。
    const update = await apiPost(request, kernel, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: kernel.fakeEndpoint,
      model: 'deepseek-flash',
      models: [
        { id: 'deepseek-flash', contextWindow: 123456 },
        { id: 'deepseek-v4-pro' },
      ],
    });
    expect(update.ok()).toBe(true);
    const vendor = await apiPost(request, kernel, {
      method: 'connection-save',
      id: 'ds-vendor',
      name: 'DeepSeek 厂商列表',
      model: 'deepseek-flash',
      endpoint: kernel.fakeEndpoint,
      apiKey: 'test-key',
      preset: 'deepseek',
      models: [],
    });
    expect(vendor.ok()).toBe(true);

    seam = await startSeam(kernel, {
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

    await openModelSettings(page, seam.fixture);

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

    await expect(sheet.locator('[data-settings="price-priceInput"]')).toHaveValue('11.5');
    await expect(sheet.locator('[data-settings="price-priceOutput"]')).toHaveValue('22.5');
    await expect(sheet.locator('[data-settings="price-priceCacheRead"]')).toHaveValue('33.5');
    await expect(sheet.locator('[data-settings="price-priceCacheWrite"]')).toHaveValue('');
    const priceSources = sheet.locator('[data-settings="price"] [data-settings="source"]');
    await expect(priceSources).toHaveText(['你改的', '目录', '没有价格', '目录']);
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
    await expect(sheet.locator('[data-settings="cache-note"]')).toContainText('下一轮消息缓存会失效');
    await expect(sheet).toContainText('改完下一轮就用上，不用重启。');

    await expect(sheet.locator('[data-settings="test"]')).toBeEnabled();
    const testEffort = sheet.locator('[data-settings="test-effort"]');
    await expect(testEffort.locator('option')).toHaveText(['sentinel-a', 'sentinel-b', 'sentinel-c', 'sentinel-d', 'sentinel-e']);

    await sheet.locator('[data-settings="sheet-done"]').click();
    await closeEditor(editor);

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
    if (seam) await seam.proxy.close();
    await kernel.close();
  }
});

test('接缝 后台/看图 §3/§4：读 backgroundModels/visionModels/memory-read 的哨兵值，写对应命令', async ({ page, request }) => {
  test.setTimeout(180_000);
  const kernel = await startKernelFixture();
  let seam: Awaited<ReturnType<typeof startSeam>> | null = null;
  try {
    const update = await apiPost(request, kernel, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: kernel.fakeEndpoint,
      model: 'deepseek-flash',
      models: [{ id: 'deepseek-flash' }, { id: 'deepseek-v4-pro' }],
    });
    expect(update.ok()).toBe(true);
    const minimax = await apiPost(request, kernel, {
      method: 'connection-save',
      id: 'minimax-cn',
      name: 'MiniMax（国内站）',
      model: 'MiniMax-M3.1-Flash',
      endpoint: kernel.fakeEndpoint,
      apiKey: 'test-key',
      preset: 'minimax-cn',
      models: [{ id: 'MiniMax-M3.1-Flash' }],
    });
    expect(minimax.ok()).toBe(true);
    const relay = await apiPost(request, kernel, {
      method: 'connection-save',
      id: 'relay',
      name: '中转',
      model: 'MiniMax-M2.7',
      endpoint: kernel.fakeEndpoint + '/relay',
      apiKey: 'test-key',
      models: [{ id: 'MiniMax-M2.7', input: ['text', 'image'] }],
    });
    expect(relay.ok()).toBe(true);
    const chain = await apiPost(request, kernel, {
      method: 'settings-update',
      visionModels: [
        { connection: 'deepseek', model: 'deepseek-flash' },
        { connection: 'relay', model: 'MiniMax-M2.7' },
      ],
    });
    expect(chain.ok()).toBe(true);

    seam = await startSeam(kernel, {
      'model-settings': (json) => {
        for (const row of json.resolvedModels ?? []) {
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

    await openModelSettings(page, seam.fixture);
    const section = page.locator('[data-settings="background-models"]');
    const compact = section.locator('[data-settings="background-compact"]');
    const dream = section.locator('[data-settings="background-dream"]');

    await expect(compact.locator('[role="radio"]').filter({ hasText: '指定一个' })).toHaveAttribute('aria-checked', 'true');
    await expect(compact.locator('[data-settings="background-model"]')).toHaveValue('deepseek/deepseek-v4-pro');
    await expect(compact.locator('[data-settings="background-effort"]')).toHaveValue('sentinel-high');
    await expect(compact.locator('[data-settings="background-cache-note"]')).toContainText('这次用不上对话缓存');

    await expect(dream.locator('[role="radio"]').filter({ hasText: '指定一个' })).toHaveAttribute('aria-checked', 'true');
    await expect(dream.locator('[data-settings="background-model"]')).toHaveValue('relay/MiniMax-M2.7');
    const problem = dream.locator('[data-settings="background-problem"]');
    await expect(problem).toContainText('上次做梦没跑成');
    await expect(problem).toContainText('哨兵厂商原文 400：budget 太大');
    await expect(problem).toContainText('模型 MiniMax-M2.7');
    await expect(problem).toContainText('不会换别的模型顶上');
    await expect(dream.locator('[data-settings="dream-settings"]')).toContainText('每 7 小时一次');

    await section.locator('[data-settings="dream-link"]').click();
    await expect(page.locator('#mem-dream')).toBeVisible({ timeout: 20_000 });
    await openModelSettings(page, seam.fixture);

    const visionRows = page.locator('[data-settings="vision"] [data-kind="vision-model"]');
    await expect(visionRows).toHaveCount(2);
    const first = visionRows.first();
    await expect(first.locator('[data-kind="vision-effort"]')).toHaveValue('high');
    await expect(first.locator('[data-kind="vision-max-tokens"]')).toHaveValue('4,096');
    await expect(first.locator('[data-kind="vision-source"]')).toHaveText(['你改的', '你改的']);
    await expect(visionRows.nth(1).locator('[data-kind="vision-no-effort"]')).toHaveText('不思考，不带档');
    await expect(visionRows.nth(1).locator('[data-kind="vision-max-tokens"]')).toHaveValue('1,024');
    await expect(visionRows.nth(1).locator('[data-kind="vision-source"]')).toHaveText(['缺省']);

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
    if (seam) await seam.proxy.close();
    await kernel.close();
  }
});

test('接缝 监控/记忆 §5：做梦 KPI/柱/环/排行/卡/今天合计只读读面，金额和记忆同额', async ({ page }) => {
  test.setTimeout(180_000);
  const kernel = await startKernelFixture();
  let seam: Awaited<ReturnType<typeof startSeam>> | null = null;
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

    seam = await startSeam(kernel, {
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

    await page.goto(urlOf(seam.fixture, '#monitor?tab=cost'));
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

    await dreamCard.click();
    await expect(page.locator('#mem-dream')).toBeVisible({ timeout: 20_000 });
    const runRows = page.locator('[data-kind="dream-run"]');
    await expect(runRows.first().locator('[data-kind="dream-run-cost"]')).toContainText('$9.99');
    await expect(runRows.first().locator('[data-kind="dream-run-model"]')).toContainText('deepseek-flash · high');
    await expect(page.locator('[data-kind="dream-run-error"]')).toHaveText('哨兵失败原文 429');

    await page.goto(urlOf(seam.fixture, '#monitor?tab=live'));
    const total = page.locator('[data-kind="live-today-total"]');
    await expect(total).toBeVisible({ timeout: 30_000 });
    await expect(total).toContainText('今天跑完的');
    await expect(total).toContainText('今天花费合计');
    await expect(total).toContainText('$12.34');
    await expect(total).not.toContainText('含做梦一次');
    await expect(total).toContainText('今天没有完成的任务。');
    await expect(total).not.toContainText('$22.33');
  } finally {
    await page.close().catch(() => {});
    if (seam) await seam.proxy.close();
    await kernel.close();
  }
});

/** 日柱几何：日容器、父容器、组间 gap、每组实际高度。 */
interface DailyGeometry {
  dayHeight: number;
  stackHeight: number;
  gap: number;
  bars: { key: string | null; height: number }[];
}

async function dailyGeometry(page: Page, day: string): Promise<DailyGeometry> {
  return page.evaluate((target) => {
    const dayElement = [...document.querySelectorAll('[data-kind="cost-day"]')].find(
      (element) => element.getAttribute('data-day') === target,
    );
    if (!dayElement) throw new Error('日柱不存在：' + target);
    const stack = dayElement.firstElementChild as HTMLElement | null;
    if (!stack) throw new Error('日柱父容器不存在：' + target);
    const style = getComputedStyle(stack);
    return {
      dayHeight: dayElement.getBoundingClientRect().height,
      stackHeight: stack.getBoundingClientRect().height,
      gap: Number.parseFloat(style.rowGap || style.gap || '0') || 0,
      bars: [...stack.children]
        .filter((element) => element.getAttribute('data-kind') === 'cost-bar-group')
        .map((element) => ({
          key: element.getAttribute('data-project-id'),
          height: element.getBoundingClientRect().height,
        })),
    };
  }, day);
}

test('接缝 监控 §5：改写回包的组金额/总量、2px gap、无价 + 和筛选单组', async ({ page }) => {
  test.setTimeout(180_000);
  const kernel = await startKernelFixture();
  let seam: Awaited<ReturnType<typeof startSeam>> | null = null;
  try {
    const today = new Date().toLocaleDateString('sv-SE');
    const now = Date.now();
    // 读面替身只改 monitor-snapshot；页面必须按组金额/当日总量消费，不自己重算。
    const snapshot = {
      range: 'today', timezone: 'Asia/Shanghai', generatedAt: now,
      days: [{
        day: today, costUsd: 0.15, unpriced: 1, inputTokens: 100, outputTokens: 10,
        requests: 3, toolCalls: 1, commandCalls: 0,
        groups: [
          { projectId: null, label: '个人', isDream: false, costUsd: 0.05, unpriced: 1 },
          { projectId: null, label: 'Kind 对话', isDream: false, costUsd: 0.0999, unpriced: 1 },
          // 一分钱的组也按真实比例画：不能靠 2px 最小高把它撑出父高。
          { projectId: null, label: '做梦', isDream: true, usageKind: 'dream', costUsd: 0.0001, unpriced: 1 },
          { projectId: null, label: '没价的事', isDream: false, costUsd: null, unpriced: 1 },
        ],
      }],
      tasks: [], projects: [],
      models: [], tools: [], commands: [],
      rings: { costUsd: 0.15, unpriced: true, busyMs: 0, requestMs: 0, toolMs: 0, commandMs: 0, tokens: 110 },
      personalRings: { costUsd: 0.05, unpriced: true, busyMs: 0, requestMs: 0, toolMs: 0, commandMs: 0, tokens: 0 },
      projectRings: [],
      anomalies: [], running: { seats: 0, running: 0, queue: 0, anomalous: 0, tasks: [] }, queue: [],
    };
    seam = await startSeam(kernel, {
      'monitor-snapshot': (json) => {
        Object.assign(json, snapshot);
      },
    });

    await page.goto(urlOf(seam.fixture, '#monitor?tab=cost'));
    await expect(page.locator('[data-tab="cost"]')).toBeVisible({ timeout: 30_000 });
    const spendKpi = page.locator('[data-kind="kpis"] [data-kind="kpi"]').filter({ hasText: '花费' });
    await expect(spendKpi, '当日总量照读面').toContainText('$0.150+');
    await expect(page.locator('[data-kind="cost-daily"]'), '轴上限照组总量').toContainText('$0.500');

    const dayBar = page.locator('[data-kind="cost-day"][data-day="' + today + '"]');
    await expect(dayBar.locator('[data-kind="cost-bar-group"]')).toHaveCount(3, { timeout: 10_000 });
    // 没价的组不进柱，只在有价柱之外留当天的「+」。
    await expect(dayBar.locator(':scope > span'), '没价的日仍标 +').toHaveText('+');

    const multi = await dailyGeometry(page, today);
    const available = multi.stackHeight - multi.gap * (multi.bars.length - 1);
    const heights = new Map(multi.bars.map((bar) => [bar.key, bar.height]));
    expect(Math.abs(multi.stackHeight - (multi.dayHeight * 0.15) / 0.5), '父高=容器×总量/轴').toBeLessThan(0.6);
    expect(multi.gap, '组间 gap=2px').toBeCloseTo(2, 1);
    expect(multi.bars.map((bar) => bar.key).sort()).toEqual(['dream', 'kind', 'personal']);
    expect(Math.abs(heights.get('personal')! - available * (0.05 / 0.15)), '个人段按金额比').toBeLessThan(0.6);
    expect(Math.abs(heights.get('kind')! - available * (0.0999 / 0.15)), 'Kind 段按金额比').toBeLessThan(0.6);
    expect(Math.abs(heights.get('dream')! - available * (0.0001 / 0.15)), '一分钱段按金额比').toBeLessThan(0.6);
    expect(heights.get('dream')!, '小段不靠 2px 最小高').toBeLessThan(0.1);
    const sum = multi.bars.reduce((total, bar) => total + bar.height, 0);
    expect(sum, '柱高合计不超父高').toBeLessThanOrEqual(multi.stackHeight + 0.01);
    expect(Math.abs(sum + multi.gap * (multi.bars.length - 1) - multi.stackHeight), '柱高+组间 gap=父高').toBeLessThan(0.6);
    console.log('SEAM_MONITOR_MULTI ' + JSON.stringify({ available, ...multi }));

    // 筛选：只剩一个组时也填满父高（父高按筛选后的当日总额）。
    await page.locator('[data-kind="monitor-project-tag"][data-project="personal"]').click();
    await expect(dayBar.locator('[data-kind="cost-bar-group"]')).toHaveCount(1, { timeout: 10_000 });
    const filtered = await dailyGeometry(page, today);
    expect(filtered.bars[0]!.key, '筛选后是 filter 组').toBe('filter');
    expect(Math.abs(filtered.bars[0]!.height - filtered.stackHeight), '筛选后单组填满父高').toBeLessThan(0.6);
    expect(Math.abs(filtered.stackHeight - (filtered.dayHeight * 0.05) / 0.5), '筛选后父高=容器×0.05/0.5').toBeLessThan(0.6);
    console.log('SEAM_MONITOR_FILTER ' + JSON.stringify(filtered));
  } finally {
    await page.close().catch(() => {});
    if (seam) await seam.proxy.close();
    await kernel.close();
  }
});

test('接缝 连接卡摘要/设置单：读面窗口 777k 与 ModelRow 123456 不同，页面显示 777k', async ({ page, request }) => {
  test.setTimeout(120_000);
  const kernel = await startKernelFixture();
  let seam: Awaited<ReturnType<typeof startSeam>> | null = null;
  try {
    const update = await apiPost(request, kernel, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: kernel.fakeEndpoint,
      model: 'deepseek-flash',
      models: [{ id: 'deepseek-flash', contextWindow: 123456 }],
    });
    expect(update.ok()).toBe(true);

    seam = await startSeam(kernel, {
      'model-settings': (json) => {
        for (const row of json.resolvedModels ?? []) {
          if (row.connection === 'deepseek' && row.model === 'deepseek-flash') {
            row.resolution.contextWindow.value = 777000;
          }
        }
      },
    });

    await openModelSettings(page, seam.fixture);
    const editor = await openEditor(page, 'deepseek');
    const summary = editor.locator('[data-settings="row-settings"][data-model="deepseek-flash"]');
    await expect(summary).toContainText('777k 窗口');
    await expect(summary).not.toContainText('123k 窗口');
    await expect(summary).toContainText('改了 1 项');
    await summary.click();

    const sheet = page.locator('[data-settings="model-sheet"]');
    const windowField = sheet.locator('[data-settings="sheet-field"][data-field="contextWindow"]');
    await expect(windowField.locator('input')).toHaveValue('777000');
    await expect(windowField.locator('[data-settings="source"]')).toHaveText('你改的');
    await expect(windowField.locator('[data-settings="restore"]')).toContainText('恢复成目录的 1049k');
  } finally {
    await page.close().catch(() => {});
    if (seam) await seam.proxy.close();
    await kernel.close();
  }
});

test('接缝 读面没有这个模型：行上显示空状态，不拿 ModelRow 拼来源', async ({ page }) => {
  test.setTimeout(120_000);
  const kernel = await startKernelFixture();
  let seam: Awaited<ReturnType<typeof startSeam>> | null = null;
  try {
    seam = await startSeam(kernel, {
      'model-settings': (json) => {
        json.resolvedModels = [];
      },
    });
    await openModelSettings(page, seam.fixture);
    const editor = await openEditor(page, 'deepseek', '[data-settings="row-settings-empty"]');
    await expect(editor.locator('[data-settings="row-settings-empty"]').first()).toContainText(
      '这一轮还没有取值',
    );
    await expect(editor.locator('[data-settings="row-settings"]')).toHaveCount(0);
  } finally {
    await page.close().catch(() => {});
    if (seam) await seam.proxy.close();
    await kernel.close();
  }
});

test('接缝 看图读面缺该模型的取值：显示空状态，不自拼档/上限', async ({ page, request }) => {
  test.setTimeout(120_000);
  const kernel = await startKernelFixture();
  let seam: Awaited<ReturnType<typeof startSeam>> | null = null;
  try {
    const update = await apiPost(request, kernel, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: kernel.fakeEndpoint,
      model: 'deepseek-flash',
      models: [{ id: 'deepseek-flash', input: ['text', 'image'] }, { id: 'deepseek-v4-pro', input: ['text', 'image'] }],
    });
    expect(update.ok()).toBe(true);
    const chain = await apiPost(request, kernel, {
      method: 'settings-update',
      visionModels: [{ connection: 'deepseek', model: 'deepseek-flash' }],
    });
    expect(chain.ok()).toBe(true);

    seam = await startSeam(kernel, {
      'model-settings': (json) => {
        json.resolvedModels = (json.resolvedModels ?? []).filter(
          (row: AnyJson) => !(row.connection === 'deepseek' && row.model === 'deepseek-flash'),
        );
      },
    });
    await openModelSettings(page, seam.fixture);
    const emptyRow = page.locator('[data-settings="vision"] [data-kind="vision-model"]').first();
    await expect(emptyRow.locator('[data-kind="vision-no-value"]')).toContainText('这一轮还没有取值');
    await expect(emptyRow.locator('[data-kind="vision-effort"]')).toHaveCount(0);
    await expect(emptyRow.locator('[data-kind="vision-max-tokens"]')).toHaveCount(0);
  } finally {
    await page.close().catch(() => {});
    if (seam) await seam.proxy.close();
    await kernel.close();
  }
});

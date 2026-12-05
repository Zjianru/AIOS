import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T135.14b F4（DoD1，spec:126）：设置页真实点「获取可用模型」→ 加 M4 → 选择器核五档。
 *
 * 目录用同一份真实 models.dev 截取（crates/model/tests/test_data/models.dev-20261204.json，
 * 2026-12-04 20:51 +08:00 截取，sha256 55fe02df…；起服务前作为 catalog 缓存写入数据目录，
 * 不拉网络）；厂商列表由本机回放（aios-replay 的 /v1/models）当隔离的厂商列表。
 * 页面走真实点击；内核回包不替换。
 * 既有网络来源证据另列：T135.1 真网络 smoke 与 t135.1-available-models.json。
 */

const CATALOG_SHA256 = '55fe02dfe9d72dfc5ac3683cba41434eb4e9233a1358b3371793378f7b6abfe4';
const M4_EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max'];

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

type ModelSettings = {
  settings?: { connections?: { id: string; models?: { id: string }[] }[] };
  resolvedModels?: {
    connection: string;
    model: string;
    resolution: {
      contextWindow: { value: number; source: string };
      maxTokens: { value: number; source: string };
      reasoning: { kind: string; efforts: string[]; source: string };
      effortTable: { variants: { name: string }[]; source: string };
      price: { input: { value: number | null; source: string | null } };
    };
  }[];
};

async function settingsOf(fixture: KernelFixture, request: APIRequestContext) {
  const response = await apiPost(request, fixture, { method: 'model-settings' });
  expect(response.ok()).toBe(true);
  return (await response.json()) as ModelSettings;
}

async function openMinimaxEditor(page: Page, fixture: KernelFixture) {
  await page.goto(urlOf(fixture, '#settings:model'));
  await expect(page.locator('[data-settings="model"]')).toBeVisible({ timeout: 30_000 });
  const row = page.locator('[data-connection="minimax-cn"]');
  await expect(row).toBeVisible({ timeout: 20_000 });
  await row.getByRole('button', { name: '编辑', exact: true }).click();
  const editor = page.locator('[data-settings="editor"]');
  await expect(editor).toBeVisible();
  const catalog = editor.getByRole('button', { name: '自定义设置', exact: true });
  if ((await catalog.getAttribute('aria-expanded')) !== 'true') await catalog.click();
  await expect(editor.getByRole('button', { name: '获取可用模型', exact: true })).toBeVisible({
    timeout: 20_000,
  });
  return editor;
}

test('真内核：设置页点「获取可用模型」加 M4，选择器出五档', async ({ page, request }) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({
    realCatalog: true,
    vendorModels: ['MiniMax-M4', 'MiniMax-M3.1-Flash'],
  });
  try {
    // 连接指向本机回放：厂商列表由它回，目录来自真实截取。
    const saved = await apiPost(request, fixture, {
      method: 'connection-save',
      id: 'minimax-cn',
      name: 'MiniMax（国内站）',
      model: 'MiniMax-M3.1-Flash',
      endpoint: fixture.fakeEndpoint,
      apiKey: 'test-key',
      preset: 'minimax-cn',
      models: [],
    });
    expect(saved.ok()).toBe(true);

    // 目录确实是那份截取：数据目录里的缓存字节 sha256 对上记录的截取。
    const catalogBytes = await readFile(path.join(fixture.dataDir, 'catalog', 'models-dev.json'));
    expect(createHash('sha256').update(catalogBytes).digest('hex')).toBe(CATALOG_SHA256);

    const editor = await openMinimaxEditor(page, fixture);
    await editor.getByRole('button', { name: '获取可用模型', exact: true }).click();
    const discover = editor.locator('[data-settings="discover"]');
    await expect(discover).toBeVisible({ timeout: 30_000 });

    // 目录里的 M4：1M 窗口（来自真实截取），选中后更新列表。
    const m4 = discover.locator('label', { hasText: 'MiniMax-M4' }).first();
    await expect(m4).toBeVisible({ timeout: 20_000 });
    await expect(m4).toContainText('1M');
    await m4.locator('input[type="checkbox"]').check();
    await editor.getByRole('button', { name: '更新列表', exact: true }).click();
    await expect(discover).toHaveCount(0);
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);

    // 内核读面：连接里有 M4，解析就是目录的五档、1M 窗口、262144 输出、目录价。
    const settings = await settingsOf(fixture, request);
    const connection = settings.settings?.connections?.find((item) => item.id === 'minimax-cn');
    expect(connection?.models?.some((model) => model.id === 'MiniMax-M4')).toBe(true);
    const row = settings.resolvedModels?.find(
      (item) => item.connection === 'minimax-cn' && item.model === 'MiniMax-M4',
    );
    expect(row, '读面要有 minimax-cn / MiniMax-M4').toBeTruthy();
    expect(row!.resolution.reasoning.kind).toBe('effort');
    expect(row!.resolution.reasoning.efforts).toEqual(M4_EFFORTS);
    expect(row!.resolution.effortTable.variants.map((variant) => variant.name)).toEqual(M4_EFFORTS);
    expect(row!.resolution.contextWindow.value).toBe(1_000_000);
    // 输出上限按 256k 硬顶收（resolve.rs 的 MAX_OUTPUT_LIMIT），目录里 M4 写的是 262144。
    expect(row!.resolution.maxTokens.value).toBe(256_000);
    expect(row!.resolution.price.input.value).toBeCloseTo(0.7491, 9);

    // 选择器：真实点开菜单、选 M4，再开一次核五档。有五个档按钮就说明没有走
    // 「这个模型不思考」的降级分支。
    await page.goto(urlOf(fixture, '#kind'));
    const picker = page.locator('[data-kind="model-picker"]');
    await expect(picker).toContainText(/DeepSeek/);
    await picker.click();
    const m4Item = page.getByRole('menuitem', { name: /MiniMax-M4/ });
    await expect(m4Item).toBeVisible({ timeout: 30_000 });
    await m4Item.click();
    await expect(picker).toContainText('MiniMax-M4', { timeout: 30_000 });

    // 选完这一项后菜单还在播关闭动画；在动画里再点触发器，这次打开会被吞掉，
    // 只留下一个正在退场的旧菜单（全量负载下这条曾在重跑里看到 0 个档按钮）。
    // 等旧菜单真正卸载再开下一次，不数固定时长。
    await expect(page.locator('[role="menu"]')).toHaveCount(0, { timeout: 10_000 });

    await picker.click();
    const effort = page.locator('[data-kind="effort"]');
    await expect(effort).toBeVisible({ timeout: 30_000 });
    await expect(effort.getByRole('button')).toHaveText(M4_EFFORTS);
  } finally {
    await fixture.close();
  }
});

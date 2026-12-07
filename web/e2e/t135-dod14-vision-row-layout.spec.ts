import path from 'node:path';
import { test, expect, type APIRequestContext, type Locator, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T135.14bn DoD14 看图已配置行窄栏：同一配置在 640/1440 下，连接名、测试按钮、
 * 输出上限和来源不重叠、不裁切，按钮可点；low/缺省与 none/high 的只读显示不变。
 * 真 serve + 假厂商回放，判据是真实页 DOM 的 bounding box，不是截图。
 */

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

const SHOT_DIR = process.env.T135_14BN_SHOT_DIR;

interface VisionRow {
  connection: string;
  model: string;
  maxTokens?: number | null;
  maxTokensSource?: string | null;
  effort?: string | null;
  effortSource?: string | null;
}

interface SettingsView {
  visionModels?: VisionRow[];
}

async function prepareVision(fixture: KernelFixture, request: APIRequestContext): Promise<void> {
  const connection = await apiPost(request, fixture, {
    method: 'connection-update',
    id: 'deepseek',
    endpoint: fixture.fakeEndpoint,
    model: 'deepseek-flash',
    models: [{ id: 'deepseek-flash', input: ['text', 'image'] }],
  });
  expect(connection.ok(), await connection.text()).toBe(true);

  const table = await apiPost(request, fixture, {
    method: 'model-settings-update',
    connection: 'deepseek',
    model: 'deepseek-flash',
    requestId: 't135-14bn-vision-row-layout',
    changes: { efforts: ['none', 'high'] },
  });
  expect(table.ok(), await table.text()).toBe(true);

  // 与 14bi 同一配置：档不写 = 缺省 low，上限写 4096 = 用户值。
  const chain = await apiPost(request, fixture, {
    method: 'settings-update',
    visionModels: [{ connection: 'deepseek', model: 'deepseek-flash', maxTokens: 4096 }],
  });
  expect(chain.ok(), await chain.text()).toBe(true);

  const settings = (await (await apiPost(request, fixture, { method: 'model-settings' })).json()) as SettingsView;
  expect(settings.visionModels?.[0]).toMatchObject({
    connection: 'deepseek', model: 'deepseek-flash', effort: 'low', effortSource: 'default',
    maxTokens: 4096, maxTokensSource: 'user',
  });
}

async function openVision(page: Page, fixture: KernelFixture): Promise<Locator> {
  await page.goto(urlOf(fixture, '#settings:model'));
  const row = page.locator('[data-settings="vision"] [data-kind="vision-model"]').first();
  await expect(row).toBeVisible({ timeout: 30_000 });
  return row;
}

interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
  right: number;
  bottom: number;
}

async function boxOf(locator: Locator, name: string): Promise<Box> {
  const box = await locator.boundingBox();
  expect(box, name + ' 应有 bounding box').not.toBeNull();
  const value = box as { x: number; y: number; width: number; height: number };
  return {
    x: value.x, y: value.y, width: value.width, height: value.height,
    right: value.x + value.width, bottom: value.y + value.height,
  };
}

/** 两块 box 的重叠面积；只是相邻、边贴边不算重叠。 */
function overlapArea(a: Box, b: Box): number {
  const width = Math.min(a.right, b.right) - Math.max(a.x, b.x);
  const height = Math.min(a.bottom, b.bottom) - Math.max(a.y, b.y);
  return width > 0 && height > 0 ? width * height : 0;
}

async function scrollMetrics(locator: Locator): Promise<{ scrollWidth: number; clientWidth: number }> {
  return locator.evaluate((element) => {
    const node = element as HTMLElement;
    return { scrollWidth: node.scrollWidth, clientWidth: node.clientWidth };
  });
}

/** 指定文字在元素内实际占的 box：可见的每一行都算，竖排/折行会改变宽高。 */
async function textBlockOf(locator: Locator, text: string) {
  return locator.evaluate((element, wanted) => {
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    const range = document.createRange();
    let found = false;
    let left = Number.POSITIVE_INFINITY;
    let top = Number.POSITIVE_INFINITY;
    let right = Number.NEGATIVE_INFINITY;
    let bottom = Number.NEGATIVE_INFINITY;
    let lines = 0;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if ((node.textContent ?? '').trim() !== wanted) continue;
      found = true;
      range.selectNodeContents(node);
      for (const rect of Array.from(range.getClientRects())) {
        if (rect.width === 0 || rect.height === 0) continue;
        lines += 1;
        left = Math.min(left, rect.left);
        top = Math.min(top, rect.top);
        right = Math.max(right, rect.right);
        bottom = Math.max(bottom, rect.bottom);
      }
    }
    return { found, lines, width: right - left, height: bottom - top, left, right };
  }, text);
}

/** 视口变化后等行内布局落地：行和全部后代的 box 连续两帧不变，且窗口已经是目标宽度。 */
async function waitForStableVisionRow(page: Page, width: number): Promise<void> {
  await page.evaluate(async (expected) => {
    const nextFrame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    const boxes = () => {
      if (window.innerWidth !== expected) return null;
      const row = document.querySelector('[data-settings="vision"] [data-kind="vision-model"]');
      if (!row) return null;
      return [row, ...row.querySelectorAll('*')].map((element) => {
        const rect = element.getBoundingClientRect();
        return [rect.x, rect.y, rect.width, rect.height];
      });
    };
    await document.fonts.ready;
    await nextFrame();
    let previous: string | null = null;
    for (let frame = 0; frame < 120; frame += 1) {
      await nextFrame();
      const current = boxes();
      if (current === null) {
        previous = null;
        continue;
      }
      const key = JSON.stringify(current);
      if (key === previous) return;
      previous = key;
    }
    throw new Error('看图行布局没有稳定到 ' + expected + 'px 宽');
  }, width);
}

async function checkWidth(page: Page, row: Locator, width: number): Promise<void> {
  await page.setViewportSize({ width, height: 1600 });
  await waitForStableVisionRow(page, width);

  const connection = row.getByText('DeepSeek · 先用', { exact: true });
  const testButton = row.getByRole('button', { name: '测试看图', exact: true });
  const maxTokens = row.locator('[data-kind="vision-max-tokens"]');
  const sources = row.locator('[data-kind="vision-source"]');
  const options = row.locator('[data-kind="vision-options"]');

  await expect(connection).toBeVisible();
  await expect(testButton).toBeVisible();
  await expect(maxTokens).toBeVisible();
  await expect(sources).toHaveCount(2);
  await expect(sources.nth(0)).toHaveText('缺省');
  await expect(sources.nth(1)).toHaveText('你改的');
  // 只读显示不变：当前档仍是缺省 low，可选档仍是 none/high；不把 low 压成 none。
  await expect(row.locator('[data-kind="vision-current-effort"]')).toHaveText('当前 low');
  await expect(row.locator('[data-kind="vision-effort"] option:enabled')).toHaveText(['none', 'high']);

  const boxes = {
    connection: await boxOf(connection, '连接名'),
    testButton: await boxOf(testButton, '测试按钮'),
    maxTokens: await boxOf(maxTokens, '输出上限'),
    sourceEffort: await boxOf(sources.nth(0), '档来源'),
    sourceMaxTokens: await boxOf(sources.nth(1), '上限来源'),
  };
  const optionsBox = await boxOf(options, '选项行');
  const optionScroll = await scrollMetrics(options);
  const inputScroll = await scrollMetrics(maxTokens);
  const labelText = await textBlockOf(row, '输出上限');

  console.log('GEOM ' + width + ' ' + JSON.stringify({ boxes, optionsBox, optionScroll, inputScroll, labelText }));

  // 1) 四个可读可操作的元素两两不重叠（连接名 × 测试按钮是最初的叠字处）。
  const names = Object.keys(boxes) as (keyof typeof boxes)[];
  for (let i = 0; i < names.length; i += 1) {
    for (let j = i + 1; j < names.length; j += 1) {
      expect(
        overlapArea(boxes[names[i]], boxes[names[j]]),
        width + ' 宽下 ' + names[i] + ' 与 ' + names[j] + ' 重叠',
      ).toBeLessThanOrEqual(0.25);
    }
  }

  // 2) 连接名与选项都在同一列内，不溢出到动作列。
  expect(boxes.connection.right, width + ' 宽下连接名溢出内容列').toBeLessThanOrEqual(optionsBox.right + 0.5);
  expect(boxes.connection.x, width + ' 宽下连接名跑出内容列').toBeGreaterThanOrEqual(optionsBox.x - 0.5);

  // 3) 不裁切：选项行与输出上限输入框的滚动宽度不超过可见宽度。
  expect(optionScroll.scrollWidth, width + ' 宽下选项行被裁切').toBeLessThanOrEqual(optionScroll.clientWidth + 1);
  expect(inputScroll.scrollWidth, width + ' 宽下输出上限被裁切').toBeLessThanOrEqual(inputScroll.clientWidth + 1);

  // 4) 竖排叠字：来源标签与「输出上限」四个字都保持横排（宽 > 高）。
  for (const [name, box] of [['档来源', boxes.sourceEffort], ['上限来源', boxes.sourceMaxTokens]] as const) {
    expect(box.width, width + ' 宽下 ' + name + ' 竖排').toBeGreaterThan(box.height);
  }
  expect(labelText.found, width + ' 宽下找不到输出上限标签文字').toBe(true);
  expect(labelText.width, width + ' 宽下「输出上限」竖排').toBeGreaterThan(labelText.height);

  if (SHOT_DIR) {
    await page.locator('[data-settings="vision"]').screenshot({
      path: path.join(SHOT_DIR, 'settings-vision-' + width + '.png'),
    });
  }

  // 5) 可操作：按钮没被别的元素盖住，点了真能测（每个宽度都从 idle 点成 ok）。
  await expect(testButton).toBeEnabled();
  await testButton.click();
  await expect(row).toHaveAttribute('data-test-state', 'ok', { timeout: 60_000 });
}

test('看图已配置行：同一配置 640/1440 连接名、测试按钮、输出上限、来源不重叠不裁切且可操作', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  try {
    await prepareVision(fixture, request);
    await page.setViewportSize({ width: 640, height: 1600 });
    const row = await openVision(page, fixture);
    await checkWidth(page, row, 640);
    // 640 点过「测试看图」后按钮改名成「重新测试」；刷新回到 idle，1440 用同一份配置再走一遍。
    await page.reload();
    await checkWidth(page, row, 1440);
  } finally {
    await page.close().catch(() => {});
    await fixture.close();
  }
});

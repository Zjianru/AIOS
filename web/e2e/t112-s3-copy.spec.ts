import { test, expect } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

/**
 * T112.S3：上次查看删除后的页面、输入框占位、联网未开文案、token 原数/失焦、
 * 服务商能力标签（真 serve + 真内核，模型层用 aios-replay）。
 */

const urlOf = (fixture: { baseUrl: string; token: string }, hash = '#kind') =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

function watchErrors(page: import('@playwright/test').Page): string[] {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push('pageerror: ' + error.message));
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push('console: ' + message.text());
  });
  return errors;
}

test('T112.S3 Kind 页：不再有写死「上次查看」；占位照原型；右栏只读', async ({ page }) => {
  test.setTimeout(150_000);
  const fixture = await startKernelFixture({ kindHistory: 'cc-pages' });
  const errors = watchErrors(page);
  try {
    await page.goto(urlOf(fixture));
    const input = page.locator('[data-kind="composer-input"]');
    await expect(input).toBeVisible({ timeout: 30_000 });
    // 12 轮的根会话：最后一轮在视口里，页面加载完就能看到。
    await expect(page.getByText('第 12 步完成')).toBeVisible({ timeout: 30_000 });

    // 写死的「上次查看之后 N 件推进、M 件等你」不再出现（DoD7）。
    await expect(page.getByText('上次查看之后')).toHaveCount(0);
    await expect(page.getByText(/件推进、\s*\d+\s*件等你/)).toHaveCount(0);

    // 输入框占位照原型（spec §7）。
    await expect(input).toHaveAttribute(
      'placeholder',
      '和 Kind 说…　@ 引用文件、任务、报告，拖进文件和图片也行',
    );

    // 右栏只读：没有「拿掉」「让他离开」。
    const rail = page.locator('[data-block="carrying"]');
    await expect(rail).toBeVisible();
    await expect(rail.getByText('拿掉')).toHaveCount(0);
    await expect(rail.getByText('让他离开')).toHaveCount(0);

    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

test('T112.S3 联网未开保留「读链接」；服务商标签逐家照上游布尔表', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  const errors = watchErrors(page);
  try {
    await page.goto(urlOf(fixture, '#settings:model'));
    const section = page.locator('[data-settings="web-search"]');
    await expect(section).toBeVisible({ timeout: 30_000 });
    // 一家都没开：实话是「不能搜网页、读链接」，不新增「读网页仍可用」。
    await expect(section).toContainText('不能搜网页、读链接');
    await expect(section).not.toContainText('读网页仍可用');
    await expect(section.locator('[data-settings="web-search-status"]')).toContainText(
      '还没有开任何服务商',
    );

    const response = await apiPost(request, fixture, { method: 'web-search-read' });
    expect(response.ok()).toBeTruthy();
    const body = (await response.json()) as {
      providers: { id: string; capabilities: string[] }[];
    };
    const caps = new Map(body.providers.map((provider) => [provider.id, provider.capabilities]));
    expect(caps.get('exa')).toEqual(['网页', '读正文', '限制网站', '限制时间']);
    expect(caps.get('brave')).toEqual(['网页', '限制网站', '限制时间', '地区和语言']);
    expect(caps.get('serper')).toEqual(['网页', '新闻', '限制网站', '限制时间', '地区和语言']);
    expect(caps.get('tavily')).toEqual(['网页', '新闻', '限制网站', '限制时间', '读正文']);
    expect(caps.get('querit')).toEqual(['网页', '限制网站', '限制时间', '地区和语言']);
    expect(caps.get('searxng')).toEqual(['网页', '新闻', '限制网站', '限制时间']);
    expect(caps.get('duckduckgo')).toEqual(['网页', '限制网站']);
    // 上游表没有的两家单列，不沿用 Exa/Tavily 的新闻/地区和语言。
    expect(caps.get('jina')).toEqual(['网页', '读正文']);
    expect(caps.get('deepseek')).toEqual(['网页']);
    expect(caps.get('firecrawl')).toEqual(['网页']);
    expect(caps.get('parallel')).toEqual(['网页']);

    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

test('T112.S3 token 输入：原数 1048576/393216（输出按 256K 封顶），失焦不改，64K 存 65536', async ({
  page,
  request,
}) => {
  test.setTimeout(150_000);
  const fixture = await startKernelFixture();
  try {
    const seeded = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: 'https://api.deepseek.com/anthropic',
      model: 'deepseek-flash',
      models: [
        {
          id: 'deepseek-flash',
          name: 'DeepSeek V4.1 Flash',
          contextWindow: 1048576,
          maxTokens: 393216,
          priceInput: 0.15,
          priceOutput: 0.6,
        },
      ],
    });
    expect(seeded.ok()).toBeTruthy();

    await page.goto(urlOf(fixture, '#settings:model'));
    await expect(page.locator('[data-settings="model"]')).toBeVisible({ timeout: 20_000 });
    await page.getByRole('button', { name: '编辑', exact: true }).first().click();
    let editor = page.locator('[data-settings="editor"]');
    await expect(editor).toBeVisible();
    await editor.getByText('自定义设置').click();
    await editor.locator('[data-settings="open-sheet"]').click();
    let sheet = page.locator('[data-settings="model-sheet"]');
    await expect(sheet).toBeVisible();
    await sheet.locator('[data-model="deepseek-flash"] button').first().click();

    // T135.7/D218：窗口/输出上限已从连接卡搬到模型设置单；原数仍按属性值显示。
    const contextInput = sheet.locator('[data-settings="window"]');
    const maxInput = sheet.locator('[data-settings="max-tokens"]');
    await expect(contextInput).toHaveCount(1);
    await expect(maxInput).toHaveCount(1);
    await expect(contextInput).toHaveValue('1048576');
    // D219：输出上限最多 256K；393216 的旧目录值显示为封顶后的 256000。
    await expect(maxInput).toHaveValue('256000');

    // 只点进去再离开、不改：显示值原样；保存后也不写回旧值。
    await contextInput.click();
    await page.keyboard.press('Tab');
    await maxInput.click();
    await page.keyboard.press('Tab');
    await expect(contextInput).toHaveValue('1048576');
    await expect(maxInput).toHaveValue('256000');

    await sheet.locator('[data-settings="sheet-done"]').click();
    await expect(sheet).toHaveCount(0);
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);

    const readModels = async () => {
      const response = await apiPost(request, fixture, { method: 'model-settings' });
      const body = (await response.json()) as {
        settings: {
          connections: { id: string; models?: { id: string; contextWindow?: number; maxTokens?: number }[] }[];
        };
      };
      const connection = body.settings.connections.find((item) => item.id === 'deepseek');
      return connection?.models ?? [];
    };
    expect(await readModels()).toContainEqual(
      expect.objectContaining({ id: 'deepseek-flash', contextWindow: 1048576, maxTokens: 393216 }),
    );

    // 手输 64K：仍按 1K=1024 收成 65536（K 后缀换算不变；超过 256K 由服务端拒收，
    // 那条上限由 t135-model-settings 覆盖）。
    await page.getByRole('button', { name: '编辑', exact: true }).first().click();
    editor = page.locator('[data-settings="editor"]');
    await expect(editor).toBeVisible();
    await editor.getByText('自定义设置').click();
    await editor.locator('[data-settings="open-sheet"]').click();
    sheet = page.locator('[data-settings="model-sheet"]');
    await expect(sheet).toBeVisible();
    await sheet.locator('[data-model="deepseek-flash"] button').first().click();
    const maxAgain = sheet.locator('[data-settings="max-tokens"]');
    await expect(maxAgain).toHaveValue('256000');
    await maxAgain.fill('64K');
    await page.keyboard.press('Tab');
    await sheet.locator('[data-settings="sheet-done"]').click();
    await expect(sheet).toHaveCount(0);
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);

    expect(await readModels()).toContainEqual(
      expect.objectContaining({ id: 'deepseek-flash', maxTokens: 65536 }),
    );
  } finally {
    await fixture.close();
  }
});

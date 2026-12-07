import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * T135.14bi DoD14 看图档位来源：页面把「当前配置档」和「可选档」分开。
 *
 * 真 serve + 假厂商回放。模型档位表只剩 none/high 时，设置里的档仍是缺省 low：
 * 页面要只读显示 low/缺省，下拉只列能写的 none/high，不能把 low 压成 none 冒充当前值。
 * 实发档不画在页面上，只在假厂商收到的请求体里核；显示和出站各断言各的。
 */

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

interface VisionRow {
  connection: string;
  model: string;
  effort?: string | null;
  maxTokens?: number | null;
  effortSource?: string | null;
  maxTokensSource?: string | null;
}

interface SettingsView {
  visionModels?: VisionRow[];
  resolvedModels?: {
    connection: string;
    model: string;
    resolution: {
      reasoning: { kind: string };
      effortTable: { variants: { name: string }[] };
    };
  }[];
}

async function settingsOf(fixture: KernelFixture, request: APIRequestContext): Promise<SettingsView> {
  const response = await apiPost(request, fixture, { method: 'model-settings' });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as SettingsView;
}

/**
 * 这个模型只剩 none/high 两档；看图这一条只把输出上限设成 maxTokens，档不写 = 缺省 low。
 * 先用正式写落地，再开页面；页面上那一行和读面是同一份事实。
 */
async function prepareVision(fixture: KernelFixture, request: APIRequestContext, maxTokens: number) {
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
    requestId: 't135-14bi-vision-efforts-' + String(maxTokens),
    changes: { efforts: ['none', 'high'] },
  });
  expect(table.ok(), await table.text()).toBe(true);

  const chain = await apiPost(request, fixture, {
    method: 'settings-update',
    visionModels: [{ connection: 'deepseek', model: 'deepseek-flash', maxTokens }],
  });
  expect(chain.ok(), await chain.text()).toBe(true);

  const settings = await settingsOf(fixture, request);
  const resolved = settings.resolvedModels?.find(
    (row) => row.connection === 'deepseek' && row.model === 'deepseek-flash',
  );
  expect(resolved?.resolution.reasoning.kind).toBe('effort');
  expect(resolved?.resolution.effortTable.variants.map((variant) => variant.name)).toEqual(['none', 'high']);
  return settings;
}

async function openVision(page: Page, fixture: KernelFixture) {
  await page.goto(urlOf(fixture, '#settings:model'));
  const vision = page.locator('[data-settings="vision"] [data-kind="vision-model"]').first();
  await expect(vision).toBeVisible({ timeout: 30_000 });
  return vision;
}

test('看图档表没有 low：页面显示配置的 low/缺省，下拉只列 none/high，4096 出站 high+思考', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  try {
    const settings = await prepareVision(fixture, request, 4096);
    // 读面：档是缺省 low（不是 none），上限是用户写的 4096。
    expect(settings.visionModels?.[0]).toMatchObject({
      connection: 'deepseek',
      model: 'deepseek-flash',
      effort: 'low',
      effortSource: 'default',
      maxTokens: 4096,
      maxTokensSource: 'user',
    });

    const vision = await openVision(page, fixture);
    const effort = vision.locator('[data-kind="vision-effort"]');
    // 可选档控件不能把读面的 low 压成某个可选档冒充当前配置。
    await expect(effort).toHaveValue('');
    await expect(effort.locator('option:enabled')).toHaveText(['none', 'high']);
    // 当前配置和来源单独只读显示。
    await expect(vision.locator('[data-kind="vision-current-effort"]')).toHaveText('当前 low');
    await expect(vision.locator('[data-kind="vision-source"]')).toHaveText(['缺省', '你改的']);

    // 出站：4096 时档表里的 high 真发出去，带思考；这和页面显示分开断言。
    await vision.getByRole('button', { name: '测试看图', exact: true }).click();
    await expect(vision).toHaveAttribute('data-test-state', 'ok', { timeout: 60_000 });
    const sent = await fixture.lastRequest();
    expect(sent?.max_tokens).toBe(4096);
    expect(sent?.thinking).toMatchObject({ type: 'enabled' });
    expect(sent?.output_config).toMatchObject({ effort: 'high' });
    // 实发 high 不回写成页面上的配置值。
    await expect(vision.locator('[data-kind="vision-current-effort"]')).toHaveText('当前 low');
    await expect(effort).toHaveValue('');
  } finally {
    await page.close().catch(() => {});
    await fixture.close();
  }
});

test('看图输出上限 2048：出站不带思考和档，页面仍只显示配置的 low/缺省', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  try {
    const settings = await prepareVision(fixture, request, 2048);
    expect(settings.visionModels?.[0]).toMatchObject({
      effort: 'low',
      effortSource: 'default',
      maxTokens: 2048,
      maxTokensSource: 'user',
    });

    const vision = await openVision(page, fixture);
    const effort = vision.locator('[data-kind="vision-effort"]');
    await expect(effort).toHaveValue('');
    await expect(effort.locator('option:enabled')).toHaveText(['none', 'high']);
    await expect(vision.locator('[data-kind="vision-current-effort"]')).toHaveText('当前 low');

    await vision.getByRole('button', { name: '测试看图', exact: true }).click();
    await expect(vision).toHaveAttribute('data-test-state', 'ok', { timeout: 60_000 });
    const sent = await fixture.lastRequest();
    expect(sent?.max_tokens).toBe(2048);
    // ≤2048 不发思考、也不发档；这是内核条件，不是页面把配置改成 none。
    expect(sent?.thinking).toBeUndefined();
    expect(sent?.output_config).toBeUndefined();
    await expect(vision.locator('[data-kind="vision-current-effort"]')).toHaveText('当前 low');
    await expect(vision.locator('[data-kind="vision-source"]').first()).toHaveText('缺省');
  } finally {
    await page.close().catch(() => {});
    await fixture.close();
  }
});

test('看图显式选 none/high：写面按用户值存、读回来源是你改的，low 始终不可选', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  try {
    await prepareVision(fixture, request, 4096);
    const vision = await openVision(page, fixture);
    const effort = vision.locator('[data-kind="vision-effort"]');
    const write = async (value: 'none' | 'high') => {
      await effort.selectOption(value);
      // 写后页面自己取一份正式读、应用后才放开控件；等这行真的显示新档和来源、
      // 下拉恢复可用，才算页面应用完成，不再拿反复读面充当完成信号。
      await expect(vision.locator('[data-kind="vision-current-effort"]')).toHaveText(`当前 ${value}`);
      await expect(vision.locator('[data-kind="vision-source"]').first()).toHaveText('你改的');
      await expect(effort).toBeEnabled();
      // 页面信号齐了只读一次正式读，同时核档、来源、连接和模型。
      const settings = await settingsOf(fixture, request);
      expect(settings.visionModels?.[0]).toMatchObject({
        connection: 'deepseek',
        model: 'deepseek-flash',
        effort: value,
        effortSource: 'user',
      });
    };

    await write('none');
    await expect(effort).toHaveValue('none');
    await expect(vision.locator('[data-kind="vision-current-effort"]')).toHaveText('当前 none');
    await expect(vision.locator('[data-kind="vision-source"]')).toHaveText(['你改的', '你改的']);
    await expect(effort.locator('option:enabled')).toHaveText(['none', 'high']);

    await write('high');
    await expect(effort).toHaveValue('high');
    await expect(vision.locator('[data-kind="vision-current-effort"]')).toHaveText('当前 high');
    await expect(vision.locator('[data-kind="vision-source"]')).toHaveText(['你改的', '你改的']);
    // low 没有变成可选项，也没有被当作一个可选档写回去。
    await expect(effort.locator('option:enabled')).toHaveText(['none', 'high']);
  } finally {
    await page.close().catch(() => {});
    await fixture.close();
  }
});

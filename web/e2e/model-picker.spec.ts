import { test, expect, type Route } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

test('底栏选模型：下一轮请求用新模型', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  try {
    // T012.9：给连接补第二行模型（底栏只列这个连接里存着的模型）。
    await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: fixture.fakeEndpoint,
      model: 'deepseek-flash',
      models: [{ id: 'deepseek-flash' }, { id: 'deepseek-v4-pro' }],
    });
    await page.goto(`${fixture.baseUrl}/?token=${encodeURIComponent(fixture.token)}#kind`);
    await page.locator('[data-kind="model-picker"]').click();
    await page.getByRole('menuitem', { name: /DeepSeek-V4-Pro/ }).click({ force: true });
    await page.getByPlaceholder('和 Kind 说…').fill('你好');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await expect.poll(() => fixture.lastModel(), { timeout: 30_000 }).toBe('deepseek-v4-pro');
  } finally {
    await fixture.close();
  }
});

/// T008 r4 #3：换模型等成功再改状态；失败给中文原因，不吞。
test('换模型失败：不先改状态，给中文原因', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  try {
    await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: fixture.fakeEndpoint,
      model: 'deepseek-flash',
      models: [{ id: 'deepseek-flash' }, { id: 'deepseek-v4-pro' }],
    });
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    const picker = page.locator('[data-kind="model-picker"]');
    await picker.click();
    await page.route(/\/api(\?|$)/, async (route, request) => {
      if ((request.postData() ?? '').includes('session-model-select')) {
        await route.fulfill({ status: 500, contentType: 'application/json', body: '{}' });
        return;
      }
      await route.continue();
    });
    // 菜单行要等设置从服务读回来才有；等行可见当就绪信号。
    // 点之前让 Playwright 等菜单停稳，不用 force：菜单还在展开动画里时强点会打空，
    // 请求没发出去，也就没有失败提示可等。
    const item = page.getByRole('menuitem', { name: /DeepSeek-V4-Pro/ });
    await expect(item).toBeVisible({ timeout: 30_000 });
    await expect(item).not.toHaveAttribute('data-disabled', '');
    // T138.3：失败不能先改状态。先等按钮的模型名从目录补回来（status 初始化完），
    // 再记下失败前的字样；失败后它必须一字不差——「补水晚到会改按钮」的竞态已经修掉。
    await expect(picker).toContainText('Flash', { timeout: 30_000 });
    const before = (await picker.textContent()) ?? '';
    await item.click();
    await expect(page.getByText('换模型没成：', { exact: false })).toBeVisible({ timeout: 15_000 });
    await expect(picker).toHaveText(before);
  } finally {
    await fixture.close();
  }
});

/// T138.3：页面刚开、status 还没回来就打开选择器时，补水拿的是打开那一刻的演示模型。
/// status 初始化好当前模型之后，旧补水晚到不能把连接/模型/名字盖回去；否则这时点思考档，
/// setEffort 会用错的 modelId 发 session-model-select，把会话模型悄悄换掉。
test('刚开页就打开选择器：旧补水晚到不换掉 status 给的模型', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  try {
    // 期望值现问服务：status 的当前模型 + 目录里它的显示名（不写死目录字面量）。
    const current = (await (await apiPost(request, fixture, { method: 'status' })).json()) as {
      stats?: { model?: string };
    };
    const modelId = current.stats?.model;
    expect(modelId).toBe('deepseek-flash');
    const catalog = (await (
      await apiPost(request, fixture, { method: 'available-models', id: 'deepseek', mode: 'query' })
    ).json()) as { models?: { id?: string; name?: string | null }[] };
    const label = catalog.models?.find((row) => row.id === modelId)?.name;
    expect(label).toBeTruthy();
    const shown = label ?? '';

    let releaseStatus = (): void => {};
    let markStatusHeld = (): void => {};
    const statusHeld = new Promise<void>((resolve) => {
      markStatusHeld = resolve;
    });
    const statusMayGo = new Promise<void>((resolve) => {
      releaseStatus = resolve;
    });
    let statusSeen = false;
    let statusDelivered = false;
    let releaseCatalog = (): void => {};
    const catalogMayGo = new Promise<void>((resolve) => {
      releaseCatalog = resolve;
    });
    interface HeldCatalog {
      route: Route;
      status: number;
      headers: Record<string, string>;
      body: string;
    }
    const heldCatalogs: HeldCatalog[] = [];
    const selectionBodies: { connection?: string; model?: string }[] = [];

    await page.route('**/api', async (route) => {
      let call: { method?: string; connection?: string; model?: string } = {};
      try {
        call = JSON.parse(route.request().postData() ?? '{}') as typeof call;
      } catch {
        call = {};
      }
      if (call.method === 'status' && !statusSeen) {
        statusSeen = true;
        const response = await route.fetch();
        const body = await response.text();
        const headers = response.headers();
        markStatusHeld();
        await statusMayGo;
        // 先记「status 已回」再写回页面：页面拿到回包会立刻再问一次目录，
        // 那一路要放过去（是 status 自己的初始化），不能和下面扣住的补水准回包混在一起。
        statusDelivered = true;
        await route.fulfill({ status: response.status(), headers, body });
        return;
      }
      if (call.method === 'available-models' && !statusDelivered) {
        // 页面一开 Composer 先问一次目录；打开选择器再问一次（这次是补水）。都扣住回包，
        // 等 status 把当前模型写进去以后再一起放行。
        const response = await route.fetch();
        const held: HeldCatalog = {
          route,
          status: response.status(),
          headers: response.headers(),
          body: await response.text(),
        };
        heldCatalogs.push(held);
        await catalogMayGo;
        await route.fulfill({ status: held.status, headers: held.headers, body: held.body });
        return;
      }
      if (call.method === 'session-model-select') selectionBodies.push(call);
      await route.continue();
    });

    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    const picker = page.locator('[data-kind="model-picker"]');
    await expect(picker).toBeVisible({ timeout: 30_000 });
    // 页面刚开、status 还扣着（页面只有演示值）就打开选择器，让它发起补水。
    await statusHeld;
    await picker.click();
    // Composer 和选择器两路目录回包都在手里，补水一定还在路上。
    await expect.poll(() => heldCatalogs.length, { timeout: 30_000 }).toBeGreaterThanOrEqual(2);
    releaseStatus();
    // status 先写当前模型：按钮从演示值换成目录名。
    await expect(picker).toContainText(shown, { timeout: 30_000 });
    releaseCatalog();
    // 回包写回页面是异步的：等两帧渲染，让旧补水（如果会写）落地，再断言。
    await page.evaluate(
      () =>
        new Promise<void>((resolve) => {
          requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
        }),
    );
    await expect(picker).toContainText(shown);
    await expect(picker).not.toContainText('DeepSeek Chat');
    // 这时点思考档：请求体里的 model 必须是 status 给的；旧补水会把它换成 deepseek-chat。
    await page.getByRole('button', { name: 'max', exact: true }).click();
    await expect.poll(() => selectionBodies.at(-1)?.model ?? null).toBe(modelId);
    expect(selectionBodies.at(-1)?.connection).toBe('deepseek');
  } finally {
    await fixture.close();
  }
});

/// T008 r4 #3：日志没记本轮模型，每轮不再显示模型名（底部选择器的初始值另见 T012）。
test('每轮不显示模型名', async ({ page }) => {
  const fixture = await startKernelFixture();
  try {
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await page.getByPlaceholder('和 Kind 说…').fill('你好');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await expect(page.getByText('（T007 e2e 假回放）')).toBeVisible({ timeout: 30_000 });
    // 每轮不显示模型名与用量（用量只在悬停底栏那行时出现；DOM 里有隐藏的 hover 行，要看可见的）。
    await expect(page.getByText(/· 输入 \d+/).filter({ visible: true })).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

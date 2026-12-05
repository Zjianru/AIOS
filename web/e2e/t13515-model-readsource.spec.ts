//! T135.15：设置、Kind、角色选择器读同一份模型设置事实（D181）。
//! 两个入口都开着，另一端改模型名字/档位，不重开也要显示新事实。
import { expect, test } from '@playwright/test';
import type { APIRequestContext, Page } from '@playwright/test';
import { apiPost, apiPostTo, startKernelFixture } from './service-fixture';
import type { KernelFixture } from './service-fixture';

function methodOf(request: { postData(): string | null }): string | null {
  try {
    return (JSON.parse(request.postData() ?? '{}') as { method?: string }).method ?? null;
  } catch {
    return null;
  }
}

const PROFILE = {
  color: '#7C5CF5',
  summary: '核对公开定价，写对比表',
  responsible: '负责公开定价的收集和核对',
  how: '先找一手页面，再交叉核对',
  selfCheck: '每个价格带来源和抓取日期',
  notDo: '不编造价格',
  skills: [] as string[],
  model: null,
  writeFiles: false,
  runCommands: false,
  knowledge: [] as { materialId: string; mode: string }[],
  originalWords: '招一个帮我核对公开定价、写对比表的人',
};

async function createRole(
  request: APIRequestContext,
  fixture: KernelFixture,
): Promise<string> {
  const response = await apiPost(request, fixture, {
    method: 'team-action',
    action: 'onboard',
    requestId: 'req-t13515-role',
    name: '小禾',
    ...PROFILE,
    projectId: null,
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  return ((await response.json()) as { roleId: string }).roleId;
}

async function openKindPicker(page: Page, fixture: KernelFixture) {
  await page.goto(
    fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
  );
  const trigger = page.locator('[data-kind="model-picker"]');
  await expect(trigger).toBeVisible({ timeout: 30_000 });
  await trigger.click();
  return trigger;
}

/**
 * 测试侧观察点（不改产品）：记录浏览器里 model-settings 回包被页面代码 JSON 解析的时点。
 * route.fulfill 只证明「放行」；扣住的旧回包要等这份解析发生，断言「没被覆盖」才真的
 * 反证了晚到旧读被写后失效作废。pending 只算页面发起的 model-settings 读。
 */
async function installModelSettingsReadObserver(page: Page, newName: string): Promise<void> {
  await page.addInitScript((expected: string) => {
    const state = { pending: 0, oldParsed: 0 };
    (window as unknown as { __t13515Reads: typeof state }).__t13515Reads = state;
    const originalFetch = window.fetch.bind(window);
    window.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      const url =
        typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      const body = typeof init?.body === 'string' ? init.body : null;
      let method: unknown = null;
      if (body !== null) {
        try {
          method = (JSON.parse(body) as { method?: unknown }).method;
        } catch {
          // 不是 JSON 请求：照原样发。
        }
      }
      if (!url.endsWith('/api') || method !== 'model-settings') {
        return originalFetch(input, init);
      }
      state.pending += 1;
      let settled = false;
      const settle = () => {
        if (settled) return;
        settled = true;
        state.pending -= 1;
      };
      try {
        const response = await originalFetch(input, init);
        const parsed = response.json.bind(response);
        response.json = async () => {
          try {
            const value = await parsed();
            // 写之前的真服务快照不含新名字；这一份晚到，才需要证明它没盖回页面。
            if (!JSON.stringify(value).includes(expected)) state.oldParsed += 1;
            return value;
          } finally {
            settle();
          }
        };
        return response;
      } catch (error) {
        settle();
        throw error;
      }
    }) as typeof window.fetch;
  }, newName);
}

/** 观察点状态：在途的 model-settings 读，和已解析的写前旧快照数。 */
async function modelSettingsReadState(
  page: Page,
): Promise<{ pending: number; oldParsed: number }> {
  return page.evaluate(
    () =>
      (window as unknown as { __t13515Reads: { pending: number; oldParsed: number } })
        .__t13515Reads,
  );
}

async function openRolePicker(page: Page, fixture: KernelFixture, roleId: string) {
  await page.goto(
    fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#role:' + roleId,
  );
  await expect(page.locator('[data-kind="role-page"]')).toBeVisible({ timeout: 30_000 });
  await page.locator('[data-kind="role-tab"][data-tab="装备"]').click();
  await page.locator('[data-kind="role-change-model"]').click();
  const picker = page.locator('[data-kind="role-model-picker"]');
  await expect(picker).toBeVisible();
  return picker;
}

test('两个选择器开着时，另一端改名/改档，不重开也显示新事实', async ({ browser, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  const context = await browser.newContext();
  try {
    // 连接里存两个模型：改的这一个也是 Kind 现在的模型。
    const update = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: fixture.fakeEndpoint,
      model: 'deepseek-flash',
      models: [{ id: 'deepseek-flash' }, { id: 'deepseek-v4-pro' }],
    });
    expect(update.ok(), await update.text()).toBeTruthy();
    const roleId = await createRole(request, fixture);

    // 两个入口都打开选择器，之后不再关/重开。
    const kindPage = await context.newPage();
    const kindTrigger = await openKindPicker(kindPage, fixture);
    const kindRow = kindPage.locator('[role="menuitem"][data-model="deepseek:deepseek-flash"]');
    await expect(kindRow).toBeVisible({ timeout: 30_000 });

    const rolePage = await context.newPage();
    const rolePicker = await openRolePicker(rolePage, fixture, roleId);
    const roleRow = rolePicker.locator(
      '[data-kind="role-model-option"][data-model="deepseek:deepseek-flash"]',
    );
    await expect(roleRow).toBeVisible({ timeout: 30_000 });

    // 另一端改名字和档位：服务写完后推 settings/changed。
    const write = await apiPost(request, fixture, {
      method: 'model-settings-update',
      connection: 'deepseek',
      model: 'deepseek-flash',
      requestId: 'req-t13515-model',
      changes: { name: 'Flash 改名', efforts: ['ultra', 'low', 'high', 'max'] },
    });
    expect(write.ok(), await write.text()).toBeTruthy();

    // 不重开：菜单行、触发按钮、档位按钮和角色选择器都换成新事实。
    await expect(kindRow).toContainText('Flash 改名', { timeout: 20_000 });
    await expect(kindTrigger).toContainText('Flash 改名', { timeout: 20_000 });
    await expect(kindPage.getByRole('button', { name: 'ultra', exact: true })).toBeVisible({
      timeout: 20_000,
    });
    await expect(roleRow).toContainText('Flash 改名', { timeout: 20_000 });
    await expect(roleRow).toContainText('推理 ultra', { timeout: 20_000 });
    // 两个入口一直开着：没有关掉再打开。
    await expect(kindTrigger).toHaveAttribute('aria-expanded', 'true');
    await expect(rolePicker).toBeVisible();
  } finally {
    await context.close();
    await fixture.close();
  }
});

test('旧读在途时另一端写入：旧回包作废，两处显示新名/档', async ({ browser, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  const context = await browser.newContext();
  let releaseHeld: (() => void) | null = null;
  try {
    const update = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: fixture.fakeEndpoint,
      model: 'deepseek-flash',
      models: [{ id: 'deepseek-flash' }, { id: 'deepseek-v4-pro' }],
    });
    expect(update.ok(), await update.text()).toBeTruthy();
    const roleId = await createRole(request, fixture);

    const kindPage = await context.newPage();
    // 观察点只记页面读代码何时解析 model-settings 回包，不碰产品。
    await installModelSettingsReadObserver(kindPage, 'Flash 改名');
    // bootstrap 先 await 共享读面的初始读，再发 events；events 出现说明初始读已落地。
    // 连接就绪还会补取一次；等两次都落地，之后打开选择器触发的那次读才是要扣的「旧读」。
    let settingsResponses = 0;
    kindPage.on('response', (response) => {
      if (methodOf(response.request()) === 'model-settings') settingsResponses += 1;
    });
    const initialEvents = kindPage.waitForResponse(
      (response) => methodOf(response.request()) === 'events',
    );
    await kindPage.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    await initialEvents;
    await expect.poll(() => settingsResponses, { timeout: 30_000 }).toBeGreaterThanOrEqual(2);
    // 挂载读和 ready 补取都解析完，再无在途旧读，才开始扣选择器这次读。
    await expect
      .poll(async () => (await modelSettingsReadState(kindPage)).pending, { timeout: 30_000 })
      .toBe(0);
    const kindTrigger = kindPage.locator('[data-kind="model-picker"]');
    await expect(kindTrigger).toBeVisible({ timeout: 30_000 });

    let armed = false;
    let heldCount = 0;
    let heldSeen: () => void = () => {};
    const heldSeenPromise = new Promise<void>((resolve) => {
      heldSeen = resolve;
    });
    const heldGate = new Promise<void>((resolve) => {
      releaseHeld = resolve;
    });
    await kindPage.route('**/api', async (route) => {
      if (methodOf(route.request()) === 'model-settings' && armed && heldCount === 0) {
        // 取回的是写之前的真服务快照；扣在浏览器这一侧，模拟旧读还没回到页面。
        const response = await route.fetch();
        const status = response.status();
        const headers = response.headers();
        const body = await response.text();
        heldCount += 1;
        heldSeen();
        await heldGate;
        await route.fulfill({ status, headers, body });
        return;
      }
      await route.continue();
    });
    armed = true;
    await kindTrigger.click();
    await heldSeenPromise;
    // 扣住的这次读在途；若页面另外发起了读，先等它们结束，扣的才确实是旧读。
    await expect
      .poll(async () => (await modelSettingsReadState(kindPage)).pending, { timeout: 15_000 })
      .toBe(1);

    const kindRow = kindPage.locator(
      '[role="menuitem"][data-model="deepseek:deepseek-flash"]',
    );
    await expect(kindRow).toBeVisible({ timeout: 30_000 });
    await expect(kindRow).toContainText('DeepSeek-V4.1-Flash');

    const rolePage = await context.newPage();
    const rolePicker = await openRolePicker(rolePage, fixture, roleId);
    const roleRow = rolePicker.locator(
      '[data-kind="role-model-option"][data-model="deepseek:deepseek-flash"]',
    );
    await expect(roleRow).toBeVisible({ timeout: 30_000 });
    await expect(roleRow).toContainText('DeepSeek-V4.1-Flash');

    // 另一端写入：真服务发 settings/changed，共享读面必须让扣住的旧读作废并重新取。
    const write = await apiPost(request, fixture, {
      method: 'model-settings-update',
      connection: 'deepseek',
      model: 'deepseek-flash',
      requestId: 'req-t13515b-inflight',
      changes: { name: 'Flash 改名', efforts: ['ultra', 'low', 'high', 'max'] },
    });
    expect(write.ok(), await write.text()).toBeTruthy();

    await expect(kindRow).toContainText('Flash 改名', { timeout: 20_000 });
    await expect(kindTrigger).toContainText('Flash 改名', { timeout: 20_000 });
    await expect(kindPage.getByRole('button', { name: 'ultra', exact: true })).toBeVisible({
      timeout: 20_000,
    });
    await expect(roleRow).toContainText('Flash 改名', { timeout: 20_000 });
    await expect(roleRow).toContainText('推理 ultra', { timeout: 20_000 });

    // 写后的补取都已解析，只剩扣住的旧读在途；否则更晚的新读会把「旧包覆盖」遮掉。
    await expect
      .poll(async () => (await modelSettingsReadState(kindPage)).pending, { timeout: 20_000 })
      .toBe(1);
    const oldParsedBeforeRelease = (await modelSettingsReadState(kindPage)).oldParsed;
    // 放行旧回包：即便它在写之后才到，也不能把新事实盖回去。
    releaseHeld?.();
    releaseHeld = null;
    // 放行不等于页面收到：等页面读代码真的把这份写前旧包 JSON 解析完，再断言没被覆盖。
    await expect
      .poll(async () => (await modelSettingsReadState(kindPage)).oldParsed, { timeout: 20_000 })
      .toBeGreaterThan(oldParsedBeforeRelease);
    await expect(kindRow).toContainText('Flash 改名');
    await expect(kindTrigger).toContainText('Flash 改名');
    await expect(kindPage.getByRole('button', { name: 'ultra', exact: true })).toBeVisible();
    await expect(roleRow).toContainText('Flash 改名');
    await expect(roleRow).toContainText('推理 ultra');

    // 两个入口一直开着：没有关掉再打开。
    await expect(kindTrigger).toHaveAttribute('aria-expanded', 'true');
    await expect(rolePicker).toBeVisible();
  } finally {
    releaseHeld?.();
    await context.close();
    await fixture.close();
  }
});

test('断线期间另一端写入：恢复后补取，两处显示新事实', async ({ browser, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ proxy: true });
  const context = await browser.newContext();
  try {
    const update = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: fixture.fakeEndpoint,
      model: 'deepseek-flash',
      models: [{ id: 'deepseek-flash' }, { id: 'deepseek-v4-pro' }],
    });
    expect(update.ok(), await update.text()).toBeTruthy();
    const roleId = await createRole(request, fixture);

    const kindPage = await context.newPage();
    const kindTrigger = await openKindPicker(kindPage, fixture);
    const kindRow = kindPage.locator(
      '[role="menuitem"][data-model="deepseek:deepseek-flash"]',
    );
    await expect(kindRow).toContainText('DeepSeek-V4.1-Flash', { timeout: 30_000 });

    const rolePage = await context.newPage();
    const rolePicker = await openRolePicker(rolePage, fixture, roleId);
    const roleRow = rolePicker.locator(
      '[data-kind="role-model-option"][data-model="deepseek:deepseek-flash"]',
    );
    await expect(roleRow).toContainText('DeepSeek-V4.1-Flash', { timeout: 30_000 });

    // 断开页面与服务之间的代理：广播收不到，页面进入重连。
    await fixture.dropProxy?.();
    const banner = kindPage.locator('[data-kind="offline"]');
    await expect(banner).toBeVisible({ timeout: 15_000 });

    // 断线期间从服务端直连写入（真服务、真写、真广播，只是页面此时收不到）。
    const write = await apiPostTo(request, fixture.directBaseUrl, fixture.token, {
      method: 'model-settings-update',
      connection: 'deepseek',
      model: 'deepseek-flash',
      requestId: 'req-t13515b-offline',
      changes: { name: 'Flash 改名', efforts: ['ultra', 'low', 'high', 'max'] },
    });
    expect(write.ok(), await write.text()).toBeTruthy();
    // 断线期没有收到广播：两处仍是旧事实。
    await expect(kindRow).toContainText('DeepSeek-V4.1-Flash');
    await expect(roleRow).toContainText('DeepSeek-V4.1-Flash');

    // 恢复连接：ready 不能只把 WS 标回在线，还要补取断线期间错过的事实。
    await fixture.restoreProxy?.();
    await expect(banner).toHaveCount(0, { timeout: 30_000 });
    await expect(kindRow).toContainText('Flash 改名', { timeout: 30_000 });
    await expect(kindTrigger).toContainText('Flash 改名', { timeout: 30_000 });
    await expect(roleRow).toContainText('Flash 改名', { timeout: 30_000 });
    await expect(roleRow).toContainText('推理 ultra', { timeout: 30_000 });

    // 两个入口一直开着：没有关掉再打开。
    await expect(kindTrigger).toHaveAttribute('aria-expanded', 'true');
    await expect(rolePicker).toBeVisible();
  } finally {
    await context.close();
    await fixture.close();
  }
});

import { test, expect, type Locator, type Page, type Request, type Response } from '@playwright/test';
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http';
import { apiPost, startKernelFixture } from './service-fixture';

/// 连接行头显示余额/套餐余量：只读现有正式 connection-quota，展开编辑不另显示、不另查。
/// 厂商侧是本地 HTTP 边界：真 serve 进程按正式地址请求它，测试只数厂商收到的请求、改它的回包。
/// 回包用「请求到达 → 断言转圈 → 受控放行」核，不用固定等待去撞时间窗。

type Held = { response: ServerResponse; key: string; value: string | null };

type Vendor = {
  url: string;
  balanceRequests: () => number;
  planRequests: () => number;
  /** 等到第 n 个 /user/balance 请求真的到达。 */
  waitForBalance: (at?: number) => Promise<void>;
  /** 等到第 n 个 /v1/token_plan/remains 请求真的到达。 */
  waitForPlan: (at?: number) => Promise<void>;
  /** 放行挂起的余额回包；给 key 时只放行那个密钥的。返回放行条数。 */
  releaseBalance: (key?: string) => number;
  /** 放行挂起的套餐回包。 */
  releasePlan: () => number;
  /** 开关之后的请求是否挂起，由测试决定什么时候放行。 */
  setHold: (hold: { balance?: boolean; plan?: boolean }) => void;
  /** 改默认余额（按 key 覆盖的回包不受影响）。 */
  setBalance: (value: string) => void;
  /** 只放行最新到达的那条挂起余额回包。 */
  releaseLatestBalance: () => number;
  setPlan: (interval: number, weekly: number) => void;
  /** /user/balance 收到的密钥顺序（Authorization Bearer 或 x-api-key）。 */
  balanceKeys: () => string[];
  close: () => Promise<void>;
};

async function startVendor(options: {
  balance?: string;
  balanceByKey?: Record<string, string>;
  /** 厂商回包的币种；默认 CNY，换币种用例原样显示它。 */
  currency?: string;
  plan?: { interval: number; weekly: number };
  holdBalance?: boolean;
  holdPlan?: boolean;
}): Promise<Vendor> {
  let balance: string | null = options.balance ?? null;
  const currency = options.currency ?? 'CNY';
  let plan = options.plan ?? null;
  let holdBalance = options.holdBalance ?? false;
  let holdPlan = options.holdPlan ?? false;
  let balanceRequests = 0;
  let planRequests = 0;
  const balanceKeys: string[] = [];
  const heldBalance: Held[] = [];
  const heldPlan: ServerResponse[] = [];
  const balanceWaiters: { at: number; resolve: () => void }[] = [];
  const planWaiters: { at: number; resolve: () => void }[] = [];

  const awaken = (waiters: { at: number; resolve: () => void }[], count: number) => {
    for (let index = waiters.length - 1; index >= 0; index -= 1) {
      if (count >= waiters[index].at) {
        waiters[index].resolve();
        waiters.splice(index, 1);
      }
    }
  };
  const waitFor = (
    waiters: { at: number; resolve: () => void }[],
    count: number,
    at: number,
  ) => {
    if (count >= at) return Promise.resolve();
    return new Promise<void>((resolve) => waiters.push({ at, resolve }));
  };
  const reply = (response: ServerResponse, status: number, body: string) => {
    if (response.destroyed) return;
    response.writeHead(status, { 'content-type': 'application/json' });
    response.end(body);
  };
  const balanceValue = (key: string) => options.balanceByKey?.[key] ?? balance;
  // 回包金额在请求到达时就定下来：被扣住的请求以后放行，发的是它到达时的金额，
  // 不受 setBalance 影响。这样迟到回包才是测试当时那一发，不会变成放行时的现值。
  const sendBalance = (response: ServerResponse, value: string | null) => {
    if (value === null) {
      reply(response, 404, '{}');
      return;
    }
    reply(response, 200, JSON.stringify({ balance_infos: [{ currency, total_balance: value }] }));
  };
  const sendPlan = (response: ServerResponse) => {
    if (plan === null) {
      reply(response, 404, '{}');
      return;
    }
    reply(
      response,
      200,
      JSON.stringify({
        model_remains: [
          {
            model_name: 'general',
            current_interval_remaining_percent: plan.interval,
            current_weekly_remaining_percent: plan.weekly,
          },
        ],
        base_resp: { status_code: 0, status_msg: 'success' },
      }),
    );
  };
  const keyOf = (request: IncomingMessage) => {
    const authorization = String(request.headers.authorization ?? '');
    if (authorization.startsWith('Bearer ')) return authorization.slice('Bearer '.length);
    return String(request.headers['x-api-key'] ?? '');
  };

  const server = createServer((request, response) => {
    const url = request.url ?? '';
    if (url.includes('/user/balance')) {
      balanceRequests += 1;
      const key = keyOf(request);
      balanceKeys.push(key);
      awaken(balanceWaiters, balanceRequests);
      const value = balanceValue(key);
      if (holdBalance) heldBalance.push({ response, key, value });
      else sendBalance(response, value);
      return;
    }
    if (url.includes('/v1/token_plan/remains')) {
      planRequests += 1;
      awaken(planWaiters, planRequests);
      if (holdPlan) heldPlan.push(response);
      else sendPlan(response);
      return;
    }
    if (url.includes('/v1/models')) {
      reply(response, 200, JSON.stringify({ data: [] }));
      return;
    }
    reply(response, 404, '{}');
  });
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => resolve());
  });
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('厂商 mock 没拿到端口');
  return {
    url: 'http://127.0.0.1:' + String(address.port),
    balanceRequests: () => balanceRequests,
    planRequests: () => planRequests,
    waitForBalance: (at = 1) => waitFor(balanceWaiters, balanceRequests, at),
    waitForPlan: (at = 1) => waitFor(planWaiters, planRequests, at),
    releaseBalance: (key) => {
      const keep: Held[] = [];
      let released = 0;
      for (const item of heldBalance.splice(0)) {
        if (key === undefined || item.key === key) {
          sendBalance(item.response, item.value);
          released += 1;
        } else {
          keep.push(item);
        }
      }
      heldBalance.push(...keep);
      return released;
    },
    releaseLatestBalance: () => {
      const item = heldBalance.pop();
      if (!item) return 0;
      sendBalance(item.response, item.value);
      return 1;
    },
    setBalance: (value) => { balance = value; },
    releasePlan: () => {
      const held = heldPlan.splice(0);
      for (const response of held) sendPlan(response);
      return held.length;
    },
    setHold: (hold) => {
      if (hold.balance !== undefined) holdBalance = hold.balance;
      if (hold.plan !== undefined) holdPlan = hold.plan;
    },
    setPlan: (interval, weekly) => { plan = { interval, weekly }; },
    balanceKeys: () => [...balanceKeys],
    close: () =>
      new Promise<void>((resolve, reject) => {
        for (const item of heldBalance.splice(0)) item.response.destroy();
        for (const response of heldPlan.splice(0)) response.destroy();
        server.closeAllConnections();
        server.close((error) => (error ? reject(error) : resolve()));
      }),
  };
}

type QuotaRead = {
  id: string;
  /** 页面正式 connection-quota 的回包体；只有页面真的读过正文才记一条。 */
  body: { balance?: { currency: string; amount: number } | null };
};

/// 页面发出的正式 connection-quota 请求；展开编辑不另查时要和厂商请求一起核。
/// 回包记在页面 fetch 的 response.json 上：只有页面真的取走正文才记一条，
/// 浏览器收到响应头、请求到达、两发同值或固定等待都不算。它只证明这一发回包
/// 交到了页面；状态转移有没有提交由 quotaState 的定向单测签。
async function trackQuota(page: Page) {
  const quotaRequests = new Set<Request>();
  const reads: QuotaRead[] = [];
  const readWaiters: { at: number; resolve: (read: QuotaRead) => void }[] = [];
  await page.exposeFunction('__aiosQuotaRead', (read: QuotaRead) => {
    reads.push(read);
    for (let index = readWaiters.length - 1; index >= 0; index -= 1) {
      if (reads.length >= readWaiters[index].at) {
        readWaiters[index].resolve(reads[readWaiters[index].at - 1]);
        readWaiters.splice(index, 1);
      }
    }
  });
  await page.addInitScript(() => {
    const originalFetch = window.fetch.bind(window);
    window.fetch = async (input, init) => {
      const response = await originalFetch(input, init);
      let id: string | null = null;
      try {
        const call = init && typeof init.body === 'string' ? JSON.parse(init.body) : null;
        if (call?.method === 'connection-quota') id = String(call.id);
      } catch {
        // 不是 JSON 请求体：不是正式读口，原样返回。
      }
      if (id === null) return response;
      const json = response.json.bind(response);
      response.json = async () => {
        const body = await json();
        // 正文交给产品的这一刻记一笔正式回包；不按固定帧数、0ms 定时器或下一次
        // 动作猜状态提交。采用/丢弃由 quotaState 的定向单测在同一转移上签。
        const notify = (window as unknown as { __aiosQuotaRead?: (read: unknown) => void })
          .__aiosQuotaRead;
        notify?.({ id, body });
        return body;
      };
      return response;
    };
  });
  page.on('request', (request) => {
    if (!request.url().endsWith('/api')) return;
    let body: unknown;
    try {
      body = request.postDataJSON();
    } catch {
      return;
    }
    if ((body as { method?: string } | null)?.method !== 'connection-quota') return;
    quotaRequests.add(request);
  });
  return {
    requests: () => quotaRequests.size,
    /** 等页面真的消费第 n 条正式回包；返回的 body 就是官方读到的值。 */
    waitForRead: (at = 1) => {
      if (reads.length >= at) return Promise.resolve(reads[at - 1]);
      return new Promise<QuotaRead>((resolve) => readWaiters.push({ at, resolve }));
    },
  };
}

const urlOf = (fixture: { baseUrl: string; token: string }) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind';

async function openSettings(page: Page) {
  await page.getByRole('button', { name: '设置', exact: true }).click();
  await expect(page.locator('[data-settings="model"]')).toBeVisible({ timeout: 20_000 });
}

const quotaBalance = (row: Locator) => row.locator('[data-settings="quota-balance"]');
const quotaSpinner = (row: Locator) => row.locator('[data-settings="quota-spinner"]');

/// 正例：未展开的行就显示厂商币种余额；展开编辑不再出现第二份 quota，也不再多打厂商。
test('行头显示真实余额，展开编辑不重复显示、不重复查', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  const vendor = await startVendor({ balance: '110.00', holdBalance: true });
  try {
    const updated = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: vendor.url,
      model: 'deepseek-flash',
    });
    expect(updated.ok()).toBeTruthy();

    const quota = await trackQuota(page);
    await page.goto(urlOf(fixture));
    await openSettings(page);
    const row = page.locator('[data-connection="deepseek"]');

    // 没有点「编辑」：厂商收到请求后行头转圈；放行后才显示正式回包的值（厂商币种原样）。
    await vendor.waitForBalance(1);
    await expect(quotaSpinner(row)).toBeVisible();
    vendor.releaseBalance();
    await expect(quotaBalance(row)).toContainText('CNY 110.00', { timeout: 10_000 });
    expect(vendor.balanceRequests()).toBe(1);
    expect(quota.requests()).toBe(1);
    // 更新时间读正式回包的 checkedAt，照原型放在悬停说明里。
    await expect(quotaBalance(row)).toHaveAttribute('title', /查的/);
    // D90：行头只有正式配额刷新，没有「验证」。
    await expect(row.getByRole('button', { name: '验证', exact: true })).toHaveCount(0);

    // 展开编辑：编辑区不出现 quota 段，也不再发厂商请求。
    // 收起/再展开是完成信号；页面正式请求和厂商请求都不增，不用固定等待。
    await row.getByRole('button', { name: '编辑', exact: true }).click();
    const editor = page.locator('[data-settings="editor"]');
    await expect(editor).toBeVisible();
    await expect(editor.locator('[data-settings="quota"]')).toHaveCount(0);
    await expect(quotaBalance(row)).toContainText('CNY 110.00');
    await row.getByRole('button', { name: '收起', exact: true }).click();
    await expect(editor).toHaveCount(0);
    expect(quota.requests()).toBe(1);
    expect(vendor.balanceRequests()).toBe(1);

    // 收起再展开也还是同一份缓存，不再查。
    await row.getByRole('button', { name: '编辑', exact: true }).click();
    await expect(editor).toBeVisible();
    await row.getByRole('button', { name: '收起', exact: true }).click();
    await expect(editor).toHaveCount(0);
    expect(quota.requests()).toBe(1);
    expect(vendor.balanceRequests()).toBe(1);
  } finally {
    await vendor.close();
    await fixture.close();
  }
});

/// 正例：MiniMax 的 5 小时窗口和本周余量在行头；手刷立即重查并更新。
/// 原型窗口带的「重置时间」在内核没有正式字段，这里不显示、不造值。
test('行头显示套餐两个已知窗口，刷新立即重查并更新', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  const vendor = await startVendor({ plan: { interval: 72, weekly: 41 }, holdPlan: true });
  try {
    const saved = await apiPost(request, fixture, {
      method: 'connection-save',
      id: 'minimax-cn',
      name: 'MiniMax（国内站）',
      model: 'MiniMax-M3.1-Flash',
      endpoint: vendor.url,
      apiKey: 'sk-e2e-14y-plan',
      preset: 'minimax-cn',
      models: [],
    });
    expect(saved.ok()).toBeTruthy();

    await page.goto(urlOf(fixture));
    await openSettings(page);
    const row = page.locator('[data-connection="minimax-cn"]');
    await vendor.waitForPlan(1);
    await expect(quotaSpinner(row)).toBeVisible();
    vendor.releasePlan();
    await expect(row).toContainText('5 小时剩 72%', { timeout: 10_000 });
    await expect(row).toContainText('本周剩 41%');
    expect(vendor.planRequests()).toBe(1);
    await expect(row).not.toContainText('重置');

    // 厂商回新值后点行头「刷新」：force 立即重查，不等最小间隔；低于 20% 照原型用等待色。
    vendor.setPlan(15, 88);
    await row.getByRole('button', { name: '刷新', exact: true }).click();
    await vendor.waitForPlan(2);
    await expect(quotaSpinner(row)).toBeVisible();
    vendor.releasePlan();
    await expect(row).toContainText('5 小时剩 15%', { timeout: 10_000 });
    await expect(row).toContainText('本周剩 88%');
    expect(vendor.planRequests()).toBe(2);
    await expect(row.locator('[data-settings="quota-plan-interval"] .brand-type')).toHaveClass(/text-wait/);
  } finally {
    await vendor.close();
    await fixture.close();
  }
});

/// 未知：正式读面查不到就照实写「查不到」，不补 0、不编百分比。
test('查不到余额/余量时行头照实写，不造值', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  const vendor = await startVendor({});
  try {
    const saved = await apiPost(request, fixture, {
      method: 'connection-save',
      id: 'custom-relay',
      name: '中转（自定义）',
      model: 'relay-model',
      endpoint: vendor.url + '/anthropic',
      apiKey: 'sk-e2e-14y-relay',
      preset: 'custom',
      models: [{ id: 'relay-model' }],
    });
    expect(saved.ok()).toBeTruthy();

    await page.goto(urlOf(fixture));
    await openSettings(page);
    const row = page.locator('[data-connection="custom-relay"]');
    await expect(row).toContainText('查不到余额/余量（只有 DeepSeek 与 MiniMax 官方地址支持）', {
      timeout: 10_000,
    });
    await expect(row.locator('[data-settings="quota-balance"]')).toHaveCount(0);
    await expect(row.locator('[data-settings="quota-plan-interval"]')).toHaveCount(0);
    await expect(row.locator('[data-settings="quota-plan-weekly"]')).toHaveCount(0);
    await expect(row).not.toContainText('CNY');
    await expect(row).not.toContainText('%');
    // 自定义地址不按主机名猜厂商，正式读面不该打厂商。
    expect(vendor.balanceRequests()).toBe(0);
    expect(vendor.planRequests()).toBe(0);
  } finally {
    await vendor.close();
    await fixture.close();
  }
});

/// 同 ID 换地址：行头先显示旧地址的值；换到新地址后必须转圈并改查新地址。
/// 旧地址那条在途回包迟到，不能把新地址的值盖回去；展开编辑也不再另查。
test('同 ID 换地址后行头改查新地址，旧在途迟到回包不覆盖，展开不另查', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  const oldVendor = await startVendor({ balance: '110.00', holdBalance: true });
  const newVendor = await startVendor({ balance: '25.00', holdBalance: true });
  try {
    const updated = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: oldVendor.url,
      model: 'deepseek-flash',
    });
    expect(updated.ok()).toBeTruthy();

    const quota = await trackQuota(page);
    await page.goto(urlOf(fixture));
    await openSettings(page);
    const row = page.locator('[data-connection="deepseek"]');

    await oldVendor.waitForBalance(1);
    await expect(quotaSpinner(row)).toBeVisible();
    oldVendor.releaseBalance();
    const first = await quota.waitForRead(1);
    expect(first.body.balance).toEqual({ currency: 'CNY', amount: 110 });
    await expect(quotaBalance(row)).toContainText('CNY 110.00', { timeout: 10_000 });
    expect(quota.requests()).toBe(1);

    // 旧地址的第二发留在途：金额冻结在请求到达时的 110，换地址后它才回来，
    // 不能代签新地址。
    oldVendor.setHold({ balance: true });
    await row.getByRole('button', { name: '刷新', exact: true }).click();
    await oldVendor.waitForBalance(2);
    await expect(quotaSpinner(row)).toBeVisible();

    await row.getByRole('button', { name: '编辑', exact: true }).click();
    const editor = page.locator('[data-settings="editor"]');
    await expect(editor).toBeVisible();
    await editor.getByText('自定义设置', { exact: true }).click();
    await editor.locator('[data-settings="endpoint"]').fill(newVendor.url);
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);

    // 旧值不能继续挂在行头；新地址的请求真的到达后才放行新值。
    await expect(quotaSpinner(row)).toBeVisible();
    expect((await quotaBalance(row).allTextContents()).join('\n')).not.toContain('110.00');
    await newVendor.waitForBalance(1);
    expect(oldVendor.balanceRequests()).toBe(2); // 换地址没有拿旧地址再查
    newVendor.releaseBalance();
    const fresh = await quota.waitForRead(2);
    expect(fresh.body.balance).toEqual({ currency: 'CNY', amount: 25 });
    await expect(quotaBalance(row)).toContainText('CNY 25.00', { timeout: 10_000 });

    // 真旧 110 放行前，行头已经显示新地址的 25：先把这次已落地的显示钉住，
    // 不拿迟到的旧回包证明新值。
    await expect(quotaBalance(row)).toContainText('CNY 25.00');

    // 旧地址第 2 发现在才回：冻结的是 110，页面真的收到这份正文。
    expect(oldVendor.releaseBalance()).toBe(1);
    const late = await quota.waitForRead(3);
    expect(late.body.balance).toEqual({ currency: 'CNY', amount: 110 });
    // 这里只签实际显示：旧回包真的是 110，行头显示的是当前地址的正式值。
    // 采用/丢弃已由 quotaState 的定向单测在同一个状态转移上签；不拿帧数、
    // 0ms 或「没观察到变化」冒充这一发已被丢弃。
    await expect(quotaBalance(row)).toContainText('CNY 25.00');
    await expect(quotaBalance(row)).not.toContainText('110.00');
    // 展开编辑仍不另查（与迟到回包无关，单独签行头读口只查一次）。
    await row.getByRole('button', { name: '编辑', exact: true }).click();
    await expect(editor).toBeVisible();
    await expect(editor.locator('[data-settings="quota"]')).toHaveCount(0);
    await row.getByRole('button', { name: '收起', exact: true }).click();
    await expect(editor).toHaveCount(0);
    expect(quota.requests()).toBe(3);
    expect(newVendor.balanceRequests()).toBe(1);
  } finally {
    await newVendor.close();
    await oldVendor.close();
    await fixture.close();
  }
});

/// 同 ID 换密钥：旧密钥的结果不能继续显示；新密钥必须重新走正式读口。
/// 旧密钥那条在途回包迟到，不能把新密钥的结果盖回去。
test('同 ID 换密钥后行头按新密钥重查，旧在途迟到回包不覆盖', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  const vendor = await startVendor({
    balanceByKey: { 'test-key': '110.00', 'sk-e2e-14z-new': '25.00' },
    holdBalance: true,
  });
  try {
    const updated = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: vendor.url,
      model: 'deepseek-flash',
    });
    expect(updated.ok()).toBeTruthy();

    const quota = await trackQuota(page);
    await page.goto(urlOf(fixture));
    await openSettings(page);
    const row = page.locator('[data-connection="deepseek"]');

    await vendor.waitForBalance(1);
    await expect(quotaSpinner(row)).toBeVisible();
    vendor.releaseBalance();
    const first = await quota.waitForRead(1);
    expect(first.body.balance).toEqual({ currency: 'CNY', amount: 110 });
    await expect(quotaBalance(row)).toContainText('CNY 110.00', { timeout: 10_000 });
    expect(vendor.balanceKeys()).toEqual(['test-key']);

    // 旧密钥的第 2 发扣在途：金额在请求到达时冻结成 110；换 key 之后放行，
    // 它才是真正的「旧凭据迟到回包」，不是放行时按新密钥现读的值。
    await row.getByRole('button', { name: '刷新', exact: true }).click();
    await vendor.waitForBalance(2);
    await expect(quotaSpinner(row)).toBeVisible();

    // 页面里换密钥：新密钥必须重新走正式读口，旧值先撤下、行头转圈。
    await row.getByRole('button', { name: '编辑', exact: true }).click();
    const editor = page.locator('[data-settings="editor"]');
    await expect(editor).toBeVisible();
    await editor.locator('#key-deepseek').fill('sk-e2e-14z-new');
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);

    await expect(quotaSpinner(row)).toBeVisible();
    expect((await quotaBalance(row).allTextContents()).join('\n')).not.toContain('110.00');
    await vendor.waitForBalance(3);
    expect(vendor.balanceKeys()[2]).toBe('sk-e2e-14z-new');
    vendor.releaseBalance('sk-e2e-14z-new');
    const fresh = await quota.waitForRead(2);
    expect(fresh.body.balance).toEqual({ currency: 'CNY', amount: 25 });
    await expect(quotaBalance(row)).toContainText('CNY 25.00', { timeout: 10_000 });

    // 真旧 110 放行前，行头已经显示新密钥的 25：先把这次已落地的显示钉住，
    // 不拿迟到的旧回包证明新值。
    await expect(quotaBalance(row)).toContainText('CNY 25.00');

    // 旧密钥的 110 现在才回：页面真的收到这份正文。
    expect(vendor.releaseBalance('test-key')).toBe(1);
    const late = await quota.waitForRead(3);
    expect(late.body.balance).toEqual({ currency: 'CNY', amount: 110 });
    // DOM 只签实际显示：旧回包是 110，行头显示新密钥的 25；采用/丢弃由单测签。
    await expect(quotaBalance(row)).toContainText('CNY 25.00');
    await expect(quotaBalance(row)).not.toContainText('110.00');
    // 展开编辑仍不另查。
    await row.getByRole('button', { name: '编辑', exact: true }).click();
    await expect(editor).toBeVisible();
    await row.getByRole('button', { name: '收起', exact: true }).click();
    await expect(editor).toHaveCount(0);
    expect(quota.requests()).toBe(3);
    expect(vendor.balanceRequests()).toBe(3);
    expect(vendor.balanceKeys()).toEqual(['test-key', 'test-key', 'sk-e2e-14z-new']);
  } finally {
    await vendor.close();
    await fixture.close();
  }
});

/// 撤销/重加：撤销后行头额度立刻消失、不另查；同一个 ID 重新填密钥后按新密钥重查。
test('撤销密钥后行头额度消失，同 ID 重加后按新密钥重查', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  const vendor = await startVendor({
    balanceByKey: { 'test-key': '110.00', 'sk-e2e-14z-readd': '25.00' },
    holdBalance: true,
  });
  try {
    const updated = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: vendor.url,
      model: 'deepseek-flash',
    });
    expect(updated.ok()).toBeTruthy();

    const quota = await trackQuota(page);
    await page.goto(urlOf(fixture));
    await openSettings(page);
    const row = page.locator('[data-connection="deepseek"]');
    await vendor.waitForBalance(1);
    await expect(quotaSpinner(row)).toBeVisible();
    vendor.releaseBalance();
    await expect(quotaBalance(row)).toContainText('CNY 110.00', { timeout: 10_000 });
    expect(quota.requests()).toBe(1);

    await row.getByRole('button', { name: '编辑', exact: true }).click();
    const editor = page.locator('[data-settings="editor"]');
    await expect(editor).toBeVisible();
    await editor.getByRole('button', { name: '撤销密钥', exact: true }).click();
    await page.getByRole('dialog').getByRole('button', { name: '撤销', exact: true }).click();
    await expect(quotaBalance(row)).toHaveCount(0);
    expect(quota.requests()).toBe(1);

    vendor.setHold({ balance: true });
    await editor.locator('#key-deepseek').fill('sk-e2e-14z-readd');
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);

    // 重加后不能再拿撤销前的缓存顶上；新密钥的请求到达并放行后才显示新值。
    await expect(quotaSpinner(row)).toBeVisible();
    await vendor.waitForBalance(2);
    expect(vendor.balanceKeys()[1]).toBe('sk-e2e-14z-readd');
    vendor.releaseBalance();
    await expect(quotaBalance(row)).toContainText('CNY 25.00', { timeout: 10_000 });
    expect(quota.requests()).toBe(2);
  } finally {
    await vendor.close();
    await fixture.close();
  }
});

/// 同 ID 的配置 A→B→A：每次正式保存都是一份新身份，回到 A 必须按正式读最新值重查。
/// 旧身份那发 110 迟到时不能盖回 55；币种用各自回包原样显示；展开不另查。
test('同 ID 配置 A→B→A 按正式读最新值，旧 110 迟到不覆盖', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  const vendorA = await startVendor({ balance: '110.00', currency: 'CNY', holdBalance: true });
  const vendorB = await startVendor({ balance: '25.00', currency: 'USD', holdBalance: true });
  try {
    const updated = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: vendorA.url,
      model: 'deepseek-flash',
    });
    expect(updated.ok()).toBeTruthy();

    const quota = await trackQuota(page);
    await page.goto(urlOf(fixture));
    await openSettings(page);
    const row = page.locator('[data-connection="deepseek"]');
    const editor = page.locator('[data-settings="editor"]');
    const custom = () => editor.getByText('自定义设置', { exact: true });

    // A 第一次：正式读 110。
    await vendorA.waitForBalance(1);
    await expect(quotaSpinner(row)).toBeVisible();
    vendorA.releaseBalance();
    const first = await quota.waitForRead(1);
    expect(first.body.balance).toEqual({ currency: 'CNY', amount: 110 });
    await expect(quotaBalance(row)).toContainText('CNY 110.00', { timeout: 10_000 });
    expect(quota.requests()).toBe(1);

    // 旧 A 的第二次查询扣在途：金额在请求到达时冻结成 110，它会在 A→B→A
    // 之后才回，才是真正的旧身份迟到回包，不是放行时按新余额现读的 55。
    await row.getByRole('button', { name: '刷新', exact: true }).click();
    await vendorA.waitForBalance(2);
    await expect(quotaSpinner(row)).toBeVisible();

    // 正式保存 B：行头立刻换成 B 的身份，旧 110 先撤下。
    await row.getByRole('button', { name: '编辑', exact: true }).click();
    await expect(editor).toBeVisible();
    await custom().click();
    await editor.locator('[data-settings="endpoint"]').fill(vendorB.url);
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);
    await expect(quotaSpinner(row)).toBeVisible();
    expect((await quotaBalance(row).allTextContents()).join('\n')).not.toContain('110.00');
    await vendorB.waitForBalance(1);
    vendorB.releaseBalance();
    const b = await quota.waitForRead(2);
    expect(b.body.balance).toEqual({ currency: 'USD', amount: 25 });
    await expect(quotaBalance(row)).toContainText('USD 25.00', { timeout: 10_000 });

    // A 的余额已经变成 55；再正式保存回 A，这次必须重查，不能拿第一次的 110。
    vendorA.setBalance('55.00');
    await row.getByRole('button', { name: '编辑', exact: true }).click();
    await expect(editor).toBeVisible();
    await custom().click();
    await editor.locator('[data-settings="endpoint"]').fill(vendorA.url);
    await editor.getByRole('button', { name: '保存', exact: true }).click();
    await expect(editor).toHaveCount(0);
    await expect(row).not.toContainText('110.00');
    await expect(quotaSpinner(row)).toBeVisible();
    expect((await quotaBalance(row).allTextContents()).join('\n')).not.toContain('USD');
    await vendorA.waitForBalance(3);
    vendorA.releaseLatestBalance();
    const fresh = await quota.waitForRead(3);
    expect(fresh.body.balance).toEqual({ currency: 'CNY', amount: 55 });
    await expect(quotaBalance(row)).toContainText('CNY 55.00', { timeout: 10_000 });

    // 真旧 110 放行前，行头已经显示回到 A 的 55：先把这次已落地的显示钉住，
    // 不拿迟到的旧回包证明新值。
    await expect(quotaBalance(row)).toContainText('CNY 55.00');

    // 旧 A 的 110 现在才到：页面真的收到这份正文。
    expect(vendorA.releaseBalance()).toBe(1);
    const late = await quota.waitForRead(4);
    expect(late.body.balance).toEqual({ currency: 'CNY', amount: 110 });
    // DOM 只签实际显示：旧回包是 110，行头显示回到 A 的正式 55；采用/丢弃由单测签。
    await expect(quotaBalance(row)).toContainText('CNY 55.00');
    await expect(quotaBalance(row)).not.toContainText('110.00');
    // 展开编辑仍不另查（与迟到回包无关，单独签行头读口只查一次）。
    await row.getByRole('button', { name: '编辑', exact: true }).click();
    await expect(editor).toBeVisible();
    // 同一身份内展开/收起仍走缓存，不另查；请求账正好是四次生命周期各一发。
    await row.getByRole('button', { name: '收起', exact: true }).click();
    await expect(editor).toHaveCount(0);
    expect(quota.requests()).toBe(4);
    expect(vendorA.balanceRequests()).toBe(3);
    expect(vendorB.balanceRequests()).toBe(1);

    // 行头必须等于正式读：放掉挂起，直读 connection-quota 同是 CNY 55。
    vendorA.setHold({ balance: false });
    const read = await apiPost(request, fixture, { method: 'connection-quota', id: 'deepseek' });
    expect(read.ok()).toBeTruthy();
    const body = await read.json();
    expect(body.balance).toEqual({ currency: 'CNY', amount: 55 });
    await expect(quotaBalance(row)).toContainText('CNY 55.00');
    expect(vendorA.balanceRequests()).toBe(4);
  } finally {
    await vendorB.close();
    await vendorA.close();
    await fixture.close();
  }
});

/// 设置分节切走再切回会重挂模型设置：重挂是一份新身份，行头必须重读当前余额，不拿旧缓存。
test('设置分节重挂后行头按新身份重读余额', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  const vendor = await startVendor({ balance: '110.00' });
  try {
    const updated = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: vendor.url,
      model: 'deepseek-flash',
    });
    expect(updated.ok()).toBeTruthy();

    const quota = await trackQuota(page);
    await page.goto(urlOf(fixture));
    await openSettings(page);
    const row = page.locator('[data-connection="deepseek"]');
    await expect(quotaBalance(row)).toContainText('CNY 110.00', { timeout: 10_000 });
    expect(quota.requests()).toBe(1);

    // 厂商余额变了，页面没有保存动作；切到「执行」再回「模型与连接」重挂。
    vendor.setBalance('55.00');
    await page.getByRole('button', { name: '执行', exact: true }).click();
    await expect(page.locator('[data-settings="model"]')).toHaveCount(0);
    await page.getByRole('button', { name: '模型与连接', exact: true }).click();
    await expect(page.locator('[data-settings="model"]')).toBeVisible({ timeout: 20_000 });

    await expect(quotaBalance(row)).toContainText('CNY 55.00', { timeout: 10_000 });
    expect(vendor.balanceRequests()).toBe(2);
    expect(quota.requests()).toBe(2);
  } finally {
    await vendor.close();
    await fixture.close();
  }
});

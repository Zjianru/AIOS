import { test, expect } from '@playwright/test';
import { createServer } from 'node:http';
import { apiPost, startKernelFixture } from './service-fixture';

/// 连接行头显示余额/套餐余量：只读现有正式 connection-quota，展开编辑不另显示、不另查。
/// 厂商侧是本地 HTTP 边界：真 serve 进程按正式地址请求它，测试只数厂商收到的请求、改它的回包。

type Vendor = {
  url: string;
  balanceRequests: () => number;
  planRequests: () => number;
  setBalance: (value: string) => void;
  setPlan: (interval: number, weekly: number) => void;
  close: () => Promise<void>;
};

async function startVendor(options: {
  balance?: string;
  plan?: { interval: number; weekly: number };
  delayMs?: number;
}): Promise<Vendor> {
  let balance = options.balance ?? null;
  let plan = options.plan ?? null;
  let balanceRequests = 0;
  let planRequests = 0;
  const delay = options.delayMs ?? 0;
  const server = createServer((request, response) => {
    const url = request.url ?? '';
    const reply = (body: string, status = 200) => {
      const send = () => {
        response.writeHead(status, { 'content-type': 'application/json' });
        response.end(body);
      };
      if (delay > 0) setTimeout(send, delay);
      else send();
    };
    if (url.includes('/user/balance')) {
      balanceRequests += 1;
      if (balance === null) {
        reply('{}', 404);
      } else {
        reply(JSON.stringify({ balance_infos: [{ currency: 'CNY', total_balance: balance }] }));
      }
      return;
    }
    if (url.includes('/v1/token_plan/remains')) {
      planRequests += 1;
      if (plan === null) {
        reply('{}', 404);
      } else {
        reply(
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
      }
      return;
    }
    reply('{}', 404);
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
    setBalance: (value) => { balance = value; },
    setPlan: (interval, weekly) => { plan = { interval, weekly }; },
    close: () =>
      new Promise<void>((resolve, reject) =>
        server.close((error) => (error ? reject(error) : resolve())),
      ),
  };
}

const urlOf = (fixture: { baseUrl: string; token: string }) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind';

async function openSettings(page: import('@playwright/test').Page) {
  await page.getByRole('button', { name: '设置', exact: true }).click();
  await expect(page.locator('[data-settings="model"]')).toBeVisible({ timeout: 20_000 });
}

/// 正例：未展开的行就显示厂商币种余额；展开编辑不再出现第二份 quota，也不再多打厂商。
test('行头显示真实余额，展开编辑不重复显示、不重复查', async ({ page, request }) => {
  const fixture = await startKernelFixture();
  const vendor = await startVendor({ balance: '110.00', delayMs: 1_000 });
  try {
    const updated = await apiPost(request, fixture, {
      method: 'connection-update',
      id: 'deepseek',
      endpoint: vendor.url,
      model: 'deepseek-flash',
    });
    expect(updated.ok()).toBeTruthy();

    await page.goto(urlOf(fixture));
    await openSettings(page);
    const row = page.locator('[data-connection="deepseek"]');

    // 没有点「编辑」：查询中行头转圈，随后显示正式回包的值（厂商币种原样）。
    await expect(row.locator('[data-settings="quota-spinner"]')).toBeVisible();
    await expect(row.locator('[data-settings="quota-balance"]')).toContainText('CNY 110.00', {
      timeout: 10_000,
    });
    expect(vendor.balanceRequests()).toBe(1);
    // 更新时间读正式回包的 checkedAt，照原型放在悬停说明里。
    await expect(row.locator('[data-settings="quota-balance"]')).toHaveAttribute('title', /查的/);
    // D90：行头只有正式配额刷新，没有「验证」。
    await expect(row.getByRole('button', { name: '验证', exact: true })).toHaveCount(0);

    // 展开编辑：编辑区不出现 quota 段，也不再发厂商请求。
    await row.getByRole('button', { name: '编辑', exact: true }).click();
    const editor = page.locator('[data-settings="editor"]');
    await expect(editor).toBeVisible();
    await expect(editor.locator('[data-settings="quota"]')).toHaveCount(0);
    await expect(row.locator('[data-settings="quota-balance"]')).toContainText('CNY 110.00');
    await page.waitForTimeout(300);
    expect(vendor.balanceRequests()).toBe(1);

    // 收起再展开也还是同一份缓存，不再查。
    await row.getByRole('button', { name: '收起', exact: true }).click();
    await row.getByRole('button', { name: '编辑', exact: true }).click();
    await expect(editor).toBeVisible();
    await page.waitForTimeout(300);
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
  const vendor = await startVendor({ plan: { interval: 72, weekly: 41 }, delayMs: 400 });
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
    await expect(row).toContainText('5 小时剩 72%', { timeout: 10_000 });
    await expect(row).toContainText('本周剩 41%');
    expect(vendor.planRequests()).toBe(1);
    await expect(row).not.toContainText('重置');

    // 厂商回新值后点行头「刷新」：force 立即重查，不等最小间隔；低于 20% 照原型用等待色。
    vendor.setPlan(15, 88);
    await row.getByRole('button', { name: '刷新', exact: true }).click();
    await expect(row.locator('[data-settings="quota-spinner"]')).toBeVisible();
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

import { test, expect, type APIRequestContext, type Locator, type Page } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * 模型确认卡的两类事实：一次改过十档时逐档列出；同名档里对象键、数组下标和
 * 字面键（`payload[0]`、`a → b`）同值时，卡上仍分得清来源，数组换成键名 "0"
 * 的对象也看得出结构变化。长档名放在窄栏里验名称和值都可读。
 */

const TIERS = Array.from({ length: 10 }, (_, index) => 'tier-' + String(index));
// 档名没有字数上限；这个长度在 640 像素栏里必须换行，值要排到名称下面。
const LONG_NAME =
  '这个档位的名字特别长用来确认窄栏里的事实名称和内容能不能都完整读清楚不需要截断也不需要折叠再补一段让它超过一行的宽度';

const urlOf = (fixture: KernelFixture) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind';

async function send(page: Page, text: string): Promise<void> {
  await page.getByPlaceholder('和 Kind 说…').fill(text);
  await page.getByRole('button', { name: '发送', exact: true }).click();
}

async function d190Shot(page: Page, card: Locator, name: string): Promise<void> {
  const dir = process.env.AIOS_D190_EVIDENCE;
  if (!dir) return;
  await mkdir(dir, { recursive: true });
  await card.scrollIntoViewIfNeeded();
  // 等两帧再做截图：栏宽变化后的排版已经落地。
  await page.evaluate(
    () =>
      new Promise<void>((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
      ),
  );
  await page.screenshot({ path: path.join(dir, name) });
}

async function seedTable(fixture: KernelFixture, request: APIRequestContext) {
  const update = await apiPost(request, fixture, {
    method: 'connection-update',
    id: 'deepseek',
    endpoint: fixture.fakeEndpoint,
    model: 'deepseek-flash',
    models: [{ id: 'deepseek-flash' }, { id: 'deepseek-v4-pro' }],
  });
  expect(update.ok()).toBe(true);
  const seed = await apiPost(request, fixture, {
    method: 'model-settings-update',
    connection: 'deepseek',
    model: 'deepseek-v4-pro',
    requestId: 't135-card-tiers-seed',
    changes: {
      reasoningKind: 'effort',
      efforts: [...TIERS, LONG_NAME],
      effortTable: [
        ...TIERS.map((name) => ({ name, body: { temperature: 0.1 } })),
        {
          name: LONG_NAME,
          body: {
            temperature: 0.1,
            payload: [1],
            'payload[0]': 1,
            shape: [1],
            a: { b: '旧' },
            'a → b': '旧',
            api_key: 'sk-old-secret',
          },
        },
      ],
    },
  });
  expect(seed.ok()).toBe(true);
}

test('确认卡逐档列出十档，字面键与路径语法可辨，长档名在窄栏里读得清', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t135CardTiers: true });
  try {
    await seedTable(fixture, request);
    await page.setViewportSize({ width: 640, height: 900 });
    await page.goto(urlOf(fixture));

    // 第一张卡：十档都改了，每一档一条事实，不能只列前八档再汇总。
    await send(page, '把十个档一起改一下');
    const tenCard = page
      .locator('[data-kind="confirm-card"]')
      .filter({ hasText: '十个档一起改' });
    await expect(tenCard).toBeVisible({ timeout: 30_000 });
    await expect(tenCard).toHaveAttribute('data-state', 'pending');
    const names = await tenCard
      .locator('[data-kind="confirm-fact-name"]')
      .allTextContents();
    const changed = names.filter((name) => name.startsWith('改过的档 '));
    expect(changed).toHaveLength(10);
    for (const tier of TIERS) {
      expect(changed).toContain('改过的档 ' + tier);
    }
    await expect(tenCard).not.toContainText('档一起变了');
    await d190Shot(page, tenCard, 'd190-ten-tiers-640.png');
    await tenCard.getByRole('button', { name: '暂不', exact: true }).click();
    await expect(tenCard).toHaveAttribute('data-state', 'done', { timeout: 30_000 });

    // 第二张卡：长档名、字面键与数组/嵌套同值、数组换成对象；名称和值都要完整可读，
    // 窄栏放不下就上下排。
    await send(page, '把长档名那档的请求字段换一下');
    const longCard = page
      .locator('[data-kind="confirm-card"]')
      .filter({ hasText: '长档名这档的请求字段换了结构' });
    await expect(longCard).toBeVisible({ timeout: 30_000 });
    await expect(longCard).toHaveAttribute('data-state', 'pending');
    const longFact = longCard
      .locator('[data-kind="confirm-fact"]')
      .filter({ hasText: '请求字段 payload' });
    await expect(longFact).toHaveCount(1);
    await expect(longFact.locator('[data-kind="confirm-fact-name"]')).toHaveText(
      '改过的档 ' + LONG_NAME,
    );
    const value = longFact.locator('[data-kind="confirm-fact-value"]');
    // 字面键与路径语法同形时，卡上给字面键加引号；同值的两条都单独写出来。
    await expect(value).toContainText('请求字段 payload[0]：1 → 2');
    await expect(value).toContainText('请求字段 "payload[0]"：1 → 2');
    await expect(value).toContainText('请求字段 shape[0]：1 → 没写');
    await expect(value).toContainText('请求字段 shape → 0：没写 → 2');
    await expect(value).toContainText('请求字段 a → b：旧 → 新');
    await expect(value).toContainText('请求字段 "a → b"：旧 → 新');
    await expect(value).toContainText('请求字段 temperature：0.1 → 0.2');
    const shown = (await value.textContent()) ?? '';
    expect(shown.split('1 → 2').length - 1).toBe(2);
    expect(shown.split('旧 → 新').length - 1).toBe(2);
    await expect(value).toContainText('请求字段 api_key 改了（值不显示）');
    await expect(value).not.toContainText('sk-old-secret');
    await expect(value).not.toContainText('sk-new-secret');
    await expect(value).not.toContainText('请求字段或请求头有改动');
    await expect(value).not.toContainText('…');

    const narrow = await longFact.evaluate((row) => {
      const name = row.querySelector('[data-kind="confirm-fact-name"]') as HTMLElement;
      const value = row.querySelector('[data-kind="confirm-fact-value"]') as HTMLElement;
      const rowBox = row.getBoundingClientRect();
      const nameBox = name.getBoundingClientRect();
      const valueBox = value.getBoundingClientRect();
      return {
        rowClient: row.clientWidth,
        rowScroll: row.scrollWidth,
        rowRight: rowBox.right,
        nameRight: nameBox.right,
        nameBottom: nameBox.bottom,
        valueTop: valueBox.top,
      };
    });
    expect(narrow.rowScroll).toBeLessThanOrEqual(narrow.rowClient + 1);
    expect(narrow.nameRight).toBeLessThanOrEqual(narrow.rowRight + 1);
    // 名称那一行已经放不下值：值排到名称下面，不是被挤在右边一窄条里。
    expect(narrow.valueTop).toBeGreaterThanOrEqual(narrow.nameBottom - 1);
    const cardOverflow = await longCard.evaluate((card) => ({
      client: card.clientWidth,
      scroll: card.scrollWidth,
    }));
    expect(cardOverflow.scroll).toBeLessThanOrEqual(cardOverflow.client + 1);
    await d190Shot(page, longCard, 'd190-long-tier-640.png');

    // 同一张卡放到宽栏：仍然不横向溢出，值不被截断。
    await page.setViewportSize({ width: 1440, height: 900 });
    // 宽栏是另一套三栏布局；重开页面才拿到这套布局下的卡，不用旧页面的排版。
    await page.reload();
    const wideCard = page
      .locator('[data-kind="confirm-card"]')
      .filter({ hasText: '长档名这档的请求字段换了结构' });
    await expect(wideCard).toBeVisible({ timeout: 30_000 });
    await expect(wideCard).toHaveAttribute('data-state', 'pending');
    const wideFact = wideCard
      .locator('[data-kind="confirm-fact"]')
      .filter({ hasText: '请求字段 payload' });
    const wide = await wideFact.evaluate((row) => ({
      client: row.clientWidth,
      scroll: row.scrollWidth,
    }));
    expect(wide.scroll).toBeLessThanOrEqual(wide.client + 1);
    const wideValue = wideFact.locator('[data-kind="confirm-fact-value"]');
    await expect(wideValue).toContainText('请求字段 payload[0]：1 → 2');
    await expect(wideValue).toContainText('请求字段 "payload[0]"：1 → 2');
    await expect(wideValue).toContainText('请求字段 "a → b"：旧 → 新');
    await d190Shot(page, wideCard, 'd190-long-tier-1440.png');
  } finally {
    await fixture.close();
  }
});

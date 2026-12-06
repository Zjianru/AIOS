import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * 设置 › 模型 › 看图：失败回执必须区分本机失败和厂商拒图。
 * 本机临时目录/预检失败回 error 且零看图请求；厂商真拒图才回 text-only。
 */

const settingsUrl = (fixture: KernelFixture) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#settings:model';

async function openVisionSettings(page: Page, fixture: KernelFixture) {
  await page.goto(settingsUrl(fixture));
  await expect(page.locator('[data-settings="vision"]')).toBeVisible({ timeout: 30_000 });
  await expect(
    page.locator('[data-settings="vision"] [data-kind="vision-model"]').first(),
  ).toBeVisible({ timeout: 30_000 });
}

interface VendorRequest {
  method: string;
  url: string;
  at: number;
  body: Record<string, unknown> | { raw: string };
}

interface VisionVendor {
  url: string;
  requests: VendorRequest[];
  close: () => Promise<void>;
}

/**
 * 只认真正的看图请求（POST Messages）。设置页打开时，连接行头会自动查余额/余量
 * （GET /user/balance），也打到同一个假厂商地址；那不是这条用例要数的请求。
 */
function visionRequests(requests: VendorRequest[]): VendorRequest[] {
  return requests.filter(
    (request) => request.method === 'POST' && request.url.includes('/v1/messages'),
  );
}

/** 本机失败时这一发不能有看图请求；下一用例用真出站做负控，证明它真的会红。 */
function expectNoVisionRequests(requests: VendorRequest[]) {
  expect(visionRequests(requests).length, '本机失败不能有看图请求').toBe(0);
}

/** 假厂商：记下方法/URL/到达时间/请求体；Messages 请求回 400，说模型不支持图片。 */
async function startVisionVendor(): Promise<VisionVendor> {
  const requests: VendorRequest[] = [];
  const server = createServer((request, response) => {
    if (request.url?.includes('/v1/models')) {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(
        JSON.stringify({
          data: [{ id: 'deepseek-flash', display_name: 'DeepSeek V4.1 Flash' }],
        }),
      );
      return;
    }
    let body = '';
    request.on('data', (chunk: Buffer) => {
      body += chunk.toString();
    });
    request.on('end', () => {
      let parsed: Record<string, unknown> | { raw: string };
      try {
        parsed = JSON.parse(body) as Record<string, unknown>;
      } catch {
        parsed = { raw: body };
      }
      requests.push({
        method: request.method ?? '',
        url: request.url ?? '',
        at: Date.now(),
        body: parsed,
      });
      response.writeHead(400, { 'content-type': 'application/json' });
      response.end(
        JSON.stringify({
          type: 'error',
          error: {
            type: 'invalid_request_error',
            message: 'image input is not supported by this model',
          },
        }),
      );
    });
  });
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => resolve());
  });
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('厂商 mock 没拿到端口');
  return {
    url: 'http://127.0.0.1:' + String(address.port),
    requests,
    close: () =>
      new Promise<void>((resolve, reject) =>
        server.close((error) => (error ? reject(error) : resolve())),
      ),
  };
}

async function useVisionModel(
  fixture: KernelFixture,
  request: APIRequestContext,
  endpoint: string,
) {
  const update = await apiPost(request, fixture, {
    method: 'connection-update',
    id: 'deepseek',
    endpoint,
    model: 'deepseek-flash',
    models: [{ id: 'deepseek-flash', input: ['text', 'image'] }],
  });
  expect(update.ok(), await update.text()).toBe(true);
  const chain = await apiPost(request, fixture, {
    method: 'settings-update',
    visionModels: [{ connection: 'deepseek', model: 'deepseek-flash' }],
  });
  expect(chain.ok(), await chain.text()).toBe(true);
}

test('看图：本机临时目录失败回 error，不谎称模型拒图且零看图请求', async ({ page, request }) => {
  test.setTimeout(120_000);
  const missingTmpDir = path.join(tmpdir(), 'aios-t135-vision-missing-' + randomUUID());
  const fixture = await startKernelFixture({ serveTmpDir: missingTmpDir });
  const vendor = await startVisionVendor();
  try {
    await useVisionModel(fixture, request, vendor.url);
    await openVisionSettings(page, fixture);
    const vision = page.locator('[data-settings="vision"] [data-kind="vision-model"]').first();
    await vision.getByRole('button', { name: '测试看图', exact: true }).click();
    await expect(vision).toHaveAttribute('data-test-state', 'error', { timeout: 60_000 });
    await expect(vision).toContainText('测试图临时目录创建失败');
    await expect(vision).not.toContainText('图片请求被模型拒绝');
    // 打开设置页时行头查余额/余量也会打到这个假地址；零断言只数看图这一发。
    expectNoVisionRequests(vendor.requests);
  } finally {
    await vendor.close();
    await fixture.close();
  }
});

test('看图：厂商真拒图回 text-only，请求确实带图到达厂商', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  const vendor = await startVisionVendor();
  try {
    await useVisionModel(fixture, request, vendor.url);
    await openVisionSettings(page, fixture);
    const vision = page.locator('[data-settings="vision"] [data-kind="vision-model"]').first();
    await vision.getByRole('button', { name: '测试看图', exact: true }).click();
    await expect(vision).toHaveAttribute('data-test-state', 'textOnly', { timeout: 60_000 });
    await expect(vision).toContainText('图片请求被模型拒绝');
    // 负控：真发看图请求时，上一条的零断言必须红；同一个判定要能数到这次出站。
    const sent = visionRequests(vendor.requests);
    expect(sent.length, '真拒图前看图请求必须到达厂商').toBeGreaterThanOrEqual(1);
    expect(() => expectNoVisionRequests(vendor.requests)).toThrow('本机失败不能有看图请求');
    expect(
      sent.some((request) => JSON.stringify(request.body).includes('"type":"image"')),
      '发到厂商的看图请求里要有图片块：' + JSON.stringify(sent),
    ).toBe(true);
  } finally {
    await vendor.close();
    await fixture.close();
  }
});

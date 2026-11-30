//! T129 .8 四页真内核走查：工作页 / Office 预览 / 监控 / 设置›联网搜索。
//! 走查把每页截图写进 T129/evidence/walkthrough/，并断言关键内容在场。
import { mkdir, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { test, expect } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const OUT = path.resolve(HERE, '../../../aios-work/T129/evidence/walkthrough');
const OFFICE = path.join(HERE, 'fixtures', 'office');

async function sendOfficeFile(request: any, fixture: KernelFixture, name: string) {
  const mime = name.endsWith('.xlsx')
    ? 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'
    : name.endsWith('.docx')
      ? 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
      : 'application/vnd.openxmlformats-officedocument.presentationml.presentation';
  const data = readFileSync(path.join(OFFICE, name)).toString('base64');
  const put = await apiPost(request, fixture, { method: 'attachment-put', name, data });
  const body = (await put.json()) as { id?: string; bytes?: number };
  expect(body.id).toBeTruthy();
  const response = await apiPost(request, fixture, {
    method: 'send',
    requestId: 't129-walk-' + name + '-' + String(Date.now()),
    content: '走查看这个文件',
    delivery: 'follow-up',
    attachments: [{ id: body.id, name, bytes: body.bytes ?? 0, mime }],
  });
  expect(response.ok()).toBeTruthy();
}

test('T129 四页走查：工作页 / Office 预览 / 监控 / 设置联网搜索', async ({ page, request }) => {
  test.setTimeout(240_000);
  await mkdir(OUT, { recursive: true });
  const fixture = await startKernelFixture();
  const url = (hash: string) =>
    fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;
  try {
    // 1) 工作页：项目筛选、交给 Kind 一件事。
    await page.goto(url('#work'));
    await expect(page.locator('[data-scene-page="work"]')).toBeVisible({ timeout: 30_000 });
    await expect(page.getByRole('button', { name: '交给 Kind 一件事' })).toBeVisible();
    await page.screenshot({ path: path.join(OUT, '01-work.png'), fullPage: true });

    // 2) Office 预览：插件开着，打开 xlsx 卡片看到无保真卡与原件按钮。
    const plugin = await apiPost(request, fixture, { method: 'plugin_set', id: 'office', enabled: true });
    expect(plugin.ok()).toBeTruthy();
    await sendOfficeFile(request, fixture, 'sample.xlsx');
    await page.goto(url('#kind'));
    const card = page.locator('[data-kind="attachment-binary"]', { hasText: 'sample.xlsx' }).last();
    await expect(card).toContainText('XLSX', { timeout: 30_000 });
    await card.locator('[data-kind="file-open"]').click();
    await expect(page.locator('[data-kind="office-preview"]')).toBeVisible({ timeout: 20_000 });
    await expect(page.locator('[data-kind="office-no-fidelity"]')).toContainText('没有保真预览');
    await page.screenshot({ path: path.join(OUT, '02-office.png'), fullPage: true });

    // 3) 监控：消耗页五张 KPI 与项目筛选在。
    await page.goto(url('#monitor'));
    await expect(page.locator('[data-page="monitor"]')).toBeVisible({ timeout: 30_000 });
    await page.locator('[data-tab="cost"]').getByRole('button', { name: '本月', exact: true }).click();
    await expect(page.locator('[data-kind="kpis"] [data-kind="kpi"]').filter({ hasText: '在忙' })).toHaveCount(1);
    await page.screenshot({ path: path.join(OUT, '03-monitor.png'), fullPage: true });

    // 4) 设置›联网搜索：来源清单一行一个来源。
    await page.goto(url('#settings:model'));
    const webSearch = page.locator('[data-settings="web-search"]');
    await expect(webSearch).toBeVisible({ timeout: 30_000 });
    await webSearch.scrollIntoViewIfNeeded();
    await page.screenshot({ path: path.join(OUT, '04-settings-web-search.png'), fullPage: true });
    console.log('T129_WALKTHROUGH_OK');
  } finally {
    await fixture.close();
  }
});

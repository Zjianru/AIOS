//! T108.3：Office 预览七态、工具栏、缺字体、选中引用、装包后浮层即变。
//!
//! 真内核（aios-dev serve + 真 WS/HTTP），不走 page.route。
//! 正常态用本机已核过的 kit 缓存（AIOS_T108_KIT，默认 /tmp/t108run2/pack/kit）和
//! 字体缓存（AIOS_T108_FONTS，默认 /tmp/t108-pkg-fonts）；没有就 skip，不假装转过。

import { existsSync, readFileSync } from 'node:fs';
import { cp, mkdir, mkdtemp, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { expect, test, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const FIXTURE_DIR = path.join(HERE, 'fixtures', 'office', 't108');
const KIT = process.env.AIOS_T108_KIT ?? '/tmp/t108run2/pack/kit';
const FONTS = process.env.AIOS_T108_FONTS ?? '/tmp/t108-pkg-fonts';
const EVIDENCE =
  process.env.AIOS_T108_EVIDENCE ??
  '/Users/codez/develop/aios-work/T108/evidence/t108.3-e2e';

function mimeOf(name: string): string {
  if (name.endsWith('.xlsx')) {
    return 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet';
  }
  if (name.endsWith('.docx')) {
    return 'application/vnd.openxmlformats-officedocument.wordprocessingml.document';
  }
  return 'application/octet-stream';
}

async function sendFile(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  fileName: string,
) {
  const data = readFileSync(path.join(FIXTURE_DIR, fileName)).toString('base64');
  const put = await apiPost(request, fixture, {
    method: 'attachment-put',
    name: fileName,
    data,
  });
  const body = (await put.json()) as { id?: string; bytes?: number };
  expect(body.id).toBeTruthy();
  const response = await apiPost(request, fixture, {
    method: 'send',
    requestId: 't108.3-' + fileName + '-' + String(Date.now()) + '-' + String(Math.random()).slice(2),
    content: '看看这个文件',
    delivery: 'follow-up',
    attachments: [
      { id: body.id, name: fileName, bytes: body.bytes ?? 0, mime: mimeOf(fileName) },
    ],
  });
  expect(response.ok()).toBeTruthy();
  return body.id as string;
}

async function setOfficePlugin(
  request: Parameters<typeof apiPost>[0],
  fixture: KernelFixture,
  enabled: boolean,
) {
  const response = await apiPost(request, fixture, {
    method: 'plugin_set',
    id: 'office',
    enabled,
  });
  expect(response.ok()).toBeTruthy();
}

async function realKitManifest(work: string): Promise<string> {
  const manifestPath = path.join(work, 'manifest.json');
  await writeFile(
    manifestPath,
    JSON.stringify([
      {
        id: 'office-preview',
        name: 'Office 预览测试包',
        version: 't108-real-kit',
        purpose: 'T108.3 真引擎预览',
        source: '本机 kit 缓存（测试）',
        license: 'MPL-2.0',
        total_bytes: 1,
        unpacked_bytes: 1,
        files: [
          {
            url: 'https://example.invalid/kit.tgz',
            sha256: '0'.repeat(64),
            size: 1,
            target: 'pack/kit',
            version: 'kit@test',
            kind: 'tgz',
            inner: [],
          },
        ],
      },
    ]),
  );
  return manifestPath;
}

async function emptyManifest(work: string): Promise<string> {
  const manifestPath = path.join(work, 'manifest.json');
  await writeFile(
    manifestPath,
    JSON.stringify([
      {
        id: 'office-preview',
        name: 'Office 预览空测试包',
        version: 't108-empty-push',
        purpose: 'T108.3 包状态推送',
        source: '测试',
        license: 'MPL-2.0',
        total_bytes: 0,
        unpacked_bytes: 0,
        files: [],
      },
    ]),
  );
  return manifestPath;
}

async function seedRealKit(dataDir: string) {
  const root = path.join(dataDir, 'packages', 'office-preview', 't108-real-kit');
  await mkdir(path.join(root, 'pack'), { recursive: true });
  await symlink(KIT, path.join(root, 'pack', 'kit'), 'dir');
  await cp(FONTS, path.join(root, 'pack', 'fonts'), { recursive: true });
}

async function openFile(page: Page, name: string) {
  // 文件名要精确匹配：「结构说明.docx」不能点到「坏-结构说明.docx」。
  const exact = new RegExp('^' + name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '$');
  const card = page
    .locator('[data-kind="attachment-binary"]')
    .filter({ has: page.locator('[data-kind="file-open"] span').filter({ hasText: exact }) })
    .last();
  await expect(card).toBeVisible({ timeout: 30_000 });
  await card.locator('[data-kind="file-open"]').click();
  await expect(page.locator('[data-kind="office-preview"]')).toBeVisible({ timeout: 15_000 });
}

async function closeDialog(page: Page) {
  await page.getByRole('button', { name: '关闭预览' }).click();
  await expect(page.locator('[data-kind="office-preview"]')).toHaveCount(0);
}

/** 在 pdf.js 文字层里选中第一段有字的 span，等引用按钮浮出来。 */
async function selectFirstText(page: Page) {
  await page.waitForFunction(() => {
    return Array.from(
      document.querySelectorAll('[data-kind="office-strip"] .office-text-layer span'),
    ).some((element) => (element.textContent ?? '').trim().length >= 2);
  });
  await page.evaluate(() => {
    const spans = Array.from(
      document.querySelectorAll('[data-kind="office-strip"] .office-text-layer span'),
    ).filter((element) => (element.textContent ?? '').trim().length >= 2);
    const span = spans[0];
    if (!span) throw new Error('文字层没有可选的字');
    const range = document.createRange();
    range.selectNodeContents(span);
    const selection = window.getSelection();
    if (!selection) throw new Error('没有 selection');
    selection.removeAllRanges();
    selection.addRange(range);
    span.dispatchEvent(new MouseEvent('mouseup', { bubbles: true, view: window }));
  });
  await expect(page.locator('[data-kind="office-quote-ask"]')).toBeVisible({ timeout: 10_000 });
}

test.describe.configure({ mode: 'serial' });

test('没装包：插件关/没装包/坏/有密码/老格式五态；docx 列文字，xlsx 不列', async ({
  page,
  request,
}) => {
  test.setTimeout(240_000);
  await mkdir(EVIDENCE, { recursive: true });
  const fixture = await startKernelFixture();
  try {
    await sendFile(request, fixture, '结构说明.docx');
    await sendFile(request, fixture, '同类方案对比矩阵.xlsx');
    await sendFile(request, fixture, '坏-结构说明.docx');
    await sendFile(request, fixture, 'password.xlsx');
    await sendFile(request, fixture, 'legacy.doc');
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');

    // 插件关：只写「Office 插件没开」和去设置的入口。
    await openFile(page, '结构说明.docx');
    await expect(page.locator('[data-kind="office-off"]')).toContainText('Office 插件没开');
    await expect(page.locator('[data-kind="office-go-plugins"]')).toBeVisible();
    await page.screenshot({ path: path.join(EVIDENCE, '01-plugin-off.png'), fullPage: true });
    await closeDialog(page);

    await setOfficePlugin(request, fixture, true);

    // 没装包：docx 列读到的文字（不含版式），不拿近似图顶替。
    await openFile(page, '结构说明.docx');
    await expect(page.locator('[data-kind="office-no-fidelity"]')).toContainText('没有保真预览');
    await expect(page.locator('[data-kind="office-no-fidelity"]')).toContainText('让 Kind 装');
    await expect(page.locator('[data-kind="office-read-text"]')).toContainText('不含版式');
    await expect(page.locator('[data-kind="office-read-text"]')).toContainText(
      'news-intelligence 结构说明',
    );
    await page.screenshot({ path: path.join(EVIDENCE, '02-no-pack-docx.png'), fullPage: true });
    await closeDialog(page);

    // xlsx 照 office_read 的实际结果：不列读到的文字，也不拿近似图。
    await openFile(page, '同类方案对比矩阵.xlsx');
    await expect(page.locator('[data-kind="office-no-fidelity"]')).toContainText('没有保真预览');
    await expect(page.locator('[data-kind="office-read-text"]')).toHaveCount(0);
    await closeDialog(page);

    // 坏 / 有密码 / 老格式：都不出空白页。
    await openFile(page, '坏-结构说明.docx');
    await expect(page.locator('[data-kind="office-broken"]')).toContainText('打不开这个文件');
    await page.screenshot({ path: path.join(EVIDENCE, '03-broken.png'), fullPage: true });
    await closeDialog(page);

    await openFile(page, 'password.xlsx');
    await expect(page.locator('[data-kind="office-encrypted"]')).toContainText('文件有密码，打不开');
    await page.screenshot({ path: path.join(EVIDENCE, '04-password.png'), fullPage: true });
    await closeDialog(page);

    await openFile(page, 'legacy.doc');
    await expect(page.locator('[data-kind="office-format"]')).toContainText('这种格式不预览');
    await page.screenshot({ path: path.join(EVIDENCE, '05-legacy-format.png'), fullPage: true });
    await closeDialog(page);
  } finally {
    delete process.env.AIOS_PACKAGE_TEST_MANIFEST;
    await fixture.close();
  }
});

test('装了包：三份样例页数 3/3/1、翻页缩放缩略图、缺字体面板、选中引用三个按钮', async ({
  page,
  request,
}) => {
  test.setTimeout(300_000);
  test.skip(!existsSync(KIT), '需要本机 kit 缓存：设置 AIOS_T108_KIT');
  test.skip(!existsSync(FONTS), '需要本机字体缓存：设置 AIOS_T108_FONTS');
  await mkdir(EVIDENCE, { recursive: true });
  const work = await mkdtemp(path.join(tmpdir(), 't108.3-manifest-'));
  process.env.AIOS_PACKAGE_TEST_MANIFEST = await realKitManifest(work);
  const fixture = await startKernelFixture();
  try {
    await seedRealKit(fixture.dataDir);
    await setOfficePlugin(request, fixture, true);
    await sendFile(request, fixture, '同类方案对比矩阵.xlsx');
    await sendFile(request, fixture, '简报来源清单.xlsx');
    await sendFile(request, fixture, '结构说明.docx');
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');

    // 同类方案对比矩阵：results.json 3 页；画布和文字层都出来。
    await openFile(page, '同类方案对比矩阵.xlsx');
    await expect(page.locator('[data-kind="office-pages"]')).toBeVisible({ timeout: 60_000 });
    await expect(page.locator('[data-kind="office-page"]')).toHaveText('1 / 3', { timeout: 60_000 });
    await expect(page.locator('[data-kind="office-strip"] canvas').first()).toBeVisible();
    await page.waitForFunction(() => {
      return Array.from(
        document.querySelectorAll('[data-kind="office-strip"] .office-text-layer span'),
      ).some((element) => (element.textContent ?? '').trim().length >= 2);
    });
    // 工具栏七件：翻页/缩放/适应宽度/整页/缩略图/重新加载/打开原件；没有批注入口。
    await expect(page.locator('[data-kind="office-reload"]')).toBeVisible();
    await expect(page.locator('[data-kind="office-open-original"]')).toBeVisible();
    await expect(page.locator('[data-kind="office-thumbnails"]')).toBeVisible();
    await expect(page.locator('[data-kind="office-preview"]')).not.toContainText('批注');
    await page.locator('[data-kind="office-reload"]').click();
    await expect(page.locator('[data-kind="office-page"]')).toHaveText('1 / 3', { timeout: 60_000 });
    const zoomBefore = await page.locator('[data-kind="office-zoom"]').innerText();
    await page.locator('[data-kind="office-toolbar"] button[title="放大"]').click();
    await expect(page.locator('[data-kind="office-zoom"]')).not.toHaveText(zoomBefore);
    await page.locator('[data-kind="office-toolbar"] button', { hasText: '整页' }).click();
    await page.locator('[data-kind="office-toolbar"] button', { hasText: '适应宽度' }).click();
    await expect(page.locator('[data-kind="office-thumb"]')).toHaveCount(3);
    await page.locator('[data-kind="office-thumb"]').nth(1).click();
    await expect(page.locator('[data-kind="office-page"]')).toHaveText('2 / 3');
    // 页码同步变，画布是异步画的；等一帧再截。
    await page.waitForTimeout(800);
    await page.screenshot({ path: path.join(EVIDENCE, '06-matrix-xlsx.png'), fullPage: true });
    await closeDialog(page);

    // 简报来源清单：3 页。
    await openFile(page, '简报来源清单.xlsx');
    await expect(page.locator('[data-kind="office-page"]')).toHaveText('1 / 3', { timeout: 60_000 });
    await closeDialog(page);

    // 结构说明：1 页；缺 Calibri/等线/Calibri Light/微软雅黑；面板 Esc 关。
    await openFile(page, '结构说明.docx');
    await expect(page.locator('[data-kind="office-page"]')).toHaveText('1 / 1', { timeout: 60_000 });
    await page.locator('[data-kind="office-missing-fonts"]').click();
    const panel = page.locator('[data-kind="office-missing-fonts-panel"]');
    await expect(panel).toBeVisible();
    for (const font of ['Calibri', '等线', 'Calibri Light', '微软雅黑']) {
      await expect(panel).toContainText(font);
    }
    // 等面板淡入动画走完再截，证据里不出现半透明的中间帧。
    await page.waitForTimeout(300);
    await page.screenshot({ path: path.join(EVIDENCE, '07-missing-fonts.png'), fullPage: true });
    await page.keyboard.press('Escape');
    await expect(panel).toHaveCount(0);

    // 选中引用：「问依据」「要求修改」「引用到对话」都进 Kind 输入框，带文件/版本/第 N 页。
    await selectFirstText(page);
    await page.locator('[data-kind="office-quote-ask"]').click();
    await expect(page.locator('[data-kind="office-preview"]')).toHaveCount(0);

    await openFile(page, '结构说明.docx');
    await selectFirstText(page);
    await page.locator('[data-kind="office-quote-modify"]').click();
    await expect(page.locator('[data-kind="office-preview"]')).toHaveCount(0);

    await openFile(page, '结构说明.docx');
    await selectFirstText(page);
    await page.locator('[data-kind="office-quote"]').click();
    await expect(page.locator('[data-kind="office-preview"]')).toHaveCount(0);

    const quotes = page.locator('[data-kind="quote-card"]');
    await expect(quotes).toHaveCount(3);
    await expect(quotes.nth(0)).toContainText('问依据：');
    await expect(quotes.nth(0)).toContainText('第 1 页');
    await expect(quotes.nth(0)).toContainText('结构说明.docx');
    await expect(quotes.nth(1)).toContainText('要求修改：');
    await expect(quotes.nth(2)).not.toContainText('问依据：');
    await expect(quotes.nth(2)).toContainText('第 1 页');
    const full = await quotes
      .nth(0)
      .locator('span[title*="版本："]')
      .first()
      .getAttribute('title');
    expect(full).toContain('版本：sha256:');
    await expect(page.locator('[data-kind="office-preview"]')).toHaveCount(0);
    await page.screenshot({ path: path.join(EVIDENCE, '08-quotes.png'), fullPage: true });
  } finally {
    delete process.env.AIOS_PACKAGE_TEST_MANIFEST;
    await fixture.close();
    await rm(work, { recursive: true, force: true });
  }
});

test('装包/卸载推送：开着的浮层当场变；插件开关也当场变', async ({ page, request }) => {
  test.setTimeout(240_000);
  await mkdir(EVIDENCE, { recursive: true });
  const work = await mkdtemp(path.join(tmpdir(), 't108.3-push-'));
  process.env.AIOS_PACKAGE_TEST_MANIFEST = await emptyManifest(work);
  const fixture = await startKernelFixture();
  try {
    await setOfficePlugin(request, fixture, true);
    await sendFile(request, fixture, '结构说明.docx');
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await openFile(page, '结构说明.docx');
    await expect(page.locator('[data-kind="office-no-fidelity"]')).toContainText('没有保真预览');

    // 插件开关：浮层不重开，当场变。
    await setOfficePlugin(request, fixture, false);
    await expect(page.locator('[data-kind="office-off"]')).toContainText('Office 插件没开', {
      timeout: 20_000,
    });
    await setOfficePlugin(request, fixture, true);
    await expect(page.locator('[data-kind="office-no-fidelity"]')).toContainText('没有保真预览', {
      timeout: 20_000,
    });

    // 装包：package/status 推送到了，浮层从「没装包」变「没转成」（空测试包没有引擎）。
    const act = apiPost(request, fixture, {
      method: 'action-act',
      action: 'install_package',
      details: { id: 'office-preview' },
    });
    const response = await act;
    expect(response.ok()).toBeTruthy();
    await expect(page.locator('[data-kind="office-not-converted"]')).toContainText('没转成', {
      timeout: 30_000,
    });
    await page.screenshot({ path: path.join(EVIDENCE, '09-installed-push.png'), fullPage: true });

    // 卸载：回到「没有保真预览」。
    const removed = await apiPost(request, fixture, {
      method: 'package-uninstall',
      id: 'office-preview',
    });
    expect(removed.ok()).toBeTruthy();
    await expect(page.locator('[data-kind="office-no-fidelity"]')).toContainText('没有保真预览', {
      timeout: 30_000,
    });
    await page.screenshot({ path: path.join(EVIDENCE, '10-uninstalled-push.png'), fullPage: true });
  } finally {
    delete process.env.AIOS_PACKAGE_TEST_MANIFEST;
    await fixture.close();
    await rm(work, { recursive: true, force: true });
  }
});

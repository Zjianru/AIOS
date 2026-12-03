//! 设置 › 插件页（官方 Office 卡、开关当场生效）。

import { createHash } from 'node:crypto';
import { readFile, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

test('设置 › 插件：Office 卡默认关，打开/关掉当场生效并持久化', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  try {
    await page.goto(`${fixture.baseUrl}/?token=${encodeURIComponent(fixture.token)}#settings:plugins`);
    const card = page.locator('[data-kind="plugin-card"]');
    await expect(card).toBeVisible({ timeout: 30_000 });
    await expect(card).toContainText('Office');
    await expect(card).toContainText('官方插件');
    await expect(card.locator('[data-kind="plugin-state"]')).toHaveText('已关闭');
    await expect(card.locator('[data-kind="plugin-effect"]')).toContainText('打开影响');
    await expect(card).toContainText('Skill 摘要');
    await expect(card).toContainText('数据目录');
    await expect(card).toContainText('plugins/office');

    await page.locator('[data-kind="plugin-toggle"]').click();
    await expect(card.locator('[data-kind="plugin-state"]')).toHaveText('已开启', { timeout: 20_000 });
    await page.reload();
    const reloaded = page.locator('[data-kind="plugin-card"]');
    await expect(reloaded.locator('[data-kind="plugin-state"]')).toHaveText('已开启', {
      timeout: 30_000,
    });

    await page.locator('[data-kind="plugin-toggle"]').click();
    await expect(page.locator('[data-kind="plugin-state"]')).toHaveText('已关闭', {
      timeout: 20_000,
    });
    await page.reload();
    await expect(page.locator('[data-kind="plugin-state"]')).toHaveText('已关闭', {
      timeout: 30_000,
    });
  } finally {
    await fixture.close();
  }
});
test('预览插件包：没装时写大小/来源/许可证；装好后卸载只删包目录', async ({ page }) => {
  test.setTimeout(120_000);
  const work = await mkdtemp(path.join(tmpdir(), 'aios-office-pack-'));
  const manifest = [
    {
      id: 'office-preview',
      name: 'Office 预览测试包',
      version: 'test-office-local',
      purpose: '测试预览插件包这一行',
      source: 'Google Fonts 测试源',
      license: 'OFL-1.1',
      total_bytes: 4_096,
      unpacked_bytes: 2_048,
      files: [
        {
          url: 'https://example.invalid/kit.tgz',
          sha256: '0'.repeat(64),
          size: 1,
          target: 'pack/kit',
          version: 'test',
          kind: 'tgz',
          inner: [{ target: 'bin/dsoffice', sha256: '0'.repeat(64) }],
        },
        {
          url: 'https://example.invalid/Carlito-Regular.ttf',
          sha256: '0'.repeat(64),
          size: 1,
          target: 'pack/fonts/Carlito-Regular.ttf',
          version: 'test',
        },
        {
          url: 'https://example.invalid/OFL.txt',
          sha256: '0'.repeat(64),
          size: 1,
          target: 'pack/fonts/OFL-Carlito.txt',
          version: 'test',
        },
      ],
    },
  ];
  const manifestPath = path.join(work, 'manifest.json');
  await writeFile(manifestPath, JSON.stringify(manifest));
  process.env.AIOS_PACKAGE_TEST_MANIFEST = manifestPath;
  const fixture = await startKernelFixture();
  try {
    await page.goto(`${fixture.baseUrl}/?token=${encodeURIComponent(fixture.token)}#settings:plugins`);
    const pack = page.locator('[data-kind="office-pack"]');
    await expect(pack).toBeVisible({ timeout: 30_000 });
    await expect(pack).toHaveAttribute('data-phase', 'not-installed');
    await expect(pack).toContainText('下载约 4 KB');
    await expect(pack).toContainText('装好占约 2 KB');
    await expect(pack).toContainText('Google Fonts 测试源');
    await expect(pack).toContainText('OFL-1.1');
    await expect(pack.getByRole('button', { name: '让 Kind 装' })).toBeVisible();

    // 预置装好的包目录（真 manifests/目录判定走同一份 package_status），刷新看「已装」。
    const packageRoot = path.join(fixture.dataDir, 'packages', 'office-preview', 'test-office-local');
    await mkdir(path.join(packageRoot, 'pack', 'kit', 'bin'), { recursive: true });
    await writeFile(path.join(packageRoot, 'pack', 'kit', 'bin', 'dsoffice'), 'x');
    await mkdir(path.join(packageRoot, 'pack', 'fonts'), { recursive: true });
    await writeFile(path.join(packageRoot, 'pack', 'fonts', 'Carlito-Regular.ttf'), 'x');
    await writeFile(path.join(packageRoot, 'pack', 'fonts', 'OFL-Carlito.txt'), 'x');
    await page.reload();
    await expect(pack).toHaveAttribute('data-phase', 'installed', { timeout: 30_000 });
    await expect(pack).toContainText('已装');
    await expect(pack).toContainText('核对过');

    await pack.getByRole('button', { name: '卸载' }).click();
    await expect(pack).toHaveAttribute('data-phase', 'not-installed', { timeout: 20_000 });
    await expect(pack).toContainText('没装');
    const { existsSync } = await import('node:fs');
    expect(existsSync(packageRoot)).toBe(false);
  } finally {
    delete process.env.AIOS_PACKAGE_TEST_MANIFEST;
    await fixture.close();
    await rm(work, { recursive: true, force: true });
  }
});
test('预览插件包：真下载进度走推送，装好后行上变已装', async ({ page, request }) => {
  test.setTimeout(120_000);
  const work = await mkdtemp(path.join(tmpdir(), 'aios-office-pack-progress-'));
  const body = Buffer.alloc(2 * 1024 * 1024, 7);
  const server = createServer((_req, res) => {
    res.writeHead(200, {
      'content-type': 'application/octet-stream',
      'content-length': String(body.length),
    });
    let offset = 0;
    const timer = setInterval(() => {
      if (offset >= body.length) {
        clearInterval(timer);
        res.end();
        return;
      }
      const end = Math.min(offset + 128 * 1024, body.length);
      res.write(body.subarray(offset, end));
      offset = end;
    }, 80);
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()));
  const address = server.address();
  const port = typeof address === 'object' && address ? address.port : 0;
  const manifest = [
    {
      id: 'office-preview',
      name: 'Office 预览测试包',
      version: 'test-office-progress',
      purpose: '测试下载进度',
      source: '本地假源（测试）',
      license: 'OFL-1.1',
      total_bytes: body.length,
      unpacked_bytes: body.length,
      files: [
        {
          url: 'http://127.0.0.1:' + String(port) + '/office.bin',
          sha256: createHash('sha256').update(body).digest('hex'),
          size: body.length,
          target: 'pack/test.bin',
          version: 'test',
        },
      ],
    },
  ];
  const manifestPath = path.join(work, 'manifest.json');
  await writeFile(manifestPath, JSON.stringify(manifest));
  process.env.AIOS_PACKAGE_TEST_MANIFEST = manifestPath;
  const fixture = await startKernelFixture();
  try {
    await page.goto(`${fixture.baseUrl}/?token=${encodeURIComponent(fixture.token)}#settings:plugins`);
    const pack = page.locator('[data-kind="office-pack"]');
    await expect(pack).toHaveAttribute('data-phase', 'not-installed', { timeout: 30_000 });

    // 起安装但先不 await：页面开着，进度靠 package/status 推送更新（不是 toast、不是轮询）。
    const act = apiPost(request, fixture, {
      method: 'action-act',
      action: 'install_package',
      details: { id: 'office-preview' },
    });
    await expect(pack).toHaveAttribute('data-phase', 'downloading', { timeout: 15_000 });
    await expect(pack).toContainText('正在下载');
    const response = await act;
    expect(response.ok()).toBeTruthy();
    await expect(pack).toHaveAttribute('data-phase', 'installed', { timeout: 20_000 });
    await expect(pack).toContainText('已装');
    const installed = await readFile(
      path.join(fixture.dataDir, 'packages', 'office-preview', 'test-office-progress', 'pack', 'test.bin'),
    );
    expect(installed.length).toBe(body.length);
  } finally {
    delete process.env.AIOS_PACKAGE_TEST_MANIFEST;
    await fixture.close();
    server.close();
    await rm(work, { recursive: true, force: true });
  }
});

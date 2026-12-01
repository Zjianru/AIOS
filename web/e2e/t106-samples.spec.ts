import { test, expect } from '@playwright/test';
import { readdir, stat } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startKernelFixture } from './service-fixture';

/** 技能页：12 个样例逐个导入安装，#ability:<id> 三标签、文件数/总大小=磁盘、
 * 缺文件、夹外、二进制/超大不能预览。 */

async function diskCounts(dir: string): Promise<{ files: number; bytes: number }> {
  let files = 0;
  let bytes = 0;
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    if (entry.name === '.git') continue;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      const sub = await diskCounts(full);
      files += sub.files;
      bytes += sub.bytes;
    } else if (entry.isSymbolicLink()) {
      files += 1;
    } else {
      files += 1;
      bytes += (await stat(full)).size;
    }
  }
  return { files, bytes };
}

function bytesLabel(size: number): string {
  if (size < 1024) return size + ' B';
  if (size < 1024 * 1024) return (size / 1024).toFixed(1) + ' KiB';
  return (size / 1024 / 1024).toFixed(1) + ' MiB';
}

test('12 个样例：三标签、文件数/总大小=磁盘、缺文件、夹外、二进制/超大', async ({
  page,
  request,
}) => {
  test.setTimeout(240_000);
  const fixture = await startKernelFixture({ skillSamples: true });
  try {
    const sent = await apiPost(request, fixture, {
      method: 'send',
      requestId: 't106-samples-' + String(Date.now()),
      content: '把这 12 个样例技能都取来',
      delivery: 'follow-up',
    });
    expect(sent.ok()).toBeTruthy();

    // 等最后一个导入也补完草稿：工具按顺序跑，前面的都已就绪。
    let ready = false;
    let lastSeen: any = null;
    for (let index = 0; index < 120; index += 1) {
      const response = await apiPost(request, fixture, { method: 'skill-import-read' });
      const raw = await response.text();
      expect(response.ok(), raw).toBeTruthy();
      const body = JSON.parse(raw);
      lastSeen = body.preview;
      if (
        body.preview?.importId === 12 &&
        body.preview.skills.every((skill: any) => skill.draft?.name && skill.draft?.when)
      ) {
        ready = true;
        break;
      }
      await page.waitForTimeout(500);
    }
    if (!ready) {
      const { readFile: readSession } = await import('node:fs/promises');
      const root = JSON.parse(
        await readSession(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
      );
      const events = (await readSession(
        path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl'),
        'utf8',
      ))
        .trim()
        .split(String.fromCharCode(10))
        .slice(1)
        .map((line) => JSON.parse(line) as { type: string; data?: any });
      console.log(
        '技能样例 debug',
        JSON.stringify({
          lastSeen,
          calls: events.filter((event) => event.type === 'tool/call').map((event) => event.data?.name),
          results: events
            .filter((event) => event.type === 'tool/result')
            .map((event) => ({ id: event.data?.id, error: event.data?.error }))
            .slice(-8),
        }),
      );
    }
    expect(ready, '12 个导入都取好并补完草稿').toBeTruthy();

    const expected = [
      'binary',
      'brainstorming',
      'cursor-mdc',
      'missing-ref',
      'no-frontmatter',
      'oversized-or-nonutf8',
      'prompt-md',
      'readme-only',
      'script-heavy',
      'single-file',
      'status-report',
      'systematic-debugging',
      'wechat-layout',
    ];
    for (let importId = 1; importId <= 12; importId += 1) {
      const readResponse = await apiPost(request, fixture, {
        method: 'skill-import-read',
        importId,
      });
      const raw = await readResponse.text();
      expect(readResponse.ok(), raw).toBeTruthy();
      const preview = JSON.parse(raw).preview;
      expect(preview.importId).toBe(importId);
      const selections = preview.skills.map((skill: any) => ({
        skillId: skill.skillId,
        choice: 'new',
      }));
      const install = await apiPost(request, fixture, {
        method: 'skill-import-install',
        requestId: 't106-samples-install-' + String(importId),
        importId,
        selections,
      });
      const installRaw = await install.text();
      expect(install.ok(), installRaw).toBeTruthy();
    }

    const listResponse = await apiPost(request, fixture, { method: 'skill-list' });
    const listBody = JSON.parse(await listResponse.text());
    const names = listBody.skills.map((skill: any) => skill.id).sort();
    expect(names).toEqual([...expected].sort());

    const errors: string[] = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#ability',
    );
    await expect(page.locator('[data-kind="skill-row"]').first()).toBeVisible({ timeout: 20_000 });

    for (const name of expected) {
      await page.goto(
        fixture.baseUrl +
          '/?token=' +
          encodeURIComponent(fixture.token) +
          '#ability:' +
          encodeURIComponent(name),
      );
      await expect(page.locator('[data-kind="skill-detail"]')).toBeVisible({ timeout: 20_000 });
      await expect(page.locator('[data-kind="skill-overview"]')).toBeVisible();
      if (['readme-only', 'prompt-md', 'cursor-mdc'].includes(name)) {
        await expect(page.locator('[data-kind="skill-entry"]')).toContainText(
          '没有 SKILL.md，正文是',
        );
      }
      const counts = await diskCounts(path.join(fixture.dataDir, 'skills', name));
      await page.locator('[data-skill-tab="files"]').click();
      await expect(page.locator('[data-kind="skill-file-count"]')).toHaveText(
        counts.files + ' 个文件 · 共 ' + bytesLabel(counts.bytes),
      );
      await expect(page.locator('[data-skill-tab="versions"]')).toBeVisible();
      await page.locator('[data-skill-tab="versions"]').click();
      await expect(page.locator('[data-kind="skill-versions"]')).toContainText('原件');
    }

    // 缺文件：oversized 的 build-report.mjs / scores.tsv 标「没有」。
    await page.goto(
      fixture.baseUrl +
        '/?token=' +
        encodeURIComponent(fixture.token) +
        '#ability:oversized-or-nonutf8',
    );
    await page.locator('[data-skill-tab="files"]').click();
    await expect(page.locator('[data-kind="skill-missing"]')).toContainText('build-report.mjs');
    await expect(page.locator('[data-kind="skill-missing"]')).toContainText('scores.tsv');
    // 超过 256KiB 的正文不能预览。
    const big = page.locator('[data-skill-file="shared/model-migration.md"]');
    await big.click();
    await expect(page.locator('[data-kind="skill-file-meta"]')).toContainText('超过 256KiB');

    // 夹外：missing-ref 的 4 个 ../ 列在「文件夹外面」。
    await page.goto(
      fixture.baseUrl +
        '/?token=' +
        encodeURIComponent(fixture.token) +
        '#ability:missing-ref',
    );
    await page.locator('[data-skill-tab="files"]').click();
    await expect(page.locator('[data-kind="skill-outside"]')).toContainText('../');

    // 二进制不能预览。
    await page.goto(
      fixture.baseUrl +
        '/?token=' +
        encodeURIComponent(fixture.token) +
        '#ability:binary',
    );
    await page.locator('[data-skill-tab="files"]').click();
    const binaryFile = page.locator('[data-skill-file$=".ttf"]').first();
    await binaryFile.click();
    await expect(page.locator('[data-kind="skill-file-meta"]')).toContainText('二进制');

    // 切标签不丢文件选择。
    await page.locator('[data-skill-tab="overview"]').click();
    await page.locator('[data-skill-tab="files"]').click();
    await expect(binaryFile).toHaveAttribute('data-selected', 'true');
    expect(errors).toEqual([]);
  } finally {
    await fixture.close();
  }
});

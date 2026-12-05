import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

test('规则注入 ThinAgent 请求体', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t030: 'write' });
  try {
    const saved = await apiPost(request, fixture, {
      method: 'rule-save',
      rule: {
        id: 'g-thin', rev: 0, scope: 'global', category: '动作',
        target: '删除文件', strictness: 'ask', text: '删除文件先问我', source: '用户',
      },
    });
    expect(saved.ok()).toBe(true);
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await page.getByPlaceholder('和 Kind 说…').fill('把 hello.txt 的判重改成按 url');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await expect(page.locator('[data-kind="task-result"]').last()).toBeVisible({ timeout: 60_000 });
    // 任务卡先出现，回放请求日志可能后写；等这一条真的到，不拿一次 fetch 当定论。
    let thin: string | undefined;
    await expect
      .poll(
        async () => {
          const body = (await (await fetch(fixture.fakeEndpoint + '/__replay/requests')).json()) as {
            requests?: unknown[];
          };
          thin = (body.requests ?? [])
            .map((item) => JSON.stringify(item))
            .find((text) => text.includes('You are a ThinAgent'));
          return thin ?? null;
        },
        { timeout: 20_000 },
      )
      .toBeTruthy();
    expect(thin, '要有一条 ThinAgent 请求').toBeTruthy();
    expect(thin).toContain('删除文件先问我');
  } finally {
    await fixture.close();
  }
});

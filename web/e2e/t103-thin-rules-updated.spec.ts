import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

test('ThinAgent 请求体：改规则后带新规则文本、不带旧文本', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t030: 'write' });
  try {
    const save = async (text: string) =>
      apiPost(request, fixture, {
        method: 'rule-save',
        rule: { id: 'r-thin', rev: 0, scope: 'global', category: '动作', target: '删除文件', strictness: 'ask', text, source: '用户' },
      });
    expect((await save('删除文件先问我')).ok()).toBe(true);
    expect((await save('删除文件先问主管')).ok()).toBe(true);
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    await page.getByPlaceholder('和 Kind 说…').fill('把 hello.txt 的判重改成按 url');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await expect(page.locator('[data-kind="task-result"]').last()).toBeVisible({ timeout: 60_000 });
    // 结果卡可能先于 ThinAgent 请求落库出现（本轮单跑 3 次里 2 次红就是这么来的）；
    // 等请求真到再断言，不用固定 sleep，也不放大原有等待窗口。
    let thin: string | undefined;
    await expect
      .poll(
        async () => {
          const body = (await (
            await fetch(fixture.fakeEndpoint + '/__replay/requests')
          ).json()) as { requests?: unknown[] };
          thin = (body.requests ?? [])
            .map((item) => JSON.stringify(item))
            .find((text) => text.includes('You are a ThinAgent'));
          return thin;
        },
        { timeout: 30_000 },
      )
      .toBeTruthy();
    expect(thin, '要有一条 ThinAgent 请求').toBeTruthy();
    expect(thin).toContain('删除文件先问主管');
    expect(thin).not.toContain('删除文件先问我');
  } finally {
    await fixture.close();
  }
});

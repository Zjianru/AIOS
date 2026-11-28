import { expect, test } from '@playwright/test';
import { apiPost, startKernelFixture } from './service-fixture';

test('T103.3 规则生命周期：第二回合 Updated 追加、删除后移除', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  try {
    const save = async (text: string) =>
      apiPost(request, fixture, {
        method: 'rule-save',
        rule: { id: 'r-life', rev: 0, scope: 'global', category: '动作', target: '删除文件', strictness: 'ask', text, source: '用户' },
      });
    expect((await save('删除文件先问我')).ok()).toBe(true);
    await page.goto(fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind');
    const send = async (text: string, count: number) => {
      await page.getByPlaceholder('和 Kind 说…').fill(text);
      await page.getByRole('button', { name: '发送', exact: true }).click();
      await expect(page.locator('[data-kind="assistant-answer"]')).toHaveCount(count, { timeout: 30_000 });
    };
    const requests = async () =>
      ((await (await fetch(fixture.fakeEndpoint + '/__replay/requests')).json()) as { requests?: unknown[] }).requests ?? [];
    const bodies = (items: unknown[]) => items.map((item) => JSON.stringify(item));

    await send('第一轮', 1);
    expect(bodies(await requests()).some((body) => body.includes('删除文件先问我'))).toBe(true);

    expect((await save('删除文件先问主管')).ok()).toBe(true);
    await send('第二轮', 2);
    const updated = bodies(await requests()).find((body) => body.includes('Updated instructions from'));
    expect(updated, '第二回合要追加 Updated').toBeTruthy();
    expect(updated).toContain('删除文件先问主管');

    expect((await apiPost(request, fixture, { method: 'rule-delete', id: 'r-life' })).ok()).toBe(true);
    await send('第三轮', 3);
    const afterDelete = bodies(await requests()).at(-1) ?? '';
    expect(afterDelete).toContain('Instructions removed');
    const body = JSON.parse(afterDelete) as { messages?: { role: string; content: { text?: string }[] }[] };
    const injected = (body.messages ?? [])
      .flatMap((message) => message.content)
      .map((block) => block.text ?? '')
      .filter((text) => text.includes('Instructions removed'));
    expect(injected.length, '最后要有一条 Instructions removed').toBeGreaterThan(0);
    const removal = injected.at(-1) ?? '';
    expect(removal).not.toContain('删除文件先问主管');
    expect(removal).not.toContain('删除文件先问我');
  } finally {
    await fixture.close();
  }
});

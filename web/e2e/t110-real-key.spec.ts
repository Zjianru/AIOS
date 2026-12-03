//! 真模型 MiniMax：Kind 从一句话起草完整档案，卡上显示职责/工作方式四栏和技能；
//! 点卡上的确认走 card-act，入职后名册和 role v1 都读回同一份字段。
//! 没有 MINIMAX_API_KEY 时跳过（不 mock）。
import { expect, test, type Locator } from '@playwright/test';
import { apiPost, startD78KernelFixture } from './service-fixture';

test.skip(!process.env.MINIMAX_API_KEY, '需要 MINIMAX_API_KEY（D78）');
test.setTimeout(300_000);

interface TeamReadBody {
  people: Array<{ id: string; skills: string[] }>;
  role?: {
    versions: Array<{
      responsible: string;
      how: string;
      selfCheck: string;
      notDo: string;
      skills: string[];
      knowledge: Array<{ materialId: string; mode: string }>;
    }>;
  };
}

async function factValue(card: Locator, label: string): Promise<string> {
  const row = card.locator('[data-kind="confirm-fact"]').filter({ hasText: label }).first();
  await expect(row).toBeVisible();
  const value = (await row.locator('span').nth(1).innerText()).trim();
  expect(value, label).not.toBe('');
  expect(value, label).not.toBe('（空）');
  return value;
}

test('真 MiniMax：Kind 起草完整档案，卡上确认入职后进名册', async ({ page, request }, testInfo) => {
  const fixture = await startD78KernelFixture();
  try {
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team',
    );
    await expect(page.locator('[data-kind="team-page"]')).toBeVisible({ timeout: 60_000 });
    await page.locator('[data-kind="new-role"]').click();
    await page
      .locator('[data-kind="new-role-sentence"]')
      .fill('招一个帮我查竞品定价、把结果写成对比表的人');
    await page.locator('[data-kind="new-role-draft-submit"]').click();

    const dialog = page.locator('[data-kind="new-role-dialog"]');
    const draft = dialog.locator('[data-kind="new-role-draft"]');
    try {
      await expect(draft).toBeVisible({ timeout: 180_000 });
    } catch (error) {
      const text = await dialog.innerText();
      throw new Error('Kind 没有出 team_onboard 卡；对话框：' + text.slice(0, 3000));
    }
    await expect(dialog.locator('[data-kind="new-role-name"]')).not.toHaveValue('');
    await expect(draft).toContainText('负责什么');
    await expect(draft).toContainText('怎么做');
    await expect(draft).toContainText('交付前自查');
    await expect(draft).toContainText('不做什么');
    await expect(draft).not.toContainText('（空）');
    await expect(draft).toContainText('还没配技能');
    await draft.screenshot({ path: testInfo.outputPath('00-draft-fields.png') });

    // 对话框里的草稿已经证明字段；卡还在 Kind 会话里。到 Kind 页点卡上的确认，
    // 走 card-act（和页面按钮 action-act 同一个 H01）。
    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind',
    );
    const card = page.locator('[data-kind="confirm-card"]').last();
    await expect(card).toBeVisible({ timeout: 60_000 });

    const responsible = await factValue(card, '负责什么');
    const how = await factValue(card, '怎么做');
    const selfCheck = await factValue(card, '交付前自查');
    const notDo = await factValue(card, '不做什么');
    expect(await factValue(card, '技能')).toBe('还没配技能');
    await card.scrollIntoViewIfNeeded();
    await card.screenshot({ path: testInfo.outputPath('01-card-facts.png') });

    await card.locator('[data-action="card-confirm"]').click();
    const receipt = page.locator('[data-kind="confirm-receipt"]').last();
    await expect(receipt).toContainText('入职了，第 1 版', { timeout: 60_000 });
    await receipt.scrollIntoViewIfNeeded();
    await receipt.screenshot({ path: testInfo.outputPath('02-card-receipt.png') });

    await page.goto(
      fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#team',
    );
    const row = page.locator('[data-kind="team-row"]');
    await expect(row).toHaveCount(1, { timeout: 60_000 });
    // reply r：没配技能那格空着，名册行不写「还没配技能」（草稿卡上仍写）。
    await expect(row.locator('[data-kind="team-skill"]')).toHaveCount(0);
    await page.screenshot({ path: testInfo.outputPath('03-team-roster.png'), fullPage: true });

    const read = await apiPost(request, fixture, { method: 'team-read' });
    expect(read.ok()).toBeTruthy();
    const body = (await read.json()) as TeamReadBody;
    expect(body.people).toHaveLength(1);
    const person = body.people[0];
    expect(Array.isArray(person.skills)).toBe(true);
    expect(person.skills).toEqual([]);

    const detail = await apiPost(request, fixture, {
      method: 'team-read',
      roleId: person.id,
    });
    expect(detail.ok()).toBeTruthy();
    const detailBody = (await detail.json()) as TeamReadBody;
    const version = detailBody.role?.versions[0];
    expect(version).toBeDefined();
    expect(version?.responsible).toBe(responsible);
    expect(version?.how).toBe(how);
    expect(version?.selfCheck).toBe(selfCheck);
    expect(version?.notDo).toBe(notDo);
    expect(Array.isArray(version?.skills)).toBe(true);
    expect(version?.skills).toEqual([]);
    expect(Array.isArray(version?.knowledge)).toBe(true);
    expect(version?.knowledge).toEqual([]);
  } finally {
    await fixture.close();
  }
});

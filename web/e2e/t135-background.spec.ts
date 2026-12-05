import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiPost, startKernelFixture, type KernelFixture } from './service-fixture';

/**
 * 设置 › 模型 › 后台用的模型、看图每条的档和上限，以及 Kind 的「把压缩换成 X」卡。
 * 页面只显示 model-settings 的 backgroundModels/resolvedModels 和 visionModels；
 * 这里故意改读面，页面没机会自己解析。
 */

const urlOf = (fixture: KernelFixture, hash: string) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + hash;

async function openModelSettings(page: Page, fixture: KernelFixture) {
  await page.goto(urlOf(fixture, '#settings:model'));
  await expect(page.locator('[data-settings="model"]')).toBeVisible({ timeout: 30_000 });
  await expect(page.locator('[data-settings="background-models"]')).toBeVisible({ timeout: 30_000 });
}

async function openKind(page: Page, fixture: KernelFixture) {
  await page.goto(urlOf(fixture, '#kind'));
  await expect(page.locator('[data-kind="model-picker"]')).toContainText(/DeepSeek V4/, {
    timeout: 30_000,
  });
}

async function settingsOf(fixture: KernelFixture, request: APIRequestContext) {
  const response = await apiPost(request, fixture, { method: 'model-settings' });
  expect(response.ok()).toBe(true);
  return (await response.json()) as {
    backgroundModels?: {
      compaction: ChoiceView;
      dream: ChoiceView;
    };
    visionModels?: {
      connection: string;
      model: string;
      effort?: string | null;
      maxTokens?: number | null;
      effortSource?: string | null;
      maxTokensSource?: string | null;
    }[];
    resolvedModels?: {
      connection: string;
      model: string;
      resolution: {
        reasoning: { kind: string };
        effortTable: { variants: { name: string }[] };
      };
    }[];
  };
}

interface ChoiceView {
  mode: string;
  connection?: string | null;
  model?: string | null;
  effort?: string | null;
  currentConnection: string;
  currentModel: string;
  currentEffort: string;
  cacheNote?: string | null;
  problem?: string | null;
}

async function waitBackground(
  fixture: KernelFixture,
  request: APIRequestContext,
  use: 'compaction' | 'dream',
  check: (choice: ChoiceView) => boolean,
) {
  await expect
    .poll(async () => {
      const settings = await settingsOf(fixture, request);
      const choice = settings.backgroundModels?.[use];
      return choice ? check(choice) : false;
    }, { timeout: 20_000 })
    .toBe(true);
}

/** 两条连接：deepseek 带两个模型（都能看图）；minimax-cn 存一把 key 再撤掉。 */
async function setupModels(fixture: KernelFixture, request: APIRequestContext) {
  const update = await apiPost(request, fixture, {
    method: 'connection-update',
    id: 'deepseek',
    endpoint: fixture.fakeEndpoint,
    model: 'deepseek-flash',
    models: [
      { id: 'deepseek-flash', input: ['text', 'image'] },
      { id: 'deepseek-v4-pro', input: ['text', 'image'] },
    ],
  });
  expect(update.ok()).toBe(true);
  const saved = await apiPost(request, fixture, {
    method: 'connection-save',
    id: 'minimax-cn',
    name: 'MiniMax（国内站）',
    model: 'MiniMax-M3.1-Flash',
    endpoint: fixture.fakeEndpoint,
    apiKey: 'test-key',
    preset: 'minimax-cn',
    models: [{ id: 'MiniMax-M3.1-Flash' }],
  });
  expect(saved.ok()).toBe(true);
  const revoked = await apiPost(request, fixture, { method: 'connection-revoke', id: 'minimax-cn' });
  expect(revoked.ok()).toBe(true);
}

test('后台用的模型：压缩默认跟对话、指定当场存、缓存句和不能用原因；做梦失败原话与记忆链接', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t135DreamSeed: 'latest-failed' });
  try {
    await setupModels(fixture, request);
    await openModelSettings(page, fixture);

    const section = page.locator('[data-settings="background-models"]');
    const compact = section.locator('[data-settings="background-compact"]');
    const dream = section.locator('[data-settings="background-dream"]');

    // 压缩默认跟着对话，并写出现在实际用谁。
    await expect(compact.locator('[role="radio"]').filter({ hasText: '跟着对话' })).toHaveAttribute('aria-checked', 'true');
    await expect(compact).toContainText('现在是');
    await expect(compact).toContainText('DeepSeek V4.1 Flash');

    // 做梦默认跟着 Kind：最新一次虽然失败，跟随时也不显示失败行（只在「指定一个」时显示）。
    await expect(dream.locator('[role="radio"]').filter({ hasText: '跟着 Kind 对话' })).toHaveAttribute('aria-checked', 'true');
    await expect(dream.locator('[data-settings="background-problem"]')).toHaveCount(0);

    // 没 key 的模型也列出来，写原因、不能选。
    const disabledNote = section.locator('[data-settings="background-disabled"]');
    await expect(disabledNote).toContainText('MiniMax-M3.1-Flash');
    await expect(disabledNote).toContainText('没有密钥');

    // 链接到 记忆 › 做梦。
    await section.locator('[data-settings="dream-link"]').click();
    await expect(page.locator('#mem-dream')).toBeVisible({ timeout: 20_000 });

    // 回设置：指定压缩模型和档，当场存；读面出现「这次用不上对话缓存」。
    await openModelSettings(page, fixture);
    const compactAgain = page.locator('[data-settings="background-models"] [data-settings="background-compact"]');
    await compactAgain.locator('[role="radio"]').filter({ hasText: '指定一个' }).click();
    const modelSelect = compactAgain.locator('[data-settings="background-model"]');
    await waitBackground(fixture, request, 'compaction', (choice) => choice.mode === 'model');
    await expect(modelSelect).not.toHaveValue('');
    await modelSelect.selectOption('deepseek/deepseek-v4-pro');
    await waitBackground(fixture, request, 'compaction', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-v4-pro');
    const effortSelect = compactAgain.locator('[data-settings="background-effort"]');
    // 档下拉的改动按页面当下认的模型发：页面还没应用 v4-pro 这份读面就改档，
    // 旧模型会被写回去。等缓存句出现（只有指定了别的模型才带）再改档。
    await expect(compactAgain.locator('[data-settings="background-cache-note"]')).toContainText('这次用不上对话缓存');
    await expect(effortSelect.locator('option[value="high"]')).toHaveCount(1, { timeout: 20_000 });
    await effortSelect.selectOption('high');
    await expect(effortSelect).toHaveValue('high');
    await waitBackground(fixture, request, 'compaction', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-v4-pro' && choice.effort === 'high');
    await expect(compactAgain.locator('[data-settings="background-cache-note"]')).toContainText('这次用不上对话缓存');

    // 指定做梦模型：当场存（下拉里只列能用的；deepseek-flash 有 key）。
    await page.locator('[data-settings="background-models"] [data-settings="background-dream"]')
      .locator('[role="radio"]').filter({ hasText: '指定一个' }).click();
    await waitBackground(fixture, request, 'dream', (choice) => choice.mode === 'model');

    // 指定一个才显示失败行：只写最新一次的时间、厂商原文和模型。
    const problem = page.locator('[data-settings="background-dream"] [data-settings="background-problem"]');
    await expect(problem).toContainText('上次做梦没跑成');
    await expect(problem).toContainText(/上次做梦没跑成（\d{4}-\d{2}-\d{2} \d{2}:\d{2}）/);
    await expect(problem).toContainText('400 invalid_request_error: thinking budget 24000 is greater than max_tokens 2048');
    await expect(problem).toContainText('模型 MiniMax-M2.7');
    await expect(problem).toContainText('不会换别的模型顶上');

    // 把压缩指定的模型屏蔽掉：读面写「现在用不了」，下拉里仍写原因、不能选。
    const disabled = await apiPost(request, fixture, {
      method: 'disabled-models-set',
      models: ['deepseek-v4-pro'],
    });
    expect(disabled.ok()).toBe(true);
    await openModelSettings(page, fixture);
    const blocked = page.locator('[data-settings="background-models"] [data-settings="background-compact"]');
    await expect(blocked.locator('[data-settings="background-problem"]')).toContainText('现在用不了');
    await expect(blocked.locator('[data-settings="background-problem"]')).toContainText('屏蔽');
    await expect(page.locator('[data-settings="background-models"] [data-settings="background-disabled"]')).toContainText('屏蔽');
    await expect(
      blocked.locator('[data-settings="background-model"] option[value="deepseek/deepseek-v4-pro"]'),
    ).toBeDisabled();
  } finally {
    await fixture.close();
  }
});

test('后台用的模型：读面回包被拖住时快速改档，不把刚选的模型写回旧值', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  let releaseRead = () => {};
  try {
    await setupModels(fixture, request);
    await openModelSettings(page, fixture);

    const compact = page.locator(
      '[data-settings="background-models"] [data-settings="background-compact"]',
    );
    const modelSelect = compact.locator('[data-settings="background-model"]');
    const effortSelect = compact.locator('[data-settings="background-effort"]');

    // 先「指定一个」：等页面自己应用这一笔，再开始拖读面。
    await compact.locator('[role="radio"]').filter({ hasText: '指定一个' }).click();
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash', { timeout: 20_000 });

    // 拖住页面自己的 model-settings 读：先把回包取回来扣着，由测试决定什么时候
    // 交给页面；这一段不是固定等待。页面这一期间只能靠写回执更新这一项。
    let holding = true;
    let released = false;
    let openGate = () => {};
    const gate = new Promise<void>((resolve) => { openGate = resolve; });
    let pendingFulfills = 0;
    let fulfilled = 0;
    const heldCompaction: ChoiceView[] = [];
    releaseRead = () => {
      if (released) return;
      released = true;
      holding = false;
      openGate();
    };
    await page.route('**/api', async (route) => {
      let method = '';
      try {
        method = (JSON.parse(route.request().postData() ?? '{}') as { method?: string }).method ?? '';
      } catch {
        method = '';
      }
      if (!holding || method !== 'model-settings') {
        await route.continue();
        return;
      }
      pendingFulfills += 1;
      const response = await route.fetch();
      const text = await response.text();
      const body = JSON.parse(text) as { backgroundModels?: { compaction?: ChoiceView } };
      if (body.backgroundModels?.compaction) heldCompaction.push(body.backgroundModels.compaction);
      await gate;
      await route.fulfill({ response, body: text }).catch(() => {});
      fulfilled += 1;
    });

    // 正常入口：选模型；读面回包还扣着，就接着在同一行改档。
    await modelSelect.selectOption('deepseek/deepseek-v4-pro');
    // 等改完模型后的那份真实读面也被扣住（回包里已是 v4-pro），再接着改档。
    await expect.poll(
      () => heldCompaction.some((choice) => choice.model === 'deepseek-v4-pro'),
      { timeout: 20_000 },
    ).toBe(true);
    await expect(effortSelect).toBeEnabled();
    const currentEffort = await effortSelect.inputValue();
    const efforts = await effortSelect.locator('option').evaluateAll(
      (options) => options.map((option) => (option as HTMLOptionElement).value),
    );
    const nextEffort = efforts.find((effort) => effort !== currentEffort);
    expect(nextEffort).toBeTruthy();

    const nextWrite = page.waitForRequest((candidate) => {
      try {
        const body = JSON.parse(candidate.postData() ?? '{}') as {
          method?: string;
          compaction?: { effort?: string | null };
        };
        return body.method === 'background-models-update' && body.compaction?.effort === nextEffort;
      } catch {
        return false;
      }
    });
    const nextWriteResponse = page.waitForResponse((candidate) => {
      try {
        const body = JSON.parse(candidate.request().postData() ?? '{}') as {
          method?: string;
          compaction?: { effort?: string | null };
        };
        return body.method === 'background-models-update' && body.compaction?.effort === nextEffort;
      } catch {
        return false;
      }
    });
    await effortSelect.selectOption(nextEffort!);

    // 这一笔必须带页面刚选的 v4-pro；旧实现会拿读面里还没换掉的 flash 拼整笔。
    const write = await nextWrite;
    const writeBody = JSON.parse(write.postData() ?? '{}') as {
      compaction?: { mode?: string; connection?: string; model?: string; effort?: string };
    };
    expect(writeBody.compaction).toMatchObject({
      mode: 'model',
      connection: 'deepseek',
      model: 'deepseek-v4-pro',
      effort: nextEffort,
    });
    expect((await nextWriteResponse).ok()).toBe(true);

    // 读面已经写成 v4-pro / nextEffort，页面同一份事实也是它。
    await waitBackground(fixture, request, 'compaction', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-v4-pro' && choice.effort === nextEffort);
    await expect(modelSelect).toHaveValue('deepseek/deepseek-v4-pro');
    await expect(effortSelect).toHaveValue(nextEffort!);
    await expect(compact.locator('[data-settings="background-cache-note"]')).toContainText('这次用不上对话缓存');

    // 扣住的回包里有一份是改档之前的旧快照（v4-pro / 上一档）；放行后不能把这一笔盖回去。
    expect(heldCompaction.some((choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-v4-pro' && choice.effort === currentEffort)).toBe(true);
    releaseRead();
    await expect.poll(() => pendingFulfills - fulfilled, { timeout: 10_000 }).toBe(0);
    const pageEfforts = await page.evaluate(async (selector) => {
      const select = document.querySelector(selector) as HTMLSelectElement | null;
      const seen: string[] = [];
      for (let frame = 0; frame < 10; frame += 1) {
        await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
        seen.push(select?.value ?? '');
      }
      return seen;
    }, '[data-settings="background-models"] [data-settings="background-compact"] [data-settings="background-effort"]');
    expect(pageEfforts).toEqual(new Array(10).fill(nextEffort));
    await expect(modelSelect).toHaveValue('deepseek/deepseek-v4-pro');
    await expect(effortSelect).toHaveValue(nextEffort!);
    await expect(compact.locator('[data-settings="background-cache-note"]')).toContainText('这次用不上对话缓存');
    await waitBackground(fixture, request, 'compaction', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-v4-pro' && choice.effort === nextEffort);
  } finally {
    releaseRead();
    await page.unroute('**/api').catch(() => {});
    await fixture.close();
  }
});

test('做梦失败行：最新一次成功、更早一次失败时不显示；指定一个也不显示', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture({ t135DreamSeed: true });
  try {
    // 种子确实是「最新成功 + 更早失败」：页面按最新一次判断，不能翻出更早的失败。
    const response = await apiPost(request, fixture, { method: 'memory-read' });
    expect(response.ok()).toBe(true);
    const runs = ((await response.json()) as {
      dream: { runs: { outcome: string; error: string }[] };
    }).dream.runs;
    expect(runs[0]?.outcome).toBe('done');
    expect(runs.slice(1).some((run) => run.outcome === 'failed' && run.error)).toBe(true);

    await openModelSettings(page, fixture);
    const dream = page.locator('[data-settings="background-dream"]');
    await expect(dream.locator('[role="radio"]').filter({ hasText: '跟着 Kind 对话' })).toHaveAttribute('aria-checked', 'true');
    await expect(dream.locator('[data-settings="background-problem"]')).toHaveCount(0);

    // 指定一个也一样：最新一次成功，更早的失败不显示。
    await dream.locator('[role="radio"]').filter({ hasText: '指定一个' }).click();
    await waitBackground(fixture, request, 'dream', (choice) => choice.mode === 'model');
    await expect(dream.locator('[data-settings="background-problem"]')).toHaveCount(0);
  } finally {
    await fixture.close();
  }
});

test('Kind 卡 2：把压缩换成 X 写改前/改后和缓存，点确认与设置页同结果，卡后改过回已经变了', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture({ t135BackgroundCard: true });
  try {
    await setupModels(fixture, request);
    await openKind(page, fixture);

    // 第一轮：出卡，卡上写改前→改后和缓存事实；点之前不写。
    await page.getByPlaceholder('和 Kind 说…').fill('把压缩换成 DeepSeek V4 Pro');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const firstCard = page.locator('[data-kind="confirm-card"]').filter({ hasText: '把压缩换成 DeepSeek V4 Pro · high' });
    await expect(firstCard).toBeVisible({ timeout: 60_000 });
    await expect(firstCard).toContainText('Kind 提议，你点了才做');
    const facts = firstCard.locator('[data-kind="confirm-fact"]');
    await expect(facts.filter({ hasText: '压缩对话' })).toContainText('跟着对话');
    await expect(facts.filter({ hasText: '压缩对话' })).toContainText('DeepSeek V4 Pro · DeepSeek · high');
    await expect(facts.filter({ hasText: '压缩对话' })).not.toContainText('deepseek/deepseek-v4-pro');
    await expect(facts.filter({ hasText: '缓存' })).toContainText('这次用不上对话缓存');
    let settings = await settingsOf(fixture, request);
    expect(settings.backgroundModels?.compaction.mode).toBe('follow');

    await firstCard.getByRole('button', { name: '确认', exact: true }).click();
    await expect(firstCard.locator('[data-kind="confirm-receipt"]')).toContainText('改好了：压缩对话', {
      timeout: 30_000,
    });
    await waitBackground(fixture, request, 'compaction', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-v4-pro' && choice.effort === 'high');

    // 与设置页同结果：设置页这一行显示同一个选择。
    await openModelSettings(page, fixture);
    const compactRow = page.locator('[data-settings="background-compact"]');
    await expect(compactRow.locator('[data-settings="background-model"]')).toHaveValue('deepseek/deepseek-v4-pro');
    await expect(compactRow.locator('[data-settings="background-effort"]')).toHaveValue('high');
    await page.goto(urlOf(fixture, '#kind'));
    await expect(page.locator('[data-kind="model-picker"]')).toContainText(/DeepSeek V4/, { timeout: 30_000 });

    // 第二轮：卡后页面（这里用同一条写命令）先改成 follow，再点卡回「已经变了」。
    await page.getByPlaceholder('和 Kind 说…').fill('再出一张卡');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    const secondCard = page.locator('[data-kind="confirm-card"]').filter({ hasText: '把压缩换成 DeepSeek V4.1' });
    await expect(secondCard).toBeVisible({ timeout: 60_000 });
    const changed = await apiPost(request, fixture, {
      method: 'background-models-update',
      compaction: { mode: 'follow' },
    });
    expect(changed.ok()).toBe(true);
    await secondCard.getByRole('button', { name: '确认', exact: true }).click();
    await expect(secondCard.locator('[data-kind="confirm-receipt"]')).toContainText('没有执行：已经变了', {
      timeout: 30_000,
    });
    settings = await settingsOf(fixture, request);
    expect(settings.backgroundModels?.compaction.mode).toBe('follow');
  } finally {
    await fixture.close();
  }
});

test('真内核：压缩指定模型下一次压缩就用它；看图改档/上限后测试请求用新值', async ({ page, request }) => {
  test.setTimeout(300_000);
  const fixture = await startKernelFixture({ t135HighContext: true });
  try {
    await setupModels(fixture, request);
    const chain = await apiPost(request, fixture, {
      method: 'settings-update',
      visionModels: [{ connection: 'deepseek', model: 'deepseek-flash' }],
    });
    expect(chain.ok()).toBe(true);

    await openKind(page, fixture);
    await page.getByPlaceholder('和 Kind 说…').fill('先把上下文撑起来');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    await expect(page.getByText('（T007 e2e 假回放）').last()).toBeVisible({ timeout: 60_000 });
    await expect
      .poll(async () => {
        const response = await apiPost(request, fixture, { method: 'status' });
        const json = (await response.json()) as { stats?: { contextUsed?: number } };
        return json.stats?.contextUsed ?? 0;
      }, { timeout: 30_000 })
      .toBeGreaterThan(1000);

    // 下一轮先压缩：把当前对话模型窗口改到比已用小。
    const window = await apiPost(request, fixture, {
      method: 'model-settings-update',
      connection: 'deepseek',
      model: 'deepseek-flash',
      requestId: 't135-bg-window',
      changes: { contextWindow: 1000 },
    });
    expect(window.ok()).toBe(true);

    // 设置页指定压缩模型和档；看图默认 low/1024，改成 high/4096。
    await openModelSettings(page, fixture);
    const compact = page.locator('[data-settings="background-compact"]');
    await compact.locator('[role="radio"]').filter({ hasText: '指定一个' }).click();
    await waitBackground(fixture, request, 'compaction', (choice) => choice.mode === 'model');
    await compact.locator('[data-settings="background-model"]').selectOption('deepseek/deepseek-v4-pro');
    await waitBackground(fixture, request, 'compaction', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-v4-pro');
    await compact.locator('[data-settings="background-effort"]').selectOption('high');
    await waitBackground(fixture, request, 'compaction', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-v4-pro' && choice.effort === 'high');

    const vision = page.locator('[data-settings="vision"] [data-kind="vision-model"]').first();
    const effort = vision.locator('[data-kind="vision-effort"]');
    await expect(effort).toHaveValue('low');
    await expect(vision.locator('[data-kind="vision-max-tokens"]')).toHaveValue('1,024');
    await expect(vision.locator('[data-kind="vision-source"]').first()).toHaveText('缺省');
    await effort.selectOption('high');
    await expect
      .poll(async () => (await settingsOf(fixture, request)).visionModels?.[0]?.effort ?? null)
      .toBe('high');
    const maxTokens = vision.locator('[data-kind="vision-max-tokens"]');
    await maxTokens.fill('4096');
    await maxTokens.blur();
    await expect
      .poll(async () => (await settingsOf(fixture, request)).visionModels?.[0]?.maxTokens ?? null)
      .toBe(4096);

    // 真看图测试：请求体用这条链的 high/4096。
    await vision.getByRole('button', { name: '测试看图', exact: true }).click();
    await expect(vision).toHaveAttribute('data-test-state', 'ok', { timeout: 60_000 });
    const visionRequest = await fixture.lastRequest();
    expect(visionRequest?.max_tokens).toBe(4096);
    expect(visionRequest?.thinking).toMatchObject({ type: 'enabled' });
    expect(visionRequest?.output_config).toMatchObject({ effort: 'high' });

    // 再发一条：真内核先压缩再发；压缩请求用指定的模型。
    await page.goto(urlOf(fixture, '#kind'));
    await page.getByPlaceholder('和 Kind 说…').fill('再发一条');
    await page.getByRole('button', { name: '发送', exact: true }).click();
    type FollowEvent = { type: string; seq: number; data: { turn?: number } };
    let events: FollowEvent[] = [];
    await expect
      .poll(async () => {
        const response = await apiPost(request, fixture, { method: 'follow', lastSeq: 0 });
        events = ((await response.json()) as { events?: FollowEvent[] }).events ?? [];
        return events.some((event) => event.type === 'turn/end' && event.data.turn === 2);
      }, { timeout: 120_000 })
      .toBe(true);
    const start = events.find((event) => event.type === 'turn/start' && event.data.turn === 2);
    const end = events.find((event) => event.type === 'turn/end' && event.data.turn === 2);
    expect(start).toBeTruthy();
    expect(end).toBeTruthy();
    const within = events.filter((event) => event.seq > start!.seq && event.seq <= end!.seq);
    expect(within.find((event) => event.type === 'compaction/start')).toBeTruthy();

    const replay = await request.get(fixture.fakeEndpoint + '/__replay/requests');
    expect(replay.ok()).toBe(true);
    const bodies = ((await replay.json()) as { requests?: Record<string, unknown>[] }).requests ?? [];
    const compaction = bodies.find((body) => JSON.stringify(body).includes('compaction engine'));
    expect(compaction, '压缩请求要发到假厂商').toBeTruthy();
    expect(compaction?.model).toBe('deepseek-v4-pro');
    expect(compaction?.output_config).toMatchObject({ effort: 'high' });
  } finally {
    await fixture.close();
  }
});

test('看图：默认 low/1024，填 1024 仍算缺省，不思考不带档', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  try {
    await setupModels(fixture, request);
    const relay = await apiPost(request, fixture, {
      method: 'connection-save',
      id: 'relay',
      name: '中转',
      model: 'gpt-4o',
      endpoint: fixture.fakeEndpoint + '/relay',
      apiKey: 'test-key',
      models: [{ id: 'gpt-4o', input: ['text', 'image'] }],
    });
    expect(relay.ok()).toBe(true);
    const chain = await apiPost(request, fixture, {
      method: 'settings-update',
      visionModels: [
        { connection: 'deepseek', model: 'deepseek-flash' },
        { connection: 'relay', model: 'gpt-4o' },
      ],
    });
    expect(chain.ok()).toBe(true);

    await openModelSettings(page, fixture);
    const rows = page.locator('[data-settings="vision"] [data-kind="vision-model"]');
    await expect(rows).toHaveCount(2);
    const first = rows.first();
    await expect(first.locator('[data-kind="vision-effort"]')).toHaveValue('low');
    await expect(first.locator('[data-kind="vision-max-tokens"]')).toHaveValue('1,024');
    // 两处来源都是读面的「缺省」。
    await expect(first.locator('[data-kind="vision-source"]')).toHaveText(['缺省', '缺省']);
    // 不思考的模型写一句，不出档下拉。
    await expect(rows.nth(1).locator('[data-kind="vision-no-effort"]')).toHaveText('不思考，不带档');
    await expect(rows.nth(1).locator('[data-kind="vision-effort"]')).toHaveCount(0);

    // 填 1024：写面按缺省存，读面来源仍是 default，不算改。
    const input = first.locator('[data-kind="vision-max-tokens"]');
    await input.fill('1024');
    await input.blur();
    await expect
      .poll(async () => (await settingsOf(fixture, request)).visionModels?.[0]?.maxTokensSource ?? null)
      .toBe('default');
    await expect(first.locator('[data-kind="vision-source"]')).toHaveText(['缺省', '缺省']);

    // 填别的：读面标「你改的」；再填回 1024 又回缺省。
    await input.fill('2048');
    await input.blur();
    await expect
      .poll(async () => (await settingsOf(fixture, request)).visionModels?.[0]?.maxTokensSource ?? null)
      .toBe('user');
    await expect(first.locator('[data-kind="vision-source"]').last()).toHaveText('你改的');
    await input.fill('1024');
    await input.blur();
    await expect
      .poll(async () => (await settingsOf(fixture, request)).visionModels?.[0]?.maxTokensSource ?? null)
      .toBe('default');

    // 读面缺该模型取值时的空状态反例在 web/seam/t135-frontend-seams.spec.ts（前端接缝）。
  } finally {
    await fixture.close();
  }
});

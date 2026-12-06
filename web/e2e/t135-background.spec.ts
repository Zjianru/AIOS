import {
  test, expect, type APIRequestContext, type APIResponse, type Page, type Route, type WebSocketRoute,
} from '@playwright/test';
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

interface PageReadState {
  /** 页面发起、还没解析完的 model-settings 读。 */
  pendingSettings: number;
  /** 页面读代码已解析的「改档前 v4-pro + 旧档」读面数。 */
  oldParsed: number;
  /** 页面读代码已解析的后台写回执数（按模型认）。 */
  writeParsed: number;
  oldEffort: string | null;
  writeModel: string | null;
  /** 页面真正解析过的后台读面，按「模型/档」计数（晚到读验收用）。 */
  compactionParsed: Record<string, number>;
}

/**
 * 测试侧观察点（不改产品）：记录浏览器里页面代码真正 JSON 解析了哪些回包。
 * route.fulfill / waitForResponse 只证明测试侧放行或浏览器收到；要断言「晚到的
 * 旧包被页面消费了仍没盖回」，必须等 page 的 response.json() 发生。
 */
async function installReadObserver(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const state = {
      pendingSettings: 0,
      oldParsed: 0,
      writeParsed: 0,
      oldEffort: null as string | null,
      writeModel: null as string | null,
      compactionParsed: {} as Record<string, number>,
    };
    (window as unknown as { __t13513pReads: typeof state }).__t13513pReads = state;
    const originalFetch = window.fetch.bind(window);
    window.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      const url =
        typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      const raw = typeof init?.body === 'string' ? init.body : null;
      let method: string | null = null;
      if (raw !== null) {
        try {
          method = (JSON.parse(raw) as { method?: string }).method ?? null;
        } catch {
          // 不是 JSON 请求：照原样发。
        }
      }
      const settingsRead = url.endsWith('/api') && method === 'model-settings';
      const backgroundWrite =
        url.endsWith('/api') && method === 'background-models-update';
      if (!settingsRead && !backgroundWrite) return originalFetch(input, init);
      if (settingsRead) state.pendingSettings += 1;
      let settled = false;
      const settle = () => {
        if (settled) return;
        settled = true;
        if (settingsRead) state.pendingSettings -= 1;
      };
      try {
        const response = await originalFetch(input, init);
        const parsed = response.json.bind(response);
        response.json = async () => {
          try {
            const value = await parsed();
            if (settingsRead) {
              const choice = (value as {
                backgroundModels?: {
                  compaction?: { model?: string | null; effort?: string | null };
                };
              }).backgroundModels?.compaction;
              if (choice) {
                const key = (choice.model ?? '') + '/' + (choice.effort ?? '');
                state.compactionParsed[key] = (state.compactionParsed[key] ?? 0) + 1;
              }
              if (state.oldEffort !== null
                && choice?.model === 'deepseek-v4-pro'
                && choice.effort === state.oldEffort) {
                state.oldParsed += 1;
              }
            }
            if (backgroundWrite && state.writeModel !== null) {
              const choice = (value as {
                compaction?: { model?: string | null };
              }).compaction;
              if (choice?.model === state.writeModel) state.writeParsed += 1;
            }
            return value;
          } finally {
            settle();
          }
        };
        return response;
      } catch (error) {
        settle();
        throw error;
      }
    }) as typeof window.fetch;
  });
}

async function pageReadState(page: Page): Promise<PageReadState> {
  return page.evaluate(
    () =>
      (window as unknown as { __t13513pReads: PageReadState }).__t13513pReads,
  );
}

/** 页面代码真正解析过的后台读面计数：只认 compaction 的「模型/档」。 */
async function parsedCompaction(page: Page, key: string): Promise<number> {
  return page.evaluate(
    (wanted) =>
      (window as unknown as { __t13513pReads: PageReadState }).__t13513pReads
        .compactionParsed[wanted] ?? 0,
    key,
  );
}

async function observeReads(
  page: Page,
  marks: { oldEffort?: string | null; writeModel?: string | null },
): Promise<void> {
  await page.evaluate((next) => {
    const state = (window as unknown as { __t13513pReads: PageReadState }).__t13513pReads;
    if (next.oldEffort !== undefined) state.oldEffort = next.oldEffort;
    if (next.writeModel !== undefined) state.writeModel = next.writeModel;
  }, marks);
}


/** 真 WS 代理：可临时丢掉 settings/changed，只让测试扣住的正式读决定交付时机。 */
async function proxySettingsNotices(
  page: Page,
): Promise<{ drop: () => void; forward: () => void }> {
  let dropping = false;
  await page.routeWebSocket(/\/ws\?/, (ws) => {
    const server = ws.connectToServer();
    ws.onMessage((message) => server.send(message));
    server.onMessage((message) => {
      const text = typeof message === 'string' ? message : message.toString();
      let frame: { type?: string; event?: { type?: string } } | null = null;
      try {
        frame = JSON.parse(text) as typeof frame;
      } catch {
        frame = null;
      }
      if (dropping && frame?.type === 'event' && frame?.event?.type === 'settings/changed') {
        return;
      }
      ws.send(message);
    });
  });
  return {
    drop: () => {
      dropping = true;
    },
    forward: () => {
      dropping = false;
    },
  };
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

test('后台用的模型：写后正式读被拖住时控件等它应用，下一笔不把刚选的模型写回旧值', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  let releaseHeldReads = () => {};
  try {
    await setupModels(fixture, request);
    await installReadObserver(page);
    await openModelSettings(page, fixture);

    const compact = page.locator(
      '[data-settings="background-models"] [data-settings="background-compact"]',
    );
    const modelSelect = compact.locator('[data-settings="background-model"]');
    const effortSelect = compact.locator('[data-settings="background-effort"]');

    // 先「指定一个」：等页面自己应用这一笔，再开始扣读面。
    await compact.locator('[role="radio"]').filter({ hasText: '指定一个' }).click();
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash', { timeout: 20_000 });
    const initialEffort = await effortSelect.inputValue();
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 20_000 })
      .toBe(0);

    // 扣住页面自己的 model-settings 读：回包由测试决定什么时候交给页面。
    // 这一段不是固定等待，写后的正式读没应用，控件就不该放开。
    let holding = true;
    const held: { route: Route; response: APIResponse }[] = [];
    releaseHeldReads = () => {
      holding = false;
      for (const entry of held.splice(0)) {
        void entry.route.fulfill({ response: entry.response }).catch(() => {});
      }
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
      const response = await route.fetch();
      if (!holding) {
        await route.fulfill({ response }).catch(() => {});
        return;
      }
      held.push({ route, response });
    });

    await observeReads(page, { writeModel: 'deepseek-v4-pro' });
    const writeParsedBefore = (await pageReadState(page)).writeParsed;
    await modelSelect.selectOption('deepseek/deepseek-v4-pro');

    // 写回执已经解析，但写后的正式读被扣住：控件等正式读真正应用。
    await expect
      .poll(async () => (await pageReadState(page)).writeParsed, { timeout: 20_000 })
      .toBeGreaterThan(writeParsedBefore);
    await expect.poll(() => held.length, { timeout: 20_000 }).toBeGreaterThan(0);
    await expect(modelSelect).toBeDisabled();
    await expect(effortSelect).toBeDisabled();
    // 没有拿写回执临时盖上：页面仍是写前的 flash。
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash');

    // 放行写后正式读：应用之后才放开，值就是刚选的 v4-pro。
    holding = false;
    for (const entry of held.splice(0)) {
      await entry.route.fulfill({ response: entry.response });
    }
    await expect(modelSelect).toBeEnabled({ timeout: 20_000 });
    await expect(modelSelect).toHaveValue('deepseek/deepseek-v4-pro');
    await expect(effortSelect).toHaveValue(initialEffort);

    // 下一笔只改档：必须带刚应用的 v4-pro，不能拿写前读面的 flash 拼。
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
          compaction?: { model?: string; effort?: string | null };
        };
        return body.method === 'background-models-update'
          && body.compaction?.model === 'deepseek-v4-pro'
          && body.compaction?.effort === nextEffort;
      } catch {
        return false;
      }
    });
    await effortSelect.selectOption(nextEffort!);
    expect((await nextWrite).postDataJSON()).toMatchObject({
      compaction: {
        mode: 'model', connection: 'deepseek', model: 'deepseek-v4-pro', effort: nextEffort,
      },
    });
    await expect(effortSelect).toHaveValue(nextEffort!, { timeout: 20_000 });
    await expect(modelSelect).toBeEnabled();

    const formal = await settingsOf(fixture, request);
    expect(formal.backgroundModels?.compaction).toMatchObject({
      mode: 'model',
      connection: 'deepseek',
      model: 'deepseek-v4-pro',
      effort: nextEffort,
    });
  } finally {
    releaseHeldReads();
    await page.unroute('**/api').catch(() => {});
    await fixture.close();
  }
});

test('后台用的模型：通知丢失、重连读回 A 后，迟到的旧回执不覆盖', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  let releaseWrite = () => {};
  let releaseHeldReads = () => {};
  let dropNotices = false;
  try {
    await setupModels(fixture, request);
    // 页面打开时这一项是 A=「flash / low」。
    const baseline = await apiPost(request, fixture, {
      method: 'background-models-update',
      compaction: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'low' },
    });
    expect(baseline.ok(), await baseline.text()).toBe(true);

    await installReadObserver(page);
    // 真 WS 代理：断线期间的通知直接丢掉（服务不重放）；重连时服务重发 ready。
    let pageSocket: WebSocketRoute | null = null;
    let connections = 0;
    let readyFrames = 0;
    await page.routeWebSocket(/\/ws\?/, (ws) => {
      pageSocket = ws;
      connections += 1;
      const server = ws.connectToServer();
      ws.onMessage((message) => server.send(message));
      server.onMessage((message) => {
        const text = typeof message === 'string' ? message : message.toString();
        let frame: { type?: string; event?: { type?: string } } | null = null;
        try {
          frame = JSON.parse(text) as typeof frame;
        } catch {
          frame = null;
        }
        if (frame?.type === 'ready') readyFrames += 1;
        if (dropNotices && frame?.type === 'event' && frame?.event?.type === 'settings/changed') {
          return;
        }
        ws.send(message);
      });
    });
    await openModelSettings(page, fixture);
    const compact = page.locator(
      '[data-settings="background-models"] [data-settings="background-compact"]',
    );
    const modelSelect = compact.locator('[data-settings="background-model"]');
    const effortSelect = compact.locator('[data-settings="background-effort"]');
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash', { timeout: 20_000 });
    await expect(effortSelect).toHaveValue('low');
    await expect.poll(() => readyFrames, { timeout: 20_000 }).toBeGreaterThan(0);
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 20_000 })
      .toBe(0);

    // 页面写 B=v4-pro/low：服务端已经保存，回包扣在浏览器这一侧；通知在断线期间丢了。
    let heldWrite = false;
    let openWriteGate = () => {};
    const writeGate = new Promise<void>((resolve) => { openWriteGate = resolve; });
    releaseWrite = () => openWriteGate();
    // 旧回执放行之后，页面自己发起的正式读也扣住；否则一次读会把 A 瞬间抹掉。
    let holdReads = false;
    const heldReads: { route: Route; response: APIResponse }[] = [];
    releaseHeldReads = () => {
      holdReads = false;
      for (const entry of heldReads.splice(0)) {
        void entry.route.fulfill({ response: entry.response }).catch(() => {});
      }
    };
    await page.route('**/api', async (route) => {
      let body: { method?: string; compaction?: { model?: string | null } } = {};
      try {
        body = JSON.parse(route.request().postData() ?? '{}') as typeof body;
      } catch {
        body = {};
      }
      if (
        body.method === 'background-models-update'
        && body.compaction?.model === 'deepseek-v4-pro'
        && !heldWrite
      ) {
        heldWrite = true;
        const response = await route.fetch();
        await writeGate;
        await route.fulfill({ response }).catch(() => {});
        return;
      }
      if (holdReads && body.method === 'model-settings') {
        const response = await route.fetch();
        if (!holdReads) {
          await route.fulfill({ response }).catch(() => {});
          return;
        }
        heldReads.push({ route, response });
        return;
      }
      await route.continue();
    });

    dropNotices = true;
    await observeReads(page, { writeModel: 'deepseek-v4-pro' });
    await modelSelect.selectOption('deepseek/deepseek-v4-pro');
    await expect(modelSelect).toBeDisabled();

    // 另一入口在 B 之后写 A=flash/high；这是服务端更新的值，通知也丢了。
    const newer = await apiPost(request, fixture, {
      method: 'background-models-update',
      compaction: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'high' },
    });
    expect(newer.ok(), await newer.text()).toBe(true);
    await waitBackground(fixture, request, 'compaction', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-flash' && choice.effort === 'high');

    // 断线重连：服务重发 ready（不重放丢掉的 settings/changed），页面按 ready 正式读回 A。
    const beforeReconnect = connections;
    const readyBefore = readyFrames;
    pageSocket?.close();
    await expect.poll(() => connections, { timeout: 20_000 }).toBeGreaterThan(beforeReconnect);
    await expect.poll(() => readyFrames, { timeout: 20_000 }).toBeGreaterThan(readyBefore);
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash', { timeout: 20_000 });
    await expect(effortSelect).toHaveValue('high');
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 20_000 })
      .toBe(0);

    // 旧 B 回执现在才到：它之后的正式读还没应用，页面不能拿回执盖 A，也不能提前解锁。
    holdReads = true;
    const writeParsedBefore = (await pageReadState(page)).writeParsed;
    releaseWrite();
    await expect
      .poll(async () => (await pageReadState(page)).writeParsed, { timeout: 20_000 })
      .toBeGreaterThan(writeParsedBefore);
    await expect.poll(() => heldReads.length, { timeout: 20_000 }).toBeGreaterThan(0);
    await expect(modelSelect).toBeDisabled();
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash');
    await expect(effortSelect).toHaveValue('high');

    // 放行写后正式读：仍是 A，才解锁。
    releaseHeldReads();
    await expect(modelSelect).toBeEnabled({ timeout: 20_000 });
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash');
    await expect(effortSelect).toHaveValue('high');

    const formal = await settingsOf(fixture, request);
    expect(formal.backgroundModels?.compaction).toMatchObject({
      mode: 'model',
      connection: 'deepseek',
      model: 'deepseek-flash',
      effort: 'high',
    });
  } finally {
    dropNotices = false;
    releaseWrite();
    releaseHeldReads();
    await page.unroute('**/api').catch(() => {});
    await fixture.close();
  }
});

test('后台用的模型：同值撤回后，旧写回执晚到不盖回', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  let releaseWrite = () => {};
  let releaseHeldReads = () => {};
  try {
    await setupModels(fixture, request);
    // 页面打开时这一项是「flash / low」。
    const baseline = await apiPost(request, fixture, {
      method: 'background-models-update',
      compaction: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'low' },
    });
    expect(baseline.ok(), await baseline.text()).toBe(true);

    await installReadObserver(page);
    await openModelSettings(page, fixture);
    const compact = page.locator(
      '[data-settings="background-models"] [data-settings="background-compact"]',
    );
    const modelSelect = compact.locator('[data-settings="background-model"]');
    const effortSelect = compact.locator('[data-settings="background-effort"]');
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash', { timeout: 20_000 });
    await expect(effortSelect).toHaveValue('low');
    await observeReads(page, { writeModel: 'deepseek-v4-pro' });

    // 页面正常入口写的 B=v4-pro/low 已经到服务端，回执扣在浏览器这一侧不回页面。
    let heldWrite = false;
    let openWriteGate = () => {};
    const writeGate = new Promise<void>((resolve) => { openWriteGate = resolve; });
    releaseWrite = () => openWriteGate();
    // 旧回执放行之后，页面自己发起的重读也扣住；否则一次重读会把回退瞬间抹掉。
    let holdReads = false;
    let heldReads = 0;
    const readGates: (() => void)[] = [];
    releaseHeldReads = () => {
      holdReads = false;
      for (const release of readGates) release();
    };
    await page.route('**/api', async (route) => {
      let body: { method?: string; compaction?: { model?: string | null } } = {};
      try {
        body = JSON.parse(route.request().postData() ?? '{}') as typeof body;
      } catch {
        body = {};
      }
      if (
        body.method === 'background-models-update'
        && body.compaction?.model === 'deepseek-v4-pro'
        && !heldWrite
      ) {
        heldWrite = true;
        const response = await route.fetch();
        const text = await response.text();
        await writeGate;
        await route.fulfill({ response, body: text }).catch(() => {});
        return;
      }
      if (holdReads && body.method === 'model-settings') {
        const response = await route.fetch();
        const text = await response.text();
        if (!holdReads) {
          await route.fulfill({ response, body: text }).catch(() => {});
          return;
        }
        let release = () => {};
        const gate = new Promise<void>((resolve) => { release = resolve; });
        heldReads += 1;
        readGates.push(release);
        await gate;
        await route.fulfill({ response, body: text }).catch(() => {});
        return;
      }
      await route.continue();
    });

    // 页面写 B：回执扣住，控件 busy；服务端已应用，页面通过正式读先看到 B。
    await modelSelect.selectOption('deepseek/deepseek-v4-pro');
    await expect(modelSelect).toBeDisabled();
    await expect(modelSelect).toHaveValue('deepseek/deepseek-v4-pro', { timeout: 20_000 });
    await expect(effortSelect).toHaveValue('low');
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 20_000 })
      .toBe(0);

    // 另一入口把同一用途明确改回 A=flash/low（和写前值相同）；页面应用改回的 A。
    const reverted = await apiPost(request, fixture, {
      method: 'background-models-update',
      compaction: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'low' },
    });
    expect(reverted.ok(), await reverted.text()).toBe(true);
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash', { timeout: 20_000 });
    await expect(effortSelect).toHaveValue('low');
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 20_000 })
      .toBe(0);
    holdReads = true;

    const writeParsedBefore = (await pageReadState(page)).writeParsed;
    releaseWrite();
    // 页面真的解析了这笔旧回执；晚到后仍停在改回的 A，不盖回 B。
    await expect
      .poll(async () => (await pageReadState(page)).writeParsed, { timeout: 10_000 })
      .toBeGreaterThan(writeParsedBefore);
    // 旧回执之后的正式读还没应用：控件不能提前用 A 解锁，页面也不能被回执改成 B。
    await expect.poll(() => heldReads, { timeout: 10_000 }).toBeGreaterThan(0);
    await expect(modelSelect).toBeDisabled();
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash');
    await expect(effortSelect).toHaveValue('low');
    // 放行正式读：服务里仍是改回的 A，页面和它一致后才解锁。
    releaseHeldReads();
    await expect(modelSelect).toBeEnabled({ timeout: 20_000 });
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash');
    await expect(effortSelect).toHaveValue('low');
    const formal = await settingsOf(fixture, request);
    expect(formal.backgroundModels?.compaction).toMatchObject({
      mode: 'model',
      connection: 'deepseek',
      model: 'deepseek-flash',
      effort: 'low',
    });
  } finally {
    releaseWrite();
    releaseHeldReads();
    await page.unroute('**/api').catch(() => {});
    await fixture.close();
  }
});

test('后台用的模型：改回 A 时页面没看见中间 B，旧写回执晚到不盖回', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  let releaseWrite = () => {};
  let releaseHeldBRead = () => {};
  let releasePostRead = () => {};
  try {
    await setupModels(fixture, request);
    // 页面打开时这一项是 A=「flash / low」。
    const baseline = await apiPost(request, fixture, {
      method: 'background-models-update',
      compaction: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'low' },
    });
    expect(baseline.ok(), await baseline.text()).toBe(true);

    await installReadObserver(page);
    await openModelSettings(page, fixture);
    const compact = page.locator(
      '[data-settings="background-models"] [data-settings="background-compact"]',
    );
    const modelSelect = compact.locator('[data-settings="background-model"]');
    const effortSelect = compact.locator('[data-settings="background-effort"]');
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash', { timeout: 20_000 });
    await expect(effortSelect).toHaveValue('low');
    await observeReads(page, { writeModel: 'deepseek-v4-pro' });

    // 页面正常入口写 B=v4-pro/low：回执扣在浏览器这一侧；写后第一次设置读
    // （回包是 B）也扣住，让页面始终没机会显示中间值 B。
    let heldWrite = false;
    let openWriteGate = () => {};
    const writeGate = new Promise<void>((resolve) => { openWriteGate = resolve; });
    releaseWrite = () => openWriteGate();
    let holdBRead = false;
    let heldBRead = 0;
    let openBReadGate = () => {};
    const bReadGate = new Promise<void>((resolve) => { openBReadGate = resolve; });
    releaseHeldBRead = () => openBReadGate();
    // 旧回执放行后，页面自己发起的正式读也扣住；否则一次读会把回退瞬间抹掉。
    let holdPostRead = false;
    const postReadBodies: string[] = [];
    let openPostReadGate = () => {};
    const postReadGate = new Promise<void>((resolve) => { openPostReadGate = resolve; });
    releasePostRead = () => openPostReadGate();
    await page.route('**/api', async (route) => {
      let body: { method?: string; compaction?: { model?: string | null } } = {};
      try {
        body = JSON.parse(route.request().postData() ?? '{}') as typeof body;
      } catch {
        body = {};
      }
      if (
        body.method === 'background-models-update'
        && body.compaction?.model === 'deepseek-v4-pro'
        && !heldWrite
      ) {
        heldWrite = true;
        const response = await route.fetch();
        const text = await response.text();
        await writeGate;
        await route.fulfill({ response, body: text }).catch(() => {});
        return;
      }
      if (body.method === 'model-settings' && holdBRead) {
        const response = await route.fetch();
        const text = await response.text();
        const parsed = JSON.parse(text) as {
          backgroundModels?: { compaction?: { model?: string | null } };
        };
        if (parsed.backgroundModels?.compaction?.model === 'deepseek-v4-pro') {
          heldBRead += 1;
          await bReadGate;
          await route.fulfill({ response, body: text }).catch(() => {});
          return;
        }
        await route.fulfill({ response, body: text }).catch(() => {});
        return;
      }
      if (body.method === 'model-settings' && holdPostRead) {
        const response = await route.fetch();
        const text = await response.text();
        postReadBodies.push(text);
        await postReadGate;
        await route.fulfill({ response, body: text }).catch(() => {});
        return;
      }
      await route.continue();
    });

    // 页面写 B：控制禁用，服务端已应用；B 的读被扣住，页面始终是 A。
    holdBRead = true;
    await modelSelect.selectOption('deepseek/deepseek-v4-pro');
    await expect(modelSelect).toBeDisabled();
    await expect.poll(() => heldBRead, { timeout: 20_000 }).toBeGreaterThan(0);
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash');
    await expect(effortSelect).toHaveValue('low');

    // 另一入口把同一用途明确改回 A=flash/low（和写前值相同）。通知刷新代入内核的
    // 最新 A；页面从来没有看见过 B。
    const aParsedBefore = await parsedCompaction(page, 'deepseek-flash/low');
    const reverted = await apiPost(request, fixture, {
      method: 'background-models-update',
      compaction: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'low' },
    });
    expect(reverted.ok(), await reverted.text()).toBe(true);
    await expect
      .poll(async () => parsedCompaction(page, 'deepseek-flash/low'), { timeout: 20_000 })
      .toBeGreaterThan(aParsedBefore);
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash');

    // 放行旧 B 回执；旧回执之后的正式读扣住，页面若被旧回执写回 B，这里就能看到。
    holdBRead = false;
    holdPostRead = true;
    const writeParsedBefore = (await pageReadState(page)).writeParsed;
    releaseWrite();
    await expect
      .poll(async () => (await pageReadState(page)).writeParsed, { timeout: 10_000 })
      .toBeGreaterThan(writeParsedBefore);
    // 写后正式读还没应用：控件不能提前用 A 解锁，页面也不能被回执改成 B。
    await expect.poll(() => postReadBodies.length, { timeout: 20_000 }).toBeGreaterThan(0);
    await expect(modelSelect).toBeDisabled();
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash');
    await expect(effortSelect).toHaveValue('low');

    // 扣住的回包必须也是 A，页面与它一致。
    const postCompaction = (JSON.parse(postReadBodies[0]!) as {
      backgroundModels?: { compaction?: ChoiceView };
    }).backgroundModels?.compaction;
    expect(postCompaction).toMatchObject({
      mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'low',
    });

    // 放掉这次正式读：页面仍是 A，然后才解锁。
    const aParsedAfterReceipt = await parsedCompaction(page, 'deepseek-flash/low');
    releasePostRead();
    await expect
      .poll(async () => parsedCompaction(page, 'deepseek-flash/low'), { timeout: 20_000 })
      .toBeGreaterThan(aParsedAfterReceipt);
    await expect(modelSelect).toBeEnabled({ timeout: 20_000 });
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash');

    // 最后放掉扣住的 B 读：页面真的解析了这份晚到的 B，但仍不能盖回。
    const bParsedBefore = await parsedCompaction(page, 'deepseek-v4-pro/low');
    releaseHeldBRead();
    await expect
      .poll(async () => parsedCompaction(page, 'deepseek-v4-pro/low'), { timeout: 10_000 })
      .toBeGreaterThan(bParsedBefore);
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash');
    await expect(effortSelect).toHaveValue('low');
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 10_000 })
      .toBe(0);

    // 页面和一次正式读一致：服务里也是 A。
    const formal = await settingsOf(fixture, request);
    expect(formal.backgroundModels?.compaction).toMatchObject({
      mode: 'model',
      connection: 'deepseek',
      model: 'deepseek-flash',
      effort: 'low',
    });
  } finally {
    releaseWrite();
    releaseHeldBRead();
    releasePostRead();
    await page.unroute('**/api').catch(() => {});
    await fixture.close();
  }
});

test('后台用的模型：两条保存通知后，最新回执仍按写后正式读落地，不用 A 解锁', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  let releaseWrite = () => {};
  let releaseHeldReads = () => {};
  try {
    await setupModels(fixture, request);
    // 页面打开时这一项是 A=「flash / low」。
    const baseline = await apiPost(request, fixture, {
      method: 'background-models-update',
      compaction: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'low' },
    });
    expect(baseline.ok(), await baseline.text()).toBe(true);

    await installReadObserver(page);
    // 真 WS 转发并数后台保存通知：两条都到页面，但页面的正式读全被扣住。
    let notices = 0;
    await page.routeWebSocket(/\/ws\?/, (ws) => {
      const server = ws.connectToServer();
      ws.onMessage((message) => server.send(message));
      server.onMessage((message) => {
        const text = typeof message === 'string' ? message : message.toString();
        try {
          const frame = JSON.parse(text) as {
            type?: string;
            event?: { type?: string; data?: { keys?: string[] } };
          };
          if (
            frame.type === 'event'
            && frame.event?.type === 'settings/changed'
            && (frame.event.data?.keys ?? []).some((key) => key === 'background' || key === '*')
          ) {
            notices += 1;
          }
        } catch {
          // 非 JSON 帧照原样转发。
        }
        ws.send(message);
      });
    });
    await openModelSettings(page, fixture);
    const compact = page.locator(
      '[data-settings="background-models"] [data-settings="background-compact"]',
    );
    const modelSelect = compact.locator('[data-settings="background-model"]');
    const effortSelect = compact.locator('[data-settings="background-effort"]');
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash', { timeout: 20_000 });
    await expect(effortSelect).toHaveValue('low');
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 20_000 })
      .toBe(0);

    // 扣住页面的正式读，也扣住本页 B 的写回执。
    let holdReads = true;
    const heldReads: { route: Route; response: APIResponse }[] = [];
    releaseHeldReads = () => {
      holdReads = false;
      for (const entry of heldReads.splice(0)) {
        void entry.route.fulfill({ response: entry.response }).catch(() => {});
      }
    };
    let heldWrite = false;
    let openWriteGate = () => {};
    const writeGate = new Promise<void>((resolve) => { openWriteGate = resolve; });
    releaseWrite = () => openWriteGate();
    await page.route('**/api', async (route) => {
      let body: { method?: string; compaction?: { model?: string | null } } = {};
      try {
        body = JSON.parse(route.request().postData() ?? '{}') as typeof body;
      } catch {
        body = {};
      }
      if (
        body.method === 'background-models-update'
        && body.compaction?.model === 'deepseek-v4-pro'
        && !heldWrite
      ) {
        heldWrite = true;
        const response = await route.fetch();
        await writeGate;
        await route.fulfill({ response }).catch(() => {});
        return;
      }
      if (holdReads && body.method === 'model-settings') {
        const response = await route.fetch();
        if (!holdReads) {
          await route.fulfill({ response }).catch(() => {});
          return;
        }
        heldReads.push({ route, response });
        return;
      }
      await route.continue();
    });

    const noticesBefore = notices;
    await observeReads(page, { writeModel: 'deepseek-v4-pro' });
    await modelSelect.selectOption('deepseek/deepseek-v4-pro');
    await expect.poll(() => heldReads.length, { timeout: 20_000 }).toBeGreaterThan(0);

    // 另一用途（做梦）并发保存：第二条后台通知；页面的读仍被扣住，页面还是 A。
    const dream = await apiPost(request, fixture, {
      method: 'background-models-update',
      dream: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'high' },
    });
    expect(dream.ok(), await dream.text()).toBe(true);
    await waitBackground(fixture, request, 'dream', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-flash' && choice.effort === 'high');
    await expect.poll(() => heldReads.length, { timeout: 20_000 }).toBeGreaterThanOrEqual(2);
    await expect.poll(() => notices - noticesBefore, { timeout: 20_000 }).toBeGreaterThanOrEqual(2);

    // 两条通知之后才放本页 B 的回执：旧实现会丢掉最新 B、用 A 解锁；现在等正式读。
    const writeParsedBefore = (await pageReadState(page)).writeParsed;
    releaseWrite();
    await expect
      .poll(async () => (await pageReadState(page)).writeParsed, { timeout: 20_000 })
      .toBeGreaterThan(writeParsedBefore);
    await expect(modelSelect).toBeDisabled();
    await expect(modelSelect).toHaveValue('deepseek/deepseek-flash');
    await expect(effortSelect).toHaveValue('low');

    // 放行所有正式读：最新一份读回 B + 并发做梦的新值，控件才放开。
    releaseHeldReads();
    await expect(modelSelect).toBeEnabled({ timeout: 20_000 });
    await expect(modelSelect).toHaveValue('deepseek/deepseek-v4-pro');
    await expect(effortSelect).toHaveValue('low');
    const dreamRow = page.locator('[data-settings="background-models"] [data-settings="background-dream"]');
    await expect(dreamRow.locator('[data-settings="background-model"]')).toHaveValue('deepseek/deepseek-flash');
    await expect(dreamRow.locator('[data-settings="background-effort"]')).toHaveValue('high');

    const formal = await settingsOf(fixture, request);
    expect(formal.backgroundModels?.compaction).toMatchObject({
      mode: 'model', connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'low',
    });
    expect(formal.backgroundModels?.dream).toMatchObject({
      mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'high',
    });
  } finally {
    releaseWrite();
    releaseHeldReads();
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

    // 真看图测试：请求体用这条链的 high/4096；图片也必须是真图块，两者各自断言。
    await vision.getByRole('button', { name: '测试看图', exact: true }).click();
    await expect(vision).toHaveAttribute('data-test-state', 'ok', { timeout: 60_000 });
    const visionRequest = await fixture.lastRequest();
    expect(visionRequest?.max_tokens).toBe(4096);
    expect(visionRequest?.thinking).toMatchObject({ type: 'enabled' });
    expect(visionRequest?.output_config).toMatchObject({ effort: 'high' });

    const content = ((visionRequest?.messages as {
      content?: {
        type?: string;
        text?: string;
        source?: { type?: string; media_type?: string; data?: string };
      }[];
    }[] | undefined)?.[0]?.content) ?? [];
    // 图片和档位分开断言：档位对了不能替图片通过，图片没发出去也不能报正常。
    const omitted = content.filter(
      (block) => block.type === 'text' && (block.text ?? '').includes('image omitted'),
    );
    expect(omitted, '出站仍是 image omitted 文字：' + JSON.stringify(content)).toEqual([]);
    const images = content.filter((block) => block.type === 'image');
    expect(images, '测试看图回了正常，但出站没有内置图片块：' + JSON.stringify(content)).toHaveLength(1);
    const source = images[0]?.source;
    expect(source?.type).toBe('base64');
    expect(source?.media_type).toBe('image/png');
    const png = Buffer.from(source?.data ?? '', 'base64');
    expect(png.length).toBeGreaterThanOrEqual(24);
    expect(png.subarray(0, 8).toString('hex')).toBe('89504e470d0a1a0a');
    // 内置测试图固定是 16×16；只认这个尺寸，防止把别的图当成内置图。
    expect(png.readUInt32BE(16)).toBe(16);
    expect(png.readUInt32BE(20)).toBe(16);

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

test('看图：写前旧读晚到，下一笔改上限不把旧档写回去', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  interface VisionRow {
    connection: string;
    model: string;
    effort?: string | null;
    maxTokens?: number | null;
    effortSource?: string | null;
    maxTokensSource?: string | null;
  }
  /** 扣住页面的 model-settings 读；由测试按顺序放行。 */
  let holdReads = false;
  const heldReads: { route: Route; response: APIResponse }[] = [];
  /** 扣住真实的 settings/changed：模拟回声迟到，不让它替写回执兜底。 */
  const queuedEvents: string[] = [];
  /** 页面真正发出的看图写，以及每笔写的正式回执。 */
  const visionWrites: VisionRow[][] = [];
  const visionReceipts: VisionRow[][] = [];
  let pageSocket: WebSocketRoute | null = null;
  let releaseFirstWrite = () => {};
  const firstWriteGate = new Promise<void>((resolve) => { releaseFirstWrite = resolve; });
  try {
    await setupModels(fixture, request);
    // 两条看图行：第一行 low/2048，第二行 high/3072；行序和这些值后面都不能被别的行/字段改掉。
    const chain = await apiPost(request, fixture, {
      method: 'settings-update',
      visionModels: [
        { connection: 'deepseek', model: 'deepseek-flash', effort: 'low', maxTokens: 2048 },
        { connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'high', maxTokens: 3072 },
      ],
    });
    expect(chain.ok(), await chain.text()).toBe(true);

    await page.routeWebSocket(/\/ws\?/, (ws) => {
      pageSocket = ws;
      const server = ws.connectToServer();
      ws.onMessage((message) => server.send(message));
      server.onMessage((message) => {
        const text = typeof message === 'string' ? message : message.toString();
        let frame: { type?: string; event?: { type?: string } } | null = null;
        try {
          frame = JSON.parse(text) as typeof frame;
        } catch {
          frame = null;
        }
        if (frame?.type === 'event' && frame?.event?.type === 'settings/changed') {
          queuedEvents.push(text);
          return;
        }
        ws.send(message);
      });
    });
    await page.route('**/api', async (route) => {
      let body: { method?: string; visionModels?: VisionRow[] } = {};
      try {
        body = JSON.parse(route.request().postData() ?? '{}') as typeof body;
      } catch {
        body = {};
      }
      if (body.method === 'model-settings' && holdReads) {
        const response = await route.fetch();
        if (!holdReads) {
          await route.fulfill({ response }).catch(() => {});
          return;
        }
        heldReads.push({ route, response });
        return;
      }
      if (body.method === 'settings-update' && Array.isArray(body.visionModels)) {
        visionWrites.push(body.visionModels);
        // 正式回执先原样收下；第一笔扣住不回页面，模拟迟到。
        const response = await route.fetch();
        const text = await response.text();
        const parsed = JSON.parse(text) as { visionModels?: VisionRow[] };
        visionReceipts.push(parsed.visionModels ?? []);
        if (visionWrites.length === 1) await firstWriteGate;
        await route.fulfill({ response, body: text });
        return;
      }
      await route.continue();
    });

    await installReadObserver(page);
    await openModelSettings(page, fixture);
    const rows = page.locator('[data-settings="vision"] [data-kind="vision-model"]');
    await expect(rows).toHaveCount(2);
    const first = rows.nth(0);
    const second = rows.nth(1);
    const effort = first.locator('[data-kind="vision-effort"]');
    const maxTokens = first.locator('[data-kind="vision-max-tokens"]');
    await expect(effort).toHaveValue('low');
    await expect(maxTokens).toHaveValue('2,048');
    await expect(second.locator('[data-kind="vision-effort"]')).toHaveValue('high');
    await expect(second.locator('[data-kind="vision-max-tokens"]')).toHaveValue('3,072');

    // 另一个页面写（截桌面开关）会触发一次正常读；扣住它，就是改档前的在途旧读。
    // 先确认没有别的读在途，免得 refresh 复用旧 Promise、这次读根本没发出去。
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 10_000 })
      .toBe(0);
    holdReads = true;
    await page.locator('[data-kind="screen-toggle"]').click();
    await expect.poll(() => heldReads.length, { timeout: 10_000 }).toBeGreaterThan(0);

    // 第一笔写：只改第一行的档。服务端先应用；回执扣在页面外。
    await effort.selectOption('high');
    await expect
      .poll(async () => {
        const models = (await settingsOf(fixture, request)).visionModels ?? [];
        return models.map((row) => row.connection + '/' + row.model + ':' + row.effort + '/' + row.maxTokens).join(',');
      }, { timeout: 20_000 })
      .toBe('deepseek/deepseek-flash:high/2048,deepseek/deepseek-v4-pro:high/3072');

    // 放掉写前的旧读：它已经被写起点作废，不能成为下一笔的底稿。
    for (const item of heldReads.splice(0)) {
      await item.route.fulfill({ response: item.response }).catch(() => {});
    }
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 10_000 })
      .toBe(0);
    await expect(effort).toHaveValue('low');
    await expect(effort).toBeDisabled();

    // 现在放第一笔的回执：写后正式读还没应用，控件不能解锁，页面也不能被回执临时改成 high。
    releaseFirstWrite();
    await expect.poll(() => heldReads.length, { timeout: 20_000 }).toBeGreaterThan(0);
    await expect(effort).toBeDisabled();
    await expect(effort).toHaveValue('low');
    await expect(maxTokens).toHaveValue('2,048');

    // 放行写后正式读：页面拿到 high/2048 后才解锁，下一笔的底稿是这份正式读。
    holdReads = false;
    for (const item of heldReads.splice(0)) {
      await item.route.fulfill({ response: item.response }).catch(() => {});
    }
    await expect(effort).toBeEnabled({ timeout: 20_000 });
    await expect(effort).toHaveValue('high');
    await expect(maxTokens).toHaveValue('2,048');

    // 第二笔写：只改第一行的上限。这一笔不得带 effort，尤其不能带写前的旧档 low。
    await maxTokens.fill('4096');
    await maxTokens.blur();
    await expect.poll(() => visionWrites.length, { timeout: 20_000 }).toBe(2);
    expect(visionWrites[1]?.[0]).toMatchObject({
      connection: 'deepseek', model: 'deepseek-flash', maxTokens: 4096,
    });
    expect(visionWrites[1]?.[0]?.effort ?? null).toBeNull();
    expect(visionWrites[1]?.[1]).toMatchObject({ connection: 'deepseek', model: 'deepseek-v4-pro' });
    expect(visionWrites[1]?.[1]?.effort ?? null).toBeNull();
    expect(visionWrites[1]?.[1]?.maxTokens ?? null).toBeNull();
    await expect.poll(() => visionReceipts.length, { timeout: 20_000 }).toBe(2);
    expect(visionReceipts[1]?.map((row) => row.model)).toEqual(['deepseek-flash', 'deepseek-v4-pro']);
    expect(visionReceipts[1]?.[0]).toMatchObject({
      connection: 'deepseek', model: 'deepseek-flash', effort: 'high', maxTokens: 4096,
      effortSource: 'user', maxTokensSource: 'user',
    });
    expect(visionReceipts[1]?.[1]).toMatchObject({
      connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'high', maxTokens: 3072,
      effortSource: 'user', maxTokensSource: 'user',
    });
    // 正式读单独核一次：和回执同一行序、同一组值。
    await expect
      .poll(async () => {
        const models = (await settingsOf(fixture, request)).visionModels ?? [];
        return models.map((row) => row.connection + '/' + row.model + ':' + row.effort + '/' + row.maxTokens).join(',');
      }, { timeout: 20_000 })
      .toBe('deepseek/deepseek-flash:high/4096,deepseek/deepseek-v4-pro:high/3072');

    // 第一笔写和正式回执：只带第一行的 effort；另一行、行序、同一行没改的上限都还在。
    await expect.poll(() => visionWrites.length, { timeout: 20_000 }).toBeGreaterThanOrEqual(1);
    expect(visionWrites[0]?.[0]).toMatchObject({
      connection: 'deepseek', model: 'deepseek-flash', effort: 'high',
    });
    expect(visionWrites[0]?.[0]?.maxTokens ?? null).toBeNull();
    expect(visionWrites[0]?.[1]).toMatchObject({ connection: 'deepseek', model: 'deepseek-v4-pro' });
    expect(visionWrites[0]?.[1]?.effort ?? null).toBeNull();
    expect(visionWrites[0]?.[1]?.maxTokens ?? null).toBeNull();
    await expect.poll(() => visionReceipts.length, { timeout: 20_000 }).toBeGreaterThanOrEqual(1);
    expect(visionReceipts[0]?.map((row) => row.model)).toEqual(['deepseek-flash', 'deepseek-v4-pro']);
    expect(visionReceipts[0]?.[0]).toMatchObject({
      connection: 'deepseek', model: 'deepseek-flash', effort: 'high', maxTokens: 2048,
      effortSource: 'user', maxTokensSource: 'user',
    });
    expect(visionReceipts[0]?.[1]).toMatchObject({
      connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'high', maxTokens: 3072,
      effortSource: 'user', maxTokensSource: 'user',
    });

    // 放掉迟到回声：晚到的写前旧读/通知不能把页面/共享事实拉回写前。
    for (const text of queuedEvents.splice(0)) pageSocket?.send(text);

    await expect(effort).toHaveValue('high');
    await expect(maxTokens).toHaveValue('4,096');
    await expect(first.locator('[data-kind="vision-source"]')).toHaveText(['你改的', '你改的']);
    await expect(second.locator('[data-kind="vision-effort"]')).toHaveValue('high');
    await expect(second.locator('[data-kind="vision-max-tokens"]')).toHaveValue('3,072');
    await expect(second.locator('[data-kind="vision-source"]')).toHaveText(['你改的', '你改的']);

    // 真看图测试按页面/正式读的同一份链发请求（第一行先用）。
    await first.getByRole('button', { name: '测试看图', exact: true }).click();
    await expect(first).toHaveAttribute('data-test-state', 'ok', { timeout: 60_000 });
    const visionRequest = await fixture.lastRequest();
    expect(visionRequest?.max_tokens).toBe(4096);
    expect(visionRequest?.thinking).toMatchObject({ type: 'enabled' });
    expect(visionRequest?.output_config).toMatchObject({ effort: 'high' });
  } finally {
    releaseFirstWrite();
    holdReads = false;
    for (const item of heldReads.splice(0)) {
      await item.route.fulfill({ response: item.response }).catch(() => {});
    }
    await page.unroute('**/api').catch(() => {});
    await fixture.close();
  }
});

test('看图：迟到的旧写回执不盖已经应用的较新整链', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  interface VisionRow {
    connection: string;
    model: string;
    effort?: string | null;
    maxTokens?: number | null;
  }
  let releaseWrite = () => {};
  let releaseHeldReads = () => {};
  try {
    await setupModels(fixture, request);
    const chain = await apiPost(request, fixture, {
      method: 'settings-update',
      visionModels: [
        { connection: 'deepseek', model: 'deepseek-flash', effort: 'low', maxTokens: 2048 },
        { connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'high', maxTokens: 3072 },
      ],
    });
    expect(chain.ok(), await chain.text()).toBe(true);

    // 页面第一笔写（改第一行的档）：服务端先应用，回执扣在浏览器这一侧。
    let heldWrite = false;
    let openWriteGate = () => {};
    const writeGate = new Promise<void>((resolve) => { openWriteGate = resolve; });
    releaseWrite = () => openWriteGate();
    // 旧回执放行之后，页面自己发起的正式读也扣住；否则后一次读会把回退瞬间抹掉。
    let holdReads = false;
    const heldReads: { route: Route; response: APIResponse }[] = [];
    releaseHeldReads = () => {
      holdReads = false;
      for (const entry of heldReads.splice(0)) {
        void entry.route.fulfill({ response: entry.response }).catch(() => {});
      }
    };
    const visionWrites: VisionRow[][] = [];
    await page.route('**/api', async (route) => {
      let body: { method?: string; visionModels?: VisionRow[] } = {};
      try {
        body = JSON.parse(route.request().postData() ?? '{}') as typeof body;
      } catch {
        body = {};
      }
      if (body.method === 'settings-update' && Array.isArray(body.visionModels)) {
        visionWrites.push(body.visionModels);
        const response = await route.fetch();
        if (!heldWrite) {
          heldWrite = true;
          await writeGate;
        }
        await route.fulfill({ response }).catch(() => {});
        return;
      }
      if (holdReads && body.method === 'model-settings') {
        const response = await route.fetch();
        if (!holdReads) {
          await route.fulfill({ response }).catch(() => {});
          return;
        }
        heldReads.push({ route, response });
        return;
      }
      await route.continue();
    });

    await openModelSettings(page, fixture);
    const rows = page.locator('[data-settings="vision"] [data-kind="vision-model"]');
    await expect(rows).toHaveCount(2);
    const effort = rows.nth(0).locator('[data-kind="vision-effort"]');
    const maxTokens = rows.nth(0).locator('[data-kind="vision-max-tokens"]');
    await expect(effort).toHaveValue('low');
    await expect(maxTokens).toHaveValue('2,048');

    await effort.selectOption('high');
    await expect
      .poll(async () => {
        const models = (await settingsOf(fixture, request)).visionModels ?? [];
        return models.map((row) => row.model + ':' + row.effort + '/' + row.maxTokens).join(',');
      }, { timeout: 20_000 })
      .toBe('deepseek-flash:high/2048,deepseek-v4-pro:high/3072');

    // 另一入口随后把第二行移掉：页面应用这份较新的整链（一行）。
    const removed = await apiPost(request, fixture, {
      method: 'settings-update',
      visionModels: [{ connection: 'deepseek', model: 'deepseek-flash' }],
    });
    expect(removed.ok(), await removed.text()).toBe(true);
    await expect(rows).toHaveCount(1, { timeout: 20_000 });
    await expect(effort).toHaveValue('high');
    await expect(maxTokens).toHaveValue('2,048');

    // 旧回执现在才到：它带两行，不能把已应用的较新整链改回去；正式读应用前也不解锁。
    holdReads = true;
    releaseWrite();
    await expect.poll(() => heldReads.length, { timeout: 20_000 }).toBeGreaterThan(0);
    await expect(effort).toBeDisabled();
    await expect(rows).toHaveCount(1);
    await expect(effort).toHaveValue('high');
    await expect(maxTokens).toHaveValue('2,048');

    releaseHeldReads();
    await expect(effort).toBeEnabled({ timeout: 20_000 });
    await expect(rows).toHaveCount(1);
    await expect(effort).toHaveValue('high');
    await expect(maxTokens).toHaveValue('2,048');

    // 下一笔只改上限：链身份只带现在这一行，不把旧回执里被移除的行写回去。
    await maxTokens.fill('4096');
    await maxTokens.blur();
    await expect.poll(() => visionWrites.length, { timeout: 20_000 }).toBe(2);
    expect(visionWrites[1]).toEqual([
      { connection: 'deepseek', model: 'deepseek-flash', maxTokens: 4096 },
    ]);
    await expect
      .poll(async () => {
        const models = (await settingsOf(fixture, request)).visionModels ?? [];
        return models.map((row) => row.model + ':' + row.effort + '/' + row.maxTokens).join(',');
      }, { timeout: 20_000 })
      .toBe('deepseek-flash:high/4096');
    await expect(rows).toHaveCount(1);
    await expect(maxTokens).toHaveValue('4,096');
  } finally {
    releaseWrite();
    releaseHeldReads();
    await page.unroute('**/api').catch(() => {});
    await fixture.close();
  }
});

test('后台用的模型：压缩写已返回、做梦开始作废它的后读时，两笔等同一份新正式读才放开', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  let releaseCompaction = () => {};
  let releaseDream = () => {};
  let holdReads = false;
  const heldReads: { route: Route; response: APIResponse }[] = [];
  try {
    const notices = await proxySettingsNotices(page);
    // 通知不参与这一轮：只让两笔写自己的正式读决定何时交付。
    notices.drop();
    await setupModels(fixture, request);
    const baseline = await apiPost(request, fixture, {
      method: 'background-models-update',
      compaction: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'low' },
      dream: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'high' },
    });
    expect(baseline.ok(), await baseline.text()).toBe(true);

    let compactionHeld = false;
    let openCompactionGate = () => {};
    const compactionGate = new Promise<void>((resolve) => { openCompactionGate = resolve; });
    releaseCompaction = () => openCompactionGate();
    let dreamHeld = false;
    let openDreamGate = () => {};
    const dreamGate = new Promise<void>((resolve) => { openDreamGate = resolve; });
    releaseDream = () => openDreamGate();
    await page.route('**/api', async (route) => {
      let body: {
        method?: string;
        compaction?: { model?: string | null };
        dream?: { model?: string | null };
      } = {};
      try {
        body = JSON.parse(route.request().postData() ?? '{}') as typeof body;
      } catch {
        body = {};
      }
      if (
        body.method === 'background-models-update'
        && body.compaction?.model === 'deepseek-v4-pro'
        && !compactionHeld
      ) {
        compactionHeld = true;
        const response = await route.fetch();
        const text = await response.text();
        await compactionGate;
        await route.fulfill({ response, body: text }).catch(() => {});
        return;
      }
      if (
        body.method === 'background-models-update'
        && body.dream?.model === 'deepseek-v4-pro'
        && !dreamHeld
      ) {
        dreamHeld = true;
        const response = await route.fetch();
        const text = await response.text();
        await dreamGate;
        await route.fulfill({ response, body: text }).catch(() => {});
        return;
      }
      if (body.method === 'model-settings' && holdReads) {
        const response = await route.fetch();
        if (!holdReads) {
          await route.fulfill({ response }).catch(() => {});
          return;
        }
        heldReads.push({ route, response });
        return;
      }
      await route.continue();
    });

    await installReadObserver(page);
    await openModelSettings(page, fixture);
    const compact = page.locator(
      '[data-settings="background-models"] [data-settings="background-compact"]',
    );
    const dream = page.locator(
      '[data-settings="background-models"] [data-settings="background-dream"]',
    );
    const compactModel = compact.locator('[data-settings="background-model"]');
    const compactEffort = compact.locator('[data-settings="background-effort"]');
    const dreamModel = dream.locator('[data-settings="background-model"]');
    const dreamEffort = dream.locator('[data-settings="background-effort"]');
    await expect(compactModel).toHaveValue('deepseek/deepseek-flash', { timeout: 20_000 });
    await expect(compactEffort).toHaveValue('low');
    await expect(dreamModel).toHaveValue('deepseek/deepseek-flash');
    await expect(dreamEffort).toHaveValue('high');
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 20_000 })
      .toBe(0);

    // 第一笔：压缩改到 v4-pro。服务端先应用，回执扣在测试这一侧。
    holdReads = true;
    await compactModel.selectOption('deepseek/deepseek-v4-pro');
    await waitBackground(fixture, request, 'compaction', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-v4-pro');
    releaseCompaction();
    // 回执放回页面，页面按它发起写后正式读；这份读被扣住。
    await expect.poll(() => heldReads.length, { timeout: 20_000 }).toBeGreaterThan(0);
    await expect(compactModel).toBeDisabled();
    await expect(compactEffort).toBeDisabled();
    // 另一独立范围已经有正式底稿，可以交叉开始。
    await expect(dreamModel).toBeEnabled();

    // 第二笔：做梦改到 v4-pro。开始时作废第一笔在途的写后读；它的回执还没回。
    await dreamModel.selectOption('deepseek/deepseek-v4-pro');
    await waitBackground(fixture, request, 'dream', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-v4-pro');
    await expect(dreamModel).toBeDisabled();

    // 放掉第一笔已被作废的写后读：页面解析了它，但两笔都不能被它完成。
    for (const entry of heldReads.splice(0)) {
      await entry.route.fulfill({ response: entry.response }).catch(() => {});
    }
    await expect(compactModel).toBeDisabled();
    await expect(compactEffort).toBeDisabled();
    await expect(dreamModel).toBeDisabled();
    await expect(compactModel).toHaveValue('deepseek/deepseek-flash');
    await expect(dreamModel).toHaveValue('deepseek/deepseek-flash');
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 20_000 })
      .toBe(0);

    // 放第二笔的回执：它发起覆盖两笔的继任读；读应用前谁都不放开。
    releaseDream();
    await expect.poll(() => heldReads.length, { timeout: 20_000 }).toBeGreaterThan(0);
    await expect(compactModel).toBeDisabled();
    await expect(dreamModel).toBeDisabled();

    holdReads = false;
    for (const entry of heldReads.splice(0)) {
      await entry.route.fulfill({ response: entry.response }).catch(() => {});
    }
    await expect(compactModel).toBeEnabled({ timeout: 20_000 });
    await expect(dreamModel).toBeEnabled({ timeout: 20_000 });
    await expect(compactModel).toHaveValue('deepseek/deepseek-v4-pro');
    await expect(compactEffort).toHaveValue('low');
    await expect(dreamModel).toHaveValue('deepseek/deepseek-v4-pro');
    await expect(dreamEffort).toHaveValue('high');

    const formal = await settingsOf(fixture, request);
    expect(formal.backgroundModels?.compaction).toMatchObject({
      mode: 'model', connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'low',
    });
    expect(formal.backgroundModels?.dream).toMatchObject({
      mode: 'model', connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'high',
    });

    // 下一笔只改压缩的档：必须带刚应用的 v4-pro，不能拿写前读面的 flash 拼。
    const currentEffort = await compactEffort.inputValue();
    const efforts = await compactEffort.locator('option').evaluateAll(
      (options) => options.map((option) => (option as HTMLOptionElement).value),
    );
    const nextEffort = efforts.find((effort) => effort !== currentEffort);
    expect(nextEffort).toBeTruthy();
    const nextWrite = page.waitForRequest((candidate) => {
      try {
        const body = JSON.parse(candidate.postData() ?? '{}') as {
          method?: string;
          compaction?: { model?: string; effort?: string | null };
        };
        return body.method === 'background-models-update'
          && body.compaction?.model === 'deepseek-v4-pro'
          && body.compaction?.effort === nextEffort;
      } catch {
        return false;
      }
    });
    await compactEffort.selectOption(nextEffort!);
    expect((await nextWrite).postDataJSON()).toMatchObject({
      compaction: { mode: 'model', connection: 'deepseek', model: 'deepseek-v4-pro', effort: nextEffort },
    });
    await expect(compactEffort).toHaveValue(nextEffort!);
    await expect(compactModel).toBeEnabled();
    const afterNext = await settingsOf(fixture, request);
    expect(afterNext.backgroundModels?.compaction).toMatchObject({
      mode: 'model', connection: 'deepseek', model: 'deepseek-v4-pro', effort: nextEffort,
    });
  } finally {
    releaseCompaction();
    releaseDream();
    holdReads = false;
    for (const entry of heldReads.splice(0)) {
      await entry.route.fulfill({ response: entry.response }).catch(() => {});
    }
    await page.unroute('**/api').catch(() => {});
    await fixture.close();
  }
});

test('后台与看图交叠：看图写已返回、压缩开始作废它的后读时，两笔都等一份新正式读', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  let releaseVision = () => {};
  let releaseCompaction = () => {};
  let holdReads = false;
  const heldReads: { route: Route; response: APIResponse }[] = [];
  try {
    const notices = await proxySettingsNotices(page);
    notices.drop();
    await setupModels(fixture, request);
    const chain = await apiPost(request, fixture, {
      method: 'settings-update',
      visionModels: [
        { connection: 'deepseek', model: 'deepseek-flash', effort: 'low', maxTokens: 2048 },
        { connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'high', maxTokens: 3072 },
      ],
    });
    expect(chain.ok(), await chain.text()).toBe(true);
    const baseline = await apiPost(request, fixture, {
      method: 'background-models-update',
      compaction: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'low' },
    });
    expect(baseline.ok(), await baseline.text()).toBe(true);

    let visionHeld = false;
    let openVisionGate = () => {};
    const visionGate = new Promise<void>((resolve) => { openVisionGate = resolve; });
    releaseVision = () => openVisionGate();
    let compactionHeld = false;
    let openCompactionGate = () => {};
    const compactionGate = new Promise<void>((resolve) => { openCompactionGate = resolve; });
    releaseCompaction = () => openCompactionGate();
    await page.route('**/api', async (route) => {
      let body: {
        method?: string;
        visionModels?: unknown[];
        compaction?: { model?: string | null };
      } = {};
      try {
        body = JSON.parse(route.request().postData() ?? '{}') as typeof body;
      } catch {
        body = {};
      }
      if (body.method === 'settings-update' && Array.isArray(body.visionModels) && !visionHeld) {
        visionHeld = true;
        const response = await route.fetch();
        const text = await response.text();
        await visionGate;
        await route.fulfill({ response, body: text }).catch(() => {});
        return;
      }
      if (
        body.method === 'background-models-update'
        && body.compaction?.model === 'deepseek-v4-pro'
        && !compactionHeld
      ) {
        compactionHeld = true;
        const response = await route.fetch();
        const text = await response.text();
        await compactionGate;
        await route.fulfill({ response, body: text }).catch(() => {});
        return;
      }
      if (body.method === 'model-settings' && holdReads) {
        const response = await route.fetch();
        if (!holdReads) {
          await route.fulfill({ response }).catch(() => {});
          return;
        }
        heldReads.push({ route, response });
        return;
      }
      await route.continue();
    });

    await installReadObserver(page);
    await openModelSettings(page, fixture);
    const rows = page.locator('[data-settings="vision"] [data-kind="vision-model"]');
    await expect(rows).toHaveCount(2);
    const first = rows.nth(0);
    const firstEffort = first.locator('[data-kind="vision-effort"]');
    const firstMax = first.locator('[data-kind="vision-max-tokens"]');
    const compact = page.locator(
      '[data-settings="background-models"] [data-settings="background-compact"]',
    );
    const compactModel = compact.locator('[data-settings="background-model"]');
    await expect(firstEffort).toHaveValue('low');
    await expect(firstMax).toHaveValue('2,048');
    await expect(compactModel).toHaveValue('deepseek/deepseek-flash');
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 20_000 })
      .toBe(0);

    // 第一笔：看图第一行改档 low->high。服务端先应用，回执扣在测试这一侧。
    holdReads = true;
    await firstEffort.selectOption('high');
    await expect
      .poll(async () => (await settingsOf(fixture, request)).visionModels?.[0]?.effort ?? null, {
        timeout: 20_000,
      })
      .toBe('high');
    releaseVision();
    // 回执放回页面：写后正式读被扣住。
    await expect.poll(() => heldReads.length, { timeout: 20_000 }).toBeGreaterThan(0);
    await expect(firstEffort).toBeDisabled();
    // 另一独立范围可以交叉开始。
    await expect(compactModel).toBeEnabled();

    // 第二笔：压缩改到 v4-pro。开始时作废看图的写后读；回执还没回。
    await compactModel.selectOption('deepseek/deepseek-v4-pro');
    await waitBackground(fixture, request, 'compaction', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-v4-pro');
    await expect(compactModel).toBeDisabled();

    // 放掉看图的写后读：它已被压缩开始作废，不能用来解锁看图，也不能清压缩的在途。
    for (const entry of heldReads.splice(0)) {
      await entry.route.fulfill({ response: entry.response }).catch(() => {});
    }
    await expect(firstEffort).toBeDisabled();
    await expect(compactModel).toBeDisabled();
    await expect(firstEffort).toHaveValue('low');
    await expect(compactModel).toHaveValue('deepseek/deepseek-flash');
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 20_000 })
      .toBe(0);

    // 放压缩的回执：继任读覆盖两笔；应用前谁都不放开。
    releaseCompaction();
    await expect.poll(() => heldReads.length, { timeout: 20_000 }).toBeGreaterThan(0);
    await expect(firstEffort).toBeDisabled();
    await expect(compactModel).toBeDisabled();

    holdReads = false;
    for (const entry of heldReads.splice(0)) {
      await entry.route.fulfill({ response: entry.response }).catch(() => {});
    }
    await expect(firstEffort).toBeEnabled({ timeout: 20_000 });
    await expect(compactModel).toBeEnabled({ timeout: 20_000 });
    await expect(firstEffort).toHaveValue('high');
    await expect(firstMax).toHaveValue('2,048');
    await expect(compactModel).toHaveValue('deepseek/deepseek-v4-pro');

    const formal = await settingsOf(fixture, request);
    expect(formal.visionModels?.[0]).toMatchObject({
      connection: 'deepseek', model: 'deepseek-flash', effort: 'high', maxTokens: 2048,
    });
    expect(formal.visionModels?.[1]).toMatchObject({
      connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'high', maxTokens: 3072,
    });
    expect(formal.backgroundModels?.compaction).toMatchObject({
      mode: 'model', connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'low',
    });

    // 下一笔只改第一行上限：底稿是刚应用的链，只带身份行 + 新上限。
    const nextWrite = page.waitForRequest((candidate) => {
      try {
        const body = JSON.parse(candidate.postData() ?? '{}') as {
          method?: string;
          visionModels?: { maxTokens?: number | null }[];
        };
        return body.method === 'settings-update'
          && Array.isArray(body.visionModels)
          && body.visionModels[0]?.maxTokens === 4096;
      } catch {
        return false;
      }
    });
    await firstMax.fill('4096');
    await firstMax.blur();
    expect((await nextWrite).postDataJSON()).toEqual({
      method: 'settings-update',
      visionModels: [
        { connection: 'deepseek', model: 'deepseek-flash', maxTokens: 4096 },
        { connection: 'deepseek', model: 'deepseek-v4-pro' },
      ],
    });
    await expect(firstMax).toHaveValue('4,096');
    await expect(firstEffort).toBeEnabled();
    await expect
      .poll(async () => (await settingsOf(fixture, request)).visionModels?.[0]?.maxTokens ?? null, {
        timeout: 20_000,
      })
      .toBe(4096);
  } finally {
    releaseVision();
    releaseCompaction();
    holdReads = false;
    for (const entry of heldReads.splice(0)) {
      await entry.route.fulfill({ response: entry.response }).catch(() => {});
    }
    await page.unroute('**/api').catch(() => {});
    await fixture.close();
  }
});

test('继任读失败且有旧视图：保存与读失败分开，依赖写保持关闭，恢复读应用后才开放', async ({ page, request }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  let releaseCompaction = () => {};
  let releaseDream = () => {};
  let holdReads = false;
  let failReads = false;
  const heldReads: { route: Route; response: APIResponse }[] = [];
  try {
    const notices = await proxySettingsNotices(page);
    notices.drop();
    await setupModels(fixture, request);
    const chain = await apiPost(request, fixture, {
      method: 'settings-update',
      visionModels: [{ connection: 'deepseek', model: 'deepseek-flash', effort: 'low', maxTokens: 2048 }],
    });
    expect(chain.ok(), await chain.text()).toBe(true);
    const baseline = await apiPost(request, fixture, {
      method: 'background-models-update',
      compaction: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'low' },
      dream: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'high' },
    });
    expect(baseline.ok(), await baseline.text()).toBe(true);

    let compactionHeld = false;
    let openCompactionGate = () => {};
    const compactionGate = new Promise<void>((resolve) => { openCompactionGate = resolve; });
    releaseCompaction = () => openCompactionGate();
    let dreamHeld = false;
    let openDreamGate = () => {};
    const dreamGate = new Promise<void>((resolve) => { openDreamGate = resolve; });
    releaseDream = () => openDreamGate();
    await page.route('**/api', async (route) => {
      let body: {
        method?: string;
        compaction?: { model?: string | null };
        dream?: { model?: string | null };
      } = {};
      try {
        body = JSON.parse(route.request().postData() ?? '{}') as typeof body;
      } catch {
        body = {};
      }
      if (
        body.method === 'background-models-update'
        && body.compaction?.model === 'deepseek-v4-pro'
        && !compactionHeld
      ) {
        compactionHeld = true;
        const response = await route.fetch();
        const text = await response.text();
        await compactionGate;
        await route.fulfill({ response, body: text }).catch(() => {});
        return;
      }
      if (
        body.method === 'background-models-update'
        && body.dream?.model === 'deepseek-v4-pro'
        && !dreamHeld
      ) {
        dreamHeld = true;
        const response = await route.fetch();
        const text = await response.text();
        await dreamGate;
        await route.fulfill({ response, body: text }).catch(() => {});
        return;
      }
      if (body.method === 'model-settings') {
        if (failReads) {
          await route.fulfill({
            status: 503,
            contentType: 'application/json',
            body: JSON.stringify({ code: 'internal', message: '设置暂时读不到' }),
          });
          return;
        }
        if (holdReads) {
          const response = await route.fetch();
          if (!holdReads) {
            await route.fulfill({ response }).catch(() => {});
            return;
          }
          heldReads.push({ route, response });
          return;
        }
      }
      await route.continue();
    });

    await installReadObserver(page);
    await openModelSettings(page, fixture);
    const compact = page.locator(
      '[data-settings="background-models"] [data-settings="background-compact"]',
    );
    const dream = page.locator(
      '[data-settings="background-models"] [data-settings="background-dream"]',
    );
    const compactModel = compact.locator('[data-settings="background-model"]');
    const compactEffort = compact.locator('[data-settings="background-effort"]');
    const dreamModel = dream.locator('[data-settings="background-model"]');
    const dreamEffort = dream.locator('[data-settings="background-effort"]');
    const stale = page.locator('[data-settings="background-models"] [data-settings="background-stale"]');
    const visionEffort = page.locator(
      '[data-settings="vision"] [data-kind="vision-model"] [data-kind="vision-effort"]',
    ).first();
    await expect(compactModel).toHaveValue('deepseek/deepseek-flash', { timeout: 20_000 });
    await expect(compactEffort).toHaveValue('low');
    await expect(dreamModel).toHaveValue('deepseek/deepseek-flash');
    await expect(dreamEffort).toHaveValue('high');
    await expect(visionEffort).toHaveValue('low');
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 20_000 })
      .toBe(0);

    // 第一笔：压缩改 v4-pro；回执扣住。
    holdReads = true;
    await compactModel.selectOption('deepseek/deepseek-v4-pro');
    await waitBackground(fixture, request, 'compaction', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-v4-pro');
    releaseCompaction();
    await expect.poll(() => heldReads.length, { timeout: 20_000 }).toBeGreaterThan(0);

    // 第二笔：做梦改 v4-pro。开始作废第一笔的后读；回执扣住。
    await dreamModel.selectOption('deepseek/deepseek-v4-pro');
    await waitBackground(fixture, request, 'dream', (choice) =>
      choice.mode === 'model' && choice.model === 'deepseek-v4-pro');
    await expect(dreamModel).toBeDisabled();

    // 放掉第一笔已被作废的后读：它不能完成任何一笔。
    for (const entry of heldReads.splice(0)) {
      await entry.route.fulfill({ response: entry.response }).catch(() => {});
    }
    await expect(compactModel).toBeDisabled();
    await expect(dreamModel).toBeDisabled();
    await expect
      .poll(async () => (await pageReadState(page)).pendingSettings, { timeout: 20_000 })
      .toBe(0);

    // 第二笔回执放回：它的继任读是当前有效读，但服务回 503。两笔保存结果
    // 是「命令已返回」，读失败是另一件事：页面不能拿旧值当新底稿。
    failReads = true;
    releaseDream();
    await expect(stale).toBeVisible({ timeout: 20_000 });
    await expect(
      page.getByText('这笔保存已经写进去了，但没读到最新设置', { exact: false }).first(),
    ).toBeVisible();
    await expect(compactModel).toBeDisabled();
    await expect(dreamModel).toBeDisabled();
    await expect(visionEffort).toBeDisabled();
    // 旧值还能看，但不能写下一笔。
    await expect(compactModel).toHaveValue('deepseek/deepseek-flash');
    await expect(dreamModel).toHaveValue('deepseek/deepseek-flash');

    // 服务端两笔都已落地；页面与它不一致，且页面明说读不到最新设置。
    const saved = await settingsOf(fixture, request);
    expect(saved.backgroundModels?.compaction).toMatchObject({
      mode: 'model', connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'low',
    });
    expect(saved.backgroundModels?.dream).toMatchObject({
      mode: 'model', connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'high',
    });

    // 恢复：另一入口写做梦，真实 settings/changed 触发补取。补取成功应用前，
    // 错误状态不能被「又开始读了」清掉。
    notices.forward();
    failReads = false;
    holdReads = true;
    const recovered = await apiPost(request, fixture, {
      method: 'background-models-update',
      dream: { mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'high' },
    });
    expect(recovered.ok(), await recovered.text()).toBe(true);
    await expect.poll(() => heldReads.length, { timeout: 20_000 }).toBeGreaterThan(0);
    await expect(stale).toBeVisible();
    await expect(compactModel).toBeDisabled();
    await expect(dreamModel).toBeDisabled();
    await expect(visionEffort).toBeDisabled();

    // 这一次补取真正应用后才清错误、才放开；页面与正式读一致。
    holdReads = false;
    for (const entry of heldReads.splice(0)) {
      await entry.route.fulfill({ response: entry.response }).catch(() => {});
    }
    await expect(stale).toHaveCount(0, { timeout: 20_000 });
    await expect(compactModel).toBeEnabled({ timeout: 20_000 });
    await expect(dreamModel).toBeEnabled({ timeout: 20_000 });
    await expect(visionEffort).toBeEnabled({ timeout: 20_000 });
    await expect(compactModel).toHaveValue('deepseek/deepseek-v4-pro');
    await expect(dreamModel).toHaveValue('deepseek/deepseek-flash');
    await expect(dreamEffort).toHaveValue('high');

    const formal = await settingsOf(fixture, request);
    expect(formal.backgroundModels?.compaction).toMatchObject({
      mode: 'model', connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'low',
    });
    expect(formal.backgroundModels?.dream).toMatchObject({
      mode: 'model', connection: 'deepseek', model: 'deepseek-flash', effort: 'high',
    });

    // 恢复后的下一笔只改压缩的档：底稿是刚应用的 v4-pro。
    const currentEffort = await compactEffort.inputValue();
    const efforts = await compactEffort.locator('option').evaluateAll(
      (options) => options.map((option) => (option as HTMLOptionElement).value),
    );
    const nextEffort = efforts.find((effort) => effort !== currentEffort);
    expect(nextEffort).toBeTruthy();
    const nextWrite = page.waitForRequest((candidate) => {
      try {
        const body = JSON.parse(candidate.postData() ?? '{}') as {
          method?: string;
          compaction?: { model?: string; effort?: string | null };
        };
        return body.method === 'background-models-update'
          && body.compaction?.model === 'deepseek-v4-pro'
          && body.compaction?.effort === nextEffort;
      } catch {
        return false;
      }
    });
    await compactEffort.selectOption(nextEffort!);
    expect((await nextWrite).postDataJSON()).toMatchObject({
      compaction: { mode: 'model', connection: 'deepseek', model: 'deepseek-v4-pro', effort: nextEffort },
    });
    await expect(compactEffort).toHaveValue(nextEffort!);
    await expect(compactModel).toBeEnabled();
    const afterNext = await settingsOf(fixture, request);
    expect(afterNext.backgroundModels?.compaction).toMatchObject({
      mode: 'model', connection: 'deepseek', model: 'deepseek-v4-pro', effort: nextEffort,
    });
  } finally {
    releaseCompaction();
    releaseDream();
    holdReads = false;
    failReads = false;
    for (const entry of heldReads.splice(0)) {
      await entry.route.fulfill({ response: entry.response }).catch(() => {});
    }
    await page.unroute('**/api').catch(() => {});
    await fixture.close();
  }
});

test('设置分节重挂：两节写回执仍在途时控件和测试看图都不放行，正式后读应用后才恢复', async ({ page, request }) => {
  test.setTimeout(180_000);
  const fixture = await startKernelFixture();
  interface VisionRow {
    connection: string;
    model: string;
    effort?: string | null;
    maxTokens?: number | null;
  }
  interface BackgroundWrite {
    compaction?: { mode?: string; connection?: string; model?: string; effort?: string | null };
  }
  // 两笔写（看图、压缩）各自真实发到服务并应用，回执先扣在页面外；页面在
  // 回执回来之前从「模型与连接」切到「外观」再切回来，让两个分节卸载重挂。
  // 旧实现重挂后本地 saving/busy 归零，测试看图重新启用并真的发出请求。
  let releaseWrites = () => {};
  const writeGate = new Promise<void>((resolve) => { releaseWrites = resolve; });
  /** 两份真写回包：服务端应用后原样返回的回执；到包即服务已应用。 */
  let deliverVisionReceipt: (rows: VisionRow[]) => void = () => {};
  const visionWriteReceipt = new Promise<VisionRow[]>((resolve) => {
    deliverVisionReceipt = resolve;
  });
  let deliverBackgroundReceipt: (write: BackgroundWrite) => void = () => {};
  const backgroundWriteReceipt = new Promise<BackgroundWrite>((resolve) => {
    deliverBackgroundReceipt = resolve;
  });
  /** 第一份被扣住的真后读：已经从服务取回，但还没交回页面。 */
  let deliverHeldRead = () => {};
  const heldReadArrived = new Promise<void>((resolve) => { deliverHeldRead = resolve; });
  let holdReads = false;
  const heldReads: { route: Route; response: APIResponse }[] = [];
  const visionWrites: VisionRow[][] = [];
  const backgroundWrites: BackgroundWrite[] = [];
  const visionTests: string[] = [];
  try {
    await setupModels(fixture, request);
    const chain = await apiPost(request, fixture, {
      method: 'settings-update',
      visionModels: [
        { connection: 'deepseek', model: 'deepseek-flash', effort: 'low', maxTokens: 2048 },
        { connection: 'deepseek', model: 'deepseek-v4-pro', effort: 'high', maxTokens: 3072 },
      ],
    });
    expect(chain.ok(), await chain.text()).toBe(true);

    await page.route('**/api', async (route) => {
      let body: { method?: string; visionModels?: VisionRow[] } & BackgroundWrite = {};
      try {
        body = JSON.parse(route.request().postData() ?? '{}') as typeof body;
      } catch {
        body = {};
      }
      if (body.method === 'vision-test') {
        visionTests.push(route.request().postData() ?? '');
        await route.continue();
        return;
      }
      if (body.method === 'settings-update' && Array.isArray(body.visionModels)) {
        visionWrites.push(body.visionModels);
        const response = await route.fetch();
        const text = await response.text();
        deliverVisionReceipt((JSON.parse(text) as { visionModels?: VisionRow[] }).visionModels ?? []);
        await writeGate;
        await route.fulfill({ response, body: text }).catch(() => {});
        return;
      }
      if (body.method === 'background-models-update') {
        backgroundWrites.push(body);
        const response = await route.fetch();
        const text = await response.text();
        deliverBackgroundReceipt(JSON.parse(text) as BackgroundWrite);
        await writeGate;
        await route.fulfill({ response, body: text }).catch(() => {});
        return;
      }
      if (holdReads && body.method === 'model-settings') {
        const response = await route.fetch();
        if (!holdReads) {
          await route.fulfill({ response }).catch(() => {});
          return;
        }
        heldReads.push({ route, response });
        deliverHeldRead();
        return;
      }
      await route.continue();
    });

    await openModelSettings(page, fixture);
    const nav = page.getByRole('navigation', { name: '设置分组' });
    const vision = page.locator('[data-settings="vision"]');
    const first = vision.locator('[data-kind="vision-model"]').first();
    const effort = first.locator('[data-kind="vision-effort"]');
    const maxTokens = first.locator('[data-kind="vision-max-tokens"]');
    const testButton = first.getByRole('button', { name: '测试看图', exact: true });
    await expect(effort).toHaveValue('low');
    await expect(maxTokens).toHaveValue('2,048');

    const background = page.locator('[data-settings="background-models"]');
    const compact = background.locator('[data-settings="background-compact"]');
    const follow = compact.getByRole('radio').filter({ hasText: '跟着对话' });
    const pick = compact.getByRole('radio').filter({ hasText: '指定一个' });
    await expect(follow).toHaveAttribute('aria-checked', 'true');

    const chainOf = (rows: VisionRow[]) =>
      rows.map((row) => row.connection + '/' + row.model + ':' + row.effort + '/' + row.maxTokens).join(',');

    // 第一笔：看图写。真写回包到即服务端已应用；包先扣在页面外，控件在途。
    await effort.selectOption('high');
    const visionReceiptRows = await visionWriteReceipt;
    expect(chainOf(visionReceiptRows)).toBe(
      'deepseek/deepseek-flash:high/2048,deepseek/deepseek-v4-pro:high/3072',
    );
    expect(visionWrites).toHaveLength(1);
    // 信号之后直读一次服务值，不再轮询：读回和真回包是同一组值。
    expect(chainOf((await settingsOf(fixture, request)).visionModels ?? [])).toBe(
      'deepseek/deepseek-flash:high/2048,deepseek/deepseek-v4-pro:high/3072',
    );
    await expect(effort).toBeDisabled();
    await expect(testButton).toBeDisabled();

    // 第二笔：压缩写，另一个独立范围。真回执也扣住，两节同时在途。
    await pick.click();
    const backgroundReceiptView = await backgroundWriteReceipt;
    expect(backgroundReceiptView.compaction?.mode).toBe('model');
    expect(backgroundWrites).toHaveLength(1);
    expect((await settingsOf(fixture, request)).backgroundModels?.compaction.mode).toBe('model');
    await expect(follow).toBeDisabled();
    await expect(pick).toBeDisabled();

    // 同窗口正常切分组：外观 → 模型与连接。两个分节都卸载重挂。
    await nav.getByRole('button', { name: '外观' }).click();
    await expect(page.locator('[data-settings="appearance"]')).toBeVisible();
    await nav.getByRole('button', { name: '模型与连接' }).click();
    await expect(vision).toBeVisible();
    await expect(vision.locator('[data-kind="vision-model"]')).toHaveCount(2);

    const remountedFirst = vision.locator('[data-kind="vision-model"]').first();
    const remountedEffort = remountedFirst.locator('[data-kind="vision-effort"]');
    const remountedTest = remountedFirst.getByRole('button', { name: '测试看图', exact: true });
    const remountedCompact = background.locator('[data-settings="background-compact"]');

    // 红点：旧实现这里看图的档/测试按钮和后台两行都重新启用。
    await expect(remountedEffort).toBeDisabled();
    await expect(remountedFirst.locator('[data-kind="vision-max-tokens"]')).toBeDisabled();
    await expect(remountedTest).toBeDisabled();
    await expect(remountedFirst.getByRole('button', { name: '移除' })).toBeDisabled();
    await expect(remountedCompact.getByRole('radio').filter({ hasText: '跟着对话' })).toBeDisabled();
    await expect(remountedCompact.getByRole('radio').filter({ hasText: '指定一个' })).toBeDisabled();

    // 点/改仍被共享范围扣住的入口：按钮先禁用；即使把 change 送到 handler，
    // 同范围也不能再发一笔（全场景末尾按请求数核对）。
    await remountedTest.click({ force: true });
    await remountedEffort.evaluate((element) => {
      const select = element as HTMLSelectElement;
      const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')?.set;
      setter?.call(select, 'low');
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });

    // 放行两笔回执：各自发起写后正式读；第一份真后读刚到、还没交回页面，仍不放行。
    holdReads = true;
    releaseWrites();
    await heldReadArrived;
    await expect(remountedEffort).toBeDisabled();
    await expect(remountedTest).toBeDisabled();
    await expect(remountedCompact.getByRole('radio').filter({ hasText: '指定一个' })).toBeDisabled();

    // 放行正式后读：真正应用后才恢复，恢复成服务里的新值。
    holdReads = false;
    for (const entry of heldReads.splice(0)) {
      await entry.route.fulfill({ response: entry.response }).catch(() => {});
    }
    await expect(remountedEffort).toBeEnabled({ timeout: 20_000 });
    await expect(remountedTest).toBeEnabled({ timeout: 20_000 });
    await expect(remountedEffort).toHaveValue('high');
    await expect(remountedFirst.locator('[data-kind="vision-max-tokens"]')).toHaveValue('2,048');
    const recoveredCompact = background.locator('[data-settings="background-compact"]');
    await expect(recoveredCompact.getByRole('radio').filter({ hasText: '指定一个' })).toBeEnabled({
      timeout: 20_000,
    });
    await expect(recoveredCompact.locator('[data-settings="background-model"]')).toHaveValue(
      'deepseek/deepseek-flash',
    );

    // 恢复后的测试入口真的能发；整个场景（含重挂后那次 force 点击和 change）
    // 只能有这两笔写和一次测试请求。
    await remountedTest.click();
    await expect(remountedFirst).toHaveAttribute('data-test-state', 'ok', { timeout: 60_000 });
    expect(visionWrites).toHaveLength(1);
    expect(backgroundWrites).toHaveLength(1);
    expect(visionTests).toHaveLength(1);
  } finally {
    releaseWrites();
    holdReads = false;
    for (const entry of heldReads.splice(0)) {
      await entry.route.fulfill({ response: entry.response }).catch(() => {});
    }
    await page.unroute('**/api').catch(() => {});
    await fixture.close();
  }
});

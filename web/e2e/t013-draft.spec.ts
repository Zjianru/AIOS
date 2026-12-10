import { test, expect } from '@playwright/test';
import { startKernelFixture } from './service-fixture';
import { waitForKindReady } from './support/kind-ready';
import { observeRootWire } from './support/root-wire';

const urlOf = (fixture: { baseUrl: string; token: string }) =>
  fixture.baseUrl + '/?token=' + encodeURIComponent(fixture.token) + '#kind';
const input = (page: import('@playwright/test').Page) => page.locator('[data-kind="composer-input"]');

/** 滚动恢复的锚点：视口里第一条可见消息的轮次 id、相对列表顶部的偏移和行高。 */
interface ScrollAnchor {
  turn: string;
  offset: number;
  height: number;
  top: number;
}

/// T013.8 清单 15：打字、引用、粘贴、拖文件以后，切到设置再回来，都在。
test('草稿：切到设置再回来，文字/引用/粘贴/文件都在', async ({ page }) => {
  const fixture = await startKernelFixture();
  try {
    await page.goto(urlOf(fixture));
    await waitForKindReady(page);
    const box = input(page);
    await box.fill('草稿文字');
    // 引用：选中后点引用——变成输入框上方的引用卡，不写进输入框。
    await box.click();
    await page.keyboard.press('Home');
    await page.keyboard.down('Shift');
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('ArrowRight');
    await page.keyboard.up('Shift');
    await page.locator('[data-kind="quote-button"]').click();
    await expect(page.locator('[data-kind="quote-card"]')).toHaveCount(1);
    await expect(page.locator('[data-kind="quote-card"]')).toContainText('草稿');
    // 粘贴折卡片（合成 paste 事件即可：控制器只关心长度）。
    await box.evaluate((element) => {
      const data = new DataTransfer();
      data.setData('text/plain', 'z'.repeat(1001));
      element.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true }));
    });
    await expect(page.locator('[data-kind="paste-card"]')).toHaveCount(1);
    // 拖一个文字文件。
    await page.locator('[data-kind="composer"]').evaluate((element) => {
      const data = new DataTransfer();
      data.items.add(new File(['hello'], 'draft.txt', { type: 'text/plain' }));
      element.dispatchEvent(new DragEvent('drop', { dataTransfer: data, bubbles: true, cancelable: true }));
    });
    await expect(page.locator('[data-kind="file-card"]')).toHaveCount(1, { timeout: 15_000 });
    // 切到设置，再回 Kind。
    await page.getByRole('button', { name: '设置', exact: true }).click();
    await expect(page.getByRole('button', { name: 'Kind', exact: true })).toBeVisible({ timeout: 15_000 });
    await page.getByRole('button', { name: 'Kind', exact: true }).click();
    // 回来都在：引用卡还在，输入框里仍是草稿文字（没有 `> ` 生文本）。
    await expect(input(page)).toHaveValue('草稿文字');
    await expect(page.locator('[data-kind="quote-card"]')).toHaveCount(1);
    await expect(page.locator('[data-kind="quote-card"]')).toContainText('草稿');
    await expect(page.locator('[data-kind="paste-card"]')).toHaveCount(1, { timeout: 15_000 });
    await expect(page.locator('[data-kind="file-card"]')).toHaveCount(1);
    expect(await input(page).inputValue()).not.toContain('>');
    void box;
  } finally {
    await fixture.close();
  }
});

/// T013.8 清单 15：刷新以后草稿还在（localStorage）。
test('草稿：刷新后还在', async ({ page }) => {
  const fixture = await startKernelFixture();
  try {
    await page.goto(urlOf(fixture));
    // 草稿键依赖 ready 的会话 id：等 ready 落地再写，别让首屏的草稿读取晚一步把字覆盖掉。
    await waitForKindReady(page);
    await expect
      .poll(() =>
        page.evaluate(() =>
          Object.keys(localStorage).some((key) => key.startsWith('aios.kind.draft.')),
        ),
      )
      .toBe(true);
    const box = input(page);
    await box.fill('刷新还在的草稿');
    // 引用也进草稿：选中两个字变成引用卡。
    await box.click();
    await page.keyboard.press('Home');
    await page.keyboard.down('Shift');
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('ArrowRight');
    await page.keyboard.up('Shift');
    await page.locator('[data-kind="quote-button"]').click();
    await expect(page.locator('[data-kind="quote-card"]')).toHaveCount(1);
    // 等草稿真的落进 localStorage（文字和引用都在），不等固定时长再刷新；
    // 刷新读到的是同一份可观察的持久化事实。
    const draftPersisted = () =>
      page.evaluate(() => {
        for (let index = 0; index < localStorage.length; index += 1) {
          const key = localStorage.key(index);
          if (!key?.startsWith('aios.kind.draft.')) continue;
          try {
            const draft = JSON.parse(localStorage.getItem(key) ?? 'null') as {
              text?: string;
              quotes?: unknown;
            } | null;
            if (draft?.text === '刷新还在的草稿' && JSON.stringify(draft.quotes ?? []).includes('刷新')) {
              return true;
            }
          } catch {
            // 别的用例残留的半截草稿不算。
          }
        }
        return false;
      });
    await expect.poll(draftPersisted, { timeout: 10_000 }).toBe(true);
    await page.reload();
    await expect(input(page)).toHaveValue('刷新还在的草稿', { timeout: 15_000 });
    await expect(page.locator('[data-kind="quote-card"]')).toHaveCount(1);
    await expect(page.locator('[data-kind="quote-card"]')).toContainText('刷新');
  } finally {
    await fixture.close();
  }
});

/// T013.8 清单 15：往上滚到中间，切到设置再回来，还停在同一行（内存，刷新不保存）。
test('阅读位置：滚到中间切回同一位置', async ({ page }) => {
  const fixture = await startKernelFixture();
  try {
    const wire = observeRootWire(page);
    await page.goto(urlOf(fixture));
    const { sessionId } = await wire.waitForReady();
    await waitForKindReady(page);
    // 上一句同文案的回答不能替这一轮报完成；点击发送也不能误点刚换上的停止。
    const turns = new Set<unknown>();
    const send = page.locator('[data-kind="send"]');
    const stop = page.locator('[data-kind="stop"]');
    await expect(send).toBeVisible();
    for (let index = 0; index < 8; index += 1) {
      const text = '消息 ' + String(index);
      const cursor = wire.cursor();
      await input(page).fill(text);
      await input(page).press('Enter');
      const user = await wire.waitForEvent(sessionId, cursor, (event) => {
        const message = event.data?.message as { source?: { kind?: string }; content?: { type: string; text?: string }[] } | undefined;
        return event.type === 'user/message' && message?.source?.kind === 'user' &&
          message.content?.some((block) => block.type === 'text' && block.text === text) === true;
      }, text, 30_000);
      const turn = user.data?.turn;
      expect(Number(turn)).toBeGreaterThan(0);
      const end = await wire.waitForEvent(sessionId, cursor, (event) =>
        event.type === 'turn/end' && event.seq > user.seq && event.data?.turn === turn, text + ' 完成', 30_000);
      expect(end.data?.reason).toEqual({ kind: 'completed' });
      turns.add(turn);
      await expect(stop).toHaveCount(0);
      await expect(send).toBeVisible();
      await expect(page.getByText('（T007 e2e 假回放）').last()).toBeVisible({ timeout: 30_000 });
    }
    expect(turns.size).toBe(8);
    const scroller = page.locator('[data-virtuoso-scroller]').first();
    await expect
      .poll(async () => scroller.evaluate((element) => element.scrollHeight - element.clientHeight), {
        timeout: 8_000,
      })
      .toBeGreaterThan(20);
    const position = await scroller.evaluate((element) => {
      const max = element.scrollHeight - element.clientHeight;
      element.scrollTop = max * 0.4;
      return { top: element.scrollTop, fromBottom: max - element.scrollTop };
    });
    expect(position.top).toBeGreaterThan(0);
    expect(position.fromBottom).toBeGreaterThan(8);

    // 等页面承认已经离开底部（「回到最新」出现），再等顶行锚点、行高和滚动量在连续两帧内
    // 不变：Virtuoso 量高/换 range 时会改写 scrollTop，稳定下来后才切页面。
    await expect(page.getByRole('button', { name: '回到最新' })).toBeVisible({ timeout: 8_000 });
    const readAnchor = (): Promise<ScrollAnchor | null> =>
      scroller.evaluate((element) => {
        const viewportTop = element.getBoundingClientRect().top;
        const row = Array.from(element.querySelectorAll('[data-turn]')).find(
          (item) => item.getBoundingClientRect().bottom > viewportTop + 1,
        );
        const turn = row?.getAttribute('data-turn');
        if (!row || !turn) return null;
        const rect = row.getBoundingClientRect();
        return { turn, offset: rect.top - viewportTop, height: rect.height, top: element.scrollTop };
      });
    let anchor: ScrollAnchor | null = null;
    await expect
      .poll(
        async () => {
          const first = await readAnchor();
          // 下一帧再读一次：顶行、行高或滚动量还在变就继续等，不用固定时长猜布局好了没有。
          await page.evaluate(
            () =>
              new Promise<void>((resolve) =>
                requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
              ),
          );
          const second = await readAnchor();
          if (!first || !second) return false;
          const stable =
            first.turn === second.turn &&
            Math.abs(first.offset - second.offset) < 1 &&
            Math.abs(first.height - second.height) < 1 &&
            Math.abs(first.top - second.top) < 1;
          if (stable) anchor = second;
          return stable;
        },
        { timeout: 8_000, intervals: [100, 200, 300, 500] },
      )
      .toBe(true);
    if (!anchor) throw new Error('滚动后读不出顶行锚点');
    const anchorTurn = anchor.turn;
    const anchorOffset = anchor.offset;
    const anchorHeight = anchor.height;

    // 切设置再回来。
    await page.getByRole('button', { name: '设置', exact: true }).click();
    await page.getByRole('button', { name: 'Kind', exact: true }).click();
    await expect(page.locator('[data-kind="composer"]')).toBeVisible({ timeout: 15_000 });
    // 恢复用顶行 key + 偏移（双 rAF、400ms 兜底）。等用户看到的那一行回来：
    // 同一句仍是视口顶上的第一条，偏移只在一行高度内漂移。
    // 不用固定睡眠，也不拿整段 scrollTop 的像素差当门：Virtuoso 对上方未测行的
    // 估算会让 scrollTop 差出好几行，而用户看到的那一行其实没动。
    let restored: ScrollAnchor | null = null;
    await expect
      .poll(
        async () => {
          const current = await readAnchor();
          if (!current || current.turn !== anchorTurn) return false;
          if (Math.abs(current.offset - anchorOffset) >= anchorHeight) return false;
          restored = current;
          return true;
        },
        { timeout: 15_000 },
      )
      .toBe(true);
    if (!restored) throw new Error('恢复后不在原锚点');
    expect(restored.turn, '恢复后仍是同一句在顶上').toBe(anchorTurn);
    expect(
      Math.abs(restored.offset - anchorOffset),
      '同一句的视口偏移漂移小于一行（' + String(anchorHeight) + 'px）',
    ).toBeLessThan(anchorHeight);
  } finally {
    await fixture.close();
  }
});


/// T013.8：发送失败时草稿不清（受理成功才清）。
test('发送失败：输入还在（草稿不清）', async ({ page }) => {
  const fixture = await startKernelFixture();
  try {
    await page.goto(urlOf(fixture));
    await page.route(/\/api(\?|$)/, async (route, request) => {
      if ((request.postData() ?? '').includes('"method":"send"')) {
        await route.fulfill({ status: 500, contentType: 'application/json', body: '{}' });
        return;
      }
      await route.continue();
    });
    const box = input(page);
    await box.fill('发送会失败的文字');
    await page.locator('[data-kind="send"]').click();
    // 失败进 unsent：输入框里的字还在（草稿没被清）。
    await expect(box).toHaveValue('发送会失败的文字', { timeout: 15_000 });
  } finally {
    await fixture.close();
  }
});

/// T013.8：非法草稿当空（只读当前会话的精确键；先证有效草稿存读，再换坏值）。
test('非法草稿当空：同会话有效草稿回读后坏值刷新为空且可输入', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startKernelFixture();
  try {
    const wire = observeRootWire(page);
    await page.goto(urlOf(fixture));
    const first = await wire.waitForReady();
    expect(first.sessionId, 'ready 带正式会话 id').toBeTruthy();
    await waitForKindReady(page);
    const key = 'aios.kind.draft.' + first.sessionId;
    const box = input(page);

    /** 当前精确键里可解析草稿的 text；键不存在或格式不对时返回 null（与产品「读不出当空」一致）。 */
    const storedText = async (): Promise<string | null> =>
      page.evaluate((target) => {
        const raw = localStorage.getItem(target);
        if (raw === null) return null;
        try {
          const draft = JSON.parse(raw) as { text?: unknown };
          return typeof draft?.text === 'string' ? draft.text : null;
        } catch {
          return null;
        }
      }, key);

    // 真实 hydration：精确键已是可解析草稿，且输入框读的就是它，并稳定一小段；
    // 排除首屏本来就空、还没读草稿的瞬间。
    let stableSince = 0;
    const waitForHydrated = async (): Promise<void> => {
      stableSince = 0;
      await expect
        .poll(
          async () => {
            const stored = await storedText();
            const value = await box.inputValue();
            if (stored === null || value !== stored) {
              stableSince = 0;
              return false;
            }
            if (stableSince === 0) stableSince = Date.now();
            return Date.now() - stableSince >= 300;
          },
          { timeout: 15_000, intervals: [50, 100, 100, 200] },
        )
        .toBe(true);
    };

    // 草稿作用域要等 ready 的会话 id；先等精确键装填完再打字，避免首屏读取把字覆盖。
    await waitForHydrated();
    const unique = 'W49.5.3 同会话草稿：坏值前写读';
    await box.fill(unique);
    await expect.poll(storedText, { timeout: 10_000 }).toBe(unique);

    // 刷新拿新连接：新 ready 仍是同一会话，输入框读回同一精确键的独特草稿。
    const beforeValidReload = wire.connection();
    await page.reload();
    const second = await wire.waitForReady(beforeValidReload);
    expect(second.sessionId, '有效草稿刷新后仍是同一会话').toBe(first.sessionId);
    await waitForKindReady(page);
    await waitForHydrated();
    await expect(box).toHaveValue(unique, { timeout: 15_000 });

    // 在已证键写坏值。只改这里的目标键就是错键负对照的一次性变异点。
    const badTarget = key;
    await page.evaluate((target) => localStorage.setItem(target, '{not-json'), badTarget);

    // 刷新拿新连接：同一会话；等真实 hydration 后再断言空且还能输入。
    const beforeBadReload = wire.connection();
    await page.reload();
    const third = await wire.waitForReady(beforeBadReload);
    expect(third.sessionId, '坏值刷新后仍是同一会话').toBe(first.sessionId);
    await waitForKindReady(page);
    await waitForHydrated();
    await expect(box).toHaveValue('', { timeout: 15_000 });
    await box.fill('坏草稿刷新后还能输入');
    await expect(box).toHaveValue('坏草稿刷新后还能输入');
  } finally {
    await fixture.close();
  }
});

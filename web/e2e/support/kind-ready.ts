//! 页面 ready 后再发消息：ready 帧把 context 写进 Kind store，右栏窗口从 0 变成内核预算。
//! 这之前发的消息可能错过 live 帧，等测试点停止按钮时这一轮已经结束。

import { expect, type Page } from '@playwright/test';

export async function waitForKindReady(page: Page): Promise<void> {
  await expect(page.locator('[data-block="carrying"] [data-context-window]')).toHaveAttribute(
    'data-context-window',
    /^[1-9][0-9]*$/,
    { timeout: 30_000 },
  );
}

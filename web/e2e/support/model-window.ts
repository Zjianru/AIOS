//! T135.13b：D218/D219 之后，每轮请求的窗口按模型设置解析；serve 的
//! --context-window 只影响启动/重开时的初始 root context（ready/status），不再进入
//! 每轮预算。e2e 要压小窗口时写模型设置（connection-update），页面读到的仍是内核
//! 预算（目录里仍是 1M）。

import type { APIRequestContext } from '@playwright/test';
import { apiPost, type KernelFixture } from '../service-fixture';

export async function setModelContextWindow(
  request: APIRequestContext,
  fixture: KernelFixture,
  contextWindow: number,
): Promise<void> {
  const response = await apiPost(request, fixture, {
    method: 'connection-update',
    id: 'deepseek',
    endpoint: fixture.fakeEndpoint,
    model: 'deepseek-flash',
    models: [{ id: 'deepseek-flash', contextWindow }],
  });
  if (!response.ok()) {
    throw new Error(
      'connection-update 写模型窗口失败：' + response.status() + ' ' + (await response.text()),
    );
  }
}

//! 目标任务的正式流：在页面里开一条 `/ws?task=<id>&lastSeq=0`，按事件的
//! 身份（如 `agent/inbox/spliced` 里 inserted 的 rpcId）等投递。`lastSeq=0` 让这次
//! 等待不依赖页面自己那条 WS 的游标；不扫会话目录、不另读日志。

import type { Page } from '@playwright/test';

export interface TaskWireEvent {
  type: string;
  seq: number;
  data: Record<string, any>;
}

interface WireFrame {
  type?: string;
  event?: TaskWireEvent;
}

export interface TaskWire {
  /** 已经到达的事件（只增；给同一测试里的后续断言用）。 */
  readonly events: TaskWireEvent[];
  /** 等目标任务的流里出现一条匹配事件；label 只用于失败时的说明。 */
  waitFor(
    match: (event: TaskWireEvent) => boolean,
    label: string,
    timeoutMs?: number,
  ): Promise<TaskWireEvent>;
  /** 这条测试专用连接也要放掉会话宿主；否则页面自己的重连/恢复拿不到写者。 */
  close(): Promise<void>;
}

/** 在已打开的任务页上开一条独立任务 WS；调用放在用户说话之前即可。 */
export async function watchTaskWire(page: Page, taskId: string): Promise<TaskWire> {
  const events: TaskWireEvent[] = [];
  const waiters: {
    match: (event: TaskWireEvent) => boolean;
    resolve: (event: TaskWireEvent) => void;
    reject: (error: Error) => void;
    timer: ReturnType<typeof setTimeout>;
  }[] = [];
  await page.exposeFunction('__aiosTaskWireFrame', (payload: string) => {
    let frame: WireFrame;
    try {
      frame = JSON.parse(payload) as WireFrame;
    } catch {
      return;
    }
    if (frame.type !== 'event' || !frame.event) return;
    events.push(frame.event);
    for (let index = waiters.length - 1; index >= 0; index -= 1) {
      if (!waiters[index].match(frame.event)) continue;
      clearTimeout(waiters[index].timer);
      const waiter = waiters.splice(index, 1)[0];
      waiter.resolve(frame.event);
    }
  });
  await page.evaluate(({ taskId }) => {
    const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
    const socket = new WebSocket(
      scheme +
        '://' +
        location.host +
        '/ws?task=' +
        encodeURIComponent(taskId) +
        '&lastSeq=0',
    );
    socket.addEventListener('message', (event) => {
      const push = (
        window as unknown as {
          __aiosTaskWireFrame?: (payload: string) => void;
        }
      ).__aiosTaskWireFrame;
      if (!push) return;
      try {
        push(String(event.data));
      } catch {
        // 记帧失败不打断页面。
      }
    });
    (window as unknown as { __aiosTaskWireSocket?: WebSocket }).__aiosTaskWireSocket = socket;
  }, { taskId });
  return {
    events,
    async close() {
      await page.evaluate(() => {
        const owner = window as unknown as { __aiosTaskWireSocket?: WebSocket };
        owner.__aiosTaskWireSocket?.close();
        delete owner.__aiosTaskWireSocket;
      });
    },
    waitFor(match, label, timeoutMs = 120_000) {
      const found = events.find(match);
      if (found) return Promise.resolve(found);
      return new Promise<TaskWireEvent>((resolve, reject) => {
        const timer = setTimeout(() => {
          reject(new Error('等不到目标任务 WS：' + label));
        }, timeoutMs);
        waiters.push({ match, resolve, reject, timer });
      });
    },
  };
}

/** 一条 inbox splice 里 inserted 消息的 rpcId。 */
export function splicedRpcIds(event: TaskWireEvent): string[] {
  if (event.type !== 'agent/inbox/spliced') return [];
  const inserted = event.data?.inserted;
  if (!Array.isArray(inserted)) return [];
  return inserted
    .map((message) => String(message?.source?.rpcId ?? ''))
    .filter((id) => id.length > 0);
}

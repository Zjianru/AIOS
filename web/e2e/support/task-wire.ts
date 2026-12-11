//! 目标任务的正式流：在页面里开一条 `/ws?task=<id>&lastSeq=0`，按事件的
//! 身份（如 `agent/inbox/spliced` 里 inserted 的 rpcId）等投递。`lastSeq=0` 让这次
//! 等待不依赖页面自己那条 WS 的游标；不扫会话目录、不另读日志。

import type { Page } from '@playwright/test';

export interface TaskWireEvent {
  type: string;
  seq: number;
  data: Record<string, any>;
  /** 服务端对失败轮的原因分类（普通事件为空）。 */
  cause?: string;
}

interface WireFrame {
  type?: string;
  event?: TaskWireEvent;
  protocolVersion?: number;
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

let wireSequence = 0;

/** 在已打开的任务页上开一条独立任务 WS；调用放在用户说话之前即可。 */
export async function watchTaskWire(page: Page, taskId: string): Promise<TaskWire> {
  const binding = '__aiosTaskWireFrame' + String(++wireSequence);
  const socketKey = '__aiosTaskWireSocket' + String(wireSequence);
  const events: TaskWireEvent[] = [];
  const waiters: {
    match: (event: TaskWireEvent) => boolean;
    resolve: (event: TaskWireEvent) => void;
    reject: (error: Error) => void;
    timer: ReturnType<typeof setTimeout>;
  }[] = [];
  await page.exposeFunction(binding, (payload: string) => {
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
  await page.evaluate(({ taskId, binding, socketKey }) => {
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
        window as unknown as Record<string, ((payload: string) => void) | undefined>
      )[binding];
      if (!push) return;
      try {
        push(String(event.data));
      } catch {
        // 记帧失败不打断页面。
      }
    });
    (window as unknown as Record<string, WebSocket | undefined>)[socketKey] = socket;
  }, { taskId, binding, socketKey });
  return {
    events,
    async close() {
      await page.evaluate((key) => {
        const owner = window as unknown as Record<string, WebSocket | undefined>;
        owner[key]?.close();
        delete owner[key];
      }, socketKey);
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

export interface ObservedTaskWire {
  /** 页面自己这条任务 WS 收到的事件（只增；刷新/重连后的新连接也记在同一份里）。 */
  readonly events: TaskWireEvent[];
  /** 页面自己这条任务 WS 断开的次数。 */
  readonly closes: number;
  /** 页面自己这条任务 WS 收到 ready 的次数。 */
  readonly readies: number;
  /** 最近一次 ready 的协议版本。 */
  readonly lastReadyProtocol?: number;
  waitFor(
    match: (event: TaskWireEvent) => boolean,
    label: string,
    timeoutMs?: number,
  ): Promise<TaskWireEvent>;
  waitForClose(after: number, label: string, timeoutMs?: number): Promise<void>;
  waitForReady(after: number, label: string, timeoutMs?: number): Promise<number>;
}

/**
 * 旁听页面自己连的任务 WS：在打开任务页之前调用，不另开连接、不另发请求。
 * 等待由帧和 close 事件触发，不按固定间隔查状态；刷新/重连后的新连接也记在同一份里。
 */
export function observeTaskWire(page: Page, taskId: string): ObservedTaskWire {
  const events: TaskWireEvent[] = [];
  let closes = 0;
  let readies = 0;
  let lastReadyProtocol: number | undefined;
  const eventWaiters: {
    match: (event: TaskWireEvent) => boolean;
    resolve: (event: TaskWireEvent) => void;
    timer: ReturnType<typeof setTimeout>;
  }[] = [];
  const closeWaiters: {
    after: number;
    resolve: () => void;
    timer: ReturnType<typeof setTimeout>;
  }[] = [];
  const readyWaiters: {
    after: number;
    resolve: (protocol: number) => void;
    timer: ReturnType<typeof setTimeout>;
  }[] = [];

  page.on('websocket', (socket) => {
    const url = new URL(socket.url());
    if (url.pathname !== '/ws' || url.searchParams.get('task') !== taskId) return;
    socket.on('close', () => {
      closes += 1;
      for (let index = closeWaiters.length - 1; index >= 0; index -= 1) {
        if (closes <= closeWaiters[index].after) continue;
        clearTimeout(closeWaiters[index].timer);
        const waiter = closeWaiters.splice(index, 1)[0];
        waiter.resolve();
      }
    });
    socket.on('framereceived', ({ payload }) => {
      let frame: WireFrame;
      try {
        frame = JSON.parse(String(payload)) as WireFrame;
      } catch {
        return;
      }
      if (frame.type === 'ready') {
        // ready 帧必须带有效协议版本；缺失、0 或别的连接不参与这次重连断言。
        const protocol = frame.protocolVersion;
        if (typeof protocol !== 'number' || protocol <= 0) return;
        readies += 1;
        lastReadyProtocol = protocol;
        for (let index = readyWaiters.length - 1; index >= 0; index -= 1) {
          if (readies <= readyWaiters[index].after) continue;
          clearTimeout(readyWaiters[index].timer);
          const waiter = readyWaiters.splice(index, 1)[0];
          waiter.resolve(protocol);
        }
        return;
      }
      if (frame.type !== 'event' || !frame.event) return;
      events.push(frame.event);
      for (let index = eventWaiters.length - 1; index >= 0; index -= 1) {
        if (!eventWaiters[index].match(frame.event)) continue;
        clearTimeout(eventWaiters[index].timer);
        const waiter = eventWaiters.splice(index, 1)[0];
        waiter.resolve(frame.event);
      }
    });
  });

  return {
    get events() {
      return events;
    },
    get closes() {
      return closes;
    },
    get readies() {
      return readies;
    },
    get lastReadyProtocol() {
      return lastReadyProtocol;
    },
    waitFor(match, label, timeoutMs = 120_000) {
      const found = events.find(match);
      if (found) return Promise.resolve(found);
      return new Promise<TaskWireEvent>((resolve, reject) => {
        const timer = setTimeout(() => {
          const index = eventWaiters.findIndex((waiter) => waiter.timer === timer);
          if (index >= 0) eventWaiters.splice(index, 1);
          reject(new Error('等不到目标任务 WS：' + label));
        }, timeoutMs);
        eventWaiters.push({ match, resolve, timer });
      });
    },
    waitForClose(after, label, timeoutMs = 120_000) {
      if (closes > after) return Promise.resolve();
      return new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => {
          const index = closeWaiters.findIndex((waiter) => waiter.timer === timer);
          if (index >= 0) closeWaiters.splice(index, 1);
          reject(new Error('等不到任务 WS 断开：' + label));
        }, timeoutMs);
        closeWaiters.push({ after, resolve, timer });
      });
    },
    waitForReady(after, label, timeoutMs = 120_000) {
      if (readies > after) return Promise.resolve(lastReadyProtocol as number);
      return new Promise<number>((resolve, reject) => {
        const timer = setTimeout(() => {
          const index = readyWaiters.findIndex((waiter) => waiter.timer === timer);
          if (index >= 0) readyWaiters.splice(index, 1);
          reject(new Error('等不到任务 WS 重连 ready：' + label));
        }, timeoutMs);
        readyWaiters.push({ after, resolve, timer });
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

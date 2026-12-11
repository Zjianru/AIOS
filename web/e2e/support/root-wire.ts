import type { Page } from '@playwright/test';
import type { Frame as WireFrame } from '../../src/data/generated/Frame';

export interface RootEvent {
  seq: number;
  type: string;
  data?: Record<string, unknown>;
}

type Frame = { type: 'ready'; sessionId?: string | null } | { type: 'event'; event: RootEvent };
interface SeenFrame {
  connection: number;
  sessionId: string;
  frame: Frame;
}

/** Observe the conversation's own root socket before opening the page; never send a frame. */
export function observeRootWire(page: Page) {
  const frames: SeenFrame[] = [];
  const listeners = new Set<(frame: SeenFrame, index: number) => void>();
  let connection = 0;
  page.on('websocket', (socket) => {
    const url = new URL(socket.url());
    const after = url.searchParams.get('lastSeq');
    if (url.pathname !== '/ws' || after === null || after === String(Number.MAX_SAFE_INTEGER) ||
        url.searchParams.has('task') || url.searchParams.has('monitor')) return;
    const id = ++connection;
    let sessionId: string | null | undefined;
    socket.on('framereceived', ({ payload }) => {
      let frame: Frame;
      try { frame = JSON.parse(String(payload)) as Frame; } catch { return; }
      if (frame.type === 'ready') sessionId = frame.sessionId;
      if (!sessionId || (frame.type !== 'ready' && frame.type !== 'event')) return;
      const seen = { connection: id, sessionId, frame };
      const index = frames.push(seen) - 1;
      for (const listener of listeners) listener(seen, index);
    });
  });

  function waitFor(match: (seen: SeenFrame) => boolean, after: number, label: string, timeout: number) {
    const found = frames.find((seen, index) => index >= after && match(seen));
    if (found) return Promise.resolve(found);
    return new Promise<SeenFrame>((resolve, reject) => {
      const timer = setTimeout(() => {
        listeners.delete(onFrame);
        reject(new Error('等待 Kind 页面事件超时：' + label));
      }, timeout);
      function onFrame(seen: SeenFrame, index: number) {
        if (index < after || !match(seen)) return;
        clearTimeout(timer);
        listeners.delete(onFrame);
        resolve(seen);
      }
      listeners.add(onFrame);
    });
  }

  return {
    cursor: () => frames.length,
    connection: () => connection,
    async waitForReady(afterConnection = 0, timeout = 15_000) {
      return waitFor((seen) => seen.connection > afterConnection && seen.frame.type === 'ready', 0, 'ready', timeout);
    },
    async waitForEvent(sessionId: string, after: number, match: (event: RootEvent) => boolean, label: string, timeout = 15_000) {
      const seen = await waitFor((item) => item.sessionId === sessionId && item.frame.type === 'event' && match(item.frame.event), after, label, timeout);
      if (seen.frame.type !== 'event') throw new Error('期望 Kind 日志事件');
      return seen.frame.event;
    },
  };
}

const DISPATCHED_TASK = /已派出任务 ([0-9a-f]+)。/;

/** 从 Kind 根流的正式 tool/result 回执里等任务 id，不读会话文件、不按间隔重试。 */
export async function waitForDispatchedTaskId(
  wire: ReturnType<typeof observeRootWire>,
  sessionId: string,
  after: number,
  label = 'task_accept 派出回执',
  timeout = 60_000,
): Promise<string> {
  const receipt = await wire.waitForEvent(
    sessionId,
    after,
    (event) => event.type === 'tool/result' && DISPATCHED_TASK.test(JSON.stringify(event.data ?? {})),
    label,
    timeout,
  );
  const match = DISPATCHED_TASK.exec(JSON.stringify(receipt.data ?? {}));
  if (!match) throw new Error(label + '没带任务 id');
  return match[1];
}

interface WorkRootSeenFrame {
  connection: number;
  frame: WireFrame;
  at: number;
}

/**
 * 旁听页面自己连的共享 Work 根 WS（`/ws?lastSeq=MAX_SAFE_INTEGER`，不带 task/monitor）。
 *
 * 与 Kind 自己的根连接分开：不借 Kind 聊天 WS 代签 Work 重连；不另开连接、不发帧。
 * 刷新/断线重连后的新连接也记在同一份里。
 */
export function observeWorkRootWire(page: Page) {
  const frames: WorkRootSeenFrame[] = [];
  const urls: string[] = [];
  let connections = 0;
  let closes = 0;
  let readies = 0;
  let lastReadyProtocol: number | undefined;
  const frameListeners = new Set<(seen: WorkRootSeenFrame, index: number) => void>();
  const closeListeners = new Set<(closes: number) => void>();
  const readyListeners = new Set<(protocol: number, readies: number) => void>();

  page.on('websocket', (socket) => {
    const url = new URL(socket.url());
    if (
      url.pathname !== '/ws' ||
      url.searchParams.get('lastSeq') !== String(Number.MAX_SAFE_INTEGER) ||
      url.searchParams.has('task') ||
      url.searchParams.has('monitor')
    ) {
      return;
    }
    const id = ++connections;
    urls.push(socket.url());
    socket.on('close', () => {
      closes += 1;
      for (const listener of closeListeners) listener(closes);
    });
    socket.on('framereceived', ({ payload }) => {
      let frame: WireFrame;
      try {
        frame = JSON.parse(String(payload)) as WireFrame;
      } catch {
        return;
      }
      if (frame.type === 'ready') {
        const protocol = frame.protocolVersion;
        if (typeof protocol !== 'number' || protocol <= 0) return;
        readies += 1;
        lastReadyProtocol = protocol;
        for (const listener of readyListeners) listener(protocol, readies);
      }
      const seen = { connection: id, frame, at: Date.now() };
      const index = frames.push(seen) - 1;
      for (const listener of frameListeners) listener(seen, index);
    });
  });

  function waitForFrame(
    after: number,
    match: (seen: WorkRootSeenFrame) => boolean,
    label: string,
    timeout = 15_000,
  ): Promise<WorkRootSeenFrame> {
    const found = frames.find((seen, index) => index >= after && match(seen));
    if (found) return Promise.resolve(found);
    return new Promise<WorkRootSeenFrame>((resolve, reject) => {
      const timer = setTimeout(() => {
        frameListeners.delete(onFrame);
        reject(new Error('等不到 Work 根帧：' + label));
      }, timeout);
      function onFrame(seen: WorkRootSeenFrame, index: number) {
        if (index < after || !match(seen)) return;
        clearTimeout(timer);
        frameListeners.delete(onFrame);
        resolve(seen);
      }
      frameListeners.add(onFrame);
    });
  }

  return {
    get frames() {
      return frames;
    },
    get urls() {
      return urls;
    },
    get connections() {
      return connections;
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
    cursor: () => frames.length,
    waitForReady(after: number, label: string, timeout = 15_000): Promise<number> {
      if (readies > after) return Promise.resolve(lastReadyProtocol as number);
      return new Promise<number>((resolve, reject) => {
        const timer = setTimeout(() => {
          readyListeners.delete(onReady);
          reject(new Error('等不到 Work 根 ready：' + label));
        }, timeout);
        function onReady(protocol: number, count: number) {
          if (count <= after) return;
          clearTimeout(timer);
          readyListeners.delete(onReady);
          resolve(protocol);
        }
        readyListeners.add(onReady);
      });
    },
    waitForClose(after: number, label: string, timeout = 15_000): Promise<void> {
      if (closes > after) return Promise.resolve();
      return new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => {
          closeListeners.delete(onClose);
          reject(new Error('等不到 Work 根断开：' + label));
        }, timeout);
        function onClose(count: number) {
          if (count <= after) return;
          clearTimeout(timer);
          closeListeners.delete(onClose);
          resolve();
        }
        closeListeners.add(onClose);
      });
    },
    waitForTaskChanged(taskId: string, after: number, label: string, timeout = 15_000) {
      return waitForFrame(
        after,
        (seen) => seen.frame.type === 'task-changed' && seen.frame.taskId === taskId,
        label,
        timeout,
      );
    },
  };
}

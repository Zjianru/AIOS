import type { Page } from '@playwright/test';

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

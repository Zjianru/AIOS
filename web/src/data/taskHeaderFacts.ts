/**
 * 每任务头部事实的共享读者。
 *
 * 页面按 id 取同一份头部（用量等字段从这里选），完整 task-read 的头部也
 * 先 begin 再 commit 进来。根 WS 的 task-changed（同 id）和 ready 会让在途旧读作废后重取；
 * 换范围/卸载只释放订阅，不把别的任务的回包写进来。读失败保留上一份事实，
 * 不把金额写成 0，也不设定时重试。
 */
import { useEffect } from 'react';
import { create } from 'zustand';

import type { TaskReadHeader } from './generated/TaskReadHeader';
import type { TaskUsageView } from './generated/TaskUsageView';
import { subscribeRootFrames } from './liveRoot';
import { taskReadHeader } from './service';
import {
  createTaskHeaderCache,
  type TaskHeaderEntry,
  type TaskHeaderReadTicket,
} from './taskHeaderCache';

interface TaskHeaderFacts {
  entries: Record<string, TaskHeaderEntry>;
}

export const useTaskHeaderStore = create<TaskHeaderFacts>(() => ({ entries: {} }));

const cache = createTaskHeaderCache({
  read: (taskId) => taskReadHeader(taskId).then((response) => response.task),
  get: (taskId) => useTaskHeaderStore.getState().entries[taskId],
  set: (taskId, entry) =>
    useTaskHeaderStore.setState((state) => ({
      entries: { ...state.entries, [taskId]: entry },
    })),
});

/** 发完整 task-read 前先记一次读开始；回包拿同一张票据交，旧包会被拒。 */
export function beginTaskHeaderRead(taskId: string): TaskHeaderReadTicket {
  return cache.begin(taskId);
}

/** 交完整 task-read（或投影）的头部；返回是否仍是当前最新的事实。 */
export function commitTaskHeader(
  ticket: TaskHeaderReadTicket,
  header: TaskReadHeader,
): boolean {
  return cache.commit(ticket, header);
}

/** 当前共享事实；完整读的旧包被拒时，页面选字段用它，不用旧包。 */
export function currentTaskHeader(taskId: string): TaskReadHeader | null {
  return cache.get(taskId)?.header ?? null;
}

export function refreshTaskHeader(taskId: string): Promise<TaskReadHeader | null> {
  return cache.refresh(taskId);
}

export function invalidateTaskHeader(taskId: string): void {
  cache.invalidate(taskId);
}

/** 订阅计数：只有还挂着的任务才跟着根 WS 重读。 */
const retained = new Map<string, number>();
let stopWatching: (() => void) | null = null;

function watch(): void {
  if (stopWatching) return;
  stopWatching = subscribeRootFrames((frame) => {
    if (frame.type === 'ready') {
      // 重连时服务不重放断线期间的 task-changed：每个还在看的任务都作废后重取。
      for (const taskId of retained.keys()) {
        cache.invalidate(taskId);
        void cache.refresh(taskId);
      }
      return;
    }
    if (frame.type !== 'task-changed' || !retained.has(frame.taskId)) return;
    cache.invalidate(frame.taskId);
    void cache.refresh(frame.taskId);
  });
}

function retain(taskId: string): () => void {
  retained.set(taskId, (retained.get(taskId) ?? 0) + 1);
  watch();
  // 挂上就取一份：卸载期间可能错过了通知，不能拿旧回包当现状；同代会合并。
  void cache.refresh(taskId);
  let released = false;
  return () => {
    if (released) return;
    released = true;
    const count = (retained.get(taskId) ?? 1) - 1;
    if (count > 0) {
      retained.set(taskId, count);
      return;
    }
    retained.delete(taskId);
    // 卸载后回来的旧读不再算数；下次挂上会重新取。
    cache.invalidate(taskId);
    if (retained.size === 0) {
      stopWatching?.();
      stopWatching = null;
    }
  };
}

function useRetained(taskId: string | null): void {
  useEffect(() => {
    if (!taskId) return;
    return retain(taskId);
  }, [taskId]);
}

/** 只看头部字段：挂上就订阅；没有事实才主动取一份。 */
export function useTaskHeader(taskId: string | null): TaskReadHeader | null {
  useRetained(taskId);
  return useTaskHeaderStore((state) =>
    taskId ? (state.entries[taskId]?.header ?? null) : null,
  );
}

/** 和 useTaskHeader 同一份事实，但带读失败/在途状态（只有错误态要用）。 */
export function useTaskHeaderEntry(taskId: string | null): TaskHeaderEntry | undefined {
  useRetained(taskId);
  return useTaskHeaderStore((state) => (taskId ? state.entries[taskId] : undefined));
}

/**
 * 只选用量；页面展示共享事实就要跟着它的失效走，否则同 id 的 task-changed
 * 或 ready 之后金额不动。读失败或没有用量时返回 undefined，由页面画缺省，不变成 0。
 */
export function useTaskHeaderUsage(taskId: string | null): TaskUsageView | undefined {
  useRetained(taskId);
  return useTaskHeaderStore((state) =>
    taskId ? (state.entries[taskId]?.header?.usage ?? undefined) : undefined,
  );
}

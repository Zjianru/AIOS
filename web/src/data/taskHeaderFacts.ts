/**
 * 每任务头部事实的共享读者。
 *
 * 页面按 id 取同一份头部（用量等字段从这里选），完整 task-read 的头部也
 * 先 begin 再 commit 进来。同 id 的 task-changed 只在这里失效并取头部投影，
 * 页面不再为同一变化另发完整读；断线重连的 ready 才让在途旧读作废后重取。
 * 换范围/卸载只释放订阅，不把别的任务的回包写进来。读失败保留上一份事实，
 * 不把金额写成 0，也不设定时重试。
 */
import { useEffect } from 'react';
import { create } from 'zustand';

import type { TaskReadHeader } from './generated/TaskReadHeader';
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

/**
 * 头部投影回包里的正式日志末端。正文读回包晚到、投影先到时，页面用它
 * 判断旧回包有没有覆盖已经收到的变化；不拿金额的增减当这个判据。
 */
const lastSeqByTask = new Map<string, number>();
/** 只有真正交上来的那份投影 task 才带着 lastSeq；旧/被拒的回包不更新。 */
const seqOfHeader = new WeakMap<TaskReadHeader, number>();

const cache = createTaskHeaderCache({
  read: (taskId) =>
    taskReadHeader(taskId).then((response) => {
      seqOfHeader.set(response.task, response.lastSeq);
      return response.task;
    }),
  get: (taskId) => useTaskHeaderStore.getState().entries[taskId],
  set: (taskId, entry) => {
    if (entry.header) {
      const seq = seqOfHeader.get(entry.header);
      if (seq !== undefined) lastSeqByTask.set(taskId, seq);
    }
    useTaskHeaderStore.setState((state) => ({
      entries: { ...state.entries, [taskId]: entry },
    }));
  },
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

/** 最近一次已交上来的头部投影所带的正式日志末端；还没读过为 null。 */
export function currentTaskHeaderSeq(taskId: string): number | null {
  return lastSeqByTask.get(taskId) ?? null;
}

/** 订阅计数：只有还挂着的任务才跟着根 WS 重读。 */
const retained = new Map<string, number>();
let stopWatching: (() => void) | null = null;

function watch(): void {
  if (stopWatching) return;
  stopWatching = subscribeRootFrames((frame, meta) => {
    if (frame.type === 'ready') {
      // 首次连上不是「断线期间错过了变化」：挂载时的读自己负责这一份头部，
      // 这里再补一次会让对话页首屏多一个窄读。只有读失败过、还没有头部的那条顺手重试。
      if (meta.connection <= 1) {
        for (const taskId of retained.keys()) {
          const entry = cache.get(taskId);
          if (entry && !entry.loading && entry.header === null) void cache.refresh(taskId);
        }
        return;
      }
      // 重连时服务不重放断线期间的 task-changed：每个还在看的任务都作废后重取。
      for (const taskId of retained.keys()) {
        cache.invalidate(taskId);
        void cache.refresh(taskId);
      }
      return;
    }
    if (frame.type !== 'task-changed' || !retained.has(frame.taskId)) return;
    // 同 id 的变化统一在这里失效后取头部投影；页面不再各自发完整读。
    cache.invalidate(frame.taskId);
    void cache.refresh(frame.taskId);
  });
}

function retain(taskId: string, initialRead: boolean): () => void {
  retained.set(taskId, (retained.get(taskId) ?? 0) + 1);
  watch();
  // 挂上就取一份：卸载期间可能错过了通知，不能拿旧回包当现状；同代会合并。
  // 页面自己马上会发完整 task-read 并用它交头部时传 false：一次挂载只取一次。
  if (initialRead) void cache.refresh(taskId);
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
    // 卸载后回来的旧读不再算数；下次挂上会重新取，也不拿上一轮的末端当缺口。
    cache.invalidate(taskId);
    lastSeqByTask.delete(taskId);
    if (retained.size === 0) {
      stopWatching?.();
      stopWatching = null;
    }
  };
}

export interface TaskHeaderReadOptions {
  /**
   * 挂上时是否先取一份窄读（默认 true）。页面随后会发完整 task-read 并用它交头部时传 false：
   * 一次挂载只为同一份事实取一次，不让窄读和完整读各来一路。
   */
  initialRead?: boolean;
}

function useRetained(taskId: string | null, initialRead: boolean): void {
  useEffect(() => {
    if (!taskId) return;
    return retain(taskId, initialRead);
  }, [taskId, initialRead]);
}

/** 整份头部：挂上就订阅；同 id 的 task-changed/重连 ready 由共享读者失效补读。 */
export function useTaskHeader(
  taskId: string | null,
  options?: TaskHeaderReadOptions,
): TaskReadHeader | null {
  useRetained(taskId, options?.initialRead ?? true);
  return useTaskHeaderStore((state) =>
    taskId ? (state.entries[taskId]?.header ?? null) : null,
  );
}

/** 和 useTaskHeader 同一份事实，但带读失败/在途状态（只有错误态要用）。 */
export function useTaskHeaderEntry(
  taskId: string | null,
  options?: TaskHeaderReadOptions,
): TaskHeaderEntry | undefined {
  useRetained(taskId, options?.initialRead ?? true);
  return useTaskHeaderStore((state) => (taskId ? state.entries[taskId] : undefined));
}

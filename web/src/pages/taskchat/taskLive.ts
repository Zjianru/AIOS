/**
 * 任务对话的 live 合并与收尾派生（纯函数，页面和 node 用例共用）。
 *
 * 日志事件按 seq 单调；重连、补齐和 live 可能把同一段事件送两次，页面只认一次。
 * 终态报告后执行者会立刻收掉会话，日志可能没有 turn/end：头部带来的 reportedAt
 * 只能收尾它之前开始的那一轮，不能把 waiting 报告之后 task_status 起的新一轮标成完成。
 */

import type { ServiceEvent } from '@/data/service';
import type { TaskReadHeader } from '@/data/generated/TaskReadHeader';
import type { TurnViewData } from '@/pages/kind/turnViews';

/** 页面已显示的事件按 seq 有序；重复或倒退的事件丢掉（补齐 + live 的边界）。 */
export function mergeLiveEvent(events: ServiceEvent[], event: ServiceEvent): ServiceEvent[] {
  const last = events.length > 0 ? events[events.length - 1].seq : null;
  if (last !== null && event.seq <= last) return events;
  return [...events, event];
}

type ReportFacts = Pick<TaskReadHeader, 'attempts' | 'running' | 'reportedAt' | 'report'>;
interface ReportedTurn {
  turn: number;
  durationMs: number;
}

/** 日志里的同轮终帧，或已结束 Attempt 的正式报告，共用一个收尾判定。 */
export function taskTurnState(events: readonly ServiceEvent[], task: ReportFacts | null): {
  runningTurn: number | null;
  reported: ReportedTurn | null;
} {
  let running: { turn: number; startedAt: number } | null = null;
  for (const event of events) {
    const turn = event.data?.turn;
    if (typeof turn !== 'number') continue;
    if (event.type === 'turn/start') running = { turn, startedAt: event.time };
    if (event.type === 'turn/end' && running?.turn === turn) running = null;
  }
  if (running === null) return { runningTurn: null, reported: null };
  const reportedAt = task?.reportedAt;
  // 用原始毫秒（不是展示层取整的秒）比较。旧报告、同毫秒无法排序的报告、
  // 仍在跑的 Attempt，都不能清掉刚开始的轮。
  if (task?.running !== false || task.report?.attempt !== task.attempts ||
      reportedAt == null || reportedAt <= running.startedAt) {
    return { runningTurn: running.turn, reported: null };
  }
  return {
    runningTurn: null,
    reported: { turn: running.turn, durationMs: reportedAt - running.startedAt },
  };
}

/** 报告补齐的是它所属的轮，不是列表尾部可能插入的分隔符。 */
export function withReportedCompletion(views: TurnViewData[], reported: ReportedTurn | null): TurnViewData[] {
  if (!reported) return views;
  const id = 'turn-' + String(reported.turn);
  return views.map((view) => view.id === id && view.status === 'inProgress'
    ? { ...view, status: 'completed', durationMs: reported.durationMs }
    : view);
}

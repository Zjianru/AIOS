/**
 * 每任务头部事实的读取状态机：按 id 合并在途读、按同任务代次交回包。
 *
 * 读取函数由页面注入；这里不碰 React、不发请求。头部投影和完整 task-read
 * 的头部都先 begin 再 commit，共用一份起读次序：晚开始的读更新，早开始的
 * 回包即使晚到也不能盖掉已经交上来的新事实。
 */
import type { TaskReadHeader } from './generated/TaskReadHeader';

export interface TaskHeaderEntry {
  header: TaskReadHeader | null;
  error: string | null;
  loading: boolean;
}

export type HeaderReader = (taskId: string) => Promise<TaskReadHeader | null>;

/** 一次读的开始：同任务代次 + 起读次序。回包只能凭它提交。 */
export interface TaskHeaderReadTicket {
  taskId: string;
  epoch: number;
  start: number;
}

export interface TaskHeaderCache {
  get(taskId: string): TaskHeaderEntry | undefined;
  /** 记下读开始；不改变当前事实，失败的回包不交。 */
  begin(taskId: string): TaskHeaderReadTicket;
  /** 交一份读回来的头部；只有仍然最新时接受，返回是否接受。 */
  commit(ticket: TaskHeaderReadTicket, header: TaskReadHeader): boolean;
  /** 让在途旧读作废；下一次 refresh 会重新发起。 */
  invalidate(taskId: string): void;
  refresh(taskId: string): Promise<TaskReadHeader | null>;
}

export function createTaskHeaderCache(options: {
  read: HeaderReader;
  get: (taskId: string) => TaskHeaderEntry | undefined;
  set: (taskId: string, entry: TaskHeaderEntry) => void;
}): TaskHeaderCache {
  const epochs = new Map<string, number>();
  const started = new Map<string, number>();
  const applied = new Map<string, number>();
  const inflight = new Map<
    string,
    { ticket: TaskHeaderReadTicket; promise: Promise<TaskReadHeader | null> }
  >();

  const epochOf = (taskId: string) => epochs.get(taskId) ?? 0;
  const appliedOf = (taskId: string) => applied.get(taskId) ?? 0;

  function invalidate(taskId: string): void {
    epochs.set(taskId, epochOf(taskId) + 1);
  }

  function begin(taskId: string): TaskHeaderReadTicket {
    const start = (started.get(taskId) ?? 0) + 1;
    started.set(taskId, start);
    return { taskId, epoch: epochOf(taskId), start };
  }

  function commit(ticket: TaskHeaderReadTicket, header: TaskReadHeader): boolean {
    const taskId = ticket.taskId;
    // 通知/ready/卸载让读开始前的代次作废；更早开始的读已有新事实交过，也不能回盖。
    if (ticket.epoch !== epochOf(taskId)) return false;
    if (ticket.start <= appliedOf(taskId)) return false;
    applied.set(taskId, ticket.start);
    options.set(taskId, { header, error: null, loading: false });
    return true;
  }

  function refresh(taskId: string): Promise<TaskReadHeader | null> {
    const epoch = epochOf(taskId);
    const pending = inflight.get(taskId);
    if (pending && pending.ticket.epoch === epoch) return pending.promise;

    const ticket = begin(taskId);
    const previous = options.get(taskId);
    options.set(taskId, {
      header: previous?.header ?? null,
      error: null,
      loading: true,
    });

    const promise = options
      .read(taskId)
      .then((header): TaskReadHeader | null | Promise<TaskReadHeader | null> => {
        if (header === null) return options.get(taskId)?.header ?? null;
        if (commit(ticket, header)) return header;
        // 被更晚开始的读或 invalidate 作废：交当前事实，不交旧回包。
        const current = options.get(taskId)?.header ?? null;
        if (current) return current;
        const latest = inflight.get(taskId);
        return latest && latest.promise !== promise ? latest.promise : null;
      })
      .catch((reason: unknown): TaskReadHeader | null => {
        // 只有仍是最近开始的读才显示失败；更晚的读还在途时不抢加载态。
        if (ticket.epoch === epochOf(taskId) && ticket.start === started.get(taskId)) {
          const current = options.get(taskId);
          options.set(taskId, {
            header: current?.header ?? null,
            error: reason instanceof Error ? reason.message : String(reason),
            loading: false,
          });
        }
        return options.get(taskId)?.header ?? null;
      })
      .finally(() => {
        const latest = inflight.get(taskId);
        if (latest && latest.promise === promise) inflight.delete(taskId);
      });

    inflight.set(taskId, { ticket, promise });
    return promise;
  }

  return {
    get: options.get,
    begin,
    commit,
    invalidate,
    refresh,
  };
}

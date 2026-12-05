/**
 * 每任务头部事实的读取状态机：按 id 合并在途读、分代作废旧回包。
 *
 * 读取函数由页面注入；这里不碰 React、不发请求。头部投影和完整 task-read
 * 的头部都走 accept，进同一份事实，旧回包不能盖新事实。
 */
import type { TaskReadHeader } from './generated/TaskReadHeader';

export interface TaskHeaderEntry {
  header: TaskReadHeader | null;
  error: string | null;
  loading: boolean;
}

export type HeaderReader = (taskId: string) => Promise<TaskReadHeader | null>;

export interface TaskHeaderCache {
  get(taskId: string): TaskHeaderEntry | undefined;
  /** 让在途旧读作废；下一次 refresh 会重新发起。 */
  invalidate(taskId: string): void;
  /** 已有新事实（例如完整 task-read 的头部）：直接换掉，并作废在途旧读。 */
  accept(taskId: string, header: TaskReadHeader): void;
  refresh(taskId: string): Promise<TaskReadHeader | null>;
}

export function createTaskHeaderCache(options: {
  read: HeaderReader;
  get: (taskId: string) => TaskHeaderEntry | undefined;
  set: (taskId: string, entry: TaskHeaderEntry) => void;
}): TaskHeaderCache {
  const epochs = new Map<string, number>();
  const seqs = new Map<string, number>();
  const inflight = new Map<
    string,
    { epoch: number; promise: Promise<TaskReadHeader | null> }
  >();

  const epochOf = (taskId: string) => epochs.get(taskId) ?? 0;

  function invalidate(taskId: string): void {
    epochs.set(taskId, epochOf(taskId) + 1);
  }

  function accept(taskId: string, header: TaskReadHeader): void {
    // 新事实先赢：在途读即使晚到，也只能看到不同的代号/序号而作废。
    invalidate(taskId);
    seqs.set(taskId, (seqs.get(taskId) ?? 0) + 1);
    inflight.delete(taskId);
    options.set(taskId, { header, error: null, loading: false });
  }

  function refresh(taskId: string): Promise<TaskReadHeader | null> {
    const epoch = epochOf(taskId);
    const pending = inflight.get(taskId);
    if (pending && pending.epoch === epoch) return pending.promise;

    const seq = (seqs.get(taskId) ?? 0) + 1;
    seqs.set(taskId, seq);
    const previous = options.get(taskId);
    options.set(taskId, {
      header: previous?.header ?? null,
      error: null,
      loading: true,
    });

    const promise = options
      .read(taskId)
      .then((header): TaskReadHeader | null | Promise<TaskReadHeader | null> => {
        if (seqs.get(taskId) !== seq || epochOf(taskId) !== epoch) {
          // 被新读、accept 或 invalidate 作废：等最新那次的结果，不交旧回包。
          const latest = inflight.get(taskId);
          return latest && latest.promise !== promise
            ? latest.promise
            : options.get(taskId)?.header ?? null;
        }
        options.set(taskId, { header, error: null, loading: false });
        return header;
      })
      .catch((reason: unknown): TaskReadHeader | null => {
        if (seqs.get(taskId) === seq && epochOf(taskId) === epoch) {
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

    inflight.set(taskId, { epoch, promise });
    return promise;
  }

  return {
    get: options.get,
    invalidate,
    accept,
    refresh,
  };
}

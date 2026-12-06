/**
 * 模型设置的只读事实（D181）。
 *
 * 设置页、Kind 选择器和角色选择器都从这一份取：读取走 model-settings，收到
 * model.connections / model.catalog / model.disabled / vision / background 的
 * settings/changed 后刷新已挂着的读者；页面自己的表单草稿不放进这里。
 */
import { useEffect } from 'react';
import { create } from 'zustand';
import { getModelSettings } from '@/data/keyring';
import type {
  ConnectionView, ModelSettingsView, ResolvedModelView,
} from '@/data/keyring';
import { matchDisabled } from '@/data/disabled';
import { subscribeRootFrames } from '@/data/liveRoot';

/** 互相独立的写范围：压缩、做梦、整条看图链。 */
export type SettingsWriteScope = 'compaction' | 'dream' | 'vision';

export interface SettingsWriteAttempt {
  /**
   * 写命令返回（或结果未知）之后调用。只有一份在这次调用之后发起、并且
   * 真正应用了的正式 model-settings 才完成它；被作废的读不回来，读失败
   * 回 null。调用方在它返回之前不要放开依赖新底稿的操作。
   */
  finish: () => Promise<ModelSettingsView | null>;
}

interface ModelSettingsFacts {
  view: ModelSettingsView | null;
  error: string | null;
  /**
   * 三个写范围各自是否还有没完成的写：从 `beginWrite` 占住范围起，到一份
   * 写后正式读真正应用（或被读失败结束）为止。分节重挂后显示和放行只认
   * 这一份在途事实，不另存组件本地忙态。
   */
  writing: Record<SettingsWriteScope, boolean>;
  refresh: () => Promise<ModelSettingsView | null>;
  /** 写命令返回了新的读面：直接换成这一份，并让在途的旧读面回包作废。 */
  replace: (view: ModelSettingsView) => void;
  /**
   * 占住一个写范围。同一范围已经有写没完成时返回 null（不排队、不积攒
   * 日后按旧底稿执行的请求）；正式读失败或还没有底稿时也返回 null。
   */
  beginWrite: (scope: SettingsWriteScope) => SettingsWriteAttempt | null;
}

interface ReadRequest {
  seq: number;
  start: number;
  epoch: number;
  settled: boolean;
}

interface Waiter {
  /** 只有 start 不小于它的读才可能完成这个等待。 */
  after: number;
  resolve: (view: ModelSettingsView | null) => void;
}

interface PendingWrite {
  scope: SettingsWriteScope;
  returned: boolean;
  done: Promise<ModelSettingsView | null>;
  resolveDone: (view: ModelSettingsView | null) => void;
}

let requestSeq = 0;
let writeEpoch = 0;
/**
 * 单调事件序号：写命令返回、读发起都从这里取。用序号比谁先谁后，不用
 * 时间，不让同一毫秒的两次事件互相冒充。
 */
let eventSeq = 0;
/** 最多一个在途读：同一失效期内的读者共用它。 */
let inflight: ReadRequest | null = null;
/** 等一份在 after 之后发起、并且真正应用的正式读。 */
let waiters: Waiter[] = [];
const openWrites = new Set<PendingWrite>();

function invalidate(): void {
  writeEpoch += 1;
}

function waitFor(after: number): Promise<ModelSettingsView | null> {
  return new Promise((resolve) => {
    waiters.push({ after, resolve });
  });
}

export const useModelSettingsStore = create<ModelSettingsFacts>()((set, get) => {
  /** 把在途写范围同步成可显示的共享事实；范围清空时同步收回。 */
  function syncWriting(): void {
    const writing: Record<SettingsWriteScope, boolean> = {
      compaction: false,
      dream: false,
      vision: false,
    };
    for (const write of openWrites) writing[write.scope] = true;
    set({ writing });
  }

  function settleWaiters(read: ReadRequest, view: ModelSettingsView | null): void {
    const ready = waiters.filter((waiter) => waiter.after <= read.start);
    if (!ready.length) return;
    waiters = waiters.filter((waiter) => waiter.after > read.start);
    for (const waiter of ready) waiter.resolve(view);
  }

  function beginRead(): ReadRequest {
    const read: ReadRequest = {
      seq: ++requestSeq,
      start: ++eventSeq,
      epoch: writeEpoch,
      settled: false,
    };
    inflight = read;
    getModelSettings()
      .then((view) => {
        // 被新的写/通知/ready 或更新的读作废：这份回包既不进共享事实，
        // 也不完成任何等待。
        if (read.seq !== requestSeq || read.epoch !== writeEpoch) return;
        read.settled = true;
        set({ view, error: null });
        settleWaiters(read, view);
      })
      .catch((reason: unknown) => {
        if (read.seq !== requestSeq || read.epoch !== writeEpoch) return;
        read.settled = true;
        set({ error: reason instanceof Error ? reason.message : String(reason) });
        settleWaiters(read, null);
      })
      .finally(() => {
        if (inflight === read) inflight = null;
      });
    return read;
  }

  /**
   * 没有能自己发起写后读的在途写时，由共享读面补一次；绝不反复查。
   * 有在途写时等它返回后自己发起，通知/ready 各自会发起。
   */
  function ensurePostRead(): void {
    if (inflight && inflight.epoch === writeEpoch && !inflight.settled) return;
    let pending = waiters.length > 0;
    let writing = false;
    for (const write of openWrites) {
      if (write.returned) pending = true;
      else writing = true;
    }
    if (!pending || writing) return;
    beginRead();
  }

  return {
    view: null,
    error: null,
    writing: { compaction: false, dream: false, vision: false },
    refresh: () => {
      // 同一失效期内在途的读：等它（或它之后的有效读）真正应用，不拿旧
      // 视图充数。已经结束的读不再复用，调用方要的是一次新的正式读。
      if (inflight && inflight.epoch === writeEpoch && !inflight.settled) {
        return waitFor(inflight.start);
      }
      return waitFor(beginRead().start);
    },
    replace: (view) => {
      // 另一个写命令落地的整份读面：可以显示，但它不是这批写自己的正式
      // 后读，不能完成等待中的写；错误状态也只能由真正应用的读清掉。
      invalidate();
      set({ view });
      ensurePostRead();
    },
    beginWrite: (scope) => {
      const current = get();
      if (current.view === null || current.error !== null) return null;
      for (const write of openWrites) {
        if (write.scope === scope) return null;
      }
      invalidate();
      let resolveDone!: (view: ModelSettingsView | null) => void;
      const done = new Promise<ModelSettingsView | null>((resolve) => {
        resolveDone = resolve;
      });
      const pending: PendingWrite = { scope, returned: false, done, resolveDone };
      openWrites.add(pending);
      syncWriting();
      return {
        finish: () => {
          if (pending.returned) return pending.done;
          pending.returned = true;
          invalidate();
          const recorded = ++eventSeq;
          waiters.push({
            after: recorded,
            resolve: (view) => {
              openWrites.delete(pending);
              syncWriting();
              pending.resolveDone(view);
            },
          });
          // 写命令已经返回，先前在途的读都覆盖不了它；从这一刻之后发起
          // 的正式读才是它的后读。
          beginRead();
          return pending.done;
        },
      };
    },
  };
});

/** 这些设置键会改模型设置读面；其余键不重读。 */
function changesModelSettings(keys: string[]): boolean {
  return keys.some(
    (key) => key === '*' || key.startsWith('model.') || key === 'vision' || key === 'background',
  );
}

let watchers = 0;
let stopWatching: (() => void) | null = null;

function watch(): () => void {
  watchers += 1;
  if (watchers === 1) {
    stopWatching = subscribeRootFrames((frame) => {
      if (frame.type === 'ready') {
        // 每次连接就绪都补取一份：重连时服务不重放断线期间的事件；旧连接上的
        // 读即使还在途也作废，免得它晚到后把恢复后的新事实盖回去。
        invalidate();
        void useModelSettingsStore.getState().refresh();
        return;
      }
      if (frame.type !== 'event' || frame.event.type !== 'settings/changed') return;
      const keys = (frame.event.data as { keys?: string[] } | undefined)?.keys ?? [];
      if (!changesModelSettings(keys)) return;
      // 通知只说明「设置变了」，不带用途、也不和页面看见的值绑定，不能拿来
      // 当保存日志或排序；作废旧读后重取，等一份正式读应用。写后的开放信号
      // 走 finish，不靠这里数通知。
      invalidate();
      void useModelSettingsStore.getState().refresh();
    });
  }
  let released = false;
  return () => {
    if (released) return;
    released = true;
    watchers -= 1;
    if (watchers === 0) {
      stopWatching?.();
      stopWatching = null;
    }
  };
}

/** 挂上设置推送；还没有读面时先取一次。 */
export function useModelSettingsLive(): void {
  useEffect(() => {
    const release = watch();
    if (!useModelSettingsStore.getState().view) {
      void useModelSettingsStore.getState().refresh();
    }
    return release;
  }, []);
}

export interface ModelChoice {
  connection: ConnectionView;
  usable: { ok: true } | { ok: false; why: string };
  rows: {
    model: string;
    name: string;
    efforts: string[];
    contextWindow?: number;
    blocked: boolean;
  }[];
}

/** 一个模型是否被设置里的屏蔽规则挡住；选择器行和按钮上的「已屏蔽」同一个判据。 */
export function modelBlocked(view: ModelSettingsView, connection: string, model: string): boolean {
  return Boolean(matchDisabled(view.disabledModels, connection, model));
}

/** 每个连接可选的模型和选择器要显示的事实；都从同一份读面派生，页面不再另拼。 */
export function modelChoices(view: ModelSettingsView): ModelChoice[] {
  const resolved = new Map<string, ResolvedModelView>();
  for (const entry of view.resolvedModels ?? []) {
    resolved.set(entry.connection + '\u0000' + entry.model, entry);
  }
  return view.connections.map((connection) => {
    const usable: ModelChoice['usable'] = view.keyFile.problem
      ? { ok: false, why: '读不到 Keyring' }
      : connection.key.saved
        ? { ok: true }
        : { ok: false, why: '还没有密钥' };
    // 勾了模型就是勾的那几行，没勾就是厂商列表/内置目录；和设置页同一个口径。
    const base = connection.models.length
      ? connection.models
      : connection.availableModels ?? [];
    const rows = base.map((row) => {
      const fact = resolved.get(connection.id + '\u0000' + row.id);
      return {
        model: row.id,
        name: row.name ?? row.id,
        // 用户改的档在连接行里；跟厂商走时从解析结果补。
        efforts: row.efforts?.length ? row.efforts : fact?.resolution.reasoning.efforts ?? [],
        contextWindow: row.contextWindow,
        blocked: modelBlocked(view, connection.id, row.id),
      };
    });
    return { connection, usable, rows };
  });
}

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
import type { ConnectionView, ModelSettingsView, ResolvedModelView } from '@/data/keyring';
import type { BackgroundModelsView } from '@/data/generated/BackgroundModelsView';
import { matchDisabled } from '@/data/disabled';
import { subscribeRootFrames } from '@/data/liveRoot';

interface ModelSettingsFacts {
  view: ModelSettingsView | null;
  error: string | null;
  refresh: () => Promise<ModelSettingsView | null>;
  /** 写命令返回了新的读面：直接换成这一份，并让在途的旧读面回包作废。 */
  replace: (view: ModelSettingsView) => void;
  /**
   * 后台设置的写回执：只并进这次写的那一项，不整张覆盖设置。
   * 写已经发生，先让在途旧读作废，晚到的回包不能把这一项盖回去。
   */
  applyBackgroundReceipt: (use: 'compaction' | 'dream', receipt: BackgroundModelsView) => void;
}

let requestSeq = 0;
/**
 * 写后失效的代号：读发起时取，回包时比。写（本页写回执或别处的
 * settings/changed）一来就 +1，在途的旧读即使晚到也只能作废。
 */
let writeEpoch = 0;
let inflight: Promise<ModelSettingsView | null> | null = null;
let inflightEpoch = 0;

/** 让在途旧读作废；下一次 refresh 会重新发起，不复用旧 Promise。 */
function invalidate(): void {
  writeEpoch += 1;
}

export const useModelSettingsStore = create<ModelSettingsFacts>()((set, get) => ({
  view: null,
  error: null,
  refresh: () => {
    // 同一次失效期内合并并发读；写后代号变了，必须重新发起，不能复用在途旧读。
    if (inflight && inflightEpoch === writeEpoch) return inflight;
    const seq = ++requestSeq;
    const epoch = writeEpoch;
    set({ error: null });
    const request: Promise<ModelSettingsView | null> = getModelSettings()
      .then((view): ModelSettingsView | null | Promise<ModelSettingsView | null> => {
        if (seq !== requestSeq || epoch !== writeEpoch) {
          // 被写或新读作废：等最新那次读的结果，不把旧回包交给等的人。
          return inflight && inflight !== request ? inflight : get().view;
        }
        set({ view, error: null });
        return view;
      })
      .catch((reason: unknown): ModelSettingsView | null | Promise<ModelSettingsView | null> => {
        if (seq === requestSeq && epoch === writeEpoch) {
          set({ error: reason instanceof Error ? reason.message : String(reason) });
          return null;
        }
        return inflight && inflight !== request ? inflight : get().view;
      })
      .finally(() => {
        if (inflight === request) inflight = null;
      });
    inflight = request;
    inflightEpoch = epoch;
    return request;
  },
  replace: (view) => {
    invalidate();
    requestSeq += 1;
    inflight = null;
    set({ view, error: null });
  },
  applyBackgroundReceipt: (use, receipt) => {
    // 回执带的是整块 backgroundModels，但这次只写了一个用途；另一项可能来自
    // 更早或并行的写，拿整块覆盖会把别人的新值盖掉。只并自己这一项。
    const current = get().view;
    // 写已发生：在途的旧读一律作废，免得它晚到后把刚写下的这一项盖回去。
    invalidate();
    requestSeq += 1;
    inflight = null;
    if (!current) return;
    const backgroundModels: BackgroundModelsView = {
      ...(current.backgroundModels ?? receipt),
      [use]: receipt[use],
    };
    set({ view: { ...current, backgroundModels }, error: null });
  },
}));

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
      // 写已发生：让在途旧读作废，再取一份；不能被 refresh 的在途合并吞掉。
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

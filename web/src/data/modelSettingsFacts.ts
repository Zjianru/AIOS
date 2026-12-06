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

interface ModelSettingsFacts {
  view: ModelSettingsView | null;
  error: string | null;
  refresh: () => Promise<ModelSettingsView | null>;
  /** 写命令返回了新的读面：直接换成这一份，并让在途的旧读面回包作废。 */
  replace: (view: ModelSettingsView) => void;
  /** 发写命令之前调用：写前已在途的读一律作废，它们不是写后的底稿。 */
  beginWrite: () => void;
  /**
   * 写命令已经返回：作废写期间在途的读，等一份写后正式读真正应用完才返回。
   * 写回执本身不知道和别处的写入谁先谁后，不并进共享事实；调用方在这之前
   * 不要放开依赖新底稿的操作。返回 null 表示这份正式读没拿到，共享事实
   * 不能当作新底稿。
   */
  settleWrite: () => Promise<ModelSettingsView | null>;
}

let requestSeq = 0;
/**
 * 写后失效的代号：读发起时取，回包时比。写命令、settings/changed 或
 * ready 一来就 +1，在途的旧读即使晚到也只能作废。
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
    // 这是另一个写命令落地后的整份读面，直接换成它并让在途旧读作废。
    invalidate();
    requestSeq += 1;
    inflight = null;
    set({ view, error: null });
  },
  beginWrite: () => {
    // 请求马上发出：写前已经在途的读一律作废，它们既不能交给等读的人，
    // 也不能成为下一笔的底稿。
    invalidate();
  },
  settleWrite: () => {
    // 写回执只说明「这一笔写完了」，和别处的写入没有共同排序；不并回执，
    // 作废写期间的在途读，再取一份写后正式读，等它真正应用。
    invalidate();
    return get().refresh();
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
      // 通知只说明「设置变了」，不带用途、也不和页面看见的值绑定，不能拿来
      // 当保存日志或排序；作废旧读后重取，等一份正式读应用。写后的开放信号
      // 走 settleWrite，不靠这里数通知。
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

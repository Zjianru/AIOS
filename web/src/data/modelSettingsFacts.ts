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
  ConnectionView, ModelSettingsView, ResolvedModelView, VisionModelRefView,
} from '@/data/keyring';
import type { BackgroundChoiceView } from '@/data/generated/BackgroundChoiceView';
import type { BackgroundModelsView } from '@/data/generated/BackgroundModelsView';
import { matchDisabled } from '@/data/disabled';
import { subscribeRootFrames } from '@/data/liveRoot';

type BackgroundUse = 'compaction' | 'dream';

/** 用户真正保存的那几个字段；现在实际用谁、缓存句这些是跟着算出来的，不参与新旧比较。 */
type BackgroundChoiceKey = Pick<BackgroundChoiceView, 'mode' | 'connection' | 'model' | 'effort'>;

/** 一次后台写的起点：写开始时这一项已经应用过几次保存结果。 */
export interface BackgroundWriteStart {
  use: BackgroundUse;
  /**
   * 写开始时的保存代数。回执晚到时只比代数：中间有后一次保存（哪怕明确改回
   * 写前的同值）已经应用，这一笔就不是最新的，只作废旧读、不写回。
   */
  appliedSaves: number;
}

/** 一次看图链写的起点：写开始时这条链已经应用过几次保存结果。 */
export interface VisionWriteStart {
  appliedSaves: number;
}

interface ModelSettingsFacts {
  view: ModelSettingsView | null;
  error: string | null;
  refresh: () => Promise<ModelSettingsView | null>;
  /** 写命令返回了新的读面：直接换成这一份，并让在途的旧读面回包作废。 */
  replace: (view: ModelSettingsView) => void;
  /** 发后台写之前记下这一项的保存代数；回执晚到时按它判有没有更晚的保存先落地。 */
  beginBackgroundWrite: (use: BackgroundUse) => BackgroundWriteStart;
  /**
   * 后台设置的写回执：只并进这次写的那一项，不整张覆盖设置。
   * 写已经发生，先让在途旧读作废，晚到的回包不能把这一项盖回去；
   * 但同一项在写开始后已经被后一次保存换掉时（哪怕换回写前的同值），旧回执不写回。
   */
  applyBackgroundReceipt: (start: BackgroundWriteStart, receipt: BackgroundModelsView) => void;
  /** 发看图写之前记下这条链的保存代数；回执晚到时按它判有没有更晚的保存先落地。 */
  beginVisionWrite: () => VisionWriteStart;
  /**
   * 看图链的写回执：只把回执里的这条链并进共享事实，不整张覆盖设置。
   * 写已经发生，先让在途旧读作废；写开始后这条链已被更晚的保存换掉时，旧回执不写回。
   */
  applyVisionReceipt: (start: VisionWriteStart, receipt: VisionModelRefView[]) => void;
}

function backgroundChoiceKey(
  choice: BackgroundChoiceView | null | undefined,
): BackgroundChoiceKey | null {
  if (!choice) return null;
  return {
    mode: choice.mode,
    connection: choice.connection ?? null,
    model: choice.model ?? null,
    effort: choice.effort ?? null,
  };
}

function sameBackgroundChoice(
  a: BackgroundChoiceKey | null,
  b: BackgroundChoiceKey | null,
): boolean {
  return a !== null && b !== null
    && a.mode === b.mode
    && a.connection === b.connection
    && a.model === b.model
    && a.effort === b.effort;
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

/**
 * 每个用途已经应用过几次保存结果：共享事实里这一项的值每变一次 +1。
 * 写起点记下当时的代数，回执晚到时代数变了，就说明有更晚的保存已经落地。
 * 只记次序，不存第二份设置值。
 */
const appliedSaves: Record<BackgroundUse, number> = { compaction: 0, dream: 0 };

/**
 * 看图链已经应用过几次保存结果。整条链（次序、成员、每行的档/上限及其来源）
 * 每变一次 +1；只记次序，不存第二份设置值。
 */
let appliedVisionSaves = 0;

function visionChainKey(rows: VisionModelRefView[] | null | undefined): string {
  return (rows ?? [])
    .map((row) => [
      row.connection, row.model, row.effort ?? '', row.maxTokens ?? 0,
      row.effortSource ?? '', row.maxTokensSource ?? '',
    ].join('\u0000'))
    .join('\u0001');
}

/** 共享事实换了一份读面：某一项的值变了才算有一次保存落地。 */
function noteAppliedView(previous: ModelSettingsView | null, next: ModelSettingsView): void {
  if (!previous) return;
  for (const use of ['compaction', 'dream'] as const) {
    const before = backgroundChoiceKey(previous.backgroundModels?.[use]);
    const after = backgroundChoiceKey(next.backgroundModels?.[use]);
    if (before === null && after === null) continue;
    if (!sameBackgroundChoice(before, after)) appliedSaves[use] += 1;
  }
  if (visionChainKey(previous.visionModels) !== visionChainKey(next.visionModels)) {
    appliedVisionSaves += 1;
  }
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
        noteAppliedView(get().view, view);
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
    noteAppliedView(get().view, view);
    invalidate();
    requestSeq += 1;
    inflight = null;
    set({ view, error: null });
  },
  beginBackgroundWrite: (use) => ({ use, appliedSaves: appliedSaves[use] }),
  applyBackgroundReceipt: (start, receipt) => {
    // 回执带的是整块 backgroundModels，但这次只写了一个用途；另一项可能来自
    // 更早或并行的写，拿整块覆盖会把别人的新值盖掉。只并自己这一项。
    const current = get().view;
    // 写已发生：在途的旧读一律作废，免得它晚到后把刚写下的这一项盖回去。
    invalidate();
    requestSeq += 1;
    inflight = null;
    if (!current) return;
    const applied = backgroundChoiceKey(current.backgroundModels?.[start.use]);
    const received = backgroundChoiceKey(receipt[start.use]);
    // 这份回执已经被共享事实应用过（可能来自写后的完整读），保留读面里更新的派生字段。
    if (sameBackgroundChoice(applied, received)) return;
    // 写开始后这个用途已经应用过更晚的保存（包括明确改回写前的同值）：
    // 旧回执只作废旧读，不写回。
    if (appliedSaves[start.use] !== start.appliedSaves) return;
    const backgroundModels: BackgroundModelsView = {
      ...(current.backgroundModels ?? receipt),
      [start.use]: receipt[start.use],
    };
    const next: ModelSettingsView = { ...current, backgroundModels };
    noteAppliedView(current, next);
    set({ view: next, error: null });
  },
  beginVisionWrite: () => {
    // 请求马上发出：写前已经在途的读一律作废，晚到的旧值不能交给等读的人。
    invalidate();
    return { appliedSaves: appliedVisionSaves };
  },
  applyVisionReceipt: (start, receipt) => {
    // 写已经发生：先让在途旧读作废，免得它晚到后把刚写下的链盖回去。
    invalidate();
    requestSeq += 1;
    inflight = null;
    const current = get().view;
    if (!current) return;
    // 这份回执已经被共享事实应用过（可能来自写后的完整读）：保留读面里更新的来源字段。
    if (visionChainKey(current.visionModels) === visionChainKey(receipt)) return;
    // 写开始后这条链已经应用过更晚的保存：旧回执只作废旧读，不写回。
    if (appliedVisionSaves !== start.appliedSaves) return;
    const next: ModelSettingsView = { ...current, visionModels: receipt };
    noteAppliedView(current, next);
    set({ view: next, error: null });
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

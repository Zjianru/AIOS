/**
 * 导入来源的一份事实：三个列表页共用 share-read；导入/删除后重读，页面不各自去核。
 */

import { create } from 'zustand';
import type { ShareBatchView } from '@/data/generated/ShareBatchView';
import type { ShareTemplateView } from '@/data/generated/ShareTemplateView';
import { shareRead } from '@/data/service';
import { subscribeRootFrames } from '@/data/liveRoot';

interface ShareImportState {
  batches: ShareBatchView[];
  templates: ShareTemplateView[];
  loaded: boolean;
  loading: boolean;
  error: string | null;
  refresh: () => Promise<void>;
}

let refreshSequence = 0;

export const useShareImportStore = create<ShareImportState>()((set, get) => ({
  batches: [],
  templates: [],
  loaded: false,
  loading: false,
  error: null,
  refresh: async () => {
    if (get().loading) return;
    const sequence = ++refreshSequence;
    set({ loading: true, error: null });
    try {
      const response = await shareRead();
      if (sequence !== refreshSequence) return;
      set({ batches: response.batches, templates: response.templates, loaded: true, loading: false });
    } catch (error) {
      if (sequence !== refreshSequence) return;
      set({
        loaded: true,
        loading: false,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  },
}));

/** 挂上 share/changed：导入、按来源删后三页重读同一份来源。 */
export function mountShareLive(): () => void {
  void useShareImportStore.getState().refresh();
  return subscribeRootFrames((frame) => {
    if (frame.type === 'ready') {
      void useShareImportStore.getState().refresh();
      return;
    }
    if (frame.type === 'event' && frame.event.type === 'share/changed') {
      void useShareImportStore.getState().refresh();
    }
  });
}

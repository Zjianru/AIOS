/**
 * Office 插件状态（）：页面只读开关，打开/关掉都走设置›插件同一条协议。
 *
 * 插件关时不注册预览；开关只听内核的 settings/changed（plugins 键），
 * 设置页开关、Kind 卡、别处保存都在同一条推送里到，不靠调用方手刷。
 */

import { create } from 'zustand';
import { pluginList } from '@/data/service';
import { subscribeRootFrames } from '@/data/liveRoot';

interface OfficePluginState {
  /** Office 插件是否开着；读不到/没读过按关处理。 */
  enabled: boolean;
  loaded: boolean;
  loading: boolean;
  load: () => Promise<void>;
}

export const useOfficePluginStore = create<OfficePluginState>((set, get) => ({
  enabled: false,
  loaded: false,
  loading: false,
  load: async () => {
    if (get().loading) return;
    set({ loading: true });
    try {
      const response = await pluginList();
      const office = response.plugins.find((plugin) => plugin.id === 'office');
      set({ enabled: office?.enabled ?? false, loaded: true, loading: false });
    } catch {
      set({ enabled: false, loaded: true, loading: false });
    }
  },
}));

/** 只挂一次：内核 settings/changed 里 plugins 变了就重读开关。 */
let watching = false;
function watchPluginSettings(): void {
  if (watching) return;
  watching = true;
  subscribeRootFrames((frame) => {
    if (frame.type !== 'event' || frame.event.type !== 'settings/changed') return;
    const keys = (frame.event.data as { keys?: string[] } | undefined)?.keys ?? [];
    if (keys.includes('*') || keys.includes('plugins')) {
      void useOfficePluginStore.getState().load();
    }
  });
}

/** 组件挂载时拉一次并开始听推送；已读过不重复拉。 */
export function ensureOfficePluginLoaded() {
  watchPluginSettings();
  const state = useOfficePluginStore.getState();
  if (!state.loaded && !state.loading) void state.load();
}

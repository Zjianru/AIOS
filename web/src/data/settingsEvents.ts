/**
 * 订阅根会话的 settings/changed：只有自己读的键变了才重读。
 * 事件形状照 VS Code onDidChangeConfiguration：data.keys 是改了哪些设置键。
 */
import { useEffect } from 'react';

import { subscribeRootFrames } from '@/data/liveRoot';
import type { PackageStatusView } from '@/data/generated/PackageStatusView';

/** 设置页共用桥：收到 settings/changed 后广播给已经监听 aios:settings-changed 的页面。 */
export function useSettingsEvents(): void {
  useEffect(() => {
    return subscribeRootFrames((frame) => {
      if (frame.type !== 'event' || frame.event.type !== 'settings/changed') return;
      const keys = (frame.event.data as { keys?: string[] } | undefined)?.keys ?? [];
      window.dispatchEvent(new CustomEvent('aios:settings-changed', { detail: { keys } }));
    });
  }, []);
}

/** 订阅包状态推送：data 就是 PackageStatusView，页面直接更新，不再轮询。 */
export function usePackageStatusChanged(onStatus: (status: PackageStatusView) => void): void {
  useEffect(() => {
    return subscribeRootFrames((frame) => {
      if (frame.type !== 'event' || frame.event.type !== 'package/status') return;
      const status = frame.event.data as PackageStatusView | undefined;
      if (status && typeof status.id === 'string') onStatus(status);
    });
  }, [onStatus]);
}

export function useSettingsChanged(keys: string[], reload: () => void): void {
  useEffect(() => {
    return subscribeRootFrames((frame) => {
      if (frame.type !== 'event') return;
      if (frame.event.type !== 'settings/changed') return;
      const changed = (frame.event.data as { keys?: string[] } | undefined)?.keys ?? [];
      if (changed.includes('*') || changed.some((key) => keys.includes(key))) {
        reload();
      }
    });
  }, [keys.join('\u0000'), reload]);
}

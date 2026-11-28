/**
 * 订阅根会话的 settings/changed：只有自己读的键变了才重读。
 * 事件形状照 VS Code onDidChangeConfiguration：data.keys 是改了哪些设置键。
 */
import { useEffect } from 'react';

import { subscribeRootFrames } from '@/data/liveRoot';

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

/**
 * 订阅根会话的 settings/changed：只有自己读的键变了才重读。
 * 事件形状照 VS Code onDidChangeConfiguration：data.keys 是改了哪些设置键。
 */
import { useEffect } from 'react';

import { subscribeRootFrames } from '@/data/liveRoot';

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

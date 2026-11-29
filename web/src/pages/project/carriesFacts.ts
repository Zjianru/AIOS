/**
 * 项目页右栏的事实：规则读规则事实，记忆按项目范围读记忆事实；
 * 两边只跟现有推送（settings/changed、memory/changed）重读，不轮询。
 * wiki/角色/流程还没有内核事实，页面不编数，只给「还没做」的原因（D144）。
 */

import { useEffect, useState } from 'react';
import { subscribeRootFrames } from '@/data/liveRoot';
import { memoryRead, rulesRead } from '@/data/service';

export interface CarriesFacts {
  /** 这个项目的规则条数；null = 还没读到（loading 或失败，看 error）。 */
  rules: { own: number | null; globals: number | null; error: string | null };
  /** 这个项目的记忆：你定的（binding）和 Kind 记的（非 binding + 笔记）。 */
  memory: { mine: number | null; kinds: number | null; error: string | null };
}

const EMPTY: CarriesFacts = {
  rules: { own: null, globals: null, error: null },
  memory: { mine: null, kinds: null, error: null },
};

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function useProjectCarries(projectId: string): CarriesFacts {
  const [facts, setFacts] = useState<CarriesFacts>(EMPTY);

  useEffect(() => {
    let alive = true;
    let rulesSequence = 0;
    let memorySequence = 0;

    const loadRules = async () => {
      const sequence = ++rulesSequence;
      try {
        const response = await rulesRead();
        if (!alive || sequence !== rulesSequence) return;
        const scope = 'project:' + projectId;
        setFacts((current) => ({
          ...current,
          rules: {
            own: response.rules.filter((rule) => rule.scope === scope).length,
            globals: response.rules.filter((rule) => rule.scope === 'global').length,
            error: null,
          },
        }));
      } catch (error) {
        if (!alive || sequence !== rulesSequence) return;
        setFacts((current) => ({
          ...current,
          rules: { own: null, globals: null, error: messageOf(error) },
        }));
      }
    };

    const loadMemory = async () => {
      const sequence = ++memorySequence;
      try {
        const memory = await memoryRead({ scope: 'project:' + projectId });
        if (!alive || sequence !== memorySequence) return;
        const mine =
          memory.aboutYou.length + memory.entries.filter((item) => item.binding === 'binding').length;
        const kinds =
          memory.entries.filter((item) => item.binding !== 'binding').length + memory.notes.length;
        setFacts((current) => ({ ...current, memory: { mine, kinds, error: null } }));
      } catch (error) {
        if (!alive || sequence !== memorySequence) return;
        setFacts((current) => ({
          ...current,
          memory: { mine: null, kinds: null, error: messageOf(error) },
        }));
      }
    };

    setFacts(EMPTY);
    void loadRules();
    void loadMemory();
    const unsubscribe = subscribeRootFrames((frame) => {
      if (frame.type !== 'event') return;
      if (frame.event.type === 'memory/changed' || frame.event.type === 'memory/card') {
        void loadMemory();
        return;
      }
      if (frame.event.type === 'settings/changed') {
        const keys = (frame.event.data as { keys?: string[] } | undefined)?.keys ?? [];
        if (keys.includes('*') || keys.includes('rules')) void loadRules();
      }
    });
    return () => {
      alive = false;
      unsubscribe();
    };
  }, [projectId]);

  return facts;
}

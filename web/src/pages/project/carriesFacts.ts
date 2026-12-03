/**
 * 项目页右栏的事实：规则、记忆、项目专属的角色、用到的流程。
 * 只跟现有推送（settings/changed、memory/changed、team/changed、flows/changed、task-changed）
 * 重读，不轮询；角色和流程都从各自的读口来，不另开项目接口（D144、D181）。
 */

import { useEffect, useState } from 'react';
import { subscribeRootFrames } from '@/data/liveRoot';
import { flowRead, memoryRead, rulesRead, teamRead } from '@/data/service';

export interface CarryItem {
  id: string;
  name: string;
}

export interface CarriesFacts {
  /** 这个项目的规则条数；null = 还没读到（loading 或失败，看 error）。 */
  rules: { own: number | null; globals: number | null; error: string | null };
  /** 这个项目的记忆：你定的（binding）和 Kind 记的（非 binding + 笔记）。 */
  memory: { mine: number | null; kinds: number | null; error: string | null };
  /** 项目专属、还在职的角色（停用的不算）。 */
  roles: { items: CarryItem[] | null; error: string | null };
  /** 照流程跑过、落在这个项目上的流程（草稿不算）。 */
  flows: { items: CarryItem[] | null; error: string | null };
}

const EMPTY: CarriesFacts = {
  rules: { own: null, globals: null, error: null },
  memory: { mine: null, kinds: null, error: null },
  roles: { items: null, error: null },
  flows: { items: null, error: null },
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
    let rolesSequence = 0;
    let flowsSequence = 0;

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

    const loadRoles = async () => {
      const sequence = ++rolesSequence;
      try {
        const team = await teamRead();
        if (!alive || sequence !== rolesSequence) return;
        const items = team.people
          .filter((person) => person.projectId === projectId && person.status === 'active')
          .map((person) => ({ id: person.id, name: person.name }));
        setFacts((current) => ({ ...current, roles: { items, error: null } }));
      } catch (error) {
        if (!alive || sequence !== rolesSequence) return;
        setFacts((current) => ({
          ...current,
          roles: { items: null, error: messageOf(error) },
        }));
      }
    };

    const loadFlows = async () => {
      const sequence = ++flowsSequence;
      try {
        const response = await flowRead();
        if (!alive || sequence !== flowsSequence) return;
        const items = response.flows
          .filter((row) => !row.draft && row.projectIds.includes(projectId))
          .map((row) => ({ id: row.id, name: row.name }));
        setFacts((current) => ({ ...current, flows: { items, error: null } }));
      } catch (error) {
        if (!alive || sequence !== flowsSequence) return;
        setFacts((current) => ({
          ...current,
          flows: { items: null, error: messageOf(error) },
        }));
      }
    };

    setFacts(EMPTY);
    void loadRules();
    void loadMemory();
    void loadRoles();
    void loadFlows();
    const unsubscribe = subscribeRootFrames((frame) => {
      if (frame.type === 'ready' || frame.type === 'task-changed') {
        void loadFlows();
        return;
      }
      if (frame.type !== 'event') return;
      const type = frame.event.type;
      if (type === 'memory/changed' || type === 'memory/card') {
        void loadMemory();
        return;
      }
      if (type === 'team/changed') {
        void loadRoles();
        return;
      }
      if (type === 'flows/changed') {
        void loadFlows();
        return;
      }
      if (type === 'settings/changed') {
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

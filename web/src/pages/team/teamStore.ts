/**
 * 团队页的角色事实：名册和筛选都从这一份读；team/changed 和任务变化都重读。
 * 页面不另存角色副本，也不自己拼一个「默认角色」。
 */

import { create } from 'zustand';
import type { TeamPersonView } from '@/data/generated/TeamPersonView';
import { teamRead } from '@/data/service';
import { subscribeRootFrames } from '@/data/liveRoot';

interface TeamState {
  people: TeamPersonView[] | null;
  loading: boolean;
  error: string | null;
  refresh: () => Promise<void>;
}

let refreshSequence = 0;

export const useTeamStore = create<TeamState>()((set) => ({
  people: null,
  loading: false,
  error: null,
  refresh: async () => {
    const sequence = ++refreshSequence;
    set({ loading: true, error: null });
    try {
      const response = await teamRead();
      if (sequence !== refreshSequence) return;
      set({ people: response.people, loading: false });
    } catch (error) {
      if (sequence !== refreshSequence) return;
      set({
        loading: false,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  },
}));

/** 挂上 team/changed 和 task-changed：入职/改版/任务进展都不用刷新页面。 */
export function mountTeamLive(): () => void {
  void useTeamStore.getState().refresh();
  return subscribeRootFrames((frame) => {
    if (frame.type === 'ready' || frame.type === 'task-changed') {
      void useTeamStore.getState().refresh();
      return;
    }
    if (frame.type === 'event' && frame.event.type === 'team/changed') {
      void useTeamStore.getState().refresh();
    }
  });
}

/** 固定标记：不是团队里的角色 id，照原样显示。 */
const FIXED_WHO = new Set(['Kind', '你', '程序', 'reviewer']);

export function isFixedWho(id: string): boolean {
  return FIXED_WHO.has(id);
}

/** 角色 id → 团队现在的名字；改名后显示新名，删了照 id。 */
export function useWhoName(): (id: string) => string {
  const people = useTeamStore((state) => state.people);
  return (id: string) => {
    if (FIXED_WHO.has(id)) return id;
    return people?.find((person) => person.id === id)?.name ?? id;
  };
}

/** 步骤候选：Kind、你、程序 + 在职没停用的角色（停用不出）。 */
export function whoOptions(): { value: string; label: string }[] {
  const people = useTeamStore.getState().people ?? [];
  return [
    { value: 'Kind', label: 'Kind' },
    { value: '你', label: '你' },
    { value: '程序', label: '程序' },
    ...people
      .filter((person) => person.status === 'active')
      .map((person) => ({ value: person.id, label: person.name })),
  ];
}

/** 页面用：团队一改（入职/改名/停用）跟着重排候选。 */
export function useWhoOptions(): { value: string; label: string }[] {
  const people = useTeamStore((state) => state.people);
  return [
    { value: 'Kind', label: 'Kind' },
    { value: '你', label: '你' },
    { value: '程序', label: '程序' },
    ...(people ?? [])
      .filter((person) => person.status === 'active')
      .map((person) => ({ value: person.id, label: person.name })),
  ];
}

/**
 * 团队页的角色事实：名册和筛选都从这一份读；服务推 team/changed 才重读。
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

/** 挂上 team/changed：入职/改版后不刷新页面也能看到名册变化。 */
export function mountTeamLive(): () => void {
  void useTeamStore.getState().refresh();
  return subscribeRootFrames((frame) => {
    if (frame.type === 'ready') {
      void useTeamStore.getState().refresh();
      return;
    }
    if (frame.type === 'event' && frame.event.type === 'team/changed') {
      void useTeamStore.getState().refresh();
    }
  });
}

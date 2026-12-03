/**
 * 员工档案的一份角色事实：六个页签、名册和 Kind 都从 team-read 读同一份。
 * 页面不另存、不自己拼履历；team/changed 或任务变化时重读。
 */

import { create } from 'zustand';
import type { TeamRoleView } from '@/data/generated/TeamRoleView';
import { teamRead } from '@/data/service';
import { subscribeRootFrames } from '@/data/liveRoot';

interface RoleState {
  role: TeamRoleView | null;
  loading: boolean;
  error: string | null;
  refresh: (roleId: string) => Promise<void>;
}

let refreshSequence = 0;

export const useRoleStore = create<RoleState>()((set) => ({
  role: null,
  loading: false,
  error: null,
  refresh: async (roleId: string) => {
    const sequence = ++refreshSequence;
    set({ loading: true, error: null });
    try {
      const response = await teamRead({ roleId });
      if (sequence !== refreshSequence) return;
      set({ role: response.role ?? null, loading: false });
    } catch (error) {
      if (sequence !== refreshSequence) return;
      set({
        loading: false,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  },
}));

/** 打开档案时挂上：角色改动和任务变化都重读，不轮询。 */
export function mountRoleLive(roleId: string): () => void {
  void useRoleStore.getState().refresh(roleId);
  return subscribeRootFrames((frame) => {
    if (frame.type === 'ready' || frame.type === 'task-changed') {
      void useRoleStore.getState().refresh(roleId);
      return;
    }
    if (frame.type === 'event' && frame.event.type === 'team/changed') {
      void useRoleStore.getState().refresh(roleId);
    }
  });
}

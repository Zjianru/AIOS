/**
 * 能力页的一份事实：技能名单、当前技能的详情、待装的导入预览都从这里取，
 * 页面和顶栏「来处」不再各自去内核取（D181）。abilities/changed 等推送到达时由
 * mountAbilitiesLive 重读，不轮询。
 */

import { create } from 'zustand';
import type { SkillImportView } from '@/data/generated/SkillImportView';
import type { SkillReadView } from '@/data/generated/SkillReadView';
import type { SkillRowView } from '@/data/generated/SkillRowView';
import { skillImportRead, skillList, skillRead } from '@/data/service';
import { subscribeRootFrames } from '@/data/liveRoot';

interface AbilityState {
  /** 能力页列表；顶栏写来处名字也读这一份。 */
  skills: SkillRowView[] | null;
  /** 当前打开的技能详情；不在详情页时是 null。 */
  skill: SkillReadView | null;
  /** 列表顶上的导入预览；没有待装的导入时是 null。 */
  pendingImport: SkillImportView | null;
  loading: boolean;
  error: string | null;
  load: (skillId?: string | null) => Promise<void>;
}

// 几个技能读口都会开库并登记本地原件；同时开会在同一个 sqlite 上抢着登记新原件，
// 落目录时撞「Directory not empty」。同一时刻只跑一次，后来的排下一次。
let inFlight = false;
let queuedId: string | null = null;
let hasQueued = false;

export const useAbilities = create<AbilityState>()((set, get) => ({
  skills: null,
  skill: null,
  pendingImport: null,
  loading: false,
  error: null,
  load: async (skillId) => {
    const id = skillId ?? null;
    if (inFlight) {
      queuedId = id;
      hasQueued = true;
      return;
    }
    inFlight = true;
    const current = get().skill;
    // 换了技能就先把旧详情撤掉，读失败时不会留着上一条的名字。
    set({
      loading: true,
      error: null,
      ...(id && current?.id !== id ? { skill: null } : {}),
    });
    try {
      const list = await skillList();
      const detail = id ? await skillRead(id) : null;
      // 导入预览只在列表页要；详情页不重复读。
      const importResponse = id ? null : await skillImportRead();
      set({
        skills: list.skills,
        skill: detail?.skill ?? null,
        pendingImport: id ? get().pendingImport : (importResponse?.preview ?? null),
        loading: false,
        error: null,
      });
    } catch (error) {
      set({
        loading: false,
        error: error instanceof Error ? error.message : String(error),
      });
    } finally {
      inFlight = false;
      if (hasQueued) {
        const next = queuedId;
        hasQueued = false;
        queuedId = null;
        void get().load(next);
      }
    }
  },
}));

/** 进能力页时挂上推送并读一次；离开时取消。详情页把 skillId 传进来，列表页传 null。 */
export function mountAbilitiesLive(skillId: string | null): () => void {
  void useAbilities.getState().load(skillId);
  return subscribeRootFrames((frame) => {
    if (frame.type === 'ready') {
      void useAbilities.getState().load(skillId);
      return;
    }
    if (frame.type !== 'event') return;
    const type = frame.event.type;
    // 「谁在用」从角色当前版和流程当前版推，这两类变了也要重读。
    if (type === 'abilities/changed' || type === 'team/changed' || type === 'flows/changed') {
      void useAbilities.getState().load(skillId);
    }
  });
}

/**
 * 流程页的一份事实：列表和编辑器都从 flow-read 读；Kind 读的也是同一份。
 * 流程、角色改名、技能改名、任务变化时重读，不轮询；页面不自己算检查或能做成的事。
 */

import { create } from 'zustand';
import type { FlowCheckResponse } from '@/data/generated/FlowCheckResponse';
import type { FlowGraphView } from '@/data/generated/FlowGraphView';
import type { FlowListView } from '@/data/generated/FlowListView';
import type { FlowView } from '@/data/generated/FlowView';
import { flowCheck, flowRead } from '@/data/service';
import { subscribeRootFrames } from '@/data/liveRoot';

interface FlowState {
  flows: FlowListView[] | null;
  flow: FlowView | null;
  loading: boolean;
  error: string | null;
  refresh: () => Promise<void>;
  load: (flowId: string | null) => Promise<void>;
  check: (flowName: string, graph: FlowGraphView) => Promise<FlowCheckResponse | null>;
}

let refreshSequence = 0;

export const useFlowStore = create<FlowState>()((set) => ({
  flows: null,
  flow: null,
  loading: false,
  error: null,
  refresh: async () => {
    const sequence = ++refreshSequence;
    set({ loading: true, error: null });
    try {
      const response = await flowRead();
      if (sequence !== refreshSequence) return;
      set({ flows: response.flows, loading: false });
    } catch (error) {
      if (sequence !== refreshSequence) return;
      set({
        loading: false,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  },
  load: async (flowId: string | null) => {
    const sequence = ++refreshSequence;
    set({ loading: true, error: null });
    try {
      const response = await flowRead(flowId ? { flowId } : {});
      if (sequence !== refreshSequence) return;
      set({
        flows: response.flows,
        flow: response.flow ?? null,
        loading: false,
      });
    } catch (error) {
      if (sequence !== refreshSequence) return;
      set({
        loading: false,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  },
  check: async (flowName, graph) => {
    try {
      return await flowCheck({ graph, flowName });
    } catch {
      return null;
    }
  },
}));

/** 挂上流程/角色/技能变化：列表和当前流程都重读。 */
export function mountFlowsLive(flowId: string | null): () => void {
  const store = useFlowStore.getState();
  void store.load(flowId);
  return subscribeRootFrames((frame) => {
    if (frame.type === 'ready' || frame.type === 'task-changed') {
      void useFlowStore.getState().load(flowId);
      return;
    }
    if (frame.type !== 'event') return;
    const type = frame.event.type;
    if (
      type === 'flows/changed' ||
      type === 'team/changed' ||
      type === 'abilities/changed' ||
      type === 'skill/changed'
    ) {
      void useFlowStore.getState().load(flowId);
    }
  });
}

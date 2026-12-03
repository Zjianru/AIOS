/**
 * 流程的写动作：页面按钮和 Kind 确认卡走同一个登记动作（action-act）。
 * 页面不直接写库；每次写入带 requestId 幂等、expectedVersion 防过期。
 */

import { actionAct } from '@/data/service';
import type { ActionActResponse } from '@/data/generated/ActionActResponse';
import type { FlowGraphView } from '@/data/generated/FlowGraphView';
import type { Flow } from './flowTypes';

export function newRequestId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return 'flow-' + Date.now().toString(36) + '-' + Math.random().toString(36).slice(2, 10);
}

/** 页面上的图 → 协议图；位置带上，写库前服务端会去掉。 */
export function graphView(flow: Flow): FlowGraphView {
  return {
    lines: flow.lines,
    nodes: flow.nodes.map((node) => ({
      ...node,
      position: node.position,
    })),
    edges: flow.edges,
  } as FlowGraphView;
}

export async function createFlow(name: string): Promise<ActionActResponse> {
  return actionAct('flow_create', {
    requestId: newRequestId(),
    name,
  });
}

export async function saveFlow(input: {
  flowId: string;
  expectedVersion: number;
  name: string;
  graph: FlowGraphView;
  note: string;
  decidedBy?: 'user' | 'kind-approved';
}): Promise<ActionActResponse> {
  return actionAct('flow_save', {
    requestId: newRequestId(),
    flowId: input.flowId,
    expectedVersion: input.expectedVersion,
    name: input.name,
    graph: input.graph,
    note: input.note,
    decidedBy: input.decidedBy ?? 'user',
  });
}

export async function archiveFlow(flowId: string, archived: boolean): Promise<ActionActResponse> {
  return actionAct(archived ? 'flow_archive' : 'flow_restore', {
    requestId: newRequestId(),
    flowId,
  });
}

export async function replaceRole(input: {
  flowId: string;
  expectedVersion: number;
  fromRole: string;
  toRole: string;
}): Promise<ActionActResponse> {
  return actionAct('flow_replace_role', {
    requestId: newRequestId(),
    ...input,
  });
}

export async function applyFixes(input: {
  flowId: string;
  expectedVersion: number;
}): Promise<ActionActResponse> {
  return actionAct('flow_apply_fixes', {
    requestId: newRequestId(),
    ...input,
  });
}

import { useEffect, useMemo, useRef, useState } from 'react';
import type { JSX, PointerEvent as ReactPointerEvent } from 'react';
import { createPortal } from 'react-dom';
import { useReducedMotion } from 'motion/react';
import {
  Archive,
  ArchiveRestore,
  ArrowLeft,
  Check,
  LoaderCircle,
  MoreHorizontal,
  Plus,
  Save,
  Sparkles,
  Undo2,
  Users,
  Wrench,
} from 'lucide-react';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import type { FlowCheckIssueView } from '@/data/generated/FlowCheckIssueView';
import type { FlowCheckResponse } from '@/data/generated/FlowCheckResponse';
import type { FlowGraphView } from '@/data/generated/FlowGraphView';
import type { FlowListView } from '@/data/generated/FlowListView';
import type { FlowView } from '@/data/generated/FlowView';
import { cardAct, flowCheck, ServiceHttpError } from '@/data/service';
import { useKindStore } from '@/pages/kind/kindStore';
import { useTeamStore } from '@/pages/team/teamStore';
import { go } from '@/app/navigate';
import type { PageKindPage } from '@/components/kind/PageKind';
import { PageKind } from '@/components/kind/PageKind';
import { cn } from '@/lib/utils';
import type { Flow, FlowEdge, FlowInstance, FlowNode, FlowPoint, FlowValue, PalettePart } from './flowTypes';
import { PALETTE_PARTS } from './flowTypes';
import {
  applyFixes,
  archiveFlow,
  graphView,
  replaceRole,
  saveFlow,
} from './flowActions';
import {
  canConnect,
  clone,
  cloneFlow,
  connectNodes,
  createNode,
  diffPreview,
  flowFromGraph,
  insertNodeOnEdge,
  layoutFlow,
  readPositions,
  withPositions,
  writePositions,
} from './flowGraph';
import { FlowCanvas } from './FlowCanvas';
import type { DropResult, FlowCanvasHandle, PaletteDragState } from './FlowCanvas';
import { FlowInspector } from './FlowInspector';
import { ValueBand } from './FlowValues';
import { ConfirmFlowDialog, NewFlowDialog } from './FlowDialogs';
import type { ConfirmFact } from './FlowDialogs';
import { PARTS, rolesOf } from './parts';
import { useFlowStore } from './flowStore';

type Proposal = {
  callId: string;
  toolId: string;
  optionId: string | null;
  said: string;
  preview: Flow;
  proposed: Flow;
  summary: string;
  counts: { add: number; del: number; chg: number };
};

interface Snapshot {
  name: string;
  nodes: FlowNode[];
  edges: FlowEdge[];
}

const actionBase =
  'inline-flex h-7 items-center gap-1 rounded-btn px-2.5 text-2 whitespace-nowrap outline-none transition-colors focus-visible:ring-1 focus-visible:ring-line-2 disabled:cursor-not-allowed disabled:opacity-45';
const secondaryButton = actionBase + ' border border-line-2 text-ink-2 hover:bg-hover hover:text-ink';
const primaryButton = actionBase + ' bg-ink font-semibold text-content hover:opacity-90';
const iconButton =
  'grid size-7 shrink-0 place-items-center rounded-btn border border-line-2 text-ink-2 outline-none transition-colors hover:bg-hover hover:text-ink focus-visible:ring-1 focus-visible:ring-line-2 disabled:cursor-not-allowed disabled:opacity-40';

function formatVersion(flow: Flow): string {
  return flow.draft ? '草稿' : 'v' + flow.version;
}

function dateText(ms: number): string {
  const date = new Date(ms);
  return String(date.getMonth() + 1).padStart(2, '0') + '-' + String(date.getDate()).padStart(2, '0');
}

function viewToFlow(view: FlowView): Flow {
  const graph = flowFromGraph(
    {
      lines: view.graph.lines,
      nodes: view.graph.nodes as unknown as FlowNode[],
      edges: view.graph.edges as unknown as FlowEdge[],
    },
    {
      id: view.id,
      name: view.name,
      version: view.version,
      draft: view.draft,
      archived: view.archived,
      source: view.source,
    },
  );
  graph.nodes = graph.nodes.map((node) => ({ ...node, position: node.position ?? { x: 0, y: 0 } }));
  graph.versions = view.versions
    .slice()
    .sort((left, right) => right.version - left.version)
    .map((version) => ({ version: version.version, at: dateText(version.createdAt), note: version.note }));
  graph.instances = viewInstances(view);
  return graph;
}

/** 照这个流程跑过的每一轮都从任务推；实例上只带项目徽标和计数。 */
function viewInstances(view: FlowView): FlowInstance[] {
  return (view.instances ?? []).map((instance) => ({
    id: instance.id,
    name: instance.name,
    version: instance.version,
    state: instance.state as 'run' | 'wait' | 'done',
    stateText: instance.stateText,
    project: instance.projectId
      ? {
          name: instance.projectName ?? instance.projectId,
          code: (instance.projectName ?? instance.projectId).slice(0, 1),
          color: instance.projectColor ?? 'var(--ink-3)',
        }
      : undefined,
    graphId: instance.id,
    values: instance.values,
    nodeStates: instance.nodeStates as Record<string, 'run' | 'wait' | 'done' | 'todo'>,
  }));
}

/** 读回节点上的「上次运行」；服务端没有就清掉旧值，不拿上一次的顶。 */
function lastRunOf(node: FlowView['graph']['nodes'][number]): FlowNode['lastRun'] {
  const run = node.lastRun;
  if (!run) return undefined;
  return {
    at: run.at,
    tookMs: run.tookMs,
    ins: run.ins,
    outs: run.outs,
    went: run.went,
    why: run.why,
    taskId: run.taskId ?? undefined,
  };
}

function applyPositions(flow: Flow, positions: Record<string, FlowPoint>): Flow {
  return { ...flow, nodes: flow.nodes.map((node) => ({ ...node, position: positions[node.id] ?? node.position })) };
}

function graphKey(flow: Flow): string {
  return JSON.stringify({
    name: flow.name,
    lines: flow.lines,
    nodes: flow.nodes.map((node) => ({ ...node, position: undefined, diff: undefined, diffOld: undefined })),
    edges: flow.edges.map((edge) => ({ ...edge, diff: undefined })),
  });
}

/** 服务端重算过线路的图扣回页面：只取线路/连线，位置和本地编辑不动。 */
function mergedFlow(flow: Flow, checked: FlowCheckResponse | null): Flow {
  if (!checked) return flow;
  const edges = new Map(checked.graph.edges.map((edge) => [edge.id, edge]));
  return {
    ...flow,
    lines: checked.graph.lines,
    nodes: flow.nodes.map((node) => {
      const derived = checked.graph.nodes.find((item) => item.id === node.id);
      return derived ? { ...node, lines: derived.lines } : node;
    }),
    edges: flow.edges.map((edge) => {
      const derived = edges.get(edge.id);
      return derived ? { ...edge, lineId: derived.lineId, lineIds: derived.lineIds ?? undefined } : edge;
    }),
  };
}

function PaletteIcon({ kind }: { kind: PalettePart['kind'] }) {
  const Icon = kind === 'user' ? Users : PARTS[kind].icon;
  return <Icon className={cn('size-3.5 shrink-0', kind === 'user' && 'text-wait')} />;
}

/** 页面上的 Kind（D118）：先在图上的 Kind 里说，改动标在图上方再接受。 */
const PAGE_KIND: PageKindPage = { path: 'flow', where: '流程', group: 'flow' };

export function FlowEditor({ flowId }: { flowId: string }): JSX.Element {
  const view = useFlowStore((state) => state.flow);
  const flowRows = useFlowStore((state) => state.flows);
  const loadError = useFlowStore((state) => state.error);
  const [flow, setFlow] = useState<Flow | null>(null);
  const [checked, setChecked] = useState<FlowCheckResponse | null>(null);
  const [checking, setChecking] = useState(false);
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [history, setHistory] = useState<Snapshot[]>([]);
  const [proposal, setProposal] = useState<Proposal | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const [newOpen, setNewOpen] = useState(false);
  const [minimap, setMinimap] = useState(true);
  const [paletteDrag, setPaletteDrag] = useState<PaletteDragState | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [layoutBusy, setLayoutBusy] = useState(false);
  const [layoutAnimating, setLayoutAnimating] = useState(false);
  const [fitToken, setFitToken] = useState(0);
  const [focusValue, setFocusValue] = useState<string | null>(null);
  const [tab, setTab] = useState<'flow' | 'instance'>('flow');
  const [instances, setInstances] = useState<FlowInstance[]>([]);
  const [instanceId, setInstanceId] = useState<string | null>(null);
  const [saveOpen, setSaveOpen] = useState(false);
  const [archiveOpen, setArchiveOpen] = useState(false);
  const [fixOpen, setFixOpen] = useState(false);
  const [roleOpen, setRoleOpen] = useState(false);
  const [roleFrom, setRoleFrom] = useState('');
  const [roleTo, setRoleTo] = useState('');
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);

  const systemReduced = useReducedMotion();
  const people = useTeamStore((state) => state.people);
  const kindViews = useKindStore((state) => state.views);
  const flowRef = useRef<Flow | null>(null);
  const dirtyRef = useRef(false);
  const checkedRef = useRef<FlowCheckResponse | null>(null);
  const loadedKey = useRef('');
  const checkSeq = useRef(0);
  const canvasRef = useRef<FlowCanvasHandle | null>(null);
  const noticeTimer = useRef<number | null>(null);
  const paletteStopRef = useRef<(() => void) | null>(null);
  const lastEditAt = useRef(0);
  flowRef.current = flow;
  checkedRef.current = checked;
  dirtyRef.current = Boolean(flow?.draft) || history.length > 0;

  const actionFailure = (caught: unknown): string => {
    if (caught instanceof ServiceHttpError) return caught.detail ?? caught.message;
    return caught instanceof Error ? caught.message : String(caught);
  };

  const showNotice = (text: string): void => {
    setNotice(text);
    if (noticeTimer.current) window.clearTimeout(noticeTimer.current);
    noticeTimer.current = window.setTimeout(() => setNotice(null), 2600);
  };

  // 读回一张流程：先扣本机位置；没有位置就先排一遍。
  useEffect(() => {
    if (!view || view.id !== flowId) return;
    const key = view.id + '@' + view.version;
    if (loadedKey.current === key) return;
    // 页面有没保存的改动时，别被别处的写入悄悄覆盖；保存会照常被过期拒绝，草稿留着。
    if (flowRef.current && flowRef.current.id === view.id && dirtyRef.current && loadedKey.current) {
      showNotice('流程在别处更新了；你的改动还在，保存会被拒绝');
      return;
    }
    loadedKey.current = key;
    let alive = true;
    void (async () => {
      const base = viewToFlow(view);
      const stored = readPositions(base.id);
      let next = stored ? applyPositions(base, stored) : base;
      // 先把图画出来，排版可以慢一点；不能让「正在取流程」等排版的异步。
      if (!alive) return;
      setFlow(next);
      if (!stored) {
        try {
          const laid = await layoutFlow(base);
          if (!alive) return;
          next = applyPositions(base, laid);
          setFlow(next);
        } catch {
          // 排不出来就先叠在一起，用户点「整理」再试。
        }
      }
      if (!alive) return;
      setChecked(null);
      setProposal(null);
      setHistory([]);
      setSelectedIds([]);
      const result = await flowCheck({ graph: graphView(next), flowName: next.name });
      if (alive) setChecked(result);
    })();
    return () => {
      alive = false;
    };
  }, [view, flowId]);

  // 编辑后把图送内核算：能做成的事、十三条检查、一键补。页面不自己算。
  const currentGraphKey = flow ? graphKey(flow) : '';
  useEffect(() => {
    if (!flow) return;
    const timer = window.setTimeout(() => {
      const sequence = ++checkSeq.current;
      setChecking(true);
      void flowCheck({ graph: graphView(flow), flowName: flow.name })
        .then((result) => {
          if (sequence === checkSeq.current) setChecked(result);
        })
        .catch(() => {
          if (sequence === checkSeq.current) showNotice('检查没算成；接着改，稍后会自动再算');
        })
        .finally(() => {
          if (sequence === checkSeq.current) setChecking(false);
        });
    }, 160);
    return () => window.clearTimeout(timer);
  }, [currentGraphKey, flow?.name]);

  useEffect(() => {
    if (loadError) showNotice(loadError);
  }, [loadError]);

  // 实例和「上次运行」跟着 flow-read 走。任务一变 flow-store 就重读；
  // 这里只合并这两样，不动本地没保存的图。
  useEffect(() => {
    if (!view) return;
    setInstances(viewInstances(view));
    setFlow((current) => {
      if (!current || current.id !== view.id) return current;
      const runs = new Map(view.graph.nodes.map((node) => [node.id, lastRunOf(node)]));
      return {
        ...current,
        nodes: current.nodes.map((node) => ({ ...node, lastRun: runs.get(node.id) })),
      };
    });
  }, [view]);

  const displayCurrent = useMemo(() => (flow ? mergedFlow(flow, checked) : null), [flow, checked]);
  const values = (checked?.values ?? []) as FlowValue[];
  const errors = checked?.errors ?? [];
  const infos = checked?.infos ?? [];
  const errorCount = errors.length;
  const displayFlow = proposal?.preview ?? displayCurrent;
  const focusLine = values.some((value) => value.id === focusValue) ? focusValue : null;
  const dirty = Boolean(flow?.draft) || history.length > 0;
  const readOnly = Boolean(flow?.archived) || Boolean(proposal) || tab === 'instance';
  // 看实例时默认挑一轮在跑的；都在跑完了就看最近一轮。
  const activeInstance =
    tab === 'instance'
      ? (instances.find((item) => item.id === instanceId) ??
        instances.find((item) => item.state !== 'done') ??
        instances[0] ??
        null)
      : null;
  const selectedNode = selectedIds.length === 1 && flow ? flow.nodes.find((node) => node.id === selectedIds[0]) ?? null : null;
  const roleIds = flow ? rolesOf(flow) : [];

  useEffect(() => setFocusValue(null), [flow?.id]);
  useEffect(() => {
    const close = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      if (paletteDrag) {
        paletteStopRef.current?.();
        return;
      }
      if (selectedIds.length) setSelectedIds([]);
    };
    window.addEventListener('keydown', close);
    return () => window.removeEventListener('keydown', close);
  }, [paletteDrag, selectedIds.length]);

  // 真 Kind 的改图提议：propose_action 的 flow_save details 里有完整图。
  const pending = useMemo(() => {
    if (!flow) return null;
    for (const turn of kindViews) {
      if (!turn.card || turn.card.decision) continue;
      for (const tool of turn.tools) {
        if (tool.name !== 'propose_action') continue;
        if (turn.card.callId !== tool.id) continue;
        const args = tool.args as {
          options?: {
            id?: string;
            label?: string;
            action?: string;
            details?: { flowId?: string; graph?: FlowGraphView; note?: string };
          }[];
        };
        const option = (args.options ?? []).find((item) => item.action === 'flow_save');
        const details = option?.details;
        if (!option || !details || details.flowId !== flow.id || !details.graph) continue;
        return {
          callId: turn.card.callId,
          toolId: tool.id,
          optionId: option.id ?? null,
          note: details.note ?? 'Kind 改图',
          graph: details.graph,
          label: option.label ?? '',
        };
      }
    }
    return null;
  }, [kindViews, flow]);

  useEffect(() => {
    if (!flow || !pending) {
      if (proposal) setProposal(null);
      return;
    }
    const current = flowRef.current;
    if (!current) return;
    const proposed = diffPreview(
      current,
      pending.graph.nodes as unknown as FlowNode[],
      pending.graph.edges as unknown as FlowEdge[],
    );
    const counts = { add: 0, del: 0, chg: 0 };
    for (const node of proposed.nodes) if (node.diff) counts[node.diff] += 1;
    for (const edge of proposed.edges) {
      if (edge.diff === 'add') counts.add += 1;
      if (edge.diff === 'del') counts.del += 1;
    }
    const positions: Record<string, FlowPoint> = {};
    for (const node of current.nodes) positions[node.id] = node.position;
    const proposedFlow: Flow = {
      ...current,
      lines: pending.graph.lines,
      nodes: withPositions(pending.graph.nodes as unknown as FlowNode[], positions),
      edges: pending.graph.edges as unknown as FlowEdge[],
    };
    setProposal({
      callId: pending.callId,
      toolId: pending.toolId,
      optionId: pending.optionId,
      said: '「' + pending.label + '」',
      preview: proposed,
      proposed: proposedFlow,
      summary: pending.note,
      counts,
    });
    setSelectedIds([]);
    setFitToken((value) => value + 1);
  }, [pending, flow?.id]);

  if (!flow || !displayFlow) {
    return (
      <div className="grid h-full place-items-center text-3 text-ink-3" data-flow-editor>
        {loadError ? '流程没读回来：' + loadError : '正在取流程…'}
      </div>
    );
  }

  const pushUndo = (): void => {
    const snapshot: Snapshot = { name: flow.name, nodes: clone(flow.nodes), edges: clone(flow.edges) };
    setHistory((prev) => [...prev.slice(-59), snapshot]);
  };

  const beginFieldEdit = (): void => {
    const now = Date.now();
    if (now - lastEditAt.current > 800) pushUndo();
    lastEditAt.current = now;
  };

  const editFlow = (fn: (target: Flow) => void, typing = false): void => {
    if (readOnly) return;
    if (typing) beginFieldEdit();
    else pushUndo();
    setFlow((prev) => {
      if (!prev) return prev;
      const next = cloneFlow(prev);
      fn(next);
      return next;
    });
  };

  const undo = (): void => {
    if (!history.length || readOnly) return;
    const snapshot = history[history.length - 1];
    setHistory((prev) => prev.slice(0, -1));
    setFlow((prev) => (prev ? { ...prev, name: snapshot.name, nodes: snapshot.nodes, edges: snapshot.edges } : prev));
    setSelectedIds((prev) => prev.filter((id) => snapshot.nodes.some((node) => node.id === id)));
    if (flow) writePositions(flow.id, snapshot.nodes);
    showNotice('已撤销');
  };

  const deleteNodes = (ids: string[]): void => {
    if (readOnly) return;
    const removable = new Set(
      ids.filter((id) => {
        const node = flow.nodes.find((item) => item.id === id);
        return Boolean(node && node.kind !== 'start' && node.kind !== 'end');
      }),
    );
    if (!removable.size) {
      showNotice('起点和终点不能删');
      return;
    }
    pushUndo();
    setFlow((prev) =>
      prev
        ? {
            ...prev,
            nodes: prev.nodes.filter((node) => !removable.has(node.id)),
            edges: prev.edges.filter((edge) => !removable.has(edge.source) && !removable.has(edge.target)),
          }
        : prev,
    );
    setSelectedIds((prev) => prev.filter((id) => !removable.has(id)));
    showNotice('已删掉 ' + removable.size + ' 个站');
  };

  const onConnectNodes = (source: string, target: string): void => {
    if (readOnly) return;
    const check = canConnect(flow, source, target);
    if (!check.ok) {
      if (check.reason) showNotice(check.reason);
      return;
    }
    pushUndo();
    setFlow(connectNodes(flow, source, target));
  };

  const dropPart = (part: PalettePart['kind'], position: FlowPoint, edgeId: string | null): DropResult => {
    if (readOnly || layoutBusy) return { ok: false, reason: '现在不能改' };
    const edge = edgeId ? flow.edges.find((item) => item.id === edgeId) : null;
    const lineId = edge?.lineId ?? flow.lines[0]?.id ?? 's1';
    const node = createNode(part, position, lineId);
    pushUndo();
    const next = edge ? insertNodeOnEdge(flow, edge.id, node) : { ...flow, nodes: [...flow.nodes, node] };
    setFlow(next);
    setSelectedIds([node.id]);
    setFitToken((value) => value + 1);
    if (!edge) showNotice('放到空白处了，检查里会提示「没连上」');
    return { ok: true };
  };

  const startPaletteDrag = (part: PalettePart, event: ReactPointerEvent<HTMLButtonElement>): void => {
    if (readOnly || event.button !== 0) return;
    event.preventDefault();
    paletteStopRef.current?.();
    setPaletteDrag({ part: part.kind, title: part.title, x: event.clientX, y: event.clientY });
    const move = (pointer: PointerEvent) => {
      setPaletteDrag({ part: part.kind, title: part.title, x: pointer.clientX, y: pointer.clientY });
    };
    const cleanup = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', cancel);
      paletteStopRef.current = null;
    };
    const cancel = () => {
      cleanup();
      setPaletteDrag(null);
    };
    const up = (pointer: PointerEvent) => {
      cleanup();
      setPaletteDrag(null);
      const result = canvasRef.current?.dropPart(part.kind, pointer.clientX, pointer.clientY);
      if (result && !result.ok && result.reason) showNotice(result.reason);
    };
    paletteStopRef.current = cancel;
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', cancel);
  };

  const arrange = async (): Promise<void> => {
    if (layoutBusy || readOnly) return;
    pushUndo();
    setLayoutBusy(true);
    const reduce = Boolean(systemReduced) || document.documentElement.dataset.reducedMotion === 'true';
    if (!reduce) setLayoutAnimating(true);
    try {
      const positions = await layoutFlow(flow);
      const nodes = flow.nodes.map((node) => (positions[node.id] ? { ...node, position: positions[node.id] } : node));
      setFlow({ ...flow, nodes });
      writePositions(flow.id, nodes);
      setFitToken((value) => value + 1);
      window.setTimeout(() => setLayoutAnimating(false), 230);
    } catch {
      showNotice('排版没跑成，位置没变');
    } finally {
      setLayoutBusy(false);
    }
  };

  const applyFixed = (graph: FlowGraphView | null | undefined): void => {
    if (!graph || !flow || readOnly) return;
    pushUndo();
    const positions: Record<string, FlowPoint> = {};
    for (const node of flow.nodes) positions[node.id] = node.position;
    const nodes = withPositions(graph.nodes as unknown as FlowNode[], positions);
    setFlow({ ...flow, lines: graph.lines, nodes, edges: graph.edges as unknown as FlowEdge[] });
    setSelectedIds((prev) => prev.filter((id) => nodes.some((node) => node.id === id)));
  };

  const applyIssue = (issue: FlowCheckIssueView): void => {
    if (!issue.fixedGraph) {
      showNotice('这一条要让 Kind 先补；先在图里点这一站改');
      return;
    }
    applyFixed(issue.fixedGraph);
  };

  const applyAll = (): void => {
    if (!checked?.fixedGraph) {
      showNotice('能自动补的都补了，剩下要手动');
      return;
    }
    applyFixed(checked.fixedGraph);
    const left = checked.errors.filter((issue) => !issue.fixedGraph).length;
    showNotice(left ? '能自动补的都补了，还有 ' + left + ' 处要手动' : '都按建议补上了，可以保存');
  };

  const save = (): void => {
    if (!flow || readOnly) return;
    if (errorCount) {
      showNotice('还有 ' + errorCount + ' 处要补');
      return;
    }
    setActionError(null);
    setSaveOpen(true);
  };

  const confirmSave = async (): Promise<void> => {
    if (!flow) return;
    setBusy(true);
    setActionError(null);
    try {
      const note = history.length ? '手动改了 ' + history.length + ' 处' : flow.draft ? '第一次保存' : '保存新版本';
      const response = await saveFlow({
        flowId: flow.id,
        expectedVersion: flow.version,
        name: flow.name,
        graph: graphView(flow),
        note,
      });
      const version = Number(response.data.version ?? flow.version + 1);
      setFlow((prev) => (prev ? { ...prev, version, draft: false, versions: [{ version, at: '今天', note }, ...prev.versions] } : prev));
      setHistory([]);
      loadedKey.current = '';
      setSaveOpen(false);
      writePositions(flow.id, flow.nodes);
      showNotice('已存为 v' + version + '：' + note);
    } catch (caught) {
      setActionError(actionFailure(caught));
    } finally {
      setBusy(false);
    }
  };

  const confirmArchive = async (): Promise<void> => {
    if (!flow) return;
    setBusy(true);
    setActionError(null);
    try {
      await archiveFlow(flow.id, !flow.archived);
      setFlow((prev) => (prev ? { ...prev, archived: !prev.archived } : prev));
      setHistory([]);
      loadedKey.current = '';
      setArchiveOpen(false);
      setMenuOpen(false);
      showNotice(flow.archived ? '「' + flow.name + '」已恢复' : '「' + flow.name + '」已归档');
    } catch (caught) {
      setActionError(actionFailure(caught));
    } finally {
      setBusy(false);
    }
  };

  const confirmFixes = async (): Promise<void> => {
    if (!flow) return;
    setBusy(true);
    setActionError(null);
    try {
      const response = await applyFixes({ flowId: flow.id, expectedVersion: flow.version });
      const version = Number(response.data.version ?? flow.version + 1);
      setFlow((prev) => (prev ? { ...prev, version, draft: false } : prev));
      setHistory([]);
      loadedKey.current = '';
      setFixOpen(false);
      showNotice('都按建议补上了，存为 v' + version);
    } catch (caught) {
      setActionError(actionFailure(caught));
    } finally {
      setBusy(false);
    }
  };

  const confirmRole = async (): Promise<void> => {
    if (!flow || !roleFrom || !roleTo || roleFrom === roleTo) return;
    setBusy(true);
    setActionError(null);
    try {
      const response = await replaceRole({
        flowId: flow.id,
        expectedVersion: flow.version,
        fromRole: roleFrom,
        toRole: roleTo,
      });
      const version = Number(response.data.version ?? flow.version + 1);
      setFlow((prev) => (prev ? { ...prev, version, draft: false } : prev));
      setHistory([]);
      loadedKey.current = '';
      setRoleOpen(false);
      showNotice('换好了，存为 v' + version);
    } catch (caught) {
      setActionError(actionFailure(caught));
    } finally {
      setBusy(false);
    }
  };

  const acceptProposal = async (): Promise<void> => {
    if (!proposal) return;
    setBusy(true);
    try {
      const result = await flowCheck({
        graph: graphView(proposal.proposed),
        flowName: flow.name,
      });
      if (result.errors.length) {
        setBusy(false);
        showNotice('接受之后还有 ' + result.errors.length + ' 处要补，先补完再接受');
        return;
      }
      if (!proposal.optionId) {
        setBusy(false);
        showNotice('这张卡没有可确认的选项；到 Kind 对话里看');
        return;
      }
      await cardAct(proposal.callId, 'confirm', proposal.optionId);
      setProposal(null);
      setSelectedIds([]);
      setHistory([]);
      setFitToken((value) => value + 1);
      showNotice('已接受 Kind 的修改');
    } catch (caught) {
      showNotice(actionFailure(caught));
    } finally {
      setBusy(false);
    }
  };

  const rejectProposal = async (): Promise<void> => {
    if (!proposal) return;
    setBusy(true);
    try {
      await cardAct(proposal.callId, 'dismiss');
      setProposal(null);
      setSelectedIds([]);
      setFitToken((value) => value + 1);
      showNotice('没有接受这次修改');
    } catch (caught) {
      showNotice(actionFailure(caught));
    } finally {
      setBusy(false);
    }
  };

  const roleName = (id: string): string => {
    if (id === 'Kind' || id === '你' || id === '程序') return id;
    return people?.find((person) => person.id === id)?.name ?? id;
  };

  const saveFacts: ConfirmFact[] = [
    { name: '流程', value: '「' + flow.name + '」' },
    { name: '版本', value: '第 ' + flow.version + ' 版 → 第 ' + (flow.version + 1) + ' 版' },
    { name: '改了什么', value: history.length ? '手动改了 ' + history.length + ' 处' : flow.draft ? '第一次保存' : '保存新版本' },
    { name: '步骤', value: flow.nodes.length + ' 步；检查' + (errorCount ? '还有 ' + errorCount + ' 处要补' : '都过了') },
  ];
  const archiveFacts: ConfirmFact[] = [
    { name: '流程', value: '「' + flow.name + '」' },
    { name: '版本', value: 'v' + flow.version },
    { name: '动作', value: flow.archived ? '恢复：重新出现在流程列表；可以接着改' : '归档：不再出现在新建任务可选的流程里；版本链都留着' },
  ];
  const fixFacts: ConfirmFact[] = [
    { name: '流程', value: '「' + flow.name + '」' },
    { name: '现在', value: errorCount + ' 处要补' },
    { name: '按建议补', value: errors.slice(0, 4).map((issue) => issue.message).join('；') + (errors.length > 4 ? '；还有 ' + (errors.length - 4) + ' 处' : '') },
    { name: '版本', value: '第 ' + flow.version + ' 版 → 第 ' + (flow.version + 1) + ' 版' },
  ];
  const roleOptions = roleIds.map((id) => ({ id, name: roleName(id) }));
  const targetRoleOptions = (people ?? []).filter((person) => person.status === 'active').map((person) => ({ id: person.id, name: person.name }));

  return (
    <div className="relative flex h-full min-h-0 w-full flex-col overflow-hidden bg-content text-3 text-ink" data-flow-editor data-flow-id={flow.id}>
      <header className="shrink-0 px-4 pb-2 pt-2.5">
        <div className="flex items-center gap-2">
          <button type="button" onClick={() => go('flow')} className={cn(secondaryButton, '!h-6 !px-2 !text-1')} data-kind="flow-back">
            <ArrowLeft className="size-3.5" />
            流程
          </button>
          <div className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto pb-0.5">
            {(flowRows ?? []).map((row: FlowListView) => (
              <button
                key={row.id}
                type="button"
                onClick={() => go('flow:' + row.id)}
                aria-pressed={row.id === flow.id}
                className={cn(
                  'inline-flex h-6 shrink-0 items-center gap-1.5 rounded-btn px-2 text-2 transition-colors',
                  row.id === flow.id ? 'bg-hover text-ink shadow-[inset_0_0_0_1px_var(--line-2)]' : 'text-ink-3 hover:bg-hover hover:text-ink',
                  row.archived && 'opacity-55',
                )}
              >
                <span className="max-w-[160px] truncate">{row.name}</span>
                <span className="brand-type text-1 text-ink-3">{row.draft ? '草稿' : 'v' + row.version}</span>
              </button>
            ))}
          </div>
          <div className="flex shrink-0 rounded-btn bg-hover p-0.5" role="group" aria-label="看流程还是看实例">
            <button type="button" onClick={() => setTab('flow')} aria-pressed={tab === 'flow'} className={cn('h-6 rounded-[4px] px-2.5 text-1', tab === 'flow' ? 'bg-ink font-semibold text-content' : 'text-ink-2')}>
              流程
            </button>
            <button
              type="button"
              data-kind="flow-tab-instances"
              onClick={() => {
                setTab('instance');
                setInstanceId((current) =>
                  current ??
                  instances.find((item) => item.state !== 'done')?.id ??
                  instances[0]?.id ??
                  null,
                );
              }}
              aria-pressed={tab === 'instance'}
              title={instances.length ? '照这个流程跑过的每一轮' : '还没有实例；先用一次流程'}
              className={cn('h-6 rounded-[4px] px-2.5 text-1', tab === 'instance' ? 'bg-ink font-semibold text-content' : 'text-ink-2')}
            >
              实例
            </button>
          </div>
        </div>

        <div className="mt-1 flex min-w-0 items-end gap-3">
          <div className="min-w-0 flex-1">
            <div className="flex min-w-0 items-baseline gap-2">
              <span className="shrink-0 text-2 text-ink-3">流程</span>
              <h2 className="min-w-0 truncate text-5 font-semibold leading-6 text-ink" title={flow.name} data-kind="flow-title">
                {flow.name}
              </h2>
              <span className="shrink-0 rounded-badge border border-line-2 px-1 brand-type text-1 text-ink-2" data-kind="flow-version">{formatVersion(flow)}</span>
              {flow.archived ? <span className="shrink-0 rounded-badge border border-dashed border-line-2 px-1 text-1 text-ink-2">已归档</span> : null}
            </div>
            <div className="mt-0.5 flex min-w-0 flex-wrap items-center gap-x-3 gap-y-0.5 text-2 text-ink-3">
              <span className="max-w-[340px] truncate">{flow.source}</span>
              {dirty ? <span className="text-wait">未保存 {history.length || 1} 处改动</span> : null}
              {flow.draft ? <span className="text-wait">草稿</span> : null}
              <span>{checking ? '正在检查…' : errorCount ? '还有 ' + errorCount + ' 处要补' : '检查都过了'}</span>
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-1.5 pb-0.5">
            {!readOnly ? (
              <>
                <button type="button" onClick={undo} disabled={!history.length} className={iconButton} title="撤销（⌘Z）" aria-label="撤销">
                  <Undo2 className="size-3.5" />
                </button>
                <button type="button" onClick={() => void arrange()} disabled={layoutBusy} className={cn(secondaryButton, '!px-2')} title="从左到右重新分层">
                  <LoaderCircle className={cn('size-3.5', layoutBusy && 'animate-spin')} />
                  整理
                </button>
                {errorCount ? (
                  <button type="button" disabled className={cn(actionBase, 'border border-fail/35 bg-fail-soft text-fail')} title="补完才能保存">
                    还有 {errorCount} 处要补
                  </button>
                ) : dirty ? (
                  <button type="button" onClick={save} className={primaryButton} data-kind="flow-save">
                    <Save className="size-3.5" />
                    保存为 v{flow.version + 1}
                  </button>
                ) : (
                  <span className="px-1 text-2 text-ink-3">已保存</span>
                )}
                <button type="button" disabled={errorCount > 0} onClick={() => showNotice('检查都过了。用流程在 Kind 里说：把这个流程用到哪个项目或哪件事。')} className={secondaryButton} data-kind="flow-use" title={errorCount ? '补完才能用流程' : '用流程'}>
                  用流程
                </button>
              </>
            ) : (
              <span className="rounded-badge border border-line-2 px-1.5 py-0.5 text-1 text-ink-3">
                {proposal ? '看提议时只读' : tab === 'instance' ? '实例态只读' : '已归档，只读'}
              </span>
            )}
            <PageKind
              page={{
                ...PAGE_KIND,
                path: 'flow:' + flow.id,
                where: '流程「' + flow.name + '」' + (selectedNode ? ' › 「' + selectedNode.name + '」' : ''),
              }}
            />
            <DropdownMenu open={menuOpen} onOpenChange={setMenuOpen}>
              <DropdownMenuTrigger asChild>
                <button type="button" className={iconButton} disabled={Boolean(proposal)} aria-label="更多" title="更多">
                  <MoreHorizontal className="size-4" />
                </button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-[280px] bg-raised text-ink">
                <DropdownMenuItem onSelect={() => setNewOpen(true)} className="items-start gap-2 py-2" data-kind="flow-new-from-editor">
                  <Plus className="mt-0.5 size-4 shrink-0" />
                  <span className="min-w-0">
                    <span className="block text-2">新建流程</span>
                    <span className="block whitespace-normal text-1 leading-4 text-ink-3">从一张只有起点和终点的空图开始。</span>
                  </span>
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={() => setArchiveOpen(true)} className="items-start gap-2 py-2" data-kind="flow-archive">
                  {flow.archived ? <ArchiveRestore className="mt-0.5 size-4 shrink-0" /> : <Archive className="mt-0.5 size-4 shrink-0" />}
                  <span className="min-w-0">
                    <span className="block text-2">{flow.archived ? '恢复' : '归档'}</span>
                    <span className="block whitespace-normal text-1 leading-4 text-ink-3">{flow.archived ? '重新出现在流程列表，可以接着改。' : '不再出现在新建任务可选的流程里；版本链都留着。'}</span>
                  </span>
                </DropdownMenuItem>
                <DropdownMenuItem disabled={!roleIds.length} onSelect={() => { setRoleFrom(roleIds[0] ?? ''); setRoleTo(''); setActionError(null); setRoleOpen(true); }} className="items-start gap-2 py-2" data-kind="flow-replace-role">
                  <Users className="mt-0.5 size-4 shrink-0" />
                  <span className="min-w-0">
                    <span className="block text-2">换角色…</span>
                    <span className="block whitespace-normal text-1 leading-4 text-ink-3">把图里某个角色换成另一个；存为新版本。</span>
                  </span>
                </DropdownMenuItem>
                <DropdownMenuItem disabled={!errorCount} onSelect={() => { setActionError(null); setFixOpen(true); }} className="items-start gap-2 py-2" data-kind="flow-apply-fixes">
                  <Wrench className="mt-0.5 size-4 shrink-0" />
                  <span className="min-w-0">
                    <span className="block text-2">按建议补上</span>
                    <span className="block whitespace-normal text-1 leading-4 text-ink-3">把检查里能自动补的补上，存为新版本。</span>
                  </span>
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        </div>

        <ValueBand flow={displayFlow} values={values} focus={focusLine} instance={activeInstance} onFocus={setFocusValue} />
      </header>

      {tab === 'instance' ? (
        <section data-kind="flow-instances" className="shrink-0 border-b border-line px-4 pb-2 pt-1.5">
          <div className="flex min-w-0 items-baseline gap-2 text-1 text-ink-3">
            <span className="shrink-0 text-2 font-semibold text-ink">照这个流程跑的 {instances.length}</span>
            <span className="min-w-0 truncate">
              {instances.length
                ? '每一轮在台账里是一张任务图，固定在开跑时的版本；要换新版，先读清跑到哪、停掉、重建。'
                : '还没有。保存后，用它建一轮任务图，这里就会出现。'}
            </span>
          </div>
          {instances.length ? (
            <div className="mt-1.5 flex gap-2 overflow-x-auto pb-1">
              {instances.map((instance) => {
                const live = instance.state !== 'done';
                const active = activeInstance?.id === instance.id;
                return (
                  <div
                    key={instance.id}
                    data-kind="flow-instance"
                    data-instance-id={instance.id}
                    data-state={instance.state}
                    className={cn(
                      'flex min-w-[240px] shrink-0 items-center gap-2 rounded-card border px-2.5 py-1.5',
                      active ? 'border-line-2 bg-hover/70' : 'border-line bg-pane/30',
                    )}
                  >
                    <button type="button" onClick={() => setInstanceId(instance.id)} aria-pressed={active} className="min-w-0 flex-1 text-left">
                      <span className="flex min-w-0 items-center gap-2">
                        <span className={cn('size-[7px] shrink-0 rounded-full', live ? (instance.state === 'wait' ? 'bg-wait' : 'bg-run') : 'bg-done')} />
                        <b className="min-w-0 truncate text-2 font-semibold text-ink">{instance.name}</b>
                      </span>
                      <span className="mt-0.5 flex min-w-0 items-center gap-1.5 text-1 text-ink-3">
                        <span>{instance.project?.name ?? '个人'}</span>
                        <span className="brand-type">v{instance.version}</span>
                        <span>{instance.stateText}</span>
                        {instance.version < flow.version ? <span className="text-run">有新版 v{flow.version}</span> : null}
                      </span>
                    </button>
                    <button
                      type="button"
                      onClick={() => go('taskchat:' + instance.id)}
                      title="这一轮在台账里的任务"
                      className="shrink-0 rounded-btn px-1.5 py-0.5 text-1 text-run hover:bg-run/10"
                    >
                      任务
                    </button>
                  </div>
                );
              })}
            </div>
          ) : null}
        </section>
      ) : null}

      <div className="grid min-h-0 flex-1 grid-cols-[minmax(0,1fr)_360px] overflow-hidden">
        <div className="flex min-h-0 flex-col">
          <div className="flex h-11 shrink-0 items-center gap-1 border-b border-line px-4">
            <span className="mr-1 shrink-0 text-1 font-semibold text-ink-3">零件</span>
            {PALETTE_PARTS.map((part) => (
              <button
                key={part.kind}
                type="button"
                onPointerDown={(event) => startPaletteDrag(part, event)}
                disabled={readOnly}
                title={part.description + '。拖到线上'}
                className="flex h-7 shrink-0 cursor-grab items-center gap-1 rounded-btn px-1.5 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink active:cursor-grabbing disabled:cursor-not-allowed disabled:opacity-35"
              >
                <PaletteIcon kind={part.kind} />
                <span>{part.title}</span>
              </button>
            ))}
          </div>

          <div className="relative shrink-0 px-4 pb-2 pt-1.5">
            {proposal ? (
              <div className="flex min-h-[56px] flex-col justify-center gap-1" data-kind="flow-proposal">
                <div className="flex min-w-0 items-center gap-2">
                  <span className="grid size-6 shrink-0 place-items-center rounded-full bg-ink brand-type text-1 font-extrabold text-content">K</span>
                  <b className="shrink-0 text-2 font-semibold text-ink">Kind 的修改</b>
                  <span className="min-w-0 flex-1 truncate text-2 text-ink-2" title={proposal.said}>{proposal.summary}</span>
                  <span className="flex shrink-0 items-center gap-2 brand-type text-2 font-semibold">
                    <span className="text-done">+{proposal.counts.add}<span className="ml-0.5 font-sans text-1 font-normal">新加</span></span>
                    <span className="text-fail">−{proposal.counts.del}<span className="ml-0.5 font-sans text-1 font-normal">去掉</span></span>
                    <span className="text-run">~{proposal.counts.chg}<span className="ml-0.5 font-sans text-1 font-normal">改了</span></span>
                  </span>
                  <button type="button" onClick={() => void rejectProposal()} disabled={busy} className={secondaryButton} data-kind="flow-proposal-reject">不要</button>
                  <button type="button" onClick={() => void acceptProposal()} disabled={busy} className={primaryButton} data-kind="flow-proposal-accept">
                    接受，存为 v{flow.version + 1}
                  </button>
                </div>
                <div className="min-w-0 truncate pl-8 text-1 text-ink-3">{proposal.summary} · 看提议时只读；接受才存新版本</div>
              </div>
            ) : (
              <div className="flex min-h-[32px] items-center gap-1.5 text-1 text-ink-3" data-kind="flow-kind-hint">
                <Sparkles className="size-3.5 shrink-0 text-run" />
                {selectedNode ? (
                  <span>指着「{selectedNode.name}」：点右上角「Kind」说这一站怎么改。</span>
                ) : (
                  <span>改流程跟右上角「Kind」说；先在图上点一站，就是指着它说。</span>
                )}
                <span>改动用绿加 / 红去 / 蓝改标在图上，你接受了才存。</span>
              </div>
            )}
          </div>

          <div className="min-h-0 flex-1">
            <FlowCanvas
              ref={canvasRef}
              flow={displayFlow}
              focusLine={focusLine}
              instance={activeInstance}
              selectedIds={proposal ? [] : selectedIds}
              readOnly={readOnly}
              layoutAnimating={layoutAnimating}
              minimap={minimap}
              paletteDrag={paletteDrag}
              fitToken={fitToken}
              onMinimapChange={setMinimap}
              onSelectionChange={(ids) => setSelectedIds((prev) => (prev.length === ids.length && prev.every((id, index) => id === ids[index]) ? prev : ids))}
              onMoveNode={(id, position) => {
                if (readOnly) return;
                setFlow((prev) => (prev ? { ...prev, nodes: prev.nodes.map((node) => (node.id === id ? { ...node, position } : node)) } : prev));
              }}
              onMoveStart={() => {
                if (!readOnly) pushUndo();
              }}
              onMoveEnd={() => {
                window.setTimeout(() => {
                  if (flowRef.current) writePositions(flowRef.current.id, flowRef.current.nodes);
                }, 30);
              }}
              onConnectNodes={onConnectNodes}
              onRejectConnection={showNotice}
              onDropPart={dropPart}
            />
          </div>

          <IssuesPanel
            errors={errors}
            infos={infos}
            fixable={!readOnly}
            preview={Boolean(proposal)}
            instance={tab === 'instance'}
            onSelect={(ref) => {
              if (displayFlow.nodes.some((node) => node.id === ref)) {
                setSelectedIds([ref]);
                setTab('flow');
              }
            }}
            onFix={applyIssue}
            onFixAll={applyAll}
            onAck={applyIssue}
            onReplaceRole={(roleId) => {
              setRoleFrom(roleId);
              setRoleTo('');
              setActionError(null);
              setRoleOpen(true);
            }}
          />
        </div>

        <FlowInspector
          flow={displayFlow}
          selectedIds={selectedIds}
          preview={Boolean(proposal)}
          readOnly={readOnly}
          archived={Boolean(flow.archived)}
          instance={activeInstance}
          onPatchFlowName={(name) => editFlow((target) => { target.name = name; }, true)}
          onPointToKind={() => go('kind')}
          onClose={() => setSelectedIds([])}
          onSelect={(id) => setSelectedIds(id ? [id] : [])}
          onSetNodeKind={(id, kind) => editFlow((target) => {
            const node = target.nodes.find((item) => item.id === id);
            if (node) node.kind = kind;
          })}
          onEditFlow={(fn, typing) => editFlow(fn, Boolean(typing))}
          onDeleteNode={(id) => deleteNodes([id])}
          onDeleteNodes={deleteNodes}
          nextRuns={checked?.nextRuns ?? {}}
        />
      </div>

      <NewFlowDialog open={newOpen} onOpenChange={setNewOpen} onCreated={(id) => go('flow:' + id)} />
      <ConfirmFlowDialog
        open={saveOpen}
        onOpenChange={setSaveOpen}
        title="保存为新版本"
        brief="点了才写；写的是这一整张图。"
        facts={saveFacts}
        confirmLabel={'保存为 v' + (flow.version + 1)}
        busy={busy}
        error={actionError}
        onConfirm={() => void confirmSave()}
      />
      <ConfirmFlowDialog
        open={archiveOpen}
        onOpenChange={setArchiveOpen}
        title={flow.archived ? '恢复这个流程' : '归档这个流程'}
        brief={flow.archived ? '恢复后可以接着改，也可以再拿去用。' : '归档不删版本链；在跑的东西不受影响。'}
        facts={archiveFacts}
        confirmLabel={flow.archived ? '恢复' : '归档'}
        busy={busy}
        error={actionError}
        onConfirm={() => void confirmArchive()}
      />
      <ConfirmFlowDialog
        open={fixOpen}
        onOpenChange={setFixOpen}
        title="按建议补上"
        brief="程序按十三条检查的补法补，补完存成一个新版本；补不了的留下来告诉你。"
        facts={fixFacts}
        confirmLabel="补上并存为新版本"
        busy={busy}
        error={actionError}
        onConfirm={() => void confirmFixes()}
      />
      {roleOpen ? (
        <div className="fixed inset-0 z-40 grid place-items-center bg-ink/20" onClick={() => setRoleOpen(false)}>
          <div className="w-[420px] rounded-card border border-line bg-content p-4 shadow-[var(--shadow-pop)]" onClick={(event) => event.stopPropagation()}>
            <div className="text-3 font-semibold text-ink">换角色</div>
            <label className="mt-3 block text-2 text-ink-2">
              把哪个角色换掉
              <select className="mt-1 h-8 w-full rounded-btn border border-line-2 bg-content px-2" value={roleFrom} onChange={(event) => setRoleFrom(event.target.value)}>
                {roleOptions.map((role) => (
                  <option key={role.id} value={role.id}>{role.name}</option>
                ))}
              </select>
            </label>
            <label className="mt-2 block text-2 text-ink-2">
              换成
              <select className="mt-1 h-8 w-full rounded-btn border border-line-2 bg-content px-2" value={roleTo} onChange={(event) => setRoleTo(event.target.value)}>
                <option value="">选一个在职的角色</option>
                {targetRoleOptions.map((role) => (
                  <option key={role.id} value={role.id}>{role.name}</option>
                ))}
              </select>
            </label>
            {actionError ? <p className="mt-2 text-2 text-fail">{actionError}</p> : null}
            <div className="mt-4 flex justify-end gap-2">
              <button type="button" className={secondaryButton} onClick={() => setRoleOpen(false)} disabled={busy}>暂不</button>
              <button type="button" className={primaryButton} onClick={() => void confirmRole()} disabled={busy || !roleTo || roleTo === roleFrom}>
                {busy ? '正在写…' : '换角色并存为新版本'}
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {paletteDrag ? createPortal(
        <div className="pointer-events-none fixed z-[120] flex items-center gap-1.5 rounded-card border border-line-2 bg-raised px-2 py-1 text-2 font-semibold text-ink shadow-[var(--shadow-pop)]" style={{ left: paletteDrag.x + 14, top: paletteDrag.y + 12 }}>
          <PaletteIcon kind={paletteDrag.part} />
          {paletteDrag.title}
        </div>,
        document.body,
      ) : null}

      {notice ? (
        <div role="status" className="pointer-events-none absolute bottom-3 left-1/2 z-40 max-w-[calc(100%-32px)] -translate-x-1/2 rounded-btn bg-ink px-3 py-1.5 text-2 text-content shadow-[var(--shadow-pop)]">
          {notice}
        </div>
      ) : null}
    </div>
  );
}

function IssuesPanel(props: {
  errors: FlowCheckIssueView[];
  infos: FlowCheckIssueView[];
  fixable: boolean;
  preview: boolean;
  /** 实例态只读：检查通过也只说能看，不说能保存/用。 */
  instance?: boolean;
  onSelect: (ref: string) => void;
  onFix: (issue: FlowCheckIssueView) => void;
  onFixAll: () => void;
  onAck: (issue: FlowCheckIssueView) => void;
  /** 「那一步没人」的修法是打开换角色，不是自动改图。 */
  onReplaceRole: (roleId: string) => void;
}) {
  const { errors, infos, fixable, preview, instance, onSelect, onFix, onFixAll, onAck, onReplaceRole } =
    props;
  if (!errors.length && !infos.length) {
    return (
      <div className="flex h-8 shrink-0 items-center gap-1.5 border-t border-line px-4 text-2 text-ink-2" data-kind="flow-issues">
        <Check className="size-3.5 text-done" />
        {preview
          ? '检查都过了；接受后会存为新版本'
          : instance
            ? '检查都过了；实例态只读'
            : '检查都过了，可以保存，也可以用流程'}
      </div>
    );
  }
  return (
    <div className="shrink-0 border-t border-line px-4 py-1.5" data-kind="flow-issues">
      {errors.length ? (
        <div className="flex items-center gap-2">
          <b className="shrink-0 text-2 font-semibold text-fail">要补的 {errors.length} 处</b>
          {fixable && errors.some((issue) => issue.fixedGraph) ? (
            <button type="button" onClick={onFixAll} className="text-1 font-semibold text-run hover:underline" data-kind="flow-fix-all">
              能补的都补上
            </button>
          ) : null}
          <span className="text-1 text-ink-3">逐条点「补」；补完才能保存、用流程</span>
        </div>
      ) : null}
      <div className="max-h-[88px] overflow-y-auto pt-1">
        {errors.map((issue) => (
          <div key={issue.id} className="group flex items-center gap-2 py-0.5">
            <i className="size-[7px] shrink-0 rounded-full bg-fail" />
            <button type="button" onClick={() => onSelect(issue.refId)} className="min-w-0 flex-1 truncate text-left text-2 text-ink-2 hover:text-ink" title={issue.message}>
              {issue.message}
            </button>
            {fixable && (issue.fixedGraph || issue.action) ? (
              <button
                type="button"
                data-kind="flow-issue-fix"
                onClick={() => (issue.action ? onReplaceRole(issue.action.roleId) : onFix(issue))}
                className="shrink-0 text-1 font-semibold text-run hover:underline"
              >
                {issue.fixLabel}
              </button>
            ) : null}
          </div>
        ))}
        {infos.map((issue) => (
          <div key={issue.id} className="group flex items-center gap-2 py-0.5">
            <i className="size-[7px] shrink-0 rounded-full bg-wait" />
            <button type="button" onClick={() => onSelect(issue.refId)} className="min-w-0 flex-1 truncate text-left text-2 text-ink-2 hover:text-ink" title={issue.message}>
              {issue.message}
            </button>
            {fixable ? (
              <button type="button" onClick={() => onAck(issue)} className="shrink-0 text-1 font-semibold text-run hover:underline">
                知道了
              </button>
            ) : null}
          </div>
        ))}
      </div>
    </div>
  );
}

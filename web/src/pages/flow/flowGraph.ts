/**
 * 流程图上的动作：连线、插入、删除、改名、排版、位置存取、改图预览。
 *
 * 检查、能做成的事和线路重算都在 Rust 一处（flow-check）；这里只做页面上的图操作，
 * 不复制检查规则，也不从图上另算「能做成的事」。
 */

import type {
  Flow,
  FlowDod,
  FlowEdge,
  FlowGraph,
  FlowIn,
  FlowJoinMode,
  FlowLine,
  FlowNode,
  FlowNodeKind,
  FlowOut,
  FlowOutcome,
  FlowPoint,
  FlowRef,
  FlowSchedule,
  FlowVar,
  PalettePart,
} from './flowTypes';
import { JOIN_LABEL } from './flowTypes';
import { getElk } from '@/lib/elk';

export const NODE_W = 210;
export const NODE_H = 96;
export const GRID = 16;

const STATION_LIKE: ReadonlySet<FlowNodeKind> = new Set(['station', 'stack']);
const TERMINAL_LIKE: ReadonlySet<FlowNodeKind> = new Set(['start', 'end', 'join']);

let seq = 0;

export function nextId(prefix: string): string {
  seq += 1;
  return prefix + '-' + Date.now().toString(36) + '-' + seq.toString(36);
}

export function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T;
}

export function cloneFlow(flow: Flow): Flow {
  return clone(flow);
}

export function lineById(flow: Flow, lineId: string): FlowLine | undefined {
  return flow.lines.find((line) => line.id === lineId);
}

export function lineColor(flow: Flow, lineId: string): string {
  return lineById(flow, lineId)?.color ?? 'var(--ink-2)';
}

export function primaryColor(flow: Flow, node: FlowNode): string {
  return lineColor(flow, node.lines[0] ?? flow.lines[0]?.id ?? '');
}

export function isStationLike(kind: FlowNodeKind): boolean {
  return STATION_LIKE.has(kind);
}

export function isShared(flow: Flow, node: FlowNode): boolean {
  return node.lines.filter((id) => flow.lines.some((line) => line.id === id)).length > 1;
}

export function nodeCenter(node: FlowNode): FlowPoint {
  return { x: node.position.x + NODE_W / 2, y: node.position.y + NODE_H / 2 };
}

export function snapToGrid(value: number): number {
  return Math.round(value / GRID) * GRID;
}

export function nodeSnapshot(flow: Flow): FlowGraph {
  return { nodes: clone(flow.nodes), edges: clone(flow.edges) };
}

function outgoing(flow: Flow, nodeId: string): FlowEdge[] {
  return flow.edges.filter((edge) => edge.source === nodeId);
}

function incoming(flow: Flow, nodeId: string): FlowEdge[] {
  return flow.edges.filter((edge) => edge.target === nodeId);
}

export function nodeMap(flow: Flow): Map<string, FlowNode> {
  return new Map(flow.nodes.map((node) => [node.id, node]));
}

export function createNode(part: PalettePart['kind'], position: FlowPoint, lineId: string): FlowNode {
  const base = { id: nextId('n'), lines: [lineId], position: { x: snapToGrid(position.x), y: snapToGrid(position.y) } };
  switch (part) {
    case 'user':
      return makeAsk(base);
    case 'stack':
      return {
        ...base,
        kind: 'stack',
        name: '逐条做',
        fan: '每条一遍',
        limit: { max: 100, parallel: 10 },
        onFail: 'stop',
        who: [],
        skills: [],
        recv: '',
        give: '',
        ins: [],
        outs: [],
        dod: [],
      };
    case 'gate':
      return {
        ...base,
        kind: 'gate',
        name: '审读门',
        members: ['reviewer'],
        rule: '全部通过',
        recv: '',
        give: '过审的结果',
        ins: [],
        outs: [{ name: '过审的结果', desc: '都过了的那一份' }],
        outcomes: [{ id: 'fail', label: '没过', when: '按「全部通过」算，有人没过', max: 3 }],
        dod: [],
      };
    case 'pool':
      return {
        ...base,
        kind: 'pool',
        name: '池',
        note: '上游攒着，下游按自己的节奏来取。',
        recv: '',
        give: '',
      };
    case 'join':
      return { ...base, kind: 'join', name: '汇合', join: 'all', recv: '', give: '' };
    case 'station':
    default:
      return {
        ...base,
        kind: 'station',
        name: '新的一站',
        who: [],
        skills: [],
        recv: '',
        give: '',
        ins: [],
        outs: [],
        dod: [],
      };
  }
}

/** 等你确认：默认「批准 / 退回」两个按钮，超时 3 天。第一个按钮走主线。 */
export function makeAsk(base: Pick<FlowNode, 'id' | 'lines' | 'position'>, show = ''): FlowNode {
  return {
    ...base,
    kind: 'ask',
    name: '等你确认',
    who: ['你'],
    give: '你的决定',
    ask: { show, fields: [], days: 3 },
    outcomes: [
      { id: 'b-ok', label: '批准', when: '' },
      { id: 'b-back', label: '退回', when: '' },
    ],
    outs: [{ name: '你的决定', desc: '点了哪个按钮' }],
  };
}

export interface UpstreamOut {
  node: FlowNode;
  out: FlowOut;
}

function varsAsOuts(node: FlowNode): FlowOut[] {
  return (node.vars ?? []).map((item) => ({ name: item.name, desc: item.type + (item.required ? '，必填' : ''), list: item.type === '列表' }));
}

export function outsOf(node: FlowNode): FlowOut[] {
  return node.kind === 'start' ? varsAsOuts(node) : (node.outs ?? []);
}

/** 上游能引用的输出：走主线和按钮的线往回找，不走回头线；近的在前。 */
export function upstreamOuts(flow: Flow, nodeId: string): UpstreamOut[] {
  const back = new Set(flow.edges.filter((edge) => isBackEdge(flow, edge)).map((edge) => edge.id));
  const seen = new Set<string>([nodeId]);
  const order: string[] = [];
  let frontier = [nodeId];
  while (frontier.length) {
    const nextFrontier: string[] = [];
    for (const id of frontier) {
      for (const edge of flow.edges) {
        if (edge.target !== id || back.has(edge.id) || seen.has(edge.source)) continue;
        seen.add(edge.source);
        order.push(edge.source);
        nextFrontier.push(edge.source);
      }
    }
    frontier = nextFrontier;
  }
  const out: UpstreamOut[] = [];
  for (const id of order) {
    const node = flow.nodes.find((item) => item.id === id);
    if (node) for (const item of outsOf(node)) out.push({ node, out: item });
  }
  return out;
}

export function refExists(flow: Flow, ref: FlowRef): boolean {
  const node = flow.nodes.find((item) => item.id === ref.node);
  return !!node && outsOf(node).some((out) => out.name === ref.out);
}

export function refText(flow: Flow, ref: FlowRef): string {
  const node = flow.nodes.find((item) => item.id === ref.node);
  return (node?.name ?? '?') + '.' + ref.out;
}

/** 回头线：某个结果连回上游。要设最多几次。 */
export function isBackEdge(flow: Flow, edge: FlowEdge): boolean {
  if (!edge.outcome) return false;
  const source = flow.nodes.find((node) => node.id === edge.source);
  const outcome = source?.outcomes?.find((item) => item.id === edge.outcome);
  if (outcome?.max) return true;
  const main = flow.edges.filter((item) => !item.outcome);
  const seen = new Set<string>();
  const stack = [edge.target];
  while (stack.length) {
    const id = stack.pop();
    if (!id || seen.has(id)) continue;
    if (id === edge.source) return true;
    seen.add(id);
    for (const item of main) if (item.source === id) stack.push(item.target);
  }
  return false;
}

export const TIMEOUT = '__timeout';

export function outcomeTarget(flow: Flow, nodeId: string, outcomeId: string): string | null {
  return flow.edges.find((edge) => edge.source === nodeId && edge.outcome === outcomeId)?.target ?? null;
}

export function mainTargets(flow: Flow, nodeId: string): FlowNode[] {
  return flow.edges
    .filter((edge) => edge.source === nodeId && !edge.outcome)
    .map((edge) => flow.nodes.find((node) => node.id === edge.target))
    .filter((node): node is FlowNode => !!node);
}

export function setOutcomeTarget(flow: Flow, nodeId: string, outcomeId: string, target: string | null): void {
  flow.edges = flow.edges.filter((edge) => !(edge.source === nodeId && edge.outcome === outcomeId));
  if (!target) return;
  const source = flow.nodes.find((node) => node.id === nodeId);
  const to = flow.nodes.find((node) => node.id === target);
  if (!source || !to) return;
  const lineId = adjacentLine(source, to);
  flow.edges.push({ id: nextId('e'), source: nodeId, target, lineId, outcome: outcomeId });
  ensureLine(flow, target, lineId);
}

export function removeOutcome(flow: Flow, nodeId: string, outcomeId: string): void {
  const node = flow.nodes.find((item) => item.id === nodeId);
  if (node?.outcomes) node.outcomes = node.outcomes.filter((item) => item.id !== outcomeId);
  flow.edges = flow.edges.filter((edge) => !(edge.source === nodeId && edge.outcome === outcomeId));
}

export function renameOut(flow: Flow, nodeId: string, from: string, to: string): void {
  const fix = (ref?: FlowRef): void => {
    if (ref && ref.node === nodeId && ref.out === from) ref.out = to;
  };
  for (const node of flow.nodes) {
    for (const item of node.ins ?? []) fix(item.ref);
    for (const item of node.result ?? []) fix(item.ref);
    fix(node.over);
  }
}

export function usersOfOut(flow: Flow, nodeId: string, name: string): FlowNode[] {
  const hit = (ref?: FlowRef): boolean => !!ref && ref.node === nodeId && ref.out === name;
  return flow.nodes.filter((node) => (node.ins ?? []).some((item) => hit(item.ref)) || (node.result ?? []).some((item) => hit(item.ref)) || hit(node.over));
}

export function kindOutcomeSuggestions(node: FlowNode): FlowOutcome[] {
  const has = new Set((node.outcomes ?? []).map((item) => item.label));
  const pool: Omit<FlowOutcome, 'id'>[] =
    node.kind === 'gate'
      ? [
          { label: '没过', when: '按规则算，有人没过', max: 3 },
          { label: '意见打架', when: '几个人的结论互相矛盾，按规则判不了' },
        ]
      : node.kind === 'stack'
        ? [
            { label: '一大半没做成', when: '超过一半的份数走了「其他」' },
            { label: '上游给的是空的', when: '要展开的列表一条都没有' },
          ]
        : [
            { label: '材料不够', when: '收到的输入撑不起这一步要交的东西' },
            { label: '要你拿主意', when: '有两个说得通的做法，选哪个会影响后面' },
            { label: '上游给错了', when: '收到的东西和这一步要的对不上' },
          ];
  return pool.filter((item) => !has.has(item.label)).slice(0, 2).map((item) => ({ ...item, id: nextId('o'), by: 'kind' }));
}

export function insertNodeOnEdge(flow: Flow, edgeId: string, node: FlowNode): Flow {
  const next = cloneFlow(flow);
  const index = next.edges.findIndex((edge) => edge.id === edgeId);
  if (index < 0) {
    next.nodes.push(node);
    return next;
  }
  const edge = next.edges[index];
  const source = next.nodes.find((item) => item.id === edge.source);
  const target = next.nodes.find((item) => item.id === edge.target);
  if (source && target && Math.abs(source.position.y - target.position.y) < 1) {
    const oldPosition = { ...target.position };
    const downstream = forwardSet(next, target.id);
    for (const item of next.nodes) {
      if (downstream.has(item.id)) {
        item.position = { ...item.position, x: item.position.x + NODE_W + 72 };
      }
    }
    node.position = oldPosition;
  }
  next.edges.splice(index, 1);
  next.nodes.push(node);
  const first: FlowEdge = { id: nextId('e'), source: edge.source, target: node.id, lineId: edge.lineId };
  if (edge.outcome) first.outcome = edge.outcome;
  if (edge.lineIds) first.lineIds = edge.lineIds;
  next.edges.push(first);
  next.edges.push({ id: nextId('e'), source: node.id, target: edge.target, lineId: edge.lineId, ...(edge.lineIds ? { lineIds: edge.lineIds } : {}) });
  ensureLine(next, edge.source, edge.lineId);
  ensureLine(next, edge.target, edge.lineId);
  return next;
}

export function removeNode(flow: Flow, nodeId: string): Flow {
  const next = cloneFlow(flow);
  next.nodes = next.nodes.filter((node) => node.id !== nodeId);
  next.edges = next.edges.filter((edge) => edge.source !== nodeId && edge.target !== nodeId);
  return next;
}

export function removeEdge(flow: Flow, edgeId: string): Flow {
  const next = cloneFlow(flow);
  next.edges = next.edges.filter((edge) => edge.id !== edgeId);
  return next;
}

export function ensureLine(flow: Flow, nodeId: string, lineId: string): void {
  const node = flow.nodes.find((item) => item.id === nodeId);
  if (node && !node.lines.includes(lineId)) node.lines = [...node.lines, lineId];
}

export function adjacentLine(source: FlowNode, target: FlowNode): string {
  const common = source.lines.find((id) => target.lines.includes(id));
  return common ?? source.lines[0] ?? target.lines[0] ?? 's1';
}

export interface ConnectCheck {
  ok: boolean;
  reason?: string;
}

function pathExists(flow: Flow, from: string, to: string): boolean {
  if (from === to) return true;
  const seen = new Set<string>();
  const stack = [from];
  while (stack.length) {
    const id = stack.pop();
    if (!id || seen.has(id)) continue;
    seen.add(id);
    for (const edge of flow.edges) {
      if (edge.source !== id) continue;
      if (edge.target === to) return true;
      stack.push(edge.target);
    }
  }
  return false;
}

export function canConnect(flow: Flow, sourceId: string, targetId: string): ConnectCheck {
  const source = flow.nodes.find((node) => node.id === sourceId);
  const target = flow.nodes.find((node) => node.id === targetId);
  if (!source || !target) return { ok: false, reason: '找不到这两个站。' };
  if (sourceId === targetId) return { ok: false, reason: '一站不能连到自己。' };
  if (source.kind === 'end') return { ok: false, reason: '终点后面不能再接站。' };
  if (target.kind === 'start') return { ok: false, reason: '起点前面不能再接站。' };
  if (flow.edges.some((edge) => edge.source === sourceId && edge.target === targetId)) {
    return { ok: false, reason: '这两个站已经连过了。' };
  }
  if (source.kind === 'start' && outgoing(flow, sourceId).length > 0) {
    return { ok: false, reason: '起点只连一条线出去。' };
  }
  if (target.kind === 'end' && incoming(flow, targetId).length > 0) {
    return { ok: false, reason: '终点只接一条线进来；要合流先放一个汇合。' };
  }
  if (source.kind === 'pool' && outgoing(flow, sourceId).length > 0) {
    return { ok: false, reason: '池只设一个出口。' };
  }
  if (target.kind === 'pool' && incoming(flow, targetId).length > 0) {
    return { ok: false, reason: '池只设一个入口。' };
  }
  if (source.kind === 'pool' && !isStationLike(target.kind)) {
    return { ok: false, reason: '池只能放在两站之间：上游放、下游取。' };
  }
  if (target.kind === 'pool' && !isStationLike(source.kind)) {
    return { ok: false, reason: '池只能放在两站之间：上游放、下游取。' };
  }
  if (target.kind === 'pool' && source.kind === 'pool') {
    return { ok: false, reason: '池不能直接接池。' };
  }
  if (pathExists(flow, targetId, sourceId)) {
    return { ok: false, reason: '除了「循环到满意」的站，不能成环。' };
  }
  return { ok: true };
}

export function connectNodes(flow: Flow, sourceId: string, targetId: string): Flow {
  const next = cloneFlow(flow);
  const source = next.nodes.find((node) => node.id === sourceId);
  const target = next.nodes.find((node) => node.id === targetId);
  if (!source || !target) return next;
  const lineId = adjacentLine(source, target);
  next.edges.push({ id: nextId('e'), source: sourceId, target: targetId, lineId });
  ensureLine(next, sourceId, lineId);
  ensureLine(next, targetId, lineId);
  return next;
}

function forwardSet(flow: Flow, from: string): Set<string> {
  const out = new Set<string>();
  const stack = [from];
  while (stack.length) {
    const id = stack.pop();
    if (!id || out.has(id)) continue;
    out.add(id);
    for (const edge of flow.edges) {
      if (edge.source === id) stack.push(edge.target);
    }
  }
  return out;
}

export async function layoutFlow(flow: Flow): Promise<Record<string, FlowPoint>> {
  const ids = new Set(flow.nodes.map((node) => node.id));
  const graph = {
    id: 'root',
    layoutOptions: {
      'elk.algorithm': 'layered',
      'elk.direction': 'RIGHT',
      'elk.layered.spacing.nodeNodeBetweenLayers': '72',
      'elk.spacing.nodeNode': '26',
      'elk.layered.nodePlacement.strategy': 'BRANDES_KOEPF',
      'elk.layered.crossingMinimization.strategy': 'LAYER_SWEEP',
      'elk.edgeRouting': 'ORTHOGONAL',
      'elk.padding': '[top=32,left=16,bottom=32,right=16]',
    },
    children: flow.nodes.map((node) => ({
      id: node.id,
      width: NODE_W,
      height: NODE_H,
    })),
    edges: flow.edges
      .filter((edge) => ids.has(edge.source) && ids.has(edge.target))
      .map((edge) => ({ id: edge.id, sources: [edge.source], targets: [edge.target] })),
  };
  const engine = await getElk();
  const result = await engine.layout(graph);
  const positions: Record<string, FlowPoint> = {};
  for (const child of result.children ?? []) {
    positions[child.id] = {
      x: snapToGrid(child.x ?? 0),
      y: snapToGrid(child.y ?? 0),
    };
  }
  return positions;
}

/* ───────────────────────── 位置存取 ───────────────────────── */

const STORAGE_PREFIX = 'aios-v14-flow-pos2:';

export function positionsKey(flowId: string): string {
  return STORAGE_PREFIX + flowId;
}

export function readPositions(flowId: string): Record<string, FlowPoint> | null {
  if (typeof window === 'undefined') return null;
  try {
    const raw = window.localStorage.getItem(positionsKey(flowId));
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== 'object') return null;
    const out: Record<string, FlowPoint> = {};
    for (const [id, value] of Object.entries(parsed)) {
      if (!value || typeof value !== 'object') continue;
      const point = value as { x?: unknown; y?: unknown };
      if (typeof point.x !== 'number' || typeof point.y !== 'number') continue;
      if (!Number.isFinite(point.x) || !Number.isFinite(point.y)) continue;
      out[id] = { x: point.x, y: point.y };
    }
    return Object.keys(out).length ? out : null;
  } catch {
    return null;
  }
}

export function writePositions(flowId: string, nodes: FlowNode[]): void {
  if (typeof window === 'undefined') return;
  try {
    const data: Record<string, FlowPoint> = {};
    for (const node of nodes) data[node.id] = { x: node.position.x, y: node.position.y };
    window.localStorage.setItem(positionsKey(flowId), JSON.stringify(data));
  } catch {
    // 存不进去就算了，下次打开用整理后的位置。
  }
}

/* ───────────────────────── 边的几何（拖动命中用） ───────────────────────── */

export interface EdgeLine {
  edge: FlowEdge;
  points: FlowPoint[];
}

export function flowEdgePath(sx: number, sy: number, tx: number, ty: number): string {
  const dx = Math.max(24, (tx - sx) * 0.5);
  return 'M' + sx + ',' + sy + ' C' + (sx + dx) + ',' + sy + ' ' + (tx - dx) + ',' + ty + ' ' + tx + ',' + ty;
}

function curvePoints(sx: number, sy: number, tx: number, ty: number): FlowPoint[] {
  const dx = Math.max(24, (tx - sx) * 0.5);
  const out: FlowPoint[] = [];
  for (let i = 0; i <= 12; i += 1) {
    const t = i / 12;
    const u = 1 - t;
    out.push({
      x: u * u * u * sx + 3 * u * u * t * (sx + dx) + 3 * u * t * t * (tx - dx) + t * t * t * tx,
      y: u * u * u * sy + 3 * u * u * t * sy + 3 * u * t * t * ty + t * t * t * ty,
    });
  }
  return out;
}

export function edgeLines(flow: Flow): EdgeLine[] {
  const map = nodeMap(flow);
  const list: EdgeLine[] = [];
  for (const edge of flow.edges) {
    const source = map.get(edge.source);
    const target = map.get(edge.target);
    if (!source || !target) continue;
    const lineIndex = Math.max(0, flow.lines.findIndex((line) => line.id === edge.lineId));
    const laneOffset = flow.lines.length > 1 ? (lineIndex - (flow.lines.length - 1) / 2) * 6 : 0;
    const sx = source.position.x + NODE_W;
    const sy = source.position.y + NODE_H / 2 + laneOffset;
    const tx = target.position.x;
    const ty = target.position.y + NODE_H / 2 + laneOffset;
    const points = curvePoints(sx, sy, tx, ty);
    list.push({ edge, points });
  }
  return list;
}

function pointSegmentDistance(point: FlowPoint, a: FlowPoint, b: FlowPoint): number {
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  if (dx === 0 && dy === 0) return Math.hypot(point.x - a.x, point.y - a.y);
  const t = Math.max(0, Math.min(1, ((point.x - a.x) * dx + (point.y - a.y) * dy) / (dx * dx + dy * dy)));
  return Math.hypot(point.x - (a.x + t * dx), point.y - (a.y + t * dy));
}

export function distanceToEdge(point: FlowPoint, line: EdgeLine): number {
  let best = Number.POSITIVE_INFINITY;
  for (let i = 0; i < line.points.length - 1; i += 1) {
    best = Math.min(best, pointSegmentDistance(point, line.points[i], line.points[i + 1]));
  }
  return best;
}

export function projectOnEdge(point: FlowPoint, line: EdgeLine): FlowPoint {
  let best = line.points[0];
  let bestDistance = Number.POSITIVE_INFINITY;
  for (let i = 0; i < line.points.length - 1; i += 1) {
    const a = line.points[i];
    const b = line.points[i + 1];
    const dx = b.x - a.x;
    const dy = b.y - a.y;
    const length = dx * dx + dy * dy;
    const t = length === 0 ? 0 : Math.max(0, Math.min(1, ((point.x - a.x) * dx + (point.y - a.y) * dy) / length));
    const candidate = { x: a.x + t * dx, y: a.y + t * dy };
    const distance = Math.hypot(point.x - candidate.x, point.y - candidate.y);
    if (distance < bestDistance) {
      bestDistance = distance;
      best = candidate;
    }
  }
  return best;
}

export function canDropOnEdge(flow: Flow, part: PalettePart['kind'], edgeId: string): { ok: boolean; reason?: string } {
  if (part === 'join') return { ok: false, reason: '汇合拖到空白处，再把几支连进来' };
  const edge = flow.edges.find((item) => item.id === edgeId);
  if (!edge) return { ok: false, reason: '没对准线' };
  const source = flow.nodes.find((node) => node.id === edge.source);
  const target = flow.nodes.find((node) => node.id === edge.target);
  if (part === 'pool') {
    if (!source || !target || !isStationLike(source.kind) || !isStationLike(target.kind)) {
      return { ok: false, reason: '池只能放在主线上、两站之间' };
    }
  }
  return { ok: true };
}

export function partNodeKind(part: PalettePart['kind']): FlowNodeKind {
  if (part === 'user') return 'ask';
  if (part === 'stack') return 'stack';
  if (part === 'gate') return 'gate';
  if (part === 'pool') return 'pool';
  if (part === 'join') return 'join';
  return 'station';
}

export function makeDefaultDod(): FlowDod[] {
  return [];
}

export function joinLabel(mode: FlowJoinMode | null | undefined): string {
  return mode ? JOIN_LABEL[mode] : '怎么汇合？';
}

export function nonTerminal(node: FlowNode): boolean {
  return !TERMINAL_LIKE.has(node.kind);
}

/* ───────────────────────── 检查 / 改图预览的排版 ───────────────────────── */

/** 把服务端给的图（没有位置）扣到本地位置上；新节点先放在空白处等「整理」。 */
export function withPositions(nodes: FlowNode[], positions: Record<string, FlowPoint>): FlowNode[] {
  return nodes.map((node, index) => ({
    ...node,
    position: positions[node.id] ?? node.position ?? { x: (index % 6) * (NODE_W + 48), y: Math.floor(index / 6) * (NODE_H + 48) },
  }));
}

/** 改图预览：新加绿、去掉红、改了蓝；位置沿用当前图，新节点放在上游右边。 */
function sameSemanticNode(left: FlowNode, right: FlowNode): boolean {
  return sameValue(normNode(left), normNode(right));
}

function normRef(ref?: FlowRef | null): FlowRef | null {
  return ref ? { node: ref.node, out: ref.out } : null;
}

function normIn(row: FlowIn) {
  return { name: row.name, ref: normRef(row.ref), text: row.text ?? null, by: row.by ?? null };
}

function normOut(row: FlowOut) {
  return { name: row.name, desc: row.desc ?? '', list: row.list ?? false, by: row.by ?? null };
}

function normOutcome(row: FlowOutcome) {
  return {
    id: row.id,
    label: row.label,
    when: row.when ?? '',
    max: row.max ?? null,
    by: row.by ?? null,
  };
}

function normSchedule(schedule?: FlowSchedule | null) {
  if (!schedule) return null;
  return {
    freq: schedule.freq,
    every: schedule.every ?? null,
    time: schedule.time ?? '',
    days: schedule.days ?? [],
    cron: schedule.cron ?? '',
    tz: schedule.tz ?? '',
  };
}

function normVar(row: FlowVar) {
  return {
    name: row.name,
    type: row.type,
    required: row.required ?? false,
    by: row.by ?? null,
    value: row.value ?? null,
  };
}

function normNode(node: FlowNode) {
  return {
    name: node.name ?? '',
    who: node.who ?? [],
    skills: node.skills ?? [],
    recv: node.recv ?? '',
    give: node.give ?? '',
    dod: (node.dod ?? []).map((row) => ({ text: row.text, auto: row.auto ?? false })),
    fan: node.fan ?? '',
    limit: node.limit ?? null,
    rhythm: node.rhythm ?? '',
    note: node.note ?? '',
    user: node.user ?? false,
    ext: node.ext ?? false,
    loop: node.loop ?? null,
    members: node.members ?? [],
    rule: node.rule ?? '',
    fail: node.fail ?? '',
    join: node.join ?? null,
    start: node.start ?? null,
    ins: (node.ins ?? []).map(normIn),
    outs: (node.outs ?? []).map(normOut),
    outcomes: (node.outcomes ?? []).map(normOutcome),
    ask: node.ask
      ? { show: node.ask.show ?? '', fields: (node.ask.fields ?? []).map(normOut), days: node.ask.days ?? 3 }
      : null,
    over: normRef(node.over),
    onFail: node.onFail ?? null,
    goal: node.goal ?? '',
    goalBy: node.goalBy ?? null,
    schedule: normSchedule(node.schedule),
    vars: (node.vars ?? []).map(normVar),
    result: (node.result ?? []).map(normIn),
  };
}

/** JSON 里对象键的顺序不算改动：逐层比，不看键序。 */
function sameValue(left: unknown, right: unknown): boolean {
  if (left === right) return true;
  if (Array.isArray(left) || Array.isArray(right)) {
    if (!Array.isArray(left) || !Array.isArray(right) || left.length !== right.length) return false;
    return left.every((item, index) => sameValue(item, right[index]));
  }
  if (left && right && typeof left === 'object' && typeof right === 'object') {
    const a = left as Record<string, unknown>;
    const b = right as Record<string, unknown>;
    const keys = new Set([...Object.keys(a), ...Object.keys(b)]);
    for (const key of keys) if (!sameValue(a[key], b[key])) return false;
    return true;
  }
  return false;
}

export function diffPreview(current: Flow, proposedNodes: FlowNode[], proposedEdges: FlowEdge[]): Flow {
  const before = new Map(current.nodes.map((node) => [node.id, node]));
  const afterIds = new Set(proposedNodes.map((node) => node.id));
  const nodes: FlowNode[] = proposedNodes.map((node) => {
    const old = before.get(node.id);
    let diff: FlowNode['diff'];
    if (!old) diff = 'add';
    else if (sameSemanticNode(old, node)) diff = undefined;
    else diff = 'chg';
    const position = old?.position ?? { x: 0, y: 0 };
    return { ...node, position, diff };
  });
  for (const node of current.nodes) {
    if (!afterIds.has(node.id)) nodes.push({ ...node, diff: 'del' });
  }
  const beforeEdges = new Map(current.edges.map((edge) => [edge.id, edge]));
  const afterEdgeIds = new Set(proposedEdges.map((edge) => edge.id));
  const edges: FlowEdge[] = proposedEdges.map((edge) => ({
    ...edge,
    diff: beforeEdges.has(edge.id) ? undefined : 'add',
  }));
  for (const edge of current.edges) {
    if (!afterEdgeIds.has(edge.id)) edges.push({ ...edge, diff: 'del' });
  }
  // 新节点放在它下游/上游旁边，至少不叠在一起。
  for (const node of nodes) {
    if (node.diff !== 'add') continue;
    const edge = edges.find((item) => item.target === node.id) ?? edges.find((item) => item.source === node.id);
    const anchor = edge && before.get(edge.target === node.id ? edge.source : edge.target);
    node.position = anchor
      ? { x: snapToGrid(anchor.position.x + (edge?.target === node.id ? 0 : NODE_W + 72)), y: snapToGrid(anchor.position.y) }
      : { x: snapToGrid(nodes.length * 16), y: 0 };
  }
  return { ...current, nodes, edges };
}

/** 服务端图 → 页面 Flow（位置由调用方扣）。 */
export function flowFromGraph(
  graph: { lines: FlowLine[]; nodes: FlowNode[]; edges: FlowEdge[] },
  base: Partial<Flow> = {},
): Flow {
  return {
    id: base.id ?? '',
    name: base.name ?? '',
    version: base.version ?? 0,
    draft: base.draft,
    archived: base.archived,
    source: base.source ?? '',
    used: 0,
    lines: graph.lines,
    nodes: graph.nodes,
    edges: graph.edges,
    versions: base.versions ?? [],
    instances: [],
  };
}

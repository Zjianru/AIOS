import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from 'react';
import type { ForwardedRef } from 'react';
import {
  Background,
  BaseEdge,
  ConnectionLineType,
  ConnectionMode,
  Handle,
  MiniMap,
  Panel,
  Position,
  ReactFlow,
  ReactFlowProvider,
  SelectionMode,
  ViewportPortal,
  useReactFlow,
  useViewport,
} from '@xyflow/react';
import type {
  Connection,
  Edge,
  EdgeProps,
  FinalConnectionState,
  Node,
  NodeChange,
  NodeProps,
  NodeSelectionChange,
} from '@xyflow/react';
import { Map as MapIcon, Maximize2 } from 'lucide-react';
import type {
  Flow,
  FlowEdge,
  FlowInstanceState,
  FlowNode,
  FlowPoint,
  PalettePart,
} from './flowTypes';
import { NODE_H, NODE_W, canConnect, canDropOnEdge, distanceToEdge, edgeLines, flowEdgePath, isBackEdge,
  TIMEOUT, lineColor, primaryColor, projectOnEdge, snapToGrid } from './flowGraph';
import type { EdgeLine } from './flowGraph';
import { PartCard } from '@/pages/flow/PartCard';
import { PARTS, faceOfNode } from '@/pages/flow/parts';
import { cn } from '@/lib/utils';

export interface PaletteDragState {
  part: PalettePart['kind'];
  title: string;
  x: number;
  y: number;
}

export interface DropResult {
  ok: boolean;
  reason?: string;
}

export interface FlowCanvasHandle {
  dropPart(part: PalettePart['kind'], clientX: number, clientY: number): DropResult;
  fit(): void;
}

interface FlowCanvasProps {
  flow: Flow;
  /** 头部点了哪件事：只亮它走的路，其余淡下去。 */
  focusLine: string | null;
  instance: { nodeStates?: Record<string, FlowInstanceState> } | null;
  selectedIds: string[];
  readOnly: boolean;
  layoutAnimating: boolean;
  minimap: boolean;
  paletteDrag: PaletteDragState | null;
  fitToken: number;
  onMinimapChange: (value: boolean) => void;
  onSelectionChange: (ids: string[]) => void;
  onMoveNode: (id: string, position: FlowPoint) => void;
  onMoveStart: () => void;
  onMoveEnd: () => void;
  onConnectNodes: (source: string, target: string) => void;
  onRejectConnection: (reason: string) => void;
  onDropPart: (part: PalettePart['kind'], position: FlowPoint, edgeId: string | null) => DropResult;
}

interface FlowLineBadge {
  index: number;
  color: string;
}

interface FlowNodeData extends Record<string, unknown> {
  node: FlowNode;
  /** 只给小地图用：线色认路线，画布上的站形是中性色。 */
  lineColor: string;
  lines: FlowLineBadge[];
  status: FlowInstanceState | null;
  connectable: boolean;
  selected: boolean;
  /** 图例里点了别的线：这条线不在选中的价值流上，淡到 25%。 */
  dimmed: boolean;
  /** 缩得太小：卡上只留图标和名字。 */
  compact: boolean;
}

interface FlowEdgeData extends Record<string, unknown> {
  color: string;
  width: number;
  /** 图例里点了别的线：淡到 25%。 */
  dimmed?: boolean;
  diff?: FlowEdge['diff'];
  sx: number;
  sy: number;
  tx: number;
  ty: number;
  /** 某个结果的线（D126）：虚线，线上写结果名。 */
  outcome?: string;
  /** 回头线（门「没过」退回）：从卡底出、绕到目标卡底进。 */
  back?: boolean;
}

/** 结果线：同一行跨几站时往下弯，免得压在中间的卡上；回头线从两张卡底下绕。 */
function outcomePath(data: FlowEdgeData): { path: string; mid: FlowPoint } {
  const { sx, sy, tx, ty } = data;
  if (data.back) {
    const x1 = sx - NODE_W / 2;
    const y1 = sy + NODE_H / 2;
    const x2 = tx + NODE_W / 2;
    const y2 = ty + NODE_H / 2;
    const dip = Math.max(y1, y2) + 56;
    return { path: `M${x1},${y1} C${x1},${dip} ${x2},${dip} ${x2},${y2}`, mid: { x: (x1 + x2) / 2, y: dip - 14 } };
  }
  const flat = Math.abs(ty - sy) < 40;
  const bow = flat ? Math.min(150, 40 + Math.abs(tx - sx) * 0.14) : 0;
  const dx = Math.max(40, Math.abs(tx - sx) / 3);
  const path = `M${sx},${sy} C${sx + dx},${sy + bow} ${tx - dx},${ty + bow} ${tx},${ty}`;
  return { path, mid: { x: (sx + tx) / 2, y: (sy + ty) / 2 + bow * 0.75 } };
}

type FlowRFNode = Node<FlowNodeData, 'flow'>;
type FlowRFEdge = Edge<FlowEdgeData, 'flow'>;

interface Guides {
  vertical: { x: number; from: number; to: number } | null;
  horizontal: { y: number; from: number; to: number } | null;
}

const EMPTY_GUIDES: Guides = { vertical: null, horizontal: null };

/* ───────────────────────── 节点 ───────────────────────── */

// 卡和工作页任务图同一种（PartCard）。缩到 50% 以下卡上只留图标、份数和名字。
const MIN_ZOOM = 0.2;
const READABLE = 0.5;

function laneOffset(flow: Flow, lineId: string): number {
  if (flow.lines.length <= 1) return 0;
  const index = Math.max(0, flow.lines.findIndex((line) => line.id === lineId));
  return (index - (flow.lines.length - 1) / 2) * 6;
}

const DIFF_TEXT = { add: '新加', del: '去掉', chg: '改了' } as const;
const DIFF_TONE = { add: 'outline-done text-done', del: 'outline-fail text-fail', chg: 'outline-run text-run' } as const;

function FlowNodeView({ data }: NodeProps<FlowRFNode>) {
  const { node, lines, status, connectable, selected, dimmed, compact } = data;
  const diff = node.diff;
  return (
    <div
      className={cn('relative select-none transition-opacity', diff === 'del' && 'opacity-55', dimmed && 'opacity-25')}
      style={{ width: NODE_W, height: NODE_H }}
      title={node.name + ' · ' + PARTS[node.kind].name + '：' + PARTS[node.kind].one}
      data-kind="flow-node"
      data-part={node.kind}
    >
      <PartCard face={faceOfNode(node, status)} compact={compact} write={Boolean(node.ext)} />
      {selected ? <span className="pointer-events-none absolute -inset-[4px] rounded-[calc(var(--r-card)+4px)] outline outline-2 outline-ink" /> : null}
      {diff ? (
        <>
          <span className={cn('pointer-events-none absolute -inset-[4px] rounded-[calc(var(--r-card)+4px)] outline outline-2', diff === 'del' && 'outline-dashed', DIFF_TONE[diff])} />
          <span className={cn('pointer-events-none absolute -top-[22px] left-1 text-1 font-medium', DIFF_TONE[diff])}>{DIFF_TEXT[diff]}</span>
        </>
      ) : null}
      {lines.length > 1 ? (
        <span className="pointer-events-none absolute -bottom-[9px] left-3 flex gap-[3px]" title="几件事都经过这一步">
          {lines.map((line) => (
            <span key={line.index} className="inline-grid size-[14px] place-items-center rounded-[3px] brand-type text-[9px] font-bold leading-none text-white" style={{ background: line.color }}>
              {line.index}
            </span>
          ))}
        </span>
      ) : null}
      {node.kind !== 'start' ? (
        <Handle
          type="target"
          position={Position.Left}
          id="in"
          isConnectable={connectable}
          title={connectable ? '从这里接进来' : undefined}
          className={cn('!size-[9px] !border-2 !border-content !bg-ink-3 hover:!bg-run', !connectable && '!pointer-events-none !opacity-0')}
        />
      ) : null}
      {node.kind !== 'end' ? (
        <Handle
          type="source"
          position={Position.Right}
          id="out"
          isConnectable={connectable}
          title={connectable ? '从这里连出去' : undefined}
          className={cn('!size-[9px] !border-2 !border-content !bg-ink-3 hover:!bg-run', !connectable && '!pointer-events-none !opacity-0')}
        />
      ) : null}
    </div>
  );
}

/* ───────────────────────── 边 ───────────────────────── */

// 线和任务图一样：细的曲线箭头，从右沿出、左沿进；颜色是这条价值流的颜色。
function FlowEdgeView({ id, data }: EdgeProps<FlowRFEdge>) {
  if (!data) return null;
  const shaped = data.outcome ? outcomePath(data) : null;
  const path = shaped ? shaped.path : flowEdgePath(data.sx, data.sy, data.tx, data.ty);
  const diff = data.diff;
  const color = diff === 'add' ? 'var(--done)' : diff === 'del' ? 'var(--fail)' : data.color;
  const { tx, ty } = data;
  // 回头线从目标卡底进：箭头朝上
  const ax = data.back ? tx + NODE_W / 2 : tx;
  const ay = data.back ? ty + NODE_H / 2 : ty;
  const arrow = data.back ? `M${ax - 4.5},${ay + 7} L${ax},${ay + 1} L${ax + 4.5},${ay + 7}` : `M${ax - 7},${ay - 4.5} L${ax - 1},${ay} L${ax - 7},${ay + 4.5}`;
  const label = data.outcome ?? '';
  const labelW = label.length * 11 + 12;
  return (
    <g opacity={data.dimmed ? 0.25 : 1}>
      {diff === 'add' ? <BaseEdge id={id + '-halo'} path={path} style={{ stroke: color, strokeWidth: 8, opacity: 0.16 }} /> : null}
      <BaseEdge
        id={id}
        path={path}
        style={{ stroke: color, strokeWidth: data.outcome ? 1.5 : data.width, strokeDasharray: diff === 'del' || data.outcome ? '5 4' : undefined }}
      />
      <path d={arrow} fill="none" stroke={color} strokeWidth={1.75} />
      {shaped && label ? (
        <g transform={`translate(${shaped.mid.x - labelW / 2},${shaped.mid.y - 9})`}>
          <rect width={labelW} height={18} rx={9} fill="var(--raised)" stroke={color} strokeWidth={1} />
          <text x={labelW / 2} y={12.5} textAnchor="middle" fontSize={11} fill="var(--ink-2)">
            {label}
          </text>
        </g>
      ) : null}
    </g>
  );
}

const nodeTypes = { flow: FlowNodeView };
const edgeTypes = { flow: FlowEdgeView };

/* ───────────────────────── 参考线 ───────────────────────── */

const ALIGN_THRESHOLD = 6;

interface VerticalAlign {
  /** 参考线的 x。 */
  guide: number;
  /** 拖动节点吸附后的 x。 */
  x: number;
  from: number;
  to: number;
}

interface HorizontalAlign {
  guide: number;
  y: number;
  from: number;
  to: number;
}

function findVertical(x: number, nodeY: number, draggedId: string, nodes: { id: string; position: FlowPoint }[]): VerticalAlign | null {
  let best: { guide: number; x: number; distance: number; from: number; to: number } | null = null;
  const dragged = [x, x + NODE_W / 2, x + NODE_W];
  for (const other of nodes) {
    if (other.id === draggedId) continue;
    const oy = other.position.y;
    const others = [other.position.x, other.position.x + NODE_W / 2, other.position.x + NODE_W];
    for (let i = 0; i < dragged.length; i += 1) {
      for (let j = 0; j < others.length; j += 1) {
        const diff = others[j] - dragged[i];
        const distance = Math.abs(diff);
        if (distance > ALIGN_THRESHOLD) continue;
        if (best && distance >= best.distance) continue;
        best = {
          guide: others[j],
          x: x + diff,
          distance,
          from: Math.min(nodeY, oy) - 18,
          to: Math.max(nodeY + NODE_H, oy + NODE_H) + 18,
        };
      }
    }
  }
  if (!best) return null;
  let from = Number.POSITIVE_INFINITY;
  let to = Number.NEGATIVE_INFINITY;
  for (const other of nodes) {
    from = Math.min(from, other.position.y - 18);
    to = Math.max(to, other.position.y + NODE_H + 18);
  }
  return {
    guide: best.guide,
    x: best.x,
    from: Number.isFinite(from) ? from : best.from,
    to: Number.isFinite(to) ? to : best.to,
  };
}

function findHorizontal(y: number, nodeX: number, draggedId: string, nodes: { id: string; position: FlowPoint }[]): HorizontalAlign | null {
  let best: { guide: number; y: number; distance: number; from: number; to: number } | null = null;
  const dragged = [y, y + NODE_H / 2, y + NODE_H];
  for (const other of nodes) {
    if (other.id === draggedId) continue;
    const ox = other.position.x;
    const others = [other.position.y, other.position.y + NODE_H / 2, other.position.y + NODE_H];
    for (let i = 0; i < dragged.length; i += 1) {
      for (let j = 0; j < others.length; j += 1) {
        const diff = others[j] - dragged[i];
        const distance = Math.abs(diff);
        if (distance > ALIGN_THRESHOLD) continue;
        if (best && distance >= best.distance) continue;
        best = {
          guide: others[j],
          y: y + diff,
          distance,
          from: Math.min(nodeX, ox) - 18,
          to: Math.max(nodeX + NODE_W, ox + NODE_W) + 18,
        };
      }
    }
  }
  if (!best) return null;
  let from = Number.POSITIVE_INFINITY;
  let to = Number.NEGATIVE_INFINITY;
  for (const other of nodes) {
    from = Math.min(from, other.position.x - 18);
    to = Math.max(to, other.position.x + NODE_W + 18);
  }
  return {
    guide: best.guide,
    y: best.y,
    from: Number.isFinite(from) ? from : best.from,
    to: Number.isFinite(to) ? to : best.to,
  };
}

/* ───────────────────────── 画布 ───────────────────────── */

interface CanvasInnerProps extends FlowCanvasProps {
  handleRef: ForwardedRef<FlowCanvasHandle>;
}

function CanvasInner(props: CanvasInnerProps) {
  const {
    flow,
    focusLine,
    instance,
    selectedIds,
    readOnly,
    layoutAnimating,
    minimap,
    paletteDrag,
    fitToken,
    onMinimapChange,
    onSelectionChange,
    onMoveNode,
    onMoveStart,
    onMoveEnd,
    onConnectNodes,
    onRejectConnection,
    onDropPart,
    handleRef,
  } = props;
  const wrapperRef = useRef<HTMLDivElement | null>(null);
  const { screenToFlowPosition, fitView } = useReactFlow();
  /**
   * 适配视图：整张图缩放到放得下、居中；右上留给按钮，开着小地图时右下留出它的位置，节点不被盖住。
   */
  const fitGraph = useCallback(
    async (duration = 180, floor = MIN_ZOOM) => {
      await fitView({
        padding: { top: '52px', right: '24px', bottom: minimap ? '116px' : '24px', left: '24px' },
        duration: reduceMotion() ? 0 : duration,
        maxZoom: 1,
        minZoom: floor,
      });
    },
    [fitView, minimap],
  );

  const { zoom } = useViewport();
  const [guides, setGuides] = useState<Guides>(EMPTY_GUIDES);
  const activeLineId = focusLine;
  const moveStartedRef = useRef(false);
  const dragOriginRef = useRef<FlowPoint | null>(null);
  const selectionActiveRef = useRef(false);
  const selectionDraftRef = useRef<string[] | null>(null);
  const selectedIdsRef = useRef(selectedIds);
  selectedIdsRef.current = selectedIds;
  const reduceMotion = () => document.documentElement.dataset.reducedMotion === 'true';

  const lineBadges = useMemo(() => {
    const map = new Map<string, FlowLineBadge[]>();
    for (const node of flow.nodes) {
      map.set(
        node.id,
        node.lines
          .map((id) => flow.lines.find((line) => line.id === id))
          .filter((line): line is NonNullable<typeof line> => Boolean(line))
          .map((line) => ({ index: line.index, color: line.color })),
      );
    }
    return map;
  }, [flow.lines, flow.nodes]);

  const rfNodes = useMemo<FlowRFNode[]>(() => {
    return flow.nodes.map((node) => {
      return {
        id: node.id,
        type: 'flow',
        position: node.position,
        data: {
          node,
          lineColor: primaryColor(flow, node),
          lines: lineBadges.get(node.id) ?? [],
          status: instance?.nodeStates?.[node.id] ?? null,
          connectable: !readOnly,
          selected: selectedIds.includes(node.id),
          dimmed: activeLineId ? !node.lines.includes(activeLineId) : false,
          compact: zoom < READABLE,
        },
        draggable: !readOnly,
        connectable: !readOnly,
        deletable: false,
        width: NODE_W,
        height: NODE_H,
        className: layoutAnimating
          ? 'transition-transform duration-[180ms] ease-[cubic-bezier(0.2,0.8,0.2,1)]'
          : undefined,
        style: { width: NODE_W, height: NODE_H },
      };
    });
  }, [flow, instance, layoutAnimating, lineBadges, readOnly, selectedIds, activeLineId, zoom]);

  const rfEdges = useMemo<FlowRFEdge[]>(() => {
    const map = new Map(flow.nodes.map((node) => [node.id, node]));
    const out: FlowRFEdge[] = [];
    const strokeWidth = 2;
    for (const edge of flow.edges) {
      const source = map.get(edge.source);
      const target = map.get(edge.target);
      // 共用路段：一条逻辑连线，按 lineIds 画成几条并排的线（错开 laneOffset）
      const lineIds = edge.lineIds && edge.lineIds.length > 0 ? edge.lineIds : [edge.lineId];
      for (const lineId of lineIds) {
        const offset = laneOffset(flow, lineId);
        out.push({
          id: lineIds.length > 1 ? edge.id + '#' + lineId : edge.id,
          source: edge.source,
          target: edge.target,
          type: 'flow',
          data: {
            color: lineColor(flow, lineId),
            outcome: edge.outcome
              ? edge.outcome === TIMEOUT
                ? '超时'
                : (source?.outcomes?.find((item) => item.id === edge.outcome)?.label ?? '其他')
              : undefined,
            back: edge.outcome ? isBackEdge(flow, edge) : undefined,
            diff: edge.diff,
            dimmed: activeLineId ? lineId !== activeLineId : false,
            width: strokeWidth,
            sx: source ? source.position.x + NODE_W : 0,
            sy: source ? source.position.y + NODE_H / 2 + offset : 0,
            tx: target ? target.position.x - 2 : 0,
            ty: target ? target.position.y + NODE_H / 2 + offset : 0,
          },
          selectable: false,
          focusable: false,
          deletable: false,
        });
      }
    }
    return out;
  }, [flow, activeLineId]);

  const lines = useMemo(() => edgeLines(flow), [flow]);

  const hover = useMemo(() => {
    if (!paletteDrag) return null;
    const point = screenToFlowPosition({ x: paletteDrag.x, y: paletteDrag.y });
    const threshold = 24 / Math.max(0.3, zoom);
    let nearest: EdgeLine | null = null;
    let nearestDistance = Number.POSITIVE_INFINITY;
    for (const line of lines) {
      const distance = distanceToEdge(point, line);
      if (distance < nearestDistance) {
        nearestDistance = distance;
        nearest = line;
      }
    }
    const inRadius = Boolean(nearest && nearestDistance <= threshold);
    return {
      point,
      line: inRadius ? nearest : null,
      check: nearest && inRadius ? canDropOnEdge(flow, paletteDrag.part, nearest.edge.id) : null,
      validEdges: lines.filter((line) => canDropOnEdge(flow, paletteDrag.part, line.edge.id).ok),
    };
  }, [flow, lines, paletteDrag, screenToFlowPosition, zoom]);

  const tip = useMemo(() => {
    if (!paletteDrag) return '';
    if (paletteDrag.part === 'join') return '汇合拖到空白处，再把几支连进来';
    if (hover?.line && hover.check && !hover.check.ok) return hover.check.reason ?? '这里放不了';
    if (hover?.line) return '放这里，线会一分为二';
    if (paletteDrag.part === 'pool') return '池只能放在主线上、两站之间';
    return '放到线上会插在中间；放到空白处会成为没连上的站';
  }, [hover, paletteDrag]);

  useEffect(() => {
    const timer = window.setTimeout(() => {
      void fitGraph();
    }, 30);
    return () => window.clearTimeout(timer);
  }, [fitView, fitToken, flow.id]);

  // 画布大小变了（右栏展开、下方面板收放）就重新适配，图不被裁掉
  const fitRef = useRef(fitGraph);
  fitRef.current = fitGraph;
  useEffect(() => {
    const element = wrapperRef.current;
    if (!element) return;
    let timer = 0;
    let last = '';
    const observer = new ResizeObserver(([entry]) => {
      const size = Math.round(entry.contentRect.width) + 'x' + Math.round(entry.contentRect.height);
      if (size === last) return;
      const first = !last;
      last = size;
      if (first) return;
      window.clearTimeout(timer);
      timer = window.setTimeout(() => void fitRef.current(0), 60);
    });
    observer.observe(element);
    return () => {
      observer.disconnect();
      window.clearTimeout(timer);
    };
  }, []);

  const onNodeDragStart = useCallback(
    (_event: MouseEvent | TouchEvent, node: Node) => {
      moveStartedRef.current = false;
      dragOriginRef.current = { x: node.position.x, y: node.position.y };
      setGuides(EMPTY_GUIDES);
    },
    [],
  );

  const onNodeDrag = useCallback(
    (_event: MouseEvent | TouchEvent, node: Node) => {
      if (readOnly) return;
      if (!moveStartedRef.current) {
        const origin = dragOriginRef.current;
        const moved = !origin || Math.abs(node.position.x - origin.x) > 1 || Math.abs(node.position.y - origin.y) > 1;
        if (!moved) return;
        moveStartedRef.current = true;
        onMoveStart();
      }
      let x = snapToGrid(node.position.x);
      let y = snapToGrid(node.position.y);
      const vertical = findVertical(x, y, node.id, flow.nodes);
      const horizontal = findHorizontal(y, x, node.id, flow.nodes);
      if (vertical) x = vertical.x;
      if (horizontal) y = horizontal.y;
      setGuides({
        vertical: vertical ? { x: vertical.guide, from: vertical.from, to: vertical.to } : null,
        horizontal: horizontal ? { y: horizontal.guide, from: horizontal.from, to: horizontal.to } : null,
      });
      onMoveNode(node.id, { x: Math.round(x), y: Math.round(y) });
    },
    [flow.nodes, onMoveNode, onMoveStart, readOnly],
  );

  const onNodeDragStop = useCallback(() => {
    setGuides(EMPTY_GUIDES);
    if (moveStartedRef.current) onMoveEnd();
    moveStartedRef.current = false;
    dragOriginRef.current = null;
  }, [onMoveEnd]);

  const onNodesChange = useCallback(
    (changes: NodeChange<FlowRFNode>[]) => {
      const selects = changes.filter((change): change is NodeSelectionChange => change.type === 'select');
      if (!selects.length) return;
      if (selectionActiveRef.current) {
        const draft = new Set(selectionDraftRef.current ?? selectedIdsRef.current);
        for (const change of selects) {
          if (change.selected) draft.add(change.id);
          else draft.delete(change.id);
        }
        selectionDraftRef.current = [...draft];
        onSelectionChange([...draft]);
      } else {
        const selected = selects.filter((change) => change.selected).map((change) => change.id);
        onSelectionChange(selected.length ? [selected[selected.length - 1]] : []);
      }
    },
    [onSelectionChange],
  );

  const isValidConnection = useCallback(
    (connection: Connection | Edge) => {
      if (readOnly) return false;
      if (!connection.source || !connection.target) return false;
      return canConnect(flow, connection.source, connection.target).ok;
    },
    [flow, readOnly],
  );

  const onConnect = useCallback(
    (connection: Connection) => {
      if (!connection.source || !connection.target) return;
      onConnectNodes(connection.source, connection.target);
    },
    [onConnectNodes],
  );

  const onConnectEnd = useCallback(
    (_event: MouseEvent | TouchEvent, state: FinalConnectionState) => {
      if (!state.fromNode || !state.toNode || state.isValid) return;
      const check = canConnect(flow, state.fromNode.id, state.toNode.id);
      if (!check.ok && check.reason) onRejectConnection(check.reason);
    },
    [flow, onRejectConnection],
  );

  const dropPart = useCallback(
    (part: PalettePart['kind'], clientX: number, clientY: number): DropResult => {
      const wrapper = wrapperRef.current;
      if (!wrapper) return { ok: false };
      const rect = wrapper.getBoundingClientRect();
      if (clientX < rect.left || clientX > rect.right || clientY < rect.top || clientY > rect.bottom) {
        return { ok: false };
      }
      const point = screenToFlowPosition({ x: clientX, y: clientY });
      const threshold = 24 / Math.max(0.3, zoom);
      let nearest: EdgeLine | null = null;
      let nearestDistance = Number.POSITIVE_INFINITY;
      for (const line of lines) {
        const distance = distanceToEdge(point, line);
        if (distance < nearestDistance) {
          nearestDistance = distance;
          nearest = line;
        }
      }
      if (nearest && nearestDistance <= threshold && part !== 'join') {
        const check = canDropOnEdge(flow, part, nearest.edge.id);
        if (!check.ok) return { ok: false, reason: check.reason };
        const projected = projectOnEdge(point, nearest);
        const position = {
          x: snapToGrid(projected.x - NODE_W / 2),
          y: snapToGrid(projected.y - NODE_H / 2),
        };
        return onDropPart(part, position, nearest.edge.id);
      }
      const position = {
        x: snapToGrid(point.x - NODE_W / 2),
        y: snapToGrid(point.y - NODE_H / 2),
      };
      return onDropPart(part, position, null);
    },
    [flow, lines, onDropPart, screenToFlowPosition, zoom],
  );

  useImperativeHandle(
    handleRef,
    () => ({
      dropPart,
      fit() {
        void fitGraph();
      },
    }),
    [dropPart, fitView],
  );

  return (
    <div ref={wrapperRef} className="relative h-full min-h-0 w-full overflow-hidden bg-content">
      <ReactFlow<FlowRFNode, FlowRFEdge>
        nodes={rfNodes}
        edges={rfEdges}
        nodeTypes={nodeTypes}
        edgeTypes={edgeTypes}
        onNodeDragStart={onNodeDragStart}
        onNodeDrag={onNodeDrag}
        onNodeDragStop={onNodeDragStop}
        onNodesChange={onNodesChange}
        onSelectionStart={() => {
          selectionActiveRef.current = true;
          selectionDraftRef.current = [];
          onSelectionChange([]);
        }}
        onSelectionEnd={() => {
          selectionActiveRef.current = false;
          selectionDraftRef.current = null;
        }}
        isValidConnection={isValidConnection}
        onConnect={onConnect}
        onConnectEnd={onConnectEnd}
        nodesDraggable={!readOnly}
        nodesConnectable={!readOnly}
        nodesFocusable={!readOnly}
        edgesFocusable={false}
        elementsSelectable
        panOnDrag
        selectionKeyCode="Shift"
        multiSelectionKeyCode={['Meta', 'Control']}
        selectionMode={SelectionMode.Partial}
        deleteKeyCode={null}
        connectionMode={ConnectionMode.Strict}
        connectionRadius={26}
        connectionLineType={ConnectionLineType.Bezier}
        connectionLineStyle={{ stroke: 'var(--ink-3)', strokeWidth: 1.6, strokeDasharray: '4 4' }}
        zoomOnDoubleClick={false}
        minZoom={MIN_ZOOM}
        maxZoom={1.8}
        fitView
        fitViewOptions={{ padding: { top: '52px', right: '24px', bottom: minimap ? '116px' : '24px', left: '24px' }, maxZoom: 1, minZoom: MIN_ZOOM }}
        proOptions={{ hideAttribution: true }}
        className="flow-canvas"
      >
        <Background color="var(--line)" gap={18} size={1} />
        {minimap ? (
          <MiniMap
            pannable
            zoomable
            position="bottom-right"
            maskColor="var(--content)"
            nodeColor={(node) => (node.data as FlowNodeData).lineColor}
            nodeStrokeColor="var(--content)"
            style={{ width: 150, height: 94, background: 'var(--pane)', border: '1px solid var(--line)' }}
          />
        ) : null}
        <Panel position="top-right" className="!m-2 flex gap-1">
          <button
            type="button"
            onClick={() => onMinimapChange(!minimap)}
            aria-pressed={minimap}
            className={cn(
              'inline-flex h-7 items-center gap-1 rounded-btn border border-line-2 bg-content/90 px-2 text-2 backdrop-blur transition-colors',
              minimap ? 'text-ink' : 'text-ink-3 hover:text-ink',
            )}
            title="小地图开关"
          >
            <MapIcon className="size-3.5" />
            小地图
          </button>
          <button
            type="button"
            onClick={() => void fitGraph(180, MIN_ZOOM)}
            className="grid size-7 place-items-center rounded-btn border border-line-2 bg-content/90 text-ink-2 backdrop-blur transition-colors hover:text-ink"
            title="适应视图"
            aria-label="适应视图"
          >
            <Maximize2 className="size-3.5" />
          </button>
        </Panel>
        <Panel position="bottom-left" className="!m-2">
          <span className="pointer-events-none rounded-btn border border-line bg-content/80 px-2 py-1 text-1 text-ink-3 backdrop-blur">
            拖动空白平移 · Shift 拖动框选 · 滚轮缩放 · 吸附 16
          </span>
        </Panel>
        {paletteDrag && tip ? (
          <Panel position="bottom-center" className="!m-2">
            <span
              className={cn(
                'pointer-events-none rounded-btn border px-2.5 py-1 text-2 shadow-[var(--shadow-pop)] backdrop-blur',
                hover?.line && hover.check && !hover.check.ok
                  ? 'border-fail/50 bg-fail-soft text-fail'
                  : 'border-line-2 bg-raised text-ink-2',
              )}
            >
              {tip}
            </span>
          </Panel>
        ) : null}

        <ViewportPortal>
          <svg
            className="pointer-events-none absolute left-0 top-0 overflow-visible"
            width="1"
            height="1"
            aria-hidden="true"
          >
            {guides.vertical ? (
              <line
                x1={guides.vertical.x}
                x2={guides.vertical.x}
                y1={guides.vertical.from}
                y2={guides.vertical.to}
                stroke="var(--ink-3)"
                strokeWidth="1"
                strokeDasharray="4 4"
                vectorEffect="non-scaling-stroke"
              />
            ) : null}
            {guides.horizontal ? (
              <line
                x1={guides.horizontal.from}
                x2={guides.horizontal.to}
                y1={guides.horizontal.y}
                y2={guides.horizontal.y}
                stroke="var(--ink-3)"
                strokeWidth="1"
                strokeDasharray="4 4"
                vectorEffect="non-scaling-stroke"
              />
            ) : null}
            {paletteDrag
              ? hover?.validEdges.map((line) => {
                  const source = flow.nodes.find((node) => node.id === line.edge.source);
                  const target = flow.nodes.find((node) => node.id === line.edge.target);
                  if (!source || !target) return null;
                  const offset = laneOffset(flow, line.edge.lineId);
                  const path = flowEdgePath(
                    source.position.x + NODE_W / 2,
                    source.position.y + NODE_H / 2 + offset,
                    target.position.x + NODE_W / 2,
                    target.position.y + NODE_H / 2 + offset,
                  );
                  const isHot = hover.line?.edge.id === line.edge.id;
                  return (
                    <path
                      key={line.edge.id}
                      d={path}
                      fill="none"
                      stroke={lineColor(flow, line.edge.lineId)}
                      strokeWidth={isHot ? 13 : 10}
                      strokeLinecap="round"
                      opacity={isHot ? 0.5 : 0.26}
                    />
                  );
                })
              : null}
            {paletteDrag && hover?.line && hover.check?.ok ? (
              <g transform={'translate(' + projectOnEdge(hover.point, hover.line).x + ' ' + projectOnEdge(hover.point, hover.line).y + ')'}>
                <circle r="6" fill="var(--run)" stroke="var(--content)" strokeWidth="2" />
              </g>
            ) : null}
          </svg>
        </ViewportPortal>
      </ReactFlow>
    </div>
  );
}

export const FlowCanvas = forwardRef<FlowCanvasHandle, FlowCanvasProps>(function FlowCanvas(props, ref) {
  return (
    <ReactFlowProvider>
      <CanvasInner {...props} handleRef={ref} />
    </ReactFlowProvider>
  );
});

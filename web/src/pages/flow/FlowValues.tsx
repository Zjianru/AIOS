/**
 * 能做成的事：一个流程一次能办成哪几件事，事和事怎么接力、共用哪几步。
 *
 * - 全从图上算（flowGraph.deriveValues）：一件事 = 一个起点，进来什么 → 交出什么。
 * - 编辑器头部一排卡（ValueBand）：点一件，画布上只亮它走的路；实例态写在途、这周交出。
 * - 流程列表一行一张（ValueRows + ValueMap）：几件事、怎么接力，右边一张小线路图。
 * - 事的名字由 Kind 起草（起点的「这一轮做成什么」），你看对不对。
 */

import { Fragment, useMemo } from 'react';
import { ArrowRight } from 'lucide-react';
import type { Flow, FlowInstance, FlowNode } from './flowTypes';
import { cn } from '@/lib/utils';
import type { FlowValue } from './flowTypes';

function tint(color: string, percent: number): string {
  return 'color-mix(in oklab, ' + color + ' ' + percent + '%, transparent)';
}

export function ValueDisc({ value, size = 18 }: { value: Pick<FlowValue, 'index' | 'color'>; size?: number }) {
  return (
    <span
      className="inline-grid shrink-0 place-items-center rounded-full brand-type font-bold leading-none text-white"
      style={{ background: value.color, width: size, height: size, fontSize: Math.round(size * 0.56) }}
    >
      {value.index}
    </span>
  );
}

/** 正文里提到别的事：小号编号圆。 */
function Refs({ ids, values }: { ids: string[]; values: FlowValue[] }) {
  return (
    <span className="inline-flex items-center gap-0.5">
      {ids.map((id) => {
        const value = values.find((item) => item.id === id);
        return value ? <ValueDisc key={id} value={value} size={14} /> : null;
      })}
    </span>
  );
}

function DraftTag() {
  return (
    <span className="shrink-0 rounded-badge bg-run-soft px-1 text-[10px] leading-4 text-run" title="Kind 起草的，你看对不对；在起点上改">
      Kind 起草
    </span>
  );
}

/** 卡里的一小段线：这件事走的步，共用的画成换乘圈，池画成小方块。 */
function StepTrack({ value, values, nodes }: { value: FlowValue; values: FlowValue[]; nodes: Map<string, FlowNode> }) {
  const shared = new Set(value.shared.flatMap((item) => item.steps));
  const steps = value.steps.slice(0, 14);
  const gap = 12;
  const width = Math.max(1, steps.length - 1) * gap + 10;
  return (
    <svg width={width} height={10} className="shrink-0 overflow-visible" aria-hidden>
      <line x1={5} x2={width - 5} y1={5} y2={5} stroke={value.color} strokeWidth={2} strokeLinecap="round" />
      {steps.map((id, i) => {
        const x = 5 + i * gap;
        const node = nodes.get(id);
        if (node?.kind === 'pool') {
          const other = values.find((item) => item.id !== value.id && item.steps.includes(id));
          return (
            <rect key={id} x={x - 3.5} y={1.5} width={7} height={7} rx={1.5} fill="var(--content)" stroke={other?.color ?? value.color} strokeWidth={1.75}>
              <title>{node.name}</title>
            </rect>
          );
        }
        return shared.has(id) ? (
          <circle key={id} cx={x} cy={5} r={3.25} fill="var(--content)" stroke="var(--ink-2)" strokeWidth={1.25}>
            <title>{(node?.name ?? '') + '（共用）'}</title>
          </circle>
        ) : (
          <circle key={id} cx={x} cy={5} r={2.5} fill={value.color}>
            <title>{node?.name}</title>
          </circle>
        );
      })}
    </svg>
  );
}

function sharedText(value: FlowValue, values: FlowValue[], nodes: Map<string, FlowNode>): string {
  if (!value.shared.length) return '只走自己的 ' + value.steps.length + ' 步';
  return value.shared
    .map((item) => {
      const other = values.find((v) => v.id === item.with);
      return '和 ' + (other ? circled(other.index) : '') + ' 共用 ' + item.steps.length + ' 步';
    })
    .join('，') + '：' + (value.shared[0]?.steps.map((id) => nodes.get(id)?.name).filter(Boolean).join('、') ?? '');
}

const CIRCLED = ['①', '②', '③', '④', '⑤', '⑥', '⑦', '⑧', '⑨'];
export function circled(index: number): string {
  return CIRCLED[index - 1] ?? String(index);
}

function ValueCard(props: {
  value: FlowValue;
  values: FlowValue[];
  nodes: Map<string, FlowNode>;
  focused: boolean;
  dimmed: boolean;
  instance: FlowInstance | null;
  onFocus: () => void;
}) {
  const { value, values, nodes, focused, dimmed, instance, onFocus } = props;
  const count = instance?.values?.[value.id];
  return (
    <button
      type="button"
      onClick={onFocus}
      aria-pressed={focused}
      data-kind="flow-value"
      title={focused ? '再点一次，看全部' : '只看这件事走的路'}
      className={cn(
        'group relative flex min-w-[220px] max-w-[420px] flex-1 basis-0 flex-col rounded-card border px-3 py-1.5 text-left transition-[opacity,background-color,border-color] duration-150',
        focused ? 'shadow-[0_0_0_1px_var(--line-2)]' : 'border-line hover:border-line-2',
        dimmed && 'opacity-45 hover:opacity-80',
      )}
      style={{
        background: tint(value.color, focused ? 13 : 5),
        borderColor: focused ? value.color : undefined,
      }}
    >
      <span className="absolute inset-y-2 left-0 w-[3px] rounded-r-full" style={{ background: value.color }} />
      <span className="flex min-w-0 items-center gap-2">
        <ValueDisc value={value} />
        <span className="min-w-0 truncate text-3 font-semibold leading-5 text-ink">{value.name}</span>
        {value.drafted ? <DraftTag /> : null}
        {value.takes ? <span className="ml-auto shrink-0 text-1 text-ink-3">{value.trigger}</span> : null}
      </span>
      <span className="flex min-w-0 items-center gap-1.5 pl-[26px] text-2 leading-5">
        <span className="min-w-0 truncate text-ink-2">{value.takes || value.trigger}</span>
        <ArrowRight className="size-3 shrink-0 text-ink-3" />
        <span className="min-w-0 truncate font-medium text-ink">{value.gives}</span>
      </span>
      <span className="mt-1 flex min-w-0 items-center gap-2.5 pl-[26px]">
        <StepTrack value={value} values={values} nodes={nodes} />
        {count ? (
          <span className="ml-auto flex shrink-0 items-baseline gap-2 text-1 text-ink-3">
            <span>
              在途 <b className="brand-type text-2 font-semibold text-ink">{count.inflight}</b>
            </span>
            <span>
              这周交出 <b className="brand-type text-2 font-semibold text-ink">{count.done}</b> {count.unit}
            </span>
          </span>
        ) : (
          <span className="ml-auto flex min-w-0 items-center gap-1 truncate text-1 text-ink-3" title={sharedText(value, values, nodes)}>
            {value.feeds.length ? (
              <>
                交给 <Refs ids={value.feeds} values={values} />
              </>
            ) : value.shared.length ? (
              <>
                和 <Refs ids={value.shared.map((item) => item.with)} values={values} /> 共用{' '}
                <b className="brand-type font-semibold text-ink-2">{value.shared[0].steps.length}</b> 步
              </>
            ) : (
              '只走自己的 ' + value.steps.length + ' 步'
            )}
          </span>
        )}
      </span>
    </button>
  );
}

/** 两张卡之间：前一件交给后一件，画一段接力箭头。 */
function Relay({ from, to }: { from: FlowValue; to: FlowValue }) {
  return (
    <span className="relative flex w-10 shrink-0 flex-col items-center justify-center" title={'「' + from.name + '」交出的，「' + to.name + '」接着做'}>
      <svg width={40} height={12} aria-hidden>
        <defs>
          <linearGradient id={'relay-' + from.id + '-' + to.id} x1="0" x2="1" y1="0" y2="0">
            <stop offset="0" stopColor={from.color} />
            <stop offset="1" stopColor={to.color} />
          </linearGradient>
        </defs>
        <path d="M2 6 H34" stroke={'url(#relay-' + from.id + '-' + to.id + ')'} strokeWidth={2} strokeLinecap="round" />
        <path d="M30 2 L36 6 L30 10" fill="none" stroke={to.color} strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" />
      </svg>
      <span className="mt-0.5 text-[10px] leading-3 text-ink-3">交给</span>
    </span>
  );
}

export function ValueBand(props: {
  flow: Flow;
  values: FlowValue[];
  focus: string | null;
  instance: FlowInstance | null;
  onFocus: (id: string | null) => void;
}) {
  const { flow, values, focus, instance, onFocus } = props;
  const nodes = useMemo(() => new Map(flow.nodes.map((node) => [node.id, node])), [flow.nodes]);
  if (!values.length) return null;
  const sharedSteps = new Set(values.flatMap((value) => value.shared.flatMap((item) => item.steps)));
  const relays = values.reduce((n, value) => n + value.feeds.length, 0);
  return (
    <section className="mt-2.5" data-kind="flow-values" aria-label="能做成的事">
      <div className="mb-1 flex min-w-0 items-baseline gap-2">
        <h3 className="shrink-0 text-2 font-semibold text-ink">
          能做成 <span className="brand-type">{values.length}</span> 件事
        </h3>
        <span className="flex min-w-0 items-center gap-1 truncate text-1 text-ink-3">
          {[relays ? relays + ' 处接力' : '', sharedSteps.size ? sharedSteps.size + ' 步共用' : ''].filter(Boolean).join(' · ')}
          {relays || sharedSteps.size ? ' · ' : ''}
          {focus ? (
            <>
              只看 <Refs ids={[focus]} values={values} /> 走的路
            </>
          ) : (
            '点一件，只看它走的路'
          )}
        </span>
        {focus ? (
          <button type="button" onClick={() => onFocus(null)} className="shrink-0 text-1 text-run hover:underline">
            看全部
          </button>
        ) : null}
      </div>
      <div className="flex min-w-0 items-stretch overflow-x-auto pb-0.5">
        {values.map((value, i) => {
          const previous = values[i - 1];
          return (
            <Fragment key={value.id}>
              {previous ? (
                previous.feeds.includes(value.id) ? <Relay from={previous} to={value} /> : <span className="w-2 shrink-0" />
              ) : null}
              <ValueCard
                value={value}
                values={values}
                nodes={nodes}
                focused={focus === value.id}
                dimmed={Boolean(focus) && focus !== value.id}
                instance={instance}
                onFocus={() => onFocus(focus === value.id ? null : value.id)}
              />
            </Fragment>
          );
        })}
      </div>
    </section>
  );
}

/* ───────────────────────── 流程列表 ───────────────────────── */

/**
 * 小线路图：每件事一条线，从左到右是它走的步；共用的步几条线收到一起（换乘圈），
 * 池是接力点（小方块）。只看先后，不画往回走的线。
 */
export function ValueMap({ flow, values, width = 280 }: { flow: Flow; values: FlowValue[]; width?: number }) {
  const lane = 18;
  const pad = 9;
  const height = Math.max(1, values.length) * lane + pad * 2 - lane + 8;
  const nodes = new Map(flow.nodes.map((node) => [node.id, node]));
  // 列表读回来的图没有画布位置；按几件事的步序给一个稳定横坐标，小线路图只表达先后。
  const ordered = [...new Set(values.flatMap((value) => value.steps))];
  const widthOf = (id: string) => nodes.get(id)?.position?.x;
  const havePositions = ordered.length > 1 && ordered.every((id) => typeof widthOf(id) === 'number') && new Set(ordered.map(widthOf)).size > 1;
  const xValue = (id: string) => (havePositions ? (widthOf(id) as number) : ordered.indexOf(id));
  const xs = [...new Set(values.flatMap((value) => value.steps.map(xValue)))].sort((a, b) => a - b);
  const step = xs.length > 1 ? (width - pad * 2) / (xs.length - 1) : 0;
  const xOf = (x: number) => pad + Math.max(0, xs.indexOf(x)) * step;
  const laneY = (index: number) => pad + 4 + (index - 1) * lane;
  // 一个步的 y：经过它的几件事的车道取中间；每件事在中间上下错开一点，看得出是几条线并在一起
  const owners = new Map<string, FlowValue[]>();
  for (const value of values) for (const id of value.steps) owners.set(id, [...(owners.get(id) ?? []), value]);
  const yOf = (id: string, value?: FlowValue) => {
    const list = owners.get(id) ?? [];
    const mid = list.reduce((sum, item) => sum + laneY(item.index), 0) / Math.max(1, list.length);
    if (!value || list.length < 2) return mid;
    const k = list.findIndex((item) => item.id === value.id);
    return mid + (k - (list.length - 1) / 2) * 3;
  };

  const paths = values.map((value) => {
    // 同一列（同一 x）上的几步合成一个点
    const cols: { x: number; ids: string[] }[] = [];
    for (const id of value.steps) {
      const x = xOf(xValue(id));
      const col = cols.find((item) => item.x === x);
      if (col) col.ids.push(id);
      else cols.push({ x, ids: [id] });
    }
    cols.sort((a, b) => a.x - b.x);
    const pts = cols.map((col) => ({ x: col.x, y: yOf(col.ids[0], value) }));
    let d = '';
    pts.forEach((pt, i) => {
      if (!i) {
        d = 'M' + (pt.x - 6) + ' ' + pt.y + ' L' + pt.x + ' ' + pt.y;
        return;
      }
      const prev = pts[i - 1];
      const mx = (prev.x + pt.x) / 2;
      d += ' C' + mx + ' ' + prev.y + ' ' + mx + ' ' + pt.y + ' ' + pt.x + ' ' + pt.y;
    });
    return { value, d, cols };
  });

  const dots = new Map<string, { x: number; y: number; n: number; shared: boolean; pool: boolean; color: string }>();
  for (const { value, cols } of paths) {
    for (const col of cols) {
      const id = col.ids[0];
      const node = nodes.get(id);
      const list = owners.get(id) ?? [];
      const key = id;
      if (dots.has(key)) continue;
      dots.set(key, {
        x: col.x,
        y: yOf(id),
        n: col.ids.length,
        shared: list.length > 1 && node?.kind !== 'pool',
        pool: node?.kind === 'pool',
        color: value.color,
      });
    }
  }

  return (
    <svg width={width} height={height} className="shrink-0 overflow-visible" aria-hidden data-kind="flow-value-map">
      {paths.map(({ value, d }) => (
        <path key={value.id} d={d} fill="none" stroke={value.color} strokeWidth={2.25} strokeLinecap="round" strokeLinejoin="round" />
      ))}
      {[...dots.entries()].map(([id, dot]) =>
        dot.pool ? (
          <rect key={id} x={dot.x - 4} y={dot.y - 4} width={8} height={8} rx={2} fill="var(--content)" stroke="var(--ink-2)" strokeWidth={1.5} />
        ) : dot.shared ? (
          <circle key={id} cx={dot.x} cy={dot.y} r={4} fill="var(--content)" stroke="var(--ink-2)" strokeWidth={1.5} />
        ) : dot.n > 1 ? (
          <g key={id}>
            {Array.from({ length: Math.min(dot.n, 3) }, (_, k) => (
              <circle key={k} cx={dot.x} cy={dot.y + (k - (Math.min(dot.n, 3) - 1) / 2) * 4.5} r={2} fill={dot.color} />
            ))}
          </g>
        ) : (
          <circle key={id} cx={dot.x} cy={dot.y} r={2.75} fill="var(--content)" stroke={dot.color} strokeWidth={1.75} />
        ),
      )}
    </svg>
  );
}

/** 列表行里的几件事：一行一件，接力的在下一件前面标「接着 ②」。 */
export function ValueRows({ values }: { values: FlowValue[] }) {
  return (
    <div className="flex min-w-0 flex-col gap-1">
      {values.map((value) => (
        <div key={value.id} className="flex min-w-0 items-center gap-2 text-2 leading-5">
          <ValueDisc value={value} size={16} />
          <span className="w-[168px] shrink-0 truncate font-medium text-ink">{value.name}</span>
          <span className="min-w-0 truncate text-ink-3">
            {value.takes || value.trigger}
            <ArrowRight className="mx-1 inline size-3 align-[-2px]" />
            <span className="text-ink-2">{value.gives}</span>
          </span>
          {value.feeds.length ? (
            <span className="flex shrink-0 items-center gap-1 text-1 text-ink-3">
              交给 <Refs ids={value.feeds} values={values} />
            </span>
          ) : null}
        </div>
      ))}
    </div>
  );
}

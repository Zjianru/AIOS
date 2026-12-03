/**
 * 一个零件的卡（流程编辑器和工作页任务图共用，画法照任务图 T092 的卡）。
 *
 * - 卡顶：零件的图标和名字，后面是谁做 / 几人审 / 规则 / 节奏；卡中间是这一步的名字；卡底：模板里写交出什么，任务图里写状态。
 * - 零件看形状认：
 *   - 站：普通的卡；写东西的左边一道写的颜色；每次等你点头的右上角一面小旗（和里程碑一样）。
 *   - 逐条展开：后面叠两张卡，右下写份数「3/5」。
 *   - 门：底行是审的人的头像，右下写「2/3 审完」。
 *   - 程序做的（起点、汇合、池、终点）：直角、等宽字。池的底边加厚成一个托盘，右下写攒了几条；起点右下写第几次。
 * - 只管画，不管点：外面包一层按钮或节点，给它定大小。
 */

import { cn } from '@/lib/utils';
import { PARTS, STATUS_DOT } from './parts';
import type { PartFace } from './parts';

function initial(name: string): string {
  if (name === 'Kind') return 'K';
  return [...name][0] ?? '?';
}

export function PartPeople({ people, max = 4 }: { people: string[]; max?: number }) {
  const shown = people.slice(0, max);
  return (
    <span className="flex shrink-0 items-center -space-x-1">
      {shown.map((name) => (
        <span key={name} title={name} className="grid size-[18px] place-items-center rounded-full bg-raised text-[10px] font-medium text-ink-2 ring-2 ring-content">
          {initial(name)}
        </span>
      ))}
      {people.length > max ? <span className="pl-1.5 text-[11px] text-ink-3">+{people.length - max}</span> : null}
    </span>
  );
}

export function PartCard({ face, order, compact = false, write = false }: { face: PartFace; order?: number; compact?: boolean; write?: boolean }) {
  const info = PARTS[face.kind];
  const Icon = info.icon;
  const program = info.program;
  const stacked = face.kind === 'stack';
  const pool = face.kind === 'pool';
  const gate = face.kind === 'gate';
  const done = face.status === 'done';
  return (
    <div className="relative size-full" data-part={face.kind}>
      {stacked ? (
        <>
          <span aria-hidden className="graph-box absolute inset-0 translate-x-[8px] translate-y-[8px] border border-line bg-content" />
          <span aria-hidden className="graph-box absolute inset-0 translate-x-[4px] translate-y-[4px] border border-line bg-content" />
        </>
      ) : null}
      <div
        className={cn(
          'graph-box absolute inset-0 flex flex-col justify-between border bg-content px-3.5 py-2.5 text-left shadow-sm',
          pool ? 'border-line border-b-[5px] border-b-line-2' : 'border-line',
          face.kind === 'end' && 'bg-pane',
        )}
        data-shape={program ? 'program' : write ? 'write' : face.user ? 'milestone' : 'read'}
      >
        {write ? <span aria-hidden className="graph-write-bar" /> : null}
        {face.user ? <span aria-hidden className="graph-flag" title="每次等你点头" /> : null}
        {compact ? (
          <>
            <span className="flex items-center gap-2 text-[22px] leading-none text-ink-2">
              {face.status ? <span className="size-3 rounded-full" style={{ backgroundColor: STATUS_DOT[face.status] }} /> : null}
              <Icon className="size-5" />
              {face.count ? <span className="brand-type ml-auto">{face.count}</span> : null}
            </span>
            <strong className="line-clamp-2 text-[22px] font-medium leading-tight text-ink">{face.name}</strong>
          </>
        ) : (
          <>
            <span className={cn('flex min-w-0 items-center gap-1 text-[12px]', write ? 'text-[var(--kind-write)]' : 'text-ink-3', program && 'font-mono')}>
              {order !== undefined ? (
                <>
                  <span className="brand-type">{String(order).padStart(2, '0')}</span>
                  <span>·</span>
                </>
              ) : null}
              <Icon className="size-3 shrink-0" />
              <span className="shrink-0">{info.name}</span>
              {face.detail ? (
                <>
                  <span>·</span>
                  <span className="truncate">{face.detail}</span>
                </>
              ) : null}
              {face.ext ? <span className="ml-auto shrink-0 rounded-badge border border-line px-1 text-[11px] leading-4" title="发出去收不回">对外</span> : null}
            </span>
            <strong className={cn('line-clamp-2 text-[15px] font-medium leading-snug', done ? 'text-ink-2' : 'text-ink')}>{face.name}</strong>
            <span className="flex min-w-0 items-center gap-1.5 text-[12px] text-ink-2">
              {face.status ? <span className="size-[7px] shrink-0 rounded-full" style={{ backgroundColor: STATUS_DOT[face.status] }} /> : null}
              {gate && face.people?.length && !face.status ? <PartPeople people={face.people} /> : null}
              <span className={cn('min-w-0 truncate', face.user && !face.status && 'text-wait', !face.status && 'text-ink-3')}>{face.foot}</span>
              {face.count ? (
                <span className={cn('brand-type ml-auto shrink-0 rounded-badge px-1.5 leading-[18px]', pool ? 'bg-hover text-ink' : 'border border-line text-ink-2')} data-kind="part-count">
                  {face.count}
                </span>
              ) : gate && face.people?.length && face.status ? (
                <span className="ml-auto">
                  <PartPeople people={face.people} max={3} />
                </span>
              ) : null}
            </span>
          </>
        )}
      </div>
    </div>
  );
}

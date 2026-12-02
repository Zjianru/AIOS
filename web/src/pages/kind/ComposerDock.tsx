/**
 * 输入框下面的一行（照 DSH 的 composer dock、原型 app-v14 1f0c920）：
 * - 「N 轮 · M 步」；
 * - 「↑ 输入 ↓ 输出 · 缓存命中 %」：数字自动换单位，悬停给精确值；
 * - 花费：有价格才出现，跟着设置里的币种（没有价格就不显示，不按 0 算）；
 * - 右边一个上下文圆环：占用 %，点开看用了多少、窗口多大，在这里压缩。
 *
 * T012.9：数据来自服务 status.stats（内核从日志算好推过来；页面不自己加）。
 */

import type { ReactNode } from 'react';
import { ArrowDown, ArrowUp, CircleHelp, Gauge, LoaderCircle, Wallet } from 'lucide-react';
import type { LucideIcon } from 'lucide-react';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip';
import { formatCacheHitPercent, formatCost, formatExactTokens, formatTokens } from '@/lib/numbers';
import { displayedInput, type UsageTotals } from '@/data/turnUsage';
import { cn } from '@/lib/utils';
import { useKindStore } from './kindStore';
import { contextPercentText, contextUsedPercent, nearCompaction } from './contextFacts';
import type { ContextUsage } from '@/data/generated/ContextUsage';

/** 浅色的悬停卡片：和页面同一套底色、描边、阴影。 */
export function Hint({
  content,
  children,
  side = 'top',
}: {
  content: ReactNode;
  children: ReactNode;
  side?: 'top' | 'bottom';
}) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>{children}</TooltipTrigger>
      <TooltipContent
        side={side}
        sideOffset={6}
        arrow={false}
        className="min-w-[180px] max-w-[280px] whitespace-normal break-words rounded-card border border-line-2 bg-raised px-3 py-2 text-2 text-ink-2 shadow-[var(--shadow-pop)]"
      >
        {content}
      </TooltipContent>
    </Tooltip>
  );
}

/** 悬停卡片里的一行：左边名字，右边数字（等宽对齐）。 */
export function Row({ label, value, strong }: { label: string; value: string; strong?: boolean }) {
  return (
    <div className="flex items-baseline justify-between gap-6 py-[1px]">
      <span className={strong ? 'text-ink' : 'text-ink-3'}>{label}</span>
      <span className={cn('tabular-nums', strong ? 'text-ink' : 'text-ink-2')}>{value}</span>
    </div>
  );
}

export const pill =
  'flex h-6 items-center gap-1.5 rounded-full px-2 text-ink-3 tabular-nums transition-colors hover:bg-hover hover:text-ink-2';

/** 分隔点：flex 项自己垂直居中，左右间距统一交给父级 gap。 */
export function Dot() {
  return (
    <span data-kind="stat-sep" className="flex shrink-0 items-center justify-center opacity-50" aria-hidden>
      ·
    </span>
  );
}

/** 数字 + 单位：同一组、同一字体，数字只加 tabular-nums 保证位宽对齐。 */
export function Unit({ value, unit }: { value: string; unit: string }) {
  return (
    <span className="inline-flex items-center gap-1">
      <span data-kind="stat-number" className="tabular-nums">
        {value}
      </span>
      <span data-kind="stat-text">{unit}</span>
    </span>
  );
}

/** ↑/↓ + 数字：图标和数字同一组；图标统一 14px，与文字同一垂直中心。 */
export function TokenGroup({ icon: Icon, value }: { icon: LucideIcon; value: string }) {
  return (
    <span className="inline-flex items-center gap-1">
      <Icon className="size-3.5 shrink-0" aria-hidden />
      <span data-kind="stat-number" className="tabular-nums">
        {value}
      </span>
    </span>
  );
}

/** T043：Kind 与任务对话共用同一套「轮/步」pill；数据从 props 进来。 */
export function ActivityPill({ turns, steps }: { turns: number; steps: number }) {
  return (
    <Hint
      content={
        <>
          <Row label="轮" value={formatExactTokens(turns)} />
          <Row label="步" value={formatExactTokens(steps)} />
          <p className="mt-1.5 text-1 leading-4 text-ink-3">
            你发一条算一轮；模型每回一次算一步，调几次工具就多几步。
          </p>
        </>
      }
    >
      <span className={pill} data-kind="stats-activity">
        <Gauge className="size-3.5 shrink-0" aria-hidden />
        <Unit value={formatExactTokens(turns)} unit="轮" />
        <Dot />
        <Unit value={formatExactTokens(steps)} unit="步" />
      </span>
    </Hint>
  );
}

/** T043：token pill 也共用；usage 用 turnUsage 的聚合（任务对话只传当前 Attempt 的）。 */
export function UsagePill({ usage }: { usage: UsageTotals }) {
  const prompt = displayedInput(usage);
  // 没命中过缓存（0）就不显示「缓存命中 0%」；命中过才显示（保留「不到 1%」的写法）。
  const cacheRead = usage.cacheReadMissing ? undefined : usage.cacheRead;
  const hit =
    cacheRead !== undefined && cacheRead > 0 ? formatCacheHitPercent(cacheRead, prompt) : null;
  return (
    <Hint
      content={
        <>
          <Row label="输入（没命中缓存）" value={formatExactTokens(usage.input)} />
          <Row label="输入（命中缓存）" value={formatExactTokens(usage.cacheRead ?? 0)} />
          {(usage.cacheWrite ?? 0) > 0 ? (
            <Row label="写入缓存" value={formatExactTokens(usage.cacheWrite ?? 0)} />
          ) : null}
          <Row label="输出" value={formatExactTokens(usage.output)} />
          <div className="my-1 border-t border-line" />
          <Row label="合计" value={formatExactTokens(prompt + usage.output)} strong />
          {hit === null ? null : <Row label="缓存命中" value={hit} />}
        </>
      }
    >
      <span className={pill} data-kind="stats-usage">
        <TokenGroup icon={ArrowUp} value={formatTokens(prompt)} />
        <TokenGroup icon={ArrowDown} value={formatTokens(usage.output)} />
        {hit === null ? null : (
          <>
            <Dot />
            <span className="inline-flex items-center gap-1">
              <span data-kind="stat-text">缓存命中</span>
              <span data-kind="stat-number" className="tabular-nums">
                {hit}
              </span>
            </span>
          </>
        )}
      </span>
    </Hint>
  );
}

/**
 * T043/T051：花费 pill 共用。Kind 用 status 的 stats；任务对话用 task-read 的 stats——
 * 币种和汇率也走服务端给的值（页面不另拉设置），两边花费格式是同一个 formatCost。
 */
export function CostPill({ cost, unpriced }: { cost: number | null; unpriced: boolean }) {
  // 一个价格都没有：不显示花费（不按 0 算）。
  if (cost === null) return null;
  return (
    <Hint
      content={
        <>
          <Row label="这个会话的花费" value={formatCost(cost, unpriced)} strong />
          <p className="mt-1.5 max-w-[240px] text-1 leading-4 text-ink-3">
            按每个模型的价格算（设置 › 模型与连接）。
            {unpriced ? '有的轮用的模型没有价格，没算进来，所以后面带「+」。' : null}
          </p>
        </>
      }
    >
      <span className={pill} data-kind="stats-cost">
        <Wallet className="size-3.5 shrink-0" aria-hidden />
        <span data-kind="stat-number" className="tabular-nums">
          {formatCost(cost, unpriced)}
        </span>
      </span>
    </Hint>
  );
}

/** 提醒色只看内核给的压缩点：used/compactAt >= 0.8；没有压缩点就中性，不用 70/90。 */
function meterTone(context: ContextUsage | null): string {
  return nearCompaction(context) ? 'text-wait' : 'text-ink-2';
}

/** 上下文圆环（照 DSH ContextMeter：14px 的环，按百分比描一段，从 12 点钟方向开始）。 */
export function Ring({ percent, className }: { percent: number; className?: string }) {
  const r = 5.5;
  const length = 2 * Math.PI * r;
  return (
    <svg viewBox="0 0 14 14" className={cn('size-3.5 shrink-0 -rotate-90', className)} aria-hidden>
      <circle cx="7" cy="7" r={r} fill="none" stroke="currentColor" strokeOpacity={0.2} strokeWidth={2} />
      <circle
        cx="7"
        cy="7"
        r={r}
        fill="none"
        stroke="currentColor"
        strokeWidth={2}
        strokeLinecap="round"
        strokeDasharray={`${(Math.min(100, percent) / 100) * length} ${length}`}
      />
    </svg>
  );
}

function ContextMeter({ running }: { running: boolean }) {
  // 和右栏同一个 ContextUsage：ready / assistant-message 的上下文事实，页面不另算。
  const context = useKindStore((state) => state.context);
  const contextEstimated = useKindStore((state) => state.contextEstimated);
  const compacting = useKindStore((state) => state.compacting);
  const compact = useKindStore((state) => state.compact);
  const window = context?.window ?? 0;
  const used = context?.used ?? 0;
  const usage = contextUsedPercent(context);
  const usageText = contextPercentText(context);
  const tone = meterTone(context);
  const compactAt = context?.compactAt ?? null;
  // 压缩点竖线：同一个 compactAt/window，和右栏色条一条线。
  const compactLine =
    compactAt !== null && compactAt > 0 && window > 0 ? Math.min(100, (compactAt / window) * 100) : null;

  if (compacting) {
    return (
      <span className={cn(pill, 'text-ink-2')} data-kind="compacting">
        <LoaderCircle className="size-3.5 shrink-0 animate-spin" aria-hidden />
        <span data-kind="stat-text">正在压缩上下文…</span>
      </span>
    );
  }
  return (
    <Popover>
      <Hint
        content={
          <>
            上下文已用 <span data-kind="stat-number" className="tabular-nums">{usageText}</span>
            {window > 0 ? (
              <>
                {' '}
                · 约 <span data-kind="stat-number" className="tabular-nums">{formatTokens(used)}</span> /{' '}
                <span data-kind="stat-number" className="tabular-nums">{formatTokens(window)}</span>
              </>
            ) : null}
          </>
        }
      >
        <PopoverTrigger asChild>
          <button
            type="button"
            className={cn(pill, tone)}
            data-kind="context-meter"
            data-context-percent={usageText}
            data-context-warning={nearCompaction(context) ? 'true' : 'false'}
          >
            <Ring percent={usage} />
            <span data-kind="stat-number" className="tabular-nums">
              {usageText}
            </span>
          </button>
        </PopoverTrigger>
      </Hint>
      <PopoverContent
        side="top"
        align="end"
        sideOffset={8}
        onCloseAutoFocus={(event) => event.preventDefault()}
        className="w-64 rounded-card border-line-2 bg-raised p-3 text-2 shadow-[var(--shadow-pop)]"
        data-kind="context-popover"
      >
        <div className="flex items-baseline justify-between">
          <span className="text-ink">上下文</span>
          <span className={cn('tabular-nums', tone)} data-context-percent>{usageText}</span>
        </div>
        <div className="relative mt-2 h-1.5 overflow-hidden rounded-full bg-hover" data-context-bar>
          <div
            className={cn('h-full rounded-full', nearCompaction(context) ? 'bg-wait' : 'bg-ink-3')}
            style={{ width: usage + '%' }}
          />
          {compactLine !== null ? (
            <span
              data-context-compact-line
              title={'到这里自动压缩 · ' + formatExactTokens(compactAt ?? 0)}
              className="absolute inset-y-0 w-px bg-ink"
              style={{ left: compactLine + '%' }}
            />
          ) : null}
        </div>
        <div className="mt-2 space-y-[1px]">
          <div data-context-row="used">
            <Row
              label={contextEstimated ? '已用（压缩后估算）' : '已用'}
              value={window > 0 ? formatExactTokens(used) : '不知道'}
            />
          </div>
          <div data-context-row="compact-at">
            <Row label="到这里自动压缩" value={compactAt === null ? '不知道' : formatExactTokens(compactAt)} />
          </div>
          <div data-context-row="window">
            <Row label="窗口" value={window > 0 ? formatExactTokens(window) : '不知道'} />
          </div>
        </div>
        <p className="mt-2 text-1 leading-4 text-ink-3">
          快满时会自动压缩。也可以现在压：之前的对话换成一份摘要，原文留在日志里。
        </p>
        <button
          type="button"
          onClick={compact}
          disabled={running || usage === 0}
          title={running ? '这一轮做完再压缩' : undefined}
          className="mt-2 w-full rounded-btn border border-line-2 py-1 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink disabled:cursor-not-allowed disabled:opacity-50"
          data-kind="compact"
        >
          {running ? '这一轮做完再压缩' : '现在压缩'}
        </button>
      </PopoverContent>
    </Popover>
  );
}

export function ComposerDock({
  running,
  waitingQuestion,
  onJumpToQuestion,
}: {
  running: boolean;
  waitingQuestion: boolean;
  onJumpToQuestion: () => void;
}) {
  const stats = useKindStore((state) => state.stats);
  return (
    <TooltipProvider delayDuration={150}>
      <div className="mt-1.5 flex items-center gap-1 text-1" data-kind="composer-dock">
        <ActivityPill turns={stats.turns} steps={stats.steps} />
        <UsagePill
          usage={{
            input: stats.input,
            output: stats.output,
            cacheRead: stats.cacheRead,
            cacheWrite: stats.cacheWrite,
          }}
        />
        <CostPill cost={stats.cost} unpriced={stats.unpriced} />
        <span className="ml-auto" />
        {waitingQuestion ? (
          <button
            type="button"
            onClick={onJumpToQuestion}
            className="flex items-center gap-1 px-2 text-wait transition-opacity hover:opacity-80"
            data-kind="waiting-hint"
          >
            <CircleHelp className="size-3.5 shrink-0" aria-hidden />
            <span data-kind="stat-text">Kind 在等你回答</span>
          </button>
        ) : null}
        <ContextMeter running={running} />
      </div>
    </TooltipProvider>
  );
}

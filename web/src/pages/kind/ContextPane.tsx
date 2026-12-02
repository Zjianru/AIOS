/**
 * Kind 右栏「Kind 现在带着」。
 *
 * 只读 store 里那一份 ContextUsage（ready / assistant-message 的上下文事实）：
 * used/window/compactAt/maxOutput/estimated/sections。页面不重新估算、不另存百分比。
 */

import { useState } from 'react';
import { ChevronRight } from 'lucide-react';
import { useKindStore } from './kindStore';
import {
  CONTEXT_BLOCKS,
  blockMetaOf,
  blockPercentText,
  contextPercentText,
  contextSections,
  hasSections,
} from './contextFacts';
import { cn } from '@/lib/utils';
import { formatTokens } from '@/lib/numbers';
import type { ContextUsage } from '@/data/generated/ContextUsage';
import type { ContextBlockView } from '@/data/generated/ContextBlockView';

interface BarFacts {
  window: number;
  used: number;
  estimated: number | null;
  compactAt: number | null;
  filled: number;
  gap: number;
  free: number;
  reserved: number;
}

/** 色条只做窗口比例：八块、差额、空着、压缩点后预留；数都来自同一份 context。 */
function barFactsOf(context: ContextUsage | null): BarFacts {
  const window = context?.window ?? 0;
  const used = context?.used ?? 0;
  const estimated = context?.estimated ?? null;
  const compactAt = context?.compactAt ?? null;
  const filled = Math.max(used, estimated ?? 0);
  const gap = estimated === null ? 0 : Math.max(0, used - estimated);
  const free = Math.max(0, (compactAt !== null && compactAt > 0 ? compactAt : window) - filled);
  const reserved =
    compactAt !== null && compactAt > 0 ? Math.max(0, window - Math.max(compactAt, filled)) : 0;
  return { window, used, estimated, compactAt, filled, gap, free, reserved };
}

function ContextBar({ context }: { context: ContextUsage | null }) {
  const facts = barFactsOf(context);
  const sections = contextSections(context);
  const widthOf = (tokens: number) =>
    facts.window > 0 ? Math.min(100, (tokens / facts.window) * 100) : 0;
  const compactLine =
    facts.compactAt !== null && facts.compactAt > 0 && facts.window > 0
      ? Math.min(100, (facts.compactAt / facts.window) * 100)
      : null;

  return (
    <div
      className="relative mt-2 h-2 overflow-hidden rounded-badge bg-line/60"
      data-context-bar
    >
      <div className="absolute inset-0 flex overflow-hidden">
        {sections.length > 0 ? (
          sections.map((block) => {
            const meta = blockMetaOf(block.key);
            const background = meta.color > 0 ? 'var(--kf-c' + meta.color + ')' : 'var(--ink-3)';
            return (
              <span
                key={block.key}
                data-context-segment={block.key}
                title={meta.name + ' · ' + formatTokens(block.tokens)}
                className="h-full shrink-0"
                style={{ width: widthOf(block.tokens) + '%', backgroundColor: background }}
              />
            );
          })
        ) : facts.used > 0 ? (
          <span
            data-context-segment="used"
            className="h-full shrink-0 bg-run"
            style={{ width: widthOf(facts.used) + '%' }}
          />
        ) : null}
        {facts.gap > 0 ? (
          <span
            data-context-segment="gap"
            title="未归类/系统开销"
            className="h-full shrink-0 bg-ink-3/40"
            style={{ width: widthOf(facts.gap) + '%' }}
          />
        ) : null}
        {facts.free > 0 ? (
          <span
            data-context-segment="free"
            className="h-full shrink-0"
            style={{ width: widthOf(facts.free) + '%' }}
          />
        ) : null}
        {facts.reserved > 0 ? (
          <span
            data-context-segment="reserved"
            title="压缩点后预留"
            className="h-full shrink-0 bg-ink-3/15"
            style={{ width: widthOf(facts.reserved) + '%' }}
          />
        ) : null}
      </div>
      {compactLine !== null ? (
        <span
          data-context-compact-line
          title={'到这里自动压缩 · ' + formatTokens(facts.compactAt ?? 0)}
          className="absolute inset-y-0 w-px bg-ink"
          style={{ left: compactLine + '%' }}
        />
      ) : null}
    </div>
  );
}

/** 一块的展开：count/note/items；旧日志没有 sections 时只说明旧会话没有逐项。 */
function BlockDetail({
  block,
  legacy,
  hasBlocks,
}: {
  block: ContextBlockView | null;
  legacy: boolean;
  hasBlocks: boolean;
}) {
  if (!block) {
    return <p className="pb-1.5 pl-5 pr-1 text-1 leading-4 text-ink-3">还没有逐项清单；本轮按实际请求估算。</p>;
  }
  const meta = blockMetaOf(block.key);
  const items = block.items ?? [];
  return (
    <div className="pb-1.5 pl-5 pr-1 text-1 leading-4 text-ink-3" data-context-block-detail={block.key}>
      {block.count !== undefined && block.count !== null ? (
        <div data-context-block-count={block.count}>
          共 {block.count} {meta.unit}
        </div>
      ) : null}
      {block.note ? <div data-context-block-note>{block.note}</div> : null}
      {items.length > 0 ? (
        <ul className="mt-0.5 space-y-0.5">
          {items.map((item, index) => (
            <li key={item.label + ':' + String(index)} className="flex items-baseline gap-2">
              <span className="min-w-0 flex-1 truncate text-ink-2" title={item.label}>
                {item.label}
                {item.note ? <span className="text-ink-3"> · {item.note}</span> : null}
              </span>
              {item.tokens !== undefined && item.tokens !== null ? (
                <span className="shrink-0 tabular-nums">{formatTokens(item.tokens)}</span>
              ) : null}
            </li>
          ))}
        </ul>
      ) : (
        <p>{legacy ? (hasBlocks ? '旧会话没有逐项清单；本轮按实际请求估算。' : '还没有逐项清单；本轮按实际请求估算。') : '这一块没有逐项。'}</p>
      )}
    </div>
  );
}

export function ContextPane() {
  const context = useKindStore((state) => state.context);
  const model = useKindStore((state) => state.model.label);
  const [open, setOpen] = useState<Set<string>>(new Set());
  const facts = barFactsOf(context);
  const sections = contextSections(context);
  const legacy = !hasSections(context);
  const hasBlocks = Boolean(context?.blocks);
  const percent = contextPercentText(context);
  const difference = facts.estimated === null ? null : facts.gap;
  const rows: (ContextBlockView | null)[] =
    sections.length > 0 ? sections : CONTEXT_BLOCKS.map(() => null);

  const toggle = (key: string) => {
    setOpen((previous) => {
      const next = new Set(previous);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  return (
    <section className="flex min-h-0 flex-1 flex-col overflow-hidden" data-block="carrying" data-context-has-sections={sections.length > 0 ? 'true' : 'false'}>
      <header className="shrink-0 px-4 pt-3">
        <div className="flex items-baseline gap-2">
          <h3 className="text-3 font-medium text-ink">Kind 现在带着</h3>
          <span className="ml-auto border-b border-dashed border-ink-3/40 text-2 text-ink-2 brand-type" data-context-percent={percent}>
            {percent}
          </span>
        </div>
        <div className="mt-1 flex items-baseline gap-1 text-1 text-ink-3" data-context-summary>
          <span className="max-w-[45%] truncate text-ink-2" data-context-model title={model}>
            {model}
          </span>
          <span aria-hidden>·</span>
          <span>已用</span>
          <span className="tabular-nums text-ink-2" data-context-used={facts.used}>
            {formatTokens(facts.used)}
          </span>
          <span>/</span>
          <span className="tabular-nums text-ink-2" data-context-window={facts.window}>
            {formatTokens(facts.window)}
          </span>
        </div>
        <ContextBar context={context} />
        <div className="mt-1.5 grid grid-cols-2 gap-x-3 gap-y-0.5 text-1 text-ink-3" data-context-facts>
          <span>
            八块估算{' '}
            <span className="tabular-nums text-ink-2" data-context-estimated={facts.estimated ?? ''}>
              {facts.estimated === null ? '—' : formatTokens(facts.estimated)}
            </span>
          </span>
          <span>
            差额{' '}
            <span className="tabular-nums text-ink-2" data-context-difference={difference ?? ''}>
              {difference === null ? '—' : formatTokens(difference)}
            </span>
          </span>
          <span>
            空着{' '}
            <span className="tabular-nums text-ink-2" data-context-free={facts.window > 0 ? facts.free : ''}>
              {facts.window > 0 ? formatTokens(facts.free) : '—'}
            </span>
          </span>
          <span>
            自动压缩点{' '}
            <span className="tabular-nums text-ink-2" data-context-compact-at={facts.compactAt ?? ''}>
              {facts.compactAt === null ? '—' : formatTokens(facts.compactAt)}
            </span>
          </span>
          <span className="col-span-2">
            输出预留{' '}
            <span className="tabular-nums text-ink-2" data-context-max-output={context?.maxOutput ?? ''}>
              {context?.maxOutput === null || context?.maxOutput === undefined ? '—' : formatTokens(context.maxOutput)}
            </span>
          </span>
        </div>
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto px-4 pt-1.5">
        {rows.map((block, index) => {
          const meta = blockMetaOf(block?.key ?? CONTEXT_BLOCKS[index]?.key ?? String(index));
          const key = block?.key ?? meta.key;
          const isOpen = open.has(key);
          const tokens = block?.tokens;
          const placeholder = block === null;
          return (
            <div key={key} className="border-b border-line/60 last:border-0">
              <button
                type="button"
                data-context-block={key}
                data-context-block-tokens={tokens ?? ''}
                onClick={() => toggle(key)}
                className="flex w-full items-center gap-1.5 py-1.5 text-left transition-colors hover:text-ink-2"
              >
                <ChevronRight className={cn('size-3 shrink-0 text-ink-3 transition-transform', isOpen && 'rotate-90')} />
                <span
                  className="size-[9px] shrink-0 rounded-[2px]"
                  style={{ backgroundColor: meta.color > 0 ? 'var(--kf-c' + meta.color + ')' : 'var(--ink-3)' }}
                  aria-hidden="true"
                />
                <span className="truncate text-2 text-ink">{meta.name}</span>
                <span className="ml-auto shrink-0 text-1 text-ink-3">
                  {placeholder || tokens === undefined
                    ? '还没有分块估算'
                    : formatTokens(tokens) + ' token · ' + blockPercentText(tokens, facts.window)}
                </span>
              </button>
              {isOpen ? <BlockDetail block={block} legacy={legacy} hasBlocks={hasBlocks} /> : null}
            </div>
          );
        })}
        <p className="py-2 text-1 leading-4 text-ink-3">
          {hasBlocks || sections.length > 0
            ? '八块是内核按这次请求估算的；差额是实际占用量减八块估算，不摊。'
            : '各块大小还没有估算；色条总长用服务商报的实际占用，不按估算补。'}
        </p>
      </div>
    </section>
  );
}

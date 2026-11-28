/**
 * Kind 右栏「Kind 现在带着」。
 *
 * 色条总长用现有 ContextUsage（used/window 真值）；块名照原型列。
 * 八块是内核按真实请求估算的 token（T102），页面只显示。
 */

import { useState } from 'react';
import { ChevronRight } from 'lucide-react';
import { useKindStore } from './kindStore';
import { contextMeter } from '@/lib/context-meter';
import { cn } from '@/lib/utils';
import type { ContextBlocksView } from '@/data/generated/ContextBlocksView';

const BLOCKS: { name: string; key: keyof ContextBlocksView; source: string }[] = [
  { name: '基本设定', key: 'basic', source: 'system prompt 与工作区指令；角色已从这块减出' },
  { name: '能力说明', key: 'capability', source: '工具表与 skill 目录' },
  { name: '角色', key: 'role', source: 'identity prompt' },
  { name: '记忆', key: 'memory', source: '记忆注入' },
  { name: '资料', key: 'material', source: '文件/对象引用与项目清单，不读正文' },
  { name: '你发的批注', key: 'annotations', source: '引用块' },
  { name: '对话历史', key: 'history', source: '其余用户/模型消息、压缩检查点与任务书' },
  { name: '工具结果', key: 'toolResults', source: '工具返回' },
];
function fmtTokens(tokens: number): string { if (tokens >= 1_000_000) return (tokens / 1_000_000).toFixed(1) + 'M'; if (tokens >= 1000) return (tokens / 1000).toFixed(1) + 'k'; return String(tokens); }

export function ContextPane() {
  const contextUsed = useKindStore((state) => state.contextUsed);
  const contextWindow = useKindStore((state) => state.contextWindow);
  const blocks = useKindStore((state) => state.contextBlocks);
  const meter = contextMeter(contextUsed, contextWindow);
  const [open, setOpen] = useState<Set<string>>(new Set());

  const toggle = (name: string) => {
    setOpen((previous) => {
      const next = new Set(previous);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  };

  return (
    <section className="flex min-h-0 flex-1 flex-col overflow-hidden" data-block="carrying">
      <header className="shrink-0 px-4 pt-3">
        <div className="flex items-baseline gap-2">
          <h3 className="text-3 font-medium text-ink">Kind 现在带着</h3>
          <span className="ml-auto border-b border-dashed border-ink-3/40 text-2 text-ink-2 brand-type">
            {meter.reading}
          </span>
        </div>
        <div className="mt-2 h-2 overflow-hidden rounded-badge bg-line/60">
          <span className="block h-full bg-run transition-[width]" style={{ width: meter.barPercent + '%' }} />
        </div>
        <p className="mt-1 text-1 text-ink-3">总长是服务商报的实际占用（used / window）。</p>
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto px-4 pt-1.5">
        {BLOCKS.map((block, index) => {
          const name = block.name;
          const isOpen = open.has(name);
          return (
            <div key={name} className="border-b border-line/60 last:border-0">
              <button
                type="button"
                data-context-block={name}
                onClick={() => toggle(name)}
                className="flex w-full items-center gap-1.5 py-1.5 text-left transition-colors hover:text-ink-2"
              >
                <ChevronRight className={cn('size-3 shrink-0 text-ink-3 transition-transform', isOpen && 'rotate-90')} />
                <span
                  className="size-[9px] shrink-0 rounded-[2px]"
                  style={{ backgroundColor: 'var(--kf-c' + (index + 1) + ')' }}
                  aria-hidden="true"
                />
                <span className="truncate text-2 text-ink">{name}</span>
                <span className="ml-auto shrink-0 text-1 text-ink-3">{blocks ? fmtTokens(blocks[block.key]) + ' token' : '还没有分块估算'}</span>
              </button>
              {isOpen ? (
                <p className="pb-1.5 pl-5 pr-1 text-1 leading-4 text-ink-3">
                  {block.source}；本轮按实际请求估算。
                </p>
              ) : null}
            </div>
          );
        })}
        <p className="py-2 text-1 leading-4 text-ink-3">
          {blocks ? '八块是估算；色条总长是服务商报的实际占用，差额记为未归类/系统开销。' : '各块大小还没有估算；色条总长是服务商报的实际占用，不按估算补。'}
        </p>
      </div>
    </section>
  );
}

/**
 * 压缩：对话里一条分隔线，点开看摘要。手动和自动都一样，只是标不同。
 *
 * 前后占用只读日志里的 used/window 事实（compaction/summary + 压缩后第一条
 * assistant/message 的 contextParts）；这里显示时才算百分比，不另存。
 */

import { useState } from 'react';
import { ChevronRight } from 'lucide-react';
import { cn } from '@/lib/utils';
import { pairPercentText } from './contextFacts';
import { Markdown } from './Markdown';
import type { CompactionView } from './viewTypes';

export function CompactionDivider({ compaction }: { compaction: CompactionView }) {
  const [open, setOpen] = useState(false);
  const before = pairPercentText(compaction.before);
  const after = pairPercentText(compaction.after);
  return (
    <div
      className="px-6 py-3"
      data-kind="compaction"
      data-manual={compaction.manual}
      data-compaction-before-used={compaction.before?.used ?? ''}
      data-compaction-before-window={compaction.before?.window ?? ''}
      data-compaction-after-used={compaction.after?.used ?? ''}
      data-compaction-after-window={compaction.after?.window ?? ''}
    >
      <div className="flex items-center gap-3 text-1 text-ink-3">
        <span className="h-px flex-1 bg-line" />
        <button type="button" onClick={() => setOpen((value) => !value)} className="flex items-center gap-1.5 transition-colors hover:text-ink-2">
          <ChevronRight className={cn('size-3 transition-transform', open && 'rotate-90')} />
          {compaction.manual
            ? '已总结 · ' + (compaction.manual === 'from' ? '你选的那句到这里' : '你选的那句之前')
            : '上下文已压缩 · ' + (compaction.auto ? '快满了，自动' : '你手动')}
          {before !== null && after !== null ? (
            <>
              {' '}· 占用 <span className="brand-type">{before}</span> →{' '}
              <span className="brand-type">{after}</span>
            </>
          ) : null}
        </button>
        <span className="h-px flex-1 bg-line" />
      </div>
      {open ? (
        <div className="mx-auto mt-2 max-w-[560px] rounded-card border border-line bg-pane/60 px-3 py-2 text-2 leading-5 text-ink-2">
          <div className="mb-1 text-1 text-ink-3">之前的对话由这份摘要代替；原文都还在日志里。</div>
          <Markdown text={compaction.summary} />
        </div>
      ) : null}
    </div>
  );
}

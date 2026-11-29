import { useState } from 'react';
import { Markdown } from '@/pages/kind/Markdown';
import { previewOf } from '@/pages/kind/cards/BodyText';

/**
 * 正文槽的统一渲染（D72/D182）：Markdown 渲染，长了折起（默认超过 600 字折）。
 *
 * 结果卡正文、任务说明、图页摘要都用这一份，避免各页各写一套折起规则。
 */
export function RichBody({
  text,
  folded = false,
  foldAt = 600,
  className,
  dataKind = 'rich-body',
  expandLabel = '展开全文',
}: {
  text: string | null | undefined;
  /** 调用方已经判定要折（如结果卡 summary/question 的 folded 事实）。 */
  folded?: boolean;
  /** 超过这么多字自动折起；不传则只按 folded。 */
  foldAt?: number;
  className?: string;
  dataKind?: string;
  expandLabel?: string;
}) {
  const [open, setOpen] = useState(false);
  if (!text) return null;
  const overLimit = foldAt > 0 && text.length > foldAt;
  const showFolded = (folded || overLimit) && !open;
  return (
    <div className={className} data-kind={dataKind}>
      <Markdown text={showFolded ? previewOf(text) : text} />
      {showFolded ? (
        <button
          type="button"
          data-action="body-expand"
          onClick={(event) => {
            // 卡片/条目本身可点（整块进任务页）：展开是正文自己的操作，不能冒泡成跳转。
            event.stopPropagation();
            setOpen(true);
          }}
          onKeyDown={(event) => {
            event.stopPropagation();
          }}
          className="mt-1 text-1 text-ink-3 transition-colors hover:text-ink"
        >
          {expandLabel}
        </button>
      ) : null}
    </div>
  );
}

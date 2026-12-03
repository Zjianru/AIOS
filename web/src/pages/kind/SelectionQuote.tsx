/**
 * 选中一段文字后浮「引用」按钮的共享件。
 *
 * 来源由调用方给（任务对话/报告/阅读页/Office 预览）；选中范围必须在本件里面。
 * actions 可以加带头语的按钮（Office 的「问依据」「要求修改」）；cite 给这段选区的
 * 出处（Office 的「文件 · 版本 · 第 N 页」），拼在引用正文前面。
 */
import { useRef, useState } from 'react';
import { createPortal } from 'react-dom';

export interface SelectionQuoteSource {
  kind: string;
  id: string;
  title: string;
  version?: number | null;
  taskId?: string | null;
}

export interface SelectionAction {
  label: string;
  /** 拼在引用正文最前面的头语，如「问依据：」。 */
  lead?: string;
  /** data-kind；默认唯一按钮是 quote-selection，多按钮时其余用这个。 */
  kind?: string;
}

interface SelectionQuoteProps {
  source: SelectionQuoteSource;
  onQuote: (text: string, source: SelectionQuoteSource) => void;
  children: React.ReactNode;
  className?: string;
  /** 额外/替换按钮；默认只有一个「引用」。 */
  actions?: SelectionAction[];
  /** 这段选区的出处（例如「第 2 页」），拼在正文前。 */
  cite?: (range: Range) => string | null;
}

export function SelectionQuote({ source, onQuote, children, className, actions, cite }: SelectionQuoteProps) {
  const areaRef = useRef<HTMLDivElement | null>(null);
  const [spot, setSpot] = useState<{ text: string; left: number; top: number; citation: string | null } | null>(null);

  const capture = () => {
    const area = areaRef.current;
    const selection = window.getSelection();
    if (!area || !selection || selection.isCollapsed) {
      setSpot(null);
      return;
    }
    const text = selection.toString().trim();
    if (!text) {
      setSpot(null);
      return;
    }
    const range = selection.getRangeAt(0);
    if (!area.contains(range.commonAncestorContainer)) {
      setSpot(null);
      return;
    }
    const rect = range.getBoundingClientRect();
    const buttons = Math.max(1, actions?.length ?? 1);
    const width = 24 + buttons * 64;
    setSpot({
      text,
      left: Math.min(Math.max(8, rect.left), window.innerWidth - width - 8),
      top: Math.min(rect.bottom + 6, window.innerHeight - 40),
      citation: cite?.(range) ?? null,
    });
  };

  const quote = (action: SelectionAction) => {
    if (!spot) return;
    const head = (action.lead ?? '') + (spot.citation ?? '');
    onQuote(head ? head + String.fromCharCode(10) + spot.text : spot.text, source);
    setSpot(null);
    window.getSelection()?.removeAllRanges();
  };

  const buttons = actions && actions.length > 0 ? actions : [{ label: '引用' }];
  return (
    <div ref={areaRef} className={className} onMouseUp={capture} onKeyUp={capture}>
      {children}
      {spot
        ? createPortal(
            <span
              style={{ position: 'fixed', left: spot.left, top: spot.top }}
              className="z-[9999] flex items-center gap-0.5 rounded-btn border border-line-2 bg-raised p-0.5 shadow-[var(--shadow-pop)]"
            >
              {buttons.map((action, index) => (
                <button
                  key={action.label}
                  type="button"
                  data-kind={action.kind ?? (index === 0 ? 'quote-selection' : 'quote-action')}
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => quote(action)}
                  className="rounded-btn px-2 py-1 text-1 text-ink hover:bg-hover"
                >
                  {action.label}
                </button>
              ))}
            </span>,
            document.body,
          )
        : null}
    </div>
  );
}

/**
 * 就地选：给一样东西加上另一些东西（给角色配技能、放资料）时，在当前页上浮一层半透明的框选，不跳走。
 *
 * 照原型 app-v14 f55b5d9 components/pick/PickDialog.tsx：上面一个搜索框，下面按组列出来，能勾几项，最后一下加上。
 * - ↑↓ 挪高亮，回车勾上或取消高亮那一行，⌘回车加上；鼠标点一行也是勾。
 * - 已经有的打勾、灰着，写「已有」；现在用不了的照样能加，旁边写缺什么。
 * - Esc 关掉，什么都不改。
 */

import { useEffect, useMemo, useRef, useState } from 'react';
import type { ComponentType, KeyboardEvent, ReactNode } from 'react';
import { Check, Search } from 'lucide-react';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import { cn } from '@/lib/utils';

export interface PickRow {
  id: string;
  title: string;
  /** 右边一小行：版本、来源。 */
  sub?: string;
  /** 下面一行：做什么用。 */
  brief?: string;
  /** 现在用不了的原因。 */
  problem?: string;
  /** 已经有了。 */
  taken?: boolean;
  /** 左边的小图标；不给就用名字的第一个字。 */
  icon?: ComponentType<{ className?: string }>;
}

export interface PickGroup {
  label: string;
  rows: PickRow[];
}

function Tile({ row, on }: { row: PickRow; on: boolean }) {
  const Icon = row.icon;
  return (
    <span
      className={cn(
        'grid size-7 shrink-0 place-items-center rounded-[7px] text-2 font-medium transition-colors',
        on ? 'bg-ink/10 text-ink' : 'bg-hover text-ink-2',
      )}
      style={{ boxShadow: 'inset 0 0 0 1px var(--line)' }}
      aria-hidden="true"
    >
      {Icon ? <Icon className="size-3.5" /> : row.title.slice(0, 1)}
    </span>
  );
}

function Box({ on, taken }: { on: boolean; taken?: boolean }) {
  return (
    <span
      className={cn(
        'grid size-[18px] shrink-0 place-items-center rounded-[5px] transition-[background-color,box-shadow] duration-150',
        on ? 'bg-ink text-content' : 'bg-transparent',
        taken && 'opacity-60',
      )}
      style={{ boxShadow: on ? 'inset 0 1px 0 rgba(255,255,255,.2)' : 'inset 0 0 0 1.5px var(--line-2)' }}
      aria-hidden="true"
    >
      {on ? <Check className="size-3" strokeWidth={3} /> : null}
    </span>
  );
}

export function PickDialog({
  open,
  onClose,
  title,
  description,
  placeholder,
  groups,
  unit,
  onPick,
  footer,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  description: string;
  placeholder: string;
  groups: PickGroup[];
  /** 「加上 2 个」的量词。 */
  unit: string;
  onPick: (ids: string[]) => void;
  /** 列表最后一行：列表里没有时去哪弄。 */
  footer?: ReactNode;
}) {
  const [query, setQuery] = useState('');
  const [picked, setPicked] = useState<string[]>([]);
  const [at, setAt] = useState(0);
  const list = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (open) {
      setQuery('');
      setPicked([]);
      setAt(0);
    }
  }, [open]);

  const q = query.trim().toLowerCase();
  const shown = useMemo(
    () =>
      groups
        .map((group) => ({
          ...group,
          rows: q
            ? group.rows.filter((row) =>
                [row.title, row.sub, row.brief].some((text) => text?.toLowerCase().includes(q)),
              )
            : group.rows,
        }))
        .filter((group) => group.rows.length),
    [groups, q],
  );
  // 键盘只在能勾的行之间走
  const flat = useMemo(() => shown.flatMap((group) => group.rows).filter((row) => !row.taken), [shown]);
  const active = flat[Math.min(at, flat.length - 1)];

  useEffect(() => setAt(0), [q]);
  useEffect(() => {
    if (!active) return;
    list.current?.querySelector('[data-row="' + CSS.escape(active.id) + '"]')?.scrollIntoView({ block: 'nearest' });
  }, [active]);

  const toggle = (row: PickRow) => {
    if (row.taken) return;
    setPicked((prev) => (prev.includes(row.id) ? prev.filter((id) => id !== row.id) : [...prev, row.id]));
  };
  const commit = () => {
    if (!picked.length) return;
    onPick(picked);
    onClose();
  };
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.nativeEvent.isComposing) return;
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      setAt((index) => (index + 1) % Math.max(flat.length, 1));
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      setAt((index) => (index - 1 + flat.length) % Math.max(flat.length, 1));
    } else if (event.key === 'Enter') {
      event.preventDefault();
      if (event.metaKey || event.ctrlKey) commit();
      else if (active) toggle(active);
    }
  };

  return (
    <Dialog open={open} onOpenChange={(next) => !next && onClose()}>
      <DialogContent
        className="top-[14%] max-w-[580px] translate-y-0 gap-0 overflow-hidden p-0"
        showCloseButton={false}
        data-kind="pick-dialog"
        onKeyDown={onKeyDown}
      >
        <div className="px-4 pt-4">
          <div className="flex items-baseline gap-2">
            <DialogTitle className="min-w-0 flex-1 truncate text-4 font-medium text-ink">{title}</DialogTitle>
            <span
              className={cn('shrink-0 text-1 text-ink-3 brand-type transition-opacity duration-150', picked.length ? 'opacity-100' : 'opacity-0')}
              aria-live="polite"
            >
              已选 {picked.length}
            </span>
          </div>
          <DialogDescription className="mt-0.5 text-2 text-ink-3">{description}</DialogDescription>
          <label className="mt-3 flex h-9 items-center gap-2 rounded-[8px] bg-hover px-3 transition-shadow focus-within:shadow-[inset_0_0_0_1px_var(--line-2)]">
            <Search className="size-3.5 shrink-0 text-ink-3" />
            <input
              autoFocus
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={placeholder}
              className="h-full min-w-0 flex-1 bg-transparent text-3 text-ink outline-none placeholder:text-ink-3"
              data-kind="pick-input"
            />
          </label>
        </div>

        <div ref={list} className="mt-2 max-h-[min(420px,54vh)] overflow-y-auto px-2 pb-2" role="listbox" aria-multiselectable>
          {shown.length ? (
            shown.map((group) => (
              <div key={group.label} role="group" aria-label={group.label} data-pick-group={group.label}>
                <div className="px-2 pb-1 pt-2.5 text-1 text-ink-3">{group.label}</div>
                {group.rows.map((row) => {
                  const mine = picked.includes(row.id);
                  const on = row.taken || mine;
                  return (
                    <div
                      key={row.id}
                      role="option"
                      aria-selected={on}
                      aria-disabled={row.taken}
                      onClick={() => toggle(row)}
                      onMouseMove={() => {
                        const index = flat.indexOf(row);
                        if (index >= 0 && index !== at) setAt(index);
                      }}
                      className={cn(
                        'flex cursor-default items-center gap-3 rounded-btn px-2 py-[7px] transition-colors',
                        row.taken ? 'cursor-not-allowed opacity-50' : 'hover:bg-hover',
                        !row.taken && row === active && 'bg-hover',
                      )}
                      data-active={!row.taken && row === active}
                      data-kind="pick-row"
                      data-row={row.id}
                      data-picked={mine}
                    >
                      <Tile row={row} on={mine} />
                      <span className="min-w-0 flex-1">
                        <span className="flex items-baseline gap-2">
                          <span className="truncate text-3 text-ink">{row.title}</span>
                          {row.taken ? <span className="shrink-0 rounded-badge bg-hover px-1.5 text-1 text-ink-3">已有</span> : null}
                          {row.sub ? <span className="ml-auto shrink-0 pl-2 text-1 text-ink-3">{row.sub}</span> : null}
                        </span>
                        {row.brief ? <span className="block truncate text-2 text-ink-3">{row.brief}</span> : null}
                        {row.problem && !row.taken ? (
                          <span className="mt-0.5 flex items-center gap-1.5 text-1 text-wait">
                            <span className="size-1.5 shrink-0 rounded-full bg-wait" aria-hidden="true" />
                            {row.problem}，加上了也要先补上才能用
                          </span>
                        ) : null}
                      </span>
                      <Box on={on} taken={row.taken} />
                    </div>
                  );
                })}
              </div>
            ))
          ) : (
            <div className="px-2 py-8 text-center text-2 text-ink-3">
              {query.trim() ? '「' + query.trim() + '」没有' : '没有可选的'}
            </div>
          )}
          {footer ? <div className="px-2 pb-1 pt-3 text-1 text-ink-3">{footer}</div> : null}
        </div>

        <div className="flex h-12 items-center gap-3 border-t border-line bg-hover/40 px-3">
          <span className="flex items-center gap-1 text-1 text-ink-3">
            <span className="rounded-badge border border-line px-1 text-1 text-ink-3">↑</span>
            <span className="rounded-badge border border-line px-1 text-1 text-ink-3">↓</span>
            <span className="ml-0.5">选</span>
          </span>
          <span className="flex items-center gap-1 text-1 text-ink-3">
            <span className="rounded-badge border border-line px-1 text-1 text-ink-3">↵</span>
            <span className="ml-0.5">勾上</span>
          </span>
          <span className="ml-auto" />
          <button
            type="button"
            onClick={onClose}
            className="h-7 rounded-btn px-3 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink"
          >
            取消
          </button>
          <button
            type="button"
            onClick={commit}
            disabled={!picked.length}
            className="flex h-7 items-center gap-2 rounded-btn bg-ink pl-3 pr-1.5 text-2 font-medium text-content disabled:opacity-35"
            data-kind="pick-commit"
          >
            {picked.length ? '加上 ' + picked.length + ' ' + unit : '加上'}
            <span className="flex items-center gap-0.5 rounded-[4px] bg-content/15 px-1 py-px text-1 font-normal">⌘↵</span>
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

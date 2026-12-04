/**
 * 记忆页（10 篇 10.6 / 08 篇）：搜（记忆、日记、Kind 对话，带出处）、关于你、
 * 条目（左范围、右「你定的 / Kind 记的」，Kind 记的能定下来）、Kind 的日记（只读）、
 * 做梦（开关/间隔/上次/下次/马上整理/历次明细）、隔离区。
 *
 * 数据一次 MemoryRead 读全量；动作一次 MemoryAction；服务推 memory/changed 就重读。
 */

import { useEffect, useMemo, useState } from 'react';
import { Bookmark, ChevronRight, RotateCcw, Search, Trash2 } from 'lucide-react';
import type {
  MemoryDreamRunView,
  MemoryHitView,
  MemoryItemView,
  MemoryRevisionView,
} from '@/data/service';
import { memoryRead } from '@/data/service';
import type { MemoryActionKind } from '@/data/service';
import { formatCost } from '@/lib/numbers';
import { go } from '@/app/navigate';
import { useRouteStore } from '@/app/routeStore';
import { useProjectName, useProjectStore } from '@/pages/project/projectStore';

const SECTIONS = [
  { id: 'about', label: '关于你' },
  { id: 'entries', label: '记忆条目' },
  { id: 'diary', label: 'Kind 的日记' },
  { id: 'dream', label: '做梦' },
  { id: 'quarantine', label: '隔离区' },
] as const;
import { mountMemoryLive, useMemoryState } from './memoryStore';
import { memorySourceLabel } from './sourceLabel';
import { setPendingDraft } from '@/lib/pendingDraft';

function clock(at: number | null | undefined): string {
  if (!at) return '未知';
  const date = new Date(at);
  const pad = (value: number) => String(value).padStart(2, '0');
  return (
    String(date.getFullYear()) +
    '-' +
    pad(date.getMonth() + 1) +
    '-' +
    pad(date.getDate()) +
    ' ' +
    pad(date.getHours()) +
    ':' +
    pad(date.getMinutes())
  );
}

/** 历次版本里的「谁改的」。 */
function actorLabel(actor: string): string {
  if (actor === 'user') return '你改的';
  if (actor === 'kind') return 'Kind 改的';
  if (actor === 'dream') return '做梦改的';
  return '系统改的';
}

function dayOf(at: number): string {
  const date = new Date(at);
  const pad = (value: number) => String(value).padStart(2, '0');
  return pad(date.getMonth() + 1) + '-' + pad(date.getDate());
}

function Section({
  id,
  title,
  hint,
  actions,
  children,
}: {
  id: string;
  title: string;
  hint?: string;
  actions?: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <section id={'mem-' + id} data-memory-section={id} className="scroll-mt-16 rounded-btn border border-line bg-content p-4">
      <div className="mb-3 flex items-baseline gap-2">
        <h2 className="text-3 font-medium text-ink">{title}</h2>
        {hint ? <span className="text-2 text-ink-3">{hint}</span> : null}
        {actions ? <span className="ml-auto">{actions}</span> : null}
      </div>
      {children}
    </section>
  );
}

/** 原型按钮：普通是浅底悬停，主要动作是实心（不用蓝色链接字）。 */
const btn = 'shrink-0 rounded-btn px-2 py-0.5 text-1 text-ink-2 transition-colors hover:bg-hover hover:text-ink';
const btnSolid = 'shrink-0 rounded-btn bg-ink px-2.5 py-0.5 text-1 transition-opacity hover:opacity-90';
const actionClass = btn;
const primaryActionClass = btnSolid;

function ItemRow({
  item,
  collapsible = false,
  onEdit,
  onDelete,
  onPin,
  onRestore,
}: {
  item: MemoryItemView;
  collapsible?: boolean;
  onEdit?: () => void;
  onDelete?: () => void;
  onPin?: () => void;
  onRestore?: () => void;
}) {
  const projectName = useProjectName(item.projectId);
  const [open, setOpen] = useState(!collapsible);
  return (
    <div
      data-kind="memory-item"
      data-id={item.id}
      data-layer={item.layer}
      data-scope={item.scope}
      data-binding={item.binding}
      data-invalid={item.invalidReason ?? ''}
      className={
        'flex items-start gap-2 border-b border-line-2 py-2 last:border-b-0' +
        (item.invalidReason ? ' opacity-50' : '')
      }
    >
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2">
          {collapsible ? (
            <button type="button" data-kind="memory-expand" onClick={() => setOpen((value) => !value)} className="shrink-0 text-ink-3 hover:text-ink-2" aria-label="展开">
              <ChevronRight className={'size-3.5 transition-transform' + (open ? ' rotate-90' : '')} />
            </button>
          ) : null}
          <span className="truncate text-3 text-ink">{item.title || '（无标题）'}</span>
          <span className="shrink-0 rounded-btn bg-hover px-1.5 text-2 text-ink-3">
            {item.scope === 'personal'
              ? '个人'
              : item.scope === 'project'
                ? '项目 · ' + projectName
                : '角色'}
          </span>
          {item.status === 'pinned' ? (
            <span className="shrink-0 text-2 text-ink-3">已定下来</span>
          ) : null}
          {item.binding === 'binding' && item.status !== 'pinned' ? (
            <span className="shrink-0 text-2 text-ink-3">你定的</span>
          ) : null}
          {item.invalidReason ? (
            <span className="shrink-0 text-2 text-ink-3" data-kind="memory-invalid">
              {item.invalidReason === 'replaced'
                ? '已失效 · 被替换'
                : item.invalidReason === 'deleted'
                  ? '已失效 · 已删除'
                  : '已失效 · 到期限'}
            </span>
          ) : null}
        </div>
        <p className={'mt-0.5 text-2 leading-5 text-ink-2 ' + (open ? 'whitespace-pre-wrap' : 'line-clamp-1')}>
          {item.body || item.summary || '（空）'}
        </p>
        {open ? (
          <p className="mt-1 text-1 text-ink-3">
            {memorySourceLabel(item.sourceKind, item.sourceRef)} · 第 {item.revision} 版 · {clock(item.updatedAt)}
          </p>
        ) : null}
      </div>
      <div className="flex shrink-0 flex-col items-end gap-1">
        {onEdit ? (
          <button type="button" data-action="memory-correct" onClick={onEdit} className={actionClass}>
            改
          </button>
        ) : null}
        {onPin ? (
          <button type="button" data-action="memory-pin" onClick={onPin} className={primaryActionClass} style={{ color: 'var(--content)' }}>
            定下来
          </button>
        ) : null}
        {onRestore ? (
          <button type="button" data-action="memory-restore" onClick={onRestore} className={primaryActionClass} style={{ color: 'var(--content)' }}>
            恢复
          </button>
        ) : null}
        {onDelete ? (
          <button type="button" data-action="memory-delete" onClick={onDelete} className={actionClass}>
            删
          </button>
        ) : null}
      </div>
    </div>
  );
}

function Editor({
  item,
  revisions,
  onCancel,
  onSave,
}: {
  item: MemoryItemView;
  revisions: MemoryRevisionView[];
  onCancel: () => void;
  onSave: (next: { title: string; summary: string; body: string }) => void;
}) {
  const [title, setTitle] = useState(item.title);
  const [summary, setSummary] = useState(item.summary);
  const [body, setBody] = useState(item.body);
  return (
    <div data-kind="memory-editor" className="mt-2 rounded-btn border border-line-2 p-3">
      <input
        data-kind="memory-editor-title"
        value={title}
        onChange={(event) => setTitle(event.target.value)}
        className="mb-2 w-full rounded-btn border border-line-2 bg-content px-2 py-1 text-3 text-ink"
      />
      <textarea
        data-kind="memory-editor-summary"
        value={summary}
        onChange={(event) => setSummary(event.target.value)}
        placeholder="摘要"
        className="mb-2 w-full rounded-btn border border-line-2 bg-content px-2 py-1 text-2 text-ink"
      />
      <textarea
        data-kind="memory-editor-body"
        value={body}
        onChange={(event) => setBody(event.target.value)}
        rows={4}
        className="mb-2 w-full rounded-btn border border-line-2 bg-content px-2 py-1 text-2 text-ink"
      />
      <div className="flex items-center gap-3">
        <button
          type="button"
          data-action="memory-save"
          onClick={() => onSave({ title, summary, body })}
          className={primaryActionClass}
          style={{ color: 'var(--content)' }}
        >
          保存（出新一版）
        </button>
        <button type="button" data-action="memory-cancel" onClick={onCancel} className={actionClass}>
          取消
        </button>
      </div>
      {revisions.length > 0 ? (
        <div data-kind="memory-revisions" className="mt-3">
          <p className="mb-1 text-2 text-ink-3">历次版本</p>
          {revisions.map((revision) => (
            <p key={revision.revision} className="text-1 text-ink-3">
              第 {revision.revision} 版 · {actorLabel(revision.actor)} · {revision.reason} ·{' '}
              {clock(revision.createdAt)} · {revision.title || '（无标题）'}
            </p>
          ))}
        </div>
      ) : null}
    </div>
  );
}

function DreamRun({ run, onUndoAll, onUndoOne }: {
  run: MemoryDreamRunView;
  onUndoAll: () => void;
  onUndoOne: (memoryId: string) => void;
}) {
  return (
    <div data-kind="dream-run" data-run-id={run.id} className="border-t border-line-2 py-2">
      <div className="flex flex-wrap items-center gap-2 text-2 text-ink-3">
        <span>{clock(run.startedAt)}</span>
        <span>· {run.outcome === 'done' ? '整理完了' : run.outcome === 'failed' ? '没跑成' : '在跑'}</span>
        <span>· {run.changes.length} 处</span>
        <span data-kind="dream-run-model">· {run.model}{run.effort ? ' · ' + run.effort : ''}</span>
        <span data-kind="dream-run-cost">
          · 本次花费 {run.costUsd == null ? (run.unpriced ? '未知' : '没采到') : formatCost(run.costUsd, run.unpriced)}
        </span>
        {run.outcome === 'done' && run.changes.some((change) => change.reversible) ? (
          <button type="button" data-action="dream-undo" onClick={onUndoAll} className={actionClass}>
            全部撤销
          </button>
        ) : null}
      </div>
      {run.error ? <p className="mt-1 text-2 text-fail" data-kind="dream-run-error">{run.error}</p> : null}
      {run.changes.map((change) => (
        <div
          key={change.memoryId}
          data-kind="dream-change"
          data-memory-id={change.memoryId}
          className="mt-1 flex items-start gap-2 text-2 text-ink-2"
        >
          <span className="shrink-0 text-ink-3">
            {change.action === 'new_note'
              ? '新记'
              : change.action === 'merge'
                ? '合并'
                : change.action === 'retire'
                  ? '作废'
                  : '改正'}
          </span>
          <span className="min-w-0 flex-1 whitespace-pre-wrap">
            {change.title || change.reason}
            {change.reason ? <span className="text-ink-3">（{change.reason}）</span> : null}
          </span>
          {change.undone ? (
            <span className="shrink-0 text-1 text-ink-3" data-kind="dream-change-undone">
              已撤销
            </span>
          ) : change.reversible ? (
            <button
              type="button"
              data-action="dream-undo-change"
              onClick={() => onUndoOne(change.memoryId)}
              className={actionClass}
            >
              撤销
            </button>
          ) : (
            <span className="shrink-0 text-1 text-ink-3">你后来改过，跳过</span>
          )}
        </div>
      ))}
    </div>
  );
}

export function MemoryScene() {
  const { data, loading, error, query, setQuery, load, run } = useMemoryState();
  const [editing, setEditing] = useState<{ item: MemoryItemView; revisions: MemoryRevisionView[] } | null>(
    null,
  );
  const [intervalHours, setIntervalHours] = useState<number>(24);
  const [highlightId, setHighlightId] = useState<string | null>(null);
  const [highlightRun, setHighlightRun] = useState<string | null>(null);

  const route = useRouteStore((state) => state.route);
  const scope = route.query.get('scope');
  useEffect(() => {
    // 路由里的 scope 变了（项目页跳入、手动改地址）就切到那个范围。
    if (scope) setScopeKey(scope);
  }, [scope]);
  useEffect(() => mountMemoryLive(), []);
  useEffect(() => {
    void load();
    // scope 变了要重读；load 自己从路由取 scope。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scope]);

  useEffect(() => {
    if (!highlightRun) return;
    const row = document.querySelector<HTMLElement>(
      '[data-kind="dream-run"][data-run-id="' + highlightRun + '"]',
    );
    if (!row) return;
    row.dataset.highlight = 'true';
    row.classList.add('rounded-btn', 'ring-1', 'ring-brand', 'bg-hover');
    row.scrollIntoView({ block: 'center' });
    return () => {
      delete row.dataset.highlight;
      row.classList.remove('rounded-btn', 'ring-1', 'ring-brand', 'bg-hover');
    };
  }, [highlightRun, data]);

  // 从 Kind 的做梦完成小卡「看看」过来：定位并高亮那一次 run 的明细。
  useEffect(() => {
    const pending = sessionStorage.getItem('aios:memory-run');
    if (!pending) return;
    sessionStorage.removeItem('aios:memory-run');
    setHighlightRun(pending);
  }, []);

  /** 记忆命中：滚到那一条并高亮一下；行用 DOM 标记，不改列表本身的渲染数据。 */
  const highlightItem = (id: string) => {
    setHighlightId(id);
  };

  useEffect(() => {
    if (!highlightId) return;
    const row = document.querySelector<HTMLElement>(
      '[data-kind="memory-item"][data-id="' + highlightId + '"]',
    );
    if (!row) return;
    row.dataset.highlight = 'true';
    row.classList.add('rounded-btn', 'ring-1', 'ring-brand');
    row.scrollIntoView({ block: 'center' });
    return () => {
      delete row.dataset.highlight;
      row.classList.remove('rounded-btn', 'ring-1', 'ring-brand');
    };
  }, [highlightId, data]);

  // 从 Kind 小卡「看出处」过来：落到指定条目并高亮。
  useEffect(() => {
    const pending = sessionStorage.getItem('aios:memory-highlight');
    if (!pending) return;
    sessionStorage.removeItem('aios:memory-highlight');
    highlightItem(pending);
  }, []);

  const openHit = (hit: MemoryHitView) => {
    if (hit.kind === 'conversation') {
      sessionStorage.setItem(
        'aios:memory-jump',
        JSON.stringify({ turn: hit.turn ?? 0, seq: hit.seq ?? 0 }),
      );
      go('kind');
      return;
    }
    highlightItem(hit.id);
  };

  useEffect(() => {
    if (data) setIntervalHours(data.dream.intervalHours);
  }, [data?.dream.intervalHours]);

  const startEdit = async (item: MemoryItemView) => {
    setEditing({ item, revisions: [] });
    try {
      const detail = await memoryRead({ itemId: item.id });
      setEditing((current) =>
        current && current.item.id === item.id
          ? { item: current.item, revisions: detail.itemRevisions }
          : current,
      );
    } catch {
      // 历史读不出来不影响改。
    }
  };

  const act = (action: MemoryActionKind) => {
    void run(action);
  };

  const notes = data?.notes ?? [];
  const runs = data?.dream.runs ?? [];
  // 用 run 行的 outcome 判「正在整理」：服务端检查标志会有一瞬为真，别让按钮闪没。
  const dreaming = runs[0]?.outcome === 'running';

  // 从项目页跳进来带 scope=project:<id>：进来就落在那个项目的范围里，不是默认「个人」。
  const [scopeKey, setScopeKey] = useState<string>(() => {
    const initial = useRouteStore.getState().route.query.get('scope');
    return initial && initial !== '' ? initial : 'personal';
  });
  const projects = useProjectStore((state) => state.projects);
  const allEntries = useMemo(() => [...(data?.entries ?? []), ...notes], [data?.entries, notes]);
  const scopes = useMemo(() => {
    const countOf = (match: (entry: MemoryItemView) => boolean) => allEntries.filter(match).length;
    return [
      { group: '个人', items: [{ key: 'personal', label: '我', count: countOf((entry) => entry.scope === 'personal') }] },
      {
        group: '项目',
        items: (projects ?? []).map((project) => ({
          key: 'project:' + project.id,
          label: project.name,
          // 打了项目标签的个人笔记也算这个项目的（D189），不是只有 project 范围。
          count: countOf((entry) => entry.projectId === project.id),
        })),
      },
      {
        group: '角色',
        items: countOf((entry) => entry.scope === 'role') > 0
          ? [{ key: 'role', label: '角色（还没分到具体角色）', count: countOf((entry) => entry.scope === 'role') }]
          : [],
      },
    ];
  }, [allEntries, projects]);
  const inScope = (entry: MemoryItemView): boolean =>
    scopeKey === 'personal'
      ? entry.scope === 'personal'
      : scopeKey === 'role'
        ? entry.scope === 'role'
        : entry.projectId === scopeKey.slice('project:'.length);
  const scoped = allEntries.filter(inScope);
  const mine = scoped.filter((entry) => entry.binding === 'binding');
  const kinds = scoped.filter((entry) => entry.binding !== 'binding');
  const jumpTo = (id: string) => {
    document.getElementById('mem-' + id)?.scrollIntoView({ behavior: 'smooth', block: 'start' });
  };

  return (
    <div data-kind="memory-page" className="flex h-full min-h-0 flex-col">
      <header data-kind="memory-header" className="shrink-0 border-b border-line bg-content px-4 py-2.5">
        <div className="mx-auto max-w-3xl">
          <div className="flex items-center gap-2">
            <Bookmark className="size-4 shrink-0 text-brand" strokeWidth={1.8} />
            <h1 data-kind="memory-title" className="shrink-0 text-3 font-medium text-ink">记忆</h1>
            <form
              className="flex min-w-[180px] flex-1 items-center gap-2"
              onSubmit={(event) => {
                event.preventDefault();
                void load(query);
              }}
            >
              <div className="flex min-w-0 flex-1 items-center gap-2 rounded-btn border border-line-2 bg-pane px-2 py-1">
                <Search className="size-3.5 shrink-0 text-ink-3" strokeWidth={1.8} />
                <input
                  data-kind="memory-search-input"
                  value={query}
                  onChange={(event) => setQuery(event.target.value)}
                  placeholder="搜记忆、日记、Kind 对话"
                  className="min-w-0 flex-1 bg-transparent text-2 text-ink outline-none"
                />
              </div>
              <button type="submit" data-action="memory-search" className={btn}>搜</button>
            </form>
          </div>
          <nav data-kind="memory-sections" className="mt-2 flex items-center gap-0.5 overflow-x-auto">
            {SECTIONS.map((section) => (
              <button
                key={section.id}
                type="button"
                data-memory-tab={section.id}
                onClick={() => jumpTo(section.id)}
                className={btn}
              >
                {section.label}
              </button>
            ))}
            <span className="flex-1" />
            <button type="button" data-kind="memory-back-kind" onClick={() => go('kind')} className={btn}>
              回 Kind 对话
            </button>
          </nav>
        </div>
      </header>

      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4">
        <div className="mx-auto flex max-w-3xl flex-col gap-4">
          {loading && !data ? <p className="text-2 text-ink-3">正在读记忆…</p> : null}
          {error ? <p className="text-2 text-fail">{error}</p> : null}

          {(data?.search ?? []).length > 0 || query.trim() ? (
            <Section id="search" title="搜" hint="记忆、日记、Kind 对话，带出处">
              <div data-kind="memory-search-results">
                {(data?.search ?? []).map((hit, index) => (
                  <button
                    key={hit.kind + hit.id + String(index)}
                    type="button"
                    data-kind="memory-hit"
                    data-hit-kind={hit.kind}
                    data-hit-id={hit.id}
                    data-hit-turn={hit.turn ?? ''}
                    onClick={() => openHit(hit)}
                    className="block w-full border-b border-line-2 py-2 text-left text-2 last:border-b-0 hover:bg-hover"
                  >
                    <div className="flex items-center gap-2 text-ink">
                      <span className="shrink-0 text-ink-3">
                        {hit.kind === 'memory' ? '记忆' : hit.kind === 'diary' ? '日记' : 'Kind 对话'}
                      </span>
                      <span className="min-w-0 truncate">{hit.title}</span>
                      <span className="shrink-0 text-1 text-ink-3">
                        {hit.kind === 'conversation'
                          ? '出处 ' + (hit.conversationId ?? '') + ':' + String(hit.seq ?? '')
                          : '出处 ' + hit.id}
                      </span>
                    </div>
                    <p className="mt-0.5 line-clamp-2 text-ink-2">{hit.snippet}</p>
                  </button>
                ))}
                {query.trim() && (data?.search ?? []).length === 0 ? (
                  <p className="py-2 text-2 text-ink-3">没搜到。</p>
                ) : null}
              </div>
            </Section>
          ) : null}

          <Section
            id="about"
            title="关于你"
            hint="只有你能写 · 每次对话都带上"
            actions={
              <button
                type="button"
                data-kind="memory-add-about"
                onClick={() => {
                  setPendingDraft('记住：');
                  go('kind');
                }}
                className={btn}
              >
                加一条
              </button>
            }
          >
            <div data-kind="memory-about">
              {(data?.aboutYou ?? []).map((item) => (
                <div key={item.id}>
                  <ItemRow
                    item={item}
                    onEdit={item.invalidReason ? undefined : () => void startEdit(item)}
                    onRestore={item.invalidReason ? () => act({ kind: 'restore', id: item.id }) : undefined}
                    onDelete={() => act({ kind: 'delete', id: item.id })}
                  />
                  {editing?.item.id === item.id ? (
                    <Editor
                      item={editing.item}
                      revisions={editing.revisions}
                      onCancel={() => setEditing(null)}
                      onSave={(next) => {
                        act({ kind: 'correct', id: item.id, title: next.title, summary: next.summary, body: next.body, reason: 'user' });
                        setEditing(null);
                      }}
                    />
                  ) : null}
                </div>
              ))}
              {(data?.aboutYou ?? []).length === 0 ? (
                <p className="text-2 text-ink-3">还没有。你对 Kind 说「记住……」就会有一条。</p>
              ) : null}
            </div>
          </Section>

          <Section id="entries" title="记忆条目" hint="按范围分开存；Kind 只看得到当前范围里每条的一行">
            <div className="flex gap-4" data-kind="memory-entries">
              <nav data-kind="memory-scopes" className="w-[170px] shrink-0 space-y-2">
                {scopes.map((group) => (
                  <div key={group.group}>
                    <p className="px-1.5 pb-0.5 text-1 text-ink-3">{group.group}</p>
                    {group.items.map((item) => (
                      <button
                        key={item.key}
                        type="button"
                        data-scope={item.key}
                        onClick={() => setScopeKey(item.key)}
                        className={
                          'flex w-full items-center gap-1.5 rounded-btn px-1.5 py-1 text-left text-2 transition-colors hover:bg-hover ' +
                          (scopeKey === item.key ? 'bg-active text-ink' : 'text-ink-2')
                        }
                      >
                        <span className="min-w-0 flex-1 truncate">{item.label}</span>
                        <span className="brand-type shrink-0 text-1 text-ink-3">{item.count}</span>
                      </button>
                    ))}
                  </div>
                ))}
              </nav>
              <div className="min-w-0 flex-1 space-y-3">
                {scopeKey.startsWith('project:') ? (
                  <p className="text-1 text-ink-3" data-kind="memory-scope-filter">
                    只看项目：
                    {projects?.find((project) => 'project:' + project.id === scopeKey)?.name ??
                      scopeKey.slice('project:'.length)}
                  </p>
                ) : null}
                {mine.length === 0 && kinds.length === 0 ? (
                  <p className="rounded-info border border-dashed border-line-2 px-2.5 py-2 text-2 text-ink-3" data-kind="memory-empty-reason">
                    {scopeKey.startsWith('project:')
                      ? '这个项目还没有记忆。你对 Kind 说「记住……」并提到这个项目，就会有一条。'
                      : '这个范围还没有记忆条目。'}
                  </p>
                ) : null}
                <div data-kind="memory-group" data-group="binding" className="rounded-card border border-line p-2">
                  <p className="px-1 pb-1 text-1 text-ink-3">
                    你定的 <span className="brand-type">{mine.length}</span>
                    <span className="ml-2">有约束力，Kind 和这个范围里的任务都照做</span>
                  </p>
                  {mine.map((item) => (
                    <ItemRow
                      key={item.id}
                      item={item}
                      collapsible
                      onEdit={item.invalidReason ? undefined : () => void startEdit(item)}
                      onRestore={item.invalidReason ? () => act({ kind: 'restore', id: item.id }) : undefined}
                      onDelete={() => act({ kind: 'delete', id: item.id })}
                    />
                  ))}
                  {mine.length === 0 ? <p className="px-1 py-1 text-1 text-ink-3">还没有你定的。</p> : null}
                </div>
                <div data-kind="memory-group" data-group="note" className="rounded-card border border-dashed border-line-2 p-2">
                  <p className="px-1 pb-1 text-1 text-ink-3">
                    Kind 记的（可错） <span className="brand-type">{kinds.length}</span>
                    <span className="ml-2">可错的参考，用之前核对原始记录；觉得该当真就点「定下来」</span>
                  </p>
                  {kinds.map((item) => (
                    <ItemRow
                      key={item.id}
                      item={item}
                      collapsible
                      onEdit={item.layer === 'note' ? undefined : () => void startEdit(item)}
                      onPin={item.layer === 'note' ? () => act({ kind: 'pin', id: item.id }) : undefined}
                      onRestore={item.invalidReason ? () => act({ kind: 'restore', id: item.id }) : undefined}
                      onDelete={() => act({ kind: 'delete', id: item.id })}
                    />
                  ))}
                  {kinds.length === 0 ? <p className="px-1 py-1 text-1 text-ink-3">还没有；Kind 平时会自己记几笔。</p> : null}
                </div>
              </div>
            </div>
          </Section>

          <Section id="diary" title="Kind 的日记" hint="只读；压缩前会记一笔">
            <div data-kind="memory-diary">
              {(data?.diary ?? []).map((entry) => (
                <div key={entry.id} data-kind="memory-diary-item" className="border-b border-line-2 py-2 text-2 last:border-b-0">
                  <p className="text-1 text-ink-3">{entry.day || dayOf(entry.createdAt)} · {clock(entry.createdAt)}</p>
                  <p className="whitespace-pre-wrap text-ink-2">{entry.text}</p>
                </div>
              ))}
              {(data?.diary ?? []).length === 0 ? <p className="text-2 text-ink-3">还没有日记。</p> : null}
            </div>
          </Section>

          <Section id="dream" title="做梦" hint="空闲时整理 Kind 自己的笔记；可关、可随时叫">
            <div data-kind="memory-dream" className="flex flex-col gap-3">
              <div className="flex flex-wrap items-center gap-3 text-2 text-ink-2">
                <label className="flex items-center gap-1.5">
                  <input
                    type="checkbox"
                    data-kind="dream-enabled"
                    checked={data?.dream.enabled ?? false}
                    onChange={(event) => act({ kind: 'set-dream-enabled', enabled: event.target.checked })}
                  />
                  开着
                </label>
                <label className="flex items-center gap-1.5">
                  间隔
                  <input
                    type="number"
                    min={1}
                    data-kind="dream-interval"
                    value={intervalHours}
                    onChange={(event) => setIntervalHours(Number(event.target.value) || 1)}
                    className="w-14 rounded-btn border border-line-2 bg-content px-1.5 py-0.5 text-2 text-ink"
                  />
                  小时
                </label>
                <button type="button" data-action="dream-interval-save" onClick={() => act({ kind: 'set-dream-interval', hours: intervalHours })} className={btn}>
                  保存
                </button>
                {dreaming ? (
                  <span className="text-ink-3" data-kind="dream-running">正在整理</span>
                ) : (
                  <button type="button" data-action="dream-now" onClick={() => act({ kind: 'dream-now' })} className={btnSolid} style={{ color: 'var(--content)' }}>
                    马上整理一次
                  </button>
                )}
                {data && !data.dream.permit ? (
                  <button type="button" data-action="dream-permit" onClick={() => act({ kind: 'set-permit', allow: true })} className={btnSolid} style={{ color: 'var(--content)' }}>
                    允许观察（读对话和任务报回）
                  </button>
                ) : null}
              </div>
              <p className="text-2 text-ink-3">上次成功 {clock(data?.dream.lastSuccessAt)} · 下次 {clock(data?.dream.nextAt)}</p>
              <div data-kind="dream-runs">
                {runs.map((run) => (
                  <DreamRun key={run.id} run={run} onUndoAll={() => act({ kind: 'undo-dream', runId: run.id })} onUndoOne={(memoryId) => act({ kind: 'undo-dream', runId: run.id, memoryId })} />
                ))}
                {runs.length === 0 ? <p className="text-2 text-ink-3">还没整理过。</p> : null}
              </div>
            </div>
          </Section>

          <Section id="quarantine" title="隔离区" hint="删掉的 7 天内能恢复；彻底删就搜不到了">
            <div data-kind="memory-quarantine">
              {(data?.quarantine ?? []).map((item) => (
                <div key={item.id} data-kind="memory-quarantine-item" data-id={item.id} className="flex items-center gap-2 border-b border-line-2 py-2 last:border-b-0">
                  <Bookmark className="size-3 shrink-0 text-wait" strokeWidth={1.7} />
                  <span className="min-w-0 flex-1 truncate text-2 text-ink">{item.title}</span>
                  <button type="button" data-action="memory-restore" onClick={() => act({ kind: 'restore', id: item.id })} className={btn}>
                    <RotateCcw className="mr-1 inline size-3" strokeWidth={1.8} />
                    恢复
                  </button>
                  <button type="button" data-action="memory-forget" onClick={() => act({ kind: 'forget', id: item.id })} className={btn}>
                    <Trash2 className="mr-1 inline size-3" strokeWidth={1.8} />
                    马上彻底删
                  </button>
                </div>
              ))}
              {(data?.quarantine ?? []).length === 0 ? <p className="text-2 text-ink-3">空。</p> : null}
            </div>
          </Section>

          <p data-kind="memory-footer" className="py-2 text-center text-1 text-ink-3">
            记忆都存在这台机器上。
          </p>
        </div>
      </div>
    </div>
  );
}

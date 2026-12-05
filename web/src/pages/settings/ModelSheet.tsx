/**
 * 模型设置单：连接卡里的每一行从这里打开，一次展开一个模型。
 *
 * 读的是服务给的同一份取值（值、来源、改过几档、每项恢复后的值），
 * 改的是连接卡上的草稿；「完成」只关单，连接卡的「保存」才写。
 * 测试按当前草稿发一次内置小题，不要求先保存。
 */

import { useMemo, useState } from 'react';
import { ChevronDown, ChevronRight, Pencil, Plus, Search, Trash2 } from 'lucide-react';
import {
  Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle,
} from '@/components/ui/dialog';
import { actionAct } from '@/data/service';
import { cn } from '@/lib/utils';
import type { By } from '@/data/generated/By';
import type { CacheInvalidationView } from '@/data/generated/CacheInvalidationView';
import type { EffortVariant } from '@/data/generated/EffortVariant';
import type { ModelResolution } from '@/data/generated/ModelResolution';
import type { ReasoningKind } from '@/data/generated/ReasoningKind';
import type { Source } from '@/data/generated/Source';
import type { ResolvedModelView } from '@/data/keyring';
import {
  buildUpdate,
  sameValue,
  snapshotOf,
  type DraftField,
  type DraftValues,
  type Snapshot,
} from './modelSettingsDraft';

const inputClass =
  'w-full rounded-btn border border-line-2 bg-content px-2.5 py-1.5 text-3 text-ink outline-none placeholder:text-ink-3 focus:border-ink-3 aria-invalid:border-[var(--fail)]';

const MAX_OUTPUT_LIMIT = 256_000;

export const THINK_LABEL: Record<ReasoningKind, string> = {
  effort: '按档',
  budget_tokens: '按预算',
  toggle: '只开关',
  none: '不思考',
};

const SOURCE_LABEL: Record<Source, string> = {
  user: '你改的',
  catalog: '目录',
  borrowed: '借别家同名',
  default: '缺省',
};

/** 窗口/输出/已用：按 1k 取整，和原型那一行一致。 */
export function tokensText(value: number): string {
  if (value < 1_000) return String(value);
  return Math.round(value / 1_000) + 'k';
}

/** 设置单收起一行的摘要；连接卡在这句后面再补价格和看图。 */
export function modelSummary(resolution: ModelResolution): string {
  const think =
    resolution.reasoning.kind === 'effort'
      ? (resolution.effortTable.variants.length || resolution.reasoning.efforts.length) + ' 档'
      : THINK_LABEL[resolution.reasoning.kind];
  return tokensText(resolution.contextWindow.value) + ' 窗口 · ' +
    tokensText(resolution.maxTokens.value) + ' 输出 · ' + think;
}

/**
 * 连接卡一行的末段：价格和看图，都读同一份读面。
 * 没有价格就照读面写「没有价格」，不补 $0，也不借别家。
 * 单独一段、不参与前面的截断，窄卡片上也看得见。
 */
export function connectionCostSummary(resolution: ModelResolution): string {
  const input = resolution.price.input.value;
  const output = resolution.price.output.value;
  const price =
    input == null && output == null
      ? ' · 没有价格'
      : ' · ' + (input == null ? '没有价格' : '$' + input) +
        ' / ' + (output == null ? '没有价格' : '$' + output);
  return price + (resolution.images.value ? ' · 看图' : '');
}

function sourceTag(source: Source | null | undefined, by?: By): { label: string; title?: string } {
  if (!source) return { label: '没有价格' };
  if (source === 'user') return { label: by === 'kind' ? 'Kind 改的' : '你改的' };
  if (source === 'borrowed') {
    return {
      label: SOURCE_LABEL.borrowed,
      title: '目录里这家没有这个模型，去掉厂商前缀后按同名模型取多数',
    };
  }
  return { label: SOURCE_LABEL[source] };
}

function restoreLabel(source: Source | null | undefined, value: string): string {
  const from =
    source === 'catalog' ? '目录的' : source === 'borrowed' ? '借来的' : source === 'default' ? '缺省的' : '';
  return '恢复成' + from + (value ? ' ' + value : '');
}

function sourceOf(resolution: ModelResolution, field: DraftField): Source | null {
  switch (field) {
    case 'name':
      return resolution.name.source;
    case 'contextWindow':
      return resolution.contextWindow.source;
    case 'maxTokens':
      return resolution.maxTokens.source;
    case 'priceInput':
      return resolution.price.input.source ?? null;
    case 'priceOutput':
      return resolution.price.output.source ?? null;
    case 'priceCacheRead':
      return resolution.price.cacheRead.source ?? null;
    case 'priceCacheWrite':
      return resolution.price.cacheWrite.source ?? null;
    case 'images':
      return resolution.images.source;
    case 'reasoningKind':
      return resolution.reasoning.source;
    case 'efforts':
      return resolution.reasoning.source;
    case 'effortTable':
      return resolution.effortTable.source;
  }
}

/** 读面标的「这一项有覆盖」；旧数据没有作者时按 source 推。 */
export function overriddenFields(resolution: ModelResolution): Set<DraftField> {
  const by = resolution.by ?? {};
  const hasAuthors = Object.keys(by).length > 0;
  const set = new Set<DraftField>();
  for (const field of [
    'name',
    'contextWindow',
    'maxTokens',
    'priceInput',
    'priceOutput',
    'priceCacheRead',
    'priceCacheWrite',
    'images',
  ] as DraftField[]) {
    if (sourceOf(resolution, field) === 'user') set.add(field);
  }
  // 思考类型和档位共用 reasoning.source；旧数据只能整组算有覆盖。
  if (by.reasoningKind || (!hasAuthors && resolution.reasoning.source === 'user')) {
    set.add('reasoningKind');
  }
  if (by.efforts || (!hasAuthors && resolution.reasoning.source === 'user')) {
    set.add('efforts');
  }
  if (
    by.effortTable ||
    resolution.effortTable.source === 'user' ||
    by.efforts ||
    (!hasAuthors && resolution.reasoning.source === 'user')
  ) {
    set.add('effortTable');
  }
  return set;
}

function authorOf(resolution: ModelResolution, field: DraftField): By | undefined {
  const by = resolution.by ?? {};
  if (field === 'reasoningKind') return by.reasoningKind;
  if (field === 'efforts') return by.efforts;
  if (field === 'effortTable') return by.effortTable ?? by.efforts;
  return by[field];
}

function parseTokens(text: string): number | undefined {
  const clean = text.trim().toUpperCase().replace(/[,\s]/g, '');
  if (!clean) return undefined;
  const match = /^(\d+)([KM]?)$/.exec(clean);
  if (!match) return undefined;
  const base = Number(match[1]);
  return match[2] === 'M' ? base * 1_048_576 : match[2] === 'K' ? base * 1_024 : base;
}

function priceText(value: number | null | undefined): string {
  return value === null || value === undefined ? '' : String(value);
}

function parseHeaders(text: string): Record<string, string> | string {
  const out: Record<string, string> = {};
  for (const line of text.split('\n')) {
    if (!line.trim()) continue;
    const at = line.indexOf(':');
    if (at <= 0) return '请求头一行一个，写成「名字: 值」';
    out[line.slice(0, at).trim()] = line.slice(at + 1).trim();
  }
  return out;
}

function headersText(headers: Record<string, string>): string {
  return Object.entries(headers).map(([name, value]) => name + ': ' + value).join('\n');
}

function SourceTag({ source, by }: { source: Source | null | undefined; by?: By }) {
  const tag = sourceTag(source, by);
  return (
    <span
      className={cn(
        'shrink-0 rounded-btn px-1.5 py-px text-1',
        tag.label === '你改的' || tag.label === 'Kind 改的'
          ? tag.label === 'Kind 改的'
            ? 'text-[var(--wait)]'
            : 'bg-hover text-ink'
          : 'text-ink-3',
      )}
      title={tag.title}
      data-settings="source"
    >
      {tag.label}
    </span>
  );
}

function RestoreButton({ text, onClick }: { text: string; onClick: () => void }) {
  return (
    <button
      type="button"
      className="mt-1 block text-left text-1 text-ink-2 hover:text-ink"
      onClick={onClick}
      data-settings="restore"
    >
      {text}
    </button>
  );
}

function FieldRow({
  label,
  field,
  source,
  by,
  restore,
  note,
  children,
}: {
  label: string;
  field: string;
  source?: Source | null;
  by?: By;
  restore?: { text: string; onClick: () => void };
  note?: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <div className="grid grid-cols-[88px_1fr] gap-3 border-b border-line py-2.5 last:border-b-0" data-settings="sheet-field" data-field={field}>
      <div className="pt-1.5 text-2 text-ink-2">{label}</div>
      <div className="min-w-0">
        <div className="flex items-center gap-2">
          <div className="min-w-0 flex-1">{children}</div>
          {source !== undefined ? <SourceTag source={source} by={by} /> : null}
        </div>
        {restore ? <RestoreButton text={restore.text} onClick={restore.onClick} /> : null}
        {note ? <div className="mt-1 text-1 leading-5 text-ink-3">{note}</div> : null}
      </div>
    </div>
  );
}

/* ───────── 档位表 ───────── */

function VariantEditor({
  initial,
  taken,
  onSave,
  onCancel,
}: {
  initial: EffortVariant;
  taken: string[];
  onSave: (variant: EffortVariant) => void;
  onCancel: () => void;
}) {
  const [name, setName] = useState(initial.name);
  const [body, setBody] = useState(JSON.stringify(initial.body, null, 2));
  const [headers, setHeaders] = useState(headersText(initial.headers));
  const [error, setError] = useState('');
  const save = () => {
    const nextName = name.trim();
    if (!nextName) return setError('档要有个名字');
    if (taken.includes(nextName)) return setError('已经有一档叫 ' + nextName);
    let parsed: unknown;
    try {
      parsed = JSON.parse(body);
    } catch (cause) {
      return setError('请求体读不出来：' + (cause as Error).message);
    }
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
      return setError('请求体要是一个 JSON 对象');
    }
    const parsedHeaders = parseHeaders(headers);
    if (typeof parsedHeaders === 'string') return setError(parsedHeaders);
    onSave({
      name: nextName,
      body: parsed as Record<string, unknown>,
      headers: parsedHeaders,
    });
  };
  return (
    <div className="rounded-btn border border-line-2 bg-content p-2" data-settings="variant-edit">
      <div className="grid grid-cols-[120px_1fr_1fr] gap-1.5">
        <input
          className={cn(inputClass, 'brand-type')}
          value={name}
          placeholder="名字"
          onChange={(event) => setName(event.target.value)}
        />
        <textarea
          className={cn(inputClass, 'brand-type h-24 resize-none text-1')}
          value={body}
          onChange={(event) => setBody(event.target.value)}
          aria-invalid={error.startsWith('请求体') || undefined}
        />
        <textarea
          className={cn(inputClass, 'brand-type h-24 resize-none text-1')}
          value={headers}
          placeholder={'没有就空着\nanthropic-beta: …'}
          onChange={(event) => setHeaders(event.target.value)}
        />
      </div>
      <div className="mt-1.5 flex items-center gap-2">
        <span className={cn('text-1', error ? 'text-[var(--fail)]' : 'text-ink-3')}>
          {error || '请求体整段合进发出去的请求；同名的字段以这里为准。'}
        </span>
        <button type="button" className="ml-auto text-2 text-ink-2 hover:text-ink" onClick={onCancel}>
          取消
        </button>
        <button type="button" className="rounded-btn border border-line-2 px-2.5 py-1 text-2 text-ink-2 hover:bg-hover hover:text-ink" onClick={save}>
          好
        </button>
      </div>
    </div>
  );
}

/* ───────── 一个模型展开后的全部设置 ───────── */

function ModelFields({
  model,
  connectionId,
  hasKey,
  conversation,
  cacheInvalidation,
  draft,
  onDraft,
  tests,
  onTest,
}: {
  model: ResolvedModelView;
  connectionId: string;
  hasKey: boolean;
  conversation: { connection: string; model: string; used: number } | null;
  cacheInvalidation?: CacheInvalidationView | null;
  draft: DraftValues;
  onDraft: (next: DraftValues) => void;
  tests: Record<string, TestState>;
  onTest: (
    model: ResolvedModelView,
    snapshot: Snapshot,
    overridden: Set<DraftField>,
    draft: DraftValues,
    effort: string | undefined,
  ) => void;
}) {
  const resolution = model.resolution;
  const restore = model.restore ?? null;
  const snapshot = useMemo(() => modelSnapshot(model), [model]);
  const overridden = useMemo(() => overriddenFields(resolution), [resolution]);
  const [pendingKind, setPendingKind] = useState<ReasoningKind | null>(null);
  const [editing, setEditing] = useState<number | null>(null);
  const [testEffort, setTestEffort] = useState('');

  const patch = (field: DraftField, value: DraftValues[DraftField]) => {
    const next = { ...draft };
    if (value === undefined) delete next[field];
    else next[field] = value;
    onDraft(next);
  };

  const restoreFor = (
    field: DraftField,
    restoreText: string,
    baselineText: string,
  ): { text: string; onClick: () => void } | undefined => {
    if (overridden.has(field)) {
      return {
        text: restoreText,
        onClick: () => {
          const next = { ...draft };
          next[field] = null;
          onDraft(next);
        },
      };
    }
    if (draft[field] !== undefined) {
      return {
        text: '改回现在存着的 ' + baselineText,
        onClick: () => patch(field, undefined),
      };
    }
    return undefined;
  };

  const windowValue = (draft.contextWindow as number | undefined) ?? resolution.contextWindow.value;
  const inConversation =
    conversation !== null &&
    conversation.connection === connectionId &&
    conversation.model === model.model;
  const windowWarn =
    inConversation && conversation.used > 0 && windowValue < conversation.used ? (
      <span style={{ color: 'var(--wait)' }} data-settings="window-warn">
        比这段对话已用的 {tokensText(conversation.used)} 小，下一轮发之前先压缩
      </span>
    ) : null;

  const baseVariants = resolution.effortTable.variants;
  const restoreVariants = restore?.effortTable.variants ?? [];
  const kindChanged =
    draft.reasoningKind !== undefined &&
    draft.reasoningKind !== resolution.reasoning.kind;
  const bothRestored = draft.efforts === null && draft.effortTable === null;
  const names: string[] = kindChanged || bothRestored
    ? draft.efforts !== undefined && draft.efforts !== null
      ? (draft.efforts as string[])
      : []
    : draft.efforts !== undefined
      ? (draft.efforts as string[] | null) ??
        (restore?.efforts.efforts ?? restoreVariants.map((variant) => variant.name))
      : baseVariants.map((variant) => variant.name);
  const patches: EffortVariant[] =
    draft.effortTable === null
      ? []
      : ((draft.effortTable as EffortVariant[] | undefined) ?? []);
  const shownVariants: EffortVariant[] = names.map((name) => {
    const patch = patches.find((variant) => variant.name === name);
    if (patch) return patch;
    const base = baseVariants.find((variant) => variant.name === name);
    if (base) return base;
    const restored = restoreVariants.find((variant) => variant.name === name);
    return restored ?? { name, body: {}, headers: {} };
  });

  const writeVariants = (nextNames: string[], nextPatches: EffortVariant[]) => {
    const next = { ...draft };
    if (nextNames.length === baseVariants.length && nextNames.every((name, index) => name === baseVariants[index]?.name)) {
      delete next.efforts;
    } else {
      next.efforts = nextNames;
    }
    if (nextPatches.length) next.effortTable = nextPatches;
    else delete next.effortTable;
    onDraft(next);
  };

  const applyVariant = (index: number, next: EffortVariant) => {
    const oldName = shownVariants[index].name;
    const base = baseVariants.find((variant) => variant.name === oldName);
    const nextNames = names.map((name, at) => (at === index ? next.name : name));
    const nextPatches = patches.filter(
      (variant) => variant.name !== oldName && variant.name !== next.name,
    );
    const changed =
      next.name !== oldName ||
      (base ? !sameValue(next.body, base.body) || !sameValue(next.headers, base.headers) : false) ||
      Object.keys(next.body).length > 0 ||
      Object.keys(next.headers).length > 0;
    if (changed) nextPatches.push(next);
    writeVariants(nextNames, nextPatches);
    setEditing(null);
  };

  const askKind = (kind: ReasoningKind) => {
    if (kind === (draft.reasoningKind ?? resolution.reasoning.kind)) return;
    if (resolution.effortTable.edited > 0) {
      setPendingKind(kind);
      return;
    }
    applyKind(kind);
  };
  const applyKind = (kind: ReasoningKind) => {
    const next = { ...draft };
    next.reasoningKind = kind;
    // 换类型以后档表按新类型重新生成，不再沿用旧表或旧档位列表。
    if (overridden.has('efforts')) next.efforts = null;
    if (overridden.has('effortTable')) next.effortTable = null;
    if (!overridden.has('efforts')) delete next.efforts;
    if (!overridden.has('effortTable')) delete next.effortTable;
    onDraft(next);
    setPendingKind(null);
  };

  const kindValue = pendingKind ?? ((draft.reasoningKind as ReasoningKind | undefined) ?? resolution.reasoning.kind);
  const editedInDraft =
    draft.reasoningKind !== undefined || draft.efforts !== undefined || draft.effortTable !== undefined;
  const cacheNote =
    editedInDraft ||
    (cacheInvalidation?.models ?? []).some(
      (entry) => entry.connection === connectionId && entry.model === model.model,
    );

  const test = tests[modelKey(connectionId, model.model)];
  const testable = shownVariants.map((variant) => variant.name);
  const chosen =
    testable.find((name) => name === testEffort) ??
    testable.find((name) => name === 'medium') ??
    testable.find((name) => name === 'high') ??
    testable[0];
  const runTest = () => {
    if (!hasKey) return;
    onTest(model, snapshot, overridden, draft, chosen);
  };

  return (
    <div className="px-3 pb-2" data-settings="sheet-model">
      <FieldRow
        label="显示名称"
        field="name"
        source={resolution.name.source}
        by={authorOf(resolution, 'name')}
        restore={restoreFor(
          'name',
          restore ? restoreLabel(restore.name.source, restore.name.value) : '恢复成缺省的名字',
          resolution.name.value,
        )}
      >
        <input
          className={inputClass}
          value={(draft.name as string | undefined) ?? resolution.name.value}
          onChange={(event) =>
            patch('name', event.target.value || (overridden.has('name') ? null : undefined))
          }
        />
      </FieldRow>

      <FieldRow
        label="上下文窗口"
        field="contextWindow"
        source={resolution.contextWindow.source}
        by={authorOf(resolution, 'contextWindow')}
        restore={restoreFor(
          'contextWindow',
          restore
            ? restoreLabel(restore.contextWindow.source, tokensText(restore.contextWindow.value))
            : '恢复成缺省的窗口',
          tokensText(resolution.contextWindow.value),
        )}
        note={windowWarn}
      >
        <input
          key={'window:' + windowValue}
          className={cn(inputClass, 'brand-type')}
          defaultValue={String(windowValue)}
          placeholder="继承"
          inputMode="numeric"
          data-settings="window"
          onBlur={(event) => {
            const next = parseTokens(event.target.value);
            if (next === undefined) return;
            patch('contextWindow', next);
          }}
        />
      </FieldRow>

      <FieldRow
        label="输出上限"
        field="maxTokens"
        source={resolution.maxTokens.source}
        by={authorOf(resolution, 'maxTokens')}
        restore={restoreFor(
          'maxTokens',
          restore
            ? restoreLabel(restore.maxTokens.source, tokensText(restore.maxTokens.value))
            : '恢复成缺省的上限',
          tokensText(resolution.maxTokens.value),
        )}
        note={
          (draft.maxTokens as number | undefined) !== undefined &&
          ((draft.maxTokens as number) > MAX_OUTPUT_LIMIT) ? (
            <span data-settings="max-output-note">
              最多 {tokensText(MAX_OUTPUT_LIMIT)}；超过的由内核按上限发。
            </span>
          ) : null
        }
      >
        <input
          key={'max:' + ((draft.maxTokens as number | undefined) ?? resolution.maxTokens.value)}
          className={cn(inputClass, 'brand-type')}
          defaultValue={String((draft.maxTokens as number | undefined) ?? resolution.maxTokens.value)}
          placeholder="继承"
          inputMode="numeric"
          data-settings="max-tokens"
          onBlur={(event) => {
            const next = parseTokens(event.target.value);
            if (next === undefined) return;
            patch('maxTokens', next);
          }}
        />
      </FieldRow>

      <FieldRow
        label="价格"
        field="priceInput"
        restore={(() => {
          const cells: DraftField[] = ['priceInput', 'priceOutput', 'priceCacheRead', 'priceCacheWrite'];
          const anyOverridden = cells.some((field) => overridden.has(field));
          const anyDraft = cells.some((field) => draft[field] !== undefined);
          if (!anyOverridden && !anyDraft) return undefined;
          const restorable = restore
            ? [
                restore.priceInput.value,
                restore.priceOutput.value,
                restore.priceCacheRead.value,
                restore.priceCacheWrite.value,
              ].map((value) => (value === null || value === undefined ? '没有价格' : '$' + value)).join(' / ')
            : '';
          return {
            text: anyOverridden
              ? '恢复成目录的价格' + (restorable ? ' ' + restorable : '')
              : '改回现在存着的价格',
            onClick: () => {
              const next = { ...draft };
              for (const field of cells) {
                if (anyOverridden && overridden.has(field)) next[field] = null;
                else delete next[field];
              }
              onDraft(next);
            },
          };
        })()}
      >
        <div className="grid grid-cols-4 gap-1.5" data-settings="price">
          {[
            ['priceInput', '输入'],
            ['priceCacheRead', '缓存读'],
            ['priceCacheWrite', '缓存写'],
            ['priceOutput', '输出'],
          ].map(([field, label]) => {
            const key = field as DraftField;
            const value = (draft[key] as number | null | undefined) ?? (
              key === 'priceInput' ? resolution.price.input.value :
              key === 'priceOutput' ? resolution.price.output.value :
              key === 'priceCacheRead' ? resolution.price.cacheRead.value :
              resolution.price.cacheWrite.value
            );
            return (
              <label key={field} className="text-1 text-ink-3">
                <span className="flex items-center gap-1">
                  {label}
                  <SourceTag source={sourceOf(resolution, key)} by={authorOf(resolution, key)} />
                </span>
                <input
                  key={field + ':' + priceText(value)}
                  className={cn(inputClass, 'mt-0.5 brand-type')}
                  defaultValue={priceText(value)}
                  placeholder="没有价格"
                  inputMode="decimal"
                  data-settings={'price-' + field}
                  onBlur={(event) => {
                    const text = event.target.value.trim();
                    if (!text) {
                      patch(key, overridden.has(key) ? null : undefined);
                      return;
                    }
                    const next = Number(text);
                    if (Number.isFinite(next) && next >= 0) patch(key, next);
                  }}
                />
              </label>
            );
          })}
        </div>
        <div className="mt-1 text-1 leading-4 text-ink-3">
          美元 / 百万 token。没有价格的格空着；价格不借别家，也没有缺省。
        </div>
      </FieldRow>

      <FieldRow
        label="能看图"
        field="images"
        source={resolution.images.source}
        by={authorOf(resolution, 'images')}
        restore={restoreFor(
          'images',
          restore
            ? restoreLabel(restore.images.source, restore.images.value ? '能' : '不能')
            : '恢复成缺省的看图设置',
          resolution.images.value ? '能' : '不能',
        )}
      >
        <div className="inline-flex rounded-btn border border-line-2 p-0.5" role="radiogroup" aria-label="能看图">
          {[true, false].map((on) => {
            const value = (draft.images as boolean | undefined) ?? resolution.images.value;
            return (
              <button
                key={String(on)}
                type="button"
                role="radio"
                aria-checked={value === on}
                onClick={() => patch('images', on)}
                className={cn(
                  'rounded-[calc(var(--r-btn)-2px)] px-3 py-0.5 text-2',
                  value === on ? 'bg-ink text-content' : 'text-ink-2 hover:text-ink',
                )}
              >
                {on ? '能' : '不能'}
              </button>
            );
          })}
        </div>
      </FieldRow>

      <FieldRow
        label="思考类型"
        field="reasoningKind"
        source={resolution.reasoning.source}
        by={authorOf(resolution, 'reasoningKind')}
        restore={restoreFor(
          'reasoningKind',
          restore
            ? restoreLabel(restore.reasoningKind.source, THINK_LABEL[restore.reasoningKind.kind])
            : '恢复成缺省的思考类型',
          THINK_LABEL[resolution.reasoning.kind],
        )}
        note={
          pendingKind ? (
            <span className="flex flex-wrap items-center gap-2" style={{ color: 'var(--wait)' }} data-settings="kind-confirm">
              照新类型重新生成档位表，你改过的 {resolution.effortTable.edited} 档会被换掉。
              <button type="button" className="text-ink-2 hover:text-ink" onClick={() => setPendingKind(null)}>
                不换
              </button>
              <button type="button" className="font-medium text-ink hover:opacity-80" onClick={() => applyKind(pendingKind)}>
                换
              </button>
            </span>
          ) : null
        }
      >
        <select
          className={cn(inputClass, 'w-auto')}
          value={kindValue}
          onChange={(event) => askKind(event.target.value as ReasoningKind)}
          data-settings="think-kind"
        >
          {(Object.keys(THINK_LABEL) as ReasoningKind[]).map((kind) => (
            <option key={kind} value={kind}>
              {THINK_LABEL[kind]}
            </option>
          ))}
        </select>
      </FieldRow>

      <FieldRow
        label="档位表"
        field="effortTable"
        source={resolution.effortTable.source}
        by={authorOf(resolution, 'effortTable')}
        restore={(() => {
          const hasOverride = overridden.has('efforts') || overridden.has('effortTable');
          const hasDraft = draft.efforts !== undefined || draft.effortTable !== undefined;
          if (!hasOverride && !hasDraft) return undefined;
          return {
            text: hasOverride ? '恢复目录的档位表' : '改回现在存着的档位表',
            onClick: () => {
              const next = { ...draft };
              if (hasOverride) {
                if (overridden.has('efforts')) next.efforts = null;
                if (overridden.has('effortTable')) next.effortTable = null;
              } else {
                delete next.efforts;
                delete next.effortTable;
              }
              onDraft(next);
            },
          };
        })()}
        note={
          <>
            <span data-settings="effort-edited">和目录比改了 {resolution.effortTable.edited} 档。</span>
            {cacheNote ? (
              <span className="ml-2" data-settings="cache-note">
                下一轮消息缓存会失效
              </span>
            ) : null}
          </>
        }
      >
        <div data-settings="variants">
          {shownVariants.length ? (
            <div className="overflow-hidden rounded-btn border border-line">
              <div className="grid grid-cols-[96px_1fr_120px_56px] gap-2 bg-raised px-2 py-1 text-1 text-ink-3">
                <span>名字</span>
                <span>请求体 JSON</span>
                <span>请求头</span>
                <span />
              </div>
              {shownVariants.map((variant, index) =>
                editing === index ? (
                  <div key={variant.name + ':' + index} className="border-t border-line p-1.5">
                    <VariantEditor
                      initial={variant}
                      taken={names.filter((name) => name !== variant.name)}
                      onCancel={() => setEditing(null)}
                      onSave={(next) => applyVariant(index, next)}
                    />
                  </div>
                ) : (
                  <div
                    key={variant.name + ':' + index}
                    className="grid grid-cols-[96px_1fr_120px_56px] items-center gap-2 border-t border-line px-2 py-1"
                    data-settings="variant-row"
                    data-variant={variant.name}
                  >
                    <span className="brand-type truncate text-2 text-ink" title={variant.name}>
                      {variant.name}
                    </span>
                    <span className="brand-type truncate text-1 text-ink-2" title={JSON.stringify(variant.body, null, 2)}>
                      {Object.keys(variant.body).length ? JSON.stringify(variant.body) : '—'}
                    </span>
                    <span className="brand-type truncate text-1 text-ink-3" title={headersText(variant.headers) || undefined}>
                      {Object.keys(variant.headers).length ? headersText(variant.headers).replace(/\n/g, '；') : '—'}
                    </span>
                    <span className="flex items-center justify-end">
                      <button
                        type="button"
                        aria-label={'改 ' + variant.name}
                        className="grid size-6 place-items-center rounded-btn text-ink-3 hover:bg-hover hover:text-ink"
                        onClick={() => setEditing(index)}
                      >
                        <Pencil className="size-3.5" />
                      </button>
                      <button
                        type="button"
                        aria-label={'删 ' + variant.name}
                        className="grid size-6 place-items-center rounded-btn text-ink-3 hover:bg-[var(--fail-soft)] hover:text-[var(--fail)]"
                        onClick={() => {
                          const nextNames = names.filter((_, at) => at !== index);
                          const nextPatches = patches.filter((patch) => patch.name !== variant.name);
                          writeVariants(nextNames, nextPatches);
                        }}
                      >
                        <Trash2 className="size-3.5" />
                      </button>
                    </span>
                  </div>
                ),
              )}
            </div>
          ) : (
            <div className="rounded-btn border border-dashed border-line-2 px-3 py-2 text-1 text-ink-3">
              {kindChanged || bothRestored
                ? '保存后按目录/新类型重新生成档位表；要自己写就「加一档」。'
                : '这个类型没有档位表，发请求时不带思考参数。要档就「加一档」。'}
            </div>
          )}
          {editing === names.length ? (
            <div className="mt-1.5">
              <VariantEditor
                initial={{ name: '', body: {}, headers: {} }}
                taken={names}
                onCancel={() => setEditing(null)}
                onSave={(next) => {
                  const nextNames = names.concat(next.name);
                  const nextPatches = patches.filter((patch) => patch.name !== next.name);
                  if (Object.keys(next.body).length || Object.keys(next.headers).length) {
                    nextPatches.push(next);
                  }
                  writeVariants(nextNames, nextPatches);
                  setEditing(null);
                }}
              />
            </div>
          ) : (
            <button
              type="button"
              className="mt-1 inline-flex items-center gap-1 px-1.5 text-2 text-ink-3 hover:text-ink"
              onClick={() => setEditing(names.length)}
              data-settings="variant-add"
            >
              <Plus className="size-3.5" />
              加一档
            </button>
          )}
        </div>
      </FieldRow>

      <FieldRow label="测试" field="test" source={undefined} note={null}>
        <div className="flex flex-wrap items-center gap-2">
          <select
            className={cn(inputClass, 'w-auto')}
            value={chosen ?? ''}
            onChange={(event) => setTestEffort(event.target.value)}
            disabled={!testable.length}
            data-settings="test-effort"
          >
            {testable.length ? (
              testable.map((name) => (
                <option key={name} value={name}>
                  {name}
                </option>
              ))
            ) : (
              <option value="">不带档</option>
            )}
          </select>
          <button
            type="button"
            className="shrink-0 whitespace-nowrap rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink disabled:cursor-not-allowed disabled:opacity-45"
            disabled={!hasKey || test?.running === true}
            title={hasKey ? '发一个内置的小问题，用这里现在填的值' : undefined}
            onClick={runTest}
            data-settings="test"
          >
            {test?.running ? '正在测…' : '测试'}
          </button>
          <span className="min-w-0 text-1 leading-5" data-settings="test-result">
            {!hasKey ? (
              <span className="text-ink-3">先在上面存一把密钥才能测。</span>
            ) : !test ? (
              <span className="text-ink-3">测的是这里现在填的，没保存也照这个测。</span>
            ) : test.running ? (
              <span className="text-ink-3">正在发内置小题…</span>
            ) : test.error ? (
              <span className="brand-type text-[var(--fail)]">{test.error}</span>
            ) : (
              <span className="text-ink-2">
                {test.thinkingTokens === null || test.thinkingTokens === undefined
                  ? test.outputTokens === null || test.outputTokens === undefined
                    ? '请求成功'
                    : '输出 ' + test.outputTokens + ' token，厂商没单独给思考数'
                  : '思考 ' + test.thinkingTokens + ' token'}{' '}
                · {((test.elapsedMs ?? 0) / 1000).toFixed(1)} 秒
              </span>
            )}
          </span>
        </div>
      </FieldRow>
    </div>
  );
}

/* ───────── 单 ───────── */

type TestState =
  | {
      running: true;
      error?: undefined;
      thinkingTokens?: undefined;
      outputTokens?: undefined;
      elapsedMs?: undefined;
    }
  | {
      running: false;
      error?: undefined;
      thinkingTokens: number | null;
      outputTokens: number | null;
      elapsedMs: number;
    }
  | {
      running: false;
      error: string;
      thinkingTokens?: undefined;
      outputTokens?: undefined;
      elapsedMs?: undefined;
    };

export interface ModelSheetProps {
  open: boolean;
  connectionId: string;
  connectionName: string;
  hasKey: boolean;
  models: ResolvedModelView[];
  drafts: Record<string, DraftValues>;
  onDraft: (modelId: string, draft: DraftValues) => void;
  onClose: () => void;
  focus?: string | null;
  conversation?: { connection: string; model: string; used: number } | null;
  cacheInvalidation?: CacheInvalidationView | null;
}

function modelKey(connection: string, model: string): string {
  return connection + '/' + model;
}

function modelSnapshot(model: ResolvedModelView): Snapshot {
  // 和写命令的 expected 同一份：打开时的读面值。
  return snapshotOf(model.resolution);
}

export function ModelSheet({
  open,
  connectionId,
  connectionName,
  hasKey,
  models,
  drafts,
  onDraft,
  onClose,
  focus,
  conversation = null,
  cacheInvalidation = null,
}: ModelSheetProps) {
  const [query, setQuery] = useState('');
  const [expanded, setExpanded] = useState<string | null>(focus ?? null);
  const [tests, setTests] = useState<Record<string, TestState>>({});

  const list = useMemo(() => {
    if (focus) return models.filter((model) => model.model === focus);
    const needle = query.trim().toLowerCase();
    return models.filter(
      (model) =>
        !needle ||
        model.model.toLowerCase().includes(needle) ||
        model.resolution.name.value.toLowerCase().includes(needle),
    );
  }, [models, focus, query]);

  const runTest = (
    model: ResolvedModelView,
    snapshot: Snapshot,
    overridden: Set<DraftField>,
    draft: DraftValues,
    effort: string | undefined,
  ) => {
    const key = modelKey(connectionId, model.model);
    setTests((all) => ({ ...all, [key]: { running: true } }));
    const { changes } = buildUpdate(snapshot, draft, overridden);
    void actionAct('model_test', {
      connection: connectionId,
      model: model.model,
      effort,
      changes,
    })
      .then((response) => {
        const data = response.data as {
          thinkingTokens?: number | null;
          outputTokens?: number | null;
          elapsedMs?: number;
          error?: string | null;
        };
        if (data.error) {
          setTests((all) => ({ ...all, [key]: { running: false, error: data.error as string } }));
          return;
        }
        setTests((all) => ({
          ...all,
          [key]: {
            running: false,
            thinkingTokens: data.thinkingTokens ?? null,
            outputTokens: data.outputTokens ?? null,
            elapsedMs: data.elapsedMs ?? 0,
          },
        }));
      })
      .catch((cause: unknown) => {
        setTests((all) => ({
          ...all,
          [key]: { running: false, error: (cause as Error).message },
        }));
      });
  };

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent className="flex max-h-[86vh] flex-col gap-3 sm:max-w-[780px]" data-settings="model-sheet">
        <DialogHeader>
          <DialogTitle>{focus ? '模型设置 · ' + focus : '模型设置 · ' + connectionName}</DialogTitle>
          <DialogDescription>
            每一项后面写着它从哪来：你改的、Kind 改的、目录、借别家同名、缺省。改完点「完成」，再在连接卡片上点「保存」。
          </DialogDescription>
        </DialogHeader>
        {focus ? null : (
          <label className="relative block">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-ink-3" />
            <input
              className={cn(inputClass, 'pl-8')}
              value={query}
              placeholder="搜索模型"
              onChange={(event) => setQuery(event.target.value)}
              data-settings="sheet-search"
            />
          </label>
        )}
        <div className="-mx-1 min-h-0 flex-1 overflow-y-auto px-1">
          {list.length ? (
            list.map((model) => {
              const draft = drafts[model.model] ?? {};
              const isOpen = expanded === model.model;
              const overridden = overriddenFields(model.resolution);
              const changed = Object.keys(buildUpdate(modelSnapshot(model), draft, overridden).changes).length;
              return (
                <div
                  key={model.model}
                  className={cn(
                    'mb-1.5 rounded-card border',
                    isOpen ? 'border-line-2 bg-raised/50' : 'border-line',
                  )}
                  data-model={model.model}
                >
                  <button
                    type="button"
                    className="flex w-full items-center gap-2 px-3 py-2 text-left"
                    onClick={() => setExpanded(isOpen ? null : model.model)}
                    aria-expanded={isOpen}
                  >
                    {isOpen ? (
                      <ChevronDown className="size-3.5 shrink-0 text-ink-3" />
                    ) : (
                      <ChevronRight className="size-3.5 shrink-0 text-ink-3" />
                    )}
                    <span className="truncate text-3 text-ink">{model.resolution.name.value}</span>
                    {model.resolution.name.value !== model.model ? (
                      <span className="brand-type truncate text-1 text-ink-3">{model.model}</span>
                    ) : null}
                    {changed ? (
                      <span className="shrink-0 rounded-btn bg-hover px-1.5 text-1 text-ink-2">
                        改了 {changed} 项
                      </span>
                    ) : null}
                    <span className="ml-auto shrink-0 text-1 text-ink-3">
                      {modelSummary(model.resolution)}
                    </span>
                  </button>
                  {isOpen ? (
                    <ModelFields
                      model={model}
                      connectionId={connectionId}
                      hasKey={hasKey}
                      conversation={conversation}
                      cacheInvalidation={cacheInvalidation}
                      draft={draft}
                      onDraft={(next) => onDraft(model.model, next)}
                      tests={tests}
                      onTest={runTest}
                    />
                  ) : null}
                </div>
              );
            })
          ) : (
            <div className="py-6 text-center text-2 text-ink-3">
              {models.length ? '没有对得上的模型' : '这个连接还没有模型'}
            </div>
          )}
        </div>
        <div className="flex items-center gap-2 border-t border-line pt-3">
          <span className="text-1 text-ink-3">改完下一轮就用上，不用重启。</span>
          <button
            type="button"
            className="ml-auto rounded-btn bg-ink px-3 py-1.5 text-2 text-content transition-opacity hover:opacity-90"
            onClick={onClose}
            data-settings="sheet-done"
          >
            完成
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

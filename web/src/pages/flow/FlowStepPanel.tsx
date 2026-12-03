/**
 * 流程里一步的设置（D126）。
 *
 * 每个零件都按同一个顺序：做什么 → 输入 → 输出 → 结果分几种，另有一页「上次运行」（照 Dify 的「设置 / 上次运行」）。
 * 字段的内容只从四处来：引用上游某一步的输出、手写、从已有的角色或技能里选、起点的变量。
 * 这些都由 Kind 起草，标着「Kind 起草」；你只看对不对，不对就改。
 *
 * 结果分几种（照 Dify 问题分类器、Coze 意图识别）：每种结果是一条出去的线。做完后模型判一次走哪条，写下理由，
 * 只能在画了的线里选。没接线的结果 = 停下问你。凭证失效、额度用完、你叫停、程序门的退出码由程序判，不在这里。
 */

import { useState } from 'react';
import type { ReactNode } from 'react';
import { Plus, Sparkles, X } from 'lucide-react';
import type { Flow, FlowIn, FlowNode, FlowNodeKind, FlowOutcome, FlowRef, FlowSchedule, FlowVar } from './flowTypes';
import { NODE_KIND_LABEL } from './flowTypes';
import { go } from '@/app/navigate';
import { useWhoOptions } from '@/pages/team/teamStore';
import { useSkillOptions } from './skillOptions';
import { cn } from '@/lib/utils';
import { PARTS, nextRuns, scheduleText } from '@/pages/flow/parts';
import {
  isBackEdge,
  isShared,
  kindOutcomeSuggestions,
  mainTargets,
  nextId,
  outcomeTarget,
  outsOf,
  refExists,
  refText,
  removeOutcome,
  renameOut,
  setOutcomeTarget,
  TIMEOUT,
  upstreamOuts,
  usersOfOut,
} from './flowGraph';

/** 改这一步：fn 拿到的是副本，直接改。typing = 连续打字，合成一次撤销。 */
export type StepEdit = (fn: (flow: Flow, node: FlowNode) => void, typing?: boolean) => void;

export interface FlowStepPanelProps {
  flow: Flow;
  node: FlowNode;
  readOnly: boolean;
  archived: boolean;
  onPointToKind: () => void;
  onClose: () => void;
  onSetNodeKind: (id: string, kind: FlowNodeKind) => void;
  onDeleteNode: (id: string) => void;
  onEdit: StepEdit;
}

const field =
  'w-full rounded-btn border border-line-2 bg-raised px-2 text-2 text-ink outline-none transition-colors placeholder:text-ink-3 focus:border-run disabled:cursor-not-allowed disabled:opacity-60';
const select =
  'h-7 w-full rounded-btn border border-line-2 bg-raised px-1.5 text-2 text-ink outline-none focus:border-run disabled:cursor-not-allowed disabled:opacity-60';
const sub = 'mb-1 mt-2.5 block text-1 font-medium text-ink-3';

const KIND_SEGMENTS: { kind: FlowNodeKind; label: string }[] = [
  { kind: 'station', label: '站' },
  { kind: 'stack', label: '逐条展开' },
  { kind: 'gate', label: '门' },
  { kind: 'pool', label: '池' },
];

const WORKS: ReadonlySet<FlowNodeKind> = new Set(['station', 'stack', 'gate', 'ask']);

const TZ_OPTIONS = ['Asia/Shanghai', 'Asia/Tokyo', 'Europe/London', 'America/Los_Angeles', 'America/New_York', 'UTC'];
const WEEKDAYS = ['一', '二', '三', '四', '五', '六', '日'];
const WEEKDAY_NUM = [1, 2, 3, 4, 5, 6, 0];

/* ───────────────────────── 小件 ───────────────────────── */

function KindTag() {
  return (
    <span className="shrink-0 rounded-badge bg-run-soft px-1 text-[10px] leading-4 text-run" title="Kind 起草的，你看对不对">
      Kind 起草
    </span>
  );
}

function Section(props: {
  title: string;
  hint?: string;
  drafted?: number;
  readOnly?: boolean;
  onAllRight?: () => void;
  children: ReactNode;
}) {
  const { title, hint, drafted, readOnly, onAllRight, children } = props;
  return (
    <section className="mt-4 border-t border-line pt-3" data-step-section={title}>
      <div className="flex items-center gap-1.5">
        <h3 className="text-2 font-semibold text-ink">{title}</h3>
        {drafted ? (
          <span className="text-1 text-ink-3">
            · Kind 起草了 {drafted} 处
          </span>
        ) : null}
        {drafted && !readOnly && onAllRight ? (
          <button type="button" onClick={onAllRight} className="ml-auto h-5 rounded-btn px-1.5 text-1 text-run hover:bg-run/10">
            都对
          </button>
        ) : null}
      </div>
      {hint ? <p className="mt-0.5 text-1 leading-4 text-ink-3">{hint}</p> : null}
      {children}
    </section>
  );
}

function AddButton({ label, onClick, disabled }: { label: string; onClick: () => void; disabled?: boolean }) {
  if (disabled) return null;
  return (
    <button type="button" onClick={onClick} className="mt-1.5 inline-flex h-6 items-center gap-0.5 rounded-btn px-1 text-1 text-run hover:bg-run/10">
      <Plus className="size-3" />
      {label}
    </button>
  );
}

function DelButton({ label, onClick, disabled }: { label: string; onClick: () => void; disabled?: boolean }) {
  if (disabled) return null;
  return (
    <button
      type="button"
      onClick={onClick}
      aria-label={label}
      className="grid size-6 shrink-0 place-items-center rounded-btn text-ink-3 hover:bg-hover hover:text-ink"
    >
      <X className="size-3" />
    </button>
  );
}

type TagOption = { value: string; label: string };

/** 记的是 id，显示名字：options 里找不到的（已删的角色、技能）照 id 显示。 */
function Tags(props: { values: string[]; options: TagOption[]; addLabel: string; readOnly: boolean; onChange: (values: string[]) => void }) {
  const { values, options, addLabel, readOnly, onChange } = props;
  const labelOf = (value: string) => options.find((item) => item.value === value)?.label ?? value;
  return (
    <div className="flex flex-wrap items-center gap-1">
      {values.map((value, index) => (
        <span key={value + index} className="inline-flex h-6 items-center gap-0.5 rounded-btn bg-hover pl-2 pr-0.5 text-2 text-ink">
          {labelOf(value)}
          {!readOnly ? (
            <button
              type="button"
              onClick={() => onChange(values.filter((_, at) => at !== index))}
              className="grid size-4 place-items-center rounded-[3px] text-ink-3 hover:bg-line-2 hover:text-ink"
              aria-label={'去掉' + labelOf(value)}
            >
              <X className="size-2.5" />
            </button>
          ) : null}
        </span>
      ))}
      {!values.length && readOnly ? <span className="text-2 text-ink-3">（空）</span> : null}
      {!readOnly ? (
        <select
          className="h-6 rounded-btn border border-dashed border-line-2 bg-transparent px-1 text-1 text-ink-3 outline-none hover:text-ink focus:border-run"
          value=""
          aria-label={addLabel}
          onChange={(event) => {
            const value = event.target.value;
            event.currentTarget.value = '';
            if (value) onChange([...values, value]);
          }}
        >
          <option value="">＋ {addLabel}</option>
          {options
            .filter((item) => !values.includes(item.value))
            .map((item) => (
              <option key={item.value} value={item.value}>
                {item.label}
              </option>
            ))}
        </select>
      ) : null}
    </div>
  );
}

function LineBadge({ flow, lineId }: { flow: Flow; lineId: string }) {
  const line = flow.lines.find((item) => item.id === lineId);
  if (!line) return null;
  return (
    <span
      className="inline-grid size-[15px] shrink-0 place-items-center rounded-badge brand-type text-[9px] font-bold leading-none text-white"
      style={{ background: line.color }}
      title={line.name}
    >
      {line.index}
    </span>
  );
}

const refKey = (ref?: FlowRef): string => (ref ? ref.node + '::' + ref.out : '');

/** 引用选择器：只列上游的输出（照 Dify），按哪一步分组；listOnly 只列「一组」的。 */
function RefSelect(props: {
  flow: Flow;
  nodeId: string;
  value?: FlowRef;
  listOnly?: boolean;
  allowText?: boolean;
  disabled?: boolean;
  bad?: boolean;
  onChange: (ref: FlowRef | null) => void;
}) {
  const { flow, nodeId, value, listOnly, allowText, disabled, bad, onChange } = props;
  const ups = upstreamOuts(flow, nodeId).filter((item) => !listOnly || item.out.list);
  const groups = new Map<string, typeof ups>();
  for (const item of ups) groups.set(item.node.id, [...(groups.get(item.node.id) ?? []), item]);
  const broken = value && !refExists(flow, value);
  return (
    <select
      className={cn(select, (bad || broken) && 'border-fail')}
      value={refKey(value)}
      disabled={disabled}
      onChange={(event) => {
        const [node, out] = event.target.value.split('::');
        onChange(node && out ? { node, out } : null);
      }}
    >
      <option value="">{allowText ? '手写' : '选一个'}</option>
      {broken && value ? <option value={refKey(value)}>{refText(flow, value)}（不在了）</option> : null}
      {[...groups.entries()].map(([id, items]) => (
        <optgroup key={id} label={items[0].node.kind === 'start' ? items[0].node.name + '的变量' : items[0].node.name}>
          {items.map((item) => (
            <option key={item.out.name} value={refKey({ node: id, out: item.out.name })}>
              {item.node.name}.{item.out.name}
              {item.out.list ? '（一组）' : ''}
            </option>
          ))}
        </optgroup>
      ))}
    </select>
  );
}

/* ───────────────────────── 输入、输出 ───────────────────────── */

function InsEditor(props: { flow: Flow; node: FlowNode; readOnly: boolean; edit: StepEdit; field?: 'ins' | 'result'; addLabel?: string; refOnly?: boolean }) {
  const { flow, node, readOnly, edit, refOnly } = props;
  const key = props.field ?? 'ins';
  const rows: FlowIn[] = node[key] ?? [];
  const patchRow = (index: number, patch: Partial<FlowIn>, typing = false) =>
    edit((_, target) => {
      const row = target[key]?.[index];
      if (!row) return;
      Object.assign(row, patch);
      if (!typing) delete row.by;
      for (const k of Object.keys(patch) as (keyof FlowIn)[]) if (patch[k] === undefined) delete row[k];
    }, typing);
  return (
    <div className="mt-1.5 space-y-2">
      {rows.map((row, index) => (
        <div key={index} className="rounded-card border border-line bg-pane p-1.5" data-step-row="in">
          <div className="flex items-center gap-1">
            <input
              className={cn(field, 'h-7 min-w-0 flex-1 font-medium')}
              value={row.name}
              placeholder="名字"
              disabled={readOnly}
              onChange={(event) => patchRow(index, { name: event.target.value }, true)}
            />
            {row.by === 'kind' ? <KindTag /> : null}
            <DelButton
              label={'去掉' + row.name}
              disabled={readOnly}
              onClick={() => edit((_, target) => target[key]?.splice(index, 1))}
            />
          </div>
          <div className="mt-1 grid grid-cols-[28px_1fr] items-center gap-x-1.5 gap-y-1">
            <span className="text-1 text-ink-3">来自</span>
            <RefSelect
              flow={flow}
              nodeId={node.id}
              value={row.ref}
              allowText={!refOnly}
              bad={refOnly && !row.ref}
              disabled={readOnly}
              onChange={(ref) => patchRow(index, ref ? { ref, text: undefined } : { ref: undefined, text: row.text ?? '' })}
            />
            {!row.ref && !refOnly ? (
              <>
                <span className="text-1 text-ink-3">写的</span>
                <input
                  className={cn(field, 'h-7')}
                  value={row.text ?? ''}
                  placeholder="直接写给它的内容"
                  disabled={readOnly}
                  onChange={(event) => patchRow(index, { text: event.target.value }, true)}
                />
              </>
            ) : null}
          </div>
        </div>
      ))}
      {!rows.length ? <p className="text-1 text-ink-3">{refOnly ? '还没写交出什么。' : '还没有输入。'}</p> : null}
      <AddButton
        label={props.addLabel ?? '加一个输入'}
        disabled={readOnly}
        onClick={() =>
          edit((f, target) => {
            const first = upstreamOuts(f, target.id)[0];
            const row: FlowIn = first ? { name: first.out.name, ref: { node: first.node.id, out: first.out.name } } : { name: '', text: '' };
            target[key] = [...(target[key] ?? []), row];
          })
        }
      />
    </div>
  );
}

function OutsEditor(props: { flow: Flow; node: FlowNode; readOnly: boolean; edit: StepEdit; fixed?: boolean }) {
  const { flow, node, readOnly, edit, fixed } = props;
  const rows = node.outs ?? [];
  const locked = readOnly || fixed;
  return (
    <div className="mt-1.5 space-y-2">
      {rows.map((row, index) => (
        <div key={index} className="rounded-card border border-line bg-pane p-1.5" data-step-row="out">
          <div className="flex items-center gap-1">
            <input
              className={cn(field, 'h-7 min-w-0 flex-1 font-medium')}
              value={row.name}
              placeholder="名字，下游按这个名字引用"
              disabled={locked}
              onChange={(event) => {
                const name = event.target.value;
                edit((f, target) => {
                  const out = target.outs?.[index];
                  if (!out) return;
                  renameOut(f, target.id, out.name, name);
                  out.name = name;
                }, true);
              }}
            />
            {row.by === 'kind' ? <KindTag /> : null}
            <label className={cn('flex h-7 shrink-0 items-center gap-1 px-1 text-1 text-ink-2', locked && 'opacity-60')}>
              <input
                type="checkbox"
                className="size-3 accent-[var(--run)]"
                checked={Boolean(row.list)}
                disabled={locked}
                onChange={(event) =>
                  edit((_, target) => {
                    const out = target.outs?.[index];
                    if (out) out.list = event.target.checked || undefined;
                  })
                }
              />
              一组
            </label>
            <DelButton
              label={'去掉' + row.name}
              disabled={locked}
              onClick={() => {
                const users = usersOfOut(flow, node.id, row.name);
                // 照 Dify：删被引用的输出先确认；删了以后检查里报「引用不在了」
                if (users.length && !window.confirm('「' + users.map((item) => item.name).join('」「') + '」引用了「' + row.name + '」。删了它们会报「引用不在了」，还删吗？')) return;
                edit((_, target) => target.outs?.splice(index, 1));
              }}
            />
          </div>
          <input
            className={cn(field, 'mt-1 h-7')}
            value={row.desc}
            placeholder="一句话：交出的是什么样的"
            disabled={locked}
            onChange={(event) =>
              edit((_, target) => {
                const out = target.outs?.[index];
                if (out) out.desc = event.target.value;
              }, true)
            }
          />
        </div>
      ))}
      {!rows.length ? <p className="text-1 text-ink-3">还没写交出什么；下游没东西可引用。</p> : null}
      {!fixed ? (
        <AddButton label="加一个输出" disabled={readOnly} onClick={() => edit((_, target) => (target.outs = [...(target.outs ?? []), { name: '', desc: '' }]))} />
      ) : null}
    </div>
  );
}

/* ───────────────────────── 结果分几种 ───────────────────────── */

/** 下拉里的名字：同名的终点按交出什么区分，其余同名的带上第几个。 */
function targetLabel(item: FlowNode, options: FlowNode[]): string {
  const same = options.filter((other) => other.name === item.name);
  if (item.kind === 'end') {
    if (same.length < 2) return item.name;
    const names = (item.result ?? []).map((entry) => entry.name).filter(Boolean);
    return item.name + '（' + (names.length ? '交出 ' + names.join('、') : '什么都不交') + '）';
  }
  const label = item.name + '（' + NODE_KIND_LABEL[item.kind] + '）';
  return same.length < 2 ? label : label + ' ' + (same.indexOf(item) + 1);
}

function TargetSelect(props: { flow: Flow; node: FlowNode; value: string | null; none: string; disabled?: boolean; onChange: (id: string | null) => void }) {
  const { flow, node, value, none, disabled, onChange } = props;
  const options = flow.nodes.filter((item) => item.id !== node.id && item.kind !== 'start');
  return (
    <select className={select} value={value ?? ''} disabled={disabled} onChange={(event) => onChange(event.target.value || null)}>
      <option value="">{none}</option>
      {options.map((item) => (
        <option key={item.id} value={item.id}>
          {targetLabel(item, options)}
        </option>
      ))}
    </select>
  );
}

function MainRow({ flow, node, label }: { flow: Flow; node: FlowNode; label: string }) {
  const targets = mainTargets(flow, node.id);
  return (
    <div className="flex items-baseline gap-1.5 rounded-card border border-line px-2 py-1.5 text-2" data-step-row="main">
      <span className="font-medium text-ink">{label}</span>
      <span className="text-ink-3">→</span>
      <span className="min-w-0 flex-1 text-ink-2">{targets.length ? targets.map((item) => item.name).join('、') : '还没连线'}</span>
      <span className="shrink-0 text-1 text-ink-3">画布上的线</span>
    </div>
  );
}

function OutcomesEditor({ flow, node, readOnly, edit }: { flow: Flow; node: FlowNode; readOnly: boolean; edit: StepEdit }) {
  const rows = node.outcomes ?? [];
  const patch = (id: string, value: Partial<FlowOutcome>, typing = false) =>
    edit((_, target) => {
      const row = target.outcomes?.find((item) => item.id === id);
      if (!row) return;
      Object.assign(row, value);
      if (!typing) delete row.by;
    }, typing);
  return (
    <div className="mt-1.5 space-y-2">
      <MainRow flow={flow} node={node} label={node.kind === 'gate' ? '过了' : '做好了'} />
      {rows.map((row) => {
        const target = outcomeTarget(flow, node.id, row.id);
        const edge = flow.edges.find((item) => item.source === node.id && item.outcome === row.id);
        const back = edge ? isBackEdge(flow, edge) : false;
        return (
          <div key={row.id} className="rounded-card border border-line bg-pane p-1.5" data-step-row="outcome">
            <div className="flex items-center gap-1">
              <input
                className={cn(field, 'h-7 min-w-0 flex-1 font-medium')}
                value={row.label}
                placeholder="这种结果叫什么"
                disabled={readOnly}
                onChange={(event) => patch(row.id, { label: event.target.value }, true)}
              />
              {row.by === 'kind' ? <KindTag /> : null}
              <DelButton label={'去掉' + row.label} disabled={readOnly} onClick={() => edit((f) => removeOutcome(f, node.id, row.id))} />
            </div>
            <textarea
              className={cn(field, 'mt-1 min-h-[38px] resize-y py-1 leading-5')}
              rows={2}
              value={row.when}
              placeholder="什么情况算这种结果（模型照这句判）"
              disabled={readOnly}
              onChange={(event) => patch(row.id, { when: event.target.value }, true)}
            />
            <div className="mt-1 flex items-center gap-1.5">
              <span className="shrink-0 text-1 text-ink-3">走到</span>
              <TargetSelect
                flow={flow}
                node={node}
                value={target}
                none="停下问你"
                disabled={readOnly}
                onChange={(id) => edit((f) => setOutcomeTarget(f, node.id, row.id, id))}
              />
            </div>
            {back ? (
              <div className="mt-1 flex items-center gap-1.5 text-1 text-ink-2">
                <span className="text-ink-3">连回了前面，最多</span>
                <input
                  type="number"
                  min={1}
                  max={9}
                  className={cn(field, 'h-6 w-12 px-1', !row.max && 'border-fail')}
                  value={row.max ?? ''}
                  disabled={readOnly}
                  onChange={(event) => patch(row.id, { max: event.target.value ? Number(event.target.value) : undefined })}
                />
                <span className="text-ink-3">次，再一次就停下问你</span>
              </div>
            ) : null}
          </div>
        );
      })}
      <div className="flex items-baseline gap-1.5 rounded-card border border-dashed border-line-2 px-2 py-1.5 text-2" data-step-row="other">
        <span className="font-medium text-ink">其他</span>
        <span className="text-ink-3">→</span>
        <span className="flex-1 text-ink-2">停下问你</span>
        <span className="shrink-0 text-1 text-ink-3">上面都不像时</span>
      </div>
      {!readOnly ? (
        <div className="flex items-center gap-1">
          <AddButton
            label="加一种"
            onClick={() => edit((_, target) => (target.outcomes = [...(target.outcomes ?? []), { id: nextId('o'), label: '', when: '' }]))}
          />
          <button
            type="button"
            onClick={() => edit((_, target) => (target.outcomes = [...(target.outcomes ?? []), ...kindOutcomeSuggestions(target)]))}
            className="mt-1.5 inline-flex h-6 items-center gap-1 rounded-btn px-1 text-1 text-run hover:bg-run/10"
          >
            <Sparkles className="size-3" />
            让 Kind 补
          </button>
        </div>
      ) : null}
    </div>
  );
}

/* ───────────────────────── 各零件的「做什么」 ───────────────────────── */

function DodEditor({ node, readOnly, edit }: { node: FlowNode; readOnly: boolean; edit: StepEdit }) {
  const rows = node.dod ?? [];
  return (
    <>
      <span className={sub}>完成标准</span>
      <div className="space-y-1">
        {rows.map((item, index) => (
          <div key={index} className="flex items-center gap-1">
            <input
              className={cn(field, 'h-7 min-w-0 flex-1')}
              value={item.text}
              disabled={readOnly}
              onChange={(event) =>
                edit((_, target) => {
                  const row = target.dod?.[index];
                  if (row) row.text = event.target.value;
                }, true)
              }
            />
            <button
              type="button"
              disabled={readOnly}
              onClick={() =>
                edit((_, target) => {
                  const row = target.dod?.[index];
                  if (row) row.auto = !row.auto;
                })
              }
              className={cn('h-6 shrink-0 rounded-[3px] px-1 text-[10px]', item.auto ? 'text-done ring-1 ring-done/40' : 'text-ink-3 ring-1 ring-line-2')}
            >
              {item.auto ? '程序可查' : '要人看'}
            </button>
            <DelButton label="去掉这条完成标准" disabled={readOnly} onClick={() => edit((_, target) => target.dod?.splice(index, 1))} />
          </div>
        ))}
      </div>
      <AddButton label="加一条" disabled={readOnly} onClick={() => edit((_, target) => (target.dod = [...(target.dod ?? []), { text: '', auto: true }]))} />
    </>
  );
}

function WhoAndSkills({ node, readOnly, edit, members }: { node: FlowNode; readOnly: boolean; edit: StepEdit; members?: boolean }) {
  // 技能只从能力页装了的里选；Kind 自己用的、默认角色带的不在这里配
  const skillOptions = useSkillOptions();
  const roleOptions = useWhoOptions();
  return (
    <>
      <span className={sub}>{members ? '门里的人' : '谁来做'}</span>
      <Tags
        values={(members ? node.members : node.who) ?? []}
        options={roleOptions}
        addLabel={members ? '加一位' : '选角色'}
        readOnly={readOnly}
        onChange={(values) =>
          edit((_, target) => {
            if (members) target.members = values;
            else target.who = values;
          })
        }
      />
      {!members ? (
        <>
          <span className={sub}>用到的技能</span>
          <Tags values={node.skills ?? []} options={skillOptions} addLabel="选技能" readOnly={readOnly} onChange={(values) => edit((_, target) => (target.skills = values))} />
        </>
      ) : null}
    </>
  );
}

function StackFields({ flow, node, readOnly, edit }: { flow: Flow; node: FlowNode; readOnly: boolean; edit: StepEdit }) {
  const limit = node.limit ?? { max: 100, parallel: 10 };
  const setLimit = (value: Partial<typeof limit>) => edit((_, target) => (target.limit = { ...limit, ...value }));
  return (
    <>
      <span className={sub}>对哪一组展开</span>
      <RefSelect
        flow={flow}
        nodeId={node.id}
        value={node.over}
        listOnly
        bad={!node.over}
        disabled={readOnly}
        onChange={(ref) =>
          edit((_, target) => {
            if (ref) target.over = ref;
            else delete target.over;
          })
        }
      />
      <p className="mt-0.5 text-1 leading-4 text-ink-3">只列上游交出的「一组」。一条开一份，下面的输入、输出都是一份的。</p>
      <div className="mt-2 grid grid-cols-2 gap-2" data-kind="stack-limit">
        <label className="flex items-center gap-1.5 text-2 text-ink-2">
          同时
          <input
            type="number"
            min={1}
            max={10}
            className={cn(field, 'h-7 w-14')}
            value={limit.parallel}
            disabled={readOnly}
            onChange={(event) => setLimit({ parallel: Math.min(10, Math.max(1, Number(event.target.value) || 1)) })}
          />
          份
        </label>
        <label className="flex items-center gap-1.5 text-2 text-ink-2">
          最多
          <input
            type="number"
            min={1}
            max={200}
            className={cn(field, 'h-7 w-16')}
            value={limit.max}
            disabled={readOnly}
            onChange={(event) => setLimit({ max: Math.min(200, Math.max(1, Number(event.target.value) || 1)) })}
          />
          份
        </label>
      </div>
      <p className="mt-0.5 text-1 leading-4 text-ink-3">超过最多几份，停下来问你；一条都没有，这一步记为跳过。</p>
      <span className={sub}>一份没做成</span>
      <div className="flex rounded-btn bg-hover p-0.5">
        {(
          [
            ['stop', '全停'],
            ['gap', '留空位'],
            ['drop', '去掉它'],
          ] as const
        ).map(([value, label]) => (
          <button
            key={value}
            type="button"
            disabled={readOnly}
            aria-pressed={(node.onFail ?? 'stop') === value}
            onClick={() => edit((_, target) => (target.onFail = value))}
            className={cn('h-6 flex-1 rounded-[4px] text-1', (node.onFail ?? 'stop') === value ? 'bg-ink font-semibold text-content' : 'text-ink-2')}
          >
            {label}
          </button>
        ))}
      </div>
      <p className="mt-0.5 text-1 leading-4 text-ink-3">
        {(node.onFail ?? 'stop') === 'stop' ? '一份没做成，整步停下问你。' : node.onFail === 'gap' ? '收回来的那一组里，它的位置留空。' : '收回来的那一组里不放它，其余照走。'}
      </p>
    </>
  );
}

function AskFields({ flow, node, readOnly, edit }: { flow: Flow; node: FlowNode; readOnly: boolean; edit: StepEdit }) {
  const ask = node.ask ?? { show: '', fields: [], days: 3 };
  const buttons = node.outcomes ?? [];
  const main = mainTargets(flow, node.id);
  const ups = upstreamOuts(flow, node.id);
  return (
    <>
      <span className={sub}>给你看什么</span>
      <textarea
        className={cn(field, 'min-h-[64px] resize-y py-1 leading-5')}
        rows={3}
        value={ask.show}
        placeholder="一段话；可以插入上游交出的东西"
        disabled={readOnly}
        onChange={(event) => edit((_, target) => (target.ask = { ...ask, show: event.target.value }), true)}
      />
      {!readOnly && ups.length ? (
        <select
          className="mt-1 h-6 rounded-btn border border-dashed border-line-2 bg-transparent px-1 text-1 text-ink-3 outline-none hover:text-ink"
          value=""
          aria-label="插入上游的东西"
          onChange={(event) => {
            const text = event.target.value;
            event.currentTarget.value = '';
            if (text) edit((_, target) => (target.ask = { ...ask, show: ask.show + text }));
          }}
        >
          <option value="">＋ 插入上游的东西</option>
          {ups.map((item) => (
            <option key={item.node.id + item.out.name} value={'{' + item.node.name + '.' + item.out.name + '}'}>
              {item.node.name}.{item.out.name}
            </option>
          ))}
        </select>
      ) : null}

      <span className={sub}>要你填的</span>
      {(ask.fields ?? []).map((item, index) => (
        <div key={index} className="mb-1 flex items-center gap-1">
          <input
            className={cn(field, 'h-7 w-24 shrink-0')}
            value={item.name}
            placeholder="名字"
            disabled={readOnly}
            onChange={(event) => edit((_, target) => target.ask?.fields[index] && (target.ask.fields[index].name = event.target.value), true)}
          />
          <input
            className={cn(field, 'h-7 min-w-0 flex-1')}
            value={item.desc}
            placeholder="提示你填什么"
            disabled={readOnly}
            onChange={(event) => edit((_, target) => target.ask?.fields[index] && (target.ask.fields[index].desc = event.target.value), true)}
          />
          <DelButton label="去掉这一项" disabled={readOnly} onClick={() => edit((_, target) => target.ask?.fields.splice(index, 1))} />
        </div>
      ))}
      {!(ask.fields ?? []).length ? <p className="text-1 text-ink-3">不用填，点按钮就行。</p> : null}
      <AddButton label="加一项要填的" disabled={readOnly} onClick={() => edit((_, target) => (target.ask = { ...ask, fields: [...ask.fields, { name: '', desc: '' }] }))} />

      <span className={sub}>按钮</span>
      <p className="-mt-0.5 mb-1 text-1 leading-4 text-ink-3">一个按钮一条线。第一个走画布上的线；别的按钮没接线，点了这一轮停在这里。</p>
      <div className="space-y-1">
        {buttons.map((row, index) => (
          <div key={row.id} className="flex items-center gap-1" data-step-row="button">
            <input
              className={cn(field, 'h-7 w-24 shrink-0 font-medium')}
              value={row.label}
              disabled={readOnly}
              onChange={(event) =>
                edit((_, target) => {
                  const item = target.outcomes?.find((o) => o.id === row.id);
                  if (item) item.label = event.target.value;
                }, true)
              }
            />
            <span className="text-1 text-ink-3">→</span>
            {index === 0 ? (
              <span className="min-w-0 flex-1 truncate text-2 text-ink-2">{main.length ? main.map((item) => item.name).join('、') : '还没连线'}</span>
            ) : (
              <TargetSelect
                flow={flow}
                node={node}
                value={outcomeTarget(flow, node.id, row.id)}
                none="这一轮停在这里"
                disabled={readOnly}
                onChange={(id) => edit((f) => setOutcomeTarget(f, node.id, row.id, id))}
              />
            )}
            {row.by === 'kind' ? <KindTag /> : null}
            <DelButton label={'去掉按钮' + row.label} disabled={readOnly || buttons.length < 2} onClick={() => edit((f) => removeOutcome(f, node.id, row.id))} />
          </div>
        ))}
      </div>
      <AddButton label="加一个按钮" disabled={readOnly} onClick={() => edit((_, target) => (target.outcomes = [...(target.outcomes ?? []), { id: nextId('b'), label: '', when: '' }]))} />

      <span className={sub}>多久不回</span>
      <div className="flex items-center gap-1.5 text-2 text-ink-2">
        <input
          type="number"
          min={1}
          max={30}
          className={cn(field, 'h-7 w-14')}
          value={ask.days}
          disabled={readOnly}
          onChange={(event) => edit((_, target) => (target.ask = { ...ask, days: Math.max(1, Number(event.target.value) || 1) }))}
        />
        天没回算超时
      </div>
      <div className="mt-1.5 flex items-center gap-1.5" data-step-row="timeout">
        <span className="shrink-0 text-1 text-ink-3">超时走到</span>
        <TargetSelect
          flow={flow}
          node={node}
          value={outcomeTarget(flow, node.id, TIMEOUT)}
          none="这一轮停在这里"
          disabled={readOnly}
          onChange={(id) => edit((f) => setOutcomeTarget(f, node.id, TIMEOUT, id))}
        />
      </div>
      <p className="mt-0.5 text-1 leading-4 text-ink-3">等的时候在「等你」里；超时停下的也在那里，写明是超时停的。</p>
    </>
  );
}

function ScheduleFields({ node, readOnly, edit }: { node: FlowNode; readOnly: boolean; edit: StepEdit }) {
  const sc: FlowSchedule = node.schedule ?? { freq: 'day', time: '09:00', tz: 'Asia/Shanghai' };
  const set = (value: Partial<FlowSchedule>) =>
    edit((_, target) => {
      const next = { ...sc, ...value };
      target.schedule = next;
      target.rhythm = scheduleText(next);
    });
  const runs = nextRuns(sc, new Date());
  const fmt = (date: Date) =>
    String(date.getMonth() + 1).padStart(2, '0') +
    '-' +
    String(date.getDate()).padStart(2, '0') +
    ' 周' +
    '日一二三四五六'[date.getDay()] +
    ' ' +
    String(date.getHours()).padStart(2, '0') +
    ':' +
    String(date.getMinutes()).padStart(2, '0');
  return (
    <>
      <div className="mt-2 grid grid-cols-[44px_1fr] items-center gap-x-2 gap-y-1.5 text-2">
        <span className="text-1 text-ink-3">多久</span>
        <div className="flex items-center gap-1">
          <select className={cn(select, 'w-24')} value={sc.freq} disabled={readOnly} onChange={(event) => set({ freq: event.target.value as FlowSchedule['freq'] })}>
            <option value="hour">几小时</option>
            <option value="day">每天</option>
            <option value="week">每周</option>
            <option value="month">每月</option>
            <option value="cron">cron</option>
          </select>
          {sc.freq === 'hour' ? (
            <>
              <span className="text-ink-3">每</span>
              <input
                type="number"
                min={1}
                max={23}
                className={cn(field, 'h-7 w-12')}
                value={sc.every ?? 1}
                disabled={readOnly}
                onChange={(event) => set({ every: Math.max(1, Number(event.target.value) || 1) })}
              />
              <span className="text-ink-3">小时</span>
            </>
          ) : null}
        </div>
        {sc.freq === 'week' ? (
          <>
            <span className="text-1 text-ink-3">哪几天</span>
            <div className="flex gap-0.5">
              {WEEKDAYS.map((label, index) => {
                const day = WEEKDAY_NUM[index];
                const on = (sc.days?.length ? sc.days : [1]).includes(day);
                return (
                  <button
                    key={label}
                    type="button"
                    disabled={readOnly}
                    aria-pressed={on}
                    onClick={() => {
                      const have = sc.days?.length ? sc.days : [1];
                      const next = on ? have.filter((item) => item !== day) : [...have, day];
                      set({ days: next.length ? next : have });
                    }}
                    className={cn('size-6 rounded-btn text-1', on ? 'bg-ink font-semibold text-content' : 'bg-hover text-ink-2')}
                  >
                    {label}
                  </button>
                );
              })}
            </div>
          </>
        ) : null}
        {sc.freq === 'month' ? (
          <>
            <span className="text-1 text-ink-3">几号</span>
            <input
              className={cn(field, 'h-7')}
              value={(sc.days ?? [1]).join('、')}
              placeholder="比如 1、15"
              disabled={readOnly}
              onChange={(event) => {
                const days = event.target.value
                  .split(/[、,，\s]+/)
                  .map(Number)
                  .filter((day) => day >= 1 && day <= 31);
                set({ days });
              }}
            />
          </>
        ) : null}
        {sc.freq === 'cron' ? (
          <>
            <span className="text-1 text-ink-3">cron</span>
            <input className={cn(field, 'h-7 font-mono')} value={sc.cron ?? ''} placeholder="0 9 * * 1-5" disabled={readOnly} onChange={(event) => set({ cron: event.target.value })} />
          </>
        ) : (
          <>
            <span className="text-1 text-ink-3">{sc.freq === 'hour' ? '从' : '几点'}</span>
            <input type="time" className={cn(field, 'h-7 w-28')} value={sc.time} disabled={readOnly} onChange={(event) => set({ time: event.target.value })} />
          </>
        )}
        <span className="text-1 text-ink-3">时区</span>
        <select className={select} value={sc.tz} disabled={readOnly} onChange={(event) => set({ tz: event.target.value })}>
          {[...new Set([sc.tz, ...TZ_OPTIONS])].map((tz) => (
            <option key={tz} value={tz}>
              {tz}
            </option>
          ))}
        </select>
      </div>
      <div className="mt-2 rounded-card border border-line bg-pane px-2 py-1.5" data-kind="next-runs">
        <div className="text-1 text-ink-3">接下来 5 次</div>
        {runs.length ? (
          <ul className="mt-0.5 space-y-0.5 brand-type text-1 text-ink-2">
            {runs.map((date) => (
              <li key={date.getTime()}>{fmt(date)}</li>
            ))}
          </ul>
        ) : (
          <p className="mt-0.5 text-1 text-ink-3">cron 的接下来几次在产品里按表达式算。</p>
        )}
      </div>
      <p className="mt-1 text-1 leading-4 text-ink-3">上一轮还没做完，到点这次跳过。</p>
    </>
  );
}

function VarsEditor({ node, readOnly, edit }: { node: FlowNode; readOnly: boolean; edit: StepEdit }) {
  const rows = node.vars ?? [];
  const patch = (index: number, value: Partial<FlowVar>, typing = false) =>
    edit((_, target) => {
      const row = target.vars?.[index];
      if (!row) return;
      Object.assign(row, value);
      if (!typing) delete row.by;
    }, typing);
  return (
    <div className="mt-1.5 space-y-2">
      {rows.map((row, index) => (
        <div key={index} className="rounded-card border border-line bg-pane p-1.5" data-step-row="var">
          <div className="flex items-center gap-1">
            <input className={cn(field, 'h-7 min-w-0 flex-1 font-medium')} value={row.name} placeholder="名字" disabled={readOnly} onChange={(event) => patch(index, { name: event.target.value }, true)} />
            <select className={cn(select, 'w-16')} value={row.type} disabled={readOnly} onChange={(event) => patch(index, { type: event.target.value as FlowVar['type'] })}>
              {(['文字', '数字', '文件', '列表'] as const).map((type) => (
                <option key={type} value={type}>
                  {type}
                </option>
              ))}
            </select>
            <label className="flex h-7 shrink-0 items-center gap-1 px-1 text-1 text-ink-2">
              <input type="checkbox" className="size-3 accent-[var(--run)]" checked={row.required} disabled={readOnly} onChange={(event) => patch(index, { required: event.target.checked })} />
              必填
            </label>
            {row.by === 'kind' ? <KindTag /> : null}
            <DelButton label={'去掉' + row.name} disabled={readOnly} onClick={() => edit((_, target) => target.vars?.splice(index, 1))} />
          </div>
          <input
            className={cn(field, 'mt-1 h-7')}
            value={row.value ?? ''}
            placeholder={node.start === 'cron' ? '到点开时用这个值' : '默认值，开一轮时可以改'}
            disabled={readOnly}
            onChange={(event) => patch(index, { value: event.target.value }, true)}
          />
        </div>
      ))}
      {!rows.length ? <p className="text-1 text-ink-3">不用填东西。</p> : null}
      <AddButton label="加一个" disabled={readOnly} onClick={() => edit((_, target) => (target.vars = [...(target.vars ?? []), { name: '', type: '文字', required: false }]))} />
    </div>
  );
}

/* ───────────────────────── 上次运行 ───────────────────────── */

/** 上次运行的时间：今天/昨天带钟点，更早只写日期（和最近用到同一口径）。 */
function runTimeText(at: number): string {
  const date = new Date(at);
  const now = new Date();
  const hm =
    String(date.getHours()).padStart(2, '0') + ':' + String(date.getMinutes()).padStart(2, '0');
  const startOfDay = (value: Date) =>
    new Date(value.getFullYear(), value.getMonth(), value.getDate()).getTime();
  const days = Math.round((startOfDay(now) - startOfDay(date)) / 86_400_000);
  if (days <= 0) return '今天 ' + hm;
  if (days === 1) return '昨天 ' + hm;
  return date.getMonth() + 1 + ' 月 ' + date.getDate() + ' 日';
}

function tookText(ms: number): string {
  if (ms <= 0) return '';
  if (ms < 60_000) return Math.max(1, Math.round(ms / 1000)) + ' 秒';
  return Math.max(1, Math.round(ms / 60_000)) + ' 分钟';
}

function LastRun({ node }: { node: FlowNode }) {
  const run = node.lastRun;
  if (!run) return <p className="mt-4 text-2 text-ink-3">还没跑过。用流程跑一轮后，这里写它收到了什么、交出了什么、走了哪条。</p>;
  const table = (rows: { name: string; value: string }[]) => (
    <dl className="mt-1 grid grid-cols-[minmax(0,auto)_1fr] gap-x-3 gap-y-0.5 text-2">
      {rows.map((row) => (
        <div key={row.name + ':' + row.value} className="contents">
          <dt className="text-ink-3">{row.name}</dt>
          <dd className="break-words text-ink">{row.value}</dd>
        </div>
      ))}
    </dl>
  );
  const took = tookText(run.tookMs);
  return (
    <div className="mt-3" data-kind="last-run">
      <div className="brand-type text-1 text-ink-3">
        {runTimeText(run.at)}
        {took ? ' · ' + took : ''}
      </div>
      <div className={sub}>收到</div>
      {run.ins.length ? table(run.ins) : <p className="mt-0.5 text-1 text-ink-3">没有上游交给它。</p>}
      <div className={sub}>交出</div>
      {run.outs.length ? table(run.outs) : <p className="mt-0.5 text-1 text-ink-3">还没交出结果。</p>}
      <div className={sub}>走了哪条</div>
      <div className="text-2 font-medium text-ink">{run.went || '还没记走哪条。'}</div>
      {run.why ? <p className="mt-1 rounded-card border-l-2 border-line-2 bg-pane px-2 py-1 text-2 text-ink-2">{run.why}</p> : null}
      {run.taskId ? (
        <button type="button" onClick={() => go('taskchat:' + run.taskId)} className="mt-3 text-1 leading-4 text-run hover:underline">
          完整过程在这一轮的任务里看
        </button>
      ) : (
        <p className="mt-3 text-1 leading-4 text-ink-3">完整过程在这一轮的任务里看。</p>
      )}
    </div>
  );
}

/* ───────────────────────── 面板 ───────────────────────── */

const drafted = (rows?: { by?: 'kind' }[]): number => (rows ?? []).filter((row) => row.by === 'kind').length;

function clearBy(rows?: { by?: 'kind' }[]): void {
  for (const row of rows ?? []) delete row.by;
}

export function FlowStepPanel(props: FlowStepPanelProps) {
  const { flow, node, readOnly, archived, onEdit: edit } = props;
  const [tab, setTab] = useState<'set' | 'run'>('set');
  const shared = isShared(flow, node);
  const works = WORKS.has(node.kind);
  const showTab = works ? tab : 'set';
  const segments = node.kind === 'station' || node.kind === 'stack' || node.kind === 'gate' || node.kind === 'pool';
  const doLabel = node.kind === 'gate' ? '怎么审' : node.kind === 'ask' ? '问你什么' : node.kind === 'stack' ? '怎么展开、每份做什么' : '做什么';

  return (
    <div data-step-panel={node.kind}>
      <div className="flex items-center gap-1">
        <span className="text-1 text-ink-3">
          {NODE_KIND_LABEL[node.kind]}
        </span>
        {node.lines.map((lineId) => (
          <LineBadge key={lineId} flow={flow} lineId={lineId} />
        ))}
        {shared ? <span className="text-1 text-ink-3">几件事共用这一步</span> : null}
        {!readOnly ? (
          <button type="button" onClick={props.onPointToKind} className="ml-auto inline-flex h-6 items-center gap-1 rounded-btn px-1.5 text-1 text-run hover:bg-run/10">
            <Sparkles className="size-3" />
            指给 Kind
          </button>
        ) : null}
        <button
          type="button"
          onClick={props.onClose}
          className={cn('grid size-6 place-items-center rounded-btn text-ink-3 hover:bg-hover hover:text-ink', readOnly ? 'ml-auto' : '')}
          aria-label="关上详情"
        >
          <X className="size-4" />
        </button>
      </div>
      {readOnly ? (
        <p className="mt-1 rounded-btn bg-hover px-2 py-1 text-1 text-ink-3">{archived ? '已归档只读；恢复后才能改。' : '实例态只读；回到「流程」再改。'}</p>
      ) : null}
      <input
        className="-mx-1 mt-1 w-full rounded-btn border border-transparent bg-transparent px-1 py-0.5 text-5 font-semibold text-ink outline-none hover:border-line-2 focus:border-run focus:bg-raised disabled:cursor-not-allowed"
        value={node.name}
        aria-label="这一步的名字"
        disabled={readOnly}
        onChange={(event) => edit((_, target) => (target.name = event.target.value), true)}
      />
      <p className="mt-0.5 text-1 leading-4 text-ink-3" data-kind="part-becomes">
        {PARTS[node.kind].one}。用起来是：{PARTS[node.kind].becomes}。
      </p>
      {segments && !readOnly ? (
        <fieldset className="mt-2 flex rounded-btn bg-hover p-0.5">
          {KIND_SEGMENTS.map((segment) => (
            <button
              key={segment.kind}
              type="button"
              onClick={() => props.onSetNodeKind(node.id, segment.kind)}
              aria-pressed={node.kind === segment.kind}
              className={cn('h-6 flex-1 rounded-[4px] text-1 text-ink-2', node.kind === segment.kind ? 'bg-ink font-semibold text-content' : 'hover:text-ink')}
            >
              {segment.label}
            </button>
          ))}
        </fieldset>
      ) : null}

      {works ? (
        <div className="mt-3 flex gap-3 border-b border-line text-2" role="tablist">
          {(
            [
              ['set', '设置'],
              ['run', '上次运行'],
            ] as const
          ).map(([value, label]) => (
            <button
              key={value}
              type="button"
              role="tab"
              aria-selected={showTab === value}
              onClick={() => setTab(value)}
              className={cn('-mb-px border-b-2 pb-1.5', showTab === value ? 'border-ink font-semibold text-ink' : 'border-transparent text-ink-3 hover:text-ink')}
            >
              {label}
            </button>
          ))}
        </div>
      ) : null}

      {showTab === 'run' ? (
        <LastRun node={node} />
      ) : (
        <>
          {node.kind === 'start' ? (
            <>
              <Section
                title="这一轮做成什么"
                hint="就是这件事的名字，显示在流程头上「能做成的事」里。进来什么、交出什么从图上算。"
                drafted={node.goalBy ? 1 : 0}
                readOnly={readOnly}
                onAllRight={() => edit((_, target) => delete target.goalBy)}
              >
                <div className="mt-1.5 flex items-center gap-1">
                  <input
                    className={cn(field, 'h-7 min-w-0 flex-1 font-medium')}
                    value={node.goal ?? ''}
                    placeholder="比如：问题修好、每天一篇"
                    disabled={readOnly}
                    data-step-field="goal"
                    onChange={(event) =>
                      edit((_, target) => {
                        target.goal = event.target.value;
                        delete target.goalBy;
                      }, true)
                    }
                  />
                  {node.goalBy === 'kind' ? <KindTag /> : null}
                </div>
              </Section>
              <Section title="怎么开一轮">
                <div className="mt-1.5 flex rounded-btn bg-hover p-0.5">
                  {(
                    [
                      ['manual', '你说开始'],
                      ['cron', '到点开'],
                    ] as const
                  ).map(([value, label]) => (
                    <button
                      key={value}
                      type="button"
                      disabled={readOnly}
                      aria-pressed={node.start === value}
                      onClick={() =>
                        edit((_, target) => {
                          target.start = value;
                          if (value === 'cron' && !target.schedule) {
                            target.schedule = { freq: 'day', time: '09:00', tz: 'Asia/Shanghai' };
                            target.rhythm = scheduleText(target.schedule);
                          }
                        })
                      }
                      className={cn('h-6 flex-1 rounded-[4px] text-1', node.start === value ? 'bg-ink font-semibold text-content' : 'text-ink-2')}
                    >
                      {label}
                    </button>
                  ))}
                </div>
                {node.start === 'cron' ? <ScheduleFields node={node} readOnly={readOnly} edit={edit} /> : null}
              </Section>
              <Section
                title="开一轮时要填的"
                hint="下游可以引用这些。"
                drafted={drafted(node.vars)}
                readOnly={readOnly}
                onAllRight={() => edit((_, target) => clearBy(target.vars))}
              >
                <VarsEditor node={node} readOnly={readOnly} edit={edit} />
              </Section>
            </>
          ) : null}

          {node.kind === 'end' ? (
            <Section
              title="这一轮交出什么"
              hint="一行一个，引用上游交出的东西；显示在这一轮的结果卡上。可以空着。"
              drafted={drafted(node.result)}
              readOnly={readOnly}
              onAllRight={() => edit((_, target) => clearBy(target.result))}
            >
              <InsEditor flow={flow} node={node} readOnly={readOnly} edit={edit} field="result" addLabel="加一行" refOnly />
            </Section>
          ) : null}

          {node.kind === 'join' ? (
            <>
              <Section title="怎么汇合">
                <select
                  className={cn(select, 'mt-1.5', !node.join && 'border-fail')}
                  value={node.join ?? ''}
                  disabled={readOnly}
                  onChange={(event) => edit((_, target) => (target.join = (event.target.value || null) as FlowNode['join']))}
                >
                  <option value="">还没定</option>
                  <option value="all">全部成功：每一支都成功才往下</option>
                  <option value="done">全部做完：每一支都有结果就往下</option>
                  <option value="any">任一成功：有一支成功就往下</option>
                </select>
                <p className="mt-1 text-1 leading-4 text-ink-3">
                  进来的：
                  {flow.edges
                    .filter((edge) => edge.target === node.id)
                    .map((edge) => flow.nodes.find((item) => item.id === edge.source)?.name ?? '？')
                    .join('、') || '还没有线接进来'}
                </p>
              </Section>
              <Section title="输出" hint="程序把几支交出的东西按支收成一组，不用写。">
                <OutsEditor flow={flow} node={node} readOnly={readOnly} edit={edit} fixed />
              </Section>
            </>
          ) : null}

          {node.kind === 'pool' ? (
            <>
              <Section title="说明">
                <textarea
                  className={cn(field, 'mt-1.5 min-h-[50px] resize-y py-1 leading-5')}
                  rows={2}
                  value={node.note ?? ''}
                  disabled={readOnly}
                  onChange={(event) => edit((_, target) => (target.note = event.target.value), true)}
                />
              </Section>
              <Section title="放进来的" hint="上游每次交出的，攒在这里。">
                <InsEditor flow={flow} node={node} readOnly={readOnly} edit={edit} />
              </Section>
              <Section title="取走的" hint="下游到点来取，一次拿走攒下的全部。">
                <OutsEditor flow={flow} node={node} readOnly={readOnly} edit={edit} />
              </Section>
            </>
          ) : null}

          {works ? (
            <>
              <Section title={doLabel} drafted={node.kind === 'ask' ? drafted(node.outcomes) : 0} readOnly={readOnly} onAllRight={() => edit((_, target) => clearBy(target.outcomes))}>
                {node.kind === 'ask' ? <AskFields flow={flow} node={node} readOnly={readOnly} edit={edit} /> : null}
                {node.kind === 'stack' ? <StackFields flow={flow} node={node} readOnly={readOnly} edit={edit} /> : null}
                {node.kind === 'gate' ? (
                  <>
                    <WhoAndSkills node={node} readOnly={readOnly} edit={edit} members />
                    <span className={sub}>怎么算过</span>
                    <select className={select} value={node.rule ?? '全部通过'} disabled={readOnly} onChange={(event) => edit((_, target) => (target.rule = event.target.value))}>
                      {[...new Set(['全部通过', '任一通过', node.rule ?? '全部通过'])].map((rule) => (
                        <option key={rule} value={rule}>
                          {rule}
                        </option>
                      ))}
                    </select>
                  </>
                ) : null}
                {node.kind === 'station' || node.kind === 'stack' ? <WhoAndSkills node={node} readOnly={readOnly} edit={edit} /> : null}
                {node.kind !== 'ask' ? <DodEditor node={node} readOnly={readOnly} edit={edit} /> : null}
                {node.kind === 'station' || node.kind === 'stack' ? (
                  <label className="mt-2.5 flex items-start gap-2 text-2 text-ink-2">
                    <input
                      type="checkbox"
                      className="mt-0.5 size-3.5 accent-[var(--fail)]"
                      checked={Boolean(node.ext)}
                      disabled={readOnly}
                      onChange={(event) => edit((_, target) => (target.ext = event.target.checked || undefined))}
                    />
                    <span>
                      对外，发出去收不回
                      <span className="block text-1 text-ink-3">勾上后，前面要有一步「等你确认」。</span>
                    </span>
                  </label>
                ) : null}
              </Section>

              {node.kind !== 'ask' ? (
                <>
                  <Section
                    title="输入"
                    hint={node.kind === 'stack' ? '每一份收到的。' : '来自上游交出的，或者直接写给它。'}
                    drafted={drafted(node.ins)}
                    readOnly={readOnly}
                    onAllRight={() => edit((_, target) => clearBy(target.ins))}
                  >
                    <InsEditor flow={flow} node={node} readOnly={readOnly} edit={edit} />
                  </Section>
                  <Section
                    title="输出"
                    hint={node.kind === 'stack' ? '每一份交出的；跑完自动收成一组，下游按名字引用。' : '下游按名字引用。'}
                    drafted={drafted(node.outs)}
                    readOnly={readOnly}
                    onAllRight={() => edit((_, target) => clearBy(target.outs))}
                  >
                    <OutsEditor flow={flow} node={node} readOnly={readOnly} edit={edit} />
                  </Section>
                  <Section
                    title="结果分几种"
                    hint="做完后模型判一次走哪条，写下理由；只在这几条里选。连不上、额度用完、你叫停由程序管，不在这里。"
                    drafted={drafted(node.outcomes)}
                    readOnly={readOnly}
                    onAllRight={() => edit((_, target) => clearBy(target.outcomes))}
                  >
                    <OutcomesEditor flow={flow} node={node} readOnly={readOnly} edit={edit} />
                  </Section>
                </>
              ) : (
                <Section title="输出" hint="下游可以引用你点了哪个按钮、填了什么。">
                  <ul className="mt-1.5 space-y-0.5 text-2 text-ink-2">
                    {outsOf(node).map((out) => (
                      <li key={out.name}>
                        <span className="text-ink">{out.name}</span>
                        <span className="text-ink-3"> · {out.desc}</span>
                      </li>
                    ))}
                    {(node.ask?.fields ?? []).map((item) => (
                      <li key={'f' + item.name}>
                        <span className="text-ink">{item.name || '（没起名）'}</span>
                        <span className="text-ink-3"> · 你填的</span>
                      </li>
                    ))}
                  </ul>
                </Section>
              )}
            </>
          ) : null}

          {!readOnly && node.kind !== 'start' && !(node.kind === 'end' && flow.nodes.filter((item) => item.kind === 'end').length < 2) ? (
            <button type="button" onClick={() => props.onDeleteNode(node.id)} className="mt-5 -ml-1 rounded-btn px-1 py-1 text-2 text-fail hover:bg-fail/10">
              删掉这一步{shared ? '（每条线都去掉）' : ''}
            </button>
          ) : null}
        </>
      )}
    </div>
  );
}

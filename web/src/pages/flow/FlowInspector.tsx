import type { ReactNode } from 'react';
import { ChevronDown, X } from 'lucide-react';
import type {
  Flow,
  FlowDod,
  FlowInstance,
  FlowNode,
  FlowNodeKind,
} from './flowTypes';
import { NODE_KIND_LABEL } from './flowTypes';
import type { FlowNextRunsView } from '@/data/generated/FlowNextRunsView';
import { cn } from '@/lib/utils';
import { isShared } from './flowGraph';
import { FlowStepPanel } from './FlowStepPanel';
import { useWhoName } from '@/pages/team/teamStore';

export interface FlowInspectorProps {
  flow: Flow;
  selectedIds: string[];
  preview: boolean;
  readOnly: boolean;
  archived: boolean;
  instance: FlowInstance | null;
  onPatchFlowName: (name: string) => void;
  onPointToKind: () => void;
  onClose: () => void;
  onSelect: (id: string | null) => void;
  onSetNodeKind: (id: string, kind: FlowNodeKind) => void;
  /** 改当前流程：fn 拿到副本直接改；typing = 连续打字合成一次撤销 */
  onEditFlow: (fn: (flow: Flow) => void, typing?: boolean) => void;
  onDeleteNode: (id: string) => void;
  onDeleteNodes: (ids: string[]) => void;
  /** 每个「到点开」起点接下来 5 次（flow-check 在 Rust 里算）；页面只显示。 */
  nextRuns: Record<string, FlowNextRunsView>;
}

const labelBase = 'mb-1 mt-3 block text-1 font-semibold text-ink-3';

const DIFF_FIELD_LABEL: Record<string, string> = {
  name: '名称',
  who: '谁来做',
  give: '交出',
  recv: '收到',
  dod: '完成',
  rhythm: '节奏',
  members: '成员',
  user: '等你',
  ext: '对外',
  loop: '循环',
  rule: '算过',
  fail: '没过',
  note: '说明',
  fan: '逐条展开',
  join: '怎么汇合',
};

function versionOf(flow: Flow): string {
  return flow.draft ? '草稿' : 'v' + flow.version;
}

function inUse(flow: Flow): number {
  return flow.instances.filter((instance) => instance.state !== 'done').length;
}

function showValue(value: unknown): string {
  if (Array.isArray(value)) {
    return value
      .map((item) => {
        if (Array.isArray(item)) return String(item[0] ?? '');
        if (item && typeof item === 'object' && 'text' in item) return String((item as FlowDod).text);
        return String(item);
      })
      .join('、');
  }
  if (value && typeof value === 'object') {
    const loop = value as { max?: number | null; until?: string };
    return '上限 ' + (loop.max ?? '?') + ' 次' + (loop.until ? '，直到' + loop.until : '');
  }
  if (value === true) return '是';
  if (value === false) return '否';
  if (value === null || value === undefined || value === '') return '（空）';
  return String(value);
}

function VersionList({ flow }: { flow: Flow }) {
  const byVersion = new Map<number, number>();
  for (const instance of flow.instances) {
    if (instance.state === 'done') continue;
    byVersion.set(instance.version, (byVersion.get(instance.version) ?? 0) + 1);
  }
  if (!flow.versions.length) return <p className="text-2 text-ink-3">还没保存过。</p>;
  return (
    <ul className="flex flex-col gap-0.5">
      {flow.versions.map((version) => (
        <li key={version.version} className="grid grid-cols-[34px_36px_1fr] items-baseline gap-1.5 py-0.5 text-2 text-ink-2">
          <b className="brand-type text-2 font-bold text-ink">v{version.version}</b>
          <span className="brand-type text-1 text-ink-3">{version.at}</span>
          <span className="min-w-0">
            {version.note}
            {byVersion.get(version.version) ? (
              <span className="ml-1.5 text-1 text-ink-3">· 在用 {byVersion.get(version.version)}</span>
            ) : null}
          </span>
        </li>
      ))}
    </ul>
  );
}

function Overview({ flow, preview, readOnly, instance, onPatchFlowName }: {
  flow: Flow;
  preview: boolean;
  readOnly: boolean;
  instance: FlowInstance | null;
  onPatchFlowName: (name: string) => void;
}) {
  const locked = preview || readOnly;
  return (
    <div>
      <div className="flex items-center gap-1">
        <span className="text-1 text-ink-3">流程</span>
        <span className="ml-auto rounded-badge border border-line-2 px-1 brand-type text-1 text-ink-2">
          {versionOf(flow)}
        </span>
      </div>
      <input
        className="-mx-1 mt-1 w-full rounded-btn border border-transparent bg-transparent px-1 py-0.5 text-5 font-semibold text-ink outline-none hover:border-line-2 focus:border-run focus:bg-raised disabled:cursor-not-allowed"
        value={flow.name}
        aria-label="流程名"
        disabled={locked}
        onChange={(event) => onPatchFlowName(event.target.value)}
      />
      <p className="mt-2 text-2 text-ink-3">{flow.source}</p>

      {instance ? (
        <div className="mt-3 rounded-card border border-line bg-pane px-2.5 py-2">
          <div className="flex items-center gap-1.5">
            <span className={cn('size-1.5 rounded-full', instance.state === 'run' ? 'bg-run' : instance.state === 'wait' ? 'bg-wait' : 'bg-done')} />
            <span className="text-2 font-medium text-ink">{instance.name}</span>
            <span className="ml-auto rounded-badge border border-line-2 px-1 brand-type text-1 text-ink-2">v{instance.version}</span>
          </div>
          <div className="mt-1 text-2 text-ink-2">
            {instance.stateText}
            {' · ' + (instance.project ? instance.project.name : '个人')}
          </div>
        </div>
      ) : null}

      {preview ? (
        <div className="mt-3 rounded-card border border-run/40 bg-run/[0.06] px-2.5 py-2 text-2 text-ink-2">
          正在看修改提议：绿 = 新加，红 = 去掉，蓝 = 改了。接受或不要之后再改。
        </div>
      ) : readOnly ? (
        <div className="mt-3 rounded-card border border-line bg-pane px-2.5 py-2 text-2 text-ink-2">
          这个流程现在只读；回到「流程」或恢复后再改。
        </div>
      ) : (
        <div className="mt-3 space-y-1 text-2 text-ink-2">
          <p>拖零件到线上，能放的位置会亮；点一站改它，也可以指着一站跟 Kind 说。</p>
          <p>保存时先检查：有要补的就存不了，每条都有一键补法。</p>
        </div>
      )}

      <div className={labelBase}>版本</div>
      <VersionList flow={flow} />
      <div className="mt-3 text-1 leading-4 text-ink-3">
        {inUse(flow)} 个实例在用 · 版本固定，要换新版让 Kind 来换
      </div>
    </div>
  );
}

function DiffDetail({ flow, node }: { flow: Flow; node: FlowNode }) {
  const nameOf = useWhoName();
  // 谁来做、门里的人记的是 id，前后都照团队现在的名字写
  const shown = (key: string, value: unknown) => showValue((key === 'who' || key === 'members') && Array.isArray(value) ? value.map((id) => nameOf(String(id))) : value);
  const diff = node.diff;
  const shared = isShared(flow, node);
  return (
    <div>
      <div className="flex items-center gap-1">
        <span className="text-1 text-ink-3">{NODE_KIND_LABEL[node.kind]}{shared ? '  多条线共用' : ''}</span>
        <span className="ml-auto text-1 text-ink-3">只读</span>
      </div>
      <div className="mt-1 text-5 font-semibold text-ink">{node.name}</div>
      {diff === 'add' ? (
        <div className="mt-2 rounded-card border border-done/40 bg-done/[0.06] px-2.5 py-2 text-2 text-ink-2">
          <b className="text-done">新加的一站</b>
        </div>
      ) : null}
      {diff === 'del' ? (
        <div className="mt-2 rounded-card border border-fail/40 bg-fail/[0.06] px-2.5 py-2 text-2 text-ink-2">
          <b className="text-fail">这一站会去掉</b>，前后两站直接接上。
        </div>
      ) : null}
      {diff === 'chg' ? (
        <div className="mt-2 rounded-card border border-run/40 bg-run/[0.06] px-2.5 py-2 text-2">
          <b className="text-run">改了这些</b>
          <dl className="mt-1 grid grid-cols-[44px_1fr] gap-x-2 gap-y-1 text-2">
            {Object.entries(node.diffOld ?? {}).map(([key, oldValue]) => {
              let next: unknown = '';
              if (key === 'name') next = node.name;
              else if (key === 'who') next = node.who ?? [];
              else if (key === 'give') next = node.give ?? '';
              else if (key === 'recv') next = node.recv ?? '';
              else if (key === 'dod') next = node.dod ?? [];
              else if (key === 'rhythm') next = node.rhythm ?? '';
              else if (key === 'members') next = node.members ?? [];
              else if (key === 'rule') next = node.rule ?? '';
              else if (key === 'fail') next = node.fail ?? '';
              else if (key === 'loop') next = node.loop ?? null;
              else if (key === 'user') next = node.user ?? false;
              else next = '';
              return (
                <div key={key} className="contents">
                  <dt className="text-ink-3">{DIFF_FIELD_LABEL[key] ?? key}</dt>
                  <dd className="min-w-0 text-ink-2">
                    <s className="text-fail">{shown(key, oldValue)}</s>
                    <br />
                    <span className="text-run">{shown(key, next)}</span>
                  </dd>
                </div>
              );
            })}
          </dl>
        </div>
      ) : null}

      <div className={labelBase}>交接</div>
      <dl className="grid grid-cols-[34px_1fr] gap-x-2 gap-y-1 text-2">
        <dt className="text-ink-3">收到</dt>
        <dd className="text-ink-2">{node.recv || '（空）'}</dd>
        <dt className="text-ink-3">交出</dt>
        <dd className="text-ink-2">{node.give || '（空）'}</dd>
      </dl>
      {node.dod?.length ? (
        <>
          <div className={labelBase}>完成标准</div>
          <ul className="space-y-0.5 text-2 text-ink-2">
            {node.dod.map((item) => (
              <li key={item.text}>{item.text}</li>
            ))}
          </ul>
        </>
      ) : null}
      <p className="mt-4 text-1 text-ink-3">看修改时不能编辑；接受或不要之后再改。</p>
    </div>
  );
}

export function FlowInspector(props: FlowInspectorProps) {
  const { flow, selectedIds, preview, readOnly, archived, instance } = props;
  let body: ReactNode;

  if (!selectedIds.length) {
    body = (
      <Overview
        flow={flow}
        preview={preview}
        readOnly={readOnly}
        instance={instance}
        onPatchFlowName={props.onPatchFlowName}
      />
    );
  } else if (selectedIds.length > 1) {
    const selected = selectedIds
      .map((id) => flow.nodes.find((node) => node.id === id))
      .filter((node): node is FlowNode => Boolean(node));
    body = (
      <div>
        <div className="flex items-center gap-1">
          <span className="text-1 text-ink-3">已选 {selected.length} 个</span>
          <button
            type="button"
            onClick={props.onClose}
            className="ml-auto grid size-6 place-items-center rounded-btn text-ink-3 hover:bg-hover hover:text-ink"
            aria-label="取消选择"
          >
            <X className="size-4" />
          </button>
        </div>
        <div className="mt-2 text-5 font-semibold text-ink">框选的站</div>
        <ul className="mt-2 space-y-1 text-2 text-ink-2">
          {selected.map((node) => (
            <li key={node.id}>
              <button
                type="button"
                onClick={() => props.onSelect(node.id)}
                className="flex w-full items-center gap-1.5 rounded-btn px-1 py-0.5 text-left hover:bg-hover"
              >
                <span className="size-1.5 rounded-full bg-ink-3" />
                {node.name}
                <span className="ml-auto text-1 text-ink-3">{NODE_KIND_LABEL[node.kind]}</span>
              </button>
            </li>
          ))}
        </ul>
        {!readOnly && !preview ? (
          <button
            type="button"
            onClick={() => props.onDeleteNodes(selected.map((node) => node.id))}
            className="mt-4 rounded-btn px-1 py-1 text-2 text-fail hover:bg-fail/10"
          >
            删掉选中的站
          </button>
        ) : null}
        <p className="mt-3 text-1 text-ink-3">框选用于批量删；点单个站可以改表单。</p>
      </div>
    );
  } else {
    const node = flow.nodes.find((item) => item.id === selectedIds[0]);
    if (!node) {
      body = (
        <Overview
          flow={flow}
          preview={preview}
          readOnly={readOnly}
          instance={instance}
          onPatchFlowName={props.onPatchFlowName}
        />
      );
    } else if (preview) {
      body = <DiffDetail flow={flow} node={node} />;
    } else {
      body = (
        <FlowStepPanel
          key={node.id}
          flow={flow}
          node={node}
          readOnly={readOnly}
          archived={archived}
          onPointToKind={props.onPointToKind}
          onClose={props.onClose}
          onSetNodeKind={props.onSetNodeKind}
          onDeleteNode={props.onDeleteNode}
          nextRuns={props.nextRuns[node.id]}
          onEdit={(fn, typing) =>
            props.onEditFlow((next) => {
              const target = next.nodes.find((item) => item.id === node.id);
              if (target) fn(next, target);
            }, typing)
          }
        />
      );
    }
  }

  return (
    <aside className="flex h-full min-h-0 w-[360px] shrink-0 flex-col border-l border-line bg-content" aria-live="polite">
      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-3">{body}</div>
      <div className="shrink-0 border-t border-line px-4 py-2 text-1 text-ink-3">
        <span className="inline-flex items-center gap-1">
          <ChevronDown className="size-3" />
          {preview ? '看修改时只读' : readOnly ? (archived ? '已归档只读' : '实例态只读') : '点站改它 · 空白处取消'}
        </span>
      </div>
    </aside>
  );
}

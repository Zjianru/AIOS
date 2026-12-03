/**
 * 流程页（侧栏「流程」）：#flow 是列表，#flow:<id> 是编辑器。
 *
 * - 流程是一类事固定怎么做：几步、谁做哪一步、哪里设门、什么时候开一轮。
 * - 列表一张卡一个流程：能做成哪几件事、怎么接力（右边一张小线路图）、零件、角色、在跑和用过。
 * - 列表只读 flow-read 一份事实；能做成的事和检查由内核算，页面只排版。
 */

import { useEffect, useMemo, useState } from 'react';
import { ChevronRight, Plus, X } from 'lucide-react';
import { go } from '@/app/navigate';
import { PageKind } from '@/components/kind/PageKind';
import { ImportMark, ShareButtons, ShareDialogs, type ShareItem } from '@/components/share/ShareDialogs';
import { mountShareLive } from '@/components/share/shareStore';
import { useRouteStore } from '@/app/routeStore';
import { mountTeamLive, useTeamStore } from '@/pages/team/teamStore';
import type { FlowListView } from '@/data/generated/FlowListView';
import { useProjectStore } from '@/pages/project/projectStore';
import type { Flow, FlowNodeKind, FlowValue } from './flowTypes';
import { mountFlowsLive, useFlowStore } from './flowStore';
import { FlowEditor } from './FlowEditor';
import { NewFlowDialog } from './FlowDialogs';
import { ValueMap, ValueRows } from './FlowValues';
import { PartPeople } from './PartCard';
import { PARTS, rolesOf } from './parts';

const SHOWN_PARTS: FlowNodeKind[] = ['station', 'stack', 'gate', 'pool', 'join'];

function flowOf(row: FlowListView): Flow {
  return {
    id: row.id,
    name: row.name,
    version: row.version,
    draft: row.draft,
    archived: row.archived,
    source: row.source,
    used: row.used,
    lines: row.graph.lines,
    nodes: row.graph.nodes as Flow['nodes'],
    edges: row.graph.edges as Flow['edges'],
    versions: [],
    instances: [],
  };
}

function FlowRow({
  row,
  names,
  onOpen,
}: {
  row: FlowListView;
  names: Map<string, string>;
  onOpen: () => void;
}) {
  const flow = useMemo(() => flowOf(row), [row]);
  const counts = SHOWN_PARTS.map((kind) => ({ kind, n: flow.nodes.filter((node) => node.kind === kind).length })).filter((item) => item.n);
  const roles = rolesOf(flow).map((id) => names.get(id) ?? id);
  return (
    <button
      type="button"
      onClick={onOpen}
      className="group block w-full rounded-card border border-line bg-pane/40 px-4 pb-3 pt-3 text-left transition-colors hover:border-line-2 hover:bg-hover/60"
      data-kind="flow-row"
      data-flow-id={row.id}
    >
      <div className="flex min-w-0 items-center gap-2">
        <span className="truncate text-4 font-semibold text-ink">{row.name}</span>
        <span className="brand-type shrink-0 rounded-badge border border-line px-1 text-1 text-ink-3">
          {row.draft ? '草稿' : 'v' + row.version}
        </span>
        {row.archived ? <span className="shrink-0 rounded-badge border border-dashed border-line-2 px-1 text-1 text-ink-3">已归档</span> : null}
        <span className="min-w-0 truncate text-1 text-ink-3">{row.source}</span>
        <ImportMark kind="flow" id={row.id} />
        <span className="ml-auto flex shrink-0 items-center gap-3">
          <PartPeople people={roles} max={5} />
          <span className="text-right text-1 leading-4 text-ink-3">
            {row.running ? (
              <>
                在跑 <b className="brand-type font-semibold text-ink">{row.running}</b> 轮
              </>
            ) : (
              '没有在跑'
            )}
            <br />
            用过 {row.used} 次
          </span>
          <ChevronRight className="size-3.5 text-ink-3 transition-transform group-hover:translate-x-0.5" />
        </span>
      </div>
      <div className="mt-2.5 flex min-w-0 items-center gap-6">
        <div className="min-w-0 flex-1">
          <div className="mb-1 text-1 text-ink-3">
            能做成 <span className="brand-type font-semibold text-ink-2">{row.values.length}</span> 件事
          </div>
          <ValueRows values={row.values as unknown as FlowValue[]} />
        </div>
        <ValueMap flow={flow} values={row.values as unknown as FlowValue[]} />
      </div>
      <div className="mt-2.5 flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 border-t border-line pt-2 text-1 text-ink-3">
        {counts.map(({ kind, n }) => {
          const Icon = PARTS[kind].icon;
          return (
            <span key={kind} className="inline-flex items-center gap-1" title={PARTS[kind].one}>
              <Icon className="size-3" />
              {PARTS[kind].name}
              {n > 1 ? <span className="brand-type">×{n}</span> : null}
            </span>
          );
        })}
        {!counts.length ? <span>还没有步骤</span> : null}
      </div>
    </button>
  );
}

function FlowList() {
  const rows = useFlowStore((state) => state.flows);
  const loading = useFlowStore((state) => state.loading);
  const error = useFlowStore((state) => state.error);
  const people = useTeamStore((state) => state.people);
  const [newOpen, setNewOpen] = useState(false);
  const names = useMemo(() => new Map((people ?? []).map((person) => [person.id, person.name])), [people]);
  // 项目页右栏点「用到的流程」带 ?p=<项目 id>，只看用在这个项目上的流程。
  const filterId = useRouteStore((state) => state.route.query.get('p') ?? '');
  const projects = useProjectStore((state) => state.projects);
  const refreshProjects = useProjectStore((state) => state.refresh);
  useEffect(() => {
    if (filterId && projects === null) void refreshProjects();
  }, [filterId, projects, refreshProjects]);
  const filterName = filterId
    ? ((projects ?? []).find((project) => project.id === filterId)?.name ?? filterId)
    : '';
  const shown = useMemo(
    () => (rows ?? []).filter((row) => !filterId || row.projectIds.includes(filterId)),
    [rows, filterId],
  );
  const emptyText = filterId ? '还没有流程用在这个项目上。' : '还没有流程。';
  const shareItems = useMemo<ShareItem[]>(() =>
    (rows ?? []).map((row) => {
      const brings: string[] = [];
      for (const node of row.graph.nodes) {
        for (const who of [...(node.who ?? []), ...(node.members ?? [])]) {
          const label = '角色 · ' + (names.get(who) ?? who);
          if (!brings.includes(label)) brings.push(label);
        }
        for (const skill of node.skills ?? []) {
          const label = '技能 · ' + skill;
          if (!brings.includes(label)) brings.push(label);
        }
      }
      return {
        id: row.id,
        kind: 'flow' as const,
        name: row.name,
        version: String(row.version),
        brings,
        needs: [],
        knowledge: [],
      };
    }),
  [rows, names]);

  return (
    <div className="h-full overflow-y-auto" data-page="flows">
      <div className="mx-auto w-full max-w-[1000px] px-10 py-8">
        <div className="flex items-center gap-3">
          <h1 className="text-6 font-medium leading-8 text-ink">流程</h1>
          <ShareButtons kind="flow" items={shareItems} />
          <button
            type="button"
            data-kind="flow-new"
            onClick={() => setNewOpen(true)}
            className="ml-auto inline-flex h-7 items-center gap-1 rounded-btn border border-line-2 px-2.5 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink"
          >
            <Plus className="size-3.5" />
            新建流程
          </button>
        </div>
        <p className="mt-2 max-w-[640px] text-3 leading-5 text-ink-2">
          一类事固定怎么做：几步、谁做哪一步、哪里设门、什么时候开一轮。用到一个项目上，每一步变成台账里的任务，在工作页的看板、任务图、日历里看。
        </p>
        <p className="mt-1 text-2 text-ink-3">自己拖、让 Kind 生成、从做过的任务沉淀，或者导入别人发来的文件，都进编辑器、存成版本。</p>
        {filterId ? (
          <div className="mt-3 flex items-center gap-2" data-kind="flow-filter">
            <span className="inline-flex items-center gap-1 rounded-badge border border-line bg-hover px-2 py-1 text-1 text-ink-2">
              只看：项目「{filterName}」
              <button
                type="button"
                data-action="flow-filter-clear"
                title="看全部"
                onClick={() => go('flow')}
                className="rounded-full p-[1px] text-ink-3 transition-colors hover:bg-active hover:text-ink"
              >
                <X className="size-3" />
              </button>
            </span>
          </div>
        ) : null}
        {error ? <p className="mt-4 text-2 text-fail">{error}</p> : null}
        <div className="mt-5 flex flex-col gap-3">
          {shown.map((row) => (
            <FlowRow key={row.id} row={row} names={names} onOpen={() => go('flow:' + row.id)} />
          ))}
          {rows && !shown.length ? (
            <div className="rounded-card border border-line px-4 py-6 text-center" data-kind="flow-empty">
              <p className="text-3 text-ink-2">{emptyText}</p>
              <p className="mt-1 text-2 text-ink-3">
                {filterId
                  ? '把这个流程用到这个项目上，它会出现在这里。'
                  : '点「新建流程」从一张空图开始；也可以跟 Kind 说要一类事怎么做。'}
              </p>
              <button type="button" className="mt-3 text-2 font-semibold text-run hover:underline" onClick={() => setNewOpen(true)}>
                新建流程
              </button>
            </div>
          ) : null}
          {!rows && loading ? <div className="py-6 text-center text-2 text-ink-3">正在取流程…</div> : null}
        </div>
      </div>
      <NewFlowDialog
        open={newOpen}
        onOpenChange={setNewOpen}
        onCreated={(flowId) => {
          void useFlowStore.getState().refresh();
          go('flow:' + flowId);
        }}
      />
      <PageKind page={{ path: 'flow', where: '流程', group: 'flow' }} />
      <ShareDialogs />
    </div>
  );
}

export function FlowsScene() {
  const route = useRouteStore((state) => state.route);
  useEffect(() => mountFlowsLive(route.id || null), [route.id]);
  useEffect(() => mountTeamLive(), []);
  useEffect(() => mountShareLive(), []);
  if (route.id) return <FlowEditor key={route.id} flowId={route.id} />;
  return <FlowList />;
}

/**
 * 团队页：名册按常驻 / 项目专属 / 停用分组。
 *
 * 名册只读 useTeamStore 的一份角色事实；?p=<项目> 只看该项目专属，带一个可回全部的
 * 「只看」签。工作列和最近交付在派活接上之前是空着（.2 接任务事实）。
 * 行现在不是按钮：员工档案六页在 .3，没接的入口不做可点的样子。
 */

import { useEffect, useMemo, useState } from 'react';
import { Plus, Sparkles, X } from 'lucide-react';
import { go } from '@/app/navigate';
import { useRouteStore } from '@/app/routeStore';
import { PageKind } from '@/components/kind/PageKind';
import { useProjectStore } from '@/pages/project/projectStore';
import type { TeamPersonView } from '@/data/generated/TeamPersonView';
import { cn } from '@/lib/utils';
import { mountTeamLive, useTeamStore } from './teamStore';
import { NewRoleDialog } from './NewRoleDialog';

const GROUP_LABEL = {
  resident: '常驻',
  project: '项目专属',
  disabled: '停用了',
} as const;

type GroupKey = keyof typeof GROUP_LABEL;

function groupOf(person: TeamPersonView): GroupKey {
  if (person.status === 'disabled') return 'disabled';
  return person.projectId ? 'project' : 'resident';
}

function avatarLetter(name: string): string {
  return name.trim().slice(0, 1).toUpperCase() || '?';
}

/** 最近交付的日期：原型只写「11 月 26 日」。 */
function recentDay(ms: number): string {
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) return '';
  return date.getMonth() + 1 + ' 月 ' + date.getDate() + ' 日';
}

function PersonRow({ person }: { person: TeamPersonView }) {
  const disabled = person.status === 'disabled';
  const skills = person.skills.slice(0, 3);
  const extra = person.skills.length - skills.length;
  return (
    <div
      data-kind="team-row"
      data-role-id={person.id}
      data-state={person.status}
      className={cn(
        'flex items-center gap-3 border-b border-line px-4 py-3 last:border-b-0',
        disabled && 'opacity-55',
      )}
    >
      <span
        data-kind="team-avatar"
        className="grid size-8 shrink-0 place-items-center rounded-full text-2 font-medium text-white"
        style={{ backgroundColor: person.color || 'var(--ink-3)' }}
      >
        {avatarLetter(person.name)}
      </span>
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-2">
          <span data-kind="team-name" className="truncate text-3 text-ink">
            {person.name}
          </span>
          {person.projectName ? (
            <span className="shrink-0 rounded-badge border border-line px-1 py-[1px] text-1 text-ink-3">
              {person.projectName}
            </span>
          ) : null}
          {disabled ? (
            <span className="shrink-0 rounded-badge border border-line px-1 py-[1px] text-1 text-ink-3">
              停用了
            </span>
          ) : null}
        </div>
        <div data-kind="team-summary" className="mt-0.5 truncate text-2 text-ink-2">
          {person.summary || '还没写一句话'}
        </div>
        <div className="mt-1 flex flex-wrap items-center gap-1.5">
          {skills.map((skill) => (
            <span
              key={person.id + '-' + skill}
              data-kind="team-skill"
              className="rounded-badge border border-line px-1.5 py-[1px] text-1 text-ink-3"
            >
              {skill}
            </span>
          ))}
          {extra > 0 ? (
            <span className="text-1 text-ink-3" data-kind="team-skill-more">
              +{extra}
            </span>
          ) : null}
          {skills.length === 0 ? <span className="text-1 text-ink-3">还没配技能</span> : null}
        </div>
      </div>
      <div className="w-[220px] shrink-0 text-right text-2 text-ink-3">
        <div data-kind="team-work" className="truncate">
          {disabled ? '停用了' : person.workingTask ? '在做 · ' + person.workingTask : '空着'}
        </div>
        <div data-kind="team-recent" className="mt-0.5 text-1">
          {person.recent
            ? person.recent.word +
              (recentDay(person.recent.at) ? ' · ' + recentDay(person.recent.at) : '')
            : '还没交过东西'}
        </div>
      </div>
    </div>
  );
}

function Group({ label, people }: { label: string; people: TeamPersonView[] }) {
  if (people.length === 0) return null;
  return (
    <section className="mt-4" data-kind="team-group" data-group={label}>
      <h2 className="flex items-center gap-2 text-2 font-medium text-ink">
        {label}
        <span className="brand-type text-1 font-normal text-ink-3">{people.length}</span>
      </h2>
      <div className="mt-1.5 overflow-hidden rounded-card border border-line bg-pane/40">
        {people.map((person) => (
          <PersonRow key={person.id} person={person} />
        ))}
      </div>
    </section>
  );
}

export function TeamScene() {
  const people = useTeamStore((state) => state.people);
  const loading = useTeamStore((state) => state.loading);
  const error = useTeamStore((state) => state.error);
  const route = useRouteStore((state) => state.route);
  const projects = useProjectStore((state) => state.projects);
  const [newRoleOpen, setNewRoleOpen] = useState(false);
  const [kindOpen, setKindOpen] = useState(false);

  useEffect(() => mountTeamLive(), []);

  const filterId = route.query.get('p') ?? '';
  const filterProject = filterId
    ? (projects ?? []).find((project) => project.id === filterId)
    : undefined;
  const filterName = filterProject?.name ?? (filterId || null);

  const filtered = useMemo(() => {
    if (!people) return null;
    return filterId ? people.filter((person) => person.projectId === filterId) : people;
  }, [people, filterId]);

  const groups = useMemo(() => {
    const out: Record<GroupKey, TeamPersonView[]> = {
      resident: [],
      project: [],
      disabled: [],
    };
    for (const person of filtered ?? []) out[groupOf(person)].push(person);
    return out;
  }, [filtered]);

  // M 是「在做事」，不是「在职」：.1 还没有派活，所有角色都是 0。
  const working = (filtered ?? []).filter((person) => person.working).length;
  const total = filtered?.length ?? 0;

  return (
    <div className="h-full overflow-y-auto" data-kind="team-page">
      <div className="mx-auto w-full max-w-[1000px] px-10 py-8">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <h1 className="text-6 font-medium leading-8 text-ink">团队</h1>
            <p data-kind="team-count" className="mt-1 text-2 text-ink-2">
              {people ? total + ' 个人，' + working + ' 个在做事' : loading ? '正在读名册…' : ' '}
            </p>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              data-kind="team-kind"
              onClick={() => setKindOpen(true)}
              className="inline-flex items-center gap-1.5 rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 transition-colors hover:bg-hover"
            >
              <Sparkles className="size-3.5" />
              Kind
            </button>
            <button
              type="button"
              data-kind="new-role"
              onClick={() => setNewRoleOpen(true)}
              className="inline-flex items-center gap-1 rounded-btn bg-ink px-3 py-1.5 text-2 text-content transition-opacity hover:opacity-90"
            >
              <Plus className="size-3.5" />
              新建角色
            </button>
          </div>
        </div>

        {filterId ? (
          <div className="mt-3 flex items-center gap-2" data-kind="team-filter">
            <span className="inline-flex items-center gap-1 rounded-badge border border-line bg-hover px-2 py-1 text-1 text-ink-2">
              只看：项目「{filterName}」
              <button
                type="button"
                data-action="team-filter-clear"
                title="看全部"
                onClick={() => go('team')}
                className="rounded-full p-[1px] text-ink-3 transition-colors hover:bg-active hover:text-ink"
              >
                <X className="size-3" />
              </button>
            </span>
          </div>
        ) : null}

        {error ? (
          <p data-kind="team-error" className="mt-4 text-2 text-fail">
            名册没读出来：{error}
          </p>
        ) : null}

        {!people && !error ? (
          <p className="mt-6 text-2 text-ink-3">正在读名册…</p>
        ) : null}

        {people && people.length === 0 ? (
          <div
            data-kind="team-empty"
            className="mt-6 rounded-card border border-dashed border-line-2 px-6 py-10 text-center"
          >
            <p className="text-3 text-ink">还没有人。</p>
            <p className="mx-auto mt-1 max-w-[420px] text-2 leading-5 text-ink-3">
              说一句你想要什么样的人，Kind 起草档案；你点头入职，人才会进名册。
            </p>
            <button
              type="button"
              onClick={() => setNewRoleOpen(true)}
              className="mt-4 rounded-btn bg-ink px-3 py-1.5 text-2 text-content transition-opacity hover:opacity-90"
            >
              新建角色
            </button>
          </div>
        ) : null}

        {filtered && filtered.length === 0 && people && people.length > 0 ? (
          <div data-kind="team-filter-empty" className="mt-6 rounded-card border border-dashed border-line-2 px-6 py-8 text-center">
            <p className="text-3 text-ink">这个项目还没有自己的角色。</p>
            <p className="mt-1 text-2 text-ink-3">
              名册里的常驻角色不算项目专属；给项目招一个，或回去看全部。
            </p>
            <div className="mt-4 flex items-center justify-center gap-2">
              <button
                type="button"
                onClick={() => setNewRoleOpen(true)}
                className="rounded-btn bg-ink px-3 py-1.5 text-2 text-content transition-opacity hover:opacity-90"
              >
                新建角色
              </button>
              <button
                type="button"
                onClick={() => go('team')}
                className="rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 transition-colors hover:bg-hover"
              >
                看全部
              </button>
            </div>
          </div>
        ) : null}

        {filtered && filtered.length > 0 ? (
          <>
            <Group label={GROUP_LABEL.resident} people={groups.resident} />
            <Group label={GROUP_LABEL.project} people={groups.project} />
            <Group label={GROUP_LABEL.disabled} people={groups.disabled} />
          </>
        ) : null}
      </div>

      <NewRoleDialog
        open={newRoleOpen}
        onOpenChange={setNewRoleOpen}
        defaultProjectId={filterProject ? filterProject.id : null}
      />
      <PageKind
        page={{ path: 'team', where: '团队', group: 'team' }}
        open={kindOpen}
        onOpenChange={setKindOpen}
        trigger={false}
      />
    </div>
  );
}

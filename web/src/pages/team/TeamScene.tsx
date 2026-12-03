/**
 * 团队页：一张名册，点一行进员工档案。
 *
 * 名册只读 useTeamStore 的一份角色事实；?p=<项目> 只看该项目专属，带一个可回全部的
 * 「只看」签。行照原型五列：头像 / 名字和职责 / 在不在做事和技能前三 / 最近交了什么
 * （结果词、时间）/ 悬停箭头。停用了的整行变淡。
 */

import { useEffect, useMemo, useState } from 'react';
import { ChevronRight, Plus, Sparkles, Users, X } from 'lucide-react';
import { go } from '@/app/navigate';
import { useRouteStore } from '@/app/routeStore';
import { PageKind } from '@/components/kind/PageKind';
import { ImportMark, ShareButtons, ShareDialogs, type ShareItem } from '@/components/share/ShareDialogs';
import { mountShareLive } from '@/components/share/shareStore';
import { useProjectStore } from '@/pages/project/projectStore';
import type { TeamPersonView } from '@/data/generated/TeamPersonView';
import { cn } from '@/lib/utils';
import { RoleScene } from './RoleScene';
import { NewRoleDialog } from './NewRoleDialog';
import { Avatar, GateChip, recentDay } from './roleParts';
import { mountTeamLive, useTeamStore } from './teamStore';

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

function PersonRow({ person }: { person: TeamPersonView }) {
  const disabled = person.status === 'disabled';
  const skills = person.skills.slice(0, 3);
  const extra = person.skills.length - skills.length;
  return (
    <button
      type="button"
      data-kind="team-row"
      data-role-id={person.id}
      data-state={person.status}
      onClick={() => go('role:' + person.id)}
      className={cn(
        'group grid w-full grid-cols-[auto_minmax(0,1.4fr)_minmax(0,1fr)_minmax(0,1fr)_auto] items-center gap-4 border-b border-line px-3.5 py-3 text-left transition-colors last:border-b-0 hover:bg-hover/60',
        disabled && 'opacity-55',
      )}
    >
      <Avatar name={person.name} color={person.color} />
      <span className="min-w-0">
        <span className="flex items-baseline gap-2">
          <b data-kind="team-name" className="shrink-0 text-3 font-medium text-ink">
            {person.name}
          </b>
          <ImportMark kind="role" id={person.id} />
          {person.projectName || person.projectId ? (
            <span className="truncate text-1 text-ink-3">
              {person.projectName || person.projectId}
            </span>
          ) : null}
        </span>
        <span data-kind="team-summary" className="mt-0.5 block truncate text-2 leading-5 text-ink-2">
          {person.summary || '还没写一句话'}
        </span>
      </span>
      <span className="flex min-w-0 flex-col gap-1">
        <span data-kind="team-work" className="inline-flex min-w-0 items-center gap-1.5 text-1">
          {disabled ? (
            <span className="text-ink-3">停用了</span>
          ) : person.workingTask ? (
            <span className="inline-flex min-w-0 items-center gap-1.5 text-run">
              <i className="size-1.5 shrink-0 animate-pulse rounded-full bg-run" />
              <span className="truncate">在做 · {person.workingTask}</span>
            </span>
          ) : (
            <span className="inline-flex items-center gap-1.5 text-ink-3">
              <i className="size-1.5 rounded-full bg-ink-3/50" />
              空着
            </span>
          )}
        </span>
        <span className="flex min-w-0 gap-1 overflow-hidden" data-kind="team-skills">
          {skills.map((skill) => (
            <span
              key={person.id + '-' + skill}
              data-kind="team-skill"
              className="shrink-0 rounded-btn border border-line px-1.5 text-1 leading-5 text-ink-3"
            >
              {skill}
            </span>
          ))}
          {extra > 0 ? (
            <span className="shrink-0 text-1 leading-5 text-ink-3" data-kind="team-skill-more">
              +{extra}
            </span>
          ) : null}
        </span>
      </span>
      <span className="flex min-w-0 flex-col items-start gap-1">
        {person.recent ? (
          <>
            <span data-kind="team-recent" className="max-w-full truncate text-2 text-ink-2">
              交了 {person.recent.summary || person.recent.title}
            </span>
            <span className="flex items-center gap-1.5 text-1 text-ink-3">
              <GateChip word={person.recent.word} />
              {recentDay(person.recent.at)}
            </span>
          </>
        ) : (
          <span data-kind="team-recent" className="text-1 text-ink-3">
            还没交过东西
          </span>
        )}
      </span>
      <ChevronRight className="size-4 text-ink-3 opacity-0 transition-opacity group-hover:opacity-100" />
    </button>
  );
}

function Group({ label, people }: { label: string; people: TeamPersonView[] }) {
  if (people.length === 0) return null;
  return (
    <section className="mt-6" data-kind="team-group" data-group={label}>
      <h2 className="mb-2 flex items-center gap-2 text-2 text-ink-3">
        {label}
        <span className="brand-type">{people.length}</span>
      </h2>
      <div className="overflow-hidden rounded-card border border-line bg-pane/30">
        {people.map((person) => (
          <PersonRow key={person.id} person={person} />
        ))}
      </div>
    </section>
  );
}

function Roster() {
  const people = useTeamStore((state) => state.people);
  const error = useTeamStore((state) => state.error);
  const route = useRouteStore((state) => state.route);
  const projects = useProjectStore((state) => state.projects);
  const [newRoleOpen, setNewRoleOpen] = useState(false);
  const [kindOpen, setKindOpen] = useState(false);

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

  const working = (filtered ?? []).filter((person) => person.working).length;
  // 页头「N 个人」和原型一样只数没停用的；停用了的仍在「停用了」组里。
  const total = (filtered ?? []).filter((person) => person.status !== 'disabled').length;
  const listed = filtered?.length ?? 0;
  const residents = (people ?? []).filter((person) => !person.projectId && person.status !== 'disabled');
  const shareItems = useMemo<ShareItem[]>(() =>
    (people ?? []).map((person) => ({
      id: person.id,
      kind: 'role',
      name: person.name,
      version: String(person.currentVersion),
      brings: person.skills,
      needs: [],
      knowledge: person.knowledge ?? [],
    })),
  [people]);

  return (
    <div className="h-full overflow-y-auto" data-kind="team-page">
      <div className="mx-auto w-full max-w-[1040px] px-10 py-8">
        <div className="flex flex-wrap items-center gap-x-2 gap-y-2">
          <h1 className="min-w-0 flex-1 text-6 font-medium leading-8 text-ink">团队</h1>
          <ShareButtons kind="role" items={shareItems} />
          <button
            type="button"
            data-kind="team-kind"
            onClick={() => setKindOpen(true)}
            className="inline-flex items-center gap-1.5 rounded-btn border border-line-2 px-3 py-1 text-2 text-ink-2 transition-colors hover:bg-hover"
          >
            <Sparkles className="size-3.5" />
            Kind
          </button>
          <button
            type="button"
            data-kind="new-role"
            onClick={() => setNewRoleOpen(true)}
            className="inline-flex shrink-0 items-center gap-1 rounded-btn bg-ink px-2.5 py-1 text-2 text-content transition-opacity hover:opacity-90"
          >
            <Plus className="size-3.5" />
            新建角色
          </button>
        </div>

        {listed > 0 ? (
          <p data-kind="team-count" className="mt-1 text-3 leading-5 text-ink-2">
            {total} 个人，<span className="text-run">{working} 个在做事</span>。点一个人看它的档案：怎么干活、带着什么、做过什么。
          </p>
        ) : null}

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

        {!people && !error ? <p className="mt-6 text-2 text-ink-3">正在读名册…</p> : null}

        {people && people.length === 0 ? (
          <div
            data-kind="team-empty"
            className="mt-6 rounded-card border border-dashed border-line-2 px-6 py-10 text-center"
          >
            <Users className="mx-auto size-5 text-ink-3" />
            <p className="mt-2 text-3 text-ink">还没有人。</p>
            <p className="mx-auto mt-1 max-w-[420px] text-2 leading-5 text-ink-3">
              说一句要什么样的人，Kind 起草档案；你看过点「入职」，它才进名册。
            </p>
            <button
              type="button"
              onClick={() => setNewRoleOpen(true)}
              className="mt-4 inline-flex items-center gap-1 rounded-btn bg-ink px-2.5 py-1 text-2 text-content transition-opacity hover:opacity-90"
            >
              <Plus className="size-3.5" />
              新建角色
            </button>
          </div>
        ) : null}

        {filterId && filtered && people && people.length > 0 && filtered.length === 0 ? (
          <>
            <p data-kind="team-filter-empty" className="mt-4 text-2 text-ink-3">
              这个项目没有专属的人。常驻的人都能来这个项目做事。
            </p>
            <p className="mt-1 text-2 text-ink-3" data-kind="team-filter-residents">
              另有 {residents.length} 个常驻的人，哪个项目都能派。
            </p>
          </>
        ) : null}

        {filtered && filtered.length > 0 ? (
          <>
            <Group label={GROUP_LABEL.resident} people={groups.resident} />
            <Group label={GROUP_LABEL.project} people={groups.project} />
            <Group label={GROUP_LABEL.disabled} people={groups.disabled} />
            {filterId ? (
              <p className="mt-4 text-2 text-ink-3" data-kind="team-filter-residents">
                另有 {residents.length} 个常驻的人，哪个项目都能派。
              </p>
            ) : null}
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
      <ShareDialogs />
    </div>
  );
}

export function TeamScene() {
  const route = useRouteStore((state) => state.route);
  useEffect(() => {
    const stopTeam = mountTeamLive();
    const stopShare = mountShareLive();
    return () => {
      stopTeam();
      stopShare();
    };
  }, []);
  if (route.kind === 'role' && route.id) return <RoleScene id={route.id} />;
  return <Roster />;
}

/**
 * 员工档案六页：概况、工作方式、装备、知识、成长与版本、履历。
 *
 * 页面只读 useRoleStore 的一份角色事实（team-read 的 role）；履历/计数/手上的事都是
 * 服务从带角色 id 的任务推的，页面不另存。改档、停用都走 team_revise / team_set_status
 * 登记动作：先出保存卡，点了才写；过期拒绝时卡上说明，草稿留在页面上。
 */

import { useEffect, useState } from 'react';
import {
  ChevronDown,
  ChevronRight,
  MessageCircle,
  Pause,
  Play,
  Plus,
  Send,
  Sparkles,
  TriangleAlert,
} from 'lucide-react';
import { go } from '@/app/navigate';
import { useRouteStore } from '@/app/routeStore';
import { PageKind } from '@/components/kind/PageKind';
import { Switch } from '@/components/ui/switch';
import { useKindStore } from '@/pages/kind/kindStore';
import { rulesRoute } from '@/pages/settings/RulesSettings';
import type { Rule } from '@/data/generated/Rule';
import type { TeamModelView } from '@/data/generated/TeamModelView';
import type { TeamRoleView } from '@/data/generated/TeamRoleView';
import type { TeamVersionView } from '@/data/generated/TeamVersionView';
import { projectList, rulesRead } from '@/data/service';
import type { ProjectView } from '@/data/generated/ProjectView';
import { cn } from '@/lib/utils';
import {
  AssignDialog,
  ModelPicker,
  SaveCard,
  SkillPicker,
  TalkDialog,
  TryAgainDialog,
  statusCardTitle,
} from './RoleDialogs';
import {
  Avatar,
  Busy,
  GateChip,
  HINT,
  PANEL,
  monthDay,
  splitItems,
  tagOf,
  workTime,
} from './roleParts';
import { mountRoleLive, useRoleStore } from './roleStore';
import { useTeamStore } from './teamStore';

const TABS = ['概况', '工作方式', '装备', '知识', '成长与版本', '履历'] as const;
type Tab = (typeof TABS)[number];

const H3 = 'text-3 font-medium text-ink';

interface ProfileDraft {
  name: string;
  color: string;
  summary: string;
  responsible: string;
  how: string;
  selfCheck: string;
  notDo: string;
  skills: string[];
  model: TeamModelView | null;
  writeFiles: boolean;
  runCommands: boolean;
  knowledge: TeamVersionView['knowledge'];
  projectId: string | null;
}

function currentVersion(role: TeamRoleView | null): TeamVersionView | null {
  if (!role || role.versions.length === 0) return null;
  return role.versions[role.versions.length - 1];
}

function profileOf(version: TeamVersionView, role: TeamRoleView): ProfileDraft {
  return {
    name: version.name,
    color: version.color,
    summary: version.summary,
    responsible: version.responsible,
    how: version.how,
    selfCheck: version.selfCheck,
    notDo: version.notDo,
    skills: version.skills,
    model: version.model ?? null,
    writeFiles: version.writeFiles,
    runCommands: version.runCommands,
    knowledge: version.knowledge,
    projectId: role.projectId ?? null,
  };
}

function decidedByLabel(value: string): string {
  if (value === 'kind-approved') return 'Kind 起草，你点头';
  if (value === 'onboarding') return '入职';
  return '你改的';
}

function modelLabel(model: TeamModelView | null): string {
  if (!model) return '跟着 Kind';
  return model.connection + ' · ' + model.model + (model.effort ? ' · 推理 ' + model.effort : '');
}

/** 页面上的自动差异：只说变了什么，不说为什么。 */
function diffOf(before: TeamVersionView, after: ProfileDraft): string {
  const parts: string[] = [];
  if (after.name !== before.name) parts.push('名字改成「' + after.name + '」');
  if (after.summary !== before.summary) parts.push('改了「一句话」');
  if (after.responsible !== before.responsible) parts.push('改了「负责什么」');
  if (after.how !== before.how) parts.push('改了「怎么做」');
  if (after.selfCheck !== before.selfCheck) parts.push('改了「交付前自查」');
  if (after.notDo !== before.notDo) parts.push('改了「不做什么」');
  const addedSkills = after.skills.filter((skill) => !before.skills.includes(skill));
  const removedSkills = before.skills.filter((skill) => !after.skills.includes(skill));
  if (addedSkills.length) parts.push('加了技能' + addedSkills.map((skill) => '「' + skill + '」').join(''));
  if (removedSkills.length) parts.push('去掉了技能' + removedSkills.map((skill) => '「' + skill + '」').join(''));
  const beforeModel = modelLabel(before.model ?? null);
  const afterModel = modelLabel(after.model);
  if (beforeModel !== afterModel) parts.push('模型从「' + beforeModel + '」改成「' + afterModel + '」');
  if (before.writeFiles !== after.writeFiles) parts.push(after.writeFiles ? '打开写文件' : '关上写文件');
  if (before.runCommands !== after.runCommands) parts.push(after.runCommands ? '打开跑命令' : '关上跑命令');
  const beforeKnowledge = before.knowledge.map((item) => item.materialId + ':' + item.mode).join(',');
  const afterKnowledge = after.knowledge.map((item) => item.materialId + ':' + item.mode).join(',');
  if (beforeKnowledge !== afterKnowledge) parts.push('改了资料');
  if (parts.length === 0) parts.push('改档案');
  return parts.join('；');
}

export function RoleScene({ id }: { id: string }) {
  const role = useRoleStore((state) => state.role);
  const loading = useRoleStore((state) => state.loading);
  const loadError = useRoleStore((state) => state.error);
  const route = useRouteStore((state) => state.route);
  const [tab, setTab] = useState<Tab>('概况');
  const [kindOpen, setKindOpen] = useState(false);
  const [assignOpen, setAssignOpen] = useState(false);
  const [talkOpen, setTalkOpen] = useState(false);
  const [tryOpen, setTryOpen] = useState(false);
  const [skillOpen, setSkillOpen] = useState(false);
  const [modelOpen, setModelOpen] = useState(false);
  const [save, setSave] = useState<{
    action: 'team_revise' | 'team_set_status';
    title: string;
    details: Record<string, unknown>;
  } | null>(null);
  const [why, setWhy] = useState('');
  const [rules, setRules] = useState<Rule[]>([]);
  const [projects, setProjects] = useState<ProjectView[]>([]);

  useEffect(() => {
    if (route.kind === 'role') setTab('概况');
  }, [id, route.kind]);

  useEffect(() => mountRoleLive(id), [id]);

  useEffect(() => {
    if (tab !== '装备') return;
    let alive = true;
    void rulesRead()
      .then((response) => {
        if (alive) setRules(response.rules);
      })
      .catch(() => {});
    void projectList()
      .then((response) => {
        if (alive) setProjects(response.projects);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [tab]);

  const current = currentVersion(role);

  const openRevise = (next: ProfileDraft) => {
    if (!role || !current) return;
    const summary = diffOf(current, next);
    const details = {
      requestId: crypto.randomUUID(),
      roleId: role.id,
      expectedVersion: role.currentVersion,
      name: next.name,
      color: next.color,
      summary: next.summary,
      responsible: next.responsible,
      how: next.how,
      selfCheck: next.selfCheck,
      notDo: next.notDo,
      skills: next.skills,
      model: next.model,
      writeFiles: next.writeFiles,
      runCommands: next.runCommands,
      knowledge: next.knowledge,
      projectId: next.projectId,
      changeSummary: summary,
      changeReason: '',
      decidedBy: 'user',
      originalWords: '',
    };
    setWhy('');
    setSave({ action: 'team_revise', title: '改' + next.name + '的档案', details });
  };

  const openStatus = () => {
    if (!role) return;
    const status = role.status === 'disabled' ? 'active' : 'disabled';
    setSave({
      action: 'team_set_status',
      title: statusCardTitle(role.versions[role.versions.length - 1]?.name ?? '它', role.status),
      details: {
        requestId: crypto.randomUUID(),
        roleId: role.id,
        status,
      },
    });
  };

  const reloadDraft = async (): Promise<Record<string, unknown> | null> => {
    if (!role || !save) return null;
    await useRoleStore.getState().refresh(role.id);
    const fresh = useRoleStore.getState().role;
    if (!fresh) return null;
    const nextDetails = {
      ...save.details,
      expectedVersion: fresh.currentVersion,
      requestId: crypto.randomUUID(),
    };
    setSave({ ...save, details: nextDetails });
    return nextDetails;
  };

  if (!role) {
    return (
      <div className="h-full overflow-y-auto" data-kind="role-page">
        <div className="mx-auto w-full max-w-[920px] px-10 py-10 text-3 text-ink-2">
          {loading ? '正在读档案…' : null}
          {loadError ? <p className="text-fail">档案没读出来：{loadError}</p> : null}
          {!loading && !loadError ? (
            <p>
              没有这个人。
              <button type="button" onClick={() => go('team')} className="ml-2 text-ink underline">
                回团队
              </button>
            </p>
          ) : null}
        </div>
      </div>
    );
  }

  const name = current?.name ?? '试岗草稿';
  const carried = current?.knowledge.filter((item) => item.mode === 'carry') ?? [];

  return (
    <div className="h-full overflow-y-auto" data-kind="role-page" data-role-id={role.id} data-role-status={role.status}>
      <div className="mx-auto w-full max-w-[920px] px-10 py-6">
        <header className="flex items-start gap-4">
          <Avatar name={name} color={current?.color} size="lg" />
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-baseline gap-2">
              <h1 data-kind="role-name" className="text-6 font-medium leading-8 text-ink">{name}</h1>
              <span data-kind="role-version" className="brand-type rounded-full border border-line px-2 text-1 leading-5 text-ink-3">
                第 {role.currentVersion} 版
              </span>
            </div>
            <p data-kind="role-summary" className="mt-0.5 text-3 leading-6 text-ink-2">{current?.summary || '还没写一句话'}</p>
            <div className="mt-1 flex flex-wrap items-center gap-3 text-1 text-ink-3">
              <span data-kind="role-joined">{role.joinedAt ? monthDay(role.joinedAt) + '入职' : '还没入职'}</span>
              <span data-kind="role-tag">{tagOf(role)}</span>
              <Busy status={role.status} workingTask={role.active.find((work) => work.word === '在做')?.title} />
            </div>
          </div>
        </header>

        <div className="mt-4 flex flex-wrap items-center gap-2">
          <button
            type="button"
            data-kind="role-assign"
            onClick={() => setAssignOpen(true)}
            className="inline-flex items-center gap-1.5 rounded-btn bg-ink px-3 py-1.5 text-2 text-content hover:opacity-90"
          >
            <Send className="size-3.5" />
            派活给它
          </button>
          <button
            type="button"
            data-kind="role-talk"
            onClick={() => setTalkOpen(true)}
            className="inline-flex items-center gap-1.5 rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 hover:bg-hover hover:text-ink"
          >
            <MessageCircle className="size-3.5" />
            和它聊聊
          </button>
          <button
            type="button"
            data-kind="role-kind-open"
            onClick={() => setKindOpen(true)}
            className="inline-flex items-center gap-1.5 rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 hover:bg-hover hover:text-ink"
          >
            <Sparkles className="size-3.5" />
            让 Kind 帮我调整
          </button>
          <span className="ml-auto" />
          <button
            type="button"
            data-kind="role-try-again"
            onClick={() => setTryOpen(true)}
            title="可选：改了档案后想先看看效果"
            className="rounded-btn px-2.5 py-1.5 text-2 text-ink-3 hover:bg-hover hover:text-ink"
          >
            试岗
          </button>
          <button
            type="button"
            data-kind="role-status"
            onClick={openStatus}
            className="inline-flex items-center gap-1 rounded-btn px-2.5 py-1.5 text-2 text-ink-3 hover:bg-hover hover:text-ink"
          >
            {role.status === 'disabled' ? <Play className="size-3.5" /> : <Pause className="size-3.5" />}
            {role.status === 'disabled' ? '重新启用' : '停用'}
          </button>
        </div>

        <nav className="mt-6 flex gap-5 overflow-x-auto border-b border-line" role="tablist">
          {TABS.map((item) => (
            <button
              key={item}
              type="button"
              role="tab"
              aria-selected={tab === item}
              data-kind="role-tab"
              data-tab={item}
              onClick={() => setTab(item)}
              className={cn(
                '-mb-px shrink-0 border-b-2 pb-2 text-3 transition-colors',
                tab === item ? 'border-ink text-ink' : 'border-transparent text-ink-3 hover:text-ink',
              )}
            >
              {item}
              {item === '履历' ? <span className="ml-1 text-1 text-ink-3">{role.works.length}</span> : null}
            </button>
          ))}
        </nav>

        <div className="py-6">
          {tab === '概况' ? <Overview role={role} current={current} setTab={setTab} /> : null}
          {tab === '工作方式' ? <Way current={current} carried={carried} /> : null}
          {tab === '装备' ? (
            <Gear
              role={role}
              current={current}
              rules={rules}
              projects={projects}
              onAddSkill={() => setSkillOpen(true)}
              onPickModel={() => setModelOpen(true)}
              onToggle={(next) => openRevise(next)}
            />
          ) : null}
          {tab === '知识' ? <Knowledge role={role} current={current} /> : null}
          {tab === '成长与版本' ? <Versions role={role} /> : null}
          {tab === '履历' ? <History role={role} /> : null}
        </div>
      </div>

      <PageKind
        page={{ path: 'role:' + role.id, where: '团队 › ' + name, group: 'role' }}
        open={kindOpen}
        onOpenChange={setKindOpen}
        trigger={false}
      />
      <AssignDialog
        role={role}
        name={name}
        version={role.currentVersion}
        open={assignOpen}
        onClose={() => setAssignOpen(false)}
      />
      <TalkDialog
        role={role}
        name={name}
        how={splitItems(current?.how ?? '')}
        works={role.works}
        open={talkOpen}
        onClose={() => setTalkOpen(false)}
        onReportToKind={async (text) => {
          const accepted = await useKindStore.getState().send(
            '小禾在档案的聊聊里说：' + text + '。如果这是要改它的做法，请读它的档案，出一张 team_revise 卡；用户点头后才写。角色 id：' + role.id + '。',
            { source: { path: 'role:' + role.id + ':talk', title: '团队 › ' + name, group: 'team' } },
          );
          if (accepted) setKindOpen(true);
          return accepted;
        }}
      />
      <TryAgainDialog
        role={role}
        name={name}
        works={role.works}
        open={tryOpen}
        onClose={() => setTryOpen(false)}
      />
      <SkillPicker
        role={role}
        open={skillOpen}
        onClose={() => setSkillOpen(false)}
        onPick={(ids) => {
          if (!current) return;
          const next = profileOf(current, role);
          next.skills = [...next.skills, ...ids.filter((id) => !next.skills.includes(id))];
          openRevise(next);
        }}
      />
      <ModelPicker
        open={modelOpen}
        current={current ?? {
          version: 0,
          schemaVersion: 1,
          name,
          color: '',
          summary: '',
          responsible: '',
          how: '',
          selfCheck: '',
          notDo: '',
          skills: [],
          model: null,
          writeFiles: false,
          runCommands: false,
          knowledge: [],
          experience: [],
          change: { summary: '', reason: '', decidedBy: 'onboarding' },
          createdAt: 0,
        }}
        onClose={() => setModelOpen(false)}
        onPick={(model) => {
          if (!current) return;
          const next = profileOf(current, role);
          next.model = model;
          openRevise(next);
        }}
      />
      <SaveCard
        open={save !== null}
        action={save?.action ?? 'team_revise'}
        title={save?.title ?? ''}
        details={save?.details ?? null}
        why={why}
        onWhyChange={setWhy}
        onClose={() => setSave(null)}
        onSaved={() => {
          void useRoleStore.getState().refresh(role.id);
          void useTeamStore.getState().refresh();
          setSave(null);
        }}
        onReloadDraft={reloadDraft}
      />
    </div>
  );
}

/* ───────────── 概况 ───────────── */

function Stat({ value, label, tone }: { value: number; label: string; tone?: string }) {
  return (
    <div className={cn(PANEL, 'px-4 py-3')} data-kind="role-stat" data-stat={label}>
      <div className={cn('brand-type text-6 leading-8 text-ink', tone)}>{value}</div>
      <div className={HINT}>{label}</div>
    </div>
  );
}

function Overview({
  role,
  current,
  setTab,
}: {
  role: TeamRoleView;
  current: TeamVersionView | null;
  setTab: (tab: Tab) => void;
}) {
  const recent = role.works
    .filter((work) => work.word !== '在做' && work.word !== '在等你看')
    .slice(0, 3);
  const responsible = splitItems(current?.responsible ?? '');
  const notDo = splitItems(current?.notDo ?? '');
  return (
    <div className="flex flex-col gap-6" data-kind="role-overview">
      <div className="grid grid-cols-3 gap-2">
        <Stat value={role.stats.done} label="做完的事" />
        <Stat value={role.stats.delivered} label="交出去的" />
        <Stat value={role.stats.bounced} label="被打回过" tone={role.stats.bounced ? 'text-wait' : undefined} />
      </div>

      <section>
        <h3 className={H3}>手上的事</h3>
        {role.active.length ? (
          <div className={cn(PANEL, 'mt-2')} data-kind="role-active">
            {role.active.map((work) => (
              <div key={work.taskId} className="flex items-center gap-3 border-b border-line px-3.5 py-2.5 last:border-b-0">
                <GateChip word={work.word} />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-3 text-ink">{work.title}</span>
                  <span className={HINT}>
                    {work.projectName ?? work.projectId ?? '个人'}
                    {work.whereText ? ' · ' + work.whereText : ''}
                    {work.gives ? ' · ' + work.gives : ''}
                  </span>
                </span>
                <span className="shrink-0 text-1 text-ink-3">
                  {workTime(work.at, { running: work.word === '在做' })}
                </span>
              </div>
            ))}
          </div>
        ) : (
          <p className={cn(HINT, 'mt-1')}>空着。点右上「派活给它」，或者在流程里选它做某一步。</p>
        )}
      </section>

      <section>
        <h3 className={H3}>一句话说它</h3>
        <p className="mt-1 text-3 leading-6 text-ink-2">
          {responsible.length ? responsible.join('；') + '。' : '还没写负责什么。'}
          {notDo.length ? '不做：' + notDo.join('；') + '。' : ''}
        </p>
        <button
          type="button"
          onClick={() => setTab('工作方式')}
          className="mt-1 text-1 text-ink-3 hover:text-ink"
        >
          看完整的工作方式 →
        </button>
      </section>

      {recent.length ? (
        <section>
          <h3 className={H3}>最近交的</h3>
          <div className="mt-2 flex flex-col gap-1.5" data-kind="role-recent">
            {recent.map((work) => (
              <div key={work.taskId} className="flex items-center gap-2 text-2">
                <GateChip word={work.word} />
                <span className="truncate text-ink">{work.gives || work.title}</span>
                <span className="truncate text-ink-3">· {work.title}</span>
                <span className="ml-auto shrink-0 text-1 text-ink-3">{workTime(work.at)}</span>
              </div>
            ))}
          </div>
        </section>
      ) : null}
    </div>
  );
}

/* ───────────── 工作方式 ───────────── */

function List({ title, items, empty }: { title: string; items: string[]; empty: string }) {
  return (
    <section>
      <h3 className={H3}>{title}</h3>
      {items.length ? (
        <ul className="mt-1.5 list-disc space-y-1 pl-5 text-3 leading-6 text-ink-2 marker:text-ink-3">
          {items.map((item, index) => (
            <li key={title + '-' + index}>{item}</li>
          ))}
        </ul>
      ) : (
        <p className={cn(HINT, 'mt-1')}>{empty}</p>
      )}
    </section>
  );
}

function developerText(version: TeamVersionView): string {
  const lines = ['# ' + version.name + '（第 ' + version.version + ' 版）', '', '你是' + version.name + '。' + version.summary + '。', ''];
  const part = (title: string, value: string) => {
    const items = splitItems(value);
    if (!items.length) return;
    lines.push('## ' + title, ...items.map((item) => '- ' + item), '');
  };
  part('负责', version.responsible);
  part('做法', version.how);
  part('交付前自查', version.selfCheck);
  part('不做', version.notDo);
  if (version.experience.length) {
    lines.push('## 经验', ...version.experience.map((item) => '- ' + (item.note || item.taskTitle || item.taskId)), '');
  }
  const carry = version.knowledge.filter((item) => item.mode === 'carry');
  if (carry.length) {
    lines.push('## 每次都带着', ...carry.map((item) => '- 〔资料〕' + item.materialId), '');
  }
  return lines.join('\n');
}

function Way({ current, carried }: { current: TeamVersionView | null; carried: TeamVersionView['knowledge'] }) {
  const [dev, setDev] = useState(false);
  if (!current) {
    return <p className={HINT}>试岗草稿还没有正式的工作方式。</p>;
  }
  return (
    <div className="flex flex-col gap-6" data-kind="role-way">
      <p className={HINT}>这是它的岗位说明，也是它每次干活前读的东西。想改哪条，跟右上的 Kind 说，或者直接说「把第几条改成……」。</p>
      <List title="负责什么" items={splitItems(current.responsible)} empty="—" />
      <List title="怎么做" items={splitItems(current.how)} empty="还没写。Kind 可以照它做过的事起草几条。" />
      <List title="交付前自查" items={splitItems(current.selfCheck)} empty="还没写。不写就只过你在任务上定的验收。" />
      <List title="不做什么" items={splitItems(current.notDo)} empty="还没写。" />
      <section>
        <h3 className={H3}>每次都带着的规矩</h3>
        {carried.length ? (
          <div className="mt-1.5 flex flex-wrap gap-1.5" data-kind="role-carry">
            {carried.map((item) => (
              <span key={item.materialId} className="rounded-btn border border-line px-2 py-0.5 text-2 text-ink-2">
                {item.materialId}
              </span>
            ))}
          </div>
        ) : (
          <p className={cn(HINT, 'mt-1')}>没有。知识里选了「带」的资料会出现在这里。</p>
        )}
      </section>
      <section className={cn(PANEL, 'px-3.5 py-2.5')} data-kind="role-developer">
        <button
          type="button"
          onClick={() => setDev(!dev)}
          aria-expanded={dev}
          className="flex w-full items-center gap-1.5 text-2 text-ink-3 hover:text-ink"
        >
          {dev ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
          开发者详情：发给模型的完整文本
        </button>
        {dev ? (
          <pre className="mt-2 overflow-x-auto whitespace-pre-wrap font-mono text-1 leading-5 text-ink-2">
            {developerText(current)}
          </pre>
        ) : null}
      </section>
    </div>
  );
}

/* ───────────── 装备 ───────────── */

const STRICTNESS_LABEL: Record<string, string> = {
  deny: '禁用',
  ask: '需确认',
  allow: '允许',
};

function RulesItKeeps({ role, rules, projects }: { role: TeamRoleView; rules: Rule[]; projects: ProjectView[] }) {
  const globals = rules.filter((rule) => rule.scope === 'global');
  const own = role.projectId ? projects.find((project) => project.id === role.projectId) ?? null : null;
  const line = (rule: Rule) => (
    <button
      key={rule.id}
      type="button"
      data-kind="role-rule"
      data-rule={rule.id}
      onClick={() => go(rulesRoute(rule.scope))}
      className="flex w-full items-baseline gap-3 border-b border-line px-3.5 py-2 text-left last:border-b-0 hover:bg-hover/60"
    >
      <span className="w-12 shrink-0 text-1 text-ink-3">{STRICTNESS_LABEL[rule.strictness] ?? rule.strictness}</span>
      <span className="min-w-0 flex-1 text-2 leading-5 text-ink-2">{rule.text}</span>
      <span className="shrink-0 text-1 tabular-nums text-ink-3">{rule.id}</span>
    </button>
  );
  return (
    <section data-kind="role-rules">
      <div className="flex flex-wrap items-baseline gap-2">
        <h3 className={H3}>它要遵守的规则</h3>
        <span className={HINT}>只读。角色没有自己的规则；要改，到设置 › 规则</span>
      </div>
      <div className="mt-2 text-1 text-ink-3">全局 · {globals.length} 条</div>
      <div className={cn(PANEL, 'mt-1')}>
        {globals.length ? globals.map(line) : <div className="px-3.5 py-2 text-2 text-ink-3">还没有全局规则。</div>}
      </div>
      {own ? (
        <>
          <div className="mt-3 text-1 text-ink-3">
            项目「{own.name}」· {rules.filter((rule) => rule.scope === 'project:' + own.id).length} 条
          </div>
          <div className={cn(PANEL, 'mt-1')}>
            {rules
              .filter((rule) => rule.scope === 'project:' + own.id)
              .map(line)}
            {rules.some((rule) => rule.scope === 'project:' + own.id) ? null : (
              <div className="px-3.5 py-2 text-2 text-ink-3">这个项目还没有自己的规则。</div>
            )}
          </div>
        </>
      ) : (
        <p className={cn(HINT, 'mt-1.5')}>
          到项目里做事时，还守那个项目的规则：
          {projects.length
            ? projects.map((project, index) => (
                <span key={project.id}>
                  {index ? '、' : ''}
                  <button
                    type="button"
                    onClick={() => go(rulesRoute('project:' + project.id))}
                    className="text-ink-2 underline decoration-line-2 underline-offset-2 hover:text-ink"
                  >
                    {project.name} {rules.filter((rule) => rule.scope === 'project:' + project.id).length} 条
                  </button>
                </span>
              ))
            : '还没有项目'}
          。
        </p>
      )}
      <p className={cn(HINT, 'mt-1.5')}>管它的另外两样在上面：写文件、跑命令两个权限由程序拦；「工作方式」里的「不做什么」写给它看。</p>
    </section>
  );
}

function Gear({
  role,
  current,
  rules,
  projects,
  onAddSkill,
  onPickModel,
  onToggle,
}: {
  role: TeamRoleView;
  current: TeamVersionView | null;
  rules: Rule[];
  projects: ProjectView[];
  onAddSkill: () => void;
  onPickModel: () => void;
  onToggle: (next: ProfileDraft) => void;
}) {
  if (!current) {
    return <p className={HINT}>试岗草稿还没有正式版本；入职后才能改装备。</p>;
  }
  const next = () => profileOf(current, role);
  return (
    <div className="flex flex-col gap-6" data-kind="role-gear">
      <section>
        <div className="flex flex-wrap items-baseline gap-2">
          <h3 className={H3}>技能</h3>
          <span className={HINT}>做事时需要就加载</span>
          <button
            type="button"
            data-kind="role-add-skill"
            onClick={onAddSkill}
            className="ml-auto inline-flex items-center gap-1 text-2 text-ink-3 hover:text-ink"
          >
            <Plus className="size-3.5" />
            加技能
          </button>
        </div>
        {current.skills.length ? (
          <div className={cn(PANEL, 'mt-2')} data-kind="role-skills">
            {current.skills.map((skill) => {
              const fact = role.skillFacts.find((item) => item.skill === skill);
              return (
                <div key={skill} className="flex flex-wrap items-center gap-3 border-b border-line px-3.5 py-2 last:border-b-0">
                  <span className="text-3 text-ink">{skill}</span>
                  <span className="text-1 text-ink-3">{fact?.source ?? ''}</span>
                  {fact?.problem ? (
                    <span data-kind="role-skill-problem" className="ml-auto inline-flex items-center gap-1 text-1 text-wait">
                      <TriangleAlert className="size-3.5" />
                      {fact.problem}，现在用不了
                    </span>
                  ) : null}
                </div>
              );
            })}
          </div>
        ) : (
          <p className={cn(HINT, 'mt-1')} data-kind="role-skills-empty">还没有。没有技能也能干活，只是全靠模型自己。</p>
        )}
      </section>

      <section>
        <div className="flex flex-wrap items-baseline gap-2">
          <h3 className={H3}>模型</h3>
          <button
            type="button"
            data-kind="role-change-model"
            onClick={onPickModel}
            className="ml-auto text-2 text-ink-3 hover:text-ink"
          >
            换模型
          </button>
        </div>
        <div className="mt-1.5 text-3 text-ink-2" data-kind="role-model">
          {current.model ? (
            <>
              {current.model.model} · 推理 {current.model.effort || '默认'}
              <span className="ml-2 text-1 text-ink-3">{current.model.connection}</span>
            </>
          ) : (
            <>跟着 Kind<span className="ml-2 text-1 text-ink-3">你换 Kind 的模型，它跟着换</span></>
          )}
        </div>
      </section>

      <section>
        <h3 className={H3}>权限</h3>
        <div className={cn(PANEL, 'mt-2')}>
          <label className="flex items-center gap-3 border-b border-line px-3.5 py-2.5">
            <span className="min-w-0 flex-1">
              <span className="block text-3 text-ink">写文件</span>
              <span className={HINT}>在派给它的那件事圈定的目录里写。</span>
            </span>
            <Switch
              data-kind="role-perm-write"
              checked={current.writeFiles}
              onCheckedChange={(on) => {
                const draft = next();
                draft.writeFiles = on;
                onToggle(draft);
              }}
            />
          </label>
          <label className="flex items-center gap-3 px-3.5 py-2.5">
            <span className="min-w-0 flex-1">
              <span className="block text-3 text-ink">跑命令</span>
              <span className={HINT}>默认关。打开后能装依赖、跑脚本，也能删东西；后果由你承担。</span>
            </span>
            <Switch
              data-kind="role-perm-bash"
              checked={current.runCommands}
              onCheckedChange={(on) => {
                const draft = next();
                draft.runCommands = on;
                onToggle(draft);
              }}
            />
          </label>
        </div>
        <p className={cn(HINT, 'mt-1.5')}>要用哪些工具（搜网页、读文件……）不在这里配：由派给它的那件事决定。</p>
      </section>

      <RulesItKeeps role={role} rules={rules} projects={projects} />
    </div>
  );
}

/* ───────────── 知识 ───────────── */

function Knowledge({ role, current }: { role: TeamRoleView; current: TeamVersionView | null }) {
  const versionAdded = (taskId: string, note: string) =>
    role.versions.find((version) =>
      version.experience.some((item) => item.taskId === taskId && item.note === note),
    )?.version ?? role.currentVersion;
  return (
    <div className="flex flex-col gap-6" data-kind="role-knowledge">
      <section>
        <div className="flex flex-wrap items-baseline gap-2">
          <h3 className={H3}>放在它身上的资料</h3>
          <span className={HINT}>「查」：用到时去翻；「带」：每次干活都带着</span>
        </div>
        {current && current.knowledge.length ? (
          <div className={cn(PANEL, 'mt-2')} data-kind="role-materials">
            {current.knowledge.map((item) => (
              <div key={item.materialId} className="flex items-center gap-3 border-b border-line px-3.5 py-2 last:border-b-0">
                <span className="min-w-0 flex-1 truncate text-3 text-ink">{item.materialId}</span>
                <span className="text-1 text-ink-3">{item.mode === 'carry' ? '带' : '查'}</span>
              </div>
            ))}
          </div>
        ) : (
          <p className={cn(HINT, 'mt-1')} data-kind="role-materials-empty">
            没有。在资料页把文件「放到」它身上。
          </p>
        )}
      </section>

      <section>
        <div className="flex flex-wrap items-baseline gap-2">
          <h3 className={H3}>经验</h3>
          <span className={HINT}>现在生效的；要加，跟 Kind 说「下次这样做」</span>
        </div>
        {current && current.experience.length ? (
          <div className={cn(PANEL, 'mt-2')} data-kind="role-experience">
            {current.experience.map((item) => (
              <div key={item.taskId + item.note} className="flex items-start gap-3 border-b border-line px-3.5 py-2.5 last:border-b-0">
                <span className="min-w-0 flex-1">
                  <span className="block text-3 leading-6 text-ink">{item.note}</span>
                  <span className={HINT}>来自「{item.taskTitle ?? item.taskId}」</span>
                </span>
                <span className="brand-type shrink-0 text-1 leading-6 text-ink-3">
                  第 {versionAdded(item.taskId, item.note)} 版加的
                </span>
              </div>
            ))}
          </div>
        ) : (
          <p className={cn(HINT, 'mt-1')} data-kind="role-experience-empty">
            还没有。被判需修正时 Kind 会问要不要记一条，你同意了才写进来。
          </p>
        )}
      </section>
    </div>
  );
}

/* ───────────── 成长与版本 ───────────── */

function Versions({ role }: { role: TeamRoleView }) {
  return (
    <div className="flex flex-col gap-4" data-kind="role-versions">
      <p className={HINT}>它不会自己改自己：每一版都是你改的，或 Kind 起草、你点了头。正在做的事用开始时那一版，改了以后新派的活用新版。</p>
      <ol className="relative ml-2 border-l border-line">
        {[...role.versions].reverse().map((version, index) => (
          <li key={version.version} className="relative pb-5 pl-5 last:pb-0">
            <span
              className={cn(
                'absolute -left-[5px] top-1.5 size-2.5 rounded-full border-2 border-content',
                index === 0 ? 'bg-ink' : 'bg-line-2',
              )}
            />
            <div className="flex flex-wrap items-baseline gap-2">
              <b className="brand-type text-3 font-medium text-ink">第 {version.version} 版</b>
              <span className="text-1 text-ink-3">
                {monthDay(version.createdAt)} · {decidedByLabel(version.change.decidedBy)}
              </span>
              {index === 0 ? <span className="text-1 text-run">现在用的</span> : null}
            </div>
            <div className="mt-0.5 text-3 leading-6 text-ink">{version.change.summary}</div>
            <div className="text-2 leading-5 text-ink-3">为什么：{version.change.reason}</div>
          </li>
        ))}
      </ol>
    </div>
  );
}

/* ───────────── 履历 ───────────── */

function History({ role }: { role: TeamRoleView }) {
  if (!role.works.length) return <p className={HINT} data-kind="role-history-empty">还没做过事。</p>;
  return (
    <div className={PANEL} data-kind="role-history">
      <div className="grid grid-cols-[minmax(0,1.3fr)_minmax(0,1fr)_minmax(0,1.2fr)_auto] gap-3 border-b border-line px-3.5 py-2 text-1 text-ink-3">
        <span>做的事</span>
        <span>项目</span>
        <span>交了什么</span>
        <span className="w-[88px] text-right">结果</span>
      </div>
      {role.works.map((work) => (
        <div
          key={work.taskId}
          data-kind="role-work"
          className="grid grid-cols-[minmax(0,1.3fr)_minmax(0,1fr)_minmax(0,1.2fr)_auto] items-start gap-3 border-b border-line px-3.5 py-2.5 last:border-b-0"
        >
          <span className="min-w-0">
            <span className="block truncate text-3 text-ink">{work.title}</span>
            <span className={HINT}>{workTime(work.at, { running: work.word === '在做' })}</span>
          </span>
          <span className="truncate pt-0.5 text-2 text-ink-2">
            {work.projectName ?? work.projectId ?? '个人'}
          </span>
          <span className="min-w-0 pt-0.5">
            <span className="block truncate text-2 text-ink-2">{work.gives || '—'}</span>
            {work.why ? <span className="block text-1 leading-5 text-wait">打回：{work.why}</span> : null}
          </span>
          <span className="flex w-[88px] justify-end">
            <GateChip word={work.word} />
          </span>
        </div>
      ))}
    </div>
  );
}

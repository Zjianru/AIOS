/**
 * 项目页右栏「这个项目带着的」（D144）：规则、wiki、记忆、项目专属的角色、用到的流程。
 *
 * 版式和用词照原型 app-v14@23bd02d ProjectScene.tsx 的 ProjectCarries。
 * 规则、记忆、角色、流程都有内核事实：从各自现有的读接口读一次，之后只跟现有推送重读，
 * 不另开一套项目读接口（D181）。wiki 还没有事实，照原型写「还没有」。
 */

import { Activity, BookOpen, Bookmark, ChevronRight, Scale, Users, Workflow } from 'lucide-react';
import type { LucideIcon } from 'lucide-react';
import { go } from '@/app/navigate';
import type { ProjectView } from '@/data/generated/ProjectView';
import { useProjectCarries } from './carriesFacts';

function rulesRoute(projectId: string): string {
  return 'settings:rules?s=' + encodeURIComponent('project:' + projectId);
}

/** 右栏一行：图标、名字、数目、一句说明；有去处的那几行点了到那一页、只看这个项目。 */
function CarryLine({
  icon: Icon,
  name,
  count,
  note,
  onClick,
  kind,
  data,
}: {
  icon: LucideIcon;
  name: string;
  count: string;
  note: string;
  onClick?: () => void;
  kind: string;
  data?: Record<string, string>;
}) {
  const body = (
    <>
      <Icon className="mt-[3px] size-3.5 shrink-0 text-ink-3" />
      <span className="min-w-0 flex-1">
        <span className="flex items-baseline gap-2">
          <span className="text-2 text-ink">{name}</span>
          <span className="ml-auto shrink-0 text-1 tabular-nums text-ink-2">{count}</span>
        </span>
        <span className="mt-0.5 block text-1 leading-4 text-ink-3">{note}</span>
      </span>
      {onClick ? (
        <ChevronRight className="mt-[3px] size-3 shrink-0 text-ink-3 opacity-0 transition-opacity group-hover:opacity-100" />
      ) : null}
    </>
  );
  if (!onClick) {
    return (
      <div data-kind={kind} {...data} className="flex w-full items-start gap-2.5 border-b border-line px-3 py-2.5 text-left last:border-b-0">
        {body}
      </div>
    );
  }
  return (
    <button
      type="button"
      data-kind={kind}
      {...data}
      onClick={onClick}
      className="group flex w-full items-start gap-2.5 border-b border-line px-3 py-2.5 text-left transition-colors last:border-b-0 hover:bg-hover/60"
    >
      {body}
    </button>
  );
}

export function ProjectCarries({ project }: { project: ProjectView }) {
  const facts = useProjectCarries(project.id);

  const rules = facts.rules;
  const rulesCount =
    rules.error !== null
      ? '读不出'
      : rules.own === null
        ? '正在取…'
        : rules.own > 0
          ? rules.own + ' 条'
          : '没有';
  const rulesNote =
    rules.error !== null
      ? '规则没读出来：' + rules.error
      : rules.own === null
        ? '正在取规则…'
        : '另守全局的 ' + String(rules.globals ?? 0) + ' 条。在设置 › 规则里改';

  const memory = facts.memory;
  const memoryTotal =
    memory.mine !== null && memory.kinds !== null ? memory.mine + memory.kinds : null;
  const memoryCount =
    memory.error !== null
      ? '读不出'
      : memoryTotal === null
        ? '正在取…'
        : memoryTotal > 0
          ? memoryTotal + ' 条'
          : '还没有';
  const memoryNote =
    memory.error !== null
      ? '记忆没读出来：' + memory.error
      : memoryTotal === null
        ? '正在取记忆…'
        : memoryTotal > 0
          ? '你定的 ' + String(memory.mine) + ' 条 · Kind 记的 ' + String(memory.kinds) + ' 条'
          : '聊到这个项目时 Kind 记下的会出现在这里';

  // 两行都从现有读口派生（团队读、流程读），任务/改名/流程变化跟着重读。
  const roles = facts.roles;
  const rolesCount =
    roles.error !== null
      ? '读不出'
      : roles.items === null
        ? '正在取…'
        : roles.items.length
          ? roles.items.length + ' 个'
          : '没有';
  const rolesNote =
    roles.error !== null
      ? '角色没读出来：' + roles.error
      : roles.items === null
        ? '正在取角色…'
        : roles.items.length
          ? roles.items.map((item) => item.name).join('、')
          : '常驻的人都能来这个项目做事';

  const flows = facts.flows;
  const flowsCount =
    flows.error !== null
      ? '读不出'
      : flows.items === null
        ? '正在取…'
        : flows.items.length
          ? flows.items.length + ' 个'
          : '没有';
  const flowsNote =
    flows.error !== null
      ? '流程没读出来：' + flows.error
      : flows.items === null
        ? '正在取流程…'
        : flows.items.length
          ? flows.items.map((item) => item.name).join('、')
          : '把一个流程用到这个项目上，会出现在这里';

  return (
    <aside className="lg:sticky lg:top-5" data-kind="project-carries">
      <h2 className="text-2 text-ink-3">这个项目带着的</h2>
      <div className="mt-2 overflow-hidden rounded-card border border-line bg-pane/30">
        <CarryLine
          icon={Scale}
          name="规则"
          count={rulesCount}
          note={rulesNote}
          onClick={() => go(rulesRoute(project.id))}
          kind="carry-rules"
          data={
            rules.own === null
              ? undefined
              : {
                  'data-project-rules': String(rules.own),
                  'data-global-rules': String(rules.globals ?? 0),
                }
          }
        />
        <CarryLine
          icon={BookOpen}
          name="wiki"
          count="还没有"
          note="wiki 还没做，放进这个项目的资料暂时不会出现在这里"
          kind="carry-wiki"
        />
        <CarryLine
          icon={Bookmark}
          name="记忆"
          count={memoryCount}
          note={memoryNote}
          onClick={() => go('memory?scope=project:' + encodeURIComponent(project.id))}
          kind="carry-memory"
          data={
            memory.mine === null || memory.kinds === null
              ? undefined
              : {
                  'data-project-memory-mine': String(memory.mine),
                  'data-project-memory-kinds': String(memory.kinds),
                }
          }
        />
        <CarryLine
          icon={Users}
          name="项目专属的角色"
          count={rolesCount}
          note={rolesNote}
          onClick={() => go('team?p=' + encodeURIComponent(project.id))}
          kind="carry-roles"
          data={
            roles.items === null ? undefined : { 'data-project-roles': String(roles.items.length) }
          }
        />
        <CarryLine
          icon={Workflow}
          name="用到的流程"
          count={flowsCount}
          note={flowsNote}
          onClick={() => go('flow?p=' + encodeURIComponent(project.id))}
          kind="carry-flows"
          data={
            flows.items === null ? undefined : { 'data-project-flows': String(flows.items.length) }
          }
        />
      </div>
      <div className="mt-3 flex flex-col items-start gap-0.5">
        <button
          type="button"
          onClick={() => go('monitor?p=' + encodeURIComponent(project.id))}
          className="flex items-center gap-1.5 rounded-btn px-1 py-0.5 text-1 text-ink-3 transition-colors hover:bg-hover hover:text-ink-2"
          data-kind="project-monitor-link"
        >
          <Activity className="size-3" />
          监控 · 这个项目的花费和在跑的
          <ChevronRight className="size-3" />
        </button>
      </div>
    </aside>
  );
}

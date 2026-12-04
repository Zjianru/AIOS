/**
 * 返回：每一页都知道自己是从哪儿来的，顶栏左边一个「← 来处」，点了或按 ⌘[ 回去。
 *
 * 照原型 app-v14 f55b5d9 app/backNav.ts（D149）：
 * - 页里点链接跳到别处，记一步；
 * - 同一页里换筛选、换标签（只是 ? 后面变了），不记，原地换；
 * - 侧栏里的「去哪一页」是另起一头，清空；
 * - 浏览器自己的后退，等于点了返回；
 * 直接打开、没有来处的页，顶栏的上一级（团队 › 评测员 的「团队」）可以点。
 *
 * 来处的名字从产品已有的那一份读（D181）：项目读 useProjectStore，任务名读
 * useTaskChromeStore 里 TaskChatScene 已经拉到的标题，角色读团队/档案那一份，文件名取路由。
 */

import { create } from 'zustand';
import { go } from '@/app/navigate';
import { crumbIdOf, crumbOf, type ParsedRoute } from '@/app/route';
import { useRouteStore } from '@/app/routeStore';
import { useTaskChromeStore } from '@/app/taskChrome';
import { useProjectStore } from '@/pages/project/projectStore';
import { useAbilities } from '@/pages/ability/abilityStore';
import { useRoleStore } from '@/pages/team/roleStore';
import { useTeamStore } from '@/pages/team/teamStore';

let intent: 'top' | 'back' | null = null;

export const useTrail = create<{ trail: ParsedRoute[] }>(() => ({ trail: [] }));

const hrefOf = (route: ParsedRoute) => {
  const query = route.query.toString();
  return route.raw + (query ? '?' + query : '');
};

useRouteStore.subscribe((state, prev) => {
  const next = state.route;
  const from = prev.route;
  if (next === from) return;
  const how = intent;
  intent = null;
  const trail = useTrail.getState().trail;
  const last = trail.at(-1);
  if (how === 'top') useTrail.setState({ trail: [] });
  else if (how === 'back') useTrail.setState({ trail: trail.slice(0, -1) });
  else if (next.raw === from.raw) return;
  else if (last && last.raw === next.raw) useTrail.setState({ trail: trail.slice(0, -1) });
  else useTrail.setState({ trail: [...trail, from] });
});

/** 侧栏用：另起一头，不留返回。 */
export function goTop(route: string): void {
  if (window.location.hash === '#' + route.replace(/^#/, '')) {
    useTrail.setState({ trail: [] });
    return;
  }
  intent = 'top';
  go(route);
}

/** 回到来处；没有来处就回上一级；都没有返回 false。 */
export function goBack(): boolean {
  const route = useRouteStore.getState().route;
  const last = useTrail.getState().trail.at(-1);
  if (last) {
    intent = 'back';
    go(hrefOf(last));
    return true;
  }
  const up = parentOf(route);
  if (!up) return false;
  go(up);
  return true;
}

/** 任务的标题：TaskChatScene 打开时记下的那一份。 */
export function taskTitle(id: string): string | undefined {
  return useTaskChromeStore.getState().titles[id];
}

function projectName(id: string): string | undefined {
  return useProjectStore.getState().projects?.find((project) => project.id === id)?.name;
}

function roleName(id: string): string | undefined {
  const person = useTeamStore.getState().people?.find((one) => one.id === id);
  if (person) return person.name;
  const role = useRoleStore.getState().role;
  if (role?.id !== id) return undefined;
  return role.versions[role.versions.length - 1]?.name;
}

function withProject(base: string, id: string | null): string {
  if (!id) return base;
  return base + ' · ' + (projectName(id) ?? id);
}

/** 设置/记忆的范围参数可能带 project: 前缀，项目名统一去掉前缀再查。 */
function projectIdOf(scope: string | null): string | null {
  if (!scope) return null;
  return scope.startsWith('project:') ? scope.slice('project:'.length) : scope;
}

/** 返回按钮上写的名字：写那一处自己的名字（项目名、任务名、角色名、文件名），不写页的类别。 */
export function labelOf(route: ParsedRoute): string {
  const p = route.query.get('p');
  switch (route.kind) {
    case 'project':
      return projectName(route.id) ?? '项目';
    case 'trace':
    case 'taskchat':
      return taskTitle(route.id) ?? crumbOf(route);
    case 'monitor':
      if (route.id.startsWith('task:')) {
        return '诊断 · ' + (taskTitle(route.id.slice(5)) ?? route.id.slice(5));
      }
      return withProject('监控', p);
    case 'role':
      return roleName(route.id) ?? '团队';
    case 'ability': {
      if (!route.id) return '能力';
      const abilities = useAbilities.getState();
      const detail = abilities.skill?.id === route.id ? abilities.skill.name : undefined;
      return detail ?? abilities.skills?.find((item) => item.id === route.id)?.name ?? route.id;
    }
    case 'read':
      return route.id || '资料';
    case 'settings':
      return route.id
        ? withProject('设置 › ' + crumbIdOf(route), projectIdOf(route.query.get('s')))
        : '设置';
    case 'memory': {
      const scope = route.query.get('scope');
      if (scope?.startsWith('project:')) {
        return withProject('记忆', projectIdOf(scope));
      }
      return '记忆';
    }
    case 'work':
      return withProject('工作', p);
    case 'flow':
      return '流程';
    case 'now':
      return '现在';
    case 'kind':
      return 'Kind';
    default:
      return (
        crumbOf(route) +
        (route.id ? ' › ' + crumbIdOf(route) : '') +
        (p ? ' · ' + (projectName(p) ?? p) : '')
      );
  }
}

/** 顶栏上一级：只有真有上一级页面的才给。 */
export function parentOf(route: ParsedRoute): string | null {
  switch (route.kind) {
    case 'role':
      return 'team';
    case 'ability':
      return route.id ? 'ability' : null;
    case 'trace':
      return route.id ? 'taskchat:' + route.id : null;
    case 'taskchat':
      return 'kind';
    case 'settings':
      return route.id ? 'settings' : null;
    case 'monitor':
      return route.id ? 'monitor' : null;
    case 'flow':
      return route.id ? 'flow' : null;
    default:
      return null;
  }
}

/** 顶栏用：来处就是上一级时不另写「← 来处」，点上一级就是返回。 */
export function useBack(route: ParsedRoute): { label: string; isParent: boolean } | null {
  const last = useTrail((state) => state.trail.at(-1));
  if (!last) return null;
  const up = parentOf(route);
  return { label: labelOf(last), isParent: !!up && hrefOf(last) === up };
}

// ⌘[ 返回（macOS 通用；Ctrl+[ 一并认，浏览器自己的后退不走这里）
if (typeof window !== 'undefined') {
  window.addEventListener('keydown', (event) => {
    if (!(event.metaKey || event.ctrlKey) || event.key !== '[' || event.defaultPrevented) return;
    if (document.querySelector('[role="dialog"]')) return;
    event.preventDefault();
    goBack();
  });
}

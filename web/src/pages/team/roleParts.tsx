/** 团队页和员工档案共用的小件：头像、结果词、在不在做事、时间说法。 */

import type { TeamPersonView } from '@/data/generated/TeamPersonView';
import type { TeamRoleView } from '@/data/generated/TeamRoleView';
import type { TeamRoleStatus } from '@/data/generated/TeamRoleStatus';
import { cn } from '@/lib/utils';

export const PANEL = 'rounded-card border border-line bg-pane/30';
export const HINT = 'text-1 leading-5 text-ink-3';

export function avatarLetter(name: string): string {
  return Array.from(name.trim())[0]?.toUpperCase() || '?';
}

export function Avatar({
  name,
  color,
  size = 'md',
}: {
  name: string;
  color?: string;
  size?: 'sm' | 'md' | 'lg';
}) {
  return (
    <span
      aria-hidden
      data-kind="role-avatar"
      className={cn(
        'grid shrink-0 place-items-center rounded-full font-semibold text-white',
        size === 'sm' && 'size-6 text-1',
        size === 'md' && 'size-9 text-3',
        size === 'lg' && 'size-14 text-5',
      )}
      style={{ backgroundColor: color || 'var(--ink-3)' }}
    >
      {avatarLetter(name)}
    </span>
  );
}

const GATE_TONE: Record<string, string> = {
  通过: 'bg-done-soft text-done',
  打回后通过: 'bg-wait-soft text-wait',
  打回: 'bg-fail-soft text-fail',
  在等你看: 'bg-run-soft text-run',
  在做: 'bg-run-soft text-run',
};

/** 结果词：名册、档案、履历用同一套。 */
export function GateChip({ word }: { word: string }) {
  return (
    <span
      data-kind="role-gate"
      data-word={word}
      className={cn(
        'inline-flex shrink-0 items-center rounded-full px-2 py-px text-1 leading-5',
        GATE_TONE[word] ?? 'bg-hover text-ink-3',
      )}
    >
      {word}
    </span>
  );
}

export function statusWord(status: TeamRoleStatus): string {
  if (status === 'disabled') return '停用了';
  if (status === 'probation') return '试岗';
  return '在岗';
}

/** 在不在做事：停用了 / 在做 · 任务名 / 空着。 */
export function Busy({
  status,
  workingTask,
}: {
  status: TeamRoleStatus;
  workingTask?: string | null;
}) {
  if (status === 'disabled') return <span className="text-1 text-ink-3">停用了</span>;
  if (!workingTask) {
    return (
      <span className="inline-flex items-center gap-1.5 text-1 text-ink-3">
        <i className="size-1.5 rounded-full bg-ink-3/50" />
        空着
      </span>
    );
  }
  return (
    <span className="inline-flex min-w-0 items-center gap-1.5 text-1 text-run">
      <i className="size-1.5 shrink-0 animate-pulse rounded-full bg-run" />
      <span className="truncate">在做 · {workingTask}</span>
    </span>
  );
}

/** 名册的「最近交了什么」：只写到日，和原型一致。 */
export function recentDay(ms: number): string {
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) return '';
  return date.getMonth() + 1 + ' 月 ' + date.getDate() + ' 日';
}

function two(value: number): string {
  return String(value).padStart(2, '0');
}

/** 履历/手上的事的时间：今天带钟点、昨天、更早写月日；在做的写「N 分钟前开始」。 */
export function workTime(ms: number, options?: { running?: boolean }): string {
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) return '';
  const now = new Date();
  const minutes = Math.max(0, Math.floor((now.getTime() - ms) / 60_000));
  if (options?.running) {
    if (minutes < 1) return '刚刚开始';
    if (minutes < 60) return minutes + ' 分钟前开始';
  }
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate();
  if (sameDay) return '今天 ' + two(date.getHours()) + ':' + two(date.getMinutes());
  const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1);
  if (
    date.getFullYear() === yesterday.getFullYear() &&
    date.getMonth() === yesterday.getMonth() &&
    date.getDate() === yesterday.getDate()
  ) {
    return '昨天 ' + two(date.getHours()) + ':' + two(date.getMinutes());
  }
  return recentDay(ms);
}

/** 成长与版本/入职日：只写到日。 */
export function monthDay(ms: number): string {
  if (!ms) return '';
  return recentDay(ms);
}

/** 角色属于哪个项目；常驻写常驻。 */
export function tagOf(role: Pick<TeamRoleView, 'projectId' | 'projectName'>): string {
  if (!role.projectId) return '常驻';
  return '项目专属 · ' + (role.projectName || role.projectId);
}

/** 名册那个人的「谁做」一览：和档案同一份事实，不另存。 */
export function personBusy(person: TeamPersonView): string | null {
  if (person.status === 'disabled') return null;
  return person.workingTask ?? null;
}

/** 把「负责什么/怎么做/交付前自查/不做什么」的字符串拆成原型那样的列表。 */
export function splitItems(value: string): string[] {
  return value
    .split(/\r?\n|；/)
    .map((item) => item.trim())
    .filter(Boolean);
}

/**
 * 能力页「给角色配上…」：就地浮层选一个在职角色，再出改档确认卡。
 *
 * 和档案装备页加技能是同一个动作：team_revise 确认卡 → team-action update。
 * 这里不另存一份角色技能，也不直接写库；确认卡上的「为什么」由用户填。
 */

import { useEffect, useState } from 'react';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import type { SkillReadView } from '@/data/generated/SkillReadView';
import type { TeamPersonView } from '@/data/generated/TeamPersonView';
import type { TeamRoleView } from '@/data/generated/TeamRoleView';
import { teamRead } from '@/data/service';
import { cn } from '@/lib/utils';
import { SaveCard } from '@/pages/team/RoleDialogs';
import {
  currentVersion,
  profileOf,
  reviseDetails,
} from '@/pages/team/roleRevise';
import { PANEL } from '@/pages/team/roleParts';

function errorText(reason: unknown): string {
  if (reason instanceof Error) return reason.message;
  return String(reason);
}

export function GiveRoleDialog({
  skill,
  onClose,
  onSaved,
}: {
  skill: SkillReadView;
  onClose: () => void;
  onSaved: () => void;
}) {
  const [people, setPeople] = useState<TeamPersonView[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [draft, setDraft] = useState<{
    role: TeamRoleView;
    details: Record<string, unknown>;
  } | null>(null);
  const [why, setWhy] = useState('');

  useEffect(() => {
    let alive = true;
    void teamRead()
      .then((response) => {
        if (alive) setPeople(response.people);
      })
      .catch((reason) => {
        if (alive) setError(errorText(reason));
      });
    return () => {
      alive = false;
    };
  }, []);

  const rows = (people ?? []).filter((person) => person.status === 'active');
  const taken = (person: TeamPersonView) => person.skills.includes(skill.id);

  const pick = async (person: TeamPersonView) => {
    if (busy || taken(person)) return;
    setSelected(person.id);
    setBusy(true);
    setError(null);
    try {
      const response = await teamRead({ roleId: person.id });
      const role = response.role;
      if (!role) throw new Error('这个角色读不出来，可能刚停用了。');
      const current = currentVersion(role);
      if (!current) throw new Error('这个角色还没有正式版本。');
      const next = profileOf(current, role);
      next.skills = [...next.skills, skill.id].filter(
        (id, index, all) => all.indexOf(id) === index,
      );
      setDraft({ role, details: reviseDetails(role, current, next) });
    } catch (reason) {
      setSelected(null);
      setError(errorText(reason));
    } finally {
      setBusy(false);
    }
  };

  if (draft) {
    const name = draft.role.versions[draft.role.versions.length - 1]?.name ?? '它';
    return (
      <SaveCard
        open
        action="team_revise"
        title={'给「' + name + '」配上「' + skill.name + '」'}
        details={draft.details}
        why={why}
        onWhyChange={setWhy}
        onClose={onClose}
        onSaved={onSaved}
      />
    );
  }

  return (
    <Dialog open onOpenChange={(next) => !next && onClose()}>
      <DialogContent
        className="max-h-[calc(100vh-2rem)] max-w-[520px] overflow-y-auto"
        data-kind="give-role-dialog"
      >
        <DialogHeader>
          <DialogTitle className="text-4 font-medium text-ink">
            给角色配上「{skill.name}」
          </DialogTitle>
          <DialogDescription className="text-2 text-ink-3">
            只列在职的人；配上就是改它的档案、升一版，做事时用到就加载。Kind
            自己用的、默认角色带的不在这里配。
          </DialogDescription>
        </DialogHeader>
        {error ? <p className="text-2 text-fail">{error}</p> : null}
        {!people && !error ? <p className="text-2 text-ink-3">正在读团队…</p> : null}
        {people && rows.length === 0 ? (
          <p className="text-2 text-ink-3">团队里还没有在职的人。先去团队页招一个。</p>
        ) : null}
        <div className={cn(PANEL, 'divide-y divide-line')}>
          {(rows ?? []).map((person) => {
            const already = taken(person);
            return (
              <button
                key={person.id}
                type="button"
                data-kind="give-role-option"
                data-role-taken={already ? 'true' : 'false'}
                disabled={already || busy}
                onClick={() => void pick(person)}
                className={cn(
                  'flex w-full items-center gap-3 px-3.5 py-2 text-left transition-colors',
                  already || busy
                    ? 'cursor-not-allowed opacity-60'
                    : selected === person.id
                      ? 'bg-hover'
                      : 'hover:bg-hover/60',
                )}
              >
                <span className="min-w-0 flex-1">
                  <span className="block text-3 text-ink">{person.name}</span>
                  <span className="block truncate text-1 text-ink-3">
                    {already ? '已经配着这个技能' : person.summary || '还没写一句话'}
                  </span>
                </span>
                <span className="shrink-0 text-1 text-ink-3">
                  {already ? '已配上' : '选它'}
                </span>
              </button>
            );
          })}
        </div>
        <div className="flex justify-end gap-2 pt-1">
          <button
            type="button"
            onClick={onClose}
            className="rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 hover:bg-hover"
          >
            取消
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

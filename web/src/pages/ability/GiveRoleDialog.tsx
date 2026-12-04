/**
 * 能力页「给角色配上…」：就地浮层照原型 PickDialog 选人，上面搜名字或职责，下面常驻/项目专属分组，
 * 每行写「第 N 版」，已经配着的标灰、不能选；可以多选。选完每个人各出一张改档卡，
 * 走同一个 team_revise 动作，一个人升一版。
 *
 * 这里不另存一份角色技能，也不直接写库；确认卡上的「为什么」由用户填。
 */

import { useEffect, useRef, useState } from 'react';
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
import { PickDialog, type PickGroup } from '@/components/pick/PickDialog';
import { SaveCard } from '@/pages/team/RoleDialogs';
import { currentVersion, profileOf, reviseDetails } from '@/pages/team/roleRevise';

function errorText(reason: unknown): string {
  if (reason instanceof Error) return reason.message;
  return String(reason);
}

interface Draft {
  role: TeamRoleView;
  details: Record<string, unknown>;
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
  const [pending, setPending] = useState<string[]>([]);
  const [total, setTotal] = useState(0);
  const [done, setDone] = useState(0);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [busy, setBusy] = useState(false);
  const [why, setWhy] = useState('');
  // SaveCard 保存完会先 onSaved 再 onClose；换下一个人时不能让它把整层关掉。
  const advancing = useRef(false);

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

  const active = (people ?? []).filter((person) => person.status === 'active');
  const rowOf = (person: TeamPersonView) => ({
    id: person.id,
    title: person.name,
    sub: '第 ' + person.currentVersion + ' 版',
    brief: person.summary,
    taken: person.skills.includes(skill.id),
  });
  const groups: PickGroup[] = [
    { label: '常驻', rows: active.filter((person) => !person.projectId).map(rowOf) },
    { label: '项目专属', rows: active.filter((person) => person.projectId).map(rowOf) },
  ];

  const draftFor = async (roleId: string): Promise<Draft> => {
    const response = await teamRead({ roleId });
    const role = response.role;
    if (!role) throw new Error('这个角色读不出来，可能刚停用了。');
    const current = currentVersion(role);
    if (!current) throw new Error('这个角色还没有正式版本。');
    const next = profileOf(current, role);
    next.skills = [...next.skills, skill.id].filter(
      (id, index, all) => all.indexOf(id) === index,
    );
    return { role, details: reviseDetails(role, current, next) };
  };

  const pick = async (ids: string[]) => {
    if (!ids.length || busy) return;
    // PickDialog 提交后马上会调 onClose；这里先接住，等改档卡出来。
    advancing.current = true;
    setError(null);
    setTotal(ids.length);
    setDone(0);
    setPending(ids.slice(1));
    setWhy('');
    setBusy(true);
    try {
      setDraft(await draftFor(ids[0]));
    } catch (reason) {
      setError(errorText(reason));
      setPending([]);
    } finally {
      setBusy(false);
    }
  };

  const saved = () => {
    const [nextId, ...rest] = pending;
    if (!nextId) {
      // 最后一个人：SaveCard 随后会调 onClose；这里只把页面刷新。
      onSaved();
      return;
    }
    advancing.current = true;
    setPending(rest);
    setDone((value) => value + 1);
    setWhy('');
    setDraft(null);
    setBusy(true);
    void draftFor(nextId)
      .then((next) => {
        setDraft(next);
      })
      .catch((reason) => {
        setError(errorText(reason));
      })
      .finally(() => {
        setBusy(false);
      });
  };

  const close = () => {
    if (advancing.current) {
      advancing.current = false;
      return;
    }
    onClose();
  };

  if (draft) {
    const name = draft.role.versions[draft.role.versions.length - 1]?.name ?? '它';
    return (
      <SaveCard
        open
        action="team_revise"
        title={
          '给「' + name + '」配上「' + skill.name + '」' +
          (total > 1 ? '（' + (done + 1) + '/' + total + '）' : '')
        }
        details={draft.details}
        why={why}
        onWhyChange={setWhy}
        onClose={close}
        onSaved={saved}
      />
    );
  }

  if (busy) {
    return (
      <Dialog open onOpenChange={(next) => !next && close()}>
        <DialogContent
          className="max-w-[420px]"
          showCloseButton={false}
          data-kind="give-role-loading"
        >
          <DialogHeader>
            <DialogTitle className="text-4 font-medium text-ink">正在准备改档卡…</DialogTitle>
            <DialogDescription className="text-2 text-ink-3">
              {total > 1 ? '这是 ' + (done + 1) + ' / ' + total + ' 个人。' : ''}
              每个人各自出一张 team_revise 卡，点了才写。
            </DialogDescription>
          </DialogHeader>
        </DialogContent>
      </Dialog>
    );
  }

  return (
    <PickDialog
      open
      onClose={close}
      title={'给角色配上「' + skill.name + '」'}
      description="配上就是改它的档案、升一版，做事时用到就加载。Kind 自己用的、默认角色带的不在这里配。"
      placeholder="搜名字或职责…"
      groups={groups}
      unit="个人"
      onPick={(ids) => void pick(ids)}
      footer={
        error ? (
          <span className="text-fail">{error}</span>
        ) : people === null ? (
          '正在读团队…'
        ) : active.length === 0 ? (
          '团队里还没有在职的人。先去团队页招一个。'
        ) : undefined
      }
    />
  );
}

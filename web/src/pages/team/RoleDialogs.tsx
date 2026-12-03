/**
 * 员工档案上的浮层和卡：派活、聊聊、试岗重做、加技能、换模型、保存卡、停用卡。
 *
 * 保存卡和 Kind 卡走同一个登记动作：先 action-describe 拿程序填的事实，点确认才
 * action-act 写入；过期拒绝时把原因留在卡上，页面草稿还在。
 */

import { useEffect, useMemo, useState } from 'react';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import type { SkillRowView } from '@/data/generated/SkillRowView';
import type { TeamModelView } from '@/data/generated/TeamModelView';
import type { TeamRoleStatus } from '@/data/generated/TeamRoleStatus';
import type { TeamRoleView } from '@/data/generated/TeamRoleView';
import type { TeamVersionView } from '@/data/generated/TeamVersionView';
import {
  actionAct,
  actionDescribe,
  fetchModelSettings,
  ServiceHttpError,
  skillList,
} from '@/data/service';
import { useKindStore } from '@/pages/kind/kindStore';
import { toast } from 'sonner';
import { cn } from '@/lib/utils';
import { Avatar, PANEL } from './roleParts';

function errorText(reason: unknown): string {
  if (reason instanceof ServiceHttpError && reason.detail) return reason.detail;
  if (reason instanceof Error) return reason.message;
  return String(reason);
}

/* ───────────── 保存卡：页面改档 / 停用都走这里 ───────────── */

export function SaveCard({
  open,
  action,
  title,
  details,
  why,
  onWhyChange,
  onClose,
  onSaved,
  onReloadDraft,
}: {
  open: boolean;
  action: 'team_revise' | 'team_set_status';
  title: string;
  details: Record<string, unknown> | null;
  /** 改档必填的一句为什么；停用卡不传。 */
  why?: string;
  onWhyChange?: (value: string) => void;
  onClose: () => void;
  onSaved: () => void;
  /** 过期时重读最新版本、保留那份改动；返回新的 details。 */
  onReloadDraft?: () => Promise<Record<string, unknown> | null>;
}) {
  const [facts, setFacts] = useState<{ name: string; value: string }[] | null>(null);
  const [describing, setDescribing] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [describeError, setDescribeError] = useState<string | null>(null);
  const [reloading, setReloading] = useState(false);

  useEffect(() => {
    if (!open || !details) return;
    let alive = true;
    setFacts(null);
    setDescribeError(null);
    setError(null);
    setDescribing(true);
    void actionDescribe(action, details)
      .then((response) => {
        if (!alive) return;
        setFacts(response.facts);
      })
      .catch((reason) => {
        if (!alive) return;
        setDescribeError(errorText(reason));
      })
      .finally(() => {
        if (alive) setDescribing(false);
      });
    return () => {
      alive = false;
    };
  }, [open, action, details]);

  const confirm = async () => {
    if (!details || saving) return;
    if (action === 'team_revise' && !(why ?? '').trim()) {
      setError('写一句为什么再保存；这句话会进新版本，不能由 Kind 代写。');
      return;
    }
    setSaving(true);
    setError(null);
    try {
      const payload =
        action === 'team_revise' ? { ...details, changeReason: (why ?? '').trim() } : details;
      const response = await actionAct(action, payload);
      if (response.summary) toast(response.summary);
      onSaved();
      onClose();
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setSaving(false);
    }
  };

  const reload = async () => {
    if (!onReloadDraft || reloading) return;
    setReloading(true);
    try {
      const next = await onReloadDraft();
      if (!next) {
        setError('没能读到最新版本；草稿还在，稍后再试。');
      }
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setReloading(false);
    }
  };

  const stale = error !== null && /版/.test(error) && /草稿没保存|拒绝/.test(error);

  return (
    <Dialog open={open} onOpenChange={(next) => !next && onClose()}>
      <DialogContent className="max-h-[calc(100vh-2rem)] max-w-[520px] overflow-y-auto" data-kind="role-save-card" data-action={action}>
        <DialogHeader>
          <DialogTitle className="text-4 font-medium text-ink">{title}</DialogTitle>
          <DialogDescription className="text-2 text-ink-3">
            {action === 'team_revise'
              ? '点保存才写，写成一版；记下改了什么、为什么、谁定的。'
              : '停用不接新活；已经派了的任务照常跑完。随时能重新启用。'}
          </DialogDescription>
        </DialogHeader>

        {describing ? <p className="py-2 text-2 text-ink-3">正在核对当前版本…</p> : null}
        {describeError ? (
          <p data-kind="role-save-error" className="rounded-btn bg-fail-soft px-2.5 py-2 text-2 text-fail">
            {describeError}
          </p>
        ) : null}
        {facts ? (
          <div className={cn(PANEL, 'divide-y divide-line')} data-kind="role-save-facts">
            {facts.map((fact) => (
              <div key={fact.name} className="flex items-baseline gap-3 px-3.5 py-2">
                <span className="w-16 shrink-0 text-1 text-ink-3">{fact.name}</span>
                <span className="min-w-0 flex-1 text-2 leading-5 text-ink-2">{fact.value}</span>
              </div>
            ))}
          </div>
        ) : null}

        {action === 'team_revise' ? (
          <label className="block">
            <span className="mb-1 block text-1 text-ink-3">为什么（必填一句；这是你的话，不代写）</span>
            <input
              data-kind="role-save-why"
              value={why ?? ''}
              onChange={(event) => onWhyChange?.(event.target.value)}
              placeholder="例如：你说要它能查网页、写结论文件"
              className="w-full rounded-btn border border-line-2 bg-pane px-2.5 py-2 text-2 text-ink outline-none placeholder:text-ink-3 focus:border-ink-3/40"
            />
          </label>
        ) : null}

        {error ? (
          <div data-kind="role-save-error" className="rounded-btn bg-fail-soft px-2.5 py-2 text-2 leading-5 text-fail">
            <p>{error}</p>
            {stale && onReloadDraft ? (
              <button
                type="button"
                data-kind="role-save-reload"
                disabled={reloading}
                onClick={() => void reload()}
                className="mt-1.5 rounded-btn border border-fail/40 px-2 py-0.5 text-1 text-fail hover:bg-fail-soft"
              >
                {reloading ? '正在重读…' : '重读最新版本，保留这份改动'}
              </button>
            ) : null}
          </div>
        ) : null}

        <div className="flex justify-end gap-2 pt-1">
          <button
            type="button"
            onClick={onClose}
            className="rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 hover:bg-hover"
          >
            取消
          </button>
          <button
            type="button"
            data-kind="role-save-confirm"
            disabled={saving || !details || facts === null}
            onClick={() => void confirm()}
            className={cn(
              'rounded-btn px-3 py-1.5 text-2 transition-opacity',
              saving || !details || facts === null
                ? 'cursor-not-allowed bg-hover text-ink-3'
                : 'bg-ink text-content hover:opacity-90',
            )}
          >
            {saving ? '保存中…' : '保存'}
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

/* ───────────── 加技能：就地浮层，不跳能力页 ───────────── */

export function SkillPicker({
  role,
  open,
  onClose,
  onPick,
}: {
  role: TeamRoleView;
  open: boolean;
  onClose: () => void;
  onPick: (ids: string[]) => void;
}) {
  const [skills, setSkills] = useState<SkillRowView[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<string[]>([]);
  const current = useMemo(
    () => new Set(role.versions[role.versions.length - 1]?.skills ?? []),
    [role],
  );

  useEffect(() => {
    if (!open) return;
    setSelected([]);
    setError(null);
    let alive = true;
    void skillList()
      .then((response) => {
        if (alive) setSkills(response.skills);
      })
      .catch((reason) => {
        if (alive) setError(errorText(reason));
      });
    return () => {
      alive = false;
    };
  }, [open]);

  const toggle = (id: string) => {
    setSelected((items) =>
      items.includes(id) ? items.filter((item) => item !== id) : [...items, id],
    );
  };

  // 只列能力页装了的技能/MCP；Kind 自己用的、默认角色带的（heldBy）不在这里配。
  const rows = (skills ?? []).filter((skill) => !current.has(skill.id) && !skill.heldBy);
  return (
    <Dialog open={open} onOpenChange={(next) => !next && onClose()}>
      <DialogContent className="max-h-[calc(100vh-2rem)] max-w-[520px] overflow-y-auto" data-kind="role-skill-picker">
        <DialogHeader>
          <DialogTitle className="text-4 font-medium text-ink">给{role.versions[role.versions.length - 1]?.name ?? '它'}加技能</DialogTitle>
          <DialogDescription className="text-2 text-ink-3">
            只列能力页里装了的；做事时用到就加载，不用不占地方。
          </DialogDescription>
        </DialogHeader>
        {error ? <p className="text-2 text-fail">{error}</p> : null}
        {!skills && !error ? <p className="text-2 text-ink-3">正在读能力页…</p> : null}
        {skills && rows.length === 0 ? (
          <p className="text-2 text-ink-3">
            能力页里没有可加的技能了。
            <button
              type="button"
              onClick={() => { onClose(); window.location.hash = '#ability'; }}
              className="ml-1 text-ink-2 underline decoration-line-2 underline-offset-2 hover:text-ink"
            >
              到能力页装
            </button>
          </p>
        ) : null}
        <div className={cn(PANEL, 'max-h-[320px] overflow-y-auto')}>
          {rows.map((skill) => (
            <label
              key={skill.id}
              data-kind="role-skill-option"
              className="flex cursor-pointer items-start gap-3 border-b border-line px-3.5 py-2 last:border-b-0 hover:bg-hover/60"
            >
              <input
                type="checkbox"
                className="mt-1"
                checked={selected.includes(skill.id)}
                onChange={() => toggle(skill.id)}
              />
              <span className="min-w-0 flex-1">
                <span className="block text-3 text-ink">{skill.name}</span>
                <span className="block truncate text-1 text-ink-3">
                  {sourceLabel(skill.sourceKind)} · {skill.when || '没有写什么时候用'}
                </span>
              </span>
            </label>
          ))}
        </div>
        <div className="flex justify-end gap-2 pt-1">
          <button
            type="button"
            onClick={() => { onClose(); window.location.hash = '#ability'; }}
            className="mr-auto rounded-btn px-2 py-1.5 text-1 text-ink-3 hover:bg-hover hover:text-ink"
          >
            到能力页装
          </button>
          <button
            type="button"
            onClick={onClose}
            className="rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 hover:bg-hover"
          >
            取消
          </button>
          <button
            type="button"
            data-kind="role-skill-add"
            disabled={selected.length === 0}
            onClick={() => {
              onPick(selected);
              onClose();
            }}
            className={cn(
              'rounded-btn px-3 py-1.5 text-2',
              selected.length ? 'bg-ink text-content hover:opacity-90' : 'cursor-not-allowed bg-hover text-ink-3',
            )}
          >
            加上{selected.length ? '（' + selected.length + '）' : ''}
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function sourceLabel(kind: string): string {
  const labels: Record<string, string> = {
    bundled: '内置',
    plugin: '插件',
    local: '你装的',
    github_release: '你装的',
    tag: '你装的',
    branch: '你装的',
    commit: '你装的',
    kind_written: 'Kind 写的',
  };
  return labels[kind] ?? kind;
}

/* ───────────── 换模型 ───────────── */

interface ModelOption {
  connection: string;
  connectionName: string;
  model: string;
  modelName: string;
  effort?: string;
}

export function ModelPicker({
  open,
  current,
  onClose,
  onPick,
}: {
  open: boolean;
  current: TeamVersionView;
  onClose: () => void;
  onPick: (model: TeamModelView | null) => void;
}) {
  const [options, setOptions] = useState<ModelOption[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [picked, setPicked] = useState<ModelOption | null>(null);

  useEffect(() => {
    if (!open) return;
    setPicked(null);
    setError(null);
    setOptions(null);
    let alive = true;
    void fetchModelSettings()
      .then((response) => {
        if (!alive) return;
        const out: ModelOption[] = [];
        for (const connection of response.settings.connections) {
          const listed = response.listed[connection.id]?.models ?? [];
          const models =
            listed.length > 0
              ? listed
              : (connection.models ?? []).map((row) => ({ ...row, efforts: [] as string[] }));
          for (const model of models) {
            out.push({
              connection: connection.id,
              connectionName: connection.name,
              model: model.id,
              modelName: model.name || model.id,
              effort: (model as { efforts?: string[] }).efforts?.[0],
            });
          }
        }
        setOptions(out);
      })
      .catch((reason) => {
        if (alive) setError(errorText(reason));
      });
    return () => {
      alive = false;
    };
  }, [open]);

  const currentLabel = current.model
    ? current.model.connection + ' · ' + current.model.model
    : '跟着 Kind';
  return (
    <Dialog open={open} onOpenChange={(next) => !next && onClose()}>
      <DialogContent className="max-h-[calc(100vh-2rem)] max-w-[520px] overflow-y-auto" data-kind="role-model-picker">
        <DialogHeader>
          <DialogTitle className="text-4 font-medium text-ink">换模型</DialogTitle>
          <DialogDescription className="text-2 text-ink-3">
            现在：{currentLabel}。只影响之后派给它的活；正在做的还用开始时那一版。
          </DialogDescription>
        </DialogHeader>
        {error ? <p className="text-2 text-fail">{error}</p> : null}
        {!options && !error ? <p className="text-2 text-ink-3">正在读连接…</p> : null}
        <div className={cn(PANEL, 'max-h-[320px] overflow-y-auto')}>
          <button
            type="button"
            data-kind="role-model-option"
            data-model="follow"
            onClick={() => setPicked(null)}
            className={cn(
              'flex w-full items-center gap-3 border-b border-line px-3.5 py-2 text-left last:border-b-0 hover:bg-hover/60',
              picked === null && 'bg-hover/60',
            )}
          >
            <span className="min-w-0 flex-1">
              <span className="block text-3 text-ink">跟着 Kind</span>
              <span className="block text-1 text-ink-3">你换 Kind 的模型，它跟着换</span>
            </span>
            <span className="text-1 text-ink-3">{current.model ? '' : '现在用的'}</span>
          </button>
          {(options ?? []).map((option) => (
            <button
              key={option.connection + ':' + option.model}
              type="button"
              data-kind="role-model-option"
              data-model={option.connection + ':' + option.model}
              onClick={() => setPicked(option)}
              className={cn(
                'flex w-full items-center gap-3 border-b border-line px-3.5 py-2 text-left last:border-b-0 hover:bg-hover/60',
                picked?.connection === option.connection && picked.model === option.model && 'bg-hover/60',
              )}
            >
              <span className="min-w-0 flex-1">
                <span className="block truncate text-3 text-ink">{option.modelName}</span>
                <span className="block truncate text-1 text-ink-3">
                  {option.connectionName}
                  {option.effort ? ' · 推理 ' + option.effort : ''}
                </span>
              </span>
            </button>
          ))}
        </div>
        <div className="flex justify-end gap-2 pt-1">
          <button
            type="button"
            onClick={onClose}
            className="rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 hover:bg-hover"
          >
            取消
          </button>
          <button
            type="button"
            data-kind="role-model-apply"
            onClick={() => {
              onPick(
                picked
                  ? {
                      connection: picked.connection,
                      model: picked.model,
                      effort: picked.effort ?? null,
                    }
                  : null,
              );
              onClose();
            }}
            className="rounded-btn bg-ink px-3 py-1.5 text-2 text-content hover:opacity-90"
          >
            换成这个
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

/* ───────────── 派活 ───────────── */

function sendToKind(text: string, path: string, title: string): Promise<boolean> {
  return useKindStore.getState().send(text, {
    source: { path, title, group: 'team' },
  });
}

export function AssignDialog({
  role,
  name,
  version,
  open,
  onClose,
}: {
  role: TeamRoleView;
  name: string;
  version: number;
  open: boolean;
  onClose: () => void;
}) {
  const [text, setText] = useState('');
  const [sending, setSending] = useState(false);
  const paused = role.status === 'disabled';
  return (
    <Dialog open={open} onOpenChange={(next) => !next && onClose()}>
      <DialogContent className="max-w-[480px]" data-kind="role-assign-dialog">
        <DialogHeader>
          <DialogTitle className="text-4 font-medium text-ink">派活给{name}</DialogTitle>
          <DialogDescription className="text-2 text-ink-3">
            说一句要它做什么。Kind 会补上目录、验收和要用的工具，出一张任务卡给你点。
          </DialogDescription>
        </DialogHeader>
        <textarea
          autoFocus
          data-kind="role-assign-text"
          rows={3}
          value={text}
          onChange={(event) => setText(event.target.value)}
          placeholder="例如：把 3 家竞品的定价页整理成表，标来源和抓取日期"
          className="mt-1 w-full resize-none rounded-btn border border-line-2 bg-pane px-2.5 py-2 text-3 leading-6 text-ink outline-none placeholder:text-ink-3 focus:border-ink-3/40"
        />
        {paused ? <p className="mt-1 text-1 text-wait">它停用了：派之前先重新启用。</p> : null}
        <div className="mt-3 flex justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 hover:bg-hover"
          >
            取消
          </button>
          <button
            type="button"
            data-kind="role-assign-submit"
            disabled={!text.trim() || paused || sending}
            onClick={async () => {
              if (!text.trim() || sending) return;
              setSending(true);
              const accepted = await sendToKind(
                '给' + name + '派活：' + text.trim() + '。角色 id：' + role.id + '（第 ' + version + ' 版）。',
                'role:' + role.id + ':assign',
                '团队 › ' + name + ' › 派活',
              );
              setSending(false);
              if (accepted) {
                toast('Kind 在起草任务卡…', {
                  description: '卡出在 Kind 对话里；点了才派。',
                });
                setText('');
                onClose();
              }
            }}
            className={cn(
              'rounded-btn px-3 py-1.5 text-2',
              text.trim() && !paused && !sending
                ? 'bg-ink text-content hover:opacity-90'
                : 'cursor-not-allowed bg-hover text-ink-3',
            )}
          >
            {sending ? '送到 Kind…' : '交给 Kind 起草'}
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

/* ───────────── 和它聊聊 ───────────── */

export function TalkDialog({
  role,
  name,
  how,
  works,
  open,
  onClose,
  onReportToKind,
}: {
  role: TeamRoleView;
  name: string;
  how: string[];
  works: TeamRoleView['works'];
  open: boolean;
  onClose: () => void;
  onReportToKind: (text: string) => Promise<boolean>;
}) {
  const [said, setSaid] = useState<{ you: string; it: string }[]>([]);
  const [text, setText] = useState('');
  const last = works.find((work) => work.word !== '在做');
  const correction = (value: string) => /以后|别再|不要|应该|改成/.test(value);

  const send = async () => {
    const value = text.trim();
    if (!value) return;
    setText('');
    if (correction(value)) {
      const accepted = await onReportToKind(value);
      setSaid([
        ...said,
        {
          you: value,
          it: accepted
            ? '这是要改我的做法，我不能自己改。已经报给 Kind：它会起草一版改动，你点了头才生效。'
            : '这是要改我的做法，我不能自己改；刚才没送到 Kind，连上内核后再说一次。',
        },
      ]);
      return;
    }
    const basis = how.length
      ? how.slice(0, 2).join('；')
      : '我还没写过怎么做，只有入职时那一句。';
    setSaid([
      ...said,
      {
        you: value,
        it: last
          ? '上一件「' + last.title + '」我是这么做的：' + basis + '。结果是「' + last.word + '」。要看实际过程，可以打开那件事的记录。'
          : '我还没做过事。你想先让我做什么？',
      },
    ]);
  };

  const examples = [
    last ? '「' + last.title + '」你是怎么做的？' : '你擅长什么？',
    '以后结论先写值不值得做',
  ];
  return (
    <Dialog open={open} onOpenChange={(next) => !next && onClose()}>
      <DialogContent className="max-w-[520px]" data-kind="role-talk-dialog">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2 text-4 font-medium text-ink">
            <Avatar name={name} color={role.versions[role.versions.length - 1]?.color} size="sm" />
            和{name}聊聊
          </DialogTitle>
          <DialogDescription className="text-2 text-ink-3">
            问它怎么想的、为什么这么做。关上就结束，它不会一直开着；要它改做法，它会报给 Kind，过你点头。
          </DialogDescription>
        </DialogHeader>
        <div className="mt-2 flex max-h-[320px] min-h-[120px] flex-col gap-3 overflow-y-auto">
          {said.length ? (
            said.map((turn, index) => (
              <div key={String(index) + turn.you} className="flex flex-col gap-1.5">
                <div className="ml-10 self-end rounded-card bg-hover px-3 py-1.5 text-2 leading-5 text-ink">
                  {turn.you}
                </div>
                <div className="flex gap-2 text-2 leading-6 text-ink-2">
                  <Avatar name={name} color={role.versions[role.versions.length - 1]?.color} size="sm" />
                  <span>{turn.it}</span>
                </div>
              </div>
            ))
          ) : (
            <div className="flex flex-wrap gap-1.5">
              {examples.map((example) => (
                <button
                  key={example}
                  type="button"
                  onClick={() => setText(example)}
                  className="rounded-btn border border-line px-2 py-0.5 text-1 leading-5 text-ink-3 hover:bg-hover hover:text-ink"
                >
                  {example}
                </button>
              ))}
            </div>
          )}
        </div>
        <form
          className="mt-2 flex items-center gap-2 rounded-card border border-line-2 px-3 py-1.5"
          onSubmit={(event) => {
            event.preventDefault();
            void send();
          }}
        >
          <input
            data-kind="role-talk-input"
            value={text}
            onChange={(event) => setText(event.target.value)}
            placeholder={'跟' + name + '说…'}
            className="min-w-0 flex-1 bg-transparent text-2 text-ink outline-none placeholder:text-ink-3"
          />
          <button
            type="submit"
            data-kind="role-talk-send"
            disabled={!text.trim()}
            className="text-ink-3 hover:text-ink disabled:opacity-40"
            aria-label="发送"
          >
            发送
          </button>
        </form>
      </DialogContent>
    </Dialog>
  );
}

/* ───────────── 试岗：重做最近一件 ───────────── */

export function TryAgainDialog({
  role,
  name,
  works,
  open,
  onClose,
}: {
  role: TeamRoleView;
  name: string;
  works: TeamRoleView['works'];
  open: boolean;
  onClose: () => void;
}) {
  const done = works.filter((work) => work.word === '通过' || work.word === '打回后通过' || work.word === '打回' || work.word === '在等你看');
  const [picked, setPicked] = useState(done[0]?.taskId ?? '');
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const paused = role.status === 'disabled';

  return (
    <Dialog open={open} onOpenChange={(next) => !next && onClose()}>
      <DialogContent className="max-h-[calc(100vh-2rem)] max-w-[520px] overflow-y-auto" data-kind="role-try-again-dialog">
        <DialogHeader>
          <DialogTitle className="text-4 font-medium text-ink">试岗：重做最近一件</DialogTitle>
          <DialogDescription className="text-2 text-ink-3">
            选一件它做过的，按原来的要求和 DoD 再做一遍；结果进履历，Kind 会把两次的差别说给你听。
          </DialogDescription>
        </DialogHeader>
        {done.length === 0 ? (
          <p className="text-2 text-ink-3">还没做过事；先派一件再试。</p>
        ) : (
          <div className={PANEL + ' max-h-[280px] overflow-y-auto'}>
            {done.map((work) => (
              <label
                key={work.taskId}
                className="flex cursor-pointer items-start gap-3 border-b border-line px-3.5 py-2 last:border-b-0 hover:bg-hover/60"
              >
                <input
                  type="radio"
                  name="role-try-again-task"
                  className="mt-1"
                  checked={picked === work.taskId}
                  onChange={() => setPicked(work.taskId)}
                />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-3 text-ink">{work.title}</span>
                  <span className="block text-1 text-ink-3">
                    {work.word}
                    {work.gives ? ' · ' + work.gives : ''}
                  </span>
                </span>
              </label>
            ))}
          </div>
        )}
        {paused ? <p className="text-1 text-wait">它停用了：试之前先重新启用。</p> : null}
        {error ? <p className="text-2 text-fail">{error}</p> : null}
        <div className="flex justify-end gap-2 pt-1">
          <button
            type="button"
            onClick={onClose}
            className="rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 hover:bg-hover"
          >
            取消
          </button>
          <button
            type="button"
            data-kind="role-try-again-submit"
            disabled={!picked || paused || sending}
            onClick={async () => {
              const work = done.find((item) => item.taskId === picked);
              if (!work) return;
              setSending(true);
              setError(null);
              const accepted = await sendToKind(
                '试岗：让' + name + '把「' + work.title + '」按原来的要求和 DoD 再做一遍' +
                  '（原任务 id：' + work.taskId + '；角色 id：' + role.id + '）。' +
                  '原要求：' + work.requirement + '。DoD：' + work.dod + '。' +
                  '结果进它的履历；做完跟原来那件对比一下，把差别说给我听。',
                'role:' + role.id + ':try-again',
                '团队 › ' + name + ' › 试岗',
              );
              setSending(false);
              if (accepted) {
                toast('试岗派出去了：跑完 Kind 会把两次的差别说给你听。');
                onClose();
              } else {
                setError('没送到 Kind；连上内核后再试。');
              }
            }}
            className={cn(
              'rounded-btn px-3 py-1.5 text-2',
              picked && !paused && !sending
                ? 'bg-ink text-content hover:opacity-90'
                : 'cursor-not-allowed bg-hover text-ink-3',
            )}
          >
            {sending ? '送到 Kind…' : '按原要求再做一遍'}
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

/** 给页面用的状态词；停用卡的标题。 */
export function statusCardTitle(name: string, status: TeamRoleStatus): string {
  return status === 'disabled' ? '重新启用「' + name + '」' : '停用「' + name + '」';
}

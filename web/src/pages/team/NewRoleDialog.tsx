/**
 * 新建角色：说一句要什么样的人，Kind 起草完整档案；列出来给用户看和改名字。
 * 点「入职」写第 1 版；点「先试岗」写草稿（不进名册），再让 Kind 派一件小事，
 * 跑完由 Kind 出「入职 / 不要了」卡。
 *
 * 页面按钮和 Kind 卡走同一个动作：入职 team_onboard、试岗 team_probation；
 * 这里调 action-act，卡上的确认由同一个动作执行；两边都带同一个 requestId。
 */

import { useEffect, useMemo, useState } from 'react';
import { toast } from 'sonner';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { actionAct } from '@/data/service';
import { ServiceHttpError } from '@/data/service';
import { useKindStore } from '@/pages/kind/kindStore';
import { useProjectStore } from '@/pages/project/projectStore';
import { useTeamStore } from './teamStore';
import { cn } from '@/lib/utils';

const EXAMPLES = [
  '招一个帮我查竞品定价、写对比表的人',
  '招一个把资料写成每周简报的人',
  '招一个跑实测、只认实际结果的评测员',
];

interface DraftFields {
  requestId: string;
  name: string;
  color?: string;
  summary?: string;
  responsible?: string;
  how?: string;
  selfCheck?: string;
  notDo?: string;
  skills?: string[];
  model?: { connection: string; model: string; effort?: string } | null;
  writeFiles?: boolean;
  runCommands?: boolean;
  knowledge?: { materialId: string; mode: string }[];
  projectId?: string | null;
  originalWords: string;
}

function asDraft(value: unknown): DraftFields | null {
  if (!value || typeof value !== 'object') return null;
  const record = value as Record<string, unknown>;
  if (typeof record.requestId !== 'string' || !record.requestId.trim()) return null;
  if (typeof record.name !== 'string' || !record.name.trim()) return null;
  if (typeof record.originalWords !== 'string' || !record.originalWords.trim()) return null;
  if (typeof record.responsible !== 'string' || typeof record.how !== 'string') return null;
  return record as unknown as DraftFields;
}

const EMPTY_DRAFT: null = null;

function Field({ label, value }: { label: string; value: string }) {
  return (
    <div className="min-w-0">
      <div className="text-1 text-ink-3">{label}</div>
      <div className="mt-0.5 whitespace-pre-wrap break-words text-2 leading-5 text-ink-2">
        {value || '（空）'}
      </div>
    </div>
  );
}

export function NewRoleDialog({
  open,
  onOpenChange,
  defaultProjectId,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  defaultProjectId: string | null;
}) {
  const bootstrap = useKindStore((state) => state.bootstrap);
  const send = useKindStore((state) => state.send);
  const views = useKindStore((state) => state.views);
  const gate = useKindStore((state) => state.gate);
  const projects = useProjectStore((state) => state.projects);
  const [sentence, setSentence] = useState('');
  const [baseline, setBaseline] = useState<string[] | null>(null);
  const [waiting, setWaiting] = useState(false);
  const [name, setName] = useState('');
  const [projectId, setProjectId] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [trialOpen, setTrialOpen] = useState(false);
  const [trial, setTrial] = useState('');
  const [trialRoleId, setTrialRoleId] = useState('');
  const [trialSubmitting, setTrialSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setSentence('');
    setBaseline(null);
    setWaiting(false);
    setName('');
    setProjectId(defaultProjectId ?? '');
    setError(null);
    setSubmitting(false);
    setTrialOpen(false);
    setTrial('');
    setTrialRoleId('');
    setTrialSubmitting(false);
    void bootstrap();
  }, [open, bootstrap, defaultProjectId]);

  const newViews = useMemo(() => {
    if (baseline === null) return [];
    const known = new Set(baseline);
    return views.filter((view) => !known.has(view.id));
  }, [views, baseline]);

  const draft = useMemo(() => {
    for (let index = newViews.length - 1; index >= 0; index -= 1) {
      const card = newViews[index]?.card;
      if (!card || card.decision || card.replaced) continue;
      const proposal = card.proposal as { options?: unknown[] } | undefined;
      for (const option of proposal?.options ?? []) {
        const details =
          option && typeof option === 'object'
            ? (option as { details?: unknown }).details
            : undefined;
        const found = asDraft(details);
        if (found) return found;
      }
    }
    return EMPTY_DRAFT;
  }, [newViews]);

  const latestAnswer = useMemo(() => {
    for (let index = newViews.length - 1; index >= 0; index -= 1) {
      const answer = newViews[index]?.answer?.text?.trim();
      if (answer) return answer;
    }
    return '';
  }, [newViews]);

  // Kind 先回话没出卡（例如反问）时，不能把按钮永远锁在「起草中」；
  // 放开重试，让用户可以换一句说法再起草。
  useEffect(() => {
    if (waiting && latestAnswer) setWaiting(false);
  }, [waiting, latestAnswer]);

  useEffect(() => {
    if (!draft) return;
    setName(draft.name);
    setProjectId(draft.projectId ?? defaultProjectId ?? '');
    setWaiting(false);
    setTrialRoleId('');
  }, [draft?.requestId, draft, defaultProjectId]);

  const startDraft = async () => {
    const text = sentence.trim();
    if (!text || waiting || gate !== 'ok') return;
    setBaseline(useKindStore.getState().views.map((view) => view.id));
    setWaiting(true);
    setError(null);
    const accepted = await send(text, {
      source: { path: 'team:new', title: '团队 › 新建角色', group: 'team' },
    });
    if (!accepted) {
      setWaiting(false);
      setError('没送到 Kind；连上内核后再试。');
    }
  };

  const rephrase = () => {
    setBaseline(useKindStore.getState().views.map((view) => view.id));
    setWaiting(false);
    setError(null);
  };

  const onboard = async () => {
    if (!draft || submitting) return;
    const trimmed = name.trim();
    if (!trimmed) {
      setError('名字不能空；改一个再入职。');
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      const response = await actionAct('team_onboard', {
        ...draft,
        name: trimmed,
        projectId: projectId || null,
      });
      toast(response.summary);
      onOpenChange(false);
      await useTeamStore.getState().refresh();
    } catch (reason) {
      setError(
        reason instanceof ServiceHttpError && reason.detail
          ? reason.detail
          : reason instanceof Error
            ? reason.message
            : String(reason),
      );
    } finally {
      setSubmitting(false);
    }
  };

  const startTrial = async () => {
    if (!draft || trialSubmitting) return;
    const sentence = trial.trim();
    const trimmed = name.trim();
    if (!trimmed) {
      setError('名字不能空；改一个再试岗。');
      return;
    }
    if (!sentence) {
      setError('写一件小事再派。');
      return;
    }
    setTrialSubmitting(true);
    setError(null);
    try {
      let roleId = trialRoleId;
      if (!roleId) {
        const response = await actionAct('team_probation', {
          ...draft,
          name: trimmed,
          projectId: projectId || null,
        });
        const created = response.data?.roleId;
        roleId = typeof created === 'string' ? created : '';
        if (!roleId) throw new Error('试岗草稿建好了，但没拿到角色 id。');
        setTrialRoleId(roleId);
      }
      const accepted = await send(
        '先试岗：让' +
          trimmed +
          '做这件小事——' +
          sentence +
          '。角色 id：' +
          roleId +
          '。跑完给我「入职 / 不要了」两个选择。',
        { source: { path: 'team:probation', title: '团队 › 先试岗', group: 'team' } },
      );
      if (!accepted) {
        setError('试岗草稿已经建好，但没送到 Kind；连上内核后点「派这件小事」再试。');
        return;
      }
      toast('先试岗：一件小事派出去了，跑完由你选入职还是不要了。');
      onOpenChange(false);
    } catch (reason) {
      setError(
        reason instanceof ServiceHttpError && reason.detail
          ? reason.detail
          : reason instanceof Error
            ? reason.message
            : String(reason),
      );
    } finally {
      setTrialSubmitting(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-[620px]" data-kind="new-role-dialog">
        <DialogHeader>
          <DialogTitle>新建角色</DialogTitle>
          <DialogDescription>
            说一句要什么样的人，Kind 起草完整档案；看过、改过名字，再点入职。
          </DialogDescription>
        </DialogHeader>

        {!draft ? (
          <div className="space-y-3 py-1">
            <label className="block">
              <span className="mb-1 block text-1 text-ink-3">你想要什么样的人</span>
              <textarea
                autoFocus
                data-kind="new-role-sentence"
                value={sentence}
                onChange={(event) => setSentence(event.target.value)}
                rows={3}
                placeholder="比如：招一个帮我查竞品定价、写对比表的人"
                className="w-full resize-none rounded-btn border border-line-2 bg-pane px-2.5 py-2 text-2 leading-5 text-ink outline-none focus:border-brand"
              />
            </label>
            <div className="flex flex-wrap gap-1.5">
              {EXAMPLES.map((example) => (
                <button
                  key={example}
                  type="button"
                  data-kind="new-role-example"
                  onClick={() => setSentence(example)}
                  className="rounded-btn border border-line px-2 py-1 text-1 text-ink-3 transition-colors hover:bg-hover hover:text-ink-2"
                >
                  {example}
                </button>
              ))}
            </div>
            {gate !== 'ok' ? (
              <p className="text-1 text-fail">Kind 现在不可用；修好根会话再起草。</p>
            ) : null}
            {waiting ? (
              <div data-kind="new-role-waiting" className="rounded-btn bg-hover px-2.5 py-2 text-2 text-ink-2">
                {latestAnswer || 'Kind 正在起草…'}
              </div>
            ) : null}
            {!waiting && latestAnswer && baseline !== null ? (
              <div className="rounded-btn bg-hover px-2.5 py-2 text-2 leading-5 text-ink-2">
                <div className="text-1 text-ink-3">Kind 说</div>
                {latestAnswer}
                <div className="mt-1 text-1 text-ink-3">
                  还没出入职卡；可以换一句说法再起草。
                </div>
              </div>
            ) : null}
            {error ? (
              <p data-kind="new-role-error" className="text-1 text-fail">
                {error}
              </p>
            ) : null}
          </div>
        ) : (
          <div className="space-y-3 py-1" data-kind="new-role-draft">
            <label className="block">
              <span className="mb-1 block text-1 text-ink-3">名字（可以改）</span>
              <input
                data-kind="new-role-name"
                value={name}
                onChange={(event) => setName(event.target.value)}
                className="h-8 w-full rounded-btn border border-line-2 bg-pane px-2 text-2 text-ink outline-none focus:border-brand"
              />
            </label>
            <div className="grid gap-3 sm:grid-cols-2">
              <Field label="一句话" value={draft.summary ?? ''} />
              <Field label="负责什么" value={draft.responsible ?? ''} />
              <Field label="怎么做" value={draft.how ?? ''} />
              <Field label="交付前自查" value={draft.selfCheck ?? ''} />
              <Field label="不做什么" value={draft.notDo ?? ''} />
              <Field
                label="技能"
                value={(draft.skills ?? []).length > 0 ? (draft.skills ?? []).join('、') : '还没配技能'}
              />
            </div>
            <div className="grid gap-3 sm:grid-cols-2">
              <Field
                label="模型"
                value={
                  draft.model
                    ? draft.model.connection + ' · ' + draft.model.model
                    : '跟着 Kind'
                }
              />
              <Field
                label="权限"
                value={
                  '写文件：' +
                  (draft.writeFiles ? '开' : '关') +
                  '；跑命令：' +
                  (draft.runCommands ? '开' : '关')
                }
              />
              <Field
                label="带着的资料"
                value={
                  (draft.knowledge ?? []).length > 0
                    ? (draft.knowledge ?? [])
                        .map((item) => item.materialId + '（' + (item.mode === 'carry' ? '带' : '查') + '）')
                        .join('、')
                    : '没有'
                }
              />
              <label className="block">
                <span className="mb-1 block text-1 text-ink-3">项目</span>
                <select
                  data-kind="new-role-project"
                  value={projectId}
                  onChange={(event) => setProjectId(event.target.value)}
                  className="h-8 w-full rounded-btn border border-line-2 bg-pane px-2 text-2 text-ink outline-none focus:border-brand"
                >
                  <option value="">个人（常驻）</option>
                  {(projects ?? []).map((project) => (
                    <option key={project.id} value={project.id}>
                      {project.name}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            <div className="rounded-btn bg-hover px-2.5 py-2 text-1 leading-4 text-ink-3">
              入职写第 1 版，谁定 = 入职，为什么 = 你说的原话：
              <span className="text-ink-2">「{draft.originalWords}」</span>
            </div>
            {trialOpen ? (
              <div
                className="rounded-btn border border-line-2 px-2.5 py-2"
                data-kind="new-role-trial"
              >
                <label className="block">
                  <span className="mb-1 block text-1 text-ink-3">
                    先试岗：让它先做的一件小事
                  </span>
                  <textarea
                    autoFocus
                    data-kind="new-role-trial-sentence"
                    value={trial}
                    onChange={(event) => setTrial(event.target.value)}
                    rows={2}
                    placeholder="比如：把这份公开定价页面的价格抄成一张对比表"
                    className="w-full resize-none rounded-btn border border-line-2 bg-pane px-2 py-1.5 text-2 leading-5 text-ink outline-none focus:border-brand"
                  />
                </label>
                <p className="mt-1 text-1 leading-4 text-ink-3">
                  草稿不进名册，也不占正式第 1 版；这件事跑完，Kind 会出「入职 / 不要了」卡。
                </p>
              </div>
            ) : null}
            {error ? (
              <p data-kind="new-role-error" className="text-1 text-fail">
                {error}
              </p>
            ) : null}
          </div>
        )}

        <DialogFooter>
          <button
            type="button"
            onClick={() => onOpenChange(false)}
            className="rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 transition-colors hover:bg-hover"
          >
            取消
          </button>
          {draft ? (
            <>
              <button
                type="button"
                data-kind="new-role-rephrase"
                onClick={rephrase}
                className="rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 transition-colors hover:bg-hover"
              >
                换一句说法
              </button>
              {!trialOpen ? (
                <button
                  type="button"
                  data-kind="new-role-probation"
                  disabled={trialSubmitting || !name.trim()}
                  onClick={() => {
                    setTrialOpen(true);
                    setError(null);
                  }}
                  className={cn(
                    'rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 transition-colors hover:bg-hover',
                    (trialSubmitting || !name.trim()) && 'cursor-not-allowed opacity-40',
                  )}
                >
                  先试岗
                </button>
              ) : (
                <button
                  type="button"
                  data-kind="new-role-trial-submit"
                  disabled={trialSubmitting || !trial.trim() || !name.trim()}
                  onClick={() => void startTrial()}
                  className={cn(
                    'rounded-btn bg-ink px-3 py-1.5 text-2 text-content transition-opacity hover:opacity-90',
                    (trialSubmitting || !trial.trim() || !name.trim()) &&
                      'cursor-not-allowed opacity-40',
                  )}
                >
                  {trialSubmitting ? '派出中…' : '派这件小事'}
                </button>
              )}
              <button
                type="button"
                data-kind="new-role-onboard"
                disabled={submitting || !name.trim()}
                onClick={() => void onboard()}
                className={cn(
                  'rounded-btn bg-ink px-3 py-1.5 text-2 text-content transition-opacity hover:opacity-90',
                  (submitting || !name.trim()) && 'cursor-not-allowed opacity-40',
                )}
              >
                {submitting ? '入职中…' : '入职'}
              </button>
            </>
          ) : (
            <button
              type="button"
              data-kind="new-role-draft-submit"
              disabled={!sentence.trim() || waiting || gate !== 'ok'}
              onClick={() => void startDraft()}
              className={cn(
                'rounded-btn bg-ink px-3 py-1.5 text-2 text-content transition-opacity hover:opacity-90',
                (!sentence.trim() || waiting || gate !== 'ok') && 'cursor-not-allowed opacity-40',
              )}
            >
              {waiting ? 'Kind 起草中…' : '让 Kind 起草'}
            </button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

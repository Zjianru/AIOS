/**
 * 新建角色：说一句要什么样的人，Kind 起草完整档案；你看到的是头像、名字和四段工作方式，
 * 名字能就地改，看过再点「入职」。试岗可选：先拿一件小事试，结果你看过再定。
 *
 * 常驻还是项目专属不在这里选：从带 ?p=<项目> 的名册新建，就是这个项目专属的；
 * 其余由 Kind 按用户话里点到的项目起草。页面按钮和 Kind 卡走同一个动作：
 * 入职 team_onboard、试岗 team_probation；这里调 action-act。
 */
import { useEffect, useMemo, useState } from 'react';
import { Sparkles } from 'lucide-react';
import { toast } from 'sonner';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { actionAct, ServiceHttpError, skillList } from '@/data/service';
import { useKindStore } from '@/pages/kind/kindStore';
import { useProjectStore } from '@/pages/project/projectStore';
import { useTeamStore } from './teamStore';

const EXAMPLES = [
  '要一个把长文改成短视频脚本的人',
  '要一个帮我回客户邮件的人，口气客气但不啰嗦',
  '要一个每周看一遍账单、提醒我哪里超支的人',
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

/** 草稿里的四段是字符串；按换行和分句拆成原型那样的列表。 */
function splitItems(value: string): string[] {
  return value
    .split(/\r?\n|；/)
    .map((item) => item.trim())
    .filter(Boolean);
}

function Section({ title, value }: { title: string; value: string }) {
  const items = splitItems(value);
  if (items.length === 0) return null;
  return (
    <div data-kind="new-role-section" data-section={title}>
      <div className="text-1 text-ink-3">{title}</div>
      <ul className="mt-0.5 list-disc space-y-0.5 pl-4 text-2 leading-5 text-ink-2 marker:text-ink-3">
        {items.map((item, index) => (
          <li key={title + '-' + index}>{item}</li>
        ))}
      </ul>
    </div>
  );
}

function DraftAvatar({ name, color }: { name: string; color?: string }) {
  const initial = Array.from(name.trim())[0] ?? '?';
  return (
    <span
      data-kind="new-role-avatar"
      aria-hidden
      className="grid size-9 shrink-0 place-items-center rounded-full text-3 font-semibold text-white"
      style={{ backgroundColor: color || 'var(--ink-3)' }}
    >
      {initial}
    </span>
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
  const [submitting, setSubmitting] = useState(false);
  const [trialOpen, setTrialOpen] = useState(false);
  const [trial, setTrial] = useState('');
  const [trialRoleId, setTrialRoleId] = useState('');
  const [trialSubmitting, setTrialSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [skillNames, setSkillNames] = useState<Record<string, string>>({});

  // 草稿里存的是技能 id；卡片上按能力库的名字显示，查不到才退回 id。
  useEffect(() => {
    if (!open) return;
    let alive = true;
    void skillList()
      .then((response) => {
        if (!alive) return;
        const names: Record<string, string> = {};
        for (const skill of response.skills) names[skill.id] = skill.name;
        setSkillNames(names);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    setSentence('');
    setBaseline(null);
    setWaiting(false);
    setName('');
    setError(null);
    setSubmitting(false);
    setTrialOpen(false);
    setTrial('');
    setTrialRoleId('');
    setTrialSubmitting(false);
    void bootstrap();
  }, [open, bootstrap]);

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
    return null;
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
    setWaiting(false);
    setTrialRoleId('');
  }, [draft?.requestId, draft]);

  // 项目不在对话框里选：从项目名册进来就是那个项目的，否则看 Kind 起草的结果。
  const projectId = defaultProjectId || draft?.projectId || '';
  const projectName = projectId
    ? ((projects ?? []).find((project) => project.id === projectId)?.name ?? '')
    : '';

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
    setTrialOpen(false);
    setTrial('');
    setTrialRoleId('');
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
          // 入职卡用草稿的 requestId；试岗加后缀，两个动作不会撞同一请求号，重试仍幂等。
          requestId: draft.requestId + ':probation',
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

  const skillText =
    (draft?.skills ?? []).map((id) => skillNames[id] ?? id).join('、') || '还没配技能';
  const knowledgeText =
    (draft?.knowledge ?? [])
      .map(
        (item) =>
          item.materialId + '（' + (item.mode === 'carry' ? '带' : '查') + '）',
      )
      .join('、') || '—';
  const permissionText = draft
    ? (draft.writeFiles ? '能写文件' : '不能写文件') +
      '，' +
      (draft.runCommands ? '能跑命令' : '不能跑命令')
    : '';
  const modelText = draft?.model
    ? draft.model.connection + ' · ' + draft.model.model
    : '跟着 Kind';
  const whereText = projectId
    ? projectName
      ? '只在「' + projectName + '」'
      : '项目专属'
    : '常驻，哪个项目都能派';

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        className="max-h-[calc(100vh-2rem)] max-w-[560px] overflow-y-auto"
        data-kind="new-role-dialog"
      >
        <DialogHeader>
          <DialogTitle className="text-4 font-medium text-ink">新建角色</DialogTitle>
          <DialogDescription className="text-2 text-ink-3">
            说一句要什么样的人，Kind 起草档案；你看过再让它入职。
          </DialogDescription>
        </DialogHeader>

        {!draft ? (
          <div className="space-y-3 py-1">
            <textarea
              autoFocus
              data-kind="new-role-sentence"
              value={sentence}
              onChange={(event) => setSentence(event.target.value)}
              rows={3}
              placeholder="要一个……的人"
              className="w-full resize-none rounded-btn border border-line-2 bg-pane px-2.5 py-2 text-3 leading-6 text-ink outline-none placeholder:text-ink-3 focus:border-ink-3/40"
            />
            <div className="flex flex-wrap gap-1.5">
              {EXAMPLES.map((example) => (
                <button
                  key={example}
                  type="button"
                  data-kind="new-role-example"
                  onClick={() => setSentence(example)}
                  className="rounded-btn border border-line px-2 py-0.5 text-1 leading-5 text-ink-3 transition-colors hover:bg-hover hover:text-ink"
                >
                  {example}
                </button>
              ))}
            </div>
            {gate !== 'ok' ? (
              <p className="text-1 text-fail">Kind 现在不可用；修好根会话再起草。</p>
            ) : null}
            {waiting ? (
              <div
                data-kind="new-role-waiting"
                className="rounded-btn bg-hover px-2.5 py-2 text-2 text-ink-2"
              >
                {latestAnswer || 'Kind 在起草…'}
              </div>
            ) : null}
            {!waiting && latestAnswer && baseline !== null ? (
              <div className="rounded-btn bg-hover px-2.5 py-2 text-2 leading-5 text-ink-2">
                <div className="text-1 text-ink-3">Kind 说</div>
                {latestAnswer}
                <div className="mt-1 text-1 text-ink-3">
                  还没出草稿；可以换一句说法再起草。
                </div>
              </div>
            ) : null}
            {error ? (
              <p data-kind="new-role-error" className="text-1 text-fail">
                {error}
              </p>
            ) : null}
            <div className="flex justify-end gap-2 pt-1">
              <button
                type="button"
                onClick={() => onOpenChange(false)}
                className="rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 transition-colors hover:bg-hover"
              >
                取消
              </button>
              <button
                type="button"
                data-kind="new-role-draft-submit"
                disabled={!sentence.trim() || waiting || gate !== 'ok'}
                onClick={() => void startDraft()}
                className={
                  'inline-flex items-center gap-1.5 rounded-btn px-3 py-1.5 text-2 transition-opacity ' +
                  (sentence.trim() && !waiting && gate === 'ok'
                    ? 'bg-ink text-content hover:opacity-90'
                    : 'cursor-not-allowed bg-hover text-ink-3')
                }
              >
                <Sparkles className="size-3.5" />
                {waiting ? 'Kind 在起草…' : '让 Kind 起草'}
              </button>
            </div>
          </div>
        ) : (
          <div className="space-y-2.5 py-1" data-kind="new-role-draft">
            <div className="rounded-card border border-line bg-pane/40 p-3.5">
              <div className="flex items-center gap-3">
                <DraftAvatar name={name} color={draft.color} />
                <div className="min-w-0 flex-1">
                  <input
                    data-kind="new-role-name"
                    aria-label="名字"
                    value={name}
                    onChange={(event) => setName(event.target.value)}
                    className="w-full bg-transparent text-4 font-medium text-ink outline-none"
                  />
                  {draft.summary ? (
                    <div className="truncate text-2 text-ink-2">{draft.summary}</div>
                  ) : null}
                </div>
              </div>
              <div className="mt-3 grid gap-2.5">
                <Section title="负责什么" value={draft.responsible ?? ''} />
                <Section title="怎么做" value={draft.how ?? ''} />
                <Section title="交付前自查" value={draft.selfCheck ?? ''} />
                <Section title="不做什么" value={draft.notDo ?? ''} />
                <div className="flex flex-wrap gap-x-4 gap-y-1 text-2 text-ink-2">
                  <span>
                    <span className="text-ink-3">技能 </span>
                    {skillText}
                  </span>
                  <span>
                    <span className="text-ink-3">带着 </span>
                    {knowledgeText}
                  </span>
                  <span>
                    <span className="text-ink-3">权限 </span>
                    {permissionText}
                  </span>
                  <span>
                    <span className="text-ink-3">模型 </span>
                    {modelText}
                  </span>
                  <span data-kind="new-role-where">
                    <span className="text-ink-3">在哪 </span>
                    {whereText}
                  </span>
                </div>
              </div>
            </div>

            <div className="text-1 text-ink-3">
              哪里不对，直接改名字，或回去换一句说法；入职后档案里每一项都能改。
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
                  先拿一件小事试；它暂时不进名册。跑完 Kind 会出「入职 / 不要了」卡。
                </p>
                <div className="mt-2 flex justify-end">
                  <button
                    type="button"
                    data-kind="new-role-trial-submit"
                    disabled={trialSubmitting || !trial.trim() || !name.trim()}
                    onClick={() => void startTrial()}
                    className={
                      'rounded-btn px-3 py-1.5 text-2 transition-opacity ' +
                      (trialSubmitting || !trial.trim() || !name.trim()
                        ? 'cursor-not-allowed bg-hover text-ink-3'
                        : 'bg-ink text-content hover:opacity-90')
                    }
                  >
                    {trialSubmitting ? '派出中…' : '派这件小事'}
                  </button>
                </div>
              </div>
            ) : null}

            {error ? (
              <p data-kind="new-role-error" className="text-1 text-fail">
                {error}
              </p>
            ) : null}

            <div className="flex flex-wrap items-center gap-2 pt-1">
              <button
                type="button"
                data-kind="new-role-rephrase"
                onClick={rephrase}
                className="rounded-btn px-2 py-1.5 text-2 text-ink-3 transition-colors hover:bg-hover hover:text-ink"
              >
                ← 换一句说法
              </button>
              <button
                type="button"
                data-kind="new-role-probation"
                disabled={trialSubmitting || !name.trim()}
                onClick={() => {
                  setTrialOpen((open) => !open);
                  setError(null);
                }}
                className={
                  'ml-auto rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 transition-colors hover:bg-hover ' +
                  (trialSubmitting || !name.trim() ? 'cursor-not-allowed opacity-40' : '')
                }
                title="可选：先拿一件小事试，你看过结果再定"
              >
                先试岗
              </button>
              <button
                type="button"
                data-kind="new-role-onboard"
                disabled={submitting || !name.trim()}
                onClick={() => void onboard()}
                className={
                  'rounded-btn px-3 py-1.5 text-2 text-content transition-opacity ' +
                  (submitting || !name.trim()
                    ? 'cursor-not-allowed bg-hover text-ink-3'
                    : 'bg-ink hover:opacity-90')
                }
              >
                {submitting ? '入职中…' : '入职'}
              </button>
            </div>
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}

/**
 * 流程页的对话框：新建、保存新版本、归档/恢复、换角色、按建议补上。
 * 对话框只收集用户的选择；真正写入走 flowActions 里的登记动作（和 Kind 卡同一条）。
 */

import { useEffect, useMemo, useState } from 'react';
import {
  ArrowLeft,
  Download,
  FilePlus2,
  History,
  LayoutTemplate,
  MessageSquare,
} from 'lucide-react';
import { toast } from 'sonner';
import { useKindStore } from '@/pages/kind/kindStore';
import { useWorkStore } from '@/pages/work/workStore';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import { useShareDialogs } from '@/components/share/ShareDialogs';
import { useShareImportStore } from '@/components/share/shareStore';
import { cn } from '@/lib/utils';
import { createFlow } from './flowActions';

const primaryButton =
  'h-8 rounded-btn bg-ink px-3 text-2 font-semibold text-content transition-opacity hover:opacity-90 disabled:opacity-50';
const ghostButton =
  'h-8 rounded-btn border border-line-2 px-3 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink disabled:opacity-50';
const inputClass =
  'h-8 w-full rounded-btn border border-line-2 bg-content px-2.5 text-2 text-ink outline-none placeholder:text-ink-3 focus:border-ink-3';
const optionRow =
  'grid w-full grid-cols-[1fr_auto] gap-x-3 gap-y-0.5 rounded-card border border-line-2 px-3 py-2.5 text-left transition-colors hover:bg-hover';

const SAY_DEFAULT = '每天早上把我关注的 5 个开源项目的新 issue 汇总一下，发给我。';

const SOURCES = [
  { id: 'blank', title: '空白开始', description: '从一站开始自己搭' },
  { id: 'say', title: '跟 Kind 说', description: '说一句要做什么，Kind 起草' },
  { id: 'distil', title: '从做过的事提炼', description: '挑一件做过几次的事，把做法整理出来' },
  { id: 'template', title: '从模板', description: '内置流程，复制一份再改' },
  { id: 'import', title: '导入', description: '别人给你的 .aios 文件，带上用到的角色和技能，不带权限' },
] as const;

type Step = 'pick' | 'blank' | 'say' | 'distil' | 'template';

export function NewFlowDialog({
  open,
  onOpenChange,
  onCreated,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: (flowId: string, version: number) => void;
}) {
  const [step, setStep] = useState<Step>('pick');
  const [name, setName] = useState('新流程');
  const [sayText, setSayText] = useState(SAY_DEFAULT);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const templates = useShareImportStore((state) => state.templates);
  const refreshTemplates = useShareImportStore((state) => state.refresh);
  const work = useWorkStore((state) => state.work);
  const refreshWork = useWorkStore((state) => state.refresh);
  const openImport = useShareDialogs((state) => state.openImport);

  useEffect(() => {
    if (!open) return;
    setStep('pick');
    setName('新流程');
    setSayText(SAY_DEFAULT);
    setBusy(false);
    setError(null);
    void refreshTemplates();
    void refreshWork();
  }, [open, refreshTemplates, refreshWork]);

  const candidates = useMemo(() => {
    const counts = new Map<string, { title: string; count: number; lastAt: number }>();
    for (const task of work?.tasks ?? []) {
      if (!task.closedAt) continue;
      const current = counts.get(task.title) ?? { title: task.title, count: 0, lastAt: 0 };
      current.count += 1;
      current.lastAt = Math.max(current.lastAt, task.closedAt);
      counts.set(task.title, current);
    }
    return [...counts.values()]
      .filter((item) => item.count >= 2)
      .sort((a, b) => b.count - a.count || b.lastAt - a.lastAt)
      .slice(0, 5);
  }, [work]);

  const submitBlank = async () => {
    const value = name.trim();
    if (!value || busy) return;
    setBusy(true);
    setError(null);
    try {
      const response = await createFlow(value);
      const data = response.data as { flowId?: string; version?: number };
      if (!data.flowId) throw new Error('新建流程没有拿回 flowId');
      onCreated(data.flowId, data.version ?? 1);
      onOpenChange(false);
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught));
    } finally {
      setBusy(false);
    }
  };

  const say = () => {
    const text = sayText.trim();
    if (!text) {
      setError('先写一句要做什么。');
      return;
    }
    void useKindStore
      .getState()
      .send(text, { source: { path: 'flow', title: '流程 › 新建流程', group: 'flow' } })
      .then((accepted) => {
        if (!accepted) {
          setError('Kind 对话现在不可用；稍后再试。');
          return;
        }
        toast('跟 Kind 说了：它在流程页出一张新建卡，你确认了才建。');
        onOpenChange(false);
      });
  };

  const distil = (title: string) => {
    void useKindStore
      .getState()
      .send('把「' + title + '」这件事提炼成流程：看台账里每次的做法，把每次都一样的部分整理出来，拿不准的标出来问我。', {
        source: { path: 'flow', title: '流程 › 从做过的事提炼', group: 'flow' },
      })
      .then((accepted) => {
        if (!accepted) {
          setError('Kind 对话现在不可用；稍后再试。');
          return;
        }
        toast('让 Kind 从「' + title + '」起草了：它出卡后你确认。');
        onOpenChange(false);
      });
  };

  const back = (
    <button
      type="button"
      onClick={() => setStep('pick')}
      className="inline-flex items-center gap-1 self-start text-2 text-ink-3 hover:text-ink"
    >
      <ArrowLeft className="size-3.5" />
      换一种
    </button>
  );

  let body: React.ReactNode = null;
  if (step === 'pick') {
    body = (
      <div className="mt-4 grid grid-cols-5 gap-2.5" data-kind="flow-new-sources">
        {SOURCES.map((source) => {
          const Icon = {
            blank: FilePlus2,
            say: MessageSquare,
            distil: History,
            template: LayoutTemplate,
            import: Download,
          }[source.id];
          return (
            <button
              key={source.id}
              type="button"
              data-kind={'flow-new-source-' + source.id}
              onClick={() => {
                if (source.id === 'blank') {
                  setStep('blank');
                  return;
                }
                if (source.id === 'import') {
                  onOpenChange(false);
                  openImport('flow');
                  return;
                }
                setStep(source.id);
              }}
              className="flex flex-col items-start gap-1.5 rounded-card border border-line-2 px-3 py-3 text-left transition-colors hover:bg-hover"
            >
              <Icon className="size-5 text-ink-2" />
              <b className="text-3 font-semibold text-ink">{source.title}</b>
              <span className="text-1 leading-4 text-ink-3">{source.description}</span>
            </button>
          );
        })}
      </div>
    );
  } else if (step === 'blank') {
    body = (
      <div className="mt-4 flex flex-col gap-3">
        {back}
        <label className="block text-2 text-ink-2">
          名字
          <input
            data-kind="flow-new-name"
            className={cn(inputClass, 'mt-1')}
            value={name}
            autoFocus
            onChange={(event) => setName(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter') {
                event.preventDefault();
                void submitBlank();
              }
            }}
          />
        </label>
        <p className="text-1 text-ink-3">新建的是一张只有起点和终点的空图，接着在编辑器里搭步骤。</p>
        <div className="flex justify-end">
          <button
            type="button"
            data-kind="flow-new-create"
            onClick={() => void submitBlank()}
            disabled={busy || !name.trim()}
            className={primaryButton}
          >
            {busy ? '正在建…' : '新建'}
          </button>
        </div>
      </div>
    );
  } else if (step === 'say') {
    body = (
      <div className="mt-4 flex flex-col gap-3">
        {back}
        <textarea
          data-kind="flow-new-say"
          className="min-h-[76px] w-full resize-y rounded-card border border-line-2 bg-raised px-3 py-2 text-3 leading-6 text-ink outline-none focus:border-run"
          value={sayText}
          onChange={(event) => setSayText(event.target.value)}
          aria-label="跟 Kind 说一句"
        />
        <div className="flex justify-end">
          <button type="button" onClick={say} className={primaryButton}>
            让 Kind 起草
          </button>
        </div>
      </div>
    );
  } else if (step === 'distil') {
    body = (
      <div className="mt-4 flex flex-col gap-3">
        {back}
        <p className="text-2 text-ink-3">这些事你做过不止一次。挑一件，Kind 把每次都一样的部分整理成流程，拿不准的会标出来让你补。</p>
        {candidates.length ? (
          candidates.map((option) => (
            <button key={option.title} type="button" onClick={() => distil(option.title)} className={optionRow}>
              <b className="text-3 font-semibold text-ink">{option.title}</b>
              <span className="text-2 text-ink-3">做过 {option.count} 次</span>
              <span className="col-start-2 row-span-2 row-start-1 self-center text-2 text-ink-3">提炼 →</span>
            </button>
          ))
        ) : (
          <p className="text-2 text-ink-3">台账里还没有做过不止一次的事。先做几次，或者用「跟 Kind 说」起一个新流程。</p>
        )}
      </div>
    );
  } else if (step === 'template') {
    body = (
      <div className="mt-4 flex flex-col gap-3" data-kind="flow-new-templates">
        {back}
        {templates.length ? (
          templates.map((template) => (
            <button
              key={template.key}
              type="button"
              data-kind={'flow-new-template-' + template.key}
              onClick={() => {
                onOpenChange(false);
                openImport('flow', template.key);
              }}
              className={optionRow}
            >
              <b className="text-3 font-semibold text-ink">{template.title}</b>
              <span className="text-2 text-ink-3">{template.description}</span>
              <span className="col-start-2 row-span-2 row-start-1 self-center text-2 text-ink-3">复制一份 →</span>
            </button>
          ))
        ) : (
          <p className="text-2 text-ink-3">模板还没读到；稍后再试。</p>
        )}
      </div>
    );
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-[calc(100vw-40px)] gap-0 p-5 sm:max-w-[760px]" data-kind="flow-new-dialog">
        <DialogTitle className="text-4 font-semibold text-ink">新建流程</DialogTitle>
        <DialogDescription className="mt-1 text-2 text-ink-2">
          五种开头，最后都是一份草稿，在编辑器里改完、检查过再保存。
        </DialogDescription>
        <div className="min-h-[212px]">{body}</div>
        {error ? <p className="mt-2 text-2 text-fail">{error}</p> : null}
      </DialogContent>
    </Dialog>
  );
}

export interface ConfirmFact {
  name: string;
  value: string;
}

export function ConfirmFlowDialog({
  open,
  onOpenChange,
  title,
  brief,
  facts,
  confirmLabel,
  busy = false,
  error = null,
  onConfirm,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  brief: string;
  facts: ConfirmFact[];
  confirmLabel: string;
  busy?: boolean;
  error?: string | null;
  onConfirm: () => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="w-[440px] max-w-[92vw] p-5" data-kind="flow-confirm-dialog">
        <DialogTitle className="text-3 font-semibold text-ink">{title}</DialogTitle>
        <DialogDescription className="mt-1 text-2 text-ink-3">{brief}</DialogDescription>
        <dl className="mt-3 divide-y divide-line rounded-card border border-line px-3" data-kind="flow-confirm-facts">
          {facts.map((fact) => (
            <div key={fact.name} className="grid grid-cols-[86px_1fr] gap-2 py-1.5 text-2">
              <dt className="text-ink-3">{fact.name}</dt>
              <dd className="min-w-0 break-words text-ink">{fact.value}</dd>
            </div>
          ))}
        </dl>
        {error ? <p className="mt-2 text-2 text-fail">{error}</p> : null}
        <div className="mt-5 flex justify-end gap-2">
          <button type="button" className={ghostButton} onClick={() => onOpenChange(false)} disabled={busy}>
            暂不
          </button>
          <button
            type="button"
            data-kind="flow-confirm-act"
            className={primaryButton}
            onClick={onConfirm}
            disabled={busy}
          >
            {busy ? '正在写…' : confirmLabel}
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

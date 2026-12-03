/**
 * 流程页的对话框：新建、保存新版本、归档/恢复、换角色、按建议补上。
 * 对话框只收集用户的选择；真正写入走 flowActions 里的登记动作（和 Kind 卡同一条）。
 */

import { useEffect, useState } from 'react';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import { cn } from '@/lib/utils';
import { createFlow } from './flowActions';

const primaryButton =
  'h-8 rounded-btn bg-ink px-3 text-2 font-semibold text-content transition-opacity hover:opacity-90 disabled:opacity-50';
const ghostButton =
  'h-8 rounded-btn border border-line-2 px-3 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink disabled:opacity-50';
const inputClass =
  'h-8 w-full rounded-btn border border-line-2 bg-content px-2.5 text-2 text-ink outline-none placeholder:text-ink-3 focus:border-ink-3';

export function NewFlowDialog({
  open,
  onOpenChange,
  onCreated,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: (flowId: string, version: number) => void;
}) {
  const [name, setName] = useState('新流程');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setName('新流程');
    setBusy(false);
    setError(null);
  }, [open]);

  const submit = async () => {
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

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="w-[420px] max-w-[92vw] p-5" data-kind="flow-new-dialog">
        <DialogTitle className="text-3 font-semibold text-ink">新建流程</DialogTitle>
        <DialogDescription className="mt-1 text-2 text-ink-3">
          先起个名字。新建的是一张只有起点和终点的空图，接着在编辑器里搭步骤。
        </DialogDescription>
        <label className="mt-4 block text-2 text-ink-2">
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
                void submit();
              }
            }}
          />
        </label>
        {error ? <p className="mt-2 text-2 text-fail">{error}</p> : null}
        <div className="mt-5 flex justify-end gap-2">
          <button type="button" className={ghostButton} onClick={() => onOpenChange(false)} disabled={busy}>
            取消
          </button>
          <button
            type="button"
            data-kind="flow-new-create"
            className={primaryButton}
            onClick={() => void submit()}
            disabled={busy || !name.trim()}
          >
            {busy ? '正在建…' : '新建'}
          </button>
        </div>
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

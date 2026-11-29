/**
 * 取消任务的确认（10 篇任务对话、D114）：放弃后续推进，在跑的先立即停，历史和交过的结果保留，
 * 之后不能接着做；任务图里等它结果的下游，确认里一起列出、一起取消。
 *
 * 照原型 app-v14@23bd02d src/pages/taskchat/CancelTaskDialog.tsx:1-70 的标题/说明/下游/按钮原文。
 */

import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';

export function CancelTaskDialog({
  open,
  onOpenChange,
  title,
  running,
  downstream,
  reason,
  busy,
  onConfirm,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  running: boolean;
  downstream: string[];
  /** 不能取消的原因（已取消/已关闭/找不到）；有原因时确认按钮灰。 */
  reason: string | null;
  busy: boolean;
  onConfirm: () => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-[440px]" data-kind="cancel-task-dialog">
        <DialogHeader>
          <DialogTitle>取消「{title}」？</DialogTitle>
          <DialogDescription>
            放弃后续推进{running ? '，在跑的先立即停' : ''}。过程和交过的结果都留着，之后不能接着做。
          </DialogDescription>
        </DialogHeader>
        {reason ? (
          <p className="text-2 text-wait" data-kind="cancel-task-reason">
            {reason}；不会取消。
          </p>
        ) : null}
        {downstream.length ? (
          <div className="text-2 leading-5" data-kind="cancel-downstream">
            <div className="text-ink-3">等它结果的 {downstream.length} 项一起取消：</div>
            <ul className="mt-1 space-y-0.5">
              {downstream.map((item) => (
                <li key={item} className="truncate text-ink-2">
                  · {item}
                </li>
              ))}
            </ul>
          </div>
        ) : null}
        <DialogFooter>
          <button
            type="button"
            onClick={() => onOpenChange(false)}
            className="rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 transition-colors hover:bg-hover"
          >
            不取消
          </button>
          <button
            type="button"
            data-kind="cancel-task-confirm"
            disabled={busy || Boolean(reason)}
            onClick={() => {
              onOpenChange(false);
              onConfirm();
            }}
            className="rounded-btn bg-fail px-3 py-1.5 text-2 text-white transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
          >
            {busy ? '取消中…' : '取消任务'}
          </button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

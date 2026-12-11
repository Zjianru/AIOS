//! 菜单：停止入口（D149 的返回在顶栏，页里不再留第二套「回 Kind」）。

import { ChevronDown } from 'lucide-react';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '@/components/ui/dropdown-menu';

export function TaskMenu({
  running,
  winding,
  program,
  cancelled,
  cancelledNote,
  onStopNow,
  onStopAfterReport,
  onCancel,
}: {
  running: boolean;
  winding: boolean;
  program: boolean;
  /** 取消已登记（cancelledAt 非空）；只决定能不能再取消，不决定终态措辞。 */
  cancelled: boolean;
  /** 和页脚同一条取消事实：正式结算的话，或旧记录只报登记未确认。 */
  cancelledNote: string;
  onStopNow: () => void;
  onStopAfterReport: () => void;
  onCancel: () => void;
}) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          className="mt-[1px] flex shrink-0 items-center gap-0.5 rounded-btn border border-line-2 px-2 py-0.5 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink"
          data-kind="task-menu"
        >
          任务
          <ChevronDown className="size-3" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-[280px]">
        <DropdownMenuItem
          disabled={!running}
          onSelect={onStopNow}
          className="flex-col items-start gap-0"
        >
          <span>立即停</span>
          <span className="text-1 text-ink-3">马上掐断，这次 Attempt 记成已停止</span>
        </DropdownMenuItem>
        {program ? null : (
        <DropdownMenuItem
          disabled={!running || winding}
          onSelect={onStopAfterReport}
          className="flex-col items-start gap-0"
        >
          <span>收尾停</span>
          <span className="text-1 text-ink-3">做完手上这一步、交一份报告就结束</span>
        </DropdownMenuItem>
        )}
        {running ? null : <div className="px-2 py-1.5 text-1 text-ink-3">现在没在跑。</div>}
        <DropdownMenuItem
          disabled={cancelled}
          onSelect={onCancel}
          className="flex-col items-start gap-0"
          data-kind="task-cancel"
        >
          <span>取消任务</span>
          <span className="text-1 text-ink-3" data-kind="task-cancel-note">
            {cancelled ? cancelledNote : '关闭这项和还没关闭的下游；已关闭的不会连带'}
          </span>
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

//! 简报：标题、要求、DoD、冻结的模型与工具；「谁做」点得进员工档案（D149 记一步来处）。

import { useState } from 'react';
import { ChevronRight } from 'lucide-react';
import { go } from '@/app/navigate';
import type { TaskReadHeader } from '@/data/generated/TaskReadHeader';
import { cn } from '@/lib/utils';
import { toolsText } from './helpers';
import { saidOf } from './said';

export function Brief({ task }: { task: TaskReadHeader }) {
  const [open, setOpen] = useState(false);
  const said = saidOf(task);
  const role = task.role;
  const roleLine = role
    ? role.name +
      (role.draft
        ? '（试岗草稿）'
        : role.version === undefined
          ? ''
          : ' 第 ' + role.version + ' 版')
    : '';
  return (
    <div className="mt-2">
      <button
        type="button"
        data-kind="task-brief-toggle"
        onClick={() => setOpen((value) => !value)}
        className="flex items-center gap-1 text-2 text-ink-3 transition-colors hover:text-ink-2"
      >
        <ChevronRight className={cn('size-3 transition-transform', open && 'rotate-90')} />
        {said ? 'Kind 的理解：要求和 DoD' : '任务要求和 DoD'}
      </button>
      {open ? (
        <div
          className="mt-1.5 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 border-l border-line pl-3 text-2 leading-5"
          data-kind="task-brief"
        >
          <span className="text-ink-3">要求</span>
          <span className="text-ink-2">{task.requirement}</span>
          <span className="text-ink-3">DoD</span>
          <span className="text-ink-2">{task.dod}</span>
          {said?.kindNote ? (
            <>
              <span className="text-ink-3">Kind 的补充</span>
              <span className="text-ink-2" data-kind="task-kind-note">
                {said.kindNote}
                <span className="text-ink-3"> · 不算你的要求</span>
              </span>
            </>
          ) : null}
          {role ? (
            <>
              <span className="text-ink-3">谁做</span>
              <span className="text-ink-2">
                {role.id ? (
                  <button
                    type="button"
                    data-kind="task-role"
                    onClick={() => go('role:' + role.id)}
                    className="rounded-btn text-left underline decoration-line/60 underline-offset-2 transition-colors hover:text-ink hover:decoration-ink-3"
                  >
                    {roleLine}
                  </button>
                ) : (
                  <span data-kind="task-role">{roleLine}</span>
                )}
              </span>
            </>
          ) : null}
          <span className="text-ink-3">模型</span>
          <span className="text-ink-2">{task.model}（派出时定下，不跟着改）</span>
          <span className="text-ink-3">工具</span>
          <span className="text-ink-2">{toolsText(task.tools)}</span>
          <span className="text-ink-3">Attempt</span>
          <span className="text-ink-2">第 {task.attempts} 次</span>
        </div>
      ) : null}
    </div>
  );
}

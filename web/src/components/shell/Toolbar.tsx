/**
 * 工具栏：固定 44px，放「← 来处」、面包屑与侧栏开关（连接视图只剩 Kind 一页）。
 *
 * D149：顶栏左边写来处的名字，点了或 ⌘[ 回去；来处就是上一级时不写两遍，点上一级就是返回。
 * 直接打开、没有来处的页，上一级（团队 › 评测员 的「团队」）可以点。
 */

import { ArrowLeft, ChevronRight } from 'lucide-react';
import { SidebarTrigger } from '@/components/ui/sidebar';
import { go } from '@/app/navigate';
import { goBack, parentOf, useBack } from '@/app/backNav';
import type { ParsedRoute } from '@/app/route';
import { crumbIdOf, crumbOf } from '@/app/route';
import { useTaskChromeStore } from '@/app/taskChrome';

interface ToolbarProps {
  route: ParsedRoute;
}

export function Toolbar({ route }: ToolbarProps) {
  const taskTitle = useTaskChromeStore((state) => state.taskTitle);
  const back = useBack(route);
  const parent = parentOf(route);
  return (
    <header className="flex h-11 shrink-0 items-center gap-1 border-b border-line px-2 text-3">
      <SidebarTrigger className="text-ink-3 hover:bg-hover hover:text-ink" />
      <div className="ml-1 flex min-w-0 items-center gap-1 text-ink-3">
        {back && !back.isParent ? (
          <>
            <button
              type="button"
              onClick={() => goBack()}
              // 读屏名字带上「回到」，别和侧栏同名按钮撞成一个名字（视觉上仍是「← 名字」）。
              aria-label={'回到「' + back.label + '」'}
              title={'回到「' + back.label + '」（⌘[）'}
              data-kind="nav-back"
              className="flex h-7 max-w-[240px] shrink-0 items-center gap-1 rounded-btn pl-1 pr-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink"
            >
              <ArrowLeft className="size-4 shrink-0" />
              <span className="truncate" data-kind="nav-back-label">{back.label}</span>
            </button>
            <span className="mx-1 h-4 w-px shrink-0 bg-line" aria-hidden="true" />
          </>
        ) : null}
        {parent && route.id ? (
          <button
            type="button"
            onClick={() => (back?.isParent ? goBack() : go(parent))}
            title={back?.isParent ? '回到「' + back.label + '」（⌘[）' : '回' + crumbOf(route)}
            data-kind="toolbar-back"
            className="truncate rounded-btn px-1 text-ink transition-colors hover:bg-hover"
          >
            {crumbOf(route)}
          </button>
        ) : (
          <span className="truncate text-ink">{crumbOf(route)}</span>
        )}
        {route.id ? (
          route.kind === 'taskchat' ? (
            taskTitle ? (
              <>
                <ChevronRight className="size-3.5 shrink-0 opacity-60" />
                <span className="truncate" data-kind="crumb-task-title">
                  {taskTitle}
                </span>
              </>
            ) : null
          ) : (
            <>
              <ChevronRight className="size-3.5 shrink-0 opacity-60" />
              <span className={route.kind === 'settings' ? 'truncate' : 'truncate brand-type'}>
                {crumbIdOf(route)}
              </span>
            </>
          )
        ) : null}
      </div>
    </header>
  );
}

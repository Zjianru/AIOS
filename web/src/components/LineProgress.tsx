import type { LineFact } from '@/data/generated/LineFact';
import { lineUsedText } from '@/data/redLines';

/**
 * 总任务的线/进度事实（D175/D180）：任务对话头部和任务图页头部共用一份。
 *
 * 只拼字，数都由内核算好的事实里取；parts 决定这一处要显示哪一段。
 */
export function LineProgress({
  line,
  progress,
  parts = 'both',
  lineKind = 'task-line',
  progressKind = 'task-progress',
  emptyProgress = '没分步',
}: {
  line?: LineFact | null;
  progress?: { done: number; total: number } | null;
  parts?: 'line' | 'progress' | 'both';
  lineKind?: string;
  progressKind?: string;
  emptyProgress?: string;
}) {
  return (
    <>
      {parts !== 'progress' && line ? (
        <span data-kind={lineKind}>{lineUsedText(line)}</span>
      ) : null}
      {parts !== 'line' ? (
        <span data-kind={progressKind}>
          {progress ? '做到 ' + String(progress.done) + '/' + String(progress.total) : emptyProgress}
        </span>
      ) : null}
    </>
  );
}

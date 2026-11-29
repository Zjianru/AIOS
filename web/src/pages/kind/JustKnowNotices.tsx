import { useEffect, useState } from 'react';
import { subscribeRootFrames } from '@/data/liveRoot';

/**
 * T123.5：内核越过红线阈值时发的「只要知道」提醒（D156、11 篇 4.1）。
 * 内核每次越过只发一次；页面只负责显示，不发通知、不去抖、不自己判阈值。
 * 页面用 task/red-line-notice 合成事件（seq=0，不在日志里），不新开读接口。
 */
interface JustKnowNotice {
  key: string;
  text: string;
}

export function JustKnowNotices() {
  const [notices, setNotices] = useState<JustKnowNotice[]>([]);
  useEffect(
    () =>
      subscribeRootFrames((frame) => {
        if (frame.type !== 'event' || frame.event.type !== 'task/red-line-notice') return;
        const data = frame.event.data as
          | { taskId?: unknown; line?: unknown; threshold?: unknown; text?: unknown }
          | undefined;
        if (typeof data?.text !== 'string') return;
        const notice = {
          key: String(data.taskId) + ':' + String(data.line) + ':' + String(data.threshold),
          text: data.text,
        };
        setNotices((current) =>
          current.some((item) => item.key === notice.key)
            ? current
            : current.concat(notice).slice(-3),
        );
      }),
    [],
  );
  if (notices.length === 0) return null;
  return (
    <div className="shrink-0 border-b border-line-2 bg-pane/60 px-6 py-1.5" data-kind="just-know-notices">
      <span className="text-1 text-ink-3">只要知道</span>
      <ul className="mt-0.5 space-y-0.5">
        {notices.map((notice) => (
          <li key={notice.key} className="text-2 text-ink-2" data-kind="just-know-notice">
            {notice.text}
          </li>
        ))}
      </ul>
    </div>
  );
}

//! 任务对话页的旁路数据：轮次视图、上游结果、排队可见输入、暂停横幅与 Esc 停一轮。

import { useCallback, useEffect, useMemo, useState } from 'react';
import type { SendAttachmentRef, ServiceEvent } from '@/data/service';
import type { TaskReadHeader } from '@/data/generated/TaskReadHeader';
import { loadExecSettings } from '@/data/service';
import { useSettingsChanged } from '@/data/settingsEvents';
import { turnLabels } from '@/pages/kind/kindStore';
import { deriveTurnViews } from '@/pages/kind/turnViews';
import { withReportedCompletion } from '../taskLive';
import { ASSIGNMENT_PREFIX, TASK_SAY_PREFIX, rpcIdOf, visibleTaskEvents } from './helpers';

export function useTaskChatSideData(options: {
  events: ServiceEvent[];
  task: TaskReadHeader | null;
  taskId: string | null;
  saying: boolean;
  queued: {
    inputId: string;
    text: string;
    pastes: string[];
    attachments: SendAttachmentRef[];
    quotes: { text: string; source?: { kind: string; id: string; title: string; version?: number | null; taskId?: string | null } | null }[];
    objectRefs: { kind: string; id: string; title: string; version?: number | null; taskId?: string | null }[];
  }[];
  refreshHeader: () => void;
  stopTurn: () => void;
}): {
  paused: boolean;
  turnRunning: boolean;
  views: ReturnType<typeof deriveTurnViews>;
  upstreamResults: { task_id: string; title: string; requirement_version: number; summary: string }[];
  queuedVisible: {
    inputId: string;
    text: string;
    pastes: string[];
    attachments: SendAttachmentRef[];
    quotes: { text: string; source?: { kind: string; id: string; title: string; version?: number | null; taskId?: string | null } | null }[];
    objectRefs: { kind: string; id: string; title: string; version?: number | null; taskId?: string | null }[];
  }[];
} {
  const { events, task, taskId, saying, queued, stopTurn } = options;
  const [paused, setPaused] = useState(false);

  const views = useMemo(
    () =>
      withReportedCompletion(
        deriveTurnViews(visibleTaskEvents(events), turnLabels(), { hideProgramMessages: false }),
        task?.reportedAt,
      ),
    [events, task],
  );

  const upstreamResults = useMemo(() => {
    for (const event of events) {
      if (event.type !== 'user/message') continue;
      const message = event.data?.message as
        | { source?: { rpcId?: string }; content?: { type?: string; text?: string }[] }
        | undefined;
      if (!String(message?.source?.rpcId ?? '').startsWith(ASSIGNMENT_PREFIX)) continue;
      const messageText = (message?.content ?? []).map((block) => block?.text ?? '').join('');
      try {
        const parsed = JSON.parse(messageText) as {
          upstream_results?: {
            task_id: string;
            title: string;
            requirement_version: number;
            summary: string;
          }[];
        };
        return parsed.upstream_results ?? [];
      } catch {
        return [];
      }
    }
    return [];
  }, [events]);

  // 全局暂停（settings.exec）读一次，之后只听 settings/changed（exec 键）：
  // 设置页或 Kind 卡改了暂停，开着的任务对话当场换横幅。
  const reloadPaused = useCallback(() => {
    void loadExecSettings()
      .then((view) => setPaused(view.paused))
      .catch(() => {
        // 读不到就不显示横幅；发送照旧由服务端闸门决定。
      });
  }, []);
  useEffect(() => {
    reloadPaused();
  }, [reloadPaused, taskId, saying]);
  useSettingsChanged(['exec'], reloadPaused);

  const queuedVisible = useMemo(() => {
    const seen = new Set<string>();
    for (const event of events) {
      const rpcId = rpcIdOf(event);
      if (rpcId?.startsWith(TASK_SAY_PREFIX)) seen.add(rpcId.slice(TASK_SAY_PREFIX.length));
    }
    return queued.filter((item) => !seen.has(item.inputId));
  }, [events, queued]);

  // 只有一轮真的在流式输出时 Esc 才当「停下这一轮」；轮与轮之间留给双 Esc 开回退菜单。
  const turnRunning = useMemo(() => {
    let running: number | null = null;
    for (const event of events) {
      const turn = typeof event.data?.turn === 'number' ? Number(event.data.turn) : null;
      if (turn === null) continue;
      if (event.type === 'turn/start') running = turn;
      if (event.type === 'turn/end' && running === turn) running = null;
    }
    return running !== null;
  }, [events]);

  useEffect(() => {
    if (!task?.running || !turnRunning) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      if (document.querySelector('[role="dialog"],[role="menu"]')) return;
      event.preventDefault();
      void stopTurn();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
 // stopTurn 只用 taskId，跟着 running/turnRunning 重新挂。
 // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [task?.running, turnRunning, taskId]);

  return { paused, turnRunning, views, upstreamResults, queuedVisible };
}

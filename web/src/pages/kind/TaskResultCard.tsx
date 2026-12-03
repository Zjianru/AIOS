/**
 * 对话里的任务结果卡：把 relay 消息的事实派生成卡片信封，交给卡片入口渲染。
 * 信封取不出来时不画卡（调用方只在解析成功时才走到这里）。
 * 「接受」走 kindStore 的 card-act；回执由 card/decision 事件回填。
 */

import { useMemo } from 'react';
import type { TaskResultFact } from '@/data/taskResult';
import { taskResultCardOf } from '@/data/taskResult';
import type { OfficeVisuals } from '@/office/visual';
import { Card } from './cards/Card';
import { useKindStore } from './kindStore';

export function TaskResultCard({
  fact,
  visuals,
}: {
  fact: TaskResultFact;
  /** 同一轮 office_create 的结构化出图状态；旧数据没有。 */
  visuals?: OfficeVisuals;
}) {
  const acceptResult = useKindStore((state) => state.acceptTaskResult);
  const judgeGate = useKindStore((state) => state.judgeGate);
  const modifyTaskResult = useKindStore((state) => state.modifyTaskResult);
  // 真 ThinAgent 的 office_create 不在 Kind 轮工具步里：这轮没抓到就用 relay 带来的那份。
  const envelope = useMemo(() => {
    const fromSteps = visuals && Object.keys(visuals).length > 0 ? visuals : undefined;
    return taskResultCardOf(fromSteps ? { ...fact, visuals: fromSteps } : fact);
  }, [fact, visuals]);
  if (!envelope) return null;
  return (
    <Card
      envelope={envelope}
      host={{
        answer: () => {},
        dismiss: () => {},
        acceptResult: (callId, reportId) => acceptResult(callId, reportId),
        // T054.2：把这张结果卡放进 Kind 输入框（Composer 消费后聚焦）。
        modifyRequirement: (card) => modifyTaskResult(card),
        judgeGate: (conclusion, note) => judgeGate(envelope.id, conclusion, note),
      }}
    />
  );
}

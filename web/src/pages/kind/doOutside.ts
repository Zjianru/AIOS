/**
 * 交付里世界外的一条，用户点「去做」（D197 ③ / T132.6）：
 * 替用户给 Kind 发一条消息，写明哪件任务交付里的哪一条、往哪写、照什么建议；
 * Kind 用 task_accept 派一件写任务，写入范围就是那个路径。点过的按钮由卡片自己变
 * 「已交给 Kind」；不另做持久化（刷新后照旧，和原型一致）。
 */
import { toast } from 'sonner';
import type { TaskAttentionFact } from '@/data/taskResult';
import { useKindStore } from './kindStore';

export async function doOutside(
  taskId: string,
  title: string,
  item: TaskAttentionFact,
): Promise<boolean> {
  const text = [
    `去做「${title}」交付里的这条：${item.path}`,
    `任务 id：${taskId}。它写不到这个路径，交付里留的建议：${item.suggestion ?? '（没有写建议）'}`,
    `请派一件写任务，写入范围就是 ${item.path}，要求照建议写；用户点「去做」就是确认，不用再问。`,
  ].join('\n');
  const sent = await useKindStore.getState().send(text);
  if (!sent) {
    toast('交给 Kind 没成功', {
      description: '消息没发出去；等 Kind 这一轮答完再点一次。',
    });
  }
  return sent;
}

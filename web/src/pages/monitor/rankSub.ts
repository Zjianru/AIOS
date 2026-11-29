/**
 * 排行副行的文案：模型行 tokens、工具行最近一次、命令行失败/总时长。
 * 只拼现有 monitor 事实；字段没有或是 0 个 token 就留空，不编 0。
 */

import type { MonitorUsageRow } from '@/data/service';
import { clockOf, formatDurationMs, formatTokens } from '../../lib/numbers.ts';

export function modelRankSub(row: MonitorUsageRow): string {
  const parts: string[] = [];
  if (row.inputTokens > 0) parts.push('输入 ' + formatTokens(row.inputTokens));
  if (row.outputTokens > 0) parts.push('输出 ' + formatTokens(row.outputTokens));
  if (row.cacheReadTokens > 0) parts.push('读缓存 ' + formatTokens(row.cacheReadTokens));
  return parts.join(' · ');
}

export function toolRankSub(row: MonitorUsageRow): string {
  if (!row.lastUsedAt || row.lastUsedAt <= 0) return '';
  return '最近一次 ' + clockOf(row.lastUsedAt / 1000);
}

export function commandRankSub(row: MonitorUsageRow): string {
  const parts: string[] = [];
  if (row.failed != null) parts.push('失败 ' + row.failed);
  if (row.durationMs != null) parts.push('总时长 ' + (row.durationMs === 0 ? '0秒' : formatDurationMs(row.durationMs)));
  return parts.join(' · ');
}

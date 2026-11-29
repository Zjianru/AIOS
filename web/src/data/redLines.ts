/**
 * T105：总任务两条红线（D155/D160/D175）的显示格式。
 *
 * 生效值、两条线各用掉几成、区段和排序键都由内核算好推过来；页面只把事实拼成字，
 * 不自己合默认、不自己算颜色。缺价格的结果不补 0：全部未知写「未知」，部分未知写
 * 「至少 $X · N 项未知」。
 */

import type { LineFact } from './generated/LineFact';
import type { TaskUsageView } from './generated/TaskUsageView';

export function clockText(ms: number): string {
  const date = new Date(ms);
  const now = new Date();
  const clock =
    String(date.getHours()).padStart(2, '0') + ':' + String(date.getMinutes()).padStart(2, '0');
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate();
  if (sameDay) return '今天 ' + clock;
  return String(date.getMonth() + 1) + '-' + String(date.getDate()) + ' ' + clock;
}

export function money(cents: number | null | undefined): string {
  if (cents == null) return '未知';
  return '$' + (cents / 100).toFixed(2);
}

export function effectText(color: boolean, notify: boolean): string {
  if (color && notify) return '变色、提醒';
  if (color) return '变色、不提醒';
  if (notify) return '只提醒';
  return '不变色、不提醒';
}

/** 「跟设置里的默认」/「阈值这一件改过，其余跟默认」。 */
export function ownText(owned: string[]): string {
  const parts: string[] = [];
  if (owned.includes('yellowPct') || owned.includes('redPct')) parts.push('阈值');
  if (owned.includes('color')) parts.push('变色');
  if (owned.includes('notify')) parts.push('提醒');
  if (parts.length === 0) return '跟设置里的默认';
  return parts.join('、') + '这一件改过，其余跟默认';
}

/** 卡头那一行五项：花费上限 · 硬期限 · 变黄 · 变红 · 效果。 */
export function lineHead(line: LineFact): string {
  const cap = line.costLimitCents != null ? '花费上限 ' + money(line.costLimitCents) : '花费上限 未定';
  const deadline = line.deadlineAt != null ? '硬期限 ' + clockText(line.deadlineAt) : '硬期限 未定';
  return (
    cap +
    ' · ' +
    deadline +
    ' · 变黄 ' +
    String(line.yellowPct) +
    '% · 变红 ' +
    String(line.redPct) +
    '% · ' +
    effectText(line.color, line.notify) +
    '（' +
    ownText(line.owned) +
    '）'
  );
}

/** 现在页/任务页那一行：两条线各用掉几成 + 区段词。 */
export function lineUsedText(line: LineFact): string {
  const time = line.timePct != null ? String(line.timePct) + '%' : '未知';
  const cost =
    line.costPct != null
      ? String(line.costPct) + '%'
      : line.costLimitCents == null
        ? '未定'
        : '未知';
  const zone = line.zone === 'red' ? '红' : line.zone === 'yellow' ? '黄' : '按线走';
  return '变黄 ' + String(line.yellowPct) + '% · 变红 ' + String(line.redPct) + '% · 时间线 ' + time + ' · 花费 ' + cost + ' · ' + zone;
}

/** 花费一行：全部未知写「未知」；部分未知写下限和未知项数。 */
export function costText(line: Pick<LineFact, 'costCents' | 'costUnknown' | 'costLimitCents'>): string {
  const limit = line.costLimitCents != null ? '上限 ' + money(line.costLimitCents) : '没有上限';
  if (line.costCents == null) return limit + ' · 未知';
  if (line.costUnknown > 0) {
    return '至少 ' + money(line.costCents) + ' · ' + String(line.costUnknown) + ' 项未知 · ' + limit;
  }
  return money(line.costCents) + ' / ' + limit;
}

/** 干活用时（各轮实际在跑的合计，和按钟点走的时间线分开）。 */
export function busyText(ms: number): string {
  if (!ms) return '没采到';
  const minutes = Math.floor(ms / 60_000);
  if (minutes >= 60) return String(Math.floor(minutes / 60)) + ' 小时 ' + String(minutes % 60) + ' 分';
  if (minutes > 0) return String(minutes) + ' 分';
  return String(Math.floor(ms / 1000)) + ' 秒';
}

/** 任务对话头部用量：总任务各层合计 / 子任务自己那份。 */
export function usageText(usage: TaskUsageView): string {
  const tokens = usage.tokens > 0 ? String(usage.tokens) + ' token' : 'token 没采到';
  const cost =
    usage.costCents == null
      ? '花费未知'
      : usage.costUnknown > 0
        ? '至少 ' + money(usage.costCents) + ' · ' + String(usage.costUnknown) + ' 项未知'
        : '花费 ' + money(usage.costCents);
  return tokens + ' · ' + cost + ' · 干活用时 ' + busyText(usage.busyMs);
}

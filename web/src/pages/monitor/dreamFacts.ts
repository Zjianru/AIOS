/**
 * 消耗页的分组金额：只按读面给的 MonitorDayGroup 归类，不重新算价。
 *
 * 做梦单列一类（isDream / label「做梦」），既不算进 Kind，也不算进个人；
 * 合计直接读读面给的数，不再把分项加一遍。
 */

import type { MonitorDay } from '@/data/service';
import type { MonitorDayGroup } from '@/data/generated/MonitorDayGroup';

export interface Amount {
  /** 有价格的合计；一组都没有价格时是 null。 */
  costUsd: number | null;
  /** 有用量但没价格（页面标「没采到」而不是 0）。 */
  unpriced: boolean;
  /** 有没有这一类的事实行（区分「没有做梦」和「做了但没价格」）。 */
  seen: boolean;
}

function amountOf(groups: MonitorDayGroup[]): Amount {
  const priced = groups
    .map((group) => group.costUsd)
    .filter((value): value is number => value != null);
  return {
    costUsd: priced.length ? priced.reduce((sum, value) => sum + value, 0) : null,
    unpriced: groups.some((group) => group.unpriced > 0),
    seen: groups.length > 0,
  };
}

/** 做梦一类：只认 isDream，不拿标签猜。 */
export function dreamAmountOf(groups: MonitorDayGroup[]): Amount {
  return amountOf(groups.filter((group) => group.isDream));
}

/**
 * Kind 对话一类：没有项目、也不是做梦，标签才是「Kind 对话」。
 *
 * 项目可以叫同一个名字；只要 projectId 有值就是项目，不能拿 label 认 Kind。
 */
export function isKindGroup(group: MonitorDayGroup): boolean {
  return !group.isDream && !group.projectId && group.label === 'Kind 对话';
}

/** 个人：没有项目、不是做梦、不是 Kind。 */
export function isPersonalGroup(group: MonitorDayGroup): boolean {
  return !group.isDream && !group.projectId && group.label !== 'Kind 对话';
}

/** Kind 对话一类：先要求项目为空、非做梦，再用标签区分 Kind 与个人。 */
export function kindAmountOf(groups: MonitorDayGroup[]): Amount {
  return amountOf(groups.filter(isKindGroup));
}

/** 个人（无项目、不是 Kind、不是做梦）。 */
export function personalAmountOf(groups: MonitorDayGroup[]): Amount {
  return amountOf(groups.filter(isPersonalGroup));
}

/** 某一天的分项金额合计（只加有价格的组；用于核对「合计不含两次做梦」）。 */
export function groupCostSum(groups: MonitorDayGroup[]): number | null {
  const priced = groups
    .map((group) => group.costUsd)
    .filter((value): value is number => value != null);
  return priced.length ? priced.reduce((sum, value) => sum + value, 0) : null;
}

/** 今天那一行：合计直接读读面（读面已含做梦一次），页面不再加分项。 */
export function todayAmountOf(
  days: MonitorDay[],
  today: string,
): Amount & { day: MonitorDay | undefined } {
  const day = days.find((item) => item.day === today);
  return {
    day,
    costUsd: day?.costUsd ?? null,
    unpriced: (day?.unpriced ?? 0) > 0,
    seen: Boolean(day),
  };
}

/**
 * 模型设置单的草稿：只做三件事——打开时的快照、和快照比出来的 diff、以及
 * 「打开以后值变没变」的纯比较。来源标签、档数和恢复后的值都从读面拿，
 * 不在这里算，也不在这里存第二份。
 */

import type { EffortVariant } from '@/data/generated/EffortVariant';
import type { ModelResolution } from '@/data/generated/ModelResolution';

/** 写命令认的字段名，顺序和读面展示一致。 */
export const DRAFT_FIELDS = [
  'name',
  'contextWindow',
  'maxTokens',
  'priceInput',
  'priceOutput',
  'priceCacheRead',
  'priceCacheWrite',
  'images',
  'reasoningKind',
  'efforts',
  'effortTable',
] as const;

export type DraftField = (typeof DRAFT_FIELDS)[number];

/**
 * 草稿里一项的值。null = 要恢复成下一层；undefined（不出现） = 没动。
 * 价格用 number，能看图用 boolean，档位用名字列表，档位表用按档名合并的片段。
 */
export type DraftValue =
  | string
  | number
  | boolean
  | string[]
  | EffortVariant[]
  | null;

export type DraftValues = Partial<Record<DraftField, DraftValue>>;
export type Snapshot = Record<DraftField, DraftValue>;

/** 打开设置单时读面给的那一份当前值；expected 只从这里取。 */
export function snapshotOf(resolution: ModelResolution): Snapshot {
  return {
    name: resolution.name.value,
    contextWindow: resolution.contextWindow.value,
    maxTokens: resolution.maxTokens.value,
    priceInput: resolution.price.input.value ?? null,
    priceOutput: resolution.price.output.value ?? null,
    priceCacheRead: resolution.price.cacheRead.value ?? null,
    priceCacheWrite: resolution.price.cacheWrite.value ?? null,
    images: resolution.images.value,
    reasoningKind: resolution.reasoning.kind,
    efforts: resolution.reasoning.efforts,
    effortTable: resolution.effortTable.variants,
  };
}

/** 数字按值比；数组、对象逐层比。和服务端写命令的 expected 比较同一套规则。 */
export function sameValue(left: unknown, right: unknown): boolean {
  if (typeof left === 'number' && typeof right === 'number') {
    return left === right;
  }
  if (Array.isArray(left) || Array.isArray(right)) {
    if (!Array.isArray(left) || !Array.isArray(right) || left.length !== right.length) {
      return false;
    }
    return left.every((item, index) => sameValue(item, right[index]));
  }
  if (left && right && typeof left === 'object' && typeof right === 'object') {
    const leftRecord = left as Record<string, unknown>;
    const rightRecord = right as Record<string, unknown>;
    const leftKeys = Object.keys(leftRecord);
    if (leftKeys.length !== Object.keys(rightRecord).length) return false;
    return leftKeys.every(
      (key) => key in rightRecord && sameValue(leftRecord[key], rightRecord[key]),
    );
  }
  return left === right;
}

/**
 * 只把草稿里真动过的项发给写命令，expected 用打开时的快照。
 *
 * overridden 是打开时读面标的「这项有覆盖」（source=user 的字段）；恢复（null）
 * 只有在原来就有覆盖时才算一次改动，否则不写。值没变（含用户填回原值）也不写。
 */
export function buildUpdate(
  snapshot: Snapshot,
  draft: DraftValues,
  overridden: ReadonlySet<DraftField>,
  forced: ReadonlySet<DraftField> = new Set(),
): {
  changes: Partial<Record<DraftField, DraftValue>>;
  expected: Partial<Record<DraftField, DraftValue>>;
} {
  const changes: Partial<Record<DraftField, DraftValue>> = {};
  const expected: Partial<Record<DraftField, DraftValue>> = {};
  for (const field of DRAFT_FIELDS) {
    const value = draft[field];
    if (value === undefined) continue;
    if (value === null && !overridden.has(field)) continue;
    if (!forced.has(field) && sameValue(value, snapshot[field])) continue;
    changes[field] = value;
    expected[field] = snapshot[field];
  }
  return { changes, expected };
}

/** 只数这次真要写出去几项（连接卡的 pending 文字用）。 */
export function changedFieldCount(
  snapshot: Snapshot,
  draft: DraftValues,
  overridden: ReadonlySet<DraftField>,
  forced: ReadonlySet<DraftField> = new Set(),
): number {
  return Object.keys(buildUpdate(snapshot, draft, overridden, forced).changes).length;
}

/**
 * 打开以后读面变了的项。服务端保存时仍按 expected 逐项判；这个纯函数让页面
 * 能在重新读到读面时先指出是哪几项变了，不自己决定写不写。
 */
export function conflictsWith(
  snapshot: Snapshot,
  current: Partial<Record<DraftField, DraftValue>>,
): DraftField[] {
  return DRAFT_FIELDS.filter(
    (field) => current[field] !== undefined && !sameValue(current[field], snapshot[field]),
  );
}

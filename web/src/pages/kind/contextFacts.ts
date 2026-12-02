/**
 * Kind 右栏、圆环、压缩分隔条共用的一份上下文事实的展示换算。
 *
 * used/window/compactAt/maxOutput/estimated/sections 都由内核给（ready 或
 * assistant/message 的 context）；这里只算百分比和文字，不重新估算、不另存一份。
 */

import type { ContextBlockView } from '@/data/generated/ContextBlockView';
import type { ContextBlocksView } from '@/data/generated/ContextBlocksView';
import type { ContextUsage } from '@/data/generated/ContextUsage';

/** 八块的固定顺序、名字、色标和计数单位；内核 sections 的 key 对到这里。 */
export interface ContextBlockMeta {
  key: keyof ContextBlocksView;
  name: string;
  color: number;
  unit: string;
}

export const CONTEXT_BLOCKS: ContextBlockMeta[] = [
  { key: 'basic', name: '基本设定', color: 1, unit: '条' },
  { key: 'capability', name: '能力说明', color: 2, unit: '个' },
  { key: 'role', name: '角色', color: 3, unit: '项' },
  { key: 'memory', name: '记忆', color: 4, unit: '份' },
  { key: 'material', name: '资料', color: 5, unit: '份' },
  { key: 'annotations', name: '你发的批注', color: 6, unit: '条' },
  { key: 'history', name: '对话历史', color: 7, unit: '条' },
  { key: 'toolResults', name: '工具结果', color: 8, unit: '条' },
];

export function blockMetaOf(key: string): ContextBlockMeta {
  return (
    CONTEXT_BLOCKS.find((block) => block.key === key) ?? {
      key: key as keyof ContextBlocksView,
      name: key,
      color: 0,
      unit: '项',
    }
  );
}

/** 同一份 used/window 的整数百分比（圆环弧长和右栏顶共用；超过 100 截到 100）。 */
export function contextUsedPercent(context: ContextUsage | null): number {
  if (!context || context.window <= 0 || context.used <= 0) return 0;
  const percent = (context.used / context.window) * 100;
  if (!Number.isFinite(percent) || percent <= 0) return 0;
  return Math.min(100, Math.round(percent));
}

/** 顶栏和圆环都读这一句：0% / 不到 1% / N%。 */
export function contextPercentText(context: ContextUsage | null): string {
  if (!context || context.window <= 0 || context.used <= 0) return '0%';
  const percent = (context.used / context.window) * 100;
  if (!Number.isFinite(percent) || percent <= 0) return '0%';
  if (percent < 1) return '不到 1%';
  return Math.min(100, Math.round(percent)) + '%';
}

/** 单块占窗口：一位小数；有数但不到 0.1% 写「<0.1%」。 */
export function blockPercentText(tokens: number | null | undefined, window: number): string {
  if (!tokens || tokens <= 0 || window <= 0) return '0%';
  const percent = (tokens / window) * 100;
  if (!Number.isFinite(percent) || percent <= 0) return '0%';
  if (percent < 0.1) return '<0.1%';
  return percent.toFixed(1) + '%';
}

/** 八块之后那三行占窗口：照原型，<0.1% 单写，10% 以下一位小数，其余整数。 */
export function plainPercentText(tokens: number, window: number): string {
  if (!(window > 0)) return '';
  const value = (tokens / window) * 100;
  if (value < 0.1) return '<0.1%';
  return (value < 10 ? value.toFixed(1) : String(Math.round(value))) + '%';
}

/** 圆环的提醒色只看压缩点：used/compactAt >= 0.8；没有压缩点就中性。 */
export function nearCompaction(context: ContextUsage | null): boolean {
  if (!context || context.compactAt === null || context.compactAt === undefined) return false;
  if (context.compactAt <= 0) return false;
  return context.used / context.compactAt >= 0.8;
}

/** 八块逐项：新日志有 sections 用它；旧日志只有八块总数时按固定顺序降级。 */
export function contextSections(context: ContextUsage | null): ContextBlockView[] {
  if (!context) return [];
  if (context.sections && context.sections.length > 0) return context.sections;
  if (!context.blocks) return [];
  return CONTEXT_BLOCKS.map((block) => ({
    key: block.key,
    tokens: context.blocks?.[block.key] ?? 0,
    items: [],
  }));
}

export function hasSections(context: ContextUsage | null): boolean {
  return Boolean(context?.sections && context.sections.length > 0);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function numberOf(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined;
}

/**
 * assistant/message 的 contextParts → 页面唯一那份 ContextUsage。
 * 旧日志没有 used/window 时返回 null（不拿别的数补）；缺的字段沿用上一份。
 */
export function contextFromParts(
  parts: unknown,
  previous: ContextUsage | null,
): ContextUsage | null {
  if (!isRecord(parts)) return null;
  const used = numberOf(parts.used);
  const window = numberOf(parts.window);
  if (used === undefined || window === undefined) return null;
  const compactAt = numberOf(parts.compactAt) ?? previous?.compactAt ?? null;
  const maxOutput = numberOf(parts.maxOutput) ?? previous?.maxOutput ?? null;
  const estimated = numberOf(parts.estimated) ?? previous?.estimated ?? null;
  const sections = Array.isArray(parts.sections)
    ? (parts.sections as ContextBlockView[])
    : (previous?.sections ?? null);
  const blocks = isRecord(parts.blocks)
    ? (parts.blocks as ContextBlocksView)
    : (previous?.blocks ?? null);
  return { used, window, compactAt, maxOutput, estimated, blocks, sections };
}

/** 压缩分隔条前后的一对 used/window；分隔条只存这个，不存百分比。 */
export interface ContextPair {
  used: number;
  window: number;
}

/** assistant-message 的 contextParts → 分隔条「压缩后」的 used/window；旧日志没有就 null。 */
export function contextPairFromParts(parts: unknown): ContextPair | null {
  if (!isRecord(parts)) return null;
  const used = numberOf(parts.used);
  const window = numberOf(parts.window);
  return used !== undefined && window !== undefined ? { used, window } : null;
}

/** 压缩分隔条上的「占用 N%」；窗口或前后任一拿不到就不显示。 */
export function pairPercentText(pair: ContextPair | null | undefined): string | null {
  if (!pair || pair.window <= 0) return null;
  return Math.round((pair.used / pair.window) * 100) + '%';
}

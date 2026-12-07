/**
 * 看图每条的档/上限：只从读面取可选档和默认值，不在页面做模型解析。
 *
 * 当前配置档是读面给的值（缺省也填），单独只读显示；
 * 可选档的缺省 low；没有 low 就用 none，再没有就用第一档；不思考或空表 = 不带档。
 * 读面给了一个不在可选档里的值时，下拉留空，不用缺省档去顶替当前值。
 * 输出上限缺省 1024；填成 1024 仍算缺省。
 */

import type { VisionModelRefView } from '@/data/keyring';
import type { ModelResolution } from '@/data/generated/ModelResolution';

export const VISION_DEFAULT_EFFORT = 'low';
export const VISION_DEFAULT_MAX_TOKENS = 1024;

/** 这个模型档位表里的档名；没有读面就是空表。 */
export function visionLevels(resolution?: ModelResolution | null): string[] {
  return resolution?.effortTable.variants.map((variant) => variant.name) ?? [];
}

/** 不思考的类型或空表都不带档。 */
export function visionThinks(resolution?: ModelResolution | null): boolean {
  if (!resolution) return false;
  if (resolution.reasoning.kind === 'none') return false;
  return resolution.effortTable.variants.length > 0;
}

/** 没填时可选档预选：low，没 low 用 none，再没有用第一档。 */
export function visionDefaultEffort(levels: string[]): string | undefined {
  if (levels.includes(VISION_DEFAULT_EFFORT)) return VISION_DEFAULT_EFFORT;
  if (levels.includes('none')) return 'none';
  return levels[0];
}

/**
 * 可选档下拉的当前值：读面的档在表里才选它；读面没给档时退回可选档的缺省。
 * 读面给的档不在表里（比如表里删了 low、配置仍是缺省 low）时留空，
 * 由下拉的占位表示它不能从这条下拉写回去；当前值由只读显示负责，不用缺省档顶替。
 */
export function visionEffortChoice(link: VisionModelRefView, levels: string[]): string {
  if (link.effort) return levels.includes(link.effort) ? link.effort : '';
  return visionDefaultEffort(levels) ?? '';
}

/** 这一条实际显示的输出上限：读面给的值，旧读面没给时按缺省 1024。 */
export function visionMaxTokensValue(link: VisionModelRefView): number {
  return link.maxTokens ?? VISION_DEFAULT_MAX_TOKENS;
}

/** 读面来源 → 页面标签。看图只有 user/default 两种。 */
export function visionSourceLabel(source?: string | null): '你改的' | '缺省' {
  return source === 'user' ? '你改的' : '缺省';
}

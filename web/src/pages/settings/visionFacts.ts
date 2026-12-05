/**
 * 看图每条的档/上限：只从读面取可选档和默认值，不在页面做模型解析。
 *
 * 缺省档 low；没有 low 就用 none，再没有就用第一档；不思考或空表 = 不带档。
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

/** 没填时页面显示/预选的档：low，没 low 用 none，再没有用第一档。 */
export function visionDefaultEffort(levels: string[]): string | undefined {
  if (levels.includes(VISION_DEFAULT_EFFORT)) return VISION_DEFAULT_EFFORT;
  if (levels.includes('none')) return 'none';
  return levels[0];
}

/** 这一条实际显示的输出上限：读面给的值，旧读面没给时按缺省 1024。 */
export function visionMaxTokensValue(link: VisionModelRefView): number {
  return link.maxTokens ?? VISION_DEFAULT_MAX_TOKENS;
}

/** 读面来源 → 页面标签。看图只有 user/default 两种。 */
export function visionSourceLabel(source?: string | null): '你改的' | '缺省' {
  return source === 'user' ? '你改的' : '缺省';
}

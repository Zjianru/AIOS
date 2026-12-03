/**
 * 交付清单/结果卡的视觉自检状态：只吃工具结果里的结构化字段，不猜文案。
 *
 * - 页数来自 office_create 的 tool/result.meta.visualPages（.2b 已落）。
 * - 「看没看过」在结构化 meta 里没有单独字段：回执正文是程序写的，只有它
 *   能区分「模型能看图」和「图在附件里但模型看不了」。这里只认这个程序回执。
 */

export interface OfficeVisual {
  /** 出了几页图；0 = 没有出图。 */
  pages: number;
  /** 模型能不能看到这些图（回执说「出图看过」才算）。 */
  viewed: boolean;
}

/** 结果卡/交付清单里同一个文件的视觉状态；undefined = 没拿到工具结果。 */
export type OfficeVisuals = Record<string, OfficeVisual>;

/** 工具步里够用的最小形状（不反向依赖页面模块）。 */
export interface VisualToolStep {
  kind?: string;
  name?: string;
  output?: string;
  meta?: Record<string, unknown> | null;
}

/** 一份 office_create 的 meta + 回执 → 按写入文件路径登记。 */
function visualsOfMeta(
  out: OfficeVisuals,
  meta: Record<string, unknown> | null | undefined,
  output: string,
): void {
  if (!meta || typeof meta.visualPages !== 'number' || meta.visualPages <= 0) return;
  const paths = Array.isArray(meta.diffs)
    ? meta.diffs.flatMap((row) => {
        const path = (row as { path?: unknown }).path;
        return typeof path === 'string' && path !== '' ? [path] : [];
      })
    : [];
  // 结构化 meta 没有「看没看过」的布尔：只有程序回执能区分看图/看不了图。
  const viewed = output.includes('出图看过');
  for (const path of paths) out[path] = { pages: meta.visualPages, viewed };
}

/** 从一轮工具步里挑出 office_create 出过的页数，按写入文件路径登记。 */
export function officeVisualsFromSteps(steps: readonly VisualToolStep[]): OfficeVisuals {
  const out: OfficeVisuals = {};
  for (const step of steps) {
    if (step.name !== 'office_create') continue;
    visualsOfMeta(out, step.meta, step.output ?? '');
  }
  return out;
}

/** 任务会话的事件流里挑 tool/result；任务对话页的交付记录用这一份。 */
export function officeVisualsFromEvents(
  events: readonly { type?: string; data?: Record<string, unknown> }[],
): OfficeVisuals {
  const out: OfficeVisuals = {};
  const names = new Map<string, string>();
  for (const event of events) {
    const data = event.data ?? {};
    if (event.type === 'tool/call') {
      const id = String(data.call_id ?? data.callId ?? '');
      if (id) names.set(id, String(data.name ?? ''));
      continue;
    }
    if (event.type !== 'tool/result') continue;
    const message =
      data.message && typeof data.message === 'object'
        ? (data.message as Record<string, unknown>)
        : {};
    const id = String(message.toolCallId ?? message.tool_call_id ?? '');
    if (names.get(id) !== 'office_create') continue;
    const meta =
      data.meta && typeof data.meta === 'object'
        ? (data.meta as Record<string, unknown>)
        : message.meta && typeof message.meta === 'object'
          ? (message.meta as Record<string, unknown>)
          : null;
    const content = Array.isArray(message.content) ? message.content : [];
    const output = content
      .map((block) =>
        block && typeof block === 'object' && (block as { type?: string }).type === 'text'
          ? String((block as { text?: unknown }).text ?? '')
          : '',
      )
      .join('');
    visualsOfMeta(out, meta, output);
  }
  return out;
}

/** 交付清单按文件取视觉状态：交付记录有时给相对路径，先精确匹配再按文件名唯一匹配。 */
export function officeVisualFor(
  visuals: OfficeVisuals | undefined,
  path: string,
): OfficeVisual | undefined {
  if (!visuals) return undefined;
  const exact = visuals[path];
  if (exact) return exact;
  const base = path.split('/').pop() || path;
  const hits = Object.entries(visuals).filter(([key]) => (key.split('/').pop() || key) === base);
  return hits.length === 1 ? hits[0][1] : undefined;
}

/** 交付清单那一行的固定说法；没有结构化数据时照旧说「未做视觉自检」。 */
export function officeVisualLabel(visual: OfficeVisual | undefined): string {
  if (!visual || visual.pages <= 0) return '未做视觉自检';
  if (visual.viewed) return `出图看过 ${visual.pages} 页`;
  return `出图 ${visual.pages} 页，看不了图（未做视觉自检）`;
}

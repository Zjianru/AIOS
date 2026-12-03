/**
 * 数字的显示：token 数、缓存命中、花费（照原型 app-v14 1f0c920 的 lib/numbers，花费只按美元）。
 *
 * - token：照 DSH `ui-chat/token-format.ts`：517 / 12.2K / 517K / 1.2M；精确值按三位分组，悬停时给。
 * - 缓存命中：照 DSH `formatCacheHitPercent`：没有输入不显示；部分命中不四舍五入成 100%。
 * - 花费：照 Magpie `usage.FormatCost`：价格和花费一律按美元存、只按美元显示；
 *   ≥100 取整，≥1 两位小数，其余三位；有一部分调用没价格，后面加「+」。
 */

export function formatTokens(value: number): string {
  const scaled = (candidate: number): string =>
    candidate >= 100 ? String(Math.round(candidate)) : String(Math.round(candidate * 10) / 10);
  if (value < 1_000) return String(value);
  if (value < 1_000_000) return scaled(value / 1_000) + 'K';
  return scaled(value / 1_000_000) + 'M';
}

export function formatExactTokens(value: number): string {
  return value.toLocaleString('en-US');
}

/** 缓存命中的文本（带 %）；没有命中时为 null；有命中但不到 1% 写「不到 1%」。 */
export function formatCacheHitPercent(cacheRead: number, prompt: number): string | null {
  if (prompt === 0 || cacheRead <= 0) return null;
  if (cacheRead >= prompt) return '100%';
  const percent = (cacheRead / prompt) * 100;
  if (percent < 1) return '不到 1%';
  const rounded = Math.round(percent);
  if (rounded < 100) return rounded + '%';
  for (let places = 1; places < 6; places += 1) {
    const text = percent.toFixed(places);
    if (Number(text) < 100) return text + '%';
  }
  return '99.99999%';
}

/** 上下文占用的百分比（带 %）：有占用但不到 1% 写「不到 1%」，不显示成 0%；其余四舍五入。 */
export function formatPercent(value: number): string {
  if (value > 0 && value < 1) return '不到 1%';
  return Math.round(value) + '%';
}
/** 模型行的紧凑单价（美元/百万 token）：常规两位小数，小于 0.01 用两位有效数字；0 写 $0。 */
export function compactPrice(value: number): string {
  // 0 价就是免费：直接写 $0，别让两位有效数字留下一个悬空的 "$0."。
  if (value === 0) return '$0';
  if (value >= 0.01) return '$' + value.toFixed(2);
  // 缓存价可能小于 0.01，两小数会变成 0；用两位有效数字。
  return '$' + value.toPrecision(2).replace(/0+$/, '');
}

/** 花费（美元）：只按美元显示；partial：有调用没价格，后面加「+」。 */
export function formatCost(usd: number, partial = false): string {
  const text = usd >= 100 ? usd.toFixed(0) : usd >= 1 ? usd.toFixed(2) : usd.toFixed(3);
  return '$' + text + (partial ? '+' : '');
}

/** T059 F6：交付记录的时间（unix 秒）按本机时区显示，月/日/时分统一 zh-CN。 */
export function clockOf(seconds: number | null | undefined): string {
  if (!seconds) return '';
  return new Date(seconds * 1000).toLocaleString('zh-CN', {
    month: 'numeric',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  });
}

/** 日期分隔的文案：今天 / 昨天 / 10月26日，后面带时分（T017.1：从 kindStore 抽成纯函数，now 可注入）。 */
export function dayLabelOf(seconds: number | null, now: Date = new Date()): string {
  if (!seconds) return '';
  const date = new Date(seconds * 1000);
  const sameDay = (a: Date, b: Date) =>
    a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
  const clock = String(date.getHours()).padStart(2, '0') + ':' + String(date.getMinutes()).padStart(2, '0');
  if (sameDay(date, now)) return '今天 ' + clock;
  const yesterday = new Date(now.getTime() - 86400000);
  if (sameDay(date, yesterday)) return '昨天 ' + clock;
  return date.getMonth() + 1 + '月' + date.getDate() + '日 ' + clock;
}

/**
 * 能力页「最近用到」的时间：今天/昨天带钟点，更早的只写日期（11 月 26 日，中间带空格）。
 * 照原型 app-v14 detailParts.tsx:120–152 的版式；不拿日期分隔的 dayLabelOf。
 */
export function recentUseTimeOf(seconds: number | null, now: Date = new Date()): string {
  if (!seconds) return '';
  const date = new Date(seconds * 1000);
  const sameDay = (a: Date, b: Date) =>
    a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
  const clock = String(date.getHours()).padStart(2, '0') + ':' + String(date.getMinutes()).padStart(2, '0');
  if (sameDay(date, now)) return '今天 ' + clock;
  const yesterday = new Date(now.getTime() - 86400000);
  if (sameDay(date, yesterday)) return '昨天 ' + clock;
  return date.getMonth() + 1 + ' 月 ' + date.getDate() + ' 日';
}

/** 设置页模型行的窗口/上限（T017.1：原 ModelSettings.tsx 的 formatTokens；口径不同，不并进 formatTokens）。 */
export function formatModelTokens(value?: number): string {
  if (!value) return '';
  return value >= 1_000_000 ? value / 1_000_000 + 'M' : value >= 1_000 ? Math.round(value / 1_000) + 'K' : String(value);
}

/** 任务账上的时长（秒）：0 写「—」，不足 1 小时按分钟，整小时到分钟（T017.1：原 selectors.ts）。 */
export function formatDurationSeconds(seconds: number): string {
  if (!seconds) return '—';
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return minutes + ' 分';
  return Math.floor(minutes / 60) + ' 小时 ' + (minutes % 60) + ' 分';
}

/** 工作过程一步的用时（毫秒）：「1分0秒」「12秒」「1小时3分」（T017.1：原 toolModel.ts）。 */
export function formatDurationMs(ms: number): string {
  const total = Math.max(1, Math.round(ms / 1000));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  if (hours > 0) return hours + '小时' + minutes + '分';
  if (minutes > 0) return minutes + '分' + seconds + '秒';
  return seconds + '秒';
}

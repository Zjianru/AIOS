// 产品（src + 构建产物 + index.html）里不得出现原型专属标记。
//
// 排除清单只收还没接内核的样例页，每项写明随哪张票拿掉（票号见 T129/tickets.md 文末映射）：
//   阅读页（阅读样例票）；能力、流程编辑器（样例页票）；原始记录页（通知/设置补齐票）。
// 构建产物里这两个标记只可能来自被排除的样例页，因此 dist 里只放过这两个词，
// 其余标记照旧查。
import { readdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';

const roots = ['src', 'dist', 'index.html'];
const markers = ['原型：', '（原型）', '第 3 期', 'AIOS 概念 ·', '内核状态', '__v14', 'kindDemo'];
const exclusions = [
  ['src/pages/read/', '阅读页样例随阅读样例票拿掉'],
  ['src/pages/ability/', '能力/流程编辑器样例随样例页票拿掉'],
  ['src/pages/raw/', '原始记录页样例随通知/设置补齐票拿掉'],
];
const bundledFromExcluded = new Set(['（原型）', '第 3 期']);
const hits = [];
const skipped = [];
function walk(target) {
  const stat = statSync(target, { throwIfNoEntry: false });
  if (!stat) return;
  if (stat.isDirectory()) {
    for (const entry of readdirSync(target)) walk(path.join(target, entry));
    return;
  }
  if (!/\.(tsx?|jsx?|html|css|md|json|js)$/.test(target)) return;
  const text = readFileSync(target, 'utf8');
  const normalised = target.split(path.sep).join('/');
  const excluded = exclusions.find(([prefix]) => normalised.startsWith(prefix));
  for (const marker of markers) {
    if (!text.includes(marker)) continue;
    if (normalised.startsWith('dist/') && bundledFromExcluded.has(marker)) {
      skipped.push(`${target}: ${marker}（构建产物，来自被排除的样例页）`);
    } else if (excluded) {
      skipped.push(`${target}: ${marker}（${excluded[1]}）`);
    } else {
      hits.push(`${target}: ${marker}`);
    }
  }
}
for (const root of roots) walk(root);
if (skipped.length > 0) {
  console.log('排除清单：');
  for (const line of skipped) console.log('  ' + line);
}
if (hits.length > 0) {
  console.error(hits.join('\n'));
  console.error(`原型专属标记 ${hits.length} 处（应为 0）`);
  process.exit(1);
}
console.log('原型专属标记 0 处');

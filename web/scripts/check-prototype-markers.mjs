// 产品（src + 构建产物 + index.html）里不得出现原型专属标记。
//
// 排除清单只收还没接内核的样例页，每项写明随哪张票拿掉（票号映射见工作区 tickets.md 文末）：
//   阅读页（阅读样例票）；原始记录页（通知/设置补齐票）。
// 构建产物里这两个标记只可能来自被排除的样例页，因此 dist 里只放过这两个词，
// 其余标记照旧查。
//
// 页面字符串（src/pages）另查「原型」「在产品里」：给用户看的说明句里不能对原型说话。
// 已算标记的（原型：、（原型）、第 3 期）由上面的标记检查负责，这里不重复报；
// 注释不算页面字符串。dist 是构建产物，源里没有就不会有，由标记检查兜底。
import { readdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';

const roots = ['src', 'dist', 'index.html'];
const markers = ['原型：', '（原型）', '第 3 期', 'AIOS 概念 ·', '内核状态', '__v14', 'kindDemo'];
const exclusions = [
  ['src/pages/read/', '阅读页样例随阅读样例票拿掉'],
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

// 页面字符串例外只收已经有主、正在还的样例句；每项写明谁会删（归属见工作区 handback）。
const pageWords = ['原型', '在产品里'];
const pageExceptions = [
  ['src/pages/read/ReadScene.tsx', '（原型里是写好的样例）', '阅读页接真数据时删'],
  ['src/pages/read/ReadScene.tsx', '（原型里只做样子）', '阅读页接真数据时删'],
  ['src/pages/read/ReadScene.tsx', '（原型用色块占位）', '阅读页接真数据时删'],
  ['src/pages/read/ReadScene.tsx', '（原型用骨架占位；真实实现用保真渲染）', '阅读页接真数据时删'],
];
const pageHits = [];
const pageSkipped = [];
// 例外只在还匹配得到时有效；一处都没匹配上说明句子删了/改了，例外成了过期豁免。
const pageExceptionHits = new Set();
function stripComments(text) {
  return text
    .replace(/\/\*[\s\S]*?\*\//g, (match) => match.replace(/[^\n]/g, ' '))
    .split('\n')
    .map((line) => line.replace(/\/\/.*/, ''))
    .join('\n');
}
function walkPages(target) {
  const stat = statSync(target, { throwIfNoEntry: false });
  if (!stat) return;
  if (stat.isDirectory()) {
    for (const entry of readdirSync(target)) walkPages(path.join(target, entry));
    return;
  }
  if (!/\.(tsx?|jsx?)$/.test(target)) return;
  const normalised = target.split(path.sep).join('/');
  const text = stripComments(readFileSync(target, 'utf8'));
  text.split('\n').forEach((line, index) => {
    // 标记形式的「原型」由上面的 markers 检查负责，这里只看漏网的说明句。
    const plain = line.replace(/原型：|（原型）|第 3 期/g, '');
    for (const word of pageWords) {
      if (!plain.includes(word)) continue;
      const exception = pageExceptions.find(
        ([file, sentence]) => file === normalised && line.includes(sentence),
      );
      if (exception) {
        pageExceptionHits.add(pageExceptions.indexOf(exception));
        pageSkipped.push(`${normalised}:${index + 1}（${exception[2]}）`);
      } else {
        pageHits.push(`${normalised}:${index + 1}: ${word}`);
      }
    }
  });
}
walkPages('src/pages');

if (skipped.length > 0) {
  console.log('排除清单：');
  for (const line of skipped) console.log('  ' + line);
}
if (pageSkipped.length > 0) {
  console.log('页面字符串例外：');
  for (const line of pageSkipped) console.log('  ' + line);
}
const staleExceptions = pageExceptions.filter((_, index) => !pageExceptionHits.has(index));
if (staleExceptions.length > 0) {
  for (const [file, sentence, owner] of staleExceptions) {
    console.error(`页面字符串例外没有匹配：${file}「${sentence}」（${owner}）`);
  }
  console.error(`页面字符串例外 ${staleExceptions.length} 条零匹配（应为 0；过期例外要删）`);
}
if (hits.length > 0 || pageHits.length > 0 || staleExceptions.length > 0) {
  if (hits.length > 0) {
    console.error(hits.join('\n'));
    console.error(`原型专属标记 ${hits.length} 处（应为 0）`);
  }
  if (pageHits.length > 0) {
    console.error(pageHits.join('\n'));
    console.error(`页面字符串原型说明 ${pageHits.length} 处（应为 0）`);
  }
  process.exit(1);
}
console.log('原型专属标记 0 处；页面字符串原型说明 0 处');

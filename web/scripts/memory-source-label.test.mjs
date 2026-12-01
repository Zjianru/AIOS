import assert from 'node:assert/strict';
import { memorySourceLabel } from '../src/pages/memory/sourceLabel.ts';

const cases = [
  ['user', 'seq:12', '你说的'],
  ['web', 'https://example.com/a', '读来的 · https://example.com/a'],
  ['web', '', '读来的 · 网页'],
  ['kind', 'https://example.com/b', '读来的 · https://example.com/b'],
  ['kind', 'file:/tmp/notes.md', '读来的 · /tmp/notes.md'],
  ['file', 'file:/tmp/read.md', '读来的 · /tmp/read.md'],
  ['kind', 'tool:web_fetch', '读来的 · web_fetch'],
  ['tool', 'tool:memory_search', '读来的 · memory_search'],
  ['kind', 'turn:9', 'Kind 记的，可错'],
  ['', '', 'Kind 记的，可错'],
];

for (const [kind, ref, expected] of cases) {
  const label = memorySourceLabel(kind, ref);
  assert.equal(label, expected, `${kind} / ${ref}`);
  assert.ok(!label.includes('sourceKind'), '不露 sourceKind');
  assert.ok(!label.includes('kind:') && !label.includes('user:'), '不露 code 形状');
  assert.ok(!label.includes('user'), `不出现 user 代号: ${label}`);
}

assert.equal(memorySourceLabel('  user  ', '  seq:1  '), '你说的');

console.log('memory-source-label: all assertions passed');

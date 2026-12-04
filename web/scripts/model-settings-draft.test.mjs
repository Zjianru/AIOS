import assert from 'node:assert/strict';
import {
  buildUpdate,
  changedFieldCount,
  conflictsWith,
  sameValue,
  snapshotOf,
} from '../src/pages/settings/modelSettingsDraft.ts';

const resolution = {
  name: { value: 'DeepSeek V4.1 Flash', source: 'catalog' },
  contextWindow: { value: 1_000_000, source: 'catalog' },
  maxTokens: { value: 256_000, source: 'catalog' },
  price: {
    input: { value: 0.15, source: 'catalog' },
    output: { value: 0.6, source: 'catalog' },
    cacheRead: { value: 0.003, source: 'catalog' },
    cacheWrite: { value: null, source: null },
  },
  reasoning: { kind: 'effort', efforts: ['low', 'high', 'max'], source: 'catalog' },
  effortTable: {
    variants: [
      { name: 'low', body: { thinking: { type: 'enabled', budget_tokens: 4096 } }, headers: {} },
      { name: 'high', body: { thinking: { type: 'enabled', budget_tokens: 24000 } }, headers: {} },
    ],
    source: 'catalog',
    edited: 0,
  },
  images: { value: true, source: 'catalog' },
  by: {},
};
const snapshot = snapshotOf(resolution);

// 快照只抄读面的值，价格空格是 null。
assert.equal(snapshot.contextWindow, 1_000_000);
assert.equal(snapshot.priceCacheWrite, null);
assert.deepEqual(snapshot.efforts, ['low', 'high', 'max']);
assert.equal(snapshot.effortTable.length, 2);

// 没动过：一项都不发。
assert.deepEqual(buildUpdate(snapshot, {}, new Set()), { changes: {}, expected: {} });

// 只发真动过的项；expected 是打开时的值，不是草稿值。
{
  const { changes, expected } = buildUpdate(
    snapshot,
    { contextWindow: 500_000, maxTokens: 32_000 },
    new Set(),
  );
  assert.deepEqual(changes, { contextWindow: 500_000, maxTokens: 32_000 });
  assert.deepEqual(expected, { contextWindow: 1_000_000, maxTokens: 256_000 });
}

// 填回原值不算改。
{
  const { changes } = buildUpdate(snapshot, { contextWindow: 1_000_000 }, new Set());
  assert.deepEqual(changes, {});
}

// 旧表单明确选了一次（哪怕和读面同值）也要发出去：forced 只跳过一次「值没变」比较。
{
  const { changes, expected } = buildUpdate(
    snapshot,
    { images: true },
    new Set(),
    new Set(['images']),
  );
  assert.deepEqual(changes, { images: true });
  assert.deepEqual(expected, { images: true });
}

// 数字 1 和 1.0 是同一个值；嵌套对象和数组逐层比。
assert.equal(sameValue(1, 1.0), true);
assert.equal(sameValue([{ a: 1 }], [{ a: 1.0 }]), true);
assert.equal(sameValue([{ a: 1 }], [{ a: 2 }]), false);

// 原来的覆盖才谈得上恢复；没有覆盖的 null 不写。
{
  const overridden = new Set(['contextWindow']);
  const { changes, expected } = buildUpdate(
    snapshot,
    { contextWindow: null, maxTokens: null },
    overridden,
  );
  assert.deepEqual(changes, { contextWindow: null });
  assert.deepEqual(expected, { contextWindow: 1_000_000 });
}

// 档位表恢复要发 null；草稿里的档位表片段是「改哪档发哪档」。
{
  const custom = [{ name: 'low', body: { thinking: { budget_tokens: 5000 } }, headers: {} }];
  const { changes } = buildUpdate(snapshot, { effortTable: custom }, new Set(['effortTable']));
  assert.deepEqual(changes, { effortTable: custom });
  const restored = buildUpdate(snapshot, { effortTable: null }, new Set(['effortTable']));
  assert.deepEqual(restored.changes, { effortTable: null });
}

// 数这次要写几项，连接卡的 pending 用它。
assert.equal(
  changedFieldCount(snapshot, { name: '改名', contextWindow: 10, maxTokens: 256_000 }, new Set()),
  2,
);

// 打开以后读面变了的项：数字按值比、对象逐层比；没出现的项不算。
{
  const changed = conflictsWith(snapshot, {
    contextWindow: 123,
    maxTokens: 256_000,
    effortTable: [{ name: 'low', body: {}, headers: {} }],
  });
  assert.deepEqual(changed, ['contextWindow', 'effortTable']);
  assert.deepEqual(conflictsWith(snapshot, { name: 'DeepSeek V4.1 Flash' }), []);
}

console.log('modelSettingsDraft: ok');

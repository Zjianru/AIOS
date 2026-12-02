import assert from 'node:assert/strict';
import {
  blockPercentText,
  contextFromParts,
  contextPairFromParts,
  contextPercentText,
  contextUsedPercent,
  nearCompaction,
  pairPercentText,
  plainPercentText,
} from '../src/pages/kind/contextFacts.ts';

// 顶栏和圆环同一句：0% / 不到 1% / N%。
assert.equal(contextPercentText(null), '0%');
assert.equal(contextPercentText({ used: 0, window: 1_000_000 }), '0%');
assert.equal(contextPercentText({ used: 120, window: 200_000 }), '不到 1%');
assert.equal(contextPercentText({ used: 46_200, window: 200_000 }), '23%');
assert.equal(contextUsedPercent({ used: 46_200, window: 200_000 }), 23);
assert.equal(contextUsedPercent({ used: 500_000, window: 200_000 }), 100, '超过窗口截到 100');

// 单块一位小数，<0.1% 有专门写法。
assert.equal(blockPercentText(0, 1_000_000), '0%');
assert.equal(blockPercentText(100, 1_000_000), '<0.1%');
assert.equal(blockPercentText(100_000, 1_000_000), '10.0%');

// 八块之后三行照原型的百分比写法。
assert.equal(plainPercentText(100, 1_000_000), '<0.1%');
assert.equal(plainPercentText(5_000, 1_000_000), '0.5%');
assert.equal(plainPercentText(450_000, 1_000_000), '45%');
assert.equal(plainPercentText(100, 0), '');

// 提醒只看压缩点，不看窗口百分比：80% 压缩点是线。
const base = { used: 0, window: 1_000_000, compactAt: 800_000, maxOutput: 64_000 };
assert.equal(nearCompaction(base), false, '没有用过不提醒');
assert.equal(nearCompaction({ ...base, used: 410_000 }), false, '1M 41% 不变色');
assert.equal(nearCompaction({ ...base, used: 700_000 }), true, '70% 已提醒');
assert.equal(nearCompaction({ ...base, used: 639_999 }), false, '不到 80% 不提醒');
assert.equal(nearCompaction({ ...base, used: 640_000 }), true, '到 80% 提醒');
assert.equal(nearCompaction({ used: 900_000, window: 1_000_000 }), false, '没有压缩点保持中性');

// assistant/message contextParts → 同一份上下文事实；旧日志没有 used/window 不更新。
const context = contextFromParts(
  {
    used: 382,
    window: 1_000_000,
    compactAt: 800_000,
    maxOutput: 64_000,
    estimated: 360,
    blocks: { basic: 10, capability: 0, role: 0, memory: 0, material: 0, annotations: 0, history: 0, toolResults: 0 },
    sections: [{ key: 'basic', tokens: 10, count: 1, items: [{ label: '指令', tokens: 10 }] }],
  },
  null,
);
assert.equal(context?.used, 382);
assert.equal(context?.estimated, 360);
assert.equal(context?.sections?.[0].key, 'basic');
assert.equal(contextFromParts({ blocks: {}, sections: [] }, null), null, '旧事件没有 used/window');

// 压缩分隔条只存 used/window，百分比显示时才算。
assert.equal(pairPercentText({ used: 4_500, window: 5_000 }), '90%');
assert.equal(pairPercentText({ used: 4_500, window: 0 }), null);
assert.deepEqual(contextPairFromParts({ used: 4_500, window: 5_000 }), { used: 4_500, window: 5_000 });
assert.equal(contextPairFromParts({}), null);

console.log('context-facts: all assertions passed');

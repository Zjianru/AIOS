import assert from 'node:assert/strict';
import { commandRankSub, modelRankSub, toolRankSub } from '../src/pages/monitor/rankSub.ts';

// 模型行：输入/输出/读缓存只显示有数的；全 0 或字段缺失留空，不编 0。
const model = { inputTokens: 1_500, outputTokens: 12, cacheReadTokens: 300 };
assert.equal(modelRankSub(model), '输入 1.5K · 输出 12 · 读缓存 300');
assert.equal(modelRankSub({ inputTokens: 0, outputTokens: 0, cacheReadTokens: 0 }), '');
assert.equal(modelRankSub({ inputTokens: undefined, outputTokens: undefined, cacheReadTokens: undefined }), '');
assert.equal(
  modelRankSub({ inputTokens: 50, outputTokens: 15, cacheReadTokens: 0 }),
  '输入 50 · 输出 15',
  '读缓存 0 不是采到的数据，不写',
);

// 工具行：有调用时间才写「最近一次」；缺失或 0 留空。
const tool = toolRankSub({ lastUsedAt: 1_794_400_001_000 });
assert.ok(tool.startsWith('最近一次 '), '工具行写最近一次：' + tool);
assert.equal(toolRankSub({ lastUsedAt: null }), '');
assert.equal(toolRankSub({ lastUsedAt: undefined }), '');
assert.equal(toolRankSub({ lastUsedAt: 0 }), '');

// 命令行：失败数与总时长来自内核；失败 0 是采到的数，保留；两项都缺留空。
assert.equal(commandRankSub({ failed: 0, durationMs: 61_000 }), '失败 0 · 总时长 1分1秒');
assert.equal(commandRankSub({ failed: 2, durationMs: 0 }), '失败 2 · 总时长 0秒');
assert.equal(commandRankSub({ failed: 2, durationMs: undefined }), '失败 2');
assert.equal(commandRankSub({ failed: undefined, durationMs: 1_500 }), '总时长 2秒');
assert.equal(commandRankSub({ failed: undefined, durationMs: undefined }), '');
assert.equal(commandRankSub({ failed: null, durationMs: null }), '');

console.log('monitor-rank-sub: all assertions passed');

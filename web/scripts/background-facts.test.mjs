import assert from 'node:assert/strict';
import {
  backgroundDefaultEffort,
  backgroundModelOptions,
  backgroundPickedOption,
} from '../src/pages/settings/backgroundModels.ts';
import {
  visionDefaultEffort,
  visionLevels,
  visionMaxTokensValue,
  visionSourceLabel,
  visionThinks,
} from '../src/pages/settings/visionFacts.ts';
import {
  dreamAmountOf,
  groupCostSum,
  isKindGroup,
  isPersonalGroup,
  kindAmountOf,
  personalAmountOf,
  todayAmountOf,
} from '../src/pages/monitor/dreamFacts.ts';

const resolution = (name, variants, kind = 'effort') => ({
  name: { value: name, source: 'catalog' },
  contextWindow: { value: 1_000_000, source: 'catalog' },
  maxTokens: { value: 256_000, source: 'catalog' },
  price: { input: { value: 1, source: 'catalog' } },
  reasoning: { kind, efforts: variants.map((item) => item.name), source: 'catalog' },
  effortTable: {
    variants: variants.map((item) => ({ name: item.name, body: {}, headers: {} })),
    source: 'catalog',
    edited: 0,
  },
  images: { value: true, source: 'catalog' },
});

const view = {
  connections: [
    { id: 'deepseek', name: 'DeepSeek', key: { saved: true } },
    { id: 'minimax-cn', name: 'MiniMax（国内站）', key: { saved: false } },
  ],
  resolvedModels: [
    { connection: 'deepseek', model: 'deepseek-flash', resolution: resolution('DeepSeek V4.1 Flash', [{ name: 'low' }, { name: 'medium' }, { name: 'high' }]) },
    { connection: 'deepseek', model: 'deepseek-v4-pro', resolution: resolution('DeepSeek V4 Pro', [{ name: 'low' }, { name: 'high' }]) },
    { connection: 'minimax-cn', model: 'MiniMax-M3.1-Flash', resolution: resolution('MiniMax-M3.1-Flash', [{ name: 'low' }]) },
  ],
  disabledModels: ['deepseek-v4-pro'],
  disabledHits: [['deepseek/deepseek-v4-pro']],
};

const options = backgroundModelOptions(view);
assert.deepEqual(options.map((option) => option.model), [
  'deepseek-flash',
  'deepseek-v4-pro',
  'MiniMax-M3.1-Flash',
]);
// 被屏蔽/没 key 的模型仍列出来，但带原因、不能选。
assert.equal(options[0].reason, undefined);
assert.equal(options[1].reason, '被屏蔽（规则「deepseek-v4-pro」）');
assert.match(options[1].label, /被屏蔽/);
assert.equal(options[2].reason, '没有密钥');
assert.match(options[2].label, /没有密钥/);
assert.equal(backgroundPickedOption(options, 'deepseek', 'deepseek-v4-pro')?.model, 'deepseek-v4-pro');

// 指定时先选中的档：能沿用当前档就沿用；否则 medium；再否则第一档。
assert.equal(backgroundDefaultEffort(options[0], 'high'), 'high');
assert.equal(backgroundDefaultEffort(options[0], 'max'), 'medium');
assert.equal(backgroundDefaultEffort(options[1], 'max'), 'low');
assert.equal(backgroundDefaultEffort(undefined), undefined);

// 看图：档来自该模型的 effortTable.variants；默认 low，没 low 用 none，再没有用第一档。
const levels = visionLevels(view.resolvedModels[0].resolution);
assert.deepEqual(levels, ['low', 'medium', 'high']);
assert.equal(visionDefaultEffort(levels), 'low');
assert.equal(visionDefaultEffort(['none', 'high']), 'none');
assert.equal(visionDefaultEffort(['high', 'max']), 'high');
assert.equal(visionThinks(view.resolvedModels[0].resolution), true);
assert.equal(visionThinks(resolution('不思考', [], 'none')), false);
assert.equal(visionLevels(undefined).length, 0);

// 输出上限：读面没给时按缺省 1024；填 1024 写回 undefined（不算改）。
assert.equal(visionMaxTokensValue({ connection: 'c', model: 'm' }), 1024);
assert.equal(visionMaxTokensValue({ connection: 'c', model: 'm', maxTokens: 2048 }), 2048);
assert.equal(visionSourceLabel('user'), '你改的');
assert.equal(visionSourceLabel('default'), '缺省');
assert.equal(visionSourceLabel(null), '缺省');

// 消耗分组：做梦单列，不算进 Kind/个人；合计只读读面、不把分项再加一遍。
const groups = [
  { label: 'Kind 对话', isDream: false, costUsd: 1, unpriced: 0 },
  { label: '做梦', isDream: true, costUsd: 2, unpriced: 0 },
  { label: '个人', isDream: false, costUsd: 3, unpriced: 0 },
];
assert.deepEqual(kindAmountOf(groups), { costUsd: 1, unpriced: false, seen: true });
assert.deepEqual(dreamAmountOf(groups), { costUsd: 2, unpriced: false, seen: true });
assert.deepEqual(personalAmountOf(groups), { costUsd: 3, unpriced: false, seen: true });
assert.equal(groupCostSum(groups), 6);

// 同名项目：项目叫「Kind 对话」也靠 projectId 认项目，不能被 KPI 当成 Kind。
const sameName = [
  { label: 'Kind 对话', projectId: 'p-kind', isDream: false, costUsd: 4, unpriced: 0 },
  { label: 'Kind 对话', isDream: false, costUsd: 1, unpriced: 0 },
  { label: '个人', isDream: false, costUsd: 3, unpriced: 0 },
];
assert.equal(isKindGroup(sameName[0]), false, '有 projectId 就是项目，不是 Kind');
assert.equal(isKindGroup(sameName[1]), true, '只有无项目、非做梦的「Kind 对话」才是 Kind');
assert.equal(isPersonalGroup(sameName[0]), false, '同名项目不是个人');
assert.equal(isPersonalGroup(sameName[2]), true);
assert.deepEqual(kindAmountOf(sameName), { costUsd: 1, unpriced: false, seen: true });
assert.deepEqual(personalAmountOf(sameName), { costUsd: 3, unpriced: false, seen: true });
const days = [{ day: '2026-12-05', costUsd: 6, unpriced: 0, groups }];
const today = todayAmountOf(days, '2026-12-05');
// 今天合计读的是 day.costUsd（已含做梦一次），不是把 1+2+3 再加一遍成 12。
assert.equal(today.costUsd, 6);
assert.equal(today.day?.groups.length, 3);

// 做梦做了但没价格：标没采到，不写 0；没有做梦：seen=false。
assert.deepEqual(dreamAmountOf([
  { label: '做梦', isDream: true, costUsd: null, unpriced: 1 },
]), { costUsd: null, unpriced: true, seen: true });
assert.deepEqual(dreamAmountOf([]), { costUsd: null, unpriced: false, seen: false });

// 一类重复出现在两天时，按组各算一次；页面不会再把 day 合计加进去。
const twoDays = [
  { day: '2026-12-04', costUsd: 2, unpriced: 0, groups: [{ label: '做梦', isDream: true, costUsd: 2, unpriced: 0 }] },
  { day: '2026-12-05', costUsd: 2, unpriced: 0, groups: [{ label: '做梦', isDream: true, costUsd: 2, unpriced: 0 }] },
];
assert.equal(dreamAmountOf(twoDays.flatMap((day) => day.groups)).costUsd, 4);
assert.equal(todayAmountOf(twoDays, '2026-12-05').costUsd, 2);

console.log('background-facts: ok');

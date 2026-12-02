//! 任务状态词表驱动 + 工具步骤词（node --experimental-strip-types）。
import assert from 'node:assert/strict';
import { taskHeadStatusOf, taskResultCardOf } from '../src/data/taskResult.ts';
import { applyTaskCardStates, taskStateOf } from '../src/pages/kind/taskCardState.ts';
import { doneSummary, runningSummary, toolTitle } from '../src/pages/kind/process/toolModel.ts';

// 同一份 TaskReadHeader + relay 状态：任务卡走 taskStateOf → taskStatusOf，
// 页头走 taskHeadStatusOf，两边必须同一个词（spec §5、DoD8）。
const header = (over = {}) => ({
  taskId: 't1',
  running: false,
  stopped: false,
  interrupted: false,
  reportedAt: null,
  usageWait: null,
  ...over,
});

const fact = (over = {}) => ({
  id: 'task-report:t1:r1',
  taskId: 't1',
  title: '任务甲：查判重规则',
  state: 'ready',
  origin: 'agent',
  summary: '查完了',
  at: 1,
  fromDispatch: true,
  ...over,
});

const headWord = (h, f) =>
  taskHeadStatusOf({
    running: h.running,
    winding: false,
    stopped: h.stopped,
    interrupted: h.interrupted,
    report: h.reportedAt == null ? null : { state: f.state, origin: f.origin },
    review: f.cardState === 'review',
    accepted: f.decision?.phase === 'confirmed',
    usageWait: h.usageWait,
  });

const cardWord = (h, f) => {
  // 真路径：先按 task-read 头部补派发卡状态，再派生卡片信封。
  const views = applyTaskCardStates(
    [{ id: 'turn-1', taskResults: [f] }],
    new Map([[h.taskId, h]]),
  );
  const card = taskResultCardOf(views[0].taskResults[0]);
  assert.ok(card, '卡片信封要能派出来');
  return card.slots.status;
};

const rows = [
  // 同一张表：报回以后卡和页头同词；在跑那一格按看的地方分两个词（10 篇 §3）。
  { name: '在跑', h: header({ running: true }), f: fact({ state: 'dispatched', origin: 'executor' }), word: '进行中', head: '执行中' },
  { name: '已停止', h: header({ stopped: true }), f: fact({ state: 'stopped', origin: 'executor' }), word: '已停止' },
  { name: '被打断了', h: header({ interrupted: true }), f: fact({ state: 'interrupted', origin: 'executor' }), word: '被打断了' },
  { name: '排队', h: header(), f: fact({ state: 'pending', origin: 'executor' }), word: '等待中' },
  {
    name: '等用量恢复',
    h: header({ usageWait: { resumeAt: 1, connection: 'deepseek' } }),
    f: fact({ state: 'pending', origin: 'executor' }),
    word: '等待中',
  },
  // 有报告：页头用最近一份报告，Kind 卡用 relay 状态；接受/待核也在同一张表。
  { name: '有结果', h: header({ reportedAt: 1 }), f: fact({ state: 'ready' }), word: '有结果' },
  {
    name: '待你核',
    h: header({ reportedAt: 1 }),
    f: fact({ state: 'ready', cardState: 'review' }),
    word: '待你核',
  },
  { name: '失败', h: header({ reportedAt: 1 }), f: fact({ state: 'failed' }), word: '失败' },
  { name: '等报告', h: header({ reportedAt: 1 }), f: fact({ state: 'waiting' }), word: '等报告' },
  {
    name: '包缺项',
    h: header({ reportedAt: 1 }),
    f: fact({ state: 'blocked', origin: 'package' }),
    word: '没开跑',
  },
  {
    name: '卡住了',
    h: header({ reportedAt: 1 }),
    f: fact({ state: 'blocked', origin: 'agent' }),
    word: '卡住了',
  },
  {
    name: '已关闭',
    h: header({ reportedAt: 1 }),
    f: fact({ state: 'ready', decision: { phase: 'confirmed', at: 2 } }),
    word: '已关闭',
  },
];

for (const row of rows) {
  const head = headWord(row.h, row.f);
  const card = cardWord(row.h, row.f);
  assert.equal(card, row.word, row.name + '：Kind 卡片词');
  assert.equal(head, row.head ?? row.word, row.name + '：页头词');
  if (row.head === undefined) assert.equal(head, card, row.name + '：两边同词');
}

// 收尾后缀只加在还在跑的页头上；状态词仍是「执行中」，Kind 卡没有中间态。
assert.equal(
  taskHeadStatusOf({
    running: true,
    winding: true,
    stopped: false,
    interrupted: false,
    report: null,
  }),
  '执行中 · 收尾',
);
assert.equal(taskStateOf(header({ running: true })), 'dispatched');

// 工具步骤词：计划→待办、能力→加载能力、新增看联网来源。
assert.equal(toolTitle('todo_write'), '待办');
assert.equal(toolTitle('skill'), '加载能力');
assert.equal(toolTitle('web_search_sources'), '看联网来源');
assert.equal(toolTitle('web_fetch'), '读网页');
assert.equal(toolTitle('unknown_tool'), '工具调用');
const todoStep = { kind: 'tool', id: 'c1', name: 'todo_write', args: {}, output: '', exitCode: null, durationMs: null, state: 'done' };
assert.equal(doneSummary([todoStep]).text, '更新了待办');
const liveTodo = { ...todoStep, state: 'running' };
assert.equal(runningSummary([liveTodo], '').text, '正在更新待办');

console.log('kind-copy: all assertions passed (' + rows.length + ' status rows)');

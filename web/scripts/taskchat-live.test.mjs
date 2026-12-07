// 任务对话的 live 合并与收尾守卫（spec 用户故事 4；F1 的 waiting 后新 turn 用例）。
// 期望值是手写的日志事实（seq 单调、报告时间与轮开始时间的先后），不来自页面输出。
import assert from 'node:assert/strict';
import { mergeLiveEvent, taskTurnState, withReportedCompletion } from '../src/pages/taskchat/taskLive.ts';

function event(seq, type = 'assistant/message') {
  return { seq, time: seq * 1000, type, data: {} };
}

assert.deepEqual(
  mergeLiveEvent([event(1), event(2)], event(2)).map((item) => item.seq),
  [1, 2],
  '重复送来的同一 seq 只留一次',
);
assert.deepEqual(
  mergeLiveEvent([event(1), event(3)], event(2)).map((item) => item.seq),
  [1, 3],
  '倒退的事件丢掉',
);
assert.deepEqual(
  mergeLiveEvent([event(1)], event(2)).map((item) => item.seq),
  [1, 2],
  '新事件追加在末尾',
);

function view(overrides = {}) {
  return {
    id: 'turn-1',
    startedAt: 1_000,
    durationMs: null,
    status: 'inProgress',
    user: null,
    taskResult: null,
    reasoning: null,
    tools: [],
    answer: null,
    thinkingSeconds: 0,
    tokens: { input: 0, output: 0 },
    model: 'deepseek-flash',
    cost: null,
    retry: null,
    failure: null,
    question: null,
    compaction: null,
    canvas: null,
    card: null,
    delivery: null,
    stoppedAt: null,
    ...overrides,
  };
}

function turnEvent(seq, type, turn, time) {
  return { seq, type, time, data: { turn } };
}

const first = turnEvent(1, 'turn/start', 1, 1_000_100);
const report = { running: false, attempts: 1, report: { state: 'ready', attempt: 1 }, reportedAt: 1_000_200 };
const sameAttempt = taskTurnState([first], report);
assert.deepEqual(sameAttempt, { runningTurn: null, reported: { turn: 1, durationMs: 100 } });
const views = withReportedCompletion([view(), view({ id: 'divider', status: 'completed' })], sameAttempt.reported);
assert.equal(views[0].status, 'completed');
assert.equal(views[0].durationMs, 100);

// 结束帧可来自 WS 或合到同一数组的正式末页，不等报告。
const end = turnEvent(2, 'turn/end', 1, 1_000_300);
assert.deepEqual(taskTurnState(mergeLiveEvent([first], end), null), { runningTurn: null, reported: null });
assert.equal(taskTurnState([first], null).runningTurn, 1);
assert.equal(taskTurnState([first], { ...report, running: true }).runningTurn, 1);
assert.equal(taskTurnState([first], { ...report, attempts: 2 }).runningTurn, 1);
assert.equal(taskTurnState([first], { ...report, reportedAt: first.time }).runningTurn, 1);

// 同一秒内的新轮也不能被上一份报告或迟到的旧轮终帧结束。
const next = turnEvent(2, 'turn/start', 2, 1_000_250);
const late = turnEvent(3, 'turn/end', 1, 1_000_500);
assert.deepEqual(taskTurnState([first, next, late], report), { runningTurn: 2, reported: null });
assert.equal(withReportedCompletion([view({ id: 'turn-2' })], null)[0].status, 'inProgress');
assert.equal(taskTurnState([], report).reported, null);

console.log('taskchat live checks passed');

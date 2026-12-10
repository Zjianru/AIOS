// TaskEvent 合并刷新队列（同任务多帧只跑一次，后帧更新 attempt；不同任务各一次）。
import assert from 'node:assert/strict';
import { createRefreshQueue } from '../src/pages/monitor/refreshQueue.ts';

const callbacks = [];
const scheduled = [];
const timers = new Map();
let cancelled = 0;
let nextHandle = 0;
const runs = [];
const queue = createRefreshQueue(
  (taskId, attemptId) => runs.push({ taskId, attemptId }),
  350,
  (callback) => {
    nextHandle += 1;
    callbacks.push(callback);
    scheduled.push({ handle: nextHandle, callback });
    timers.set(nextHandle, callback);
    return nextHandle;
  },
  (handle) => {
    cancelled += 1;
    const callback = timers.get(handle);
    timers.delete(handle);
    if (callback) {
      const index = callbacks.indexOf(callback);
      if (index >= 0) callbacks.splice(index, 1);
    }
  },
);
queue.push('task-a', 1);
queue.push('task-a', 2);
queue.push('task-a', 3);
assert.equal(callbacks.length, 1, '同任务多帧只排一次');
assert.deepEqual(runs, [], '350ms 前不刷新');
callbacks.shift()();
assert.deepEqual(runs, [{ taskId: 'task-a', attemptId: 3 }], '一次刷新带最新 attempt');

queue.push('task-b', 1);
queue.push('task-c', 1);
assert.equal(callbacks.length, 2, '不同任务各排一次');
callbacks.shift()();
callbacks.shift()();
assert.deepEqual(
  runs.slice(1).sort((left, right) => left.taskId.localeCompare(right.taskId)),
  [
    { taskId: 'task-b', attemptId: 1 },
    { taskId: 'task-c', attemptId: 1 },
  ],
);

// clear 后不再触发；同任务重排必须以新的 Attempt 新排一次，旧句柄真的注销。
queue.push('task-d', 1);
assert.equal(scheduled.length, 4, 'clear 前任务先排一次');
const oldHandle = scheduled[3].handle;
assert.equal(timers.has(oldHandle), true, '旧句柄已注入假时钟');
queue.clear();
assert.equal(cancelled, 1, 'clear 取消了待触发回调');
assert.equal(timers.has(oldHandle), false, 'clear 后旧句柄已从假时钟注销');
assert.equal(callbacks.length, 0, 'clear 后旧回调不在触发队列');
assert.deepEqual(runs.length, 3, 'clear 后不刷新');

queue.push('task-d', 5);
assert.equal(scheduled.length, 5, 'clear 后同任务重排要新排一次');
const newHandle = scheduled[4].handle;
assert.notEqual(newHandle, oldHandle, '重排使用新句柄');
assert.equal(timers.has(newHandle), true, '新句柄已注入假时钟');
callbacks.shift()();
assert.deepEqual(
  runs.filter((item) => item.taskId === 'task-d'),
  [{ taskId: 'task-d', attemptId: 5 }],
  '清除后同任务重排只按新 Attempt 刷新一次',
);
assert.equal(runs.length, 4, '只多一次刷新');
console.log('monitor-refresh.test.mjs: all assertions passed');
// 共享头部读的接缝：同 id 合并在途、同任务代际交回包、读失败保留上一份。
import assert from 'node:assert/strict';

import { createTaskHeaderCache } from '../src/data/taskHeaderCache.ts';

function header(id, costCents) {
  return {
    id,
    title: id,
    usage: { tokens: 10, costCents, costUnknown: 0, busyMs: 0 },
  };
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function harness() {
  const entries = new Map();
  const reads = [];
  const cache = createTaskHeaderCache({
    read: (taskId) => {
      const pending = deferred();
      reads.push({ taskId, ...pending });
      return pending.promise;
    },
    get: (taskId) => entries.get(taskId),
    set: (taskId, entry) => entries.set(taskId, entry),
  });
  return { cache, entries, reads };
}

// 同 id、同代：并发读合并成一次。
{
  const { cache, reads } = harness();
  const first = cache.refresh('a');
  const second = cache.refresh('a');
  assert.equal(reads.length, 1, '同 id 同代只发一次');
  reads[0].resolve(header('a', 7));
  await Promise.all([first, second]);
  assert.equal(cache.get('a').header.usage.costCents, 7);
  assert.equal(cache.get('a').loading, false);
}

// 不同 id 各发各的，不互相盖。
{
  const { cache, reads } = harness();
  const a = cache.refresh('a');
  const b = cache.refresh('b');
  assert.equal(reads.length, 2, '不同 id 分开读');
  reads[0].resolve(header('a', 1));
  reads[1].resolve(header('b', 2));
  await Promise.all([a, b]);
  assert.equal(cache.get('a').header.usage.costCents, 1);
  assert.equal(cache.get('b').header.usage.costCents, 2);
}

// 双形态迟到对照：先开始的旧完整读晚到，不能盖掉后开始、先落地的新投影。
{
  const { cache, reads } = harness();
  const full = cache.begin('a');
  const narrow = cache.refresh('a');
  reads[0].resolve(header('a', 9));
  await narrow;
  assert.equal(cache.get('a').header.usage.costCents, 9);
  assert.equal(cache.commit(full, header('a', 1)), false, '旧完整包晚到被拒');
  assert.equal(cache.get('a').header.usage.costCents, 9, '金额不回滚');
}

// 同一个代次里，开始更晚的完整读可以交：起读次序比到达次序算数。
{
  const { cache, reads } = harness();
  const narrow = cache.refresh('a');
  const full = cache.begin('a');
  reads[0].resolve(header('a', 1));
  await narrow;
  assert.equal(cache.commit(full, header('a', 9)), true, '后开始的读取胜');
  assert.equal(cache.get('a').header.usage.costCents, 9);
}

// 完整读先开始、也先落地：先接住，再让后开始的投影覆盖。
{
  const { cache, reads } = harness();
  const full = cache.begin('a');
  assert.equal(cache.commit(full, header('a', 1)), true);
  const narrow = cache.refresh('a');
  reads[0].resolve(header('a', 9));
  await narrow;
  assert.equal(cache.get('a').header.usage.costCents, 9);
}

// 完整读的新事实先赢：在途旧窄读晚到也不能盖回去。
{
  const { cache, reads } = harness();
  const pending = cache.refresh('a');
  const full = cache.begin('a');
  assert.equal(cache.commit(full, header('a', 9)), true);
  reads[0].resolve(header('a', 1));
  await pending;
  assert.equal(cache.get('a').header.usage.costCents, 9, '旧回包不盖新事实');
}

// 通知/ready 后作废：在通知前开始的完整读即使晚到也被拒。
{
  const { cache } = harness();
  const full = cache.begin('a');
  cache.invalidate('a');
  assert.equal(cache.commit(full, header('a', 1)), false, '作废代次的完整包被拒');
}

// 通知/ready 后作废再取：新读的结果是最终事实，旧读结果作废。
{
  const { cache, reads } = harness();
  const old = cache.refresh('a');
  cache.invalidate('a');
  const fresh = cache.refresh('a');
  assert.equal(reads.length, 2, '作废后必须重新发起，不复用旧 Promise');
  reads[0].resolve(header('a', 1));
  reads[1].resolve(header('a', 2));
  await Promise.all([old, fresh]);
  assert.equal(cache.get('a').header.usage.costCents, 2);
}

// 读失败不变 0：保留上一份头部，只记错误。
{
  const { cache, reads } = harness();
  const before = cache.begin('a');
  assert.equal(cache.commit(before, header('a', 5)), true);
  const pending = cache.refresh('a');
  reads[0].reject(new Error('读不到'));
  await pending;
  assert.equal(cache.get('a').header.usage.costCents, 5, '失败不把金额清成 0');
  assert.equal(cache.get('a').error, '读不到');
  assert.equal(cache.get('a').loading, false);
}

console.log('task-header-cache.test.mjs: all assertions passed');

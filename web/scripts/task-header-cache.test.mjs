// 共享头部读的接缝：同 id 合并在途、旧回包不能盖新事实、读失败保留上一份。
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

// 完整读 accept 的新事实先赢：在途旧回包晚到也不能盖回去。
{
  const { cache, reads } = harness();
  const pending = cache.refresh('a');
  cache.accept('a', header('a', 9));
  reads[0].resolve(header('a', 1));
  await pending;
  assert.equal(cache.get('a').header.usage.costCents, 9, '旧回包不盖新事实');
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
  cache.accept('a', header('a', 5));
  const pending = cache.refresh('a');
  reads[0].reject(new Error('读不到'));
  await pending;
  assert.equal(cache.get('a').header.usage.costCents, 5, '失败不把金额清成 0');
  assert.equal(cache.get('a').error, '读不到');
  assert.equal(cache.get('a').loading, false);
}

console.log('task-header-cache.test.mjs: all assertions passed');

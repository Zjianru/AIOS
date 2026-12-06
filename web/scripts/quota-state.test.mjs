// 行头额度状态的同一组转移：当前身份采用，旧身份原样保留（不写进任何字段）。
// 载入页面真实行头调用的那份纯 .ts；不另写一套判断。
import assert from 'node:assert/strict';

import {
  currentQuotaState,
  quotaAsked,
  quotaFailed,
  quotaLoaded,
} from '../src/data/quotaState.ts';

const quota = (amount, currency = 'CNY') => ({
  balance: { currency, amount },
  checkedAt: 1,
});
const state = (identity, value) => ({
  identity,
  quota: value,
  error: null,
  asking: false,
});
const shownAmount = (value) => value?.quota?.balance?.amount ?? null;

// 早到 / 当前身份：三路转移都落到当前状态。
{
  const before = state(3, null);
  const asked = quotaAsked(before, 3);
  assert.equal(asked.asking, true, '当前身份开始查询要转圈');
  assert.equal(asked.error, null, '开始查询清掉上一次错误');

  const loaded = quotaLoaded(before, 3, quota(110));
  assert.equal(loaded.identity, 3, '采用的结果属于当前身份');
  assert.equal(shownAmount(loaded), 110, '当前身份采用正式回包的值');
  assert.equal(loaded.asking, false, '采用后不再转圈');

  const failed = quotaFailed(before, 3, '查询失败');
  assert.equal(failed.error, '查询失败', '当前身份记这次错误');
  assert.equal(failed.asking, false, '失败后不再转圈');
}

// 晚到 / 旧身份：转移原样返回上一份状态，行头也取不到旧值。
// 同一处 assert.equal 就是「错误采用旧值」会红的地方。
{
  const before = state(4, quota(25));
  for (const [name, next] of [
    ['asked', quotaAsked(before, 3)],
    ['loaded', quotaLoaded(before, 3, quota(110))],
    ['failed', quotaFailed(before, 3, '旧身份失败')],
  ]) {
    assert.equal(next, before, `${name}: 旧身份的回包不能改写状态`);
    assert.equal(
      shownAmount(currentQuotaState(next, 4)),
      25,
      `${name}: 行头仍是当前身份的值`,
    );
  }
}

// A→B→A 的真实身份顺序：0→1→2。旧的 A（代 0）110 迟到时当前是回到 A 的新一代 2，
// 不能因为「又是 A 的配置」就采用旧值。
{
  const genA1 = state(0, quota(110));
  const genB = state(1, quota(25, 'USD'));
  const genA2 = state(2, quota(55));

  assert.equal(shownAmount(quotaLoaded(genB, 1, quota(25, 'USD'))), 25, 'B 代采用 B 的回包');
  const lateA = quotaLoaded(genA2, 0, quota(110));
  assert.equal(lateA, genA2, 'A→B→A 之后旧 A 的迟到回包原样丢弃');
  assert.equal(shownAmount(currentQuotaState(lateA, 2)), 55, '行头显示新 A 的正式值');

  // 早到的 A2 回包才采用；与上面同一条 currentQuotaState 观察点。
  const freshA = quotaLoaded(genA2, 2, quota(55));
  assert.equal(freshA.identity, 2);
  assert.equal(shownAmount(currentQuotaState(freshA, 2)), 55, '当前代采用后行头可显示');
}

console.log('quota-state: ok');

import assert from 'node:assert/strict';
import {
  isProgramMessage,
  isTypedUserMessage,
  messageOriginOf,
} from '../src/data/messageOrigin.ts';

// 页面只读来源字段；旧日志由服务端读接口回退后随事件下发，页面不再维护 rpcId 前缀表。
assert.equal(isProgramMessage({ origin: { kind: 'program', delivery: 'steer' } }), true);
assert.equal(isProgramMessage({ origin: { kind: 'program' } }), true);
assert.equal(isProgramMessage({ origin: { kind: 'user' } }), false);
assert.equal(isTypedUserMessage({ origin: { kind: 'user' } }), true);
assert.equal(isTypedUserMessage({ origin: { kind: 'program' } }), false);
assert.equal(isTypedUserMessage({ origin: { kind: 'unknown' } }), false);
assert.equal(messageOriginOf(null), null);
assert.equal(messageOriginOf({}), null);
assert.equal(messageOriginOf({ origin: { kind: 'nope' } }), null);
// 没有 origin 的旧读法不猜（服务端回退后才下发）；页面不按 rpcId 形状推断。
assert.equal(isProgramMessage({ source: { kind: 'user', rpcId: 'fixed-block:abc' } }), false);
assert.equal(isTypedUserMessage({ source: { kind: 'user', rpcId: 'uuid-1' } }), false);
console.log('message origin: program messages hidden from user bubbles, typed users restored');

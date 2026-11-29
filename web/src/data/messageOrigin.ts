/**
 * 消息来源事实（内核消息上的 origin 字段：user / kind / program / unknown）。
 *
 * 唯一一份事实在内核；旧日志由服务端读接口用同一个 helper 回退后随事件下发，
 * 页面不再自己维护 rpcId 前缀表（删掉了 data/programMessages.ts）。
 */
export type MessageOrigin =
  | { kind: 'user' }
  | { kind: 'kind' }
  | { kind: 'program'; delivery?: string }
  | { kind: 'unknown' };

/** 读一条消息的 origin；没有这个字段（很旧的读法）返回 null。 */
export function messageOriginOf(message: unknown): MessageOrigin | null {
  if (!message || typeof message !== 'object') return null;
  const origin = (message as { origin?: unknown }).origin;
  if (!origin || typeof origin !== 'object') return null;
  const kind = (origin as { kind?: unknown }).kind;
  if (kind === 'user' || kind === 'kind' || kind === 'program' || kind === 'unknown') {
    return origin as MessageOrigin;
  }
  return null;
}

/** 程序注入的消息（任务报回/唤醒/固定块等）：不进对话气泡、不被放回输入框。 */
export function isProgramMessage(message: unknown): boolean {
  return messageOriginOf(message)?.kind === 'program';
}

/** 用户自己打的消息（含直接回答提问卡）：气泡和放回只认它。 */
export function isTypedUserMessage(message: unknown): boolean {
  return messageOriginOf(message)?.kind === 'user';
}

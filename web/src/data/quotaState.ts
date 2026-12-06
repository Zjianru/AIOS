/**
 * 行头额度状态的身份转移（纯函数）。
 *
 * 每一发正式读口的回包都带着它出发时的身份；只有和当前身份相同的那一发能改写
 * 状态。旧身份的迟到回包原样丢弃，不写进任何字段。页面行头调这里同一组函数，
 * 定向单测也载入同一份 .ts，不另写一套判断。
 */
import type { ConnectionQuotaResponse } from './generated/ConnectionQuotaResponse';

/** 行头这一行当前身份的额度状态。 */
export interface QuotaState {
  /** 这份结果属于哪一代身份；和当前代不相等时整份不显示。 */
  identity: number;
  quota: ConnectionQuotaResponse | null;
  error: string | null;
  asking: boolean;
}

/** 这一发请求开始：只更新当前身份的状态。 */
export function quotaAsked(previous: QuotaState, identity: number): QuotaState {
  return previous.identity === identity
    ? { ...previous, asking: true, error: null }
    : previous;
}

/** 这一发成功：当前身份采用新值；旧身份的回包原样保留。 */
export function quotaLoaded(
  previous: QuotaState,
  identity: number,
  quota: ConnectionQuotaResponse,
): QuotaState {
  return previous.identity === identity
    ? { identity, quota, error: null, asking: false }
    : previous;
}

/** 这一发失败：当前身份记错误；旧身份的回包原样保留。 */
export function quotaFailed(previous: QuotaState, identity: number, message: string): QuotaState {
  return previous.identity === identity
    ? { ...previous, error: message, asking: false }
    : previous;
}

/** 行头只显示当前身份的这份状态；换代后旧值不挂在新配置上。 */
export function currentQuotaState(state: QuotaState, identity: number): QuotaState | null {
  return state.identity === identity ? state : null;
}

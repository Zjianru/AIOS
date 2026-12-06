/**
 * 余额/套餐余量的查询节奏（T016 验收修复，照 Magpie 的默认：打开页面查一次、
 * 手动刷新、缓存 + 最小间隔）。两个数值先用常量，Claude 给具体值后只改这里。
 */
import { fetchConnectionQuota, type ConnectionQuotaResponse } from '@/data/service';

/** 一次成功结果在这段时间内算新鲜：再次打开编辑器直接用缓存，不再打厂商接口。 */
export const QUOTA_CACHE_TTL_MS = 5 * 60_000;
/** 同一连接两次自动查询的最小间隔；手动刷新（force）不受这条限制。 */
export const QUOTA_MIN_INTERVAL_MS = 60_000;

interface Entry {
  quota: ConnectionQuotaResponse;
  /** 结果时间（页面显示「更新于」）。 */
  at: number;
  /** 最近一次请求的时间（最小间隔从这里算）。 */
  attemptedAt: number;
}

const entries = new Map<string, Entry>();
const inflight = new Map<string, Promise<ConnectionQuotaResponse>>();
/**
 * 每条连接当前的额度身份。只有正式保存、设置分节重挂、凭据变更，或正式
 * 读面看到连接事实换了一份时才向前一代；不由地址/预设/时间拼出来。
 * A→B→A 回到同一个配置也是新的一代，旧缓存槽和旧在途都不再算数。
 */
const identities = new Map<string, number>();
/** 最近一次正式读面里看到的额度事实；只用来发现「正式读面换了对象」。 */
const observed = new Map<string, string>();

function scopedKey(id: string, identity: number): string {
  return id + '\u0000' + String(identity);
}

function identityOf(id: string): number {
  return identities.get(id) ?? 0;
}

/** 换代时把旧身份的缓存和在途一起作废：旧回包回来也找不到自己的槽。 */
function forget(id: string): void {
  const prefix = id + '\u0000';
  for (const key of entries.keys()) {
    if (key.startsWith(prefix)) entries.delete(key);
  }
  for (const key of inflight.keys()) {
    if (key.startsWith(prefix)) inflight.delete(key);
  }
}

function advance(id: string, facts: string): number {
  const next = identityOf(id) + 1;
  identities.set(id, next);
  observed.set(id, facts);
  forget(id);
  return next;
}

/** 当前这一代；页面用它判断保存回执回来时中间有没有已经换过代。 */
export function quotaIdentity(id: string): number {
  return identityOf(id);
}

/** 设置分节重挂：同一份配置也重新开一代，行头重新走一次正式读口。 */
export function remountQuotaIdentity(id: string, facts: string): number {
  return advance(id, facts);
}

/**
 * 正式读面换了额度事实（换地址/预设/凭据，或别处保存）：换代。事实没变
 * 就不动，免得无关的设置推送也重查。
 */
export function adoptQuotaFacts(id: string, facts: string): number {
  if (observed.get(id) === facts) return identityOf(id);
  return advance(id, facts);
}

/**
 * 本页一次正式保存落地。回执里的连接事实和当前身份看到的不同（读面推送
 * 还没到）时换代并记下回执事实；推送先到、已经换过代时不再换。读面看不
 * 出差别（同一秒换 key）时，只有本页这次真的写了新凭据才换代。
 * `saveStart` 是点保存那一刻的代，用来判断中间有没有已经换过代。
 */
export function savedQuotaIdentity(
  id: string,
  facts: string,
  saveStart: number,
  credentialChanged: boolean,
): number {
  if (observed.get(id) !== facts) return advance(id, facts);
  if (credentialChanged && identityOf(id) === saveStart) return advance(id, facts);
  return identityOf(id);
}

export function cachedQuota(id: string, identity: number): Entry | undefined {
  return entries.get(scopedKey(id, identity));
}

/**
 * 查一次（或复用缓存）。force 是用户点了「刷新」：不等最小间隔，立即打厂商接口。
 * 自动查询（打开编辑器）传 false，缓存新鲜或刚查过就直接用上次结果。
 * identity 是当前额度身份；换了身份就是另一个缓存槽和另一条在途请求。
 */
export async function loadQuota(
  id: string,
  identity: number,
  { force = false }: { force?: boolean } = {},
): Promise<ConnectionQuotaResponse> {
  const key = scopedKey(id, identity);
  const cached = entries.get(key);
  if (cached && !force) {
    const now = Date.now();
    if (now - cached.attemptedAt < QUOTA_MIN_INTERVAL_MS || now - cached.at < QUOTA_CACHE_TTL_MS) {
      return cached.quota;
    }
  }
  const pending = inflight.get(key);
  if (pending) return pending;
  const attemptedAt = Date.now();
  const request = fetchConnectionQuota(id)
    .then((quota) => {
      // 期间换过代：旧回包不写进新身份的槽，也不留旧身份缓存。
      if (identityOf(id) === identity) {
        entries.set(key, { quota, at: Date.now(), attemptedAt });
      }
      return quota;
    })
    .finally(() => {
      if (inflight.get(key) === request) inflight.delete(key);
    });
  inflight.set(key, request);
  return request;
}

/** 测试用：清掉进程内缓存。 */
export function resetQuotaCache(): void {
  entries.clear();
  inflight.clear();
  identities.clear();
  observed.clear();
}

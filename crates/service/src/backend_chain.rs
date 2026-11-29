//! 后端失败分类与冷却：照 DSH `dsh-vision-router@3.4.0` 的
//! `classifyVisionFailure` / `createVisionCircuitBreaker`
//! （`lib/vision-resilience.js:1-430`；调用点在换后端时先 inspect、失败后 record）。
//!
//! 看图链和联网搜索共用这里的失败类别与「失败 -> 冷却多久」规则。两边的冷却状态
//! 都放在已有的那一份事实里：看图是运行时内存表，搜索是设置里的 health（也就是
//! 「联网来源」显示的「冷却到几点」），不另建第二份。

use std::collections::BTreeMap;
use std::sync::Mutex;

/// 一次后端失败所属的类别；决定换不换下一家、要不要冷却。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailureKind {
    RateLimited,
    Auth,
    Timeout,
    /// 后端只认文字、不接受图片内容（不是鉴权/网络失败）。
    UnsupportedContent,
    Other,
}

/// 一次失败的可冷却事实。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) kind: FailureKind,
    /// 后端给的 Retry-After（毫秒）；没有就按类别默认。
    pub(crate) retry_after_ms: Option<u64>,
}

impl Failure {
    pub(crate) fn new(kind: FailureKind) -> Self {
        Self {
            kind,
            retry_after_ms: None,
        }
    }

    pub(crate) fn rate_limited(retry_after_ms: Option<u64>) -> Self {
        Self {
            kind: FailureKind::RateLimited,
            retry_after_ms,
        }
    }

    /// 冷却毫秒；0 = 本次不冷却（换下一家即可）。
    pub(crate) fn cooldown_ms(self) -> u64 {
        match self.kind {
            FailureKind::RateLimited => self.retry_after_ms.unwrap_or(60_000),
            FailureKind::Auth => 10 * 60_000,
            FailureKind::Timeout | FailureKind::UnsupportedContent | FailureKind::Other => 0,
        }
    }
}

/// 进程内冷却表（看图链用）；键是后端身份，值是冷却截止的 Unix 毫秒。
pub(crate) struct Cooldowns {
    until: Mutex<BTreeMap<String, u64>>,
}

impl Cooldowns {
    pub(crate) fn new() -> Self {
        Self {
            until: Mutex::new(BTreeMap::new()),
        }
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis() as u64)
    }

    pub(crate) fn blocked(&self, key: &str) -> bool {
        let now = Self::now_ms();
        self.until
            .lock()
            .expect("后端冷却锁被毒化")
            .get(key)
            .is_some_and(|until| *until > now)
    }

    pub(crate) fn record(&self, key: &str, failure: Failure) {
        let extra = failure.cooldown_ms();
        if extra == 0 {
            return;
        }
        self.until
            .lock()
            .expect("后端冷却锁被毒化")
            .insert(key.to_owned(), Self::now_ms() + extra);
    }

    #[cfg(test)]
    pub(crate) fn until(&self, key: &str) -> Option<u64> {
        self.until
            .lock()
            .expect("后端冷却锁被毒化")
            .get(key)
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsh_cooldown_durations_are_shared_by_both_chains() {
        assert_eq!(
            Failure::rate_limited(Some(1_234)).cooldown_ms(),
            1_234,
            "429 优先用 Retry-After"
        );
        assert_eq!(
            Failure::rate_limited(None).cooldown_ms(),
            60_000,
            "没有 Retry-After 时 60 秒"
        );
        assert_eq!(
            Failure::new(FailureKind::Auth).cooldown_ms(),
            10 * 60_000,
            "鉴权失败 10 分钟"
        );
        assert_eq!(
            Failure::new(FailureKind::Timeout).cooldown_ms(),
            0,
            "超时只换下一家，不冷却"
        );
    }

    #[test]
    fn zero_cooldown_does_not_open_the_gate() {
        let cooldowns = Cooldowns::new();
        cooldowns.record("backend", Failure::new(FailureKind::Timeout));
        assert!(!cooldowns.blocked("backend"));
        cooldowns.record("backend", Failure::rate_limited(Some(60_000)));
        assert!(cooldowns.blocked("backend"));
    }
}

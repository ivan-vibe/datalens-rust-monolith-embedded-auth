//! In-memory sign-in throttling.
//!
//! Embedded and standalone auth are single-process, so a process-local window is enough. Two
//! independent buckets are kept: per client IP (credential spraying) and per login (targeted
//! guessing). Only failures count; a successful sign-in clears the login bucket but leaves the
//! IP bucket alone so one valid account cannot reset an attacker's spray budget.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PRUNE_ABOVE: usize = 4096;

struct Bucket {
    started: Instant,
    count: u32,
}

pub struct SigninLimiter {
    window: Duration,
    max_per_login: u32,
    max_per_ip: u32,
    buckets: Mutex<HashMap<String, Bucket>>,
}

impl SigninLimiter {
    pub fn new(window: Duration, max_per_login: u32, max_per_ip: u32) -> Self {
        Self {
            window,
            max_per_login: max_per_login.max(1),
            max_per_ip: max_per_ip.max(1),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// `Some(retry_after_secs)` when either bucket is exhausted.
    pub fn check(&self, ip: &str, login: &str) -> Option<u64> {
        let now = Instant::now();
        let mut buckets = self.buckets.lock().ok()?;
        prune(&mut buckets, now, self.window);
        let login_key = login_key(login);
        let ip_key = ip_key(ip);
        let retry = |bucket: Option<&Bucket>| -> Option<u64> {
            bucket.and_then(|bucket| {
                let elapsed = now.saturating_duration_since(bucket.started);
                (elapsed < self.window)
                    .then(|| (self.window - elapsed).as_secs().max(1))
            })
        };
        let login_limited = buckets
            .get(&login_key)
            .is_some_and(|bucket| bucket.count >= self.max_per_login);
        let ip_limited = buckets
            .get(&ip_key)
            .is_some_and(|bucket| bucket.count >= self.max_per_ip);
        if login_limited {
            return retry(buckets.get(&login_key));
        }
        if ip_limited {
            return retry(buckets.get(&ip_key));
        }
        None
    }

    pub fn record_failure(&self, ip: &str, login: &str) {
        let now = Instant::now();
        let Ok(mut buckets) = self.buckets.lock() else { return };
        prune(&mut buckets, now, self.window);
        bump(&mut buckets, ip_key(ip), now, self.window);
        bump(&mut buckets, login_key(login), now, self.window);
    }

    /// A successful sign-in resets the account bucket; the per-IP budget is intentionally kept.
    pub fn record_success(&self, login: &str) {
        let Ok(mut buckets) = self.buckets.lock() else { return };
        buckets.remove(&login_key(login));
    }

    #[cfg(test)]
    fn count(&self, key: &str) -> Option<u32> {
        self.buckets.lock().ok()?.get(key).map(|bucket| bucket.count)
    }
}

fn ip_key(ip: &str) -> String {
    format!("ip:{ip}")
}

fn login_key(login: &str) -> String {
    format!("login:{}", login.trim().to_lowercase())
}

fn bump(buckets: &mut HashMap<String, Bucket>, key: String, now: Instant, window: Duration) {
    match buckets.get_mut(&key) {
        Some(bucket) if now.saturating_duration_since(bucket.started) < window => {
            bucket.count = bucket.count.saturating_add(1);
        }
        Some(bucket) => {
            bucket.started = now;
            bucket.count = 1;
        }
        None => {
            buckets.insert(
                key,
                Bucket {
                    started: now,
                    count: 1,
                },
            );
        }
    }
}

fn prune(buckets: &mut HashMap<String, Bucket>, now: Instant, window: Duration) {
    if buckets.len() <= PRUNE_ABOVE {
        return;
    }
    buckets.retain(|_, bucket| now.saturating_duration_since(bucket.started) < window);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_and_ip_buckets_are_independent() {
        let limiter = SigninLimiter::new(Duration::from_secs(60), 2, 5);
        assert_eq!(limiter.check("1.2.3.4", "alice"), None);
        limiter.record_failure("1.2.3.4", "alice");
        limiter.record_failure("1.2.3.4", "alice");
        assert!(limiter.check("1.2.3.4", "alice").is_some());
        // Another account from the same IP still has budget; the account bucket is global,
        // so the same login from another IP is throttled too.
        assert_eq!(limiter.check("1.2.3.4", "bob"), None);
        assert!(limiter.check("5.6.7.8", "alice").is_some());
    }

    #[test]
    fn success_clears_the_login_bucket_but_not_the_ip_bucket() {
        let limiter = SigninLimiter::new(Duration::from_secs(60), 2, 5);
        limiter.record_failure("1.2.3.4", "alice");
        limiter.record_failure("1.2.3.4", "alice");
        limiter.record_success("alice");
        assert_eq!(limiter.count("login:alice"), None);
        assert_eq!(limiter.count("ip:1.2.3.4"), Some(2));
        assert_eq!(limiter.check("1.2.3.4", "alice"), None);
    }

    #[test]
    fn login_keys_are_case_insensitive() {
        let limiter = SigninLimiter::new(Duration::from_secs(60), 1, 10);
        limiter.record_failure("1.2.3.4", "Admin");
        assert!(limiter.check("1.2.3.4", "admin").is_some());
    }
}

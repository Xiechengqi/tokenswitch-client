//! Only management request timestamps are shared between credentials.
//! An identity comes from /api/me or a previously verified device binding.
use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Resource {
    Usage,
    Balance,
}

#[derive(Default, Debug)]
struct Window {
    sent: VecDeque<Instant>,
    until: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Limits(Mutex<BTreeMap<(String, Resource), Window>>);

impl std::fmt::Debug for Limits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Limits")
    }
}

const WINDOW: Duration = Duration::from_secs(60);
const MAX_KEYS: usize = 4096;

impl Limits {
    pub(super) fn reserve(
        &self,
        subject: &str,
        resource: Resource,
        now: Instant,
    ) -> Result<(), u64> {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let key = (subject.to_owned(), resource);
        if all.len() >= MAX_KEYS && !all.contains_key(&key) {
            all.retain(|_, w| {
                w.until.is_some_and(|t| t > now) || w.sent.back().is_some_and(|v| *v + WINDOW > now)
            });
            if all.len() >= MAX_KEYS {
                return Err(60_000);
            }
        }
        let window = all.entry(key).or_default();
        window.sent.retain(|v| *v + WINDOW > now);
        let next = (window.sent.len() >= 10)
            .then(|| window.sent[0] + WINDOW)
            .max(window.until);
        if let Some(until) = next.filter(|v| *v > now) {
            return Err((until - now).as_millis().max(1) as u64);
        }
        window.sent.push_back(now);
        Ok(())
    }

    pub(super) fn throttle(
        &self,
        subject: &str,
        resource: Resource,
        now: Instant,
        wait: Option<u64>,
    ) {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(w) = all.get_mut(&(subject.to_owned(), resource)) {
            let until =
                now + Duration::from_millis(wait.unwrap_or(60_000).clamp(1_000, 86_400_000));
            w.until = w.until.max(Some(until));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ollama_user_budget_is_atomic_and_each_endpoint_recovers_independently() {
        let limits = Limits::default();
        let now = Instant::now();
        std::thread::scope(|scope| {
            let attempts = (0..15)
                .map(|_| scope.spawn(|| limits.reserve("user", Resource::Usage, now)))
                .collect::<Vec<_>>();
            assert_eq!(
                attempts
                    .into_iter()
                    .map(|t| t.join().unwrap())
                    .filter(Result::is_ok)
                    .count(),
                10
            );
        });
        assert_eq!(
            limits.reserve("user", Resource::Usage, now + Duration::from_secs(59)),
            Err(1_000)
        );
        limits.reserve("other", Resource::Usage, now).unwrap();
        limits.reserve("user", Resource::Balance, now).unwrap();
        limits.throttle("user", Resource::Balance, now, Some(90_000));
        limits.throttle("user", Resource::Balance, now, Some(1000));
        assert_eq!(
            limits.reserve("user", Resource::Balance, now + WINDOW),
            Err(30_000)
        );
        limits
            .reserve("user", Resource::Usage, now + WINDOW)
            .unwrap();
        limits
            .reserve("user", Resource::Balance, now + Duration::from_secs(90))
            .unwrap();
    }
}

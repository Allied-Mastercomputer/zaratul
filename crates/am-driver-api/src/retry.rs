//! When to send a failed request again and how long to wait first.

use std::time::Duration;

use am_backend_proto::CallError;

/// Retries of a failed request: only errors that may pass ([`CallError::retryable`]), at most `max_retries` times,
/// waiting what the provider asked (`Retry-After`) or an exponential backoff from `base` capped at `cap`, with
/// jitter so parallel callers spread out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// The most retries of one request.
    pub max_retries: u32,
    /// The first backoff.
    pub base: Duration,
    /// The longest wait, the provider's own included.
    pub cap: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy { max_retries: 5, base: Duration::from_secs(1), cap: Duration::from_secs(60) }
    }
}

impl RetryPolicy {
    /// No retries.
    #[must_use]
    pub fn none() -> RetryPolicy {
        RetryPolicy { max_retries: 0, ..RetryPolicy::default() }
    }

    /// The wait before retry `attempt` (from 1) of a request that failed with `error`, or `None` when it is not
    /// retried. `retry_after` is the provider's own wait; `jitter` in `[0, 1)` picks a point in the upper half of the
    /// backoff.
    #[must_use]
    pub fn wait(
        &self,
        attempt: u32,
        error: &CallError,
        retry_after: Option<Duration>,
        jitter: f64,
    ) -> Option<Duration> {
        if attempt == 0 || attempt > self.max_retries || !error.retryable() {
            return None;
        }
        if let Some(asked) = retry_after {
            return Some(asked.min(self.cap));
        }
        let backoff = self.base.saturating_mul(1u32 << (attempt - 1).min(16)).min(self.cap);
        Some(backoff.mul_f64(0.5 + 0.5 * jitter.clamp(0.0, 1.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn busy() -> CallError {
        CallError::Status { code: 503, body: String::new() }
    }

    #[test]
    fn backoff_doubles_up_to_the_cap() {
        let p = RetryPolicy { max_retries: 10, base: Duration::from_secs(1), cap: Duration::from_secs(5) };
        assert_eq!(p.wait(1, &busy(), None, 1.0), Some(Duration::from_secs(1)));
        assert_eq!(p.wait(2, &busy(), None, 1.0), Some(Duration::from_secs(2)));
        assert_eq!(p.wait(3, &busy(), None, 0.0), Some(Duration::from_secs(2)));
        assert_eq!(p.wait(9, &busy(), None, 1.0), Some(Duration::from_secs(5)));
    }

    #[test]
    fn the_providers_wait_wins_within_the_cap() {
        let p = RetryPolicy::default();
        assert_eq!(p.wait(1, &busy(), Some(Duration::from_secs(7)), 0.3), Some(Duration::from_secs(7)));
        assert_eq!(p.wait(1, &busy(), Some(Duration::from_secs(600)), 0.3), Some(p.cap));
    }

    #[test]
    fn only_retryable_errors_within_the_budget_are_retried() {
        let p = RetryPolicy { max_retries: 2, ..RetryPolicy::default() };
        assert!(p.wait(3, &busy(), None, 0.5).is_none());
        assert!(p.wait(1, &CallError::Status { code: 400, body: String::new() }, None, 0.5).is_none());
        assert!(p.wait(1, &CallError::Cancelled, None, 0.5).is_none());
        assert!(RetryPolicy::none().wait(1, &busy(), None, 0.5).is_none());
    }
}

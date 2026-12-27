//! Rate gates, backoff arithmetic and circuit-breaker thresholds.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

pub const CIRCUIT_FAILURE_THRESHOLD: u32 = 3;
pub const CIRCUIT_COOLDOWN_SECONDS: u64 = 900;
pub const MAX_RETRY_AFTER_SECONDS: u64 = 86_400;

/// Whether the consecutive failure count opens the circuit.
pub fn circuit_should_open(consecutive_failures: u32) -> bool {
    consecutive_failures >= CIRCUIT_FAILURE_THRESHOLD
}

/// Deterministic backoff: an explicit `Retry-After` always wins; otherwise
/// exponential growth from `base_ms` capped at `max_seconds`. `jitter_bps`
/// (0..=5000) is the size of the jitter band and `seed_bps` (0..10000) picks a
/// point in it, so tests are deterministic while production passes a random
/// seed.
pub fn backoff_ms(
    attempt: u32,
    retry_after_seconds: Option<u64>,
    base_ms: u64,
    max_seconds: u64,
    jitter_bps: u32,
    seed_bps: u32,
) -> u64 {
    if let Some(retry) = retry_after_seconds {
        // An explicit Retry-After is respected even when it exceeds the
        // normal backoff ceiling; it is only bounded by a sane day maximum.
        let seconds = retry.clamp(1, MAX_RETRY_AFTER_SECONDS);
        return seconds.saturating_mul(1000);
    }
    let exponent = attempt.saturating_sub(1).min(16);
    let base = base_ms.saturating_mul(1u64 << exponent);
    let cap_ms = max_seconds.saturating_mul(1000).max(base_ms);
    let capped = base.min(cap_ms);
    let band = u64::from(jitter_bps.min(5000));
    let seed = u64::from(seed_bps.min(10_000));
    let reduction = capped.saturating_mul(band).saturating_mul(seed) / 100_000_000;
    capped.saturating_sub(reduction)
}

/// Per-source gate: at most `max_concurrent` calls in flight and at least
/// `min_interval` between starts. Permits are RAII: cancelling a future frees
/// the slot immediately.
pub struct SourceGate {
    semaphore: Arc<Semaphore>,
    interval: Duration,
    next_slot: Mutex<Option<Instant>>,
}

impl SourceGate {
    pub fn new(max_concurrent: u16, min_interval_ms: u64) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(max_concurrent.max(1) as usize)),
            interval: Duration::from_millis(min_interval_ms),
            next_slot: Mutex::new(None),
        }
    }

    pub async fn acquire(&self) -> OwnedSemaphorePermit {
        let permit = self
            .semaphore
            .clone()
            .acquire_owned()
            .await
            .expect("source gate semaphore is never closed");
        let mut next = self.next_slot.lock().await;
        let now = Instant::now();
        let slot = match *next {
            Some(previous) if previous > now => previous,
            _ => now,
        };
        *next = Some(slot + self.interval);
        drop(next);
        let wait = slot.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        permit
    }

    pub fn available(&self) -> usize {
        self.semaphore.available_permits()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_sets_backoff_without_bypass() {
        // AC-07: an explicit Retry-After is honoured and bounded.
        assert_eq!(backoff_ms(1, Some(120), 1_000, 60, 0, 0), 120_000);
        assert_eq!(backoff_ms(5, Some(100_000), 1_000, 60, 0, 0), 86_400_000);
        assert_eq!(backoff_ms(1, Some(0), 1_000, 60, 0, 0), 1_000);
    }

    #[test]
    fn exponential_backoff_is_capped_and_jittered_within_band() {
        assert_eq!(backoff_ms(1, None, 1_000, 60, 0, 0), 1_000);
        assert_eq!(backoff_ms(2, None, 1_000, 60, 0, 0), 2_000);
        assert_eq!(backoff_ms(3, None, 1_000, 60, 0, 0), 4_000);
        assert_eq!(backoff_ms(10, None, 1_000, 60, 0, 0), 60_000);
        let full = backoff_ms(3, None, 1_000, 60, 2_000, 10_000);
        assert_eq!(full, 3_200); // 4000 - 20% of 4000
        let none = backoff_ms(3, None, 1_000, 60, 2_000, 0);
        assert_eq!(none, 4_000);
        assert!(full <= none);
    }

    #[test]
    fn challenge_requires_intervention_and_pauses() {
        // AC-08: a CAPTCHA or MFA challenge is persistent, not retried and
        // never solved automatically.
        use shopper_domain::ErrorCode;
        assert!(ErrorCode::ChallengeRequired.requires_intervention());
        assert!(!ErrorCode::ChallengeRequired.is_transient());
        assert!(ErrorCode::AuthExpired.requires_intervention());
        assert!(ErrorCode::ChallengeRequired.http_status() == 409);
        // Transient errors stay retryable; challenge does not.
        assert!(ErrorCode::RateLimited.is_transient());
        assert!(ErrorCode::UpstreamTimeout.is_transient());
        assert_eq!(backoff_ms(1, None, 1_000, 60, 0, 0), 1_000);
    }

    #[test]
    fn circuit_opens_after_three_relevant_failures() {
        assert!(!circuit_should_open(0));
        assert!(!circuit_should_open(2));
        assert!(circuit_should_open(3));
        assert!(circuit_should_open(4));
    }

    #[tokio::test(start_paused = true)]
    async fn gate_enforces_spacing_and_frees_slots_on_cancel() {
        let gate = Arc::new(SourceGate::new(1, 1_000));
        let start = Instant::now();
        let first = gate.acquire().await;
        assert_eq!(start.elapsed().as_millis(), 0);
        drop(first);

        let second = gate.acquire().await;
        assert_eq!(start.elapsed().as_millis(), 1_000);
        drop(second);

        // Concurrency limit of one: a second task waits until the first releases.
        let gate2 = Arc::new(SourceGate::new(1, 0));
        let held = gate2.acquire().await;
        let gate3 = gate2.clone();
        let waiter = tokio::spawn(async move {
            let _permit = gate3.acquire().await;
            Instant::now()
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());
        drop(held);
        let acquired_at = waiter.await.unwrap();
        assert!(acquired_at >= start);

        // Cancellation releases the waiting task and keeps permits available.
        let gate4 = Arc::new(SourceGate::new(1, 10_000));
        let first = gate4.acquire().await;
        let gate5 = gate4.clone();
        let waiting = tokio::spawn(async move {
            let _ = gate5.acquire().await;
        });
        tokio::task::yield_now().await;
        waiting.abort();
        let _ = waiting.await;
        drop(first);
        assert_eq!(gate4.available(), 1);
    }
}

//! Self-tuning hedged-fetch decision math (architecture §6.3).
//!
//! This module contains the **pure** state machine logic; the async I/O wrapper
//! (`FuturesUnordered` + `CancellationToken`) lives in `aether-engine` (Phase 2).
//! Keeping the math here makes it deterministically unit-testable.
//!
//! Policy:
//! 1. Prefer primary data shards (`0..K-1`) over parity (`K..K+M-1`).
//! 2. Spawn `K` concurrent fetches.
//! 3. On the first completion, arm a hedge timer:
//!    `margin = max(fastest_ms * 0.5, 200ms)`.
//! 4. When the timer fires, launch all remaining parity shards to race stragglers.
//! 5. Cancel all remaining streams as soon as `K` shards succeed.

use std::time::Duration;

/// Minimum hedge margin floor (architecture §6.3 step 4).
pub const MIN_HEDGE_MARGIN: Duration = Duration::from_millis(200);

/// Compute the hedge margin from the fastest observed shard completion.
///
/// `margin = max(fastest * 0.5, 200ms)`.
pub fn hedge_margin(fastest: Duration) -> Duration {
    let half = fastest / 2;
    if half > MIN_HEDGE_MARGIN {
        half
    } else {
        MIN_HEDGE_MARGIN
    }
}

/// What the hedger should do at a decision point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HedgeDecision {
    /// Keep waiting; no action.
    Wait,
    /// Launch all remaining unstarted (parity) shards.
    LaunchRemaining,
    /// `K` shards succeeded; cancel all remaining streams and return.
    CancelAndReturn,
    /// Too many failures to ever reach `K`; abort.
    Abort,
}

/// Pure hedging state machine. The async engine feeds it events and acts on the
/// returned [`HedgeDecision`].
#[derive(Debug, Clone)]
pub struct HedgeState {
    data_shards: usize,
    total_shards: usize,
    next_to_fetch: usize,
    success_count: usize,
    fail_count: usize,
    hedge_armed: bool,
    hedge_fired: bool,
}

impl HedgeState {
    /// Create a hedger for a `K+M` profile with `available` healthy shards
    /// (sorted by shard index ascending by the caller).
    pub fn new(data_shards: usize, available: usize) -> Self {
        Self {
            data_shards,
            total_shards: available,
            next_to_fetch: data_shards.min(available),
            success_count: 0,
            fail_count: 0,
            hedge_armed: false,
            hedge_fired: false,
        }
    }

    /// The fastest-completion margin to arm the hedge timer with.
    pub fn on_first_success(&mut self, fastest: Duration) -> Duration {
        self.success_count += 1;
        self.hedge_armed = true;
        hedge_margin(fastest)
    }

    /// Record a successful shard fetch (after the first).
    pub fn on_success(&mut self) {
        self.success_count += 1;
    }

    /// Record a failed shard fetch; returns the next shard index to spawn, if any.
    pub fn on_failure(&mut self) -> Option<usize> {
        self.fail_count += 1;
        if self.fail_count > self.total_shards.saturating_sub(self.data_shards) {
            return None; // caller should Abort
        }
        if self.next_to_fetch < self.total_shards {
            let idx = self.next_to_fetch;
            self.next_to_fetch += 1;
            Some(idx)
        } else {
            None
        }
    }

    /// Decide what to do given the current state.
    pub fn decide(&self) -> HedgeDecision {
        if self.success_count >= self.data_shards {
            return HedgeDecision::CancelAndReturn;
        }
        if self.fail_count > self.total_shards.saturating_sub(self.data_shards) {
            return HedgeDecision::Abort;
        }
        if self.hedge_armed && !self.hedge_fired && self.next_to_fetch < self.total_shards {
            return HedgeDecision::LaunchRemaining;
        }
        HedgeDecision::Wait
    }

    /// Mark the hedge timer as fired (all remaining parity launched).
    pub fn mark_hedge_fired(&mut self) {
        self.hedge_fired = true;
        self.next_to_fetch = self.total_shards;
    }

    /// Number of successful shards so far.
    pub fn success_count(&self) -> usize {
        self.success_count
    }

    /// Number of failed shards so far.
    pub fn fail_count(&self) -> usize {
        self.fail_count
    }

    /// Whether the hedge timer has been armed.
    pub fn hedge_armed(&self) -> bool {
        self.hedge_armed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn margin_floor() {
        assert_eq!(hedge_margin(Duration::from_millis(100)), Duration::from_millis(200));
        assert_eq!(hedge_margin(Duration::from_millis(400)), Duration::from_millis(200));
        assert_eq!(hedge_margin(Duration::from_millis(1000)), Duration::from_millis(500));
    }

    #[test]
    fn cancel_on_k_successes() {
        let mut s = HedgeState::new(10, 14);
        s.on_first_success(Duration::from_millis(50));
        for _ in 0..9 {
            s.on_success();
        }
        assert_eq!(s.decide(), HedgeDecision::CancelAndReturn);
    }

    #[test]
    fn abort_on_too_many_failures() {
        let mut s = HedgeState::new(10, 14);
        // 5 failures > 14 - 10 = 4 -> abort.
        for _ in 0..5 {
            s.on_failure();
        }
        assert_eq!(s.decide(), HedgeDecision::Abort);
    }

    #[test]
    fn launch_remaining_when_armed() {
        let mut s = HedgeState::new(10, 14);
        s.on_first_success(Duration::from_millis(50));
        assert_eq!(s.decide(), HedgeDecision::LaunchRemaining);
        s.mark_hedge_fired();
        assert_eq!(s.decide(), HedgeDecision::Wait);
    }

    #[test]
    fn failure_spawns_next() {
        let mut s = HedgeState::new(10, 14);
        assert_eq!(s.on_failure(), Some(10));
        assert_eq!(s.on_failure(), Some(11));
    }
}

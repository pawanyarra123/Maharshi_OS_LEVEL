//! Deterministic mouse-dwell activation state machine (`Leo`).
//!
//! States:
//! - Inactive
//! - Dwelling
//! - Activated
//! - Processing
//! - ResultReady
//! - Cancelled
//! - EmergencyStopped
//!
//! Enforces:
//! - Cursor enters 2cm x 2cm box -> start 2s dwell timer
//! - Cursor leaves before 2s -> immediate reset to Inactive
//! - Cursor remains >= 2s -> trigger exactly one activation
//! - Prevent duplicate activation while cursor remains inside
//! - Cursor leaves while Processing -> cancel active request and ignore stale responses
//! - Emergency Stop overrides every other state

use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ActivationState {
    Inactive,
    Dwelling,
    Activated,
    Processing,
    ResultReady,
    Cancelled,
    EmergencyStopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DwellTickOutcome {
    None,
    TriggerActivation { epoch: u64 },
    CancelProcessing { epoch: u64 },
    StateChanged(ActivationState),
}

struct LeoInner {
    state: ActivationState,
    monitoring_enabled: bool,
    required_duration: Duration,
    dwell_start: Option<Instant>,
    dwell_elapsed: Duration,
    activation_epoch: u64,
}

pub struct Leo {
    inner: Mutex<LeoInner>,
}

impl Leo {
    pub fn new(required_duration_seconds: f64) -> Self {
        let secs = required_duration_seconds.max(0.1);
        Self {
            inner: Mutex::new(LeoInner {
                state: ActivationState::Inactive,
                monitoring_enabled: false,
                required_duration: Duration::from_secs_f64(secs),
                dwell_start: None,
                dwell_elapsed: Duration::ZERO,
                activation_epoch: 0,
            }),
        }
    }

    pub fn update_duration(&self, duration_seconds: f64) {
        let mut guard = self.inner.lock();
        guard.required_duration = Duration::from_secs_f64(duration_seconds.max(0.1));
    }

    pub fn state(&self) -> ActivationState {
        self.inner.lock().state
    }

    pub fn is_monitoring_enabled(&self) -> bool {
        self.inner.lock().monitoring_enabled
    }

    pub fn current_epoch(&self) -> u64 {
        self.inner.lock().activation_epoch
    }

    pub fn dwell_progress(&self) -> f64 {
        let guard = self.inner.lock();
        let req = guard.required_duration.as_secs_f64();
        if req <= 0.0 {
            return match guard.state {
                ActivationState::Dwelling
                | ActivationState::Activated
                | ActivationState::Processing
                | ActivationState::ResultReady => 1.0,
                _ => 0.0,
            };
        }
        (guard.dwell_elapsed.as_secs_f64() / req).clamp(0.0, 1.0)
    }

    pub fn start_monitoring(&self) -> ActivationState {
        let mut guard = self.inner.lock();
        guard.monitoring_enabled = true;
        guard.dwell_start = None;
        guard.dwell_elapsed = Duration::ZERO;
        guard.state = ActivationState::Inactive;
        guard.state
    }

    /// Stops monitoring and cancels any in-flight processing via epoch bump.
    pub fn stop_monitoring(&self) -> Option<u64> {
        let mut guard = self.inner.lock();
        let was_processing = matches!(
            guard.state,
            ActivationState::Activated | ActivationState::Processing
        );
        guard.monitoring_enabled = false;
        guard.dwell_start = None;
        guard.dwell_elapsed = Duration::ZERO;
        guard.state = ActivationState::Inactive;
        if was_processing {
            guard.activation_epoch += 1;
            Some(guard.activation_epoch)
        } else {
            None
        }
    }

    /// Emergency Stop overrides EVERY state, disables monitoring, and invalidates in-flight epochs.
    pub fn emergency_stop(&self) -> u64 {
        let mut guard = self.inner.lock();
        guard.monitoring_enabled = false;
        guard.dwell_start = None;
        guard.dwell_elapsed = Duration::ZERO;
        guard.activation_epoch += 1;
        guard.state = ActivationState::EmergencyStopped;
        guard.activation_epoch
    }

    /// Resets from EmergencyStopped back to Inactive (monitoring remains off until started).
    pub fn reset_emergency_stop(&self) {
        let mut guard = self.inner.lock();
        if guard.state == ActivationState::EmergencyStopped {
            guard.state = ActivationState::Inactive;
        }
    }

    /// Evaluates cursor position at `now` against whether it is inside the activation square.
    pub fn evaluate_at(&self, inside_activation_area: bool, now: Instant) -> DwellTickOutcome {
        let mut guard = self.inner.lock();

        if !guard.monitoring_enabled || guard.state == ActivationState::EmergencyStopped {
            return DwellTickOutcome::None;
        }

        if inside_activation_area {
            match guard.state {
                ActivationState::Inactive | ActivationState::Cancelled => {
                    guard.dwell_start = Some(now);
                    guard.dwell_elapsed = Duration::ZERO;
                    guard.state = ActivationState::Dwelling;
                    DwellTickOutcome::StateChanged(ActivationState::Dwelling)
                }
                ActivationState::Dwelling => {
                    let start = guard.dwell_start.get_or_insert(now);
                    let elapsed = now.saturating_duration_since(*start);
                    guard.dwell_elapsed = elapsed;
                    if elapsed >= guard.required_duration {
                        guard.activation_epoch += 1;
                        guard.state = ActivationState::Activated;
                        DwellTickOutcome::TriggerActivation {
                            epoch: guard.activation_epoch,
                        }
                    } else {
                        DwellTickOutcome::None
                    }
                }
                // Duplicate activation prevention while cursor remains inside
                ActivationState::Activated
                | ActivationState::Processing
                | ActivationState::ResultReady => DwellTickOutcome::None,
                ActivationState::EmergencyStopped => DwellTickOutcome::None,
            }
        } else {
            // Cursor is OUTSIDE the activation square
            guard.dwell_start = None;
            guard.dwell_elapsed = Duration::ZERO;

            match guard.state {
                ActivationState::Dwelling => {
                    guard.state = ActivationState::Inactive;
                    DwellTickOutcome::StateChanged(ActivationState::Inactive)
                }
                ActivationState::Activated | ActivationState::Processing => {
                    guard.activation_epoch += 1;
                    guard.state = ActivationState::Cancelled;
                    DwellTickOutcome::CancelProcessing {
                        epoch: guard.activation_epoch,
                    }
                }
                ActivationState::ResultReady | ActivationState::Cancelled => {
                    guard.state = ActivationState::Inactive;
                    DwellTickOutcome::StateChanged(ActivationState::Inactive)
                }
                ActivationState::Inactive | ActivationState::EmergencyStopped => {
                    DwellTickOutcome::None
                }
            }
        }
    }

    pub fn mark_processing(&self, epoch: u64) -> bool {
        let mut guard = self.inner.lock();
        if guard.activation_epoch == epoch && guard.state == ActivationState::Activated {
            guard.state = ActivationState::Processing;
            true
        } else {
            false
        }
    }

    pub fn mark_result_ready(&self, epoch: u64) -> bool {
        let mut guard = self.inner.lock();
        if guard.activation_epoch == epoch
            && matches!(
                guard.state,
                ActivationState::Activated | ActivationState::Processing
            )
        {
            guard.state = ActivationState::ResultReady;
            true
        } else {
            false
        }
    }

    pub fn mark_cancelled(&self, epoch: u64) -> bool {
        let mut guard = self.inner.lock();
        if guard.activation_epoch == epoch && guard.state != ActivationState::EmergencyStopped {
            guard.state = ActivationState::Cancelled;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dwell_triggers_once_after_two_seconds() {
        let leo = Leo::new(2.0);
        leo.start_monitoring();
        let t0 = Instant::now();

        assert_eq!(
            leo.evaluate_at(true, t0),
            DwellTickOutcome::StateChanged(ActivationState::Dwelling)
        );
        assert_eq!(
            leo.evaluate_at(true, t0 + Duration::from_millis(1900)),
            DwellTickOutcome::None
        );

        let triggered = leo.evaluate_at(true, t0 + Duration::from_millis(2000));
        assert_eq!(triggered, DwellTickOutcome::TriggerActivation { epoch: 1 });
        assert_eq!(leo.state(), ActivationState::Activated);

        // Staying inside must NOT trigger a duplicate activation
        assert_eq!(
            leo.evaluate_at(true, t0 + Duration::from_millis(5000)),
            DwellTickOutcome::None
        );
    }

    #[test]
    fn exit_before_two_seconds_resets_timer() {
        let leo = Leo::new(2.0);
        leo.start_monitoring();
        let t0 = Instant::now();

        leo.evaluate_at(true, t0);
        leo.evaluate_at(true, t0 + Duration::from_millis(1500));
        assert_eq!(
            leo.evaluate_at(false, t0 + Duration::from_millis(1600)),
            DwellTickOutcome::StateChanged(ActivationState::Inactive)
        );
        assert_eq!(leo.dwell_progress(), 0.0);

        // Re-entry starts fresh 2s timer
        leo.evaluate_at(true, t0 + Duration::from_millis(2000));
        assert_eq!(
            leo.evaluate_at(true, t0 + Duration::from_millis(3500)),
            DwellTickOutcome::None
        );
        assert_eq!(
            leo.evaluate_at(true, t0 + Duration::from_millis(4000)),
            DwellTickOutcome::TriggerActivation { epoch: 1 }
        );
    }

    #[test]
    fn exit_during_processing_cancels_and_rejects_stale_result() {
        let leo = Leo::new(2.0);
        leo.start_monitoring();
        let t0 = Instant::now();

        leo.evaluate_at(true, t0);
        assert_eq!(
            leo.evaluate_at(true, t0 + Duration::from_secs(2)),
            DwellTickOutcome::TriggerActivation { epoch: 1 }
        );
        assert!(leo.mark_processing(1));

        // Cursor leaves while processing -> cancels and bumps epoch
        let cancel = leo.evaluate_at(false, t0 + Duration::from_millis(2500));
        assert_eq!(cancel, DwellTickOutcome::CancelProcessing { epoch: 2 });
        assert_eq!(leo.state(), ActivationState::Cancelled);

        // Late result from epoch 1 MUST be rejected
        assert!(!leo.mark_result_ready(1));
    }

    #[test]
    fn reentry_after_result_ready_starts_fresh_cycle() {
        let leo = Leo::new(2.0);
        leo.start_monitoring();
        let t0 = Instant::now();

        leo.evaluate_at(true, t0);
        leo.evaluate_at(true, t0 + Duration::from_secs(2));
        assert!(leo.mark_processing(1));
        assert!(leo.mark_result_ready(1));

        // Leave -> resets to Inactive
        assert_eq!(
            leo.evaluate_at(false, t0 + Duration::from_secs(3)),
            DwellTickOutcome::StateChanged(ActivationState::Inactive)
        );

        // Re-enter -> fresh activation epoch 2
        leo.evaluate_at(true, t0 + Duration::from_secs(4));
        assert_eq!(
            leo.evaluate_at(true, t0 + Duration::from_secs(6)),
            DwellTickOutcome::TriggerActivation { epoch: 2 }
        );
    }

    #[test]
    fn emergency_stop_overrides_everything() {
        let leo = Leo::new(2.0);
        leo.start_monitoring();
        let t0 = Instant::now();

        leo.evaluate_at(true, t0);
        leo.evaluate_at(true, t0 + Duration::from_secs(2));
        assert!(leo.mark_processing(1));

        let stopped_epoch = leo.emergency_stop();
        assert_eq!(stopped_epoch, 2);
        assert_eq!(leo.state(), ActivationState::EmergencyStopped);
        assert!(!leo.is_monitoring_enabled());
        assert!(!leo.mark_result_ready(1));
        assert_eq!(
            leo.evaluate_at(true, t0 + Duration::from_secs(10)),
            DwellTickOutcome::None
        );
    }
}

//! Deterministic link-health policy. No I/O, timers, replay or hardware access.

use crate::error::{Error, FailureClass};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LinkHealth {
    #[default]
    Healthy,
    Degraded,
    Lost,
    Uncertain,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    Continue,
    Observe,
    Retire,
    Stop,
}

#[derive(Debug, Default)]
pub struct LinkDetector {
    health: LinkHealth,
}

impl LinkDetector {
    pub fn health(&self) -> LinkHealth {
        self.health
    }

    /// A slow but valid observation is not equivalent to a failed exchange.
    /// A retired generation cannot be healed by a late successful observation.
    pub fn observe_success(&mut self, slow: bool) -> RecoveryAction {
        match self.health {
            LinkHealth::Healthy | LinkHealth::Degraded => {
                self.health = if slow {
                    LinkHealth::Degraded
                } else {
                    LinkHealth::Healthy
                };
                if slow {
                    RecoveryAction::Observe
                } else {
                    RecoveryAction::Continue
                }
            }
            LinkHealth::Cancelled => RecoveryAction::Stop,
            LinkHealth::Lost | LinkHealth::Uncertain => RecoveryAction::Retire,
        }
    }

    pub fn observe_error(&mut self, error: &Error) -> RecoveryAction {
        if matches!(&error, Error::Io(e) if e.kind() == std::io::ErrorKind::Interrupted) {
            self.health = LinkHealth::Cancelled;
            return RecoveryAction::Stop;
        }
        match self.health {
            LinkHealth::Cancelled => return RecoveryAction::Stop,
            LinkHealth::Lost | LinkHealth::Uncertain => return RecoveryAction::Retire,
            _ => {}
        }
        match error.failure_class() {
            FailureClass::CommandRefused => RecoveryAction::Continue,
            FailureClass::LinkUnusable | FailureClass::DeviceUnavailable => {
                self.health = LinkHealth::Lost;
                RecoveryAction::Retire
            }
            FailureClass::ProtocolUncertain => {
                self.health = LinkHealth::Uncertain;
                RecoveryAction::Retire
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_success_degrades_without_retiring() {
        let mut detector = LinkDetector::default();
        assert_eq!(detector.observe_success(true), RecoveryAction::Observe);
        assert_eq!(detector.health(), LinkHealth::Degraded);
        assert_eq!(detector.observe_success(false), RecoveryAction::Continue);
        assert_eq!(detector.health(), LinkHealth::Healthy);
    }

    #[test]
    fn refusal_does_not_retire_link() {
        let mut detector = LinkDetector::default();
        assert_eq!(
            detector.observe_error(&Error::Rejected("locked".into())),
            RecoveryAction::Continue
        );
        assert_eq!(detector.health(), LinkHealth::Healthy);
    }

    #[test]
    fn timeout_is_terminal_for_generation() {
        let mut detector = LinkDetector::default();
        assert_eq!(
            detector.observe_error(&Error::Timeout),
            RecoveryAction::Retire
        );
        assert_eq!(detector.observe_success(false), RecoveryAction::Retire);
        assert_eq!(detector.health(), LinkHealth::Lost);
    }

    #[test]
    fn uncertain_response_is_not_replayed() {
        let mut detector = LinkDetector::default();
        assert_eq!(
            detector.observe_error(&Error::Protocol("invalid frame".into())),
            RecoveryAction::Retire
        );
        assert_eq!(detector.health(), LinkHealth::Uncertain);
        assert_eq!(detector.observe_success(false), RecoveryAction::Retire);
    }

    #[test]
    fn cancellation_stops_recovery() {
        let mut detector = LinkDetector::default();
        assert_eq!(
            detector.observe_error(&Error::cancelled()),
            RecoveryAction::Stop
        );
        assert_eq!(detector.observe_success(false), RecoveryAction::Stop);
        assert_eq!(detector.health(), LinkHealth::Cancelled);
    }
}

/// Bounded, transport-independent recovery coordinator. The caller owns all I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryPhase {
    Retiring,
    Waiting,
    Connecting,
    Resynchronising,
    Recovered,
    Exhausted,
    Cancelled,
}

/// Unique ticket for one attempt within a retired session generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttemptTicket {
    generation: u64,
    attempt: u8,
}

#[derive(Debug)]
pub struct RecoveryManager {
    generation: u64,
    phase: RecoveryPhase,
    attempts: u8,
    max_attempts: u8,
}

impl RecoveryManager {
    pub fn new(generation: u64, max_attempts: u8) -> Self {
        Self {
            generation,
            phase: RecoveryPhase::Retiring,
            attempts: 0,
            max_attempts,
        }
    }

    pub fn phase(&self) -> RecoveryPhase {
        self.phase
    }

    /// The old transport must be confirmed released before an attempt is issued.
    pub fn released(&mut self, generation: u64) -> bool {
        if generation != self.generation || self.phase != RecoveryPhase::Retiring {
            return false;
        }
        self.phase = if self.attempts < self.max_attempts {
            RecoveryPhase::Waiting
        } else {
            RecoveryPhase::Exhausted
        };
        true
    }

    /// Delay in milliseconds, to be scheduled by the owner (no sleeping in this policy).
    pub fn retry_delay_ms(&self) -> Option<u64> {
        (self.phase == RecoveryPhase::Waiting)
            .then(|| (250_u64 << self.attempts.min(5)).min(8_000))
    }

    pub fn start_attempt(&mut self, generation: u64) -> Option<AttemptTicket> {
        if generation != self.generation || self.phase != RecoveryPhase::Waiting {
            return None;
        }
        self.attempts += 1;
        self.phase = RecoveryPhase::Connecting;
        Some(AttemptTicket {
            generation,
            attempt: self.attempts,
        })
    }

    fn accepts(&self, ticket: AttemptTicket) -> bool {
        ticket.generation == self.generation && ticket.attempt == self.attempts
    }

    /// The caller verifies the exact device identity before allowing a read-only resync.
    pub fn opened(&mut self, ticket: AttemptTicket, identity_matches: bool) -> bool {
        if self.phase != RecoveryPhase::Connecting || !self.accepts(ticket) {
            return false;
        }
        self.phase = if identity_matches {
            RecoveryPhase::Resynchronising
        } else {
            RecoveryPhase::Retiring
        };
        true
    }

    /// A failed attempt requires teardown again, including failed partial opens.
    pub fn failed(&mut self, ticket: AttemptTicket) -> bool {
        if !self.accepts(ticket)
            || !matches!(
                self.phase,
                RecoveryPhase::Connecting | RecoveryPhase::Resynchronising
            )
        {
            return false;
        }
        self.phase = RecoveryPhase::Retiring;
        true
    }

    /// Call only after a complete snapshot has been validated.
    pub fn resynchronised(&mut self, ticket: AttemptTicket) -> bool {
        if self.phase != RecoveryPhase::Resynchronising || !self.accepts(ticket) {
            return false;
        }
        self.phase = RecoveryPhase::Recovered;
        true
    }

    pub fn cancel(&mut self) {
        self.phase = RecoveryPhase::Cancelled;
    }
}

#[cfg(test)]
mod manager_tests {
    use super::*;

    #[test]
    fn release_precedes_attempt_and_snapshot_precedes_recovered() {
        let mut manager = RecoveryManager::new(7, 3);
        assert!(manager.start_attempt(7).is_none());
        assert!(!manager.released(6));
        assert!(manager.released(7));
        assert_eq!(manager.retry_delay_ms(), Some(250));
        let ticket = manager.start_attempt(7).unwrap();
        assert!(manager.start_attempt(7).is_none());
        assert!(!manager.resynchronised(ticket));
        assert!(manager.opened(ticket, true));
        assert!(manager.resynchronised(ticket));
        assert_eq!(manager.phase(), RecoveryPhase::Recovered);
    }

    #[test]
    fn failure_requires_release_and_rejects_stale_attempts() {
        let mut manager = RecoveryManager::new(7, 2);
        assert!(manager.released(7));
        let first = manager.start_attempt(7).unwrap();
        assert!(manager.failed(first));
        assert!(manager.start_attempt(7).is_none());
        assert!(manager.released(7));
        assert_eq!(manager.retry_delay_ms(), Some(500));
        let second = manager.start_attempt(7).unwrap();
        assert!(!manager.opened(first, true));
        assert!(manager.opened(second, false));
        assert!(manager.released(7));
        assert_eq!(manager.phase(), RecoveryPhase::Exhausted);
        assert!(manager.start_attempt(7).is_none());
    }

    #[test]
    fn cancellation_rejects_late_results() {
        let mut manager = RecoveryManager::new(7, 3);
        assert!(manager.released(7));
        let ticket = manager.start_attempt(7).unwrap();
        assert!(manager.opened(ticket, true));
        manager.cancel();
        assert!(!manager.resynchronised(ticket));
        assert!(!manager.failed(ticket));
        assert!(!manager.released(7));
        assert!(manager.start_attempt(7).is_none());
        assert_eq!(manager.phase(), RecoveryPhase::Cancelled);
    }

    #[test]
    fn zero_budget_still_requires_release() {
        let mut manager = RecoveryManager::new(7, 0);
        assert!(manager.released(7));
        assert_eq!(manager.phase(), RecoveryPhase::Exhausted);
        assert_eq!(manager.retry_delay_ms(), None);
    }
}

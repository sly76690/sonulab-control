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

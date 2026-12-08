use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("timed out waiting for a response")]
    Timeout,
    #[error("invalid JSON from device: {0}")]
    Json(#[from] serde_json::Error),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("node not found: {0}")]
    NotFound(String),
    #[error("write rejected: {0}")]
    Rejected(String),
    #[error("no StompStation found")]
    NoDevice,
}

/// The action a session owner should take after an unsuccessful exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureClass {
    LinkUnusable,
    ProtocolUncertain,
    CommandRefused,
    DeviceUnavailable,
}

impl Error {
    pub fn failure_class(&self) -> FailureClass {
        match self {
            Self::Io(_) | Self::Timeout => FailureClass::LinkUnusable,
            Self::Json(_) | Self::Protocol(_) => FailureClass::ProtocolUncertain,
            Self::NotFound(_) | Self::Rejected(_) => FailureClass::CommandRefused,
            Self::NoDevice => FailureClass::DeviceUnavailable,
        }
    }

    /// An uncertain response must not be followed by an automatic retry of a write.
    pub fn invalidates_session(&self) -> bool {
        matches!(
            self.failure_class(),
            FailureClass::LinkUnusable
                | FailureClass::ProtocolUncertain
                | FailureClass::DeviceUnavailable
        )
    }

    pub fn disconnected(message: impl Into<String>) -> Self {
        Self::Io(std::io::Error::new(
            std::io::ErrorKind::NotConnected,
            message.into(),
        ))
    }

    pub fn cancelled() -> Self {
        Self::Io(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "session cancelled",
        ))
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_and_uncertain_protocol_failures_invalidate_session() {
        for error in [
            Error::Timeout,
            Error::disconnected("lost"),
            Error::cancelled(),
            Error::Protocol("invalid frame".into()),
            Error::NoDevice,
        ] {
            assert!(error.invalidates_session());
        }
        let json = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
        assert!(Error::Json(json).invalidates_session());
    }

    #[test]
    fn refused_commands_do_not_invalidate_session() {
        for error in [
            Error::Rejected("locked".into()),
            Error::NotFound("path".into()),
        ] {
            assert_eq!(error.failure_class(), FailureClass::CommandRefused);
            assert!(!error.invalidates_session());
        }
    }
}

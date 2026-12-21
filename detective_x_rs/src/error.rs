//! Unified error and result types for the `detective_x` crate.
//!
//! All USB, HTTP/JSON, protocol framing, parameter validation, and hardware
//! rejection errors are represented by [`DetectiveXError`], keeping downstream
//! error matching identical across all Cargo feature combinations.

use std::time::Duration;

/// Convenient result alias using [`DetectiveXError`] as the error type.
pub type Result<T> = std::result::Result<T, DetectiveXError>;

/// Unified error type returned by `detective_x` transport, protocol, and client operations.
#[derive(Debug, thiserror::Error)]
pub enum DetectiveXError {
    /// Acquisition start was requested while the instrument is already acquiring
    /// (for example, HTTP `409 Conflict` or `423 Locked` on `PUT /remote/v1/remote/acq/start`).
    #[error("acquisition is already running")]
    AlreadyAcquiring,

    /// Device returned a non-zero ORTEC `(macro_code, micro_code)` command rejection status.
    #[error("device rejected command (macro={macro_code}, micro={micro_code})")]
    CommandRejected {
        /// Raw ORTEC macro error code (for example, `129`, `130`, or `131`).
        macro_code: u8,
        /// Raw ORTEC micro error code refining `macro_code`.
        micro_code: u8,
    },

    /// Operation is forbidden while data acquisition is actively running.
    #[error("device is busy acquiring")]
    DeviceBusy,

    /// No matching `Detective-X` or `Detective`-family device was found.
    #[error("device not found: {0}")]
    DeviceNotFound(String),

    /// HTTP transport or non-success REST response error.
    #[error("HTTP error{}: {message}", format_http_status(*.status))]
    Http {
        /// Human-readable error details.
        message: String,
        /// `true` when the failure is transient (such as `429`, `502..=504`, or a connect error)
        /// and safe to retry for [`crate::RetryPolicy::Idempotent`] requests.
        retryable: bool,
        /// HTTP response status code, or `None` for connection/transport failures.
        status: Option<u16>,
    },

    /// Caller supplied a parameter outside valid hardware bounds or preconditions.
    #[error("invalid parameter `{name}`: {reason}")]
    InvalidParameter {
        /// Logical name of the rejected parameter.
        name: &'static str,
        /// Human-readable description of why the parameter value was rejected.
        reason: String,
    },

    /// Underlying operating-system or socket I/O error.
    #[error("transport I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Malformed wire frame, unexpected reply length, invalid JSON schema, or protocol violation.
    #[error("protocol error: {0}")]
    Protocol(String),

    /// Transport or hardware operation exceeded its deadline.
    #[error("operation timed out after {0:?}")]
    Timeout(Duration),

    /// Requested capability is not supported by the connected hardware model.
    #[error("unsupported on {model}: {feature}")]
    UnsupportedFeature {
        /// Name of the unsupported capability or operation.
        feature: &'static str,
        /// Hardware model identifier (for example, `"Detective"` or `"Detective-X"`).
        model: &'static str,
    },

    /// USB enumeration, claim, or bulk-transfer error.
    #[error("USB error: {0}")]
    Usb(String),
}

impl DetectiveXError {
    /// Constructs a [`DetectiveXError::InvalidParameter`] error with a static field name and reason.
    #[must_use]
    pub fn invalid_parameter<Reason: Into<String>>(name: &'static str, reason: Reason) -> Self {
        Self::InvalidParameter {
            name,
            reason: reason.into(),
        }
    }

    /// Returns `true` when this error represents a transient transport condition that may
    /// be retried for [`crate::RetryPolicy::Idempotent`] requests.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::Timeout(_)
                | Self::Http {
                    retryable: true,
                    ..
                }
        )
    }
}

/// Formats an optional HTTP status code for [`DetectiveXError::Http`] display messages.
fn format_http_status(status: Option<u16>) -> String {
    match status {
        Some(code) => format!(" (status {code})"),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display_messages_are_descriptive() {
        let io_err: DetectiveXError =
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe closed").into();
        assert!(io_err.to_string().contains("transport I/O error"));
        assert!(io_err.to_string().contains("pipe closed"));

        let usb_err = DetectiveXError::Usb("endpoint stalled".to_owned());
        assert_eq!(usb_err.to_string(), "USB error: endpoint stalled");

        let http_status = DetectiveXError::Http {
            status: Some(503),
            message: "service unavailable".to_owned(),
            retryable: true,
        };
        assert_eq!(
            http_status.to_string(),
            "HTTP error (status 503): service unavailable"
        );

        let http_conn = DetectiveXError::Http {
            status: None,
            message: "connection refused".to_owned(),
            retryable: true,
        };
        assert_eq!(http_conn.to_string(), "HTTP error: connection refused");

        let timeout = DetectiveXError::Timeout(Duration::from_secs(5));
        assert_eq!(timeout.to_string(), "operation timed out after 5s");

        let not_found = DetectiveXError::DeviceNotFound("DX-12345".to_owned());
        assert_eq!(not_found.to_string(), "device not found: DX-12345");

        let proto = DetectiveXError::Protocol("short HS header".to_owned());
        assert_eq!(proto.to_string(), "protocol error: short HS header");

        let invalid = DetectiveXError::invalid_parameter("rise_time_us", "must be in 0.8..=23.0");
        assert_eq!(
            invalid.to_string(),
            "invalid parameter `rise_time_us`: must be in 0.8..=23.0"
        );

        assert_eq!(
            DetectiveXError::DeviceBusy.to_string(),
            "device is busy acquiring"
        );
        assert_eq!(
            DetectiveXError::AlreadyAcquiring.to_string(),
            "acquisition is already running"
        );

        let unsupported = DetectiveXError::UnsupportedFeature {
            model: "Detective",
            feature: "List Mode",
        };
        assert_eq!(
            unsupported.to_string(),
            "unsupported on Detective: List Mode"
        );

        let rejected = DetectiveXError::CommandRejected {
            macro_code: 131,
            micro_code: 135,
        };
        assert_eq!(
            rejected.to_string(),
            "device rejected command (macro=131, micro=135)"
        );
    }

    #[test]
    fn error_retryability_matches_transient_variants() {
        let io_err: DetectiveXError =
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe closed").into();
        assert!(!io_err.is_retryable());
        assert!(!DetectiveXError::Usb("endpoint stalled".to_owned()).is_retryable());
        assert!(
            DetectiveXError::Http {
                status: Some(503),
                message: "service unavailable".to_owned(),
                retryable: true,
            }
            .is_retryable()
        );
        assert!(
            DetectiveXError::Http {
                status: None,
                message: "connection refused".to_owned(),
                retryable: true,
            }
            .is_retryable()
        );
        assert!(
            !DetectiveXError::Http {
                status: Some(400),
                message: "bad request".to_owned(),
                retryable: false,
            }
            .is_retryable()
        );
        assert!(DetectiveXError::Timeout(Duration::from_secs(5)).is_retryable());
    }
}

//! Unified error and result types for the `digibase` crate.
//!
//! All transport, FPGA configuration, protocol framing, parameter validation,
//! and device rejection errors are represented by [`DigiBaseError`], keeping
//! downstream error matching identical across all Cargo feature combinations.

use std::time::Duration;

/// Convenient result alias using [`DigiBaseError`] as the error type.
pub type Result<T> = std::result::Result<T, DigiBaseError>;

/// Unified error type returned by `digibase` transport, protocol, and client operations.
#[derive(Debug, thiserror::Error)]
pub enum DigiBaseError {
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

    /// No matching `digiBASE`, `digiBASE-RH`, or `digiBASE-E` device was found.
    #[error("device not found: {0}")]
    DeviceNotFound(String),

    /// FPGA initialization, `.rbf` streaming, or post-load verification failed.
    #[error("FPGA bitstream upload failed: {0}")]
    FpgaLoadFailed(String),

    /// An MCA command was issued before the USB device's volatile FPGA SRAM was loaded.
    #[error("FPGA is not configured; load a .rbf bitstream before issuing MCA commands")]
    FpgaNotConfigured,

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

    /// Malformed wire frame, unexpected reply length, or protocol invariant violation.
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
        /// Hardware model identifier (for example, `"digiBASE"` or `"digiBASE-E"`).
        model: &'static str,
    },

    /// USB enumeration, claim, or bulk-transfer error.
    #[error("USB error: {0}")]
    Usb(String),
}

impl DigiBaseError {
    /// Constructs a [`DigiBaseError::InvalidParameter`] error with a static field name and reason.
    #[must_use]
    pub fn invalid_parameter<Reason: Into<String>>(name: &'static str, reason: Reason) -> Self {
        Self::InvalidParameter {
            name,
            reason: reason.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display_messages_are_clear_and_descriptive() {
        let io_err: DigiBaseError =
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe closed").into();
        assert!(io_err.to_string().contains("transport I/O error"));
        assert!(io_err.to_string().contains("pipe closed"));

        let usb_err = DigiBaseError::Usb("endpoint stalled".to_owned());
        assert_eq!(usb_err.to_string(), "USB error: endpoint stalled");

        let timeout = DigiBaseError::Timeout(Duration::from_secs(2));
        assert_eq!(timeout.to_string(), "operation timed out after 2s");

        let not_found = DigiBaseError::DeviceNotFound("SN-12345".to_owned());
        assert_eq!(not_found.to_string(), "device not found: SN-12345");

        assert!(
            DigiBaseError::FpgaNotConfigured
                .to_string()
                .contains(".rbf")
        );

        let fpga_fail = DigiBaseError::FpgaLoadFailed("chunk 2 ack != 1".to_owned());
        assert_eq!(
            fpga_fail.to_string(),
            "FPGA bitstream upload failed: chunk 2 ack != 1"
        );

        let proto = DigiBaseError::Protocol("short read".to_owned());
        assert_eq!(proto.to_string(), "protocol error: short read");

        let invalid = DigiBaseError::invalid_parameter("hv_volts", "must be in 0..=1200");
        assert_eq!(
            invalid.to_string(),
            "invalid parameter `hv_volts`: must be in 0..=1200"
        );

        assert_eq!(
            DigiBaseError::DeviceBusy.to_string(),
            "device is busy acquiring"
        );

        let unsupported = DigiBaseError::UnsupportedFeature {
            model: "digiBASE",
            feature: "SEU telemetry",
        };
        assert_eq!(
            unsupported.to_string(),
            "unsupported on digiBASE: SEU telemetry"
        );

        let rejected = DigiBaseError::CommandRejected {
            macro_code: 131,
            micro_code: 135,
        };
        assert_eq!(
            rejected.to_string(),
            "device rejected command (macro=131, micro=135)"
        );
    }
}

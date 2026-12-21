//! Error, warning, and power-up alert model for the digiDART firmware protocol.
//!
//! Every digiDART binary and ASCII command response carries `(macro_code, micro_code)`
//! corresponding to ORTEC `%aaabbbccc` status records:
//! - `macro_code == 0`: success, with `micro_code` encoding non-fatal warning bits.
//! - `macro_code == 1 | 3`: non-fatal power-up alert (`SelftestPassed` or `BatteryDataLost`).
//! - `macro_code == 4`: hardware selftest failure (`%004...`).
//! - `macro_code == 129 | 130 | 131`: syntax (`0x81`), communication (`0x82`), or
//!   execution (`0x83`) errors.

use std::fmt;

/// Top-level error type returned by `digidart` transport, protocol, and device operations.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum DigiDartError {
    /// In-flight operation was cancelled.
    #[error("operation cancelled")]
    Cancelled,
    /// Wire framing desynchronized (for example, after dropping an in-flight future).
    #[error("protocol desynchronized: {0}")]
    Desync(String),
    /// No matching digiDART device was found during discovery.
    #[error("digiDART device not found")]
    DeviceNotFound,
    /// Firmware rejected the command with a macro/micro error code.
    #[error(transparent)]
    Firmware(#[from] FirmwareError),
    /// Caller supplied a parameter outside valid bounds or preconditions.
    #[error("invalid parameter: {0}")]
    InvalidParameter(String),
    /// Malformed response payload or unexpected protocol framing.
    #[error("protocol error: {0}")]
    Protocol(String),
    /// Transport or firmware response timed out.
    #[error("operation timed out")]
    Timeout,
    /// Underlying USB, serial, or mock transport I/O failure.
    #[error("transport error: {0}")]
    Transport(String),
    /// Requested operation is not supported by this hardware model or transport.
    #[error("unsupported model or capability: {0}")]
    UnsupportedModel(String),
}

/// Firmware-reported error decoded from a non-zero, non-alert `(macro_code, micro_code)` pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[error("firmware error %{macro_code:03}{micro_code:03}: {kind}")]
pub struct FirmwareError {
    /// Typed classification of `(macro_code, micro_code)`.
    pub kind: FirmwareErrorKind,
    /// Raw macro error code (`4`, `129`, `130`, `131`, etc.).
    pub macro_code: u8,
    /// Raw micro error code refining the failure within [`Self::macro_code`].
    pub micro_code: u8,
}

impl FirmwareError {
    /// Constructs a [`FirmwareError`] from raw firmware macro and micro codes.
    #[must_use]
    pub const fn new(macro_code: u8, micro_code: u8) -> Self {
        Self {
            kind: FirmwareErrorKind::from_codes(macro_code, micro_code),
            macro_code,
            micro_code,
        }
    }
}

/// Typed classification of digiDART firmware error codes (`%004`, `%129`, `%130`, `%131`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum FirmwareErrorKind {
    // --- Execution errors (macro = 131 / 0x83) ---
    /// `%131135` (`0x83/0x87`): Command not allowed while acquisition in progress.
    AcquisitionInProgress,
    // --- Communication errors (macro = 130 / 0x82) ---
    /// `%130128`: Command checksum incorrect.
    ChecksumIncorrect,
    /// `%131137` (`0x83/0x89`): Hardware failure detected while processing command.
    HardwareFailure,
    // --- Command syntax errors (macro = 129 / 0x81) ---
    /// `%129132`: Valid words, but invalid verb/noun/modifier combination.
    InvalidCommandCombination,
    /// `%131134` (`0x83/0x86`): Invalid device or segment selected (or output buffer too small).
    InvalidDeviceOrSegment,
    /// `%131136` (`0x83/0x88`): Command not allowed in current mode of operation.
    InvalidInCurrentMode,
    /// `%129004`: Invalid command modifier (bit 2).
    InvalidModifier,
    /// `%129002`: Invalid command noun (bit 1).
    InvalidNoun,
    /// `%129006`: Invalid command noun and modifier (bits 1 and 2).
    InvalidNounAndModifier,
    /// `%131128` (`0x83/0x80`): Invalid 1st command parameter.
    InvalidParameter1,
    /// `%131129` (`0x83/0x81`): Invalid 2nd command parameter.
    InvalidParameter2,
    /// `%131130` (`0x83/0x82`): Invalid 3rd command parameter.
    InvalidParameter3,
    /// `%131131` (`0x83/0x83`): Invalid 4th command parameter.
    InvalidParameter4,
    /// `%131132` (`0x83/0x84`): Invalid number of command parameters.
    InvalidParameterCount,
    /// `%129001`: Invalid command verb (bit 0).
    InvalidVerb,
    /// `%129005`: Invalid command verb and modifier (bits 0 and 2).
    InvalidVerbAndModifier,
    /// `%129003`: Invalid command verb and noun (bits 0 and 1).
    InvalidVerbAndNoun,
    /// `%129007`: Invalid command verb, noun, and modifier (bits 0, 1, and 2).
    InvalidVerbNounAndModifier,
    /// `%130129`: Command or handshake record too long.
    RecordTooLong,
    // --- Hardware selftest errors (macro = 4) ---
    /// `%004bbb`: Other or combined hardware selftest failure bitmask.
    SelftestFailed {
        /// Raw selftest failure micro code.
        micro_code: u8,
    },
    /// `%004016`: Spectral data memory or mailbox memory failed selftest.
    SelftestMemoryFailed,
    /// `%004064`: Serial line failed selftest.
    SelftestSerialFailed,
    /// `%130001`: Serial line buffer overrun (bit 0).
    SerialBufferOverrun,
    /// `%130004`: Serial line framing error (bit 2).
    SerialFramingError,
    /// `%130008`: Serial line break detected.
    SerialLineBreak,
    /// `%130005`: Serial line buffer overrun and framing error.
    SerialOverrunAndFraming,
    /// `%130003`: Serial line buffer overrun and parity error.
    SerialOverrunAndParity,
    /// `%130007`: Serial line buffer overrun, parity error, and framing error.
    SerialOverrunParityAndFraming,
    /// `%130006`: Serial line parity error and framing error.
    SerialParityAndFraming,
    /// `%130002`: Serial line parity error (bit 1).
    SerialParityError,
    /// `%131138` (`0x83/0x8A`): Specified application data key could not be matched.
    StringNotMatched,
    /// Unrecognized `(macro_code, micro_code)` error combination.
    Unknown {
        /// Unrecognized raw macro code.
        macro_code: u8,
        /// Unrecognized raw micro code.
        micro_code: u8,
    },
    /// `%131133` (`0x83/0x85`): Invalid or unsupported command.
    UnsupportedCommand,
    /// `%130131`: `WRITE` command aborted by `HA` handshake.
    WriteAbortedHandshake,
    /// `%130133`: `WRITE` command aborted by invalid handshake.
    WriteAbortedInvalidHandshake,
    /// `%130132`: `WRITE` command aborted by timeout.
    WriteAbortedTimeout,
}

impl FirmwareErrorKind {
    /// Classifies a `(macro_code, micro_code)` error pair according to the digiDART protocol.
    #[must_use]
    pub const fn from_codes(macro_code: u8, micro_code: u8) -> Self {
        match (macro_code, micro_code) {
            (4, 16) => Self::SelftestMemoryFailed,
            (4, 64) => Self::SelftestSerialFailed,
            (4, _) => Self::SelftestFailed { micro_code },

            (129, 1) => Self::InvalidVerb,
            (129, 2) => Self::InvalidNoun,
            (129, 3) => Self::InvalidVerbAndNoun,
            (129, 4) => Self::InvalidModifier,
            (129, 5) => Self::InvalidVerbAndModifier,
            (129, 6) => Self::InvalidNounAndModifier,
            (129, 7) => Self::InvalidVerbNounAndModifier,
            (129, 132) => Self::InvalidCommandCombination,

            (130, 1) => Self::SerialBufferOverrun,
            (130, 2) => Self::SerialParityError,
            (130, 3) => Self::SerialOverrunAndParity,
            (130, 4) => Self::SerialFramingError,
            (130, 5) => Self::SerialOverrunAndFraming,
            (130, 6) => Self::SerialParityAndFraming,
            (130, 7) => Self::SerialOverrunParityAndFraming,
            (130, 8) => Self::SerialLineBreak,
            (130, 128) => Self::ChecksumIncorrect,
            (130, 129) => Self::RecordTooLong,
            (130, 131) => Self::WriteAbortedHandshake,
            (130, 132) => Self::WriteAbortedTimeout,
            (130, 133) => Self::WriteAbortedInvalidHandshake,

            (131, 128) => Self::InvalidParameter1,
            (131, 129) => Self::InvalidParameter2,
            (131, 130) => Self::InvalidParameter3,
            (131, 131) => Self::InvalidParameter4,
            (131, 132) => Self::InvalidParameterCount,
            (131, 133) => Self::UnsupportedCommand,
            (131, 134) => Self::InvalidDeviceOrSegment,
            (131, 135) => Self::AcquisitionInProgress,
            (131, 136) => Self::InvalidInCurrentMode,
            (131, 137) => Self::HardwareFailure,
            (131, 138) => Self::StringNotMatched,

            _ => Self::Unknown {
                macro_code,
                micro_code,
            },
        }
    }
}

impl fmt::Display for FirmwareErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SelftestMemoryFailed => {
                f.write_str("spectral data memory or mailbox memory failed selftest")
            }
            Self::SelftestSerialFailed => f.write_str("serial line failed selftest"),
            Self::SelftestFailed { micro_code } => {
                write!(f, "hardware selftest failed (micro={micro_code})")
            }

            Self::InvalidVerb => f.write_str("invalid command verb"),
            Self::InvalidNoun => f.write_str("invalid command noun"),
            Self::InvalidVerbAndNoun => f.write_str("invalid command verb and noun"),
            Self::InvalidModifier => f.write_str("invalid command modifier"),
            Self::InvalidVerbAndModifier => f.write_str("invalid command verb and modifier"),
            Self::InvalidNounAndModifier => f.write_str("invalid command noun and modifier"),
            Self::InvalidVerbNounAndModifier => {
                f.write_str("invalid command verb, noun, and modifier")
            }
            Self::InvalidCommandCombination => {
                f.write_str("valid words, invalid command combination")
            }

            Self::SerialBufferOverrun => f.write_str("serial line buffer overrun"),
            Self::SerialParityError => f.write_str("serial line parity error"),
            Self::SerialOverrunAndParity => {
                f.write_str("serial line buffer overrun and parity error")
            }
            Self::SerialFramingError => f.write_str("serial line framing error"),
            Self::SerialOverrunAndFraming => {
                f.write_str("serial line buffer overrun and framing error")
            }
            Self::SerialParityAndFraming => f.write_str("serial line parity and framing error"),
            Self::SerialOverrunParityAndFraming => {
                f.write_str("serial line buffer overrun, parity, and framing error")
            }
            Self::SerialLineBreak => f.write_str("serial line break detected"),
            Self::ChecksumIncorrect => f.write_str("command checksum incorrect"),
            Self::RecordTooLong => f.write_str("command record too long"),
            Self::WriteAbortedHandshake => f.write_str("WRITE aborted by HA handshake"),
            Self::WriteAbortedTimeout => f.write_str("WRITE aborted by timeout"),
            Self::WriteAbortedInvalidHandshake => f.write_str("WRITE aborted by invalid handshake"),

            Self::InvalidParameter1 => f.write_str("invalid 1st command parameter"),
            Self::InvalidParameter2 => f.write_str("invalid 2nd command parameter"),
            Self::InvalidParameter3 => f.write_str("invalid 3rd command parameter"),
            Self::InvalidParameter4 => f.write_str("invalid 4th command parameter"),
            Self::InvalidParameterCount => f.write_str("invalid number of command parameters"),
            Self::UnsupportedCommand => f.write_str("invalid or unsupported command"),
            Self::InvalidDeviceOrSegment => f.write_str("invalid device or segment selected"),
            Self::AcquisitionInProgress => {
                f.write_str("command not allowed while acquisition in progress")
            }
            Self::InvalidInCurrentMode => {
                f.write_str("command not allowed in current mode of operation")
            }
            Self::HardwareFailure => f.write_str("hardware failure detected"),
            Self::StringNotMatched => f.write_str("specified string could not be matched"),

            Self::Unknown {
                macro_code,
                micro_code,
            } => write!(f, "unknown firmware error ({macro_code}/{micro_code})"),
        }
    }
}

/// Non-fatal execution warning bitmask decoded from `micro_code` when `macro_code == 0`.
///
/// The low 3 bits (`raw & 0x07`) encode mutually exclusive sub-codes (`4` = no segment
/// selected, `5` = already started or stopped, `6` = preset exceeded), while bits
/// `3..=6` (`0x08`, `0x10`, `0x20`, `0x40`) are independent bit flags that may combine
/// with one another and with the low sub-code (e.g., `37 = 32 | 5`, `48 = 32 | 16`,
/// `53 = 32 | 16 | 5`, `38 = 32 | 6`, `54 = 32 | 16 | 6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FirmwareWarnings(u8);

impl FirmwareWarnings {
    const BIT_HV_DISABLED: u8 = 0x20;
    const BIT_NOT_OPTIMIZED: u8 = 0x08;
    const BIT_NOT_POLE_ZEROED: u8 = 0x10;
    const BIT_VALUE_ROUNDED: u8 = 0x40;
    const SUBCODE_ALREADY_STARTED_OR_STOPPED: u8 = 5;
    const SUBCODE_MASK: u8 = 0x07;
    const SUBCODE_NO_SEGMENT: u8 = 4;
    const SUBCODE_PRESET_EXCEEDED: u8 = 6;

    /// Returns `true` if `START` or `STOP` was ignored because acquisition was already in
    /// that state (sub-code `5`, e.g., `5`, `37`, or `53`).
    #[must_use]
    pub const fn already_started_or_stopped(self) -> bool {
        (self.0 & Self::SUBCODE_MASK) == Self::SUBCODE_ALREADY_STARTED_OR_STOPPED
    }

    /// Returns an empty warning bitmask (`0`).
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Wraps a raw firmware `micro_code` warning byte.
    #[must_use]
    pub const fn from_raw(raw: u8) -> Self {
        Self(raw)
    }

    /// Returns `true` if high voltage is currently disabled (`0x20`).
    #[must_use]
    pub const fn hv_disabled(self) -> bool {
        (self.0 & Self::BIT_HV_DISABLED) != 0
    }

    /// Returns `true` when no warning bits are set (`raw == 0`).
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if the `no segment selected` sub-code (`4`) is present.
    #[must_use]
    pub const fn no_segment_selected(self) -> bool {
        (self.0 & Self::SUBCODE_MASK) == Self::SUBCODE_NO_SEGMENT
    }

    /// Returns `true` if the unit has not been optimized since initialization (`0x08`).
    #[must_use]
    pub const fn not_optimized(self) -> bool {
        (self.0 & Self::BIT_NOT_OPTIMIZED) != 0
    }

    /// Returns `true` if the amplifier has not been pole-zeroed since initialization (`0x10`).
    #[must_use]
    pub const fn not_pole_zeroed(self) -> bool {
        (self.0 & Self::BIT_NOT_POLE_ZEROED) != 0
    }

    /// Returns `true` if `START` was ignored because a preset had already been exceeded
    /// (sub-code `6`, e.g., `6`, `38`, or `54`).
    #[must_use]
    pub const fn preset_exceeded(self) -> bool {
        (self.0 & Self::SUBCODE_MASK) == Self::SUBCODE_PRESET_EXCEEDED
    }

    /// Returns the underlying raw warning byte.
    #[must_use]
    pub const fn raw(self) -> u8 {
        self.0
    }

    /// Returns `true` if a requested parameter value was rounded to the closest legal value (`0x40`).
    #[must_use]
    pub const fn value_rounded(self) -> bool {
        (self.0 & Self::BIT_VALUE_ROUNDED) != 0
    }
}

impl From<u8> for FirmwareWarnings {
    fn from(raw: u8) -> Self {
        Self::from_raw(raw)
    }
}

impl fmt::Display for FirmwareWarnings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("none");
        }

        let mut first = true;
        let mut recognized: u8 = 0;
        let mut emit = |text: &str| -> fmt::Result {
            if !first {
                f.write_str(", ")?;
            }
            first = false;
            f.write_str(text)
        };

        if self.no_segment_selected() {
            emit("no segment selected")?;
            recognized |= Self::SUBCODE_MASK;
        } else if self.already_started_or_stopped() {
            emit("already started or stopped")?;
            recognized |= Self::SUBCODE_MASK;
        } else if self.preset_exceeded() {
            emit("preset exceeded")?;
            recognized |= Self::SUBCODE_MASK;
        }
        if self.not_optimized() {
            emit("not optimized")?;
            recognized |= Self::BIT_NOT_OPTIMIZED;
        }
        if self.not_pole_zeroed() {
            emit("not pole-zeroed")?;
            recognized |= Self::BIT_NOT_POLE_ZEROED;
        }
        if self.hv_disabled() {
            emit("HV disabled")?;
            recognized |= Self::BIT_HV_DISABLED;
        }
        if self.value_rounded() {
            emit("value rounded")?;
            recognized |= Self::BIT_VALUE_ROUNDED;
        }

        let extra = self.0 & !recognized;
        if extra != 0 {
            if !first {
                f.write_str(", ")?;
            }
            write!(f, "raw(0x{extra:02X})")?;
        }
        Ok(())
    }
}

/// Non-fatal power-up alert reported by the firmware (`macro_code == 1` or `3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PowerUpAlert {
    /// `%003000072`: Power-up occurred and battery-backed-up data was lost.
    BatteryDataLost,
    /// `%001000070`: Power-up occurred and all power-up selftests passed.
    SelftestPassed,
}

impl fmt::Display for PowerUpAlert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SelftestPassed => f.write_str("power-up occurred; all selftests passed"),
            Self::BatteryDataLost => f.write_str("power-up occurred; battery-backed data lost"),
        }
    }
}

/// Outcome of a mutating firmware command that succeeded (possibly with warnings or a power-up alert).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CommandOutcome {
    /// Power-up alert reported in `macro_code` (`1` or `3`), if any.
    pub power_up_alert: Option<PowerUpAlert>,
    /// Non-fatal warnings reported by firmware in `micro_code`.
    pub warnings: FirmwareWarnings,
}

/// Outcome of a setter whose argument may have been clamped or rounded by firmware or driver logic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RoundedOutcome<T> {
    /// Power-up alert reported in `macro_code` (`1` or `3`), if any.
    pub power_up_alert: Option<PowerUpAlert>,
    /// Effective value written to or accepted by the hardware.
    pub value: T,
    /// Non-fatal warnings reported alongside the operation (for example, `value_rounded()`).
    pub warnings: FirmwareWarnings,
}

impl<T> RoundedOutcome<T> {
    /// Wraps `value` together with warnings and power-up alert from a [`CommandOutcome`].
    #[must_use]
    pub const fn from_outcome(value: T, outcome: CommandOutcome) -> Self {
        Self {
            power_up_alert: outcome.power_up_alert,
            value,
            warnings: outcome.warnings,
        }
    }
}

/// Classifies a firmware `(macro_code, micro_code)` status pair into an outcome or error.
///
/// - `macro_code == 0`: Returns `Ok(CommandOutcome)` with [`FirmwareWarnings`] decoded from
///   `micro_code`.
/// - `macro_code == 1 | 3`: Returns `Ok(CommandOutcome)` with [`PowerUpAlert`] set
///   (`SelftestPassed` or `BatteryDataLost`), preserving any warning bits in `micro_code`.
/// - All other `macro_code` values (`4`, `129`, `130`, `131`, etc.): Returns `Err(FirmwareError)`.
///
/// # Errors
/// Returns [`FirmwareError`] whenever `macro_code` indicates a hardware selftest failure (`4`),
/// syntax error (`129`), communication error (`130`), execution error (`131`), or any other
/// non-zero status code other than `1` and `3`.
pub const fn classify_status(
    macro_code: u8,
    micro_code: u8,
) -> Result<CommandOutcome, FirmwareError> {
    match macro_code {
        0 => Ok(CommandOutcome {
            power_up_alert: None,
            warnings: FirmwareWarnings::from_raw(micro_code),
        }),
        1 => Ok(CommandOutcome {
            power_up_alert: Some(PowerUpAlert::SelftestPassed),
            warnings: FirmwareWarnings::from_raw(micro_code),
        }),
        3 => Ok(CommandOutcome {
            power_up_alert: Some(PowerUpAlert::BatteryDataLost),
            warnings: FirmwareWarnings::from_raw(micro_code),
        }),
        _ => Err(FirmwareError::new(macro_code, micro_code)),
    }
}

/// Merges two successful [`CommandOutcome`] values, OR-ing warning flags (preferring the
/// latest non-zero sub-code in bits `0..=2`) and preserving [`PowerUpAlert::BatteryDataLost`]
/// against downgrades.
pub(crate) const fn merge_outcomes(
    first: CommandOutcome,
    second: CommandOutcome,
) -> CommandOutcome {
    let a_raw = first.warnings.raw();
    let b_raw = second.warnings.raw();
    let sub = if (b_raw & 0x07) != 0 {
        b_raw & 0x07
    } else {
        a_raw & 0x07
    };
    let flags = (a_raw | b_raw) & !0x07;
    let power_up_alert = match (first.power_up_alert, second.power_up_alert) {
        (Some(PowerUpAlert::BatteryDataLost), _) | (_, Some(PowerUpAlert::BatteryDataLost)) => {
            Some(PowerUpAlert::BatteryDataLost)
        }
        (_, some @ Some(_)) => some,
        (first_alert, None) => first_alert,
    };
    CommandOutcome {
        power_up_alert,
        warnings: FirmwareWarnings::from_raw(flags | sub),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_status_handles_ok_warnings_powerup_and_errors() {
        let ok = classify_status(0, 0).unwrap();
        assert!(ok.warnings.is_empty());
        assert_eq!(ok.power_up_alert, None);

        // Combined warning: not pole-zeroed (16) + HV disabled (32) = 48
        let warn = classify_status(0, 48).unwrap();
        assert!(warn.warnings.not_pole_zeroed());
        assert!(warn.warnings.hv_disabled());
        assert!(!warn.warnings.value_rounded());

        // Power-up alerts must NOT be classified as errors
        let p1 = classify_status(1, 0).unwrap();
        assert_eq!(p1.power_up_alert, Some(PowerUpAlert::SelftestPassed));
        let p3 = classify_status(3, 0).unwrap();
        assert_eq!(p3.power_up_alert, Some(PowerUpAlert::BatteryDataLost));

        // Firmware execution error (0x83 / 0x87 = acquisition in progress)
        let err = classify_status(131, 135).unwrap_err();
        assert_eq!(err.macro_code, 131);
        assert_eq!(err.micro_code, 135);
        assert_eq!(err.kind, FirmwareErrorKind::AcquisitionInProgress);
    }

    #[test]
    fn warnings_decode_subcodes_and_single_flags() {
        let empty = FirmwareWarnings::empty();
        assert!(empty.is_empty());
        assert_eq!(empty.raw(), 0);
        assert_eq!(empty.to_string(), "none");

        // 4: no segment selected (manual p. 110)
        let w4 = classify_status(0, 4).unwrap().warnings;
        assert!(w4.no_segment_selected());
        assert!(!w4.already_started_or_stopped());
        assert!(!w4.preset_exceeded());

        // 5: already started or stopped
        let w5 = classify_status(0, 5).unwrap().warnings;
        assert!(w5.already_started_or_stopped());
        assert!(!w5.preset_exceeded());
        assert!(!w5.hv_disabled());

        // 6: preset exceeded
        let w6 = classify_status(0, 6).unwrap().warnings;
        assert!(w6.preset_exceeded());
        assert!(!w6.already_started_or_stopped());

        // 8, 16, 32, 64: individual bit flags
        let w8 = classify_status(0, 8).unwrap().warnings;
        assert!(w8.not_optimized() && !w8.not_pole_zeroed());

        let w16 = classify_status(0, 16).unwrap().warnings;
        assert!(w16.not_pole_zeroed() && !w16.hv_disabled());

        let w32 = classify_status(0, 32).unwrap().warnings;
        assert!(w32.hv_disabled() && !w32.not_pole_zeroed());

        let w64 = classify_status(0, 64).unwrap().warnings;
        assert!(w64.value_rounded() && !w64.hv_disabled() && !w64.is_empty());
    }

    #[test]
    fn warnings_decode_combined_flags_and_unknown_bits() {
        // 48 = 16 + 32: not pole-zeroed + HV disabled
        let w48 = classify_status(0, 48).unwrap().warnings;
        assert!(w48.not_pole_zeroed() && w48.hv_disabled());
        assert!(!w48.already_started_or_stopped() && !w48.preset_exceeded());
        assert!(!w48.not_optimized() && !w48.value_rounded());

        // 37 = 32 + 5: already started/stopped + HV disabled
        let w37 = classify_status(0, 37).unwrap().warnings;
        assert_eq!(w37.raw(), 37);
        assert!(w37.already_started_or_stopped() && w37.hv_disabled());
        assert!(!w37.not_pole_zeroed() && !w37.preset_exceeded());

        // 53 = 32 + 16 + 5: already started/stopped + HV disabled + not pole-zeroed
        let w53 = classify_status(0, 53).unwrap().warnings;
        assert!(w53.already_started_or_stopped() && w53.not_pole_zeroed() && w53.hv_disabled());
        assert!(!w53.preset_exceeded());

        // 38 = 32 + 6: preset exceeded + HV disabled
        let w38 = classify_status(0, 38).unwrap().warnings;
        assert!(w38.preset_exceeded() && w38.hv_disabled());
        assert!(!w38.already_started_or_stopped() && !w38.not_pole_zeroed());

        // 54 = 32 + 16 + 6: preset exceeded + HV disabled + not pole-zeroed
        let w54 = classify_status(0, 54).unwrap().warnings;
        assert!(w54.preset_exceeded() && w54.not_pole_zeroed() && w54.hv_disabled());
        assert!(!w54.already_started_or_stopped());

        // Edge case: raw bits 7 (0b111) should not match 5 or 6
        let w7 = FirmwareWarnings::from(7);
        assert!(
            !w7.already_started_or_stopped() && !w7.preset_exceeded() && !w7.no_segment_selected()
        );
        assert_eq!(w7.to_string(), "raw(0x07)");

        // Mixed known + unknown bits remain lossless in Display
        assert_eq!(
            FirmwareWarnings::from(0x20 | 0x80).to_string(),
            "HV disabled, raw(0x80)"
        );
        assert_eq!(
            FirmwareWarnings::from(0x20 | 0x07).to_string(),
            "HV disabled, raw(0x07)"
        );
    }

    #[test]
    fn classify_status_covers_every_selftest_syntax_comm_and_exec_error_code() {
        let cases: &[(u8, u8, FirmwareErrorKind)] = &[
            // Hardware selftest errors (macro = 4, digidart-mnl.pdf p. 111)
            (4, 16, FirmwareErrorKind::SelftestMemoryFailed),
            (4, 64, FirmwareErrorKind::SelftestSerialFailed),
            (4, 80, FirmwareErrorKind::SelftestFailed { micro_code: 80 }),
            // Syntax errors (macro = 129 / 0x81)
            (129, 1, FirmwareErrorKind::InvalidVerb),
            (129, 2, FirmwareErrorKind::InvalidNoun),
            (129, 3, FirmwareErrorKind::InvalidVerbAndNoun),
            (129, 4, FirmwareErrorKind::InvalidModifier),
            (129, 5, FirmwareErrorKind::InvalidVerbAndModifier),
            (129, 6, FirmwareErrorKind::InvalidNounAndModifier),
            (129, 7, FirmwareErrorKind::InvalidVerbNounAndModifier),
            (129, 132, FirmwareErrorKind::InvalidCommandCombination),
            // Communication errors (macro = 130 / 0x82)
            (130, 1, FirmwareErrorKind::SerialBufferOverrun),
            (130, 2, FirmwareErrorKind::SerialParityError),
            (130, 3, FirmwareErrorKind::SerialOverrunAndParity),
            (130, 4, FirmwareErrorKind::SerialFramingError),
            (130, 5, FirmwareErrorKind::SerialOverrunAndFraming),
            (130, 6, FirmwareErrorKind::SerialParityAndFraming),
            (130, 7, FirmwareErrorKind::SerialOverrunParityAndFraming),
            (130, 8, FirmwareErrorKind::SerialLineBreak),
            (130, 128, FirmwareErrorKind::ChecksumIncorrect),
            (130, 129, FirmwareErrorKind::RecordTooLong),
            (130, 131, FirmwareErrorKind::WriteAbortedHandshake),
            (130, 132, FirmwareErrorKind::WriteAbortedTimeout),
            (130, 133, FirmwareErrorKind::WriteAbortedInvalidHandshake),
            // Execution errors (macro = 131 / 0x83)
            (131, 128, FirmwareErrorKind::InvalidParameter1),
            (131, 129, FirmwareErrorKind::InvalidParameter2),
            (131, 130, FirmwareErrorKind::InvalidParameter3),
            (131, 131, FirmwareErrorKind::InvalidParameter4),
            (131, 132, FirmwareErrorKind::InvalidParameterCount),
            (131, 133, FirmwareErrorKind::UnsupportedCommand),
            (131, 134, FirmwareErrorKind::InvalidDeviceOrSegment),
            (131, 135, FirmwareErrorKind::AcquisitionInProgress),
            (131, 136, FirmwareErrorKind::InvalidInCurrentMode),
            (131, 137, FirmwareErrorKind::HardwareFailure),
            (131, 138, FirmwareErrorKind::StringNotMatched),
            // Unknown codes must still return Err rather than Ok
            (
                2,
                99,
                FirmwareErrorKind::Unknown {
                    macro_code: 2,
                    micro_code: 99,
                },
            ),
            (
                131,
                255,
                FirmwareErrorKind::Unknown {
                    macro_code: 131,
                    micro_code: 255,
                },
            ),
        ];

        for &(macro_code, micro_code, expected_kind) in cases {
            let err = classify_status(macro_code, micro_code)
                .expect_err("error code must classify as Err(FirmwareError)");
            assert_eq!(err.macro_code, macro_code);
            assert_eq!(err.micro_code, micro_code);
            assert_eq!(err.kind, expected_kind);

            let top: DigiDartError = err.into();
            assert_eq!(top, DigiDartError::Firmware(err));
            assert_ne!(top.to_string(), "");
        }
    }

    #[test]
    fn power_up_alerts_preserve_non_zero_micro_warnings_and_rounded_outcome_wraps_outcome() {
        let p1 = classify_status(1, 0).unwrap();
        assert_eq!(p1.power_up_alert, Some(PowerUpAlert::SelftestPassed));
        assert!(p1.warnings.is_empty());

        let p3 = classify_status(3, 64).unwrap();
        assert_eq!(p3.power_up_alert, Some(PowerUpAlert::BatteryDataLost));
        assert!(p3.warnings.value_rounded());

        let rounded = RoundedOutcome::from_outcome(0.75_f64, p3);
        assert_eq!(rounded.value, 0.75_f64);
        assert!(rounded.warnings.value_rounded());
        assert_eq!(rounded.power_up_alert, Some(PowerUpAlert::BatteryDataLost));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_preserves_error_warning_and_outcome_types() {
        let outcome = classify_status(1, 48).unwrap();
        let outcome_json = serde_json::to_string(&outcome).unwrap();
        let outcome_decoded: CommandOutcome = serde_json::from_str(&outcome_json).unwrap();
        assert_eq!(outcome_decoded, outcome);

        let rounded = RoundedOutcome::from_outcome(88437_u32, classify_status(0, 64).unwrap());
        let rounded_json = serde_json::to_string(&rounded).unwrap();
        let rounded_decoded: RoundedOutcome<u32> = serde_json::from_str(&rounded_json).unwrap();
        assert_eq!(rounded_decoded, rounded);

        let fw_err = classify_status(4, 16).unwrap_err();
        let top_err = DigiDartError::from(fw_err);
        let err_json = serde_json::to_string(&top_err).unwrap();
        let err_decoded: DigiDartError = serde_json::from_str(&err_json).unwrap();
        assert_eq!(err_decoded, top_err);

        let timeout_json = serde_json::to_string(&DigiDartError::Timeout).unwrap();
        let timeout_decoded: DigiDartError = serde_json::from_str(&timeout_json).unwrap();
        assert_eq!(timeout_decoded, DigiDartError::Timeout);
    }
}

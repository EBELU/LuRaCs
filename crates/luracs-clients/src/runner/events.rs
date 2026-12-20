//! Command and event message types exchanged with [`DeviceRunner`](super::DeviceRunner).

use std::collections::HashMap;

use crate::device_wrapper_base::{
    DeviceState, SettingValue, WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::driver::DeviceInfo;
use crate::gps::GpsData;

/// Commands sent from the application or UI to a supervised [`DeviceRunner`](super::DeviceRunner).
#[derive(Debug)]
pub enum DeviceCommand {
    /// Clears the detector's accumulated spectrum and live time.
    ResetSpectrum,
    /// Starts or resumes hardware spectrum acquisition.
    StartAcquisition,
    /// Stops or pauses hardware spectrum acquisition.
    StopAcquisition,
    /// Writes an energy calibration polynomial (`keV` vs channel).
    SetCalibration(Vec<f64>),
    /// Enables or disables the high-voltage supply.
    SetHvEnabled(bool),
    /// Sets the target high-voltage bias in volts (`V`).
    SetHv(f64),
    /// Sets the lower-level discriminator threshold in channels.
    SetLld(f64),
    /// Sets the upper-level discriminator threshold in channels.
    SetUld(f64),
    /// Sets the amplifier fine-gain multiplier.
    SetFineGain(f64),
    /// Applies a schema-defined hardware setting by ID.
    SetSetting {
        /// Stable setting identifier matching [`SettingDescriptor::id`](crate::SettingDescriptor::id).
        id: String,
        /// New value to apply.
        value: SettingValue,
    },
    /// Reads all current hardware settings back from the driver.
    RefreshSettings,
    /// Requests graceful runner shutdown and link teardown.
    Shutdown,
}

/// Telemetry and lifecycle events emitted by a [`DeviceRunner`](super::DeviceRunner).
#[derive(Debug, Clone)]
pub enum DeviceEvent {
    /// New real-time count-rate and dose-rate telemetry snapshot.
    RealTimeUpdated {
        /// Detector instance name.
        name: String,
        /// Real-time measurement package.
        data: WrappedRealTimePackage,
    },
    /// New hardware status snapshot (battery, temperature, HV, discriminators).
    StatusUpdated {
        /// Detector instance name.
        name: String,
        /// Status telemetry package.
        data: WrappedStatusPackage,
    },
    /// New accumulated gamma-ray spectrum snapshot.
    SpectrumUpdated {
        /// Detector instance name.
        name: String,
        /// Spectrum package.
        data: WrappedSpectrumPackage,
    },
    /// Lifecycle state transition for this detector.
    DeviceStateUpdated {
        /// Detector instance name.
        name: String,
        /// New runner lifecycle state.
        state: DeviceState,
    },
    /// New GNSS fix reported by an instrument's onboard GPS receiver.
    GpsUpdated {
        /// Detector instance name.
        name: String,
        /// GNSS fix snapshot.
        data: GpsData,
    },
    /// Emitted after a disconnected link and driver have successfully recovered.
    Reconnected {
        /// Detector instance name.
        name: String,
    },
    /// Emitted when a poll iteration exceeds its configured `update_loop_delay`.
    PollBehindSchedule {
        /// Detector instance name.
        name: String,
        /// Amount by which the iteration overran its target delay, in seconds.
        behind_secs: f64,
    },
    /// Emitted when the runner terminates due to an unrecoverable error or exhausted retries.
    PollFailed {
        /// Detector instance name.
        name: String,
        /// Terminal state ([`DeviceState::ConnectionLost`] or [`DeviceState::Error`]).
        state: DeviceState,
        /// Human-readable failure description.
        reason: String,
    },
    /// Emitted when dynamic driver metadata (channel count or probed `settings_schema`) changes.
    DeviceInfoUpdated {
        /// Detector instance name.
        name: String,
        /// Refreshed [`DeviceInfo`] snapshot.
        info: DeviceInfo,
    },
    /// Snapshot of current hardware setting values read back from the driver.
    SettingsSnapshot {
        /// Detector instance name.
        name: String,
        /// Map of setting IDs to their current values.
        values: HashMap<String, SettingValue>,
    },
    /// Outcome of applying a single hardware setting via [`DeviceCommand::SetSetting`].
    SettingApplyResult {
        /// Detector instance name.
        name: String,
        /// Setting ID that was applied.
        id: String,
        /// `Ok(())` on success, or an error description on failure.
        result: Result<(), String>,
    },
    /// Emitted when a [`DeviceCommand`] fails to execute on the driver.
    CommandFailed {
        /// Detector instance name.
        name: String,
        /// Stable command label from [`DeviceCommand::label`].
        command: String,
        /// Human-readable error message.
        message: String,
    },
    /// Emitted when the isolated runner task catches a panic.
    TaskPanicked {
        /// Detector instance name.
        name: String,
        /// Panic payload message.
        reason: String,
    },
}

impl DeviceCommand {
    /// Returns a short stable identifier for this command variant (used in logs and [`DeviceEvent::CommandFailed`]).
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::ResetSpectrum => "reset_spectrum",
            Self::StartAcquisition => "start_acquisition",
            Self::StopAcquisition => "stop_acquisition",
            Self::SetCalibration(_) => "set_calibration",
            Self::SetHvEnabled(_) => "set_hv_enabled",
            Self::SetHv(_) => "set_hv",
            Self::SetLld(_) => "set_lld",
            Self::SetUld(_) => "set_uld",
            Self::SetFineGain(_) => "set_fine_gain",
            Self::SetSetting { .. } => "set_setting",
            Self::RefreshSettings => "refresh_settings",
            Self::Shutdown => "shutdown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_device_command_labels_cover_all_variants() {
        let cases: &[(DeviceCommand, &str)] = &[
            (DeviceCommand::ResetSpectrum, "reset_spectrum"),
            (DeviceCommand::StartAcquisition, "start_acquisition"),
            (DeviceCommand::StopAcquisition, "stop_acquisition"),
            (DeviceCommand::SetCalibration(vec![]), "set_calibration"),
            (DeviceCommand::SetHvEnabled(true), "set_hv_enabled"),
            (DeviceCommand::SetHv(500.0), "set_hv"),
            (DeviceCommand::SetLld(10.0), "set_lld"),
            (DeviceCommand::SetUld(1000.0), "set_uld"),
            (DeviceCommand::SetFineGain(1.0), "set_fine_gain"),
            (
                DeviceCommand::SetSetting {
                    id: "hv".into(),
                    value: SettingValue::Float(500.0),
                },
                "set_setting",
            ),
            (DeviceCommand::RefreshSettings, "refresh_settings"),
            (DeviceCommand::Shutdown, "shutdown"),
        ];
        for (cmd, expected) in cases {
            assert_eq!(cmd.label(), *expected);
        }
    }

    #[test]
    fn test_command_failed_event_uses_consistent_name_field() {
        let ev = DeviceEvent::CommandFailed {
            name: "Det-1".into(),
            command: "set_hv".into(),
            message: "out of range".into(),
        };
        assert!(matches!(ev, DeviceEvent::CommandFailed { name, .. } if name == "Det-1"));
    }
}

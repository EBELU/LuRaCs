//! Event and command messages exchanged with [`DeviceRunner`](super::DeviceRunner).

use std::collections::HashMap;

use crate::device_wrapper_base::{
    DeviceState, SettingValue, WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::gps::GpsData;

/// Events emitted by an isolated [`DeviceRunner`](super::DeviceRunner).
#[derive(Debug, Clone)]
pub enum DeviceEvent {
    /// New real-time count-rate and dose-rate telemetry snapshot.
    RealTimeUpdated {
        /// Detector display name.
        name: String,
        /// Captured real-time telemetry package.
        data: WrappedRealTimePackage,
    },
    /// New housekeeping and hardware status snapshot.
    StatusUpdated {
        /// Detector display name.
        name: String,
        /// Captured status package.
        data: WrappedStatusPackage,
    },
    /// New gamma-ray spectrum snapshot.
    SpectrumUpdated {
        /// Detector display name.
        name: String,
        /// Captured spectrum package.
        data: WrappedSpectrumPackage,
    },
    /// Detector connection lifecycle state transition.
    DeviceStateUpdated {
        /// Detector display name.
        name: String,
        /// Updated connection state.
        state: DeviceState,
    },
    /// New onboard GPS fix reported by the detector.
    GpsUpdated {
        /// Detector display name.
        name: String,
        /// Latest GPS fix snapshot.
        data: GpsData,
    },
    /// Emitted when a disconnected device successfully reconnects and restores
    /// driver state.
    Reconnected {
        /// Detector display name.
        name: String,
    },
    /// Emitted when the poll loop falls behind its configured `update_loop_delay`.
    PollBehindSchedule {
        /// Detector display name.
        name: String,
        /// Amount by which the iteration exceeded the target loop period in seconds.
        behind_secs: f64,
    },
    /// Emitted when the runner encounters an unrecoverable failure and exits.
    PollFailed {
        /// Detector display name.
        name: String,
        /// Terminal device state (`ConnectionLost` or `Error`).
        state: DeviceState,
        /// Human-readable error description.
        reason: String,
    },
    /// Snapshot of current hardware setting values read back from the driver.
    SettingsSnapshot {
        /// Detector display name.
        name: String,
        /// Setting values keyed by [`SettingDescriptor::id`](crate::SettingDescriptor::id).
        values: HashMap<String, SettingValue>,
    },
    /// Result of applying a single hardware setting via [`DeviceCommand::SetSetting`].
    SettingApplyResult {
        /// Detector display name.
        name: String,
        /// Setting identifier that was applied.
        id: String,
        /// `Ok(())` on success, or an error message string on failure.
        result: Result<(), String>,
    },
    /// Emitted when a [`DeviceCommand`] fails to execute on the driver.
    CommandFailed {
        /// Detector display name.
        device: String,
        /// Stable command label from [`DeviceCommand::label`].
        command: String,
        /// Human-readable failure reason.
        message: String,
    },
    /// Emitted when the runner task panics inside its isolated panic boundary.
    TaskPanicked {
        /// Detector display name.
        name: String,
        /// Extracted panic payload message.
        reason: String,
    },
}

/// Commands sent from the application or UI to an isolated
/// [`DeviceRunner`](super::DeviceRunner).
#[derive(Debug)]
pub enum DeviceCommand {
    /// Clears the accumulated spectrum and live-time counters.
    ResetSpectrum,
    /// Starts or resumes spectrum acquisition.
    StartAcquisition,
    /// Pauses or stops spectrum acquisition.
    StopAcquisition,
    /// Writes energy calibration polynomial coefficients.
    SetCalibration(Vec<f64>),
    /// Enables or disables the high-voltage bias supply.
    SetHvEnabled(bool),
    /// Sets the target high-voltage bias in volts (`V`).
    SetHv(f64),
    /// Sets the lower-level discriminator threshold in channels.
    SetLld(f64),
    /// Sets the upper-level discriminator threshold in channels.
    SetUld(f64),
    /// Sets the amplifier fine-gain multiplier.
    SetFineGain(f64),
    /// Applies a single hardware setting by [`SettingDescriptor::id`](crate::SettingDescriptor::id).
    SetSetting {
        /// Stable setting identifier.
        id: String,
        /// Target setting value.
        value: SettingValue,
    },
    /// Requests a fresh [`DeviceEvent::SettingsSnapshot`] from the driver.
    RefreshSettings,
    /// Requests graceful runner shutdown and link teardown.
    Shutdown,
}

impl DeviceCommand {
    /// Returns a short stable identifier for this command variant, used in
    /// logs and [`DeviceEvent::CommandFailed`].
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
}

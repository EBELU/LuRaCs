//! Event and command messages for the isolated device runner.

use std::collections::HashMap;

use crate::device_wrapper_base::{
    DeviceState, SettingValue, WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::gps::GpsData;

/// Events emitted by an isolated `DeviceRunner` to `RunManager` or UI.
#[derive(Debug, Clone)]
pub enum DeviceEvent {
    RealTimeUpdated {
        name: String,
        data: WrappedRealTimePackage,
    },
    StatusUpdated {
        name: String,
        data: WrappedStatusPackage,
    },
    SpectrumUpdated {
        name: String,
        data: WrappedSpectrumPackage,
    },
    DeviceStateUpdated {
        name: String,
        state: DeviceState,
    },
    GpsUpdated {
        name: String,
        data: GpsData,
    },
    /// Emitted when a device was disconnected and has successfully reconnected.
    Reconnected {
        name: String,
    },
    /// Emitted when the poll loop falls behind its configured `update_loop_delay`.
    PollBehindSchedule {
        name: String,
        behind_secs: f64,
    },
    /// The runner encountered an unrecoverable failure and stopped itself.
    PollFailed {
        name: String,
        state: DeviceState,
        reason: String,
    },
    /// Snapshot of current hardware setting values read back from the driver.
    SettingsSnapshot {
        name: String,
        values: HashMap<String, SettingValue>,
    },
    /// Result of applying a single hardware setting via [`DeviceCommand::SetSetting`].
    SettingApplyResult {
        name: String,
        id: String,
        result: Result<(), String>,
    },
    /// Emitted when a [`DeviceCommand`] fails to execute on the driver.
    CommandFailed {
        device: String,
        command: String,
        message: String,
    },
    /// The runner task panicked or encountered an isolated fatal crash.
    TaskPanicked {
        name: String,
        reason: String,
    },
}

/// Commands sent from the application / UI to an isolated `DeviceRunner`.
#[derive(Debug)]
pub enum DeviceCommand {
    ResetSpectrum,
    StartAcquisition,
    StopAcquisition,
    SetCalibration(Vec<f64>),
    SetHvEnabled(bool),
    SetHv(f64),
    SetLld(f64),
    SetUld(f64),
    SetFineGain(f64),
    SetSetting {
        id: String,
        value: SettingValue,
    },
    RefreshSettings,
    Shutdown,
}

impl DeviceCommand {
    /// Short stable identifier for this command variant (used in logs and [`DeviceEvent::CommandFailed`]).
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

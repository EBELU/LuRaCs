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

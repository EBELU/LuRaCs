//! Tauri commands for detector discovery, connection, acquisition control, settings, and GPS sources.

use luracs_clients::{DeviceCommand, SettingKind, SettingValue};
use luracs_core::{
    AppCommand, BleDeviceKind, ConnectionCommand, NetworkDeviceKind, UsbDeviceKind,
    resolve_connection_command,
};
use tauri::{AppHandle, State};
use tauri_plugin_luracs_android::{
    BleDeviceSummary, LuracsAndroidExt, OpenUsbFdRequest, UsbDeviceSummary,
};

use crate::dto::{
    ConnectBleRequestDto, ConnectNetworkRequestDto, ConnectUsbRequestDto, DeviceCommandRequestDto,
    DeviceSettingDescriptorDto, DeviceSettingFeedbackDto, DeviceSettingKindDto,
    DeviceSettingValueDto, DeviceSettingsSnapshotDto, DiscoveredDigiBaseEDto,
};
use crate::state::MobileState;

/// Lists attached USB devices via Android `UsbManager` (or `nusb` fallback on desktop hosts).
///
/// # Errors
///
/// Returns an error message if the platform USB enumeration fails.
#[tauri::command]
pub fn list_usb_devices(app: AppHandle) -> Result<Vec<UsbDeviceSummary>, String> {
    #[cfg(target_os = "android")]
    {
        app.luracs_android()
            .list_usb_devices()
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "android"))]
    {
        use nusb::MaybeFuture as _;
        let mut out = app
            .luracs_android()
            .list_usb_devices()
            .map_err(|e| e.to_string())?;
        if out.is_empty()
            && let Ok(devs) = nusb::list_devices().wait()
        {
            for d in devs {
                out.push(UsbDeviceSummary {
                    device_name: format!("usb:{:03}:{:03}", d.bus_id(), d.device_address()),
                    vendor_id: d.vendor_id(),
                    product_id: d.product_id(),
                    product_name: d.product_string().map(str::to_string),
                });
            }
        }
        Ok(out)
    }
}

/// Tests the Kotlin `UsbManager` permission and file-descriptor handoff for a USB-OTG device.
///
/// # Errors
///
/// Returns an error message if opening the USB file descriptor or the blocking task fails.
#[tauri::command]
pub async fn test_usb_fd_handoff(app: AppHandle, device_name: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let opened = app
            .luracs_android()
            .open_usb_device_fd(OpenUsbFdRequest {
                device_name: Some(device_name),
                ..Default::default()
            })
            .map_err(|e| e.to_string())?;

        let msg = format!(
            "Opened {} ({:04x}:{:04x}) -> fd={}",
            opened.device_name, opened.vendor_id, opened.product_id, opened.fd
        );

        let _ = app.luracs_android().close_usb_device_fd(opened.fd);
        Ok(msg)
    })
    .await
    .map_err(|e| format!("USB FD task failed: {e}"))?
}

/// Scans for nearby BLE peripherals for `duration_ms` milliseconds (default 3000 ms).
///
/// # Errors
///
/// Returns an error message if Bluetooth permissions are denied or scanning fails.
#[tauri::command]
pub async fn scan_ble_devices(
    app: AppHandle,
    duration_ms: Option<u64>,
) -> Result<Vec<BleDeviceSummary>, String> {
    let ms = duration_ms.unwrap_or(3000);
    tauri::async_runtime::spawn_blocking(move || {
        app.luracs_android()
            .scan_ble_devices(ms)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("BLE scan task failed: {e}"))?
}

fn parse_ble_kind(raw: Option<&str>) -> Result<BleDeviceKind, String> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("auto") => Ok(BleDeviceKind::Auto),
        Some("radiacode") => Ok(BleDeviceKind::Radiacode),
        Some("raysid") => Ok(BleDeviceKind::Raysid),
        Some(other) => Err(format!("unknown BLE detector kind: {other}")),
    }
}

fn parse_usb_kind(raw: Option<&str>) -> Result<UsbDeviceKind, String> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("auto") => Ok(UsbDeviceKind::Auto),
        Some("radiacode") => Ok(UsbDeviceKind::Radiacode),
        Some("digibase") => Ok(UsbDeviceKind::DigiBase),
        Some("digibaserh") | Some("digibase-rh") | Some("digibase_rh") => {
            Ok(UsbDeviceKind::DigiBaseRh)
        }
        Some("digidart") => Ok(UsbDeviceKind::DigiDart),
        Some("detectivex") | Some("detective_x") | Some("detective-x") | Some("detective x") => {
            Ok(UsbDeviceKind::DetectiveX)
        }
        Some(other) => Err(format!("unknown USB detector kind: {other}")),
    }
}

fn parse_network_kind(raw: Option<&str>) -> Result<NetworkDeviceKind, String> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("detectivex") | Some("detective_x") | Some("detective-x")
        | Some("detective x") => Ok(NetworkDeviceKind::DetectiveX),
        Some("identifinder400")
        | Some("identifinder_400")
        | Some("identifinder r400")
        | Some("identifinder") => Ok(NetworkDeviceKind::Identifinder400),
        Some("digibasee") | Some("digibase-e") | Some("digibase_e") | Some("digibase e") => {
            Ok(NetworkDeviceKind::DigiBaseE)
        }
        Some(other) => Err(format!("unknown network detector kind: {other}")),
    }
}

/// Broadcasts a UDP discovery probe on the local network for Ethernet `digiBASE-E` units.
///
/// # Errors
///
/// Returns an error message if UDP socket discovery fails.
#[tauri::command]
pub async fn discover_digibase_e(
    timeout_ms: Option<u64>,
) -> Result<Vec<DiscoveredDigiBaseEDto>, String> {
    let timeout =
        std::time::Duration::from_millis(timeout_ms.unwrap_or(2000).clamp(200, 15_000));
    let found = luracs_clients::devices::digibase::discover_ethernet(timeout)
        .await
        .map_err(|e| e.to_string())?;
    Ok(found
        .into_iter()
        .map(|d| {
            let ip = d.addr.to_string();
            let address = if d.addr.is_ipv6() {
                format!("[{ip}]:{}", d.tcp_port)
            } else {
                format!("{ip}:{}", d.tcp_port)
            };
            let mac_address = d.mac_string();
            DiscoveredDigiBaseEDto {
                ip,
                tcp_port: d.tcp_port,
                address,
                name: d.name,
                mac_address,
            }
        })
        .collect())
}

/// Connects a Bluetooth Low Energy radiation detector through `AppCore`.
///
/// # Errors
///
/// Returns an error message if `kind` is unknown, both name and address are empty,
/// or connection resolution fails.
#[tauri::command]
pub fn connect_ble_device(
    state: State<'_, MobileState>,
    request: ConnectBleRequestDto,
) -> Result<(), String> {
    let kind = parse_ble_kind(request.kind.as_deref())?;
    let target_name = request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| request.address.trim().to_string(), str::to_string);
    if target_name.is_empty() {
        return Err("BLE device name or address must not be empty".to_string());
    }

    let cmd = state.with_core(|core| {
        resolve_connection_command(
            core,
            ConnectionCommand::Ble {
                name: target_name,
                address: request.address,
                kind,
            },
        )
        .map_err(|(title, msg)| format!("{title}: {msg}"))
    })??;

    if let Some(cmd) = cmd {
        state.execute_commands_now([cmd])?;
    }
    Ok(())
}

/// Retries a Bluetooth connection for an existing detector by `name`.
///
/// # Errors
///
/// Returns an error message if `name` is empty or command execution fails.
#[tauri::command]
pub fn retry_bluetooth(state: State<'_, MobileState>, name: String) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("device name must not be empty".to_string());
    }
    state.execute_commands_now([AppCommand::RetryBluetooth { name }])
}

/// Connects a USB radiation detector by VID/PID and optional serial or Android `/dev/bus/usb` path.
///
/// # Errors
///
/// Returns an error message if `kind` is unknown or connection resolution fails.
#[tauri::command]
pub fn connect_usb_device(
    state: State<'_, MobileState>,
    request: ConnectUsbRequestDto,
) -> Result<(), String> {
    let kind = parse_usb_kind(request.kind.as_deref())?;
    let serial = request
        .serial
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            // NOTE: On Android USB-OTG, `serial_number` is often null until USB permission is granted,
            // whereas `device_name` (`/dev/bus/usb/...`) uniquely identifies the USB node in `UsbController.kt`.
            if cfg!(target_os = "android") {
                request
                    .device_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| s.starts_with("/dev/"))
                    .map(str::to_string)
            } else {
                None
            }
        });

    let product = request.product_name.unwrap_or_default();
    let cmd = state.with_core(|core| {
        resolve_connection_command(
            core,
            ConnectionCommand::Usb {
                vendor_id: request.vendor_id,
                product_id: request.product_id,
                serial,
                product,
                kind,
                use_gps: request.use_gps,
            },
        )
        .map_err(|(title, msg)| format!("{title}: {msg}"))
    })??;

    if let Some(cmd) = cmd {
        state.execute_commands_now([cmd])?;
    }
    Ok(())
}

/// Connects a networked radiation detector (`DetectiveX`, `IdentiFINDER`, or `digiBase-E`) at `request.address`.
///
/// # Errors
///
/// Returns an error message if `address` is empty, `kind` is unknown, or connection resolution fails.
#[tauri::command]
pub fn connect_network_device(
    state: State<'_, MobileState>,
    request: ConnectNetworkRequestDto,
) -> Result<(), String> {
    if request.address.trim().is_empty() {
        return Err("network address must not be empty".to_string());
    }
    let kind = parse_network_kind(request.kind.as_deref())?;
    let cmd = state.with_core(|core| {
        resolve_connection_command(
            core,
            ConnectionCommand::Network {
                address: request.address.trim().to_string(),
                kind,
                use_gps: request.use_gps,
            },
        )
        .map_err(|(title, msg)| format!("{title}: {msg}"))
    })??;

    if let Some(cmd) = cmd {
        state.execute_commands_now([cmd])?;
    }
    Ok(())
}

/// Attaches a simulated mock detector for offline testing and demos.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn connect_mock_device(state: State<'_, MobileState>) -> Result<(), String> {
    state.execute_commands_now([AppCommand::AddMockDevice])
}

/// Disconnects a detector by `name`, optionally removing its associated spectrum.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn disconnect_device(
    state: State<'_, MobileState>,
    name: String,
    remove_spectrum: Option<bool>,
) -> Result<(), String> {
    state.execute_commands_now([AppCommand::DisconnectDevice {
        name,
        remove_spectrum: remove_spectrum.unwrap_or(false),
    }])
}

/// Disconnects all currently attached detectors.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn disconnect_all_devices(state: State<'_, MobileState>) -> Result<(), String> {
    state.execute_commands_now([AppCommand::DisconnectAllDevices])
}

/// Starts spectrum and rate acquisition on all connected detectors.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn start_acquisition_all(state: State<'_, MobileState>) -> Result<(), String> {
    state.execute_commands_now([AppCommand::StartAcquisitionAll])
}

/// Stops spectrum and rate acquisition on all connected detectors.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn stop_acquisition_all(state: State<'_, MobileState>) -> Result<(), String> {
    state.execute_commands_now([AppCommand::StopAcquisitionAll])
}

/// Clears accumulated foreground spectra on all connected detectors.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn reset_all_spectra(state: State<'_, MobileState>) -> Result<(), String> {
    state.execute_commands_now([AppCommand::ResetAllSpectra])
}

/// Sends a hardware control command (acquisition, reset, calibration, HV, LLD/ULD, gain) to `name`.
///
/// # Errors
///
/// Returns an error message if any numeric parameter is non-finite or command execution fails.
#[tauri::command]
pub fn send_device_command(
    state: State<'_, MobileState>,
    name: String,
    command: DeviceCommandRequestDto,
) -> Result<(), String> {
    let mapped = match command {
        DeviceCommandRequestDto::StartAcquisition => DeviceCommand::StartAcquisition,
        DeviceCommandRequestDto::StopAcquisition => DeviceCommand::StopAcquisition,
        DeviceCommandRequestDto::ResetSpectrum => DeviceCommand::ResetSpectrum,
        DeviceCommandRequestDto::SetCalibration { coefficients } => {
            DeviceCommand::SetCalibration(coefficients)
        }
        DeviceCommandRequestDto::SetHvEnabled { enabled } => DeviceCommand::SetHvEnabled(enabled),
        DeviceCommandRequestDto::SetHv { volts } => {
            if !volts.is_finite() {
                return Err("HV voltage must be finite".to_string());
            }
            DeviceCommand::SetHv(volts)
        }
        DeviceCommandRequestDto::SetLld { value } => {
            if !value.is_finite() {
                return Err("LLD must be finite".to_string());
            }
            DeviceCommand::SetLld(value)
        }
        DeviceCommandRequestDto::SetUld { value } => {
            if !value.is_finite() {
                return Err("ULD must be finite".to_string());
            }
            DeviceCommand::SetUld(value)
        }
        DeviceCommandRequestDto::SetFineGain { value } => {
            if !value.is_finite() {
                return Err("fine gain must be finite".to_string());
            }
            DeviceCommand::SetFineGain(value)
        }
    };

    state.execute_commands_now([AppCommand::SendDeviceCommand {
        name,
        command: mapped,
    }])
}

/// Connects the simulated mock GPS source and disables Android `LocationManager` polling.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn connect_mock_gps(state: State<'_, MobileState>) -> Result<(), String> {
    state.set_android_gps_active(false)?;
    state.execute_commands_now([AppCommand::ConnectMockGps])
}

/// Connects an NMEA serial GPS receiver on `port` at `baud_rate` (default 9600 baud).
///
/// # Errors
///
/// Returns an error message if `port` is empty or command execution fails.
#[tauri::command]
pub fn connect_usb_serial_gps(
    state: State<'_, MobileState>,
    port: String,
    baud_rate: Option<u32>,
) -> Result<(), String> {
    if port.trim().is_empty() {
        return Err("serial GPS port must not be empty".to_string());
    }
    state.set_android_gps_active(false)?;
    state.execute_commands_now([AppCommand::ConnectSerialGps {
        port: port.trim().to_string(),
        baud_rate: baud_rate.unwrap_or(9600),
    }])
}

fn map_setting_value_to_dto(v: &SettingValue) -> DeviceSettingValueDto {
    match v {
        SettingValue::Bool(b) => DeviceSettingValueDto::Bool(*b),
        SettingValue::Float(f) => DeviceSettingValueDto::Float(if f.is_finite() { *f } else { 0.0 }),
        SettingValue::Int(i) => DeviceSettingValueDto::Int(*i),
        SettingValue::Choice(s) => DeviceSettingValueDto::Choice(s.clone()),
        SettingValue::CalibrationPoly(c) => DeviceSettingValueDto::CalibrationPoly(
            c.iter().map(|&x| if x.is_finite() { x } else { 0.0 }).collect(),
        ),
        SettingValue::Action => DeviceSettingValueDto::Action,
    }
}

fn map_setting_value_from_dto(v: DeviceSettingValueDto) -> Result<SettingValue, String> {
    match v {
        DeviceSettingValueDto::Bool(b) => Ok(SettingValue::Bool(b)),
        DeviceSettingValueDto::Float(f) => {
            if !f.is_finite() {
                return Err("setting value must be finite".to_string());
            }
            Ok(SettingValue::Float(f))
        }
        DeviceSettingValueDto::Int(i) => Ok(SettingValue::Int(i)),
        DeviceSettingValueDto::Choice(s) => Ok(SettingValue::Choice(s)),
        DeviceSettingValueDto::CalibrationPoly(c) => {
            if c.iter().any(|x| !x.is_finite()) {
                return Err("calibration coefficients must be finite".to_string());
            }
            Ok(SettingValue::CalibrationPoly(c))
        }
        DeviceSettingValueDto::Action => Ok(SettingValue::Action),
    }
}

/// Drains pending `AppCore` events (optionally requesting a fresh hardware settings read)
/// and returns the current [`DeviceSettingsSnapshotDto`] for `device`.
fn read_device_settings_snapshot(
    state: &MobileState,
    device: &str,
    refresh: bool,
) -> Result<DeviceSettingsSnapshotDto, String> {
    if refresh {
        let _ = state.execute_commands_now([AppCommand::SendDeviceCommand {
            name: device.to_string(),
            command: DeviceCommand::RefreshSettings,
        }]);
    } else {
        // NOTE: Step `AppCore` synchronously so version-polling calls harvest newly completed
        // `SettingsSnapshot` / `SettingApplyResult` events immediately without waiting for the
        // next 50 ms ticker cycle.
        let _ = state.execute_commands_now([]);
    }
    state.with_core(|core| {
        let rm = core.run_manager();
        let info = rm
            .get_device(device)
            .ok_or_else(|| format!("device '{device}' is not connected"))?;
        let (version, raw_values) = rm.device_settings(device).unwrap_or_default();
        let schema: Vec<DeviceSettingDescriptorDto> = info
            .settings_schema
            .iter()
            .map(|d| DeviceSettingDescriptorDto {
                id: d.id.to_string(),
                group: d.group.to_string(),
                label: d.label.to_string(),
                kind: match &d.kind {
                    SettingKind::Bool => DeviceSettingKindDto::Bool,
                    SettingKind::Float {
                        min,
                        max,
                        step,
                        unit,
                    } => DeviceSettingKindDto::Float {
                        min: *min,
                        max: *max,
                        step: *step,
                        unit: (*unit).to_string(),
                    },
                    SettingKind::Int { min, max, unit } => DeviceSettingKindDto::Int {
                        min: *min,
                        max: *max,
                        unit: (*unit).to_string(),
                    },
                    SettingKind::Choice { options } => DeviceSettingKindDto::Choice {
                        options: options.clone(),
                    },
                    SettingKind::CalibrationPoly { degree } => {
                        DeviceSettingKindDto::CalibrationPoly { degree: *degree }
                    }
                    SettingKind::Action => DeviceSettingKindDto::Action,
                },
                default_value: map_setting_value_to_dto(&d.default_value),
                live_apply: d.live_apply,
            })
            .collect();
        let values = raw_values
            .iter()
            .map(|(k, v)| (k.clone(), map_setting_value_to_dto(v)))
            .collect();
        let last_feedback =
            rm.device_setting_feedback_versioned(device)
                .map(|(fb_version, id, res)| match res {
                    Ok(()) => DeviceSettingFeedbackDto {
                        version: fb_version,
                        id,
                        ok: true,
                        error: None,
                    },
                    Err(e) => DeviceSettingFeedbackDto {
                        version: fb_version,
                        id,
                        ok: false,
                        error: Some(e),
                    },
                });
        Ok(DeviceSettingsSnapshotDto {
            device: info.name,
            model: info.model,
            version,
            schema,
            values,
            last_feedback,
        })
    })?
}

/// Returns the dynamic settings schema, current values, and last feedback for `device`.
///
/// # Errors
///
/// Returns an error message if `device` is not connected or internal state mutexes are poisoned.
#[tauri::command]
pub fn get_device_settings(
    state: State<'_, MobileState>,
    device: String,
    refresh: Option<bool>,
) -> Result<DeviceSettingsSnapshotDto, String> {
    read_device_settings_snapshot(&state, &device, refresh.unwrap_or(false))
}

fn apply_device_setting(
    state: &MobileState,
    device: String,
    id: String,
    value: DeviceSettingValueDto,
) -> Result<(), String> {
    if device.trim().is_empty() || id.trim().is_empty() {
        return Err("device name and setting id must not be empty".to_string());
    }
    let mapped = map_setting_value_from_dto(value)?;
    state.execute_commands_now([AppCommand::SendDeviceCommand {
        name: device,
        command: DeviceCommand::SetSetting { id, value: mapped },
    }])
}

/// Applies a single typed device setting (`id`, `value`) to `device`.
///
/// # Errors
///
/// Returns an error message if `device` or `id` is empty, `value` contains non-finite floats,
/// or command execution fails.
#[tauri::command]
pub fn set_device_setting(
    state: State<'_, MobileState>,
    device: String,
    id: String,
    value: DeviceSettingValueDto,
) -> Result<(), String> {
    apply_device_setting(&state, device, id, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_usb_and_network_kinds_support_new_ortec_transports() {
        for raw in ["detectivex", "detective_x", "detective-x", "Detective X"] {
            assert_eq!(parse_usb_kind(Some(raw)), Ok(UsbDeviceKind::DetectiveX));
        }
        for raw in ["digibasee", "digibase-e", "digibase_e", "digiBase E"] {
            assert_eq!(
                parse_network_kind(Some(raw)),
                Ok(NetworkDeviceKind::DigiBaseE)
            );
        }

        let default_usb: ConnectUsbRequestDto =
            serde_json::from_str(r#"{"vendorId":2605,"productId":63}"#).unwrap();
        assert!(!default_usb.use_gps);

        let gps_usb: ConnectUsbRequestDto =
            serde_json::from_str(r#"{"vendorId":2605,"productId":63,"useGps":true}"#).unwrap();
        assert!(gps_usb.use_gps);
    }

    #[test]
    fn device_settings_snapshot_drains_async_refresh_and_versioned_apply_feedback() {
        use luracs_core::logging::LogBuffer;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::Duration;

        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_mobile_dev_settings_{}_{id}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        luracs_core::settings::set_app_data_root(dir.clone());
        let pmtiles_dir = dir.join("pmtiles");
        std::fs::create_dir_all(&pmtiles_dir).unwrap();

        let state = MobileState::new(dir.clone(), pmtiles_dir, Arc::new(LogBuffer::new(64)))
            .expect("MobileState::new");
        state
            .execute_commands_now([AppCommand::AddMockDevice])
            .unwrap();

        let mut dev_name: Option<String> = None;
        for _ in 0..40 {
            let _ = state.execute_commands_now([]);
            if let Some(name) = state
                .with_core(|core| core.run_manager().list_devices().into_iter().next())
                .unwrap()
            {
                dev_name = Some(name);
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let dev_name = dev_name.expect("mock device should connect");

        // Trigger refresh and verify polling `refresh = false` harvests the updated snapshot version.
        let before_refresh = read_device_settings_snapshot(&state, &dev_name, true).unwrap();
        let mut after_refresh = before_refresh.clone();
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(20));
            after_refresh = read_device_settings_snapshot(&state, &dev_name, false).unwrap();
            if after_refresh.version > before_refresh.version {
                break;
            }
        }
        assert!(
            after_refresh.version > before_refresh.version,
            "refresh must advance snapshot version once DeviceRunner completes read_settings"
        );

        // Apply valid `hv_volts` setting and verify both snapshot version and feedback version advance.
        apply_device_setting(
            &state,
            dev_name.clone(),
            "hv_volts".to_string(),
            DeviceSettingValueDto::Float(615.0),
        )
        .unwrap();
        let mut after_apply = after_refresh.clone();
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(20));
            after_apply = read_device_settings_snapshot(&state, &dev_name, false).unwrap();
            if after_apply.version > after_refresh.version {
                break;
            }
        }
        assert!(after_apply.version > after_refresh.version);
        assert!(matches!(
            after_apply.values.get("hv_volts"),
            Some(DeviceSettingValueDto::Float(value)) if (*value - 615.0).abs() < 1e-6
        ));
        let fb1 = after_apply.last_feedback.clone().expect("feedback present");
        assert!(fb1.ok);
        assert!(fb1.version >= 1);

        // Apply unsupported setting and verify feedback version increments with `ok == false`.
        apply_device_setting(
            &state,
            dev_name.clone(),
            "nonexistent_setting".to_string(),
            DeviceSettingValueDto::Bool(true),
        )
        .unwrap();
        let mut after_reject = after_apply;
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(20));
            after_reject = read_device_settings_snapshot(&state, &dev_name, false).unwrap();
            if after_reject
                .last_feedback
                .as_ref()
                .is_some_and(|fb| fb.version > fb1.version)
            {
                break;
            }
        }
        let fb2 = after_reject
            .last_feedback
            .expect("rejected feedback present");
        assert!(fb2.version > fb1.version);
        assert!(!fb2.ok);

        state.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }
}

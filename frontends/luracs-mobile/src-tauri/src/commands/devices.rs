use luracs_clients::DeviceCommand;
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
};
use crate::state::MobileState;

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

/// Tests the Kotlin `UsbManager` permission + FD handoff for a specific USB-OTG device.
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

/// Scans for nearby BLE peripherals via Kotlin `BluetoothLeScanner` (requests runtime
/// Bluetooth permissions on Android 12+ if not yet granted).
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
        Some(other) => Err(format!("unknown network detector kind: {other}")),
    }
}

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

#[tauri::command]
pub fn retry_bluetooth(state: State<'_, MobileState>, name: String) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("device name must not be empty".to_string());
    }
    state.execute_commands_now([AppCommand::RetryBluetooth { name }])
}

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
            // On Android USB-OTG, `serial_number` is often null until USB permission is granted,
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
            },
        )
        .map_err(|(title, msg)| format!("{title}: {msg}"))
    })??;

    if let Some(cmd) = cmd {
        state.execute_commands_now([cmd])?;
    }
    Ok(())
}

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

#[tauri::command]
pub fn connect_mock_device(state: State<'_, MobileState>) -> Result<(), String> {
    state.execute_commands_now([AppCommand::AddMockDevice])
}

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

#[tauri::command]
pub fn disconnect_all_devices(state: State<'_, MobileState>) -> Result<(), String> {
    state.execute_commands_now([AppCommand::DisconnectAllDevices])
}

#[tauri::command]
pub fn start_acquisition_all(state: State<'_, MobileState>) -> Result<(), String> {
    state.execute_commands_now([AppCommand::StartAcquisitionAll])
}

#[tauri::command]
pub fn stop_acquisition_all(state: State<'_, MobileState>) -> Result<(), String> {
    state.execute_commands_now([AppCommand::StopAcquisitionAll])
}

#[tauri::command]
pub fn reset_all_spectra(state: State<'_, MobileState>) -> Result<(), String> {
    state.execute_commands_now([AppCommand::ResetAllSpectra])
}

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

#[tauri::command]
pub fn connect_mock_gps(state: State<'_, MobileState>) -> Result<(), String> {
    state.set_android_gps_active(false)?;
    state.execute_commands_now([AppCommand::ConnectMockGps])
}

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

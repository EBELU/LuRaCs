use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use luracs_core::logging::LogBuffer;
use luracs_core::settings::{Settings, SharedSettings, SharedSettingsExt};
use luracs_core::{
    AppCore, AppEvent, IoManager, RunManager, RunManagerEvent, SpectrogramManager, SpectrumManager,
};
use serde::Serialize;
use tauri::http::{header, Response, StatusCode};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_luracs_android::{
    AndroidGpsFix, BleDeviceSummary, LuracsAndroidExt, OpenUsbFdRequest, UsbDeviceSummary,
};

const CORE_TICK_MS: u64 = 50; // 20 Hz AppCore dispatch cadence

#[derive(Debug, Clone, Serialize)]
pub struct AppInfo {
    pub version: String,
    pub platform: String,
    pub plugin_loaded: bool,
}

pub struct MobileState {
    core: Arc<Mutex<AppCore>>,
    stream_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    gps_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
}

fn build_app_core() -> Result<AppCore, Box<dyn std::error::Error>> {
    let mut settings = Settings::new()?;
    let _ = settings.load();
    settings.headless = true;
    let shared_settings: SharedSettings = Arc::new(RwLock::new(settings));

    let (run_manager, spectrum_manager, spectrogram_manager, io_manager) = {
        let s = shared_settings.read_settings();
        (
            RunManager::from_settings(&s)?,
            SpectrumManager::from_settings(&s)?,
            SpectrogramManager::new(),
            IoManager::from_settings(&s),
        )
    };

    Ok(AppCore::new(
        shared_settings,
        run_manager,
        spectrum_manager,
        spectrogram_manager,
        io_manager,
        None,
        Arc::new(LogBuffer::new(1024)),
    ))
}

#[tauri::command]
fn get_app_info() -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform: std::env::consts::OS.to_string(),
        plugin_loaded: true,
    }
}

#[tauri::command]
fn ping_kotlin_bridge(app: AppHandle, value: String) -> Result<String, String> {
    app.luracs_android()
        .ping(value)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_usb_devices(app: AppHandle) -> Result<Vec<UsbDeviceSummary>, String> {
    app.luracs_android()
        .list_usb_devices()
        .map_err(|e| e.to_string())
}

/// Tests the Kotlin `UsbManager` permission + FD handoff for a specific USB-OTG device.
#[tauri::command]
async fn test_usb_fd_handoff(app: AppHandle, device_name: String) -> Result<String, String> {
    let opened = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        let device_name = device_name.clone();
        move || {
            app.luracs_android()
                .open_usb_device_fd(OpenUsbFdRequest {
                    device_name: Some(device_name),
                    ..Default::default()
                })
                .map_err(|e| e.to_string())
        }
    })
    .await
    .map_err(|e| format!("USB FD task failed: {e}"))??;

    let msg = format!(
        "Opened {} ({:04x}:{:04x}) -> fd={}",
        opened.device_name, opened.vendor_id, opened.product_id, opened.fd
    );

    let _ = app.luracs_android().close_usb_device_fd(opened.fd);
    Ok(msg)
}

/// Scans for nearby BLE peripherals via Kotlin `BluetoothLeScanner` (requests runtime
/// Bluetooth permissions on Android 12+ if not yet granted).
#[tauri::command]
async fn scan_ble_devices(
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

/// Starts the Android `ForegroundService` (with `PARTIAL_WAKE_LOCK`) so acquisition
/// continues when the screen is locked or the app is backgrounded.
#[tauri::command]
async fn start_foreground_service(
    app: AppHandle,
    title: Option<String>,
    text: Option<String>,
) -> Result<bool, String> {
    let title = title.unwrap_or_else(|| "LuRaCs Acquisition".to_string());
    let text = text.unwrap_or_else(|| "Background spectrum acquisition active".to_string());
    tauri::async_runtime::spawn_blocking(move || {
        app.luracs_android()
            .start_foreground_service(title, text)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("ForegroundService start task failed: {e}"))?
}

/// Stops the Android `ForegroundService` and releases its wake lock.
#[tauri::command]
fn stop_foreground_service(app: AppHandle) -> Result<bool, String> {
    app.luracs_android()
        .stop_foreground_service()
        .map_err(|e| e.to_string())
}

/// Starts Android `LocationManager` GPS updates and feeds fixes into
/// `AppCore::run_manager.push_external_gps_fix(...)` at 1 Hz.
#[tauri::command]
async fn start_gps(app: AppHandle, state: State<'_, MobileState>) -> Result<bool, String> {
    let active = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || {
            app.luracs_android()
                .start_gps(1000, 0.0)
                .map_err(|e| e.to_string())
        }
    })
    .await
    .map_err(|e| format!("GPS start task failed: {e}"))??;

    if !active {
        return Ok(false);
    }

    let mut guard = state
        .gps_task
        .lock()
        .map_err(|_| "failed to lock GPS task state".to_string())?;
    if let Some(existing) = guard.take() {
        existing.abort();
    }

    let core = Arc::clone(&state.core);
    let poll_app = app.clone();
    let handle = tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        let mut last_timestamp_ms: Option<u64> = None;

        loop {
            interval.tick().await;
            let app_clone = poll_app.clone();
            let fix = tauri::async_runtime::spawn_blocking(move || {
                app_clone.luracs_android().get_latest_gps_fix()
            })
            .await;

            if let Ok(Ok(Some(fix))) = fix {
                if last_timestamp_ms == Some(fix.timestamp_ms) {
                    continue;
                }
                last_timestamp_ms = Some(fix.timestamp_ms);

                let gps_data = luracs_clients::GpsData {
                    latitude: Some(fix.latitude),
                    longitude: Some(fix.longitude),
                    altitude: fix.altitude,
                    speed: fix.speed_mps,
                    course: fix.bearing,
                    fix_type: 3,
                    valid: true,
                    update_rate: 1.0,
                    source: format!("Android ({})", fix.provider),
                    timestamp: fix.timestamp_ms / 1000,
                    ..Default::default()
                };

                if let Ok(mut core_guard) = core.lock() {
                    core_guard.run_manager.push_external_gps_fix(gps_data);
                } else {
                    break;
                }
            }
        }
    });

    *guard = Some(handle);
    Ok(true)
}

/// Stops Android `LocationManager` GPS updates and notifies `RunManager`.
#[tauri::command]
fn stop_gps(app: AppHandle, state: State<'_, MobileState>) -> Result<bool, String> {
    if let Ok(mut guard) = state.gps_task.lock() {
        if let Some(existing) = guard.take() {
            existing.abort();
        }
    }
    if let Ok(mut core) = state.core.lock() {
        core.run_manager.set_gps(false);
    }
    app.luracs_android().stop_gps().map_err(|e| e.to_string())
}

/// Returns the most recent Android `LocationManager` fix for UI inspection.
#[tauri::command]
fn get_latest_gps_fix(app: AppHandle) -> Result<Option<AndroidGpsFix>, String> {
    app.luracs_android()
        .get_latest_gps_fix()
        .map_err(|e| e.to_string())
}

#[cfg(target_os = "android")]
fn register_android_ble_bridge(app: &AppHandle) {
    use async_trait::async_trait;
    use luracs_clients::link::LinkError;
    use luracs_clients::link::ble::{
        BleBackend, BleConnected, BlePeripheralHandle, register_android_ble_backend,
    };
    use luracs_core::{BleDeviceInfo, register_android_ble_scanner};
    use tauri_plugin_luracs_android::ConnectBleRequest;
    use tokio::sync::mpsc;
    use uuid::Uuid;

    struct KotlinBlePeripheral {
        app: AppHandle,
        connection_id: i32,
    }

    #[async_trait]
    impl BlePeripheralHandle for KotlinBlePeripheral {
        async fn write_without_response(&self, chunk: &[u8]) -> Result<(), LinkError> {
            let app = self.app.clone();
            let conn_id = self.connection_id;
            let data = chunk.to_vec();
            tokio::task::spawn_blocking(move || {
                app.luracs_android()
                    .write_ble_characteristic(conn_id, data)
                    .map_err(|e| LinkError::Disconnected(format!("Android BLE write failed: {e}")))
            })
            .await
            .map_err(|e| LinkError::Fatal(format!("Android BLE write task failed: {e}")))?
        }

        async fn disconnect(&self) {
            let app = self.app.clone();
            let conn_id = self.connection_id;
            let _ = tokio::task::spawn_blocking(move || {
                let _ = app.luracs_android().disconnect_ble_gatt(conn_id);
            })
            .await;
        }
    }

    struct KotlinBleBackend {
        app: AppHandle,
    }

    #[async_trait]
    impl BleBackend for KotlinBleBackend {
        async fn connect(
            &self,
            target_name: &str,
            write_uuid: Uuid,
            notify_uuid: Uuid,
        ) -> Result<BleConnected, LinkError> {
            let app = self.app.clone();
            let req = ConnectBleRequest {
                target_name: target_name.to_owned(),
                write_uuid: write_uuid.to_string(),
                notify_uuid: notify_uuid.to_string(),
                scan_timeout_ms: 4000,
            };

            let connected = tokio::task::spawn_blocking(move || {
                app.luracs_android()
                    .connect_ble_gatt(req)
                    .map_err(|e| LinkError::Disconnected(format!("Android BLE connect failed: {e}")))
            })
            .await
            .map_err(|e| LinkError::Fatal(format!("Android BLE connect task failed: {e}")))??;

            let conn_id = connected.connection_id;
            let (tx, rx) = mpsc::channel(128);
            let pump_app = self.app.clone();

            tokio::spawn(async move {
                loop {
                    let app_clone = pump_app.clone();
                    let read = tokio::task::spawn_blocking(move || {
                        app_clone.luracs_android().read_ble_notification(conn_id, 250)
                    })
                    .await;

                    match read {
                        Ok(Ok(pkt)) => {
                            if let Some(bytes) = pkt.data {
                                if tx.send(bytes).await.is_err() {
                                    break;
                                }
                            }
                            if pkt.disconnected {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
            });

            Ok(BleConnected {
                peripheral: Arc::new(KotlinBlePeripheral {
                    app: self.app.clone(),
                    connection_id: conn_id,
                }),
                notify_rx: rx,
            })
        }
    }

    register_android_ble_backend(Arc::new(KotlinBleBackend { app: app.clone() }));

    let scan_app = app.clone();
    register_android_ble_scanner(Arc::new(move |duration| {
        let ms = duration.as_millis().clamp(500, 15_000) as u64;
        let devices = scan_app
            .luracs_android()
            .scan_ble_devices(ms)
            .map_err(|e| e.to_string())?;
        Ok(devices
            .into_iter()
            .map(|d| BleDeviceInfo {
                name: d.name,
                address: d.address,
                rssi: d.rssi,
            })
            .collect())
    }));
}

#[cfg(target_os = "android")]
fn register_android_usb_bridge(app: &AppHandle) {
    use luracs_clients::link::LinkError;
    use luracs_clients::link::usb::{AndroidUsbFdHandle, register_android_usb_fd_opener};
    use std::os::fd::BorrowedFd;

    struct KotlinUsbCloseGuard {
        app: AppHandle,
        fd: i32,
    }

    impl Drop for KotlinUsbCloseGuard {
        fn drop(&mut self) {
            let _ = self.app.luracs_android().close_usb_device_fd(self.fd);
        }
    }

    let app_handle = app.clone();
    register_android_usb_fd_opener(Arc::new(move |vendor_id, product_id, serial| {
        let opened = app_handle
            .luracs_android()
            .open_usb_device_fd(OpenUsbFdRequest {
                device_name: None,
                vendor_id: Some(vendor_id),
                product_id: Some(product_id),
                serial: serial.map(str::to_owned),
            })
            .map_err(|e| LinkError::PermissionDenied(e.to_string()))?;

        // Duplicate the raw fd so `nusb::Device::from_fd` owns its own fd while
        // Kotlin keeps `UsbDeviceConnection` alive until `KotlinUsbCloseGuard` drops.
        let owned_fd = unsafe { BorrowedFd::borrow_raw(opened.fd) }
            .try_clone_to_owned()
            .map_err(|e| LinkError::Fatal(format!("failed to dup Android USB fd: {e}")))?;

        Ok(AndroidUsbFdHandle {
            fd: owned_fd,
            close_guard: Some(Box::new(KotlinUsbCloseGuard {
                app: app_handle.clone(),
                fd: opened.fd,
            })),
        })
    }));
}

/// Starts stepping the real `luracs_core::AppCore` and streams live
/// `RunManagerEvent::SpectrumUpdated` frames as little-endian `f32` bytes over
/// Tauri's binary `Channel`. Uses `RunManager::add_mock_device()` if no detector
/// is attached yet.
#[tauri::command]
fn start_spectrum_stream(
    state: State<'_, MobileState>,
    on_frame: Channel<tauri::ipc::Response>,
) -> Result<(), String> {
    {
        let mut core = state
            .core
            .lock()
            .map_err(|_| "failed to lock AppCore".to_string())?;
        if core.run_manager.list_devices().is_empty() {
            core.run_manager.add_mock_device();
        }
        core.run_manager.start_acquisition_all();
    }

    let mut guard = state
        .stream_task
        .lock()
        .map_err(|_| "failed to lock stream state".to_string())?;

    if let Some(existing) = guard.take() {
        existing.abort();
    }

    let core = Arc::clone(&state.core);
    let handle = tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(CORE_TICK_MS));

        loop {
            interval.tick().await;
            let frames: Vec<Vec<u8>> = {
                let Ok(mut core_guard) = core.lock() else {
                    break;
                };
                let events = core_guard.step();
                events
                    .into_iter()
                    .filter_map(|ev| match ev {
                        AppEvent::Run(RunManagerEvent::SpectrumUpdated { data, .. }) => {
                            let mut bytes = Vec::with_capacity(
                                data.y_axis.len() * std::mem::size_of::<f32>(),
                            );
                            for &v in &data.y_axis {
                                bytes.extend_from_slice(&(v as f32).to_le_bytes());
                            }
                            Some(bytes)
                        }
                        _ => None,
                    })
                    .collect()
            };

            for bytes in frames {
                if on_frame.send(tauri::ipc::Response::new(bytes)).is_err() {
                    return;
                }
            }
        }
    });

    *guard = Some(handle);
    Ok(())
}

#[tauri::command]
fn stop_spectrum_stream(state: State<'_, MobileState>) -> Result<(), String> {
    if let Ok(core) = state.core.lock() {
        core.run_manager.stop_acquisition_all();
    }
    let mut guard = state
        .stream_task
        .lock()
        .map_err(|_| "failed to lock stream state".to_string())?;

    if let Some(existing) = guard.take() {
        existing.abort();
    }
    Ok(())
}

/// Parses an HTTP `Range: bytes=start-end` header into inclusive `(start, end)` bounds.
fn parse_byte_range(range_header: &str, total_len: usize) -> Option<(usize, usize)> {
    let spec = range_header.strip_prefix("bytes=")?;
    let first_range = spec.split(',').next()?.trim();
    let (start_str, end_str) = first_range.split_once('-')?;

    if total_len == 0 {
        return None;
    }

    if start_str.is_empty() {
        let suffix: usize = end_str.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total_len.saturating_sub(suffix);
        return Some((start, total_len - 1));
    }

    let start: usize = start_str.parse().ok()?;
    if start >= total_len {
        return None;
    }
    let end = if end_str.is_empty() {
        total_len - 1
    } else {
        end_str.parse::<usize>().ok()?.min(total_len - 1)
    };

    if end < start {
        return None;
    }
    Some((start, end))
}

/// Custom URI scheme handler for `pmtiles-local://` with HTTP Range (`206 Partial Content`)
/// scaffolding for offline MapLibre GL JS PMTiles archives.
fn handle_pmtiles_request(request: tauri::http::Request<Vec<u8>>) -> Response<Vec<u8>> {
    let path = request.uri().path().trim_start_matches('/');

    if path.is_empty() {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .body(b"pmtiles-local: specify an archive path".to_vec())
            .unwrap();
    }

    let stub_payload = b"PMTiles\x03luracs-local-scaffold".to_vec();
    let total_len = stub_payload.len();

    if let Some(range_val) = request
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
    {
        match parse_byte_range(range_val, total_len) {
            Some((start, end)) => {
                let slice = stub_payload[start..=end].to_vec();
                return Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_TYPE, "application/octet-stream")
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{total_len}"),
                    )
                    .header(header::CONTENT_LENGTH, slice.len().to_string())
                    .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                    .body(slice)
                    .unwrap();
            }
            None => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{total_len}"))
                    .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                    .body(Vec::new())
                    .unwrap();
            }
        }
    }

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, total_len.to_string())
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(stub_payload)
        .unwrap()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    drop(rustls::crypto::ring::default_provider().install_default());

    tauri::Builder::default()
        .plugin(tauri_plugin_luracs_android::init())
        .setup(|app| {
            if let Ok(app_data_dir) = app.path().app_data_dir() {
                luracs_core::settings::set_app_data_root(app_data_dir);
            }
            #[cfg(target_os = "android")]
            {
                register_android_usb_bridge(app.handle());
                register_android_ble_bridge(app.handle());
            }
            let core = build_app_core()?;
            app.manage(MobileState {
                core: Arc::new(Mutex::new(core)),
                stream_task: Mutex::new(None),
                gps_task: Mutex::new(None),
            });
            Ok(())
        })
        .register_uri_scheme_protocol("pmtiles-local", |_ctx, request| {
            handle_pmtiles_request(request)
        })
        .invoke_handler(tauri::generate_handler![
            get_app_info,
            ping_kotlin_bridge,
            list_usb_devices,
            test_usb_fd_handoff,
            scan_ble_devices,
            start_foreground_service,
            stop_foreground_service,
            start_gps,
            stop_gps,
            get_latest_gps_fix,
            start_spectrum_stream,
            stop_spectrum_stream,
        ])
        .run(tauri::generate_context!())
        .expect("error while running LuRaCs mobile application");
}

//! Android BLE GATT backend bridging `luracs_clients::link::ble::BleBackend`
//! to `tauri-plugin-luracs-android` over blocking JNI calls.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use luracs_clients::link::LinkError;
use luracs_clients::link::ble::{
    BleBackend, BleConnected, BleDeviceInfo, BlePeripheralHandle, register_ble_backend,
};
use tauri::AppHandle;
use tauri_plugin_luracs_android::{ConnectBleRequest, LuracsAndroidExt};
use tokio::sync::{mpsc, watch};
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

        // NOTE: Poll Kotlin's GATT notification queue in 250 ms blocking slices off the async
        // worker pool so disconnects are observed promptly without starving Tokio threads.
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

    async fn scan(
        &self,
        duration: Duration,
        _cancel: watch::Receiver<bool>,
    ) -> Result<Vec<BleDeviceInfo>, String> {
        let app = self.app.clone();
        // NOTE: Clamp scan window to 0.5–15 s to stay within Android's BLE scan rate-limit window.
        let ms = duration.as_millis().clamp(500, 15_000) as u64;
        let devices = tokio::task::spawn_blocking(move || {
            app.luracs_android()
                .scan_ble_devices(ms)
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("Android BLE scan task failed: {e}"))??;

        Ok(devices
            .into_iter()
            .map(|d| BleDeviceInfo {
                name: d.name,
                address: d.address,
                rssi: d.rssi,
            })
            .collect())
    }
}

pub fn register_ble_bridge(app: &AppHandle) {
    register_ble_backend(Arc::new(KotlinBleBackend { app: app.clone() }));
}

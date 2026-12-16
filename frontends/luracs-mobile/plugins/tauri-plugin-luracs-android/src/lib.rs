//! Tauri v2 Android native bridge plugin for `LuRaCs`.
//!
//! Bridges the Rust backend to the Kotlin `LuracsAndroidPlugin` over Tauri's
//! mobile plugin channel, exposing Android-only platform capabilities:
//! - USB Host device enumeration and file-descriptor handoff for USB detectors
//! - Bluetooth Low Energy (BLE) scanning and GATT characteristic I/O
//! - Foreground service notifications for uninterrupted background acquisition
//! - Native Android GPS location fixes
//! - Storage Access Framework (SAF) file import, export, and system sharing
//! - Pending cold-start file-open and USB attachment event draining
//!
//! Primary entry points are [`init`] to register the plugin with Tauri,
//! [`LuracsAndroidExt`] to retrieve the [`LuracsAndroid`] handle from any
//! [`tauri::Manager`], and the wire models re-exported at the crate root.
//! On non-mobile desktop targets, [`LuracsAndroid`] compiles to a stub that
//! returns empty collections or [`Error::UnsupportedPlatform`].
//!
//! # Examples
//!
//! ```no_run
//! tauri::Builder::default()
//!     .plugin(tauri_plugin_luracs_android::init());
//! ```

use tauri::{
    Manager, Runtime,
    plugin::{Builder, TauriPlugin},
};

pub use error::{Error, Result};
pub use models::{
    AndroidGpsFix, BleDeviceSummary, BleNotificationRead, ConnectBleRequest, ConnectedBleGatt,
    CopiedFileResult, ImportedSafFile, OpenUsbFdRequest, OpenedUsbFd, PendingPlatformEvents,
    PickedFileInfo, SavedFileResult, ShareFilesResult, UsbAttachmentEvent, UsbDeviceSummary,
};

#[cfg(desktop)]
mod desktop;
#[cfg(mobile)]
mod mobile;

mod error;
mod models;

#[cfg(desktop)]
pub use desktop::LuracsAndroid;
#[cfg(mobile)]
pub use mobile::LuracsAndroid;

/// Provides access to [`LuracsAndroid`] from [`tauri::App`], [`tauri::AppHandle`], and [`tauri::Window`].
pub trait LuracsAndroidExt<R: Runtime> {
    /// Returns a reference to the managed [`LuracsAndroid`] plugin handle.
    fn luracs_android(&self) -> &LuracsAndroid<R>;
}

impl<R: Runtime, T: Manager<R>> LuracsAndroidExt<R> for T {
    fn luracs_android(&self) -> &LuracsAndroid<R> {
        self.state::<LuracsAndroid<R>>().inner()
    }
}

/// Initializes and registers the `luracs-android` Tauri plugin.
pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("luracs-android")
        .setup(|app, api| {
            #[cfg(mobile)]
            let luracs_android = mobile::init(app, api)?;
            #[cfg(desktop)]
            let luracs_android = desktop::init(app, api)?;
            app.manage(luracs_android);
            Ok(())
        })
        .build()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::models::{
        CloseUsbFdRequest, CloseUsbFdResponse, CopyContentUriRequest, DisconnectBleRequest,
        DisconnectBleResponse, ExportFileToSafRequest, ForegroundServiceRequest,
        ForegroundServiceResponse, GpsActiveResponse, LatestGpsFixResponse, ListUsbDevicesResponse,
        PickFileRequest, PickMultipleFilesRequest, PickMultipleFilesResponse, PingRequest,
        PingResponse, ReadBleRequest, SaveFileWithSafRequest, ScanBleRequest, ScanBleResponse,
        ShareFilesRequest, StartGpsRequest, WriteBleRequest,
    };

    #[test]
    fn export_file_to_saf_request_and_saved_file_result_serde() {
        let req = ExportFileToSafRequest {
            src_path: "/data/user/0/com.luracs.mobile/cache/export.zip".to_string(),
            suggested_name: "export.zip".to_string(),
            mime_type: "application/zip".to_string(),
        };
        let val = serde_json::to_value(&req).expect("serialize ExportFileToSafRequest");
        assert_eq!(
            val,
            json!({
                "srcPath": "/data/user/0/com.luracs.mobile/cache/export.zip",
                "suggestedName": "export.zip",
                "mimeType": "application/zip"
            })
        );

        let kotlin_json = json!({
            "uri": "content://com.android.externalstorage.documents/document/primary%3ADownload%2Fexport.zip",
            "display_name": "export.zip",
            "bytes_written": 262_144_u64
        });
        let saved: SavedFileResult =
            serde_json::from_value(kotlin_json).expect("deserialize SavedFileResult snake_case");
        assert_eq!(saved.display_name, "export.zip");
        assert_eq!(saved.bytes_written, 262_144);

        let camel_json = json!({
            "uri": "content://com.android.providers.downloads.documents/document/42",
            "displayName": "report.xlsx",
            "bytesWritten": 8192_u64
        });
        let saved_camel: SavedFileResult =
            serde_json::from_value(camel_json).expect("deserialize SavedFileResult camelCase");
        assert_eq!(saved_camel.display_name, "report.xlsx");
        assert_eq!(saved_camel.bytes_written, 8192);
    }

    #[test]
    fn pick_multiple_files_request_and_imported_saf_file_serde() {
        let req = PickMultipleFilesRequest {
            mime_types: vec![
                "application/xml".to_string(),
                "application/octet-stream".to_string(),
            ],
        };
        let req_val = serde_json::to_value(&req).expect("serialize PickMultipleFilesRequest");
        assert_eq!(
            req_val,
            json!({
                "mimeTypes": ["application/xml", "application/octet-stream"]
            })
        );

        let kotlin_resp = json!({
            "files": [
                {
                    "uri": "content://com.android.providers.downloads.documents/document/101",
                    "displayName": "sample.n42",
                    "localPath": "/data/user/0/com.luracs.mobile/cache/saf_imports/sample.n42",
                    "sizeBytes": 16_384_u64,
                    "mimeType": "application/xml"
                },
                {
                    "uri": "content://com.android.providers.downloads.documents/document/102",
                    "displayName": "sample.n42",
                    "localPath": "/data/user/0/com.luracs.mobile/cache/saf_imports/sample_1.n42",
                    "sizeBytes": 4_096_u64,
                    "mimeType": null
                }
            ]
        });

        let parsed: PickMultipleFilesResponse = serde_json::from_value(kotlin_resp.clone())
            .expect("deserialize PickMultipleFilesResponse");
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].display_name, "sample.n42");
        assert_eq!(
            parsed.files[0].local_path,
            "/data/user/0/com.luracs.mobile/cache/saf_imports/sample.n42"
        );
        assert_eq!(parsed.files[0].size_bytes, 16_384);
        assert_eq!(
            parsed.files[0].mime_type.as_deref(),
            Some("application/xml")
        );
        assert_eq!(
            parsed.files[1].local_path,
            "/data/user/0/com.luracs.mobile/cache/saf_imports/sample_1.n42"
        );
        assert_eq!(parsed.files[1].mime_type, None);

        let round_trip =
            serde_json::to_value(&parsed).expect("re-serialize PickMultipleFilesResponse");
        assert_eq!(round_trip, kotlin_resp);
    }

    #[test]
    fn share_files_request_and_result_serde() {
        let req = ShareFilesRequest {
            paths: vec![
                "/data/user/0/com.luracs.mobile/cache/spectrum.n42".to_string(),
                "/data/user/0/com.luracs.mobile/cache/summary.csv".to_string(),
            ],
            mime_type: "*/*".to_string(),
            title: "Share LuRaCs Spectra".to_string(),
        };
        let req_val = serde_json::to_value(&req).expect("serialize ShareFilesRequest");
        assert_eq!(
            req_val,
            json!({
                "paths": [
                    "/data/user/0/com.luracs.mobile/cache/spectrum.n42",
                    "/data/user/0/com.luracs.mobile/cache/summary.csv"
                ],
                "mimeType": "*/*",
                "title": "Share LuRaCs Spectra"
            })
        );

        let kotlin_res = json!({ "shared": true });
        let parsed: ShareFilesResult =
            serde_json::from_value(kotlin_res.clone()).expect("deserialize ShareFilesResult");
        assert!(parsed.shared);
        assert_eq!(
            serde_json::to_value(parsed).expect("serialize ShareFilesResult"),
            kotlin_res
        );
    }

    #[test]
    fn pending_platform_events_and_usb_attachment_serde() {
        let empty = PendingPlatformEvents::default();
        assert!(empty.opened_files.is_empty());
        assert!(empty.usb_events.is_empty());
        assert_eq!(
            serde_json::to_value(&empty).expect("serialize default PendingPlatformEvents"),
            json!({
                "openedFiles": [],
                "usbEvents": []
            })
        );

        let kotlin_payload = json!({
            "openedFiles": [
                {
                    "uri": "content://media/external/file/999",
                    "displayName": "cold_start.spe",
                    "localPath": "/data/user/0/com.luracs.mobile/cache/intent_imports/cold_start.spe",
                    "sizeBytes": 32_768_u64,
                    "mimeType": "application/octet-stream"
                }
            ],
            "usbEvents": [
                {
                    "attached": true,
                    "vendorId": 0x0483_u16,
                    "productId": 0xA123_u16,
                    "deviceName": "/dev/bus/usb/001/002",
                    "productName": "RadiaCode-103",
                    "isSupportedDetector": true
                },
                {
                    "attached": false,
                    "vendorId": 0x0A2D_u16,
                    "productId": 0x0100_u16,
                    "deviceName": "/dev/bus/usb/001/003",
                    "productName": null,
                    "isSupportedDetector": true
                }
            ]
        });

        let decoded: PendingPlatformEvents = serde_json::from_value(kotlin_payload.clone())
            .expect("deserialize PendingPlatformEvents");
        assert_eq!(decoded.opened_files.len(), 1);
        assert_eq!(decoded.opened_files[0].display_name, "cold_start.spe");
        assert_eq!(decoded.usb_events.len(), 2);
        assert!(decoded.usb_events[0].attached);
        assert_eq!(decoded.usb_events[0].vendor_id, 0x0483);
        assert_eq!(decoded.usb_events[0].product_id, 0xA123);
        assert_eq!(
            decoded.usb_events[0].product_name.as_deref(),
            Some("RadiaCode-103")
        );
        assert!(decoded.usb_events[0].is_supported_detector);
        assert!(!decoded.usb_events[1].attached);
        assert_eq!(decoded.usb_events[1].vendor_id, 0x0A2D);
        assert_eq!(decoded.usb_events[1].product_name, None);
        assert!(decoded.usb_events[1].is_supported_detector);

        let reencoded = serde_json::to_value(&decoded).expect("re-serialize PendingPlatformEvents");
        assert_eq!(reencoded, kotlin_payload);
    }

    #[test]
    fn existing_wire_structs_serde_alignment() {
        let ping_req = serde_json::to_value(PingRequest {
            value: "abc".to_string(),
        })
        .expect("PingRequest");
        assert_eq!(ping_req, json!({ "value": "abc" }));
        let ping_res: PingResponse =
            serde_json::from_value(json!({ "value": "kotlin-pong: abc" })).expect("PingResponse");
        assert_eq!(ping_res.value, "kotlin-pong: abc");

        let pick_req = serde_json::to_value(PickFileRequest {
            mime_type: "*/*".to_string(),
        })
        .expect("PickFileRequest");
        assert_eq!(pick_req, json!({ "mime_type": "*/*" }));

        let copy_req = serde_json::to_value(CopyContentUriRequest {
            uri: "content://doc/1".to_string(),
            dest_path: "/tmp/out.bin".to_string(),
        })
        .expect("CopyContentUriRequest");
        assert_eq!(
            copy_req,
            json!({ "uri": "content://doc/1", "dest_path": "/tmp/out.bin" })
        );

        let copied: CopiedFileResult = serde_json::from_value(json!({
            "dest_path": "/tmp/out.bin",
            "bytes_copied": 512_u64
        }))
        .expect("CopiedFileResult");
        assert_eq!(copied.bytes_copied, 512);

        let usb_list: ListUsbDevicesResponse = serde_json::from_value(json!({
            "devices": [{
                "device_name": "/dev/bus/usb/001/002",
                "vendor_id": 0x0483_u16,
                "product_id": 0xA123_u16,
                "product_name": "RadiaCode"
            }]
        }))
        .expect("ListUsbDevicesResponse");
        assert_eq!(usb_list.devices.len(), 1);

        let close_usb_req =
            serde_json::to_value(CloseUsbFdRequest { fd: 9 }).expect("CloseUsbFdRequest");
        assert_eq!(close_usb_req, json!({ "fd": 9 }));
        let close_usb_res: CloseUsbFdResponse =
            serde_json::from_value(json!({ "closed": true })).expect("CloseUsbFdResponse");
        assert!(close_usb_res.closed);

        let scan_ble_req =
            serde_json::to_value(ScanBleRequest { duration_ms: 2500 }).expect("ScanBleRequest");
        assert_eq!(scan_ble_req, json!({ "duration_ms": 2500 }));
        let scan_ble_res: ScanBleResponse = serde_json::from_value(json!({
            "devices": [{ "name": "RadiaCode-103", "address": "AA:BB:CC:DD:EE:FF", "rssi": -62 }]
        }))
        .expect("ScanBleResponse");
        assert_eq!(scan_ble_res.devices.len(), 1);

        let write_ble_req = serde_json::to_value(WriteBleRequest {
            connection_id: 1,
            data: vec![0x01, 0x02],
        })
        .expect("WriteBleRequest");
        assert_eq!(write_ble_req, json!({ "connection_id": 1, "data": [1, 2] }));

        let read_ble_req = serde_json::to_value(ReadBleRequest {
            connection_id: 1,
            timeout_ms: 250,
        })
        .expect("ReadBleRequest");
        assert_eq!(
            read_ble_req,
            json!({ "connection_id": 1, "timeout_ms": 250 })
        );

        let disc_ble_req = serde_json::to_value(DisconnectBleRequest { connection_id: 1 })
            .expect("DisconnectBleRequest");
        assert_eq!(disc_ble_req, json!({ "connection_id": 1 }));
        let disc_ble_res: DisconnectBleResponse =
            serde_json::from_value(json!({ "disconnected": true })).expect("DisconnectBleResponse");
        assert!(disc_ble_res.disconnected);

        let save_req = serde_json::to_value(SaveFileWithSafRequest {
            suggested_name: "a.json".to_string(),
            mime_type: "application/json".to_string(),
            content: "{}".to_string(),
        })
        .expect("SaveFileWithSafRequest");
        assert_eq!(
            save_req,
            json!({
                "suggested_name": "a.json",
                "mime_type": "application/json",
                "content": "{}"
            })
        );

        let fgs_req = serde_json::to_value(ForegroundServiceRequest {
            title: "Acquiring".to_string(),
            text: "Active".to_string(),
        })
        .expect("ForegroundServiceRequest");
        assert_eq!(fgs_req, json!({ "title": "Acquiring", "text": "Active" }));
        let fgs_res: ForegroundServiceResponse =
            serde_json::from_value(json!({ "running": true })).expect("ForegroundServiceResponse");
        assert!(fgs_res.running);

        let gps_req = serde_json::to_value(StartGpsRequest {
            min_time_ms: 1000,
            min_distance_m: 0.0,
        })
        .expect("StartGpsRequest");
        assert_eq!(
            gps_req,
            json!({ "min_time_ms": 1000, "min_distance_m": 0.0 })
        );
        let gps_active: GpsActiveResponse =
            serde_json::from_value(json!({ "active": true })).expect("GpsActiveResponse");
        assert!(gps_active.active);
        let gps_fix: LatestGpsFixResponse =
            serde_json::from_value(json!({ "fix": null })).expect("LatestGpsFixResponse");
        assert!(gps_fix.fix.is_none());
    }

    #[cfg(desktop)]
    #[test]
    fn desktop_stub_behavior_matches_contract() {
        let stub = desktop::LuracsAndroid::<tauri::Wry>::stub_for_test();

        assert_eq!(
            stub.ping("probe".to_string()).expect("desktop ping"),
            "desktop-stub: probe"
        );
        assert!(stub.list_usb_devices().expect("usb list").is_empty());
        assert!(stub.scan_ble_devices(500).expect("ble scan").is_empty());
        assert!(stub.get_latest_gps_fix().expect("gps fix").is_none());

        let events = stub
            .drain_pending_events()
            .expect("desktop drain_pending_events returns empty default");
        assert_eq!(events, PendingPlatformEvents::default());

        assert!(matches!(
            stub.export_file_to_saf(
                "/tmp/sample.zip".to_string(),
                "sample.zip".to_string(),
                "application/zip".to_string()
            ),
            Err(Error::UnsupportedPlatform)
        ));
        assert!(matches!(
            stub.pick_multiple_files(vec!["*/*".to_string()]),
            Err(Error::UnsupportedPlatform)
        ));
        assert!(matches!(
            stub.share_files(
                vec!["/tmp/sample.zip".to_string()],
                "application/zip".to_string(),
                "Share".to_string()
            ),
            Err(Error::UnsupportedPlatform)
        ));
    }
}

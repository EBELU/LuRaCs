# `tauri-plugin-luracs-android` — Subsystem Architecture

Native Android plugin bridging Rust (`luracs-mobile` + `luracs-clients`) to Android OS hardware and storage APIs over Tauri's request/response JNI/JSON bridge.

```mermaid
flowchart TD
    subgraph RUST["Rust Plugin Crate (tauri-plugin-luracs-android/src/)"]
        RLIB["lib.rs (init · LuracsAndroidExt::luracs_android · error.rs)"]
        RMOB["mobile.rs (register_android_plugin · 22 run_mobile_plugin calls)"]
        RDESK["desktop.rs (UnsupportedPlatform stubs)"]
        RMOD["models/ (ble · usb · gps · saf · service · events serde wire structs)"]
    end

    subgraph KOTLIN["Android Kotlin Plugin (com.luracs.android.plugin)"]
        PLUG["LuracsAndroidPlugin.kt (@TauriPlugin · 22 @Command handlers · USB BroadcastReceiver · VIEW/SEND Intent staging · ConcurrentLinkedQueue)"]
        HOST["PluginHost.kt (PluginHost interface · PermissionCallbackId · ActivityCallbackId)"]
        C_USB["usb/UsbController.kt (UsbManager · permission · open raw fd without claiming · close fd)"]
        C_BLE["ble/BleController.kt + BleModels.kt (BLE scan · GATT connect MTU 512 + CCCD · write · LinkedBlockingQueue notify · disconnect)"]
        C_GPS["gps/GpsController.kt (LocationManager GPS/NETWORK · cached Location fix)"]
        C_FGS["service/ForegroundServiceController.kt -> LuracsAcquisitionService.kt (partial WakeLock · persistent notification)"]
        C_SAF["saf/SafController.kt + LuracsFileProvider.kt (SAF pick/save/export · content:// copy · ACTION_SEND share sheet)"]
    end

    subgraph CALLERS["luracs-mobile Rust Consumers"]
        MB_BLE["android/ble.rs (KotlinBleBackend -> luracs_clients::register_ble_backend)"]
        MB_USB["android/usb.rs (UsbFdOpener + KotlinUsbCloseGuard -> luracs_clients::register_usb_fd_opener)"]
        MB_ST["state.rs (20 Hz ticker: drainPendingEvents · getLatestGpsFix · FGS updates)"]
        MB_CMD["commands/{devices,service,storage,mod}.rs (SAF pick/export/share · FGS · GPS)"]
    end

    MB_BLE --> RLIB
    MB_USB --> RLIB
    MB_ST --> RLIB
    MB_CMD --> RLIB

    RLIB --> RMOB
    RLIB --> RDESK
    RMOB --> RMOD
    RMOB -- "JNI / JSON request-response" --> PLUG

    PLUG --> HOST
    PLUG --> C_USB
    PLUG --> C_BLE
    PLUG --> C_GPS
    PLUG --> C_FGS
    PLUG --> C_SAF
```

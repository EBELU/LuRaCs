# End-to-End Flow: Mobile Startup, 20 Hz Streaming & Android Hardware Bridge

Traces `luracs-mobile` from Android app launch through the 20 Hz `MobileState` ticker, Tier-1 binary frames, Tier-2 coalesced events, and Kotlin BLE/USB/FGS/SAF bridges.

```mermaid
sequenceDiagram
    participant SV as Svelte 5 UI & 9 Stores
    participant BR as TS Bridge (runtime.ts · codec.ts)
    participant TR as Tauri 2 Rust (lib.rs · state.rs · commands/)
    participant CORE as AppCore (luracs-core + luracs-clients)
    participant KT as LuracsAndroidPlugin (Kotlin)

    Note over SV,KT: 1. Startup & Bridge Registration
    TR->>KT: register_android_plugin("LuracsAndroidPlugin")
    TR->>CORE: android::register_bridges (register_ble_backend + register_usb_fd_opener)
    TR->>TR: Mount MobileState + register pmtiles-local:// + start 20 Hz ticker (50 ms)
    SV->>BR: initMobileApp() -> getBootstrapSnapshot() (retries until MobileState ready)
    BR->>TR: IPC invoke get_bootstrap_snapshot
    TR-->>SV: BootstrapSnapshotDto -> hydrate 9 Svelte stores
    SV->>TR: subscribe_core_events + subscribe_spectrum_frames + subscribe_spectrogram_frames

    Note over SV,KT: 2. 20 Hz Background Ticker & Android Polling
    loop Every 50 ms (20 Hz)
        TR->>KT: drainPendingEvents() (SAF intent imports · USB attach/detach)
        opt Every 5th tick (250 ms) when Android GPS active
            TR->>KT: getLatestGpsFix()
            TR->>CORE: AppCommand::PushExternalGpsData
        end
        TR->>CORE: AppCore::step_with_commands()
        CORE-->>TR: Vec of AppEvent
        TR-->>BR: Tier-1: Binary LE frames (frames.rs -> codec.ts -> Canvas plots)
        TR-->>BR: Tier-2: Coalesced CoreEventBatchDto -> update Svelte stores
        opt Every 1000 ms while acquiring
            TR->>KT: updateForegroundNotification (CPS / dose / WakeLock alive)
        end
    end

    Note over SV,KT: 3. Android BLE / USB Hardware I/O & LAN Discovery
    CORE->>KT: KotlinBleBackend (scanBleDevices · connectBleGatt · write · readBleNotification)
    CORE->>KT: UsbFdOpener -> open_usb_device (openUsbDeviceFd to dup raw fd -> nusb::Device::from_fd -> from_device(..., close_guard) or UsbLink)
    SV->>TR: discover_digibase_e (UDP LAN broadcast) -> connect_network_device (DigiBaseE / DetectiveX / Identifinder400)

    Note over SV,KT: 4. SAF File Import / Export / Share
    SV->>TR: Import / Export / Share command
    TR->>KT: pickFile / saveFileWithSaf / exportFileToSaf / shareFiles (LuracsFileProvider)
    KT-->>TR: Cached file path(s) -> AppCommand::ImportPaths or SAF delivery
```

# `luracs-mobile` — Subsystem Architecture

Android/mobile frontend built with Svelte 5 (TypeScript), Tauri 2 (Rust), and a native Android Kotlin plugin (`tauri-plugin-luracs-android`) for BLE GATT, USB host FDs, Foreground Service, SAF, and GPS.

```mermaid
flowchart TD
    subgraph UI["Svelte 5 UI (src/ · src/lib/)"]
        SCREENS["Screens (src/lib/screens/): spectrum (SNIP/arPLS Continuum) · spectrogram · measure · map (2D GP Kriging & 1σ Uncertainty) · library"]
        ROUTES["Routes (src/lib/routes/): CalibrationView · ConnectionsSheet · DeviceSettingsPanel (version-aware settings polling · Action & 2-step power_off) · DocsView · SettingsView · SystemLogView"]
        PLOTS["Plots (src/lib/plots/): SpectrumCanvasPlot (stepMidPath) · WaterfallCanvas · StripChart · RoiMiniPlot"]
        COMP["Shared UI (src/lib/ui/): AppHeader · BottomNav · BottomSheet · ConfirmSheet · HistogramLutBar · NumericStepper"]
    end

    subgraph STORES["Reactive Stores & Bridge (src/lib/stores/ · src/lib/bridge/)"]
        ST["9 Svelte 5 Stores: app · devices · spectra · rois · spectrogram · measure · map · nuclides · library"]
        BR["Bridge (index.ts · runtime.ts · codec.ts · types.ts · switches Tauri vs Mock across 17 domain bridges)"]
    end

    subgraph TAURI["Tauri 2 Rust Backend (src-tauri/src/)"]
        LIB["lib.rs (setup · rustls · pmtiles-local:// URI scheme · MobileState mount · RunEvent::Exit shutdown)"]
        STATE["state.rs (MobileState: Mutex(AppCore) · 20 Hz ticker · Tier-1 binary frames · Tier-2 coalesced CoreEventBatchDto · FGS throttle)"]
        DTO["dto.rs + frames.rs (JSON DTOs incl. Action setting & DiscoveredDigiBaseEDto · binary LE spectrum/waterfall frames)"]
        PMT["pmtiles.rs + resources.rs (offline map tiles · bundled resources)"]
        CMDS["IPC Commands (commands/): system · devices (discover_digibase_e · UsbDeviceKind::DetectiveX & NetworkDeviceKind::DigiBaseE parsing) · service · stream · spectra · spectrogram · storage"]
    end

    subgraph ANDROID["Android Native Bridge (src-tauri/src/android/ + Kotlin Plugin)"]
        ABLE["android/ble.rs (KotlinBleBackend -> register_ble_backend)"]
        AUSB["android/usb.rs (UsbFdOpener + KotlinUsbCloseGuard -> register_usb_fd_opener -> open_usb_device -> from_device(..., close_guard) / UsbLink)"]
        KT["tauri-plugin-luracs-android (Kotlin: BLE GATT · USB Host FD · Foreground Service · Android GPS · SAF · Share Sheet)"]
    end

    CORE["crates/luracs-core (AppCore) + crates/luracs-clients"]

    SCREENS --> ST
    ROUTES --> ST
    PLOTS --> ST
    COMP --> SCREENS
    COMP --> ROUTES

    ST <--> BR
    BR -- "Tauri invoke" --> CMDS
    STATE -- "Tier-1 binary frames + Tier-2 CoreEventBatchDto" --> BR

    LIB --> STATE
    LIB --> PMT
    CMDS --> STATE
    CMDS --> DTO
    STATE --> DTO
    STATE --> CORE

    LIB --> ABLE
    LIB --> AUSB
    ABLE <--> KT
    AUSB <--> KT
    STATE <--> KT
    ABLE --> CORE
    AUSB --> CORE
```

# LuRaCs — Complete System Architecture Map

Every crate, manager, pipeline, hardware driver, and frontend in the LuRaCs workspace, graphed end-to-end.

## Per-Crate Subsystem Maps

| Crate / Frontend | Subsystem Map |
|---|---|
| `crates/luracs-domain` | [luracs-domain.md](architecture/luracs-domain.md) — Spectrum, ROI, Instrument, Nuclide, Quantity, Reports |
| `crates/luracs-numerics` | [luracs-numerics.md](architecture/luracs-numerics.md) — Peak Detection, Fitting (`rslmfit`), Calibration, Deconvolution, Filters |
| `crates/luracs-io` | [luracs-io.md](architecture/luracs-io.md) — N42/SPE/TKA/SQLite Parsers, N42/CSV/XLSX/ZIP Writers, Library Persistence (`craft-atomic`, `craft-naming`, `craft-zip`, `craft-csv`, `craft-xml`) |
| `crates/luracs-clients` | [luracs-clients.md](architecture/luracs-clients.md) — `usb_scan`, `serial_scan`, Links (`HttpLink`, `open_usb_device`), `OrtecLifecycleLink`, `CancelToken`, `DeviceRunner`, 6 Drivers (`ConnectionType::Serial` / USB / BLE / Network), GPS (`tokio-serial`), Mocks |
| `crates/luracs-core` | [luracs-core.md](architecture/luracs-core.md) — `AppCore`, `EventDispatcher`, 7 Managers, Unified 68-Command `CommandRegistry`, `craft-keymap` Engine, `craft-settings` (`config.toml`), `craft-theme` / `craft-theme-store`, `craft-platform`, `Logging` |
| `vendor/ortec` | [vendor/ortec/docs/architecture.md](../vendor/ortec/docs/architecture.md) — Vendored `#![forbid(unsafe_code)]` ORTEC Driver Subtree: `digidart_rs` ([crate-map.md](../vendor/ortec/docs/architecture/crate-map.md)), `digibase_rs` ([digibase-crate-map.md](../vendor/ortec/docs/architecture/digibase-crate-map.md)), `detective_x_rs` ([detective-x-crate-map.md](../vendor/ortec/docs/architecture/detective-x-crate-map.md)) |
| `frontends/luracs-egui*` | [luracs-egui.md](architecture/luracs-egui.md) — 6-Crate Craft Desktop Workbench (`luracs-egui-kit` foundation · parallel `luracs-egui-{screens,tabs,tools,dialogs}` · `luracs-egui` shell · 20 Panels · `layouts.json` v3 on `craft-behavior` + `craft-ui-*` · `craft-theme-editor` · `craft-dialogs` · `craft-menu` · `craft-color-ui` · `craft-window` · `craft-quit` · `craft-keymap` `egui` dispatch) |
| `frontends/luracs-mobile` | [luracs-mobile.md](architecture/luracs-mobile.md) — Svelte 5 UI & 9 Stores, TS Bridge, Tauri 2 Rust Backend, Android Kotlin Plugin |
| `frontends/luracs-mobile/plugins/tauri-plugin-luracs-android` | [tauri-plugin-luracs-android.md](architecture/tauri-plugin-luracs-android.md) — Kotlin BLE GATT, USB Host FD, Foreground Service, GPS, SAF & Rust JNI Bridge |
| `src/main.rs` & `frontends/luracs-headless` | [luracs-headless-and-cli.md](architecture/luracs-headless-and-cli.md) — CLI Bootstrap, REPL, `ScriptEngine` |

## End-to-End Runtime Execution Flows

| Workflow | Flow Diagram |
|---|---|
| **Live Hardware Clients** | [live-hardware-clients.md](architecture/flows/live-hardware-clients.md) — Connect, Poll/Push, Commands, 3-Strike Tolerance, Reconnect & Bounded Shutdown |
| **File Import → Analysis → Export** | [file-import-analysis-export.md](architecture/flows/file-import-analysis-export.md) — Parsers, Indexing, Peak Search, ROI Fitting (`rslmfit`), Calibration, Deconvolution & Export |
| **Spectrogram & Offline Map** | [spectrogram-and-map.md](architecture/flows/spectrogram-and-map.md) — Live Telemetry + GPS → SQLite & Rolling Deque → Waterfall/LUT & PMTiles Map → ROI Extraction |
| **Mobile 20 Hz Streaming & Android** | [mobile-streaming-and-android.md](architecture/flows/mobile-streaming-and-android.md) — Bootstrap, 20 Hz Ticker, Tier-1 Binary Frames, Tier-2 Coalesced Events, Kotlin BLE/USB/FGS/SAF |
| **Unified Paths, Settings & Resources** | [settings-persistence-and-resources.md](architecture/flows/settings-persistence-and-resources.md) — `.config/luracs`, Bundled `resources/` & `scripts/`, Startup Indexing, Live `PollConfig` & Font Sync |

---

## 1. Whole-Workspace Crate & Dependency Graph

```mermaid
flowchart TD
    BIN["LuRaCs Binary (src/main.rs · clap CLI)"]

    subgraph FRONTENDS["Frontends"]
        EGUI["frontends/luracs-egui* (6-Crate Desktop DAG: kit -> screens/tabs/tools/dialogs -> luracs-egui shell · eframe/wgpu · Craft DockWorkspace · rsplot · walkers)"]
        HEADLESS["frontends/luracs-headless (CLI REPL · CommandRegistry · Script Engine)"]
        MOBILE["frontends/luracs-mobile (Svelte 5 + Tauri 2 + Android Kotlin Plugin)"]
    end

    subgraph CORE_CRATES["Core Workspace Crates"]
        CORE["crates/luracs-core (AppCore · EventDispatcher · 7 Managers · CommandRegistry · craft-keymap · craft-settings · craft-theme)"]
        CLIENTS["crates/luracs-clients (DeviceRunner · 6 Drivers · USB/BLE/Network/Serial · Links · OrtecLifecycleLink · GPS tokio-serial · usb_scan · serial_scan)"]
        IO["crates/luracs-io (N42 · SPE · TKA · SQLite · CSV · XLSX · ZIP · craft-atomic/xml/zip/csv/naming)"]
        DOMAIN["crates/luracs-domain (Spectrum · ROI · Instrument · Nuclide · Quantity)"]
        NUM["crates/luracs-numerics (Peak Search · Fitting · Continuum Baselines · Calibration · Spatial Kriging · Deconv · Filters)"]
    end

    subgraph EXT["Key External Engines & craft-libs"]
        CRAFT_CORE["craft-libs Core (craft-atomic · craft-naming · craft-zip · craft-csv · craft-xml · craft-settings · craft-keymap · craft-theme · craft-theme-store · craft-platform)"]
        CRAFT_UI["craft-libs UI (craft-behavior · craft-ui-contract/widgets/panels/patterns/shell · craft-dialogs · craft-menu · craft-color-ui · craft-theme-editor · craft-window · craft-quit)"]
        IRIDIUM["iridium (Nuclide & Emission DB)"]
        RSLMFIT["rslmfit 0.4 (LM / TRF / Poisson W-stat / ODR / REML P-splines / SNIP & arPLS / 2D GP Kriging)"]
        ORTEC["vendor/ortec (digidart · digibase · detective_x — USB/Ethernet/HTTP/RS-232 ORTEC MCA Drivers)"]
        RSPLOT["rsplot + walkers (GPU Plots & Offline PMTiles Maps)"]
    end

    BIN --> EGUI
    BIN --> HEADLESS
    BIN --> CORE

    EGUI --> CRAFT_UI
    EGUI --> CORE
    EGUI --> CLIENTS
    EGUI --> IO
    EGUI --> DOMAIN
    EGUI --> NUM
    EGUI --> RSPLOT

    CORE --> CRAFT_CORE
    IO --> CRAFT_CORE

    HEADLESS --> CORE
    HEADLESS --> CLIENTS

    MOBILE --> CORE
    MOBILE --> CLIENTS
    MOBILE --> IO
    MOBILE --> DOMAIN
    MOBILE --> NUM

    CORE --> CLIENTS
    CORE --> IO
    CORE --> DOMAIN
    CORE --> NUM

    CLIENTS --> DOMAIN
    CLIENTS --> ORTEC
    IO --> DOMAIN
    IO --> NUM
    IO --> IRIDIUM
    DOMAIN --> NUM
    DOMAIN --> IRIDIUM
    NUM --> RSLMFIT
```

---

## 2. `crates/luracs-core` — Application Engine, Managers & Event Loop

```mermaid
flowchart LR
    FE["Any Frontend (holds read-only &AppCore)"]
    CMD["AppCommand Queue"]
    ED["EventDispatcher"]
    EV["AppEvent Stream"]

    subgraph MANAGERS["Owned by AppCore"]
        RM["RunManager (Tokio Runtime · Devices · GPS · Scans)"]
        SM["SpectrumManager (Live & Loaded Spectra · Background Sub)"]
        ROIM["RoiManager (ROI CRUD · Peak Fitting · Auto-ID)"]
        SGM["SpectrogramManager (Time-Series Waterfall · SQLite DB · Dose)"]
        IOM["IoManager (Importer · Exporter · Library Indexer)"]
        ILIB["InstrumentLibrary (Calibration & Efficiency Curves)"]
        NLIB["NuclideLibrary (Iridium Chains & Emissions)"]
    end

    subgraph SUPPORT["Shared Core Services"]
        SET["SharedSettings (Unified .config/luracs Paths · Categories incl. Category::Keybindings · Persisted keybindings & Theme Density)"]
        THM["ThemeManager + ColorRotator"]
        REG["CommandRegistry + KeyChord/Keymap Engine (Unified 68-Command Catalog & Custom Shortcuts)"]
        LOG["LogBuffer (Tracing Ring Buffer)"]
    end

    FE -- "1. emit AppCommand" --> CMD
    CMD --> ED
    ED -- "2. mutate managers" --> RM
    ED --> SM
    ED --> ROIM
    ED --> SGM
    ED --> IOM
    ED --> ILIB
    ED --> NLIB
    ED --> SET

    RM -- "RunManagerEvent" --> ED
    SM -- "SpectrumEvent" --> ED
    ROIM -- "RoiEvent" --> ED
    SGM -- "SpectrogramEvent" --> ED
    IOM -- "IoEvent" --> ED
    SET -- "SettingsEvent (live PollConfig sync)" --> ED

    ED -- "3. fan-out AppEvent" --> EV
    EV --> FE

    SUPPORT --- MANAGERS
```

**Key files:**
- `crates/luracs-core/src/core/app_core.rs`
- `crates/luracs-core/src/core/dispatcher.rs`
- `crates/luracs-core/src/core/events.rs`
- `crates/luracs-core/src/core/run_manager.rs`
- `crates/luracs-core/src/core/spectrum_manager.rs`
- `crates/luracs-core/src/core/roi_manager.rs`
- `crates/luracs-core/src/core/spectrogram_manager.rs`
- `crates/luracs-core/src/command_registry.rs`
- `crates/luracs-core/src/settings.rs`

---

## 3. Data, Physics & File I/O Pipeline (`luracs-io` · `luracs-domain` · `luracs-numerics`)

```mermaid
flowchart LR
    subgraph IN["File Import (crates/luracs-io)"]
        N42IN["ANSI N42 XML (xml_parser/n42.rs)"]
        VEND["Vendor XML (xml_parser/vendor.rs)"]
        SPE["ORTEC SPE (spe_parser.rs)"]
        TKA["Canberra TKA (tka_parser.rs)"]
        DBIN["SQLite Spectrogram DB (db_parser.rs · db_converter.rs)"]
        ZIPIN["Library ZIP & Nuclide Loader"]
    end

    subgraph DOM["Domain Models (crates/luracs-domain)"]
        SPEC["Spectrum (counts · live/real time · calibration · metadata)"]
        ROI["Roi & RoiViewState (bounds · fit · nuclide assignment)"]
        INST["UniqueInstrument / InstrumentModel (energy · FWHM · efficiency)"]
        NUC["Nuclide & Emission (iridium + decay chains)"]
        QTY["Quantity & Uncertain Values (ricemath-uncertain)"]
    end

    subgraph MATH["Numerics & Physics (crates/luracs-numerics)"]
        FILT["Filters (Gaussian · Savitzky-Golay · Simple · Edge) & Baselines (SNIP · arPLS)"]
        PEAK["Peak Detection (Multiscale · Cash Solver · Doublets · Discriminator)"]
        FIT["Fitting (Gaussian / Bortel / Voigt / CrystalBall / Hypermet · Bin Quadrature · Polyfit · rslmfit)"]
        CAL["Calibration (Energy ODR · Resolution FWHM · REML P-Spline & Physics Efficiency) & Spatial Kriging (2D GP / FITC)"]
        DECONV["Deconvolution (Richardson-Lucy · ML-EM · CSR Process Matrix)"]
    end

    subgraph OUT["File Export (crates/luracs-io)"]
        N42OUT["N42 Writer & N42 Report Writer"]
        TABOUT["CSV & Excel XLSX Export"]
        SAVE["Internal Library Store & ZIP Export"]
    end

    IN --> DOM
    DOM <--> MATH
    DOM --> OUT
```

---

## 4. Hardware & Telemetry Stack (`crates/luracs-clients`)

```mermaid
flowchart TD
    subgraph DISCOVERY["Discovery & Links"]
        USBS["usb_scan.rs (scan_usb_devices · exact PID -> name -> VID heuristics · RC-10x/11x/41x BLE) & serial_scan.rs (tokio-serial port enumeration)"]
        POL["ReconnectPolicy & BackoffStrategy (Linear · Exponential)"]
        BLE["BleLink (BtleplugBackend + Linux L2CAP ATT CID=4 fallback / KotlinBleBackend · pre-reconnect teardown · serialized GATT writes)"]
        USB["link/usb.rs (UsbLink persistent nusb bulk endpoints + shared open_usb_device Android FD / desktop bridge)"]
        TCP["TcpLink (pre-reconnect close · policy backoff + write timeout)"]
        HTTP["link/http.rs (shared HttpLink · normalize_base_url · no_proxy LAN client + health probe)"]
        OLINK["devices/ortec_common.rs (OrtecLifecycleLink · error mappers · .rbf dir resolver)"]
        MOCKL["MockLink"]
    end

    subgraph DRIVERS["DeviceDriver (+ HvControl) & Shared Helpers"]
        HELP["driver/helpers.rs + CpsEstimator (HvRampingGuard · dead_time · Sv/h & rem/h dose)"]
        RC["RadiaCode (USB/BLE · io_lock · 4B NACK & seq resync · 6B/10B DATA_BUF disambiguation · 19-VSFR batch controls & actions · RC-410 dosimeter mode)"]
        RS["RaySID (BLE · pause-safe rx/ping workers · overload floor + StreamHealth)"]
        DB["digiBASE (vendored digibase · USB 0x000F/0x001F + Ethernet digiBASE-E TCP 41598 / UDP 25122 · .rbf load · non-destructive attach)"]
        DD["digiDART (vendored digidart · USB 0x0005/0x0021 + desktop RS-232 tokio-serial 38400 8N1 · non-destructive attach)"]
        DX["Detective X (vendored detective_x · HTTP /remote/v1 + USB 0x003F & 6 legacy Detective PIDs · non-destructive attach · GPS)"]
        IF["identiFINDER R400 (shared HttpLink + Latin-1/UTF-8 SSE · separate dose/count units · SignalR)"]
        MK["MockDevice (in-memory HV/Calib/Settings · USB/BLE/Network/Serial)"]
        GPS["Gps / MockGps (tokio-serial SerialStream · open_with_handle · multi-chunk 4 KiB NMEA + XOR · multi-GNSS)"]
    end

    subgraph RUN["Async Execution"]
        CAN["CancelToken (zero-alloc stack fast-path watch(bool) tree)"]
        RUNNER["DeviceRunner (poll loop · dosimeter channels==0 support · DeviceInfoUpdated sync · per-op 3-strike & resync cap · cleanup)"]
        HANDLE["DeviceHandle (command_tx · cancel · JoinHandle)"]
    end

    USBS --> BLE
    USBS --> USB
    USBS --> OLINK
    POL --> BLE
    POL --> TCP
    POL --> HTTP
    POL --> OLINK

    BLE --> RC
    USB --> RC
    BLE --> RS
    USB --> DB
    USB --> DD
    USB --> DX
    OLINK --> DB
    OLINK --> DD
    OLINK --> DX
    HTTP --> IF
    MOCKL --> MK

    HELP --- RC
    HELP --- RS
    HELP --- DB
    HELP --- DD
    HELP --- DX
    HELP --- IF

    RC --> RUNNER
    RS --> RUNNER
    DB --> RUNNER
    DD --> RUNNER
    DX --> RUNNER
    IF --> RUNNER
    MK --> RUNNER

    CAN --> RUNNER
    CAN --> BLE
    CAN --> TCP
    CAN --> HTTP
    CAN --> OLINK
    HANDLE <--> RUNNER
```

---

## 5. All Three Frontends (`luracs-egui` · `luracs-mobile` · `luracs-headless`)

```mermaid
flowchart TD
    subgraph EGUI["Desktop GUI (6 Crates: frontends/luracs-egui* + craft-libs UI)"]
        EAPP["luracs-egui Shell (app/{mod,commands,shortcuts,toasts}.rs · craft-menu MenuBar + Options/Telemetry Bar + craft-ui-patterns DockArea · Unified 68-Command Dispatch · craft-ui-widgets Notices · craft-quit CloseGuard)"]
        EWB["Craft Workbench (luracs-egui::gui::workbench · craft-behavior Dock Workspace · layouts.json v3 5 presets + Workspace Switcher · CommandRegistry Palette · 6-Tab Connections Hub · Inspector)"]
        EKIT["luracs-egui-kit Foundation (theme_egui · layout · chrome · widgets · events · layouts/PanelId/LayoutStore · SelectionContext · install_craft_runtime)"]
        EPAN["Parallel Leaf Crates: luracs-egui-screens (4 Screens · walkers/LUT) · luracs-egui-tabs (8 Tabs · luracs-headless) · luracs-egui-tools (6 Analytical/Library Panels · ndarray-npy)"]
        EWIN["luracs-egui-dialogs (Settings + craft-theme-editor · DetectorSettings · Connections · Documentation + egui_commonmark · Bibliography)"]
        EAPP --> EWB
        EAPP --> EKIT
        EWB --> EPAN
        EWB --> EWIN
        EPAN --> EKIT
        EWIN --> EKIT
    end

    subgraph MOBILE["Android / Mobile App (frontends/luracs-mobile)"]
        SVELTE["Svelte 5 UI + 9 Reactive Stores (app · spectra · rois · spectrogram · devices · nuclides · library · map · measure)"]
        BRIDGE["TS Bridge (bridge/runtime.ts · codec.ts · types.ts)"]
        TAURI["Tauri 2 Rust Backend (state.rs · dto.rs · frames.rs · pmtiles.rs · commands/*)"]
        ANDROID["Android Kotlin Plugin (tauri-plugin-luracs-android · KotlinBleBackend · USB FD opener)"]
        SVELTE <--> BRIDGE
        BRIDGE <--> TAURI
        TAURI <--> ANDROID
    end

    subgraph HEAD["Headless CLI (frontends/luracs-headless)"]
        REPL["Interactive rustyline REPL & Batch Script Engine (script_engine.rs)"]
    end

    CORE_REF["crates/luracs-core (AppCore + EventDispatcher)"]
    EGUI --> CORE_REF
    TAURI --> CORE_REF
    REPL --> CORE_REF
```

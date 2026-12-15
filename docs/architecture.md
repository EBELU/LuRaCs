# LuRaCs — Complete System Architecture Map

Every crate, manager, pipeline, hardware driver, and frontend in the LuRaCs workspace, graphed end-to-end.

## Per-Crate Subsystem Maps

| Crate / Frontend | Subsystem Map |
|---|---|
| `crates/luracs-domain` | [luracs-domain.md](architecture/luracs-domain.md) — Spectrum, ROI, Instrument, Nuclide, Quantity, Reports |
| `crates/luracs-numerics` | [luracs-numerics.md](architecture/luracs-numerics.md) — Peak Detection, Fitting (`rslmfit`), Calibration, Deconvolution, Filters |
| `crates/luracs-io` | [luracs-io.md](architecture/luracs-io.md) — N42/SPE/TKA/SQLite Parsers, N42/CSV/XLSX/ZIP Writers, Library Persistence, `atomic_write` |
| `crates/luracs-clients` | [luracs-clients.md](architecture/luracs-clients.md) — `usb_scan`, Links, `CancelToken`, `DeviceRunner`, 6 Drivers, GPS, Mocks |
| `crates/luracs-core` | [luracs-core.md](architecture/luracs-core.md) — `AppCore`, `EventDispatcher`, 7 Managers, Unified 64-Command `CommandRegistry`, `KeyChord`/`Keymap` Engine, `Settings` (`Category::Keybindings`), `Theme`, `Logging` |
| `crates/luracs-ui-theme` | [luracs-egui.md](architecture/luracs-egui.md) — Craft Semantic `Tokens`, 8 `Scheme × Brightness` Palettes, `Density` (`Compact` / `Comfortable`), `egui` Styling Bridge |
| `crates/luracs-ui-kit` | [luracs-egui.md](architecture/luracs-egui.md) — Craft UI Kit (45 Vector Icons, `NumberField`/`CraftSlider`/`CraftSelect` Form Controls, `ToolRail`, `Bar`, `Section`, `Badge`, `CraftDialog`, Modular `dock/{area,floating,flyout,overlay,drop,workspace}.rs` Native `DockWorkspace` with `GripMarks` Whole-Group Drag, Icon-Collapsed Side Dock Columns & Resizable Craft Flyouts, Floating 8-Way Resize + Opt-In Native OS Viewports, `TabStrip` Overflow & Context Menus, Focused/Unfocused Active-Tab Accents) |
| `frontends/luracs-egui` | [luracs-egui.md](architecture/luracs-egui.md) — Craft Workbench (`app/{mod,commands,shortcuts,toasts}.rs` · `settings/{mod,draft,shortcuts,sections}.rs` · 20 Panels · `layouts.json` v2 · Persisted Craft `Scheme`/`Brightness`/`Density` · Unified 64-Command `CommandRegistry` & Dynamic `Keymap` Shortcut Dispatch · Uniform Craft Form Controls · `Badge`-Tagged Palette · `CraftDialog`-Backed `ModalShell` · Craft Toasts · `TabStrip` Connections Hub · Inspector) |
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
        EGUI["frontends/luracs-egui (Desktop · eframe/wgpu · Craft DockWorkspace · rsplot · walkers)"]
        HEADLESS["frontends/luracs-headless (CLI REPL · CommandRegistry · Script Engine)"]
        MOBILE["frontends/luracs-mobile (Svelte 5 + Tauri 2 + Android Kotlin Plugin)"]
    end

    subgraph UI_CRATES["Craft Desktop UI Crates"]
        UIKIT["crates/luracs-ui-kit (45 Vector Icons · NumberField/CraftSlider/CraftSelect · ToolRail · Bar · Section · Badge · CraftDialog · DockWorkspace + Icon-Collapsed Side Columns & Flyouts + Opt-In Native OS Floating Viewports)"]
        UITHEME["crates/luracs-ui-theme (Semantic Tokens · 8 Scheme x Brightness Palettes · Density Compact/Comfortable · egui Bridge)"]
    end

    subgraph CORE_CRATES["Core Workspace Crates"]
        CORE["crates/luracs-core (AppCore · EventDispatcher · 7 Managers · CommandRegistry · KeyChord/Keymap · Settings · Theme)"]
        CLIENTS["crates/luracs-clients (DeviceRunner · 6 Drivers · Links · GPS · usb_scan)"]
        IO["crates/luracs-io (N42 · SPE · TKA · SQLite · CSV · XLSX · ZIP · atomic_write)"]
        DOMAIN["crates/luracs-domain (Spectrum · ROI · Instrument · Nuclide · Quantity)"]
        NUM["crates/luracs-numerics (Peak Search · Fitting · Calibration · Deconv · Filters)"]
    end

    subgraph EXT["Key External Engines"]
        IRIDIUM["iridium (Nuclide & Emission DB)"]
        RSLMFIT["rslmfit (Levenberg-Marquardt / ODR)"]
        RSPLOT["rsplot + walkers (GPU Plots & Offline PMTiles Maps)"]
    end

    BIN --> EGUI
    BIN --> HEADLESS
    BIN --> CORE

    EGUI --> UIKIT
    EGUI --> UITHEME
    EGUI --> CORE
    EGUI --> CLIENTS
    EGUI --> IO
    EGUI --> DOMAIN
    EGUI --> NUM
    EGUI --> RSPLOT

    UIKIT --> UITHEME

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
        REG["CommandRegistry + KeyChord/Keymap Engine (Unified 64-Command Catalog & Custom Shortcuts)"]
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
        FILT["Filters (Gaussian · Savitzky-Golay · Simple · Edge)"]
        PEAK["Peak Detection (Multiscale · Cash Solver · Doublets · Discriminator)"]
        FIT["Fitting (Gaussian Fitter · Polyfit · rslmfit)"]
        CAL["Calibration (Energy ODR · Resolution FWHM · Efficiency Physics Models)"]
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
        USBS["usb_scan.rs (scan_usb_devices · VID/PID/BLE heuristics)"]
        POL["ReconnectPolicy & BackoffStrategy (Linear · Exponential)"]
        BLE["BleLink (BtleplugBackend / KotlinBleBackend · addr->name->substr)"]
        USB["UsbLink (nusb bulk_in / bulk_out + timeouts)"]
        TCP["TcpLink (policy backoff + write timeout)"]
        HTTP["Arc(HttpLink) (network_default + health probe)"]
        MOCKL["MockLink"]
    end

    subgraph DRIVERS["DeviceDriver (+ HvControl) & Shared Helpers"]
        HELP["driver/helpers.rs + CpsEstimator (HvRampingGuard · dead_time · SI dose)"]
        RC["RadiaCode (USB/BLE · io_lock · coalesced rx_buf)"]
        RS["RaySID (BLE · rx/ping workers + StreamHealth)"]
        DB["digiBASE (USB · 640-bit status reg · HV/Amp)"]
        DD["digiDART (USB · strict send_recv · HV/Amp)"]
        DX["Detective X (HTTP · SI units · ISO-8601 · GPS)"]
        IF["identiFINDER R400 (HTTP + SSE · idle timeout · batched SignalR)"]
        MK["MockDevice (in-memory HV/Calib/Settings · time-scaled counts)"]
        GPS["Gps / MockGps (4 KiB NMEA + XOR · poll_checked)"]
    end

    subgraph RUN["Async Execution"]
        CAN["CancelToken (zero-dep watch(bool) tree)"]
        RUNNER["DeviceRunner (poll loop · 3-strike transient · reconnect · cleanup)"]
        HANDLE["DeviceHandle (command_tx · cancel · JoinHandle)"]
    end

    USBS --> BLE
    USBS --> USB
    POL --> BLE
    POL --> TCP
    POL --> HTTP

    BLE --> RC
    USB --> RC
    BLE --> RS
    USB --> DB
    USB --> DD
    HTTP --> DX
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
    HANDLE <--> RUNNER
```

---

## 5. All Three Frontends (`luracs-egui` · `luracs-mobile` · `luracs-headless`)

```mermaid
flowchart TD
    subgraph EGUI["Desktop GUI (frontends/luracs-egui + luracs-ui-kit + luracs-ui-theme)"]
        EAPP["EguiApp / Gui (app/{mod,commands,shortcuts,toasts}.rs · Flat Menu Bar with Dynamic Keymap Labels + Options/Telemetry Bar + ToolRail + DockArea + Status Bar · Unified 64-Command Dispatch · Craft Order::Tooltip Toasts)"]
        EWB["Craft Workbench (DockWorkspace · layouts.json v2 5 presets + Workspace Switcher · Badge-Tagged CommandRegistry Palette · Craft TabStrip Connections Hub · Inspector)"]
        EKIT["Craft UI Crates: luracs-ui-theme (Tokens · 8 Palettes · Density Compact/Comfortable) + luracs-ui-kit (45 Vector Icons · NumberField/CraftSlider/CraftSelect · dock/{area,floating,flyout,overlay,drop,workspace}.rs + Icon-Collapsed Side Columns & Resizable Flyouts + 8-Way Floating Resize + Opt-In Native OS Floating Viewports + TabStrip Overflow & Context Menus + Focus Accents · Section · Badge · Clickable StatusPill · CraftDialog)"]
        ECHROME["Shared Abstraction: gui::layout (Split · grid_2x2 · UiMetrics) + gui::chrome (ViewportShell · CraftDialog-Backed ModalShell · FooterBar)"]
        EPAN["20 Dockable Panels (Uniform Craft NumberField/CraftSlider/CraftSelect/Divider): 4 Screens · 8 Tabs · 6 Analytical/Library Panels · SpectrumDerivatives · Inspector"]
        EWIN["Secondary Viewports: settings/{mod,draft,shortcuts,sections}.rs (Persisted Craft Scheme/Brightness/Density · Shortcuts Keymap Editor · Craft Form Controls · Craft Sidebar Nav · Layouts) · Documentation · Bibliography"]
        EAPP --> EWB
        EAPP --> EKIT
        EAPP --> ECHROME
        EWB --> EPAN
        EKIT --> EWB
        EKIT --> EPAN
        ECHROME --> EPAN
        ECHROME --> EWIN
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

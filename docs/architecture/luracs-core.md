# `luracs-core` — Subsystem Architecture

Event-driven application engine owning all domain managers, libraries, settings, theming, and logging. Exposes read-only `&AppCore` to frontends and mutates exclusively via `AppCommand` through `EventDispatcher`.

```mermaid
flowchart TD
    subgraph FRONT["Frontend Contract (app_core.rs)"]
        FT["Frontend trait (drain_commands · handle_events · on_shutdown)"]
        AC["AppCore (tick · shutdown · read-only manager getters)"]
    end

    subgraph EDA["Command & Event Bus (dispatcher/ · events.rs)"]
        ED["EventDispatcher (command_inbox · event_inbox · cross-manager routing)"]
        CMD["AppCommand (ConnectDevice · SendDeviceCommand · Spectrum/ROI/Spectrogram/IO/Settings)"]
        EV["AppEvent (RunManager · Spectrum · Roi · Spectrogram · Io · Settings · Theme)"]
    end

    subgraph EXEC["Live Hardware & Telemetry"]
        RM["RunManager (Tokio runtime dropped last · DeviceEntry map · versioned setting feedback · ConnectOptions::fpga_dir · Gps::open_with_handle · DeviceInfoUpdated channel sync · root CancelToken · coalescing poll · scans)"]
        CONN["connections.rs (ConnectionCommand incl. Serial -> resolve_connection_command · UsbDeviceKind::DetectiveX · NetworkDeviceKind::DigiBaseE · SerialDeviceKind::DigiDart · use_gps · BLE MAC)"]
    end

    subgraph ANALYSIS["Spectroscopy & Time-Series Managers"]
        SM["SpectrumManager (active & live spectra · dynamic device_calibrations tracking · background sub · InstrumentDiscovered)"]
        ROIM["RoiManager (ROI CRUD · Gaussian/ODR fitting · async_worker.rs background cancellable fitter + live coalescing · nuclide assignment)"]
        SGM["SpectrogramManager (live & loaded spectrograms · connection_key routing)"]
        SG["spectrogram.rs (Spectrogram · SQLite writer · rolling deque · dose)"]
    end

    subgraph STORAGE["I/O & Libraries (io_manager/ · libraries)"]
        IOM["IoManager (handle_command · handle_event · load_indexed_instruments)"]
        IDX["io_manager/indexer.rs (FileIndex · 5 Indexers · SaveFn callbacks)"]
        IMP["io_manager/importer.rs (N42/SPE/TKA/DB/ZIP import)"]
        EXP["io_manager/exporter.rs (N42/CSV/XLSX/ZIP export)"]
        ILIB["instrument_library.rs (unique & generic InstrumentLibrary)"]
        NLIB["nuclide_library.rs (NuclideLibrary · Iridium chains & emissions)"]
    end

    subgraph SHARED["Shared Services"]
        SET["settings.rs (SharedSettings · unified .config/luracs paths · Category::Scanning incl. Scanning.ortec_rbf_dir live sync · Category::Keybindings)"]
        THM["theme/ (ThemeManager · ColorRotator · serde_color)"]
        REG["command_registry.rs (Unified 68-Command CommandRegistry incl. devices.serial.open · AvailabilityContext · KeyChord/Keymap · shared by luracs-egui & luracs-headless)"]
        LOG["logging.rs (LogBuffer ring buffer · tracing subscriber)"]
    end

    FT <--> AC
    AC --> ED
    CMD --> ED --> EV
    ED --> RM
    ED --> SM
    ED --> ROIM
    ED --> SGM
    ED --> IOM
    ED --> SET
    ED --> THM

    CONN --> RM
    RM --> SM
    RM --> SGM
    SM --> ROIM
    SM --> IOM
    SGM --> SG
    IOM --> IDX
    IOM --> IMP
    IOM --> EXP
    IOM --> ILIB
    ROIM --> NLIB
    SET --> RM
    SET --> IDX
```

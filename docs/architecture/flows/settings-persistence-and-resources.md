# End-to-End Flow: Unified Paths, Settings, Resources & Startup Indexing

Traces how LuRaCs resolves its unified config/library directory, loads bundled `resources/`, indexes libraries on startup, and propagates live settings/theme changes across the app.

```mermaid
flowchart TD
    subgraph RES["Bundled Repository Assets (resources/ & scripts/)"]
        R_NUC["resources/nuclide_data/*.json (41 nuclide definitions)"]
        R_THM["resources/themes/*.json (catppuccin-mocha · catppuccin-latte · classic-dark · classic-light)"]
        R_DOC["resources/docs/ (bibliography.md · Welcome.md · Interface/Spectrum.md)"]
        SCR["scripts/download_benchmark_spectra.sh (benchmark corpus helper)"]
    end

    subgraph PATHS["Unified Base Directory (luracs-core :: settings.rs)"]
        BASE["Base dir: ~/.config/luracs (Linux) / platform config dir"]
        P_SET["config.toml (craft-settings SettingsStore · SharedSettings)"]
        P_PERS["app.ron (eframe OS window geometry + egui::Memory)"]
        P_LAY["layouts.json (LayoutStore v3 dock presets, atomic write)"]
        P_LIB["*_library/ (spectrum · spectrogram · roi · datalog · unique_instrument · generic_instrument · third_party_drivers)"]
    end

    subgraph BOOT["Startup Sequence (src/main.rs / mobile setup)"]
        LOG["1. logging::init_logging -> LogBuffer ring buffer"]
        LOAD_S["2. Load SharedSettings from base dir"]
        IDX["3. IoManager::file_index.run_index_all() -> load_indexed_instruments()"]
        THM_INIT["4. ThemeManager + apply_startup_theme / apply_appearance -> egui Visuals / mobile CSS"]
    end

    subgraph LIVE["Live Settings Propagation"]
        UI_SET["SettingsDialog::apply / Mobile SettingsView"]
        SHARED_S["SharedSettings (Arc RwLock Settings) + SettingsApplyEffects"]
        SYNC_POLL["Scanning intervals & scanning.ortec_rbf_dir -> RunManager::set_poll_config() & set_ortec_rbf_dir() -> live DeviceRunner intervals & ConnectOptions::fpga_dir"]
        SYNC_FONT["Theme / CraftAppearance / font_size (8..=48) -> apply_appearance -> apply_tokens_to_ctx -> UiMetrics & ViewportShell::Fixed rescale"]
        SAVE_S["AppCore::shutdown() -> persist SharedSettings + close SQLite + shutdown RunManager"]
    end

    BASE --> P_SET
    BASE --> P_PERS
    BASE --> P_LAY
    BASE --> P_LIB

    P_SET --> LOAD_S
    P_LIB --> IDX
    R_THM --> THM_INIT
    R_NUC --> IDX
    R_DOC --> UI_SET

    LOG --> LOAD_S --> IDX --> THM_INIT

    UI_SET --> SHARED_S
    SHARED_S --> SYNC_POLL
    SHARED_S --> SYNC_FONT
    SHARED_S --> SAVE_S
```

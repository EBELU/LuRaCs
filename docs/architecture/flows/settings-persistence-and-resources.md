# End-to-End Flow: Unified Paths, Settings, Resources & Startup Indexing

Traces how LuRaCs resolves its unified config/library directory, loads bundled `resources/`, indexes libraries on startup, and propagates live settings/theme changes across the app.

```mermaid
flowchart TD
    subgraph RES["Bundled Repository Assets (resources/ & scripts/)"]
        R_NUC["resources/nuclide_data/*.json (41 nuclide definitions)"]
        R_THM["resources/themes/variants/ (dark-catppuccin · light-catppuccin JSON/CSS)"]
        R_DOC["resources/docs/ (bibliography.md · Welcome.md · Interface/Spectrum.md)"]
        SCR["scripts/download_benchmark_spectra.sh (benchmark corpus helper)"]
    end

    subgraph PATHS["Unified Base Directory (luracs-core :: settings.rs)"]
        BASE["Base dir: ~/.config/luracs (Linux) / platform config dir"]
        P_SET["settings.json (SharedSettings = Arc<RwLock<Settings>>)"]
        P_PERS["egui persistence_file (OS window geometry only)"]
        P_LIB["library/ (spectra · spectrograms · rois · unique_instruments · generic_instruments)"]
    end

    subgraph BOOT["Startup Sequence (src/main.rs / mobile setup)"]
        LOG["1. logging::init_logging -> LogBuffer ring buffer"]
        LOAD_S["2. Load SharedSettings from base dir"]
        IDX["3. IoManager::file_index.run_index_all() -> load_indexed_instruments()"]
        THM_INIT["4. ThemeManager loads variants -> egui Visuals / mobile CSS"]
    end

    subgraph LIVE["Live Settings Propagation"]
        UI_SET["Settings Window / Mobile SettingsView"]
        CMD_S["AppCommand::UpdateSetting (Category)"]
        ED_S["EventDispatcher"]
        SYNC_POLL["Category::Scanning -> RunManager::set_poll_config() -> live DeviceRunner intervals"]
        SYNC_FONT["Theme / font_size (2..=48) -> apply_font_size_to_ctx -> UiMetrics & ViewportShell::Fixed rescale"]
        SAVE_S["AppCore::shutdown() -> persist SharedSettings + close SQLite + shutdown RunManager"]
    end

    BASE --> P_SET
    BASE --> P_PERS
    BASE --> P_LIB

    P_SET --> LOAD_S
    P_LIB --> IDX
    R_THM --> THM_INIT
    R_NUC --> IDX
    R_DOC --> UI_SET

    LOG --> LOAD_S --> IDX --> THM_INIT

    UI_SET --> CMD_S --> ED_S
    ED_S --> SYNC_POLL
    ED_S --> SYNC_FONT
    ED_S --> SAVE_S
```

# `luracs-egui` — 6-Crate Desktop GUI Architecture

Desktop GUI built on `eframe 0.38` (`wgpu`), the `craft-libs` UI stack (`craft-theme`, `craft-theme-store`, `craft-theme-editor`, `craft-behavior`, `craft-ui-{contract,widgets,panels,patterns,shell}`, `craft-dialogs`, `craft-menu`, `craft-color-ui`, `craft-window`, `craft-quit`, `craft-keymap`), `rsplot`, `walkers`, and `egui_histogram_lut`.

The frontend is split into an acyclic **6-crate workspace DAG** under `frontends/` so the 4 leaf UI crates (`screens`, `tabs`, `tools`, `dialogs`) compile in parallel and isolate heavy dependencies (`walkers`, `egui_histogram_lut`, `luracs-headless`, `nucleo-matcher`, `ndarray-npy`, `craft-theme-editor`, `egui_commonmark`, `walkdir`). Zero raw `egui` interactive controls are permitted in non-test code across all 6 crates (enforced by `frontends/luracs-egui/tests/no_raw_egui_controls.rs`).

```mermaid
flowchart TD
    subgraph CRAFT["craft-libs UI Stack"]
        CTHM["craft-theme · craft-theme-store · craft-theme-editor (Semantic Tokens · 17 Built-Ins · SuiteDir at ~/.config/luracs/themes · Live TokenBrowser)"]
        CKIT["craft-ui-contract · craft-ui-widgets · craft-ui-panels · craft-ui-shell · craft-dialogs · craft-menu · craft-color-ui · craft-window · craft-quit"]
        CDOCK["craft-behavior::dock + craft-ui-patterns::patterns::dock (Workspace · DockArea · WorkbenchPanelSpecs · WorkbenchTabViewer · Floating/Flyout · Locked SI Mode)"]
        CKIT --> CTHM
        CDOCK --> CKIT
    end

    subgraph KIT["frontends/luracs-egui-kit (Foundation)"]
        THM["theme_egui.rs (CraftAppearance · UiFont Inter/System · apply_appearance / apply_startup_theme · font_size 8..=48 · distinct Dark/Light glyph transfer curves)"]
        LAY["layout.rs (UiMetrics · SizeSpec · Split H/V · grid_2x2 · toolbar) & chrome.rs (ViewportShell · ModalShell · FooterBar · StatusStrip)"]
        WID["widgets/ (menu_bar persistent Tracked MenuBar · modals · spectrum_plot with O(S+R) fingerprint dirty-tracking · spectrum_bkg_options · roi_view · table_sort · form_grid/data_table · file_dialog · plot_lines · plot_bounds · plot_export · plot_legend · craft.rs adapters)"]
        EVL["events.rs (GuiAction · SelectionContext) & layouts.rs (20 PanelId · LayoutStore · 5 built-in + user presets · layouts.json v3) & install_craft_runtime (UiFonts + system_fonts)"]
    end

    subgraph LEAVES["Parallel Leaf Crates (Zero Cross-Dependencies)"]
        SCR["frontends/luracs-egui-screens\n4 Main Screens: Spectrum · Spectrogram · Map (+2D GP Kriging & 1σ Uncertainty) · Measure\n(+walkers, egui_histogram_lut)"]
        TAB["frontends/luracs-egui-tabs\n8 Dock Tabs: SpectrumInfo · SpectrumRois · SpectrogramRois · RealTimeValues · Detectors · Isotopics · Console · SystemLog\n(+luracs-headless, nucleo-matcher)"]
        TLS["frontends/luracs-egui-tools\n7 Analytical & Library Panels: DataLibrary · Calibration · Resolution · Efficiency · Deconvolution · PeakFeatures · SNIP\n(+ndarray-npy)"]
        DLG["frontends/luracs-egui-dialogs\nSecondary Viewports & Connections: Settings (ORTEC .rbf folder picker in Settings -> Scanning) · DetectorSettings (version-correlated pending_writes + quantized readback & error rollback · Action & 2-step destructive confirm) · Connections (usb · ble · network w/ digiBase-E 'Scan LAN' · serial_detector SerialDetectorWindow · serial_gps · driver_library) · Documentation · Bibliography\n(+craft-theme-editor, egui_commonmark, walkdir)"]
    end

    subgraph SHELL["frontends/luracs-egui (Top-Level Shell & Integration Tests)"]
        RUN["lib.rs (run_gui · wgpu + map renderer init · public re-exports)"]
        APP["app/{mod,commands,shortcuts,toasts}.rs (EguiApp / Gui · Frontend impl · Bar(Menu) + Bar(Options) + DockArea · Unified 68-Command Dispatch · Dynamic Keymap · Craft Toasts)"]
        WB["gui/workbench/ (viewer.rs · ribbon/ · command_palette.rs palette.exec decoupling · connections_hub.rs 6-tab USB/BLE/Network/Serial/Serial GPS/Drivers · inspector.rs)"]
    end

    KIT --> CRAFT
    SCR --> KIT
    TAB --> KIT
    TLS --> KIT
    DLG --> KIT
    SHELL --> KIT
    SHELL --> SCR
    SHELL --> TAB
    SHELL --> TLS
    SHELL --> DLG
    RUN --> APP
    APP --> WB
```

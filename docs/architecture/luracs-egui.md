# `luracs-egui` — Subsystem Architecture

Desktop GUI built on `eframe 0.38` (`wgpu`), the `craft-libs` UI stack (`craft-theme`, `craft-theme-store`, `craft-theme-editor`, `craft-behavior`, `craft-ui-{contract,widgets,panels,patterns,shell}`, `craft-dialogs`, `craft-menu`, `craft-color-ui`, `craft-window`, `craft-quit`, `craft-keymap`), `rsplot`, `walkers`, and `egui_histogram_lut`. Uses `craft-behavior::dock::Workspace` + `craft-ui-patterns::patterns::dock::DockArea` (`gui::workbench`) with 20 dockable panels, 5 built-in presets (`analysis`, `survey`, `calibration`, `measure`, and locked full-bleed `si_mode`) persisted atomically in `layouts.json` (schema v3), domain vector `IconId` glyphs implementing `craft_ui_contract::primitives::Glyph`, direct `craft-ui-widgets` interactive controls across all screens, tabs, windows, and overlays (enforced by the `no_raw_egui_controls` integration test, with zero raw `egui` buttons/toggles/checkboxes/radios/text-edits/sliders/progress bars in non-test code), high-level Craft views (`list::EventLog`, `tabs::DocumentTabs`, `notices::Notice` with `EmptyStateLook`, and `table::Table`), `craft-keymap::egui` shortcut dispatch, `craft-menu` declarative menu bar, `craft-dialogs` non-blocking file dialogs, `craft-ui-widgets::notices` toasts, `craft-color-ui` colour popovers, `craft-theme-editor` live theme inspection in Settings, and `craft-quit` close guarding.

```mermaid
flowchart TD
    subgraph CRAFT["craft-libs UI Stack"]
        CTHM["craft-theme · craft-theme-store · craft-theme-editor (Semantic Tokens · 17 Built-Ins · SuiteDir at ~/.config/luracs/themes · Live TokenBrowser)"]
        CKIT["craft-ui-contract · craft-ui-widgets · craft-ui-panels · craft-ui-shell · craft-dialogs · craft-menu · craft-color-ui · craft-window · craft-quit"]
        CDOCK["craft-behavior::dock + craft-ui-patterns::patterns::dock (Workspace · DockArea · WorkbenchPanelSpecs · WorkbenchTabViewer · Floating/Flyout · Locked SI Mode)"]
        CKIT --> CTHM
        CDOCK --> CKIT
    end

    subgraph ENTRY["Entry & Shell (lib.rs · app/ · theme_egui.rs)"]
        RUN["lib.rs (run_gui · wgpu + walkers init · persistence_path)"]
        APP["app/{mod,commands,shortcuts,toasts}.rs (EguiApp / Gui · Frontend impl · Bar(Menu) + Bar(Options) + ToolRail + DockArea + Bar(Status) · Unified 64-Command CommandRegistry Dispatch · Dynamic Keymap Shortcut Dispatch via settings.keybindings · Craft Order::Tooltip Toasts · AppCommand queue)"]
        THM["theme_egui.rs (Canonical CraftAppearance in settings::Theme · apply_appearance / apply_startup_theme · font_size 8..=48 scaling)"]
    end

    subgraph WORKBENCH["Craft Workbench (gui/workbench/)"]
        WB_LAY["layouts.rs & mod.rs (20 PanelId · LayoutStore · 5 built-in + user presets · atomic layouts.json v2 · WorkbenchState)"]
        WB_VIEW["viewer.rs (WorkbenchTabViewer impl DockTabViewer · DockModalState)"]
        WB_CHROME["ribbon.rs & rail.rs (Row 1 Flat Menu Bar · Row 2 Telemetry/Acquisition + right-end Search & Workspace Switcher Dropdown · Density-Scaled ToolRail · Craft Status Bar)"]
        WB_OVR["command_palette.rs & connections_hub.rs (CommandRegistry + Keymap Palette with Craft Badges · 5-Tab Craft TabStrip Connections Hub)"]
        WB_INSP["inspector.rs (Contextual Inspector driven by SelectionContext · SectionStack · Segmented · Badge · IconButton)"]
    end

    subgraph SHARED["Shared UI Abstraction (gui/layout.rs · gui/chrome.rs · gui/widgets/)"]
        LAY["gui/layout.rs (UiMetrics · SizeSpec · Split H/V with opt-in resizable + temp-memory ratios · grid_2x2 · toolbar)"]
        CHR["gui/chrome.rs (ViewportShell Resizable/Fixed · CraftDialog-Backed ModalShell · FooterBar · StatusStrip)"]
        WID["gui/widgets/ (menu_bar with Dynamic Keymap Shortcut Labels · modals · spectrum_plot · roi_view · table_sort · form_grid/data_table · file_dialog · plot_lines · plot_bounds · plot_legend · craft.rs adapters: NumberField/CraftSelect/Badge/Divider/Segmented/Section)"]
    end

    subgraph PANELS["20 Dockable Panels — Direct craft-ui-widgets Controls & Views (gui/screens/ · gui/tabs/ · gui/windows/ · gui/workbench/)"]
        P_SCR["4 Main Screens: Spectrum (DocumentTabs + Notice Empty State) · Spectrogram · Map · Measure (Progress)"]
        P_TAB["8 Dock Tabs: SpectrumInfo (Table) · SpectrumRois (Table) · SpectrogramRois (Table + Notice) · RealTimeValues · Detectors (Table + CellStatus) · Isotopics · Console · SystemLog (EventLog)"]
        P_ANA["6 Promoted Analytical & Library Panels: DataLibrary (Table) · Calibration · Resolution · Efficiency · Deconvolution (Progress) · PeakFeatures (Table)"]
        P_WB["2 Workbench Panels: SpectrumDerivatives · Inspector (Notice Empty State)"]
    end

    subgraph OVERLAYS["Overlays & Secondary Viewports (gui/windows/)"]
        W_OV["Connections Hub Overlay: connections/ (usb · ble · network · serial_gps · driver_library)"]
        W_VP["Secondary OS Viewports: settings/{mod,draft,shortcuts,sections}.rs (Persisted Craft Flat/Quiet + Brightness + Density · Shortcuts Keymap Editor · Direct Craft Controls: Button/Checkbox/Radio/TextField/Slider · Craft Nav Sidebar · detector_settings · Layouts) · documentation (+ Bibliography)"]
    end

    RUN --> APP
    CTHM --> THM
    THM --> APP
    CKIT --> APP
    CDOCK --> WB_LAY
    CDOCK --> WB_VIEW
    APP --> WORKBENCH
    APP --> LAY
    APP --> CHR
    APP --> WID

    WB_LAY --> WB_VIEW
    WB_VIEW --> PANELS
    WB_INSP --> P_WB
    WB_OVR --> W_OV

    LAY --> PANELS
    LAY --> OVERLAYS
    CHR --> PANELS
    CHR --> OVERLAYS
    WID --> PANELS
    WID --> OVERLAYS
```

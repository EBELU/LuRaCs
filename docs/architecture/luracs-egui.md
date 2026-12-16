# `luracs-egui` — Subsystem Architecture

Desktop GUI built on `eframe 0.38` (`wgpu`), `luracs-ui-theme`, `luracs-ui-kit`, `rsplot`, `walkers`, and `egui_histogram_lut`. Uses the native Craft `DockWorkspace` workbench (`gui::workbench`) with 20 dockable panels, 5 built-in presets (`analysis`, `survey`, `calibration`, `measure`, and locked full-bleed `si_mode`) persisted atomically in `layouts.json` (schema v2, falling back to factory defaults on schema mismatch or parse error), icon-collapsed side dock columns (`36 px` vertical icon strips) with resizable Craft flyout overlays, persisted Craft `Scheme`, `Brightness`, and `Density` (`Compact` | `Comfortable`) settings in `luracs-core::settings::Theme`, 45 geometric vector `IconId`s, uniform Craft form controls (`NumberField`, `CraftSlider`, `CraftSelect`, `Divider`) across every screen, tab, analytical panel, modal, and secondary viewport, dynamic `KeyChord`/`Keymap` shortcut dispatch backed by `luracs-core` (`settings.keybindings`) with live conflict detection in the Settings Shortcuts editor + dynamic menu/palette shortcut labels, `Badge`-tagged Command Palette, Craft `Order::Tooltip` semantic toasts, `TabStrip`-based Connections Hub, proportional internal splits (`gui::layout`), and a single viewport/`CraftDialog`-backed modal gateway (`gui::chrome`).

```mermaid
flowchart TD
    subgraph CRAFT["Craft UI Crates (crates/luracs-ui-theme · crates/luracs-ui-kit)"]
        CTHM["luracs-ui-theme (Semantic Tokens · 8 Flat/Quiet x Brightness Palettes · Density Compact/Comfortable · WCAG AA · egui Bridge)"]
        CKIT["luracs-ui-kit (45 Vector IconId · NumberField · CraftSlider · CraftSelect · IconButton · Segmented · Badge · Divider · Section/SectionStack · Bar + Clickable StatusPill + StatusReadout · ToolRail · TabStrip + Overflow Menu + Side-Collapse Toggle + Native Pop-Out Toggle + Context Menus + Focus Accents + GripMarks · CraftDialog)"]
        CDOCK["luracs-ui-kit::dock (dock/{area,floating,flyout,overlay,drop,workspace}.rs · Native DockWorkspace · DockArea · 5-Zone Compass Drag-to-Dock · GripMarks Whole-Group Drag & Double-Click Float/Re-Dock · 36 px Icon-Collapsed Side Columns & Resizable Craft Flyouts · FloatingGroup 8-Way Resize + Opt-In Native OS Viewport Pop-Out · Right-Click Tab/Group Menus · Locked SI Mode)"]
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
        WID["gui/widgets/ (menu_bar with Dynamic Keymap Shortcut Labels · modals · spectrum_plot · roi_view · table_sort · form_grid/data_table · file_dialog · plot_lines · plot_bounds · plot_legend · Uniform Craft NumberField/CraftSelect/Divider)"]
    end

    subgraph PANELS["20 Dockable Panels — Uniform Craft Controls (gui/screens/ · gui/tabs/ · gui/windows/ · gui/workbench/)"]
        P_SCR["4 Main Screens: Spectrum · Spectrogram · Map · Measure"]
        P_TAB["8 Dock Tabs: SpectrumInfo · SpectrumRois · SpectrogramRois · RealTimeValues · Detectors (Badge) · Isotopics · Console · SystemLog"]
        P_ANA["6 Promoted Analytical & Library Panels: DataLibrary · Calibration · Resolution · Efficiency · Deconvolution · PeakFeatures"]
        P_WB["2 Workbench Panels: SpectrumDerivatives · Inspector"]
    end

    subgraph OVERLAYS["Overlays & Secondary Viewports (gui/windows/)"]
        W_OV["Connections Hub Overlay: connections/ (usb · ble · network · serial_gps · driver_library)"]
        W_VP["Secondary OS Viewports: settings/{mod,draft,shortcuts,sections}.rs (Persisted Craft Flat/Quiet + Brightness + Density · Shortcuts Keymap Editor · NumberField/CraftSlider/CraftSelect · Craft Nav Sidebar · detector_settings · Layouts) · documentation (+ Bibliography)"]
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

# `luracs-egui` — Subsystem Architecture

Desktop GUI built on `eframe 0.38` (`wgpu`), `egui_dock`, `rsplot`, `walkers`, and `egui_histogram_lut`. Uses an `egui_dock` workbench (`gui::workbench`) with 20 dockable panels, 5 built-in presets (`analysis`, `survey`, `calibration`, `measure`, and locked full-bleed `si_mode`) persisted atomically in `layouts.json`, proportional internal splits (`gui::layout`), and a single viewport/modal gateway (`gui::chrome`).

```mermaid
flowchart TD
    subgraph ENTRY["Entry & Shell (lib.rs · app.rs · theme_egui.rs)"]
        RUN["lib.rs (run_gui · wgpu + walkers init · persistence_path)"]
        APP["app.rs (EguiApp / Gui · Frontend impl · DockArea workbench shell · AppCommand queue)"]
        THM["theme_egui.rs (Visuals · dock_style_from_theme · font_size 2..=48 scaling)"]
    end

    subgraph WORKBENCH["egui_dock Workbench (gui/workbench/)"]
        WB_LAY["layouts.rs & mod.rs (20 PanelId · LayoutStore · 5 built-in + user presets · atomic layouts.json · WorkbenchState)"]
        WB_VIEW["viewer.rs (WorkbenchTabViewer · DockModalFlags)"]
        WB_CHROME["ribbon.rs & rail.rs (Top Instrument Ribbon · 42 px Activity Rail · Bottom Status Strip)"]
        WB_OVR["command_palette.rs & connections_hub.rs (Ctrl+K Fuzzy Command Palette · 5-Tab Connections Hub Overlay)"]
        WB_INSP["inspector.rs (Contextual Inspector driven by SelectionContext)"]
    end

    subgraph SHARED["Shared UI Abstraction (gui/layout.rs · gui/chrome.rs · gui/widgets/)"]
        LAY["gui/layout.rs (UiMetrics · SizeSpec · Split H/V with opt-in resizable + temp-memory ratios · grid_2x2 · toolbar)"]
        CHR["gui/chrome.rs (ViewportShell Resizable/Fixed · ModalShell · FooterBar · StatusStrip)"]
        WID["gui/widgets/ (menu_bar · modals · spectrum_plot · roi_view · table_sort · form_grid/data_table · file_dialog · plot_lines)"]
    end

    subgraph PANELS["20 Dockable Panels (gui/screens/ · gui/tabs/ · gui/windows/ · gui/workbench/)"]
        P_SCR["4 Main Screens: Spectrum · Spectrogram · Map · Measure"]
        P_TAB["8 Dock Tabs: SpectrumInfo · SpectrumRois · SpectrogramRois · RealTimeValues · Detectors · Isotopics · Console · SystemLog"]
        P_ANA["6 Promoted Analytical & Library Panels: DataLibrary · Calibration · Resolution · Efficiency · Deconvolution · PeakFeatures"]
        P_WB["2 Workbench Panels: SpectrumDerivatives · Inspector"]
    end

    subgraph OVERLAYS["Overlays & Secondary Viewports (gui/windows/)"]
        W_OV["Connections Hub Overlay: connections/ (usb · ble · network · serial_gps · driver_library)"]
        W_VP["Secondary OS Viewports: settings (+ detector_settings · Layouts section) · documentation (+ Bibliography)"]
    end

    RUN --> APP
    THM --> APP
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

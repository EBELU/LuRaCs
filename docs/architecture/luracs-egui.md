# `luracs-egui` — Subsystem Architecture

Desktop GUI built on `eframe 0.38` (`wgpu`), `rsplot`, `walkers`, and `egui_histogram_lut`. Built around proportional layouts (`gui::layout`) with opt-in, session-only draggable splitters (`Split::resizable`, double-click reset, stored in `egui` temp memory) and a single viewport/modal gateway (`gui::chrome`).

```mermaid
flowchart TD
    subgraph ENTRY["Entry & Shell (lib.rs · app.rs · theme_egui.rs)"]
        RUN["lib.rs (run_gui · wgpu + walkers init · persistence_path)"]
        APP["app.rs (EguiApp / Gui · Frontend impl · Split::vertical main shell resizable when expanded + dock collapse toggle · AppCommand queue)"]
        THM["theme_egui.rs (Visuals & font_size 2..=48 scaling)"]
    end

    subgraph SHARED["Shared UI Abstraction (gui/layout.rs · gui/chrome.rs · gui/widgets/)"]
        LAY["gui/layout.rs (UiMetrics · SizeSpec · Split H/V with opt-in resizable + temp-memory ratios · grid_2x2 · toolbar)"]
        CHR["gui/chrome.rs (ViewportShell Resizable/Fixed · ModalShell · FooterBar · StatusStrip)"]
        WID["gui/widgets/ (menu_bar · modals · spectrum_plot · roi_view · table_sort · form_grid/data_table · file_dialog · plot_lines · plot_bounds · plot_legend)"]
    end

    subgraph SCREENS["4 Main Screens (gui/screens/)"]
        SCR_S["plot.rs (SpectrumScreen · StepMid bins · live ROI drag)"]
        SCR_SG["spectrogram/ (mod with resizable spectrogram_main_split + nested spectrogram_plots_split · plots · rois · helpers · 5 dialogs via ModalShell)"]
        SCR_M["map/ (mod · overlay · tracks · tiles LoadOnlineMapDialog · PMTiles)"]
        SCR_MS["measure.rs (MeasureScreen · resizable grid_2x2 · ReportFormDialog)"]
    end

    subgraph TABS["8 Bottom Dock Tabs (gui/tabs/)"]
        T1["spectrum_info.rs · spectrum_rois.rs (ROI Info Viewer ModalShell)"]
        T2["spectrogram_rois.rs · real_time_values.rs (resizable Splits)"]
        T3["detectors.rs (routes all actions via AppCommand)"]
        T4["isotopics.rs (3-pane resizable Split · Clear Selected · filter popover · Derivatives viewport w/ resizable spectrum_derivatives_split)"]
        T5["console.rs (ScriptEngine::GuiConsole) · system_log.rs"]
    end

    subgraph WINDOWS["15 Secondary Viewports (gui/windows/)"]
        W_RES["7 Resizable Analytical/Library: calibration · resolution · efficiency (resizable efficiency_main_split) · data_library (tabs · export · 5 modals) · settings (+ detector_settings · resizable settings_two_pane) · documentation (+ Bibliography · resizable doc_win_split)"]
        W_FIX["8 Fixed Utility Dialogs: connections (usb · ble · network · serial_gps · driver_library) · deconvolution · peak_features · stubs"]
    end

    RUN --> APP
    THM --> APP
    APP --> LAY
    APP --> CHR
    APP --> WID

    LAY --> SCREENS
    LAY --> TABS
    LAY --> WINDOWS
    CHR --> SCREENS
    CHR --> TABS
    CHR --> WINDOWS
    WID --> SCREENS
    WID --> TABS
    WID --> WINDOWS
```

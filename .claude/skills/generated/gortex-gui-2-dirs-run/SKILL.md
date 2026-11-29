---
name: gortex-gui-2-dirs-run
description: "Work in the gui +2 dirs · run area — 155 symbols across 27 files (67% cohesion)"
---

# gui +2 dirs · run

155 symbols | 27 files | 67% cohesion

## When to Use

Use this skill when working on files in:
- `src/clients/device_wrapper_base.rs`
- `src/core/instrument_library.rs`
- `src/core/run_manager.rs`
- `src/core/spectogram_manager.rs`
- `src/core/spectrum_manager.rs`
- `src/gui/calibration_window.rs`
- `src/gui/color_rotator.rs`
- `src/gui/connection_windows.rs`
- `src/gui/console_tab.rs`
- `src/gui/data_library.rs`
- `src/gui/deconvolution_window.rs`
- `src/gui/detectors_tab.rs`
- `src/gui/documentation_windows.rs`
- `src/gui/efficiency_window.rs`
- `src/gui/file_dialog.rs`
- `src/gui/isotopics_tab.rs`
- `src/gui/map_screen.rs`
- `src/gui/measure_screen.rs`
- `src/gui/menu_bar.rs`
- `src/gui/peak_features_window.rs`
- `src/gui/resolution_window.rs`
- `src/gui/settings_window.rs`
- `src/gui/spectogram_screen.rs`
- `src/gui/spectrum_info_tab.rs`
- `src/gui/spectrum_rois_tab.rs`
- `src/gui/stubs.rs`
- `src/gui/system_log_tab.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/clients/device_wrapper_base.rs` | default |
| `src/core/instrument_library.rs` | new_instrument, add_instrument |
| `src/core/run_manager.rs` | poll_config, queue_len, new |
| `src/core/spectogram_manager.rs` | new |
| `src/core/spectrum_manager.rs` | color_scheme, unique_instrument_library_dir, new, nuclide_data_dir |
| `src/gui/calibration_window.rs` | test_calibration_window_kittest_workflow |
| `src/gui/color_rotator.rs` | Err, s, default, LibreOffice, Mpl, ... |
| `src/gui/connection_windows.rs` | kind, ui, NetworkWindow, test_kittest_network_and_serial_gps_windows, test_kittest_usb_window, ... |
| `src/gui/console_tab.rs` | test_console_tab_ui_commands_and_history |
| `src/gui/data_library.rs` | new, win, has_open_modal, AppState, app, ... |
| `src/gui/deconvolution_window.rs` | channels, test_deconvolution_window_kittest_ui_and_modals, PendingConfirmation, algorithm |
| `src/gui/detectors_tab.rs` | test_detectors_tab_empty_populated_status_and_menu_actions |
| `src/gui/documentation_windows.rs` | test_documentation_and_bibliography_windows_kittest |
| `src/gui/efficiency_window.rs` | with_plot, render_state, open, plot, test_kittest_sources_calculate_and_assign, ... |
| `src/gui/file_dialog.rs` | default, rx, T, set_ready_for_test, val, ... |
| `src/gui/isotopics_tab.rs` | test_isotopics_tab_kittest_filter_info_and_peak_search |
| `src/gui/map_screen.rs` | LoadOnlineMapDialog, save_url, DlgState, test_kittest_load_online_map_dialog_and_map_screen, TrackOverlayPlugin, ... |
| `src/gui/measure_screen.rs` | MsState, ms, test_kittest_report_dialog_and_measure_screen, start, report, ... |
| `src/gui/menu_bar.rs` | test_kittest_menu_bar_all_menus_and_commands |
| `src/gui/peak_features_window.rs` | test_peak_features_window_kittest_ui_actions |
| `src/gui/resolution_window.rs` | test_resolution_window_kittest_workflow |
| `src/gui/settings_window.rs` | color_scheme_choices |
| `src/gui/spectogram_screen.rs` | test_kittest_spectrogram_screen_controls_and_dialogs |
| `src/gui/spectrum_info_tab.rs` | test_spectrum_info_tab_and_formatters, make_data, counts, secs, live_time, ... |
| `src/gui/spectrum_rois_tab.rs` | format_val_err, cps, err, v, cps, ... |
| `src/gui/stubs.rs` | StubWindow, test_stub_and_stub_window_render, open, new, label, ... |
| `src/gui/system_log_tab.rs` | test_system_log_tab_filter_toggle_and_clear |

## Entry Points

- `src/gui/efficiency_window.rs::test_kittest_sources_calculate_and_assign`
- `src/gui/spectrum_rois_tab.rs::test_spectrum_rois_tab_kittest_and_formatters`
- `src/gui/data_library.rs::test_kittest_data_library_tabs_selection_and_delete`
- `src/gui/resolution_window.rs::test_resolution_window_kittest_workflow`
- `src/gui/spectrum_info_tab.rs::test_spectrum_info_tab_and_formatters`

## Connected Communities

- **gui +4 dirs · label** (34 cross-edges)
- **core +1 dirs · test_spectrum_manager_lifecycle…** (17 cross-edges)
- **gui +2 dirs · push** (11 cross-edges)
- **gui +1 dirs · build** (10 cross-edges)
- **gui +3 dirs · test_roi_manager_crud_fitting_g…** (9 cross-edges)
- **src +2 dirs · test_indexer_file_index_and_imp…** (8 cross-edges)
- **src +1 dirs · test_settings_categories_paths_…** (8 cross-edges)
- **gui +4 dirs · test_instrument_library_crud_up…** (6 cross-edges)
- **core +2 dirs · AppEvent** (5 cross-edges)
- **utils/file_io +3 dirs** (4 cross-edges)
- **utils · save_instrument_to_library** (4 cross-edges)
- **core +1 dirs · DataLibraryWindow** (4 cross-edges)
- **gui +2 dirs · render** (4 cross-edges)
- **gui · MapScreen** (3 cross-edges)
- **gui · DriverLibraryDialog** (3 cross-edges)
- **gui · MeasureScreen** (3 cross-edges)
- **gui · DeconvolutionWindow** (2 cross-edges)
- **gui · test_color_scheme_and_rotator** (2 cross-edges)
- **containers +2 dirs** (2 cross-edges)
- **gui · BluetoothWindow** (2 cross-edges)
- **gui +3 dirs · CountField** (2 cross-edges)
- **src +4 dirs** (2 cross-edges)
- **gui · show_connection_viewport** (2 cross-edges)
- **src +1 dirs · format_cell** (1 cross-edges)
- **gui · SpectrumRoisTab** (1 cross-edges)
- **clients · MockLink** (1 cross-edges)
- **gui · PeakFeaturesWindow** (1 cross-edges)
- **gui · ReportFormDialog** (1 cross-edges)
- **gui · BibliographyWindow** (1 cross-edges)
- **core · emit** (1 cross-edges)
- **gui · EfficiencySource** (1 cross-edges)
- **gui +9 dirs** (1 cross-edges)
- **gui · SystemLogTab** (1 cross-edges)
- **src +1 dirs · WrappedSpectrogramData** (1 cross-edges)
- **gui · ConsoleTab** (1 cross-edges)
- **src +1 dirs · test_builtins_registry_file_loa…** (1 cross-edges)
- **gui · render** (1 cross-edges)
- **gui · DocumentationWindow** (1 cross-edges)
- **src · test_log_buffer_and_runtime_tog…** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-74")
explore(operation:"context", task:"understand gui +2 dirs · run", format:"gcx")
relations(operation:"usages", target:{symbol:"src/gui/efficiency_window.rs::test_kittest_sources_calculate_and_assign"}, format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

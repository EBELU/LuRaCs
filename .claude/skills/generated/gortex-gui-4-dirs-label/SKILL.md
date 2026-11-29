---
name: gortex-gui-4-dirs-label
description: "Work in the gui +4 dirs · label area — 297 symbols across 28 files (69% cohesion)"
---

# gui +4 dirs · label

297 symbols | 28 files | 69% cohesion

## When to Use

Use this skill when working on files in:
- `src/clients/devices/raysid/protocol.rs`
- `src/core/nuclide_library.rs`
- `src/core/run_manager.rs`
- `src/gui/calibration_window.rs`
- `src/gui/color_rotator.rs`
- `src/gui/connection_windows.rs`
- `src/gui/console_tab.rs`
- `src/gui/data_library.rs`
- `src/gui/deconvolution_window.rs`
- `src/gui/detectors_tab.rs`
- `src/gui/efficiency_window.rs`
- `src/gui/events.rs`
- `src/gui/isotopics_tab.rs`
- `src/gui/map_screen.rs`
- `src/gui/measure_screen.rs`
- `src/gui/menu_bar.rs`
- `src/gui/peak_features_window.rs`
- `src/gui/plot_screen.rs`
- `src/gui/resolution_window.rs`
- `src/gui/spectogram_screen.rs`
- `src/gui/spectrogram_rois_tab.rs`
- `src/gui/spectrum_info_tab.rs`
- `src/gui/spectrum_rois_tab.rs`
- `src/gui/stubs.rs`
- `src/gui/system_log_tab.rs`
- `src/settings.rs`
- `src/spectogram.rs`
- `src/utils/file_io/nuclide_loader.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/clients/devices/raysid/protocol.rs` | chunk, insert |
| `src/core/nuclide_library.rs` | nuclide, show, track_selected_nuclide, color |
| `src/core/run_manager.rs` | list_devices, name, cmd, send_device_command, name, ... |
| `src/gui/calibration_window.rs` | render_spectrum_bar, poly_degree, render_points_table, ref_channels, spectra, ... |
| `src/gui/color_rotator.rs` | as_str |
| `src/gui/connection_windows.rs` | ui, ui, render_contents, ui, label, ... |
| `src/gui/console_tab.rs` | run_manager, spectrum_manager, render, ui |
| `src/gui/data_library.rs` | io_manager, ui, render_spectrogram_tab, file_index, render_spectrum_tab, ... |
| `src/gui/deconvolution_window.rs` | draw_mlem_form, ui, Algorithm, ui, draw_main_ui, ... |
| `src/gui/detectors_tab.rs` | run_manager, ui, render |
| `src/gui/efficiency_window.rs` | detector_area_cm2, spectrum_manager, spectra, fit_params, draft, ... |
| `src/gui/events.rs` | is_empty |
| `src/gui/isotopics_tab.rs` | render_peak_search_pane, height, ui, render, row, ... |
| `src/gui/map_screen.rs` | ui, render_contents, height, render_screen, draw_lut_sidebar, ... |
| `src/gui/measure_screen.rs` | ui, ui, ui, render_detector_status_row, render_contents, ... |
| `src/gui/menu_bar.rs` | paths, app, import_files_from_paths |
| `src/gui/peak_features_window.rs` | test_peak_features_cs137_and_k40 |
| `src/gui/plot_screen.rs` | set_feature_line, color, enabled, value, name |
| `src/gui/resolution_window.rs` | ui, render, io_manager, ui, render_peaks_table, ... |
| `src/gui/spectogram_screen.rs` | start_dialog, selected_spectrogram, n_rows, spectrogram_data, render, ... |
| `src/gui/spectrogram_rois_tab.rs` | ensure_plot, spectrogram_manager, compact, render_state, render_state, ... |
| `src/gui/spectrum_info_tab.rs` | render, ui, spectrum_manager, run_manager |
| `src/gui/spectrum_rois_tab.rs` | show_in_plot, spec_name, cps, render_roi_row, spectrum_manager, ... |
| `src/gui/stubs.rs` | render, ui, render, ui |
| `src/gui/system_log_tab.rs` | render, log_buffer, ui |
| `src/settings.rs` | trim, record_recent_file, path |
| `src/spectogram.rs` | save_interval |
| `src/utils/file_io/nuclide_loader.rs` | lookup_element, symbol_or_name |

## Connected Communities

- **gui +2 dirs · push** (20 cross-edges)
- **gui +3 dirs · CountField** (14 cross-edges)
- **gui +4 dirs · test_instrument_library_crud_up…** (8 cross-edges)
- **core +1 dirs · test_spectrum_manager_lifecycle…** (7 cross-edges)
- **src +4 dirs** (7 cross-edges)
- **gui +2 dirs · run** (7 cross-edges)
- **src +2 dirs · test_indexer_file_index_and_imp…** (6 cross-edges)
- **gui · MeasureScreen** (3 cross-edges)
- **gui · format_duration_unit** (2 cross-edges)
- **gui +2 dirs · render** (2 cross-edges)
- **devices/digibase +3 dirs** (2 cross-edges)
- **utils/file_io +3 dirs** (2 cross-edges)
- **containers +2 dirs** (2 cross-edges)
- **gui +9 dirs** (1 cross-edges)
- **core +2 dirs · open** (1 cross-edges)
- **gui +1 dirs · build** (1 cross-edges)
- **gui · PeakFeaturesWindow** (1 cross-edges)
- **src +1 dirs · WrappedSpectrogramData** (1 cross-edges)
- **core · ExportOutcome** (1 cross-edges)
- **gui · format_hms** (1 cross-edges)
- **gui · SpectrogramRoisTab** (1 cross-edges)
- **src +1 dirs · format_cell** (1 cross-edges)
- **core +1 dirs · DataLibraryWindow** (1 cross-edges)
- **gui · compute_point_efficiency** (1 cross-edges)
- **src +2 dirs · poll** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-103")
explore(operation:"context", task:"understand gui +4 dirs · label", format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

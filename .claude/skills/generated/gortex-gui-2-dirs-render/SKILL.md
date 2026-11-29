---
name: gortex-gui-2-dirs-render
description: "Work in the gui +2 dirs · render area — 218 symbols across 15 files (70% cohesion)"
---

# gui +2 dirs · render

218 symbols | 15 files | 70% cohesion

## When to Use

Use this skill when working on files in:
- `src/app.rs`
- `src/core/run_manager.rs`
- `src/gui/connection_windows.rs`
- `src/gui/data_library.rs`
- `src/gui/deconvolution_window.rs`
- `src/gui/efficiency_window.rs`
- `src/gui/events.rs`
- `src/gui/file_dialog.rs`
- `src/gui/map_screen.rs`
- `src/gui/measure_screen.rs`
- `src/gui/modals.rs`
- `src/gui/settings_window.rs`
- `src/gui/spectrum_rois_tab.rs`
- `src/main.rs`
- `src/settings.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/app.rs` | handle_gui_events, on_exit, ctx, apply_font_size, req, ... |
| `src/core/run_manager.rs` | conn_type, address, device_type, add_device |
| `src/gui/connection_windows.rs` | MockGps, product, kind, product_id, address, ... |
| `src/gui/data_library.rs` | load_spectrograms, run_manager, settings, paths |
| `src/gui/deconvolution_window.rs` | settings, apply_settings |
| `src/gui/efficiency_window.rs` | ui, activity_val, meas_end_str, manual_solid_angle, solid_angle_uncert, ... |
| `src/gui/events.rs` | SettingsApplied, OpenDataLibrary, AutoSetIsotopicEmissions, 0, Spectrogram, ... |
| `src/gui/file_dialog.rs` | run, ctx, test_pending_file_slot, take_ready, spawn |
| `src/gui/map_screen.rs` | 0, OfflineMap, ExportGeoJson, PendingMapFileOp, set_online_source, ... |
| `src/gui/measure_screen.rs` | ui, is_detector_empty, render, has_recorded_data, has_time_limit, ... |
| `src/gui/modals.rs` | EnterSiMode, message, test_modals_kittest_confirm_cancel_and_info, 0, app, ... |
| `src/gui/settings_window.rs` | request_cancel, spectrogram_history_len, theme_manager, effects, modal_stack, ... |
| `src/gui/spectrum_rois_tab.rs` | spectrum_manager, modal_stack, use_chi2_weight, ui, ui, ... |
| `src/main.rs` | spectrum_manager, run_manager, cli, dispatch_cli_args, shared_settings |
| `src/settings.rs` | SharedSettings, read_settings |

## Connected Communities

- **gui +2 dirs · push** (23 cross-edges)
- **src +1 dirs · test_settings_categories_paths_…** (10 cross-edges)
- **gui +4 dirs · label** (9 cross-edges)
- **src +4 dirs** (8 cross-edges)
- **src +2 dirs · test_indexer_file_index_and_imp…** (6 cross-edges)
- **gui +2 dirs · run** (5 cross-edges)
- **gui · MeasureScreen** (4 cross-edges)
- **src +2 dirs · test_gps_new_mock_poll_and_form…** (4 cross-edges)
- **src · test_log_buffer_and_runtime_tog…** (3 cross-edges)
- **gui +3 dirs · test_roi_manager_crud_fitting_g…** (3 cross-edges)
- **core · ExportOutcome** (3 cross-edges)
- **src +2 dirs · test_bounded_deque_and_spectrog…** (2 cross-edges)
- **src +1 dirs · test_builtins_registry_file_loa…** (2 cross-edges)
- **clients/link +5 dirs** (2 cross-edges)
- **core · emit** (2 cross-edges)
- **gui · format_duration_unit** (2 cross-edges)
- **gui · MapTrack** (1 cross-edges)
- **gui · test_custom_url_source** (1 cross-edges)
- **gui +9 dirs** (1 cross-edges)
- **gui +3 dirs · CountField** (1 cross-edges)
- **gui · MapScreen** (1 cross-edges)
- **gui · SpectrogramRoisTab** (1 cross-edges)
- **utils/file_io +3 dirs** (1 cross-edges)
- **core +1 dirs · DataLibraryWindow** (1 cross-edges)
- **gui +1 dirs · build** (1 cross-edges)
- **gui · ReportFormDialog** (1 cross-edges)
- **gui · render_sections_with_registry** (1 cross-edges)
- **gui · test_color_scheme_and_rotator** (1 cross-edges)
- **gui · EfficiencySource** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-87")
explore(operation:"context", task:"understand gui +2 dirs · render", format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

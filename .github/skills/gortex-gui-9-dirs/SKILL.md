---
name: gortex-gui-9-dirs
description: "Work in the gui +9 dirs area — 297 symbols across 33 files (57% cohesion)"
---

# gui +9 dirs

297 symbols | 33 files | 57% cohesion

## When to Use

Use this skill when working on files in:
- `src/app.rs`
- `src/clients/device_wrapper_base.rs`
- `src/clients/devices/digibase/protocol.rs`
- `src/clients/devices/raysid/protocol.rs`
- `src/clients/devices/raysid/tests.rs`
- `src/clients/link/mock.rs`
- `src/clients/link/policy.rs`
- `src/containers/nuclide.rs`
- `src/core/io_manager.rs`
- `src/core/nuclide_library.rs`
- `src/core/run_manager.rs`
- `src/core/spectogram_manager.rs`
- `src/gui/calibration_window.rs`
- `src/gui/connection_windows.rs`
- `src/gui/data_library.rs`
- `src/gui/detectors_tab.rs`
- `src/gui/measure_screen.rs`
- `src/gui/menu_bar.rs`
- `src/gui/plot_screen.rs`
- `src/gui/resolution_window.rs`
- `src/gui/settings_window.rs`
- `src/gui/spectrogram_rois_tab.rs`
- `src/gui/spectrum_plot.rs`
- `src/logging.rs`
- `src/settings.rs`
- `src/spectogram.rs`
- `src/theme_manager.rs`
- `src/utils/file_io/base_parser.rs`
- `src/utils/file_io/db_parser.rs`
- `src/utils/file_io/export.rs`
- `src/utils/file_io/nuclide_loader.rs`
- `src/utils/file_io/xml_parser.rs`
- `src/utils/numerics/calibration/energy.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/app.rs` | Debug, Clone, Eq, Copy, PartialEq, ... |
| `src/clients/device_wrapper_base.rs` | SupportedSetting, Calibration, HvAndAmp |
| `src/clients/devices/digibase/protocol.rs` | Off, Coincidence, ExtGateMode, Enabled |
| `src/clients/devices/raysid/protocol.rs` | DecodedSpectrumChunk, DecodedCps, counts, end_ch, uptime_secs, ... |
| `src/clients/devices/raysid/tests.rs` | test_decode_status_and_meta |
| `src/clients/link/mock.rs` | fail_next_recv, fail_next_send, incoming_queue, reconnect_count, fail_next_reconnect, ... |
| `src/clients/link/policy.rs` | Exponential, ReconnectLimit, BackoffStrategy, 0, 0, ... |
| `src/containers/nuclide.rs` | NuclearDecay, Hash, Annihilation, EmissionOrigin |
| `src/core/io_manager.rs` | Xlsx, Xml, Csv, ExportFormat |
| `src/core/nuclide_library.rs` | NuclideLibraryEvent, ViewCheckChanged, intensity_micro, color, energy_micro, ... |
| `src/core/run_manager.rs` | rssi, UsbDeviceInfo, BleDeviceInfo, scan_all_usb, address, ... |
| `src/core/spectogram_manager.rs` | MappingBuffer, alias, emission, gps, SpectrogramRoi, ... |
| `src/gui/calibration_window.rs` | roi_name, CalibrationRow, nuclide, measured, reference, ... |
| `src/gui/connection_windows.rs` | DigiBase, ALL, rssi, Auto, product_id, ... |
| `src/gui/data_library.rs` | name, name, EditRoiState, remark, path, ... |
| `src/gui/detectors_tab.rs` | status, state, DetectorRowState |
| `src/gui/measure_screen.rs` | connection, battery, state, DetectorStatusSnapshot |
| `src/gui/menu_bar.rs` | view_realtime_avg_line, show_cursor_emissions, track_current_location, show_roi_labels, MenuBarViewState, ... |
| `src/gui/plot_screen.rs` | Tabbed, PlotMode, Combined |
| `src/gui/resolution_window.rs` | ResolutionPlotMode, ResVsInvSqrtE, rebuild_plot, render_plot_mode_bar, ui, ... |
| `src/gui/settings_window.rs` | headless_scan_length, load_instrument, ui_scan_length, spectrum_update_delay_s, Both, ... |
| `src/gui/spectrogram_rois_tab.rs` | CalcRoi, sg2, CalcOp, Sub, roi2, ... |
| `src/gui/spectrum_plot.rs` | value, color, FeatureLine |
| `src/logging.rs` | field, value, record_debug |
| `src/settings.rs` | spectrum_view_emission_lines_to_cursor, is_si, spectrum_view_show_roi_labels, Temp, spectrum_view_cursor |
| `src/spectogram.rs` | Loaded, map_save_extra_gps_data, Active, SpectrogramState, deque_length, ... |
| `src/theme_manager.rs` | ThemeChanged, name, ThemeManagerEvent |
| `src/utils/file_io/base_parser.rs` | 0, 0, Unique, get_instrument, Generic, ... |
| `src/utils/file_io/db_parser.rs` | channels, created, concat, meta, calibration, ... |
| `src/utils/file_io/export.rs` | Empty, Rounded, 0, rois, 0, ... |
| `src/utils/file_io/nuclide_loader.rs` | parse_emission_origin, s |
| `src/utils/file_io/xml_parser.rs` | parse_emission_origin, s |
| `src/utils/numerics/calibration/energy.rs` | x_axis, reference_channels, coefficients, CalibrationResult, reference_energies |

## Connected Communities

- **gui +4 dirs · label** (5 cross-edges)
- **core +2 dirs · Roi** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-1")
explore(operation:"context", task:"understand gui +9 dirs", format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

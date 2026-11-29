---
name: gortex-utils-file-io-3-dirs
description: "Work in the utils/file_io +3 dirs area — 136 symbols across 12 files (67% cohesion)"
---

# utils/file_io +3 dirs

136 symbols | 12 files | 67% cohesion

## When to Use

Use this skill when working on files in:
- `src/containers/converters.rs`
- `src/containers/spectrum.rs`
- `src/core/roi_manager.rs`
- `src/gui/deconvolution_window.rs`
- `src/gui/measure_screen.rs`
- `src/gui/spectrum_plot.rs`
- `src/utils/file_io/base_parser.rs`
- `src/utils/file_io/export.rs`
- `src/utils/file_io/n42_report_writer.rs`
- `src/utils/file_io/spe_parser.rs`
- `src/utils/file_io/tka_parser.rs`
- `src/utils/file_io/xml_parser.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/containers/converters.rs` | convert_background_to_spectrum, test_convert_background_to_spectrum_success, original, test_convert_background_to_spectrum_panics_without_background |
| `src/containers/spectrum.rs` | roi_tag, color_background, y_axis, roi, instrument, ... |
| `src/core/roi_manager.rs` | fit_roi_group, bounds, fg_live_time, x_axis, optimizer_use_chi2_weight, ... |
| `src/gui/deconvolution_window.rs` | test_deconvolution_workers_and_helpers |
| `src/gui/measure_screen.rs` | export_report_to_path, path, to_ground_measurement |
| `src/gui/spectrum_plot.rs` | cps, spectrum_manager, scaled_bkg_sub, test_kittest_spectrum_plot_toolbar_and_helpers, scale, ... |
| `src/utils/file_io/base_parser.rs` | DummyParser, get_spectrum, get_spectrum |
| `src/utils/file_io/export.rs` | spectrum_rows, spectrum, background_rows, test_csv_and_xlsx_export_spectrum_and_rois, spectrum |
| `src/utils/file_io/n42_report_writer.rs` | new, N42ReportWriter, report, spectrum, inner, ... |
| `src/utils/file_io/spe_parser.rs` | build_spe_spectrum, meas_date, calib, live_time, data, ... |
| `src/utils/file_io/tka_parser.rs` | get_spectrum |
| `src/utils/file_io/xml_parser.rs` | calibration, get_background_spectrum, instrument_class_code, instrument_model, get_header, ... |

## Entry Points

- `src/gui/spectrum_plot.rs::test_kittest_spectrum_plot_toolbar_and_helpers`
- `src/containers/spectrum.rs::test_spectrum_lifecycle_calibration_and_data_accessors`

## Connected Communities

- **gui +2 dirs · run** (12 cross-edges)
- **gui +4 dirs · label** (4 cross-edges)
- **devices/digibase +3 dirs** (3 cross-edges)
- **gui · SpectrumPlotState** (3 cross-edges)
- **core +1 dirs · test_spectrum_manager_lifecycle…** (3 cross-edges)
- **gui · DeconvolutionWindow** (2 cross-edges)
- **utils/file_io · push** (2 cross-edges)
- **src +1 dirs · test_builtins_registry_file_loa…** (2 cross-edges)
- **gui · for_spectrum** (2 cross-edges)
- **utils/file_io · format_text_report** (1 cross-edges)
- **utils · save_instrument_to_library** (1 cross-edges)
- **containers +2 dirs** (1 cross-edges)
- **gui · render_toolbar** (1 cross-edges)
- **core +2 dirs · Roi** (1 cross-edges)
- **gui +4 dirs · test_instrument_library_crud_up…** (1 cross-edges)
- **src +1 dirs · test_settings_categories_paths_…** (1 cross-edges)
- **gui +1 dirs · Event** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-101")
explore(operation:"context", task:"understand utils/file_io +3 dirs", format:"gcx")
relations(operation:"usages", target:{symbol:"src/gui/spectrum_plot.rs::test_kittest_spectrum_plot_toolbar_and_helpers"}, format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

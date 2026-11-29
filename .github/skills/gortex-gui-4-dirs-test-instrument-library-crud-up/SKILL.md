---
name: gortex-gui-4-dirs-test-instrument-library-crud-up
description: "Work in the gui +4 dirs · test_instrument_library_crud_up… area — 180 symbols across 9 files (73% cohesion)"
---

# gui +4 dirs · test_instrument_library_crud_up…

180 symbols | 9 files | 73% cohesion

## When to Use

Use this skill when working on files in:
- `src/containers/instrument.rs`
- `src/containers/physure_helper.rs`
- `src/core/instrument_library.rs`
- `src/gui/data_library.rs`
- `src/gui/deconvolution_window.rs`
- `src/gui/efficiency_window.rs`
- `src/gui/resolution_window.rs`
- `src/utils/file_io/xml_parser.rs`
- `src/utils/numerics/calibration/physics_models.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/containers/instrument.rs` | manufacturer, calibration_poly_order, int_efficiency_description, int_efficiency_eff_points, response_matrix_shape, ... |
| `src/containers/physure_helper.rs` | dimensionless, cm |
| `src/core/instrument_library.rs` | key, update_via_json, name, kind, check_kind, ... |
| `src/gui/data_library.rs` | model, EditInstrumentState, is_unique, state, key, ... |
| `src/gui/deconvolution_window.rs` | io_manager, spectrum_manager, refresh_lists |
| `src/gui/efficiency_window.rs` | assign_to_instruments, ui, io_manager, spectrum_manager, render_contents, ... |
| `src/gui/resolution_window.rs` | io_manager, include_all_of_model, assign_to_instruments |
| `src/utils/file_io/xml_parser.rs` | InstrumentData, ParsedResolution, Unique, 0, get_instrument, ... |
| `src/utils/numerics/calibration/physics_models.rs` | ResolutionSignature, as_str, KOverSqrtE, f, expected_params, ... |

## Entry Points

- `src/core/instrument_library.rs::test_instrument_library_crud_updates_and_errors`

## Connected Communities

- **gui +4 dirs · label** (13 cross-edges)
- **core +2 dirs · Roi** (6 cross-edges)
- **core · emit** (5 cross-edges)
- **core +1 dirs · test_spectrum_manager_lifecycle…** (4 cross-edges)
- **core +1 dirs · DataLibraryWindow** (3 cross-edges)
- **gui +2 dirs · run** (3 cross-edges)
- **core · ExportOutcome** (2 cross-edges)
- **gui +2 dirs · render** (2 cross-edges)
- **core +2 dirs · open** (2 cross-edges)
- **utils/file_io +3 dirs** (2 cross-edges)
- **gui +3 dirs · test_roi_manager_crud_fitting_g…** (2 cross-edges)
- **core +2 dirs · AppEvent** (1 cross-edges)
- **gui +3 dirs · CountField** (1 cross-edges)
- **containers +2 dirs** (1 cross-edges)
- **utils · save_instrument_to_library** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-39")
explore(operation:"context", task:"understand gui +4 dirs · test_instrument_library_crud_up…", format:"gcx")
relations(operation:"usages", target:{symbol:"src/core/instrument_library.rs::test_instrument_library_crud_updates_and_errors"}, format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

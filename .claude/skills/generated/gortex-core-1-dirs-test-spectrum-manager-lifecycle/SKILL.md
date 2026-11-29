---
name: gortex-core-1-dirs-test-spectrum-manager-lifecycle
description: "Work in the core +1 dirs · test_spectrum_manager_lifecycle… area — 129 symbols across 4 files (66% cohesion)"
---

# core +1 dirs · test_spectrum_manager_lifecycle…

129 symbols | 4 files | 66% cohesion

## When to Use

Use this skill when working on files in:
- `src/core/io_manager.rs`
- `src/core/spectrum_manager.rs`
- `src/gui/data_library.rs`
- `src/gui/efficiency_window.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/core/io_manager.rs` | get_mut, path |
| `src/core/spectrum_manager.rs` | VisibilityChanged, import_spectrum_as_background, 0, set_background_spectrum, color_rotation, ... |
| `src/gui/data_library.rs` | load_spectrums, io_manager, paths, spectrum_manager |
| `src/gui/efficiency_window.rs` | make_spectrum_manager_with_peaks |

## Entry Points

- `src/core/spectrum_manager.rs::test_spectrum_manager_lifecycle_events_and_import`

## Connected Communities

- **utils/file_io +3 dirs** (5 cross-edges)
- **gui +2 dirs · run** (4 cross-edges)
- **gui +4 dirs · label** (3 cross-edges)
- **core +2 dirs · Roi** (3 cross-edges)
- **gui +4 dirs · test_instrument_library_crud_up…** (2 cross-edges)
- **core +2 dirs · AppEvent** (2 cross-edges)
- **containers/roi +2 dirs** (1 cross-edges)
- **core +2 dirs · open** (1 cross-edges)
- **gui · test_color_scheme_and_rotator** (1 cross-edges)
- **gui +3 dirs · test_roi_manager_crud_fitting_g…** (1 cross-edges)
- **src +2 dirs · test_indexer_file_index_and_imp…** (1 cross-edges)
- **gui +2 dirs · push** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-49")
explore(operation:"context", task:"understand core +1 dirs · test_spectrum_manager_lifecycle…", format:"gcx")
relations(operation:"usages", target:{symbol:"src/core/spectrum_manager.rs::test_spectrum_manager_lifecycle_events_and_import"}, format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

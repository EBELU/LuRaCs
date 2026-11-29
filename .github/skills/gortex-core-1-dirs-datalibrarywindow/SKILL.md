---
name: gortex-core-1-dirs-datalibrarywindow
description: "Work in the core +1 dirs · DataLibraryWindow area — 164 symbols across 3 files (75% cohesion)"
---

# core +1 dirs · DataLibraryWindow

164 symbols | 3 files | 75% cohesion

## When to Use

Use this skill when working on files in:
- `src/core/instrument_library.rs`
- `src/core/io_manager.rs`
- `src/gui/data_library.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/core/instrument_library.rs` | key, remove_instrument |
| `src/core/io_manager.rs` | generic_instrument_library, unique_instrument_library_dir, IoManager, close, unique_instrument_library, ... |
| `src/gui/data_library.rs` | selected, start_edit_roi, use_file_name, selected_spectrograms, run_manager, ... |

## Connected Communities

- **gui +4 dirs · label** (21 cross-edges)
- **core +2 dirs · open** (5 cross-edges)
- **gui +2 dirs · render** (5 cross-edges)
- **src +2 dirs · test_indexer_file_index_and_imp…** (3 cross-edges)
- **src +4 dirs** (3 cross-edges)
- **core +1 dirs · test_spectrum_manager_lifecycle…** (2 cross-edges)
- **core · emit** (2 cross-edges)
- **core · ExportOutcome** (2 cross-edges)
- **gui +2 dirs · run** (2 cross-edges)
- **gui +4 dirs · test_instrument_library_crud_up…** (2 cross-edges)
- **utils/file_io +1 dirs · export_full_xlsx** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-58")
explore(operation:"context", task:"understand core +1 dirs · DataLibraryWindow", format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

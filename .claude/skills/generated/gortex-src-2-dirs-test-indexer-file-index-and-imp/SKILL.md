---
name: gortex-src-2-dirs-test-indexer-file-index-and-imp
description: "Work in the src +2 dirs · test_indexer_file_index_and_imp… area — 199 symbols across 5 files (75% cohesion)"
---

# src +2 dirs · test_indexer_file_index_and_imp…

199 symbols | 5 files | 75% cohesion

## When to Use

Use this skill when working on files in:
- `src/core/io_manager.rs`
- `src/gui/menu_bar.rs`
- `src/logging.rs`
- `src/main.rs`
- `src/settings.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/core/io_manager.rs` | build_import_library_dialog, kind, path_pattern, path, events, ... |
| `src/gui/menu_bar.rs` | open_import_dialog, app, app, ctx, dispatch_import_outcomes, ... |
| `src/logging.rs` | text, on_event, fields, record_str, MsgVisitor, ... |
| `src/main.rs` | test_save_fns_and_file_index_dispatch_loads_instruments, test_bootstrap_helpers_dispatch_cli_and_shutdown, main, paths, settings, ... |
| `src/settings.rs` | Err |

## Entry Points

- `src/core/io_manager.rs::test_indexer_file_index_and_importer_exporter`
- `src/core/io_manager.rs::test_io_manager_filters_builders_rename_overwrite_and_tabbed_rois`

## Connected Communities

- **utils/file_io +3 dirs** (13 cross-edges)
- **gui +4 dirs · test_instrument_library_crud_up…** (10 cross-edges)
- **core +2 dirs · AppEvent** (8 cross-edges)
- **gui +2 dirs · render** (6 cross-edges)
- **gui +2 dirs · run** (4 cross-edges)
- **core · ExportOutcome** (4 cross-edges)
- **src +2 dirs · test_bounded_deque_and_spectrog…** (4 cross-edges)
- **src +1 dirs · test_settings_categories_paths_…** (3 cross-edges)
- **src · test_log_buffer_and_runtime_tog…** (3 cross-edges)
- **src +4 dirs** (3 cross-edges)
- **core +2 dirs · open** (3 cross-edges)
- **utils · save_instrument_to_library** (2 cross-edges)
- **core +1 dirs · DataLibraryWindow** (2 cross-edges)
- **src +2 dirs · poll** (2 cross-edges)
- **core +2 dirs · Roi** (2 cross-edges)
- **core +1 dirs · test_spectrum_manager_lifecycle…** (2 cross-edges)
- **gui +2 dirs · push** (1 cross-edges)
- **gui +4 dirs · label** (1 cross-edges)
- **clients · MockLink** (1 cross-edges)
- **utils/file_io · parse · tka_parser** (1 cross-edges)
- **utils/file_io +1 dirs · export_full_xlsx** (1 cross-edges)
- **utils/file_io · parse · spe_parser** (1 cross-edges)
- **devices/digibase +3 dirs** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-41")
explore(operation:"context", task:"understand src +2 dirs · test_indexer_file_index_and_imp…", format:"gcx")
relations(operation:"usages", target:{symbol:"src/core/io_manager.rs::test_indexer_file_index_and_importer_exporter"}, format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

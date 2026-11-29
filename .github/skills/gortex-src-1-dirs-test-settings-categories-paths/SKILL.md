---
name: gortex-src-1-dirs-test-settings-categories-paths
description: "Work in the src +1 dirs · test_settings_categories_paths_… area — 201 symbols across 8 files (83% cohesion)"
---

# src +1 dirs · test_settings_categories_paths_…

201 symbols | 8 files | 83% cohesion

## When to Use

Use this skill when working on files in:
- `src/app.rs`
- `src/gui/settings_window.rs`
- `src/gui/spectogram_screen.rs`
- `src/gui/spectrogram_rois_tab.rs`
- `src/gui/spectrum_plot.rs`
- `src/main.rs`
- `src/settings.rs`
- `src/spectogram.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/app.rs` | make_headless_app, dir |
| `src/gui/settings_window.rs` | size, color_scheme_label, from_settings, pen, ctx, ... |
| `src/gui/spectogram_screen.rs` | make_test_settings, dir |
| `src/gui/spectrogram_rois_tab.rs` | test_spectrogram_rois_tab_kittest_ui |
| `src/gui/spectrum_plot.rs` | make_test_settings, dir |
| `src/main.rs` | headless, load_settings, test_settings, tag |
| `src/settings.rs` | v, theme, wrapper_name, category, save, ... |
| `src/spectogram.rs` | T, zlib_decompress, Result, data |

## Entry Points

- `src/settings.rs::test_settings_category_parsing_roundtrip_connections_and_builder`
- `src/settings.rs::test_settings_categories_paths_updates_and_persistence`
- `src/gui/settings_window.rs::test_settings_dialog_kittest_sections_and_helpers`

## Connected Communities

- **gui +2 dirs · run** (14 cross-edges)
- **src · test_log_buffer_and_runtime_tog…** (6 cross-edges)
- **gui +4 dirs · label** (6 cross-edges)
- **containers +4 dirs · Deserialize** (4 cross-edges)
- **gui · SpectrogramRoisTab** (3 cross-edges)
- **gui +1 dirs · build** (2 cross-edges)
- **src +2 dirs · test_bounded_deque_and_spectrog…** (2 cross-edges)
- **src +4 dirs** (2 cross-edges)
- **gui · render_sections_with_registry** (1 cross-edges)
- **src +2 dirs · test_indexer_file_index_and_imp…** (1 cross-edges)
- **src +1 dirs · test_builtins_registry_file_loa…** (1 cross-edges)
- **gui +2 dirs · render** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-108")
explore(operation:"context", task:"understand src +1 dirs · test_settings_categories_paths_…", format:"gcx")
relations(operation:"usages", target:{symbol:"src/settings.rs::test_settings_category_parsing_roundtrip_connections_and_builder"}, format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

---
name: gortex-src-1-dirs-test-builtins-registry-file-loa
description: "Work in the src +1 dirs · test_builtins_registry_file_loa… area — 119 symbols across 4 files (80% cohesion)"
---

# src +1 dirs · test_builtins_registry_file_loa…

119 symbols | 4 files | 80% cohesion

## When to Use

Use this skill when working on files in:
- `src/gui/deconvolution_window.rs`
- `src/gui/settings_window.rs`
- `src/settings.rs`
- `src/theme_manager.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/gui/deconvolution_window.rs` | path, load_response_npz, ResponseData |
| `src/gui/settings_window.rs` | registry, ui, render_theme_with_registry |
| `src/settings.rs` | color_rotator_scheme, font_size, Theme, name |
| `src/theme_manager.rs` | set_theme_by_name, theme, apply_definition, name, ThemeDefinition, ... |

## Entry Points

- `src/theme_manager.rs::test_builtins_registry_file_loading_and_manager`

## Connected Communities

- **src +2 dirs · test_bounded_deque_and_spectrog…** (7 cross-edges)
- **src · test_log_buffer_and_runtime_tog…** (4 cross-edges)
- **gui +1 dirs · build** (2 cross-edges)
- **src +1 dirs · test_settings_categories_paths_…** (2 cross-edges)
- **devices/digibase +3 dirs** (1 cross-edges)
- **gui +4 dirs · label** (1 cross-edges)
- **src +2 dirs · test_gps_new_mock_poll_and_form…** (1 cross-edges)
- **gui +2 dirs · run** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-113")
explore(operation:"context", task:"understand src +1 dirs · test_builtins_registry_file_loa…", format:"gcx")
relations(operation:"usages", target:{symbol:"src/theme_manager.rs::test_builtins_registry_file_loading_and_manager"}, format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

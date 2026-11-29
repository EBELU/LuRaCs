---
name: gortex-gui-2-dirs-push
description: "Work in the gui +2 dirs · push area — 122 symbols across 13 files (63% cohesion)"
---

# gui +2 dirs · push

122 symbols | 13 files | 63% cohesion

## When to Use

Use this skill when working on files in:
- `src/core/nuclide_library.rs`
- `src/gui/console_tab.rs`
- `src/gui/events.rs`
- `src/gui/isotopics_tab.rs`
- `src/gui/map_screen.rs`
- `src/gui/measure_screen.rs`
- `src/gui/menu_bar.rs`
- `src/gui/plot_screen.rs`
- `src/gui/resolution_window.rs`
- `src/gui/spectogram_screen.rs`
- `src/gui/spectrum_info_tab.rs`
- `src/gui/spectrum_plot.rs`
- `src/utils/file_io/db_parser.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/core/nuclide_library.rs` | get_nuclide, id |
| `src/gui/console_tab.rs` | devices, execute, cmd, spectrum_manager |
| `src/gui/events.rs` | events, event, push, GuiEventQueue |
| `src/gui/isotopics_tab.rs` | ensure_rows, nuclide_display_name, nuclide, spectrum_manager |
| `src/gui/map_screen.rs` | ts_col, ts, content, parse_rctrk, RctrkLayout, ... |
| `src/gui/measure_screen.rs` | rt, spectrum_update_delay, update_real_time |
| `src/gui/menu_bar.rs` | ui, state, draw_menus |
| `src/gui/plot_screen.rs` | spectrum_manager, intensity_percent, NuclideMatch, spectrum_manager, settings, ... |
| `src/gui/resolution_window.rs` | peaks, calculate, predicted, observed, r_squared, ... |
| `src/gui/spectogram_screen.rs` | interval, remark, ui, db_name, render_controls, ... |
| `src/gui/spectrum_info_tab.rs` | val, format_large_u64 |
| `src/gui/spectrum_plot.rs` | spectrum_manager, request_reset, collect_markers, width, MarkerData, ... |
| `src/utils/file_io/db_parser.rs` | build_test_db_connection |

## Connected Communities

- **gui +4 dirs · label** (28 cross-edges)
- **core +1 dirs · test_spectrum_manager_lifecycle…** (4 cross-edges)
- **gui +3 dirs · test_roi_manager_crud_fitting_g…** (3 cross-edges)
- **containers +2 dirs** (3 cross-edges)
- **gui +9 dirs** (2 cross-edges)
- **gui +2 dirs · run** (2 cross-edges)
- **gui · IsotopicsTab** (1 cross-edges)
- **gui +1 dirs · build** (1 cross-edges)
- **gui · for_spectrum** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-85")
explore(operation:"context", task:"understand gui +2 dirs · push", format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

---
name: gortex-gui-3-dirs-test-roi-manager-crud-fitting-g
description: "Work in the gui +3 dirs · test_roi_manager_crud_fitting_g… area — 302 symbols across 10 files (81% cohesion)"
---

# gui +3 dirs · test_roi_manager_crud_fitting_g…

302 symbols | 10 files | 81% cohesion

## When to Use

Use this skill when working on files in:
- `src/clients/devices/identifinder/protocol.rs`
- `src/containers/roi/roi_event.rs`
- `src/containers/roi/roi_view.rs`
- `src/containers/roi/roi_view_state.rs`
- `src/core/instrument_library.rs`
- `src/core/roi_manager.rs`
- `src/gui/modals.rs`
- `src/gui/peak_features_window.rs`
- `src/gui/plot_screen.rs`
- `src/gui/spectrum_plot.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/clients/devices/identifinder/protocol.rs` | Default |
| `src/containers/roi/roi_event.rs` | RoiEvent, 0, Selected, 0, hi, ... |
| `src/containers/roi/roi_view.rs` | data_x, color, hit, plot_response, interaction, ... |
| `src/containers/roi/roi_view_state.rs` | Upper, tag, edge, Editing, grab_x, ... |
| `src/core/instrument_library.rs` | key, contains |
| `src/core/roi_manager.rs` | bkg_type, tag, BkgSubChanged, x_high, alias, ... |
| `src/gui/modals.rs` | stack, State, actions |
| `src/gui/peak_features_window.rs` | calls, win, State |
| `src/gui/plot_screen.rs` | on_roi_created, spectrum_manager, tag, settings |
| `src/gui/spectrum_plot.rs` | create_and_select_roi, state, spectrum_manager, handle_roi_events, roi_events, ... |

## Entry Points

- `src/containers/roi/roi_view.rs::test_draw_rois_headless_egui`
- `src/core/roi_manager.rs::test_roi_manager_crud_fitting_groups_and_events`
- `src/containers/roi/roi_view.rs::test_draw_rois_active_edge_and_locked_roi`
- `src/containers/roi/roi_view.rs::test_hit_test_rois_and_apply_drag`

## Connected Communities

- **core +2 dirs · Roi** (10 cross-edges)
- **core +1 dirs · test_spectrum_manager_lifecycle…** (9 cross-edges)
- **core +2 dirs · AppEvent** (7 cross-edges)
- **utils/file_io +3 dirs** (5 cross-edges)
- **containers +2 dirs** (4 cross-edges)
- **gui +4 dirs · label** (4 cross-edges)
- **gui +4 dirs · test_instrument_library_crud_up…** (2 cross-edges)
- **src +2 dirs · test_gps_new_mock_poll_and_form…** (1 cross-edges)
- **devices/digibase +3 dirs** (1 cross-edges)
- **gui +2 dirs · push** (1 cross-edges)
- **gui · render_toolbar** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-36")
explore(operation:"context", task:"understand gui +3 dirs · test_roi_manager_crud_fitting_g…", format:"gcx")
relations(operation:"usages", target:{symbol:"src/containers/roi/roi_view.rs::test_draw_rois_headless_egui"}, format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

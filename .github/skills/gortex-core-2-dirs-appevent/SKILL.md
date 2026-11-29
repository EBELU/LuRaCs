---
name: gortex-core-2-dirs-appevent
description: "Work in the core +2 dirs · AppEvent area — 194 symbols across 8 files (65% cohesion)"
---

# core +2 dirs · AppEvent

194 symbols | 8 files | 65% cohesion

## When to Use

Use this skill when working on files in:
- `src/app.rs`
- `src/core/events.rs`
- `src/core/roi_manager.rs`
- `src/core/run_manager.rs`
- `src/gui/detectors_tab.rs`
- `src/gui/map_screen.rs`
- `src/gui/real_time_values.rs`
- `src/main.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/app.rs` | dispatch_all_events, ctx |
| `src/core/events.rs` | 0, AddRoi, inbox, spectrum_mgr, name, ... |
| `src/core/roi_manager.rs` | handle_event, use_chi2, event, spectra, calculate_roi_groups, ... |
| `src/core/run_manager.rs` | name, error, roi, GpsConnection, data, ... |
| `src/gui/detectors_tab.rs` | name, new, on_state_updated, DetectorsTab, status, ... |
| `src/gui/map_screen.rs` | on_roi_added, roi |
| `src/gui/real_time_values.rs` | device_removed, name |
| `src/main.rs` | spectrum_manager, run_headless, shared_settings, io_manager, run_manager |

## Entry Points

- `src/core/events.rs::test_event_dispatcher_queue`

## Connected Communities

- **gui +3 dirs · test_roi_manager_crud_fitting_g…** (12 cross-edges)
- **src +4 dirs** (12 cross-edges)
- **gui +1 dirs · build** (10 cross-edges)
- **src +1 dirs · test_settings_categories_paths_…** (9 cross-edges)
- **src +1 dirs · test_builtins_registry_file_loa…** (7 cross-edges)
- **core +1 dirs · test_spectrum_manager_lifecycle…** (7 cross-edges)
- **gui · MapScreen** (6 cross-edges)
- **gui +2 dirs · render** (5 cross-edges)
- **gui · MeasureScreen** (5 cross-edges)
- **src +2 dirs · test_indexer_file_index_and_imp…** (4 cross-edges)
- **gui +2 dirs · run** (4 cross-edges)
- **utils/file_io +3 dirs** (3 cross-edges)
- **gui · SpectrogramRoisTab** (3 cross-edges)
- **utils · save_instrument_to_library** (3 cross-edges)
- **gui +4 dirs · test_instrument_library_crud_up…** (3 cross-edges)
- **gui · RealTimeValuesTab** (2 cross-edges)
- **core +2 dirs · Roi** (2 cross-edges)
- **gui +2 dirs · push** (1 cross-edges)
- **gui +4 dirs · label** (1 cross-edges)
- **src +2 dirs · test_gps_new_mock_poll_and_form…** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-37")
explore(operation:"context", task:"understand core +2 dirs · AppEvent", format:"gcx")
relations(operation:"usages", target:{symbol:"src/core/events.rs::test_event_dispatcher_queue"}, format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

---
name: gortex-src-4-dirs
description: "Work in the src +4 dirs area — 111 symbols across 10 files (60% cohesion)"
---

# src +4 dirs

111 symbols | 10 files | 60% cohesion

## When to Use

Use this skill when working on files in:
- `src/app.rs`
- `src/clients/device_wrapper_base.rs`
- `src/clients/runner/mod.rs`
- `src/core/events.rs`
- `src/core/run_manager.rs`
- `src/gui/efficiency_window.rs`
- `src/gui/spectogram_screen.rs`
- `src/main.rs`
- `src/settings.rs`
- `src/spectogram.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/app.rs` | render_windows, events, handle_spectrogram_events, ui |
| `src/clients/device_wrapper_base.rs` | name, name, data, PollFailed, PollBehindSchedule, ... |
| `src/clients/runner/mod.rs` | try_send_command, cmd |
| `src/core/events.rs` | event, send |
| `src/core/run_manager.rs` | device_event_rx, has_gps, emit, name, RunManager, ... |
| `src/gui/efficiency_window.rs` | spectrum_manager, render, io_manager, ui |
| `src/gui/spectogram_screen.rs` | spectrum_name, db_name, RequestExportAccumulated, db_name, remark, ... |
| `src/main.rs` | shared_settings, shutdown_all, run_manager |
| `src/settings.rs` | history_length, Spectrogram, roi_display_duration_s |
| `src/spectogram.rs` | receive_gps, device_id, data, default |

## Entry Points

- `src/core/run_manager.rs::test_run_manager_devices_gps_spectrogram_and_poll`
- `src/core/run_manager.rs::test_run_manager_error_paths_runner_events_and_gps_forwarding`

## Connected Communities

- **src +2 dirs · test_bounded_deque_and_spectrog…** (12 cross-edges)
- **gui +4 dirs · label** (7 cross-edges)
- **gui +2 dirs · render** (7 cross-edges)
- **src +2 dirs · test_gps_new_mock_poll_and_form…** (5 cross-edges)
- **gui +2 dirs · run** (5 cross-edges)
- **core · test_spectrogram_manager_rois_a…** (5 cross-edges)
- **core +1 dirs · test_spectrum_manager_lifecycle…** (5 cross-edges)
- **core +2 dirs · AppEvent** (4 cross-edges)
- **core +2 dirs · Roi** (4 cross-edges)
- **devices/digibase +3 dirs** (3 cross-edges)
- **core +1 dirs · DataLibraryWindow** (2 cross-edges)
- **core · emit** (2 cross-edges)
- **src +1 dirs · test_settings_categories_paths_…** (2 cross-edges)
- **gui +4 dirs · test_instrument_library_crud_up…** (1 cross-edges)
- **gui +2 dirs · push** (1 cross-edges)
- **clients/link +5 dirs** (1 cross-edges)
- **core +2 dirs · open** (1 cross-edges)
- **gui · PeakFeaturesWindow** (1 cross-edges)
- **gui · UsbWindow** (1 cross-edges)
- **gui · DeconvolutionWindow** (1 cross-edges)
- **src +2 dirs · test_indexer_file_index_and_imp…** (1 cross-edges)
- **gui · DocumentationWindow** (1 cross-edges)
- **gui · render** (1 cross-edges)
- **gui · BluetoothWindow** (1 cross-edges)
- **gui · DriverLibraryDialog** (1 cross-edges)
- **gui · show_connection_viewport** (1 cross-edges)
- **clients · MockLink** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-47")
explore(operation:"context", task:"understand src +4 dirs", format:"gcx")
relations(operation:"usages", target:{symbol:"src/core/run_manager.rs::test_run_manager_devices_gps_spectrogram_and_poll"}, format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

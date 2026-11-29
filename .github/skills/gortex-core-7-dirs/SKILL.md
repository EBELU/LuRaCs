---
name: gortex-core-7-dirs
description: "Work in the core +7 dirs area — 169 symbols across 17 files (69% cohesion)"
---

# core +7 dirs

169 symbols | 17 files | 69% cohesion

## When to Use

Use this skill when working on files in:
- `src/clients/device_wrapper_base.rs`
- `src/clients/devices/detective_x/driver.rs`
- `src/clients/devices/detective_x/mod.rs`
- `src/clients/devices/detective_x/protocol.rs`
- `src/clients/devices/detective_x/tests.rs`
- `src/clients/devices/identifinder/driver.rs`
- `src/clients/devices/radiacode/protocol.rs`
- `src/clients/devices/radiacode/tests.rs`
- `src/clients/runner/mod.rs`
- `src/containers/roi/roi_types.rs`
- `src/core/instrument_library.rs`
- `src/core/io_manager.rs`
- `src/core/nuclide_library.rs`
- `src/core/run_manager.rs`
- `src/core/spectogram_manager.rs`
- `src/core/spectrum_manager.rs`
- `src/gui/detectors_tab.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/clients/device_wrapper_base.rs` | 0, default, NotSupported, TimeoutAll, WrappedStatusPackage, ... |
| `src/clients/devices/detective_x/driver.rs` | read_realtime, read_spectrum, base_url, path, _data, ... |
| `src/clients/devices/detective_x/mod.rs` | connect_network, use_gps, address |
| `src/clients/devices/detective_x/protocol.rs` | resp, measurement, unit, is_micro_sv_per_hour, parse_iso_duration, ... |
| `src/clients/devices/detective_x/tests.rs` | test_detective_x_http_error_status, recorded_requests, base_url, test_detective_x_http_link_connect_network_and_protocol_errors, test_detective_x_realtime_mojibake_unit, ... |
| `src/clients/devices/identifinder/driver.rs` | err, map_reqwest_err |
| `src/clients/devices/radiacode/protocol.rs` | decode_counts_v1, decode_data_buf, now_timestamp, decode_counts_v0, data, ... |
| `src/clients/devices/radiacode/tests.rs` | test_decode_spectrum_v0, test_radiacode_v1_eof_errors_and_data_buf_records, test_decode_data_buf, test_decode_spectrum_v1_compression |
| `src/clients/runner/mod.rs` | read_status, read_spectrum, should_panic, read_spectrum, name, ... |
| `src/containers/roi/roi_types.rs` | Err |
| `src/core/instrument_library.rs` | fmt, f |
| `src/core/io_manager.rs` | Result, T |
| `src/core/nuclide_library.rs` | T, Result |
| `src/core/run_manager.rs` | TestDriver, read_status, read_realtime, read_spectrum, T, ... |
| `src/core/spectogram_manager.rs` | T, Result |
| `src/core/spectrum_manager.rs` | Result, T |
| `src/gui/detectors_tab.rs` | read_status, read_realtime, read_spectrum |

## Connected Communities

- **devices/digibase +3 dirs** (3 cross-edges)
- **clients/link +5 dirs** (2 cross-edges)
- **clients · RaysidDriver** (1 cross-edges)
- **clients · MockLink** (1 cross-edges)
- **clients/link · next_attempt** (1 cross-edges)
- **gui +4 dirs · label** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-4")
explore(operation:"context", task:"understand core +7 dirs", format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

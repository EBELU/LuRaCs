---
name: gortex-devices-digibase-3-dirs
description: "Work in the devices/digibase +3 dirs area — 111 symbols across 7 files (82% cohesion)"
---

# devices/digibase +3 dirs

111 symbols | 7 files | 82% cohesion

## When to Use

Use this skill when working on files in:
- `src/clients/devices/detective_x/driver.rs`
- `src/clients/devices/digibase/driver.rs`
- `src/clients/devices/digibase/mod.rs`
- `src/clients/devices/digibase/protocol.rs`
- `src/clients/devices/digibase/tests.rs`
- `src/gui/isotopics_tab.rs`
- `src/spectogram.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/clients/devices/detective_x/driver.rs` | _timeout, recv |
| `src/clients/devices/digibase/driver.rs` | volts, gain, set_lld, device_name, read_hv_adc_locked, ... |
| `src/clients/devices/digibase/mod.rs` | open_usb, from_link, test_digibase_from_link, name, product_id, ... |
| `src/clients/devices/digibase/protocol.rs` | reg, set_bits, link, data, enabled, ... |
| `src/clients/devices/digibase/tests.rs` | test_digibase_driver_spectrum_and_realtime_cps, test_status_register_bitfields, test_digibase_hv_control, test_digibase_driver_controls_status_and_protocol_errors |
| `src/gui/isotopics_tab.rs` | settings, run_peak_search, spectrum_manager |
| `src/spectogram.rs` | time_delta, build_snapshot, latest_spectrum, to_vec |

## Entry Points

- `src/clients/devices/digibase/tests.rs::test_digibase_driver_controls_status_and_protocol_errors`

## Connected Communities

- **clients · MockLink** (4 cross-edges)
- **gui +3 dirs · test_roi_manager_crud_fitting_g…** (2 cross-edges)
- **devices/detective_x +3 dirs** (2 cross-edges)
- **utils/file_io +3 dirs** (2 cross-edges)
- **core +1 dirs · test_spectrum_manager_lifecycle…** (1 cross-edges)
- **clients/driver** (1 cross-edges)
- **clients/link +5 dirs** (1 cross-edges)
- **src +2 dirs · test_bounded_deque_and_spectrog…** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-5")
explore(operation:"context", task:"understand devices/digibase +3 dirs", format:"gcx")
relations(operation:"usages", target:{symbol:"src/clients/devices/digibase/tests.rs::test_digibase_driver_controls_status_and_protocol_errors"}, format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

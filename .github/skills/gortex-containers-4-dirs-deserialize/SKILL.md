---
name: gortex-containers-4-dirs-deserialize
description: "Work in the containers +4 dirs · Deserialize area — 149 symbols across 7 files (72% cohesion)"
---

# containers +4 dirs · Deserialize

149 symbols | 7 files | 72% cohesion

## When to Use

Use this skill when working on files in:
- `src/clients/devices/detective_x/protocol.rs`
- `src/clients/devices/identifinder/protocol.rs`
- `src/containers/fit.rs`
- `src/containers/physure_helper.rs`
- `src/containers/report_template.rs`
- `src/settings.rs`
- `src/utils/serde_color.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/clients/devices/detective_x/protocol.rs` | channel_data, CountRateEntryDto, dose_rate, model, detector_type, ... |
| `src/clients/devices/identifinder/protocol.rs` | gamma_rate, dose_rate, location, messages, acquisition_mode, ... |
| `src/containers/fit.rs` | Serialize |
| `src/containers/physure_helper.rs` | DimlessOptVec, test_bq_per_g_unit_and_opt_vec_dimensionless_serde, vals, bq_per_g |
| `src/containers/report_template.rs` | MeasurementReport, fg_measurement, test_measurement_report_default_and_serde, dose_rate_data, location, ... |
| `src/settings.rs` | energy_max, default, use_chi2_weight, connections, values_buffer_length, ... |
| `src/utils/serde_color.rs` | Palette, list, accent, test_serde_color_roundtrip_and_formats, primary |

## Connected Communities

- **gui +4 dirs · test_instrument_library_crud_up…** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-112")
explore(operation:"context", task:"understand containers +4 dirs · Deserialize", format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

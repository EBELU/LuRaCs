---
name: gortex-utils-file-io-write-one-roi
description: "Work in the utils/file_io · write_one_roi area — 115 symbols across 2 files (95% cohesion)"
---

# utils/file_io · write_one_roi

115 symbols | 2 files | 95% cohesion

## When to Use

Use this skill when working on files in:
- `src/utils/file_io/n42_report_writer.rs`
- `src/utils/file_io/n42_writer.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/utils/file_io/n42_report_writer.rs` | name, write_out, ext, data, write_ground_measurement, ... |
| `src/utils/file_io/n42_writer.rs` | instrument, meta_bool, point_name, name, child, ... |

## Connected Communities

- **utils/file_io · test_n42_writer_enum_helpers** (4 cross-edges)
- **gui +3 dirs · CountField** (3 cross-edges)
- **numerics/deconvolution · nrows** (2 cross-edges)
- **gui +1 dirs · Event** (1 cross-edges)
- **utils/file_io +3 dirs** (1 cross-edges)
- **utils · save_instrument_to_library** (1 cross-edges)
- **containers +2 dirs** (1 cross-edges)
- **utils/file_io · push** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-123")
explore(operation:"context", task:"understand utils/file_io · write_one_roi", format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

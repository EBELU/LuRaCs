---
name: gortex-clients-link-5-dirs
description: "Work in the clients/link +5 dirs area — 177 symbols across 12 files (72% cohesion)"
---

# clients/link +5 dirs

177 symbols | 12 files | 72% cohesion

## When to Use

Use this skill when working on files in:
- `src/clients/device_wrapper_base.rs`
- `src/clients/devices/detective_x/mod.rs`
- `src/clients/devices/detective_x/tests.rs`
- `src/clients/devices/mod.rs`
- `src/clients/devices/radiacode/driver.rs`
- `src/clients/devices/radiacode/mod.rs`
- `src/clients/link/ble.rs`
- `src/clients/link/mod.rs`
- `src/clients/link/policy.rs`
- `src/clients/link/usb.rs`
- `src/clients/mock_client.rs`
- `src/core/run_manager.rs`

## Key Files

| File | Symbols |
|------|---------|
| `src/clients/device_wrapper_base.rs` | Network, host, connection, product_id, Other, ... |
| `src/clients/devices/detective_x/mod.rs` | normalize_base_url, address |
| `src/clients/devices/detective_x/tests.rs` | test_normalize_base_url |
| `src/clients/devices/mod.rs` | driver, address, conn_type, device_type, address, ... |
| `src/clients/devices/radiacode/driver.rs` | new, link, link, name, info |
| `src/clients/devices/radiacode/mod.rs` | target_name, name, open_ble, from_link, test_radiacode_from_link_and_open_ble, ... |
| `src/clients/link/ble.rs` | write_uuid, address_name, reconnect, status, connect, ... |
| `src/clients/link/mod.rs` | status, DeviceLink, reconnect, address_name, reconnect_policy, ... |
| `src/clients/link/policy.rs` | never |
| `src/clients/link/usb.rs` | interface_number, product_id, data, NusbBackend, open_interface, ... |
| `src/clients/mock_client.rs` | spect_buf, MockState, rng, new, new, ... |
| `src/core/run_manager.rs` | model, addr, conn, new |

## Entry Points

- `src/clients/link/usb.rs::test_usb_link_mock_lifecycle_and_errors`

## Connected Communities

- **core +7 dirs** (4 cross-edges)
- **clients/link · next_attempt** (2 cross-edges)
- **gui +4 dirs · label** (2 cross-edges)
- **clients · MockLink** (2 cross-edges)
- **devices/digibase +3 dirs** (2 cross-edges)
- **devices/digidart · Opcode** (1 cross-edges)
- **clients · RaysidDriver** (1 cross-edges)
- **clients/link · test_default_transaction_and_li…** (1 cross-edges)
- **clients/devices** (1 cross-edges)
- **clients/link · with_backend** (1 cross-edges)

## How to Explore

```
analyze(operation:"communities", id:"community-9")
explore(operation:"context", task:"understand clients/link +5 dirs", format:"gcx")
relations(operation:"usages", target:{symbol:"src/clients/link/usb.rs::test_usb_link_mock_lifecycle_and_errors"}, format:"gcx")
```

_`format: "gcx"` returns the [GCX1 compact wire format](../../docs/wire-format.md) — round-trippable, ~27% fewer tokens than JSON. Drop it for JSON output; agents using `@gortex/wire` or the Go `github.com/gortexhq/gcx-go` package decode either._

# Crate & Module Map

Complete module hierarchy and Cargo feature-gate layout for `digidart` (`digidart_rs/src/`).

Back to [architecture index](../architecture.md).

## Module & Feature-Gate Diagram

```mermaid
flowchart TD
  Root["digidart_rs/src/lib.rs (forbid unsafe_code)"]
  Root --> Err["error.rs (DigiDartError, FirmwareError, warnings, PowerUpAlert)"]
  Root --> Trans["transport/mod.rs (Transport trait, framing codecs)"]
  Root --> Proto["protocol/mod.rs (ProtocolClient, alert latch, block cache)"]
  Root --> Dev["device/mod.rs (DigiDart facade, Spectrum, window, ROI)"]
  Root -. "feature: ascii (optional)" .-> Ascii["ascii/mod.rs (send_ascii dispatcher, AsciiResponse)"]

  Trans --> Mock["transport/mock.rs (MockTransport, MockHandle)"]
  Trans -. "feature: usb (default)" .-> Usb["transport/usb.rs (UsbTransport, nusb)"]
  Trans -. "feature: serial (default)" .-> Ser["transport/serial.rs (SerialTransport, tokio-serial)"]

  Proto --> Opcodes["protocol/opcodes.rs (opcodes, lengths, chunk sizes)"]
  Proto --> Scaling["protocol/scaling.rs (round_to_step, LIST_*, minmax)"]
  Proto --> Status["protocol/status.rs (DeviceStatus, FeatureMask, StateOfHealth)"]

  Dev --> Hv["device/hv.rs (HvControl, SMART-1)"]
  Dev --> Amp["device/amplifier.rs (AmplifierControl, shaping, BLR, PZ, sample)"]
  Dev --> Adc["device/adc.rs (AdcControl, gate, timers, CRM, dead time)"]
  Dev --> Pre["device/presets.rs (PresetControl, MDA, uncertainty, wait)"]
  Dev --> Stab["device/stabilizer.rs (StabilizerControl, NaI/Ge, alignment)"]
  Dev --> Spec["device/spectra.rs (StoredSpectraControl)"]
  Dev --> Nuc["device/nuclide.rs (NuclideReportControl, sample ID)"]
  Dev --> Sys["device/system.rs (SystemControl, monitors, clock, flash, config)"]

  Ascii --> Fmt["ascii/format.rs (checksum, Format* helpers)"]
  Ascii --> Parse["ascii/parser.rs (lookup_word, parse_command_for)"]
  Ascii --> Tables["ascii/tables.rs (USB 320 & RS-232 311 ASCII command/word tables)"]

  Serde["feature: serde (optional)"] -. "derive Serialize/Deserialize" .-> Err
  Serde -. "derive Serialize/Deserialize" .-> Trans
  Serde -. "derive Serialize/Deserialize" .-> Status
  Serde -. "derive Serialize/Deserialize" .-> Dev
  Serde -. "derive Serialize/Deserialize" .-> Ascii
```

## File Responsibilities (`digidart_rs/`)

| File | Responsibility | Feature Gate |
|---|---|---|
| `src/lib.rs` | Crate root (`#![forbid(unsafe_code)]`), top-level re-exports, doc tests | always |
| `src/error.rs` | `DigiDartError`, `FirmwareError`, `FirmwareErrorKind`, `FirmwareWarnings`, `PowerUpAlert`, `CommandOutcome`, `RoundedOutcome`, `classify_status` | always (`serde` derives optional) |
| `src/transport/mod.rs` | `Transport` trait, `TransportKind`, `DigiDartModel`, `RetryPolicy`, `RawResponse`, USB/RS-232 framing and spectrum decoders | always (`serde` derives optional) |
| `src/transport/mock.rs` | Scriptable in-memory `MockTransport` and `MockHandle` with request logging and simulated desync-drain tracking | always |
| `src/transport/usb.rs` | `nusb` Bulk IN/OUT discovery (`VID 0x0A2D`, `PID 0x0005` / `0x0021`), cross-platform `UsbTransport::from_device` (Android `from_fd` + drop-ordered `_close_guard`), 64-byte padding, cancel-safe drain, 8192-ch chunking | `usb` *(default)* |
| `src/transport/serial.rs` | `tokio-serial` 38400 8N1 driver, `from_io` generic async stream adapter, pre-write RX purge, cancel-safe drain, 128-ch chunking | `serial` *(default)* |
| `src/protocol/mod.rs` | `ProtocolClient` big-endian command/query codecs, warning recording, sticky `PowerUpAlert` latch, `SHOW_SPECTRUM_RAW` block cache | always |
| `src/protocol/opcodes.rs` | Wire-verified firmware opcodes, string payload lengths, and spectrum chunk/block geometry constants | always |
| `src/protocol/scaling.rs` | `round_to_step`, fine-gain/BLR/shaping/delay/threshold codecs, `LIST_*` strings, `VERIFY_*` math, 34-entry `minmax` table | always |
| `src/protocol/status.rs` | `DeviceStatus` (`$M`, 20 ms ticks, 16-bit hw flags), `StateOfHealth`, 128-bit `FeatureMask`, `CONF_MASK` | always (`serde` derives optional) |
| `src/device/mod.rs` | `DigiDart` async facade, zero-traffic constructors, `start`/`stop`/`clear*`/`status`/`read_spectrum`/local `ChannelWindow`/ROI (+ opt-in `send_ascii`) | always (`serde` derives optional; `send_ascii` gated on `ascii`) |
| `src/device/hv.rs` | `HvControl`: bias voltage, polarity, shutdown interlocks, NaI/Ge limits, remote `LIST_SHUTDOWN`, SMART-1 detector info | always |
| `src/device/amplifier.rs` | `AmplifierControl`: coarse/fine gain, shaping, BLR, pole-zero, optimizer (`STOP_OPTIMIZE` dual send on USB), PUR, InSight sample mode | always |
| `src/device/adc.rs` | `AdcControl`: conversion gain (`DigiDart` vs `DigiDartLf`), LLD/ULD, gate mode (`0x0116` vs `0x0122`), timers, CRM, dead time | always |
| `src/device/presets.rs` | `PresetControl`: live/true/integral/peak/overflow presets, MDA (`peak=20` default), uncertainty, USB-only wait timers | always |
| `src/device/stabilizer.rs` | `StabilizerControl`: gain/zero stabilizers (USB negated vs RS-232 un-negated adjustments), NaI/Ge detector mode, peak alignment | always |
| `src/device/spectra.rs` | `StoredSpectraControl`: count, ID, `store_live`/`recall`/`clear_all` with cache invalidation, USB-only `directory`/`raw_entry` | always |
| `src/device/nuclide.rs` | `NuclideReportControl`: nuclide coefficients, units, descriptions, ROIs, rate/activity readouts, sample ID | always |
| `src/device/system.rs` | `SystemControl`: version, serial (USB local vs RS-232 remote), config (128 B vs 96 B), monitors, battery scan, RTC (`1988..=2087`), flash/config/maintenance (`RetryPolicy::Never`), `DOIDENT` | always |
| `src/ascii/mod.rs` | `AsciiResponse` and CONNECTIONS-32 `dispatch_ascii` adapter handling local no-ops, lists, transport divergences, and shared caches | `ascii` *(optional, disabled by default; `serde` derives optional)* |
| `src/ascii/format.rs` | 8-bit wrapping `checksum`, `%aaabbbccc\r`, `$A`/`$C`/`$D`/`$F`/`$G`/`$I`/`$J`/`$M`/`$N`, and labeled formatters | `ascii` *(optional)* |
| `src/ascii/parser.rs` | `lookup_word` per-word `min_len` prefix matching, quoted escapes, optional trailing checksum check, parameter bounds validation | `ascii` *(optional)* |
| `src/ascii/tables.rs` | Complete 320 USB and 311 RS-232 ASCII command rows plus verb/noun/modifier `WordEntry` abbreviation tables | `ascii` *(optional)* |

## Integration Tests & Verification

- `digidart_rs/tests/protocol_wire.rs` — full USB, `DigiDartLf`, and RS-232 workflows, [protocol.md](protocol.md) §7 hex vectors, `SerialTransport::from_io` live duplex + desync recovery, and `serde` round-trips.
- `digidart_rs/tests/ascii_compat.rs` *(requires `--features ascii`)* — scripted CONNECTIONS-32 sessions across USB `DigiDart`, USB `DigiDartLf`, and RS-232 `DigiDart`, including mixed typed + ASCII state sharing.
- `digidart_rs/tests/hardware_smoke.rs` — `#[ignore]` non-destructive read-only smoke tests for physical USB and RS-232 hardware.

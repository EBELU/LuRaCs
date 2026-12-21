# `detective_x` Crate & Module Map

Complete module hierarchy, three-tier API design, borrowed domain-handle layout, and Cargo feature-gate matrix for `detective_x` (`detective_x_rs/src/`).

Back to [architecture index](../architecture.md) | See also [detective-x-protocol.md](detective-x-protocol.md) and [detective-x-workflows.md](flows/detective-x-workflows.md).

## Three-Tier API & Module Dependency Diagram

```mermaid
flowchart TD
  Root["detective_x_rs/src/lib.rs (forbid unsafe_code, warn missing_docs, re-exports)"]
  Root --> Err["error.rs (Error, Result)"]
  Root --> Types["types.rs (Spectrum, Calibration, CrystalTelemetry, DoseCountRate, ListBatch, InsightWaveform, opt-in AsciiResponse)"]
  Root -. "feature: ascii (optional)" .-> AsciiCommon["ascii_common.rs (Tokenizer, CmdSpec Matcher, ORTEC Formatters)"]
  Root --> Facade["facade.rs (DetectiveX Zero-Generic Polymorphic Enum)"]
  Root --> Trans["transport/mod.rs (UsbTransport, HttpTransport, DetectiveUsbVariant, HttpConfig, Framing Helpers)"]
  Root --> UsbMod["usb/mod.rs (DetectiveXUsb Client & Mutex UsbInner)"]
  Root --> HttpMod["http/mod.rs (DetectiveXHttp Client & Mutex HttpInner)"]

  Facade --> UsbMod
  Facade --> HttpMod

  Trans --> Mock["transport/mock.rs (MockUsbTransport 7-PID Simulator & MockHttpTransport)"]
  Trans -. "feature: usb (default)" .-> UsbT["transport/usb.rs (NusbTransport FS+HS Bulk, dev_seg, ZLP Drain)"]
  Trans -. "feature: http (default)" .-> HttpT["transport/http.rs (ReqwestHttpTransport, rustls aws_lc_rs, Retry Gate)"]

  UsbMod --> UsbProto["usb/protocol.rs (Binary USB Opcodes, Link Sync, CoolerStatus/Vmon3Status/HprdsStatus Codecs, Scaling)"]
  UsbMod --> UsbData["usb/data.rs (16k PHA View 0/1, SetData 62-ch, List Mode + FILETIME, Sample/InSight, ROIs)"]
  UsbMod --> UsbCtrl["usb/controls.rs (14 Borrowed Handles + UsbListStream)"]
  UsbMod -. "feature: ascii (optional)" .-> UsbAscii["usb/ascii.rs (USB CONNECTIONS-32 send_ascii)"]
  UsbAscii --> AsciiCommon

  HttpMod --> HttpProto["http/protocol.rs (/remote/v1 Paths, PascalCase DTOs, ISO-8601, 8-Unit Dose + Mojibake, GPS)"]
  HttpMod --> HttpCtrl["http/controls.rs (3 Borrowed Handles: Acquisition, Telemetry, Calibration)"]

  Serde["feature: serde (optional)"] -. "derive Serialize/Deserialize" .-> Types
  Serde -. "derive Serialize/Deserialize" .-> Trans
  Serde -. "derive Serialize/Deserialize" .-> UsbProto
  Serde -. "derive Serialize/Deserialize" .-> UsbData
  Serde -. "derive Serialize/Deserialize" .-> UsbCtrl
  Serde -. "derive Serialize/Deserialize" .-> HttpProto
```

## Three-Tier Public API

| Tier | Entry Point | Purpose | Transport Generic |
|---|---|---|---|
| **Tier 1 (Polymorphic)** | `DetectiveX` (`Usb` / `Http` enum) | Unified cross-transport HPGe spectroscopy workflows (`start`, `stop`, `clear`, `read_spectrum`, `crystal_temperature_c`, `crystal_telemetry`, `device_info`, plus opt-in `send_ascii`) inside a single `Vec` or `Arc` across all feature combinations; exposes `as_usb()` and `as_http()` escape hatches | Boxed trait objects (`Box<dyn UsbTransport>` / `Box<dyn HttpTransport>`) |
| **Tier 2 (USB Family)** | `DetectiveXUsb` (14 borrowed handles) | Full HPGe spectrometer & cryocooler control across all 7 `VID 0x0A2D` PIDs (`Detective-X` `0x003F` + 6 legacy `Detective`-family PIDs): HV, Amp, Shaping, Gate, Presets, Stabilizer, Cooler/`VMON3`/`HPRDS`, Nuclide ID, Audio, Acquisition (View 0/1, `SetData`), List Mode (`UsbListStream`), InSight, ROIs, System, and opt-in CONNECTIONS-32 `send_ascii` | Generic `T: UsbTransport` (defaults to `Box<dyn UsbTransport>`) |
| **Tier 3 (HTTP REST)** | `DetectiveXHttp` (3 borrowed handles + direct methods) | Full `/remote/v1/...` REST API for network `Detective-X` units: `instrumentStatus`, `calibration` (native ascending polynomial + descending helper), auto-locked `spectrum` (verbatim `f64` + unified `Spectrum` + dead-time %), `doseCountRate` (8 units + mojibake), and `PUT /remote/v1/remote/acq/{start,stop,clear}` (`409`/`423` -> `AlreadyAcquiring`, `start_or_continue`) | Generic `T: HttpTransport` (defaults to `Box<dyn HttpTransport>`) |

## Cargo Feature Matrix

```mermaid
flowchart LR
  Core["Always Compiled (no-default-features): DetectiveX, DetectiveXUsb, DetectiveXHttp, MockUsbTransport, MockHttpTransport, serde_json REST DTOs"]
  FUsb["feature: usb (default)"] --> DepNusb["nusb 0.2 (tokio) -> NusbTransport, DetectiveXUsb::discover/connect_*"]
  FHttp["feature: http (default)"] --> DepReq["reqwest 0.13 + rustls 0.23 (aws_lc_rs) -> ReqwestHttpTransport, DetectiveXHttp::connect"]
  FAscii["feature: ascii (optional)"] --> PubAscii["CONNECTIONS-32 send_ascii, AsciiResponse, ascii_common, usb::ascii"]
  FSerde["feature: serde (optional)"] --> PubSerde["Serialize + Deserialize derives on all public domain, telemetry, and metadata types"]
  Core --> FUsb
  Core --> FHttp
  Core --> FAscii
  Core --> FSerde
```

| Cargo Feature | Default | Dependencies Enabled | Additional Public Surface |
|---|---|---|---|
| *(none / `--no-default-features`)* | Always | `tokio`, `serde`, `serde_json`, `thiserror`, `tracing` | Complete `DetectiveX`, `DetectiveXUsb`, `DetectiveXHttp`, `MockUsbTransport`, `MockHttpTransport`, all wire/REST parsers & codecs |
| `usb` | Yes | `nusb` (`features = ["tokio"]`) | `NusbTransport`, `DEFAULT_USB_TIMEOUT`, `DetectiveXUsb::{discover, list_devices, connect_first, connect_serial}`, `DetectiveX::{connect_usb_first, connect_usb_serial}` |
| `http` | Yes | `reqwest` (`json`, `rustls`), `rustls` (`std`, `tls12`, `aws_lc_rs`) | `ReqwestHttpTransport`, `DetectiveXHttp::connect`, `DetectiveX::connect_http` |
| `ascii` | No | *(none)* | Opt-in CONNECTIONS-32 `send_ascii`, `AsciiResponse`, `ortec_checksum`, `format_status` |
| `serde` | No | *(uses core `serde`)* | `serde::Serialize` + `serde::Deserialize` on all public domain, USB telemetry (`CoolerStatus`, `Vmon3Status`, `HprdsStatus`), HTTP response (`HttpInstrumentStatus`, `HttpSpectrum`), and transport metadata types |

## Borrowed Domain Control Handles

### USB (`DetectiveXUsb` — 14 Handles)

| Accessor | Handle Type | Primary Responsibilities |
|---|---|---|
| `.hv()` | `HvControl` | HV target (`0..=5000 V`), actual readback, enable/disable (bit `0x04`), polarity, shutdown mode/temp, health, dim |
| `.amp()` | `AmpControl` | Conversion gain (`512..=16384`), coarse (`1..=32`), fine (`1/196608`), fast gain, LLD/ULD, manual/auto PZ, BLR (`10..=100`), LFR, input polarity, aux threshold |
| `.shaping()` | `ShapingControl` | Rise time (`0.8..=23.0 us`, `3.2..=23.0 us` on `IDM-200` `ver[3]=='M'`), flat top (`0.3..=2.4 us`), flat-top/all correction, collection delay, auto-optimize |
| `.gate()` | `GateControl` | Single-frame `Off` / `Coincident` / `Anticoincident` / `Inhibit`, gate route |
| `.presets()` | `PresetControl` | Live/real time (`20 ms` ticks), integral, peak, overflow, MDA slots, uncertainty & ROI |
| `.stabilizer()` | `StabilizerControl` | Gain & zero stabilizer windows, adjustments, presets, `PeakAlignmentMode` (`Auto` / `Manual`) |
| `.cooler()` | `CoolerControl` | `CoolerStatus` (`196 B`), `Vmon3Status` (`94 B`), `HprdsStatus` (`47 B`), crystal temp °C (with `0x00FC` fallback), drive voltage, setpoint, CRM `0..=3`, dose, neutron, battery, GPS |
| `.nuclide()` | `NuclideControl` | `DO_ID`, `clear_nuclides` (`0x00D0`), isotopes, report lines (`0x016D` 1-arg), line/integral/ratio/boolean IDs, auto-cal & `CalibrationInterval` (`0x015C`/`0x015D`) |
| `.audio()` | `AudioControl` | Headphone & speaker `AudioVolume`, clicker enable & `ClickerSensitivity` |
| `.acquisition()` | `AcquisitionControl` | `start`/`stop`/`clear*`, operating mode (`Pha`/`Sample`/`List`), `PhaView` (`View0`/`View1`), 16k PHA read/write (`SetData` 62-ch), live/real timers, integral/peak |
| `.list_mode()` | `ListModeControl` | HS List Mode `read_batch` (`<= 0x1FFC` clamp on `Detective-X`), pull-based `UsbListStream`, presets, counters, deadtime extension |
| `.insight()` | `InsightControl` | `SAMPLE` trigger, waveform readout (`<= 8192`), delay/length/ROI/trigger mode, auto/positive/negative thresholds (`0x0094`/`0x0095`/`0x0096`) |
| `.rois()` | `RoiControl` | Hardware bit-31 `SET_ROI`/`CLEAR_ROI`/`SHOW_ROI`/`SHOW_NEXT` and full `RoiMask` readback |
| `.system()` | `SystemControl` | Version, logic version, serial, 128-bit `SHOW_FEATURES` (with fallback + `MIOFEAT_PINGPONG`), MCA mode, RTC `InstrumentClock` (`SET_DATE`/`SHOW_DATE`), app data, stored spectra, raw opcode escape hatches |

### HTTP (`DetectiveXHttp` — 3 Handles)

| Accessor | Handle Type | Primary Responsibilities |
|---|---|---|
| `.acquisition()` | `HttpAcquisitionControl` | `start`, `start_or_continue` (`409`/`423`), `stop`, `clear`, `read_spectrum`, `locked_channels`, `unlock_channel_count`, `latest_dead_time_pct` |
| `.telemetry()` | `HttpTelemetryControl` | `instrument_status`, `crystal_telemetry`, `crystal_temperature_c`, `dose_count_rate`, `gps` |
| `.calibration()` | `HttpCalibrationControl` | `fetch` (`GET /remote/v1/calibration`), `cached` |

## File Responsibilities (`detective_x_rs/`)

| File | Responsibility | Feature Gate |
|---|---|---|
| `src/lib.rs` | Crate root (`#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`), top-level re-exports, doctests | always |
| `src/error.rs` | Unified `Error` and `Result` (`Io`, `Usb`, `Http`, `Timeout`, `DeviceNotFound`, `Protocol`, `InvalidParameter`, `DeviceBusy`, `AlreadyAcquiring`, `UnsupportedFeature`, `CommandRejected`) | always |
| `src/types.rs` | Shared domain types (`Spectrum`, `Calibration`, `CrystalTelemetry`, `DoseCountRate`, `ChannelRate`, `GpsFix`, `ListEvent`, `ListBatch`, `InsightWaveform`, `RoiMask`, `HighVoltageStatus`, `Presets`, `StabilizerStatus`, `DeviceInfo`, `RoundedOutcome`, `RetryPolicy`, plus opt-in `AsciiResponse`, `ortec_checksum`, `format_status`) | always (`serde` optional; ASCII types gated on `ascii`) |
| `src/ascii_common.rs` | Shared CONNECTIONS-32 tokenizer, unambiguous prefix matcher (`CmdSpec`), optional trailing checksum validation across arities, numeric parsers, and `$`/`%` formatters | `ascii` *(optional, disabled by default)* |
| `src/facade.rs` | Zero-generic `DetectiveX` enum (`Usb` / `Http`) with shared async spectroscopy methods and `From` conversions | always (`connect_*` gated on `usb`/`http`; `send_ascii` gated on `ascii`) |
| `src/transport/mod.rs` | Object-safe `UsbTransport` & `HttpTransport` traits (`BoxFuture`), 7-PID `DetectiveUsbVariant`, `HttpConfig`, `normalize_base_url`, `frame_fs_dialog_tx`, `frame_hs_dialog_tx`, `needs_hs_zlp_drain` | always (`serde` optional) |
| `src/transport/mock.rs` | Stateful 7-PID `MockUsbTransport` (FS/HS framing, stale sync-probe drain, View 0/1 PHA, List FIFO, Sample, packed telemetry structs) and stateful `MockHttpTransport` (`/remote/v1/...`, `404`/`409`/`423`/`503`) | always |
| `src/transport/usb.rs` | `NusbTransport` (`nusb` + Tokio) for `VID 0x0A2D` (all 7 PIDs), cross-platform `NusbTransport::from_device` (Android `from_fd` + drop-ordered `_close_guard`), Pipe 0/1 FS + Pipe 2/3 HS endpoint discovery, cancellation-safe URB reaping, `Detective-X` `dev_seg` + 4-byte HS header + ZLP drain | `usb` *(default)* |
| `src/transport/http.rs` | `ReqwestHttpTransport` (`reqwest` + `rustls` `aws_lc_rs`), `no_proxy`, optional Bearer auth & TLS relaxation, idempotency-gated retry (`GET` retries `429`/`502..=504`/connect/timeout; `PUT` never retries) | `http` *(default)* |
| `src/usb/mod.rs` | `DetectiveXUsb` client, non-destructive `connect_transport` + link sync, `from_transport`, `into_boxed`, 14 handle accessors | always (`discover`/`connect_first`/`connect_serial` gated on `usb`) |
| `src/usb/protocol.rs` | Binary USB framing helpers, opcode table, link-sync probe, `CoolerStatus`/`Vmon3Status`/`HprdsStatus` BE struct decoders, scaling equations, fallback `SHOW_FEATURES` & `MIOFEAT_PINGPONG` | always (`serde` optional) |
| `src/usb/data.rs` | 16,384-ch PHA (View 0/1, `<= 8192` chunks, HS vs FS `0x00BB` fallback), `SetData` (`0x014E` 62-ch / 260 B), List Mode (`<= 0x1FFC` clamp + FILETIME pack/unpack), InSight waveform, hardware ROIs | always (`serde` optional) |
| `src/usb/controls.rs` | 14 borrowed `Copy + Clone + Debug` domain handles + pull-based `UsbListStream` | always (`serde` optional) |
| `src/usb/ascii.rs` | `DetectiveXUsb::send_ascii` CONNECTIONS-32 command adapter | `ascii` *(optional, disabled by default)* |
| `src/http/mod.rs` | `DetectiveXHttp` client, non-destructive `connect`/`connect_transport` (tolerating 404/uncalibrated units), session channel-count locking, 3 handle accessors | always (`connect` gated on `http`) |
| `src/http/protocol.rs` | `/remote/v1/...` endpoint paths, PascalCase JSON DTOs, strict nanosecond ISO-8601 duration parser, 8-unit dose-rate scaler + mojibake normalization, GPS validator, HTTP status mapper | always (`serde` optional) |
| `src/http/controls.rs` | 3 borrowed `Copy + Clone + Debug` HTTP handles (`HttpAcquisitionControl`, `HttpTelemetryControl`, `HttpCalibrationControl`) | always |

## Integration Tests & Verification

- `detective_x_rs/tests/usb_protocol_wire.rs` — public-boundary wire tests across all 7 USB variants (`Detective-X` `0x003F` vs legacy `Detective` family), non-destructive `connect_transport`, HV bit `0x04`, single-frame `SET_GATE`, `SET_BLRESTORE`, `IDM-200` `ver[3]=='M'` rise time, packed telemetry structs + `0x00FC` fallback, `NuclideControl`, `AudioControl`, `InsightControl`, `SetData` 62-ch chunking, `UsbListStream` raw FIFO preservation, and `SET_DATE`/`SHOW_DATE`.
- `detective_x_rs/tests/http_protocol_wire.rs` — offline `MockHttpTransport` and live loopback `tokio::net::TcpListener` (`cfg(feature = "http")`) tests covering all 7 `/remote/v1/...` endpoints, ISO-8601 edge cases, all 8 dose-rate units + mojibake, GPS edge cases, `409`/`423` + `start_or_continue()`, `GET` `503` retry vs zero `PUT` retry, channel-count lock/unlock, and 404/uncalibrated connect.
- `detective_x_rs/tests/ascii_compat.rs` *(requires `--features ascii`)* — CONNECTIONS-32 `send_ascii` error boundary (`%129`/`%130`/`%131`/`%000064079` vs transport `Err`), `SHOW_HPRDS` vs `SHOW_HPRDS_BINARY` 13-field format, `SHOW_FEATURES` + `MIOFEAT_PINGPONG`, `LIST_SHAPING_RISETIME`, `SET_GATE`, `SHOW_HV*` `$D` bitmasks, `SET_WINDOW` persistence, `SET_DATE`/`SHOW_DATE`, and legacy variant rejections.
- `detective_x_rs/tests/facade_parity.rs` — heterogeneous `Vec<DetectiveX>` polymorphism across USB and HTTP, non-positive Kelvin `Ok(None)` parity, and `cfg(feature = "serde")` JSON round-trips.
- `detective_x_rs/tests/hardware_smoke.rs` — `#[ignore]` strictly non-destructive read-only smoke tests for physical USB (`AcquisitionMode::Pha`-guarded spectrum read) and HTTP (`DETECTIVE_X_HTTP_URL`) hardware.

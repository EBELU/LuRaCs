# `digibase` Crate & Module Map

Complete module hierarchy, three-tier API design, and Cargo feature-gate layout for `digibase` (`digibase_rs/src/`).

Back to [architecture index](../architecture.md) | See also [digibase-protocol.md](digibase-protocol.md) and [digibase-workflows.md](flows/digibase-workflows.md).

## Three-Tier API & Module Dependency Diagram

```mermaid
flowchart TD
  Root["digibase_rs/src/lib.rs (forbid unsafe_code, re-exports)"]
  Root --> Err["error.rs (Error, Result)"]
  Root --> Types["types.rs (Spectrum, ListBatch, InsightWaveform, RoiMask, opt-in AsciiResponse)"]
  Root -. "feature: ascii (optional)" .-> AsciiCommon["ascii_common.rs (Tokenizer, CmdSpec Matcher, ORTEC Formatters)"]
  Root --> Facade["facade.rs (DigiBase Zero-Generic Polymorphic Enum)"]
  Root --> Trans["transport/mod.rs (UsbTransport, EthernetTransport, Discovery Types)"]
  Root --> UsbMod["usb/mod.rs (DigiBaseUsb Client & Mutex UsbInner)"]
  Root --> EthMod["ethernet/mod.rs (DigiBaseE Client & Mutex EthernetInner)"]

  Facade --> UsbMod
  Facade --> EthMod

  Trans --> Mock["transport/mock.rs (MockUsbTransport, MockEthernetTransport)"]
  Trans -. "feature: usb (default)" .-> UsbT["transport/usb.rs (NusbTransport, FullSpeed/HighSpeed, ZLP & Pad)"]
  Trans -. "feature: ethernet (default)" .-> EthT["transport/ethernet.rs (TcpEthernetTransport, discover_udp_on)"]

  UsbMod --> UsbState["usb/state.rs (80B HardwareState Codec, Scaling, ClearData)"]
  UsbMod --> UsbFpga["usb/fpga.rs (FpgaBitstream, FpgaSource, 0x04..0x13, SeuStatus)"]
  UsbMod --> UsbData["usb/data.rs (0x80 PHA/List, 0x03 InSight 24-bit Decode)"]
  UsbMod --> UsbCtrl["usb/controls.rs (UsbFpga, UsbHv, UsbAmp, UsbPresets, UsbStabilizer, UsbPur, UsbAuxIo, UsbAcquisition, UsbInsight, UsbRois, UsbState)"]
  UsbMod -. "feature: ascii (optional)" .-> UsbAscii["usb/ascii.rs (USB CONNECTIONS-32 send_ascii)"]
  UsbAscii --> AsciiCommon

  EthMod --> EthProto["ethernet/protocol.rs (6B BE MMCmd Codec, ReadReg/SetReg, Flash/HV/Temp)"]
  EthMod --> EthRegs["ethernet/registers.rs (Register Map 0x0000..0x351A, Bitmasks, Conversions)"]
  EthMod --> EthData["ethernet/data.rs (0x00BB MMGetData PHA/List/InSight, 0x3400 Mem Engine)"]
  EthMod --> EthCtrl["ethernet/controls.rs (EthernetHv, Shaping, Amp, Presets, Stabilizer, Rois, Acquisition, ListMode, Insight, Dio, Gate, Telemetry, Flash, Registers)"]
  EthMod -. "feature: ascii (optional)" .-> EthAscii["ethernet/ascii.rs (Ethernet CONNECTIONS-32 send_ascii, DDCmd0/1)"]
  EthAscii --> AsciiCommon

  Serde["feature: serde (optional)"] -. "derive Serialize/Deserialize" .-> Types
  Serde -. "derive Serialize/Deserialize" .-> Trans
  Serde -. "derive Serialize/Deserialize" .-> UsbState
  Serde -. "derive Serialize/Deserialize" .-> UsbFpga
  Serde -. "derive Serialize/Deserialize" .-> EthProto
  Serde -. "derive Serialize/Deserialize" .-> EthRegs
```

## Three-Tier Public API

| Tier | Entry Point | Purpose | Transport Generic |
|---|---|---|---|
| **Tier 1 (Polymorphic)** | `DigiBase` (`Usb` / `Ethernet` enum) | Unified cross-family MCA workflows inside a single `Vec` or `Arc` across all feature combinations; exposes `as_usb()` and `as_ethernet()` escape hatches | Boxed trait objects (`Box<dyn UsbTransport>` / `Box<dyn EthernetTransport>`) |
| **Tier 2 (USB Family)** | `DigiBaseUsb` (`Standard` / `RadiationHardened`) | Full USB `digiBASE` (`PID 0x000F`) & `digiBASE-RH` (`PID 0x001F`) control: user-supplied volatile `.rbf` FPGA loading, 80-byte RMW state, host ROI mask, RH SEU/version | Generic `T: UsbTransport` (defaults to `Box<dyn UsbTransport>`) |
| **Tier 3 (Ethernet Family)** | `DigiBaseE` | Full Ethernet `digiBASE-E` control: UDP broadcast discovery, TCP `MMCmd` framing, trapezoidal shaping, conversion gain `256..4096`, View 0/1 hardware ROIs, List FIFO streaming, DIO/Gate, detector/PCB temperature, flash staging, raw registers | Generic `T: EthernetTransport` (defaults to `Box<dyn EthernetTransport>`) |

## File Responsibilities (`digibase_rs/`)

| File | Responsibility | Feature Gate |
|---|---|---|
| `src/lib.rs` | Crate root (`#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`), top-level re-exports, doctests | always |
| `src/error.rs` | Unified `Error` and `Result` (`Io`, `Usb`, `Timeout`, `DeviceNotFound`, `FpgaNotConfigured`, `FpgaLoadFailed`, `Protocol`, `InvalidParameter`, `DeviceBusy`, `UnsupportedFeature`, `CommandRejected`) | always |
| `src/types.rs` | Shared domain types (`RoundedOutcome`, `RetryPolicy`, `AcquisitionMode`, `EthernetAcquisitionMode`, `AcquisitionStatus`, `Polarity`, `HighVoltageStatus`, `Presets`, `StabilizerWindow`, `StabilizerStatus`, `RoiMask`, `Spectrum`, `ListEvent`, `ListBatch`, `InsightWaveform`, `DeviceInfo`, plus opt-in `AsciiResponse`, `ortec_checksum`, `format_status`) | always (`serde` optional; ASCII types gated on `ascii`) |
| `src/ascii_common.rs` | Shared CONNECTIONS-32 tokenizer, unambiguous prefix matcher (`CmdSpec`), optional trailing checksum validation across arity lists, numeric parsers, and `$`/`%` formatters | `ascii` *(optional, disabled by default)* |
| `src/facade.rs` | Zero-generic `DigiBase` enum wrapping boxed USB and Ethernet clients with lowest-common-denominator async MCA methods and `From` conversions | always (`connect_*` gated on `usb`/`ethernet`; `send_ascii` gated on `ascii`) |
| `src/transport/mod.rs` | Object-safe `UsbTransport` and `EthernetTransport` traits (`BoxFuture`), `DigiBaseUsbVariant`, `UsbPipe`, `UsbFraming`, `EthernetConfig`, `DiscoveredDevice`, `parse_discovery_reply` | always (`serde` optional) |
| `src/transport/mock.rs` | Stateful `MockUsbTransport` (80-byte state, opposite `0x06` polarity, strobe clearing, PHA/List/InSight, RH `0x04`/`0x11`/`0x12`/`0x13`) and `MockEthernetTransport` (register bank, `0x00BB`, `0x3400` memory engine, flash, telemetry) | always |
| `src/transport/usb.rs` | `NusbTransport` (`nusb` + Tokio) for `VID 0x0A2D` / `PID 0x000F` & `0x001F`, cross-platform `NusbTransport::from_device` (Android `from_fd` + drop-ordered `_close_guard`), FullSpeed/HighSpeed endpoint selection, 64-byte ZLP vs `0x00` pad byte framing, HS empty-IN `[0x01]` synthesis | `usb` *(default)* |
| `src/transport/ethernet.rs` | `TcpEthernetTransport` (`tokio::net::TcpStream`, port `41598`, cancel-safe socket drop, idempotency-gated reconnect-retry) and `discover_udp` / `discover_udp_on` (UDP port `25122`) | `ethernet` *(default)* |
| `src/usb/mod.rs` | `DigiBaseUsb` client, `connect_first`/`connect_serial`/`connect_transport`/`from_transport`, non-destructive hot attach vs cold-boot FPGA init, atomic RMW helpers | always (`connect_first`/`connect_serial` gated on `usb`) |
| `src/usb/state.rs` | Exact 80-byte `HardwareState` LE wire codec, transient strobe clearing, `reconcile_stopped_control`, HV/gain/LLD/pulse-width/preset/stabilizer/PUR conversions, Standard `0x02` vs RH `0x04` `ClearData` | always (`serde` optional) |
| `src/usb/fpga.rs` | `FpgaBitstream`, `FpgaSource` (`Bitstream` / `Directory`), `0xEFF0`-byte chunked `0x05` upload (1-byte Standard vs 4-byte RH header), opposite `0x06` polarity, RH `0x11` reset, `0x12` version, `0x13` `SeuStatus` | always (`serde` optional on `SeuStatus`) |
| `src/usb/data.rs` | `0x80` PHA spectrum readout with host ROI bit-31 overlay, `0x80` List Mode floor-block readout with unchanged-`MemSize` optimization & RH `[0x01]` empty-FIFO handling, `0x03` InSight 24-bit sign-extension + bit-23 marker decode + `ArmInsight` | always |
| `src/usb/controls.rs` | Borrowed domain sub-handles (`UsbFpga`, `UsbHv`, `UsbAmp`, `UsbPresets`, `UsbStabilizer`, `UsbPur`, `UsbAuxIo`, `UsbAcquisition`, `UsbInsight`, `UsbRois`, `UsbState`) | always |
| `src/usb/ascii.rs` | `DigiBaseUsb::send_ascii` CONNECTIONS-32 adapter (`AllowPUR` feature mask toggle, rounding warning `%000064079`) | `ascii` *(optional, disabled by default)* |
| `src/ethernet/mod.rs` | `DigiBaseE` client, `discover`/`connect`/`from_transport`, non-destructive attach, domain sub-handle accessors | always (`discover`/`connect` gated on `ethernet`) |
| `src/ethernet/protocol.rs` | 6-byte BE `MMCmd` header codec, mixed-endianness `ReadReg`/`SetReg`/`ReadRegL`/`SetRegL`, HV/temperature/status/version/flash/FPGA-recovery (`20 s` timeout)/`DDCmd0`/`DDCmd1` wire helpers | always (`serde` optional) |
| `src/ethernet/registers.rs` | Complete `0x0000..0x351A` register addresses, bitmasks, `EthernetGateMode`, `EthernetInsightTrigger`, `EthernetInsightRoiSample`, HV/shaping/gain/offset/preset/48-bit ROI integral/cubic detector temp/PCB temp formulas | always (`serde` optional on enums) |
| `src/ethernet/data.rs` | `0x00BB` `MMGetData` PHA (View 0/1), List Mode (`0x351A` + `<= 2048`-word `NonIdempotent` chunking + `ListStream`), InSight `1024`-sample capture + `ArmInsight` (`1 -> 0`), `0x3400..0x3418` memory engine for `ClearData`/ROIs/`SetData` | always |
| `src/ethernet/controls.rs` | Borrowed domain sub-handles (`EthernetHv`, `EthernetShaping`, `EthernetAmp`, `EthernetPresets`, `EthernetStabilizer`, `EthernetRois`, `EthernetAcquisition`, `EthernetListMode`, `EthernetListStream`, `EthernetInsight`, `EthernetDio`, `EthernetGate`, `EthernetTelemetry`, `EthernetFlash`, `EthernetRegisters`) | always |
| `src/ethernet/ascii.rs` | `DigiBaseE::send_ascii` CONNECTIONS-32 adapter, bit-31-preserving `SET_DATA`, `DDCmd0`/`DDCmd1` passthrough, metadata-preserving `INITIALIZE` | `ascii` *(optional, disabled by default)* |

## Integration Tests & Verification

- `digibase_rs/tests/usb_protocol_wire.rs` — end-to-end USB Standard (`0x000F`) and RH (`0x001F`) wire verification: multi-chunk `.rbf` cold boot, 64-byte ZLP boundary, hot non-destructive attach, unconfigured fail-fast, RMW preset-expiry coherence, 10-bit split `HVActual` latch, LLD-preserving fine gain, Standard vs RH `ClearData`, PHA + host ROIs, List Mode floor-block & RH `[0x01]` empty ack, InSight 24-bit sign-extension + re-arm, RH SEU & version.
- `digibase_rs/tests/ethernet_protocol_wire.rs` — end-to-end Ethernet `digiBASE-E` wire verification: real loopback UDP discovery (`discover_udp_on`) and live loopback TCP `DigiBaseE::connect` verifying 6-byte BE `MMCmd` framing and `Idempotent` vs `NonIdempotent` retry semantics (`cfg(feature = "ethernet")`), plus full offline control/shaping/View 0-1 ROI/List/InSight/telemetry/flash/register workflows.
- `digibase_rs/tests/ascii_compat.rs` *(requires `--features ascii`)* — CONNECTIONS-32 `send_ascii` parity across USB Standard, USB RH, and Ethernet `digiBASE-E` (feature masks, versions, abbreviations, checksums, `%129`/`%130`/`%131`/`%000064079`, `SET_DATA` bit-31 preservation, `DDCmd0`/`DDCmd1`, `INITIALIZE`, and transport/`FpgaNotConfigured` error propagation).
- `digibase_rs/tests/facade_parity.rs` — heterogeneous `Vec<DigiBase>` polymorphism across USB Standard, USB RH, and Ethernet `digiBASE-E`, plus `cfg(feature = "serde")` JSON round-trips.
- `digibase_rs/tests/hardware_smoke.rs` — `#[ignore]` non-destructive read-only smoke tests for physical USB and Ethernet hardware.

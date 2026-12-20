# ORTEC MCA Rust Drivers Architecture

Master architecture index for the standalone `#![forbid(unsafe_code)]` async Rust driver crates in this repository (see [README.md](../README.md) and [NOTICE](../NOTICE) for licensing, trademarks, and firmware notices):

- **`digidart` (`digidart_rs/`)** — ORTEC `digiDART` (`PID 0x0005`), `digiDART-LF` (`PID 0x0021`), and RS-232 (`38400` 8N1) multichannel analyzers.
- **`digibase` (`digibase_rs/`)** — ORTEC USB `digiBASE` (`PID 0x000F`), USB `digiBASE-RH` (`PID 0x001F`), and Ethernet `digiBASE-E` multichannel analyzers.
- **`detective_x` (`detective_x_rs/`)** — ORTEC USB `Detective-X` (`PID 0x003F`), USB legacy `Detective` family (`PID 0x0010`, `0x001A`, `0x0022`, `0x0023`, `0x0031`, `0x003E`), and network HTTP/JSON `Detective-X` (`/remote/v1/...`) HPGe spectrometers.

## Documentation Map

| Subsystem / Crate | Crate & Module Map | Wire Protocol Specification | Runtime Execution Flows |
|---|---|---|---|
| `digidart` (`digidart_rs/`) | [crate-map.md](architecture/crate-map.md) | [protocol.md](architecture/protocol.md) | [command-and-spectrum.md](architecture/flows/command-and-spectrum.md) |
| `digibase` (`digibase_rs/`) | [digibase-crate-map.md](architecture/digibase-crate-map.md) | [digibase-protocol.md](architecture/digibase-protocol.md) | [digibase-workflows.md](architecture/flows/digibase-workflows.md) |
| `detective_x` (`detective_x_rs/`) | [detective-x-crate-map.md](architecture/detective-x-crate-map.md) | [detective-x-protocol.md](architecture/detective-x-protocol.md) | [detective-x-workflows.md](architecture/flows/detective-x-workflows.md) |

## Repository High-Level Architecture

```mermaid
flowchart LR
  App["Caller Application"]

  subgraph DigiDartCrate["digidart_rs (crate: digidart)"]
    DD_Facade["DigiDart Async Facade (+ opt-in ascii)"]
    DD_Proto["ProtocolClient (BE codecs, PowerUpAlert, block cache)"]
    DD_Trans["Transport Trait (USB nusb / Serial tokio-serial / Mock)"]
    DD_Facade --> DD_Proto --> DD_Trans
  end

  subgraph DigiBaseCrate["digibase_rs (crate: digibase)"]
    DB_Facade["DigiBase Polymorphic Facade"]
    DB_Usb["DigiBaseUsb Client (80B RMW State, FPGA .rbf, + opt-in ascii)"]
    DB_Eth["DigiBaseE Client (MMCmd, Registers, List/Flash, + opt-in ascii)"]
    DB_UsbT["UsbTransport Trait (nusb / MockUsbTransport)"]
    DB_EthT["EthernetTransport Trait (tokio TCP+UDP / MockEthernetTransport)"]
    DB_Facade --> DB_Usb --> DB_UsbT
    DB_Facade --> DB_Eth --> DB_EthT
  end

  subgraph DetectiveXCrate["detective_x_rs (crate: detective_x)"]
    DX_Facade["DetectiveX Polymorphic Facade"]
    DX_Usb["DetectiveXUsb Client (7 USB PIDs, 14 Handles, + opt-in ascii)"]
    DX_Http["DetectiveXHttp Client (/remote/v1 REST, 3 Handles, Channel Lock)"]
    DX_UsbT["UsbTransport Trait (nusb FS+HS Bulk / MockUsbTransport)"]
    DX_HttpT["HttpTransport Trait (reqwest + rustls / MockHttpTransport)"]
    DX_Facade --> DX_Usb --> DX_UsbT
    DX_Facade --> DX_Http --> DX_HttpT
  end

  App --> DD_Facade
  App --> DB_Facade
  App --> DB_Usb
  App --> DB_Eth
  App --> DX_Facade
  App --> DX_Usb
  App --> DX_Http

  DD_Trans --> HW_DD["ORTEC digiDART / digiDART-LF (USB & RS-232)"]
  DB_UsbT --> HW_DBU["ORTEC digiBASE & digiBASE-RH (USB Bulk)"]
  DB_EthT --> HW_DBE["ORTEC digiBASE-E (UDP 25122 / TCP 41598)"]
  DX_UsbT --> HW_DXU["ORTEC Detective-X & Detective Family (USB VID 0x0A2D FS/HS Bulk)"]
  DX_HttpT --> HW_DXH["ORTEC Detective-X Network REST (HTTP/HTTPS :80)"]
```

## Shared Engineering Invariants

- **Zero `unsafe` code:** All three crates enforce `#![forbid(unsafe_code)]` on Rust Edition `2024`; `digibase` (`digibase_rs/`) and `detective_x` (`detective_x_rs/`) additionally enforce `#![warn(missing_docs)]` and target MSRV `1.85` (`rust-version = "1.85"`).
- **Non-destructive attach:**
  - `digidart` opens USB or RS-232 links with zero firmware traffic so active acquisitions and pending power-up alerts are preserved.
  - `digibase` attaches non-destructively to already-configured USB `digiBASE`/`digiBASE-RH` units (skipping `.rbf` reload and preserving live HV/acquisition) and opens Ethernet `digiBASE-E` TCP sockets with zero reset commands.
  - `detective_x` synchronizes USB links with link-sync framing + read-only metadata queries (never dropping HV, stopping acquisition, or clearing memory) and connects to HTTP units via read-only `GET /remote/v1/instrumentStatus` + best-effort `GET /remote/v1/calibration` (tolerating `404`/uncalibrated units).
- **Serialized per-device I/O:** Every client wraps its mutable transport and session cache inside `tokio::sync::Mutex`, guaranteeing `Send + Sync` sharing across Tokio tasks with strict wire serialization.
- **Safety-classified retries:** Wire exchanges carry an explicit `RetryPolicy` (`Idempotent` vs `NonIdempotent` / `WriteOnly` / `Never`). Destructive flash commits, HV actuation, state mutations, HTTP `PUT` acquisition commands, and FIFO-draining List Mode reads never re-transmit after bytes leave the link.
- **Opt-in CONNECTIONS-32 ASCII adapter (`feature = "ascii"`):** Disabled by default because typed async Rust APIs cover all hardware controls directly. When enabled, USB/Ethernet drivers expose `send_ascii` returning `Ok(AsciiResponse)` for protocol status/rejections (`%000`, `%000064079`, `%129`, `%130`, `%131`) while propagating transport/I/O errors as `Err(...)` (`DetectiveX::Http` returns `Err(Error::UnsupportedFeature)`).
- **Offline wire verification:** All three crates provide stateful in-memory mock transports compiled unconditionally (`--no-default-features` through `--all-features`) alongside `#[ignore]` non-destructive hardware smoke tests.

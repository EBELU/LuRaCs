# Independent Async Rust Drivers for ORTEC MCA & HPGe Hardware

Standalone, `#![forbid(unsafe_code)]` async Rust interoperability driver crates for ORTEC multichannel analyzers and HPGe spectrometers:

- **`digidart` (`digidart_rs/`)** — USB `digiDART` (`PID 0x0005`), USB `digiDART-LF` (`PID 0x0021`), and RS-232 (`38400` 8N1) `digiDART` MCAs.
- **`digibase` (`digibase_rs/`)** — USB `digiBASE` (`PID 0x000F`), USB `digiBASE-RH` (`PID 0x001F`), and Ethernet `digiBASE-E` (UDP `25122` discovery / TCP `41598`) MCAs.
- **`detective_x` (`detective_x_rs/`)** — USB `Detective-X` (`PID 0x003F`), USB legacy `Detective`-family instruments (`PID 0x0010`, `0x001A`, `0x0022`, `0x0023`, `0x0031`, `0x003E`), and network HTTP/JSON `Detective-X` (`/remote/v1/...`) HPGe spectrometers.

See [docs/architecture.md](docs/architecture.md) for full crate maps, wire-protocol specifications, and runtime execution flow diagrams.

## Cargo Features

Every crate compiles offline with `--no-default-features` using stateful in-memory mock transports. Default features enable the native hardware transports (`usb`, `serial`, `ethernet`, `http` as applicable).

- **`ascii` *(opt-in, disabled by default)*** — Enables the optional CONNECTIONS-32 ASCII command adapter (`send_ascii` and `AsciiResponse`). Typed async Rust APIs cover all hardware controls directly, so callers such as LuRaCs leave `ascii` disabled.
- **`serde` *(opt-in, disabled by default)*** — Enables `serde::Serialize` and `serde::Deserialize` derives on public domain, status, and metadata types.

## Proprietary Firmware Notice

No ORTEC software, drivers, libraries, or FPGA bitstreams (`digiBase.rbf`, `digiBaseRH.rbf`) are included or distributed. Cold-plugged USB `digiBASE` / `digiBASE-RH` units require users to supply their own legitimately obtained `.rbf` bitstream files at runtime (in LuRaCs via `Settings -> Scanning -> ORTEC .rbf folder` or `LURACS_ORTEC_RBF_DIR`), or attach non-destructively to an already-configured unit.

## Trademark & Non-Affiliation Notice

ORTEC, AMETEK, digiDART, digiDART-LF, digiBASE, digiBASE-RH, digiBASE-E, Detective-X, MicroDetective, Detective-200, and IDM-200 are trademarks or registered trademarks of AMETEK, Inc. These crates are independent, unofficial open-source interoperability drivers and are not affiliated with, endorsed by, or supported by AMETEK, Inc. or ORTEC.

## License

Dual-licensed under `MIT OR Apache-2.0` (compatible with LuRaCs's `GPL-3.0`). See [NOTICE](NOTICE) for full notices.

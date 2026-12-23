# `luracs-clients` — Subsystem Architecture

Hardware discovery (`usb_scan`, `serial_scan`), transport links (`BleLink`, `UsbLink` + `open_usb_device`, `TcpLink`, shared `HttpLink`, `OrtecLifecycleLink`), backoff/cancellation, all 6 detector drivers (with ORTEC `digibase`, `digidart`, and `detective_x` backed natively by the vendored `vendor/ortec/` crates — zero legacy `protocol.rs` files), serial GPS (`tokio-serial`), mocks, and the async `DeviceRunner`.

```mermaid
flowchart TD
    subgraph DISC["Discovery & Addressing"]
        USBS["usb_scan.rs (scan_usb_devices · exact PID -> name -> VID heuristics · RC-10x/11x/41x BLE)"]
        SERS["serial_scan.rs (scan_serial_ports · try_scan_serial_ports via tokio-serial)"]
        ADDR["device_wrapper_base.rs (DeviceKind · ConnectionType incl. Serial · DeviceAddress incl. Serial · DeviceState · SettingKind/SettingValue + Action · PollConfig · Telemetry)"]
        REG["devices/mod.rs (connect_device_with_options · ConnectOptions::fpga_dir · USB PID fallbacks · Custom Driver Registry)"]
    end

    subgraph LINK_SUB["Transport & Lifecycle Layer (link/ & ortec_common.rs)"]
        LT["link/mod.rs (DeviceLink trait · LinkError · LinkStatus)"]
        POL["link/policy.rs (ReconnectPolicy · NaN-safe BackoffStrategy · ReconnectLimit)"]
        BLE["link/ble.rs + ble_linux_att.rs (BleLink · Linux L2CAP ATT CID=4 fallback · pre-reconnect teardown · serialized GATT writes · 25s connect bound)"]
        USB["link/usb.rs (UsbLink persistent nusb bulk endpoints + URB cancel · shared open_usb_device Android FD / desktop bridge · UsbFdOpener)"]
        TCP["link/tcp.rs (TcpLink · pre-reconnect close · policy backoff + dual-half timeout drop)"]
        HTTP["link/http.rs (shared HttpLink · normalize_base_url · no_proxy LAN client · network_default + health probe)"]
        OLINK["devices/ortec_common.rs (OrtecLifecycleLink · vendored ORTEC error mappers · LURACS_ORTEC_RBF_DIR / fpga_dir .rbf resolver)"]
        MOCKL["link/mock.rs (MockLink · USB/BLE/Network/Serial)"]
    end

    subgraph VENDOR["Vendored ORTEC Driver Subtree (vendor/ortec/)"]
        VDB["digibase_rs (DigiBaseUsb · DigiBaseE MMCmd + UDP 25122 · NusbTransport::from_device)"]
        VDD["digidart_rs (DigiDart · UsbTransport::from_device · SerialTransport tokio-serial)"]
        VDX["detective_x_rs (DetectiveXUsb · DetectiveXHttp /remote/v1 · NusbTransport::from_device)"]
    end

    subgraph DRV_SUB["Driver Layer (driver/ & devices/)"]
        DT["driver/mod.rs (DeviceDriver · apply_standard_setting · HvControl · descending CalibrationPoly schema)"]
        DH["driver/helpers.rs (HvRampingGuard · compute_dead_time_pct · Sv/h & rem/h dose scaling)"]
        RATE["driver/rate_estimator.rs (CpsEstimator · NaN/negative & external-reset safe)"]
        RC["devices/radiacode/ (USB/BLE · io_lock · 4B NACK & stale-seq resync · 6B/10B DATA_BUF disambiguation · 19-VSFR batch controls & actions · RC-410 dosimeter mode)"]
        RS["devices/raysid/ (BLE · checksum3 + 0x55 RX framer · 0x30..0x32 + 0x64..0xAB live spectrum & 1B 0x3E sync · Low/Mid/High channelThAvg keV calibration · paced TX2 & 1B 01/0x0A settings · overload floor · worker_gen)"]
        DB["devices/digibase/ (USB digiBASE/RH 0x000F/0x001F + Ethernet digiBASE-E 41598 / UDP 25122 · .rbf load · non-destructive attach · HV/Amp)"]
        DD["devices/digidart/ (USB digiDART/LF 0x0005/0x0021 + desktop RS-232 tokio-serial 38400 8N1 · non-destructive attach · HV/Amp)"]
        DX["devices/detective_x/ (HTTP /remote/v1 + USB 0x003F & 6 legacy Detective PIDs · non-destructive attach · USB HvControl · GPS)"]
        IF["devices/identifinder/ (shared HttpLink + Latin-1/UTF-8 SSE · separate dose/count units · 15s idle / 1 MiB cap)"]
        MOCKD["mock_client.rs (MockDevice · in-memory HvControl/Calib/Settings · USB/BLE/Network/Serial)"]
        DMOCK["debug_mocks/ (DebugMockKind · 18 stateful driver mocks · NuclideSampler statistical convergence · localhost identiFINDER SSE)"]
        GPS["gps.rs + mock_gps.rs (tokio_serial::SerialStream · open_with_handle · multi-chunk 4 KiB NMEA + XOR · pre-open close · multi-GNSS GGA)"]
    end

    subgraph RUN_SUB["Async Runner Layer (runner/)"]
        CAN["runner/cancel.rs (CancelToken · zero-alloc stack fast-path watch(bool) tree)"]
        EV["runner/events.rs (DeviceCommand · DeviceEvent · DeviceInfoUpdated · CommandFailed)"]
        RUN["runner/mod.rs (DeviceRunner · dosimeter channels==0 support · per-op 3-strike & resync cap · panic-safe cleanup)"]
    end

    USBS --> REG
    SERS --> REG
    ADDR --> REG
    REG --> BLE
    REG --> USB
    REG --> TCP
    REG --> HTTP
    REG --> OLINK
    REG --> MOCKL

    POL --> BLE
    POL --> TCP
    POL --> HTTP
    POL --> OLINK
    LT --- BLE
    LT --- USB
    LT --- TCP
    LT --- HTTP
    LT --- OLINK
    LT --- MOCKL

    USB --> VDB
    USB --> VDD
    USB --> VDX
    VDB --> DB
    VDD --> DD
    VDX --> DX
    OLINK --> DB
    OLINK --> DD
    OLINK --> DX

    BLE --> RC
    USB --> RC
    BLE --> RS
    HTTP --> IF
    MOCKL --> MK_JOIN["MockDevice Binding"]
    MK_JOIN --> MOCKD
    DMOCK --> RUN

    DT --- RC
    DT --- RS
    DT --- DB
    DT --- DD
    DT --- DX
    DT --- IF
    DT --- MOCKD
    DH --- DB
    DH --- DD
    DH --- DX
    DH --- IF
    RATE --- DB
    RATE --- DX

    RC --> RUN
    RS --> RUN
    DB --> RUN
    DD --> RUN
    DX --> RUN
    IF --> RUN
    MOCKD --> RUN

    CAN --> RUN
    CAN --> LT
    EV <--> RUN
```

## Supported Hardware & Transport Matrix

| Detector Family (`DeviceKind`) | Models / IDs / Ports | Transports (`ConnectionType`) | Link & Backend | Key Notes |
|---|---|---|---|---|
| **ORTEC `digiBASE`** (`DigiBase`) | USB `digiBASE` (`0x0A2D:0x000F`), `digiBASE-RH` (`0x0A2D:0x001F`); Ethernet `digiBASE-E` (TCP `41598`, UDP LAN discovery `25122`) | `Usb`, `Network` | `OrtecLifecycleLink` + vendored `digibase` ([digibase-crate-map.md](../../vendor/ortec/docs/architecture/digibase-crate-map.md)) via `open_usb_device` / TCP `MMCmd` | Non-destructive attach; loads user-supplied `digiBase.rbf` / `digiBaseRH.rbf` via `ConnectOptions::fpga_dir` or `LURACS_ORTEC_RBF_DIR` only when SRAM FPGA is unconfigured; opt-in `ascii` feature disabled in LuRaCs |
| **ORTEC `digiDART`** (`DigiDart`) | USB `digiDART` (`0x0A2D:0x0005`), `digiDART-LF` (`0x0A2D:0x0021`); Desktop RS-232 (`38400` 8N1 default) | `Usb`, `Serial` (`DeviceAddress::Serial`) | `OrtecLifecycleLink` + vendored `digidart` ([crate-map.md](../../vendor/ortec/docs/architecture/crate-map.md)) via `open_usb_device` / `tokio-serial` `SerialTransport` | Non-destructive attach; RS-232 desktop-only (`NotSupported` on Android); full HV & amp controls; opt-in `ascii` feature disabled in LuRaCs |
| **ORTEC `Detective-X`** (`DetectiveX`) | Network HTTP `/remote/v1/...` (default port `80`); USB `Detective-X` (`0x0A2D:0x003F`) + 6 legacy `Detective` PIDs (`0x0010`, `0x001A`, `0x0022`, `0x0023`, `0x0031`, `0x003E`) | `Network`, `Usb` | `OrtecLifecycleLink` + vendored `detective_x` ([detective-x-crate-map.md](../../vendor/ortec/docs/architecture/detective-x-crate-map.md)) via `open_usb_device` / `reqwest` | Non-destructive attach (starts only if idle); embedded GPS support; USB `HvControl` + amp/gate/audio settings; opt-in `ascii` feature disabled in LuRaCs |
| **RadiaCode** (`Radiacode`) | `101`/`102`/`103`/`110`/`410` (`0x0483:0xF123`, BLE `RadiaCode`/`RC-10x`/`RC-11x`/`RC-41x`) | `Usb`, `Ble` | `UsbLink` / `BleLink` | Serialized `io_lock`, 19-VSFR batch controls & `Action` triggers, RC-410 dosimeter mode (`channels == 0`) |
| **RaySID** (`Raysid`) | BLE `RaySID` | `Ble` | `BleLink` (+ Linux `L2CAP` `ATT` `CID=4` direct path) | 24-bit `checksum3` + `0x55` RX framer, `0x30..0x32` + `0x64..0xAB` live/sync spectrum & 1-byte `0x3E` pull, `Low`/`Mid`/`High` `channelThAvg`-compensated `keV` calibration, paced TX2 writes, `1B 01`/`0x0A` settings sync, survives `RN487x` pipelined `ATT` connect burst on Linux |
| **FLIR `identiFINDER R400`** (`Identifinder400`) | Network HTTP + SSE / SignalR | `Network` | Shared `link/http.rs` (`HttpLink`, `normalize_base_url`) | Latin-1/UTF-8 SSE stream, separate dose & count units, 15s idle / 1 MiB cap |
| **Mock & GPS** (`Mock`, `Gps`) | Built-in `MockDevice`; NMEA serial GPS (`tokio_serial::SerialStream`) & `MockGps` | `Usb`, `Ble`, `Network`, `Serial` | `MockLink` / `Gps::open_with_handle` | Synthetic testing + multi-GNSS NMEA/XOR parsing |

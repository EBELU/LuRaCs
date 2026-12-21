# `luracs-clients` — Subsystem Architecture

Hardware discovery, transport links, backoff/cancellation, all 6 detector drivers + GPS + mocks, and the async `DeviceRunner`.

```mermaid
flowchart TD
    subgraph DISC["Discovery & Addressing"]
        USBS["usb_scan.rs (scan_usb_devices · exact PID -> name -> VID heuristics · RC-10x/11x/41x BLE) & serial_scan.rs (scan_serial_ports · try_scan_serial_ports via tokio-serial)"]
        ADDR["device_wrapper_base.rs (DeviceKind · DeviceAddress · DeviceState · SettingKind/SettingValue + Action · PollConfig · Telemetry)"]
        REG["devices/mod.rs (connect_device_with_options · digiBASE STD/RH fallback · Custom Driver Registry)"]
    end

    subgraph LINK_SUB["Transport Layer (link/)"]
        LT["link/mod.rs (DeviceLink trait · LinkError · LinkStatus)"]
        POL["link/policy.rs (ReconnectPolicy · NaN-safe BackoffStrategy · ReconnectLimit)"]
        BLE["link/ble.rs (BleLink · pre-reconnect teardown · serialized GATT writes · 10s connect bound)"]
        USB["link/usb.rs (UsbLink · persistent nusb bulk_in/out endpoints + URB cancel · UsbFdOpener hook)"]
        TCP["link/tcp.rs (TcpLink · pre-reconnect close · policy backoff + dual-half timeout drop)"]
        HTTP["detective_x/driver.rs (Arc(HttpLink) · no_proxy LAN client · network_default + health probe)"]
        MOCKL["link/mock.rs (MockLink)"]
    end

    subgraph DRV_SUB["Driver Layer (driver/ & devices/)"]
        DT["driver/mod.rs (DeviceDriver · apply_standard_setting · HvControl · descending CalibrationPoly schema)"]
        DH["driver/helpers.rs (HvRampingGuard · compute_dead_time_pct · Sv/h & rem/h dose scaling)"]
        RATE["driver/rate_estimator.rs (CpsEstimator · NaN/negative & external-reset safe)"]
        RC["devices/radiacode/ (USB/BLE · io_lock · 4B NACK & stale-seq resync · 6B/10B DATA_BUF disambiguation · 19-VSFR batch controls & actions · RC-410 dosimeter mode)"]
        RS["devices/raysid/ (BLE · pause-safe rx/ping workers · overload floor · worker_gen StreamHealth)"]
        DB["devices/digibase/ (USB · exact 80B/4096B framing + drain · 640-bit StatusRegister · ExtGateMode · HV/Amp)"]
        DD["devices/digidart/ (USB · strict send_recv + drain · coarse & conversion gain controls · CachedSpectrum · HV/Amp)"]
        DX["devices/detective_x/ (HTTP · locked channels · Sv/h units · ISO-8601 P..W..D · GPS)"]
        IF["devices/identifinder/ (HTTP + Latin-1/UTF-8 SSE · separate dose/count units · 15s idle / 1 MiB cap)"]
        MOCKD["mock_client.rs (MockDevice · in-memory HvControl/Calib/Settings)"]
        GPS["gps.rs + mock_gps.rs (tokio-serial SerialStream · multi-chunk 4 KiB NMEA + XOR · pre-open close · multi-GNSS GGA preservation)"]
    end

    subgraph RUN_SUB["Async Runner Layer (runner/)"]
        CAN["runner/cancel.rs (CancelToken · zero-alloc stack fast-path watch(bool) tree)"]
        EV["runner/events.rs (DeviceCommand · DeviceEvent · DeviceInfoUpdated · CommandFailed)"]
        RUN["runner/mod.rs (DeviceRunner · dosimeter channels==0 support · per-op 3-strike & resync cap · panic-safe cleanup)"]
    end

    USBS --> REG
    ADDR --> REG
    REG --> BLE
    REG --> USB
    REG --> TCP
    REG --> HTTP
    REG --> MOCKL

    POL --> BLE
    POL --> TCP
    POL --> HTTP
    LT --- BLE
    LT --- USB
    LT --- TCP
    LT --- HTTP
    LT --- MOCKL

    BLE --> RC
    USB --> RC
    BLE --> RS
    USB --> DB
    USB --> DD
    HTTP --> DX
    HTTP --> IF
    MOCKL --> MOCKD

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
    RATE --- DD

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

# `luracs-clients` — Subsystem Architecture

Hardware discovery, transport links, backoff/cancellation, all 6 detector drivers + GPS + mocks, and the async `DeviceRunner`.

```mermaid
flowchart TD
    subgraph DISC["Discovery & Addressing"]
        USBS["usb_scan.rs (scan_usb_devices · try_scan_usb_devices · identify_usb/ble)"]
        ADDR["device_wrapper_base.rs (DeviceKind · DeviceAddress · DeviceState · PollConfig · Telemetry)"]
        REG["devices/mod.rs (connect_device_with_options · ConnectOptions · Custom Driver Registry)"]
    end

    subgraph LINK_SUB["Transport Layer (link/)"]
        LT["link/mod.rs (DeviceLink trait · LinkError · LinkStatus)"]
        POL["link/policy.rs (ReconnectPolicy · BackoffStrategy · ReconnectLimit)"]
        BLE["link/ble.rs (BleLink · BleBackend · BtleplugBackend · target_address matching)"]
        USB["link/usb.rs (UsbLink · nusb bulk_in/out + write timeout · UsbFdOpener hook)"]
        TCP["link/tcp.rs (TcpLink · policy backoff + write timeout)"]
        HTTP["detective_x/driver.rs (Arc<HttpLink> · network_default + health probe)"]
        MOCKL["link/mock.rs (MockLink)"]
    end

    subgraph DRV_SUB["Driver Layer (driver/ & devices/)"]
        DT["driver/mod.rs (DeviceDriver · HvControl · SettingDescriptor · schemas)"]
        DH["driver/helpers.rs (HvRampingGuard · compute_dead_time_pct · SI dose scaling)"]
        RATE["driver/rate_estimator.rs (CpsEstimator · NaN & external-reset safe)"]
        RC["devices/radiacode/ (USB/BLE · io_lock · coalesced rx_buf · v0/v1)"]
        RS["devices/raysid/ (BLE · rx/ping workers · worker_gen StreamHealth · EnergyRange)"]
        DB["devices/digibase/ (USB · 640-bit StatusRegister · ZLP-safe · HV/Amp)"]
        DD["devices/digidart/ (USB · strict send_recv · CachedSpectrum · HV/Amp)"]
        DX["devices/detective_x/ (HTTP · SI units · P..D ISO-8601 · GPS)"]
        IF["devices/identifinder/ (HTTP + SSE · 15s idle timeout · 1 MiB cap · SignalR)"]
        MOCKD["mock_client.rs (MockDevice · in-memory HvControl/Calib/Settings)"]
        GPS["gps.rs + mock_gps.rs (4 KiB NMEA + XOR · poll_checked · SerialByteSource)"]
    end

    subgraph RUN_SUB["Async Runner Layer (runner/)"]
        CAN["runner/cancel.rs (CancelToken · watch<bool> parent/child tree)"]
        EV["runner/events.rs (DeviceCommand · DeviceEvent · CommandFailed)"]
        RUN["runner/mod.rs (DeviceRunner · DeviceHandle · 3-strike tolerance · cleanup)"]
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

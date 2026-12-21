# End-to-End Flow: Live Hardware Clients (`luracs-clients` ↔ `RunManager`)

Complete runtime sequence and error/reconnect state machine from UI Connect click (or LAN/USB/Serial scan) through non-destructive attach, steady-state polling, command execution, fault recovery, and bounded shutdown.

### ORTEC Transport & Lifecycle Highlights

- **Shared USB Open Path (`link/usb.rs::open_usb_device`)**: On desktop, opens via `nusb` bus enumeration (`close_guard = None`). On Android, invokes the registered `UsbFdOpener`, duplicates the FD into `nusb::Device::from_fd`, and hands `(device, close_guard)` directly into vendored ORTEC `NusbTransport::from_device(..., close_guard)` (`digibase`, `detective_x`) or `UsbTransport::from_device(..., close_guard)` (`digidart`) so `close_guard` always drops *after* `nusb::Device` releases its interface.
- **Lifecycle Supervision (`OrtecLifecycleLink`)**: Vendored ORTEC drivers (`digibase`, `digidart`, `detective_x`) own their physical transports internally and expose an `Arc` of `OrtecLifecycleLink` as the `DeviceLink` supervised by `DeviceRunner`, coordinating `LinkStatus`, `ReconnectPolicy`, idempotent `on_close` teardown hooks, and policy-driven `on_reconnect` loops.
- **Non-Destructive Connect & Reconnect**: Connecting or reconnecting `digiBASE` / `digiBASE-RH` / `digiBASE-E`, `digiDART` / `digiDART-LF` (USB or RS-232), and `Detective-X` (HTTP or USB) preserves active spectra and HV state — `on_reconnect()` inspects device status and starts acquisition only if the MCA is currently idle.
- **Transport Coverage**:
  - **`digiBASE-E` Ethernet**: Optional UDP broadcast discovery on port `25122` (`discover_ethernet`) followed by TCP `MMCmd` session on port `41598` (default).
  - **`digiDART` Desktop RS-232**: `ConnectionType::Serial` / `DeviceAddress::Serial` over `tokio-serial` (`digidart::SerialTransport`, default `38400` 8N1; returns `NotSupported` on Android).
  - **`Detective-X` HTTP & USB**: Network `/remote/v1/...` REST (`detective_x::DetectiveX::connect_http`) or USB `0x003F` + 6 legacy `Detective`-family PIDs (`0x0010`, `0x001A`, `0x0022`, `0x0023`, `0x0031`, `0x003E`) via `open_usb_device` + `NusbTransport::from_device`.

---

## 1. Connect, Poll, Command & Shutdown Sequence

```mermaid
sequenceDiagram
    participant UI as Frontend (egui / headless / mobile)
    participant ED as EventDispatcher
    participant RM as RunManager
    participant CD as connect_device_with_options
    participant DR as DeviceRunner (Tokio)
    participant DRV as DeviceDriver + DeviceLink / OrtecLifecycleLink

    Note over UI,DRV: 1. Optional Discovery & Connection with Duplicate Guard
    opt Optional digiBASE-E LAN Discovery
        UI->>CD: digibase::discover_ethernet (UDP 25122 broadcast)
        CD-->>UI: Vec of DiscoveredDigiBaseE (IP, TCP 41598, MAC)
    end
    UI->>ED: AppCommand::ConnectDevice (kind, addr, conn_type, use_gps)
    ED->>RM: add_device_with_options with ConnectOptions (use_gps, fpga_dir)
    RM->>RM: Guard addr_key in pending_adds + devices (evicts finished zombie)
    RM->>CD: spawn async connect (select! with root CancelToken)
    alt USB ORTEC (digiBASE / digiDART / Detective-X)
        CD->>DRV: open_usb_device (desktop nusb or Android UsbFdOpener) -> from_device(..., close_guard)
        opt digiBASE USB SRAM unconfigured
            CD->>DRV: Load digiBase.rbf / digiBaseRH.rbf from fpga_dir or LURACS_ORTEC_RBF_DIR
        end
    else Ethernet digiBASE-E / HTTP Detective-X / HTTP identiFINDER
        CD->>DRV: Open TCP MMCmd 41598, DetectiveX HTTP /remote/v1, or shared HttpLink
    else Desktop RS-232 digiDART (ConnectionType::Serial)
        CD->>DRV: Open digidart::SerialTransport via tokio-serial (38400 8N1 default)
    else BLE / RadiaCode USB / Mock
        CD->>DRV: Open BleLink, UsbLink, or MockLink
    end
    CD->>DRV: Non-destructive on_reconnect() (start only if idle, preserve active spectra)
    CD-->>RM: ConnectedDriver (Box dyn DeviceDriver, Box dyn DeviceLink / OrtecLifecycleLink)
    RM->>UI: Emit DeviceWrapped, DeviceConnected (+ DeviceSpectrumRequested if channels > 0)
    RM->>DR: DeviceRunner::spawn_with_cancel(driver, link, poll_cfg, tx, child_cancel)
    RM->>RM: Insert DeviceEntry (latest_state = Connected), release pending_adds

    Note over UI,DRV: 2. Steady-State Polling & Coalescing
    loop Every update_loop_delay (and spectrum_update_delay when channels > 0)
        DR->>DRV: read_realtime() / read_status() / read_spectrum() (skipped if channels == 0 or NotSupported) / read_gps()
        DRV-->>DR: Telemetry (or Err(LinkError) if stream or transport died)
        DR-->>RM: DeviceEvent (RealTimeUpdated / StatusUpdated / SpectrumUpdated)
    end
    UI->>RM: RunManager::poll(&mut self)
    RM->>RM: Coalesce queued SpectrumUpdated & StatusUpdated per device
    RM->>RM: Drop non-terminal events for removed devices · poll_checked() GPS
    RM-->>UI: RunManagerEvent -> SpectrumManager (channel-mismatch guarded) / SpectrogramManager / UI (ribbon & error toasts)

    Note over UI,DRV: 3. Device Commands, Action Triggers & Dynamic Channel Sync
    UI->>ED: AppCommand::SendDeviceCommand (SetSetting incl. Action / SetHv / Reset / ...)
    ED->>RM: send_device_command(&mut self, name, cmd)
    RM->>DR: DeviceHandle::try_send_command(cmd)
    DR->>DRV: apply_setting / hv_control / reset_spectrum
    alt Command succeeds
        DR-->>RM: SettingApplyResult (+ SettingsSnapshot unless power_off Action, + DeviceInfoUpdated if info changed)
        RM-->>UI: DeviceSettingApplied + DeviceSettingsUpdated (+ DeviceSpectrumRequested if channels changed)
    else Command fails
        DR-->>RM: DeviceEvent::CommandFailed
        RM-->>UI: RunManagerEvent::DeviceError
    end

    Note over UI,DRV: 4. Graceful Bounded Shutdown
    UI->>RM: RunManager::shutdown(&mut self)
    RM->>RM: root CancelToken.cancel() + cancel all tracked BLE scans
    RM->>DR: DeviceCommand::Shutdown (child_cancel already tripped)
    DR->>DRV: cleanup(): stop_acquisition() (2s cap) + link.close() (runs OrtecLifecycleLink on_close & drops close_guard last)
    alt Exits within 5s timeout
        DR-->>RM: DeviceStateUpdated(Stopped)
    else Stalled past 5s
        RM->>DR: handle.abort()
        RM-->>UI: Emit DeviceStateUpdated(Stopped) + DeviceRemoved
    end
```

---

## 2. `DeviceRunner` Poll, Error-Tolerance & Reconnect State Machine

```mermaid
stateDiagram-v2
    [*] --> Connected: spawn_with_cancel() (already connected)

    state Connected {
        [*] --> PollTick
        PollTick --> SleepOrCommand: Ok (reset op strikes & unrecovered_reconnects)
        SleepOrCommand --> PollTick: timer loop elapsed
        SleepOrCommand --> HandleCommand: DeviceCommand received (cancel-aware)
        HandleCommand --> SleepOrCommand: Ok or CommandFailed emitted
    }

    Connected --> TransientCheck: Poll returns Err(Timeout or Protocol)
    TransientCheck --> Connected: op_strikes <= 3 (warn & retry next tick for that op)
    TransientCheck --> Reconnecting: op_strikes > 3 AND policy.is_reconnectable() AND resync_budget_ok
    TransientCheck --> FatalExit: op_strikes > 3 AND (!policy.is_reconnectable() OR persistent Protocol after resync)

    Connected --> Reconnecting: Err(Recoverable LinkError) AND policy.is_reconnectable() AND within ReconnectPolicy
    Connected --> FatalExit: Err(Non-reconnectable Disconnected -> ConnectionLost / Fatal -> Error)

    state Reconnecting {
        [*] --> LinkReconnect
        LinkReconnect --> DriverOnReconnect: Tear down stale BLE/TCP/HTTP/ORTEC handle then link.reconnect(&cancel) Ok
        LinkReconnect --> ReconnectExhausted: Policy exhausted (ConnectionLost) or Fatal (Error)
        DriverOnReconnect --> LinkReconnect: on_reconnect() Err & policy attempts remain (link.reconnect owns backoff)
        DriverOnReconnect --> ReconnectExhausted: on_reconnect() Err & policy exhausted
    }

    Reconnecting --> Connected: link.reconnect + non-destructive driver.on_reconnect Ok (emit Reconnected + Connected)
    Reconnecting --> FatalExit: ReconnectExhausted (emit PollFailed as ConnectionLost or Error)

    Connected --> Cleanup: Shutdown cmd / CancelToken / handle dropped / events_tx closed
    Reconnecting --> Cleanup: CancelToken tripped (BleLink runs StopScanOnDrop)
    FatalExit --> Cleanup: Emit PollFailed (Error or ConnectionLost)

    state Cleanup {
        [*] --> StopAcq: driver.stop_acquisition() (2s cap, skipped if link already Disconnected/Failed)
        StopAcq --> CloseLink: link.close().await (idempotent OrtecLifecycleLink on_close, also inside catch_unwind)
        CloseLink --> [*]
    }

    Cleanup --> [*]: Emit Stopped (if graceful) · entry replaceable on next connect
```

# End-to-End Flow: Live Hardware Clients (`luracs-clients` ↔ `RunManager`)

Complete runtime sequence and error/reconnect state machine from UI Connect click through steady-state polling, command execution, fault recovery, and bounded shutdown.

---

## 1. Connect, Poll, Command & Shutdown Sequence

```mermaid
sequenceDiagram
    participant UI as Frontend (egui / headless / mobile)
    participant ED as EventDispatcher
    participant RM as RunManager
    participant CD as connect_device_with_options
    participant DR as DeviceRunner (Tokio)
    participant DRV as DeviceDriver + DeviceLink

    Note over UI,DRV: 1. Connection & Duplicate Guard
    UI->>ED: AppCommand::ConnectDevice (kind, addr, use_gps)
    ED->>RM: add_device_with_options(&mut self, ...)
    RM->>RM: Guard addr_key in pending_adds + devices (evicts finished zombie)
    RM->>CD: spawn async connect (select! with root CancelToken)
    CD->>DRV: Open transport (BLE addr/name/substr, USB, TCP, Arc of HttpLink)
    CD-->>RM: (Box dyn DeviceDriver, Box dyn DeviceLink)
    RM->>UI: Emit DeviceWrapped, DeviceConnected, DeviceSpectrumRequested
    RM->>DR: DeviceRunner::spawn_with_cancel(driver, link, poll_cfg, tx, child_cancel)
    RM->>RM: Insert DeviceEntry (latest_state = Connected), release pending_adds

    Note over UI,DRV: 2. Steady-State Polling & Coalescing
    loop Every update_loop_delay (and spectrum_update_delay)
        DR->>DRV: read_realtime() / read_status() / read_spectrum() / read_gps()
        DRV-->>DR: Telemetry (or Err(LinkError) if RaySID/identiFINDER stream died)
        DR-->>RM: DeviceEvent (RealTimeUpdated / StatusUpdated / SpectrumUpdated)
    end
    UI->>RM: RunManager::poll(&mut self)
    RM->>RM: Coalesce queued SpectrumUpdated & StatusUpdated per device
    RM->>RM: Drop non-terminal events for removed devices · poll_checked() GPS
    RM-->>UI: RunManagerEvent -> SpectrumManager / SpectrogramManager / UI

    Note over UI,DRV: 3. Device Commands & Settings
    UI->>ED: AppCommand::SendDeviceCommand (SetSetting / SetHv / Reset / ...)
    ED->>RM: send_device_command(&mut self, name, cmd)
    RM->>DR: DeviceHandle::try_send_command(cmd)
    DR->>DRV: apply_setting / hv_control / reset_spectrum
    alt Command succeeds
        DR-->>RM: SettingApplyResult + SettingsSnapshot
        RM-->>UI: DeviceSettingApplied + DeviceSettingsUpdated
    else Command fails
        DR-->>RM: DeviceEvent::CommandFailed
        RM-->>UI: RunManagerEvent::DeviceError
    end

    Note over UI,DRV: 4. Graceful Bounded Shutdown
    UI->>RM: RunManager::shutdown(&mut self)
    RM->>RM: root CancelToken.cancel() + cancel all tracked BLE scans
    RM->>DR: DeviceCommand::Shutdown (child_cancel already tripped)
    DR->>DRV: cleanup(): stop_acquisition() (2s cap) + link.close()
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
        PollTick --> SleepOrCommand: Ok (reset transient_errors = 0)
        SleepOrCommand --> PollTick: timer elapsed
        SleepOrCommand --> HandleCommand: DeviceCommand received
        HandleCommand --> SleepOrCommand: Ok or CommandFailed emitted
    }

    Connected --> TransientCheck: Poll returns Err(Timeout or Protocol)
    TransientCheck --> Connected: consecutive_errors < 3 (warn & retry next tick)
    TransientCheck --> Reconnecting: consecutive_errors >= 3 AND policy.is_reconnectable()
    TransientCheck --> FatalExit: consecutive_errors >= 3 AND !policy.is_reconnectable()

    Connected --> Reconnecting: Err(Recoverable LinkError) AND policy.is_reconnectable()
    Connected --> FatalExit: Err(Fatal LinkError / Hardware / NotSupported)

    state Reconnecting {
        [*] --> LinkReconnect
        LinkReconnect --> DriverOnReconnect: link.reconnect(&cancel) Ok
        LinkReconnect --> ReconnectExhausted: Policy exhausted or Fatal
        DriverOnReconnect --> BackoffWait: on_reconnect() Err & attempts remain
        BackoffWait --> LinkReconnect: backoff elapsed
        DriverOnReconnect --> ReconnectExhausted: on_reconnect() Err & exhausted
    }

    Reconnecting --> Connected: link.reconnect + driver.on_reconnect Ok (emit Reconnected + Connected)
    Reconnecting --> FatalExit: ReconnectExhausted (emit PollFailed as ConnectionLost)

    Connected --> Cleanup: Shutdown cmd / CancelToken / handle dropped / events_tx closed
    Reconnecting --> Cleanup: CancelToken tripped (BleLink runs stop_scan)
    FatalExit --> Cleanup: Emit PollFailed (Error or ConnectionLost)

    state Cleanup {
        [*] --> StopAcq: driver.stop_acquisition() (2s timeout)
        StopAcq --> CloseLink: link.close().await
        CloseLink --> [*]
    }

    Cleanup --> [*]: Emit Stopped (if graceful) · entry replaceable on next connect
```

# `digibase` Runtime Execution Flows

Sequence and workflow diagrams covering the primary runtime paths in `digibase`: USB FPGA cold boot & hot attach, USB RMW state & readout, Ethernet UDP discovery & TCP `MMCmd` retry gating, Ethernet Register/List/Flash flows, and unified `DigiBase` + opt-in CONNECTIONS-32 `send_ascii` dispatch.

Back to [architecture index](../../architecture.md) | See also [digibase-protocol.md](../digibase-protocol.md) and [digibase-crate-map.md](../digibase-crate-map.md).

## 1. USB Cold-Boot FPGA Upload vs Non-Destructive Hot Attach

```mermaid
sequenceDiagram
  participant Caller
  participant Client as "DigiBaseUsb"
  participant Fpga as "usb::fpga"
  participant Trans as "UsbTransport (FullSpeed / HighSpeed)"
  participant Dev as "digiBASE / digiBASE-RH"

  Caller->>Client: connect_transport(transport, fpga_source)
  Client->>Fpga: is_fpga_configured (opcode 0x06 on FullSpeed)
  alt Standard PID 0x000F
    Fpga->>Trans: FS SendCommandZlp TX [0x06]
    Trans->>Dev: Bulk OUT / IN
    Dev-->>Fpga: rx[0] == 1 means configured
  else Radiation-Hardened PID 0x001F
    Fpga->>Trans: FS UsbDialogPadByte TX [0x06, 0x00, 0x02, 0x00]
    Trans->>Dev: Bulk OUT / IN
    Dev-->>Fpga: rx[0] == 0 means configured (opposite polarity)
  end

  alt Already Configured (Hot Non-Destructive Attach)
    Note over Client,Dev: Skips .rbf upload even when fpga_source is Some, preserving live HV and acquisition
    Client->>Trans: GetHardwareState (0x01 on variant MCA pipe)
    Trans-->>Client: 80-byte HardwareState + status
    Client-->>Caller: Ok(DigiBaseUsb ready)
  else Unconfigured and fpga_source is Some (Cold Boot)
    Client->>Fpga: InitFPGA (0x04 on FullSpeed)
    loop Each chunk up to 0xEFF0 (61424 B)
      Note over Fpga,Trans: Standard sends [0x05, chunk] and RH sends [0x05, 0x00, 0x02, 0x00] + chunk on FS with SendCommandZlp
      Fpga->>Trans: LoadFPGA (0x05)
      Trans->>Dev: Bulk OUT (+ ZLP if len % 64 == 0)
      Dev-->>Fpga: chunk ack
    end
    Client->>Fpga: Verify IsFPGAConfigured (0x06)
    opt Radiation-Hardened only
      Client->>Fpga: HardwareResetFPGA (0x11 on FullSpeed UsbDialogPadByte)
    end
    Client->>Trans: SetHardwareState (0x00) safe defaults + shaping/init strobes -> clear strobes
    Client->>Trans: ClearData (Standard 0x02 4097B FS or RH 0x04 1B HS)
    Client-->>Caller: Ok(DigiBaseUsb configured)
  else Unconfigured and fpga_source is None
    Note over Client: Marks fpga_configured = Some(false)
    Client-->>Caller: Ok(unconfigured DigiBaseUsb, MCA calls fail fast with FpgaNotConfigured until fpga().load)
  end
```

## 2. USB Atomic RMW State Sync & PHA / List / InSight Readout

```mermaid
sequenceDiagram
  participant Caller
  participant Client as "DigiBaseUsb"
  participant State as "usb::state / usb::data"
  participant Trans as "UsbTransport (MCA Pipe)"

  Note over Client: All operations hold tokio::sync::Mutex on UsbInner

  Caller->>Client: Typed setter (e.g. amp().set_fine_gain or amp().set_uld)
  Client->>State: ensure_configured + read_hardware_state (0x01)
  State->>Trans: TX [0x01] -> RX 81 bytes
  State->>State: reconcile_stopped_control (clear stale CTRL_START if Status bit 0 == 0)
  State->>State: Apply mutation + strobe bits (FineGain/Offset/ULD) while preserving live counters
  State->>Trans: SetHardwareState (0x00 + 80 bytes) -> RX [0x01]
  State->>State: clear_strobes() and update cached_state
  Client-->>Caller: Ok(outcome)

  Caller->>Client: acquisition().read_spectrum()
  Client->>State: SetHardwareState (MemStart=0, MemSize=64 blocks)
  State->>Trans: GetData (0x80) -> up to 4096 bytes LE u32 counts
  State->>State: Separate 31-bit counts and overlay host-side RoiMask into roi_flags
  Client-->>Caller: Ok(Spectrum)

  Caller->>Client: acquisition().read_list_events(max_words)
  Note over State: Floor max_words to whole 64-byte blocks (blocks = max_words / 16)
  opt MemStart != 0 or MemSize != blocks
    State->>Trans: SetHardwareState (MemStart=0, MemSize=blocks)
  end
  State->>Trans: GetData (0x80, max_rx = blocks * 64)
  Note over State: RH HighSpeed synthetic [0x01] reply maps to empty ListBatch
  Client-->>Caller: Ok(ListBatch)

  Caller->>Client: insight().read_waveform()
  State->>Trans: GetHardwareState (0x01) -> verify Status bit 2 (WFM_READY)
  State->>Trans: GetInsighData (0x03) -> 256 x u32 LE
  State->>State: Decode 23-bit signed ADC samples + bit-23 marker flag
  State->>Trans: ArmInsight (InSightCtl bit 5 low -> refresh 0x01 -> bit 5 high)
  Client-->>Caller: Ok(InsightWaveform)
```

## 3. Ethernet UDP Discovery & TCP `MMCmd` Idempotency-Gated Retry

```mermaid
sequenceDiagram
  participant Caller
  participant Disc as "discover_udp_on (UDP 25122)"
  participant Tcp as "TcpEthernetTransport (TCP 41598)"
  participant Dev as "digiBASE-E Hardware"

  Caller->>Disc: DigiBaseE::discover(timeout)
  Disc->>Dev: UDP Broadcast "DIGIBASE\0" (9 bytes) to port 25122
  Dev-->>Disc: 104-byte (0x68) device-info datagram (name[10..26], mac[26..32])
  Note over Disc: Ignores non-104B packets and deduplicates by (IpAddr, MAC)
  Disc-->>Caller: Ok(Vec of DiscoveredDevice)

  Caller->>Tcp: DigiBaseE::connect(addr, config)
  Tcp->>Dev: TCP connect (TCP_NODELAY, 4s timeout, zero bytes sent)
  Tcp-->>Caller: Ok(DigiBaseE)

  Caller->>Tcp: mm_cmd(cmd_id, payload, expected_rx_len, retry_policy, timeout_override)
  Note over Tcp: Takes ownership of TcpStream before await so cancellation drops tainted socket
  Tcp->>Dev: 6-byte BE header [cmd_id_be, payload_len_be, rx_len_be] + payload
  alt Complete reply received within timeout
    Dev-->>Tcp: exact expected_rx_len bytes
    Tcp->>Tcp: Restore live TcpStream
    Tcp-->>Caller: Ok(rx)
  else Timeout or I/O error
    Tcp->>Tcp: Drop broken TcpStream immediately
    alt retry_policy == RetryPolicy::Idempotent and attempt < max_retries
      Tcp->>Dev: Reconnect fresh TCP socket and re-transmit identical frame
      Dev-->>Tcp: exact expected_rx_len bytes
      Tcp-->>Caller: Ok(rx)
    else retry_policy == RetryPolicy::NonIdempotent (SetHV, Flash Commit, List MMGetData, Writes)
      Note over Tcp: Zero retries after transmit, next caller operation reconnects cleanly
      Tcp-->>Caller: Err(Timeout or Io)
    end
  end
```

## 4. Ethernet Register, List Mode Streaming & Flash Recovery Flows

```mermaid
sequenceDiagram
  participant Caller
  participant Client as "DigiBaseE"
  participant Proto as "ethernet::protocol / ethernet::data"
  participant Trans as "EthernetTransport"

  Caller->>Client: shaping().set_rise_time_us(us)
  Client->>Proto: ReadReg (600, Idempotent) 0x0206 & 0x0208 to preserve flat-top width
  Proto->>Trans: SetReg (601, NonIdempotent) 0x0206, 0x0208, pulse 0x0000 (0x03) & 0x2300 (1 -> 0)
  Client-->>Caller: Ok(RoundedOutcome)

  Caller->>Client: list_mode().read_batch(max_words)
  Client->>Proto: ReadRegL (602, Idempotent) 0x351A -> available = (raw & 0x7FFFF) >> 1
  loop remaining > 0 (chunks of <= 2048 words)
    Proto->>Trans: MMGetData (0x00BB, NonIdempotent) [0, 0, 0, 0, chunk_le]
    Trans-->>Proto: chunk * 4 bytes LE u32 FIFO words
  end
  Client-->>Caller: Ok(ListBatch)

  Caller->>Client: flash().stage_param(k, v) / commit() / recover_fpga()
  Proto->>Trans: 0x002C (Stage, NonIdempotent) -> 0x2AFB (Commit, NonIdempotent)
  Proto->>Trans: 0x2713 (FPGA Recovery, NonIdempotent, timeout_override = 20s)
  Client-->>Caller: Ok(())
```

## 5. Unified `DigiBase` Facade & Opt-in CONNECTIONS-32 `send_ascii` Dispatch (`feature = "ascii"`)

`send_ascii` is gated behind the opt-in `ascii` Cargo feature (disabled by default; typed async methods cover all hardware controls directly).

```mermaid
flowchart TD
  Host["Caller Application / CONNECTIONS-32 Host"] --> Facade["DigiBase Enum (Usb / Ethernet)"]
  Facade --> |"Typed MCA API"| Shared["Lowest-Common-Denominator Methods (HV, Gain, LLD, Presets, Stabilizer, ROIs, Spectrum, List, InSight)"]
  Facade --> |"Escape Hatches"| Specific["as_usb() / as_ethernet() Family-Specific Handles"]
  Facade -. "feature: ascii (optional)" .-> Common["ascii_common::parse_line (512B limit, tokenizer, quoted escapes)"]

  Common --> |"Len > 512"| E130L["Ok(AsciiResponse %130129085)"]
  Common --> |"USB Family"| UsbTable["ascii_common::match_command (usb::ascii command table)"]
  Common --> |"Ethernet Family"| EthTable["ascii_common::match_command (ethernet::ascii command table)"]

  UsbTable --> |"Unrecognized"| E129["Ok(AsciiResponse %129001082)"]
  EthTable --> |"Unrecognized"| E129
  UsbTable --> |"Matched Cmd"| Check["ascii_common::validate_arities (optional trailing 8-bit ORTEC checksum)"]
  EthTable --> |"Matched Cmd"| Check

  Check --> |"Bad Checksum"| E130C["Ok(AsciiResponse %130128084)"]
  Check --> |"Wrong Arity"| E131W["Ok(AsciiResponse %131133081)"]
  Check --> |"Valid Command"| Exec["Execute Typed / Wire Handler"]

  Exec --> |"Out of Range / Busy / Stab Active"| E131["Ok(AsciiResponse %131129 / %131135 / %131136)"]
  Exec --> |"Quantized Step"| Warn["Ok(AsciiResponse %000064079)"]
  Exec --> |"Success"| OkResp["Ok(AsciiResponse optional $ payload + %000000069)"]
  Exec --> |"Transport I/O or FpgaNotConfigured"| ErrOut["Err(Error)"]
```

# `detective_x` Runtime Execution Flows

Sequence and workflow diagrams covering the primary runtime paths in `detective_x`: USB non-destructive connect (`Detective-X` `0x003F` vs legacy `Detective` family), USB PHA View 0/1 & List Mode streaming (`UsbListStream`), HTTP `/remote/v1/...` connect/polling/idempotency-gated retry, and opt-in USB CONNECTIONS-32 `send_ascii` dispatch.

Back to [architecture index](../../architecture.md) | See also [detective-x-protocol.md](../detective-x-protocol.md) and [detective-x-crate-map.md](../detective-x-crate-map.md).

## 1. USB Non-Destructive Connect (`Detective-X` vs Legacy `Detective` Family)

```mermaid
sequenceDiagram
  participant Caller
  participant Client as "DetectiveXUsb"
  participant Proto as "usb::protocol (Link Sync)"
  participant Trans as "UsbTransport (FS Pipe 1 OUT / Pipe 0 IN)"
  participant Dev as "ORTEC Detective-X / Detective Hardware"

  Caller->>Client: connect_transport(transport)
  Client->>Proto: check_for_usb(transport)
  loop attempt = 0..10 until aligned
    alt Detective-X (PID 0x003F, dev_seg = 0x01)
      Proto->>Trans: raw_fs_write 5 B [0x01, 0x9E, 0x00, 0xFF-attempt, 0x00]
    else Legacy Detective family (PID 0x0010, 0x001A, 0x0022, 0x0023, 0x0031, 0x003E)
      Proto->>Trans: raw_fs_write 10 B [0x9E, 0x00, 0xFF-attempt, 0x00, 0..0]
    end
    Trans->>Dev: Bulk OUT / Bulk IN (256 B)
    Dev-->>Proto: rx bytes
    alt rx.len() == 0xFF - attempt and rx[2..5] == "DET"
      Note over Proto: Link aligned, capture trimmed firmware_version
    else Stale packet or length mismatch
      Proto->>Trans: raw_fs_read(256) to drain stale buffer
    end
  end

  Note over Client,Dev: Strictly read-only metadata probes (never drops HV, never stops acquisition, never clears memory)
  Client->>Trans: QueryUInt(0x0083 SHOW_MODE) -> active AcquisitionMode
  Client->>Trans: QueryUInt(0x018D SHOW_MODE_MCA) -> in_mca_mode
  Client->>Trans: QueryUInt4(0x039E SHOW_FEATURES) -> 128-bit mask (+ fallback & MIOFEAT_PINGPONG)
  Client->>Trans: QueryUInt(0x0070 SHOW_GAIN_CONVERSION) -> conversion_gain
  Client->>Trans: QueryString(0x0092 SHOW_SNUM) -> serial (or USB descriptor fallback)
  Client-->>Caller: Ok(DetectiveXUsb ready)
```

## 2. USB PHA View 0/1 Readout (HS vs FS Fallback) & List Mode Streaming

```mermaid
sequenceDiagram
  participant Caller
  participant Client as "DetectiveXUsb (Acquisition / ListMode)"
  participant Data as "usb::data"
  participant Trans as "UsbTransport (FS Pipe 0/1 & HS Pipe 2/3)"

  Note over Client: All operations serialize through tokio::sync::Mutex on UsbInner

  Caller->>Client: acquisition().read_spectrum_view(view)
  Client->>Data: Validate view (View 1 +0x4000 allowed on PID 0x003F only)
  Client->>Trans: FS QueryUInt4(0x0093 SHOW_STATUS) -> live/real 20ms ticks
  loop Chunks of <= 8192 channels (0x2000)
    alt Detective-X (PID 0x003F)
      Data->>Trans: HS Pipe 3 OUT 9 B [0x01, start_le32, chans_le32]
      Trans-->>Data: HS Pipe 2 IN 4 B [dwDataLen_le32] + dwDataLen payload
      Note over Trans: 1-byte dummy read on Pipe 2 if actual_rx == dwDataLen and actual_rx % hs_mps == 0
    else HS Legacy Detective (PID 0x001A, 0x0022, 0x0023, 0x0031, 0x003E)
      Data->>Trans: HS Pipe 3 OUT 8 B [start_le32, chans_le32]
      Trans-->>Data: HS Pipe 2 IN (max_rx + 1) B single-URB ZLP consume
    else FS-only Detective (PID 0x0010)
      Data->>Trans: FS QueryData (0x00BB) [start_be32, chans_be32]
      Trans-->>Data: FS Pipe 0 IN [mac, mic, pad2, channel words]
    end
  end
  Data->>Data: Split bit-31 ROI_BIT into roi_flags and 31-bit counts
  Client-->>Caller: Ok(Spectrum)

  Caller->>Client: list_mode().stream(chunk_bytes).next_batch()
  Note over Client: Acquires UsbInner mutex ONLY for this single batch transfer
  alt Original Detective (PID 0x0010)
    Client-->>Caller: Err(UnsupportedFeature List Mode)
  else High-Speed Variant
    Note over Data: Clamps payload <= 0x1FFC B on Detective-X (<= 0xFFFC B on HS legacy variants)
    Data->>Trans: HS QueryDataFast16 (NonIdempotent, zero retries)
    Trans-->>Data: Raw little-endian FIFO bytes (verbatim, never strips FIFO words)
    Data->>Data: Attach host Windows FILETIME timestamp and decode ListEvent words
    Client-->>Caller: Ok(Some(ListBatch)) or Ok(None) when FIFO empty
  end
```

## 3. HTTP `/remote/v1/...` Non-Destructive Connect, Polling & Idempotency-Gated Retry

```mermaid
sequenceDiagram
  participant Caller
  participant Client as "DetectiveXHttp"
  participant Trans as "ReqwestHttpTransport (rustls aws_lc_rs)"
  participant DX as "Detective-X REST (:80)"

  Caller->>Client: DetectiveXHttp::connect(address, config)
  Client->>Trans: GET /remote/v1/instrumentStatus (Idempotent)
  Trans->>DX: HTTP GET (no_proxy, optional Bearer token)
  DX-->>Client: 200 OK (Battery, CrystalTemperature K, optional GPS)

  Client->>Trans: GET /remote/v1/calibration (Idempotent)
  alt Calibrated Unit
    DX-->>Client: 200 OK (Polynomial [a0, a1, ...]) -> cached_calibration = Some(...)
  else Uncalibrated Unit (HTTP 404 or empty coefficients)
    DX-->>Client: 404 Not Found -> warn and continue with cached_calibration = None
  end
  Client-->>Caller: Ok(DetectiveXHttp ready)

  Caller->>Client: start_or_continue()
  Client->>Trans: PUT /remote/v1/remote/acq/start (NonIdempotent, ZERO retries)
  alt Idle
    DX-->>Client: 200 OK -> Ok(true)
  else Already Acquiring
    DX-->>Client: 409 Conflict / 423 Locked -> AlreadyAcquiring -> Ok(false)
  end

  Caller->>Client: read_spectrum()
  Client->>Trans: GET /remote/v1/measurement/spectrum (Idempotent)
  alt Transient 503 / 429 / Timeout on first attempt
    DX-->>Trans: 503 Service Unavailable
    Note over Trans: Retries up to max_retries with bounded backoff
    Trans->>DX: Retry GET /remote/v1/measurement/spectrum
    DX-->>Client: 200 OK (ChannelData, ISO-8601 LiveTime/RealTime)
  end
  Note over Client: First read auto-locks channel count, rejects mid-session drift until clear() or unlock_channel_count()
  Client-->>Caller: Ok(HttpSpectrum)

  Caller->>Client: clear()
  Client->>Trans: PUT /remote/v1/remote/acq/clear (NonIdempotent, ZERO retries on 503)
  DX-->>Client: 200 OK -> resets latest_dead_time_pct and unlocks locked_channels
  Client-->>Caller: Ok(())
```

## 4. Opt-in USB CONNECTIONS-32 `send_ascii` Dispatch & Error Boundary (`feature = "ascii"`)

`send_ascii` is gated behind the opt-in `ascii` Cargo feature (disabled by default; typed async methods cover all hardware controls directly).

```mermaid
flowchart TD
  Host["Caller / CONNECTIONS-32 Host"] --> Facade["DetectiveX Enum (Usb / Http)"]
  Facade --> |"DetectiveX::Http"| HttpErr["Err(Error::UnsupportedFeature)"]
  Facade -. "feature: ascii (optional)" .-> Parse["ascii_common::parse_line (512 B max, trim, tokenizer, quotes)"]

  Parse --> |"Len > 512"| E130L["Ok(AsciiResponse %130129085)"]
  Parse --> |"Tokens"| Match["ascii_common::match_command (DETECTIVE_CMD_TABLE, zero collisions)"]

  Match --> |"Unrecognized"| E129["Ok(AsciiResponse %129001082)"]
  Match --> |"Matched Command"| Arity["validate_arg_count / validate_arities + optional ORTEC checksum"]

  Arity --> |"Bad Checksum"| E130C["Ok(AsciiResponse %130128084)"]
  Arity --> |"Wrong Arity"| E131W["Ok(AsciiResponse %131133081)"]
  Arity --> |"Valid"| Exec["Execute Typed Handle or Binary USB Wire Call"]

  Exec --> |"Variant Unsupported (SHOW_CRM 3, SET_VIEW 1, SET_MODE_LIST on 0x0010)"| E131U["Ok(AsciiResponse %131128085)"]
  Exec --> |"Invalid Range / Arg"| E131R["Ok(AsciiResponse %131129086)"]
  Exec --> |"DeviceBusy"| E131B["Ok(AsciiResponse %131135083)"]
  Exec --> |"Device CommandRejected (mac, mic)"| EDev["Ok(AsciiResponse %MMMmmmccc)"]
  Exec --> |"Quantized Step (Rise/Flat/Corr/BLR/FineGain)"| Warn["Ok(AsciiResponse %000064079)"]
  Exec --> |"Success"| OkResp["Ok(AsciiResponse optional $ payload + %000000069)"]
  Exec --> |"USB I/O, Timeout, or Malformed Frame"| ErrOut["Err(Error)"]
```

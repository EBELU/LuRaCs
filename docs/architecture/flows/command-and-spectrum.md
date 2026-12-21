# Runtime Flows: Command Exchange, Desync Recovery, Spectrum Chunking & ASCII Adapter

Sequence diagrams covering the four core runtime execution paths in `digidart`.

Back to [architecture index](../../architecture.md) | See also [protocol.md](../protocol.md) and [crate-map.md](../crate-map.md).

## 1. USB vs RS-232 Command Exchange & Warning/Alert Tracking

```mermaid
sequenceDiagram
  participant Caller
  participant DigiDart
  participant Proto as "ProtocolClient"
  participant Trans as "Transport (USB or RS-232)"
  participant Dev as "digiDART Hardware"

  Caller->>DigiDart: start() or query
  DigiDart->>Proto: lock_protocol().await
  alt USB Bulk Transport
    Proto->>Trans: exchange(opcode, payload_be, rx_payload_len, policy)
    Note over Trans: Header: [opcode_le: u16, (rx_len+2)_le: u16], append 0x00 if tx_len % 64 == 0
    Trans->>Dev: Bulk OUT frame
    Dev-->>Trans: Bulk IN [macro, micro, payload...]
  else RS-232 Serial Transport
    Proto->>Trans: exchange(opcode, payload_be, rx_payload_len, policy)
    Note over Trans: Pre-write RX purge, header: [tx_len_be: u32, rx_len_be: u32, opcode_le: u16]
    Trans->>Dev: Serial TX frame (38400 8N1)
    Dev-->>Trans: Serial RX [macro, micro, payload...]
  end
  Trans-->>Proto: RawResponse(macro_code, micro_code, payload)
  Proto->>Proto: classify_status(macro_code, micro_code)
  alt macro == 0, 1, or 3
    Proto->>Proto: record last_warnings, latch PowerUpAlert (BatteryDataLost wins)
    Proto-->>DigiDart: Ok(CommandOutcome, payload)
    DigiDart-->>Caller: Ok(typed result or warnings)
  else macro != 0, 1, 3
    Proto-->>DigiDart: Err(FirmwareError)
    DigiDart-->>Caller: Err(DigiDartError::Firmware)
  end
```

## 2. Cancel-Safe Desync Recovery

Both `UsbTransport` and `SerialTransport` set `self.desynced = true` before awaiting wire I/O, clearing it only after a complete framed response (including valid firmware error responses) is parsed.

```mermaid
sequenceDiagram
  participant Task1 as "Caller Task A"
  participant Task2 as "Caller Task B"
  participant Trans as "UsbTransport / SerialTransport"
  participant Dev as "digiDART Hardware"

  Task1->>Trans: exchange(SHOW_VERSION)
  Trans->>Trans: self.desynced = true
  Trans->>Dev: transmit request
  Note over Task1,Trans: Future dropped (timeout / select! cancellation)
  Dev-->>Trans: late/stale response bytes arrive

  Task2->>Trans: exchange(SHOW_STATUS)
  Note over Trans: Sees self.desynced == true
  alt USB Bulk Transport
    Trans->>Dev: cancel_all() + reap pending OUT/IN URBs
    Trans->>Dev: read Bulk IN until quiesced or drain_timeout (Desync on flood)
  else RS-232 Serial Transport
    Trans->>Dev: clear OS RX buffer + read until quiesced or drain_timeout (Desync on flood)
  end
  Trans->>Trans: self.desynced = true (for new exchange)
  Trans->>Dev: transmit SHOW_STATUS
  Dev-->>Trans: clean [macro, micro, 16-byte status]
  Trans->>Trans: validate framing, self.desynced = false
  Trans-->>Task2: Ok(RawResponse)
```

## 3. Spectrum Chunking (8192-ch USB / 128-ch RS-232)

```mermaid
sequenceDiagram
  participant Caller
  participant DigiDart
  participant Trans as "Transport"
  participant Dev as "digiDART Hardware"

  Caller->>DigiDart: read_spectrum(start..end)
  Note over DigiDart: Empty range returns immediately, validates start + count <= 32768
  DigiDart->>Trans: read_channels_with_outcome(start, count)
  alt USB Bulk Transport (max 8192 ch / transfer)
    loop remaining > 0
      Trans->>Dev: OUT [BB 00, (n*4+4)_le, cursor_be, n_be]
      Dev-->>Trans: IN [b0, b1, b2, b3, data...]
      alt Header [0x00, 0x01] (16-bit compressed LE)
        Trans->>Trans: Decode 0..n u16 LE, map bit 15 to ROI bit 31, sign-extend bit 14 (returns None outcome)
      else Uncompressed 32-bit LE
        Trans->>Trans: classify_status(b0, b1), merge Some(outcome), decode n u32 LE words
      end
    end
  else RS-232 Serial Transport (fixed 128 ch / transfer)
    loop remaining > 0
      Trans->>Dev: TX [0000000E, 00000202, BB 00, cursor_be]
      Dev-->>Trans: RX [macro, micro, 128 x u32_be]
      Trans->>Trans: classify_status(macro, micro), merge Some(outcome), take first min(remaining, 128) words
    end
  end
  Trans-->>DigiDart: (Vec of raw u32 words, optional merged CommandOutcome)
  Note over DigiDart: Record warnings and latch PowerUpAlert only when count > 0 and Some(outcome) (compressed-only USB preserves last_warnings)
  DigiDart->>DigiDart: Split word & 0x7FFF_FFFF (counts) and bit 31 (roi_flags)
  DigiDart-->>Caller: Ok(Spectrum)
```

## 4. Opt-in CONNECTIONS-32 `send_ascii` Adapter Flow (`feature = "ascii"`)

Enabled only when the opt-in `ascii` Cargo feature is activated (disabled by default; typed async methods cover all hardware controls directly).

```mermaid
sequenceDiagram
  participant Host as "CONNECTIONS-32 Caller"
  participant DigiDart
  participant Parser as "ascii::parser"
  participant Proto as "ProtocolClient"
  participant Fmt as "ascii::format"

  Host->>DigiDart: send_ascii(cmd)
  DigiDart->>Parser: parse_command_for(cmd, transport_kind)
  Note over Parser: Per-word min_len lookup, optional trailing checksum, parameter bounds check
  alt Syntax (%129), checksum (%130), bounds (%131), or unsupported stub (%131133)
    Parser-->>DigiDart: PercentError or unsupported_stub
    DigiDart->>Fmt: format_percent(macro, micro)
    DigiDart-->>Host: Ok(AsciiResponse with dollar=None)
  else Local command / list / window / verify
    DigiDart->>DigiDart: Read cached window, model, FeatureMask, or scaling table
    DigiDart->>Fmt: format $A / $D / $F / $I / labeled line + %000000069
    DigiDart-->>Host: Ok(AsciiResponse)
  else Remote firmware command
    DigiDart->>Proto: raw_exchange(opcode, payload_be, rx_len, policy)
    Note over Proto: Applies USB vs RS-232 divergences (sign, lengths, dual STOP_OPTIMIZE, block cache)
    alt Transport / timeout / desync error
      Proto-->>DigiDart: Err(DigiDartError)
      DigiDart-->>Host: Err(DigiDartError)
    else Firmware response (including macro >= 128)
      Proto-->>DigiDart: Ok(RawResponse)
      Note over Proto: Updates last_warnings and PowerUpAlert latch on macro 0, 1, 3
      DigiDart->>Fmt: Format optional $ / labeled line + %aaabbbccc
      DigiDart-->>Host: Ok(AsciiResponse)
    end
  end
```

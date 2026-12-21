# ORTEC digiDART / digiDART-LF Wire Protocol Specification

Wire-level reference specification for ORTEC `digiDART` (`PID 0x0005`), `digiDART-LF` (`PID 0x0021`), and RS-232 (`38400` 8N1) multichannel analyzers.

Back to [architecture index](../architecture.md) | See also [crate-map.md](crate-map.md) and [command-and-spectrum.md](flows/command-and-spectrum.md).

## 1. Key Wire Protocol Rules & Transport Divergences

Implementers **must** observe the following wire-level rules and USB vs. RS-232 divergences:

1. **USB 64-byte boundary padding:** Every USB command exchange and spectrum query (`0x00BB` / `0x0126`) appends **one `0x00` pad byte** when `tx_len % 64 == 0` (sending `tx_len + 1` bytes rather than a zero-length packet).
2. **Spectrum word endianness & 16-bit compressed mode:**
   - Spectrum reads use opcode **`0x00BB`** (`187`), chunking at `8192` (`0x2000`) channels on USB and `128` (`0x80`) channels on RS-232.
   - Uncompressed 32-bit channel words are **little-endian `u32`** on USB, whereas RS-232 transmits **big-endian `u32`** channel words.
   - Compressed 16-bit channel words on USB (when response bytes `[0..2] == [0x00, 0x01]`) are **little-endian `u16`** (see §2.2 for ROI bit 15 and 15-bit sign extension). Decode all `0..num_chans` entries.
   - USB spectrum transfers do **not** treat `rx[0] >= 0x80` as a standard two-byte error frame when compressed mode `[0x00, 0x01]` is active.
3. **RS-232 spectrum chunk size:** Always decode exactly `128` big-endian `u32` words from the 512-byte payload (`514`-byte total response including `[macro, micro]`).
4. **`STOP_OPTIMIZE` (`170` = `0x00AA`):** USB sends **two** opcodes (`0x00AA`, then `0x00AB` `STOP_PZADJUST_AUTOMATIC`), whereas RS-232 sends only `0x00AA`.
5. **USB vs. RS-232 parameter scaling & sign differences:**
   - `SET_DELAY_COLLECTION` / `SHOW_DELAY_COLLECTION`: USB uses `0.2..=6.3` step `0.1`, sends `idx + 2`, and reads `raw * 0.1`. RS-232 uses `0.25..=1.6` step `0.05`, sends `idx`, and reads `raw * 0.05`.
   - `SET_GAIN_ADJUSTMENT`, `SET_ZERO_ADJUSTMENT`, `SET_THRESHOLD_NEGATIVE`: USB negates the parsed `i32` (`-arg0`) before encoding big-endian; RS-232 encodes the truncated `i32` **without negating**.
   - `SET_GAIN_FINE`: USB clamps minimum index to `min_gain` (default `88437`) and sets warning bit `0x40`; RS-232 clamps minimum index to `0` (while still reporting `min_gain` in `LIST_GAIN_FINE`).
   - `SET_GATE_INHIBIT`: USB opcode **`278` (`0x0116`)**, RS-232 opcode **`290` (`0x0122`)**.
   - `SHOW_DATA_APPLICATION` / `SHOW_DETECTOR_CMD`: USB `rx_len = 182` (180 B string), RS-232 `rx_len = 128` (126 B string).
   - `SHOW_CONFIGURATION`: USB takes 1 `u32_be` arg (`0` if omitted) and `rx_len = 130` (128 B string); RS-232 takes **no** arg and `rx_len = 98` (96 B string). Always checksum `"$J" + rx`.
   - `SHOW_VERSION` / `SHOW_CONFIGURATION_LABEL` / `SHOW_CONFIGURATION_UART` / `SHOW_ID` / `SHOW_NUCLIDE_UNITS` / `SHOW_DETECTOR_SNUM` / `SHOW_DETECTOR_MODEL` / `SHOW_HV_RECOMMEND`: USB `rx_len = 130` (128 B); RS-232 `rx_len = 34` (32 B).
   - `SHOW_SNUM`: **local** on USB (cached USB serial descriptor); **remote** on RS-232 (`rx_len = 10`, 8 B string).
   - `SHOW_DETECTOR_VERSION`: USB takes `arg0_be`, `rx_len = 130`, outputs raw `{str}\n` (no `$F`); RS-232 `rx_len = 34`, outputs `$F{str}\n`.
   - `SHOW_FEATURES`: RS-232 sets bit 32 (`MIOFEAT_DOWNLOAD`) instead of bit 94 (`MIOFEAT_RS232`).
   - `LIST_SHUTDOWN` (`916` = `0x0394`): **NOT local** on either transport — queries opcode `0x0394` (`rx_len = 34`).
   - `SHOW_DEVICE`/`SHOW_SEGMENT`: Both USB (`Format8(1)`) and RS-232 return `$A001246\n` (`sum("$A001") = 246`).
6. **ASCII record terminators (opt-in `feature = "ascii"`):** `$` records terminate with `\n` (`0x0A`), and `%aaabbbccc\r` status records terminate with `\r` (`0x0D`).
7. **Word abbreviation rule:** ASCII command matching uses **per-word `min_len`** (1–4 characters), not a universal 4-character rule.
8. **Duplicate / aliased command entries:** `SHOW_NUCLIDE` (`201`) appears twice in both USB (`c2[91]`, `c2[93]`) and RS-232 (`c2[92]`, `c2[94]`) tables. `SHOW_ACTIVE` and `SHOW_ACTIVE_DEVICES` both alias `cmd_id = 93`.

## 2. Transport Framing

### 2.1 USB Bulk Transport

- **Vendor / Product IDs:** `VID = 0x0A2D`; `PID = 0x0005` (`DigiDart`), `PID = 0x0021` (`DigiDartLf`).
- **Endpoint discovery:** Iterates Bulk endpoints (`bmAttributes == 0x02`):
  - 1st Bulk IN (`addr & 0x80 == 0x80`) -> `in_full_speed` (slot `0`)
  - 1st Bulk OUT (`addr & 0x80 == 0x00`) -> `out_full_speed` (slot `1`)
  - 2nd Bulk IN -> `in_high_speed` (slot `2`, optional)
  - 2nd Bulk OUT -> `out_high_speed` (slot `3`, optional)
  - **Note:** `digiDART` / `digiDART-LF` uses **only full-speed endpoints (`0` and `1`)** for all commands and spectrum reads.
- **Transfer timeout & retry:**
  - Default transfer timeout: **`30_000 ms`** per transfer.
  - Up to **`2` attempts** for idempotent transfers; non-idempotent/destructive commands follow `RetryPolicy`.
- **Command packet framing:**
  - Request header: `[opcode_le: u16, expected_rx_len_le: u16]` followed by `payload` (`tx_len = 4 + payload.len()`).
  - **64-byte padding rule:** If `(tx_len & 0x3F) == 0` (i.e., `tx_len % 64 == 0`), append one `0x00` byte and send `tx_len + 1` bytes.
  - Response: Bulk IN read of `expected_rx_len` bytes (`[macro_err: u8, micro_err: u8, payload...]`).
  - **Short-read handling:** In Rust (`nusb`), treat `actual_len < expected_rx_len` as a framing/short-read error (except when draining stale bytes during desync recovery).
  - **Integer/float payload endianness:** Every numeric command argument (`u32`, `i32`, `f32`) and every numeric response word (`u32`, `i32`, `f32`) is **big-endian**. Only the 4-byte framing header (`opcode`, `expected_rx_len`) is **little-endian**.

### 2.2 USB Spectrum Read (`0x00BB`)

- **Segment / type check:** Only `segment == 1` and `data_type == 0` are supported (`SetData` spectrum bulk write is not supported).
- **Chunk size:** At most **`8192` (`0x2000`)** channels per transfer.
- **Request (12 bytes):**
  `[0xBB, 0x00, expected_rx_len_le: u16, start_chan_be: u32, num_chans_be: u32]`
  where `expected_rx_len = (num_chans * 4 + 4) as u16` (for `num_chans = 8192`, `expected_rx_len = 0x8004 = 32772`).
- **Response (`expected_rx_len` bytes):**
  - Bytes `[0..4]`: 4-byte header `[b0, b1, b2, b3]`.
  - **16-bit compressed mode (`b0 == 0x00 && b1 == 0x01`):**
    Payload starting at byte `4` contains `num_chans` little-endian `u16` entries (`0..num_chans`):
    ```rust
    let mut val = u16::from_le_bytes([buf[4 + i * 2], buf[5 + i * 2]]) as u32;
    if (val & 0x8000) != 0 {
        val = (val & 0x7FFF) | 0x8000_0000; // ROI flag
    }
    if (val & 0x4000) != 0 {
        val |= 0x7FFF_8000; // sign-extend 15-bit negative count, preserving ROI bit 31
    }
    ```
  - **32-bit uncompressed mode (all other headers):**
    Payload starting at byte `4` contains `num_chans` **little-endian `u32`** words: bit 31 (`0x8000_0000`) = ROI flag, bits `0..=30` (`0x7FFF_FFFF`) = count.
  - `SHOW_SPECTRUM_RAW` (`0x0126`, `arg0 = block_idx`, `arg1 = byte_offset` in `0..=4095`): Uses `0x0126` with `start = block_idx << 10, count = 0x400` to read 1024 words (4096 bytes) into a local block cache (invalidated when `block_idx` changes), formats `min(64, 4096 - byte_offset)` raw bytes as uppercase ASCII hex (up to 128 hex chars), and returns **`$F<hex>\n`**.

```mermaid
flowchart LR
  API["Typed Rust API / opt-in send_ascii"] --> Core["ProtocolClient (BE args/results)"]
  Core --> USB["UsbTransport (LE cmd+rxlen, +0x00 pad @ mod 64, 8192 ch LE)"]
  Core --> SER["SerialTransport (BE txlen+rxlen, LE cmd, 128 ch BE)"]
  USB --> HW["digiDART / digiDART-LF"]
  SER --> HW
```

### 2.3 RS-232 Serial Transport

- **Port parameters:**
  - Baud rate: **`38400`** (`0x9600`), **8N1** (8 data bits, no parity, 1 stop bit), binary mode.
  - Pre-write RX buffer purge before each frame exchange.
  - Incomplete write/read (`actual != requested`) is treated as a framing/I/O error.
- **Packet framing:**
  - Request: `[tx_len_be: u32, rx_len_be: u32, opcode_le: u16, payload...]`
    where `tx_len = 10 + payload.len()` and `rx_len = 2 + expected_payload_len`.
  - Response (`rx_len` bytes): `[macro_err: u8, micro_err: u8, payload...]`.
  - All numeric payload scalars and responses are **big-endian**.
- **RS-232 Spectrum Read (`0x00BB`):**
  - Chunk size: **`128` (`0x80`)** channels per transfer.
  - Request (14 bytes): `[0x00,0x00,0x00,0x0E, 0x00,0x00,0x02,0x02, 0xBB,0x00, start_chan_be: u32]`.
  - Response (514 bytes = `0x202`): `[macro_err: u8, micro_err: u8]` followed by **128 big-endian `u32`** channel words (`rx[2..514]`).

## 3. Command & Query Wire Layouts

| Wire Pattern | TX Layout (after framing header) | USB `tx_len` | RS `tx_len` | RX Payload (after `[macro, micro]`) | Total `rx_len` |
|---|---|---:|---:|---|---:|
| `Cmd` | *(empty)* | 4 | 10 | *(empty)* | 2 |
| `CmdUInt` | `u32_be` | 8 | 14 | *(empty)* | 2 |
| `CmdUInt2` | `u32_be, u32_be` | 12 | 18 | *(empty)* | 2 |
| `CmdUInt3` | `u32_be, u32_be, u32_be` | 16 | 22 | *(empty)* | 2 |
| `CmdFloat` | `f32_be` | 8 | 14 | *(empty)* | 2 |
| `CmdFloatUInt` | `f32_be, u32_be` | 12 | 18 | *(empty)* | 2 |
| `CmdFloat3` | `f32_be, f32_be, f32_be` | 16 | 22 | *(empty)* | 2 |
| `CmdStr` | `cstr\0` | `4+n+1` | `10+n+1` | *(empty)* | 2 |
| `CmdStr2` | `cstr0\0, cstr1\0` | `4+n0+n1+2` | `10+n0+n1+2` | *(empty)* | 2 |
| `CmdUIntStr` | `u32_be, cstr\0` | `8+n+1` | `14+n+1` | *(empty)* | 2 |
| `QueryUInt` | *(empty)* | 4 | 10 | `u32_be` | 6 |
| `QueryFloat` | *(empty)* | 4 | 10 | `f32_be` | 6 |
| `QueryUInt2` | *(empty)* | 4 | 10 | `u32_be, u32_be` | 10 |
| `QueryUInt3` | *(empty)* | 4 | 10 | `u32_be` x3 | 14 |
| `QueryFloat3` | *(empty)* | 4 | 10 | `f32_be` x3 | 14 |
| `QueryUInt4` | *(empty)* | 4 | 10 | `u32_be` x4 | 18 |
| `QueryUIntByUInt` | `u32_be` | 8 | 14 | `u32_be` | 6 |
| `QueryFloatByUInt` | `u32_be` | 8 | 14 | `f32_be` | 6 |
| `QueryUInt2ByUInt` | `u32_be` | 8 | 14 | `u32_be` x2 | 10 |
| `QueryFloat2ByUInt` | `u32_be` | 8 | 14 | `f32_be` x2 | 10 |
| `QueryUIntByUInt2` | `u32_be, u32_be` | 12 | 18 | `u32_be` | 6 |
| `QueryStr` | *(empty)* | 4 | 10 | `N` bytes (NUL-term) | `N+2` |
| `QueryStrByUInt` | `u32_be` | 8 | 14 | `N` bytes (NUL-term) | `N+2` |
| `QueryStrByStr` | `cstr\0` | `4+n+1` | `10+n+1` | `N` bytes (`180` USB / `126` RS) | `N+2` |
| `QueryData` (`0x00BB`) | `start_be, count_be` (USB) / `start_be` (RS) | 12 | 14 | see §2.2 / §2.3 | `count*4+4` / `514` |

## 4. Error Codes, Warning Bitmasks & `$M` Status Bits

### 4.1 Percent Response Codes (`%aaabbbccc<CR>`)

Checksum `ccc` is the 8-bit wrapping sum of all ASCII bytes preceding `ccc` (including `%`), formatted `%03u`.

| Macro | Micro | Example Record | Meaning |
|---:|---:|---|---|
| `0` (`0x00`) | `0` (`0x00`) | `%000000069<CR>` | Success, no warnings |
| `0` (`0x00`) | `5` (`0x05`) | `%000005074<CR>` | Already started or stopped (START/STOP ignored) |
| `0` (`0x00`) | `6` (`0x06`) | `%000006075<CR>` | Preset already exceeded (START ignored) |
| `0` (`0x00`) | `8` (`0x08`) | `%000008077<CR>` | Unit not optimized since initialization (warning bit) |
| `0` (`0x00`) | `16` (`0x10`) | `%000016076<CR>` | Amplifier not pole-zeroed since initialization (warning bit) |
| `0` (`0x00`) | `32` (`0x20`) | `%000032074<CR>` | High voltage disabled (warning bit) |
| `0` (`0x00`) | `48` (`0x30`) | `%000048081<CR>` | Combined: not pole-zeroed (16) + HV disabled (32) |
| `0` (`0x00`) | `64` (`0x40`) | `%000064079<CR>` | Parameter rounded to closest legal value (warning bit) |
| `1` (`0x01`) | `0` (`0x00`) | `%001000070<CR>` | Power-up alert: all power-up selftests passed |
| `3` (`0x03`) | `0` (`0x00`) | `%003000072<CR>` | Power-up alert: battery backed-up data lost |
| `129` (`0x81`) | `1` (`0x01`) | `%129001082<CR>` | Syntax: invalid verb (bit 0) |
| `129` (`0x81`) | `2` (`0x02`) | `%129002083<CR>` | Syntax: invalid noun (bit 1) |
| `129` (`0x81`) | `3` (`0x03`) | `%129003084<CR>` | Syntax: invalid verb and noun |
| `129` (`0x81`) | `4` (`0x04`) | `%129004085<CR>` | Syntax: invalid modifier (bit 2) |
| `129` (`0x81`) | `5` (`0x05`) | `%129005086<CR>` | Syntax: invalid verb and modifier |
| `129` (`0x81`) | `6` (`0x06`) | `%129006087<CR>` | Syntax: invalid noun and modifier |
| `129` (`0x81`) | `7` (`0x07`) | `%129007088<CR>` | Syntax: invalid verb, noun, and modifier |
| `129` (`0x81`) | `132` (`0x84`) | `%129132087<CR>` | Syntax: valid words, invalid combination |
| `130` (`0x82`) | `1` (`0x01`) | `%130001074<CR>` | Comm: serial buffer overrun (bit 0) |
| `130` (`0x82`) | `2` (`0x02`) | `%130002075<CR>` | Comm: serial parity error (bit 1) |
| `130` (`0x82`) | `4` (`0x04`) | `%130004077<CR>` | Comm: serial framing error (bit 2) |
| `130` (`0x82`) | `8` (`0x08`) | `%130008081<CR>` | Comm: serial line break detected |
| `130` (`0x82`) | `128` (`0x80`) | `%130128084<CR>` | Comm: checksum incorrect |
| `130` (`0x82`) | `129` (`0x81`) | `%130129085<CR>` | Comm: record too long |
| `130` (`0x82`) | `131` (`0x83`) | `%130131078<CR>` | Comm: WRITE aborted by `HA` handshake |
| `130` (`0x82`) | `132` (`0x84`) | `%130132079<CR>` | Comm: WRITE aborted by timeout |
| `130` (`0x82`) | `133` (`0x85`) | `%130133080<CR>` | Comm: WRITE aborted by invalid handshake |
| `131` (`0x83`) | `128` (`0x80`) | `%131128085<CR>` | Exec: invalid 1st parameter (`0x83/0x80`) |
| `131` (`0x83`) | `129` (`0x81`) | `%131129086<CR>` | Exec: invalid 2nd parameter (`0x83/0x81`) |
| `131` (`0x83`) | `130` (`0x82`) | `%131130078<CR>` | Exec: invalid 3rd parameter (`0x83/0x82`) |
| `131` (`0x83`) | `131` (`0x83`) | `%131131079<CR>` | Exec: invalid 4th parameter (`0x83/0x83`) |
| `131` (`0x83`) | `132` (`0x84`) | `%131132080<CR>` | Exec: invalid number of parameters (`0x83/0x84`) |
| `131` (`0x83`) | `133` (`0x85`) | `%131133081<CR>` | Exec: invalid/unsupported command (`0x83/0x85`) |
| `131` (`0x83`) | `134` (`0x86`) | `%131134082<CR>` | Exec: invalid device or segment (`0x83/0x86`) |
| `131` (`0x83`) | `135` (`0x87`) | `%131135083<CR>` | Exec: not allowed while acquisition in progress (`0x83/0x87`) |
| `131` (`0x83`) | `136` (`0x88`) | `%131136084<CR>` | Exec: not allowed in current mode (`0x83/0x88`) |
| `131` (`0x83`) | `137` (`0x89`) | `%131137085<CR>` | Exec: hardware failure (`0x83/0x89`) |

*Note: `START` can also report `micro = 4` (no segment selected, combined with other warnings).*

### 4.2 `SHOW_STATUS` (`0x0093`) `$M` Payload & Hardware Status Bits

Wire response (`18` bytes): `[macro, micro, live_be: u32, true_be: u32, active_be: u32, hw_status_be: u32]`.
- `live` and `true`: 20 ms ticks (**50 ticks/s**).
- `active`: active device bitmask.
- `hw_status` (16-bit bitfield):
  - Bit `0`: Bias supply polarity (`0` = positive, `1` = negative)
  - Bit `1`: Bias supply overload (`0` = overload, `1` = normal)
  - Bit `2`: High voltage enabled (`0` = disabled, `1` = enabled)
  - Bit `3`: Unused
  - Bit `4`: Pole-zero needed (`0` = normal, `1` = needs PZ since init)
  - Bit `5`: Optimization needed (`0` = normal, `1` = needed since init)
  - Bits `6–7`: Unused
  - Bit `8`: Auto-PZ in progress (`1` = active)
  - Bit `9`: Optimization in progress (`1` = active)
  - Bits `10–14`: Unused; Bit `15`: Reserved

*Note on `SHOW_ROI_MDA` (`0x00E8`), `SHOW_HV` (`0x0076..0x0078`), and `SHOW_ROI` (`0x008C`): `Format16x2` always prints `rx[2..6]` first and `rx[6..10]` second.*

## 5. Model Differences: `DigiDart` vs. `DigiDartLf` vs. RS-232

### 5.1 `SHOW_FEATURES` 128-bit Bitmasks & `CONF_MASK`

`CONF_MASK`: `(0x7FFFFFFF, 0x80000000)` -> `CONF_MASK 02147483647 02147483648\n`.

| Variant | Word 0 (bits 0..31) | Word 1 (bits 32..63) | Word 2 (bits 64..95) | Word 3 (bits 96..127) | Set Count |
|---|---|---|---|---|---:|
| `DigiDart` (USB `PID 0x0005`) | `0x8739F93F` (`2268723519`) | `0x409E500C` (`1084117004`) | `0x1FA01510` (`530584848`) | `0x00000000` (`0`) | 41 |
| `DigiDartLf` (USB `PID 0x0021`) | `0x8539D93F` (`2235160895`) | `0x419E100C` (`1100877836`) | `0x1FA01510` (`530584848`) | `0x00000000` (`0`) | 39 |
| `DigiDart` (RS-232) | `0x8739F93F` (`2268723519`) | `0x409E500D` (`1084117005`) | `0x1FA01510` (`530584848`) | `0x00000000` (`0`) | 42 |

**Differences:**
- **`DigiDartLf` clears vs. `DigiDart`:** bit `13` (`MIOFEAT_HVRANGE`), bit `25` (`MIOFEAT_OPTIMIZE`), bit `46` (`MIOFEAT_SHUTDOWN`).
- **`DigiDartLf` sets vs. `DigiDart`:** bit `56` (`MIOFEAT_PUR`).
- **RS-232 sets vs. USB `DigiDart`:** bit `32` (`MIOFEAT_DOWNLOAD`). *(Bit `94` `MIOFEAT_RS232` is NOT set.)*

**All 41 bits set in `DigiDart` (USB):** `0` (`MIOFEAT_CONVGAIN`), `1` (`MIOFEAT_COARSEGAIN`), `2` (`MIOFEAT_FINEGAIN`), `3` (`MIOFEAT_GAINSTAB`), `4` (`MIOFEAT_ZEROSTAB`), `5` (`MIOFEAT_PHAMODE`), `8` (`MIOFEAT_SAMPMODE`), `11` (`MIOFEAT_HVPOWER`), `12` (`MIOFEAT_HVENHANCED`), `13` (`MIOFEAT_HVRANGE`), `14` (`MIOFEAT_AUTOPZ`), `15` (`MIOFEAT_MANPZ`), `16` (`MIOFEAT_CLOCK`), `19` (`MIOFEAT_NOMADIC`), `20` (`MIOFEAT_APPDATA`), `21` (`MIOFEAT_SERIALNUM`), `24` (`MIOFEAT_AMPPOLARITY`), `25` (`MIOFEAT_OPTIMIZE`), `26` (`MIOFEAT_STOPPZ`), `31` (`MIOFEAT_GATEMODE`), `34` (`MIOFEAT_LLD`), `35` (`MIOFEAT_ULD`), `44` (`MIOFEAT_STATPRESET`), `46` (`MIOFEAT_SHUTDOWN`), `49` (`MIOFEAT_ADVANCEDSHAPE`), `50` (`MIOFEAT_BLR`), `51` (`MIOFEAT_SHOWSTAT`), `52` (`MIOFEAT_OVERPRESET`), `55` (`MIOFEAT_FLOATFINE`), `62` (`MIOFEAT_LISTGAINS`), `68` (`MIOFEAT_MDAPRESET`), `72` (`MIOFEAT_DSPPTRIG`), `74` (`MIOFEAT_COUNTRATE`), `76` (`MIOFEAT_MULTIMDA`), `85` (`MIOFEAT_NOCUSP`), `87` (`MIOFEAT_LISTGATE`), `88` (`MIOFEAT_MONITORS`), `89` (`MIOFEAT_SMARTDET`), `90` (`MIOFEAT_NUCLIDEREPORT`), `91` (`MIOFEAT_INTERACTDISPLAY`), `92` (`MIOFEAT_ADVSTOREDSPECTRA`)

### 5.2 Exact `LIST_*` Strings & `VERIFY_*` Rules

| Command | Exact Response String | Dynamic Condition |
|---|---|---|
| `LIST_BLRESTORE` | `BLRE 10.0 100.0 10 100\n` | Static |
| `LIST_CORRECTION_FLATTOP` | `CORR_FLAT -1.0 0.992 0 255\n` | Static |
| `LIST_GAIN_COARSE` | `GAIN_COAR 1 2 4 8 16 32\n` | Static |
| `LIST_GAIN_CONVERSION` | `GAIN_CONV 512 1024 2048\n` | `DigiDartLf` (`PID 0x0021`) |
| `LIST_GAIN_CONVERSION` | `GAIN_CONV 512 1024 2048 4096 8192 16384\n` | `DigiDart` / RS-232 when `SHOW_CGAIN_SPECIAL (0x00F6) != 1` |
| `LIST_GAIN_CONVERSION` | `GAIN_CONV 512 1024 2048 4096 8192 16384 32768\n` | `DigiDart` / RS-232 when `SHOW_CGAIN_SPECIAL (0x00F6) == 1` |
| `LIST_GAIN_FINE` | `GAIN_FINE %.2f 1.0 %d 196607\n` | `min_gain` (default `88437`) and `min_gain / 196608.0` (`0.45`) |
| `LIST_HV` | `HV 0 1500 0 1500\n` | When `SHOW_NAI (0x0106) != 0` |
| `LIST_HV` | `HV 0 5000 0 5000\n` | When `SHOW_NAI (0x0106) == 0` |
| `LIST_GATE` | `GATE Off Coincidence Anticoincidence Inhibit\n` | Static |
| `LIST_ROI_SAMPLE` | `ROI_SAMP PUR BLN BLRG BLD BUSY GATE RESV PKDET\n` | Static |
| `LIST_SHAPING_CUSP` | `SHAP_CUSP 1.0 1.0 10 10\n` | Static |
| `LIST_SHAPING_FLATTOP` | `SHAP_FLAT 0.3 2.4 3 24\n` | Static |
| `LIST_SHAPING_RISETIME` | `SHAP_RISE 0.8 23.0 4 115\n` | Static |
| `LIST_SHUTDOWN` | *(device response, 32 B max)* | Remote query `opcode = 0x0394` (`916`), `rx_len = 34` |
| `LIST_TRIGGER_SAMPLE` | `TRIG_SAMP LLD PKD Random Gate\n` | Static |
| `VERIFY_CORRECTION_FLATTOP` | `CORR_FLAT %015.8g\n` | `round_to_step(arg0 + arg1 * (1/128), -1.0, 127/128, 1/128)` |
| `VERIFY_SHAPING_FLATTOP` | `SHAP_FLAT %015.8g\n` | `round_to_step(arg0 + arg1 * 0.1, 0.3, 2.4, 0.1)` |
| `VERIFY_SHAPING_RISETIME` | `SHAP_RISE %015.8g\n` | `round_to_step(arg0 + arg1 * 0.1, 0.8, 23.0, 0.1)` *(note: step `0.1`, while `SET` uses `0.2`!)* |

### 5.3 Parameter Scaling & `round_to_step`

```rust
fn round_to_step(val: f64, min: f64, max: f64, step: f64) -> (u32, f64) {
    let idx = if val <= min {
        0
    } else {
        let clamped = val.min(max);
        (((clamped - min) / step) + 0.5).abs() as u32
    };
    (idx, (idx as f64) * step + min)
}
```
Warning bit `0x40` (`VALUE_ROUNDED`) is set whenever `(rounded - val).abs() > 0.01 * step`.

| Parameter | Min | Max | Step | Eps | TX Transform | RX Transform |
|---|---|---|---|---|---|---|
| `BLRESTORE` | `10.0` | `100.0` | `1.0` | `0.01` | `((1.0 - (-0.1 / rounded).exp()) * 2048.0 + 0.5) as i32 as u32` | `((0.1 / -(1.0 - raw / 2048.0).ln()) + 0.5).floor()` |
| `CORRECTION_FLATTOP` | `-1.0` | `0.9921875` (`127/128`) | `0.0078125` (`1/128`) | `7.8125e-5` | `idx` | `(raw as i32) as f64 / 128.0` |
| `DELAY_COLLECTION` (USB) | `0.2` | `6.3` | `0.1` | `0.001` | `idx + 2` | `raw as f64 * 0.1` |
| `DELAY_COLLECTION` (RS-232) | `0.25` | `1.6` | `0.05` | `0.0005` | `idx` | `raw as f64 * 0.05` |
| `GAIN_FINE` | `0.0` | `196607/196608` | `1/196608` (`5.086263020833333e-6`) | `5.086263020833333e-8` | USB: `max(idx, min_gain)` (`88437`), warns `0x40` if clamped; RS-232: `idx` | `raw as f64 / 196608.0` |
| `SHAPING_FLATTOP` | `0.3` | `2.4` | `0.1` | `0.001` | `idx + 3` | `raw as f64 * 0.1` |
| `SHAPING_RISETIME` | `0.8` | `23.0` | `0.2` | `0.002` | `idx + 4` | `raw as f64 * 0.2` |
| `THRESHOLD_SAMPLE` (`-1 < v < 1`) | `-1.0` | `0.9999998807907104` | `2^-23` (`1.1920928955078125e-7`) | `1.1920928955078125e-9` | `if idx < 0x800000 { 0x800000 - idx } else { idx - 0x800000 }` | — |
| `THRESHOLD_SAMPLE` (`|v| >= 1`) | `-8388608.0` | `8388607.0` | `1.0` | `0.01` | `rounded as i32 as u32` | — |

## 6. CONNECTIONS-32 ASCII Grammar, Formatters & Checksum (`feature = "ascii"`)

The ASCII command adapter is opt-in (gated behind Cargo `feature = "ascii"`, disabled by default).

### 6.1 Parsing & Abbreviation Rules

- Trim leading whitespace; split command word from argument list on first space `' '` or comma `','` (command word max 63 chars, ASCII uppercased).
- Split command word on `'_'` into `(verb, noun, modifier)`.
- `lookup_word(table, input)`: returns first entry where `input.len() >= entry.min_len` and `entry.name.starts_with(input)`; empty string returns `0`; no match returns `-1` (sets syntax error bit: `verb=1`, `noun=2`, `mod=4`, `macro=0x81`). If `verb == 0`, sets `micro = 0x85`.
- Dispatch table selection: `verb == 16` (`SET`) -> `c1`; `verb == 17` (`SHOW`) -> `c2`; all others -> `c3`. Missing tuple -> `0x83/0x85`.
- Arguments: up to **4 numeric args** (comma-separated; empty slot increments count and leaves `0`; floats detected by presence of `'-'`, `'.'`, `'E'`, or `'e'`, setting bit `0x80` if fractional/negative) and up to **2 quoted strings** (`"..."`, max 128 chars + NUL; escapes: `\"`, `\$`->`0x1B`, `\n`/`\N`, `\r`/`\R`, `\t`/`\T`, `\\`). Quoted strings do **not** count toward `min_args`/`max_args`.
- Argument validation: `count < min_args || count > max_args` -> `0x83/0x84`. For each arg `i`, bounds `minmax[mm[i]]` are checked inclusive; out-of-range sets `0x83/(0x80 + i)`.
- Optional trailing checksum on ASCII commands: if validated, 8-bit wrapping sum mod 256 (`0x82/0x80` = `%130128084` on mismatch).

### 6.2 ASCII Record Format Strings

`checksum`: 8-bit wrapping sum (`u8`) of all bytes in the formatted body prior to `ccc`.

| Formatter | Format String | Checksum | Min Buf | Notes |
|---|---|---|---:|---|
| `Format8` | `$A%3.3u` + `%3.3u\n` | Yes | 10 | Returns len `9` |
| `Format16` | `$C%5.5u` + `%3.3u\n` | Yes | 12 | Returns len `11` |
| `Format16x2` | `$D%5.5u%5.5u` + `%3.3u\n` | Yes | 17 | Returns len `16` |
| `Format32` | `$G%10.10u` + `%3.3u\n` | Yes | 17 | Returns len `16` |
| `FormatDT` | `$N%3.3u%3.3u%3.3u` + `%3.3u\n` | Yes | 16 | Returns len `15` |
| `FormatStat` | `$M%10.10lu%10.10lu%5.5u%5.5u` + `%3.3u\n` | Yes | 37 | Returns len `36` |
| `FormatConfigStr` | `$J%s` + `%3.3u\n` | Yes | `len+7` | Always checksum `"$J" + rx` |
| `FormatASCII` | `$F%s\n` | No | `len+4` | Returns `len+3` |
| `FormatBool` | `$IT\n` or `$IF\n` | No | 5 | Returns len `4` |
| `FormatULong` | `%s %011u\n` | No | `lbl+14` | — |
| `FormatULong2` | `%s %011u %011u\n` | No | `lbl+26` | Used for `CONF_MASK` |
| `FormatULong4` | `%s %011u %011u %011u %011u\n` | No | `lbl+50` | Used for `FEATURES` |
| `FormatFloat` | `%s %015.8g\n` | No | `lbl+18` | — |
| `FormatFloat2` | `%s %015.8g %015.8g\n` | No | `lbl+34` | Used for `NUCLIDE` |
| `FormatFloat3` | `%s %015.8g %015.8g %015.8g\n` | No | `lbl+50` | Used for `MDA_COEF` |
| `FormatLong` | `%s %011d\n` | No | `lbl+14` | — |
| `FormatShort` | `%s %06d\n` | No | `lbl+9` | — |

### 6.3 `minmax` Bounds Table (34 Entries — Identical in USB & RS-232)

| Idx | Min | Max | Idx | Min | Max |
|---:|---:|---:|---:|---:|---:|
| `0` | `0` | `0` | `17` | `0` | `3` |
| `1` | `1` | `1` | `18` | `0` | `5000` |
| `2` | `1` | `12` | `19` | `256` | `4096` |
| `3` | `0` | `23` | `20` | `-8.3886e+06` | `0` |
| `4` | `1` | `31` | `21` | `-65535` | `65535` |
| `5` | `0` | `59` | `22` | `10` | `100` |
| `6` | `0` | `99` | `23` | `-3.40282e+38` | `3.40282e+38` |
| `7` | `0` | `4095` | `24` | `-128` | `127` |
| `8` | `0` | `32767` | `25` | `0` | `1024` |
| `9` | `0` | `32768` | `26` | `0` | `9` |
| `10` | `0` | `2.14748e+09` | `27` | `0` | `1` |
| `11` | `0` | `4.29497e+09` | `28` | `0` | `10` |
| `12` | `0` | `65535` | `29` | `0` | `19` |
| `13` | `0` | `255` | `30` | `0` | `100` |
| `14` | `0` | `1.67772e+07` | `31` | `-10000` | `10000` |
| `15` | `0` | `512` | `32` | `0` | `0` |
| `16` | `1` | `100` | `33` | `0` | `7` |

### 6.4 Word Abbreviation Tables (`(id, name, min_len)`)

**Verbs (24, identical USB & RS-232):** `1:BACKDOOR(1)`, `2:CLEAR(2)`, `3:CLOSE(3)`, `4:COMPUTER(2)`, `5:DISABLE(2)`, `6:EEPROM(2)`, `7:ENABLE(1)`, `8:ERASE(2)`, `9:INITIALIZE(1)`, `10:LIST(3)`, `11:MOVE(1)`, `12:OPEN(3)`, `13:READ(3)`, `14:RESET(3)`, `15:SAMPLE(3)`, `16:SET(2)`, `17:SHOW(2)`, `18:START(2)`, `19:STOP(3)`, `20:TERMINAL(3)`, `21:TEST(3)`, `22:VERIFY(2)`, `23:WRITE(1)`, `24:OFF(3)`

**USB Nouns (66; ID `58` skipped, max ID `67`):** `1:ACTIVE(2)`, `2:ADC(2)`, `3:ALL(3)`, `4:BLRESTORE(3)`, `5:CONFIGURATION(3)`, `6:CORRECTION(3)`, `7:COUNTER(3)`, `8:CRM(3)`, `9:DATA(4)`, `10:DATE(4)`, `11:DEBUG(3)`, `12:DELAY(3)`, `13:DEVICE(3)`, `14:DISPLAY(3)`, `15:FEATURES(3)`, `16:FILE(3)`, `17:FLATTOP(3)`, `18:FLASH(3)`, `19:FRONTEND(3)`, `20:GAIN(3)`, `21:GATE(2)`, `22:HV(2)`, `23:INTEGRAL(3)`, `24:LENGTH(2)`, `25:LIVE(3)`, `26:LLDISCRIMINATOR(3)`, `27:MARKER(2)`, `28:MODE(2)`, `29:NEXT(3)`, `30:OPTIMIZE(3)`, `31:OVERFLOW(2)`, `32:PEAK(2)`, `33:PRESETS(2)`, `34:PZADJUST(2)`, `35:RADIX(2)`, `36:RATE(3)`, `37:REMOTE(2)`, `38:ROI(2)`, `39:SEGMENT(3)`, `40:SHAPING(2)`, `41:SHUTDOWN(3)`, `42:SNUM(2)`, `43:STATUS(2)`, `44:THRESHOLD(3)`, `45:TIME(2)`, `46:TRIGGER(3)`, `47:TRUE(3)`, `48:ULDISCRIMINATOR(3)`, `49:VERSION(1)`, `50:WINDOW(3)`, `51:ZDT(3)`, `52:ZERO(1)`, `53:MONITOR(4)`, `54:ID(2)`, `55:NUCLIDE(3)`, `56:TCCOMP(4)`, `57:SPECTRUM(4)`, `59:MDA(3)`, `60:UNCERTAINTY(3)`, `61:DETECTOR(3)`, `62:CGAIN(3)`, `63:RS232(3)`, `64:NAI(3)`, `65:WAIT(3)`, `66:AUTOLOOP(3)`, `67:PUR(3)`

*RS-232 Nouns (64; IDs `58`, `65..=79` skipped, max ID `80`) diffs vs. USB:* `60:UNCERT(3)` (instead of `UNCERTAINTY`), lacks `65:WAIT`, `66:AUTOLOOP`, `67:PUR`, adds `80:DOIDENT(7)`.

**USB Modifiers (68; IDs `10`, `19` skipped, max ID `70`):** `1:ACTUAL(3)`, `2:ADJUSTMENT(3)`, `3:ALL(3)`, `4:APPLICATION(3)`, `5:AUTOMATIC(2)`, `6:BINARY(2)`, `7:BYPASS(3)`, `8:CHANNEL(2)`, `9:COARSE(3)`, `11:COLLECTION(3)`, `12:CONVERSION(3)`, `13:CUSP(3)`, `14:DELAY(3)`, `15:DEVICES(3)`, `16:FINE(3)`, `17:FLASH(4)`, `18:FLATTOP(4)`, `20:FULL(3)`, `21:LOGIC(3)`, `22:MASK(3)`, `23:NEEDED(3)`, `24:NEGATIVE(3)`, `25:ORTEC(3)`, `26:PHA(3)`, `27:POLARITY(3)`, `28:POSITIVE(3)`, `29:PRESET(2)`, `30:REMAINING(2)`, `31:RISETIME(3)`, `32:ROUTE(3)`, `33:SAMPLE(3)`, `34:SPECIAL(3)`, `35:STABILIZATION(4)`, `36:START(4)`, `37:TARGET(3)`, `38:TEST(3)`, `39:TTL(3)`, `40:UART(3)`, `41:WIDTH(2)`, `42:ZDT(3)`, `43:MAXIMUM(3)`, `44:LABEL(3)`, `45:VALUE(3)`, `46:COEFFICIENT(3)`, `47:UNITS(4)`, `48:DESCRIPTION(3)`, `49:NUCLIDE(3)`, `50:COUNT(3)`, `51:MDA(3)`, `52:UNCERTAINTY(3)`, `53:HEALTH(3)`, `54:TYPE(3)`, `55:SNUM(3)`, `56:SMART(3)`, `57:RECOMMEND(3)`, `58:COINCIDENT(3)`, `59:OFF(3)`, `60:ANTICOINCIDENT(3)`, `61:MODEL(4)`, `62:TEMPERATURE(4)`, `63:ID(2)`, `64:CMD(3)`, `65:ALIGNMENT(3)`, `66:VERSION(1)`, `67:DIM(3)`, `68:INHIBIT(3)`, `69:DIR(3)`, `70:RAW(3)`

*RS-232 Modifiers (66; IDs `10`, `19` skipped, max ID `68`) diffs vs. USB:* `46:COEF(3)`, `48:DESC(3)`, `52:UNCERT(3)`, `58:COIN(3)`, `60:ANTI(3)`, `66:VERSION(3)` (USB is `1`), lacks `69:DIR`, `70:RAW`.

## 7. Wire-Level Hex Test Vectors

All vectors generated directly from the verified framing formulas:

| Operation | Len | Hex Bytes |
|---|---:|---|
| USB `START` (`0x00A5`) | 4 | `A5 00 02 00` |
| USB `STOP` (`0x00A9`) | 4 | `A9 00 02 00` |
| USB `CLEAR` (`0x0002`, `0..32768`) | 12 | `02 00 02 00 00 00 00 00 00 00 80 00` |
| USB `SET_ROI` (`0x0048`, `100..250`) | 12 | `48 00 02 00 00 00 00 64 00 00 00 FA` |
| USB `SHOW_STATUS` (`0x0093`) | 4 | `93 00 12 00` |
| USB `SHOW_LIVE` (`0x007D`) | 4 | `7D 00 06 00` |
| USB `SET_GAIN_FINE` (`0x0036`, `min_gain = 88437`) | 8 | `36 00 02 00 00 01 59 75` |
| USB `SET_SHAPING_RISETIME` (`0x004B`, `1.6 us` -> `idx=4, raw=8`) | 8 | `4B 00 02 00 00 00 00 08` |
| USB `SET_SHAPING_FLATTOP` (`0x004A`, `0.8 us` -> `idx=5, raw=8`) | 8 | `4A 00 02 00 00 00 00 08` |
| USB `SET_DELAY_COLLECTION` (`0x0030`, `0.5 us` -> `idx=3, raw=5`) | 8 | `30 00 02 00 00 00 00 05` |
| USB `SET_GATE_INHIBIT` (`0x0116`) | 4 | `16 01 02 00` |
| USB `SET_ID` (`0x00C5`, `"ABC"`) | 8 | `C5 00 02 00 41 42 43 00` |
| USB `SET_SNUM` 64-byte padding test (4 B hdr + `59 x 0x41` + `0x00` NUL = 64 B -> padded with one `0x00` to 65 B) | 65 | `4F 00 02 00 41 41 41 41 41 41 41 41 ... 41 41 00 00` |
| USB `QueryData` (`0x00BB`, `start=0, count=8192`) | 12 | `BB 00 04 80 00 00 00 00 00 00 20 00` |
| USB `QueryData` (`0x00BB`, `start=8192, count=128`) | 12 | `BB 00 04 02 00 00 20 00 00 00 00 80` |
| USB `SHOW_SPECTRUM_RAW` (`0x0126`, `block=0, count=1024`) | 12 | `26 01 04 10 00 00 00 00 00 00 04 00` |
| RS-232 `START` (`0x00A5`) | 10 | `00 00 00 0A 00 00 00 02 A5 00` |
| RS-232 `SHOW_STATUS` (`0x0093`) | 10 | `00 00 00 0A 00 00 00 12 93 00` |
| RS-232 `SET_ROI` (`0x0048`, `100..250`) | 18 | `00 00 00 12 00 00 00 02 48 00 00 00 00 64 00 00 00 FA` |
| RS-232 `SET_GATE_INHIBIT` (`0x0122`) | 10 | `00 00 00 0A 00 00 00 02 22 01` |
| RS-232 `MMGetData` (`0x00BB`, `start=0`, 128 ch) | 14 | `00 00 00 0E 00 00 02 02 BB 00 00 00 00 00` |
| RS-232 `MMGetData` (`0x00BB`, `start=128`, 128 ch) | 14 | `00 00 00 0E 00 00 02 02 BB 00 00 00 00 80` |

**USB 16-bit compressed spectrum decode vectors (header `00 01 00 00`):**
- `0x002A` (`2A 00`) -> `0x0000_002A` (42 counts, ROI=false)
- `0x802A` (`2A 80`) -> `0x8000_002A` (42 counts, ROI=true)
- `0x7FFF` (`FF 7F`) -> `0x7FFF_FFFF` (sign-extended `0x7FFF | 0x7FFF_8000`, ROI=false)
- `0xFFFF` (`FF FF`) -> `0xFFFF_FFFF` (ROI=true + `0x7FFF_8000 | 0x7FFF`)

**`BLRESTORE` round-trip vector (`10..=100`):**
- `10.0` -> TX `raw = 20` (`0x00000014`) -> RX decode = `10.0`
- `20.0` -> TX `raw = 10` (`0x0000000A`) -> RX decode = `20.0`
- `50.0` -> TX `raw = 4` (`0x00000004`) -> RX decode = `51.0`
- `100.0` -> TX `raw = 2` (`0x00000002`) -> RX decode = `102.0`

**ASCII checksum vectors:**
- `%000000069`
- `%000005074`
- `%000016076`
- `%000032074`
- `%000048081`
- `%000064079`
- `%001000070`
- `%003000072`
- `%129001082`
- `%130128084`
- `%131135083`
- `$A000245`
- `$A001246`
- `$C00050092`
- `$G0000000001076`
- `$N010054017052`
- `$M000000000000000000000000000000017`

**Unimplemented `case 0x05` stubs:** `SET_CONFIGURATION_UART(42)`, `SHOW_MARKER(130)`, `WRITE(174)`, `READ(35)`, `TEST_PZADJUST(173)`, `WRITE_FILE_FLASH(176)`, `READ_FILE_FLASH(178)`, `ERASE_FILE_FLASH(179)`, `EEPROM(177)` all dispatch to `case 0x05` (returns `0x83/0x85` = `%131133081<CR>`) on both USB and RS-232.

## 8. Complete USB Command Table (All 320 Entries)

`c1` (SET): **92** entries | `c2` (SHOW): **133** entries | `c3` (other): **95** entries | Total: **320** (319 unique names; `SHOW_NUCLIDE` duplicated at `c2[91]`/`c2[93]`; `SHOW_ACTIVE`/`SHOW_ACTIVE_DEVICES` alias `93`).

| Table | Command | `cmd_id` | Args | `mm` | Case | Opcode | TX Payload | RX Payload | Return | Retry | Notes |
|---|---|---:|---|---|---|---:|---|---|---|---|---|
| `c1` | `SET_DEVICE` | `919` | `1..1` | `[1, 0, 0, 0]` | `0x5D` | `0x0070` | none (4 B) | 6 B (`u32_be`) | `%` only | WriteOnly | Resets local window to `(0, conv_gain)` |
| `c1` | `SET_SEGMENT` | `922` | `1..1` | `[1, 0, 0, 0]` | `0x5D` | `0x0070` | none (4 B) | 6 B (`u32_be`) | `%` only | WriteOnly | Resets local window to `(0, conv_gain)` |
| `c1` | `SET_PZADJUST` | `70` | `1..1` | `[7, 0, 0, 0]` | `0x04` | `0x0046` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_LIVE` | `62` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x003E` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_TRUE` | `86` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x0056` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_BLRESTORE` | `39` | `1..1` | `[22, 0, 0, 0]` | `0x06` | `0x0027` | `blr_raw_be: u32` (8 B) | 2 B | `%` only | WriteOnly | `10..=100` step 1; `(1-exp(-0.1/v))*2048+0.5` |
| `c1` | `SET_DELAY_COLLECTION` | `48` | `1..1` | `[23, 0, 0, 0]` | `0x0B` | `0x0030` | `(idx+2)_be: u32` (8 B) | 2 B | `%` only | WriteOnly | `0.2..=6.3` step `0.1`; sends `idx+2` |
| `c1` | `SET_SHAPING_CUSP` | `923` | `1..1` | `[23, 0, 0, 0]` | `0x50` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op (returns success) |
| `c1` | `SET_SHAPING_FLATTOP` | `74` | `1..1` | `[23, 0, 0, 0]` | `0x10` | `0x004A` | `(idx+3)_be: u32` (8 B) | 2 B | `%` only | WriteOnly | `0.3..=2.4` step `0.1`; sends `idx+3` |
| `c1` | `SET_SHAPING_RISETIME` | `75` | `1..1` | `[23, 0, 0, 0]` | `0x11` | `0x004B` | `(idx+4)_be: u32` (8 B) | 2 B | `%` only | WriteOnly | `0.8..=23.0` step `0.2`; sends `idx+4` |
| `c1` | `SET_DELAY_SAMPLE` | `49` | `1..1` | `[12, 0, 0, 0]` | `0x04` | `0x0031` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_THRESHOLD_SAMPLE` | `82` | `1..1` | `[23, 0, 0, 0]` | `0x13` | `0x0052` | `raw_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Fractional `(-1,1)`: `abs(idx-0x800000)`; else i32 |
| `c1` | `SET_THRESHOLD_POSITIVE` | `81` | `1..1` | `[14, 0, 0, 0]` | `0x04` | `0x0051` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_THRESHOLD_NEGATIVE` | `80` | `1..1` | `[20, 0, 0, 0]` | `0x0C` | `0x0050` | `(-arg0)_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Negates parsed i32 before sending |
| `c1` | `SET_ROI_SAMPLE` | `73` | `1..1` | `[15, 0, 0, 0]` | `0x04` | `0x0049` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_DATE_START` | `46` | `3..3` | `[4, 2, 6, 0]` | `0x0A` | `0x002E` | `a0_be, a1_be, a2_be` (16 B) | 2 B | `%` only | WriteOnly | 3 u32 BE args |
| `c1` | `SET_TIME_START` | `84` | `3..3` | `[3, 5, 5, 0]` | `0x0A` | `0x0054` | `a0_be, a1_be, a2_be` (16 B) | 2 B | `%` only | WriteOnly | 3 u32 BE args |
| `c1` | `SET_LIVE_PRESET` | `63` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x003F` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_TRUE_PRESET` | `87` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x0057` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_INTEGRAL_PRESET` | `60` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x003C` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_PEAK_PRESET` | `69` | `1..1` | `[10, 0, 0, 0]` | `0x04` | `0x0045` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_GAIN_CHANNEL` | `51` | `1..1` | `[8, 0, 0, 0]` | `0x04` | `0x0033` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_GAIN_PRESET` | `57` | `1..1` | `[10, 0, 0, 0]` | `0x04` | `0x0039` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_GAIN_WIDTH` | `58` | `1..1` | `[9, 0, 0, 0]` | `0x04` | `0x003A` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_GAIN_ADJUSTMENT` | `50` | `1..1` | `[21, 0, 0, 0]` | `0x0C` | `0x0032` | `(-arg0)_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Negates parsed i32 before sending |
| `c1` | `SET_GAIN_NEGATIVE` | `55` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0037` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c1` | `SET_GAIN_POSITIVE` | `56` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0038` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c1` | `SET_ZERO_CHANNEL` | `90` | `1..1` | `[8, 0, 0, 0]` | `0x04` | `0x005A` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_ZERO_PRESET` | `91` | `1..1` | `[10, 0, 0, 0]` | `0x04` | `0x005B` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_ZERO_WIDTH` | `92` | `1..1` | `[9, 0, 0, 0]` | `0x04` | `0x005C` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_ZERO_ADJUSTMENT` | `89` | `1..1` | `[21, 0, 0, 0]` | `0x0C` | `0x0059` | `(-arg0)_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Negates parsed i32 before sending |
| `c1` | `SET_WINDOW` | `924` | `0..2` | `[8, 9, 0, 0]` | `0x5E` | `0x0070` (0 args) / local | none (4 B) if 0 args | 6 B if 0 args | `%` only | WriteOnly | 2 args validates `start+len<=32768`, sets local window |
| `c1` | `SET_ROI` | `72` | `2..2` | `[8, 9, 0, 0]` | `0x0F` | `0x0048` | `a0_be, a1_be` (12 B) | 2 B | `%` only | WriteOnly | 2 u32 BE args |
| `c1` | `SET_GAIN_COARSE` | `52` | `1..1` | `[16, 0, 0, 0]` | `0x04` | `0x0034` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_LLDISCRIMINATOR` | `64` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x0040` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_ULDISCRIMINATOR` | `88` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x0058` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_GAIN_FINE` | `54` | `1..1` | `[23, 0, 0, 0]` | `0x0D` | `0x0036` | `raw_be: u32` (8 B) | 2 B | `%` only | WriteOnly | `0.0..=196607/196608` step `1/196608`; min `min_gain` (88437) |
| `c1` | `SET_MODE_PHA` | `66` | `0..0` | `[0, 0, 0, 0]` | `0x0E` | `0x0003`, then `0x0042` | none (4 B each) | 2 B each | `%` only | WriteOnly | Pre-sends `CLEAR_ALL` (`0x0003`) first |
| `c1` | `SET_MODE_SAMPLE` | `68` | `0..0` | `[0, 0, 0, 0]` | `0x0E` | `0x0003`, then `0x0044` | none (4 B each) | 2 B each | `%` only | WriteOnly | Pre-sends `CLEAR_ALL` (`0x0003`) first |
| `c1` | `SET_GAIN_CONVERSION` | `53` | `1..1` | `[9, 0, 0, 0]` | `0x04` | `0x0035` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_RADIX_BINARY` | `921` | `0..0` | `[0, 0, 0, 0]` | `0x50` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op (returns success) |
| `c1` | `SET_MARKER` | `65` | `1..1` | `[8, 0, 0, 0]` | `0x04` | `0x0041` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_DATA` | `43` | `1..3` | `[10, 9, 10, 0]` | `0x08` | `0x002B` | `start_be, len_be, val_be` (16 B) | 2 B | `%` only | WriteOnly | 1 arg = window+val; 3 args = explicit (start<32768) |
| `c1` | `SET_DATE` | `45` | `3..3` | `[4, 2, 6, 0]` | `0x0A` | `0x002D` | `a0_be, a1_be, a2_be` (16 B) | 2 B | `%` only | WriteOnly | 3 u32 BE args |
| `c1` | `SET_TIME` | `83` | `3..3` | `[3, 5, 5, 0]` | `0x0A` | `0x0053` | `a0_be, a1_be, a2_be` (16 B) | 2 B | `%` only | WriteOnly | 3 u32 BE args |
| `c1` | `SET_PZADJUST_DELAY` | `71` | `1..1` | `[12, 0, 0, 0]` | `0x04` | `0x0047` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_DEBUG` | `47` | `1..1` | `[13, 0, 0, 0]` | `0x04` | `0x002F` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_LENGTH_SAMPLE` | `61` | `1..1` | `[19, 0, 0, 0]` | `0x04` | `0x003D` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_TRIGGER_SAMPLE` | `85` | `1..1` | `[17, 0, 0, 0]` | `0x04` | `0x0055` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_CORRECTION_FLATTOP` | `41` | `1..1` | `[23, 0, 0, 0]` | `0x07` | `0x0029` | `idx_be: u32` (8 B) | 2 B | `%` only | WriteOnly | `-1.0..=127/128` step `1/128` |
| `c1` | `SET_CORRECTION_ALL` | `40` | `1..1` | `[23, 0, 0, 0]` | `0x07` | `0x0028` | `idx_be: u32` (8 B) | 2 B | `%` only | WriteOnly | `-1.0..=127/128` step `1/128` |
| `c1` | `SET_CONFIGURATION_UART` | `42` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c1` | `SET_HV` | `59` | `1..1` | `[18, 0, 0, 0]` | `0x04` | `0x003B` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_SHUTDOWN_ORTEC` | `77` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x004D` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c1` | `SET_SHUTDOWN_TTL` | `78` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x004E` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c1` | `SET_SHUTDOWN` | `76` | `1..1` | `[12, 0, 0, 0]` | `0x04` | `0x004C` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_SNUM` | `79` | `0..0` | `[0, 0, 0, 0]` | `0x12` | `0x004F` | `s0\0` (4+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_MODE_TEST` | `67` | `1..1` | `[13, 0, 0, 0]` | `0x04` | `0x0043` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_GATE` | `939` | `1..1` | `[13, 0, 0, 0]` | `0x69` | `0x00EF/F0/F1/0116` | none (4 B) | 2 B | `%` only | WriteOnly | 0=>239, 1=>240, 2=>241, 3=>278 (else 239) |
| `c1` | `SET_DATA_APPLICATION` | `44` | `0..0` | `[0, 0, 0, 0]` | `0x09` | `0x002C` | `s0\0 s1\0` (4+len0+len1+2 B) | 2 B | `%` only | WriteOnly | 2 NUL-terminated C strings |
| `c1` | `SET_FRONTEND_BYPASS` | `188` | `1..1` | `[13, 0, 0, 0]` | `0x04` | `0x00BC` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_DISPLAY` | `920` | `1..1` | `[13, 0, 0, 0]` | `0x50` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op (returns success) |
| `c1` | `SET_NUCLIDE_COEFFICIENT` | `198` | `2..2` | `[23, 26, 0, 0]` | `0x38` | `0x00C6` | `f32_be, arg1_be` (12 B) | 2 B | `%` only | WriteOnly | Nuclide coeff (float, idx) |
| `c1` | `SET_ROI_NUCLIDE` | `199` | `3..3` | `[8, 9, 26, 0]` | `0x0A` | `0x00C7` | `a0_be, a1_be, a2_be` (16 B) | 2 B | `%` only | WriteOnly | 3 u32 BE args |
| `c1` | `SET_NUCLIDE_DESCRIPTION` | `205` | `1..1` | `[26, 0, 0, 0]` | `0x3B` | `0x00CD` | `arg0_be, s0\0` (8+len0+1 B) | 2 B | `%` only | WriteOnly | Nuclide description (idx, str) |
| `c1` | `SET_NUCLIDE_UNITS` | `203` | `0..0` | `[0, 0, 0, 0]` | `0x12` | `0x00CB` | `s0\0` (4+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_CONFIGURATION_LABEL` | `273` | `0..0` | `[0, 0, 0, 0]` | `0x12` | `0x0111` | `s0\0` (4+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_TCCOMP` | `218` | `2..2` | `[17, 13, 0, 0]` | `0x0F` | `0x00DA` | `a0_be, a1_be` (12 B) | 2 B | `%` only | WriteOnly | 2 u32 BE args |
| `c1` | `SET_ID` | `197` | `0..0` | `[0, 0, 0, 0]` | `0x12` | `0x00C5` | `s0\0` (4+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_MDA_PRESET` | `226` | `1..2` | `[23, 29, 0, 0]` | `0x3F` | `0x00E2` | `f32_be, peak_be` (12 B) | 2 B | `%` only | WriteOnly | 1 arg defaults `peak = 20` (`0x14`) |
| `c1` | `SET_MDA_COEFFICIENT` | `228` | `3..3` | `[23, 23, 23, 0]` | `0x41` | `0x00E4` | `a_f32_be, b_f32_be, c_f32_be` (16 B) | 2 B | `%` only | WriteOnly | 3 f32 BE |
| `c1` | `SET_ROI_MDA` | `231` | `2..3` | `[8, 9, 29, 0]` | `0x44` | `0x00E7` | `start_be, len_be, peak_be` (16 B) | 2 B | `%` only | WriteOnly | 2 args defaults `peak = 0` |
| `c1` | `SET_UNCERTAINTY_PRESET` | `234` | `1..1` | `[30, 0, 0, 0]` | `0x47` | `0x00EA` | `val_f32_be` (8 B) | 2 B | `%` only | WriteOnly | Single f32 BE |
| `c1` | `SET_ROI_UNCERTAINTY` | `236` | `2..2` | `[8, 9, 0, 0]` | `0x0F` | `0x00EC` | `a0_be, a1_be` (12 B) | 2 B | `%` only | WriteOnly | 2 u32 BE args |
| `c1` | `SET_GATE_OFF` | `239` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00EF` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c1` | `SET_GATE_INHIBIT` | `278` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0116` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c1` | `SET_GATE_COINCIDENT` | `240` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00F0` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c1` | `SET_GATE_ANTICOINCIDENT` | `241` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00F1` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c1` | `SET_SHUTDOWN_SMART` | `214` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00D6` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c1` | `SET_HV_RECOMMEND` | `243` | `0..0` | `[0, 0, 0, 0]` | `0x12` | `0x00F3` | `s0\0` (4+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_DETECTOR_SNUM` | `212` | `0..0` | `[0, 0, 0, 0]` | `0x12` | `0x00D4` | `s0\0` (4+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_DETECTOR_MODEL` | `247` | `0..0` | `[0, 0, 0, 0]` | `0x12` | `0x00F7` | `s0\0` (4+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_CGAIN_SPECIAL` | `245` | `1..1` | `[27, 0, 0, 0]` | `0x04` | `0x00F5` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_HV_POLARITY` | `244` | `1..1` | `[27, 0, 0, 0]` | `0x04` | `0x00F4` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_SHUTDOWN_TEMPERATURE` | `249` | `1..1` | `[23, 0, 0, 0]` | `0x47` | `0x00F9` | `val_f32_be` (8 B) | 2 B | `%` only | WriteOnly | Single f32 BE |
| `c1` | `SET_DETECTOR_CMD` | `253` | `0..0` | `[0, 0, 0, 0]` | `0x12` | `0x00FD` | `s0\0` (4+len0+1 B) | 2 B | `%` only | Never | 1 NUL-terminated C string |
| `c1` | `SET_PEAK_ALIGNMENT` | `256` | `1..1` | `[33, 0, 0, 0]` | `0x04` | `0x0100` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_RS232_SPECIAL` | `258` | `1..1` | `[27, 0, 0, 0]` | `0x04` | `0x0102` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_AUTOLOOP_SPECIAL` | `296` | `1..1` | `[27, 0, 0, 0]` | `0x04` | `0x0128` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_CONFIGURATION_SPECIAL` | `263` | `1..1` | `[27, 0, 0, 0]` | `0x04` | `0x0107` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_WAIT_PRESET` | `288` | `1..1` | `[12, 0, 0, 0]` | `0x04` | `0x0120` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_WAIT` | `291` | `1..1` | `[12, 0, 0, 0]` | `0x04` | `0x0123` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c2` | `SHOW_LIVE` | `125` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x007D` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_TRUE` | `154` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x009A` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_STATUS` | `147` | `0..0` | `[0, 0, 0, 0]` | `0x2D` | `0x0093` | none (4 B) | 18 B (`u32_be` x4) | `$M` (36 B) | Idempotent | `live, true, active, hw_status` |
| `c2` | `SHOW_DEVICE` | `925` | `0..0` | `[0, 0, 0, 0]` | `0x5F` | local | — | — | `$A001246\n` | Idempotent | Hardcoded `1` (`Format8`) |
| `c2` | `SHOW_BLRESTORE_AUTOMATIC` | `95` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x005F` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_BLRESTORE` | `96` | `0..0` | `[0, 0, 0, 0]` | `0x16` | `0x0060` | none (4 B) | 6 B (`u32_be`) | `BLRE %015.8g\n` | Idempotent | `floor(0.1/(-ln(1-raw/2048))+0.5)` |
| `c2` | `SHOW_SEGMENT` | `929` | `0..0` | `[0, 0, 0, 0]` | `0x5F` | local | — | — | `$A001246\n` | Idempotent | Hardcoded `1` (`Format8`) |
| `c2` | `SHOW_ACTIVE` | `93` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x005D` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_ACTIVE_DEVICES` | `93` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x005D` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_HV` | `118` | `0..0` | `[0, 0, 0, 0]` | `0x24` | `0x0076` | none (4 B) | 10 B (`u32_be` x2) | `$D` (16 B) | Idempotent | 2 u32 BE -> Format16x2 (w0, w1) |
| `c2` | `SHOW_HV_ACTUAL` | `119` | `0..0` | `[0, 0, 0, 0]` | `0x24` | `0x0077` | none (4 B) | 10 B (`u32_be` x2) | `$D` (16 B) | Idempotent | 2 u32 BE -> Format16x2 (w0, w1) |
| `c2` | `SHOW_HV_TARGET` | `120` | `0..0` | `[0, 0, 0, 0]` | `0x24` | `0x0078` | none (4 B) | 10 B (`u32_be` x2) | `$D` (16 B) | Idempotent | 2 u32 BE -> Format16x2 (w0, w1) |
| `c2` | `SHOW_GAIN_POLARITY` | `114` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x0072` | none (4 B) | 6 B (`u32_be`) | `$FPOS\n`/`$FNEG\n` | Idempotent | `0 => NEG`, else `POS` |
| `c2` | `SHOW_SHUTDOWN_ACTUAL` | `145` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x0091` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_SHUTDOWN` | `144` | `0..0` | `[0, 0, 0, 0]` | `0x2B` | `0x0090` | none (4 B) | 6 B (`u32_be`) | `$F` | Idempotent | `0:0TTL 1:1ORT 2:2SMA *:????` |
| `c2` | `SHOW_CRM` | `102` | `0..0` | `[0, 0, 0, 0]` | `0x1B` | `0x0066` | none (4 B) | 6 B (`i32_be`) | `CRM %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_GAIN_STABILIZATION` | `116` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x0074` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_GATE_ROUTE` | `185` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x00B9` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_ZERO_STABILIZATION` | `163` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x00A3` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_LIVE_PRESET` | `127` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x007F` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_LIVE_REMAINING` | `128` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x0080` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_TRIGGER_SAMPLE` | `186` | `0..0` | `[0, 0, 0, 0]` | `0x34` | `0x00BA` | none (4 B) | 6 B (`u32_be`) | `$F` | Idempotent | `0:0LLD 1:1PKD 2:2RANDOM 3:3GATE *:????` |
| `c2` | `SHOW_TRUE_PRESET` | `155` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x009B` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_TRUE_REMAINING` | `156` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x009C` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_DATE_START` | `105` | `0..0` | `[0, 0, 0, 0]` | `0x1D` | `0x0069` | none (4 B) | 14 B (`u32_be` x3) | `$N` (15 B) | Idempotent | 3 u32 BE -> FormatDT (`%3.3u`x3) |
| `c2` | `SHOW_TIME_START` | `153` | `0..0` | `[0, 0, 0, 0]` | `0x1D` | `0x0099` | none (4 B) | 14 B (`u32_be` x3) | `$N` (15 B) | Idempotent | 3 u32 BE -> FormatDT (`%3.3u`x3) |
| `c2` | `SHOW_INTEGRAL` | `121` | `0..2` | `[8, 9, 0, 0]` | `0x25` | `0x0079` | `start_be, len_be` (12 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | 0 args queries `0x70` first (`0..len`) |
| `c2` | `SHOW_INTEGRAL_PRESET` | `122` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x007A` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_INTEGRAL_REMAINING` | `123` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x007B` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_PEAK` | `134` | `0..2` | `[8, 9, 0, 0]` | `0x25` | `0x0086` | `start_be, len_be` (12 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | 0 args queries `0x70` first (`0..len`) |
| `c2` | `SHOW_PEAK_CHANNEL` | `135` | `0..2` | `[8, 9, 0, 0]` | `0x27` | `0x0087` | `start_be, len_be` (12 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | 0 args queries `0x70` first (`0..len`) |
| `c2` | `SHOW_PEAK_PRESET` | `136` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x0088` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_WINDOW` | `932` | `0..0` | `[0, 0, 0, 0]` | `0x64` | local | — | — | `$D` (16 B) | Idempotent | Local `(window_start, window_len)` |
| `c2` | `SHOW_VERSION` | `158` | `0..0` | `[0, 0, 0, 0]` | `0x19` | `0x009E` | none (4 B) | 130 B (128 B str) | `$F` | Idempotent | Query str -> FormatASCII |
| `c2` | `SHOW_CONFIGURATION_LABEL` | `272` | `0..0` | `[0, 0, 0, 0]` | `0x19` | `0x0110` | none (4 B) | 130 B (128 B str) | `$F` | Idempotent | Query str -> FormatASCII |
| `c2` | `SHOW_CONFIGURATION` | `97` | `0..0` | `[0, 0, 0, 0]` | `0x17` | `0x0061` | `arg0_be: u32` (8 B, default `0`) | 130 B (128 B str) | `$J` + cs | Idempotent | Query str with u32 arg (`0` if omitted) -> FormatConfigStr |
| `c2` | `SHOW_CONFIGURATION_UART` | `99` | `0..0` | `[0, 0, 0, 0]` | `0x19` | `0x0063` | none (4 B) | 130 B (128 B str) | `$F` | Idempotent | Query str -> FormatASCII |
| `c2` | `SHOW_GAIN_CONVERSION` | `112` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x0070` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_GAIN_PRESET` | `115` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x0073` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_GAIN_CHANNEL` | `110` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x006E` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_GAIN_WIDTH` | `117` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x0075` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_GAIN_ADJUSTMENT` | `109` | `0..0` | `[0, 0, 0, 0]` | `0x20` | `0x006D` | none (4 B) | 6 B (`i32_be`) | `GAIN_ADJ %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_ZERO_PRESET` | `162` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x00A2` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_ZERO_CHANNEL` | `161` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x00A1` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_ZERO_WIDTH` | `164` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x00A4` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_ZERO_ADJUSTMENT` | `160` | `0..0` | `[0, 0, 0, 0]` | `0x32` | `0x00A0` | none (4 B) | 6 B (`i32_be`) | `ZERO_ADJ %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_NEXT` | `133` | `0..0` | `[0, 0, 0, 0]` | `0x24` | `0x0085` | none (4 B) | 10 B (`u32_be` x2) | `$D` (16 B) | Idempotent | 2 u32 BE -> Format16x2 (w0, w1) |
| `c2` | `SHOW_ROI` | `140` | `0..0` | `[0, 0, 0, 0]` | `0x24` | `0x008C` | none (4 B) | 10 B (`u32_be` x2) | `$D` (16 B) | Idempotent | 2 u32 BE -> Format16x2 (w0, w1) |
| `c2` | `SHOW_DELAY_COLLECTION` | `107` | `0..0` | `[0, 0, 0, 0]` | `0x1F` | `0x006B` | none (4 B) | 6 B (`u32_be`) | `DEL_COLL %015.8g\n` | Idempotent | `raw * 0.1` |
| `c2` | `SHOW_GAIN_COARSE` | `111` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x006F` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_GAIN_FINE` | `113` | `0..0` | `[0, 0, 0, 0]` | `0x21` | `0x0071` | none (4 B) | 6 B (`u32_be`) | `GAIN_FINE %015.8g\n` | Idempotent | `raw * (1/196608)` |
| `c2` | `SHOW_LLDISCRIMINATOR` | `129` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x0081` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_ULDISCRIMINATOR` | `157` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x009D` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_PZADJUST` | `137` | `0..0` | `[0, 0, 0, 0]` | `0x28` | `0x0089` | none (4 B) | 10 B (`u32_be` x2) | `PZ_ENA`/`PZ_DISA` + `w1` | Idempotent | `w0==0 => PZ_DISA`, else `PZ_ENA`; FormatLong `w1` |
| `c2` | `SHOW_PZADJUST_AUTOMATIC` | `138` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x008A` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_SHAPING_CUSP` | `930` | `0..0` | `[0, 0, 0, 0]` | `0x63` | local | — | — | `SHAP_CUSP 0000000000001.0\n` | Idempotent | Hardcoded `1.0` (`FormatFloat`) |
| `c2` | `SHOW_SHAPING_FLATTOP` | `142` | `0..0` | `[0, 0, 0, 0]` | `0x29` | `0x008E` | none (4 B) | 6 B (`u32_be`) | `SHAP_FLAT %015.8g\n` | Idempotent | `raw * 0.1` |
| `c2` | `SHOW_SHAPING_RISETIME` | `143` | `0..0` | `[0, 0, 0, 0]` | `0x2A` | `0x008F` | none (4 B) | 6 B (`u32_be`) | `SHAP_RISE %015.8g\n` | Idempotent | `raw * 0.2` |
| `c2` | `SHOW_THRESHOLD_POSITIVE` | `150` | `0..0` | `[0, 0, 0, 0]` | `0x2F` | `0x0096` | none (4 B) | 6 B (`i32_be`) | `THR_POS %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_THRESHOLD_NEGATIVE` | `149` | `0..0` | `[0, 0, 0, 0]` | `0x2E` | `0x0095` | none (4 B) | 6 B (`i32_be`) | `THR_NEG %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_THRESHOLD_AUTOMATIC` | `148` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x0094` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_THRESHOLD_SAMPLE` | `151` | `0..0` | `[0, 0, 0, 0]` | `0x30` | `0x0097` | none (4 B) | 10 B (`u32_be` x2) | `THR_ENA`/`THR_DIS` + `w1` | Idempotent | `w0==0 => THR_DIS`, else `THR_ENA`; FormatLong `w1` |
| `c2` | `SHOW_DELAY_SAMPLE` | `108` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x006C` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_CORRECTION_FLATTOP` | `100` | `0..0` | `[0, 0, 0, 0]` | `0x1A` | `0x0064` | none (4 B) | 6 B (`i32_be`) | `CORR_FLAT %015.8g\n` | Idempotent | `raw as i32 * (1/128)` |
| `c2` | `SHOW_CORRECTION_ALL` | `101` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0065` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c2` | `SHOW_ROI_SAMPLE` | `141` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x008D` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_LIVE_ADJUSTMENT` | `126` | `0..0` | `[0, 0, 0, 0]` | `0x1E` | `0x007E` | none (4 B) | 6 B (`u32_be`) | `$A` (9 B) | Idempotent | Query u32 -> Format8 |
| `c2` | `SHOW_REMOTE` | `928` | `0..0` | `[0, 0, 0, 0]` | `0x62` | local | — | — | `$IF\n` | Idempotent | Hardcoded `false` |
| `c2` | `SHOW_OVERFLOW_PRESET` | `181` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x00B5` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_DATA_APPLICATION` | `103` | `0..0` | `[0, 0, 0, 0]` | `0x1C` | `0x0067` | `s0\0` (4+len0+1 B) | 182 B (180 B str) | `$F` | Idempotent | Query str with C-string key |
| `c2` | `SHOW_FEATURES` | `926` | `0..0` | `[0, 0, 0, 0]` | `0x60` | local | — | — | `FEATURES` u32x4 | Idempotent | Model-dependent (`DigiDart` vs `DigiDartLf`) |
| `c2` | `SHOW_DATE` | `104` | `0..0` | `[0, 0, 0, 0]` | `0x1D` | `0x0068` | none (4 B) | 14 B (`u32_be` x3) | `$N` (15 B) | Idempotent | 3 u32 BE -> FormatDT (`%3.3u`x3) |
| `c2` | `SHOW_TIME` | `152` | `0..0` | `[0, 0, 0, 0]` | `0x1D` | `0x0098` | none (4 B) | 14 B (`u32_be` x3) | `$N` (15 B) | Idempotent | 3 u32 BE -> FormatDT (`%3.3u`x3) |
| `c2` | `SHOW_MARKER` | `130` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c2` | `SHOW_MODE` | `131` | `0..0` | `[0, 0, 0, 0]` | `0x26` | `0x0083` | none (4 B) | 6 B (`u32_be`) | `$FPHA\n`/`$FSAM\n` | Idempotent | `0 => PHA`, else `SAM` |
| `c2` | `SHOW_LENGTH_SAMPLE` | `124` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x007C` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_PZADJUST_DELAY` | `139` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x008B` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_CONFIGURATION_MASK` | `98` | `0..0` | `[0, 0, 0, 0]` | `0x18` | local | — | — | `CONF_MASK` u32x2 | Idempotent | `(0x7FFFFFFF, 0x80000000)` |
| `c2` | `SHOW_SNUM` | `146` | `0..0` | `[0, 0, 0, 0]` | `0x2C` | local | — | — | `$F{usb_serial}\n` | Idempotent | Cached USB serial string descriptor |
| `c2` | `SHOW_RADIX` | `927` | `0..0` | `[0, 0, 0, 0]` | `0x61` | local | — | — | `$FBIN\n` | Idempotent | Hardcoded `BIN` |
| `c2` | `SHOW_DEBUG` | `106` | `0..0` | `[0, 0, 0, 0]` | `0x1E` | `0x006A` | none (4 B) | 6 B (`u32_be`) | `$A` (9 B) | Idempotent | Query u32 -> Format8 |
| `c2` | `SHOW_ADC_CONVERSION` | `94` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x005E` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_MODE_TEST` | `132` | `0..0` | `[0, 0, 0, 0]` | `0x1E` | `0x0084` | none (4 B) | 6 B (`u32_be`) | `$A` (9 B) | Idempotent | Query u32 -> Format8 |
| `c2` | `SHOW_VERSION_LOGIC` | `159` | `0..0` | `[0, 0, 0, 0]` | `0x31` | `0x009F` | none (4 B) | 6 B (`i32_be`) | `VERS_LOGI %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_TRIGGER_SPECIAL` | `931` | `0..0` | `[0, 0, 0, 0]` | `0x35` | local | — | — | `$A000245\n` | Idempotent | Hardcoded `0` (`Format8`) |
| `c2` | `SHOW_RATE_ZDT` | `189` | `0..0` | `[0, 0, 0, 0]` | `0x35` | local | — | — | `$A000245\n` | Idempotent | Hardcoded `0` (`Format8`) |
| `c2` | `SHOW_FRONTEND_BYPASS` | `191` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x00BF` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_ZDT` | `192` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x00C0` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_ID` | `196` | `0..0` | `[0, 0, 0, 0]` | `0x19` | `0x00C4` | none (4 B) | 130 B (128 B str) | `$F` | Idempotent | Query str -> FormatASCII |
| `c2` | `SHOW_SPECTRUM_ID` | `251` | `1..1` | `[12, 0, 0, 0]` | `0x37` | `0x00FB` | `arg0_be: u32` (8 B) | 130 B (128 B str) | `$F` | Idempotent | Query str with u32 arg |
| `c2` | `SHOW_ROI_NUCLIDE` | `200` | `1..1` | `[26, 0, 0, 0]` | `0x39` | `0x00C8` | `arg0_be: u32` (8 B) | 10 B (`u32_be` x2) | `$D` (16 B) | Idempotent | Nuclide ROI (start, len) |
| `c2` | `SHOW_NUCLIDE` | `201` | `1..1` | `[26, 0, 0, 0]` | `0x3A` | `0x00C9` | `arg0_be: u32` (8 B) | 10 B (`f32_be` x2) | `NUCLIDE %015.8g %015.8g\n` | Idempotent | 2 f32 BE (rate, activity) |
| `c2` | `SHOW_NUCLIDE_DESCRIPTION` | `206` | `1..1` | `[26, 0, 0, 0]` | `0x37` | `0x00CE` | `arg0_be: u32` (8 B) | 130 B (128 B str) | `$F` | Idempotent | Query str with u32 arg |
| `c2` | `SHOW_NUCLIDE` | `201` | `1..1` | `[26, 0, 0, 0]` | `0x3A` | `0x00C9` | `arg0_be: u32` (8 B) | 10 B (`f32_be` x2) | `NUCLIDE %015.8g %015.8g\n` | Idempotent | 2 f32 BE (rate, activity) |
| `c2` | `SHOW_NUCLIDE_COEFFICIENT` | `207` | `1..1` | `[26, 0, 0, 0]` | `0x3C` | `0x00CF` | `arg0_be: u32` (8 B) | 6 B (`f32_be`) | `NUCLIDE_COEF %015.8g\n` | Idempotent | 1 f32 BE |
| `c2` | `SHOW_NUCLIDE_UNITS` | `204` | `0..0` | `[0, 0, 0, 0]` | `0x19` | `0x00CC` | none (4 B) | 130 B (128 B str) | `$F` | Idempotent | Query str -> FormatASCII |
| `c2` | `SHOW_TCCOMP` | `219` | `1..1` | `[17, 0, 0, 0]` | `0x3E` | `0x00DB` | `arg0_be: u32` (8 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 with u32 arg -> Format16 |
| `c2` | `SHOW_SPECTRUM_COUNT` | `220` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x00DC` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_HV_HEALTH` | `210` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x00D2` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_MDA_PRESET` | `229` | `0..1` | `[29, 0, 0, 0]` | `0x42` | `0x00E5` | `peak_be: u32` (8 B) | 6 B (`f32_be`) | `MDA_PRES %015.8g\n` | Idempotent | 0 args defaults `peak = 0` |
| `c2` | `SHOW_MDA_COEFFICIENT` | `230` | `0..0` | `[0, 0, 0, 0]` | `0x43` | `0x00E6` | none (4 B) | 14 B (`f32_be` x3) | `MDA_COEF` f32x3 | Idempotent | 3 f32 BE (`a, b, c`) |
| `c2` | `SHOW_ROI_MDA` | `232` | `0..1` | `[29, 0, 0, 0]` | `0x45` | `0x00E8` | none (4 B) or `peak_be` (8 B) | 10 B (`u32_be` x2) | `$D` (16 B) | Idempotent | 0 args: `QueryUInt2`; 1 arg: `QueryUInt2ByUInt`; `(w0, w1)` |
| `c2` | `SHOW_MDA` | `233` | `0..1` | `[29, 0, 0, 0]` | `0x46` | `0x00E9` | `peak_be: u32` (8 B) | 6 B (`f32_be`) | `MDA %015.8g\n` | Idempotent | 0 args defaults `peak = 0` |
| `c2` | `SHOW_ROI_UNCERTAINTY` | `237` | `0..0` | `[0, 0, 0, 0]` | `0x24` | `0x00ED` | none (4 B) | 10 B (`u32_be` x2) | `$D` (16 B) | Idempotent | 2 u32 BE -> Format16x2 (w0, w1) |
| `c2` | `SHOW_UNCERTAINTY` | `238` | `0..0` | `[0, 0, 0, 0]` | `0x49` | `0x00EE` | none (4 B) | 6 B (`f32_be`) | `UNCE %015.8g\n` | Idempotent | 1 f32 BE |
| `c2` | `SHOW_UNCERTAINTY_PRESET` | `235` | `0..0` | `[0, 0, 0, 0]` | `0x48` | `0x00EB` | none (4 B) | 6 B (`f32_be`) | `UNCE_PRES %015.8g\n` | Idempotent | 1 f32 BE |
| `c2` | `SHOW_DETECTOR_SNUM` | `213` | `0..0` | `[0, 0, 0, 0]` | `0x19` | `0x00D5` | none (4 B) | 130 B (128 B str) | `$F` | Idempotent | Query str -> FormatASCII |
| `c2` | `SHOW_DETECTOR_VERSION` | `265` | `0..0` | `[0, 0, 0, 0]` | `0x4E` | `0x0109` | `arg0_be: u32` (8 B, default `0`) | 130 B (128 B str) | raw `{str}\n` | Idempotent | No `$F` prefix on USB; `arg0` defaults to `0` |
| `c2` | `SHOW_DETECTOR_MODEL` | `248` | `0..0` | `[0, 0, 0, 0]` | `0x19` | `0x00F8` | none (4 B) | 130 B (128 B str) | `$F` | Idempotent | Query str -> FormatASCII |
| `c2` | `SHOW_HV_RECOMMEND` | `215` | `0..0` | `[0, 0, 0, 0]` | `0x19` | `0x00D7` | none (4 B) | 130 B (128 B str) | `$F` | Idempotent | Query str -> FormatASCII |
| `c2` | `SHOW_GATE` | `242` | `0..0` | `[0, 0, 0, 0]` | `0x4A` | `0x00F2` | none (4 B) | 130 B (128 B str) | `$F` | Idempotent | Maps `OFF/COI/ANT/INH` -> `0OFF/1COI/2ANT/3INH` |
| `c2` | `SHOW_HV_POLARITY` | `209` | `0..0` | `[0, 0, 0, 0]` | `0x3D` | `0x00D1` | none (4 B) | 6 B (`u32_be`) | `$FPOS\n`/`$FNEG\n` | Idempotent | `0 => NEG`, else `POS` |
| `c2` | `SHOW_CGAIN_SPECIAL` | `246` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x00F6` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_RS232_SPECIAL` | `259` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x0103` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_AUTOLOOP_SPECIAL` | `295` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x0127` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_CONFIGURATION_SPECIAL` | `264` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x0108` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_NAI` | `262` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x0106` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_HV_DIM` | `277` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x0115` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_CONFIGURATION_COUNT` | `266` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x010A` | none (4 B) | 6 B (`u32_be`) | `$G` (16 B) | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_CONFIGURATION_ID` | `269` | `1..1` | `[13, 0, 0, 0]` | `0x37` | `0x010D` | `arg0_be: u32` (8 B) | 130 B (128 B str) | `$F` | Idempotent | Query str with u32 arg |
| `c2` | `SHOW_SHUTDOWN_TEMPERATURE` | `250` | `0..0` | `[0, 0, 0, 0]` | `0x4B` | `0x00FA` | none (4 B) | 6 B (`f32_be`) | `SHUT_TEMP %015.8g\n` | Idempotent | 1 f32 BE |
| `c2` | `SHOW_DETECTOR_TEMPERATURE` | `252` | `0..0` | `[0, 0, 0, 0]` | `0x4C` | `0x00FC` | none (4 B) | 6 B (`f32_be`) | `DET_TEMP %015.8g\n` | Idempotent | 1 f32 BE |
| `c2` | `SHOW_DETECTOR_CMD` | `254` | `0..0` | `[0, 0, 0, 0]` | `0x1C` | `0x00FE` | `s0\0` (4+len0+1 B) | 182 B (180 B str) | `$F` | Idempotent | Query str with C-string key |
| `c2` | `SHOW_MONITOR_MAXIMUM` | `193` | `0..0` | `[0, 0, 0, 0]` | `0x36` | `0x00C1` | none (4 B) | 6 B (`i32_be`) | `MAX %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_MONITOR_LABEL` | `194` | `1..1` | `[25, 0, 0, 0]` | `0x37` | `0x00C2` | `arg0_be: u32` (8 B) | 130 B (128 B str) | `$F` | Idempotent | Query str with u32 arg |
| `c2` | `SHOW_MONITOR_VALUE` | `195` | `1..1` | `[25, 0, 0, 0]` | `0x37` | `0x00C3` | `arg0_be: u32` (8 B) | 130 B (128 B str) | `$F` | Idempotent | Query str with u32 arg |
| `c2` | `SHOW_PEAK_ALIGNMENT` | `257` | `0..0` | `[0, 0, 0, 0]` | `0x4D` | `0x0101` | none (4 B) | 10 B (`u32_be` x2) | `PEAK_ALIGN_AUTO`/`_MAN` + `w1` | Idempotent | `w0==0 => AUTO`, else `MAN`; FormatLong `w1` |
| `c2` | `SHOW_WAIT_PRESET` | `289` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x0121` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_WAIT` | `290` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x0122` | none (4 B) | 6 B (`u32_be`) | `$C` (11 B) | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_PUR` | `297` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x0129` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_AUTOLOOP` | `292` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x0124` | none (4 B) | 6 B (`u32_be`) | `$IT`/`$IF` (4 B) | Idempotent | Query u32 -> FormatBool (`!= 0`) |
| `c2` | `SHOW_SPECTRUM_DIR` | `293` | `1..1` | `[12, 0, 0, 0]` | `0x37` | `0x0125` | `arg0_be: u32` (8 B) | 130 B (128 B str) | `$F` | Idempotent | Query str with u32 arg |
| `c2` | `SHOW_SPECTRUM_RAW` | `294` | `2..2` | `[11, 7, 0, 0]` | `0x4F` | `0x0126` via `QueryData` | `arg0<<10, 1024` (12 B) | 4100 B | `$F<hex>\n` (<=128 hex chars) | Idempotent | `arg0=block_idx`, `arg1=byte_offset` (`0..=4095`); caches 4096 B block; `FormatASCII` of `min(64, 4096-arg1)` B |
| `c3` | `OFF` | `274` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0112` | none (4 B) | 2 B | `%` only | Never | No-arg cmd |
| `c3` | `START` | `165` | `0..1` | `[12, 0, 0, 0]` | `0x02` | `0x00A5` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `STOP` | `169` | `0..1` | `[12, 0, 0, 0]` | `0x02` | `0x00A9` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `SAMPLE` | `38` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0026` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `CLEAR` | `2` | `0..0` | `[0, 0, 0, 0]` | `0x01` | `0x0002` | `0u32_be, 0x8000u32_be` (12 B) | 2 B | `%` only | WriteOnly | Whole 32768-ch range |
| `c3` | `CLEAR_HV_HEALTH` | `211` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00D3` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `CLEAR_DATA` | `5` | `0..2` | `[0, 0, 0, 0]` | `0x01` | `0x0005` | `0u32_be, 0x8000u32_be` (12 B) | 2 B | `%` only | WriteOnly | Whole 32768-ch range |
| `c3` | `CLEAR_ROI` | `7` | `0..2` | `[8, 9, 0, 0]` | `0x03` | `0x0007` | `start_be, len_be` (12 B) | 2 B | `%` only | WriteOnly | 0 args = window; 2 args = explicit |
| `c3` | `CLEAR_PRESETS` | `6` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0006` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `CLEAR_ALL` | `3` | `0..0` | `[0, 0, 0, 0]` | `0x01` | `0x0003` | `0u32_be, 0x8000u32_be` (12 B) | 2 B | `%` only | WriteOnly | Whole 32768-ch range |
| `c3` | `CLEAR_COUNTER` | `4` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0004` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `START_PZADJUST_AUTOMATIC` | `168` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00A8` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `STOP_PZADJUST_AUTOMATIC` | `171` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00AB` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `COMPUTER` | `901` | `0..0` | `[0, 0, 0, 0]` | `0x50` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op (returns success) |
| `c3` | `ENABLE_PUR` | `299` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x012B` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_HV` | `21` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0015` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_NAI` | `260` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0104` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_NAI` | `261` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0105` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_HV_DIM` | `275` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0113` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_HV_DIM` | `276` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0114` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_DISPLAY` | `217` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00D9` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_DISPLAY` | `216` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00D8` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_BLRESTORE_AUTOMATIC` | `19` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0013` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_GAIN_STABILIZATION` | `20` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0014` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_GATE_ROUTE` | `183` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00B7` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_ZERO_STABILIZATION` | `28` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x001C` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_OVERFLOW_PRESET` | `23` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0017` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_OPTIMIZE_NEEDED` | `22` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0016` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_PZADJUST_AUTOMATIC` | `24` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0018` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_PZADJUST_NEEDED` | `25` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0019` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_THRESHOLD_SAMPLE` | `26` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x001A` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_THRESHOLD_AUTOMATIC` | `27` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x001B` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `ENABLE_REMOTE` | `904` | `0..0` | `[0, 0, 0, 0]` | `0x50` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op (returns success) |
| `c3` | `ENABLE_TRIGGER_SPECIAL` | `905` | `0..0` | `[0, 0, 0, 0]` | `0x50` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op (returns success) |
| `c3` | `ERASE_FLASH_FULL` | `182` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00B6` | none (4 B) | 2 B | `%` only | Never | No-arg cmd |
| `c3` | `ERASE_CONFIGURATION_ALL` | `271` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x010F` | none (4 B) | 2 B | `%` only | Never | No-arg cmd |
| `c3` | `DISABLE_HV` | `12` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x000C` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_PUR` | `298` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x012A` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_BLRESTORE_AUTOMATIC` | `10` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x000A` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_GAIN_STABILIZATION` | `11` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x000B` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_GATE_ROUTE` | `184` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00B8` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_ZERO_STABILIZATION` | `18` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0012` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_OPTIMIZE_NEEDED` | `13` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x000D` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_OVERFLOW_PRESET` | `180` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00B4` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_PZADJUST_AUTOMATIC` | `14` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x000E` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_PZADJUST_NEEDED` | `15` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x000F` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_THRESHOLD_SAMPLE` | `16` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0010` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_THRESHOLD_AUTOMATIC` | `17` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0011` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `DISABLE_REMOTE` | `902` | `0..0` | `[0, 0, 0, 0]` | `0x50` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op (returns success) |
| `c3` | `DISABLE_TRIGGER_SPECIAL` | `903` | `0..0` | `[0, 0, 0, 0]` | `0x50` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op (returns success) |
| `c3` | `LIST_HV` | `911` | `0..0` | `[0, 0, 0, 0]` | `0x56` | `0x0106` | none (4 B) | 6 B (`u32_be`) | `HV 0 1500/5000 ...\n` | Idempotent | `SHOW_NAI!=0 => 1500`, `==0 => 5000` |
| `c3` | `LIST_GATE` | `938` | `0..0` | `[0, 0, 0, 0]` | `0x68` | local | — | — | `GATE Off Coincidence Anticoincidence Inhibit\n` | Idempotent | Static list string |
| `c3` | `LIST_CORRECTION_FLATTOP` | `907` | `0..0` | `[0, 0, 0, 0]` | `0x52` | local | — | — | `CORR_FLAT -1.0 0.992 0 255\n` | Idempotent | Static list string |
| `c3` | `LIST_BLRESTORE` | `906` | `0..0` | `[0, 0, 0, 0]` | `0x51` | local | — | — | `BLRE 10.0 100.0 10 100\n` | Idempotent | Static list string |
| `c3` | `LIST_GAIN_FINE` | `910` | `0..0` | `[0, 0, 0, 0]` | `0x55` | local | — | — | `GAIN_FINE %.2f 1.0 %d 196607\n` | Idempotent | Uses configured `min_gain` (default 88437) |
| `c3` | `LIST_GAIN_COARSE` | `908` | `0..0` | `[0, 0, 0, 0]` | `0x53` | local | — | — | `GAIN_COAR 1 2 4 8 16 32\n` | Idempotent | Static list string |
| `c3` | `LIST_GAIN_CONVERSION` | `909` | `0..0` | `[0, 0, 0, 0]` | `0x54` | `0x00F6` (non-LF) | none (4 B) | 6 B (`u32_be`) | `GAIN_CONV ...\n` | Idempotent | LF: `512 1024 2048`; Dart: `+4096 8192 16384 [32768]` |
| `c3` | `LIST_SHAPING_CUSP` | `913` | `0..0` | `[0, 0, 0, 0]` | `0x58` | local | — | — | `SHAP_CUSP 1.0 1.0 10 10\n` | Idempotent | Static list string |
| `c3` | `LIST_SHAPING_FLATTOP` | `914` | `0..0` | `[0, 0, 0, 0]` | `0x59` | local | — | — | `SHAP_FLAT 0.3 2.4 3 24\n` | Idempotent | Static list string |
| `c3` | `LIST_SHAPING_RISETIME` | `915` | `0..0` | `[0, 0, 0, 0]` | `0x5A` | local | — | — | `SHAP_RISE 0.8 23.0 4 115\n` | Idempotent | Static list string |
| `c3` | `LIST_SHUTDOWN` | `916` | `0..0` | `[0, 0, 0, 0]` | `0x5B` | `0x0394` (916) | none (4 B) | 34 B (32 B str) | raw str | Idempotent | Remote query, NOT local |
| `c3` | `LIST_TRIGGER_SAMPLE` | `917` | `0..0` | `[0, 0, 0, 0]` | `0x5C` | local | — | — | `TRIG_SAMP LLD PKD Random Gate\n` | Idempotent | Static list string |
| `c3` | `LIST_ROI_SAMPLE` | `912` | `0..0` | `[0, 0, 0, 0]` | `0x57` | local | — | — | `ROI_SAMP PUR BLN ...\n` | Idempotent | Static list string |
| `c3` | `MOVE` | `32` | `1..1` | `[12, 0, 0, 0]` | `0x04` | `0x0020` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c3` | `START_OPTIMIZE` | `167` | `0..2` | `[13, 13, 0, 0]` | `0x02` | `0x00A7` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `START_FLATTOP_AUTOMATIC` | `166` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00A6` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `STOP_OPTIMIZE` | `170` | `0..0` | `[0, 0, 0, 0]` | `0x33` | `0x00AA`, then `0x00AB` | none (4 B each) | 2 B each | `%` only | WriteOnly | USB sends `STOP_OPTIMIZE` AND `STOP_PZADJUST_AUTO` |
| `c3` | `INITIALIZE_GAIN_STABILIZATION` | `30` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x001E` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `INITIALIZE_ZERO_STABILIZATION` | `31` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x001F` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `WRITE` | `174` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c3` | `WRITE_CONFIGURATION` | `268` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x010C` | none (4 B) | 2 B | `%` only | Never | No-arg cmd |
| `c3` | `READ` | `35` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c3` | `TEST` | `172` | `1..1` | `[13, 0, 0, 0]` | `0x04` | `0x00AC` | `arg0_be: u32` (8 B) | 2 B | `%` only | Never | Single u32 arg |
| `c3` | `TEST_PZADJUST` | `173` | `1..1` | `[13, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c3` | `TERMINAL` | `934` | `0..0` | `[0, 0, 0, 0]` | `0x50` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op (returns success) |
| `c3` | `INITIALIZE` | `29` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x001D` | none (4 B) | 2 B | `%` only | Never | No-arg cmd |
| `c3` | `RESET` | `37` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0025` | none (4 B) | 2 B | `%` only | Never | No-arg cmd |
| `c3` | `RESET_REMOTE` | `918` | `0..0` | `[0, 0, 0, 0]` | `0x50` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op (returns success) |
| `c3` | `BACKDOOR` | `1` | `1..3` | `[13, 11, 11, 0]` | `0x00` | `0x0001` | u32_be, u32_be (12 B) | 6 B (`u32_be`) | `$G` (16 B) | Never | BACKDOOR |
| `c3` | `OPEN_FILE_FLASH` | `34` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0022` | none (4 B) | 2 B | `%` only | Never | No-arg cmd |
| `c3` | `CLOSE_FILE_FLASH` | `9` | `0..1` | `[12, 0, 0, 0]` | `0x04` | `0x0009` | `arg0_be: u32` (8 B) | 2 B | `%` only | Never | Single u32 arg |
| `c3` | `WRITE_FILE_FLASH` | `176` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c3` | `READ_FILE_FLASH` | `178` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c3` | `ERASE_FILE_FLASH` | `179` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c3` | `VERIFY_SHAPING_RISETIME` | `937` | `1..2` | `[23, 24, 0, 0]` | `0x67` | local | — | — | `SHAP_RISE %015.8g\n` | Idempotent | Step `0.1` in `0.8..=23.0` (note: SET uses 0.2) |
| `c3` | `VERIFY_SHAPING_FLATTOP` | `936` | `1..2` | `[23, 24, 0, 0]` | `0x66` | local | — | — | `SHAP_FLAT %015.8g\n` | Idempotent | Step `0.1` in `0.3..=2.4` |
| `c3` | `VERIFY_CORRECTION_FLATTOP` | `935` | `1..2` | `[23, 24, 0, 0]` | `0x65` | local | — | — | `CORR_FLAT %015.8g\n` | Idempotent | Step `1/128` in `-1.0..=127/128` |
| `c3` | `CLEAR_NUCLIDE` | `202` | `1..1` | `[26, 0, 0, 0]` | `0x04` | `0x00CA` | `arg0_be: u32` (8 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c3` | `CLEAR_NUCLIDE_ALL` | `208` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00D0` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `CLEAR_SPECTRUM_ALL` | `221` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00DD` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `WRITE_SPECTRUM` | `223` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00DF` | none (4 B) | 2 B | `%` only | WriteOnly | No-arg cmd |
| `c3` | `CLEAR_MDA_PRESET` | `227` | `0..1` | `[29, 0, 0, 0]` | `0x40` | `0x00E3` | `peak_be: u32` (8 B) | 2 B | `%` only | WriteOnly | 0 args defaults `peak = 20` (`0x14`) |
| `c3` | `READ_CONFIGURATION` | `267` | `1..1` | `[13, 0, 0, 0]` | `0x04` | `0x010B` | `arg0_be: u32` (8 B) | 2 B | `%` only | Never | Single u32 arg |
| `c3` | `ERASE_CONFIGURATION` | `270` | `1..1` | `[13, 0, 0, 0]` | `0x04` | `0x010E` | `arg0_be: u32` (8 B) | 2 B | `%` only | Never | Single u32 arg |
| `c3` | `EEPROM` | `177` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |

## 9. Complete RS-232 Command Table (All 311 Entries)

`c1` (SET): **89** entries | `c2` (SHOW): **128** entries | `c3` (other): **94** entries | Total: **311** (310 unique names; `SHOW_NUCLIDE` duplicated at `c2[92]`/`c2[94]`; `SHOW_ACTIVE`/`SHOW_ACTIVE_DEVICES` alias `93`).

| Table | Command | `cmd_id` | Args | `mm` | Case | Opcode | TX Payload | RX Payload | Return | Retry | Notes |
|---|---|---:|---|---|---|---:|---|---|---|---|---|
| `c1` | `SET_DEVICE` | `919` | `1..1` | `[1, 0, 0, 0]` | `0x64` | `0x0070` | none (10 B) | 6 B (`u32_be`) | `%` only | WriteOnly | Resets local window |
| `c1` | `SET_SEGMENT` | `922` | `1..1` | `[1, 0, 0, 0]` | `0x64` | `0x0070` | none (10 B) | 6 B (`u32_be`) | `%` only | WriteOnly | Resets local window |
| `c1` | `SET_PZADJUST` | `70` | `1..1` | `[7, 0, 0, 0]` | `0x04` | `0x0046` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_LIVE` | `62` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x003E` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_TRUE` | `86` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x0056` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_BLRESTORE` | `39` | `1..1` | `[22, 0, 0, 0]` | `0x06` | `0x0027` | `blr_raw_be: u32` (14 B) | 2 B | `%` only | WriteOnly | `10..=100` step 1; `(1-exp(-0.1/v))*2048+0.5` |
| `c1` | `SET_DELAY_COLLECTION` | `48` | `1..1` | `[23, 0, 0, 0]` | `0x0A` | `0x0030` | `idx_be: u32` (14 B) | 2 B | `%` only | WriteOnly | `0.25..=1.6` step `0.05` (differs from USB!) |
| `c1` | `SET_SHAPING_CUSP` | `923` | `1..1` | `[23, 0, 0, 0]` | `0x57` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op |
| `c1` | `SET_SHAPING_FLATTOP` | `74` | `1..1` | `[23, 0, 0, 0]` | `0x0F` | `0x004A` | `(idx+3)_be: u32` (14 B) | 2 B | `%` only | WriteOnly | `0.3..=2.4` step `0.1`; sends `idx+3` |
| `c1` | `SET_SHAPING_RISETIME` | `75` | `1..1` | `[23, 0, 0, 0]` | `0x10` | `0x004B` | `(idx+4)_be: u32` (14 B) | 2 B | `%` only | WriteOnly | `0.8..=23.0` step `0.2`; sends `idx+4` |
| `c1` | `SET_DELAY_SAMPLE` | `49` | `1..1` | `[12, 0, 0, 0]` | `0x04` | `0x0031` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_THRESHOLD_SAMPLE` | `82` | `1..1` | `[23, 0, 0, 0]` | `0x12` | `0x0052` | `raw_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Same as USB `case 0x13` |
| `c1` | `SET_THRESHOLD_POSITIVE` | `81` | `1..1` | `[14, 0, 0, 0]` | `0x04` | `0x0051` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_THRESHOLD_NEGATIVE` | `80` | `1..1` | `[20, 0, 0, 0]` | `0x0B` | `0x0050` | `(arg0 as i32)_be` (14 B) | 2 B | `%` only | WriteOnly | Does NOT negate (differs from USB!) |
| `c1` | `SET_ROI_SAMPLE` | `73` | `1..1` | `[15, 0, 0, 0]` | `0x04` | `0x0049` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_DATE_START` | `46` | `3..3` | `[4, 2, 6, 0]` | `0x00` | `0x002E` | `a0_be, a1_be, a2_be` (22 B) | 2 B | `%` only | WriteOnly | 3 u32 BE args (incl. `BACKDOOR`) |
| `c1` | `SET_TIME_START` | `84` | `3..3` | `[3, 5, 5, 0]` | `0x00` | `0x0054` | `a0_be, a1_be, a2_be` (22 B) | 2 B | `%` only | WriteOnly | 3 u32 BE args (incl. `BACKDOOR`) |
| `c1` | `SET_LIVE_PRESET` | `63` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x003F` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_TRUE_PRESET` | `87` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x0057` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_INTEGRAL_PRESET` | `60` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x003C` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_PEAK_PRESET` | `69` | `1..1` | `[10, 0, 0, 0]` | `0x04` | `0x0045` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_GAIN_CHANNEL` | `51` | `1..1` | `[8, 0, 0, 0]` | `0x04` | `0x0033` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_GAIN_PRESET` | `57` | `1..1` | `[10, 0, 0, 0]` | `0x04` | `0x0039` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_GAIN_WIDTH` | `58` | `1..1` | `[9, 0, 0, 0]` | `0x04` | `0x003A` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_GAIN_ADJUSTMENT` | `50` | `1..1` | `[21, 0, 0, 0]` | `0x0B` | `0x0032` | `(arg0 as i32)_be` (14 B) | 2 B | `%` only | WriteOnly | Does NOT negate (differs from USB!) |
| `c1` | `SET_GAIN_NEGATIVE` | `55` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0037` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c1` | `SET_GAIN_POSITIVE` | `56` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0038` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c1` | `SET_ZERO_CHANNEL` | `90` | `1..1` | `[8, 0, 0, 0]` | `0x04` | `0x005A` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_ZERO_PRESET` | `91` | `1..1` | `[10, 0, 0, 0]` | `0x04` | `0x005B` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_ZERO_WIDTH` | `92` | `1..1` | `[9, 0, 0, 0]` | `0x04` | `0x005C` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_ZERO_ADJUSTMENT` | `89` | `1..1` | `[21, 0, 0, 0]` | `0x0B` | `0x0059` | `(arg0 as i32)_be` (14 B) | 2 B | `%` only | WriteOnly | Does NOT negate (differs from USB!) |
| `c1` | `SET_WINDOW` | `924` | `0..2` | `[8, 9, 0, 0]` | `0x65` | `0x0070` (0 args) / local | none (10 B) if 0 args | 6 B if 0 args | `%` only | WriteOnly | 2 args validates `len>0 && start+len<=32768` |
| `c1` | `SET_ROI` | `72` | `2..2` | `[8, 9, 0, 0]` | `0x0E` | `0x0048` | `a0_be, a1_be` (18 B) | 2 B | `%` only | WriteOnly | 2 u32 BE args |
| `c1` | `SET_GAIN_COARSE` | `52` | `1..1` | `[16, 0, 0, 0]` | `0x04` | `0x0034` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_LLDISCRIMINATOR` | `64` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x0040` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_ULDISCRIMINATOR` | `88` | `1..1` | `[11, 0, 0, 0]` | `0x04` | `0x0058` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_GAIN_FINE` | `54` | `1..1` | `[23, 0, 0, 0]` | `0x0C` | `0x0036` | `raw_be: u32` (14 B) | 2 B | `%` only | WriteOnly | `0..=196607/196608`; clamps min to `0` (not `min_gain`) |
| `c1` | `SET_MODE_PHA` | `66` | `0..0` | `[0, 0, 0, 0]` | `0x0D` | `0x0003`, then `0x0042` | none (10 B each) | 2 B each | `%` only | WriteOnly | Pre-sends `CLEAR_ALL` (`0x0003`) first |
| `c1` | `SET_MODE_SAMPLE` | `68` | `0..0` | `[0, 0, 0, 0]` | `0x0D` | `0x0003`, then `0x0044` | none (10 B each) | 2 B each | `%` only | WriteOnly | Pre-sends `CLEAR_ALL` (`0x0003`) first |
| `c1` | `SET_GAIN_CONVERSION` | `53` | `1..1` | `[9, 0, 0, 0]` | `0x04` | `0x0035` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_RADIX_BINARY` | `921` | `0..0` | `[0, 0, 0, 0]` | `0x57` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op |
| `c1` | `SET_MARKER` | `65` | `1..1` | `[8, 0, 0, 0]` | `0x04` | `0x0041` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_DATA` | `43` | `1..3` | `[10, 9, 10, 0]` | `0x08` | `0x002B` | `start_be, len_be, val_be` (22 B) | 2 B | `%` only | WriteOnly | 1 arg = window+val; 3 args = explicit |
| `c1` | `SET_DATE` | `45` | `3..3` | `[4, 2, 6, 0]` | `0x00` | `0x002D` | `a0_be, a1_be, a2_be` (22 B) | 2 B | `%` only | WriteOnly | 3 u32 BE args (incl. `BACKDOOR`) |
| `c1` | `SET_TIME` | `83` | `3..3` | `[3, 5, 5, 0]` | `0x00` | `0x0053` | `a0_be, a1_be, a2_be` (22 B) | 2 B | `%` only | WriteOnly | 3 u32 BE args (incl. `BACKDOOR`) |
| `c1` | `SET_PZADJUST_DELAY` | `71` | `1..1` | `[12, 0, 0, 0]` | `0x04` | `0x0047` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_DEBUG` | `47` | `1..1` | `[13, 0, 0, 0]` | `0x04` | `0x002F` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_LENGTH_SAMPLE` | `61` | `1..1` | `[19, 0, 0, 0]` | `0x04` | `0x003D` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_TRIGGER_SAMPLE` | `85` | `1..1` | `[17, 0, 0, 0]` | `0x04` | `0x0055` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_CORRECTION_FLATTOP` | `41` | `1..1` | `[23, 0, 0, 0]` | `0x07` | `0x0029` | `idx_be: u32` (14 B) | 2 B | `%` only | WriteOnly | `-1.0..=127/128` step `1/128` |
| `c1` | `SET_CORRECTION_ALL` | `40` | `1..1` | `[23, 0, 0, 0]` | `0x07` | `0x0028` | `idx_be: u32` (14 B) | 2 B | `%` only | WriteOnly | `-1.0..=127/128` step `1/128` |
| `c1` | `SET_CONFIGURATION_UART` | `42` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c1` | `SET_HV` | `59` | `1..1` | `[18, 0, 0, 0]` | `0x04` | `0x003B` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_SHUTDOWN_ORTEC` | `77` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x004D` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c1` | `SET_SHUTDOWN_TTL` | `78` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x004E` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c1` | `SET_SHUTDOWN` | `76` | `1..1` | `[12, 0, 0, 0]` | `0x04` | `0x004C` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_GATE` | `938` | `1..1` | `[12, 0, 0, 0]` | `0x6F` | `0x00EF/F0/F1/0122` | none (10 B) | 2 B | `%` only | WriteOnly | 0=>239, 1=>240, 2=>241, 3=>290 (else 239) |
| `c1` | `SET_SNUM` | `79` | `0..0` | `[0, 0, 0, 0]` | `0x11` | `0x004F` | `s0\0` (10+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_MODE_TEST` | `67` | `1..1` | `[13, 0, 0, 0]` | `0x04` | `0x0043` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_DATA_APPLICATION` | `44` | `0..0` | `[0, 0, 0, 0]` | `0x09` | `0x002C` | `s0\0 s1\0` (10+len0+len1+2 B) | 2 B | `%` only | WriteOnly | 2 NUL-terminated C strings |
| `c1` | `SET_FRONTEND_BYPASS` | `188` | `1..1` | `[13, 0, 0, 0]` | `0x04` | `0x00BC` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_DISPLAY` | `920` | `1..1` | `[13, 0, 0, 0]` | `0x57` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op |
| `c1` | `SET_NUCLIDE_COEF` | `198` | `2..2` | `[23, 26, 0, 0]` | `0x3A` | `0x00C6` | `f32_be, arg1_be` (18 B) | 2 B | `%` only | WriteOnly | Nuclide coeff (float, idx) |
| `c1` | `SET_ROI_NUCLIDE` | `199` | `3..3` | `[8, 9, 26, 0]` | `0x00` | `0x00C7` | `a0_be, a1_be, a2_be` (22 B) | 2 B | `%` only | WriteOnly | 3 u32 BE args (incl. `BACKDOOR`) |
| `c1` | `SET_NUCLIDE_DESC` | `205` | `1..1` | `[26, 0, 0, 0]` | `0x3E` | `0x00CD` | `arg0_be, s0\0` (14+len0+1 B) | 2 B | `%` only | WriteOnly | u32 idx + NUL-terminated C string |
| `c1` | `SET_NUCLIDE_UNITS` | `203` | `0..0` | `[0, 0, 0, 0]` | `0x39` | `0x00CB` | `s0\0` (10+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_CONFIGURATION_LABEL` | `273` | `0..0` | `[0, 0, 0, 0]` | `0x39` | `0x0111` | `s0\0` (10+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_TCCOMP` | `218` | `2..2` | `[17, 13, 0, 0]` | `0x0E` | `0x00DA` | `a0_be, a1_be` (18 B) | 2 B | `%` only | WriteOnly | 2 u32 BE args |
| `c1` | `SET_ID` | `197` | `0..0` | `[0, 0, 0, 0]` | `0x39` | `0x00C5` | `s0\0` (10+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_MDA_PRESET` | `226` | `1..2` | `[23, 29, 0, 0]` | `0x42` | `0x00E2` | `f32_be, peak_be` (18 B) | 2 B | `%` only | WriteOnly | 1 arg defaults `peak = 20` |
| `c1` | `SET_MDA_COEF` | `228` | `3..3` | `[23, 23, 23, 0]` | `0x44` | `0x00E4` | `a_f32, b_f32, c_f32` (22 B) | 2 B | `%` only | WriteOnly | 3 f32 BE |
| `c1` | `SET_ROI_MDA` | `231` | `2..3` | `[8, 9, 29, 0]` | `0x47` | `0x00E7` | `start_be, len_be, peak_be` (22 B) | 2 B | `%` only | WriteOnly | 2 args defaults `peak = 0` |
| `c1` | `SET_UNCERT_PRESET` | `234` | `1..1` | `[30, 0, 0, 0]` | `0x4A` | `0x00EA` | `val_f32_be` (14 B) | 2 B | `%` only | WriteOnly | Single f32 BE |
| `c1` | `SET_ROI_UNCERT` | `236` | `2..2` | `[8, 9, 0, 0]` | `0x0E` | `0x00EC` | `a0_be, a1_be` (18 B) | 2 B | `%` only | WriteOnly | 2 u32 BE args |
| `c1` | `SET_GATE_OFF` | `239` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00EF` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c1` | `SET_GATE_INHIBIT` | `290` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0122` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c1` | `SET_GATE_COIN` | `240` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00F0` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c1` | `SET_GATE_ANTI` | `241` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00F1` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c1` | `SET_SHUTDOWN_SMART` | `214` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00D6` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c1` | `SET_HV_RECOMMEND` | `243` | `0..0` | `[0, 0, 0, 0]` | `0x39` | `0x00F3` | `s0\0` (10+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_DETECTOR_SNUM` | `212` | `0..0` | `[0, 0, 0, 0]` | `0x39` | `0x00D4` | `s0\0` (10+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_DETECTOR_MODEL` | `247` | `0..0` | `[0, 0, 0, 0]` | `0x39` | `0x00F7` | `s0\0` (10+len0+1 B) | 2 B | `%` only | WriteOnly | 1 NUL-terminated C string |
| `c1` | `SET_CGAIN_SPECIAL` | `245` | `1..1` | `[27, 0, 0, 0]` | `0x04` | `0x00F5` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_HV_POLARITY` | `244` | `1..1` | `[27, 0, 0, 0]` | `0x04` | `0x00F4` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_SHUTDOWN_TEMPERATURE` | `249` | `1..1` | `[23, 0, 0, 0]` | `0x4E` | `0x00F9` | `val_f32_be` (14 B) | 2 B | `%` only | WriteOnly | Single f32 BE |
| `c1` | `SET_DETECTOR_CMD` | `253` | `0..0` | `[0, 0, 0, 0]` | `0x39` | `0x00FD` | `s0\0` (10+len0+1 B) | 2 B | `%` only | Never | 1 NUL-terminated C string |
| `c1` | `SET_PEAK_ALIGNMENT` | `256` | `1..1` | `[33, 0, 0, 0]` | `0x04` | `0x0100` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_RS232_SPECIAL` | `258` | `1..1` | `[27, 0, 0, 0]` | `0x04` | `0x0102` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c1` | `SET_CONFIGURATION_SPECIAL` | `263` | `1..1` | `[27, 0, 0, 0]` | `0x04` | `0x0107` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c2` | `SHOW_DETECTOR_VERSION` | `265` | `0..0` | `[0, 0, 0, 0]` | `0x53` | `0x0109` | `arg0_be: u32` (14 B, default `0`) | 34 B (32 B str) | `$F` | Idempotent | Query 32 B str (`arg0` defaults to `0`) |
| `c2` | `SHOW_LIVE` | `125` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x007D` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_TRUE` | `154` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x009A` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_STATUS` | `147` | `0..0` | `[0, 0, 0, 0]` | `0x2E` | `0x0093` | none (10 B) | 18 B (`u32_be` x4) | `$M` (36 B) | Idempotent | `live, true, active, hw_status` |
| `c2` | `SHOW_DEVICE` | `925` | `0..0` | `[0, 0, 0, 0]` | `0x66` | local | — | — | `$A001246\n` | Idempotent | Hardcoded literal `"$A001246\n"` (`Format8(1)`) |
| `c2` | `SHOW_BLRESTORE_AUTOMATIC` | `95` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x005F` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_BLRESTORE` | `96` | `0..0` | `[0, 0, 0, 0]` | `0x15` | `0x0060` | none (10 B) | 6 B (`u32_be`) | `BLRE %015.8g\n` | Idempotent | `floor(0.1/(-ln(1-raw/2048))+0.5)` |
| `c2` | `SHOW_SEGMENT` | `929` | `0..0` | `[0, 0, 0, 0]` | `0x66` | local | — | — | `$A001246\n` | Idempotent | Hardcoded literal `"$A001246\n"` (`Format8(1)`) |
| `c2` | `SHOW_ACTIVE` | `93` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x005D` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_ACTIVE_DEVICES` | `93` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x005D` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_HV` | `118` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x0076` | none (10 B) | 10 B (`u32_be` x2) | `$D` | Idempotent | 2 u32 BE -> Format16x2 |
| `c2` | `SHOW_HV_ACTUAL` | `119` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x0077` | none (10 B) | 10 B (`u32_be` x2) | `$D` | Idempotent | 2 u32 BE -> Format16x2 |
| `c2` | `SHOW_HV_TARGET` | `120` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x0078` | none (10 B) | 10 B (`u32_be` x2) | `$D` | Idempotent | 2 u32 BE -> Format16x2 |
| `c2` | `SHOW_GAIN_POLARITY` | `114` | `0..0` | `[0, 0, 0, 0]` | `0x21` | `0x0072` | none (10 B) | 6 B (`u32_be`) | `$FPOS\n`/`$FNEG\n` | Idempotent | `0 => NEG`, else `POS` |
| `c2` | `SHOW_SHUTDOWN_ACTUAL` | `145` | `0..0` | `[0, 0, 0, 0]` | `0x2C` | `0x0091` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_SHUTDOWN` | `144` | `0..0` | `[0, 0, 0, 0]` | `0x2B` | `0x0090` | none (10 B) | 6 B (`u32_be`) | `$F` | Idempotent | `0:0TTL 1:1ORT 2:2SMA` |
| `c2` | `SHOW_CRM` | `102` | `0..0` | `[0, 0, 0, 0]` | `0x1A` | `0x0066` | none (10 B) | 6 B (`i32_be`) | `CRM %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_GAIN_STABILIZATION` | `116` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x0074` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_GATE_ROUTE` | `185` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x00B9` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_ZERO_STABILIZATION` | `163` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x00A3` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_LIVE_PRESET` | `127` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x007F` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_LIVE_REMAINING` | `128` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x0080` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_TRIGGER_SAMPLE` | `186` | `0..0` | `[0, 0, 0, 0]` | `0x34` | `0x00BA` | none (10 B) | 6 B (`u32_be`) | `$F` | Idempotent | `0:0LLD 1:1PKD 2:2RANDOM 3:3GATE *:????` |
| `c2` | `SHOW_TRUE_PRESET` | `155` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x009B` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_TRUE_REMAINING` | `156` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x009C` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_DATE_START` | `105` | `0..0` | `[0, 0, 0, 0]` | `0x1C` | `0x0069` | none (10 B) | 14 B (`u32_be` x3) | `$N` | Idempotent | 3 u32 BE -> FormatDT |
| `c2` | `SHOW_TIME_START` | `153` | `0..0` | `[0, 0, 0, 0]` | `0x1C` | `0x0099` | none (10 B) | 14 B (`u32_be` x3) | `$N` | Idempotent | 3 u32 BE -> FormatDT |
| `c2` | `SHOW_INTEGRAL` | `121` | `0..2` | `[8, 9, 0, 0]` | `0x24` | `0x0079` | `start_be, len_be` (18 B) | 6 B (`u32_be`) | `$G` | Idempotent | 0 args queries `0x70` first |
| `c2` | `SHOW_INTEGRAL_PRESET` | `122` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x007A` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_INTEGRAL_REMAINING` | `123` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x007B` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_PEAK` | `134` | `0..2` | `[8, 9, 0, 0]` | `0x26` | `0x0086` | `start_be, len_be` (18 B) | 6 B (`u32_be`) | `$G` | Idempotent | 0 args queries `0x70` first; `Format32` |
| `c2` | `SHOW_PEAK_CHANNEL` | `135` | `0..2` | `[8, 9, 0, 0]` | `0x27` | `0x0087` | `start_be, len_be` (18 B) | 6 B (`u32_be`) | `$C` | Idempotent | 0 args queries `0x70` first |
| `c2` | `SHOW_PEAK_PRESET` | `136` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x0088` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_WINDOW` | `932` | `0..0` | `[0, 0, 0, 0]` | `0x6B` | local | — | — | `$D` | Idempotent | Local window |
| `c2` | `SHOW_VERSION` | `158` | `0..0` | `[0, 0, 0, 0]` | `0x18` | `0x009E` | none (10 B) | 34 B (32 B str) | `$F` | Idempotent | Query str (32 B max vs USB 128 B) |
| `c2` | `SHOW_CONFIGURATION_LABEL` | `272` | `0..0` | `[0, 0, 0, 0]` | `0x18` | `0x0110` | none (10 B) | 34 B (32 B str) | `$F` | Idempotent | Query str (32 B max vs USB 128 B) |
| `c2` | `SHOW_CONFIGURATION` | `97` | `0..0` | `[0, 0, 0, 0]` | `0x16` | `0x0061` | none (10 B) | 98 B (96 B str) | `$J` + cs | Idempotent | No u32 arg (differs from USB `case 0x17`); see §6.2 checksum quirk |
| `c2` | `SHOW_CONFIGURATION_UART` | `99` | `0..0` | `[0, 0, 0, 0]` | `0x18` | `0x0063` | none (10 B) | 34 B (32 B str) | `$F` | Idempotent | Query str (32 B max vs USB 128 B) |
| `c2` | `SHOW_GAIN_CONVERSION` | `112` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x0070` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_GAIN_PRESET` | `115` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x0073` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_GAIN_CHANNEL` | `110` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x006E` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_GAIN_WIDTH` | `117` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x0075` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_GAIN_ADJUSTMENT` | `109` | `0..0` | `[0, 0, 0, 0]` | `0x1F` | `0x006D` | none (10 B) | 6 B (`i32_be`) | `GAIN_ADJ %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_ZERO_PRESET` | `162` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x00A2` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_ZERO_CHANNEL` | `161` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x00A1` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_ZERO_WIDTH` | `164` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x00A4` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_ZERO_ADJUSTMENT` | `160` | `0..0` | `[0, 0, 0, 0]` | `0x33` | `0x00A0` | none (10 B) | 6 B (`i32_be`) | `ZERO_ADJ %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_NEXT` | `133` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x0085` | none (10 B) | 10 B (`u32_be` x2) | `$D` | Idempotent | 2 u32 BE -> Format16x2 |
| `c2` | `SHOW_ROI` | `140` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x008C` | none (10 B) | 10 B (`u32_be` x2) | `$D` | Idempotent | 2 u32 BE -> Format16x2 |
| `c2` | `SHOW_DELAY_COLLECTION` | `107` | `0..0` | `[0, 0, 0, 0]` | `0x1E` | `0x006B` | none (10 B) | 6 B (`u32_be`) | `DEL_COLL %015.8g\n` | Idempotent | `raw * 0.05` (differs from USB `0.1`!) |
| `c2` | `SHOW_GAIN_COARSE` | `111` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x006F` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_GAIN_FINE` | `113` | `0..0` | `[0, 0, 0, 0]` | `0x20` | `0x0071` | none (10 B) | 6 B (`u32_be`) | `GAIN_FINE %015.8g\n` | Idempotent | `raw * (1/196608)` |
| `c2` | `SHOW_LLDISCRIMINATOR` | `129` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x0081` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_ULDISCRIMINATOR` | `157` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x009D` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_PZADJUST` | `137` | `0..0` | `[0, 0, 0, 0]` | `0x28` | `0x0089` | none (10 B) | 10 B (`u32_be` x2) | `PZ_ENA`/`PZ_DISA` + `w1` | Idempotent | `w0==0 => PZ_DISA`, else `PZ_ENA` |
| `c2` | `SHOW_PZADJUST_AUTOMATIC` | `138` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x008A` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_SHAPING_CUSP` | `930` | `0..0` | `[0, 0, 0, 0]` | `0x6A` | local | — | — | `SHAP_CUSP 0000000000001.0\n` | Idempotent | Hardcoded `1.0` |
| `c2` | `SHOW_SHAPING_FLATTOP` | `142` | `0..0` | `[0, 0, 0, 0]` | `0x29` | `0x008E` | none (10 B) | 6 B (`u32_be`) | `SHAP_FLAT %015.8g\n` | Idempotent | `raw * 0.1` |
| `c2` | `SHOW_SHAPING_RISETIME` | `143` | `0..0` | `[0, 0, 0, 0]` | `0x2A` | `0x008F` | none (10 B) | 6 B (`u32_be`) | `SHAP_RISE %015.8g\n` | Idempotent | `raw * 0.2` |
| `c2` | `SHOW_THRESHOLD_POSITIVE` | `150` | `0..0` | `[0, 0, 0, 0]` | `0x30` | `0x0096` | none (10 B) | 6 B (`i32_be`) | `THR_POS %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_THRESHOLD_NEGATIVE` | `149` | `0..0` | `[0, 0, 0, 0]` | `0x2F` | `0x0095` | none (10 B) | 6 B (`i32_be`) | `THR_NEG %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_THRESHOLD_AUTOMATIC` | `148` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x0094` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_THRESHOLD_SAMPLE` | `151` | `0..0` | `[0, 0, 0, 0]` | `0x31` | `0x0097` | none (10 B) | 10 B (`u32_be` x2) | `THR_ENA`/`THR_DIS` + `w1` | Idempotent | `w0==0 => THR_DIS`, else `THR_ENA` |
| `c2` | `SHOW_DELAY_SAMPLE` | `108` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x006C` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_CORRECTION_FLATTOP` | `100` | `0..0` | `[0, 0, 0, 0]` | `0x19` | `0x0064` | none (10 B) | 6 B (`i32_be`) | `CORR_FLAT %015.8g\n` | Idempotent | `raw as i32 * (1/128)` |
| `c2` | `SHOW_CORRECTION_ALL` | `101` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0065` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c2` | `SHOW_ROI_SAMPLE` | `141` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x008D` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_LIVE_ADJUSTMENT` | `126` | `0..0` | `[0, 0, 0, 0]` | `0x1D` | `0x007E` | none (10 B) | 6 B (`u32_be`) | `$A` | Idempotent | Query u32 -> Format8 |
| `c2` | `SHOW_REMOTE` | `928` | `0..0` | `[0, 0, 0, 0]` | `0x69` | local | — | — | `$IF\n` | Idempotent | Hardcoded `false` |
| `c2` | `SHOW_OVERFLOW_PRESET` | `181` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x00B5` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_DATA_APPLICATION` | `103` | `0..0` | `[0, 0, 0, 0]` | `0x1B` | `0x0067` | `s0\0` (10+len0+1 B) | 128 B (126 B str) | `$F` | Idempotent | Query str with key (126 B vs USB 180 B) |
| `c2` | `SHOW_FEATURES` | `926` | `0..0` | `[0, 0, 0, 0]` | `0x67` | local | — | — | `FEATURES` u32x4 | Idempotent | Hardcoded with `MIOFEAT_DOWNLOAD` set |
| `c2` | `SHOW_DATE` | `104` | `0..0` | `[0, 0, 0, 0]` | `0x1C` | `0x0068` | none (10 B) | 14 B (`u32_be` x3) | `$N` | Idempotent | 3 u32 BE -> FormatDT |
| `c2` | `SHOW_TIME` | `152` | `0..0` | `[0, 0, 0, 0]` | `0x1C` | `0x0098` | none (10 B) | 14 B (`u32_be` x3) | `$N` | Idempotent | 3 u32 BE -> FormatDT |
| `c2` | `SHOW_MARKER` | `130` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c2` | `SHOW_MODE` | `131` | `0..0` | `[0, 0, 0, 0]` | `0x25` | `0x0083` | none (10 B) | 6 B (`u32_be`) | `$FPHA`/`$FSAM`/`$FBAD` | Idempotent | `0:PHA 1:SAM *:BAD` |
| `c2` | `SHOW_LENGTH_SAMPLE` | `124` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x007C` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_PZADJUST_DELAY` | `139` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x008B` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_CONFIGURATION_MASK` | `98` | `0..0` | `[0, 0, 0, 0]` | `0x17` | local | — | — | `CONF_MASK` u32x2 | Idempotent | `(0x7FFFFFFF, 0x80000000)` |
| `c2` | `SHOW_SNUM` | `146` | `0..0` | `[0, 0, 0, 0]` | `0x2D` | `0x0092` | none (10 B) | 10 B (8 B str) | `$F` | Idempotent | Remote serial query (USB is local) |
| `c2` | `SHOW_RADIX` | `927` | `0..0` | `[0, 0, 0, 0]` | `0x68` | local | — | — | `$FBIN\n` | Idempotent | Hardcoded `BIN` |
| `c2` | `SHOW_DEBUG` | `106` | `0..0` | `[0, 0, 0, 0]` | `0x1D` | `0x006A` | none (10 B) | 6 B (`u32_be`) | `$A` | Idempotent | Query u32 -> Format8 |
| `c2` | `SHOW_ADC_CONVERSION` | `94` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x005E` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_MODE_TEST` | `132` | `0..0` | `[0, 0, 0, 0]` | `0x1D` | `0x0084` | none (10 B) | 6 B (`u32_be`) | `$A` | Idempotent | Query u32 -> Format8 |
| `c2` | `SHOW_VERSION_LOGIC` | `159` | `0..0` | `[0, 0, 0, 0]` | `0x32` | `0x009F` | none (10 B) | 6 B (`i32_be`) | `VERS_LOGI %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_TRIGGER_SPECIAL` | `931` | `0..0` | `[0, 0, 0, 0]` | `0x35` | local | — | — | `$A000245\n` | Idempotent | Hardcoded `0` (`Format8`) |
| `c2` | `SHOW_RATE_ZDT` | `189` | `0..0` | `[0, 0, 0, 0]` | `0x35` | local | — | — | `$A000245\n` | Idempotent | Hardcoded `0` (`Format8`) |
| `c2` | `SHOW_FRONTEND_BYPASS` | `191` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x00BF` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_ZDT` | `192` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x00C0` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_ID` | `196` | `0..0` | `[0, 0, 0, 0]` | `0x18` | `0x00C4` | none (10 B) | 34 B (32 B str) | `$F` | Idempotent | Query str (32 B max vs USB 128 B) |
| `c2` | `SHOW_SPECTRUM_ID` | `251` | `1..1` | `[12, 0, 0, 0]` | `0x50` | `0x00FB` | `arg0_be: u32` (14 B) | 22 B (20 B str) | `$F` | Idempotent | Query 20 B str by index |
| `c2` | `SHOW_ROI_NUCLIDE` | `200` | `1..1` | `[26, 0, 0, 0]` | `0x3B` | `0x00C8` | `arg0_be: u32` (14 B) | 10 B (`u32_be` x2) | `$D` | Idempotent | Nuclide ROI (start, len) |
| `c2` | `SHOW_NUCLIDE` | `201` | `1..1` | `[26, 0, 0, 0]` | `0x3C` | `0x00C9` | `arg0_be: u32` (14 B) | 10 B (`f32_be` x2) | `NUCLIDE` f32x2 | Idempotent | 2 f32 BE (rate, activity) |
| `c2` | `SHOW_NUCLIDE_DESC` | `206` | `1..1` | `[26, 0, 0, 0]` | `0x3F` | `0x00CE` | `arg0_be: u32` (14 B) | 22 B (20 B str) | `$F` | Idempotent | Query 20 B str by index |
| `c2` | `SHOW_NUCLIDE` | `201` | `1..1` | `[26, 0, 0, 0]` | `0x3C` | `0x00C9` | `arg0_be: u32` (14 B) | 10 B (`f32_be` x2) | `NUCLIDE` f32x2 | Idempotent | 2 f32 BE (rate, activity) |
| `c2` | `SHOW_NUCLIDE_COEF` | `207` | `1..1` | `[26, 0, 0, 0]` | `0x40` | `0x00CF` | `arg0_be: u32` (14 B) | 6 B (`f32_be`) | `NUCLIDE_COEF` f32 | Idempotent | 1 f32 BE |
| `c2` | `SHOW_NUCLIDE_UNITS` | `204` | `0..0` | `[0, 0, 0, 0]` | `0x18` | `0x00CC` | none (10 B) | 34 B (32 B str) | `$F` | Idempotent | Query str (32 B max vs USB 128 B) |
| `c2` | `SHOW_TCCOMP` | `219` | `1..1` | `[17, 0, 0, 0]` | `0x41` | `0x00DB` | `arg0_be: u32` (14 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 by index -> Format16 |
| `c2` | `SHOW_SPECTRUM_COUNT` | `220` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x00DC` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_HV_HEALTH` | `210` | `0..0` | `[0, 0, 0, 0]` | `0x13` | `0x00D2` | none (10 B) | 6 B (`u32_be`) | `$C` | Idempotent | Query u32 -> Format16 |
| `c2` | `SHOW_MDA_PRESET` | `229` | `0..1` | `[29, 0, 0, 0]` | `0x45` | `0x00E5` | `peak_be: u32` (14 B) | 6 B (`f32_be`) | `MDA_PRES` f32 | Idempotent | 0 args defaults `peak = 0` |
| `c2` | `SHOW_MDA_COEF` | `230` | `0..0` | `[0, 0, 0, 0]` | `0x46` | `0x00E6` | none (10 B) | 14 B (`f32_be` x3) | `MDA_COEF` f32x3 | Idempotent | 3 f32 BE |
| `c2` | `SHOW_ROI_MDA` | `232` | `0..1` | `[29, 0, 0, 0]` | `0x48` | `0x00E8` | `peak_be: u32` (14 B) | 10 B (`u32_be` x2) | `$D` | Idempotent | 0 args defaults `peak = 0` |
| `c2` | `SHOW_MDA` | `233` | `0..1` | `[29, 0, 0, 0]` | `0x49` | `0x00E9` | `peak_be: u32` (14 B) | 6 B (`f32_be`) | `MDA` f32 | Idempotent | 0 args defaults `peak = 0` |
| `c2` | `SHOW_ROI_UNCERT` | `237` | `0..0` | `[0, 0, 0, 0]` | `0x23` | `0x00ED` | none (10 B) | 10 B (`u32_be` x2) | `$D` | Idempotent | 2 u32 BE -> Format16x2 |
| `c2` | `SHOW_UNCERT` | `238` | `0..0` | `[0, 0, 0, 0]` | `0x4C` | `0x00EE` | none (10 B) | 6 B (`f32_be`) | `UNCE` f32 | Idempotent | 1 f32 BE |
| `c2` | `SHOW_UNCERT_PRESET` | `235` | `0..0` | `[0, 0, 0, 0]` | `0x4B` | `0x00EB` | none (10 B) | 6 B (`f32_be`) | `UNCE_PRES` f32 | Idempotent | 1 f32 BE |
| `c2` | `SHOW_DETECTOR_SNUM` | `213` | `0..0` | `[0, 0, 0, 0]` | `0x18` | `0x00D5` | none (10 B) | 34 B (32 B str) | `$F` | Idempotent | Query str (32 B max vs USB 128 B) |
| `c2` | `SHOW_DETECTOR_MODEL` | `248` | `0..0` | `[0, 0, 0, 0]` | `0x18` | `0x00F8` | none (10 B) | 34 B (32 B str) | `$F` | Idempotent | Query str (32 B max vs USB 128 B) |
| `c2` | `SHOW_HV_RECOMMEND` | `215` | `0..0` | `[0, 0, 0, 0]` | `0x18` | `0x00D7` | none (10 B) | 34 B (32 B str) | `$F` | Idempotent | Query str (32 B max vs USB 128 B) |
| `c2` | `SHOW_GATE` | `242` | `0..0` | `[0, 0, 0, 0]` | `0x4D` | `0x00F2` | none (10 B) | 34 B (32 B str) | `$F` | Idempotent | Maps `OFF/COI/ANT/INH` |
| `c2` | `SHOW_HV_POLARITY` | `209` | `0..0` | `[0, 0, 0, 0]` | `0x21` | `0x00D1` | none (10 B) | 6 B (`u32_be`) | `$FPOS\n`/`$FNEG\n` | Idempotent | `0 => NEG`, else `POS` |
| `c2` | `SHOW_CGAIN_SPECIAL` | `246` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x00F6` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_SHUTDOWN_TEMPERATURE` | `250` | `0..0` | `[0, 0, 0, 0]` | `0x4F` | `0x00FA` | none (10 B) | 6 B (`f32_be`) | `SHUT_TEMP` f32 | Idempotent | 1 f32 BE |
| `c2` | `SHOW_DETECTOR_TEMPERATURE` | `252` | `0..0` | `[0, 0, 0, 0]` | `0x51` | `0x00FC` | none (10 B) | 6 B (`f32_be`) | `DET_TEMP` f32 | Idempotent | 1 f32 BE |
| `c2` | `SHOW_DETECTOR_CMD` | `254` | `0..0` | `[0, 0, 0, 0]` | `0x1B` | `0x00FE` | `s0\0` (10+len0+1 B) | 128 B (126 B str) | `$F` | Idempotent | Query str with key (126 B vs USB 180 B) |
| `c2` | `SHOW_RS232_SPECIAL` | `259` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x0103` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_CONFIGURATION_SPECIAL` | `264` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x0108` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_NAI` | `262` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x0106` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_HV_DIM` | `277` | `0..0` | `[0, 0, 0, 0]` | `0x14` | `0x0115` | none (10 B) | 6 B (`u32_be`) | `$IT`/`$IF` | Idempotent | Query u32 -> FormatBool |
| `c2` | `SHOW_CONFIGURATION_COUNT` | `266` | `0..0` | `[0, 0, 0, 0]` | `0x22` | `0x010A` | none (10 B) | 6 B (`u32_be`) | `$G` | Idempotent | Query u32 -> Format32 |
| `c2` | `SHOW_CONFIGURATION_ID` | `269` | `1..1` | `[13, 0, 0, 0]` | `0x54` | `0x010D` | `arg0_be: u32` (14 B) | 34 B (32 B str) | `$F` | Idempotent | Query 32 B str by index |
| `c2` | `SHOW_MONITOR_MAXIMUM` | `193` | `0..0` | `[0, 0, 0, 0]` | `0x36` | `0x00C1` | none (10 B) | 6 B (`i32_be`) | `MAX %011d\n` | Idempotent | Query i32 -> FormatLong |
| `c2` | `SHOW_MONITOR_LABEL` | `194` | `1..1` | `[25, 0, 0, 0]` | `0x37` | `0x00C2` | `arg0_be: u32` (14 B) | 66 B (64 B str) | `$F` | Idempotent | Query 64 B str by index |
| `c2` | `SHOW_MONITOR_VALUE` | `195` | `1..1` | `[25, 0, 0, 0]` | `0x38` | `0x00C3` | `arg0_be: u32` (14 B) | 66 B (64 B str) | `$F` | Idempotent | Query 64 B str by index |
| `c2` | `SHOW_PEAK_ALIGNMENT` | `257` | `0..0` | `[0, 0, 0, 0]` | `0x52` | `0x0101` | none (10 B) | 10 B (`u32_be` x2) | `PEAK_ALIGN_AUTO`/`_MAN` + `w1` | Idempotent | `w0==0 => AUTO`, else `MAN` |
| `c2` | `SHOW_DOIDENT_COUNT` | `365` | `1..1` | `[13, 0, 0, 0]` | `0x56` | `0x016D` | `arg0_be: u32` (14 B) | 6 B (`u32_be`) | `$A` | Idempotent | RS-232 only; query u32 -> Format8 |
| `c2` | `SHOW_DOIDENT` | `364` | `1..1` | `[13, 0, 0, 0]` | `0x55` | `0x016C` | `arg0_be: u32` (14 B) | 130 B (128 B str) | `$F` | Idempotent | RS-232 only; query 128 B str by index |
| `c3` | `OFF` | `274` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0112` | none (10 B) | 2 B | `%` only | Never | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `START` | `165` | `0..1` | `[12, 0, 0, 0]` | `0x02` | `0x00A5` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `STOP` | `169` | `0..1` | `[12, 0, 0, 0]` | `0x02` | `0x00A9` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `SAMPLE` | `38` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0026` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `CLEAR` | `2` | `0..0` | `[0, 0, 0, 0]` | `0x01` | `0x0002` | `0u32_be, 0x8000u32_be` (18 B) | 2 B | `%` only | WriteOnly | Whole 32768-ch range |
| `c3` | `CLEAR_HV_HEALTH` | `211` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00D3` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `CLEAR_DATA` | `5` | `0..2` | `[0, 0, 0, 0]` | `0x01` | `0x0005` | `0u32_be, 0x8000u32_be` (18 B) | 2 B | `%` only | WriteOnly | Whole 32768-ch range |
| `c3` | `CLEAR_ROI` | `7` | `0..2` | `[8, 9, 0, 0]` | `0x03` | `0x0007` | `start_be, len_be` (18 B) | 2 B | `%` only | WriteOnly | 0 args = window; 2 args = explicit |
| `c3` | `CLEAR_PRESETS` | `6` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0006` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `CLEAR_ALL` | `3` | `0..0` | `[0, 0, 0, 0]` | `0x01` | `0x0003` | `0u32_be, 0x8000u32_be` (18 B) | 2 B | `%` only | WriteOnly | Whole 32768-ch range |
| `c3` | `CLEAR_COUNTER` | `4` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0004` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `START_PZADJUST_AUTOMATIC` | `168` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00A8` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `STOP_PZADJUST_AUTOMATIC` | `171` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00AB` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `COMPUTER` | `901` | `0..0` | `[0, 0, 0, 0]` | `0x57` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op |
| `c3` | `ENABLE_HV` | `21` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0015` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_DISPLAY` | `217` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00D9` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_DISPLAY` | `216` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00D8` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_BLRESTORE_AUTOMATIC` | `19` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0013` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_GAIN_STABILIZATION` | `20` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0014` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_NAI` | `260` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0104` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_NAI` | `261` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0105` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_HV_DIM` | `275` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0113` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_HV_DIM` | `276` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0114` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_GATE_ROUTE` | `183` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00B7` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_ZERO_STABILIZATION` | `28` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x001C` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_OVERFLOW_PRESET` | `23` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0017` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_OPTIMIZE_NEEDED` | `22` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0016` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_PZADJUST_AUTOMATIC` | `24` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0018` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_PZADJUST_NEEDED` | `25` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0019` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_THRESHOLD_SAMPLE` | `26` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x001A` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_THRESHOLD_AUTOMATIC` | `27` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x001B` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ENABLE_REMOTE` | `904` | `0..0` | `[0, 0, 0, 0]` | `0x57` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op |
| `c3` | `ENABLE_TRIGGER_SPECIAL` | `905` | `0..0` | `[0, 0, 0, 0]` | `0x57` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op |
| `c3` | `ERASE_FLASH_FULL` | `182` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00B6` | none (10 B) | 2 B | `%` only | Never | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `ERASE_CONFIGURATION_ALL` | `271` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x010F` | none (10 B) | 2 B | `%` only | Never | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_HV` | `12` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x000C` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_BLRESTORE_AUTOMATIC` | `10` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x000A` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_GAIN_STABILIZATION` | `11` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x000B` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_GATE_ROUTE` | `184` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00B8` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_ZERO_STABILIZATION` | `18` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0012` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_OPTIMIZE_NEEDED` | `13` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x000D` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_OVERFLOW_PRESET` | `180` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00B4` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_PZADJUST_AUTOMATIC` | `14` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x000E` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_PZADJUST_NEEDED` | `15` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x000F` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_THRESHOLD_SAMPLE` | `16` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0010` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_THRESHOLD_AUTOMATIC` | `17` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0011` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `DISABLE_REMOTE` | `902` | `0..0` | `[0, 0, 0, 0]` | `0x57` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op |
| `c3` | `DISABLE_TRIGGER_SPECIAL` | `903` | `0..0` | `[0, 0, 0, 0]` | `0x57` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op |
| `c3` | `LIST_HV` | `911` | `0..0` | `[0, 0, 0, 0]` | `0x5D` | `0x0106` | none (10 B) | 6 B (`u32_be`) | `HV 0 1500/5000 ...\n` | Idempotent | `SHOW_NAI!=0 => 1500`, `==0 => 5000` |
| `c3` | `LIST_GATE` | `939` | `0..0` | `[0, 0, 0, 0]` | `0x70` | local | — | — | `GATE Off Coincidence Anticoincidence Inhibit\n` | Idempotent | Static list |
| `c3` | `LIST_CORRECTION_FLATTOP` | `907` | `0..0` | `[0, 0, 0, 0]` | `0x59` | local | — | — | `CORR_FLAT -1.0 0.992 0 255\n` | Idempotent | Static list |
| `c3` | `LIST_BLRESTORE` | `906` | `0..0` | `[0, 0, 0, 0]` | `0x58` | local | — | — | `BLRE 10.0 100.0 10 100\n` | Idempotent | Static list |
| `c3` | `LIST_GAIN_FINE` | `910` | `0..0` | `[0, 0, 0, 0]` | `0x5C` | local | — | — | `GAIN_FINE %.2f 1.0 %d 196607\n` | Idempotent | Uses `min_gain` (default 88437) |
| `c3` | `LIST_GAIN_COARSE` | `908` | `0..0` | `[0, 0, 0, 0]` | `0x5A` | local | — | — | `GAIN_COAR 1 2 4 8 16 32\n` | Idempotent | Static list |
| `c3` | `LIST_GAIN_CONVERSION` | `909` | `0..0` | `[0, 0, 0, 0]` | `0x5B` | `0x00F6` | none (10 B) | 6 B (`u32_be`) | `GAIN_CONV ...\n` | Idempotent | No LF branch on RS-232 |
| `c3` | `LIST_SHAPING_CUSP` | `913` | `0..0` | `[0, 0, 0, 0]` | `0x5F` | local | — | — | `SHAP_CUSP 1.0 1.0 10 10\n` | Idempotent | Static list |
| `c3` | `LIST_SHAPING_FLATTOP` | `914` | `0..0` | `[0, 0, 0, 0]` | `0x60` | local | — | — | `SHAP_FLAT 0.3 2.4 3 24\n` | Idempotent | Static list |
| `c3` | `LIST_SHAPING_RISETIME` | `915` | `0..0` | `[0, 0, 0, 0]` | `0x61` | local | — | — | `SHAP_RISE 0.8 23.0 4 115\n` | Idempotent | Static list |
| `c3` | `LIST_SHUTDOWN` | `916` | `0..0` | `[0, 0, 0, 0]` | `0x62` | `0x0394` (916) | none (10 B) | 34 B (32 B str) | raw str | Idempotent | Remote query |
| `c3` | `LIST_TRIGGER_SAMPLE` | `917` | `0..0` | `[0, 0, 0, 0]` | `0x63` | local | — | — | `TRIG_SAMP LLD PKD Random Gate\n` | Idempotent | Static list |
| `c3` | `LIST_ROI_SAMPLE` | `912` | `0..0` | `[0, 0, 0, 0]` | `0x5E` | local | — | — | `ROI_SAMP PUR BLN ...\n` | Idempotent | Static list |
| `c3` | `MOVE` | `32` | `1..1` | `[12, 0, 0, 0]` | `0x04` | `0x0020` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c3` | `START_OPTIMIZE` | `167` | `0..2` | `[13, 13, 0, 0]` | `0x02` | `0x00A7` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `START_FLATTOP_AUTOMATIC` | `166` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00A6` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `STOP_OPTIMIZE` | `170` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00AA` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `INITIALIZE_GAIN_STABILIZATION` | `30` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x001E` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `INITIALIZE_ZERO_STABILIZATION` | `31` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x001F` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `WRITE` | `174` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c3` | `WRITE_CONFIGURATION` | `268` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x010C` | none (10 B) | 2 B | `%` only | Never | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `READ` | `35` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c3` | `TEST` | `172` | `1..1` | `[13, 0, 0, 0]` | `0x04` | `0x00AC` | `arg0_be: u32` (14 B) | 2 B | `%` only | Never | Single u32 arg |
| `c3` | `TEST_PZADJUST` | `173` | `1..1` | `[13, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c3` | `TERMINAL` | `934` | `0..0` | `[0, 0, 0, 0]` | `0x57` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op |
| `c3` | `INITIALIZE` | `29` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x001D` | none (10 B) | 2 B | `%` only | Never | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `RESET` | `37` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0025` | none (10 B) | 2 B | `%` only | Never | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `RESET_REMOTE` | `918` | `0..0` | `[0, 0, 0, 0]` | `0x57` | local no-op | — | — | `%` only | Idempotent | Compatibility no-op |
| `c3` | `BACKDOOR` | `1` | `1..3` | `[13, 11, 11, 0]` | `0x00` | `0x0001` | `a0_be, a1_be, a2_be` (22 B) | 2 B | `%` only | Never | 3 u32 BE args (incl. `BACKDOOR`) |
| `c3` | `OPEN_FILE_FLASH` | `34` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x0022` | none (10 B) | 2 B | `%` only | Never | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `CLOSE_FILE_FLASH` | `9` | `0..1` | `[12, 0, 0, 0]` | `0x04` | `0x0009` | `arg0_be: u32` (14 B) | 2 B | `%` only | Never | Single u32 arg |
| `c3` | `WRITE_FILE_FLASH` | `176` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c3` | `READ_FILE_FLASH` | `178` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c3` | `ERASE_FILE_FLASH` | `179` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c3` | `VERIFY_SHAPING_RISETIME` | `937` | `1..2` | `[23, 24, 0, 0]` | `0x6E` | local | — | — | `SHAP_RISE %015.8g\n` | Idempotent | Step `0.1` in `0.8..=23.0` |
| `c3` | `VERIFY_SHAPING_FLATTOP` | `936` | `1..2` | `[23, 24, 0, 0]` | `0x6D` | local | — | — | `SHAP_FLAT %015.8g\n` | Idempotent | Step `0.1` in `0.3..=2.4` |
| `c3` | `VERIFY_CORRECTION_FLATTOP` | `935` | `1..2` | `[23, 24, 0, 0]` | `0x6C` | local | — | — | `CORR_FLAT %015.8g\n` | Idempotent | Step `1/128` in `-1.0..=127/128` |
| `c3` | `CLEAR_NUCLIDE` | `202` | `1..1` | `[26, 0, 0, 0]` | `0x3D` | `0x00CA` | `arg0_be: u32` (14 B) | 2 B | `%` only | WriteOnly | Single u32 arg |
| `c3` | `CLEAR_NUCLIDE_ALL` | `208` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00D0` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `CLEAR_SPECTRUM_ALL` | `221` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00DD` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `WRITE_SPECTRUM` | `223` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x00DF` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |
| `c3` | `CLEAR_MDA_PRESET` | `227` | `0..1` | `[29, 0, 0, 0]` | `0x43` | `0x00E3` | `peak_be: u32` (14 B) | 2 B | `%` only | WriteOnly | 0 args defaults `peak = 20` |
| `c3` | `READ_CONFIGURATION` | `267` | `1..1` | `[13, 0, 0, 0]` | `0x04` | `0x010B` | `arg0_be: u32` (14 B) | 2 B | `%` only | Never | Single u32 arg |
| `c3` | `ERASE_CONFIGURATION` | `270` | `1..1` | `[13, 0, 0, 0]` | `0x04` | `0x010E` | `arg0_be: u32` (14 B) | 2 B | `%` only | Never | Single u32 arg |
| `c3` | `EEPROM` | `177` | `0..0` | `[0, 0, 0, 0]` | `0x05` | unsupported | — | — | `%131133` | Never | Returns `0x83/0x85` |
| `c3` | `START_DOIDENT` | `363` | `0..0` | `[0, 0, 0, 0]` | `0x02` | `0x016B` | none (10 B) | 2 B | `%` only | WriteOnly | No-arg cmd (incl. `STOP_OPTIMIZE`, `START_DOIDENT`) |

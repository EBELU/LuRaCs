# ORTEC Detective-X & Detective Family Wire Protocol Specification

Wire-level, binary-opcode, struct-layout, and REST API specification for ORTEC USB `Detective-X` (`PID 0x003F`), USB legacy `Detective`-family HPGe spectrometers (`PID 0x0010`, `0x001A`, `0x0022`, `0x0023`, `0x0031`, `0x003E`), and network HTTP/JSON `Detective-X` (`/remote/v1/...`) instruments.

Back to [architecture index](../architecture.md) | See also [detective-x-crate-map.md](detective-x-crate-map.md), [detective-x-workflows.md](flows/detective-x-workflows.md), and companion specs [protocol.md](protocol.md) (`digiDART`) and [digibase-protocol.md](digibase-protocol.md) (`digiBASE` / `digiBASE-RH` / `digiBASE-E`).

---

## 1. Overview & Key Wire Protocol Rules

### 1.1 Hardware Transport Identifiers

All USB Detective-family instruments share ORTEC Vendor ID **`VID 0x0A2D`**.

| Model | Transport | VID / PID or Port | USB Framing Profile | Data Readout Path | `dev_seg` Prefix |
|---|---|---|---|---|---:|
| `Detective` | USB Bulk | `0x0A2D` / `0x0010` | Legacy FS | FS `QueryData` (`0x00BB`) | `0` B |
| `MicroDetective` | USB Bulk | `0x0A2D` / `0x001A` | Legacy HS | HS `QueryDataFast*` | `0` B |
| `Detective-200` | USB Bulk | `0x0A2D` / `0x0022` | Legacy HS | HS `QueryDataFast*` | `0` B |
| `LDM` | USB Bulk | `0x0A2D` / `0x0023` | Legacy HS | HS `QueryDataFast*` | `0` B |
| `IDM-200` *(companion)* | USB Bulk | `0x0A2D` / `0x0031` | Legacy HS | HS `QueryDataFast*` | `0` B |
| `Detective-X Board` | USB Bulk | `0x0A2D` / `0x003E` | Legacy HS | HS `QueryDataFast*` | `0` B |
| `Detective-X` | USB Bulk | `0x0A2D` / `0x003F` | **`Detective-X` HS** | HS 4-byte-header + ZLP drain | **`1` B (`0x01`)** |
| `Detective-X` (Network) | HTTP/JSON | TCP `80` (`/remote/v1/...`) | REST HTTP/JSON | `/remote/v1/measurement/spectrum` | N/A |

```mermaid
flowchart LR
  subgraph USB["Part I: USB Family (VID 0x0A2D)"]
    DET["Detective PID 0x0010"]
    LEG["MicroDetective 0x001A / Det-200 0x0022 / LDM 0x0023 / IDM-200 0x0031 / Det-X Board 0x003E"]
    DETX["Detective-X PID 0x003F"]
    FS["FS Bulk Pipes 1 OUT / 0 IN"]
    HS["HS Bulk Pipes 3 OUT / 2 IN"]
    DET -->|"0-byte prefix; cmds + QueryData 0xBB"| FS
    LEG -->|"0-byte prefix; cmds"| FS
    LEG -->|"8 B LE header; HS read (len+1)"| HS
    DETX -->|"1 B dev_seg=0x01 prefix; cmds"| FS
    DETX -->|"9 B (dev_seg+8 B LE); 4 B LE hdr + payload + ZLP drain"| HS
  end
  subgraph HTTP["Part II: Network REST (Detective-X)"]
    DXN["Detective-X HTTP :80"]
    API["/remote/v1/ JSON & PUT Acq"]
    DXN -->|"GET status/cal/spectrum/dose; PUT acq"| API
  end
```

### 1.2 Key Wire Protocol Rules

1. **Only `PID 0x003F` (`Detective-X`) uses the 1-byte `dev_seg = 0x01` prefix and 4-byte HS length header:**
   - `PID 0x003E` (`Detective-X Board`) and `PID 0x0031` (`IDM-200`) use the legacy 0-byte-prefix framing profile.
2. **High-speed data readout (`has_high_speed_data`) applies to all PIDs except `PID 0x0010`:**
   - PIDs `0x001A`, `0x0022`, `0x0023`, `0x0031`, `0x003E`, `0x003F` read PHA/Sample/List data over High-Speed Bulk Pipes 3/2; original `Detective` (`PID 0x0010`) reads PHA/Sample over Full-Speed `0x00BB` and does not support List Mode.
3. **`Detective-X` (`PID 0x003F`) High-Speed reads a 4-byte little-endian payload-length header before reading the payload:**
   - Writes `9` bytes (`[0x01, start_le32, chans_le32]`) on Pipe 3, reads **4 bytes** (`dwDataLen_le32`) on Pipe 2, then reads **`dwDataLen`** payload bytes on Pipe 2, followed by a 1-byte ZLP drain read when `actual_rx > 0 && actual_rx % hs_max_packet_size == 0`.
   - Legacy HS variants (`0x001A`, `0x0022`, `0x0023`, `0x0031`, `0x003E`) write **8 bytes** (no `dev_seg`), read **no 4-byte header**, and request **`max_rx + 1` bytes** on Pipe 2 so any trailing ZLP is consumed in a single transfer.
4. **`Detective-X` (`PID 0x003F`) Full-Speed TX framing:**
   - Prepends `dev_seg = 0x01` before `[cmd_le16, rx_len_le16, payload...]`, appends a `0x00` pad byte if the resulting length is a multiple of 64 bytes (never transmitting an exact multiple of 64 bytes).
5. **MCA mode detection (`0x018D`):**
   - During non-destructive connect, querying `0x018D` (`SHOW_MODE_MCA`) determines `in_mca_mode` (`true` when `err_mac == 0 && val != 0`).
6. **`SET_BLRESTORE` (`0x0027`) exponential/logarithmic scaling:**
   - `raw = floor((1.0 - exp(-0.1 / verified_tc)) * 2048.0 + 0.5)`, inverse of `SHOW_BLRESTORE` (`0x0060`): `tc = floor((0.1 / -ln(1.0 - raw / 2048.0)) + 0.5)`.
7. **`SET_GATE` (`0x03AB`) single-frame dispatch:**
   - Sends only the single mapped gate opcode (`0` -> `0x00EF`, `1` -> `0x00F0`, `2` -> `0x00F1`, `3` -> `0x0116`) with zero extraneous commands.
8. **`LIST_SHAPING_RISETIME` (`0x0393`) `3.2..23.0 us` rule:**
   - All Detective PIDs advertise `"SHAP_RISE 0.8 23.0 4 115\n"` in MCA mode and validate `0.8..=23.0 us` (step `0.2 us`, wire `4..=115`). Only `PID 0x0031` (`IDM-200`) with `version[3] == 'M'` overrides `LIST_SHAPING_RISETIME` to `"SHAP_RISE 3.2 23.0 16 115\n"`.
9. **Wire endianness split:**
   - FS command header `[nCmd: u16, nRspLen: u16]` is **little-endian**; every `u32`/`i32`/`f32` argument, return word, `QueryData`, `SetData`, `CoolerStatus`, `Vmon3Status`, and `HprdsStatus` field is **big-endian**.
   - HS requests `[start: u32, chans: u32]`, the `Detective-X` 4-byte HS payload length header, and returned PHA/Sample/List channel words are **little-endian**.

---

## 2. Part I — USB `Detective-X` & Legacy `Detective` Family

### 2.1 USB Endpoints, Bulk Pipes & Transfer Framing

#### Endpoint Discovery
Iterates Bulk (`bmAttributes == 0x02`) endpoints on the active USB interface:

| Pipe Index | Role | Discovery Rule | Used By |
|---:|---|---|---|
| `0` | Full-Speed IN | 1st Bulk IN (`0x80`) | All FS command replies, link sync, `QueryData` (`0xBB`/`0x126`), `SetData` (`0x14E`) |
| `1` | Full-Speed OUT | 1st Bulk OUT (`0x00`) | All FS command requests, link sync, `QueryData` (`0xBB`/`0x126`), `SetData` (`0x14E`) |
| `2` | High-Speed IN | 2nd Bulk IN (`0x80`) | High-speed `GetData` (`QueryDataFast32` PHA/Sample, `QueryDataFast16` List) when `has_high_speed_data == true` |
| `3` | High-Speed OUT | 2nd Bulk OUT (`0x00`) | High-speed `GetData` request (`8` B on legacy HS, `9` B on `Detective-X`) |

Default per-transfer timeout: **`30,000 ms`** (`0x7530`), with up to **`2` attempts** for idempotent transfers and zero retries for non-idempotent commands or List Mode FIFO drains.

#### Full-Speed Command Channel: Legacy `Detective` vs `Detective-X` (`PID 0x003F`)

| Aspect | Legacy `Detective` (`0x0010`, `0x001A`, `0x0022`, `0x0023`, `0x0031`, `0x003E`) | `Detective-X` (`0x003F`) |
|---|---|---|
| TX Prefix | None (`0` bytes) | **`1` byte `dev_seg = 0x01`** |
| TX Body | `[nCmd_le16, nRspLen_le16, payload...]` (`nCmdLen` B) | `[0x01, nCmd_le16, nRspLen_le16, payload...]` |
| 64-byte Pad Rule | If `(nCmdLen & 0x3F) == 0`: append `0x00` -> TX `nCmdLen + 1` B; else TX `nCmdLen` B | If total TX length `% 64 == 0`, append `0x00` (zero-filled; never transmit an exact multiple of 64 bytes) |
| RX Transfer | Pipe 0 IN, exact `nRspLen` bytes: `[err_mac, err_mic, payload...]` | Pipe 0 IN, exact `nRspLen` bytes: `[err_mac, err_mic, payload...]` |

#### High-Speed Data Channel: Legacy HS vs `Detective-X` (`PID 0x003F`)

| Step | Legacy HS (`0x001A`, `0x0022`, `0x0023`, `0x0031`, `0x003E`) | `Detective-X` (`0x003F`) |
|---|---|---|
| 1. HS OUT (Pipe 3) | Writes exact `8` B: `[start_le32, chans_le32]` | Prepends `dev_seg = 0x01` -> writes exact **`9` B**: `[0x01, start_le32, chans_le32]` |
| 2. HS Header IN (Pipe 2) | **None** | Reads **4-byte LE `u32` payload byte count (`dwDataLen`)** |
| 3. HS Payload IN (Pipe 2) | Reads **`max_rx + 1` B** into staging buffer (consuming any trailing ZLP in one URB) | Requests exact **`dwDataLen`** bytes |
| 4. Trailing ZLP Drain | Handled implicitly by `+1` byte over-read in Step 3 | When `dwDataLen > 0`, `actual_rx == dwDataLen`, and `actual_rx % hs_max_packet_size == 0` (`512` B on HS / `64` B on FS), performs a **1-byte dummy read** on Pipe 2 to drain the hardware ZLP |

```mermaid
sequenceDiagram
  participant Host as Host (Rust Client)
  participant Pipe1 as FS Pipe 1 OUT / Pipe 0 IN
  participant Pipe3 as HS Pipe 3 OUT / Pipe 2 IN

  Note over Host,Pipe1: 1. Link Sync (CheckForUSB, attempt = 0..9)
  Host->>Pipe1: Detective-X 5 B [0x01, 0x9E, 0x00, 0xFF-i, 0x00] (Legacy 10 B)
  Pipe1-->>Host: RX (0xFF - i) B with DET at rx[2..5]

  Note over Host,Pipe1: 2. Non-Destructive Init
  Host->>Pipe1: QueryUInt(0x0083) -> current OperatingMode
  Pipe1-->>Host: [errMac, errMic, mode_be32] (0=PHA, 1=Sample, 2=List)
  Host->>Pipe1: QueryUInt4(0x039E) -> 128-bit SHOW_FEATURES mask
  Pipe1-->>Host: [errMac, errMic, w0_be32, w1_be32, w2_be32, w3_be32]
  Host->>Pipe1: QueryUInt(0x018D) -> SHOW_MODE_MCA (in_mca_mode)
  Pipe1-->>Host: [errMac, errMic, mca_mode_be32]
  Host->>Pipe1: QueryUInt(0x0070) -> SHOW_GAIN_CONVERSION
  Pipe1-->>Host: [errMac, errMic, conv_gain_be32]

  Note over Host,Pipe3: 3. Detective-X High-Speed PHA / List Readout (QueryDataFast32 / Fast16)
  Host->>Pipe3: Pipe 3 OUT 9 B [0x01, start_le32, chans_le32]
  Pipe3-->>Host: Pipe 2 IN 4 B [dwDataLen_le32]
  Pipe3-->>Host: Pipe 2 IN dwDataLen B payload (LE u32 PHA or LE u16 List)
  opt actual_bytes > 0 and actual_bytes % hs_max_packet_size == 0
    Host->>Pipe3: Pipe 2 IN 1-byte dummy read (ZLP drain)
  end
```

#### USB Link Synchronization (`CheckForUSB`)

Executed at connect time to flush stale firmware responses and confirm byte alignment, retrying `attempt = 0..=9` (up to 10 attempts):

- **Legacy `Detective` variants (`0x0010`, `0x001A`, `0x0022`, `0x0023`, `0x0031`, `0x003E`):**
  - TX on Pipe 1 (`10` B): `[0x9E, 0x00, (0xFF - attempt) as u8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]`.
  - RX on Pipe 0 (request `256` B): succeeds iff `actual_rx == 0xFF - attempt` **and** `rx[2..5] == b"DET"` (`0x44, 0x45, 0x54`, i.e., `SHOW_VERSION` prefix `"DET..."` after `[err_mac, err_mic]`).
  - On mismatch: performs one extra 256-byte drain read on Pipe 0 and increments `attempt`.
- **`Detective-X` (`PID 0x003F`):**
  - TX on Pipe 1 (`5` B): **`[0x01, 0x9E, 0x00, (0xFF - attempt) as u8, 0x00]`**.
  - RX on Pipe 0 (request `256` B): identical check (`rx[2..5] == b"DET"` and `actual_rx == 0xFF - attempt`), with the same 256-byte drain read on mismatch.

---

### 2.2 Full-Speed & High-Speed Binary Framing Layouts

All FS helpers below frame `[cmd_le16, rx_len_le16, payload...]` (prefixed by `0x01` on `PID 0x003F`) and receive `[err_mac, err_mic, ...]`.

| Pattern | TX Wire Payload (before `Detective-X` `dev_seg` prefix) | RX Wire Layout (`nRspLen` B) |
|---|---|---|
| `Cmd(cmd)` | `4` B: `[cmd_le16, 0x0002_le16]` | `2` B: `[mac, mic]` |
| `Cmd(cmd, i32)` | `8` B: `[cmd_le16, 0x0002_le16, arg1_be32]` | `2` B: `[mac, mic]` |
| `Cmd(cmd, i32, i32)` | `12` B: `[cmd_le16, 0x0002_le16, arg1_be32, arg2_be32]` | `2` B: `[mac, mic]` |
| `Cmd(cmd, i32, i32, i32)` | `16` B: `[cmd_le16, 0x0002_le16, arg1_be32, arg2_be32, arg3_be32]` | `2` B: `[mac, mic]` |
| `Cmd(cmd, f32)` | `8` B: `[cmd_le16, 0x0002_le16, f32_bits_be32]` | `2` B: `[mac, mic]` |
| `Cmd(cmd, f32, i32)` | `12` B: `[cmd_le16, 0x0002_le16, f1_be32, arg2_be32]` | `2` B: `[mac, mic]` |
| `Cmd(cmd, f32, f32, f32)` | `16` B: `[cmd_le16, 0x0002_le16, f1_be32, f2_be32, f3_be32]` | `2` B: `[mac, mic]` |
| `Cmd(cmd, str)` | `4 + len + 1` B: `[cmd_le16, 0x0002_le16, cstr, 0x00]` | `2` B: `[mac, mic]` |
| `Cmd(cmd, str1, str2)` | `4 + len1 + 1 + len2 + 1` B: `[cmd_le16, 0x0002_le16, cstr1, 0x00, cstr2, 0x00]` | `2` B: `[mac, mic]` |
| `Cmd(cmd, i32, str)` | `8 + len + 1` B: `[cmd_le16, 0x0002_le16, arg1_be32, cstr, 0x00]` | `2` B: `[mac, mic]` |
| `QueryUInt(cmd)` | `4` B: `[cmd_le16, 0x0006_le16]` | `6` B: `[mac, mic, u1_be32]` |
| `QueryUInt2(cmd)` | `4` B: `[cmd_le16, 0x000A_le16]` | `10` B: `[mac, mic, u1_be32, u2_be32]` |
| `QueryUInt3(cmd)` | `4` B: `[cmd_le16, 0x000E_le16]` | `14` B: `[mac, mic, u1..u3_be32]` |
| `QueryUInt4(cmd)` | `4` B: `[cmd_le16, 0x0012_le16]` | `18` B: `[mac, mic, u1..u4_be32]` |
| `QueryUIntByUInt(cmd, i1)` | `8` B: `[cmd_le16, 0x0006_le16, i1_be32]` | `6` B: `[mac, mic, u1_be32]` |
| `QueryUInt2ByUInt(cmd, i1)` | `8` B: `[cmd_le16, 0x000A_le16, i1_be32]` | `10` B: `[mac, mic, u1_be32, u2_be32]` |
| `QueryUIntByUInt2(cmd, i1, i2)` | `12` B: `[cmd_le16, 0x0006_le16, i1_be32, i2_be32]` | `6` B: `[mac, mic, u1_be32]` |
| `QueryUIntByUInt3(cmd, i1, i2, i3)` | `16` B: `[cmd_le16, 0x0006_le16, i1_be32, i2_be32, i3_be32]` | `6` B: `[mac, mic, u1_be32]` |
| `QueryFloat(cmd)` | `4` B: `[cmd_le16, 0x0006_le16]` | `6` B: `[mac, mic, f1_be32]` |
| `QueryFloatByUInt(cmd, i1)` | `8` B: `[cmd_le16, 0x0006_le16, i1_be32]` | `6` B: `[mac, mic, f1_be32]` |
| `QueryFloatByUInt2(cmd, i1, i2)` | `12` B: `[cmd_le16, 0x0006_le16, i1_be32, i2_be32]` | `6` B: `[mac, mic, f1_be32]` |
| `QueryFloat2ByUInt(cmd, i1)` | `8` B: `[cmd_le16, 0x000A_le16, i1_be32]` | `10` B: `[mac, mic, f1_be32, f2_be32]` |
| `QueryFloat3(cmd)` | `4` B: `[cmd_le16, 0x000E_le16]` | `14` B: `[mac, mic, f1..f3_be32]` |
| `QueryFloat3ByUInt(cmd, i1)` | `8` B: `[cmd_le16, 0x000E_le16, i1_be32]` | `14` B: `[mac, mic, f1..f3_be32]` |
| `QueryString(cmd, len)` | `4` B: `[cmd_le16, (len+2)_le16]` | `len + 2` B: `[mac, mic, bytes[0..len]]` (ASCII & binary structs) |
| `QueryStringByUInt(cmd, i1, len)` | `8` B: `[cmd_le16, (len+2)_le16, i1_be32]` | `len + 2` B: `[mac, mic, bytes[0..len]]` (`CoolerStatus`, `Vmon3Status`, `HprdsStatus`) |
| `QueryStringByStr(cmd, str, len)` | `4 + slen + 1` B: `[cmd_le16, (len+2)_le16, cstr, 0x00]` | `len + 2` B: `[mac, mic, bytes[0..len]]` |
| `QueryData(cmd, start, chans)` | `12` B (FS): `[cmd_le16, (chans*4+4)_le16, start_be32, chans_be32]` (`chans <= 0x2000`) | `chans*4 + 4` B: `[mac, mic, pad2, data...]` (if `mac==0 && mic==1`: packed signed 16-bit + bit-15 ROI; else LE `u32`) |
| `QueryDataFast16(start, words16)` | `8` B (HS, or `9` B with `0x01`): `[start_le32, words16_le32]` (`words16 * 2 <= 0xFFFE`) | HS Pipe 2: up to `words16 * 2` B (List Mode raw bytes) |
| `QueryDataFast32(start, chans)` | `8` B (HS, or `9` B with `0x01`): `[start_le32, chans_le32]` (`chans * 4 <= 0xFFFE`) | HS Pipe 2: up to `chans * 4` B (PHA/Sample LE `u32` words) |

---

### 2.3 Initialization Sequence, Per-PID Differences & `SHOW_FEATURES` Masks

#### Non-Destructive Initialization Step-by-Step
1. Run `CheckForUSB()` (10-byte sync probe on legacy PIDs, 5-byte `[0x01, 0x9E, ...]` sync probe on `PID 0x003F`).
2. **Non-destructive operating mode query:**
   - Queries `QueryUInt(0x0083)` (`SHOW_MODE`).
   - Stores active `AcquisitionMode` (`0` = PHA, `1` = Sample, `2` = List) without modifying acquisition state.
3. Initializes `fine_gain_min` (default **`88437`** -> `88437 / 196608.0 = 0.449814... ~ 0.45`).
4. Sets `has_high_speed_data = true` for PIDs `0x1A`, `0x22`, `0x23`, `0x31`, `0x3E`, `0x3F`; `false` for `0x10`.
5. Queries live instrument feature mask via `QueryUInt4(0x039E)`.
6. Queries `QueryUInt(0x018D)` (`SHOW_MODE_MCA`): if `err_mac == 0 && val != 0`, sets `in_mca_mode = true`.
7. **Ping-Pong feature bit augmentation:**
   - Sets `MIOFEAT_PINGPONG` (`bit 120` = `0x0100_0000` in Word 3) unconditionally for PIDs `0x1A`, `0x22`, `0x23`, `0x31`, `0x3E`, `0x3F`.
   - For `PID 0x0010`: inspects `SHOW_VERSION` (`0x009E`); if `buf[0..3] == "DET"`, `buf[3] != 0`, `buf[4] == '-'`, and version number `>= 305` (`0x131`), sets `MIOFEAT_PINGPONG`.
8. **Fallback 128-bit `SHOW_FEATURES` mask (ONLY if `QueryUInt4(0x039E)` failed):**
   - Base fallback (`in_mca_mode == false`):
     - `W0` (`0..31`)  = `0x0039_1927` (`CONVGAIN`, `COARSEGAIN`, `FINEGAIN`, `PHAMODE`, `SAMPMODE`, `HVPOWER`, `HVENHANCED`, `CLOCK`, `NOMADIC`, `APPDATA`, `SERIALNUM`)
     - `W1` (`32..63`) = `0x408A_400C` (`LLD`, `ULD`, `SHUTDOWN`, `ADVANCEDSHAPE`, `SHOWSTAT`, `FLOATFINE`, `LISTGAINS`)
     - `W2` (`64..95`) = `0x03A0_1500` (`DSPPTRIG`, `COUNTRATE`, `MULTIMDA`, `NOCUSP`, `LISTGATE`, `MONITORS`, `SMARTDET`)
     - `W3` (`96..127`)= `0x0004_3E09` (`LOWFREQREJ`, `SHOWTIMESAMP`, `SHAPEREADONLYPPG`, `HVREADONLYPPG`, `AMPGAINREADONLYPPG`, `PZREADONLYPPG`, `LFRREADONLYPPG`, `HASNEUTRONDET`)
   - Probes `QueryStringByUInt(0x016C, 0, 0x100)` (`SHOW_REPORT`): if `err_mac == 0`, sets `W3 = 0x0006_3E09` (`+ bit 113 MIOFEAT_IDREPORTS`).
   - If `in_mca_mode == true`: `W0 |= 0x0000_8000` (`+ bit 15 MIOFEAT_MANPZ`) and `W3 &= 0xFFFF_C5FF` (clears bits `105, 107, 108, 109` — unlocking shaping, amp gain, PZ, and LFR controls while keeping bit `106` `HVREADONLYPPG` set).
   - Probes `QueryUInt(0x00DC)` (`SHOW_SPECTRUM_COUNT`): if `err_mac == 0`, sets `W2 |= 0x1000_0000` (`+ bit 92 MIOFEAT_ADVSTOREDSPECTRA`).
9. Queries `QueryUInt(0x0070)` (`SHOW_GAIN_CONVERSION`) to initialize the session window `(0, conv_gain)`.

#### Per-PID & `in_mca_mode` Behavioral Summary

| Feature / Behavior | `Detective` (`0x0010`) | `MicroDet` (`0x1A`) / `Det-200` (`0x22`) / `LDM` (`0x23`) | `IDM-200` (`0x0031`) | `Det-X Board` (`0x003E`) | `Detective-X` (`0x003F`) |
|---|---|---|---|---|---|
| USB Framing | Legacy FS (0 B prefix) | Legacy HS (0 B prefix) | Legacy HS (0 B prefix) | Legacy HS (0 B prefix) | **`Detective-X` HS (`dev_seg = 1`)** |
| PHA / Sample `GetData` | FS `QueryData(0xBB)` | HS `QueryDataFast32` (no 4 B hdr) | HS `QueryDataFast32` (no 4 B hdr) | HS `QueryDataFast32` (no 4 B hdr) | HS `QueryDataFast32` (**4 B LE hdr + ZLP drain**) |
| View 1 (`+0x4000`) | Unsupported | Unsupported | Unsupported | Unsupported | **Supported (`view == 1` adds `+0x4000`)** |
| List Mode `GetData` | Unsupported | HS `QueryDataFast16` (`<= 0xFFFE` B) | HS `QueryDataFast16` (`<= 0xFFFE` B) | HS `QueryDataFast16` (`<= 0xFFFE` B) | HS `QueryDataFast16` (**clamped `<= 0x1FFC` B**) |
| `SHOW_CRM 3` (`0x0066`) | Rejected (`0x83/0x80`) | Rejected (`0x83/0x80`) | Rejected (`0x83/0x80`) | **Allowed** | **Allowed** |
| `LIST_SHAPING_RISETIME` (MCA) | `0.8..23.0` (`4..115`) | `0.8..23.0` (`4..115`) | `3.2..23.0` (`16..115`) if `ver[3]=='M'` | `0.8..23.0` (`4..115`) | `0.8..23.0` (`4..115`) |
| `MIOFEAT_PINGPONG` (`bit 120`) | Only if `ver >= 305` | Always OR'd into `W3` | Always OR'd into `W3` | Always OR'd into `W3` | Always OR'd into `W3` |

---

### 2.4 Data Readout & Writeback Formats (`GetData` / `SetData`)

#### 2.4.1 PHA Spectrum Mode (`AcquisitionMode::Pha`)
- **Channel capacity:** Up to **16,384 (`0x4000`) channels** per view (`u32` little-endian words).
  - **Bit 31 (`0x8000_0000`):** Hardware ROI flag (managed on-instrument via `SET_ROI` `0x0048` / `CLEAR_ROI` `0x0007`).
  - **Bits `0..=30` (`0x7FFF_FFFF`):** 31-bit channel count (`SHOW_CONFIGURATION_MASK` returns `CONF_MASK 02147483647 02147483648`).
- **View selection:**
  - Legacy PIDs (`0x0010`..`0x003E`): accept only `View0`.
  - `Detective-X` (`PID 0x003F`): accepts `View0` or `View1`; when `View1`, adds **`+0x4000` (`16384`)** to `start_chan` before issuing HS transfers.
- **Chunking:** Loops in chunks of **`<= 0x2000` (`8,192`) channels** (`32,768` bytes per transfer):
  - `has_high_speed_data == true`: calls `QueryDataFast32(cur_start, chunk_chans)`. On `PID 0x003F`, advances destination pointer by `bytes_read & !3` (4-byte aligned) on short reads.
  - `has_high_speed_data == false` (`PID 0x0010`): calls FS `QueryData(0x00BB, cur_start, chunk_chans)`.
- **Spectrum Write (`SetData`, opcode `0x014E`):**
  - Sends opcode **`0x014E`** in chunks of up to **`62` (`0x3E`) `u32` channels** on FS Pipe 1/0.
  - Fixed **`260`-byte (`0x104`)** TX buffer (before `dev_seg`):
    - `[0..2]`: `0x014E` (LE `u16`)
    - `[2..4]`: `0x0002` (LE `u16`, expected RX length)
    - `[4..8]`: `cur_start` (**BE `u32`**)
    - `[8..12]`: `chunk_chans` (**BE `u32`**, `1..=62`)
    - `[12..260]`: `data[0..62]` (**BE `u32`** channel words, unused tail slots zeroed)
  - RX: `2` B `[err_mac, err_mic]`.

#### 2.4.2 Sample / InSight Mode (`AcquisitionMode::Sample`)
- Maximum **`0x2000` (`8,192`) `u32` words** per readout.
- Uses `QueryDataFast32(start, num_chans)` when `has_high_speed_data == true`, or FS `QueryData(0x00BB, start, num_chans)` on `PID 0x0010`.
- Trigger configuration via `SET_TRIGGER_SAMPLE` (`0x0055`), `SET_ROI_SAMPLE` (`0x0049`), `SET_THRESHOLD_SAMPLE` (`0x0052`), `SET_THRESHOLD_POSITIVE` (`0x0051`), `SET_THRESHOLD_NEGATIVE` (`0x0050`), `ENABLE/DISABLE_THRESHOLD_AUTOMATIC` (`0x001B`/`0x0011`), `SAMPLE` (`0x0026`).

#### 2.4.3 List Mode (`AcquisitionMode::List`) & Packed FILETIME Header Words
- Requires `has_high_speed_data == true` (`PID 0x0010` returns `Error::UnsupportedFeature`).
- Payload cap per transfer:
  - Legacy HS variants: up to `0xFFFE` (`65,534`) bytes.
  - `Detective-X` (`PID 0x003F`): clamped to **`<= 0x1FFC` (`8,188` bytes = `4,094` `u16` words)**.
- Uses `QueryDataFast16(start, payload_cap_bytes / 2)` with `RetryPolicy::NonIdempotent`.
- **3-Word Host Windows `FILETIME` Packing:**
  Captures 64-bit Windows `FILETIME` (`100 ns` ticks since `1601-01-01T00:00:00Z`, `lo` / `hi`) and packs it into three 32-bit tagged words (`0x0100_0000`, `0x0200_0000`, `0x0300_0000` if zero/unavailable):
  ```rust
  let w1 = 0x0100_0000 | (lo & 0x00FF_FFFF);                       // bits [23:0]
  let w2 = 0x0200_0000 | ((hi & 0x0000_FFFF) << 8) | (lo >> 24);   // bits [47:24]
  let w3 = 0x0300_0000 | (hi >> 16);                               // bits [63:48]
  // Exact inverse:
  // lo = (w1 & 0x00FF_FFFF) | ((w2 & 0x0000_00FF) << 24);
  // hi = ((w2 >> 8) & 0x0000_FFFF) | ((w3 & 0x0000_FFFF) << 16);
  ```
- Raw FIFO bytes are passed through verbatim from the instrument (`MIOFEAT_LISTMODEPRO`).

---

### 2.5 Packed Telemetry Structs (`CoolerStatus`, `Vmon3Status`, `HprdsStatus`)

All three structs are fetched with `QueryStringByUInt(cmd, arg, struct_size)`, which sends `[cmd_le16, (struct_size + 2)_le16, arg_be32]` and returns `[err_mac, err_mic, raw_struct[0..struct_size]]`. **Every multi-byte numeric field on the wire is BIG-ENDIAN** (`be16`, `be32`, IEEE-754 `f32` BE). All `i32` milli-scaled fields are multiplied by **`0.001`**.

#### 2.5.1 `CoolerStatus` (`196` B = `0xC4`, `SHOW_VMON_BINARY` `0x01CB`, `arg = 9`)

Note: both `SHOW_VMON_BINARY 9` (telemetry half) and `SHOW_VMON_BINARY 10` (controller configuration half) send `arg = 9` and receive the same 196-byte struct.

| Off | Size | Wire Type | Field Name | Scale / Units |
|---:|---:|---|---|---|
| `0x00` | 1 | `u8` | `bBlockCoolerStatus` | `0`/`1` flag |
| `0x01` | 1 | `u8` | `bControllerType` | Cooler controller type enum |
| `0x02` | 24 | `[u8; 24]` | `CoolerFaults` | ASCII fault string (NUL-terminated) |
| `0x1A` | 4 | `i32` BE | `lColdTipTemp` | `* 0.001` (K or °C per firmware, milli-units) |
| `0x1E` | 4 | `i32` BE | `lDetectorTemp` | `* 0.001` (HPGe crystal temperature, milli-units) |
| `0x22` | 4 | `i32` BE | `lControllerTemp` | `* 0.001` (milli-units) |
| `0x26` | 4 | `i32` BE | `lElapsedCoolerHours` | `* 0.001` (hours) |
| `0x2A` | 4 | `i32` BE | `lCoolerPowerVoltage` | `* 0.001` (V) |
| `0x2E` | 4 | `i32` BE | `lCoolerDriveVoltage` | `* 0.001` (V) |
| `0x32` | 4 | `i32` BE | `lCommandPower` | `* 0.001` (W) |
| `0x36` | 4 | `i32` BE | `lMeasuredPower` | `* 0.001` (W) |
| `0x3A` | 4 | `i32` BE | `lFrequency` | `* 0.001` (Hz) |
| `0x3E` | 4 | `i32` BE | `lVaRMS` | `* 0.001` (V RMS) |
| `0x42` | 4 | `i32` BE | `lVbRMS` | `* 0.001` (V RMS) |
| `0x46` | 4 | `i32` BE | `lIaRMS` | `* 0.001` (A RMS) |
| `0x4A` | 4 | `i32` BE | `lIbRMS` | `* 0.001` (A RMS) |
| `0x4E` | 4 | `i32` BE | `lFanDrive` | `* 0.001` |
| `0x52` | 4 | `i32` BE | `lOnBattery` | `* 0.001` (or boolean flag) |
| `0x56` | 4 | `i32` BE | `lCoolerSetPoint` | `* 0.001` |
| `0x5A` | 4 | `i32` BE | `lCoolerFanSpeed` | Raw `i32` BE (`%u` in `SHOW_VMON_BINARY 9`!) |
| `0x5E` | 2 | `u16` BE | `uDSErrorCode` | Raw `u16` BE |
| `0x60` | 4 | `i32` BE | `lBodyTemp` | `* 0.001` |
| `0x64` | 1 | `u8` | `bManualCoolerDriveEnabled` | `0`/`1` |
| `0x65` | 1 | `u8` | `bCoolerEnabled` | `0`/`1` |
| `0x66` | 1 | `u8` | `UserMode` | Raw `u8` |
| `0x67` | 8 | `[u8; 8]` | `ID` | ASCII (NUL-terminated) |
| `0x6F` | 8 | `[u8; 8]` | `Version` | ASCII (NUL-terminated) |
| `0x77` | 8 | `[u8; 8]` | `Mode` | ASCII (NUL-terminated) |
| `0x7F` | 1 | `u8` | `ControlSensor` | Single ASCII char |
| `0x80` | 4 | `i32` BE | `Power` | `* 0.001` |
| `0x84` | 4 | `i32` BE | `UserMax` | `* 0.001` |
| `0x88` | 4 | `i32` BE | `UserMin` | `* 0.001` |
| `0x8C` | 4 | `i32` BE | `BatMax` | `* 0.001` |
| `0x90` | 4 | `i32` BE | `TTarget` | `* 0.001` |
| `0x94` | 4 | `i32` BE | `TBand` | `* 0.001` |
| `0x98` | 4 | `i32` BE | `TempKP` | `* 0.001` |
| `0x9C` | 4 | `i32` BE | `TempKI` | `* 0.001` |
| `0xA0` | 4 | `i32` BE | `TempKD` | `* 0.001` |
| `0xA4` | 4 | `[u8; 4]` | `Fan` | ASCII (NUL-terminated) |
| `0xA8` | 4 | `i32` BE | `RTarget` | `* 0.001` |
| `0xAC` | 4 | `i32` BE | `RejectKP` | `* 0.001` |
| `0xB0` | 4 | `[u8; 4]` | `RLatch` | ASCII (NUL-terminated) |
| `0xB4` | 16 | `[u8; 16]` | `Serial` | ASCII (NUL-terminated) |

#### 2.5.2 `Vmon3Status` (`94` B = `0x5E`, `SHOW_VMON_BINARY 3` `0x01CB`)

| Off | Size | Wire Type | Field Name | Scale / Units |
|---:|---:|---|---|---|
| `0x00` | 2 | `u16` BE | `BattLife` | Battery % or remaining life |
| `0x02` | 4 | `f32` BE | `Dose` | Dose rate (`f32`) |
| `0x06` | 4 | `i32` BE | `CoolerDrive` | `* 0.001` (V) |
| `0x0A` | 2 | `i16` BE | `HVActual` | Volts |
| `0x0C` | 2 | `i16` BE | `HVTarget` | Volts |
| `0x0E` | 2 | `u16` BE | `HVStatus` | HV status bitmask |
| `0x10` | 1 | `u8` | `CoolerOn` | `0`/`1` |
| `0x11` | 2 | `u16` BE | `P3r3` | +3.3 V rail (mV) |
| `0x13` | 2 | `i16` BE | `P12` | +12 V rail (mV) |
| `0x15` | 2 | `i16` BE | `N12` | -12 V rail (mV) |
| `0x17` | 4 | `i32` BE | `DetectorTemperature` | `* 0.001` (HPGe crystal temp) |
| `0x1B` | 4 | `i32` BE | `ColdTipTemperature` | `* 0.001` |
| `0x1F` | 4 | `i32` BE | `BodyTemperature` | `* 0.001` |
| `0x23` | 2 | `u16` BE | `IonPumpV` | Ion pump voltage |
| `0x25` | 2 | `u16` BE | `IonPumpI` | Ion pump current |
| `0x27` | 2 | `i16` BE | `GainStabAdj` | Gain stabilizer adjustment |
| `0x29` | 1 | `u8` | `BatteryState` | Battery state code |
| `0x2A` | 1 | `u8` | `GainStabEnabled` | `0`/`1` |
| `0x2B` | 1 | `u8` | `NeutronStatus` | Neutron detector status |
| `0x2C` | 4 | `f32` BE | `NeutronTemperature` | Neutron detector temp (`f32`) |
| `0x30` | 4 | `f32` BE | `NeutronBias` | Neutron detector bias (`f32`) |
| `0x34` | 2 | `u16` BE | `FanSpeed` | RPM |
| `0x36` | 32 | `[u8; 32]` | `NeutronDescription` | Printable ASCII (`>= 0x20`) |
| `0x56` | 8 | `[u8; 8]` | `NeutronSerNo` | Printable ASCII (`>= 0x20`) |

#### 2.5.3 `HprdsStatus` (`47` B = `0x2F`, `SHOW_HPRDS_BINARY` `0x01CC`)

| Off | Size | Wire Type | Field Name | ASCII Field Position |
|---:|---:|---|---|---|
| `0x00` | 4 | `u32` BE | `truetime` | 1st (`%u`) |
| `0x04` | 4 | `u32` BE | `livetime` | 2nd (`%u`) |
| `0x08` | 4 | `u32` BE | `gm` | 3rd (`%u`) |
| `0x0C` | 4 | `u32` BE | `neutrons` | 4th (`%u`) |
| `0x10` | 4 | `u32` BE | `gammas` | 8th (`%u`) |
| `0x14` | 4 | `u32` BE | `ExtCnts` | 11th (`%u`) |
| `0x18` | 4 | `u32` BE | `ExtCnts2` | 12th (`%u`) |
| `0x1C` | 4 | `u32` BE | `gm2` | 10th (`%u`) |
| `0x20` | 4 | `u32` BE | `crm` | 6th (`%u`) |
| `0x24` | 4 | `u32` BE | `SequenceNumber` | 9th (`%u`) |
| `0x28` | 4 | `f32` BE | `Dose` | 7th (`%0.2f`) |
| `0x2C` | 2 | `i16` BE | `GainAdj` | 5th (`%hd`) |
| `0x2E` | 1 | `u8` | `ExternalInputs` | 13th (`%u`) |

---

### 2.6 Exact Scaling Equations & Validation Rules

Every stepped parameter rounds to the nearest valid step and sets **`0x40`** in `err_mic` (CONNECTIONS-32 rounding warning `%000064079`) if `|verified - requested| > 0.01 * step` (or if clamped).

| Parameter | Set / Show Opcodes | Allowed Range & Step | Wire Encoding (`raw`) | Decode Formula |
|---|---|---|---|---|
| **Fine Gain** | `0x0036` / `0x0071` (`0x014B` cfg) | `[min_gain, ~1.0]`, step `1 / 196608` (`5.086263020833333e-6`); clamped `raw >= fine_gain_min` (default `88437` = `0.45`, max `196607`) | `u32` `idx` (`88437..=196607`) | `raw as f64 * (1.0 / 196608.0)` |
| **Shaping Rise Time** | `0x004B` / `0x008F` | `0.8..=23.0 us`, step `0.2 us` (`IDM-200` `ver[3]=='M'` lists `3.2..=23.0`) | `u32` `idx + 4` (`4..=115`) | `raw as f64 * 0.2` us |
| **Shaping Flat Top** | `0x004A` / `0x008E` | `0.3..=2.4 us`, step `0.1 us` | `u32` `idx + 3` (`3..=24`) | `raw as f64 * 0.1` us |
| **Flat-Top / All Correction** | `0x0029`, `0x0028` / `0x0064` | `-1.0..=0.9921875`, step `1/128` (`0.0078125`) | `u32` `idx` (`0..=255`) | `(raw as i32) as f64 * 0.0078125` |
| **Collection Delay** | `0x0030` / `0x006B` | `0.2..=6.3 us`, step `0.1 us` | `u32` `idx + 2` (`2..=63`) | `raw as f64 * 0.1` us |
| **BLR Time Constant** | `0x0027` / `0x0060` | `10.0..=100.0`, step `1.0` | `floor((1.0 - exp(-0.1 / tc)) * 2048.0 + 0.5)` | `floor((0.1 / -ln(1.0 - raw / 2048.0)) + 0.5)` |
| **Cooler Drive Voltage** | `0x01A7` | `0.0..=12.5 V` (clamped) | `trunc(volts * 1000.0)` clamped `0..=12500` mV | — |
| **Auxiliary Threshold** | `0x01B2` / `0x01B3` | `0.0..=4.98046875`, step `1/51.2` (`0.01953125 = 5/256`) | `Cmd(0x01B2, idx, ch)` (`0..=255`) | `raw as f64 * 0.01953125` |
| **Sample Threshold** | `0x0052` / `0x0097` | Normalized `(-1.0, 1.0)` step `2^-23` (`1.1920928955078125e-7`) OR raw `[-8388608, 8388607]` step `1.0` | Normalized: `idx < 0x800000 ? 0x800000 - idx : idx - 0x800000`; Raw: `trunc(v)` | `QueryUInt2(0x0097)` -> `(enabled, raw)` |
| **Live / Real Time & Presets** | `0x003E`/`0x003F`/`0x0056`/`0x0057` / `0x007D`..`0x009C` | `u32` ticks | **`20 ms` ticks (`50 ticks/s`)** | `ticks * 20 ms` |

---

### 2.7 USB CONNECTIONS-32 Command Matrix (Opt-in `feature = "ascii"`)

Gated behind the opt-in `ascii` Cargo feature (disabled by default; typed async Rust APIs cover all hardware controls directly). All **461** command IDs (`0x0001..=0x03AB`) are grouped below by wire protocol class and domain. Every command ID is **identical** to its binary USB opcode unless explicitly noted.

#### 2.7.1 Mode Switching, Acquisition, Memory & Data Control

| ID (Hex) | ASCII Command | Wire Call | Behavior / Side Effects / Response |
|---:|---|---|---|
| `0x0002` | `CLEAR` | `Cmd(0x0002, 0, 0x8000)` | Clears spectrum & counters (all 32,768 ch) |
| `0x0003` | `CLEAR_ALL` | `Cmd(0x0003, 0, 0x8000)` | Clears data, counters, presets, ROIs |
| `0x0004` | `CLEAR_COUNTER` | `Cmd(0x0004)` | Clears live/real timers |
| `0x0005` | `CLEAR_DATA` | `Cmd(0x0005, 0, 0x8000)` | Clears spectrum channels |
| `0x0006` | `CLEAR_PRESETS` | `Cmd(0x0006)` | Clears all presets |
| `0x0007` | `CLEAR_ROI` | `Cmd(0x0007, start, chans)` | 0 args uses `(m_nWinStart, m_nWinChans)`; 2 args uses `(arg0, arg1)` |
| `0x0048` | `SET_ROI` | `Cmd(0x0048, start, chans)` | Sets hardware ROI flags (bit 31) |
| `0x0085` / `0x008C` | `SHOW_NEXT` / `SHOW_ROI` | `QueryUInt2(cmd)` | Returns `Format16x2(start, width)` (`$C...`) |
| `0x0042` | `SET_MODE_PHA` | `Cmd(0x0003)` then `Cmd(0x0042)` | Sets shared `eOperatingMode = 4` during switch, then `0` (`ePHA`) on success (restores prior mode on error) |
| `0x0044` | `SET_MODE_SAMPLE` | `Cmd(0x0003)` then `Cmd(0x0044)` | Switches to `eOperatingMode = 1` (`eSAMPLE`) |
| `0x01A8` | `SET_MODE_LIST` | `Cmd(0x01A8)` | Switches to `eOperatingMode = 2` (`eLIST`) (no `CLEAR_ALL`!) |
| `0x0083` | `SHOW_MODE` | `QueryUInt(0x0083)` | `0` -> `"PHA"`, `1` -> `"SAM"`, `2` -> `"LIS"` (`FormatASCII`) |
| `0x00A5` | `START` | `Cmd(0x00A5)` | Starts acquisition |
| `0x00A9` | `STOP` | `Cmd(0x00A9)` | Stops acquisition |
| `0x005D` | `SHOW_ACTIVE` / `SHOW_ACTIVE_DEVICES` | `QueryUInt(0x005D)` | `Format16` (`0` or `1`) |
| `0x0093` | `SHOW_STATUS` | `QueryUInt4(0x0093)` | Returns `[live_20ms, true_20ms, active_flag, hv_stat]` -> `FormatStat` (`$M...`, 36 B) |
| `0x002B` | `SET_DATA` | `Cmd(0x002B, start, chans, val)` | 1 arg uses window; 3 args validates `start < 0x8000` & `chans > 0` |
| `0x0079` / `0x0086` | `SHOW_INTEGRAL` / `SHOW_PEAK` | `QueryUInt(0x70)` (if 0 args) + `QueryUInt(cmd, start, chans)` | `Format32` (`$G...`) |
| `0x0087` | `SHOW_PEAK_CHANNEL` | `QueryUInt(0x70)` (if 0 args) + `QueryUInt(0x0087, start, chans)` | `Format16` (`$C...`) |
| `0x0144` | `SHOW_INTEGRAL_NET` | `QueryFloat(0x0144, start, chans)` | `FormatFloat("INTEG_NET", f)` |
| `0x01AB` | `CLEAR_LIST` | `Cmd(0x01AB, 0, 0x8000)` | Clears List Mode buffer |
| `0x01A9` / `0x01AA` | `SET_PRESETS_LIST` / `SHOW_PRESETS_LIST` | `Cmd(0x01A9, val)` / `QueryUInt(0x01AA)` | List Mode preset (`Format32`) |
| `0x01AC` / `0x01AD` / `0x01AE` | `ENABLE`/`DISABLE`/`SHOW_COUNTER_LIST` | `Cmd(cmd, idx)` / `QueryUInt(0x01AE, idx)` | List counter enable/status (`FormatBool`) |
| `0x01B0` / `0x01B1` | `SET`/`SHOW_DEADTIME_EXTENSION` | `Cmd(0x01B0, val)` / `QueryUInt(0x01B1)` | Deadtime extension (`Format32`) |

#### 2.7.2 High Voltage, Amplifier, Shaping, PZ, BLR, Gate & ADC Controls

| ID (Hex) | ASCII Command | Wire Call | Scaling / Notes / Response |
|---:|---|---|---|
| `0x0015` / `0x000C` | `ENABLE_HV` / `DISABLE_HV` | `Cmd(0x0015)` / `Cmd(0x000C)` | Enables / disables HPGe bias supply |
| `0x003B` | `SET_HV` | `Cmd(0x003B, volts)` | Target voltage (`0..=5000` V per `MINMAX[18]`) |
| `0x0076`..`0x0078` | `SHOW_HV` / `SHOW_HV_ACTUAL` / `SHOW_HV_TARGET` | `QueryUInt2(cmd)` | Returns `(volts, status_bits)` (`bit 0`: polarity `0=POS/1=NEG`, `bit 1`: overload active-low `0=overload/1=normal`, `bit 2`: HV enabled `1=on`) -> `Format16x2` |
| `0x00F4` / `0x00D1` / `0x012D` | `SET`/`SHOW`/`CONFIGURE_HV_POLARITY` | `Cmd(0x00F4, p)` / `QueryUInt(0x00D1)` | `0` -> `"NEG"`, non-zero -> `"POS"` |
| `0x00D2` / `0x00D3` | `SHOW`/`CLEAR_HV_HEALTH` | `QueryUInt(0x00D2)` / `Cmd(0x00D3)` | HV health word (`Format16`) |
| `0x00D7` / `0x00F3` | `SHOW`/`SET_HV_RECOMMEND` | `QueryString(0x00D7, 0x80)` / `Cmd(0x00F3, str)` | Recommended HV string |
| `0x0155` / `0x0156` | `SET`/`SHOW_HV_CALIBRATION` | `Cmd(0x0155, a, b)` / `QueryUInt(0x0156, idx)` | `FormatLong("HV_CALI", val)` |
| `0x004C`..`0x004E`, `0x00D6` | `SET_SHUTDOWN` / `_ORTEC` / `_TTL` / `_SMART` | `Cmd(0x004C, m)` / `Cmd(0x4D/0x4E/0xD6)` | HV shutdown polarity/mode |
| `0x0090` / `0x0091` | `SHOW_SHUTDOWN` / `SHOW_SHUTDOWN_ACTUAL` | Local `"0SMA"` / `QueryUInt(0x0091)` | `0x0090` always returns `"0SMA"`; `0x0091` returns `FormatBool` |
| `0x00F9` / `0x00FA` | `SET`/`SHOW_SHUTDOWN_TEMPERATURE` | `Cmd(0x00F9, f32)` / `QueryFloat(0x00FA)` | `FormatFloat("SHUT_TEMP", f)` |
| `0x0113`..`0x0115` | `ENABLE`/`DISABLE`/`SHOW_HV_DIM` | `Cmd` / `QueryUInt` (`FormatBool`) | HV dim mode |
| `0x0035` / `0x0070` | `SET`/`SHOW_GAIN_CONVERSION` | `Cmd(0x0035, ch)` / `QueryUInt(0x0070)` | `512, 1024, 2048, 4096, 8192, 16384` (`Format16`) |
| `0x0034` / `0x006F` / `0x014C` | `SET`/`SHOW`/`CONFIGURE_GAIN_COARSE` | `Cmd(0x0034, g)` / `QueryUInt(0x006F)` | `1, 2, 4, 8, 16, 32` (`Format16`) |
| `0x0036` / `0x0071` / `0x014B` | `SET`/`SHOW`/`CONFIGURE_GAIN_FINE` | `Cmd(cmd, raw)` / `QueryUInt(0x0071)` | Step `1/196608`, min `m_nFineGainMin` (`88437`) -> `FormatFloat("GAIN_FINE", g)` |
| `0x0037` / `0x0038` / `0x0072` | `SET_GAIN_NEGATIVE` / `_POSITIVE` / `SHOW_GAIN_POLARITY` | `Cmd(0x37/0x38)` / `QueryUInt(0x0072)` | `0` -> `"NEG"`, non-zero -> `"POS"` |
| `0x01A4` / `0x01A5` | `SET`/`SHOW_GAIN_FAST` | `Cmd(0x01A4, g)` / `QueryUInt(0x01A5)` | Fast-channel gain (`Format16`) |
| `0x004B` / `0x008F` | `SET`/`SHOW_SHAPING_RISETIME` | `Cmd(0x004B, idx+4)` / `QueryUInt(0x008F)` | `0.8..=23.0 us` step `0.2 us` (`raw = 4..=115`) |
| `0x004A` / `0x008E` | `SET`/`SHOW_SHAPING_FLATTOP` | `Cmd(0x004A, idx+3)` / `QueryUInt(0x008E)` | `0.3..=2.4 us` step `0.1 us` (`raw = 3..=24`) |
| `0x039B` / `0x03A2` | `SET`/`SHOW_SHAPING_CUSP` | No-op / Constant `1.0` | `FormatFloat("SHAP_CUSP", 1.0)` |
| `0x0028` / `0x0029` / `0x0064` / `0x0065` | `SET_CORRECTION_ALL` / `_FLATTOP` / `SHOW_CORRECTION_FLATTOP` / `_ALL` | `Cmd(cmd, idx)` / `QueryUInt(0x0064)` / `Cmd(0x0065)` | `-1.0..=0.9921875` step `1/128` (`0..=255`) |
| `0x0030` / `0x006B` | `SET`/`SHOW_DELAY_COLLECTION` | `Cmd(0x0030, idx+2)` / `QueryUInt(0x006B)` | `0.2..=6.3 us` step `0.1 us` (`raw = 2..=63`) |
| `0x0046` / `0x0089` | `SET`/`SHOW_PZADJUST` | `Cmd(0x0046, val)` / `QueryUInt2(0x0089)` | `0x89` returns `(enabled, val)` -> `PZ_ENA`/`PZ_DISA` |
| `0x00A8` / `0x00AB` | `START`/`STOP_PZADJUST_AUTOMATIC` | `Cmd(0x00A8)` / `Cmd(0x00AB)` | Starts/stops Auto-PZ |
| `0x0018` / `0x000E` / `0x0019` / `0x000F` / `0x0130` | `ENA`/`DIS_PZADJUST_AUTOMATIC` / `_NEEDED` / `CONFIGURE_PZADJUST_AUTOMATIC` | `Cmd(cmd)` / `Cmd(0x0130, v)` | Auto-PZ control |
| `0x0047` / `0x008B` | `SET`/`SHOW_PZADJUST_DELAY` | `Cmd(0x0047, v)` / `QueryUInt(0x008B)` | PZ delay (`FormatBool`) |
| `0x00A6` / `0x00A7` / `0x00AA` / `0x0016` / `0x000D` | `START_FLATTOP_AUTOMATIC` / `START_OPTIMIZE` / `STOP_OPTIMIZE` / `ENA`/`DIS_OPTIMIZE_NEEDED` | `Cmd(cmd)` (`0xAA` also sends `Cmd(0x00AB)`!) | Flat-top optimization (`STOP_OPTIMIZE` sends `0xAA` then `0xAB`) |
| `0x0027` / `0x0060` | `SET`/`SHOW_BLRESTORE` | `Cmd(0x0027, raw)` / `QueryUInt(0x0060)` | `10..=100`, exponential/log conversion (§2.6) |
| `0x0013` / `0x000A` / `0x005F` | `ENA`/`DIS`/`SHOW_BLRESTORE_AUTOMATIC` | `Cmd(0x13/0x0A)` / `QueryUInt(0x005F)` | Auto-BLR (`FormatBool`) |
| `0x012A` / `0x012B` / `0x012C` | `ENA`/`DIS`/`SHOW_LFR` | `Cmd` / `QueryUInt` (`FormatBool`) | Low-frequency rejecter |
| `0x0040` / `0x0081` | `SET`/`SHOW_LLDISCRIMINATOR` | `Cmd(0x0040, ch)` / `QueryUInt(0x0081)` | LLD channel (`Format16`) |
| `0x0058` / `0x009D` | `SET`/`SHOW_ULDISCRIMINATOR` | `Cmd(0x0058, ch)` / `QueryUInt(0x009D)` | ULD channel (`Format16`) |
| `0x00EF`..`0x00F1`, `0x0116`, `0x03AB` | `SET_GATE_OFF`/`_COINCIDENT`/`_ANTICOINCIDENT`/`_INHIBIT`, `SET_GATE n` | `Cmd(0xEF / 0xF0 / 0xF1 / 0x116)` | `0`=`0xEF`, `1`=`0xF0`, `2`=`0xF1`, `3`=`0x116` *(single-frame gate opcode only)* |
| `0x00F2` | `SHOW_GATE` | `QueryString(0x00F2, 0x80)` | Maps `"OFF"`->`"0OFF"`, `"COI"`->`"1COI"`, `"ANT"`->`"2ANT"`, `"INH"`->`"3INH"` |
| `0x00B7` / `0x00B8` / `0x00B9` | `ENA`/`DIS`/`SHOW_GATE_ROUTE` | `Cmd` / `QueryUInt` (`FormatBool`) | Gate routing |

#### 2.7.3 Presets, Stabilizer & Peak Alignment

| ID (Hex) | ASCII Command | Wire Call | Notes / Response |
|---:|---|---|---|
| `0x003E`/`0x003F`/`0x007D`/`0x007F`/`0x0080` | `SET`/`SHOW_LIVE` / `_PRESET` / `_REMAINING` | `Cmd(cmd, ticks)` / `QueryUInt(cmd)` | 20 ms ticks (`Format32`) |
| `0x0056`/`0x0057`/`0x009A`/`0x009B`/`0x009C` | `SET`/`SHOW_TRUE` / `_PRESET` / `_REMAINING` | `Cmd(cmd, ticks)` / `QueryUInt(cmd)` | 20 ms ticks (`Format32`) |
| `0x003C`/`0x007A`/`0x007B` | `SET`/`SHOW_INTEGRAL_PRESET` / `_REMAINING` | `Cmd(0x3C, v)` / `QueryUInt` | `Format32` |
| `0x0045`/`0x0088` | `SET`/`SHOW_PEAK_PRESET` | `Cmd(0x45, v)` / `QueryUInt(0x88)` | `Format32` |
| `0x0017`/`0x00B4`/`0x00B5` | `ENA`/`DIS`/`SHOW_OVERFLOW_PRESET` | `Cmd` / `QueryUInt` (`FormatBool`) | Overflow preset |
| `0x00E2`/`0x00E3`/`0x00E4`/`0x00E5`/`0x00E6`/`0x00E7`/`0x00E8`/`0x00E9` | `SET_MDA_PRESET` (`0xE2`), `CLEAR_MDA_PRESET` (`0xE3`), `SET_MDA_COEF` (`0xE4`), `SHOW_MDA_PRESET` (`0xE5`), `SHOW_MDA_COEF` (`0xE6`), `SET_MDA_ROI` (`0xE7`), `SHOW_MDA_ROI` (`0xE8`), `SHOW_MDA` (`0xE9`) | `Cmd(f32, idx)` / `Cmd(0xE3, idx)` / `Cmd(f1,f2,f3)` / `QueryFloat` / `QueryUInt` | Multi-nuclide MDA preset (default slot `20` if 1 arg on `0xE2` / 0 args on `0xE3`; slot `0` default on `0xE5`/`0xE9`) |
| `0x00EA`..`0x00EE` | `SET`/`SHOW_UNCERTAINTY` / `_PRESET` / `SET`/`SHOW_ROI_UNCERTAINTY` | `Cmd(0xEA, f32)` / `QueryFloat(0xEB/0xEE)` / `Cmd(0xEC, s, w)` / `QueryUInt2(0xED)` | Statistical uncertainty preset (`UNCE_PRES` / `UNCE`) |
| `0x0014`/`0x000B`/`0x001E`/`0x0074` | `ENA`/`DIS`/`INIT`/`SHOW_GAIN_STABILIZATION` | `Cmd` / `QueryUInt` (`FormatBool`) | Gain stabilizer |
| `0x0032`/`0x0033`/`0x0039`/`0x003A`/`0x006D`/`0x006E`/`0x0073`/`0x0075` | `SET`/`SHOW_GAIN_ADJUSTMENT`/`_CHANNEL`/`_PRESET`/`_WIDTH` | `Cmd(cmd, i32)` / `QueryUInt` | `0x6D` -> `GAIN_ADJ`, `0x6E`/`0x75` -> `Format16`, `0x73` -> `Format32` |
| `0x001C`/`0x0012`/`0x001F`/`0x00A3` | `ENA`/`DIS`/`INIT`/`SHOW_ZERO_STABILIZATION` | `Cmd` / `QueryUInt` (`FormatBool`) | Zero stabilizer |
| `0x0059`..`0x005C`/`0x00A0`..`0x00A2`/`0x00A4` | `SET`/`SHOW_ZERO_ADJUSTMENT`/`_CHANNEL`/`_PRESET`/`_WIDTH` | `Cmd(cmd, i32)` / `QueryUInt` | `0xA0` -> `ZERO_ADJ`, `0xA1`/`0xA4` -> `Format16`, `0xA2` -> `Format32` |
| `0x0100` / `0x0101` | `SET`/`SHOW_PEAK_ALIGNMENT` | `Cmd(0x0100, mode)` / `QueryUInt2(0x0101)` | `0` -> `PEAK_ALIGN_AUTO`, non-zero -> `PEAK_ALIGN_MAN` (`FormatLong`) |

#### 2.7.4 Cooler, Telemetry (`VMON`/`HPRDS`), Neutron, Dose, Audio, Nuclide ID & Calibration

| ID (Hex) | ASCII Command | Wire Call | Notes / Response |
|---:|---|---|---|
| `0x0168`/`0x0169`/`0x0167` | `ENA`/`DIS`/`SHOW_COOLER` | `Cmd` / `QueryUInt` (`FormatBool`) | Cryocooler power |
| `0x015F` | `SET_SETPOINT_COOLER` | `Cmd(0x015F, kelvin)` | Cooler setpoint (`90..=150` K) |
| `0x01A7` | `SET_VOLTAGE_COOLER` | `Cmd(0x01A7, mv)` | `0.0..=12.5 V` -> `0..=12500` mV |
| `0x0189`..`0x018C` | `SHOW`/`SET`/`DIS`/`ENA_STATUS_COOLER` | `QueryString` / `Cmd(str)` / `Cmd` | Cooler status |
| `0x0194`..`0x0196`, `0x019A`, `0x0160`, `0x01BB` | `SHOW`/`SET`/`LIST_CONTROLLER_COOLER`, `SHOW`/`SET_PARAMETER_COOLER`, `SHOW_VERSION_COOLER` | `QueryUInt` / `QueryString` / `Cmd` | Cooler controller & parameters |
| `0x01D1` | `SET_COOLER_BINARY` | Raw `USBDialog`: `[0x01D1_le16, 0x0002_le16, nBytes: u8, bytes...]` (`nBytes + 5` B TX) | Decodes hex ASCII arg to raw bytes (max 250 B) |
| `0x01D2` | `SHOW_COOLER_BINARY` | Raw `USBDialog`: `[0x01D2_le16, 0x0081_le16, arg_be32]` (`8` B TX -> `0x81` B RX `[mac, mic, nBytes, data[0..126]]`) | Encodes `nBytes` as uppercase hex ASCII |
| `0x00FC` | `SHOW_DETECTOR_TEMPERATURE` | `QueryFloat(0x00FC)` | `FormatFloat("DET_TEMP", f)` |
| `0x0158` | `SHOW_VMON` | `QueryString(0x0158, idx, 0x80)` | ASCII VMON channel string |
| `0x01CB` | `SHOW_VMON_BINARY` | `QueryStringByUInt(0x01CB, 9, 0xC4)` (args `9`/`10` -> `CoolerStatus`) or `QueryStringByUInt(0x01CB, 3, 0x5E)` (arg `3` -> `Vmon3Status`) | See §2.5.1 & §2.5.2 |
| `0x0193` / `0x01CC` | `SHOW_HPRDS` / `SHOW_HPRDS_BINARY` | `QueryStringByUInt(0x0193, idx, 0x80)` / `QueryStringByUInt(0x01CC, idx, 0x2F)` | ASCII or 47-byte `HprdsStatus` (§2.5.3) |
| `0x0066` | `SHOW_CRM` | `QueryUInt(0x0066, idx)` (`idx=0` default; `idx=3` ONLY on PIDs `0x3E`/`0x3F`) | `FormatLong("CRM", val)` (`idx=2` is neutron CRM) |
| `0x014A`/`0x014F`/`0x0150`/`0x0162`/`0x0163`..`0x0166` | `SHOW_DOSE`, `SET`/`SHOW_DOSE_MAXIMUM`/`_COUNT`/`_LEVEL`/`_COEFFICIENT` | `QueryFloat` / `Cmd(f32, idx)` / `QueryString` | Dose telemetry & coefficients |
| `0x0180`/`0x01A6`/`0x01BF`..`0x01C2`/`0x01CD`..`0x01D0` | `SHOW_NEUTRON_COUNT`, `SET_CONFIGURATION_NEUTRON`, `SET`/`SHOW_PARAMETER_NEUTRON`, `SHOW_HV_NEUTRON`, `SHOW_TEMPERATURE_NEUTRON`, `SET`/`SHOW_SNUM_NEUTRON`, `SHOW`/`SET_CALIBRATION_NEUTRON` | `QueryUInt` / `QueryFloat` / `QueryString` / `Cmd` | He-3 / neutron channel controls & telemetry |
| `0x016A` / `0x0187` / `0x0188` | `SHOW_BATTERY_LIFE`, `SHOW`/`SET_PARAMETER_CHARGER` | `QueryUInt(0x016A, idx)` / `QueryUInt(0x0187, a, b)` / `Cmd(0x0188, a, b, c)` | Battery & charger telemetry |
| `0x01BC` | `SHOW_GPS` | `QueryString(0x01BC, idx, 0x80)` | GPS string |
| `0x0131`..`0x0136` | `SET`/`SHOW`/`LIST_HEADPHONE_VOLUME` & `_SPEAKER_VOLUME` | `Cmd(cmd, 0..3)` / `QueryUInt(cmd)` | `0`=Mute, `1`=Soft, `2`=Medium, `3`=Loud (`HEAD_VOL` / `SPEAKER_VOL`) |
| `0x0137`..`0x013C` | `ENA`/`DIS`/`SHOW_CLICKER`, `SET`/`SHOW`/`LIST_CLICKER_SENSITIVITY` | `Cmd` / `QueryUInt` | `0`=Maximum, `1`=High, `2`=Medium, `3`=Low (`CLICK_SENS`) |
| `0x0157`..`0x015E`, `0x014D`, `0x017B`, `0x017E`, `0x019C` | `SHOW_MODE_CALIBRATION`, `ENA`/`DIS`/`SHOW_CALIBRATION_AUTOMATIC`, `SHOW_CALIBRATION_INTERVAL` (`0x015C`), `SET_CALIBRATION_INTERVAL` (`0x015D`), `LIST_CALIBRATION_INTERVAL` (`0x015E`), `SET_CALIBRATION_FACTORY`, `RESTORE_CALIBRATION`, `SET_CALIBRATION_ADJUSTMENT`, `RESTORE_CALIBRATION_ENERGY` | `Cmd` / `QueryUInt` / `Cmd(f32)` | `CAL_INTE`: `0`=30min, `1`=60min, `2`=90min, `3`=120min |
| `0x00C5`..`0x00CF`, `0x00D0`, `0x0145`..`0x0149`, `0x016B`..`0x016D`, `0x01A1`..`0x01A2`, `0x01C9`..`0x01CA` | `SET`/`SHOW_ID`, `SET`/`SHOW_NUCLIDE_*`, `CLEAR_NUCLIDE_ALL` (`0x00D0`), `DO_ID`, `SHOW_REPORT`, `SHOW_REPORT_LINES`, `SHOW_VERSION_IDENTIFIER`, `SHOW_LINE_IDENTIFIER`, `SHOW_BOOLEAN_IDENTIFIER`, `SHOW_INTEGRAL_IDENTIFIER`, `SHOW_RATIO_IDENTIFIER`, `SHOW_ISOTOPE_COUNT`, `SHOW_ISOTOPE`, `SET`/`SHOW_MODE_IDENTIFIER` | `Cmd(0x00D0)` / `QueryFloat3(0x146/0x148/0x149, idx)` / `QueryString(0x16C, idx)` / `QueryUInt(0x16D, idx)` / `Cmd(0x16B)` | Nuclide & isotope identification suite (`LINE_IDENT`, `INTEG_IDENT`, `RATIO_IDENT`) |

#### 2.7.5 System, Clock, Stored Spectra, InSight/Sample, Monitors, `LIST_*` & `VERIFY_*`

| ID (Hex) | ASCII Command | Wire Call / Local Behavior | Response |
|---:|---|---|---|
| `0x009E` / `0x009F` | `SHOW_VERSION` / `SHOW_VERSION_LOGIC` | `QueryString(cmd, 0x80)` | `FormatASCII` (e.g. `"DETX-..."`) |
| `0x0092` / `0x004F` | `SHOW_SNUM` / `SET_SNUM` | `0x92`: local USB serial descriptor; `0x4F`: `Cmd(0x4F, str)` | `FormatASCII` |
| `0x00D4`/`0x00D5`/`0x00F7`/`0x00F8`/`0x0109` | `SET`/`SHOW_DETECTOR_SNUM`, `_MODEL`, `SHOW_DETECTOR_VERSION` | `Cmd(str)` / `QueryString` | Smart-detector metadata |
| `0x002D`/`0x002E`/`0x0053`/`0x0054`/`0x0068`/`0x0069`/`0x0098`/`0x0099` | `SET`/`SHOW_DATE`, `_DATE_START`, `_TIME`, `_TIME_START` | `Cmd(cmd, a, b, c)` / `QueryUInt3(cmd)` | Date wire order `(day, month, year_2digit)` (`& 0xFF`); Time `(hour, min, sec)` -> `FormatDateTime` (`$F...`) |
| `0x002C` / `0x0067` | `SET`/`SHOW_DATA_APPLICATION` | `Cmd(0x002C, key, val)` / `QueryString(0x0067, key, 0xB4)` | Key-value app data store |
| `0x00C1`..`0x00C3`, `0x0161` | `SHOW_MONITOR_MAXIMUM`, `_LABEL`, `_VALUE`, `_LIVE` | `QueryUInt(0xC1)` / `QueryString(cmd, idx, 0x80)` | Monitor channels |
| `0x00DC`/`0x00DD`/`0x00DF`/`0x00FB`/`0x0125`/`0x0020` | `SHOW_SPECTRUM_COUNT`, `CLEAR_SPECTRUM_ALL`, `WRITE_SPECTRUM`, `SHOW_SPECTRUM_ID`, `SHOW_SPECTRUM_DIR`, `MOVE` | `QueryUInt` / `Cmd` / `QueryString` | On-board stored spectra |
| `0x0126` | `SHOW_SPECTRUM_RAW` | `QueryData(0x0126, page << 10, 0x400, bFlashCache)` -> 64-byte hex slice | 4,096-byte cached flash page readout |
| `0x0026`/`0x0031`/`0x003D`/`0x0049`/`0x0050`..`0x0052`/`0x0055`/`0x006C`/`0x007C`/`0x008D`/`0x0094`..`0x0097`/`0x00BA` | `SAMPLE`, `SET`/`SHOW_DELAY_SAMPLE`, `_LENGTH_SAMPLE`, `_ROI_SAMPLE`, `_THRESHOLD_*` (`0x94`=AUTO, `0x95`=NEG, `0x96`=POS, `0x97`=SAMPLE), `_TRIGGER_SAMPLE` | `Cmd` / `QueryUInt` | InSight waveform capture (`0xBA`: `0`=`0LLD`, `1`=`1PKD`, `2`=`2RANDOM`, `3`=`3GATE`, else `????`) |
| `0x0061` / `0x0062` | `SHOW_CONFIGURATION` / `SHOW_CONFIGURATION_MASK` | `QueryString(0x61, arg, 0x80)` / Local `0x7FFFFFFF`, `0x80000000` | `$J...` / `CONF_MASK 02147483647 02147483648\n` |
| `0x039E` | `SHOW_FEATURES` | Local `m_ulFeatureMask1..4` | `FEATURES <w0> <w1> <w2> <w3>\n` |
| `0x039C` / `0x03A4` | `SET_WINDOW` / `SHOW_WINDOW` | Local (`start + chans <= 0x8000`) | `Format16x2(m_nWinStart, m_nWinChans)` |
| `0x039D`/`0x03A1`/`0x0397`/`0x039A` | `SHOW`/`SET_DEVICE` & `_SEGMENT` | Local (`1`, resets window on SET) | `Format8(1)` |
| `0x039F`/`0x03A0` | `SHOW_RADIX` / `SHOW_REMOTE` | Local `"BIN"` / `FormatBool(0)` | — |
| `0x038A`..`0x0395`, `0x03AA`, `0x019F`, `0x0196`, `0x01B7`, `0x01B8` | `LIST_*` (`BLRESTORE`, `CORR_FLAT`, `GAIN_COAR`, `GAIN_CONV`, `GAIN_FINE`, `HV`, `ROI_SAMP`, `SHAP_CUSP`, `SHAP_FLAT`, `SHAP_RISE`, `SHUTDOWN`, `TRIG_SAMP`, `GATE`, `SETTING`, `CONTROLLER_COOLER`, `CONFIGURATION_GM`, `AUXILIARY_POWER`) | Local strings (some depend on `bInMCAMode` & `PID 0x31`) or `QueryString(cmd, 0x20)` (`0x196`, `0x1B7`, `0x1B8`, `0x394`) | Raw keyword lines (`\n`-terminated) |
| `0x03A7`..`0x03A9` | `VERIFY_CORRECTION_FLATTOP`, `VERIFY_SHAPING_FLATTOP`, `VERIFY_SHAPING_RISETIME` | Local `VerifyValue(v + delta * step)` | `FormatFloat` (`CORR_FLAT`, `SHAP_FLAT`, `SHAP_RISE`) |
| `0x0385`..`0x0389`, `0x0396`, `0x0398`, `0x0399`, `0x039B`, `0x03A6` | `COMPUTER`, `DIS`/`ENA_REMOTE`, `DIS`/`ENA_TRIG_SPEC`, `RESET_REMOTE`, `SET_DISPLAY`, `SET_RADIX_BINARY`, `SET_SHAPING_CUSP`, `TERMINAL` | No-op success | `%000000069` |
| `0x0023`, `0x002A`, `0x0082`, `0x00AD`, `0x00AE`, `0x00B0`..`0x00B3` | `READ`, `SET_CONFIGURATION_UART`, `SHOW_MARKER`, `TEST_PZADJUST`, `WRITE`, `WRITE/READ/ERASE_FILE_FLASH`, `EEPROM` | Rejected explicitly | `errMac = 0x83, errMic = 0x85` |

*(Additional diagnostic/specialty pass-through IDs: `0x0001` `BACKDOOR`, `0x0009`/`0x0022`/`0x00B6` Flash file/erase, `0x001D`/`0x0025` `INITIALIZE`/`RESET`, `0x002F`/`0x006A` `DEBUG`, `0x0041`/`0x0043`/`0x0084` `MARKER`/`MODE_TEST`, `0x00AC` `TEST`, `0x00BC`/`0x00BD`/`0x00BF`/`0x00C0` `FRONTEND_BYPASS`/`ZDT`, `0x00DA`/`0x00DB` `TCCOMP`, `0x00F5`/`0x00F6`/`0x0102`..`0x0112`/`0x0120`..`0x0128`/`0x013D`..`0x0143`/`0x0151`..`0x0154`/`0x0182`..`0x0183`/`0x018D`/`0x018F`..`0x0192`/`0x0197`..`0x019E`/`0x01A0`/`0x01A3`/`0x01AE`..`0x01BA`/`0x01BD`..`0x01BE`/`0x01C3`..`0x01C8` all route straight through `Cmd` / `QueryUInt` / `QueryString` using their exact command ID as opcode.)*

---

## 3. Part II — Network HTTP/JSON `Detective-X` (`/remote/v1/...`)

Network-connected `Detective-X` instruments expose a lightweight REST/JSON interface over HTTP (default TCP port **`80`**; HTTPS optionally supported when fronted by TLS).

### 3.1 Base URL Normalization & Endpoint Table

- Bare host/IP inputs without a scheme (e.g. `"192.168.1.50"` or `"192.168.1.50:8080"`) are normalized to `"http://<address>"` with trailing `/` stripped.
- Stock `Detective-X` requires no authentication; optional HTTP `Authorization: Bearer <token>` and opt-in TLS certificate relaxation (`accept_invalid_certs`) may be configured by callers.
- Proxy environment variables should be bypassed (`no_proxy`) for local-LAN instruments.

| Method | Path | Request Body | Idempotent? | Purpose |
|---|---|---|---|---|
| `GET` | `/remote/v1/instrumentStatus` | None | Yes | Health probe, battery %, HPGe crystal temperature (K), optional GPS `[lat, lon]` |
| `GET` | `/remote/v1/calibration` | None | Yes | Energy calibration polynomial coefficients (ascending `[a0, a1, ...]`, keV) |
| `GET` | `/remote/v1/measurement/spectrum` | None | Yes | Accumulated channel counts (`Vec<f64>`, typically 16,384 ch) + ISO-8601 `LiveTime`/`RealTime` |
| `GET` | `/remote/v1/measurement/doseCountRate` | None | Yes | Gamma (required) and Neutron (optional) `"Current"` count rates (`cps`) and dose rates |
| `PUT` | `/remote/v1/remote/acq/start` | Empty | **No** | Starts spectrum acquisition (`409`/`423` if already acquiring) |
| `PUT` | `/remote/v1/remote/acq/stop` | Empty | **No** | Stops spectrum acquisition |
| `PUT` | `/remote/v1/remote/acq/clear` | Empty | **No** | Clears accumulated spectrum and timers |

```mermaid
sequenceDiagram
  participant Client as Rust HTTP Client
  participant DX as Detective-X (/remote/v1)

  Note over Client,DX: Non-Destructive Connect & Calibration
  Client->>DX: GET /remote/v1/instrumentStatus
  DX-->>Client: 200 OK (Battery, CrystalTemperature K, Coordinates)
  Client->>DX: GET /remote/v1/calibration
  DX-->>Client: 200 OK (Polynomial [a0, a1, ...]) or 404 (uncalibrated)

  Note over Client,DX: Acquisition Control & Polling
  Client->>DX: PUT /remote/v1/remote/acq/start
  alt Idle
    DX-->>Client: 200 OK
  else Already Running
    DX-->>Client: 409 Conflict / 423 Locked -> AlreadyAcquiring
  end
  loop Measurement Polling
    Client->>DX: GET /remote/v1/measurement/spectrum
    DX-->>Client: 200 OK (ChannelData, LiveTime, RealTime)
    Client->>DX: GET /remote/v1/measurement/doseCountRate
    DX-->>Client: 200 OK (Gamma/Current + optional Neutron/Current)
  end
  Client->>DX: PUT /remote/v1/remote/acq/stop
  DX-->>Client: 200 OK
```

---

### 3.2 Exact PascalCase JSON Schemas & Validation Rules

All outer containers use **`PascalCase`** field names, whereas inner `DoseRate` and `CountRate` value/unit objects use **`lowercase`** (`"unit"`, `"value"`).

#### 3.2.1 `GET /remote/v1/instrumentStatus`
```json
{
  "InstrumentStatus": {
    "Battery": 87.6,
    "CrystalTemperature": 298.15,
    "Coordinates": [52.52, 13.405]
  }
}
```
- **`Battery` (`f64`):** Valid iff finite and `>= 0.0` -> rounded `u8` clamped to `0..=100`; negative or non-finite maps to `None`.
- **`CrystalTemperature` (`f64`):** Reported as a bare **Kelvin** value. Valid iff finite and `> 0.0` -> converted to Celsius as `K - 273.15`; `<= 0.0` or non-finite maps to `None`.
- **`Coordinates` (`Vec<f64>`, `#[serde(default)]`):** Optional `[latitude, longitude]` pair in decimal degrees. Valid iff `len >= 2`, both finite, `lat ∈ [-90.0, 90.0]`, `lon ∈ [-180.0, 180.0]`, and **`!(lat == 0.0 && lon == 0.0)`** (rejecting the uninitialized `(0, 0)` null-island sentinel while allowing valid equator `(0.0, lon)` and prime-meridian `(lat, 0.0)` fixes!).

#### 3.2.2 `GET /remote/v1/calibration`
```json
{
  "CalibrationType": {
    "EquationModel": {
      "Model": "Polynomial",
      "Coefficients": [0.12, 0.1831, 1.2e-7]
    }
  }
}
```
- **`Model` (`String`):** Must equal `"polynomial"` ASCII case-insensitively (trimmed); any other model returns a protocol error.
- **`Coefficients` (`Vec<f64>`):** Must be non-empty with every coefficient finite. Ordered in **ascending degree** `[a0, a1, a2, ...]` in keV: `E(ch) = a0 + a1*ch + a2*ch^2 + ...`. (Consumers expecting descending `[a_n, ..., a0]` simply reverse the vector.)

#### 3.2.3 `GET /remote/v1/measurement/spectrum`
```json
{
  "Measurement": {
    "Spectrum": {
      "ChannelData": [0.0, 4.0, 12.0],
      "LiveTime": "PT42.5S",
      "RealTime": "PT43.0S"
    }
  }
}
```
- **`ChannelData` (`Vec<f64>`):** Must be non-empty, with every element finite and `>= 0.0`.
- **Session channel-count locking:** The first valid spectrum read locks the expected channel count (typically `16,384`); mid-session channel count changes return a protocol error until `PUT /remote/v1/remote/acq/clear` or explicit unlock.
- **`LiveTime` / `RealTime` (`String`):** Non-negative ISO-8601 duration strings (see §3.3).
- **Dead-time percentage:**
  ```rust
  // Valid iff real_secs > 0.0, real_secs.is_finite(), and live_secs.is_finite()
  let dead_time_pct = ((real_secs - live_secs) / real_secs * 100.0).clamp(0.0, 100.0);
  ```

#### 3.2.4 `GET /remote/v1/measurement/doseCountRate`
```json
{
  "Measurement": {
    "CountDoseData": [
      {
        "DetectorType": "Gamma",
        "Remark": "Current",
        "DoseRate": [
          { "unit": "µSv/h", "value": 0.15 }
        ],
        "CountRate": { "unit": "cps", "value": 88.0 }
      }
    ]
  }
}
```
- Matches required entry `DetectorType == "Gamma" && Remark == "Current"` and optional entry `DetectorType == "Neutron" && Remark == "Current"`.
- **`CountRate`:** `unit.trim()` must equal `"cps"` ASCII case-insensitively; `value` must be finite and `>= 0.0`.
- **`DoseRate`:** Scans entries in order and uses the first entry whose unit scales cleanly to `µSv/h` (see §3.4).

---

### 3.3 ISO-8601 Duration Grammar (`LiveTime` / `RealTime`)

1. Trim surrounding whitespace and replace decimal commas `','` with `'.'` (supporting locale outputs such as `"PT12,5S"`).
2. Reject leading `'-'`; strip optional leading `'+'`.
3. Require leading `'P'` or `'p'` followed by non-empty body.
4. Split at optional `'T'` / `'t'` into `date_part` and `time_part`. If `'T'` is present, `time_part` must be non-empty.
5. **`date_part`** accepts strictly ascending designators:
   - `'Y'`/`'y'` (rank 0) and `'M'`/`'m'` (rank 1): **only allowed if value == `0.0`** (rejects ambiguous non-zero years/months!).
   - `'W'`/`'w'` (rank 2): `* 604_800.0` s.
   - `'D'`/`'d'` (rank 3): `* 86_400.0` s.
6. **`time_part`** accepts strictly ascending designators:
   - `'H'`/`'h'` (rank 0): `* 3_600.0` s.
   - `'M'`/`'m'` (rank 1): `* 60.0` s.
   - `'S'`/`'s'` (rank 2): `* 1.0` s.
7. Reject duplicate designators, out-of-order designators, trailing digits without a designator, empty numbers, negative/NaN/infinite components, or total overflow to infinity.

---

### 3.4 Dose-Rate Scaling Table & Mojibake Normalization

Before matching, each `DoseRate.unit` string is normalized by:
1. `.trim()`
2. Stripping UTF-8-as-Latin-1 mojibake prefix `'Â'` (`.replace('Â', "")`, e.g., `"ÂµSv/h"` -> `"µSv/h"`)
3. Mapping micro sign `U+00B5` (`'µ'`) and Greek small mu `U+03BC` (`'μ'`) to ASCII `'u'`
4. `.to_ascii_lowercase()`

| Normalized Unit | Multiplier to `µSv/h` | Example Inputs |
|---|---:|---|
| `nsv/h` | `1e-3` | `"nSv/h"`, `"NSV/H"` |
| `usv/h` | `1.0` | `"µSv/h"`, `"μSv/h"`, `"ÂµSv/h"`, `"uSv/h"` |
| `msv/h` | `1e3` | `"mSv/h"` |
| `csv/h` | `1e4` | `"cSv/h"` |
| `sv/h` | `1e6` | `"Sv/h"` |
| `urem/h` | `1e-2` | `"µRem/h"`, `"uRem/h"`, `"Âµrem/h"` |
| `mrem/h` | `10.0` | `"mRem/h"`, `"mrem/h"` |
| `rem/h` | `1e4` | `"rem/h"`, `"Rem/h"` |

Negative values, non-finite values, overflowed products, and unrecognized units (e.g. `"cps"`, `"R/h"`) are rejected (`Error::Protocol`).

---

### 3.5 HTTP Status Code & Retry Semantics

| Condition / HTTP Status | Semantic Mapping | Retry Policy |
|---|---|---|
| `200..=299` | Success | N/A |
| `409 Conflict` / `423 Locked` on `PUT /remote/v1/remote/acq/start` | `Error::AlreadyAcquiring` (non-fatal when using `start_or_continue()`) | **Never retry** (`PUT` is non-idempotent) |
| `404 Not Found` on `GET /remote/v1/calibration` during `connect()` | Treated as uncalibrated unit (`cached_calibration() == None`, warning logged) | Do not retry |
| `429 Too Many Requests`, `502`, `503`, `504` | Transient `Error::Http { status, retryable: true }` | Retry idempotent `GET` up to `max_retries`; **never retry `PUT`** |
| TCP connect error / I/O reset | Transient `Error::Http { status: None, retryable: true }` | Retry idempotent `GET` up to `max_retries`; **never retry `PUT`** |
| Request timeout (default `5 s`) | `Error::Timeout(Duration)` | Retry idempotent `GET` up to `max_retries`; **never retry `PUT`** |
| Other `4xx` / `5xx` (e.g. `400`, `401`, `403`, `500`) | Fatal `Error::Http { status, retryable: false }` | Do not retry |
| Invalid JSON / schema / range violation | `Error::Protocol(String)` | Do not retry |

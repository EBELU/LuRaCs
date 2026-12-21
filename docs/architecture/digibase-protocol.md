# ORTEC digiBASE, digiBASE-RH & digiBASE-E Wire Protocol Specification

Wire-level and hardware-register reference specification for ORTEC USB `digiBASE` (`PID 0x000F`), USB `digiBASE-RH` (`PID 0x001F`), and Ethernet `digiBASE-E` (UDP `25122` / TCP `41598`) multichannel analyzers.

Back to [architecture index](../architecture.md) | See also [digibase-crate-map.md](digibase-crate-map.md), [digibase-workflows.md](flows/digibase-workflows.md), and companion spec [protocol.md](protocol.md).

---

## 1. Overview & Key Wire Protocol Rules

### 1.1 Hardware Transport Identifiers

| Device Family | Transport | Identifier / Ports | Protocol Framing |
|---|---|---|---|
| `digiBASE` (Standard) | USB Bulk (FS pipes 0/1) | `VID 0x0A2D`, `PID 0x000F` | Raw 1-byte opcodes + 80-byte LE `HardwareState` + volatile `.rbf` FPGA upload |
| `digiBASE-RH` (Rad-Hard) | USB Bulk (HS pipes 2/3 for MCA, FS pipes 0/1 for FPGA/control) | `VID 0x0A2D`, `PID 0x001F` | FS 4-byte LE dialog for FPGA/version/SEU + HS Bulk for MCA state/data |
| `digiBASE-E` (Ethernet) | TCP `41598` (`0xA27E`) + UDP `25122` (`0x6222`) | Discovery probe `"DIGIBASE\0"` (9 B); TCP `MMCmd` 6-byte BE header | 16/32-bit FPGA registers (`600..603`), `0x00BB` data readout, flash staging |

```mermaid
flowchart LR
  subgraph USB["Part I: USB Family (VID 0x0A2D)"]
    DB["digiBASE PID 0x000F"]
    RH["digiBASE-RH PID 0x001F"]
    FS["FS Bulk Pipes 1 OUT / 0 IN"]
    HS["HS Bulk Pipes 3 OUT / 2 IN"]
    DB -->|"All opcodes 0x00..0x06, 0x80"| FS
    RH -->|"FPGA 0x04/0x05/0x06/0x11/0x12/0x13"| FS
    RH -->|"MCA 0x00/0x01/0x03/0x04/0x80"| HS
  end
  subgraph ETH["Part II: Ethernet Family (digiBASE-E)"]
    DBE["digiBASE-E"]
    UDP["UDP 25122 Broadcast Discovery"]
    TCP["TCP 41598 MMCmd 6-byte BE Header"]
    DBE -->|"DIGIBASE + NUL -> 104 B"| UDP
    DBE -->|"Regs 600..603, Data 0xBB, DD* cmds"| TCP
  end
```

### 1.2 Key Wire Protocol Rules

1. **USB `GetData` opcode is `0x80` (not `0x02`).** Opcode `0x02` is **Standard `ClearData`** (writes 4,097 bytes `[0x02, 0x00 * 4096]` on FS pipes). On `digiBASE-RH`, `ClearData` sends 1 byte `[0x04]` on **High-Speed pipes (`bUseHS = 1`)**.
2. **RH FS command transfers (`0x04`, `0x06`, `0x11`, `0x12`) are USB Bulk transfers** on **Full-Speed Bulk pipes `1` (OUT) and `0` (IN)** with 4-byte framing `[opcode_le: u16, rx_len_le: u16]` (`rx_len = 2` for commands, `rx_len = 6` for `0x12` version query), returning `[err_mac, err_mic, ...]`.
3. **USB `IsFPGAConfigured` (`0x06`) has opposite reply polarity between Standard and RH:**
   - Standard (`PID 0x000F`): sends 1 byte `[0x06]` on FS pipes; configured iff **`rx[0] == 1`**.
   - RH (`PID 0x001F`): sends 4 bytes `[0x06, 0x00, 0x02, 0x00]` on FS pipes; configured iff **`rx[0] == 0`** (`err_mac == 0`).
4. **USB `LoadFPGA` (`0x05`) always uses Full-Speed pipes (`bUseHS = 0`) on BOTH Standard and RH.** On RH, the 4-byte chunk prefix is `[0x05, 0x00, 0x02, 0x00]` (`opcode_le = 5, rx_len_le = 2`), not a sequence counter. No `.rbf` files are bundled with this crate; users must supply their own legitimately obtained `digiBase.rbf` / `digiBaseRH.rbf` for cold-booted units.
5. **USB `GetHardwareState` (`0x01`) copies `rx[0..80]` (starting at byte 0, not byte 1)** into `HardwareState`, even though it requests `0x51` (81) bytes.
6. **USB `HVActual` is 10-bit split across `Status` bits `5..6` and `HVActual`:** before reading `HVActual`, the host **must** toggle `Control2` bit `2` (`0x04`) low (`SetHardwareState`), then high (`SetHardwareState`), then read `GetHardwareState`, and combine `raw10 = ((Status & 0x60) << 3) | HVActual`, `volts = floor(raw10 * 1.25 + 0.5)`.
7. **USB RH firmware version opcode `0x12`:** `SHOW_VERSION` on RH sends `[0x12, 0x00, 0x06, 0x00]` on FS pipes (RX 6 B `[err_mac, err_mic, ver_u32_be]`) and formats `"DBAS-%03lu\n"` if `< 1000`. Standard returns literal `"DBAS-001"`.
8. **Ethernet `MMCmd` 6-byte header:** `[wCmdID_be: u16, wOutLen_be: u16, wRespLen_be: u16]`.
9. **Ethernet Register Access Endianness & Reply Lengths:**
   - `600` (`ReadReg`) / `601` (`SetReg`): TX address is **big-endian `u16`**, TX/RX value is **little-endian `u16`**, and reply length is **`26` (`0x1A`) bytes** (`rx[2..4] = val_le`).
   - `602` (`ReadRegL`) / `603` (`SetRegL`): TX address is **big-endian `u16`**, TX/RX value is **little-endian `u32`**, and reply length is **`24` (`0x18`) bytes** (`rx[2..6] = val_le`).
10. **Ethernet `MMGetData` (`0x00BB`) payload & List FIFO register `0x351A`:** `MMGetData` sends 6 bytes `[0x00, 0x00, start_le: u16, count_le: u16]` (`start` and `count` are **little-endian `u16`**). List Mode first reads the FIFO halfword count from **register `0x351A`** (`ReadRegL(0x351A) & 0x7FFFF`, shifted `>> 1` for 32-bit words).
11. **Ethernet FPGA recovery opcode `0x2713` (`10003`):** Integrity polling checks `0x2AFA`; if non-zero, sending `0x2713` (0 B TX, 1 B RX) with a **20-second** receive timeout triggers FPGA reload/recovery.
12. **Ethernet `digiBASE-E` lacks hardware PZ/BLR/Coarse-Gain/Cusp/Polarity registers:** `SHOW_GAIN_POLARITY` and `SHOW_HV_POLARITY` return `"POS"`, `SET_SHAPING_CUSP` is a no-op, and `MIOFEAT_NOCUSP` + `MIOFEAT_PZREADONLYPPG` are set. Several command IDs (e.g., `0x0022` `OPEN_FILE_FLASH`, `0x0009` `CLOSE_FILE_FLASH`, `0x002C` `SET_DATA_APPLICATION`, `0x0067` `SHOW_DATA_APPLICATION`, `0x0093` `SHOW_STATUS`, `0x009E` `SHOW_VERSION`) pass their command ID directly as `wCmdID` via `DDCmd0`/`DDCmd1`/`DACmdS2`/`DDQuery*`.
13. **List Mode 32-bit event word bitfields (`MIOFEAT_LISTMODEDB` / `MIOFEAT_LISTMODEDBE`):** Raw little-endian `u32` FIFO words are preserved verbatim (`ListBatch` keeps every raw `u32` word). See §2.4.2 and §3.5.2.

---

## 2. Part I — USB `digiBASE` (`PID 0x000F`) & `digiBASE-RH` (`PID 0x001F`)

### 2.1 USB Endpoints, Bulk Pipe Mapping & Framing

#### Device Selection
- Matches `VID == 0x0A2D` and `PID == 0x000F` (`digiBASE`, Standard) or `PID == 0x001F` (`digiBASE-RH`, Radiation-Hardened).
- Optional `allow_pur` configuration flag (default `false`) toggles `MIOFEAT_PUR` (bit 56) and the extended `LIST_SHAPING` range.

#### Endpoint Discovery
Iterates the active interface's endpoint descriptors where `bmAttributes == 0x02` (Bulk):

| Pipe Index | Role | Discovery Rule | Used By |
|---:|---|---|---|
| `0` | Full-Speed IN | 1st Bulk IN (`bEndpointAddress & 0x80 == 0x80`) | Standard all opcodes; RH FPGA/version/SEU (`bUseHS = 0`) & 4-byte dialog |
| `1` | Full-Speed OUT | 1st Bulk OUT (`bEndpointAddress & 0x80 == 0x00`) | Standard all opcodes; RH FPGA/version/SEU (`bUseHS = 0`) & 4-byte dialog |
| `2` | High-Speed IN | 2nd Bulk IN (`bEndpointAddress & 0x80 == 0x80`) | RH MCA opcodes (`bUseHS = 1`: `0x00`, `0x01`, `0x03`, `0x04`, `0x80`) |
| `3` | High-Speed OUT | 2nd Bulk OUT (`bEndpointAddress & 0x80 == 0x00`) | RH MCA opcodes (`bUseHS = 1`: `0x00`, `0x01`, `0x03`, `0x04`, `0x80`) |

#### Transfer Timeout & Retry
- Default per-transfer timeout: **`30,000 ms`** (`0x7530`).
- Idempotent reads may retry up to `2` attempts; non-idempotent writes and FIFO reads never re-transmit after bytes leave the link.

#### Two Distinct USB Framing Modes

1. **`SendCommandZlp` (`tx, tx_len, rx, max_rx_len, pipe`):**
   - Pipe selection: `FullSpeed` -> OUT pipe `1`, IN pipe `0`; `HighSpeed` -> OUT pipe `3`, IN pipe `2`.
   - Writes `tx[0..tx_len]` to OUT pipe.
   - **64-byte ZLP rule:** If `(tx_len & 0x3F) == 0` (i.e., `tx_len % 64 == 0`), immediately issues a **0-byte Zero-Length Packet** on OUT pipe.
   - Reads up to `max_rx_len` bytes from IN pipe.
   - **RH 0-byte ack synthesis:** On `HighSpeed` (`bUseHS != 0`), if `actual_rx == 0`, synthesizes a 1-byte ack `[0x01]`.

2. **`UsbDialogPadByte` (4-byte LE header on Full-Speed pipes `1` OUT / `0` IN):**
   - Always uses **Full-Speed Bulk pipes `1` (OUT) and `0` (IN)**.
   - **64-byte padding rule (differs from `SendCommandZlp`):** If `(tx_len & 0x3F) == 0`, appends **one `0x00` byte** (`tx_len + 1` bytes) instead of a 0-byte ZLP.
   - Command (`Cmd(opcode)`):
     - TX (4 bytes): `[opcode_lo, opcode_hi, 0x02, 0x00]` (LE `u16` opcode + LE `u16` `rx_len = 2`).
     - RX (2 bytes): `[err_mac, err_mic]`.
   - Unsigned 32-bit query (`QueryUInt(opcode)`):
     - TX (4 bytes): `[opcode_lo, opcode_hi, 0x06, 0x00]` (LE `u16` opcode + LE `u16` `rx_len = 6`).
     - RX (6 bytes): `[err_mac, err_mic, val_be_3, val_be_2, val_be_1, val_be_0]` -> `u32::from_be_bytes(rx[2..6])`.

---

### 2.2 Complete USB Opcode Table (`digiBASE` & `digiBASE-RH`)

| Opcode | Operation | Variant | Pipes (`bUseHS`) | Request TX Bytes | Expected RX Bytes | Reply Semantics & Side Effects |
|---:|---|---|---|---|---|---|
| `0x00` | `SetHardwareState` | Both | Std: FS, RH: HS | `81` (`0x51`) B: `[0x00]` + 80-byte `HardwareState` | `1` B | Expects `rx[0] == 0x01` (RH synthesizes `0x01` if 0 B). On success clears local strobe bits: `FineGainSet &= 0xFF7FFFFF` (bit 23), `OffsetSet &= 0x7FFF` (bit 15), `ULD &= 0x7FFF` (bit 15). |
| `0x01` | `GetHardwareState` | Both | Std: FS, RH: HS | `1` B: `[0x01]` | Request `81` (`0x51`) B | Copies **`rx[0..80]`** directly into `HardwareState` (not `rx[1..81]`), then masks local `FineGainSet &= 0xFF7FFFFF` and `OffsetSet &= 0x7FFF`. |
| `0x02` | `ClearData` (Write Memory) | Standard only | `0` (FS) | `4097` (`0x1001`) B: `[0x02]` + `4096 x 0x00` | `1` B | Preceded by `SetHardwareState` with `MemStart = 0`, `MemSize = 0x40` (64 blocks = 4096 B). Expects `rx[0] == 0x01`. |
| `0x03` | `GetInsighData` | Both | Std: FS, RH: HS | `1` B: `[0x03]` | Request `4112` (`0x1010`) B | Precondition: `GetHardwareState` shows `Status & 0x04` (waveform ready), else fails (`err_mic \|= 0x80`). Reads 256 LE `u32` words from `rx[0..1024]`, decodes 24-bit signed + bit-23 marker (§2.4.3), then calls `ArmInsight`. |
| `0x04` | `ClearData` (Hardware Clear) | RH only | **`1` (HS)** | `1` B: `[0x04]` | `1` B | Preceded by `SetHardwareState` with `MemStart = 0`, `MemSize = 0x40`. Expects `rx[0] == 0x01` (synthesized if 0 B). |
| `0x04` | `InitFPGA` | Standard | **`0` (FS)** | `1` B: `[0x04]` | `2` B | Prepares Altera FPGA passive-serial configuration (`SendCommandZlp` on FS pipes). |
| `0x04` | `InitFPGA` | RH | **`0` (FS)** | `4` B: `[0x04, 0x00, 0x02, 0x00]` | `2` B | Via `UsbDialogPadByte` (`Cmd(0x04)`). Succeeds if transfer succeeds and `rx[0] == 0` (`err_mac == 0`). |
| `0x05` | `LoadFPGA` | Standard | **`0` (FS)** | `chunk_len + 1` B: `[0x05]` + `chunk` (`chunk_len <= 0xEFF0`) | `1` B | Streams user-supplied `digiBase.rbf` in chunks up to `61,424` (`0xEFF0`) B. Sends ZLP if `(chunk_len + 1) % 64 == 0`. |
| `0x05` | `LoadFPGA` | RH | **`0` (FS)** | `chunk_len + 4` B: `[0x05, 0x00, 0x02, 0x00]` + `chunk` (`chunk_len <= 0xEFF0`) | `2` B | Streams user-supplied `digiBaseRH.rbf` in chunks up to `61,424` (`0xEFF0`) B on FS pipes (`bUseHS = 0`). Header bytes `[2..4]` are LE `u16` `rx_len = 2`. Sends ZLP if `(chunk_len + 4) % 64 == 0`. |
| `0x06` | `IsFPGAConfigured` | Standard | **`0` (FS)** | `1` B: `[0x06]` | `2` B | Configured iff **`rx[0] == 1`**. |
| `0x06` | `IsFPGAConfigured` | RH | **`0` (FS)** | `4` B: `[0x06, 0x00, 0x02, 0x00]` | `2` B | Via `UsbDialogPadByte` (`Cmd(0x06)`). Configured iff **`rx[0] == 0`** (`err_mac == 0`) — opposite polarity to Standard. |
| `0x11` | `HardwareResetFPGA` | RH only | **`0` (FS)** | `4` B: `[0x11, 0x00, 0x02, 0x00]` | `2` B | Via `UsbDialogPadByte` (`Cmd(0x11)`). Called during cold-boot initialization after `LoadFPGA` succeeds. |
| `0x12` | `SHOW_VERSION` | RH only | **`0` (FS)** | `4` B: `[0x12, 0x00, 0x06, 0x00]` | `6` B | Via `UsbDialogPadByte` (`QueryUInt(0x12)`). Returns `[err_mac, err_mic, ver_u32_be]`. Formatted as `"DBAS-%03lu\n"` if `ver < 1000`, else `"DBAS-001"`. |
| `0x13` | `GetFPGASEUStatus` | RH only | **`0` (FS)** | `4` B: `[0x13, 0x00, 0x03, 0x00]` | `3` B | Via `SendCommandZlp` on FS pipes. Returns `rx[2]` (`u8` SEU status; `0` on Standard without I/O). |
| `0x80` | `GetData` (Read Memory) | Both | Std: FS, RH: HS | `1` B: `[0x80]` | PHA: `4097` (`0x1001`) B; List: `num_chans * 4 - 4` B | Preceded by `SetHardwareState` setting `MemStart` & `MemSize`. Data starts at `rx[0]` as little-endian `u32` words. See §2.4. |

#### FPGA Cold-Boot Sequence
1. Call `IsFPGAConfigured` (`0x06`). If already configured, skip steps 2–5 and read current state via `GetHardwareState` (`0x01`) (non-destructive hot attach).
2. Call `InitFPGA` (`0x04`).
3. Call `LoadFPGA` (`0x05`) streaming user-supplied `digiBase.rbf` (Standard) or `digiBaseRH.rbf` (RH) in `<= 0xEFF0`-byte chunks on FS pipes.
4. Call `IsFPGAConfigured` (`0x06`) to confirm configuration succeeded.
5. On RH (`PID 0x001F`): call `HardwareResetFPGA` (`0x11`).
6. Push safe initialized `HardwareState` via `SetHardwareState` (`0x00`).

---

### 2.3 Complete 80-Byte `HardwareState` Wire Struct

Packed 80-byte (`0x50`) structure transferred in `SetHardwareState` (`0x00`) and `GetHardwareState` (`0x01`). All multi-byte fields are **little-endian**.

| Wire Off | Type | Field Name | Default | Sanity Clamp | Bitfields, Strobes & Semantics |
|---:|---|---|---|---|---|
| `0` | `u8` | `Control` | `0x01` | — | `b0` (`0x01`) PHA mode (`1`=PHA, `0`=List); `b1` (`0x02`) Run/Start; `b2` (`0x04`) LT preset enable; `b3` (`0x08`) RT preset enable; `b4` (`0x10`) Gain stabilizer enable; `b5` (`0x20`) Zero stabilizer enable; `b6` (`0x40`) HV enable; `b7` (`0x80`) Reset strobe (pulsed high then low to latch shaping/PUR changes). |
| `1` | `u8` | `Status` | `0x00` | — | Read-only hardware status: `b0` (`0x01`) active/acquiring; `b1` (`0x02`) enable input; `b2` (`0x04`) InSight waveform ready; **`b5..b6` (`0x60`) = bits `[9:8]` of 10-bit `HVActual`**. |
| `2` | `u8` | `Width` | `0x18` (`0x0C` alt) | If `Width > 0x1F` (`31`) -> `0x10` (`16`) | `b0..b4` (`& 0x1F`): pulse/shaping width in `1/12 us` ticks (§2.3.1); `b5..b7` (`>> 5`): `SHAP_FLAT` (`0..=7`). Changing either pulses `Control` bit 7 (`0x80`). |
| `3` | `u8` | `HVActual` | `0x00` | — | Lower 8 bits `[7:0]` of 10-bit HV ADC. Must trigger `Control2` bit 2 (`0x04`) low->high before reading (§2.3.1). |
| `4` | `u8` | `SpareHv` | `0x00` | — | Spare / unused byte. |
| `5` | `u8` | `InSightCtl` | `0x10` | If `> 0x3F` -> `0x10` | `b0..b1`: `ROI_SAMP` (`0`=PKDET `0x80`, `1`=BUSY `0x10`, `2`=ULD `0x20`, `3`=LLD `0x08`); `b2..b3`: `TRIG_SAMP` (`0`=`0ENABLE`, `1`=`1PKD`, `2`=`2LLD`, `3`=`3RANDOM`); `b4` (`0x10`): waveform source (`1`=normal, `0`=test bit 0); `b5` (`0x20`): arm waveform (pulsed `0`->`1` by `ArmInsight`). |
| `6` | `u8` | `AuxIO` | `0x00` | — | Auxiliary I/O byte. |
| `7` | `u8` | `AuxCtl` | `0x03` | `AuxCtl &= 0x0F` | `b0..b3`: Gate/Aux mode (`0`=`0OFF`, `1`=`1COIN`, `3`=`2ENABLE`, `4`=`3EVENT`, `8`=`4TAG`). |
| `8` | `u32` | `FFCount` | `0` | — | Fast filter count / diagnostic counter. |
| `12` | `u32` | `FineGainAct` | `0x00200000` (`0.5`) | — | Read-only actual fine gain (`& 0x7FFFFF`); drifts from `FineGainSet` when Gain Stabilizer is active. |
| `16` | `u32` | `FineGainSet` | `0x00200000` (`0.5`) | If gain `< 0.4` or `> 1.2` -> `0x00200000` | Bits `0..22` (`0x7FFFFF`): 23-bit fixed-point `gain = raw * 2^-22`. **Bit 23 (`0x800000`) = load strobe** (set on write, cleared locally after `SetHardwareState` ack and masked on `GetHardwareState`). |
| `20` | `u32` | `LLD` | `0x00002800` (ch `10` at gain `0.5`) | If user LLD `>= 1024` -> `SetLLDUser(10)` | Gain-coupled internal LLD threshold; see §2.3.1 for exact conversion equations. |
| `24` | `u32` | `LTPreset` | `0` | — | Live-time preset in **20 ms ticks** (`50 ticks/s`). |
| `28` | `u32` | `LiveTime` | `0` | — | Live-time counter in **20 ms ticks** (`50 ticks/s`). |
| `32` | `u32` | `RTPreset` | `0` | — | Real-time preset in **20 ms ticks** (`50 ticks/s`). |
| `36` | `u32` | `RealTime` | `0` | — | Real-time counter in **20 ms ticks** (`50 ticks/s`). |
| `40` | `u16` | `ULD` | `0x03FF` (`1023`) | If `(ULD & 0x3FF) > 1023` -> `1023` | Bits `0..9` (`0x3FF`): ULD channel (`0..=1023`). **Bit 15 (`0x8000`) = load strobe** (set on write, cleared locally after `SetHardwareState` ack). |
| `42` | `u16` | `HVSetting` | `0` | If `> 0x3C0` (`960`) -> `0` | 10-bit HV target DAC (`0..=960` = `0..=1200 V`, `1.25 V/step`). |
| `44` | `u32` | `Aux0Cnt` | `0` | — | Auxiliary 0 counter (`SHOW_MONITOR_VALUE 1`, `"Aux0 Counter"`). |
| `48` | `u32` | `Aux1Cnt` | `0` | — | Auxiliary 1 counter (`SHOW_MONITOR_VALUE 2`, `"Aux1 Counter"`). |
| `52` | `u32` | `AuxECnt` | `0` | — | Enable counter (`SHOW_MONITOR_VALUE 0`, `"Enable Counter"`). |
| `56` | `u16` | `GainStabMax` | `0` | If any of Max/Mid/Min `> 1024` -> zero all 3 | Gain stabilizer upper channel bound (`mid + width / 2`). |
| `58` | `u16` | `GainStabMid` | `0` | — | Gain stabilizer center channel. |
| `60` | `u16` | `GainStabMin` | `0` | — | Gain stabilizer lower channel bound (`mid - width / 2`). |
| `62` | `u16` | `OffsetAct` | `0` | — | Read-only actual zero offset: **15-bit signed two's complement** (`-16384..=16383`, bit 14 `0x4000` is sign bit). |
| `64` | `u16` | `OffsetSet` | `0` | — | Zero offset target: 15-bit signed (`-16384..=16383`) + **bit 15 (`0x8000`) = load strobe** (cleared locally after ack / masked on read). |
| `66` | `u16` | `OffStabMax` | `0` | — | Zero stabilizer upper channel bound (`mid + width / 2`). |
| `68` | `u16` | `OffStabMid` | `0` | — | Zero stabilizer center channel. |
| `70` | `u16` | `OffStabMin` | `0` | — | Zero stabilizer lower channel bound (`mid - width / 2`). |
| `72` | `u16` | `MemSize` | `0x0040` (`64`) | — | Memory transfer length in **64-byte blocks** (e.g., `64 * 64 = 4096 B` = 1024 `u32` channels). |
| `74` | `u16` | `MemStart` | `0x0000` | — | Memory start offset (in 64-byte blocks; `0` for `GetData` and `ClearData`). |
| `76` | `u8` | `Control2` | `0x00` (or `0x40` for overflow histogramming) | `Control2 &= 0xC7` (clears bits `3..5`) | `b0` (`0x01`) Clear counters (pulsed `1`->`0`); `b1` (`0x02`) Enable fake data (test bit 1); `b2` (`0x04`) **HV actual ADC trigger** (pulsed `0`->`1` before `SHOW_HV_ACTUAL`); `b4` (`0x10`) Reset noise canceller (test bit 2); `b6` (`0x40`) Histogram overflows; `b7` (`0x80`) PUR enable. |
| `77` | `u8` | `PurInspTim` | `0x0C` (`12`) | — | PUR inspection width in `1/12 us` ticks (`0..=255`, `0..=21.25 us`). |
| `78` | `u8` | `PurProtTim` | `0x24` (`36`) | — | PUR protection width in `1/12 us` ticks (`0..=255`, `0..=21.25 us`). |
| `79` | `u8` | `Spare` | `0x00` | — | Spare / padding byte. |

#### 2.3.1 Exact USB Unit-Conversion Equations

- **High Voltage Target (`HVSetting`, `0..=960`):**
  - `SET_HV(volts)`: `raw = min(floor(volts * 0.8 + 0.5) as u16, 0x3C0)` (`0.8 = 1 / 1.25`).
  - `SHOW_HV_TARGET`: `volts = floor(HVSetting as f64 * 1.25 + 0.5) as u16`.
- **High Voltage Actual (`Status` bits `5..6` + `HVActual`):**
  - Trigger sequence: `Control2 &= !0x04` -> `SetHardwareState`; `Control2 |= 0x04` -> `SetHardwareState`; `GetHardwareState`.
  - Decode: `raw10 = (((Status as u16) & 0x60) << 3) | (HVActual as u16)`; `volts = floor(raw10 as f64 * 1.25 + 0.5) as u16`.
- **Fine Gain (`FineGainSet` / `FineGainAct`, 23-bit fixed-point):**
  - `GetFineGain`: `gain = (FineGainSet & 0x007F_FFFF) as f64 * 2.0_f64.powi(-22)` (`2.384185791015625e-7`). Example: default `0x0020_0000` (`2,097,152`) = `0.5`.
  - `SetFineGain(val)`:
    1. Quantizes `val` in `[0.0, 1.2]` with `step = 2^-16` (`1.52587890625e-5`). Sets rounded warning flag (`err_mic |= 0x40`) if `|verified - val| > 1.52587890625e-7` (`0.01 * 2^-16`).
    2. Clamps `idx = max(idx, 0x3333)` (`13107` -> `gain = 0.2`, setting rounded flag if clamped). *(Note: `LIST_GAIN_FINE` advertises `"GAIN_FINE 0.4 1.2 13107 39322\n"` and sanity validation uses `[0.4, 1.2]`, while `SetFineGain` uses `step = 2^-16` so `val = 0.4` produces `idx = 26214` and `val = 1.2` produces `idx = 78643`.)*
    3. Saves current user LLD `lld_ch = GetLLDinUser()`.
    4. Writes `FineGainSet = ((idx << 6) & 0x007F_FFFF) | 0x0080_0000` (bit 23 load strobe; note `(idx << 6) * 2^-22 == idx * 2^-16`), recomputes `LLD` via `SetLLDUser(lld_ch)` to preserve the user LLD channel, sends `SetHardwareState` (`0x00`), and clears bit 23 locally on ack.
  - `SHOW_GAIN_ADJUSTMENT`: `adj_pct = (((FineGainAct & 0x7FFFFF) as i32 - (FineGainSet & 0x7FFFFF) as i32) * 100) / (FineGainSet & 0x7FFFFF) as i32`.
- **Zero Offset (`OffsetAct` / `OffsetSet`, 15-bit signed):**
  - `SHOW_ZERO_ADJUSTMENT`: `raw = OffsetAct & 0x7FFF`; if `(raw & 0x4000) != 0` { `val = (raw as u32 | 0xFFFF8000) as i32` } else { `val = raw as i32` }.
  - `SET_ZERO_ADJUSTMENT(val)`: clamps to `-16384..=16383`, writes `OffsetSet = ((val as u16) & 0x7FFF) | 0x8000` (with bit 15 strobe).
- **LLD (`LLD`, gain-coupled `u32`):**
  - `GetLLDinUser`: `fg17 = (FineGainSet >> 6) & 0x1FFFF`; `lld_ch = floor((fg17 as f64 * LLD as f64) * 2.0_f64.powi(-25) + 0.5)` (`2.9802322387695312e-8`; check: `FineGainSet = 0x200000` -> `fg17 = 32768`, `LLD = 0x2800` = `10240` -> `32768 * 10240 * 2^-25 = 10`).
  - `SetLLDUser(ch)`: `fg17 = (FineGainSet >> 6) & 0x1FFFF`; `LLD = trunc((ch as f64 * 65536.0 / fg17 as f64) * 512.0) as u32`.
- **Pulse / Shaping Width (`Width` bits `0..4`) & Flat Top (`Width` bits `5..7`):**
  - `SHOW_SHAPING_RISETIME`: `(Width & 0x1F) as f64 * 0.08333` us.
  - `SET_SHAPING_RISETIME(us)`: quantizes in `0.42..=2.58` us, step `1/12` us (`raw` in `5..=31`), pulses `Control` bit 7 (`0x80`).
  - `SET_SHAPING(ord)`:
    - `allow_pur == false`: `ord` in `0..=5` (`LIST_SHAPING` = `"SHAPING 75 100 125 150 175 200\n"`): `raw = (ord == 5 ? 19 : ord * 4) + 12` -> `{12, 16, 20, 24, 28, 31}` (`1.0, 1.33, 1.67, 2.0, 2.33, 2.58 us`, nominal `0.75..2.0 us`).
    - `allow_pur == true`: `ord` in `0..=6` (`LIST_SHAPING` = `"SHAPING 25 50 75 100 125 150 175\n"`): `raw = (ord == 5 ? 19 : ord * 4) + 4` -> `{4, 8, 12, 16, 20, 23, 28}`.
  - `SHOW_SHAPING`: inverse mapping returning ordinal `0..=5` (or `0..=6`).
  - `SHOW_SHAPING_FLATTOP` / `SET_SHAPING_FLATTOP`: raw 3-bit value `(Width >> 5) & 0x07` (`0..=7`), pulses `Control` bit 7 (`0x80`).
- **PUR Timings (`PurInspTim`, `PurProtTim`):**
  - `SET_INSP_WIDTH` / `SET_PROT_WIDTH`: `0.0..=21.25` us, step `1/12` us (`raw = 0..=255`), pulses `Control` bit 7 (`0x80`).
  - `SHOW_INSP_WIDTH` / `SHOW_PROT_WIDTH`: `raw as f64 * 0.0833` us.
- **Stabilizer Windows (`SetGainChan`/`SetGainWidth`/`SetOffsetChan`/`SetOffsetWidth`):**
  - `width` is forced odd (`width | 1`), `half = width / 2`, `min = center - half`, `max = center + half`, `mid = center` (rejected with `0x83/0x80` if `min < 0` or `max >= 1024`; rejected with `0x83/0x88` if that stabilizer is currently enabled).
- **Live / Real Time & Presets:** All four `u32` fields (`LTPreset`, `LiveTime`, `RTPreset`, `RealTime`) are in **20 ms ticks** (`50 ticks/s`). Setting preset to `0` clears the corresponding enable bit (`Control` bit 2 for LT, bit 3 for RT); non-zero sets it.

---

### 2.4 USB Data Readout: PHA, List Mode & InSight

#### 2.4.1 PHA Mode (`Control & 0x01 == 1`)
1. Computes `end_chan = start_chan + num_chans - 1` (validated `start_chan <= 1023`, `start_chan + num_chans <= 1024`), sets `MemStart = 0` and `MemSize = (end_chan * 4 + 64) >> 6` (in 64-byte blocks; for `start = 0, num_chans = 1024`, `end_chan = 1023` -> `(4092 + 64) >> 6 = 64` = `0x40` blocks = 4,096 bytes).
2. Writes updated state via `SetHardwareState` (`0x00`).
3. Sends `[0x80]` (`1` B) on the variant MCA pipe (`rx_len = 0x1001`). Verifies `actual_rx_bytes / 4 >= end_chan + 1`.
4. Extracts `num_chans` little-endian `u32` words starting at `rx[start_chan * 4]`.
5. **Host-side ROI overlay:** USB `digiBASE` hardware does **not** store ROI flags in spectrum RAM. The host maintains a 1024-channel `RoiMask` and ORs `0x8000_0000` into bit 31 of each marked channel (leaving bits `0..=30` as the 31-bit count).

#### 2.4.2 List Mode (`Control & 0x01 == 0`)
1. Sets `MemStart = 0`, `MemSize = ((num_chans * 4) - 64) >> 6` (in 64-byte blocks, floored to whole 64-byte blocks).
2. If `MemStart != 0` or `MemSize` changed from the cached value, writes updated state via `SetHardwareState` (`0x00`); otherwise skips straight to step 3.
3. Sends `[0x80]` (`1` B) on the variant MCA pipe (`rx_len = blocks * 64`). On RH High-Speed, a synthetic 1-byte `[0x01]` reply indicates an empty FIFO.
4. Returns raw little-endian `u32` FIFO words verbatim.
5. **32-bit List Mode Event Word Format (`MIOFEAT_LISTMODEDB`, bit 101):**
   - Bit `31` (`0x8000_0000`) distinguishes a **Time word** (`1`) from an **Amplitude/Event word** (`0`), where an event word packs the 10-bit ADC channel and sub-tick timestamp delta and a time word supplies the upper timestamp counter bits. `ListBatch` preserves every raw `u32` word alongside typed helpers.

#### 2.4.3 InSight Waveform Mode (`0x03`)
1. Calls `GetHardwareState` (`0x01`) and checks `Status & 0x04` (waveform ready). If clear, fails (`err_mic |= 0x80`).
2. Sends `[0x03]` (`1` B) on the variant MCA pipe (`rx_len = 0x1010`).
3. Decodes **256** little-endian `u32` words from `rx[0..1024]`:
   ```rust
   let marker = (raw & 0x0080_0000) != 0; // bit 23 marker flag
   let mut sample = raw & 0x007F_FFFF;    // clear bit 23 and upper byte
   if (sample & 0x0040_0000) != 0 {
       sample |= 0xFF80_0000;             // sign-extend 23-bit signed value
   }
   let signed_i32 = sample as i32;        // range: -4_194_304..=4_194_303
   ```
4. Re-arms InSight via `ArmInsight`:
   - `InSightCtl &= !0x20` -> `SetHardwareState` (`0x00`)
   - `GetHardwareState` (`0x01`)
   - `InSightCtl |= 0x20` -> `SetHardwareState` (`0x00`)

---

### 2.5 USB CONNECTIONS-32 Command Matrix (Opt-in `feature = "ascii"`)

Gated behind the opt-in `ascii` Cargo feature (disabled by default; typed async Rust APIs cover all hardware controls directly).

#### `SHOW_FEATURES` (`0x039E`) Exact 128-Bit Masks
Formatted as `FEATURES <w0> <w1> <w2> <w3>\n` (unsigned decimal `%011lu`):

| Variant / Mode | Word 0 (`0..31`) | Word 1 (`32..63`) | Word 2 (`64..95`) | Word 3 (`96..127`) | Bit Count |
|---|---|---|---|---|---:|
| Standard & RH (`AllowPUR == 0`) | `0x8020193D` | `0x6089800C` | `0x81A80100` | `0x00000028` | 26 |
| Standard & RH (`AllowPUR == 1`) | `0x8020193D` | `0x6189800C` | `0x81A80100` | `0x00000028` | 27 |

**Set `MIOFEAT_*` bits:**
- Word 0: `0` (`CONVGAIN`), `2` (`FINEGAIN`), `3` (`GAINSTAB`), `4` (`ZEROSTAB`), `5` (`PHAMODE`), `8` (`SAMPMODE`), `11` (`HVPOWER`), `12` (`HVENHANCED`), `21` (`SERIALNUM`), `31` (`GATEMODE`).
- Word 1: `34` (`LLD`), `35` (`ULD`), `47` (`SHAPECONST`), `48` (`EXPLORESHAPE`), `51` (`SHOWSTAT`), `55` (`FLOATFINE`), `56` (`PUR` — **only when `AllowPUR == 1`**), `61` (`ORDINALSHAP`), `62` (`LISTGAINS`).
- Word 2: `72` (`DSPPTRIG`), `83` (`EXPLORESTAB`), `85` (`NOCUSP`), `87` (`LISTGATE`), `88` (`MONITORS`), `95` (`HVNOSETPOL`).
- Word 3: `99` (`SHOWTIMESAMP`), `101` (`LISTMODEDB`).

#### Handled USB ASCII Commands (131 Total Handled IDs)

Unrecognized command IDs return `macro = 0x83, micro = 0x85`. Record formats: `$A` (`Format8`), `$C` (`Format16`), `$G` (`Format32`), `$F` (`FormatASCII`), `$J` (`FormatConfig`), `$M` (`FormatStat`), `$T`/`$F` (`FormatBool` -> `$FTRUE`/`$FFALSE`), plus unframed keyword lines for `LIST_*`, `SHOW_FEATURES`, `SHOW_CONFIGURATION_MASK`, `FormatFloat`, `FormatLong`.

| ID (Hex / Dec) | ASCII Command | Params | Hardware Action / Behavior | Response Format |
|---|---|---|---|---|
| `0x0002` (2) | `CLEAR` | 0 | `ClearCounters()` + `ClearData()` | `%000000069` |
| `0x0003` (3) | `CLEAR_ALL` | 0 | Rejects if active (`0x83/0x87`); `ClearCounters()` + `ClearData()` + clears LT/RT presets & host ROIs | `%000000069` |
| `0x0004` (4) | `CLEAR_COUNTERS` | 0 | Pulses `Control2` bit 0 (`0x01`) high->low via `SetHardwareState` x2 | `%000000069` |
| `0x0005` (5) | `CLEAR_DATA` | 0..2 | `ClearData()`: Std writes 4096 zeros via `0x02`; RH sends `[0x04]` on HS | `%000000069` |
| `0x0006` (6) | `CLEAR_PRESETS` | 0 | Rejects if active (`0x83/0x87`); zeroes `LTPreset`, `RTPreset`, clears `Control` bits `0x0C` | `%000000069` |
| `0x0007` (7) | `CLEAR_ROI` | 0..2 | Clears host `g_bROI[start..start+len]` (or window if 0 args) | `%000000069` |
| `0x000B` (11) | `DISABLE_GAIN_STABILIZATION` | 0 | `Control &= !0x10` + `SetHardwareState` | `%000000069` |
| `0x000C` (12) | `DISABLE_HV` | 0 | `Control &= !0x40` + `SetHardwareState` | `%000000069` |
| `0x0012` (18) | `DISABLE_ZERO_STABILIZATION` | 0 | `Control &= !0x20` + `SetHardwareState` | `%000000069` |
| `0x0014` (20) | `ENABLE_GAIN_STABILIZATION` | 0 | `Control \|= 0x10` + `SetHardwareState` | `%000000069` |
| `0x0015` (21) | `ENABLE_HV` | 0 | `Control \|= 0x40` + `SetHardwareState` | `%000000069` |
| `0x001C` (28) | `ENABLE_ZERO_STABILIZATION` | 0 | `Control \|= 0x20` + `SetHardwareState` | `%000000069` |
| `0x001D` (29) | `INITIALIZE` | 0 | `ResetHardwareState()` -> `SetDefaultRegisterVals()` + `SetHardwareState` | `%000000069` |
| `0x001E` (30) | `INITIALIZE_GAIN_STABILIZATION` | 0 | Disables GainStab (`Control &= !0x10`), sets `FineGainSet \|= 0x800000` + `SetHardwareState` | `%000000069` |
| `0x001F` (31) | `INITIALIZE_ZERO_STABILIZATION` | 0 | Disables ZeroStab (`Control &= !0x20`), sets `OffsetSet = 0x8000` + `SetHardwareState` | `%000000069` |
| `0x0025` (37) | `RESET` | 0 | `ResetFPGA()`: `Control \|= 0x80` -> `SetHardwareState`, `Control &= !0x80` -> `SetHardwareState` | `%000000069` |
| `0x0026` (38) | `SAMPLE` | 0 | Calls `GetInsighData()` (`0x03`) and caches 256 samples | `%000000069` (or `errMic \|= 0x80`) |
| `0x0033` (51) | `SET_GAIN_CHANNEL` | 1 | Rejects if GainStab active (`0x83/0x88`); updates `GainStabMin/Mid/Max` + `SetHardwareState` | `%000000069` |
| `0x0035` (53) | `SET_GAIN_CONVERSION` | 1 | Accepts only `1024` (else `0x83/0x80`); no-op | `%000000069` |
| `0x0036` (54) | `SET_GAIN_FINE` | 1 (f64) | `SetFineGain(val)`; sets `errMic \|= 0x40` if rounded | `%000000069` / `0x40` |
| `0x003A` (58) | `SET_GAIN_WIDTH` | 1 | Rejects if GainStab active (`0x83/0x88`); updates `GainStabMin/Max` + `SetHardwareState` | `%000000069` |
| `0x003B` (59) | `SET_HV` | 1 | `HVSetting = min(floor(v * 0.8 + 0.5), 960)` + `SetHardwareState` | `%000000069` |
| `0x003F` (63) | `SET_LIVE_PRESET` | 1 | Rejects if active (`0x83/0x87`); sets `LTPreset` (20 ms ticks) & `Control` bit `0x04` | `%000000069` |
| `0x0040` (64) | `SET_LLDISCRIMINATOR` | 1 | `SetLLDUser(ch)` (`0..=1023`) + `SetHardwareState` | `%000000069` |
| `0x0042` (66) | `SET_MODE_PHA` | 0 | Rejects if active (`0x83/0x87`); sets `Control \|= 0x01`, mode=0 + `SetHardwareState` | `%000000069` |
| `0x0043` (67) | `SET_MODE_TEST` | 1 | Bit 0 -> clears `InSightCtl` bit `0x10`; Bit 1 -> sets `Control2` bit `0x02`; Bit 2 -> sets `Control2` bit `0x10` + `SetHardwareState` | `%000000069` |
| `0x0044` (68) | `SET_MODE_SAMPLE` | 0 | Rejects if active (`0x83/0x87`); sets local mode=2 (InSight) | `%000000069` |
| `0x0048` (72) | `SET_ROI` | 2 | Sets host `g_bROI[start..start+len] = 1` | `%000000069` |
| `0x0049` (73) | `SET_ROI_SAMPLE` | 1 | Maps bitmask `0x80`->0, `0x10`->1, `0x20`->2, `0x08`->3 into `InSightCtl` bits `0..1` + `SetHardwareState` | `%000000069` |
| `0x004A` (74) | `SET_SHAPING_FLATTOP` | 1 | Sets `Width` bits `5..7` (`0..=7`), pulses `Control` bit 7 (`0x80`) | `%000000069` |
| `0x004B` (75) | `SET_SHAPING_RISETIME` | 1 (f64) | Sets `Width` bits `0..4` (`5..=31`, `0.42..=2.58 us`), pulses `Control` bit 7 (`0x80`) | `%000000069` / `0x40` |
| `0x0055` (85) | `SET_TRIGGER_SAMPLE` | 1 | Sets `InSightCtl` bits `2..3` (`0..=3`) + `SetHardwareState` | `%000000069` |
| `0x0057` (87) | `SET_TRUE_PRESET` | 1 | Rejects if active (`0x83/0x87`); sets `RTPreset` (20 ms ticks) & `Control` bit `0x08` | `%000000069` |
| `0x0058` (88) | `SET_ULDISCRIMINATOR` | 1 | `ULD = (ch & 0x3FF) \| 0x8000` + `SetHardwareState` | `%000000069` |
| `0x0059` (89) | `SET_ZERO_ADJUSTMENT` | 1 | Clamps `-16384..=16383`, sets `OffsetSet = (v & 0x7FFF) \| 0x8000` + `SetHardwareState` | `%000000069` |
| `0x005A` (90) | `SET_ZERO_CHANNEL` | 1 | Rejects if ZeroStab active (`0x83/0x88`); updates `OffStabMin/Mid/Max` + `SetHardwareState` | `%000000069` |
| `0x005C` (92) | `SET_ZERO_WIDTH` | 1 | Rejects if ZeroStab active (`0x83/0x88`); updates `OffStabMin/Max` + `SetHardwareState` | `%000000069` |
| `0x005D` (93) | `SHOW_ACTIVE` / `SHOW_ACTIVE_DEVICES` | 0 | `GetHardwareState` -> `Status & 0x01` | `Format16(0 or 1)` |
| `0x0061` (97) | `SHOW_CONFIGURATION` | 0 | Constant `"163840000101024" + 75 x '0'` (90 chars) | `FormatConfig` (`$J...`) |
| `0x0062` (98) | `SHOW_CONFIGURATION_MASK` | 0 | `0x7FFFFFFF`, `0x80000000` | `CONF_MASK 02147483647 02147483648\n` |
| `0x006A` (106) | `SHOW_DEBUG` | 0 | Debug print only (no data) | `%000000069` |
| `0x006C` (108) | `SHOW_DELAY_SAMPLE` | 0 | Constant `0` | `Format16(0)` |
| `0x006D` (109) | `SHOW_GAIN_ADJUSTMENT` | 0 | `GetHardwareState` -> `((FineGainAct - FineGainSet) * 100) / FineGainSet` | `FormatLong("GAIN_ADJ", pct)` |
| `0x006E` (110) | `SHOW_GAIN_CHANNEL` | 0 | `GainStabMid` | `Format16` |
| `0x0070` (112) | `SHOW_GAIN_CONVERSION` | 0 | Constant `1024` | `Format16(1024)` |
| `0x0071` (113) | `SHOW_GAIN_FINE` | 0 | `GetFineGain()` | `FormatFloat("GAIN_FINE", g)` |
| `0x0072` (114) | `SHOW_GAIN_POLARITY` | 0 | Constant `"POS"` | `FormatASCII("POS")` |
| `0x0074` (116) | `SHOW_GAIN_STABILIZATION` | 0 | `(Control >> 4) & 1` | `FormatBool` |
| `0x0075` (117) | `SHOW_GAIN_WIDTH` | 0 | `GainStabMax - GainStabMin + 1` | `Format16` |
| `0x0076..0x0078` | `SHOW_HV` / `SHOW_HV_ACTUAL` / `SHOW_HV_TARGET` | 0 | `0x76` upgrades to `0x77` if HV enabled (`Control & 0x40`); `0x77` triggers `Control2` bit 2 & reads 10-bit `HVActual`; `0x78` reads `HVSetting` | `Format16x2(volts, hv_stat)` (`hv_stat = 6` if enabled else `2`) |
| `0x0079` (121) | `SHOW_INTEGRAL` | 0..2 | Reads PHA data via `GetData` and sums 31-bit counts (in ROIs if 0 args, else `start..start+len`) | `Format32` |
| `0x007C` (124) | `SHOW_LENGTH_SAMPLE` | 0 | Constant `256` (`0x100`) | `Format16(256)` |
| `0x007D` (125) | `SHOW_LIVE` | 0 | `GetHardwareState` -> `LiveTime` (20 ms ticks) | `Format32` |
| `0x007F` (127) | `SHOW_LIVE_PRESET` | 0 | `LTPreset` (20 ms ticks) | `Format32` |
| `0x0080` (128) | `SHOW_LIVE_REMAINING` | 0 | `GetHardwareState` -> `LTPreset - LiveTime` (if `LTPreset > LiveTime` else `0`) | `Format32` |
| `0x0081` (129) | `SHOW_LLDISCRIMINATOR` | 0 | `GetLLDinUser()` | `Format16` |
| `0x0083` (131) | `SHOW_MODE` | 0 | Local mode `0`->`"PHA"`, `1`->`"LIS"`, `2`->`"SAM"` | `FormatASCII` |
| `0x0084` (132) | `SHOW_MODE_TEST` | 0 | Debug print only | `%000000069` |
| `0x0085` / `0x008C` | `SHOW_NEXT` / `SHOW_ROI` | 0 | Scans host `g_bROI[]` for next ROI start & width | `Format16x2(start, width)` |
| `0x0086` (134) | `SHOW_PEAK` | 0..2 | Reads PHA data and returns max 31-bit count | `Format32` |
| `0x0087` (135) | `SHOW_PEAK_CHANNEL` | 0..2 | Reads PHA data and returns channel index of max count | `Format16` |
| `0x008D` (141) | `SHOW_ROI_SAMPLE` | 0 | `InSightCtl & 3`: `0->0x80, 1->0x10, 2->0x20, 3->0x08` | `Format16` |
| `0x008E` (142) | `SHOW_SHAPING_FLATTOP` | 0 | `(Width >> 5) & 7` | `FormatFloat("SHAP_FLAT", v)` |
| `0x008F` (143) | `SHOW_SHAPING_RISETIME` | 0 | `(Width & 0x1F) * 0.08333` | `FormatFloat("SHAP_RISE", v)` |
| `0x0092` (146) | `SHOW_SNUM` | 0 | Cached USB serial string | `FormatASCII` |
| `0x0093` (147) | `SHOW_STATUS` | 0 | `GetHardwareState` -> `LiveTime`, `RealTime`, `active = Status & 1`, `hw_stat = (Control & 0x40) ? 6 : 2` | `FormatStat` (`$M...`) |
| `0x009A` (154) | `SHOW_TRUE` | 0 | `GetHardwareState` -> `RealTime` (20 ms ticks) | `Format32` |
| `0x009B` (155) | `SHOW_TRUE_PRESET` | 0 | `RTPreset` (20 ms ticks) | `Format32` |
| `0x009C` (156) | `SHOW_TRUE_REMAINING` | 0 | `GetHardwareState` -> `RTPreset - RealTime` | `Format32` |
| `0x009D` (157) | `SHOW_ULDISCRIMINATOR` | 0 | `ULD & 0x3FF` | `Format16` |
| `0x009E` (158) | `SHOW_VERSION` | 0 | Std: `"DBAS-001"`; RH: `QueryUInt(0x12)` -> `"DBAS-%03lu\n"` if `< 1000` | `FormatASCII` |
| `0x00A0` (160) | `SHOW_ZERO_ADJUSTMENT` | 0 | `GetHardwareState` -> sign-extended 15-bit `OffsetAct` | `FormatLong("ZERO_ADJ", v)` |
| `0x00A1` (161) | `SHOW_ZERO_CHANNEL` | 0 | `OffStabMid` | `Format16` |
| `0x00A3` (163) | `SHOW_ZERO_STABILIZATION` | 0 | `(Control >> 5) & 1` | `FormatBool` |
| `0x00A4` (164) | `SHOW_ZERO_WIDTH` | 0 | `OffStabMax - OffStabMin + 1` | `Format16` |
| `0x00A5` (165) | `START` | 0..1 | `StartAcq()`: checks not active (`errMic=5`), checks presets not exceeded (`errMic=6`), sets `Control \|= 0x02` + `SetHardwareState` | `%000000069` (or `errMic 5/6/32`) |
| `0x00A9` (169) | `STOP` | 0..1 | `Control &= !0x02` + `SetHardwareState` | `%000000069` |
| `0x00BA` (186) | `SHOW_TRIGGER_SAMPLE` | 0 | `(InSightCtl >> 2) & 3`: `0="0ENABLE"`, `1="1PKD"`, `2="2LLD"`, `3="3RANDOM"` | `FormatASCII` |
| `0x00C1` (193) | `SHOW_MONITOR_MAXIMUM` | 0 | Constant `2` | `FormatLong("MAX", 2)` |
| `0x00C2` (194) | `SHOW_MONITOR_LABEL` | 1 | `0="Enable Counter"`, `1="Aux0 Counter"`, `2="Aux1 Counter"` (else `0x83/0x80`) | `FormatASCII` |
| `0x00C3` (195) | `SHOW_MONITOR_VALUE` | 1 | `GetHardwareState` -> `0=AuxECnt`, `1=Aux0Cnt`, `2=Aux1Cnt` | `FormatASCII("%u")` |
| `0x00D1` (209) | `SHOW_HV_POLARITY` | 0 | Constant `"POS"` | `FormatASCII("POS")` |
| `0x00F2` (242) | `SHOW_GATE` | 0 | `AuxCtl & 0xF`: `0="0OFF"`, `1="1COIN"`, `3="2ENABLE"`, `4="3EVENT"`, `8="4TAG"` | `FormatASCII` |
| `0x0106` (262) | `SHOW_NAI` | 0 | Constant `1` (`TRUE`) | `FormatBool(1)` |
| `0x0117` (279) | `LIST_GATE` | 0 | Static string | `"GATE Off Coincidence Enable Event\n"` |
| `0x0118` (280) | `SET_GATE` | 1 | `0->0`, `1->1`, `2->3`, `3->4`, `4->8` into `AuxCtl` bits `0..3` + `SetHardwareState` | `%000000069` |
| `0x0119` (281) | `LIST_GAIN_ADJUSTMENT` | 0 | Static string | `"GAIN_ADJU -100 100 -100 100\n"` |
| `0x011A` (282) | `LIST_ZERO_ADJUSTMENT` | 0 | Static string | `"ZERO_ADJU -100 100 -16384 16383\n"` |
| `0x011B` (283) | `SET_MODE_LIST` | 0 | Rejects if active (`0x83/0x87`); `Control &= !0x01`, mode=1 + `SetHardwareState` | `%000000069` |
| `0x011C` (284) | `LIST_SHAPING` | 0 | `AllowPUR=0`: `"SHAPING 75 100 125 150 175 200\n"`; `AllowPUR=1`: `"SHAPING 25 50 75 100 125 150 175\n"` | Raw keyword string |
| `0x011D` (285) | `SET_SHAPING` | 1 | Maps ordinal to `Width` bits `0..4`, pulses `Control` bit 7 (`0x80`) | `%000000069` |
| `0x011E` (286) | `SHOW_SHAPING` | 0 | Returns shaping ordinal (`0..=5` or `0..=6`) | `Format16` |
| `0x011F` (287) | `SHOW_TIME_SAMPLE` | 0 | Constant `0.083333...` us (`1/12 us` per InSight sample) | `FormatFloat("TIME_SAMP", 1/12)` |
| `0x0120` (288) | `ENABLE_PUR` | 0 | `Control2 \|= 0x80` + `SetHardwareState` | `%000000069` |
| `0x0121` (289) | `DISABLE_PUR` | 0 | `Control2 &= !0x80` + `SetHardwareState` | `%000000069` |
| `0x0122` (290) | `SHOW_PUR` | 0 | `(Control2 >> 7) & 1` | `FormatBool` |
| `0x0123` (291) | `SET_INSP_WIDTH` | 1 (f64) | `0..=21.25 us` (step `1/12 us`) -> `PurInspTim`, pulses `Control` bit 7 | `%000000069` / `0x40` |
| `0x0124` (292) | `SHOW_INSP_WIDTH` | 0 | `PurInspTim * 0.0833` | `FormatFloat("INSP_WIDTH", v)` |
| `0x0125` (293) | `SET_PROT_WIDTH` | 1 (f64) | `0..=21.25 us` (step `1/12 us`) -> `PurProtTim`, pulses `Control` bit 7 | `%000000069` / `0x40` |
| `0x0126` (294) | `SHOW_PROT_WIDTH` | 0 | `PurProtTim * 0.0833` | `FormatFloat("PROT_WIDTH", v)` |
| `0x0127` (295) | `SHOW_STATUS_LOGIC` | 0 | Calls `GetFPGASEUStatus()` (`0x13` on RH; `0` on Standard) | `Format16(seu)` |
| `0x0385..0x0389` | `COMPUTER`, `DIS/ENA_REMOTE`, `DIS/ENA_TRIG_SPEC` | 0 | No-op success | `%000000069` |
| `0x038D` (909) | `LIST_GAIN_CONVERSION` | 0 | Static string | `"GAIN_CONV 1024\n"` |
| `0x038E` (910) | `LIST_GAIN_FINE` | 0 | `sprintf("GAIN_FINE %.1f %.1f 13107 39322\n", 0.4, 1.2)` | `"GAIN_FINE 0.4 1.2 13107 39322\n"` |
| `0x038F` (911) | `LIST_HV` | 0 | Static string | `"HV 0 1200 0 960\n"` |
| `0x0390` (912) | `LIST_ROI_SAMPLE` | 0 | Static string | `"ROI_SAMP RESV RESV RESV LLD BUSY ULD RESV PKDET\n"` |
| `0x0393` (915) | `LIST_SHAPING_RISETIME` | 0 | Static string | `"SHAP_RISE 0.42 2.58 5 31\n"` |
| `0x0395` (917) | `LIST_TRIGGER_SAMPLE` | 0 | Static string | `"TRIG_SAMP Enable PeakDet LLD Random\n"` |
| `0x0396..0x039B` | `RESET_REMOTE`, `SET_DEVICE`, `SET_DISPLAY`, `SET_RADIX_BINARY`, `SET_SEGMENT`, `SET_SHAPING_CUSP` | 0..1 | No-op success | `%000000069` |
| `0x039C` (924) | `SET_WINDOW` | 0 or 2 | Sets session `m_nWinStart`, `m_nWinChans` (validated `start + len <= 1024`) | `%000000069` |
| `0x039D` / `0x03A1` | `SHOW_DEVICE` / `SHOW_SEGMENT` | 0 | Constant `1` | `Format8(1)` (`$A001246\n`) |
| `0x039E` (926) | `SHOW_FEATURES` | 0 | 4-word feature mask (depends on `AllowPUR`) | `FEATURES ...` |
| `0x039F` (927) | `SHOW_RADIX` | 0 | Constant `"BIN"` | `"BIN"` |
| `0x03A0` (928) | `SHOW_REMOTE` | 0 | Constant `0` (`FALSE`) | `FormatBool(0)` |
| `0x03A4` (932) | `SHOW_WINDOW` | 0 | Session `m_nWinStart`, `m_nWinChans` | `Format16x2` |
| `0x03A6` (934) | `TERMINAL` | 0 | No-op success | `%000000069` |
| `0x03A9` (937) | `VERIFY_SHAPING_RISETIME` | 1..2 | `VerifyValue(val + delta * 0.08, 0.42, 2.48, 0.08)` | `FormatFloat("SHAP_RISE", v)` |

---

## 3. Part II — Ethernet `digiBASE-E`

### 3.1 UDP Broadcast Discovery (Port `25122`) & TCP Device Info (`0x2714`)

1. **Direct TCP Probe (`0x2714`):**
   - When already connected to TCP port `41598`, sends `MMCmd(0x2714, tx=[], resp_len=0x68)` (104 bytes).
   - Inspects reply bytes `[26..32]` (6-byte MAC address). If non-zero, extracts fields directly and skips UDP.
2. **UDP Broadcast / Directed Discovery (Port `25122` = `0x6222`):**
   - Opens IPv4 UDP socket with `SO_BROADCAST = 1` and a `2000 ms` receive window.
   - Sends **9 bytes** (`"DIGIBASE\0"`, including the NUL terminator) to destination port `25122` (`0x6222`).
   - Expects a **104-byte (`0x68`)** datagram reply.
3. **104-Byte (`0x68`) Device-Info Response Layout (identical for TCP `0x2714` and UDP `25122`):**

| Byte Offset | Length | Type | Field |
|---:|---:|---|---|
| `0..10` | 10 B | opaque | Firmware/network header bytes |
| `10..26` | 16 B | `char[16]` | NUL-terminated ASCII device type/name (`"DIGIBASEE"`) |
| `26..32` | 6 B | `[u8; 6]` | 6-byte IEEE Ethernet MAC address |
| `32..104` | 72 B | opaque | Extended network/firmware configuration tail |

---

### 3.2 TCP Port `41598` (`0xA27E`) Framing, Timeouts & Reconnect

- **Connection:**
  - Target port: TCP **`41598`** (`0xA27E`), `TCP_NODELAY`, **4-second** default connect timeout.
- **Wire Frame (6-byte big-endian header):**

| Byte Offset | Size | Endianness | Field | Description |
|---:|---:|---|---|---|
| `0..2` | 2 B | **Big-Endian** `u16` | `wCmdID` | Command / opcode ID |
| `2..4` | 2 B | **Big-Endian** `u16` | `wOutLen` | Payload length in bytes following the 6-byte header (`0` if none) |
| `4..6` | 2 B | **Big-Endian** `u16` | `wRespLen` | Exact number of response bytes expected from the device |
| `6..6+wOutLen` | `wOutLen` B | Per-opcode | `payload` | Command-specific payload bytes |

- **Response Framing:**
  - The device sends **exactly `wRespLen` raw bytes** with no framing prefix or checksum.
- **Timeout & Reconnect Behavior:**
  - Default receive timeout: **`2 seconds`** (temporarily bumped to `20 s` during FPGA recovery `0x2713`).
  - Automatic reconnect-and-retry is gated strictly on `RetryPolicy::Idempotent` — never re-transmit non-idempotent side-effecting commands (`SetReg`/`SetRegL` mutations, `0x002C` flash save, `0x2AFB` flash commit, `0x2AFD` reset app data, or FIFO-draining List Mode `0x00BB` reads) after bytes have left the socket.

---

### 3.3 Complete `digiBASE-E` `MMCmd` Opcode Table

| `wCmdID` (Hex / Dec) | Operation | TX Payload (`wOutLen` B) | RX Payload (`wRespLen` B) | Endianness & Semantics |
|---:|---|---|---|---|
| `0x002C` (44) | `SaveParamToFlash` / `DACmdS2` | `key\0` + `val\0` (`strlen(key)+1 + strlen(val)+1`) | `2` B: `[errMac, errMic]` | Writes persistent app-data / flash parameter key-value pair (§3.4.2). |
| `0x003B` (59) | `SetHV` | `2` B: `[dac_be: u16]` | `2` B: `[errMac, errMic]` | Sets HV output DAC: `dac = min(trunc(min(volts, 1200.0) * 0.8547008547008548), 0x3FF)` (`1000/1170`). |
| `0x0067` (103) | `DDQueryStringS` | `key\0` (`strlen(key)+1`) | `buf_len + 2` B (`0x1A` or `0x80`): `[errMac, errMic, str...]` | Queries app-data / flash string (`HV_TARG`, `GATE_SETTING`, `ROIINTEG_PRESET`, `SerialNum`, `@ID`, `@DESC`, or arbitrary `SHOW_DATA_APPLICATION` key). |
| `0x0076` (118) | `GetHVEnb` | `0` B | `24` (`0x18`) B | `rx[2..6]` as `u32 != 0` indicates HV enabled. |
| `0x0077` (119) | `GetHV` | `0` B | `24` (`0x18`) B | `raw = u32::from_be_bytes(rx[2..6])`; `volts = raw as f64 * 1.5444`. |
| `0x0093` (147) | `ShowStat` (`DDQuery3Int`) | `0` B | `24` (`0x18`) B | `rx[0]=errMac`, `rx[1]=errMic`, `rx[2..6]=lt_le` (10 ms ticks -> `>> 1` for 20 ms), `rx[6..10]=rt_le` (10 ms -> `>> 1`), `rx[10..14]=status_le` (upper 16 bits `>> 16`: `b0` active, `b1` HV enabled -> `hw_stat=6` else `2`, `b2` InSight, `b3` List). |
| `0x0097` (151) | `DDQuery2Int` | `0` B | `6` B | Called by `SHOW_THRESHOLD_SAMPLE`. Requests `wRespLen = 6` and decodes `(enable_flag, threshold)`. |
| `0x009E` (158) | `DDQueryString0` | `0` B | `34` (`0x22`) B: `[errMac, errMic, str[32]]` | `SHOW_VERSION`: returns 32-byte NUL-terminated firmware version string (e.g., `"DBAE-..."`). |
| `0x00BB` (187) | `MMGetData` | `6` B: `[0x00, 0x00, start_le: u16, count_le: u16]` | `count * 4` B | Reads `count` **little-endian `u32`** words (PHA spectrum, InSight waveform, or List FIFO chunk `<= 0x800` with `start = 0`). |
| `0x00FC` (252) | `GetDetTemperature` | `0` B | `24` (`0x18`) B | `raw = u32::from_be_bytes(rx[2..6])`; `v = raw as f64 * (3.3 / 1024.0)` (`0.00322265625`); `temp_C = (53.421 - 10.73 * v) * v * v - 112.16 * v + 85.66`. |
| `0x01F4` (500) | `GetPCBTemp` | `0` B | `2` B: `[raw_le: u16]` | `(((raw_le << 1) as i16) >> 6) as f64 * 0.25` °C (signed 11-bit temperature in 0.25 °C steps, aligned in bits `5..15` after `<< 1`). |
| `0x0258` (600) | `ReadReg` | `2` B: `[addr_be: u16]` | **`26` (`0x1A`) B** | `rx[0]=errMac`, `rx[1]=errMic`, `rx[2..4] = val_le: u16`. |
| `0x0259` (601) | `SetReg` | `4` B: `[addr_be: u16, val_le: u16]` | **`26` (`0x1A`) B** | Writes 16-bit FPGA register. |
| `0x025A` (602) | `ReadRegL` | `2` B: `[addr_be: u16]` | **`24` (`0x18`) B** | `rx[0]=errMac`, `rx[1]=errMic`, `rx[2..6] = val_le: u32`. |
| `0x025B` (603) | `SetRegL` | `6` B: `[addr_be: u16, val_le: u32]` | **`24` (`0x18`) B** | Writes 32-bit FPGA register (sent as `[addr_be, lo_le: u16, hi_le: u16]`). |
| `0x2713` (10003) | `RecoverFPGA` | `0` B | `1` B | FPGA reload/recovery triggered if `0x2AFA` returns non-zero. Uses 20 s receive timeout. |
| `0x2714` (10004) | `GetDeviceInfo` | `0` B | `104` (`0x68`) B | Returns 104-byte device-info block (§3.1). |
| `0x2AFA` (11002) | `CheckFPGA` | `0` B | `1` B | FPGA integrity/health check (`rx[0] != 0` indicates damaged FPGA). |
| `0x2AFB` (11003) | `CommitFlash` | `0` B | `1` B | Commits/flushes staged `0x002C` parameters to non-volatile flash. |
| `0x2AFD` (11005) | `ResetAppData` | `0` B | `1` B | Resets application data in flash. |
| *Passthrough `DDCmd0`* | `DDCmd0` | `0` B | `2` B: `[errMac, errMic]` | Passthrough command IDs (see §3.6, e.g., `0x0022` `OPEN_FILE_FLASH`, `0x00B6` `ERASE_FLASH_FULL`, `0x0017`/`0x00B4` overflow preset, `0x0013`/`0x000A` BLR, `0x0018`/`0x000E` AutoPZ). |
| *Passthrough `DDCmd1`* | `DDCmd1` | `4` B: `[arg0_be: u32]` | `2` B: `[errMac, errMic]` | Passthrough 1-arg command IDs (see §3.6, e.g., `0x0009` `CLOSE_FILE_FLASH`, `0x0046` `SET_PZADJUST`, `0x0052` `SET_THRESHOLD_SAMPLE`). |

---

### 3.4 Complete `digiBASE-E` Hardware Register Map (`0x0000..0x351A`)

| Addr | Width | Init Default | Flash Key | Bitfields, Scaling & Behavior |
|---:|---:|---|---|---|
| `0x0000` | 16 | `0x000F` -> `0x0000` | — | Global / shaper / FIFO reset & test control: `b0..b1` (`0x03`) pulsed high->low after `SetShapeRise`/`SetShapeFlat`; `b2` (`0x04`) pulsed high->low in `ClearOutFifo`; `b3` (`0x08`) set/cleared by `SET_MODE_TEST` (`200..201` -> bit `val & 1`). |
| `0x0020` | 16 | `0x0000` | — | HV disable/control auxiliary register (written `0` on init and `DISABLE_HV` after `SetHV(0.0)`). |
| `0x0100` | 32 | *(RO)* | — | Count Rate Monitor (`SHOW_CRM` -> `ReadRegL(0x0100)`). |
| `0x010E` | 16 | `0x0F58` | — | Front-end / ADC baseline init constant (`3928`). |
| `0x0110` | 16 | `0x0000` | — | Front-end auxiliary init register. |
| `0x0204` | 16 | `0x0F3C` | — | Trapezoidal filter constant (`3900`). |
| `0x0206` | 16 | `0x0019` (`25` = `1.00 us`) | `TRSIZ` | Trapezoidal **rise time** in `0.04 us` (40 ns) ticks: `0.60..=2.00 us` (`15..=50`). Updating `0x0206` also updates `0x0208 = new_rise + old_flattop`, pulses `0x0000` bits `0x03`, and pulses `0x2300` (`1`->`0`). |
| `0x0208` | 16 | `0x0028` (`40`, flat=`15`=`0.60 us`) | `TDSIZ` | Trapezoidal **rise + flat-top** (`TDSIZ = TRSIZ + flattop_ticks`): `flattop` in `0.04..=2.00 us` (`1..=50` ticks). `SHOW_SHAPING` = `TDSIZ * 0.04`; `SHOW_INSP_WIDTH` = `(TRSIZ + TDSIZ) * 0.04`; `SHOW_SHAPING_FLATTOP` = `(TDSIZ - TRSIZ) * 0.04` (resets to `0x28`/`0x19` if `TDSIZ <= TRSIZ`). |
| `0x0FFF` | 16 | *(RO)* | — | FPGA logic version (`SHOW_VERSION_LOGIC` -> `"FPGA version=%d"`). |
| `0x2300` | 16 | `1` -> `0` | — | DSP/shaper parameter load strobe (pulsed `1` then `0` after writing `0x0206`/`0x0208`). |
| `0x2302` | 16 | `0x0000` | — | DSP init register. |
| `0x230C` | 16 | `0x0000` | — | DSP init register. |
| `0x2320` | 16 | `0x0000` | `PUR` | Pile-up Rejector enable (`0` = disabled, `1` = enabled). |
| `0x3000` | 16 | *(RO)* | — | Hardware status: `b0` (`0x01`) active/acquiring; `b2` (`0x04`) Sample/InSight mode; `b3` (`0x08`) List mode (if neither `b2` nor `b3`, PHA); `b4` (`0x10`) InSight waveform ready; `b5` (`0x20`) digital input state (`SHOW_INPUT`). |
| `0x3002` | 16 | `0x1000` | `ZEROSTAB`, `GAINSTAB` | Master control register: `b0` (`0x01`) Start/Acquire; `b1` (`0x02`) InSight/Sample mode; `b2` (`0x04`) List mode; `b3` (`0x08`) GainStab enable; `b4` (`0x10`) ZeroStab enable; **`b5..b13` & `b15`** = Gate/Sync mode bits (§3.4.1; `ClearCounters` briefly clears & restores `0x0C00`); **`b14` (`0x4000`)** = Digital Output (`SET_OUTPUT`, `SET_OUTPUT_HIGH/LOW`, `STEP_OUTPUT`, `SHOW_OUTPUT`). |
| `0x3004` | 16 | `0x0000` | — | Test mode mask (`SET_MODE_TEST(n)` when `n < 100` or `n >= 202`: writes `0` if `n == 0`, else `1 << n`). |
| `0x3008` | 16 | `0x0000` | — | InSight control: `b0..b1`: `TRIG_SAMP` (`0="0RANDOM"`, `1="1LLD"`, `2="2PKD"`, `3="3GATE"`); `b2..b4`: `ROI_SAMP` (§3.4.1); `b5..b6`: test mode (`SET_MODE_TEST(100..103)` writes `(n & 3) << 5` and arms InSight); `b7` (`0x80`): InSight arm strobe (pulsed `1`->`0` by `ArmInsight`). |
| `0x3100` | 16 | `0x0004` (`2048` ch) | `CONVGAIN` | Conversion gain shift (`channels = 0x8000 >> (reg & 7)`): `7=256`, `6=512`, `5=1024`, `4=2048` (default), `3=4096`. `SetConvGain` rescales `0x3114`/`0x3118` by `(val << old) >> new` and clears ROIs above old range when expanding. |
| `0x3102` | 16/32 | `0x0000` | — | Zero offset target (signed 15-bit clamped `-16384..=16383`; written before pulsing `0x310A`; also synced from `0x310C` in `SetGainFine` and `INIT_GAIN_STAB`). |
| `0x3106` | 32 (`+0x3108`) | `0x004212C0` (`4,330,176` = `1.000`) | `SETFINEGAIN0` (`0x3106`), `SETFINEGAIN1` (`0x3108`) | Fine gain target (`u32`): `gain = raw * 2.3093749538125008e-7` (`1 / 4,330,176` approx). Range: `0.3333..=1.0000`, raw `0x00160640` (`1,443,392`)..=`0x004212C0` (`4,330,176`). Latched by pulsing `0x310A` (`1`->`0`). |
| `0x310A` | 16 | `1` -> `0` | — | Fine gain / zero offset load strobe (`1` then `0`). |
| `0x310C` | 16 | *(RO)* | — | Actual zero offset (15-bit signed: if bit 14 `0x4000` set, OR `0xFFFF8000`). |
| `0x3110` | 32 | *(RO)* | — | Actual fine gain (`SHOW_GAIN_ADJUSTMENT`: `round(((actual - target) * 100.0) / target)`). |
| `0x3114` | 16 | `0x0014` (`20`) | `LLD` | Lower-level discriminator channel (`0..conv_gain - 1`). |
| `0x3118` | 16 | `0x07FF` (`2047`) | `ULD` | Upper-level discriminator channel (`0..conv_gain - 1`). |
| `0x3200` | 16 | `0x0000` | — | Preset & counter control: `b0` (`0x01`) List mode preset/enable (set in `SetMode(2)`); `b1` (`0x02`) RT preset enable; `b2` (`0x04`) LT preset enable; `b3` (`0x08`) ROI integral preset enable; `b4` (`0x10`) ROI peak preset enable; `b6` (`0x40`) counter load/clear strobe (pulsed `1`->`0` in `ClearCounters`, `SetLT`, `SetRT`). |
| `0x3202` | 32 | `0` | `PRESET_LT` | Live-time preset in **10 ms ticks** (`= 2 * u32_20ms_ticks`). |
| `0x3206` | 32 | `0` | `PRESET_RT` | Real-time preset in **10 ms ticks** (`= 2 * u32_20ms_ticks`). |
| `0x320A` | 16 | — | — | List-mode preset/control register (written `1` by `SetMode(2)`). |
| `0x320E` | 32 | `0` | `PRESET_PEAK` | ROI peak preset counts (`0` disables `0x3200` bit `0x10`). |
| `0x3212`..`0x3216` | 3 x 16 (48-bit) | `0` | `ROIINTEG_PRESET` | 48-bit ROI integral preset: `0x3212` = bits `0..15`, `0x3214` = bits `16..31`, `0x3216` = bits `32..47` (`0` clears `0x3200` bit `0x08`). |
| `0x3218` | 32 | *(RO)* | — | Live-time actual counter in **10 ms ticks** (`>> 1` for 20 ms ticks). |
| `0x321C` | 32 | *(RO)* | — | Real-time actual counter in **10 ms ticks** (`>> 1` for 20 ms ticks). |
| `0x3224` | 32 | `0` | — | Live-time counter load value (10 ms ticks; latched by pulsing `0x3200` bit `0x40`). |
| `0x3228` | 32 | `0` | — | Real-time counter load value (10 ms ticks; latched by pulsing `0x3200` bit `0x40`). |
| `0x3232` | 32 | *(RO)* | — | Event counter (`SHOW_MONITOR_VALUE 0`, `"Event Counter"`). |
| `0x3302` / `0x3304` / `0x3306` | 16 each | `0` | `GAINSTAB` | Gain stabilizer **Max** (`0x3302`), **Min** (`0x3304`), **Mid** (`0x3306`). Width = `Max - Min + 1`. |
| `0x3322` / `0x3324` / `0x3326` | 16 each | `0` | `ZEROSTAB` | Zero stabilizer **Max** (`0x3322`), **Min** (`0x3324`), **Mid** (`0x3326`). Width = `Max - Min + 1`. |
| `0x3400` | 16 | — | — | Memory engine command: **`6`** = OR mask (`SetROI` with `0x80000000`, or `SetData` after clearing); **`7`** = AND mask (`ClearROI` with `0x7FFFFFFF`, `ClearData` with `0x80000000` to preserve ROIs or `0x00000000` to wipe data+ROIs). Poll `0x3404` after writing. |
| `0x3404` | 16 | *(RO)* | — | Memory engine busy flag (poll until `ReadReg(0x3404) == 0`). |
| `0x3410` | 32 | — | — | Memory engine data/mask operand (`0x80000000`, `0x7FFFFFFF`, `0x00000000`, or fill value). |
| `0x3414` | 32 | — | — | Memory engine start channel (adds `+0x1000` when `view > 0`, i.e., Routed View 1). |
| `0x3418` | 32 | — | — | Memory engine channel count (`0x2000` in `ClearData` to cover both views). |
| `0x351A` | 32 | *(RO)* | — | List Mode output FIFO fill count: `halfwords = ReadRegL(0x351A) & 0x7FFFF`; `words_u32 = halfwords >> 1`. |

#### 3.4.1 `SetGate` (`0x3002`) & `SetROISamp` (`0x3008`) Exact Bit Mappings

**Gate modes (`0x3002`):** Preserves `reg & 0x401F` (start/mode/stab/DIO bits), ORs `mode_bits`, writes `(val & 0xFFBF)` first and then `val` to `0x3002` (edge-triggers bit 6 when set). Persisted in flash key `GATE_SETTING` (`0..=7`).

| Gate ID | Name (`SHOW_GATE`) | `0x3002` Bits OR'd |
|---:|---|---|
| `0` | `"0None"` | `0x1000` |
| `1` | `"1AcqCntrol"` | `0x1020` |
| `2` | `"2AcqTrigger"` | `0x1040` |
| `3` | `"3CoinGate"` | `0x1080` |
| `4` | `"4EventCounter"` | `0x1400` |
| `5` | `"5Routing"` | `0x1200` |
| `6` | `"6Sync"` | `0x0140` |
| `7` | `"7SyncMaster"` | `0xA140` |

*(When stopped, `SET_GATE` updates bits `0x1000`/`0x2000` in `0x3002` and applies full `SetGate` when `StartAcq` runs.)*

**InSight ROI Sample (`0x3008` bits `2..4`):**

| Input Mask (`SET_ROI_SAMPLE`) | `0x3008` bits `[4:2]` | `LIST_ROI_SAMPLE` Label |
|---:|---:|---|
| `0x00` (0) | `0` (`0x00`) | `<none>` |
| `0x80` (128) | `1` (`0x04`) | `PeakDet` |
| `0x20` (32) | `2` (`0x08`) | `Busy` |
| `0x08` (8) | `3` (`0x0C`) | `BLR` |
| `0x02` (2) | `4` (`0x10`) | `PileUpReject` |
| `0x04` (4) | `5` (`0x14`) | `NegBLDisc` |
| `0x10` (16) | `6` (`0x18`) | `PosBLDisc` |
| `0x01` (1) | `7` (`0x1C`) | `Gate` |

#### 3.4.2 Flash Persistence Keys
Changed settings are staged via `MMCmd(0x002C)` (`DACmdS2`) and flushed to non-volatile flash via `MMCmd(0x2AFB)`:
- `SETFINEGAIN0`, `SETFINEGAIN1` (`%d` decimal of 16-bit regs `0x3106`, `0x3108`)
- `ULD`, `LLD`, `TRSIZ`, `TDSIZ`, `CONVGAIN`, `PUR`, `PRESET_RT`, `PRESET_LT`, `PRESET_PEAK`, `ROIINTEG_PRESET`, `HV_TARG`, `GATE_SETTING`
- `ZEROSTAB`, `GAINSTAB` (`"%d %d %d %d"` = `enable min mid max`)
- `ROIs` (packed ROI ranges), `SerialNum`, `@ID`, `@DESC`

---

### 3.5 Ethernet Data Readout: PHA, List Mode & InSight (`MMGetData` `0x00BB`)

#### 3.5.1 PHA Mode (`mode == 0`)
1. If `view > 0` (Routed View 1), adds **`0x1000`** (`4096`) to `start_chan`.
2. Calls `MMGetData`: sends `MMCmd(0x00BB)` with 6-byte payload `[0x00, 0x00, start_le: u16, count_le: u16]` and receives `num_chans * 4` bytes of **little-endian `u32`** words.
3. Bit `31` (`0x8000_0000`) is the **hardware ROI flag** (managed in hardware spectrum RAM by registers `0x3400..0x3418`), and bits `0..=30` (`0x7FFF_FFFF`) are the 31-bit count.

#### 3.5.2 List Mode (`mode == 2`)
1. Reads FIFO fill count via `ReadRegL(0x351A)`: `halfwords = raw & 0x7FFFF`, `avail_words = halfwords >> 1`.
2. If `avail_words < 1`, returns an empty batch immediately.
3. Caps `words_to_read = min(avail_words, max_words)`.
4. Loops in chunks of **`<= 0x800` (2,048 words = 8,192 bytes)** per `MMCmd(0x00BB)` with payload `[0x00, 0x00, 0x00, 0x00, chunk_le: u16]`, receiving `chunk * 4` bytes of raw little-endian `u32` words.
5. **32-bit List Mode Event Word Format (`MIOFEAT_LISTMODEDBE`, bit 115):**
   - Raw little-endian `u32` FIFO words are returned verbatim in `ListBatch`.
   - Because `0x00BB` in List Mode destructively drains the hardware FIFO, every chunk transfer **must** use `RetryPolicy::NonIdempotent`.

#### 3.5.3 InSight Waveform Mode (`mode == 1`)
1. Reads `ReadReg(0x3000)` and checks bit `4` (`0x10`, waveform ready). If clear, fails (`err_mic |= 0x80`).
2. Reads **`1024` (`0x400`)** little-endian `u32` waveform words (`4,096` bytes) in a single `MMCmd(0x00BB)` transfer (`[0x00, 0x00, 0x00, 0x00, 0x00, 0x04]`).
3. Re-arms via `ArmInsight`: sets `0x3008` bit `7` (`0x80`) high, then clears `0x3008` bit `7` (`0x80`) low (`1`->`0`).

---

### 3.6 Ethernet CONNECTIONS-32 Command Matrix (Opt-in `feature = "ascii"`)

Gated behind the opt-in `ascii` Cargo feature (disabled by default; typed async Rust APIs cover all hardware controls directly).

#### `SHOW_FEATURES` (`0x039E`) Exact 128-Bit Mask
Formatted as `FEATURES <w0> <w1> <w2> <w3>\n`:

- **Words:** `[0x8030193D, 0x618B000C, 0xA1A80D00, 0x00081008]` (**32 bits set**):
  - Word 0: `0` (`CONVGAIN`), `2` (`FINEGAIN`), `3` (`GAINSTAB`), `4` (`ZEROSTAB`), `5` (`PHAMODE`), `8` (`SAMPMODE`), `11` (`HVPOWER`), `12` (`HVENHANCED`), `20` (`APPDATA`), `21` (`SERIALNUM`), `31` (`GATEMODE`).
  - Word 1: `34` (`LLD`), `35` (`ULD`), `48` (`EXPLORESHAPE`), `49` (`ADVANCEDSHAPE`), `51` (`SHOWSTAT`), `55` (`FLOATFINE`), `56` (`PUR`), `61` (`ORDINALSHAP`), `62` (`LISTGAINS`).
  - Word 2: `72` (`DSPPTRIG`), `74` (`COUNTRATE`), `75` (`MULTIZDT`), `83` (`EXPLORESTAB`), `85` (`NOCUSP`), `87` (`LISTGATE`), `88` (`MONITORS`), `93` (`MULTIVIEWDATA`), `95` (`HVNOSETPOL`).
  - Word 3: `99` (`SHOWTIMESAMP`), `108` (`PZREADONLYPPG`), `115` (`LISTMODEDBE`).

#### Handled Ethernet ASCII Commands (228 Total Handled IDs)

| ID (Hex / Dec) | ASCII Command | Params | Hardware Action / Register / `MMCmd` | Response Format |
|---|---|---|---|---|
| `0x0002` (2) | `CLEAR` | 0 | `ClearCounters()` + `ClearData(false)` (preserves ROIs) | `%000000069` |
| `0x0003` (3) | `CLEAR_ALL` | 0 | Rejects if active (`0x83/0x87`); `ClearCounters()` + `ClearData(view==0)` + `ClearPresets()` | `%000000069` |
| `0x0004` (4) | `CLEAR_COUNTERS` | 0 | `ClearCounters()`: clears/restores `0x3002 & 0xF3FF`, zeroes `0x3224`/`0x3228`, pulses `0x3200` bit `0x40` | `%000000069` |
| `0x0005` (5) | `CLEAR_DATA` | 0..2 | `ClearData(false)`: `0x3418=0x2000`, `0x3414=0`, `0x3410=0x80000000`, `0x3400=7`, wait `0x3404==0` | `%000000069` |
| `0x0006` (6) | `CLEAR_PRESETS` | 0 | Rejects if active; clears `0x3200` bits `0x1E`, zeroes `0x3202`/`0x3206`/`0x320E`/`0x3212`, saves `ROIINTEG_PRESET="0"` | `%000000069` |
| `0x0007` (7) | `CLEAR_ROI` | 0..2 | `ClearROI(start, end)`: `0x3410=0x7FFFFFFF`, `0x3414=start(+0x1000)`, `0x3418=len`, `0x3400=7` | `%000000069` |
| `0x000B` / `0x0014` | `DIS/ENA_GAIN_STAB` | 0 | Clears/sets `0x3002` bit `0x08` | `%000000069` |
| `0x000C` (12) | `DISABLE_HV` | 0 | `SetHV(0.0)` (`0x003B`) + `SetReg(0x0020, 0)` | `%000000069` |
| `0x0012` / `0x001C` | `DIS/ENA_ZERO_STAB` | 0 | Clears/sets `0x3002` bit `0x10` | `%000000069` |
| `0x0015` (21) | `ENABLE_HV` | 0 | Queries `HV_TARG` via `0x0067` and calls `SetHV(target)` (`0x003B`) | `%000000069` |
| `0x001D` (29) | `INITIALIZE` | 0 | `ResetHardwareState()`: reads `SerialNum`/`@ID`/`@DESC`, `SetDefaultRegisterVals()`, `ResetAppData(0x2AFD)`, restores IDs | `%000000069` |
| `0x001E` (30) | `INITIALIZE_GAIN_STAB` | 0 | Clears `0x3002` bit `0x08`, copies `0x310C` -> `0x3102`, pulses `0x310A` (`1`->`0`) | `%000000069` |
| `0x001F` (31) | `INITIALIZE_ZERO_STAB` | 0 | Clears `0x3002` bit `0x10`, writes `0` -> `0x3102`, reloads `0x3110`->`0x3106`, pulses `0x310A`, restores `0x3106` | `%000000069` |
| `0x0025` (37) | `RESET` | 0 | No-op | `%000000069` |
| `0x0026` (38) | `SAMPLE` | 0 | `GetInsighData()` (`0x3000 & 0x10` -> `MMGetData` 1024 words -> `ArmInsight`) | `%000000069` / `0x80` |
| `0x0028` / `0x0029` | `SET_CORRECTION_ALL` / `FLATTOP` | 1 (f64) | Local `VerifyValue(v, -1.0, 0.9921875, 1/128)` (no hardware write; warns `0x40` if rounded) | `%000000069` / `0x40` |
| `0x002B` (43) | `SET_DATA` | 1 or 3 | `SetData(start, count, val)` via memory engine `0x3400..0x3418` | `%000000069` |
| `0x002C` (44) | `SET_DATA_APPLICATION` | 2 str | `DACmdS2(0x002C, key, val)` (marks flash dirty unless `key == "@START"`) | `%000000069` |
| `0x0032` (50) | `SET_GAIN_ADJUSTMENT` | 1 (f64) | Clamps `-100..=100%`, computes `target * (1 + pct/100)` via `SetGainFine`, then restores target `0x3106` | `%000000069` |
| `0x0033` / `0x003A` | `SET_GAIN_CHANNEL` / `WIDTH` | 1 | Rejects if `0x3002 & 0x08` (`0x83/0x88`); updates `0x3302`/`0x3304`/`0x3306` | `%000000069` |
| `0x0035` (53) | `SET_GAIN_CONVERSION` | 1 | `SetConvGain`: `256->7, 512->6, 1024->5, 2048->4, 4096->3` in `0x3100`; rescales LLD/ULD & clears excess ROIs | `%000000069` |
| `0x0036` (54) | `SET_GAIN_FINE` | 1 (f64) | `SetGainFine`: `0.3333..=1.0`, `step=2.30937495e-7`, min `0x160640` -> `0x3106`, pulse `0x310A` | `%000000069` / `0x40` |
| `0x003B` (59) | `SET_HV` | 1 | Saves `HV_TARG` via `0x002C`; if HV currently enabled (`0x0076`), immediately calls `SetHV` (`0x003B`) | `%000000069` |
| `0x003C` (60) | `SET_INTEGRAL_PRESET` | 1 | Saves `ROIINTEG_PRESET` via `0x002C` (applied to `0x3212..0x3216` on `StartAcq`) | `%000000069` |
| `0x003E` / `0x0056` | `SET_LIVE` / `SET_TRUE` | 1 | Loads `0x3224` or `0x3228` with `val * 2` (10 ms ticks) and pulses `0x3200` bit `0x40` | `%000000069` |
| `0x003F` / `0x0057` | `SET_LIVE_PRESET` / `SET_TRUE_PRESET` | 1 | Rejects if active; writes `val * 2` (10 ms ticks) to `0x3202`/`0x3206` & sets/clears `0x3200` bit `0x04`/`0x02` | `%000000069` |
| `0x0040` / `0x0058` | `SET_LLD` / `SET_ULD` | 1 | Validates `< conv_gain`; writes `0x3114` / `0x3118` | `%000000069` |
| `0x0042` / `0x0044` / `0x011B` | `SET_MODE_PHA` / `SAMPLE` / `LIST` | 0 | `SetMode(0/1/2)`: updates `0x3002` bits `1..2`, arms InSight (`1`), or clears counters/data/FIFO + sets `0x320A=1`, `0x3200 \|= 1` (`2`) | `%000000069` |
| `0x0043` (67) | `SET_MODE_TEST` | 1 | `100..=103`: `0x3008` bits `5..6` + `ArmInsight`; `200..=201`: `0x0000` bit `3` + `ArmInsight`; else `0x3004 = (n==0 ? 0 : 1<<n)` | `%000000069` |
| `0x0045` (69) | `SET_PEAK_PRESET` | 1 | Writes `0x320E` & sets/clears `0x3200` bit `0x10` | `%000000069` |
| `0x0048` (72) | `SET_ROI` | 2 | Validates `start+len-1 <= conv_gain`; `0x3410=0x80000000`, `0x3400=6` | `%000000069` |
| `0x0049` (73) | `SET_ROI_SAMPLE` | 1 | `SetROISamp` -> `0x3008` bits `2..4` (§3.4.1) | `%000000069` |
| `0x004A` / `0x004B` | `SET_SHAPING_FLATTOP` / `RISETIME` | 1 (f64) | `0.04..=2.00 us` / `0.60..=2.00 us` (step `0.04 us`) -> `0x0206`/`0x0208`, pulse `0x0000` & `0x2300` | `%000000069` / `0x40` |
| `0x004F` (79) | `SET_SNUM` | 1 str | `SaveParamToFlash("SerialNum", str)` (`0x002C`) | `%000000069` |
| `0x0050` (80) | `SET_THRESHOLD_NEGATIVE` | 1 | No-op success | `%000000069` |
| `0x0052` (82) | `SET_THRESHOLD_SAMPLE` | 1 (f64) | Quantizes `(-1..1)` or `(-8388608..8388607)` and forwards via `DDCmd1(0x0052, val)` | `%000000069` / `0x40` |
| `0x0055` (85) | `SET_TRIGGER_SAMPLE` | 1 | Writes `val & 3` to `0x3008` bits `0..1` + `ArmInsight` | `%000000069` |
| `0x0059` (89) | `SET_ZERO_ADJUSTMENT` | 1 (f64) | Clamps `-16384..=16383` -> `0x3102`, latches `0x310A` while preserving `0x3106` | `%000000069` |
| `0x005A` / `0x005C` | `SET_ZERO_CHANNEL` / `WIDTH` | 1 | Rejects if `0x3002 & 0x10` (`0x83/0x88`); updates `0x3322`/`0x3324`/`0x3326` | `%000000069` |
| `0x005D` (93) | `SHOW_ACTIVE` / `DEVICES` | 0 | `IsActive()` -> `ReadReg(0x3000) & 1` | `Format16(0 or 1)` |
| `0x0061` (97) | `SHOW_CONFIGURATION` | 0 | `sprintf("0204800001%5.5u" + 75 x '0', GetConvGain())` | `FormatConfig` (`$J...`) |
| `0x0062` (98) | `SHOW_CONFIGURATION_MASK` | 0 | `0x7FFFFFFF`, `0x80000000` | `CONF_MASK 02147483647 02147483648\n` |
| `0x0064` (100) | `SHOW_CORRECTION_FLATTOP` | 0 | Constant `0.0` | `FormatFloat("CORR_FLAT", 0.0)` |
| `0x0066` (102) | `SHOW_CRM` | 0 | `ReadRegL(0x0100)` | `FormatLong("CRM", val)` |
| `0x0067` (103) | `SHOW_DATA_APPLICATION` | 1 str | `DDQueryStringS(0x0067, key, 126)` | `FormatASCII` |
| `0x006A` / `0x0084` | `SHOW_DEBUG` / `SHOW_MODE_TEST` | 0 | Debug print only | `%000000069` |
| `0x006C` (108) | `SHOW_DELAY_SAMPLE` | 0 | Constant `0` | `Format16(0)` |
| `0x006D` (109) | `SHOW_GAIN_ADJUSTMENT` | 0 | `round(((ReadRegL(0x3110) - ReadRegL(0x3106)) * 100.0) / target)` | `FormatLong("GAIN_ADJ", pct)` |
| `0x006E` / `0x0075` | `SHOW_GAIN_CHANNEL` / `WIDTH` | 0 | `ReadReg(0x3306)` / `ReadReg(0x3302) - ReadReg(0x3304) + 1` | `Format16` |
| `0x0070` (112) | `SHOW_GAIN_CONVERSION` | 0 | `GetConvGain()` (`0x8000 >> (ReadReg(0x3100) & 7)`) | `Format16` |
| `0x0071` (113) | `SHOW_GAIN_FINE` | 0 | `ReadRegL(0x3106) * 2.3093749538125008e-7` | `FormatFloat("GAIN_FINE", g)` |
| `0x0072` / `0x00D1` | `SHOW_GAIN_POLARITY` / `SHOW_HV_POLARITY` | 0 | Constant `"POS"` | `FormatASCII("POS")` |
| `0x0074` / `0x00A3` | `SHOW_GAIN_STAB` / `SHOW_ZERO_STAB` | 0 | `(ReadReg(0x3002) >> 3) & 1` / `(>> 4) & 1` | `FormatBool` |
| `0x0076..0x0078` | `SHOW_HV` / `ACTUAL` / `TARGET` | 0 | `0x76` upgrades to `0x77` if `GetHVEnb`; `0x77` calls `GetHV` (`0x0077`); `0x78` queries `HV_TARG` (`0x0067`) | `Format16x2(volts, hv_stat)` (`6` if enb else `2`) |
| `0x0079` / `0x0086` / `0x0087` | `SHOW_INTEGRAL` / `PEAK` / `PEAK_CHANNEL` | 0..2 | Reads PHA spectrum via `GetData` and computes sum / max / argmax | `Format32` / `Format16` |
| `0x007A` / `0x0088` | `SHOW_INTEGRAL_PRESET` / `PEAK_PRESET` | 0 | `GetROIIntgPreset` (`0x0067` `ROIINTEG_PRESET`) / `ReadRegL(0x320E)` | `Format32` |
| `0x007C` (124) | `SHOW_LENGTH_SAMPLE` | 0 | Constant `1024` (`0x400`) | `Format16(1024)` |
| `0x007D` / `0x007F` / `0x0080` | `SHOW_LIVE` / `PRESET` / `REMAINING` | 0 | `ReadRegL(0x3218) >> 1` / `ReadRegL(0x3202) >> 1` / `(preset - live) >> 1` | `Format32` |
| `0x0081` / `0x009D` | `SHOW_LLD` / `SHOW_ULD` | 0 | `ReadReg(0x3114)` / `ReadReg(0x3118)` | `Format16` |
| `0x0083` (131) | `SHOW_MODE` | 0 | `ReadReg(0x3000)`: `b2`->`"SAM"`, `b3`->`"LIS"`, else `"PHA"` | `FormatASCII` |
| `0x0085` / `0x008C` | `SHOW_NEXT` / `SHOW_ROI` | 0 | Constant `(0, 0)` | `Format16x2(0, 0)` |
| `0x008D` (141) | `SHOW_ROI_SAMPLE` | 0 | `GetROISamp()` (`0x3008` bits `2..4` -> bitmask) | `Format16` |
| `0x008E` / `0x008F` / `0x011E` / `0x0124` | `SHOW_SHAP_FLAT` / `RISE` / `SHAP` / `INSP_WIDTH` | 0 | `(0x208 - 0x206)*0.04` / `0x206*0.04` / `0x208*0.04` / `(0x206 + 0x208)*0.04` | `FormatFloat` |
| `0x0092` (146) | `SHOW_SNUM` | 0 | `DDQueryStringS(0x0067, "SerialNum", 24)` | `FormatASCII` |
| `0x0093` (147) | `SHOW_STATUS` | 0 | `ShowStat()` (`MMCmd(0x0093)` via `DDQuery3Int`) | `FormatStat` (`$M...`) |
| `0x0097` (151) | `SHOW_THRESHOLD_SAMPLE` | 0 | `DDQuery2Int(0x0097)` -> `FormatLong("THR_ENA"/"THR_DIS", val)` | `FormatLong` |
| `0x009A` / `0x009B` / `0x009C` | `SHOW_TRUE` / `PRESET` / `REMAINING` | 0 | `ReadRegL(0x321C) >> 1` / `ReadRegL(0x3206) >> 1` / `(preset - real) >> 1` | `Format32` |
| `0x009E` (158) | `SHOW_VERSION` | 0 | `DDQueryString0(0x009E, 32)` | `FormatASCII` |
| `0x009F` (159) | `SHOW_VERSION_LOGIC` | 0 | `ReadReg(0x0FFF)` -> `"FPGA version=%d"` | `FormatASCII` |
| `0x00A0` (160) | `SHOW_ZERO_ADJUSTMENT` | 0 | Sign-extended 15-bit `ReadReg(0x310C)` | `FormatLong("ZERO_ADJ", v)` |
| `0x00A1` / `0x00A4` | `SHOW_ZERO_CHANNEL` / `WIDTH` | 0 | `ReadReg(0x3326)` / `ReadReg(0x3322) - ReadReg(0x3324) + 1` | `Format16` |
| `0x00A5` (165) | `START` | 0..1 | `StartAcq()`: applies `SetGate`, `SetROIIntgPreset`, checks presets/active, sets `0x3002 \|= 1` | `%000000069` |
| `0x00A9` (169) | `STOP` | 0..1 | `StopAcq()`: `0x3002 &= !1` | `%000000069` |
| `0x00BA` (186) | `SHOW_TRIGGER_SAMPLE` | 0 | `ReadReg(0x3008) & 3`: `0="0RANDOM"`, `1="1LLD"`, `2="2PKD"`, `3="3GATE"` | `FormatASCII` |
| `0x00BD` (189) | `SHOW_RATE_ZDT` | 0 | Constant `0` | `Format8(0)` |
| `0x00C1` (193) | `SHOW_MONITOR_MAXIMUM` | 0 | Constant `0` | `FormatLong("MAX", 0)` |
| `0x00C2` (194) | `SHOW_MONITOR_LABEL` | 1 | `0="Event Counter"` (else `0x83/0x80`) | `FormatASCII` |
| `0x00C3` (195) | `SHOW_MONITOR_VALUE` | 1 | `0` -> `ReadRegL(0x3232)` (`1..=2` -> `0`, else `0x83/0x80`) | `FormatASCII("%u")` |
| `0x00F2` (242) | `SHOW_GATE` | 0 | `GetGate()` (`0x0067` `GATE_SETTING`) -> `"0None".."7SyncMaster"` | `FormatASCII` |
| `0x00FC` (252) | `SHOW_DETECTOR_TEMPERATURE` | 0 | `GetDetTemperature()` (`MMCmd(0x00FC)`) | `FormatFloat("DET_TEMP", c)` |
| `0x0106` (262) | `SHOW_NAI` | 0 | Constant `1` (`TRUE`) | `FormatBool(1)` |
| `0x0117` (279) | `LIST_GATE` | 0 | Static string | `"GATE None AcqCntrol AcqTrigger CoincGate EventCounter Routing Sync SyncMaster\n"` |
| `0x0118` (280) | `SET_GATE` | 1 | Saves `GATE_SETTING` via `0x002C`; if active calls `SetGate(n)`, else updates `0x3002` sync bits | `%000000069` |
| `0x0119` / `0x011A` | `LIST_GAIN_ADJ` / `LIST_ZERO_ADJ` | 0 | Static strings | `"GAIN_ADJU -100 100 -100 100\n"` / `"ZERO_ADJU -100 100 -16384 16383\n"` |
| `0x011C` (284) | `LIST_SHAPING` | 0 | Static string | `"SHAPING 120 125 150 175 200 250 300 350 450 500 600 700 800 900 1000\n"` |
| `0x011D` (285) | `SET_SHAPING` | 1 | Rejected (`0x83/0x81`) — use `SET_SHAPING_RISETIME` / `FLATTOP` | `%131129086` |
| `0x011F` (287) | `SHOW_TIME_SAMPLE` | 0 | Constant `0.04` us (40 ns per sample) | `FormatFloat("TIME_SAMP", 0.04)` |
| `0x0120` / `0x0121` / `0x0122` | `ENA/DIS/SHOW_PUR` | 0 | Writes `1`/`0` or reads `0x2320` | `%000000069` / `FormatBool` |
| `0x0127` (295) | `SHOW_STATUS_LOGIC` | 0 | Constant `1` | `Format16(1)` |
| `0x0163` / `0x0164` / `0x0165` | `SET/SHOW/LIST_VIEW` | 0..1 | Sets/reads `iViewNum` (`0`=Regular, `1`=Routed `+0x1000`); `LIST_VIEW` = `"VIEW Regular Routed\n"` | `%000000069` / `Format32` / raw |
| `0x0166` (358) | `SHOW_BT` | 0 | `GetPCBTemp()` (`MMCmd(0x01F4)`) -> `"%.02f"` | `FormatASCII` |
| `0x017F` (383) | `SHOW_INPUT` | 0..1 | `(ReadReg(0x3000) & 0x20) != 0` -> `1` or `0` | `Format16` |
| `0x0180`..`0x0184` | `SET_OUTPUT` / `HIGH` / `LOW` / `SHOW_OUTPUT` / `STEP_OUTPUT` | 0..2 | Controls/reads/toggles `0x3002` bit `14` (`0x4000`) | `%000000069` / `Format16` |
| `0x0186` / `0x0187` | `SET_REGISTER` / `SHOW_REGISTER` | 2 / 1 | Direct `SetReg(addr, val)` / `ReadReg(addr)` | `%000000069` / `FormatLong("REGISTER", v)` |
| `0x038D` (909) | `LIST_GAIN_CONVERSION` | 0 | Static string *(note `SetConvGain` also handles `4096`)* | `"GAIN_CONV 256 512 1024 2048\n"` |
| `0x038E` (910) | `LIST_GAIN_FINE` | 0 | `sprintf("GAIN_FINE %.2f %.2f %d %d\n", 0.3333, 1.0, 1443392, 4330176)` | `"GAIN_FINE 0.33 1.00 1443392 4330176\n"` |
| `0x038F` (911) | `LIST_HV` | 0 | Static string | `"HV 0 1200 0 960\n"` |
| `0x0390` (912) | `LIST_ROI_SAMPLE` | 0 | Static string | `"ROI_SAMP <none> PileUpReject NegBLDisc BLR PosBLDisc Busy Gate PeakDet\n"` |
| `0x0392` (914) | `LIST_SHAPING_FLATTOP` | 0 | `sprintf("SHAP_FLAT %.02lf %.02lf %d %d\n", 0.04, 2.0, 1, 50)` | `"SHAP_FLAT 0.04 2.00 1 50\n"` |
| `0x0393` (915) | `LIST_SHAPING_RISETIME` | 0 | `sprintf("SHAP_RISE %.02lf %.02lf %d %d\n", 0.6, 2.0, 15, 50)` | `"SHAP_RISE 0.60 2.00 15 50\n"` |
| `0x0395` (917) | `LIST_TRIGGER_SAMPLE` | 0 | Static string | `"TRIG_SAMP Random LLD PeakDet Gate\n"` |
| `0x039C` / `0x03A4` | `SET_WINDOW` / `SHOW_WINDOW` | 0..2 | Session `m_nWinStart`, `m_nWinChans` (`<= GetConvGain()`) | `%000000069` / `Format16x2` |
| `0x039D` / `0x03A1` | `SHOW_DEVICE` / `SHOW_SEGMENT` | 0 | Constant `1` | `Format8(1)` (`$A001246\n`) |
| `0x039E` (926) | `SHOW_FEATURES` | 0 | 4-word mask `[0x8030193D, 0x618B000C, 0xA1A80D00, 0x00081008]` | `FEATURES ...` |
| `0x039F` / `0x03A0` / `0x03A3` | `SHOW_RADIX` / `REMOTE` / `TRIG_SPEC` | 0 | `"BIN"` / `FormatBool(0)` / `Format8(0)` | Static |
| `0x03A8` / `0x03A9` | `VERIFY_SHAP_FLATTOP` / `RISETIME` | 1..2 | `VerifyValue(v + d*0.04, 0.04, 2.0, 0.04)` / `(0.6, 2.0, 0.04)` | `FormatFloat` |
| `0x0385..0x0389`, `0x0396..0x039B`, `0x03A6` | `COMPUTER`, `REMOTE`, `TRIG_SPEC`, `SET_DEVICE/SEGMENT/DISPLAY/RADIX/CUSP`, `TERMINAL` | 0..1 | Local no-op success (`SET_DEVICE`/`SET_SEGMENT` reset local view counters) | `%000000069` |
| **Passthrough `DDCmd0` (46 IDs)** | `0x000A`, `0x000D..0x0011`, `0x0013`, `0x0016..0x001B`, `0x0022` (`OPEN_FILE_FLASH`), `0x0037..0x0038`, `0x004D..0x004E`, `0x0065`, `0x00A6..0x00A8`, `0x00AA..0x00AB`, `0x00B4`, `0x00B6..0x00B8`, `0x00D0`, `0x00D3`, `0x00D6`, `0x00D8..0x00D9`, `0x00DD`, `0x00DF`, `0x00EF..0x00F1`, `0x0104..0x0105`, `0x010C`, `0x010F`, `0x0112..0x0114`, `0x012C` | 0 | Forwarded verbatim via `DDCmd0(cmd_id)` (TX 0 B, RX 2 B `[errMac, errMic]`) | Firmware status `%aaabbbccc` |
| **Passthrough `DDCmd1` (19 IDs)** | `0x0009` (`CLOSE_FILE_FLASH`), `0x0020`, `0x002F`, `0x0039`, `0x003D`, `0x0041`, `0x0046` (`SET_PZ`), `0x0047`, `0x004C`, `0x0051`, `0x005B`, `0x00AC`, `0x00BC`, `0x00F5`, `0x0100`, `0x0102`, `0x0107`, `0x010B`, `0x010E` | 1 | Forwarded verbatim via `DDCmd1(cmd_id, arg0_be)` (TX 4 B `u32_be`, RX 2 B) | Firmware status `%aaabbbccc` |

---

## 4. End-to-End Protocol Flows

```mermaid
sequenceDiagram
  participant Host as Rust Client
  participant USB as digiBASE / digiBASE-RH
  Host->>USB: FS Pipe 1 OUT [0x06] or [0x06,0x00,0x02,0x00] (RH)
  USB-->>Host: FS Pipe 0 IN (Std: 0x01=cfg, RH: 0x00=cfg)
  alt Cold / Unconfigured FPGA
    Host->>USB: FS Pipe 1 OUT InitFPGA (0x04)
    USB-->>Host: FS Pipe 0 IN Ack
    loop Chunks up to 0xEFF0 bytes
      Host->>USB: FS Pipe 1 OUT LoadFPGA (0x05 + header + chunk + ZLP if mod 64)
      USB-->>Host: FS Pipe 0 IN Ack
    end
    Host->>USB: FS Pipe 1 OUT IsFPGAConfigured (0x06)
    USB-->>Host: FS Pipe 0 IN Configured
    opt digiBASE-RH only
      Host->>USB: FS Pipe 1 OUT HardwareResetFPGA (0x11)
      USB-->>Host: FS Pipe 0 IN Ack
    end
  end
  Host->>USB: MCA Pipe OUT GetHardwareState [0x01]
  USB-->>Host: MCA Pipe IN 80-byte HardwareState (rx[0..80])
  Host->>USB: MCA Pipe OUT SetHardwareState [0x00, 80 B]
  USB-->>Host: MCA Pipe IN [0x01] (RH synthesizes 0x01 on 0 B)
  Host->>USB: MCA Pipe OUT GetData [0x80]
  USB-->>Host: MCA Pipe IN LE u32 PHA or List words
```

```mermaid
sequenceDiagram
  participant Host as Rust Client
  participant Eth as digiBASE-E
  Host->>Eth: UDP 25122 Broadcast "DIGIBASE\0" (9 B)
  Eth-->>Host: UDP 104-byte DeviceInfo (name[10..26], MAC[26..32])
  Host->>Eth: TCP 41598 Connect (4 s timeout)
  Host->>Eth: MMCmd [0x0258, 0x0002, 0x001A, addr_be] (ReadReg)
  Eth-->>Host: 26 B [errMac, errMic, val_le: u16, ...]
  Host->>Eth: MMCmd [0x0259, 0x0004, 0x001A, addr_be, val_le] (SetReg)
  Eth-->>Host: 26 B [errMac, errMic, ...]
  Host->>Eth: MMCmd [0x00BB, 0x0006, count*4, 0x0000, start_le, count_le]
  Eth-->>Host: count * 4 B LE u32 Spectrum / List / InSight words
```

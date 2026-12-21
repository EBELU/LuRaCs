//! 80-byte USB `digiBASE` / `digiBASE-RH` hardware state block codec, bitflags,
//! sanity clamping, unit conversions, and wire read/write/clear helpers.
//!
//! Defines the packed little-endian wire layout, bitfield constants, range checks,
//! and scaling conversions for the USB bulk state-block protocol.

use std::time::Duration;

use tracing::{debug, trace};

use crate::error::{DigiBaseError, Result};
use crate::transport::{DigiBaseUsbVariant, UsbFraming, UsbPipe, UsbTransport};
use crate::types::{RoundedOutcome, StabilizerWindow};

/// Exact wire byte length of the packed 80-byte USB hardware state block (`0x50`).
pub const HARDWARE_STATE_LEN: usize = 80;

/// USB opcode for `SetHardwareState`: writes `[0x00]` + 80-byte state block.
pub const OPCODE_SET_HARDWARE_STATE: u8 = 0x00;

/// USB opcode for `GetHardwareState`: writes `[0x01]`, reads 81 bytes (`rx[0..80]`).
pub const OPCODE_GET_HARDWARE_STATE: u8 = 0x01;

/// USB opcode for Standard `digiBASE` `ClearData`: writes `[0x02]` + 4,096 zero bytes on FS.
pub const OPCODE_CLEAR_DATA_STANDARD: u8 = 0x02;

/// USB opcode for `digiBASE-RH` hardware `ClearData`: writes `[0x04]` on HS pipes.
pub const OPCODE_CLEAR_DATA_RH: u8 = 0x04;

// --- Byte 0 (`+0x405`): Control bitflags ---

/// `Control` bit 0 (`eControlPhaMode`): `1` = PHA histogramming mode, `0` = List Mode.
pub const CTRL_PHA: u8 = 0x01;
/// `Control` bit 1 (`eControlStart`): start / run data acquisition.
pub const CTRL_START: u8 = 0x02;
/// `Control` bit 2 (`eControlEnabLTPreset`): enable live-time preset stop condition.
pub const CTRL_LT_PRESET_EN: u8 = 0x04;
/// `Control` bit 3 (`eControlEnabRTPreset`): enable real-time preset stop condition.
pub const CTRL_RT_PRESET_EN: u8 = 0x08;
/// `Control` bit 4 (`eControlEnabGainStab`): enable hardware gain stabilizer loop.
pub const CTRL_GAIN_STAB_EN: u8 = 0x10;
/// `Control` bit 5 (`eControlEnabZeroStab`): enable hardware zero stabilizer loop.
pub const CTRL_ZERO_STAB_EN: u8 = 0x20;
/// `Control` bit 6 (`eControlEnabHV`): enable high-voltage power supply output.
pub const CTRL_HV_EN: u8 = 0x40;
/// `Control` bit 7 (`eControlReset`): pulsed high then low to latch shaping/PUR changes or reset FPGA.
pub const CTRL_RESET_SHAPING: u8 = 0x80;

// --- Byte 1 (`+0x406`): Status bitflags ---

/// `Status` bit 0 (`eStatusActive`): hardware is actively acquiring.
pub const STATUS_RUNNING: u8 = 0x01;
// `Status` bit 1 (`0x02`, `eStatusEnableInput`): external enable input state (not currently decoded by host).
/// `Status` bit 2 (`eStatusWfmReady`): an `InSight` waveform capture is ready to read.
pub const STATUS_WFM_READY: u8 = 0x04;
/// `Status` bits 5..6: upper 2 bits `[9:8]` of the 10-bit `HVActual` ADC reading.
pub const STATUS_HV_MSB_MASK: u8 = 0x60;

// --- Byte 2 (`+0x407`): Width bitfields ---

/// `Width` bits 0..4: shaping / pulse width in `1/12 us` ticks (`0..=31`).
pub const WIDTH_RISE_MASK: u8 = 0x1F;
/// `Width` bit shift for the 3-bit `SHAP_FLAT` field (bits 5..7).
pub const WIDTH_FLATTOP_SHIFT: u8 = 5;
/// `Width` bits 5..7 mask for `SHAP_FLAT` (`0..=7`).
pub const WIDTH_FLATTOP_MASK: u8 = 0xE0;

// --- Byte 5 (`+0x40a`): InSightCtl bitflags ---

/// `InSightCtl` bits 0..1 (`ROI_SAMP`): `0`=PKDET, `1`=BUSY, `2`=ULD, `3`=LLD.
pub const INSIGHT_ROI_MASK: u8 = 0x03;
/// `InSightCtl` bit shift for `TRIG_SAMP` (bits 2..3).
pub const INSIGHT_TRIG_SHIFT: u8 = 2;
/// `InSightCtl` bits 2..3 (`TRIG_SAMP`): `0`=Enable, `1`=`PeakDet`, `2`=LLD, `3`=Random.
pub const INSIGHT_TRIG_MASK: u8 = 0x0C;
/// `InSightCtl` bit 4 (`eInsightCtlWfmSource`): `1` = normal waveform, `0` = test bit 0.
pub const INSIGHT_WFM_SOURCE: u8 = 0x10;
/// `InSightCtl` bit 5 (`eInsightCtlArmWfm`): pulsed `0` -> `1` by `ArmInsight`.
pub const INSIGHT_ARM_WFM: u8 = 0x20;

// --- Byte 7 (`+0x40c`): AuxCtl bitfields ---

/// `AuxCtl` bits 0..3: external gate/auxiliary mode (`0`=Off, `1`=Coinc, `3`=Enable, `4`=Event, `8`=Tag).
pub const AUX_CTL_GATE_MASK: u8 = 0x0F;

// --- Byte 76 (`+0x451`): Control2 / PurCtl bitflags ---

/// `Control2` bit 0 (`eControl2ClearCounters`): pulsed `1` -> `0` to clear live/real counters.
pub const CTRL2_CLEAR_COUNTERS: u8 = 0x01;
/// `Control2` bit 1 (`eControl2EnabFakeData`): synthetic test data enable (test bit 1).
pub const CTRL2_FAKE_DATA: u8 = 0x02;
/// `Control2` bit 2: HV actual ADC latch trigger (pulsed `0` -> `1` before reading `HVActual`).
pub const CTRL2_HV_READ_LATCH: u8 = 0x04;
/// `Control2` bit 4 (`eControl2ResetNoiseCanc`): noise-canceler reset / init strobe (test bit 2).
pub const CTRL2_INIT_STROBE: u8 = 0x10;
/// `Control2` bit 6 (`eControl2HistoOverflows`): histogram overflow pulses into top channel.
pub const CTRL2_HIST_OVERFLOWS: u8 = 0x40;
/// `Control2` bit 7 (`eControl2PurEnable`): enable pile-up rejection (PUR).
pub const CTRL2_PUR_EN: u8 = 0x80;

// --- Strobe bitmasks ---

/// `FineGainSet` bit 23 load strobe (set on write, cleared locally after ack / masked on read).
pub const FINE_GAIN_STROBE: u32 = 0x0080_0000;
/// `FineGainSet` / `FineGainAct` 23-bit fixed-point value mask.
pub const FINE_GAIN_VALUE_MASK: u32 = 0x007F_FFFF;
/// `OffsetSet` bit 15 load strobe (set on write, cleared locally after ack / masked on read).
pub const OFFSET_STROBE: u16 = 0x8000;
/// `OffsetSet` / `OffsetAct` 15-bit signed two's-complement value mask.
pub const OFFSET_VALUE_MASK: u16 = 0x7FFF;
/// `OffsetSet` / `OffsetAct` bit 14 sign bit.
pub const OFFSET_SIGN_BIT: u16 = 0x4000;
/// `ULD` bit 15 load strobe (set on write, cleared locally after ack).
pub const ULD_STROBE: u16 = 0x8000;
/// `ULD` 10-bit channel value mask (`0..=1023`).
pub const ULD_CHANNEL_MASK: u16 = 0x03FF;

// --- Hardware range & scaling constants ---

/// Maximum valid MCA channel index on USB `digiBASE` / `digiBASE-RH` (`1023`).
pub const MAX_CHANNEL: u16 = 1023;
/// High-voltage DAC step size in volts (`1.25 V`).
pub const HV_STEP_VOLTS: f64 = 1.25;
/// Maximum valid high-voltage setting in volts (`1200.0 V`).
pub const HV_MAX_VOLTS: f64 = 1200.0;
/// Maximum raw `HVSetting` DAC value (`0x03C0` = `960` = `1200.0 V`).
pub const HV_MAX_RAW: u16 = 0x03C0;
/// Minimum user fine gain advertised by `LIST_GAIN_FINE` and enforced by `SanityCheck`.
pub const FINE_GAIN_MIN: f64 = 0.4;
/// Maximum user fine gain (`1.2`).
pub const FINE_GAIN_MAX: f64 = 1.2;
/// Minimum 17-bit fine-gain step index enforced by `SetFineGain` (`0x3333` = `13107` -> `0.2`).
pub const FINE_GAIN_MIN_INDEX: u32 = 0x3333;
/// Default raw `FineGainSet` / `FineGainAct` value (`0x0020_0000` = `0.5`).
pub const FINE_GAIN_DEFAULT_RAW: u32 = 0x0020_0000;
/// Discrete step size of `SetFineGain` (`2^-16 = 1.52587890625e-5`).
pub const FINE_GAIN_STEP: f64 = 1.0 / 65536.0;
/// Rounding tolerance for fine-gain step comparison (`0.01 * 2^-16`).
pub const FINE_GAIN_ROUND_TOLERANCE: f64 = 0.01 / 65536.0;
/// Minimum signed 15-bit zero offset (`-16384`).
pub const OFFSET_MIN: i16 = -0x4000;
/// Maximum signed 15-bit zero offset (`16383`).
pub const OFFSET_MAX: i16 = 16383;
/// Live-time and real-time tick period in milliseconds (`20 ms` = `50 ticks/s`).
pub const TIME_TICK_MS: u64 = 20;
/// Shaping and PUR clock tick in microseconds (`1/12 us`).
pub const SHAPING_TICK_US: f64 = 1.0 / 12.0;
/// Minimum valid pulse/shaping rise time in microseconds (`0.42 us`, raw `5`).
pub const PULSE_WIDTH_MIN_US: f64 = 0.42;
/// Maximum valid pulse/shaping rise time in microseconds (`2.58 us`, raw `31`).
pub const PULSE_WIDTH_MAX_US: f64 = 2.58;
/// Minimum raw `Width` rise-time register value (`5`).
pub const PULSE_WIDTH_MIN_RAW: u8 = 5;
/// Maximum raw `Width` rise-time register value (`31`).
pub const PULSE_WIDTH_MAX_RAW: u8 = 31;
/// Maximum PUR inspection or protection width in microseconds (`21.25 us` = `255 / 12`).
pub const PUR_TIME_MAX_US: f64 = 21.25;

/// Exact 80-byte USB `digiBASE` / `digiBASE-RH` packed hardware state block.
///
/// Covers wire offsets `0..80` in little-endian byte order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HardwareState {
    /// Bytes `44..48` (`+0x431`): auxiliary 0 counter (`Aux0Cnt`).
    pub aux0_cnt: u32,
    /// Bytes `48..52` (`+0x435`): auxiliary 1 counter (`Aux1Cnt`).
    pub aux1_cnt: u32,
    /// Byte `7` (`+0x40c`): auxiliary / gate mode control (`AuxCtl`, low 4 bits).
    pub aux_ctl: u8,
    /// Bytes `52..56` (`+0x439`): enable input counter (`AuxECnt`).
    pub aux_e_cnt: u32,
    /// Byte `6` (`+0x40b`): auxiliary digital I/O byte (`AuxIO`).
    pub aux_io: u8,
    /// Byte `0` (`+0x405`): primary control flags (`CTRL_*`).
    pub control: u8,
    /// Byte `76` (`+0x451`): secondary control / PUR / HV-latch flags (`Control2` / `PurCtl`).
    pub control2: u8,
    /// Bytes `8..12` (`+0x40d`): fast-filter diagnostic count (`FFCount`).
    pub ff_count: u32,
    /// Bytes `12..16` (`+0x411`): read-only actual 23-bit fixed-point fine gain (`FineGainAct`).
    pub fine_gain_act: u32,
    /// Bytes `16..20` (`+0x415`): target 23-bit fixed-point fine gain + bit-23 load strobe (`FineGainSet`).
    pub fine_gain_set: u32,
    /// Bytes `56..58` (`+0x43d`): gain stabilizer upper channel bound (`GainStabMax`).
    pub gain_stab_max: u16,
    /// Bytes `58..60` (`+0x43f`): gain stabilizer center channel (`GainStabMid`).
    pub gain_stab_mid: u16,
    /// Bytes `60..62` (`+0x441`): gain stabilizer lower channel bound (`GainStabMin`).
    pub gain_stab_min: u16,
    /// Byte `3` (`+0x408`): lower 8 bits `[7:0]` of the 10-bit `HVActual` ADC reading.
    pub hv_actual: u8,
    /// Bytes `42..44` (`+0x42f`): 10-bit HV target DAC (`0..=960`, `1.25 V/step`) (`HVSetting`).
    pub hv_setting: u16,
    /// Byte `5` (`+0x40a`): `InSight` ROI, trigger, waveform source, and arm flags (`INSIGHT_*`).
    pub insight_ctl: u8,
    /// Bytes `28..32` (`+0x421`): elapsed live-time counter in 20 ms ticks (`LiveTime`).
    pub live_time: u32,
    /// Bytes `20..24` (`+0x419`): gain-coupled internal lower-level discriminator threshold (`LLD`).
    pub lld: u32,
    /// Bytes `24..28` (`+0x41d`): live-time preset in 20 ms ticks (`LTPreset`).
    pub lt_preset: u32,
    /// Bytes `72..74` (`+0x44d`): memory transfer length in 64-byte blocks (`MemSize`).
    pub mem_size: u16,
    /// Bytes `74..76` (`+0x44f`): memory transfer start offset in 64-byte blocks (`MemStart`).
    pub mem_start: u16,
    /// Bytes `66..68` (`+0x447`): zero stabilizer upper channel bound (`OffStabMax`).
    pub off_stab_max: u16,
    /// Bytes `68..70` (`+0x449`): zero stabilizer center channel (`OffStabMid`).
    pub off_stab_mid: u16,
    /// Bytes `70..72` (`+0x44b`): zero stabilizer lower channel bound (`OffStabMin`).
    pub off_stab_min: u16,
    /// Bytes `62..64` (`+0x443`): read-only actual 15-bit signed zero offset (`OffsetAct`).
    pub offset_act: u16,
    /// Bytes `64..66` (`+0x445`): target 15-bit signed zero offset + bit-15 load strobe (`OffsetSet`).
    pub offset_set: u16,
    /// Byte `77` (`+0x452`): PUR inspection time in `1/12 us` ticks (`PurInspTim`).
    pub pur_insp_tim: u8,
    /// Byte `78` (`+0x453`): PUR protection time in `1/12 us` ticks (`PurProtTim`).
    pub pur_prot_tim: u8,
    /// Bytes `36..40` (`+0x429`): elapsed real-time counter in 20 ms ticks (`RealTime`).
    pub real_time: u32,
    /// Bytes `32..36` (`+0x425`): real-time preset in 20 ms ticks (`RTPreset`).
    pub rt_preset: u32,
    /// Byte `79` (`+0x454`): trailing spare / padding byte (`Spare`).
    pub spare: u8,
    /// Byte `4` (`+0x409`): spare/unused HV byte (`SPAREHV`).
    pub spare_hv: u8,
    /// Byte `1` (`+0x406`): read-only hardware status flags (`STATUS_*`) and `HVActual` bits `[9:8]`.
    pub status: u8,
    /// Bytes `40..42` (`+0x42d`): 10-bit upper-level discriminator (`0..=1023`) + bit-15 load strobe (`ULD`).
    pub uld: u16,
    /// Byte `2` (`+0x407`): shaping rise width (`b0..b4`, `1/12 us`) and flat top (`b5..b7`, `0..=7`).
    pub width: u8,
}

impl Default for HardwareState {
    fn default() -> Self {
        Self::default_safe()
    }
}

impl HardwareState {
    /// Clears transient load-strobe bits (`FineGainSet` bit 23, `OffsetSet` bit 15, `ULD` bit 15).
    ///
    /// Called immediately after a successful `SetHardwareState` (`0x00`) acknowledgement and
    /// after `GetHardwareState` (`0x01`).
    pub const fn clear_strobes(&mut self) {
        self.fine_gain_set &= !FINE_GAIN_STROBE;
        self.offset_set &= !OFFSET_STROBE;
        self.uld &= !ULD_STROBE;
    }

    /// Returns a safe cold-boot `HardwareState` with HV off and acquisition stopped.
    ///
    /// Matches `LoadHardwareStateFromIni` defaults: PHA mode (`0x01`), `Width = 0x0C` (`1.0 us`;
    /// note `SetDefaultRegisterVals` uses `0x18` = `2.0 us`, whereas INI cold-boot initializes
    /// `0x0C`), `InSightCtl = 0x10`, `AuxCtl = 0x03`, `FineGainAct = FineGainSet = 0x0020_0000`
    /// (`0.5`), `LLD = 0x2800` (channel 10 at gain 0.5), `ULD = 0x03FF` (`1023`),
    /// `MemSize = 0x0040` (64 blocks = 4096 B), `PurInspTim = 0x0C`, `PurProtTim = 0x24`.
    #[must_use]
    pub const fn default_safe() -> Self {
        Self {
            aux0_cnt: 0,
            aux1_cnt: 0,
            aux_ctl: 0x03,
            aux_e_cnt: 0,
            aux_io: 0,
            control: CTRL_PHA,
            control2: 0,
            ff_count: 0,
            fine_gain_act: FINE_GAIN_DEFAULT_RAW,
            fine_gain_set: FINE_GAIN_DEFAULT_RAW,
            gain_stab_max: 0,
            gain_stab_mid: 0,
            gain_stab_min: 0,
            hv_actual: 0,
            hv_setting: 0,
            insight_ctl: INSIGHT_WFM_SOURCE,
            live_time: 0,
            lld: 0x0000_2800,
            lt_preset: 0,
            mem_size: 0x0040,
            mem_start: 0,
            off_stab_max: 0,
            off_stab_mid: 0,
            off_stab_min: 0,
            offset_act: 0,
            offset_set: 0,
            pur_insp_tim: 0x0C,
            pur_prot_tim: 0x24,
            real_time: 0,
            rt_preset: 0,
            spare: 0,
            spare_hv: 0,
            status: 0,
            uld: ULD_CHANNEL_MASK,
            width: 0x0C,
        }
    }

    // --- Fine Gain & LLD helpers ---

    /// Returns the configured target fine gain (`(FineGainSet & 0x7F_FFFF) * 2^-22`).
    #[must_use]
    pub fn fine_gain(&self) -> f64 {
        raw_to_fine_gain(self.fine_gain_set)
    }

    /// Returns the actual fine gain reported by hardware (`(FineGainAct & 0x7F_FFFF) * 2^-22`).
    #[must_use]
    pub fn fine_gain_actual(&self) -> f64 {
        raw_to_fine_gain(self.fine_gain_act)
    }

    /// Returns the 17-bit fine-gain index `(FineGainSet >> 6) & 0x1_FFFF` used in LLD coupling.
    #[must_use]
    pub const fn fine_gain_index17(&self) -> u32 {
        (self.fine_gain_set >> 6) & 0x0001_FFFF
    }

    /// Returns the 3-bit shaping flat-top field `(Width >> 5) & 0x07` (`0..=7`).
    #[must_use]
    pub const fn flattop(&self) -> u8 {
        (self.width >> WIDTH_FLATTOP_SHIFT) & 0x07
    }

    /// Deserializes an exact 80-byte little-endian USB hardware state wire block.
    #[must_use]
    pub const fn from_wire_bytes(bytes: &[u8; HARDWARE_STATE_LEN]) -> Self {
        Self {
            aux0_cnt: u32::from_le_bytes([bytes[44], bytes[45], bytes[46], bytes[47]]),
            aux1_cnt: u32::from_le_bytes([bytes[48], bytes[49], bytes[50], bytes[51]]),
            aux_ctl: bytes[7],
            aux_e_cnt: u32::from_le_bytes([bytes[52], bytes[53], bytes[54], bytes[55]]),
            aux_io: bytes[6],
            control: bytes[0],
            control2: bytes[76],
            ff_count: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            fine_gain_act: u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
            fine_gain_set: u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
            gain_stab_max: u16::from_le_bytes([bytes[56], bytes[57]]),
            gain_stab_mid: u16::from_le_bytes([bytes[58], bytes[59]]),
            gain_stab_min: u16::from_le_bytes([bytes[60], bytes[61]]),
            hv_actual: bytes[3],
            hv_setting: u16::from_le_bytes([bytes[42], bytes[43]]),
            insight_ctl: bytes[5],
            live_time: u32::from_le_bytes([bytes[28], bytes[29], bytes[30], bytes[31]]),
            lld: u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
            lt_preset: u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]),
            mem_size: u16::from_le_bytes([bytes[72], bytes[73]]),
            mem_start: u16::from_le_bytes([bytes[74], bytes[75]]),
            off_stab_max: u16::from_le_bytes([bytes[66], bytes[67]]),
            off_stab_mid: u16::from_le_bytes([bytes[68], bytes[69]]),
            off_stab_min: u16::from_le_bytes([bytes[70], bytes[71]]),
            offset_act: u16::from_le_bytes([bytes[62], bytes[63]]),
            offset_set: u16::from_le_bytes([bytes[64], bytes[65]]),
            pur_insp_tim: bytes[77],
            pur_prot_tim: bytes[78],
            real_time: u32::from_le_bytes([bytes[36], bytes[37], bytes[38], bytes[39]]),
            rt_preset: u32::from_le_bytes([bytes[32], bytes[33], bytes[34], bytes[35]]),
            spare: bytes[79],
            spare_hv: bytes[4],
            status: bytes[1],
            uld: u16::from_le_bytes([bytes[40], bytes[41]]),
            width: bytes[2],
        }
    }

    /// Returns the stabilizer fine-gain adjustment percentage matching `SHOW_GAIN_ADJUSTMENT`
    /// (`((FineGainAct - FineGainSet) * 100) / FineGainSet`).
    #[must_use]
    pub fn gain_adjustment_percent(&self) -> i32 {
        let set = i64::from(self.fine_gain_set & FINE_GAIN_VALUE_MASK);
        if set == 0 {
            return 0;
        }
        let act = i64::from(self.fine_gain_act & FINE_GAIN_VALUE_MASK);
        let pct = act
            .saturating_sub(set)
            .saturating_mul(100)
            .checked_div(set)
            .unwrap_or(0);
        i32::try_from(pct).unwrap_or(if pct < 0 { i32::MIN } else { i32::MAX })
    }

    // --- Stabilizer helpers ---

    /// Returns the gain stabilizer window configuration derived from `GainStabMin/Mid/Max`.
    #[must_use]
    pub const fn gain_stabilizer_window(&self) -> StabilizerWindow {
        StabilizerWindow {
            enabled: (self.control & CTRL_GAIN_STAB_EN) != 0,
            center_channel: self.gain_stab_mid,
            width_channels: self
                .gain_stab_max
                .saturating_sub(self.gain_stab_min)
                .saturating_add(1),
        }
    }

    // --- High Voltage helpers ---

    /// Combines `Status` bits `5..6` (`0x60`) and `HVActual` into the raw 10-bit HV ADC code.
    #[must_use]
    pub const fn hv_actual_raw10(&self) -> u16 {
        (((self.status & STATUS_HV_MSB_MASK) as u16) << 3) | (self.hv_actual as u16)
    }

    /// Returns the actual HV reading rounded to whole volts matching `SHOW_HV_ACTUAL`
    /// (`floor(raw10 * 1.25 + 0.5)`).
    #[must_use]
    pub fn hv_actual_volts(&self) -> f64 {
        f64::from(self.hv_actual_raw10())
            .mul_add(HV_STEP_VOLTS, 0.5_f64)
            .floor()
    }

    /// Returns the unrounded 10-bit actual HV reading in volts (`raw10 * 1.25`).
    #[must_use]
    pub fn hv_actual_volts_raw(&self) -> f64 {
        f64::from(self.hv_actual_raw10()) * HV_STEP_VOLTS
    }

    /// Returns the configured HV target in exact DAC volts (`hv_setting * 1.25`).
    #[must_use]
    pub fn hv_target_volts(&self) -> f64 {
        hv_raw_to_volts(self.hv_setting)
    }

    /// Returns the configured HV target rounded to whole volts matching `SHOW_HV_TARGET`.
    #[must_use]
    pub fn hv_target_volts_rounded(&self) -> u16 {
        let scaled = u32::from(self.hv_setting)
            .saturating_mul(5)
            .saturating_add(2)
            / 4;
        u16::try_from(scaled).unwrap_or(u16::MAX)
    }

    // --- Live / Real Time & Preset helpers ---

    /// Returns the active live-time preset, or `None` when disabled or zero.
    #[must_use]
    pub const fn live_preset(&self) -> Option<Duration> {
        if (self.control & CTRL_LT_PRESET_EN) != 0 && self.lt_preset > 0 {
            Some(ticks_to_duration(self.lt_preset))
        } else {
            None
        }
    }

    /// Returns the elapsed live time (`live_time * 20 ms`).
    #[must_use]
    pub const fn live_time(&self) -> Duration {
        ticks_to_duration(self.live_time)
    }

    /// Converts the gain-coupled hardware `LLD` register into user MCA channel units
    /// (`floor(fg17 * LLD * 2^-25 + 0.5)`).
    #[must_use]
    pub fn lld_in_user_channels(&self) -> u16 {
        let fg17 = u64::from(self.fine_gain_index17());
        let lld = u64::from(self.lld);
        let rounded = (fg17.saturating_mul(lld).saturating_add(1_u64 << 24_u32)) >> 25_u32;
        u16::try_from(rounded).unwrap_or(u16::MAX)
    }

    // --- Zero Offset helpers ---

    /// Returns the sign-extended 15-bit actual zero offset (`-16384..=16383`).
    #[must_use]
    pub const fn offset_actual(&self) -> i16 {
        decode_signed_15(self.offset_act)
    }

    /// Returns the sign-extended 15-bit target zero offset (`-16384..=16383`).
    #[must_use]
    pub const fn offset_set_value(&self) -> i16 {
        decode_signed_15(self.offset_set)
    }

    // --- Pulse / Shaping Width & Flat Top helpers ---

    /// Returns the pulse/shaping rise width in microseconds (`(Width & 0x1F) / 12`).
    #[must_use]
    pub fn pulse_width_us(&self) -> f64 {
        pulse_width_raw_to_us(self.width)
    }

    // --- PUR timing helpers ---

    /// Returns the PUR inspection time in microseconds (`PurInspTim / 12`).
    #[must_use]
    pub fn pur_inspect_time_us(&self) -> f64 {
        pur_time_raw_to_us(self.pur_insp_tim)
    }

    /// Returns the PUR protection time in microseconds (`PurProtTim / 12`).
    #[must_use]
    pub fn pur_protect_time_us(&self) -> f64 {
        pur_time_raw_to_us(self.pur_prot_tim)
    }

    /// Returns the active real-time preset, or `None` when disabled or zero.
    #[must_use]
    pub const fn real_preset(&self) -> Option<Duration> {
        if (self.control & CTRL_RT_PRESET_EN) != 0 && self.rt_preset > 0 {
            Some(ticks_to_duration(self.rt_preset))
        } else {
            None
        }
    }

    /// Returns the elapsed real (true) time (`real_time * 20 ms`).
    #[must_use]
    pub const fn real_time(&self) -> Duration {
        ticks_to_duration(self.real_time)
    }

    /// Clamps out-of-range raw fields in place to safe defaults.
    ///
    /// Intended only for initializing or sanitizing raw persisted/wire state on cold boot.
    /// Typed user setters reject invalid inputs with [`DigiBaseError::InvalidParameter`] instead of
    /// silently clamping.
    pub fn sanitize(&mut self) {
        if self.width > 0x1F {
            self.width = 0x10;
        }
        if self.insight_ctl > 0x3F {
            self.insight_ctl = INSIGHT_WFM_SOURCE;
        }
        self.aux_ctl &= AUX_CTL_GATE_MASK;

        let gain = raw_to_fine_gain(self.fine_gain_set);
        if !(FINE_GAIN_MIN..=FINE_GAIN_MAX).contains(&gain) {
            self.fine_gain_set = FINE_GAIN_DEFAULT_RAW;
        }

        if self.lld_in_user_channels() >= 1024 {
            drop(self.set_lld_user_channels(10));
        }

        if (self.uld & !ULD_STROBE) > MAX_CHANNEL {
            self.uld = ULD_CHANNEL_MASK;
        }

        if self.hv_setting > HV_MAX_RAW {
            self.hv_setting = 0;
        }

        if self.gain_stab_max > 1024 || self.gain_stab_mid > 1024 || self.gain_stab_min > 1024 {
            self.gain_stab_max = 0;
            self.gain_stab_mid = 0;
            self.gain_stab_min = 0;
        }

        self.control2 &= 0xC7;
    }

    /// Sets `FineGainSet` (with bit-23 load strobe) while recomputing `LLD` so the user-visible
    /// LLD channel stays constant.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `gain` is outside `0.4..=1.2` or non-finite.
    pub fn set_fine_gain_preserving_lld(&mut self, gain: f64) -> Result<RoundedOutcome<f64>> {
        let (raw, outcome) = fine_gain_to_raw(gain)?;
        let saved_lld = self.lld_in_user_channels().min(MAX_CHANNEL);
        self.fine_gain_set = raw;
        self.set_lld_user_channels(saved_lld)?;
        Ok(outcome)
    }

    /// Sets the 3-bit shaping flat-top field (`0..=7`), preserving the lower 5 rise-width bits.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `value > 7`.
    pub fn set_flattop(&mut self, value: u8) -> Result<()> {
        if value > 7 {
            return Err(DigiBaseError::invalid_parameter(
                "shaping_flattop",
                format!("must be in 0..=7, got {value}"),
            ));
        }
        self.width = (self.width & WIDTH_RISE_MASK) | (value << WIDTH_FLATTOP_SHIFT);
        Ok(())
    }

    /// Sets raw gain stabilizer bounds (`0 <= min <= mid <= max <= 1023`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if bounds are out of range or unordered.
    pub fn set_gain_stabilizer_bounds(&mut self, min: u16, mid: u16, max: u16) -> Result<()> {
        validate_stabilizer_bounds("gain_stabilizer", min, mid, max)?;
        self.gain_stab_min = min;
        self.gain_stab_mid = mid;
        self.gain_stab_max = max;
        Ok(())
    }

    /// Sets gain stabilizer bounds from `(center, width)` using odd-width expansion
    /// (`half = (width | 1) / 2`, `min = center - half`, `max = center + half`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `width == 0` or the expanded window leaves `0..=1023`.
    pub fn set_gain_stabilizer_window(&mut self, center: u16, width: u16) -> Result<()> {
        let (min, mid, max) = stabilizer_window_to_bounds(center, width)?;
        self.gain_stab_min = min;
        self.gain_stab_mid = mid;
        self.gain_stab_max = max;
        Ok(())
    }

    /// Sets `hv_setting` from a requested target in `0.0..=1200.0` V (`1.25 V` step).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `volts` is non-finite or outside `0.0..=1200.0`.
    pub fn set_hv_target_volts(&mut self, volts: f64) -> Result<RoundedOutcome<f64>> {
        let (raw, outcome) = hv_volts_to_raw(volts)?;
        self.hv_setting = raw;
        Ok(outcome)
    }

    /// Sets `LTPreset` (in 20 ms ticks) and toggles `CTRL_LT_PRESET_EN` (`0` disables the preset).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `duration` overflows a 32-bit 20 ms tick counter.
    pub fn set_live_preset(&mut self, duration: Duration) -> Result<RoundedOutcome<Duration>> {
        let (ticks, outcome) = duration_to_ticks(duration)?;
        self.lt_preset = ticks;
        if ticks == 0 {
            self.control &= !CTRL_LT_PRESET_EN;
        } else {
            self.control |= CTRL_LT_PRESET_EN;
        }
        Ok(outcome)
    }

    /// Updates the gain-coupled hardware `LLD` register from user channel `ch` (`0..=1023`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `ch > 1023`, or [`DigiBaseError::Protocol`] if the
    /// current `fine_gain_set` 17-bit index is zero.
    pub fn set_lld_user_channels(&mut self, ch: u16) -> Result<()> {
        if ch > MAX_CHANNEL {
            return Err(DigiBaseError::invalid_parameter(
                "lld",
                format!("must be in 0..={MAX_CHANNEL}, got {ch}"),
            ));
        }
        let fg17 = self.fine_gain_index17();
        if fg17 == 0 {
            return Err(DigiBaseError::Protocol(
                "cannot compute gain-coupled LLD when FineGainSet index is 0".to_owned(),
            ));
        }
        let raw = (u64::from(ch) << 25_u32)
            .checked_div(u64::from(fg17))
            .unwrap_or(u64::MAX);
        self.lld = u32::try_from(raw).unwrap_or(u32::MAX);
        Ok(())
    }

    /// Sets the target 15-bit signed zero offset (`-16384..=16383`) and asserts `OFFSET_STROBE`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `value` is outside `-16384..=16383`.
    pub fn set_offset(&mut self, value: i16) -> Result<()> {
        if !(OFFSET_MIN..=OFFSET_MAX).contains(&value) {
            return Err(DigiBaseError::invalid_parameter(
                "zero_offset",
                format!("must be in {OFFSET_MIN}..={OFFSET_MAX}, got {value}"),
            ));
        }
        let bits = u16::from_le_bytes(value.to_le_bytes());
        self.offset_set = (bits & OFFSET_VALUE_MASK) | OFFSET_STROBE;
        Ok(())
    }

    /// Sets `Width` bits `0..4` from a rise time in `0.42..=2.58` us (`1/12 us` steps),
    /// preserving the upper 3 flat-top bits.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `us` is non-finite or outside `0.42..=2.58`.
    pub fn set_pulse_width_us(&mut self, us: f64) -> Result<RoundedOutcome<f64>> {
        let (raw, outcome) = pulse_width_us_to_raw(us)?;
        self.width = (self.width & WIDTH_FLATTOP_MASK) | (raw & WIDTH_RISE_MASK);
        Ok(outcome)
    }

    /// Sets `PurInspTim` from a duration in `0.0..=21.25` us (`1/12 us` steps).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `us` is non-finite or outside `0.0..=21.25`.
    pub fn set_pur_inspect_time_us(&mut self, us: f64) -> Result<RoundedOutcome<f64>> {
        let (raw, outcome) = pur_time_us_to_raw(us)?;
        self.pur_insp_tim = raw;
        Ok(outcome)
    }

    /// Sets `PurProtTim` from a duration in `0.0..=21.25` us (`1/12 us` steps).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `us` is non-finite or outside `0.0..=21.25`.
    pub fn set_pur_protect_time_us(&mut self, us: f64) -> Result<RoundedOutcome<f64>> {
        let (raw, outcome) = pur_time_us_to_raw(us)?;
        self.pur_prot_tim = raw;
        Ok(outcome)
    }

    /// Sets `RTPreset` (in 20 ms ticks) and toggles `CTRL_RT_PRESET_EN` (`0` disables the preset).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `duration` overflows a 32-bit 20 ms tick counter.
    pub fn set_real_preset(&mut self, duration: Duration) -> Result<RoundedOutcome<Duration>> {
        let (ticks, outcome) = duration_to_ticks(duration)?;
        self.rt_preset = ticks;
        if ticks == 0 {
            self.control &= !CTRL_RT_PRESET_EN;
        } else {
            self.control |= CTRL_RT_PRESET_EN;
        }
        Ok(outcome)
    }

    // --- ULD helpers ---

    /// Sets the upper-level discriminator channel (`0..=1023`) and asserts `ULD_STROBE` (`0x8000`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `ch > 1023`.
    pub fn set_uld_channel(&mut self, ch: u16) -> Result<()> {
        if ch > MAX_CHANNEL {
            return Err(DigiBaseError::invalid_parameter(
                "uld",
                format!("must be in 0..={MAX_CHANNEL}, got {ch}"),
            ));
        }
        self.uld = (ch & ULD_CHANNEL_MASK) | ULD_STROBE;
        Ok(())
    }

    /// Sets raw zero stabilizer bounds (`0 <= min <= mid <= max <= 1023`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if bounds are out of range or unordered.
    pub fn set_zero_stabilizer_bounds(&mut self, min: u16, mid: u16, max: u16) -> Result<()> {
        validate_stabilizer_bounds("zero_stabilizer", min, mid, max)?;
        self.off_stab_min = min;
        self.off_stab_mid = mid;
        self.off_stab_max = max;
        Ok(())
    }

    /// Sets zero stabilizer bounds from `(center, width)` using odd-width expansion
    /// (`half = (width | 1) / 2`, `min = center - half`, `max = center + half`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `width == 0` or the expanded window leaves `0..=1023`.
    pub fn set_zero_stabilizer_window(&mut self, center: u16, width: u16) -> Result<()> {
        let (min, mid, max) = stabilizer_window_to_bounds(center, width)?;
        self.off_stab_min = min;
        self.off_stab_mid = mid;
        self.off_stab_max = max;
        Ok(())
    }

    /// Serializes this struct into the exact 80-byte little-endian USB hardware state wire layout.
    #[must_use]
    pub fn to_wire_bytes(&self) -> [u8; HARDWARE_STATE_LEN] {
        let mut out = [0_u8; HARDWARE_STATE_LEN];
        out[0] = self.control;
        out[1] = self.status;
        out[2] = self.width;
        out[3] = self.hv_actual;
        out[4] = self.spare_hv;
        out[5] = self.insight_ctl;
        out[6] = self.aux_io;
        out[7] = self.aux_ctl;
        out[8..12].copy_from_slice(&self.ff_count.to_le_bytes());
        out[12..16].copy_from_slice(&self.fine_gain_act.to_le_bytes());
        out[16..20].copy_from_slice(&self.fine_gain_set.to_le_bytes());
        out[20..24].copy_from_slice(&self.lld.to_le_bytes());
        out[24..28].copy_from_slice(&self.lt_preset.to_le_bytes());
        out[28..32].copy_from_slice(&self.live_time.to_le_bytes());
        out[32..36].copy_from_slice(&self.rt_preset.to_le_bytes());
        out[36..40].copy_from_slice(&self.real_time.to_le_bytes());
        out[40..42].copy_from_slice(&self.uld.to_le_bytes());
        out[42..44].copy_from_slice(&self.hv_setting.to_le_bytes());
        out[44..48].copy_from_slice(&self.aux0_cnt.to_le_bytes());
        out[48..52].copy_from_slice(&self.aux1_cnt.to_le_bytes());
        out[52..56].copy_from_slice(&self.aux_e_cnt.to_le_bytes());
        out[56..58].copy_from_slice(&self.gain_stab_max.to_le_bytes());
        out[58..60].copy_from_slice(&self.gain_stab_mid.to_le_bytes());
        out[60..62].copy_from_slice(&self.gain_stab_min.to_le_bytes());
        out[62..64].copy_from_slice(&self.offset_act.to_le_bytes());
        out[64..66].copy_from_slice(&self.offset_set.to_le_bytes());
        out[66..68].copy_from_slice(&self.off_stab_max.to_le_bytes());
        out[68..70].copy_from_slice(&self.off_stab_mid.to_le_bytes());
        out[70..72].copy_from_slice(&self.off_stab_min.to_le_bytes());
        out[72..74].copy_from_slice(&self.mem_size.to_le_bytes());
        out[74..76].copy_from_slice(&self.mem_start.to_le_bytes());
        out[76] = self.control2;
        out[77] = self.pur_insp_tim;
        out[78] = self.pur_prot_tim;
        out[79] = self.spare;
        out
    }

    /// Returns the configured upper-level discriminator channel (`ULD & 0x03FF`).
    #[must_use]
    pub const fn uld_channel(&self) -> u16 {
        self.uld & ULD_CHANNEL_MASK
    }

    /// Returns the zero stabilizer window configuration derived from `OffStabMin/Mid/Max`.
    #[must_use]
    pub const fn zero_stabilizer_window(&self) -> StabilizerWindow {
        StabilizerWindow {
            enabled: (self.control & CTRL_ZERO_STAB_EN) != 0,
            center_channel: self.off_stab_mid,
            width_channels: self
                .off_stab_max
                .saturating_sub(self.off_stab_min)
                .saturating_add(1),
        }
    }
}

// --- Pure unit conversion functions ---

fn f64_nonneg_int_to_u32(val: f64) -> u32 {
    if val <= 0.0_f64 || val.is_nan() {
        return 0;
    }
    let bits = val.to_bits();
    let exp_bits = (bits >> 52_u32) & 0x07FF;
    if exp_bits < 1023 {
        return 0;
    }
    let exp = exp_bits.saturating_sub(1023);
    if exp >= 32 {
        return u32::MAX;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF) | 0x0010_0000_0000_0000;
    let shift = 52_u64.saturating_sub(exp);
    let int_val = mantissa >> shift;
    u32::try_from(int_val).unwrap_or(u32::MAX)
}

/// Converts a requested HV target in `0.0..=1200.0` V into raw `HVSetting` (`0..=960`, `1.25 V` step).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `volts` is non-finite or outside `0.0..=1200.0`.
pub fn hv_volts_to_raw(volts: f64) -> Result<(u16, RoundedOutcome<f64>)> {
    if !volts.is_finite() || !(0.0_f64..=HV_MAX_VOLTS).contains(&volts) {
        return Err(DigiBaseError::invalid_parameter(
            "hv_volts",
            format!("must be finite and in 0.0..={HV_MAX_VOLTS}, got {volts}"),
        ));
    }
    let rounded_steps = f64_nonneg_int_to_u32(volts.mul_add(0.8_f64, 0.5_f64).floor());
    let raw = u16::try_from(rounded_steps)
        .unwrap_or(HV_MAX_RAW)
        .min(HV_MAX_RAW);
    let applied = hv_raw_to_volts(raw);
    let rounded = (applied - volts).abs() > 1e-9_f64;
    Ok((raw, RoundedOutcome::new(volts, applied, rounded)))
}

/// Converts a raw 10-bit HV DAC value into volts (`raw * 1.25`).
#[must_use]
pub fn hv_raw_to_volts(raw: u16) -> f64 {
    f64::from(raw) * HV_STEP_VOLTS
}

/// Converts a raw 23-bit fixed-point `FineGainSet` or `FineGainAct` register into a floating-point
/// gain multiplier (`(raw & 0x7F_FFFF) * 2^-22`).
#[must_use]
pub fn raw_to_fine_gain(raw: u32) -> f64 {
    f64::from(raw & FINE_GAIN_VALUE_MASK) * 2.0_f64.powi(-22)
}

/// Converts a requested fine gain in `0.4..=1.2` into a strobed `FineGainSet` register word
/// (`((idx << 6) & 0x7F_FFFF) | 0x80_0000`) quantized to `2^-16` steps.
///
/// Note: `0.4` quantizes to index `26214` (`26214 * 2^-16 = 0.399993896484375`) and marks
/// `rounded = true`.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `gain` is non-finite or outside `0.4..=1.2`.
pub fn fine_gain_to_raw(gain: f64) -> Result<(u32, RoundedOutcome<f64>)> {
    if !gain.is_finite() || !(FINE_GAIN_MIN..=FINE_GAIN_MAX).contains(&gain) {
        return Err(DigiBaseError::invalid_parameter(
            "fine_gain",
            format!("must be finite and in {FINE_GAIN_MIN}..={FINE_GAIN_MAX}, got {gain}"),
        ));
    }
    Ok(quantize_fine_gain_index(gain))
}

/// Converts a fine gain in the extended verification domain (`0.0..=1.2`) into a strobed
/// `FineGainSet` register word.
///
/// Enforces the `0x3333` (`13107` -> `0.2`) minimum hardware step index floor.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `gain` is non-finite or outside `0.0..=1.2`.
pub fn fine_gain_verify_to_raw(gain: f64) -> Result<(u32, RoundedOutcome<f64>)> {
    if !gain.is_finite() || !(0.0_f64..=FINE_GAIN_MAX).contains(&gain) {
        return Err(DigiBaseError::invalid_parameter(
            "fine_gain",
            format!("must be finite and in 0.0..={FINE_GAIN_MAX}, got {gain}"),
        ));
    }
    Ok(quantize_fine_gain_index(gain))
}

fn quantize_fine_gain_index(gain: f64) -> (u32, RoundedOutcome<f64>) {
    let raw_idx = f64_nonneg_int_to_u32((gain * 65536.0_f64).round());
    let clamped = raw_idx < FINE_GAIN_MIN_INDEX;
    let idx = raw_idx.max(FINE_GAIN_MIN_INDEX);
    let raw = ((idx << 6_u32) & FINE_GAIN_VALUE_MASK) | FINE_GAIN_STROBE;
    let applied = raw_to_fine_gain(raw);
    let rounded = clamped || (applied - gain).abs() > FINE_GAIN_ROUND_TOLERANCE;
    (raw, RoundedOutcome::new(gain, applied, rounded))
}

/// Sign-extends a 15-bit two's-complement zero-offset register (`OffsetAct` / `OffsetSet`)
/// into an `i16` in `-16384..=16383`.
#[must_use]
pub const fn decode_signed_15(raw: u16) -> i16 {
    let masked = raw & OFFSET_VALUE_MASK;
    let extended = if (masked & OFFSET_SIGN_BIT) != 0 {
        masked | 0x8000
    } else {
        masked
    };
    i16::from_le_bytes(extended.to_le_bytes())
}

/// Converts a raw `Width` register byte into pulse/shaping rise time in microseconds
/// (`(raw & 0x1F) / 12`).
#[must_use]
pub fn pulse_width_raw_to_us(raw: u8) -> f64 {
    f64::from(raw & WIDTH_RISE_MASK) * SHAPING_TICK_US
}

/// Converts a requested pulse/shaping rise time in `0.42..=2.58` us into a raw 5-bit `Width`
/// value (`5..=31`, step `1/12 us`).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `us` is non-finite or outside `0.42..=2.58`.
pub fn pulse_width_us_to_raw(us: f64) -> Result<(u8, RoundedOutcome<f64>)> {
    if !us.is_finite() || !(PULSE_WIDTH_MIN_US..=PULSE_WIDTH_MAX_US).contains(&us) {
        return Err(DigiBaseError::invalid_parameter(
            "pulse_width_us",
            format!("must be finite and in {PULSE_WIDTH_MIN_US}..={PULSE_WIDTH_MAX_US}, got {us}"),
        ));
    }
    let clamped = (us * 12.0_f64).round().clamp(
        f64::from(PULSE_WIDTH_MIN_RAW),
        f64::from(PULSE_WIDTH_MAX_RAW),
    );
    let raw = u8::try_from(f64_nonneg_int_to_u32(clamped)).unwrap_or(PULSE_WIDTH_MAX_RAW);
    let applied = pulse_width_raw_to_us(raw);
    let rounded = (applied - us).abs() > 1e-5_f64;
    Ok((raw, RoundedOutcome::new(us, applied, rounded)))
}

/// Maps a `SET_SHAPING` ordinal (`0..=5` when `allow_pur == false`, `0..=6` when `allow_pur == true`)
/// to its raw 5-bit `Width` register value.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `ordinal` exceeds the mode's valid range.
pub fn shaping_ordinal_to_raw(ordinal: u8, allow_pur: bool) -> Result<u8> {
    let max_ord = if allow_pur { 6 } else { 5 };
    if ordinal > max_ord {
        return Err(DigiBaseError::invalid_parameter(
            "shaping_ordinal",
            format!("must be in 0..={max_ord}, got {ordinal}"),
        ));
    }
    let base: u8 = if allow_pur { 4 } else { 12 };
    let delta = if ordinal == 5 {
        19
    } else {
        ordinal.saturating_mul(4)
    };
    Ok(base.saturating_add(delta))
}

/// Maps a raw 5-bit `Width` rise-time register value back to the nearest `SHOW_SHAPING` ordinal.
#[must_use]
pub fn shaping_raw_to_ordinal(raw: u8, allow_pur: bool) -> u8 {
    let rise = raw & WIDTH_RISE_MASK;
    let table: &[u8] = if allow_pur {
        &[4, 8, 12, 16, 20, 23, 28]
    } else {
        &[12, 16, 20, 24, 28, 31]
    };
    let mut best_ord = 0_u8;
    let mut best_diff = u8::MAX;
    for (idx, &entry) in table.iter().enumerate() {
        let diff = rise.abs_diff(entry);
        if diff < best_diff {
            best_diff = diff;
            best_ord = u8::try_from(idx).unwrap_or(u8::MAX);
        }
    }
    best_ord
}

/// Converts a 20 ms hardware tick counter into a [`Duration`].
#[must_use]
pub const fn ticks_to_duration(ticks: u32) -> Duration {
    Duration::from_millis((ticks as u64) * TIME_TICK_MS)
}

/// Converts a [`Duration`] into the nearest 20 ms hardware tick count (`u32`).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if the rounded tick count exceeds `u32::MAX`.
pub fn duration_to_ticks(duration: Duration) -> Result<(u32, RoundedOutcome<Duration>)> {
    const TICK_NS: u128 = 20_000_000;
    let ticks_u128 = duration.as_nanos().saturating_add(TICK_NS / 2) / TICK_NS;
    let ticks = u32::try_from(ticks_u128).ok().ok_or_else(|| {
        DigiBaseError::invalid_parameter(
            "duration",
            format!("duration {duration:?} exceeds maximum 32-bit 20 ms tick counter"),
        )
    })?;
    let applied = ticks_to_duration(ticks);
    let rounded = applied != duration;
    Ok((ticks, RoundedOutcome::new(duration, applied, rounded)))
}

/// Validates and expands a stabilizer `(center, width)` specification into `(min, mid, max)` bounds,
/// forcing `width` odd (`width | 1`) per hardware stabilizer symmetry rules.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `width == 0`, `center > 1023`, or the expanded bounds
/// fall outside `0..=1023`.
pub fn stabilizer_window_to_bounds(center: u16, width: u16) -> Result<(u16, u16, u16)> {
    if width == 0 {
        return Err(DigiBaseError::invalid_parameter(
            "stabilizer_width",
            "must be at least 1 channel",
        ));
    }
    if center > MAX_CHANNEL {
        return Err(DigiBaseError::invalid_parameter(
            "stabilizer_center",
            format!("must be in 0..={MAX_CHANNEL}, got {center}"),
        ));
    }
    let odd_width = u32::from(width) | 1;
    let half = odd_width / 2;
    let center_u32 = u32::from(center);
    if center_u32 < half || center_u32.saturating_add(half) > u32::from(MAX_CHANNEL) {
        return Err(DigiBaseError::invalid_parameter(
            "stabilizer_window",
            format!(
                "window center={center}, width={odd_width} exceeds valid channel range 0..={MAX_CHANNEL}"
            ),
        ));
    }
    let min = u16::try_from(center_u32.saturating_sub(half)).unwrap_or(0);
    let max = u16::try_from(center_u32.saturating_add(half)).unwrap_or(MAX_CHANNEL);
    Ok((min, center, max))
}

fn validate_stabilizer_bounds(name: &'static str, min: u16, mid: u16, max: u16) -> Result<()> {
    if min > mid || mid > max || max > MAX_CHANNEL {
        return Err(DigiBaseError::invalid_parameter(
            name,
            format!(
                "bounds must satisfy 0 <= min ({min}) <= mid ({mid}) <= max ({max}) <= {MAX_CHANNEL}"
            ),
        ));
    }
    Ok(())
}

/// Converts a raw PUR inspection or protection time byte (`0..=255`) into microseconds (`raw / 12`).
#[must_use]
pub fn pur_time_raw_to_us(raw: u8) -> f64 {
    f64::from(raw) * SHAPING_TICK_US
}

/// Converts a PUR inspection or protection time in `0.0..=21.25` us into a raw byte (`0..=255`,
/// step `1/12 us`).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `us` is non-finite or outside `0.0..=21.25`.
pub fn pur_time_us_to_raw(us: f64) -> Result<(u8, RoundedOutcome<f64>)> {
    if !us.is_finite() || !(0.0_f64..=PUR_TIME_MAX_US).contains(&us) {
        return Err(DigiBaseError::invalid_parameter(
            "pur_time_us",
            format!("must be finite and in 0.0..={PUR_TIME_MAX_US}, got {us}"),
        ));
    }
    let clamped = (us * 12.0_f64).round().clamp(0.0_f64, 255.0_f64);
    let raw = u8::try_from(f64_nonneg_int_to_u32(clamped)).unwrap_or(u8::MAX);
    let applied = pur_time_raw_to_us(raw);
    let rounded = (applied - us).abs() > 1e-5_f64;
    Ok((raw, RoundedOutcome::new(us, applied, rounded)))
}

// --- Wire-level async helpers ---

/// Clears a stale `CTRL_START` bit when hardware `Status` reports acquisition is not running
/// (for example after autonomous preset expiry), preventing subsequent `SetHardwareState` writes
/// from inadvertently restarting acquisition.
pub(crate) const fn reconcile_stopped_control(state: &mut HardwareState) {
    if (state.status & STATUS_RUNNING) == 0 {
        state.control &= !CTRL_START;
    }
}

/// Reads the 80-byte [`HardwareState`] from the device via opcode `0x01` (`GetHardwareState`).
///
/// Requests 81 bytes on the variant's MCA pipe (`FullSpeed` on Standard, `HighSpeed` on RH),
/// decodes `rx[0..80]` (starting at byte 0), and clears local strobe bits.
///
/// # Errors
/// Returns transport errors or [`DigiBaseError::Protocol`] if fewer than 80 bytes are returned.
pub async fn read_hardware_state<T: UsbTransport + ?Sized>(
    transport: &mut T,
) -> Result<HardwareState> {
    let pipe = transport.variant().mca_pipe();
    trace!(?pipe, "USB GetHardwareState (0x01)");
    let rx = transport
        .exchange(
            pipe,
            UsbFraming::SendCommandZlp,
            &[OPCODE_GET_HARDWARE_STATE],
            HARDWARE_STATE_LEN + 1,
        )
        .await?;
    let Some(slice) = rx.get(..HARDWARE_STATE_LEN) else {
        return Err(DigiBaseError::Protocol(format!(
            "GetHardwareState (0x01) returned {} bytes, expected at least {HARDWARE_STATE_LEN}",
            rx.len()
        )));
    };
    let Ok(raw) = <[u8; HARDWARE_STATE_LEN]>::try_from(slice) else {
        return Err(DigiBaseError::Protocol(
            "failed to slice 80-byte HardwareState".to_owned(),
        ));
    };
    let mut state = HardwareState::from_wire_bytes(&raw);
    state.clear_strobes();
    Ok(state)
}

/// Writes the 80-byte [`HardwareState`] to the device via opcode `0x00` (`SetHardwareState`).
///
/// Transmits 81 bytes (`[0x00]` + 80-byte state block) on the variant's MCA pipe, verifies the
/// `0x01` acknowledgement byte, and clears transient strobe bits on `state` upon success.
///
/// # Errors
/// Returns transport errors or [`DigiBaseError::Protocol`] if the acknowledgement byte is missing or not `0x01`.
pub async fn write_hardware_state<T: UsbTransport + ?Sized>(
    transport: &mut T,
    state: &mut HardwareState,
) -> Result<()> {
    let pipe = transport.variant().mca_pipe();
    let mut tx = [0_u8; HARDWARE_STATE_LEN + 1];
    tx[0] = OPCODE_SET_HARDWARE_STATE;
    tx[1..].copy_from_slice(&state.to_wire_bytes());
    trace!(
        ?pipe,
        control = state.control,
        control2 = state.control2,
        "USB SetHardwareState (0x00)"
    );
    let rx = transport
        .exchange(pipe, UsbFraming::SendCommandZlp, &tx, 1)
        .await?;
    if rx.first().copied() != Some(0x01) {
        return Err(DigiBaseError::Protocol(format!(
            "SetHardwareState (0x00) expected ack 0x01, got {rx:02X?}"
        )));
    }
    state.clear_strobes();
    Ok(())
}

/// Clears MCA spectrum/list memory on the device (`ClearData`).
///
/// Sets `MemStart = 0` and `MemSize = 0x40` (64 blocks = 4,096 bytes) via `SetHardwareState`,
/// then issues:
/// - **Standard (`PID 0x000F`)**: opcode `0x02` followed by 4,096 zero bytes (`4,097` B) on `FullSpeed`.
/// - **`digiBASE-RH` (`PID 0x001F`)**: 1-byte hardware clear opcode `[0x04]` on `HighSpeed`.
///
/// # Errors
/// Returns transport errors or [`DigiBaseError::Protocol`] if the device fails to acknowledge with `0x01`.
pub async fn clear_data_memory<T: UsbTransport + ?Sized>(
    transport: &mut T,
    state: &mut HardwareState,
) -> Result<()> {
    state.mem_start = 0;
    state.mem_size = 0x0040;
    write_hardware_state(transport, state).await?;

    let variant = transport.variant();
    debug!(?variant, "USB ClearData");
    let rx = match variant {
        DigiBaseUsbVariant::Standard => {
            let mut tx = vec![0_u8; 4097];
            if let Some(first) = tx.first_mut() {
                *first = OPCODE_CLEAR_DATA_STANDARD;
            }
            transport
                .exchange(UsbPipe::FullSpeed, UsbFraming::SendCommandZlp, &tx, 1)
                .await?
        }
        DigiBaseUsbVariant::RadiationHardened => {
            transport
                .exchange(
                    UsbPipe::HighSpeed,
                    UsbFraming::SendCommandZlp,
                    &[OPCODE_CLEAR_DATA_RH],
                    1,
                )
                .await?
        }
    };

    if rx.first().copied() != Some(0x01) {
        return Err(DigiBaseError::Protocol(format!(
            "ClearData on {variant:?} expected ack 0x01, got {rx:02X?}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::MockUsbTransport;

    fn sample_wire_state() -> HardwareState {
        HardwareState {
            aux0_cnt: 0x6677_8899,
            aux1_cnt: 0x7788_99AA,
            aux_ctl: 0x08,
            aux_e_cnt: 0x8899_AABB,
            aux_io: 0xAA,
            control: 0x01,
            control2: 0xC4,
            ff_count: 0x0102_0304,
            fine_gain_act: 0x0021_2223,
            fine_gain_set: 0x00A4_2526,
            gain_stab_max: 0x0210,
            gain_stab_mid: 0x0200,
            gain_stab_min: 0x01F0,
            hv_actual: 0xC0,
            hv_setting: 0x03C0,
            insight_ctl: 0x35,
            live_time: 0x3344_5566,
            lld: 0x1122_3344,
            lt_preset: 0x2233_4455,
            mem_size: 0x0040,
            mem_start: 0x0002,
            off_stab_max: 0x0025,
            off_stab_mid: 0x0020,
            off_stab_min: 0x001B,
            offset_act: 0x7FFE,
            offset_set: 0x8001,
            pur_insp_tim: 0x0C,
            pur_prot_tim: 0x24,
            real_time: 0x5566_7788,
            rt_preset: 0x4455_6677,
            spare: 0xFE,
            spare_hv: 0x04,
            status: 0x65,
            uld: 0x83FF,
            width: 0x58,
        }
    }

    #[test]
    fn golden_80_byte_wire_layout_matches_digibase_cr_offsets() {
        let state = sample_wire_state();
        let bytes = state.to_wire_bytes();
        assert_eq!(bytes.len(), 80);

        let expected_single = [
            (0, 0x01),
            (1, 0x65),
            (2, 0x58),
            (3, 0xC0),
            (4, 0x04),
            (5, 0x35),
            (6, 0xAA),
            (7, 0x08),
            (76, 0xC4),
            (77, 0x0C),
            (78, 0x24),
            (79, 0xFE),
        ];
        for (offset, expected) in expected_single {
            assert_eq!(bytes.get(offset).copied(), Some(expected));
        }

        let expected_u16 = [
            (40, 0x83FF_u16),
            (42, 0x03C0),
            (56, 0x0210),
            (58, 0x0200),
            (60, 0x01F0),
            (62, 0x7FFE),
            (64, 0x8001),
            (66, 0x0025),
            (68, 0x0020),
            (70, 0x001B),
            (72, 0x0040),
            (74, 0x0002),
        ];
        for (offset, expected) in expected_u16 {
            assert_eq!(
                bytes.get(offset..offset + 2),
                Some(expected.to_le_bytes().as_slice())
            );
        }

        let expected_u32 = [
            (8, 0x0102_0304_u32),
            (12, 0x0021_2223),
            (16, 0x00A4_2526),
            (20, 0x1122_3344),
            (24, 0x2233_4455),
            (28, 0x3344_5566),
            (32, 0x4455_6677),
            (36, 0x5566_7788),
            (44, 0x6677_8899),
            (48, 0x7788_99AA),
            (52, 0x8899_AABB),
        ];
        for (offset, expected) in expected_u32 {
            assert_eq!(
                bytes.get(offset..offset + 4),
                Some(expected.to_le_bytes().as_slice())
            );
        }

        assert_eq!(HardwareState::from_wire_bytes(&bytes), state);
    }

    #[test]
    fn default_safe_matches_spec() {
        let state = HardwareState::default_safe();
        assert_eq!(state.control, CTRL_PHA);
        assert_eq!(state.control & CTRL_START, 0);
        assert_eq!(state.control & CTRL_HV_EN, 0);
        assert_eq!(state.width, 0x0C);
        assert_eq!(state.insight_ctl, 0x10);
        assert_eq!(state.aux_ctl, 0x03);
        assert_eq!(state.fine_gain_act, 0x0020_0000);
        assert_eq!(state.fine_gain_set, 0x0020_0000);
        assert_eq!(state.lld, 0x2800);
        assert_eq!(state.lld_in_user_channels(), 10);
        assert_eq!(state.uld, 0x03FF);
        assert_eq!(state.mem_size, 0x0040);
        assert_eq!(state.pur_insp_tim, 0x0C);
        assert_eq!(state.pur_prot_tim, 0x24);
        assert_eq!(CTRL2_FAKE_DATA, 0x02);
        assert!((FINE_GAIN_STEP - 2.0_f64.powi(-16)).abs() < 1e-18_f64);
    }

    #[test]
    fn clear_strobes_clears_strobe_bits() {
        let mut state = HardwareState::default_safe();
        state.fine_gain_set |= FINE_GAIN_STROBE;
        state.offset_set |= OFFSET_STROBE;
        state.uld |= ULD_STROBE;
        state.clear_strobes();
        assert_eq!(state.fine_gain_set & FINE_GAIN_STROBE, 0);
        assert_eq!(state.offset_set & OFFSET_STROBE, 0);
        assert_eq!(state.uld & ULD_STROBE, 0);
    }

    #[test]
    fn sanitize_clamps_all_out_of_range_fields_per_sanity_check() {
        let mut state = HardwareState::default_safe();
        state.width = 0x20;
        state.insight_ctl = 0x40;
        state.aux_ctl = 0xF5;
        state.fine_gain_set = 0x0001_0000; // < 0.4
        state.lld = 0xFFFF_FFFF; // user LLD >= 1024
        state.uld = 0x07FF; // > 1023
        state.hv_setting = 961; // > 0x3C0
        state.gain_stab_max = 1025;
        state.gain_stab_mid = 500;
        state.gain_stab_min = 490;
        state.control2 = 0xFF;

        state.sanitize();

        assert_eq!(state.width, 0x10);
        assert_eq!(state.insight_ctl, 0x10);
        assert_eq!(state.aux_ctl, 0x05);
        assert_eq!(state.fine_gain_set, FINE_GAIN_DEFAULT_RAW);
        assert_eq!(state.lld_in_user_channels(), 10);
        assert_eq!(state.lld, 0x2800);
        assert_eq!(state.uld, 0x03FF);
        assert_eq!(state.hv_setting, 0);
        assert_eq!(
            (
                state.gain_stab_min,
                state.gain_stab_mid,
                state.gain_stab_max
            ),
            (0, 0, 0)
        );
        assert_eq!(state.control2, 0xC7);
    }

    #[test]
    fn hv_target_conversions_and_validation() {
        let (raw0, out0) = hv_volts_to_raw(0.0_f64).unwrap();
        assert_eq!(raw0, 0);
        assert_eq!(out0, RoundedOutcome::exact(0.0_f64));

        let (raw_max, out_max) = hv_volts_to_raw(1200.0_f64).unwrap();
        assert_eq!(raw_max, 0x03C0);
        assert_eq!(out_max, RoundedOutcome::exact(1_200.0_f64));

        let (raw_exact, out_exact) = hv_volts_to_raw(750.0_f64).unwrap();
        assert_eq!(raw_exact, 600);
        assert_eq!(out_exact, RoundedOutcome::exact(750.0_f64));

        let (raw_rnd, out_rnd) = hv_volts_to_raw(751.0_f64).unwrap();
        assert_eq!(raw_rnd, 601); // 751 * 0.8 + 0.5 = 601.3 -> 601 -> 751.25 V
        assert!(out_rnd.is_rounded());
        assert_eq!(out_rnd.applied, 751.25_f64);

        assert!(matches!(
            hv_volts_to_raw(-0.1_f64),
            Err(DigiBaseError::InvalidParameter {
                name: "hv_volts",
                ..
            })
        ));
        assert!(matches!(
            hv_volts_to_raw(1200.1_f64),
            Err(DigiBaseError::InvalidParameter {
                name: "hv_volts",
                ..
            })
        ));
        assert!(matches!(
            hv_volts_to_raw(f64::NAN),
            Err(DigiBaseError::InvalidParameter {
                name: "hv_volts",
                ..
            })
        ));
    }

    #[test]
    fn hv_10bit_split_hv_actual_conversions() {
        // 10-bit split HVActual: raw10 = 960 (0x3C0) -> status bits 5..6 = 0b11 (0x60), hv_actual = 0xC0
        let mut state = HardwareState::default_safe();
        state.status = 0x61; // running + HV MSB 0b11
        state.hv_actual = 0xC0;
        assert_eq!(state.hv_actual_raw10(), 0x03C0);
        assert_eq!(state.hv_actual_volts_raw(), 1_200.0_f64);
        assert_eq!(state.hv_actual_volts(), 1_200.0_f64);

        // raw10 = 601 (0x259) -> status bits 5..6 = 0b10 (0x40), hv_actual = 0x59 -> 751.25 -> floor(751.75) = 751
        state.status = 0x40;
        state.hv_actual = 0x59;
        assert_eq!(state.hv_actual_raw10(), 601);
        assert_eq!(state.hv_actual_volts_raw(), 751.25_f64);
        assert_eq!(state.hv_actual_volts(), 751.0_f64);

        // raw10 = 602 (0x25A) -> 752.5 -> floor(753.0) = 753
        state.hv_actual = 0x5A;
        assert_eq!(state.hv_actual_volts_raw(), 752.5_f64);
        assert_eq!(state.hv_actual_volts(), 753.0_f64);
    }

    #[test]
    fn fine_gain_quantization_steps_match_hardware() {
        assert!((raw_to_fine_gain(0x0020_0000) - 0.5_f64).abs() < 1e-12_f64);
        assert!((raw_to_fine_gain(0x00A0_0000) - 0.5_f64).abs() < 1e-12_f64); // strobe bit masked

        let (raw_half, out_half) = fine_gain_to_raw(0.5_f64).unwrap();
        assert_eq!(raw_half, 0x00A0_0000); // (32768 << 6) | 0x80_0000
        assert!(!out_half.is_rounded());
        assert_eq!(out_half.applied, 0.5_f64);

        let (raw_one, out_one) = fine_gain_to_raw(1.0_f64).unwrap();
        assert_eq!(raw_one, (0x0001_0000 << 6_u32) | FINE_GAIN_STROBE);
        assert!(!out_one.is_rounded());
        assert_eq!(out_one.applied, 1.0_f64);
    }

    #[test]
    fn fine_gain_range_validation_and_boundary_rounding() {
        let (raw_min, out_min) = fine_gain_to_raw(0.4_f64).unwrap();
        assert_eq!((raw_min & FINE_GAIN_VALUE_MASK) >> 6_u32, 26214);
        assert_ne!(raw_min & FINE_GAIN_STROBE, 0);
        assert!(out_min.is_rounded());

        let (raw_max, out_max) = fine_gain_to_raw(1.2_f64).unwrap();
        assert_eq!((raw_max & FINE_GAIN_VALUE_MASK) >> 6_u32, 78643);
        assert!(out_max.is_rounded());

        // Strict typed setter range check
        assert!(matches!(
            fine_gain_to_raw(0.39_f64),
            Err(DigiBaseError::InvalidParameter {
                name: "fine_gain",
                ..
            })
        ));
        assert!(matches!(
            fine_gain_to_raw(1.21_f64),
            Err(DigiBaseError::InvalidParameter {
                name: "fine_gain",
                ..
            })
        ));
    }

    #[test]
    fn fine_gain_lld_preservation_and_adjustment_percent() {
        // Hardware 0x3333 floor in VerifyValue path
        let (raw_floor, out_floor) = fine_gain_verify_to_raw(0.05_f64).unwrap();
        assert_eq!(
            (raw_floor & FINE_GAIN_VALUE_MASK) >> 6_u32,
            FINE_GAIN_MIN_INDEX
        );
        assert_ne!(raw_floor & FINE_GAIN_STROBE, 0);
        assert!(out_floor.is_rounded());
        assert!(
            (out_floor.applied - f64::from(FINE_GAIN_MIN_INDEX) / 65536.0_f64).abs() < 1e-12_f64
        );

        // LLD preservation when changing fine gain from 0.5 to 1.0
        let mut state = HardwareState::default_safe();
        assert_eq!(state.lld_in_user_channels(), 10);
        let outcome = state.set_fine_gain_preserving_lld(1.0_f64).unwrap();
        assert!(!outcome.is_rounded());
        assert_ne!(state.fine_gain_set & FINE_GAIN_STROBE, 0);
        assert_eq!(state.lld, 0x1400); // half raw LLD at double gain -> same channel 10!
        assert_eq!(state.lld_in_user_channels(), 10);

        // Gain adjustment percent
        state.fine_gain_set = 0x0020_0000;
        state.fine_gain_act = 0x0023_3333; // +10%
        assert_eq!(state.gain_adjustment_percent(), 9_i32); // floor((209715 * 100) / 2097152) = 9
        state.fine_gain_act = 0x0024_0000; // +12.5% -> 12
        assert_eq!(state.gain_adjustment_percent(), 12_i32);
        state.fine_gain_act = 0x001C_0000; // -12.5% -> -12
        assert_eq!(state.gain_adjustment_percent(), -12_i32);
    }

    #[test]
    fn offset_and_uld_conversions() {
        assert_eq!(decode_signed_15(0x0000), 0);
        assert_eq!(decode_signed_15(0x3FFF), 16383);
        assert_eq!(decode_signed_15(0x4000), -0x4000);
        assert_eq!(decode_signed_15(0x7FFF), -1);
        assert_eq!(decode_signed_15(0xFFFF), -1); // strobe bit ignored

        let mut state = HardwareState::default_safe();
        state.set_offset(-100).unwrap();
        assert_ne!(state.offset_set & OFFSET_STROBE, 0);
        assert_eq!(state.offset_set_value(), -100);
        assert!(matches!(
            state.set_offset(0x4000),
            Err(DigiBaseError::InvalidParameter {
                name: "zero_offset",
                ..
            })
        ));
        assert!(matches!(
            state.set_offset(-0x4001),
            Err(DigiBaseError::InvalidParameter {
                name: "zero_offset",
                ..
            })
        ));

        state.set_uld_channel(512).unwrap();
        assert_eq!(state.uld, 512 | ULD_STROBE);
        assert_eq!(state.uld_channel(), 512);
        assert!(matches!(
            state.set_uld_channel(1024),
            Err(DigiBaseError::InvalidParameter { name: "uld", .. })
        ));
    }

    #[test]
    fn pulse_width_and_flattop_conversions() {
        let mut state = HardwareState::default_safe();
        state.set_flattop(5).unwrap();
        let pw_out = state.set_pulse_width_us(1.5_f64).unwrap();
        assert!(!pw_out.is_rounded());
        assert_eq!(state.flattop(), 5);
        assert_eq!(state.width & WIDTH_RISE_MASK, 18);
        assert!((state.pulse_width_us() - 1.5_f64).abs() < 1e-12_f64);
        let pw_rnd = state.set_pulse_width_us(1.1_f64).unwrap();
        assert!(pw_rnd.is_rounded());
        assert_eq!(state.width & WIDTH_RISE_MASK, 13);
        assert!(matches!(
            pulse_width_us_to_raw(0.41_f64),
            Err(DigiBaseError::InvalidParameter {
                name: "pulse_width_us",
                ..
            })
        ));
        assert!(matches!(
            pulse_width_us_to_raw(2.59_f64),
            Err(DigiBaseError::InvalidParameter {
                name: "pulse_width_us",
                ..
            })
        ));
        assert!(matches!(
            state.set_flattop(8),
            Err(DigiBaseError::InvalidParameter {
                name: "shaping_flattop",
                ..
            })
        ));
    }

    #[test]
    fn shaping_ordinal_table_roundtrips() {
        let std_raws: Vec<u8> = (0..=5)
            .map(|ord| shaping_ordinal_to_raw(ord, false).unwrap())
            .collect();
        assert_eq!(std_raws, vec![12, 16, 20, 24, 28, 31]);
        for (ord, raw) in std_raws.iter().enumerate() {
            assert_eq!(
                shaping_raw_to_ordinal(*raw, false),
                u8::try_from(ord).unwrap()
            );
        }
        let pur_raws: Vec<u8> = (0..=6)
            .map(|ord| shaping_ordinal_to_raw(ord, true).unwrap())
            .collect();
        assert_eq!(pur_raws, vec![4, 8, 12, 16, 20, 23, 28]);
        for (ord, raw) in pur_raws.iter().enumerate() {
            assert_eq!(
                shaping_raw_to_ordinal(*raw, true),
                u8::try_from(ord).unwrap()
            );
        }
        shaping_ordinal_to_raw(6, false).unwrap_err();
        shaping_ordinal_to_raw(7, true).unwrap_err();
    }

    #[test]
    fn ticks_and_live_preset_conversions() {
        let (ticks, dt) = duration_to_ticks(Duration::from_millis(1000)).unwrap();
        assert_eq!(ticks, 50);
        assert_eq!(dt, RoundedOutcome::exact(Duration::from_secs(1)));
        let (ticks_r, dt_r) = duration_to_ticks(Duration::from_millis(35)).unwrap();
        assert_eq!(ticks_r, 2);
        assert!(dt_r.is_rounded());
        assert_eq!(dt_r.applied, Duration::from_millis(40));

        let mut state = HardwareState::default_safe();
        state.set_live_preset(Duration::from_secs(10)).unwrap();
        assert_eq!(state.lt_preset, 500);
        assert_ne!(state.control & CTRL_LT_PRESET_EN, 0);
        assert_eq!(state.live_preset(), Some(Duration::from_secs(10)));
        state.set_live_preset(Duration::ZERO).unwrap();
        assert_eq!(state.lt_preset, 0);
        assert_eq!(state.control & CTRL_LT_PRESET_EN, 0);
        assert_eq!(state.live_preset(), None);
    }

    #[test]
    fn stabilizer_window_and_pur_time_conversions() {
        let mut state = HardwareState::default_safe();
        assert_eq!(
            stabilizer_window_to_bounds(500, 10).unwrap(),
            (495, 500, 505)
        );
        assert_eq!(
            stabilizer_window_to_bounds(500, 11).unwrap(),
            (495, 500, 505)
        );
        assert_eq!(stabilizer_window_to_bounds(0, 1).unwrap(), (0, 0, 0));
        assert_eq!(
            stabilizer_window_to_bounds(1023, 1).unwrap(),
            (1023, 1023, 1023)
        );
        stabilizer_window_to_bounds(500, 0).unwrap_err();
        stabilizer_window_to_bounds(2, 7).unwrap_err();
        stabilizer_window_to_bounds(1022, 5).unwrap_err();

        state.set_gain_stabilizer_window(500, 11).unwrap();
        state.control |= CTRL_GAIN_STAB_EN;
        let gw = state.gain_stabilizer_window();
        assert!(gw.enabled);
        assert_eq!(gw.center_channel, 500);
        assert_eq!(gw.width_channels, 11);

        let mut extreme = HardwareState::default_safe();
        extreme.gain_stab_min = 0;
        extreme.gain_stab_max = u16::MAX;
        extreme.off_stab_min = 0;
        extreme.off_stab_max = u16::MAX;
        assert_eq!(extreme.gain_stabilizer_window().width_channels, u16::MAX);
        assert_eq!(extreme.zero_stabilizer_window().width_channels, u16::MAX);

        let pi = state.set_pur_inspect_time_us(1.0_f64).unwrap();
        assert!(!pi.is_rounded());
        assert_eq!(state.pur_insp_tim, 12);
        let pp = state.set_pur_protect_time_us(21.25_f64).unwrap();
        assert!(!pp.is_rounded());
        assert_eq!(state.pur_prot_tim, 255);
        pur_time_us_to_raw(-0.01_f64).unwrap_err();
        pur_time_us_to_raw(21.26_f64).unwrap_err();
    }

    #[tokio::test]
    async fn wire_read_write_and_clear_data_standard_and_rh() {
        // Standard digiBASE
        let mut std_mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        std_mock.set_pha_channel(10, 42);
        let mut state = read_hardware_state(&mut std_mock).await.unwrap();
        assert_eq!(state.control, CTRL_PHA);
        assert_eq!(
            std_mock.exchanges().first().unwrap().pipe,
            UsbPipe::FullSpeed
        );
        assert_eq!(std_mock.exchanges().first().unwrap().tx, vec![0x01]);

        state.set_hv_target_volts(800.0_f64).unwrap();
        state.set_uld_channel(900).unwrap();
        assert_ne!(state.uld & ULD_STROBE, 0);
        write_hardware_state(&mut std_mock, &mut state)
            .await
            .unwrap();
        assert_eq!(state.uld & ULD_STROBE, 0); // strobe cleared locally on ack
        assert_eq!(std_mock.exchanges().get(1).unwrap().tx.len(), 81);
        assert_eq!(
            std_mock.exchanges().get(1).unwrap().tx.first().copied(),
            Some(0x00)
        );

        std_mock.clear_exchanges();
        clear_data_memory(&mut std_mock, &mut state).await.unwrap();
        assert_eq!(std_mock.exchanges().len(), 2);
        assert_eq!(
            std_mock.exchanges().first().unwrap().tx.first().copied(),
            Some(0x00)
        ); // SetHardwareState
        assert_eq!(
            std_mock.exchanges().get(1).unwrap().pipe,
            UsbPipe::FullSpeed
        );
        assert_eq!(std_mock.exchanges().get(1).unwrap().tx.len(), 4097);
        assert_eq!(
            std_mock.exchanges().get(1).unwrap().tx.first().copied(),
            Some(0x02)
        );
        assert!(
            std_mock
                .exchanges()
                .get(1)
                .expect("clear exchange")
                .tx
                .get(1..)
                .expect("clear payload")
                .iter()
                .all(|&byte| byte == 0)
        );
        assert_eq!(std_mock.pha_memory().get(10).copied(), Some(0));

        // Radiation-hardened digiBASE-RH
        let mut rh_mock = MockUsbTransport::new(DigiBaseUsbVariant::RadiationHardened);
        rh_mock.set_pha_channel(10, 99);
        let mut rh_state = read_hardware_state(&mut rh_mock).await.unwrap();
        assert_eq!(
            rh_mock.exchanges().first().unwrap().pipe,
            UsbPipe::HighSpeed
        );

        rh_mock.clear_exchanges();
        clear_data_memory(&mut rh_mock, &mut rh_state)
            .await
            .unwrap();
        assert_eq!(rh_mock.exchanges().len(), 2);
        assert_eq!(
            rh_mock.exchanges().first().unwrap().pipe,
            UsbPipe::HighSpeed
        );
        assert_eq!(
            rh_mock.exchanges().first().unwrap().tx.first().copied(),
            Some(0x00)
        );
        assert_eq!(rh_mock.exchanges().get(1).unwrap().pipe, UsbPipe::HighSpeed);
        assert_eq!(rh_mock.exchanges().get(1).unwrap().tx, vec![0x04]);
        assert_eq!(rh_mock.pha_memory().get(10).copied(), Some(0));
    }
}

//! Hardware register addresses, bitmasks, and pure unit-conversion/validation helpers
//! for Ethernet `digiBASE-E`.
//!
//! Defines the register map, bitfields, valid ranges, and scaling equations for the
//! Ethernet register protocol.

use std::time::Duration;

use crate::error::{DigiBaseError, Result};
use crate::types::RoundedOutcome;

// --- Hardware register addresses (docs/architecture/digibase-protocol.md §3.4) ---

/// `0x0000` (16-bit): Global / shaper / FIFO reset & test control register.
pub const REG_CTRL_0000: u16 = 0x0000;
/// `0x0020` (16-bit): High-voltage disable/control auxiliary register.
pub const REG_HV_AUX_CTRL: u16 = 0x0020;
/// `0x0100` (32-bit, RO): Count Rate Monitor (`SHOW_CRM`).
pub const REG_CRM: u16 = 0x0100;
/// `0x010E` (16-bit): Front-end / ADC baseline init constant (`0x0F58`).
pub const REG_AFE_INIT_010E: u16 = 0x010E;
/// `0x0110` (16-bit): Front-end auxiliary init register (`0x0000`).
pub const REG_AFE_INIT_0110: u16 = 0x0110;
/// `0x0204` (16-bit): Trapezoidal filter constant (`0x0F3C`).
pub const REG_SHAPING_CONST_0204: u16 = 0x0204;
/// `0x0206` (16-bit): Trapezoidal rise time (`TRSIZ`) in `0.04 us` ticks (`15..=50`, default `25`).
pub const REG_SHAPING_RISETIME: u16 = 0x0206;
/// `0x0208` (16-bit): Trapezoidal rise + flat-top (`TDSIZ = TRSIZ + flat`) in `0.04 us` ticks (default `40`).
pub const REG_SHAPING_RISE_PLUS_FLAT: u16 = 0x0208;
/// `0x0FFF` (16-bit, RO): FPGA logic version (`SHOW_VERSION_LOGIC`).
pub const REG_FPGA_VERSION: u16 = 0x0FFF;
/// `0x2300` (16-bit): DSP / shaper parameter load strobe (pulsed `1 -> 0`).
pub const REG_DSP_STROBE: u16 = 0x2300;
/// `0x2302` (16-bit): DSP init register (`0x0000`).
pub const REG_DSP_INIT_2302: u16 = 0x2302;
/// `0x230C` (16-bit): DSP init register (`0x0000`).
pub const REG_DSP_INIT_230C: u16 = 0x230C;
/// `0x2320` (16-bit): Pile-up Rejector (PUR) enable (`0` = disabled, `1` = enabled).
pub const REG_PUR_ENABLE: u16 = 0x2320;

/// `0x3000` (16-bit, RO): Hardware acquisition, mode, waveform-ready, and digital input status.
pub const REG_STATUS: u16 = 0x3000;
/// `0x3002` (16-bit): Master control register (start, mode, stabilizers, gate/sync, digital output).
pub const REG_CONTROL: u16 = 0x3002;
/// `0x3004` (16-bit): Diagnostic test mode bitmask (`SET_MODE_TEST`).
pub const REG_TEST_MODE: u16 = 0x3004;
/// `0x3008` (16-bit): `InSight` trigger, ROI sample, test bits, and arm strobe.
pub const REG_INSIGHT_CTRL: u16 = 0x3008;

/// `0x3100` (16-bit): Conversion gain shift code (`channels = 0x8000 >> (reg & 7)`).
pub const REG_CONV_GAIN: u16 = 0x3100;
/// `0x3102` (16/32-bit): Zero offset target (15-bit signed `-16384..=16383`).
pub const REG_ZERO_OFFSET_SET: u16 = 0x3102;
/// `0x3106` (32-bit): Fine gain target (`0x0016_0640..=0x0042_12C0`; low 16 bits for flash `SETFINEGAIN0`).
pub const REG_FINE_GAIN_SET: u16 = 0x3106;
/// `0x3108` (16-bit): Upper 16 bits of fine gain target (flash `SETFINEGAIN1`).
pub const REG_FINE_GAIN_SET_HI: u16 = 0x3108;
/// `0x310A` (16-bit): Fine gain / zero offset load strobe (pulsed `1 -> 0`).
pub const REG_GAIN_OFFSET_STROBE: u16 = 0x310A;
/// `0x310C` (16-bit, RO): Actual zero offset (15-bit signed two's complement).
pub const REG_ZERO_OFFSET_ACT: u16 = 0x310C;
/// `0x3110` (32-bit, RO): Actual fine gain (drifts from `0x3106` while Gain Stabilizer is active).
pub const REG_FINE_GAIN_ACT: u16 = 0x3110;
/// `0x3114` (16-bit): Lower-level discriminator channel (`0..conv_gain`, default `20`).
pub const REG_LLD: u16 = 0x3114;
/// `0x3118` (16-bit): Upper-level discriminator channel (`0..conv_gain`, default `2047`).
pub const REG_ULD: u16 = 0x3118;

/// `0x3200` (16-bit): Preset enable and counter load/clear control register.
pub const REG_PRESET_CTRL: u16 = 0x3200;
/// `0x3202` (32-bit): Live-time preset in **10 ms ticks** (`= 2 * u32_20ms_ticks`).
pub const REG_LIVE_PRESET: u16 = 0x3202;
/// `0x3206` (32-bit): Real-time preset in **10 ms ticks** (`= 2 * u32_20ms_ticks`).
pub const REG_REAL_PRESET: u16 = 0x3206;
/// `0x320A` (16-bit): List-mode preset/control register (written `1` on List Mode select).
pub const REG_LIST_MODE_CTRL: u16 = 0x320A;
/// `0x320E` (32-bit): ROI peak preset counts (`0` disables `0x3200` bit `0x10`).
pub const REG_PEAK_PRESET: u16 = 0x320E;
/// `0x3212` (16-bit): 48-bit ROI integral preset bits `0..15`.
pub const REG_ROI_INTEG_PRESET_LO: u16 = 0x3212;
/// `0x3214` (16-bit): 48-bit ROI integral preset bits `16..31`.
pub const REG_ROI_INTEG_PRESET_MID: u16 = 0x3214;
/// `0x3216` (16-bit): 48-bit ROI integral preset bits `32..47`.
pub const REG_ROI_INTEG_PRESET_HI: u16 = 0x3216;
/// `0x3218` (32-bit, RO): Elapsed live-time counter in **10 ms ticks**.
pub const REG_LIVE_TIME: u16 = 0x3218;
/// `0x321C` (32-bit, RO): Elapsed real-time counter in **10 ms ticks**.
pub const REG_REAL_TIME: u16 = 0x321C;
/// `0x3224` (32-bit): Live-time counter load value in **10 ms ticks** (latched by `0x3200` bit `0x40`).
pub const REG_LIVE_TIME_LOAD: u16 = 0x3224;
/// `0x3228` (32-bit): Real-time counter load value in **10 ms ticks** (latched by `0x3200` bit `0x40`).
pub const REG_REAL_TIME_LOAD: u16 = 0x3228;
/// `0x3232` (32-bit, RO): Event counter (`SHOW_MONITOR_VALUE 0`).
pub const REG_EVENT_COUNTER: u16 = 0x3232;

/// `0x3302` (16-bit): Gain stabilizer upper channel bound (`Max`).
pub const REG_GAIN_STAB_MAX: u16 = 0x3302;
/// `0x3304` (16-bit): Gain stabilizer lower channel bound (`Min`).
pub const REG_GAIN_STAB_MIN: u16 = 0x3304;
/// `0x3306` (16-bit): Gain stabilizer center channel (`Mid`).
pub const REG_GAIN_STAB_MID: u16 = 0x3306;
/// `0x3322` (16-bit): Zero stabilizer upper channel bound (`Max`).
pub const REG_ZERO_STAB_MAX: u16 = 0x3322;
/// `0x3324` (16-bit): Zero stabilizer lower channel bound (`Min`).
pub const REG_ZERO_STAB_MIN: u16 = 0x3324;
/// `0x3326` (16-bit): Zero stabilizer center channel (`Mid`).
pub const REG_ZERO_STAB_MID: u16 = 0x3326;

/// `0x3400` (16-bit): Spectrum memory engine command (`6` = OR mask, `7` = AND mask).
pub const REG_MEM_CMD: u16 = 0x3400;
/// `0x3404` (16-bit, RO): Spectrum memory engine busy flag (`0` = idle).
pub const REG_MEM_BUSY: u16 = 0x3404;
/// `0x3410` (32-bit): Spectrum memory engine mask / data operand.
pub const REG_MEM_OPERAND: u16 = 0x3410;
/// `0x3414` (32-bit): Spectrum memory engine start channel (`+0x1000` for View 1).
pub const REG_MEM_START: u16 = 0x3414;
/// `0x3418` (32-bit): Spectrum memory engine channel count.
pub const REG_MEM_COUNT: u16 = 0x3418;

/// `0x351A` (32-bit, RO): List Mode output FIFO fill count in 16-bit halfwords (`(raw & 0x7FFFF) >> 1` = `u32` words).
pub const REG_LIST_FIFO_HALFWORDS: u16 = 0x351A;

// --- Default initialization constants ---

/// Default init value for [`REG_AFE_INIT_010E`] (`3928`).
pub const DEFAULT_AFE_INIT_010E: u16 = 0x0F58;
/// Default init value for [`REG_SHAPING_CONST_0204`] (`3900`).
pub const DEFAULT_SHAPING_CONST_0204: u16 = 0x0F3C;
/// Default shaping rise time ticks (`25` = `1.00 us`).
pub const DEFAULT_SHAPING_RISETIME_TICKS: u16 = 0x0019;
/// Default shaping rise + flat-top ticks (`40` = `1.60 us`, flat top `0.60 us`).
pub const DEFAULT_SHAPING_RISE_PLUS_FLAT_TICKS: u16 = 0x0028;

// --- Bitmasks for 0x0000 ---

/// `0x0000` bits `0..1`: Shaper reset strobe (pulsed high then low after shaping change).
pub const CTRL_0000_SHAPER_RESET: u16 = 0x0003;
/// `0x0000` bit `2`: Output FIFO clear strobe.
pub const CTRL_0000_CLEAR_OUT_FIFO: u16 = 0x0004;
/// `0x0000` bit `3`: Diagnostic test mode control (`SET_MODE_TEST(200..=201)`).
pub const CTRL_0000_TEST_MODE: u16 = 0x0008;

// --- Bitmasks for 0x3000 (`REG_STATUS`) ---

/// `0x3000` bit `0`: Acquisition active/running.
pub const STATUS_ACTIVE: u16 = 0x0001;
/// `0x3000` bit `2`: `InSight` / Sample mode active.
pub const STATUS_INSIGHT_MODE: u16 = 0x0004;
/// `0x3000` bit `3`: List Mode active.
pub const STATUS_LIST_MODE: u16 = 0x0008;
/// `0x3000` bit `4`: `InSight` waveform capture ready to read.
pub const STATUS_WFM_READY: u16 = 0x0010;
/// `0x3000` bit `5`: Digital input pin state (`SHOW_INPUT`).
pub const STATUS_DIGITAL_INPUT: u16 = 0x0020;

// --- Bitmasks for 0x3002 (`REG_CONTROL`) ---

/// `0x3002` bit `0`: Start/acquire enable.
pub const CTRL_START: u16 = 0x0001;
/// `0x3002` bit `1`: Select `InSight` / Sample mode.
pub const CTRL_INSIGHT_MODE: u16 = 0x0002;
/// `0x3002` bit `2`: Select List Mode.
pub const CTRL_LIST_MODE: u16 = 0x0004;
/// `0x3002` bit `3`: Gain stabilizer loop enable.
pub const CTRL_GAIN_STAB_ENABLE: u16 = 0x0008;
/// `0x3002` bit `4`: Zero stabilizer loop enable.
pub const CTRL_ZERO_STAB_ENABLE: u16 = 0x0010;
/// `0x3002` bit `6`: Gate edge-trigger bit (cleared then set in `SetGate`).
pub const CTRL_GATE_EDGE_BIT: u16 = 0x0040;
/// `0x3002` bits `10..11`: Counter sync bits temporarily cleared and restored by `ClearCounters`.
pub const CTRL_CLEAR_COUNTERS_MASK: u16 = 0x0C00;
/// `0x3002` bit `14`: Digital output pin state (`SET_OUTPUT` / `SHOW_OUTPUT`).
pub const CTRL_DIGITAL_OUTPUT: u16 = 0x4000;
/// `0x3002` mask preserved across `SetGate` (`0x401F`: start, mode, stabilizers, digital output).
pub const CTRL_GATE_PRESERVE_MASK: u16 = 0x401F;

/// `0x3002` gate bits for Gate 0 (`"0None"`).
pub const GATE_BITS_NONE: u16 = 0x1000;
/// `0x3002` gate bits for Gate 1 (`"1AcqCntrol"`).
pub const GATE_BITS_ACQ_CONTROL: u16 = 0x1020;
/// `0x3002` gate bits for Gate 2 (`"2AcqTrigger"`).
pub const GATE_BITS_ACQ_TRIGGER: u16 = 0x1040;
/// `0x3002` gate bits for Gate 3 (`"3CoinGate"`).
pub const GATE_BITS_COINC_GATE: u16 = 0x1080;
/// `0x3002` gate bits for Gate 4 (`"4EventCounter"`).
pub const GATE_BITS_EVENT_COUNTER: u16 = 0x1400;
/// `0x3002` gate bits for Gate 5 (`"5Routing"`).
pub const GATE_BITS_ROUTING: u16 = 0x1200;
/// `0x3002` gate bits for Gate 6 (`"6Sync"`).
pub const GATE_BITS_SYNC: u16 = 0x0140;
/// `0x3002` gate bits for Gate 7 (`"7SyncMaster"`).
pub const GATE_BITS_SYNC_MASTER: u16 = 0xA140;

// --- Bitmasks for 0x3008 (`REG_INSIGHT_CTRL`) ---

/// `0x3008` bits `0..1`: `InSight` trigger source (`0`=Random, `1`=LLD, `2`=`PeakDet`, `3`=Gate).
pub const INSIGHT_TRIG_MASK: u16 = 0x0003;
/// `0x3008` bits `2..4`: `InSight` ROI sample selector.
pub const INSIGHT_ROI_SAMP_MASK: u16 = 0x001C;
/// Bit shift of [`INSIGHT_ROI_SAMP_MASK`] in [`REG_INSIGHT_CTRL`].
pub const INSIGHT_ROI_SAMP_SHIFT: u32 = 2;
/// `0x3008` bits `5..6`: `InSight` test mode (`SET_MODE_TEST(100..=103)`).
pub const INSIGHT_TEST_MASK: u16 = 0x0060;
/// Bit shift of [`INSIGHT_TEST_MASK`] in [`REG_INSIGHT_CTRL`].
pub const INSIGHT_TEST_SHIFT: u32 = 5;
/// `0x3008` bit `7`: `InSight` arm strobe (pulsed `1 -> 0` to arm waveform capture).
pub const INSIGHT_ARM_STROBE: u16 = 0x0080;

// --- Bitmasks and codes for 0x3100 (`REG_CONV_GAIN`) ---

/// `0x3100` bits `0..2`: Conversion gain shift code mask.
pub const CONV_GAIN_CODE_MASK: u16 = 0x0007;
/// `0x3100` code for `256` channels (`0x8000 >> 7`).
pub const CONV_GAIN_CODE_256: u16 = 7;
/// `0x3100` code for `512` channels (`0x8000 >> 6`).
pub const CONV_GAIN_CODE_512: u16 = 6;
/// `0x3100` code for `1024` channels (`0x8000 >> 5`).
pub const CONV_GAIN_CODE_1024: u16 = 5;
/// `0x3100` code for `2048` channels (`0x8000 >> 4`, default).
pub const CONV_GAIN_CODE_2048: u16 = 4;
/// `0x3100` code for `4096` channels (`0x8000 >> 3`).
pub const CONV_GAIN_CODE_4096: u16 = 3;

// --- Bitmasks for 0x3200 (`REG_PRESET_CTRL`) ---

/// `0x3200` bit `0`: List-mode preset/enable flag.
pub const PRESET_CTRL_LIST_ENABLE: u16 = 0x0001;
/// `0x3200` bit `1`: Real-time preset enable.
pub const PRESET_CTRL_RT_ENABLE: u16 = 0x0002;
/// `0x3200` bit `2`: Live-time preset enable.
pub const PRESET_CTRL_LT_ENABLE: u16 = 0x0004;
/// `0x3200` bit `3`: ROI integral preset enable.
pub const PRESET_CTRL_ROI_INTEG_ENABLE: u16 = 0x0008;
/// `0x3200` bit `4`: ROI peak preset enable.
pub const PRESET_CTRL_ROI_PEAK_ENABLE: u16 = 0x0010;
/// `0x3200` bits `1..4`: Combined mask of all four preset enable flags (`0x001E`).
pub const PRESET_CTRL_ALL_PRESETS_MASK: u16 = 0x001E;
/// `0x3200` bit `6`: Live/real counter load/clear strobe (pulsed `1 -> 0`).
pub const PRESET_CTRL_COUNTER_LOAD_STROBE: u16 = 0x0040;

// --- Constants for 0x3400..0x3418 (Spectrum Memory Engine) ---

/// `0x3400` command `6`: Bitwise OR spectrum memory range with [`REG_MEM_OPERAND`].
pub const MEM_CMD_OR_MASK: u16 = 6;
/// `0x3400` command `7`: Bitwise AND spectrum memory range with [`REG_MEM_OPERAND`].
pub const MEM_CMD_AND_MASK: u16 = 7;
/// Channel base offset (`0x1000` = `4096`) added for Routed View 1 in memory engine and `MMGetData`.
pub const MEM_VIEW_1_OFFSET: u32 = 0x1000;
/// Total channel span cleared across both views by `ClearData` (`0x2000` = `8192`).
pub const MEM_CLEAR_BOTH_VIEWS_COUNT: u32 = 0x2000;

// --- Constants for 0x351A (`REG_LIST_FIFO_HALFWORDS`) ---

/// Valid 19-bit halfword count mask in [`REG_LIST_FIFO_HALFWORDS`] (`0x0007_FFFF`).
pub const LIST_FIFO_HALFWORDS_MASK: u32 = 0x0007_FFFF;

// --- Unit-conversion constants (docs/architecture/digibase-protocol.md §3.3 & §3.4) ---

/// Minimum valid Ethernet `digiBASE-E` HV target in volts (`0.0 V`).
pub const HV_MIN_VOLTS: f64 = 0.0;
/// Maximum valid Ethernet `digiBASE-E` HV target in volts (`1200.0 V`).
pub const HV_MAX_VOLTS: f64 = 1200.0;
/// Maximum 10-bit HV DAC value (`0x03FF` = `1023`).
pub const HV_DAC_MAX: u16 = 0x03FF;
/// Forward HV target scale factor (`1000.0 / 1170.0`).
pub const HV_DAC_SCALE: f64 = 0.854_700_854_700_854_8;
/// Actual HV ADC volts-per-count scale factor (`0x0077`).
pub const HV_ACTUAL_SCALE: f64 = 1.5444;

/// Trapezoidal shaping step size in microseconds (`0.04 us` = `40 ns` per FPGA clock tick).
pub const SHAPING_STEP_US: f64 = 0.04;
/// Minimum trapezoidal shaping rise time in microseconds (`0.60 us`, `15` ticks).
pub const SHAPING_RISETIME_MIN_US: f64 = 0.60;
/// Maximum trapezoidal shaping rise time in microseconds (`2.00 us`, `50` ticks).
pub const SHAPING_RISETIME_MAX_US: f64 = 2.00;
/// Minimum trapezoidal shaping rise time in FPGA ticks (`15`).
pub const SHAPING_RISETIME_MIN_TICKS: u16 = 15;
/// Maximum trapezoidal shaping rise time in FPGA ticks (`50`).
pub const SHAPING_RISETIME_MAX_TICKS: u16 = 50;

/// Minimum trapezoidal shaping flat-top in microseconds (`0.04 us`, `1` tick).
pub const SHAPING_FLATTOP_MIN_US: f64 = 0.04;
/// Maximum trapezoidal shaping flat-top in microseconds (`2.00 us`, `50` ticks).
pub const SHAPING_FLATTOP_MAX_US: f64 = 2.00;
/// Minimum trapezoidal shaping flat-top in FPGA ticks (`1`).
pub const SHAPING_FLATTOP_MIN_TICKS: u16 = 1;
/// Maximum trapezoidal shaping flat-top in FPGA ticks (`50`).
pub const SHAPING_FLATTOP_MAX_TICKS: u16 = 50;

/// Fine gain multiplier per LSB for [`REG_FINE_GAIN_SET`] / [`REG_FINE_GAIN_ACT`] (`0x3106` / `0x3110`).
pub const FINE_GAIN_SCALE: f64 = 2.309_374_953_812_500_8e-7;
/// Minimum valid fine gain multiplier (`0.3333`).
pub const FINE_GAIN_MIN: f64 = 0.3333;
/// Maximum valid fine gain multiplier (`1.0000`).
pub const FINE_GAIN_MAX: f64 = 1.0;
/// Minimum raw 32-bit fine gain register value (`0x0016_0640` = `1_443_392`).
pub const FINE_GAIN_RAW_MIN: u32 = 0x0016_0640;
/// Maximum raw 32-bit fine gain register value (`0x0042_12C0` = `4_330_176`).
pub const FINE_GAIN_RAW_MAX: u32 = 0x0042_12C0;

/// Minimum signed 15-bit zero offset value (`-16384`).
pub const ZERO_OFFSET_MIN: i16 = -0x4000;
/// Maximum signed 15-bit zero offset value (`16383`).
pub const ZERO_OFFSET_MAX: i16 = 16_383;
/// Bitmask for the 15-bit two's-complement zero offset field (`0x7FFF`).
pub const ZERO_OFFSET_MASK: u16 = 0x7FFF;
/// Sign bit of the 15-bit two's-complement zero offset field (`0x4000`).
pub const ZERO_OFFSET_SIGN_BIT: u16 = 0x4000;

/// Hardware live/real time register tick duration (`10 ms`, i.e., `100 ticks/s`).
pub const ETHERNET_TICK_DURATION: Duration = Duration::from_millis(10);

/// Maximum 48-bit ROI integral preset value (`(1 << 48) - 1`).
pub const ROI_INTEGRAL_PRESET_MAX: u64 = 0x0000_FFFF_FFFF_FFFF;

/// Detector temperature ADC reference volts per count (`3.3 / 1024.0`).
pub const DET_TEMP_VOLTS_PER_COUNT: f64 = 3.3 / 1024.0;

// --- Typed register enums ---

/// Hardware gate / synchronization mode configured in [`REG_CONTROL`] (`0x3002`) and persisted
/// under flash key `"GATE_SETTING"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[repr(u8)]
pub enum EthernetGateMode {
    /// Gate `0`: `"0None"` (`0x1000`).
    None = 0,
    /// Gate `1`: `"1AcqCntrol"` (`0x1020`).
    AcqControl = 1,
    /// Gate `2`: `"2AcqTrigger"` (`0x1040`).
    AcqTrigger = 2,
    /// Gate `3`: `"3CoinGate"` (`0x1080`).
    CoincGate = 3,
    /// Gate `4`: `"4EventCounter"` (`0x1400`).
    EventCounter = 4,
    /// Gate `5`: `"5Routing"` (`0x1200`).
    Routing = 5,
    /// Gate `6`: `"6Sync"` (`0x0140`).
    Sync = 6,
    /// Gate `7`: `"7SyncMaster"` (`0xA140`).
    SyncMaster = 7,
}

impl EthernetGateMode {
    /// Computes the two-step `(pre_edge, final)` register writes to [`REG_CONTROL`] (`0x3002`).
    ///
    /// Preserves `current_ctrl & 0x401F`, ORs [`Self::control_bits`], and clears bit `6` (`0x0040`)
    /// on the first write so a rising edge occurs when bit `6` is set in the final value.
    #[must_use]
    pub const fn apply_to_control(self, current_ctrl: u16) -> (u16, u16) {
        let final_val = (current_ctrl & CTRL_GATE_PRESERVE_MASK) | self.control_bits();
        let pre_edge = final_val & !CTRL_GATE_EDGE_BIT;
        (pre_edge, final_val)
    }

    /// Returns the CONNECTIONS-32 `SHOW_GATE` ASCII label for this gate mode.
    #[must_use]
    pub const fn ascii_label(self) -> &'static str {
        match self {
            Self::None => "0None",
            Self::AcqControl => "1AcqCntrol",
            Self::AcqTrigger => "2AcqTrigger",
            Self::CoincGate => "3CoinGate",
            Self::EventCounter => "4EventCounter",
            Self::Routing => "5Routing",
            Self::Sync => "6Sync",
            Self::SyncMaster => "7SyncMaster",
        }
    }

    /// Returns the [`REG_CONTROL`] (`0x3002`) bit pattern OR'd for this gate mode.
    #[must_use]
    pub const fn control_bits(self) -> u16 {
        match self {
            Self::None => GATE_BITS_NONE,
            Self::AcqControl => GATE_BITS_ACQ_CONTROL,
            Self::AcqTrigger => GATE_BITS_ACQ_TRIGGER,
            Self::CoincGate => GATE_BITS_COINC_GATE,
            Self::EventCounter => GATE_BITS_EVENT_COUNTER,
            Self::Routing => GATE_BITS_ROUTING,
            Self::Sync => GATE_BITS_SYNC,
            Self::SyncMaster => GATE_BITS_SYNC_MASTER,
        }
    }

    /// Parses a numeric gate ID (`0..=7`) into an [`EthernetGateMode`].
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `id > 7`.
    pub fn from_id(id: u8) -> Result<Self> {
        match id {
            0 => Ok(Self::None),
            1 => Ok(Self::AcqControl),
            2 => Ok(Self::AcqTrigger),
            3 => Ok(Self::CoincGate),
            4 => Ok(Self::EventCounter),
            5 => Ok(Self::Routing),
            6 => Ok(Self::Sync),
            7 => Ok(Self::SyncMaster),
            other => Err(DigiBaseError::invalid_parameter(
                "gate_mode",
                format!("must be in 0..=7, got {other}"),
            )),
        }
    }

    /// Returns the numeric gate ID (`0..=7`).
    #[must_use]
    pub const fn id(self) -> u8 {
        self as u8
    }
}

/// `InSight` oscilloscope trigger source in [`REG_INSIGHT_CTRL`] (`0x3008` bits `0..1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[repr(u16)]
pub enum EthernetInsightTrigger {
    /// `0`: `"0RANDOM"`.
    Random = 0,
    /// `1`: `"1LLD"`.
    Lld = 1,
    /// `2`: `"2PKD"`.
    PeakDet = 2,
    /// `3`: `"3GATE"`.
    Gate = 3,
}

impl EthernetInsightTrigger {
    /// Returns the CONNECTIONS-32 `SHOW_TRIGGER_SAMPLE` ASCII label.
    #[must_use]
    pub const fn ascii_label(self) -> &'static str {
        match self {
            Self::Random => "0RANDOM",
            Self::Lld => "1LLD",
            Self::PeakDet => "2PKD",
            Self::Gate => "3GATE",
        }
    }

    /// Parses a trigger ID (`0..=3`) into an [`EthernetInsightTrigger`].
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `id > 3`.
    pub fn from_id(id: u16) -> Result<Self> {
        match id {
            0 => Ok(Self::Random),
            1 => Ok(Self::Lld),
            2 => Ok(Self::PeakDet),
            3 => Ok(Self::Gate),
            other => Err(DigiBaseError::invalid_parameter(
                "insight_trigger",
                format!("must be in 0..=3, got {other}"),
            )),
        }
    }

    /// Extracts the trigger source from a raw [`REG_INSIGHT_CTRL`] (`0x3008`) register value.
    #[must_use]
    pub const fn from_reg(reg: u16) -> Self {
        match reg & INSIGHT_TRIG_MASK {
            0 => Self::Random,
            1 => Self::Lld,
            2 => Self::PeakDet,
            _ => Self::Gate,
        }
    }

    /// Returns the raw 2-bit register encoding (`0..=3`).
    #[must_use]
    pub const fn id(self) -> u16 {
        self as u16
    }
}

/// `InSight` oscilloscope ROI marker selector in [`REG_INSIGHT_CTRL`] (`0x3008` bits `2..4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[repr(u16)]
pub enum EthernetInsightRoiSample {
    /// Code `0` (`0x00`), CONNECTIONS-32 mask `0x00` (`<none>`).
    None = 0,
    /// Code `1` (`0x04`), CONNECTIONS-32 mask `0x80` (`PeakDet`).
    PeakDet = 1,
    /// Code `2` (`0x08`), CONNECTIONS-32 mask `0x20` (`Busy`).
    Busy = 2,
    /// Code `3` (`0x0C`), CONNECTIONS-32 mask `0x08` (`BLR`).
    Blr = 3,
    /// Code `4` (`0x10`), CONNECTIONS-32 mask `0x02` (`PileUpReject`).
    PileUpReject = 4,
    /// Code `5` (`0x14`), CONNECTIONS-32 mask `0x04` (`NegBLDisc`).
    NegBlDisc = 5,
    /// Code `6` (`0x18`), CONNECTIONS-32 mask `0x10` (`PosBLDisc`).
    PosBlDisc = 6,
    /// Code `7` (`0x1C`), CONNECTIONS-32 mask `0x01` (`Gate`).
    Gate = 7,
}

impl EthernetInsightRoiSample {
    /// Parses a CONNECTIONS-32 `SET_ROI_SAMPLE` bitmask (`0x00`, `0x01`, `0x02`, `0x04`, `0x08`,
    /// `0x10`, `0x20`, `0x80`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `mask` is not a valid single-flag `digiBASE-E` ROI sample mask.
    pub fn from_mask(mask: u16) -> Result<Self> {
        match mask {
            0x00 => Ok(Self::None),
            0x80 => Ok(Self::PeakDet),
            0x20 => Ok(Self::Busy),
            0x08 => Ok(Self::Blr),
            0x02 => Ok(Self::PileUpReject),
            0x04 => Ok(Self::NegBlDisc),
            0x10 => Ok(Self::PosBlDisc),
            0x01 => Ok(Self::Gate),
            other => Err(DigiBaseError::invalid_parameter(
                "roi_sample_mask",
                format!("unsupported digiBASE-E ROI sample mask 0x{other:02X}"),
            )),
        }
    }

    /// Extracts the ROI sample selector from a raw [`REG_INSIGHT_CTRL`] (`0x3008`) register value.
    #[must_use]
    pub const fn from_reg(reg: u16) -> Self {
        match (reg & INSIGHT_ROI_SAMP_MASK) >> INSIGHT_ROI_SAMP_SHIFT {
            0 => Self::None,
            1 => Self::PeakDet,
            2 => Self::Busy,
            3 => Self::Blr,
            4 => Self::PileUpReject,
            5 => Self::NegBlDisc,
            6 => Self::PosBlDisc,
            _ => Self::Gate,
        }
    }

    /// Returns the CONNECTIONS-32 `SHOW_ROI_SAMPLE` bitmask.
    #[must_use]
    pub const fn mask(self) -> u16 {
        match self {
            Self::None => 0x00,
            Self::PeakDet => 0x80,
            Self::Busy => 0x20,
            Self::Blr => 0x08,
            Self::PileUpReject => 0x02,
            Self::NegBlDisc => 0x04,
            Self::PosBlDisc => 0x10,
            Self::Gate => 0x01,
        }
    }

    /// Returns the shifted bitfield value to OR into [`REG_INSIGHT_CTRL`] (`0x3008` bits `2..4`).
    #[must_use]
    pub const fn reg_bits(self) -> u16 {
        (self as u16) << INSIGHT_ROI_SAMP_SHIFT
    }
}

// --- Pure unit conversions & validators ---

fn f64_to_u64_saturating(val: f64) -> u64 {
    if val.is_nan() || val <= 0.0_f64 {
        return 0_u64;
    }
    let bits = val.to_bits();
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0_u64;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 64_u64 {
        return u64::MAX;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    }
}

fn f64_to_u16_saturating(val: f64) -> u16 {
    u16::try_from(f64_to_u64_saturating(val)).unwrap_or(u16::MAX)
}

fn f64_to_u32_saturating(val: f64) -> u32 {
    u32::try_from(f64_to_u64_saturating(val)).unwrap_or(u32::MAX)
}

fn f64_to_i32_saturating(val: f64) -> i32 {
    if val.is_nan() {
        return 0_i32;
    }
    if val >= 0.0_f64 {
        return i32::try_from(f64_to_u64_saturating(val)).unwrap_or(i32::MAX);
    }
    let mag = f64_to_u64_saturating(-val);
    if mag >= 0x8000_0000_u64 {
        i32::MIN
    } else {
        i32::try_from(mag).unwrap_or(0_i32).saturating_neg()
    }
}

/// Converts a requested Ethernet `digiBASE-E` HV target in `0.0..=1200.0` V to a 10-bit DAC
/// value (`0..=0x3FF`).
///
/// Uses the hardware DAC scaling formula:
/// `dac = min(trunc(volts * 0.8547008547008548), 0x3FF)`.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `volts` is non-finite or outside `0.0..=1200.0`.
pub fn hv_volts_to_dac(volts: f64) -> Result<(u16, RoundedOutcome<f64>)> {
    if !volts.is_finite() || !(HV_MIN_VOLTS..=HV_MAX_VOLTS).contains(&volts) {
        return Err(DigiBaseError::invalid_parameter(
            "hv_volts",
            format!("must be finite and in {HV_MIN_VOLTS}..={HV_MAX_VOLTS}, got {volts}"),
        ));
    }
    let dac = f64_to_u16_saturating((volts * HV_DAC_SCALE).trunc()).min(HV_DAC_MAX);
    let applied = hv_dac_to_volts(dac);
    let rounded = (applied - volts).abs() > 1e-6_f64;
    Ok((dac, RoundedOutcome::new(volts, applied, rounded)))
}

/// Converts a 10-bit `digiBASE-E` HV DAC value (`0..=0x3FF`) back into target volts
/// (`dac / 0.8547008547008548`, i.e., `dac * 1.17`).
#[must_use]
pub fn hv_dac_to_volts(dac: u16) -> f64 {
    f64::from(dac) / HV_DAC_SCALE
}

/// Converts the raw big-endian `u32` ADC count returned by `GetHV` (`0x0077`) into measured
/// high voltage in volts (`raw * 1.5444`).
#[must_use]
pub fn hv_actual_raw_to_volts(raw: u32) -> f64 {
    f64::from(raw) * HV_ACTUAL_SCALE
}

/// Converts a conversion-gain channel count (`256`, `512`, `1024`, `2048`, `4096`) into its
/// [`REG_CONV_GAIN`] (`0x3100`) shift code (`7`, `6`, `5`, `4`, `3`).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `channels` is not one of the five supported values.
pub fn conv_gain_channels_to_reg(channels: u16) -> Result<u16> {
    match channels {
        256 => Ok(CONV_GAIN_CODE_256),
        512 => Ok(CONV_GAIN_CODE_512),
        1024 => Ok(CONV_GAIN_CODE_1024),
        2048 => Ok(CONV_GAIN_CODE_2048),
        4096 => Ok(CONV_GAIN_CODE_4096),
        other => Err(DigiBaseError::invalid_parameter(
            "conversion_gain",
            format!("must be one of 256, 512, 1024, 2048, 4096; got {other}"),
        )),
    }
}

/// Decodes a [`REG_CONV_GAIN`] (`0x3100`) register value into channel count
/// (`0x8000 >> (reg & 7)` for valid codes `3..=7`).
///
/// # Errors
/// Returns [`DigiBaseError::Protocol`] if `reg & 7` is outside `3..=7`.
pub fn conv_gain_reg_to_channels(reg: u16) -> Result<u16> {
    let code = reg & CONV_GAIN_CODE_MASK;
    if (CONV_GAIN_CODE_4096..=CONV_GAIN_CODE_256).contains(&code) {
        Ok(0x8000_u16 >> code)
    } else {
        Err(DigiBaseError::Protocol(format!(
            "invalid conversion gain register code {code} (raw 0x{reg:04X})"
        )))
    }
}

/// Rescales an LLD or ULD discriminator channel across conversion-gain changes
/// (`(val << old_code) >> new_code`), clamped to `u16::MAX` so wide shifts never silently wrap.
#[must_use]
pub const fn rescale_discriminator_for_conv_gain(val: u16, old_code: u16, new_code: u16) -> u16 {
    let old_shift = (old_code & CONV_GAIN_CODE_MASK) as u32;
    let new_shift = (new_code & CONV_GAIN_CODE_MASK) as u32;
    let rescaled = ((val as u32) << old_shift) >> new_shift;
    if rescaled > 0xFFFF_u32 {
        u16::MAX
    } else {
        let [lo, hi, _, _] = rescaled.to_le_bytes();
        u16::from_le_bytes([lo, hi])
    }
}

/// Converts a trapezoidal shaping rise time in `0.60..=2.00` us into [`REG_SHAPING_RISETIME`]
/// (`0x0206`) ticks (`15..=50`, step `0.04 us`).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `us` is non-finite or outside `0.60..=2.00` us.
pub fn shaping_risetime_us_to_ticks(us: f64) -> Result<(u16, RoundedOutcome<f64>)> {
    if !us.is_finite()
        || us < SHAPING_RISETIME_MIN_US - 1e-9_f64
        || us > SHAPING_RISETIME_MAX_US + 1e-9_f64
    {
        return Err(DigiBaseError::invalid_parameter(
            "shaping_risetime_us",
            format!(
                "must be finite and in {SHAPING_RISETIME_MIN_US}..={SHAPING_RISETIME_MAX_US} us, got {us}"
            ),
        ));
    }
    let ticks = f64_to_u16_saturating((us / SHAPING_STEP_US).round())
        .clamp(SHAPING_RISETIME_MIN_TICKS, SHAPING_RISETIME_MAX_TICKS);
    let applied = shaping_ticks_to_us(ticks);
    let rounded = (applied - us).abs() > 1e-6_f64;
    Ok((ticks, RoundedOutcome::new(us, applied, rounded)))
}

/// Converts a trapezoidal shaping flat-top in `0.04..=2.00` us into delta ticks (`1..=50`,
/// step `0.04 us`) added to `TRSIZ` when writing [`REG_SHAPING_RISE_PLUS_FLAT`] (`0x0208`).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `us` is non-finite or outside `0.04..=2.00` us.
pub fn shaping_flattop_us_to_ticks(us: f64) -> Result<(u16, RoundedOutcome<f64>)> {
    if !us.is_finite()
        || us < SHAPING_FLATTOP_MIN_US - 1e-9_f64
        || us > SHAPING_FLATTOP_MAX_US + 1e-9_f64
    {
        return Err(DigiBaseError::invalid_parameter(
            "shaping_flattop_us",
            format!(
                "must be finite and in {SHAPING_FLATTOP_MIN_US}..={SHAPING_FLATTOP_MAX_US} us, got {us}"
            ),
        ));
    }
    let ticks = f64_to_u16_saturating((us / SHAPING_STEP_US).round())
        .clamp(SHAPING_FLATTOP_MIN_TICKS, SHAPING_FLATTOP_MAX_TICKS);
    let applied = shaping_ticks_to_us(ticks);
    let rounded = (applied - us).abs() > 1e-6_f64;
    Ok((ticks, RoundedOutcome::new(us, applied, rounded)))
}

/// Converts a shaping tick count into microseconds (`ticks * 0.04`).
#[must_use]
pub fn shaping_ticks_to_us(ticks: u16) -> f64 {
    f64::from(ticks) * SHAPING_STEP_US
}

/// Computes the trapezoidal flat-top duration in microseconds from `0x0206` (`TRSIZ`) and
/// `0x0208` (`TDSIZ`): `(TDSIZ - TRSIZ) * 0.04`.
#[must_use]
pub fn shaping_flattop_from_regs_us(rise_ticks: u16, rise_plus_flat_ticks: u16) -> f64 {
    shaping_ticks_to_us(rise_plus_flat_ticks.saturating_sub(rise_ticks))
}

/// Computes `VERIFY_SHAPING_RISETIME(us, delta_steps)`: shifts by `delta_steps * 0.04 us`,
/// clamps to `0.60..=2.00 us` (`15..=50` ticks), and quantizes to `0.04 us` steps.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `us` is non-finite.
pub fn verify_shaping_risetime(us: f64, delta_steps: i32) -> Result<f64> {
    if !us.is_finite() {
        return Err(DigiBaseError::invalid_parameter(
            "shaping_risetime_us",
            format!("must be finite, got {us}"),
        ));
    }
    let stepped = f64::from(delta_steps)
        .mul_add(SHAPING_STEP_US, us)
        .clamp(SHAPING_RISETIME_MIN_US, SHAPING_RISETIME_MAX_US);
    let ticks = f64_to_u16_saturating((stepped / SHAPING_STEP_US).round())
        .clamp(SHAPING_RISETIME_MIN_TICKS, SHAPING_RISETIME_MAX_TICKS);
    Ok(shaping_ticks_to_us(ticks))
}

/// Computes `VERIFY_SHAPING_FLATTOP(us, delta_steps)`: shifts by `delta_steps * 0.04 us`,
/// clamps to `0.04..=2.00 us` (`1..=50` ticks), and quantizes to `0.04 us` steps.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `us` is non-finite.
pub fn verify_shaping_flattop(us: f64, delta_steps: i32) -> Result<f64> {
    if !us.is_finite() {
        return Err(DigiBaseError::invalid_parameter(
            "shaping_flattop_us",
            format!("must be finite, got {us}"),
        ));
    }
    let stepped = f64::from(delta_steps)
        .mul_add(SHAPING_STEP_US, us)
        .clamp(SHAPING_FLATTOP_MIN_US, SHAPING_FLATTOP_MAX_US);
    let ticks = f64_to_u16_saturating((stepped / SHAPING_STEP_US).round())
        .clamp(SHAPING_FLATTOP_MIN_TICKS, SHAPING_FLATTOP_MAX_TICKS);
    Ok(shaping_ticks_to_us(ticks))
}

/// Converts a fine gain multiplier in `0.3333..=1.0` into the raw 32-bit [`REG_FINE_GAIN_SET`]
/// (`0x3106`) value (`0x0016_0640..=0x0042_12C0`).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `gain` is non-finite or outside `0.3333..=1.0`.
pub fn fine_gain_to_raw(gain: f64) -> Result<(u32, RoundedOutcome<f64>)> {
    if !gain.is_finite() || gain < FINE_GAIN_MIN - 1e-9_f64 || gain > FINE_GAIN_MAX + 1e-9_f64 {
        return Err(DigiBaseError::invalid_parameter(
            "fine_gain",
            format!("must be finite and in {FINE_GAIN_MIN}..={FINE_GAIN_MAX}, got {gain}"),
        ));
    }
    let raw_unclamped = f64_to_u32_saturating((gain / FINE_GAIN_SCALE).round());
    let clamped = !(FINE_GAIN_RAW_MIN..=FINE_GAIN_RAW_MAX).contains(&raw_unclamped);
    let raw = raw_unclamped.clamp(FINE_GAIN_RAW_MIN, FINE_GAIN_RAW_MAX);
    let applied = fine_gain_raw_to_f64(raw);
    let rounded = clamped || (applied - gain).abs() > FINE_GAIN_SCALE * 0.01_f64;
    Ok((raw, RoundedOutcome::new(gain, applied, rounded)))
}

/// Converts a raw 32-bit [`REG_FINE_GAIN_SET`] (`0x3106`) or [`REG_FINE_GAIN_ACT`] (`0x3110`)
/// register value into a floating-point fine gain multiplier (`raw * 2.3093749538125008e-7`).
#[must_use]
pub fn fine_gain_raw_to_f64(raw: u32) -> f64 {
    f64::from(raw) * FINE_GAIN_SCALE
}

/// Computes `SHOW_GAIN_ADJUSTMENT` percentage from target (`0x3106`) and actual (`0x3110`) raw
/// fine gain registers: `round(((actual - target) * 100.0) / target)`.
#[must_use]
pub fn fine_gain_adjustment_percent(target_raw: u32, actual_raw: u32) -> i32 {
    if target_raw == 0 {
        return 0;
    }
    let target = f64::from(target_raw);
    let actual = f64::from(actual_raw);
    f64_to_i32_saturating((((actual - target) * 100.0_f64) / target).round())
}

/// Encodes a signed zero offset in `-16384..=16383` into the 15-bit two's-complement value for
/// [`REG_ZERO_OFFSET_SET`] (`0x3102`).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `offset` is outside `-16384..=16383`.
pub fn zero_offset_i16_to_raw(offset: i16) -> Result<u16> {
    if !(ZERO_OFFSET_MIN..=ZERO_OFFSET_MAX).contains(&offset) {
        return Err(DigiBaseError::invalid_parameter(
            "zero_offset",
            format!("must be in {ZERO_OFFSET_MIN}..={ZERO_OFFSET_MAX}, got {offset}"),
        ));
    }
    Ok(u16::from_le_bytes(offset.to_le_bytes()) & ZERO_OFFSET_MASK)
}

/// Sign-extends a 15-bit two's-complement zero offset read from [`REG_ZERO_OFFSET_ACT`]
/// (`0x310C`) or [`REG_ZERO_OFFSET_SET`] (`0x3102`) into `-16384..=16383`.
#[must_use]
pub const fn zero_offset_raw_to_i16(raw: u16) -> i16 {
    let masked = raw & ZERO_OFFSET_MASK;
    if (masked & ZERO_OFFSET_SIGN_BIT) != 0 {
        i16::from_le_bytes((masked | 0x8000).to_le_bytes())
    } else {
        i16::from_le_bytes(masked.to_le_bytes())
    }
}

/// Validates an LLD or ULD discriminator channel against the active `conv_gain` (`0..conv_gain`).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `conv_gain == 0` or `channel >= conv_gain`.
pub fn validate_discriminator_channel(
    name: &'static str,
    channel: u16,
    conv_gain: u16,
) -> Result<u16> {
    if conv_gain == 0 || channel >= conv_gain {
        return Err(DigiBaseError::invalid_parameter(
            name,
            format!("must be < conversion gain ({conv_gain}), got {channel}"),
        ));
    }
    Ok(channel)
}

/// Converts a hardware 10 ms tick counter (`0x3202`, `0x3206`, `0x3218`, `0x321C`, `0x3224`,
/// `0x3228`, or `0x0093`) into a [`Duration`].
#[must_use]
pub const fn ticks_10ms_to_duration(ticks: u32) -> Duration {
    Duration::from_millis((ticks as u64) * 10)
}

/// Quantizes a [`Duration`] to the nearest 10 ms hardware tick (`u32`) for Ethernet `digiBASE-E`
/// preset and counter registers.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if the quantized tick count exceeds `u32::MAX`.
pub fn duration_to_ticks_10ms(duration: Duration) -> Result<(u32, RoundedOutcome<Duration>)> {
    let nanos = duration.as_nanos();
    let ticks_u128 = nanos.saturating_add(5_000_000) / 10_000_000;
    let ticks = u32::try_from(ticks_u128).map_err(|err| {
        DigiBaseError::invalid_parameter(
            "duration",
            format!("duration {duration:?} exceeds maximum 10 ms u32 tick count: {err}"),
        )
    })?;
    let applied = ticks_10ms_to_duration(ticks);
    let rounded = applied != duration;
    Ok((ticks, RoundedOutcome::new(duration, applied, rounded)))
}

/// Converts CONNECTIONS-32 20 ms ticks into hardware 10 ms ticks (`ticks_20ms * 2`).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if multiplying by `2` overflows `u32`.
pub fn ticks_20ms_to_ticks_10ms(ticks_20ms: u32) -> Result<u32> {
    ticks_20ms.checked_mul(2).ok_or_else(|| {
        DigiBaseError::invalid_parameter(
            "ticks_20ms",
            format!("20 ms tick count {ticks_20ms} overflows 10 ms u32 register"),
        )
    })
}

/// Converts hardware 10 ms ticks into CONNECTIONS-32 20 ms ticks (`ticks_10ms >> 1`).
#[must_use]
pub const fn ticks_10ms_to_ticks_20ms(ticks_10ms: u32) -> u32 {
    ticks_10ms >> 1
}

/// Splits a 48-bit ROI integral preset (`0..=(1<<48)-1`) into `(lo, mid, hi)` 16-bit register
/// words for `0x3212`, `0x3214`, and `0x3216`.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `preset > ROI_INTEGRAL_PRESET_MAX`.
pub fn roi_integral_preset_to_regs(preset: u64) -> Result<(u16, u16, u16)> {
    if preset > ROI_INTEGRAL_PRESET_MAX {
        return Err(DigiBaseError::invalid_parameter(
            "roi_integral_preset",
            format!("must fit in 48 bits (<= 0x{ROI_INTEGRAL_PRESET_MAX:X}), got 0x{preset:X}"),
        ));
    }
    let lo = (preset & 0xFFFF) as u16;
    let mid = ((preset >> 16_u32) & 0xFFFF) as u16;
    let hi = ((preset >> 32_u32) & 0xFFFF) as u16;
    Ok((lo, mid, hi))
}

/// Reassembles a 48-bit ROI integral preset from `(lo, mid, hi)` registers (`0x3212..=0x3216`).
#[must_use]
pub const fn roi_integral_regs_to_u64(lo: u16, mid: u16, hi: u16) -> u64 {
    (lo as u64) | ((mid as u64) << 16) | ((hi as u64) << 32)
}

/// Expands a stabilizer `(center, width)` specification into `(min, mid, max)` channel bounds
/// within `0..conv_gain`, forcing odd width (`half = (width | 1) / 2`).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `conv_gain == 0`, `width == 0`, `center >= conv_gain`,
/// or the expanded `[min, max]` window leaves `0..conv_gain`.
pub fn stabilizer_window_to_bounds(
    center: u16,
    width: u16,
    conv_gain: u16,
) -> Result<(u16, u16, u16)> {
    if conv_gain == 0 {
        return Err(DigiBaseError::invalid_parameter(
            "conv_gain",
            "conversion gain must be > 0",
        ));
    }
    if width == 0 {
        return Err(DigiBaseError::invalid_parameter(
            "stabilizer_width",
            "width must be >= 1 channel",
        ));
    }
    if center >= conv_gain {
        return Err(DigiBaseError::invalid_parameter(
            "stabilizer_center",
            format!("center ({center}) must be < conversion gain ({conv_gain})"),
        ));
    }
    let odd_width = width | 1;
    let half = odd_width / 2;
    let min = center.checked_sub(half).ok_or_else(|| {
        DigiBaseError::invalid_parameter(
            "stabilizer_window",
            format!("center ({center}) - half ({half}) underflows channel 0"),
        )
    })?;
    let max = center.checked_add(half).ok_or_else(|| {
        DigiBaseError::invalid_parameter(
            "stabilizer_window",
            format!("center ({center}) + half ({half}) overflows u16"),
        )
    })?;
    if max >= conv_gain {
        return Err(DigiBaseError::invalid_parameter(
            "stabilizer_window",
            format!("upper bound ({max}) must be < conversion gain ({conv_gain})"),
        ));
    }
    Ok((min, center, max))
}

/// Validates explicit `(min, mid, max)` stabilizer bounds within `0..conv_gain`.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `conv_gain == 0`, `min > mid`, `mid > max`, or
/// `max >= conv_gain`.
pub fn validate_stabilizer_bounds(
    name: &'static str,
    min: u16,
    mid: u16,
    max: u16,
    conv_gain: u16,
) -> Result<()> {
    if conv_gain == 0 || max >= conv_gain || min > mid || mid > max {
        return Err(DigiBaseError::invalid_parameter(
            name,
            format!(
                "invalid stabilizer bounds min={min}, mid={mid}, max={max} for conv_gain={conv_gain}"
            ),
        ));
    }
    Ok(())
}

/// Computes stabilizer window width (`max - min + 1`, or `0` when all bounds are zero/unset).
#[must_use]
pub const fn stabilizer_width_from_bounds(min: u16, max: u16) -> u16 {
    if min == 0 && max == 0 {
        0
    } else if max >= min {
        max.saturating_sub(min).saturating_add(1)
    } else {
        0
    }
}

/// Converts a raw big-endian `u32` ADC count from `GetDetTemperature` (`0x00FC`) into degrees
/// Celsius using the detector thermistor cubic calibration polynomial:
///
/// ```text
/// v = raw * (3.3 / 1024.0)
/// temp_C = (53.421 - 10.73 * v) * v * v - 112.16 * v + 85.66
/// ```
#[must_use]
pub fn detector_temp_raw_to_celsius(raw: u32) -> f64 {
    let volts = f64::from(raw) * DET_TEMP_VOLTS_PER_COUNT;
    let coeff = 10.73_f64.mul_add(-volts, 53.421_f64);
    (coeff * volts).mul_add(volts, 112.16_f64.mul_add(-volts, 85.66_f64))
}

/// Converts a raw little-endian `u16` temperature sensor reading from `GetPCBTemp` (`0x01F4`)
/// into degrees Celsius using the signed fixed-point shift:
///
/// `(((raw_le << 1) as i16) >> 6) as f64 * 0.25`.
#[must_use]
pub fn pcb_temp_raw_to_celsius(raw_le: u16) -> f64 {
    let signed = i16::from_le_bytes((raw_le << 1_u32).to_le_bytes()) >> 6_i32;
    f64::from(signed) * 0.25_f64
}

/// Extracts the digital input pin state (`SHOW_INPUT`) from [`REG_STATUS`] (`0x3000` bit `5`).
#[must_use]
pub const fn digital_input_from_status(status_reg: u16) -> bool {
    (status_reg & STATUS_DIGITAL_INPUT) != 0
}

/// Extracts the digital output pin state (`SHOW_OUTPUT`) from [`REG_CONTROL`] (`0x3002` bit `14`).
#[must_use]
pub const fn digital_output_from_control(ctrl_reg: u16) -> bool {
    (ctrl_reg & CTRL_DIGITAL_OUTPUT) != 0
}

/// Returns `ctrl_reg` with [`CTRL_DIGITAL_OUTPUT`] (`0x4000`) set when `high` is `true` or
/// cleared when `high` is `false`.
#[must_use]
pub const fn with_digital_output(ctrl_reg: u16, high: bool) -> u16 {
    if high {
        ctrl_reg | CTRL_DIGITAL_OUTPUT
    } else {
        ctrl_reg & !CTRL_DIGITAL_OUTPUT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hv_target_dac_and_actual_volts_match_protocol_formulas() {
        // 0 V -> DAC 0 (exact)
        let (dac0, out0) = hv_volts_to_dac(0.0).unwrap();
        assert_eq!(dac0, 0);
        assert!(!out0.is_rounded());
        assert_eq!(out0.applied, 0.0_f64);

        // 1170 V -> 1170 * (1000/1170) = 1000 (exact)
        let (dac1170, out1170) = hv_volts_to_dac(1170.0).unwrap();
        assert_eq!(dac1170, 1000);
        assert!(!out1170.is_rounded());
        assert!((out1170.applied - 1170.0).abs() < 1e-9_f64);

        // 500 V -> trunc(500 * 0.8547008547008548) = 427 -> 427 * 1.17 = 499.59 V (rounded)
        let (dac500, out500) = hv_volts_to_dac(500.0).unwrap();
        assert_eq!(dac500, 427);
        assert!(out500.is_rounded());
        assert!((out500.applied - 499.59).abs() < 1e-6_f64);

        // 1200 V -> trunc(1025.641...) clamped to 0x3FF (1023)
        let (dac1200, out1200) = hv_volts_to_dac(1200.0).unwrap();
        assert_eq!(dac1200, 0x03FF);
        assert!(out1200.is_rounded());
        assert!((out1200.applied - 1196.91).abs() < 1e-6_f64);
    }

    #[test]
    fn hv_rejects_out_of_range_and_scales_actual_volts() {
        assert!(matches!(
            hv_volts_to_dac(-0.1),
            Err(DigiBaseError::InvalidParameter {
                name: "hv_volts",
                ..
            })
        ));
        assert!(matches!(
            hv_volts_to_dac(1200.01),
            Err(DigiBaseError::InvalidParameter {
                name: "hv_volts",
                ..
            })
        ));
        drop(hv_volts_to_dac(f64::NAN).unwrap_err());
        drop(hv_volts_to_dac(f64::INFINITY).unwrap_err());

        // GetHV (0x0077) actual volts: raw * 1.5444.
        assert!((hv_actual_raw_to_volts(0) - 0.0).abs() < 1e-12_f64);
        assert!((hv_actual_raw_to_volts(400) - 617.76).abs() < 1e-9_f64);
        assert!((hv_actual_raw_to_volts(500) - 772.20).abs() < 1e-9_f64);
    }

    #[test]
    fn conv_gain_codes_and_discriminator_rescaling_match_spec() {
        for (ch, code) in [(256, 7), (512, 6), (1024, 5), (2048, 4), (4096, 3)] {
            assert_eq!(conv_gain_channels_to_reg(ch).unwrap(), code);
            assert_eq!(conv_gain_reg_to_channels(code).unwrap(), ch);
            // Upper bits outside & 7 are masked off.
            assert_eq!(conv_gain_reg_to_channels(code | 0xFF00).unwrap(), ch);
        }

        drop(conv_gain_channels_to_reg(128).unwrap_err());
        drop(conv_gain_channels_to_reg(8192).unwrap_err());
        assert!(matches!(
            conv_gain_reg_to_channels(2),
            Err(DigiBaseError::Protocol(_))
        ));
        assert!(matches!(
            conv_gain_reg_to_channels(0),
            Err(DigiBaseError::Protocol(_))
        ));

        // Rescale LLD/ULD from 2048 (code 4) to 1024 (code 5): halves channel.
        assert_eq!(rescale_discriminator_for_conv_gain(200, 4, 5), 100);
        // Rescale from 1024 (code 5) to 4096 (code 3): quadruples channel.
        assert_eq!(rescale_discriminator_for_conv_gain(200, 5, 3), 800);
        // Wide shift saturates cleanly at u16::MAX instead of wrapping.
        assert_eq!(rescale_discriminator_for_conv_gain(0x8000, 7, 3), u16::MAX);
    }

    #[test]
    fn shaping_risetime_matches_40ns_steps() {
        // Rise time 0.60..=2.00 us -> 15..=50 ticks.
        let (t_min, o_min) = shaping_risetime_us_to_ticks(0.60).unwrap();
        assert_eq!(t_min, 15);
        assert!(!o_min.is_rounded());
        assert!((o_min.applied - 0.60).abs() < 1e-9_f64);

        let (t_def, o_def) = shaping_risetime_us_to_ticks(1.00).unwrap();
        assert_eq!(t_def, 25);
        assert!(!o_def.is_rounded());

        let (t_max, o_max) = shaping_risetime_us_to_ticks(2.00).unwrap();
        assert_eq!(t_max, 50);
        assert!(!o_max.is_rounded());

        // Quantization in range: 1.01 -> 1.00 (25 ticks, rounded).
        let (t_q, o_q) = shaping_risetime_us_to_ticks(1.01).unwrap();
        assert_eq!(t_q, 25);
        assert!(o_q.is_rounded());
        assert!((o_q.applied - 1.00).abs() < 1e-9_f64);

        drop(shaping_risetime_us_to_ticks(0.59).unwrap_err());
        drop(shaping_risetime_us_to_ticks(2.01).unwrap_err());
        drop(shaping_risetime_us_to_ticks(f64::NAN).unwrap_err());
    }

    #[test]
    fn shaping_flattop_and_verify_match_40ns_steps() {
        // Flat top 0.04..=2.00 us -> 1..=50 ticks.
        let (f_min, fo_min) = shaping_flattop_us_to_ticks(0.04).unwrap();
        assert_eq!(f_min, 1);
        assert!(!fo_min.is_rounded());

        let (f_def, fo_def) = shaping_flattop_us_to_ticks(0.60).unwrap();
        assert_eq!(f_def, 15);
        assert!(!fo_def.is_rounded());
        assert!((shaping_flattop_from_regs_us(25, 40) - 0.60).abs() < 1e-9_f64);

        let (f_q, fo_q) = shaping_flattop_us_to_ticks(0.62).unwrap();
        assert_eq!(f_q, 16); // 0.62 / 0.04 = 15.5 -> rounds to 16 (0.64 us)
        assert!(fo_q.is_rounded());

        drop(shaping_flattop_us_to_ticks(0.0).unwrap_err());
        drop(shaping_flattop_us_to_ticks(2.05).unwrap_err());

        // VERIFY_SHAPING_RISETIME / FLATTOP stepping & clamping.
        assert!((verify_shaping_risetime(1.00, 1).unwrap() - 1.04).abs() < 1e-9_f64);
        assert!((verify_shaping_risetime(2.00, 5).unwrap() - 2.00).abs() < 1e-9_f64);
        assert!((verify_shaping_risetime(0.60, -3).unwrap() - 0.60).abs() < 1e-9_f64);
        drop(verify_shaping_risetime(f64::NEG_INFINITY, 0).unwrap_err());

        assert!((verify_shaping_flattop(0.60, -1).unwrap() - 0.56).abs() < 1e-9_f64);
        assert!((verify_shaping_flattop(0.04, -2).unwrap() - 0.04).abs() < 1e-9_f64);
        assert!((verify_shaping_flattop(2.00, 2).unwrap() - 2.00).abs() < 1e-9_f64);
        drop(verify_shaping_flattop(f64::NAN, 0).unwrap_err());
    }

    #[test]
    fn fine_gain_matches_protocol_constants() {
        // Default 1.0 -> 0x0042_12C0 (4_330_176).
        let (raw1, out1) = fine_gain_to_raw(1.0).unwrap();
        assert_eq!(raw1, FINE_GAIN_RAW_MAX);
        assert!(!out1.is_rounded());
        assert!((fine_gain_raw_to_f64(0x0042_12C0) - 1.0).abs() < 1e-12_f64);

        // Lower bound 0.3333 clamps to 0x0016_0640 (1_443_392 = 0.3333333...) and marks rounded.
        let (raw_min, out_min) = fine_gain_to_raw(0.3333).unwrap();
        assert_eq!(raw_min, FINE_GAIN_RAW_MIN);
        assert!(out_min.is_rounded());
        assert!((out_min.applied - (1.0 / 3.0)).abs() < 1e-7_f64);

        // Midpoint 0.5 -> 2_165_088 (0x0021_0960).
        let (raw_half, out_half) = fine_gain_to_raw(0.5).unwrap();
        assert_eq!(raw_half, 0x0021_0960);
        assert!(!out_half.is_rounded());

        // Out-of-range rejected.
        drop(fine_gain_to_raw(0.33).unwrap_err());
        drop(fine_gain_to_raw(1.01).unwrap_err());
        drop(fine_gain_to_raw(f64::NAN).unwrap_err());

        // Gain adjustment percent.
        assert_eq!(
            fine_gain_adjustment_percent(0x0042_12C0, 0x0042_12C0),
            0_i32
        );
        assert_eq!(fine_gain_adjustment_percent(1000, 1050), 5_i32);
        assert_eq!(fine_gain_adjustment_percent(1000, 920), -8_i32);
        assert_eq!(fine_gain_adjustment_percent(0, 100), 0_i32);
        assert_eq!(REG_FINE_GAIN_SET_HI, REG_FINE_GAIN_SET + 2);
    }

    #[test]
    fn zero_offset_15bit_round_trips_and_validates() {
        // Zero offset 15-bit signed (-16384..=16383).
        assert_eq!(zero_offset_i16_to_raw(0).unwrap(), 0x0000);
        assert_eq!(zero_offset_i16_to_raw(16_383).unwrap(), 0x3FFF);
        assert_eq!(zero_offset_i16_to_raw(-1).unwrap(), 0x7FFF);
        assert_eq!(zero_offset_i16_to_raw(-0x4000).unwrap(), 0x4000);
        drop(zero_offset_i16_to_raw(0x4000).unwrap_err());
        drop(zero_offset_i16_to_raw(-0x4001).unwrap_err());

        assert_eq!(zero_offset_raw_to_i16(0x0000), 0);
        assert_eq!(zero_offset_raw_to_i16(0x3FFF), 16_383);
        assert_eq!(zero_offset_raw_to_i16(0x7FFF), -1);
        assert_eq!(zero_offset_raw_to_i16(0x4000), -0x4000);
        assert_eq!(zero_offset_raw_to_i16(0xFFFF), -1); // Bit 15 masked off
    }

    #[test]
    fn discriminator_and_tick_helpers_validate_and_convert() {
        // Discriminators.
        assert_eq!(validate_discriminator_channel("lld", 20, 2048).unwrap(), 20);
        assert_eq!(
            validate_discriminator_channel("uld", 2047, 2048).unwrap(),
            2047
        );
        drop(validate_discriminator_channel("uld", 2048, 2048).unwrap_err());
        drop(validate_discriminator_channel("lld", 0, 0).unwrap_err());

        // 10 ms / 20 ms ticks.
        assert_eq!(ticks_10ms_to_duration(1), ETHERNET_TICK_DURATION);
        assert_eq!(ticks_10ms_to_duration(150), Duration::from_millis(1500));
        let (ticks, out) = duration_to_ticks_10ms(Duration::from_millis(250)).unwrap();
        assert_eq!(ticks, 25);
        assert!(!out.is_rounded());
        assert_eq!(out.applied, Duration::from_millis(250));

        let (ticks_r, out_r) = duration_to_ticks_10ms(Duration::from_millis(256)).unwrap();
        assert_eq!(ticks_r, 26);
        assert!(out_r.is_rounded());
        assert_eq!(out_r.applied, Duration::from_millis(260));

        assert_eq!(ticks_20ms_to_ticks_10ms(50).unwrap(), 100);
        drop(ticks_20ms_to_ticks_10ms(u32::MAX).unwrap_err());
        assert_eq!(ticks_10ms_to_ticks_20ms(101), 50);
    }

    #[test]
    fn roi_preset_and_stabilizer_helpers_validate_and_convert() {
        // 48-bit ROI integral preset.
        let val = 0x0000_1234_5678_9ABC_u64;
        let (lo, mid, hi) = roi_integral_preset_to_regs(val).unwrap();
        assert_eq!((lo, mid, hi), (0x9ABC, 0x5678, 0x1234));
        assert_eq!(roi_integral_regs_to_u64(lo, mid, hi), val);
        drop(roi_integral_preset_to_regs(ROI_INTEGRAL_PRESET_MAX + 1).unwrap_err());

        // Stabilizer windows.
        assert_eq!(
            stabilizer_window_to_bounds(500, 11, 2048).unwrap(),
            (495, 500, 505)
        );
        // Even width 10 -> odd 11 -> half = 5.
        assert_eq!(
            stabilizer_window_to_bounds(500, 10, 2048).unwrap(),
            (495, 500, 505)
        );
        assert_eq!(stabilizer_width_from_bounds(495, 505), 11);
        assert_eq!(stabilizer_width_from_bounds(0, 0), 0);
        drop(stabilizer_window_to_bounds(2, 11, 2048).unwrap_err());
        drop(stabilizer_window_to_bounds(2045, 11, 2048).unwrap_err());
        drop(stabilizer_window_to_bounds(100, 0, 2048).unwrap_err());
        validate_stabilizer_bounds("gain", 10, 20, 30, 256).unwrap();
        drop(validate_stabilizer_bounds("gain", 30, 20, 10, 256).unwrap_err());
        drop(validate_stabilizer_bounds("gain", 10, 20, 256, 256).unwrap_err());
    }

    #[test]
    fn detector_and_pcb_temperature_equations_match_golden_vectors() {
        // Detector temp cubic polynomial:
        // raw = 0 -> v = 0.0 -> 85.66 C
        assert!((detector_temp_raw_to_celsius(0) - 85.66).abs() < 1e-12_f64);

        // raw = 512 -> v = 1.65 V:
        // (53.421 - 10.73 * 1.65) * 1.65^2 - 112.16 * 1.65 + 85.66
        // = (53.421 - 17.7045) * 2.7225 - 185.064 + 85.66
        // = 35.7165 * 2.7225 - 99.404 = 97.23817125 - 99.404 = -2.16582875 C
        assert!((detector_temp_raw_to_celsius(512) - (-2.165_828_75)).abs() < 1e-9_f64);

        // raw = 256 -> v = 0.825 V:
        // (53.421 - 10.73 * 0.825) * 0.680625 - 112.16 * 0.825 + 85.66
        // = 44.56875 * 0.680625 - 92.532 + 85.66 = 30.33460546875 - 6.872 = 23.46260546875 C
        assert!((detector_temp_raw_to_celsius(256) - 23.462_605_468_75).abs() < 1e-9_f64);

        // PCB temp signed shift: (((raw_le << 1) as i16) >> 6) * 0.25.
        assert!((pcb_temp_raw_to_celsius(0x0000) - 0.0).abs() < 1e-12_f64);
        assert!((pcb_temp_raw_to_celsius(0x0C80) - 25.0).abs() < 1e-12_f64);
        assert!((pcb_temp_raw_to_celsius(0x0CA0) - 25.25).abs() < 1e-12_f64);
        assert!((pcb_temp_raw_to_celsius(0x7FE0) - (-0.25)).abs() < 1e-12_f64);
        assert!((pcb_temp_raw_to_celsius(0x7FC0) - (-0.5)).abs() < 1e-12_f64);
        assert!((pcb_temp_raw_to_celsius(0x4000) - (-128.0)).abs() < 1e-12_f64);
        assert!((pcb_temp_raw_to_celsius(0x3FE0) - 127.75).abs() < 1e-12_f64);
    }

    #[test]
    fn gate_mode_bit_mappings_match_spec() {
        let expected_gates = [
            (0, EthernetGateMode::None, 0x1000, "0None"),
            (1, EthernetGateMode::AcqControl, 0x1020, "1AcqCntrol"),
            (2, EthernetGateMode::AcqTrigger, 0x1040, "2AcqTrigger"),
            (3, EthernetGateMode::CoincGate, 0x1080, "3CoinGate"),
            (4, EthernetGateMode::EventCounter, 0x1400, "4EventCounter"),
            (5, EthernetGateMode::Routing, 0x1200, "5Routing"),
            (6, EthernetGateMode::Sync, 0x0140, "6Sync"),
            (7, EthernetGateMode::SyncMaster, 0xA140, "7SyncMaster"),
        ];
        for (id, mode, bits, label) in expected_gates {
            assert_eq!(EthernetGateMode::from_id(id).unwrap(), mode);
            assert_eq!(mode.id(), id);
            assert_eq!(mode.control_bits(), bits);
            assert_eq!(mode.ascii_label(), label);
        }
        drop(EthernetGateMode::from_id(8).unwrap_err());

        // SetGate preserves 0x401F and edge-triggers bit 6 (0x0040) when set.
        let (pre, final_val) = EthernetGateMode::SyncMaster.apply_to_control(0x5019);
        // 0x5019 & 0x401F = 0x4019; | 0xA140 = 0xE159; pre = 0xE159 & !0x0040 = 0xE119
        assert_eq!(pre, 0xE119);
        assert_eq!(final_val, 0xE159);
    }

    #[test]
    fn insight_and_dio_bit_mappings_match_spec() {
        // InSight triggers.
        for (id, trig, label) in [
            (0, EthernetInsightTrigger::Random, "0RANDOM"),
            (1, EthernetInsightTrigger::Lld, "1LLD"),
            (2, EthernetInsightTrigger::PeakDet, "2PKD"),
            (3, EthernetInsightTrigger::Gate, "3GATE"),
        ] {
            assert_eq!(EthernetInsightTrigger::from_id(id).unwrap(), trig);
            assert_eq!(EthernetInsightTrigger::from_reg(0x00F0 | id), trig);
            assert_eq!(trig.ascii_label(), label);
        }
        drop(EthernetInsightTrigger::from_id(4).unwrap_err());

        // InSight ROI sample masks <-> 0x3008 bits [4:2].
        for (mask, sample, reg_bits) in [
            (0x00, EthernetInsightRoiSample::None, 0x00),
            (0x80, EthernetInsightRoiSample::PeakDet, 0x04),
            (0x20, EthernetInsightRoiSample::Busy, 0x08),
            (0x08, EthernetInsightRoiSample::Blr, 0x0C),
            (0x02, EthernetInsightRoiSample::PileUpReject, 0x10),
            (0x04, EthernetInsightRoiSample::NegBlDisc, 0x14),
            (0x10, EthernetInsightRoiSample::PosBlDisc, 0x18),
            (0x01, EthernetInsightRoiSample::Gate, 0x1C),
        ] {
            assert_eq!(EthernetInsightRoiSample::from_mask(mask).unwrap(), sample);
            assert_eq!(sample.reg_bits(), reg_bits);
            assert_eq!(sample.mask(), mask);
            assert_eq!(
                EthernetInsightRoiSample::from_reg(0x00E3 | reg_bits),
                sample
            );
        }
        drop(EthernetInsightRoiSample::from_mask(0x40).unwrap_err());

        // Digital I/O.
        assert!(!digital_input_from_status(0x0000));
        assert!(digital_input_from_status(STATUS_DIGITAL_INPUT));
        assert!(!digital_output_from_control(0x1000));
        assert!(digital_output_from_control(with_digital_output(
            0x1000, true
        )));
        assert_eq!(with_digital_output(0x5001, false), 0x1001);
    }

    #[test]
    fn diagnostic_bitmask_constants_match_spec() {
        assert_eq!(CTRL_0000_TEST_MODE, 0x0008);
        assert_eq!(INSIGHT_TEST_MASK, 0x0060);
        assert_eq!(INSIGHT_TEST_SHIFT, 5);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_ethernet_register_enums() {
        let gate = EthernetGateMode::SyncMaster;
        assert_eq!(
            serde_json::from_str::<EthernetGateMode>(&serde_json::to_string(&gate).unwrap())
                .unwrap(),
            gate
        );

        let trig = EthernetInsightTrigger::PeakDet;
        assert_eq!(
            serde_json::from_str::<EthernetInsightTrigger>(&serde_json::to_string(&trig).unwrap())
                .unwrap(),
            trig
        );

        let roi = EthernetInsightRoiSample::PileUpReject;
        assert_eq!(
            serde_json::from_str::<EthernetInsightRoiSample>(&serde_json::to_string(&roi).unwrap())
                .unwrap(),
            roi
        );
    }
}

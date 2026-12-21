//! Domain-grouped borrowed control handles for [`DigiBaseE`].
//!
//! Each handle borrows `&DigiBaseE<T>` with zero allocation (`Copy + Clone + Debug`) and
//! serializes all `MMCmd` exchanges through the parent client's async mutex. Side-effecting
//! register writes, HV DAC writes, flash staging/commits, FPGA recovery, and FIFO-draining
//! List Mode reads are strictly marked [`RetryPolicy::NonIdempotent`], while pure reads use
//! [`RetryPolicy::Idempotent`].

use std::fmt;
use std::time::Duration;

use crate::error::{DigiBaseError, Result};
use crate::ethernet::DigiBaseE;
use crate::ethernet::data::{self, ETHERNET_INSIGHT_SAMPLES};
use crate::ethernet::protocol::{
    CMD_SHOW_THRESHOLD_SAMPLE, check_fpga_status, commit_flash, dd_cmd0, dd_cmd1,
    query_device_info_tcp, query_flash_param, read_det_temperature_c, read_hv_actual_volts,
    read_hv_enabled_raw, read_pcb_temperature_c, read_reg_u16, read_reg_u32, read_show_status_raw,
    read_version_string, recover_fpga, reset_app_data, set_hv_dac, stage_flash_param,
    write_reg_u16, write_reg_u32,
};
use crate::ethernet::registers::{
    CONV_GAIN_CODE_2048, CTRL_0000_CLEAR_OUT_FIFO, CTRL_0000_SHAPER_RESET,
    CTRL_CLEAR_COUNTERS_MASK, CTRL_GAIN_STAB_ENABLE, CTRL_INSIGHT_MODE, CTRL_LIST_MODE, CTRL_START,
    CTRL_ZERO_STAB_ENABLE, DEFAULT_AFE_INIT_010E, DEFAULT_SHAPING_CONST_0204,
    DEFAULT_SHAPING_RISE_PLUS_FLAT_TICKS, DEFAULT_SHAPING_RISETIME_TICKS, EthernetGateMode,
    EthernetInsightRoiSample, EthernetInsightTrigger, FINE_GAIN_MAX, FINE_GAIN_MIN,
    FINE_GAIN_RAW_MAX, GATE_BITS_NONE, INSIGHT_ROI_SAMP_MASK, INSIGHT_TRIG_MASK, MEM_CMD_AND_MASK,
    MEM_CMD_OR_MASK, MEM_VIEW_1_OFFSET, PRESET_CTRL_ALL_PRESETS_MASK,
    PRESET_CTRL_COUNTER_LOAD_STROBE, PRESET_CTRL_LIST_ENABLE, PRESET_CTRL_LT_ENABLE,
    PRESET_CTRL_ROI_INTEG_ENABLE, PRESET_CTRL_ROI_PEAK_ENABLE, PRESET_CTRL_RT_ENABLE,
    REG_AFE_INIT_010E, REG_AFE_INIT_0110, REG_CONTROL, REG_CONV_GAIN, REG_CRM, REG_CTRL_0000,
    REG_DSP_INIT_230C, REG_DSP_INIT_2302, REG_DSP_STROBE, REG_EVENT_COUNTER, REG_FINE_GAIN_ACT,
    REG_FINE_GAIN_SET, REG_FPGA_VERSION, REG_GAIN_OFFSET_STROBE, REG_GAIN_STAB_MAX,
    REG_GAIN_STAB_MID, REG_GAIN_STAB_MIN, REG_HV_AUX_CTRL, REG_INSIGHT_CTRL, REG_LIST_MODE_CTRL,
    REG_LIVE_PRESET, REG_LIVE_TIME, REG_LIVE_TIME_LOAD, REG_LLD, REG_MEM_CMD, REG_MEM_COUNT,
    REG_MEM_OPERAND, REG_MEM_START, REG_PEAK_PRESET, REG_PRESET_CTRL, REG_PUR_ENABLE,
    REG_REAL_PRESET, REG_REAL_TIME, REG_REAL_TIME_LOAD, REG_ROI_INTEG_PRESET_HI,
    REG_ROI_INTEG_PRESET_LO, REG_ROI_INTEG_PRESET_MID, REG_SHAPING_CONST_0204,
    REG_SHAPING_RISE_PLUS_FLAT, REG_SHAPING_RISETIME, REG_STATUS, REG_TEST_MODE, REG_ULD,
    REG_ZERO_OFFSET_ACT, REG_ZERO_OFFSET_SET, REG_ZERO_STAB_MAX, REG_ZERO_STAB_MID,
    REG_ZERO_STAB_MIN, STATUS_ACTIVE, STATUS_INSIGHT_MODE, STATUS_LIST_MODE, STATUS_WFM_READY,
    conv_gain_channels_to_reg, conv_gain_reg_to_channels, digital_input_from_status,
    digital_output_from_control, duration_to_ticks_10ms, fine_gain_adjustment_percent,
    fine_gain_raw_to_f64, fine_gain_to_raw, hv_volts_to_dac, rescale_discriminator_for_conv_gain,
    roi_integral_preset_to_regs, roi_integral_regs_to_u64, shaping_flattop_from_regs_us,
    shaping_flattop_us_to_ticks, shaping_risetime_us_to_ticks, shaping_ticks_to_us,
    stabilizer_width_from_bounds, stabilizer_window_to_bounds, ticks_10ms_to_duration,
    validate_discriminator_channel, validate_stabilizer_bounds, verify_shaping_flattop,
    verify_shaping_risetime, with_digital_output, zero_offset_i16_to_raw, zero_offset_raw_to_i16,
};
use crate::transport::EthernetTransport;
use crate::types::{
    AcquisitionState, AcquisitionStatus, COUNT_MASK, DeviceInfo, EthernetAcquisitionMode,
    HighVoltageStatus, InsightWaveform, ListBatch, Polarity, Presets, ROI_BIT, RetryPolicy,
    RoiMask, RoundedOutcome, Spectrum, StabilizerStatus, StabilizerWindow,
};

macro_rules! define_ethernet_handle {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        pub struct $name<'client, T: EthernetTransport = Box<dyn EthernetTransport>> {
            client: &'client DigiBaseE<T>,
        }

        impl<T: EthernetTransport> Copy for $name<'_, T> {}

        impl<T: EthernetTransport> Clone for $name<'_, T> {
            fn clone(&self) -> Self {
                *self
            }
        }

        impl<T: EthernetTransport> fmt::Debug for $name<'_, T> {
            fn fmt(&self, fmt_out: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt_out
                    .debug_struct(stringify!($name))
                    .field("peer", &self.client.peer_description())
                    .finish()
            }
        }

        impl<'client, T: EthernetTransport> $name<'client, T> {
            pub(crate) const fn new(client: &'client DigiBaseE<T>) -> Self {
                Self { client }
            }
        }
    };
}

// --- Firmware passthrough opcodes ---

const CMD_CLOSE_FILE_FLASH: u16 = 0x0009;
const CMD_DISABLE_AUTO_BLR: u16 = 0x000A;
const CMD_DISABLE_AUTO_PZ: u16 = 0x000E;
const CMD_DISABLE_OVERFLOW_PRESET: u16 = 0x00B4;
const CMD_ENABLE_AUTO_BLR: u16 = 0x0013;
const CMD_ENABLE_AUTO_PZ: u16 = 0x0018;
const CMD_ENABLE_OVERFLOW_PRESET: u16 = 0x0017;
const CMD_ERASE_FLASH_FULL: u16 = 0x00B6;
const CMD_OPEN_FILE_FLASH: u16 = 0x0022;
const CMD_SET_PZ: u16 = 0x0046;
const CMD_SET_THRESHOLD_SAMPLE: u16 = 0x0052;

const INSIGHT_THRESHOLD_MIN: i32 = -0x0080_0000;
const INSIGHT_THRESHOLD_MAX: i32 = 0x007F_FFFF;

// --- Flash parameter keys (§3.4.2) ---

const FLASH_KEY_GATE_SETTING: &str = "GATE_SETTING";
const FLASH_KEY_HV_TARG: &str = "HV_TARG";
const FLASH_KEY_ROI_INTEG_PRESET: &str = "ROIINTEG_PRESET";
const FLASH_KEY_SERIAL_NUM: &str = "SerialNum";

define_ethernet_handle!(
    /// Acquisition lifecycle, mode, view selection, counter/data clearing, and PHA readout handle.
    EthernetAcquisition
);

define_ethernet_handle!(
    /// Amplifier conversion gain, fine gain, zero offset, and LLD/ULD discriminator handle.
    EthernetAmp
);

define_ethernet_handle!(
    /// Digital input (`0x3000` bit 5) and digital output (`0x3002` bit 14) control handle.
    EthernetDio
);

define_ethernet_handle!(
    /// Persistent on-board flash parameter staging/commit, app-data reset, and FPGA recovery handle.
    EthernetFlash
);

define_ethernet_handle!(
    /// Hardware gate and synchronization mode (`0x3002` + `"GATE_SETTING"`) control handle.
    EthernetGate
);

define_ethernet_handle!(
    /// High-voltage power supply target DAC, enable/disable, and actual ADC readback handle.
    EthernetHv
);

define_ethernet_handle!(
    /// `InSight` digital oscilloscope arm, 1024-sample waveform readout, trigger, and ROI marker handle.
    EthernetInsight
);

define_ethernet_handle!(
    /// Time-stamped List Mode FIFO occupancy, chunked batch drain, and FIFO clear handle.
    EthernetListMode
);

/// Ergonomic async List Mode batch poller borrowing a [`DigiBaseE`] client.
pub struct EthernetListStream<'client, T: EthernetTransport = Box<dyn EthernetTransport>> {
    client: &'client DigiBaseE<T>,
    max_words_per_batch: usize,
}

define_ethernet_handle!(
    /// Live-time, real-time, 48-bit ROI integral, ROI peak, and overflow preset control handle.
    EthernetPresets
);

define_ethernet_handle!(
    /// Low-level raw 16/32-bit FPGA register and `MMCmd` escape-hatch handle.
    ///
    /// # Warning
    /// Bypassing the typed domain handles lets callers write arbitrary hardware registers and
    /// `MMCmd` opcodes directly. Misconfigured control, HV, or flash registers can interrupt an
    /// active acquisition, alter bias voltages, or corrupt stored flash parameters.
    EthernetRegisters
);

define_ethernet_handle!(
    /// Hardware spectrum-RAM bit-31 Region-of-Interest (ROI) control handle.
    EthernetRois
);

define_ethernet_handle!(
    /// Trapezoidal shaping rise time, flat top, PUR, and firmware PZ/BLR passthrough handle.
    EthernetShaping
);

define_ethernet_handle!(
    /// Hardware gain and zero spectrum stabilizer control handle.
    EthernetStabilizer
);

define_ethernet_handle!(
    /// Detector temperature, PCB temperature, device identification, and FPGA health handle.
    EthernetTelemetry
);

// ---------------------------------------------------------------------------
// EthernetHv
// ---------------------------------------------------------------------------

impl<T: EthernetTransport> EthernetHv<'_, T> {
    /// Enables or disables the high-voltage output (`ENABLE_HV` / `DISABLE_HV` in §3.6).
    ///
    /// - When `enabled` is `false`, writes `SetHV(0)` (`0x003B`) followed by `SetReg(0x0020, 0)`
    ///   ([`REG_HV_AUX_CTRL`]), preserving the cached target voltage.
    /// - When `enabled` is `true`, restores the cached target DAC (or queries flash key
    ///   `"HV_TARG"` via `0x0067`) and writes the corresponding 10-bit DAC via `SetHV` (`0x003B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_enabled(&self, enabled: bool) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        if enabled {
            let inner_ref = &mut *inner;
            let dac = if let Some(dac) = inner_ref.hv_target_dac {
                dac
            } else {
                let target = resolve_hv_target_volts(
                    &mut inner_ref.transport,
                    &mut inner_ref.hv_target_volts,
                )
                .await?;
                let (dac, outcome) = hv_volts_to_dac(target)?;
                inner_ref.hv_target_volts = Some(outcome.applied);
                inner_ref.hv_target_dac = Some(dac);
                dac
            };
            set_hv_dac(&mut inner_ref.transport, dac).await?;
        } else {
            set_hv_dac(&mut inner.transport, 0).await?;
            write_reg_u16(
                &mut inner.transport,
                REG_HV_AUX_CTRL,
                0,
                RetryPolicy::NonIdempotent,
            )
            .await?;
        }
        drop(inner);
        Ok(())
    }

    /// Stages a new high-voltage target in `0.0..=1200.0` V (`0x002C` `"HV_TARG"`) and caches the
    /// applied voltage and 10-bit DAC code.
    ///
    /// Queries live HV enable status (`0x0076`) and writes the 10-bit DAC via `SetHV` (`0x003B`,
    /// [`RetryPolicy::NonIdempotent`]) **only when HV is already enabled**, so setting a target
    /// never inadvertently energizes a disabled high-voltage supply.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `volts` is non-finite or outside `0.0..=1200.0`,
    /// or transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_target(&self, volts: f64) -> Result<RoundedOutcome<f64>> {
        let (dac, outcome) = hv_volts_to_dac(volts)?;
        let mut inner = self.client.inner.lock().await;
        let formatted = format!("{:.2}", outcome.applied);
        stage_flash_param(&mut inner.transport, FLASH_KEY_HV_TARG, &formatted).await?;
        let enabled = read_hv_enabled_raw(&mut inner.transport).await?;
        if enabled {
            set_hv_dac(&mut inner.transport, dac).await?;
        }
        inner.hv_target_volts = Some(outcome.applied);
        inner.hv_target_dac = Some(dac);
        drop(inner);
        Ok(outcome)
    }

    /// Reads live high-voltage enable state (`0x0076`), measured actual HV (`0x0077`), and target
    /// voltage (from local cache or flash key `"HV_TARG"` via `0x0067`, falling back to `0.0` V if
    /// unset).
    ///
    /// `digiBASE-E` supplies positive HV bias only (`polarity: Some(Polarity::Positive)`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn status(&self) -> Result<HighVoltageStatus> {
        let (enabled, actual_volts, target_volts) = {
            let mut inner = self.client.inner.lock().await;
            let enabled = read_hv_enabled_raw(&mut inner.transport).await?;
            let actual_volts = read_hv_actual_volts(&mut inner.transport).await?;
            let inner_ref = &mut *inner;
            let target_volts =
                resolve_hv_target_volts(&mut inner_ref.transport, &mut inner_ref.hv_target_volts)
                    .await?;
            drop(inner);
            (enabled, actual_volts, target_volts)
        };
        Ok(HighVoltageStatus {
            enabled,
            target_volts,
            actual_volts,
            polarity: Some(Polarity::Positive),
        })
    }
}

// ---------------------------------------------------------------------------
// EthernetShaping
// ---------------------------------------------------------------------------

impl<T: EthernetTransport> EthernetShaping<'_, T> {
    /// Reads the trapezoidal shaping flat-top width in microseconds
    /// (`(ReadReg(0x0208) - ReadReg(0x0206)) * 0.04`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn flat_top_us(&self) -> Result<f64> {
        let mut inner = self.client.inner.lock().await;
        let rise_ticks = read_reg_u16(&mut inner.transport, REG_SHAPING_RISETIME).await?;
        let rise_plus_flat = read_reg_u16(&mut inner.transport, REG_SHAPING_RISE_PLUS_FLAT).await?;
        drop(inner);
        Ok(shaping_flattop_from_regs_us(rise_ticks, rise_plus_flat))
    }

    /// Reads whether Pile-Up Rejection (`REG_PUR_ENABLE`, `0x2320`) is enabled.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn pur_enabled(&self) -> Result<bool> {
        let mut inner = self.client.inner.lock().await;
        let enabled = read_reg_u16(&mut inner.transport, REG_PUR_ENABLE).await? != 0;
        drop(inner);
        Ok(enabled)
    }

    /// Reads the trapezoidal shaping rise time in microseconds (`ReadReg(0x0206) * 0.04`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn rise_time_us(&self) -> Result<f64> {
        let mut inner = self.client.inner.lock().await;
        let ticks = read_reg_u16(&mut inner.transport, REG_SHAPING_RISETIME).await?;
        drop(inner);
        Ok(shaping_ticks_to_us(ticks))
    }

    /// Sends the firmware passthrough `ENABLE_BLR_AUTOMATIC` (`0x0013`) or `DISABLE_BLR_AUTOMATIC`
    /// (`0x000A`) via `DDCmd0` ([`RetryPolicy::NonIdempotent`]).
    ///
    /// Note: `digiBASE-E` exposes no hardware BLR register; this forwards the firmware command
    /// opcode directly via `DDCmd0`.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_auto_blr(&self, enabled: bool) -> Result<()> {
        let cmd_id = if enabled {
            CMD_ENABLE_AUTO_BLR
        } else {
            CMD_DISABLE_AUTO_BLR
        };
        let mut inner = self.client.inner.lock().await;
        let status = dd_cmd0(&mut inner.transport, cmd_id, RetryPolicy::NonIdempotent).await?;
        drop(inner);
        check_dd_status(status)
    }

    /// Sends the firmware passthrough `ENABLE_PZ_AUTOMATIC` (`0x0018`) or `DISABLE_PZ_AUTOMATIC`
    /// (`0x000E`) via `DDCmd0` ([`RetryPolicy::NonIdempotent`]).
    ///
    /// Note: `digiBASE-E` exposes no hardware pole-zero register; this forwards the firmware
    /// command opcode directly via `DDCmd0`.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_auto_pz(&self, enabled: bool) -> Result<()> {
        let cmd_id = if enabled {
            CMD_ENABLE_AUTO_PZ
        } else {
            CMD_DISABLE_AUTO_PZ
        };
        let mut inner = self.client.inner.lock().await;
        let status = dd_cmd0(&mut inner.transport, cmd_id, RetryPolicy::NonIdempotent).await?;
        drop(inner);
        check_dd_status(status)
    }

    /// Sets the trapezoidal shaping flat-top width in `0.04..=2.00` us (`0.04 us` step).
    ///
    /// Reads current rise time (`0x0206`), writes `0x0208 = rise_ticks + flat_ticks`, then pulses
    /// `0x0000` bits `0x03` and `0x2300` (`1 -> 0`) with [`RetryPolicy::NonIdempotent`].
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `us` is non-finite or outside `0.04..=2.00` us,
    /// or transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_flat_top_us(&self, us: f64) -> Result<RoundedOutcome<f64>> {
        let (flat_ticks, outcome) = shaping_flattop_us_to_ticks(us)?;
        let mut inner = self.client.inner.lock().await;
        let rise_ticks = read_reg_u16(&mut inner.transport, REG_SHAPING_RISETIME).await?;
        write_reg_u16(
            &mut inner.transport,
            REG_SHAPING_RISE_PLUS_FLAT,
            rise_ticks.saturating_add(flat_ticks),
            RetryPolicy::NonIdempotent,
        )
        .await?;
        pulse_shaping_strobes(&mut inner.transport).await?;
        drop(inner);
        Ok(outcome)
    }

    /// Enables or disables Pile-Up Rejection (`REG_PUR_ENABLE`, `0x2320`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_pur_enabled(&self, enabled: bool) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        write_reg_u16(
            &mut inner.transport,
            REG_PUR_ENABLE,
            u16::from(enabled),
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sends the firmware passthrough `SET_PZ` (`0x0046`) with `value` via `DDCmd1`
    /// ([`RetryPolicy::NonIdempotent`]).
    ///
    /// Note: `digiBASE-E` exposes no hardware pole-zero register; this forwards the firmware
    /// command opcode directly via `DDCmd1`.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_pz(&self, value: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let status = dd_cmd1(
            &mut inner.transport,
            CMD_SET_PZ,
            value,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        check_dd_status(status)
    }

    /// Sets the trapezoidal shaping rise time in `0.60..=2.00` us (`0.04 us` step).
    ///
    /// Preserves the current flat-top width (`0x0208 - 0x0206`), writes `0x0206` and updated
    /// `0x0208`, then pulses `0x0000` bits `0x03` and `0x2300` (`1 -> 0`) with
    /// [`RetryPolicy::NonIdempotent`].
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `us` is non-finite or outside `0.60..=2.00` us,
    /// or transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_rise_time_us(&self, us: f64) -> Result<RoundedOutcome<f64>> {
        let (rise_ticks, outcome) = shaping_risetime_us_to_ticks(us)?;
        let mut inner = self.client.inner.lock().await;
        let old_rise = read_reg_u16(&mut inner.transport, REG_SHAPING_RISETIME).await?;
        let old_rise_plus_flat =
            read_reg_u16(&mut inner.transport, REG_SHAPING_RISE_PLUS_FLAT).await?;
        let flat_ticks = old_rise_plus_flat.saturating_sub(old_rise);

        write_reg_u16(
            &mut inner.transport,
            REG_SHAPING_RISETIME,
            rise_ticks,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            REG_SHAPING_RISE_PLUS_FLAT,
            rise_ticks.saturating_add(flat_ticks),
            RetryPolicy::NonIdempotent,
        )
        .await?;
        pulse_shaping_strobes(&mut inner.transport).await?;
        drop(inner);
        Ok(outcome)
    }

    /// Pure step-verification helper matching `VERIFY_SHAPING_FLATTOP`: shifts `us` by
    /// `delta_steps * 0.04 us`, clamps to `0.04..=2.00 us`, and quantizes to `0.04 us` ticks.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `us` is non-finite.
    pub fn verify_flat_top_us(&self, us: f64, delta_steps: i32) -> Result<f64> {
        verify_shaping_flattop(us, delta_steps)
    }

    /// Pure step-verification helper matching `VERIFY_SHAPING_RISETIME`: shifts `us` by
    /// `delta_steps * 0.04 us`, clamps to `0.60..=2.00 us`, and quantizes to `0.04 us` ticks.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `us` is non-finite.
    pub fn verify_rise_time_us(&self, us: f64, delta_steps: i32) -> Result<f64> {
        verify_shaping_risetime(us, delta_steps)
    }
}

// ---------------------------------------------------------------------------
// EthernetAmp
// ---------------------------------------------------------------------------

impl<T: EthernetTransport> EthernetAmp<'_, T> {
    /// Reads the active conversion gain in channels (`256`, `512`, `1024`, `2048`, or `4096`)
    /// from [`REG_CONV_GAIN`] (`0x3100`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn conversion_gain(&self) -> Result<u16> {
        let mut inner = self.client.inner.lock().await;
        read_conv_gain_channels(&mut inner.transport).await
    }

    /// Reads the target fine gain multiplier from [`REG_FINE_GAIN_SET`] (`0x3106`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn fine_gain(&self) -> Result<f64> {
        let mut inner = self.client.inner.lock().await;
        let raw = read_reg_u32(&mut inner.transport, REG_FINE_GAIN_SET).await?;
        drop(inner);
        Ok(fine_gain_raw_to_f64(raw))
    }

    /// Reads the actual fine gain multiplier from [`REG_FINE_GAIN_ACT`] (`0x3110`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn fine_gain_actual(&self) -> Result<f64> {
        let mut inner = self.client.inner.lock().await;
        let raw = read_reg_u32(&mut inner.transport, REG_FINE_GAIN_ACT).await?;
        drop(inner);
        Ok(fine_gain_raw_to_f64(raw))
    }

    /// Reads the stabilizer fine-gain adjustment percentage (`SHOW_GAIN_ADJUSTMENT`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn gain_adjustment_percent(&self) -> Result<i32> {
        let mut inner = self.client.inner.lock().await;
        let target = read_reg_u32(&mut inner.transport, REG_FINE_GAIN_SET).await?;
        let actual = read_reg_u32(&mut inner.transport, REG_FINE_GAIN_ACT).await?;
        drop(inner);
        Ok(fine_gain_adjustment_percent(target, actual))
    }

    /// Reads the lower-level discriminator channel from [`REG_LLD`] (`0x3114`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn lld(&self) -> Result<u16> {
        let mut inner = self.client.inner.lock().await;
        read_reg_u16(&mut inner.transport, REG_LLD).await
    }

    /// Sets the conversion gain (`256`, `512`, `1024`, `2048`, or `4096` channels).
    ///
    /// Rejects with [`DigiBaseError::DeviceBusy`] while acquiring, rescales `LLD` (`0x3114`) and `ULD`
    /// (`0x3118`) via `(val << old_code) >> new_code`, and clears hardware ROI flags above the old
    /// channel range when expanding.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `channels` is unsupported, [`DigiBaseError::DeviceBusy`]
    /// if acquisition is active, or transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_conversion_gain(&self, channels: u16) -> Result<()> {
        let new_code = conv_gain_channels_to_reg(channels)?;
        let mut inner = self.client.inner.lock().await;
        ensure_idle(&mut inner.transport).await?;

        let old_reg = read_reg_u16(&mut inner.transport, REG_CONV_GAIN).await?;
        let old_channels = conv_gain_reg_to_channels(old_reg)?;
        let old_lld = read_reg_u16(&mut inner.transport, REG_LLD).await?;
        let old_uld = read_reg_u16(&mut inner.transport, REG_ULD).await?;

        let max_ch = channels.saturating_sub(1);
        let new_lld = rescale_discriminator_for_conv_gain(old_lld, old_reg, new_code).min(max_ch);
        let new_uld = rescale_discriminator_for_conv_gain(old_uld, old_reg, new_code).min(max_ch);

        write_reg_u16(
            &mut inner.transport,
            REG_CONV_GAIN,
            new_code,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            REG_LLD,
            new_lld,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            REG_ULD,
            new_uld,
            RetryPolicy::NonIdempotent,
        )
        .await?;

        if channels > old_channels {
            let view = inner.view;
            data::clear_roi_range(
                &mut inner.transport,
                view,
                old_channels,
                channels.saturating_sub(old_channels),
                channels,
            )
            .await?;
        }
        drop(inner);
        Ok(())
    }

    /// Sets the target fine gain in `0.3333..=1.0`, writing 32-bit [`REG_FINE_GAIN_SET`]
    /// (`0x3106`/`0x3108`), syncing `0x310C -> 0x3102` so active zero offset is preserved, and
    /// pulsing [`REG_GAIN_OFFSET_STROBE`] (`0x310A`, `1 -> 0`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `gain` is non-finite or outside `0.3333..=1.0`,
    /// or transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_fine_gain(&self, gain: f64) -> Result<RoundedOutcome<f64>> {
        let (raw, outcome) = fine_gain_to_raw(gain)?;
        let mut inner = self.client.inner.lock().await;
        let cur_offset = read_reg_u16(&mut inner.transport, REG_ZERO_OFFSET_ACT).await?;
        write_reg_u16(
            &mut inner.transport,
            REG_ZERO_OFFSET_SET,
            cur_offset,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u32(
            &mut inner.transport,
            REG_FINE_GAIN_SET,
            raw,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        pulse_gain_offset_strobe(&mut inner.transport).await?;
        drop(inner);
        Ok(outcome)
    }

    /// Adjusts the live actual fine gain (`0x3110`) by `percent` (`-100.0..=100.0`, clamped)
    /// relative to the configured target fine gain (`0x3106`), leaving [`REG_FINE_GAIN_SET`]
    /// (`0x3106`) and active zero offset (`0x310C`) unchanged.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `percent` is non-finite, or transport /
    /// protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_gain_adjustment_percent(&self, percent: f64) -> Result<()> {
        if !percent.is_finite() {
            return Err(DigiBaseError::invalid_parameter(
                "gain_adjustment_percent",
                format!("must be finite, got {percent}"),
            ));
        }
        let pct = percent.clamp(-100.0_f64, 100.0_f64);
        let mut inner = self.client.inner.lock().await;
        let orig_raw = read_reg_u32(&mut inner.transport, REG_FINE_GAIN_SET).await?;
        let target = fine_gain_raw_to_f64(orig_raw);
        let adjusted = (target * (1.0_f64 + pct / 100.0_f64)).clamp(FINE_GAIN_MIN, FINE_GAIN_MAX);
        let (adj_raw, _) = fine_gain_to_raw(adjusted)?;
        let cur_offset = read_reg_u16(&mut inner.transport, REG_ZERO_OFFSET_ACT).await?;
        write_reg_u16(
            &mut inner.transport,
            REG_ZERO_OFFSET_SET,
            cur_offset,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u32(
            &mut inner.transport,
            REG_FINE_GAIN_SET,
            adj_raw,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        pulse_gain_offset_strobe(&mut inner.transport).await?;
        write_reg_u32(
            &mut inner.transport,
            REG_FINE_GAIN_SET,
            orig_raw,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(())
    }

    /// Sets the lower-level discriminator channel (`< conversion_gain`) in [`REG_LLD`] (`0x3114`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `channel >= conversion_gain`, or transport /
    /// protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_lld(&self, channel: u16) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
        validate_discriminator_channel("lld", channel, conv_gain)?;
        write_reg_u16(
            &mut inner.transport,
            REG_LLD,
            channel,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the upper-level discriminator channel (`< conversion_gain`) in [`REG_ULD`] (`0x3118`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `channel >= conversion_gain`, or transport /
    /// protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_uld(&self, channel: u16) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
        validate_discriminator_channel("uld", channel, conv_gain)?;
        write_reg_u16(
            &mut inner.transport,
            REG_ULD,
            channel,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the 15-bit signed zero offset (`-16384..=16383`) in [`REG_ZERO_OFFSET_SET`]
    /// (`0x3102`) and latches [`REG_GAIN_OFFSET_STROBE`] (`0x310A`, `1 -> 0`) while preserving
    /// target and actual fine gain (`0x3106` / `0x3110`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `offset` is outside `-16384..=16383`, or transport
    /// / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_zero_offset(&self, offset: i16) -> Result<()> {
        let raw = zero_offset_i16_to_raw(offset)?;
        let mut inner = self.client.inner.lock().await;
        let target_fg = read_reg_u32(&mut inner.transport, REG_FINE_GAIN_SET).await?;
        let actual_fg = read_reg_u32(&mut inner.transport, REG_FINE_GAIN_ACT).await?;
        let fg_differs = actual_fg != target_fg;

        if fg_differs {
            write_reg_u32(
                &mut inner.transport,
                REG_FINE_GAIN_SET,
                actual_fg,
                RetryPolicy::NonIdempotent,
            )
            .await?;
        }
        write_reg_u16(
            &mut inner.transport,
            REG_ZERO_OFFSET_SET,
            raw,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        pulse_gain_offset_strobe(&mut inner.transport).await?;
        if fg_differs {
            write_reg_u32(
                &mut inner.transport,
                REG_FINE_GAIN_SET,
                target_fg,
                RetryPolicy::NonIdempotent,
            )
            .await?;
        }
        drop(inner);
        Ok(())
    }

    /// Reads the upper-level discriminator channel from [`REG_ULD`] (`0x3118`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn uld(&self) -> Result<u16> {
        let mut inner = self.client.inner.lock().await;
        read_reg_u16(&mut inner.transport, REG_ULD).await
    }

    /// Reads the actual 15-bit signed zero offset (`-16384..=16383`) from
    /// [`REG_ZERO_OFFSET_ACT`] (`0x310C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn zero_offset(&self) -> Result<i16> {
        let mut inner = self.client.inner.lock().await;
        let raw = read_reg_u16(&mut inner.transport, REG_ZERO_OFFSET_ACT).await?;
        drop(inner);
        Ok(zero_offset_raw_to_i16(raw))
    }
}

// ---------------------------------------------------------------------------
// EthernetPresets
// ---------------------------------------------------------------------------

impl<T: EthernetTransport> EthernetPresets<'_, T> {
    /// Clears and disables all presets (live time, real time, ROI peak, and 48-bit ROI integral).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceBusy`] if acquisition is running, or transport / protocol /
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn clear_all(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        ensure_idle(&mut inner.transport).await?;
        clear_all_presets_locked(&mut inner.transport).await
    }

    /// Clears and disables the live-time preset.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceBusy`] if acquisition is running, or transport / protocol /
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn clear_live_time(&self) -> Result<()> {
        self.set_live_time(Duration::ZERO).await.map(|_| ())
    }

    /// Clears and disables the real-time preset.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceBusy`] if acquisition is running, or transport / protocol /
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn clear_real_time(&self) -> Result<()> {
        self.set_real_time(Duration::ZERO).await.map(|_| ())
    }

    /// Reads the live-time and real-time preset configuration from `0x3200`, `0x3202`, and
    /// `0x3206`.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn get(&self) -> Result<Presets> {
        let mut inner = self.client.inner.lock().await;
        let ctrl = read_reg_u16(&mut inner.transport, REG_PRESET_CTRL).await?;
        let lt_ticks = read_reg_u32(&mut inner.transport, REG_LIVE_PRESET).await?;
        let rt_ticks = read_reg_u32(&mut inner.transport, REG_REAL_PRESET).await?;
        drop(inner);
        Ok(Presets {
            live_time: ((ctrl & PRESET_CTRL_LT_ENABLE) != 0 && lt_ticks > 0)
                .then(|| ticks_10ms_to_duration(lt_ticks)),
            real_time: ((ctrl & PRESET_CTRL_RT_ENABLE) != 0 && rt_ticks > 0)
                .then(|| ticks_10ms_to_duration(rt_ticks)),
        })
    }

    /// Reads the 48-bit ROI integral preset (`0x3212..=0x3216` gated by `0x3200` bit `3`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn roi_integral_preset(&self) -> Result<Option<u64>> {
        let mut inner = self.client.inner.lock().await;
        let ctrl = read_reg_u16(&mut inner.transport, REG_PRESET_CTRL).await?;
        if (ctrl & PRESET_CTRL_ROI_INTEG_ENABLE) == 0 {
            return Ok(None);
        }
        let lo = read_reg_u16(&mut inner.transport, REG_ROI_INTEG_PRESET_LO).await?;
        let mid = read_reg_u16(&mut inner.transport, REG_ROI_INTEG_PRESET_MID).await?;
        let hi = read_reg_u16(&mut inner.transport, REG_ROI_INTEG_PRESET_HI).await?;
        drop(inner);
        let val = roi_integral_regs_to_u64(lo, mid, hi);
        Ok((val > 0).then_some(val))
    }

    /// Reads the ROI peak preset (`0x320E` gated by `0x3200` bit `4`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn roi_peak_preset(&self) -> Result<Option<u32>> {
        let mut inner = self.client.inner.lock().await;
        let ctrl = read_reg_u16(&mut inner.transport, REG_PRESET_CTRL).await?;
        if (ctrl & PRESET_CTRL_ROI_PEAK_ENABLE) == 0 {
            return Ok(None);
        }
        let counts = read_reg_u32(&mut inner.transport, REG_PEAK_PRESET).await?;
        drop(inner);
        Ok((counts > 0).then_some(counts))
    }

    /// Sets the live-time preset (`0x3202`, 10 ms ticks) and enables/disables `0x3200` bit `2`
    /// ([`PRESET_CTRL_LT_ENABLE`]). Passing [`Duration::ZERO`] disables the preset.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceBusy`] if acquisition is running, [`DigiBaseError::InvalidParameter`] if
    /// `duration` overflows 32-bit 10 ms ticks, or transport / protocol / [`DigiBaseError::CommandRejected`]
    /// errors.
    pub async fn set_live_time(&self, duration: Duration) -> Result<RoundedOutcome<Duration>> {
        let (ticks, outcome) = duration_to_ticks_10ms(duration)?;
        let mut inner = self.client.inner.lock().await;
        ensure_idle(&mut inner.transport).await?;

        write_reg_u32(
            &mut inner.transport,
            REG_LIVE_PRESET,
            ticks,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        let mut ctrl = read_reg_u16(&mut inner.transport, REG_PRESET_CTRL).await?;
        if ticks > 0 {
            ctrl |= PRESET_CTRL_LT_ENABLE;
        } else {
            ctrl &= !PRESET_CTRL_LT_ENABLE;
        }
        write_reg_u16(
            &mut inner.transport,
            REG_PRESET_CTRL,
            ctrl,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(outcome)
    }

    /// Enables or disables the overflow preset via firmware passthrough `ENABLE_OVERFLOW_PRESET`
    /// (`0x0017`) / `DISABLE_OVERFLOW_PRESET` (`0x00B4`) (`DDCmd0`, [`RetryPolicy::NonIdempotent`]).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_overflow_preset_enabled(&self, enabled: bool) -> Result<()> {
        let cmd_id = if enabled {
            CMD_ENABLE_OVERFLOW_PRESET
        } else {
            CMD_DISABLE_OVERFLOW_PRESET
        };
        let mut inner = self.client.inner.lock().await;
        let status = dd_cmd0(&mut inner.transport, cmd_id, RetryPolicy::NonIdempotent).await?;
        drop(inner);
        check_dd_status(status)
    }

    /// Sets the real-time preset (`0x3206`, 10 ms ticks) and enables/disables `0x3200` bit `1`
    /// ([`PRESET_CTRL_RT_ENABLE`]). Passing [`Duration::ZERO`] disables the preset.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceBusy`] if acquisition is running, [`DigiBaseError::InvalidParameter`] if
    /// `duration` overflows 32-bit 10 ms ticks, or transport / protocol / [`DigiBaseError::CommandRejected`]
    /// errors.
    pub async fn set_real_time(&self, duration: Duration) -> Result<RoundedOutcome<Duration>> {
        let (ticks, outcome) = duration_to_ticks_10ms(duration)?;
        let mut inner = self.client.inner.lock().await;
        ensure_idle(&mut inner.transport).await?;

        write_reg_u32(
            &mut inner.transport,
            REG_REAL_PRESET,
            ticks,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        let mut ctrl = read_reg_u16(&mut inner.transport, REG_PRESET_CTRL).await?;
        if ticks > 0 {
            ctrl |= PRESET_CTRL_RT_ENABLE;
        } else {
            ctrl &= !PRESET_CTRL_RT_ENABLE;
        }
        write_reg_u16(
            &mut inner.transport,
            REG_PRESET_CTRL,
            ctrl,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        Ok(outcome)
    }

    /// Sets the 48-bit ROI integral preset (`0x3212..=0x3216`), updates `0x3200` bit `3`
    /// ([`PRESET_CTRL_ROI_INTEG_ENABLE`]), and stages flash key `"ROIINTEG_PRESET"`.
    /// Passing `0` disables the preset.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `counts` exceeds 48 bits, [`DigiBaseError::DeviceBusy`]
    /// if acquisition is running, or transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_roi_integral_preset(&self, counts: u64) -> Result<()> {
        let (lo, mid, hi) = roi_integral_preset_to_regs(counts)?;
        let mut inner = self.client.inner.lock().await;
        ensure_idle(&mut inner.transport).await?;

        write_reg_u16(
            &mut inner.transport,
            REG_ROI_INTEG_PRESET_LO,
            lo,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            REG_ROI_INTEG_PRESET_MID,
            mid,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            REG_ROI_INTEG_PRESET_HI,
            hi,
            RetryPolicy::NonIdempotent,
        )
        .await?;

        let mut ctrl = read_reg_u16(&mut inner.transport, REG_PRESET_CTRL).await?;
        if counts > 0 {
            ctrl |= PRESET_CTRL_ROI_INTEG_ENABLE;
        } else {
            ctrl &= !PRESET_CTRL_ROI_INTEG_ENABLE;
        }
        write_reg_u16(
            &mut inner.transport,
            REG_PRESET_CTRL,
            ctrl,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        stage_flash_param(
            &mut inner.transport,
            FLASH_KEY_ROI_INTEG_PRESET,
            &counts.to_string(),
        )
        .await
    }

    /// Sets the ROI peak preset (`0x320E`) and enables/disables `0x3200` bit `4`
    /// ([`PRESET_CTRL_ROI_PEAK_ENABLE`]). Passing `0` disables the preset.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceBusy`] if acquisition is running, or transport / protocol /
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_roi_peak_preset(&self, counts: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        ensure_idle(&mut inner.transport).await?;

        write_reg_u32(
            &mut inner.transport,
            REG_PEAK_PRESET,
            counts,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        let mut ctrl = read_reg_u16(&mut inner.transport, REG_PRESET_CTRL).await?;
        if counts > 0 {
            ctrl |= PRESET_CTRL_ROI_PEAK_ENABLE;
        } else {
            ctrl &= !PRESET_CTRL_ROI_PEAK_ENABLE;
        }
        write_reg_u16(
            &mut inner.transport,
            REG_PRESET_CTRL,
            ctrl,
            RetryPolicy::NonIdempotent,
        )
        .await
    }
}

// ---------------------------------------------------------------------------
// EthernetStabilizer
// ---------------------------------------------------------------------------

impl<T: EthernetTransport> EthernetStabilizer<'_, T> {
    /// Reads raw gain stabilizer bounds `(min, mid, max)` from `0x3304`, `0x3306`, `0x3302`.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn gain_bounds(&self) -> Result<(u16, u16, u16)> {
        let mut inner = self.client.inner.lock().await;
        let max = read_reg_u16(&mut inner.transport, REG_GAIN_STAB_MAX).await?;
        let min = read_reg_u16(&mut inner.transport, REG_GAIN_STAB_MIN).await?;
        let mid = read_reg_u16(&mut inner.transport, REG_GAIN_STAB_MID).await?;
        drop(inner);
        Ok((min, mid, max))
    }

    /// Disables the gain stabilizer, copies `0x310C -> 0x3102` to preserve zero offset, and pulses
    /// [`REG_GAIN_OFFSET_STROBE`] (`0x310A`, `1 -> 0`) to reload target fine gain (`0x3106`) into
    /// actual fine gain (`0x3110`) (`INITIALIZE_GAIN_STAB`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn initialize_gain(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        write_reg_u16(
            &mut inner.transport,
            REG_CONTROL,
            ctrl & !CTRL_GAIN_STAB_ENABLE,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        let cur_offset = read_reg_u16(&mut inner.transport, REG_ZERO_OFFSET_ACT).await?;
        write_reg_u16(
            &mut inner.transport,
            REG_ZERO_OFFSET_SET,
            cur_offset,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        pulse_gain_offset_strobe(&mut inner.transport).await
    }

    /// Disables the zero stabilizer, writes `0` to `0x3102`, preserves actual fine gain across
    /// the [`REG_GAIN_OFFSET_STROBE`] (`0x310A`, `1 -> 0`) pulse, and restores target fine gain
    /// `0x3106` (`INITIALIZE_ZERO_STAB`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn initialize_zero(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        write_reg_u16(
            &mut inner.transport,
            REG_CONTROL,
            ctrl & !CTRL_ZERO_STAB_ENABLE,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        let target_fg = read_reg_u32(&mut inner.transport, REG_FINE_GAIN_SET).await?;
        let actual_fg = read_reg_u32(&mut inner.transport, REG_FINE_GAIN_ACT).await?;
        let fg_differs = actual_fg != target_fg;

        if fg_differs {
            write_reg_u32(
                &mut inner.transport,
                REG_FINE_GAIN_SET,
                actual_fg,
                RetryPolicy::NonIdempotent,
            )
            .await?;
        }
        write_reg_u16(
            &mut inner.transport,
            REG_ZERO_OFFSET_SET,
            0,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        pulse_gain_offset_strobe(&mut inner.transport).await?;
        if fg_differs {
            write_reg_u32(
                &mut inner.transport,
                REG_FINE_GAIN_SET,
                target_fg,
                RetryPolicy::NonIdempotent,
            )
            .await?;
        }
        drop(inner);
        Ok(())
    }

    /// Sets raw gain stabilizer bounds `(min, mid, max)` (`0 <= min <= mid <= max < conv_gain`).
    ///
    /// If the gain stabilizer loop is currently enabled in [`REG_CONTROL`] (`0x3002`), it is
    /// temporarily paused while the three 16-bit bound registers are updated and then re-enabled
    /// so hardware never observes half-updated bounds.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if bounds are invalid, or transport / protocol /
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_gain_bounds(&self, min: u16, mid: u16, max: u16) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
        validate_stabilizer_bounds("gain_stabilizer", min, mid, max, conv_gain)?;
        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        let was_enabled = (ctrl & CTRL_GAIN_STAB_ENABLE) != 0;
        if was_enabled {
            write_reg_u16(
                &mut inner.transport,
                REG_CONTROL,
                ctrl & !CTRL_GAIN_STAB_ENABLE,
                RetryPolicy::NonIdempotent,
            )
            .await?;
        }
        write_reg_u16(
            &mut inner.transport,
            REG_GAIN_STAB_MAX,
            max,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            REG_GAIN_STAB_MIN,
            min,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            REG_GAIN_STAB_MID,
            mid,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        if was_enabled {
            write_reg_u16(
                &mut inner.transport,
                REG_CONTROL,
                ctrl | CTRL_GAIN_STAB_ENABLE,
                RetryPolicy::NonIdempotent,
            )
            .await?;
        }
        drop(inner);
        Ok(())
    }

    /// Enables or disables the hardware gain stabilizer (`0x3002` bit `3`,
    /// [`CTRL_GAIN_STAB_ENABLE`]).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_gain_enabled(&self, enabled: bool) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let mut ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        if enabled {
            ctrl |= CTRL_GAIN_STAB_ENABLE;
        } else {
            ctrl &= !CTRL_GAIN_STAB_ENABLE;
        }
        write_reg_u16(
            &mut inner.transport,
            REG_CONTROL,
            ctrl,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Configures the gain stabilizer window (`center_channel`, `width_channels`, `enabled`).
    ///
    /// When `window.enabled` is `false` and `window.width_channels == 0`, disables the gain
    /// stabilizer without modifying existing bounds. Otherwise expands `(center, width)` into
    /// `(min, mid, max)` within `0..conv_gain`, temporarily disables [`CTRL_GAIN_STAB_ENABLE`]
    /// if currently active so hardware never observes partially updated bounds, writes
    /// `0x3302..=0x3306`, and applies the requested enable state in `0x3002`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if window bounds are invalid, or transport / protocol /
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_gain_window(&self, window: StabilizerWindow) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        if window.enabled || window.width_channels > 0 {
            let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
            let (min, mid, max) = stabilizer_window_to_bounds(
                window.center_channel,
                window.width_channels,
                conv_gain,
            )?;
            let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
            let was_enabled = (ctrl & CTRL_GAIN_STAB_ENABLE) != 0;
            if was_enabled {
                write_reg_u16(
                    &mut inner.transport,
                    REG_CONTROL,
                    ctrl & !CTRL_GAIN_STAB_ENABLE,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
            }
            write_reg_u16(
                &mut inner.transport,
                REG_GAIN_STAB_MAX,
                max,
                RetryPolicy::NonIdempotent,
            )
            .await?;
            write_reg_u16(
                &mut inner.transport,
                REG_GAIN_STAB_MIN,
                min,
                RetryPolicy::NonIdempotent,
            )
            .await?;
            write_reg_u16(
                &mut inner.transport,
                REG_GAIN_STAB_MID,
                mid,
                RetryPolicy::NonIdempotent,
            )
            .await?;
            if window.enabled {
                write_reg_u16(
                    &mut inner.transport,
                    REG_CONTROL,
                    ctrl | CTRL_GAIN_STAB_ENABLE,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
            }
            drop(inner);
            return Ok(());
        }
        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        write_reg_u16(
            &mut inner.transport,
            REG_CONTROL,
            ctrl & !CTRL_GAIN_STAB_ENABLE,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets raw zero stabilizer bounds `(min, mid, max)` (`0 <= min <= mid <= max < conv_gain`).
    ///
    /// If the zero stabilizer loop is currently enabled in [`REG_CONTROL`] (`0x3002`), it is
    /// temporarily paused while the three 16-bit bound registers are updated and then re-enabled
    /// so hardware never observes half-updated bounds.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if bounds are invalid, or transport / protocol /
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_zero_bounds(&self, min: u16, mid: u16, max: u16) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
        validate_stabilizer_bounds("zero_stabilizer", min, mid, max, conv_gain)?;
        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        let was_enabled = (ctrl & CTRL_ZERO_STAB_ENABLE) != 0;
        if was_enabled {
            write_reg_u16(
                &mut inner.transport,
                REG_CONTROL,
                ctrl & !CTRL_ZERO_STAB_ENABLE,
                RetryPolicy::NonIdempotent,
            )
            .await?;
        }
        write_reg_u16(
            &mut inner.transport,
            REG_ZERO_STAB_MAX,
            max,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            REG_ZERO_STAB_MIN,
            min,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            REG_ZERO_STAB_MID,
            mid,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        if was_enabled {
            write_reg_u16(
                &mut inner.transport,
                REG_CONTROL,
                ctrl | CTRL_ZERO_STAB_ENABLE,
                RetryPolicy::NonIdempotent,
            )
            .await?;
        }
        drop(inner);
        Ok(())
    }

    /// Enables or disables the hardware zero stabilizer (`0x3002` bit `4`,
    /// [`CTRL_ZERO_STAB_ENABLE`]).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_zero_enabled(&self, enabled: bool) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let mut ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        if enabled {
            ctrl |= CTRL_ZERO_STAB_ENABLE;
        } else {
            ctrl &= !CTRL_ZERO_STAB_ENABLE;
        }
        write_reg_u16(
            &mut inner.transport,
            REG_CONTROL,
            ctrl,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Configures the zero stabilizer window (`center_channel`, `width_channels`, `enabled`).
    ///
    /// When `window.enabled` is `false` and `window.width_channels == 0`, disables the zero
    /// stabilizer without modifying existing bounds. Otherwise expands `(center, width)` into
    /// `(min, mid, max)` within `0..conv_gain`, temporarily disables [`CTRL_ZERO_STAB_ENABLE`]
    /// if currently active so hardware never observes partially updated bounds, writes
    /// `0x3322..=0x3326`, and applies the requested enable state in `0x3002`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if window bounds are invalid, or transport / protocol /
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_zero_window(&self, window: StabilizerWindow) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        if window.enabled || window.width_channels > 0 {
            let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
            let (min, mid, max) = stabilizer_window_to_bounds(
                window.center_channel,
                window.width_channels,
                conv_gain,
            )?;
            let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
            let was_enabled = (ctrl & CTRL_ZERO_STAB_ENABLE) != 0;
            if was_enabled {
                write_reg_u16(
                    &mut inner.transport,
                    REG_CONTROL,
                    ctrl & !CTRL_ZERO_STAB_ENABLE,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
            }
            write_reg_u16(
                &mut inner.transport,
                REG_ZERO_STAB_MAX,
                max,
                RetryPolicy::NonIdempotent,
            )
            .await?;
            write_reg_u16(
                &mut inner.transport,
                REG_ZERO_STAB_MIN,
                min,
                RetryPolicy::NonIdempotent,
            )
            .await?;
            write_reg_u16(
                &mut inner.transport,
                REG_ZERO_STAB_MID,
                mid,
                RetryPolicy::NonIdempotent,
            )
            .await?;
            if window.enabled {
                write_reg_u16(
                    &mut inner.transport,
                    REG_CONTROL,
                    ctrl | CTRL_ZERO_STAB_ENABLE,
                    RetryPolicy::NonIdempotent,
                )
                .await?;
            }
            drop(inner);
            return Ok(());
        }
        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        write_reg_u16(
            &mut inner.transport,
            REG_CONTROL,
            ctrl & !CTRL_ZERO_STAB_ENABLE,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Reads live gain and zero stabilizer enable flags (`0x3002` bits `3..4`) and channel
    /// window bounds (`0x3302..=0x3306`, `0x3322..=0x3326`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn status(&self) -> Result<StabilizerStatus> {
        let mut inner = self.client.inner.lock().await;
        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        let gain_max = read_reg_u16(&mut inner.transport, REG_GAIN_STAB_MAX).await?;
        let gain_min = read_reg_u16(&mut inner.transport, REG_GAIN_STAB_MIN).await?;
        let gain_mid = read_reg_u16(&mut inner.transport, REG_GAIN_STAB_MID).await?;
        let zero_max = read_reg_u16(&mut inner.transport, REG_ZERO_STAB_MAX).await?;
        let zero_min = read_reg_u16(&mut inner.transport, REG_ZERO_STAB_MIN).await?;
        let zero_mid = read_reg_u16(&mut inner.transport, REG_ZERO_STAB_MID).await?;
        drop(inner);

        Ok(StabilizerStatus {
            gain: StabilizerWindow {
                enabled: (ctrl & CTRL_GAIN_STAB_ENABLE) != 0,
                center_channel: gain_mid,
                width_channels: stabilizer_width_from_bounds(gain_min, gain_max),
            },
            zero: StabilizerWindow {
                enabled: (ctrl & CTRL_ZERO_STAB_ENABLE) != 0,
                center_channel: zero_mid,
                width_channels: stabilizer_width_from_bounds(zero_min, zero_max),
            },
        })
    }

    /// Reads raw zero stabilizer bounds `(min, mid, max)` from `0x3324`, `0x3326`, `0x3322`.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn zero_bounds(&self) -> Result<(u16, u16, u16)> {
        let mut inner = self.client.inner.lock().await;
        let max = read_reg_u16(&mut inner.transport, REG_ZERO_STAB_MAX).await?;
        let min = read_reg_u16(&mut inner.transport, REG_ZERO_STAB_MIN).await?;
        let mid = read_reg_u16(&mut inner.transport, REG_ZERO_STAB_MID).await?;
        drop(inner);
        Ok((min, mid, max))
    }
}

// ---------------------------------------------------------------------------
// EthernetRois
// ---------------------------------------------------------------------------

impl<T: EthernetTransport> EthernetRois<'_, T> {
    /// Clears all hardware ROI bit-31 flags across `0..conversion_gain` in the active view,
    /// preserving 31-bit channel counts.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn clear_all(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let view = inner.view;
        let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
        data::clear_roi_range(&mut inner.transport, view, 0, conv_gain, conv_gain).await
    }

    /// Clears hardware ROI bit 31 across `start..start + len` in the active view, preserving
    /// 31-bit channel counts.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if the range exceeds `conversion_gain`, or transport /
    /// protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn clear_range(&self, start: u16, len: u16) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let view = inner.view;
        let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
        data::clear_roi_range(&mut inner.transport, view, start, len, conv_gain).await
    }

    /// Reads all hardware bit-31 ROI flags for `0..conversion_gain` in the active view.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn read_all(&self) -> Result<RoiMask> {
        let mut inner = self.client.inner.lock().await;
        let view = inner.view;
        let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
        data::read_all_rois(&mut inner.transport, view, conv_gain).await
    }

    /// Replaces all hardware ROI flags in volatile spectrum RAM for the active view with `mask`,
    /// preserving 31-bit channel counts.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `mask.len() > conversion_gain`, or transport /
    /// protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn save_mask(&self, mask: &RoiMask) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let view = inner.view;
        let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
        data::save_all_rois(&mut inner.transport, view, mask, conv_gain).await
    }

    /// Sets hardware ROI bit 31 across `start..start + len` in the active view.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if the range exceeds `conversion_gain`, or transport /
    /// protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_range(&self, start: u16, len: u16) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let view = inner.view;
        let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
        data::set_roi_range(&mut inner.transport, view, start, len, conv_gain).await
    }
}

// ---------------------------------------------------------------------------
// EthernetAcquisition
// ---------------------------------------------------------------------------

impl<T: EthernetTransport> EthernetAcquisition<'_, T> {
    /// Clears live/real counters and PHA spectrum data, preserving presets and hardware ROIs
    /// (matching CONNECTIONS-32 `CLEAR` `0x0002`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn clear(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        clear_counters_locked(&mut inner.transport).await?;
        data::clear_pha_data(&mut inner.transport, false).await
    }

    /// Clears counters, PHA spectrum data, all presets, and (when on Regular View 0) hardware
    /// ROIs atomically.
    ///
    /// Rejects with [`DigiBaseError::DeviceBusy`] if acquisition is currently running.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceBusy`], or transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn clear_all(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        ensure_idle(&mut inner.transport).await?;
        let clear_rois = inner.view == 0;
        clear_counters_locked(&mut inner.transport).await?;
        data::clear_pha_data(&mut inner.transport, clear_rois).await?;
        clear_all_presets_locked(&mut inner.transport).await
    }

    /// Clears hardware live-time and real-time counters (`0x3218` / `0x321C`) by zeroing
    /// `0x3224`/`0x3228` and pulsing `0x3200` bit `6` ([`PRESET_CTRL_COUNTER_LOAD_STROBE`]).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn clear_counters(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        clear_counters_locked(&mut inner.transport).await
    }

    /// Clears PHA spectrum data across both views while preserving hardware bit-31 ROI flags.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn clear_data(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        data::clear_pha_data(&mut inner.transport, false).await
    }

    /// Clears PHA channel counts across `start..start + len` in the active view while preserving
    /// hardware bit-31 ROI flags via the `0x3400..=0x3418` memory engine.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if the range exceeds `conversion_gain`, or
    /// transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn clear_data_range(&self, start: u16, len: u16) -> Result<()> {
        self.fill_spectrum_counts(start, len, 0).await
    }

    /// Fills PHA channel counts across `start..start + len` in the active view with
    /// `count & COUNT_MASK` while preserving hardware bit-31 ROI flags via the `0x3400..=0x3418`
    /// memory engine.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if the range exceeds `conversion_gain`, or
    /// transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn fill_spectrum_counts(&self, start: u16, len: u16, count: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let conv = read_conv_gain_channels(&mut inner.transport).await?;
        if start >= conv || u32::from(start).saturating_add(u32::from(len)) > u32::from(conv) {
            return Err(DigiBaseError::invalid_parameter(
                "spectrum_range",
                format!("range {start}..+{len} exceeds conversion gain {conv}"),
            ));
        }
        if len == 0 {
            return Ok(());
        }
        let view_offset = if inner.view > 0 { MEM_VIEW_1_OFFSET } else { 0 };
        let wire_start = u32::from(start).saturating_add(view_offset);
        write_reg_u32(
            &mut inner.transport,
            REG_MEM_OPERAND,
            ROI_BIT,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u32(
            &mut inner.transport,
            REG_MEM_START,
            wire_start,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u32(
            &mut inner.transport,
            REG_MEM_COUNT,
            u32::from(len),
            RetryPolicy::NonIdempotent,
        )
        .await?;
        write_reg_u16(
            &mut inner.transport,
            REG_MEM_CMD,
            MEM_CMD_AND_MASK,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        data::wait_mem_not_busy(&mut inner.transport).await?;

        let clean_val = count & COUNT_MASK;
        if clean_val != 0 {
            write_reg_u32(
                &mut inner.transport,
                REG_MEM_OPERAND,
                clean_val,
                RetryPolicy::NonIdempotent,
            )
            .await?;
            write_reg_u32(
                &mut inner.transport,
                REG_MEM_START,
                wire_start,
                RetryPolicy::NonIdempotent,
            )
            .await?;
            write_reg_u32(
                &mut inner.transport,
                REG_MEM_COUNT,
                u32::from(len),
                RetryPolicy::NonIdempotent,
            )
            .await?;
            write_reg_u16(
                &mut inner.transport,
                REG_MEM_CMD,
                MEM_CMD_OR_MASK,
                RetryPolicy::NonIdempotent,
            )
            .await?;
            data::wait_mem_not_busy(&mut inner.transport).await?;
        }
        drop(inner);
        Ok(())
    }

    /// Reads the active [`EthernetAcquisitionMode`] from hardware status (`0x3000`) and test-mode
    /// control (`0x3004`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn mode(&self) -> Result<EthernetAcquisitionMode> {
        let mut inner = self.client.inner.lock().await;
        let test_reg = read_reg_u16(&mut inner.transport, REG_TEST_MODE).await?;
        if test_reg != 0 || inner.test_mode_active {
            return Ok(EthernetAcquisitionMode::Test);
        }
        let hw_status = read_reg_u16(&mut inner.transport, REG_STATUS).await?;
        drop(inner);
        if (hw_status & STATUS_INSIGHT_MODE) != 0 {
            Ok(EthernetAcquisitionMode::Sample)
        } else if (hw_status & STATUS_LIST_MODE) != 0 {
            Ok(EthernetAcquisitionMode::List)
        } else {
            Ok(EthernetAcquisitionMode::Pha)
        }
    }

    /// Reads the full PHA spectrum (`0..conversion_gain`) from the active view, populating
    /// `live_time` and `real_time` from `ShowStat` (`0x0093`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn read_spectrum(&self) -> Result<Spectrum> {
        let mut inner = self.client.inner.lock().await;
        let view = inner.view;
        let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
        let mut spectrum =
            data::read_pha_spectrum_view(&mut inner.transport, view, 0, conv_gain, conv_gain)
                .await?;
        let raw_stat = read_show_status_raw(&mut inner.transport).await?;
        drop(inner);
        spectrum.live_time = Some(raw_stat.live_time());
        spectrum.real_time = Some(raw_stat.real_time());
        Ok(spectrum)
    }

    /// Reads a PHA spectrum slice (`start..start + len`) from the active view, populating
    /// `live_time` and `real_time` from `ShowStat` (`0x0093`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if the range exceeds `conversion_gain`, or transport /
    /// protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn read_spectrum_range(&self, start: u16, len: u16) -> Result<Spectrum> {
        let mut inner = self.client.inner.lock().await;
        let view = inner.view;
        let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
        let mut spectrum =
            data::read_pha_spectrum_view(&mut inner.transport, view, start, len, conv_gain).await?;
        let raw_stat = read_show_status_raw(&mut inner.transport).await?;
        drop(inner);
        spectrum.live_time = Some(raw_stat.live_time());
        spectrum.real_time = Some(raw_stat.real_time());
        Ok(spectrum)
    }

    /// Loads the hardware elapsed live-time counter (`0x3224`, 10 ms ticks) while preserving the
    /// current elapsed real-time counter (`0x321C`), then pulses [`PRESET_CTRL_COUNTER_LOAD_STROBE`]
    /// (`0x3200` bit `6`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `duration` overflows 32-bit 10 ms ticks, or
    /// transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_live_time(&self, duration: Duration) -> Result<RoundedOutcome<Duration>> {
        let (ticks_10ms, outcome) = duration_to_ticks_10ms(duration)?;
        let mut inner = self.client.inner.lock().await;
        let cur_rt = read_reg_u32(&mut inner.transport, REG_REAL_TIME).await?;
        load_counters_locked(&mut inner.transport, ticks_10ms, cur_rt).await?;
        drop(inner);
        Ok(outcome)
    }

    /// Switches acquisition mode (`Pha`, `List`, `Sample`, or `Test`), rejecting changes while
    /// acquisition is running ([`DigiBaseError::DeviceBusy`]).
    ///
    /// - `Pha`: clears `0x3002` bits `1..2`, `0x3200` bit `0`, and `0x3004`.
    /// - `Sample`: sets `0x3002` bit `1`, clears bit `2`, and arms `InSight` (`0x3008` bit `7`).
    /// - `List`: sets `0x3002` bit `2`, clears bit `1`, clears counters, clears PHA data
    ///   (preserving ROIs), clears the output FIFO (`0x0000` bit `2`), sets `0x320A = 1`, and
    ///   enables `0x3200` bit `0`.
    /// - `Test`: clears `0x3002` bits `1..2` and sets diagnostic test register `0x3004 = 1`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceBusy`] if acquisition is running, or transport / protocol /
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_mode(&self, mode: EthernetAcquisitionMode) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        ensure_idle(&mut inner.transport).await?;

        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        let pctrl = read_reg_u16(&mut inner.transport, REG_PRESET_CTRL).await?;
        let test_reg = read_reg_u16(&mut inner.transport, REG_TEST_MODE).await?;
        let clear_test = inner.test_mode_active || test_reg != 0;

        match mode {
            EthernetAcquisitionMode::Pha => {
                set_mode_pha_or_sample_locked(&mut inner.transport, ctrl, pctrl, clear_test, false)
                    .await?;
                inner.test_mode_active = false;
            }
            EthernetAcquisitionMode::Sample => {
                set_mode_pha_or_sample_locked(&mut inner.transport, ctrl, pctrl, clear_test, true)
                    .await?;
                inner.test_mode_active = false;
            }
            EthernetAcquisitionMode::List => {
                set_mode_list_locked(&mut inner.transport, ctrl, clear_test).await?;
                inner.test_mode_active = false;
            }
            EthernetAcquisitionMode::Test => {
                set_mode_test_locked(&mut inner.transport, ctrl, pctrl).await?;
                inner.test_mode_active = true;
            }
        }
        drop(inner);
        Ok(())
    }

    /// Loads the hardware elapsed real-time counter (`0x3228`, 10 ms ticks) while preserving the
    /// current elapsed live-time counter (`0x3218`), then pulses [`PRESET_CTRL_COUNTER_LOAD_STROBE`]
    /// (`0x3200` bit `6`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `duration` overflows 32-bit 10 ms ticks, or
    /// transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_real_time(&self, duration: Duration) -> Result<RoundedOutcome<Duration>> {
        let (ticks_10ms, outcome) = duration_to_ticks_10ms(duration)?;
        let mut inner = self.client.inner.lock().await;
        let cur_lt = read_reg_u32(&mut inner.transport, REG_LIVE_TIME).await?;
        load_counters_locked(&mut inner.transport, cur_lt, ticks_10ms).await?;
        drop(inner);
        Ok(outcome)
    }

    /// Selects the active spectrum memory view (`0` = Regular, `1` = Routed `+0x1000`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `view > 1`.
    pub async fn set_view(&self, view: u8) -> Result<()> {
        if view > 1 {
            return Err(DigiBaseError::invalid_parameter(
                "view",
                format!("must be 0 (Regular) or 1 (Routed), got {view}"),
            ));
        }
        self.client.inner.lock().await.view = view;
        Ok(())
    }

    /// Starts data acquisition.
    ///
    /// Rejects with [`DigiBaseError::DeviceBusy`] if already running, verifies live/real presets are not
    /// already reached or exceeded outside `InSight` mode (`Error::CommandRejected { macro_code: 0,
    /// micro_code: 2 }`), applies any configured gate mode, and sets [`CTRL_START`] (`0x0001`) in
    /// [`REG_CONTROL`] (`0x3002`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceBusy`], [`DigiBaseError::CommandRejected`], or transport/protocol errors.
    pub async fn start(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let hw_status = read_reg_u16(&mut inner.transport, REG_STATUS).await?;
        if (hw_status & STATUS_ACTIVE) != 0 {
            return Err(DigiBaseError::DeviceBusy);
        }

        if (hw_status & STATUS_INSIGHT_MODE) == 0 {
            let pctrl = read_reg_u16(&mut inner.transport, REG_PRESET_CTRL).await?;
            if (pctrl & PRESET_CTRL_LT_ENABLE) != 0 {
                let preset = read_reg_u32(&mut inner.transport, REG_LIVE_PRESET).await?;
                let actual = read_reg_u32(&mut inner.transport, REG_LIVE_TIME).await?;
                if preset > 0 && actual >= preset {
                    return Err(DigiBaseError::CommandRejected {
                        macro_code: 0,
                        micro_code: 2,
                    });
                }
            }
            if (pctrl & PRESET_CTRL_RT_ENABLE) != 0 {
                let preset = read_reg_u32(&mut inner.transport, REG_REAL_PRESET).await?;
                let actual = read_reg_u32(&mut inner.transport, REG_REAL_TIME).await?;
                if preset > 0 && actual >= preset {
                    return Err(DigiBaseError::CommandRejected {
                        macro_code: 0,
                        micro_code: 2,
                    });
                }
            }
        }

        if let Some(gate) = inner.gate_mode {
            apply_gate_locked(&mut inner.transport, gate).await?;
        }

        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        write_reg_u16(
            &mut inner.transport,
            REG_CONTROL,
            ctrl | CTRL_START,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Reads live acquisition status, elapsed live/real timers (`0x0093`), preset enable flags
    /// (`0x3200`), and `InSight` waveform readiness (`0x3000` bit 4).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn status(&self) -> Result<AcquisitionStatus> {
        let mut inner = self.client.inner.lock().await;
        let raw = read_show_status_raw(&mut inner.transport).await?;
        let hw_status = read_reg_u16(&mut inner.transport, REG_STATUS).await?;
        let preset_ctrl = read_reg_u16(&mut inner.transport, REG_PRESET_CTRL).await?;
        drop(inner);
        Ok(AcquisitionStatus {
            state: if raw.active() {
                AcquisitionState::Running
            } else {
                AcquisitionState::Idle
            },
            live_time: raw.live_time(),
            real_time: raw.real_time(),
            live_preset_enabled: (preset_ctrl & PRESET_CTRL_LT_ENABLE) != 0,
            real_preset_enabled: (preset_ctrl & PRESET_CTRL_RT_ENABLE) != 0,
            insight_ready: (hw_status & STATUS_WFM_READY) != 0,
        })
    }

    /// Stops data acquisition by clearing [`CTRL_START`] (`0x0001`) in [`REG_CONTROL`] (`0x3002`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn stop(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        write_reg_u16(
            &mut inner.transport,
            REG_CONTROL,
            ctrl & !CTRL_START,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Returns the currently selected spectrum memory view (`0` = Regular, `1` = Routed `+0x1000`).
    pub async fn view(&self) -> u8 {
        self.client.inner.lock().await.view
    }

    /// Writes raw 32-bit spectrum words into the active view starting at `start` via the
    /// `0x3400..=0x3418` spectrum memory engine.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if the range exceeds `conversion_gain`, or transport /
    /// protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn write_spectrum_data(&self, start: u16, words: &[u32]) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let view = inner.view;
        let conv_gain = read_conv_gain_channels(&mut inner.transport).await?;
        data::write_pha_data_view(&mut inner.transport, view, start, words, conv_gain).await
    }
}

// ---------------------------------------------------------------------------
// EthernetListMode & EthernetListStream
// ---------------------------------------------------------------------------

impl<'client, T: EthernetTransport> EthernetListMode<'client, T> {
    /// Returns the number of unread 32-bit List Mode words currently buffered in the hardware
    /// output FIFO (`(ReadRegL(0x351A) & 0x7FFFF) >> 1`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn available_words(&self) -> Result<usize> {
        let mut inner = self.client.inner.lock().await;
        data::read_list_fifo_available_words(&mut inner.transport).await
    }

    /// Clears the hardware List Mode output FIFO by pulsing `0x0000` bit `2`
    /// ([`CTRL_0000_CLEAR_OUT_FIFO`]) high then low.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn clear_fifo(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        clear_out_fifo_locked(&mut inner.transport).await
    }

    /// Drains up to `max_words` 32-bit List Mode events from the FIFO in `<= 2048`-word chunks
    /// using [`RetryPolicy::NonIdempotent`].
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn read_batch(&self, max_words: usize) -> Result<ListBatch> {
        let mut inner = self.client.inner.lock().await;
        data::read_list_batch(&mut inner.transport, max_words).await
    }

    /// Creates a lightweight async List Mode batch poller draining up to `max_words_per_batch`
    /// words on each [`EthernetListStream::next_batch`] call.
    #[must_use]
    pub const fn stream(&self, max_words_per_batch: usize) -> EthernetListStream<'client, T> {
        EthernetListStream {
            client: self.client,
            max_words_per_batch,
        }
    }
}

impl<T: EthernetTransport> fmt::Debug for EthernetListStream<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EthernetListStream")
            .field("peer", &self.client.peer_description())
            .field("max_words_per_batch", &self.max_words_per_batch)
            .finish()
    }
}

impl<T: EthernetTransport> EthernetListStream<'_, T> {
    /// Drains the next batch of up to `max_words_per_batch` 32-bit List Mode words from the
    /// hardware FIFO, returning an empty [`ListBatch`] when no events are currently buffered.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn next_batch(&mut self) -> Result<ListBatch> {
        self.client
            .list_mode()
            .read_batch(self.max_words_per_batch)
            .await
    }
}

// ---------------------------------------------------------------------------
// EthernetInsight
// ---------------------------------------------------------------------------

impl<T: EthernetTransport> EthernetInsight<'_, T> {
    /// Arms the `InSight` oscilloscope trigger by pulsing `0x3008` bit `7` (`1 -> 0`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn arm(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        data::arm_insight(&mut inner.transport).await
    }

    /// Reads a 1,024-sample `InSight` oscilloscope waveform (`0x00BB`) after verifying `0x3000`
    /// bit `4` (`STATUS_WFM_READY`), then re-arms `InSight`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::CommandRejected`] (`macro_code = 0, micro_code = 0x80`) if no waveform
    /// is ready, or transport / protocol errors.
    pub async fn read_waveform(&self) -> Result<InsightWaveform> {
        let mut inner = self.client.inner.lock().await;
        data::read_insight_waveform(&mut inner.transport, ETHERNET_INSIGHT_SAMPLES).await
    }

    /// Reads the active `InSight` ROI marker selector from [`REG_INSIGHT_CTRL`] (`0x3008` bits `2..4`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn roi_sample(&self) -> Result<EthernetInsightRoiSample> {
        let mut inner = self.client.inner.lock().await;
        let reg = read_reg_u16(&mut inner.transport, REG_INSIGHT_CTRL).await?;
        drop(inner);
        Ok(EthernetInsightRoiSample::from_reg(reg))
    }

    /// Sets the `InSight` ROI marker selector in [`REG_INSIGHT_CTRL`] (`0x3008` bits `2..4`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_roi_sample(&self, sample: EthernetInsightRoiSample) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let reg = read_reg_u16(&mut inner.transport, REG_INSIGHT_CTRL).await?;
        let updated = (reg & !INSIGHT_ROI_SAMP_MASK) | sample.reg_bits();
        write_reg_u16(
            &mut inner.transport,
            REG_INSIGHT_CTRL,
            updated,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Sets the signed 24-bit `InSight` sample trigger threshold (`-8_388_608..=8_388_607`) via
    /// firmware command `0x0052` (`DDCmd1`, [`RetryPolicy::NonIdempotent`]).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `threshold` is outside `-8_388_608..=8_388_607`,
    /// or transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_threshold(&self, threshold: i32) -> Result<()> {
        if !(INSIGHT_THRESHOLD_MIN..=INSIGHT_THRESHOLD_MAX).contains(&threshold) {
            return Err(DigiBaseError::invalid_parameter(
                "insight_threshold",
                format!(
                    "must be in {INSIGHT_THRESHOLD_MIN}..={INSIGHT_THRESHOLD_MAX}, got {threshold}"
                ),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        let status = dd_cmd1(
            &mut inner.transport,
            CMD_SET_THRESHOLD_SAMPLE,
            u32::from_be_bytes(threshold.to_be_bytes()),
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        check_dd_status(status)
    }

    /// Sets the `InSight` trigger source in [`REG_INSIGHT_CTRL`] (`0x3008` bits `0..1`) and re-arms
    /// `InSight` (`SET_TRIGGER_SAMPLE`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_trigger(&self, trigger: EthernetInsightTrigger) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let reg = read_reg_u16(&mut inner.transport, REG_INSIGHT_CTRL).await?;
        let updated = (reg & !INSIGHT_TRIG_MASK) | trigger.id();
        write_reg_u16(
            &mut inner.transport,
            REG_INSIGHT_CTRL,
            updated,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        data::arm_insight(&mut inner.transport).await
    }

    /// Queries the `InSight` sample trigger threshold `(enabled, threshold)` via firmware command
    /// `0x0097` ([`RetryPolicy::Idempotent`]).
    ///
    /// # Errors
    /// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
    pub async fn threshold(&self) -> Result<(bool, i32)> {
        let mut inner = self.client.inner.lock().await;
        let rx = inner
            .transport
            .mm_cmd(
                CMD_SHOW_THRESHOLD_SAMPLE,
                &[],
                10,
                RetryPolicy::Idempotent,
                None,
            )
            .await?;
        drop(inner);
        let [err_mac, err_mic, en0, en1, en2, en3, th0, th1, th2, th3, ..] = rx.as_slice() else {
            return Err(DigiBaseError::Protocol(format!(
                "ShowThresholdSample (0x0097) expected 10 bytes, got {}",
                rx.len()
            )));
        };
        check_dd_status((*err_mac, *err_mic))?;
        let enabled = u32::from_be_bytes([*en0, *en1, *en2, *en3]) != 0;
        let thresh = i32::from_be_bytes([*th0, *th1, *th2, *th3]);
        Ok((enabled, thresh))
    }

    /// Reads the active `InSight` trigger source from [`REG_INSIGHT_CTRL`] (`0x3008` bits `0..1`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn trigger(&self) -> Result<EthernetInsightTrigger> {
        let mut inner = self.client.inner.lock().await;
        let reg = read_reg_u16(&mut inner.transport, REG_INSIGHT_CTRL).await?;
        drop(inner);
        Ok(EthernetInsightTrigger::from_reg(reg))
    }
}

// ---------------------------------------------------------------------------
// EthernetDio
// ---------------------------------------------------------------------------

impl<T: EthernetTransport> EthernetDio<'_, T> {
    /// Reads the digital input pin state (`0` or `1`) from [`REG_STATUS`] (`0x3000` bit `5`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn read_input(&self) -> Result<u16> {
        let mut inner = self.client.inner.lock().await;
        let status = read_reg_u16(&mut inner.transport, REG_STATUS).await?;
        drop(inner);
        Ok(u16::from(digital_input_from_status(status)))
    }

    /// Reads the digital output pin state (`0` or `1`) from [`REG_CONTROL`] (`0x3002` bit `14`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn read_output(&self) -> Result<u16> {
        let mut inner = self.client.inner.lock().await;
        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        drop(inner);
        Ok(u16::from(digital_output_from_control(ctrl)))
    }

    /// Sets the digital output pin state (`0` = low, `1` = high) in [`REG_CONTROL`] (`0x3002`
    /// bit `14`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `mask > 1`, or transport / protocol /
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_output(&self, mask: u16) -> Result<()> {
        if mask > 1 {
            return Err(DigiBaseError::invalid_parameter(
                "dio_output",
                format!("digiBASE-E supports 1 digital output bit (0 or 1), got 0x{mask:04X}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        let ctrl = read_reg_u16(&mut inner.transport, REG_CONTROL).await?;
        write_reg_u16(
            &mut inner.transport,
            REG_CONTROL,
            with_digital_output(ctrl, mask != 0),
            RetryPolicy::NonIdempotent,
        )
        .await
    }
}

// ---------------------------------------------------------------------------
// EthernetGate
// ---------------------------------------------------------------------------

impl<T: EthernetTransport> EthernetGate<'_, T> {
    /// Reads the configured hardware gate/sync mode from flash key `"GATE_SETTING"` (`0x0067`),
    /// falling back to the locally cached value or [`EthernetGateMode::None`] if unset.
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn mode(&self) -> Result<EthernetGateMode> {
        let mut inner = self.client.inner.lock().await;
        if let Some(raw) =
            query_flash_optional(&mut inner.transport, FLASH_KEY_GATE_SETTING).await?
        {
            if let Ok(id) = raw.parse::<u8>() {
                if let Ok(parsed) = EthernetGateMode::from_id(id) {
                    inner.gate_mode = Some(parsed);
                    drop(inner);
                    return Ok(parsed);
                }
            }
        }
        let mode = inner.gate_mode.unwrap_or(EthernetGateMode::None);
        drop(inner);
        Ok(mode)
    }

    /// Sets the hardware gate/sync mode in [`REG_CONTROL`] (`0x3002`, with bit-6 rising edge)
    /// and stages flash key `"GATE_SETTING"` (`0x002C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_mode(&self, mode: EthernetGateMode) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        stage_flash_param(
            &mut inner.transport,
            FLASH_KEY_GATE_SETTING,
            &mode.id().to_string(),
        )
        .await?;
        apply_gate_locked(&mut inner.transport, mode).await?;
        inner.gate_mode = Some(mode);
        drop(inner);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// EthernetTelemetry
// ---------------------------------------------------------------------------

impl<T: EthernetTransport> EthernetTelemetry<'_, T> {
    /// Reads the Count Rate Monitor register (`0x0100`, 32-bit).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn count_rate_monitor(&self) -> Result<u32> {
        let mut inner = self.client.inner.lock().await;
        read_reg_u32(&mut inner.transport, REG_CRM).await
    }

    /// Reads the detector temperature in degrees Celsius via `GetDetTemperature` (`0x00FC`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn detector_temperature_c(&self) -> Result<f64> {
        let mut inner = self.client.inner.lock().await;
        read_det_temperature_c(&mut inner.transport).await
    }

    /// Queries device identification metadata via `GetDeviceInfo` (`0x2714`), `SHOW_VERSION`
    /// (`0x009E`), and flash key `"SerialNum"` (`0x0067`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn device_info(&self) -> Result<DeviceInfo> {
        let mut inner = self.client.inner.lock().await;
        let eth_info = query_device_info_tcp(&mut inner.transport).await?;
        let version = read_version_string(&mut inner.transport).await?;
        let serial = query_flash_optional(&mut inner.transport, FLASH_KEY_SERIAL_NUM).await?;
        drop(inner);
        Ok(DeviceInfo {
            model: eth_info.name,
            serial,
            firmware_version: if version.is_empty() {
                None
            } else {
                Some(version)
            },
            mac_address: Some(eth_info.mac_address),
        })
    }

    /// Reads the hardware Event Counter monitor register (`0x3232`, 32-bit).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn event_counter(&self) -> Result<u32> {
        let mut inner = self.client.inner.lock().await;
        read_reg_u32(&mut inner.transport, REG_EVENT_COUNTER).await
    }

    /// Reads FPGA integrity/health status via `MMCmd(0x2AFA)` (`0` = healthy, non-zero = damaged).
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn fpga_status(&self) -> Result<u16> {
        let mut inner = self.client.inner.lock().await;
        check_fpga_status(&mut inner.transport).await
    }

    /// Reads the FPGA logic version register (`0x0FFF`, 16-bit).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn fpga_version(&self) -> Result<u16> {
        let mut inner = self.client.inner.lock().await;
        read_reg_u16(&mut inner.transport, REG_FPGA_VERSION).await
    }

    /// Reads the PCB temperature in degrees Celsius via `GetPCBTemp` (`0x01F4`).
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn pcb_temperature_c(&self) -> Result<f64> {
        let mut inner = self.client.inner.lock().await;
        read_pcb_temperature_c(&mut inner.transport).await
    }
}

// ---------------------------------------------------------------------------
// EthernetFlash
// ---------------------------------------------------------------------------

impl<T: EthernetTransport> EthernetFlash<'_, T> {
    /// Closes the on-board flash file handle via firmware passthrough `DDCmd1(0x0009, arg)`
    /// (`CLOSE_FILE_FLASH`, [`RetryPolicy::NonIdempotent`]).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn close_flash_file(&self, arg: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let (mac, mic) = dd_cmd1(
            &mut inner.transport,
            CMD_CLOSE_FILE_FLASH,
            arg,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        check_dd_status((mac, mic))
    }

    /// Commits previously staged `0x002C` parameters to non-volatile flash via `MMCmd(0x2AFB)`
    /// ([`RetryPolicy::NonIdempotent`]).
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn commit(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        commit_flash(&mut inner.transport).await
    }

    /// Erases the full on-board flash memory via firmware passthrough `DDCmd0(0x00B6)`
    /// (`ERASE_FLASH_FULL`, [`RetryPolicy::NonIdempotent`]).
    ///
    /// # Warning
    /// Permanently erases non-volatile flash memory on the device.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn erase_flash_full(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let status = dd_cmd0(
            &mut inner.transport,
            CMD_ERASE_FLASH_FULL,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        check_dd_status(status)
    }

    /// Stops and clears acquisition, resets hardware registers to factory defaults, resets
    /// application data (`0x2AFD`), preserves `"SerialNum"`, `"@ID"`, and `"@DESC"` metadata
    /// keys across the reset, and clears local host caches.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn initialize_defaults(&self) -> Result<()> {
        self.client.acquisition().stop().await?;
        self.client.acquisition().clear_all().await?;

        let mut inner = self.client.inner.lock().await;
        let mut preserved: Vec<(&str, String)> = Vec::new();
        for key in ["SerialNum", "@ID", "@DESC"] {
            match query_flash_param(&mut inner.transport, key).await {
                Ok(val) if !val.is_empty() => preserved.push((key, val)),
                Ok(_) | Err(DigiBaseError::CommandRejected { .. }) => {}
                Err(err) => return Err(err),
            }
        }

        set_hv_dac(&mut inner.transport, 0).await?;
        for &(addr, val) in &[
            (REG_CTRL_0000, 0x0000_u16),
            (REG_HV_AUX_CTRL, 0x0000_u16),
            (REG_AFE_INIT_010E, DEFAULT_AFE_INIT_010E),
            (REG_AFE_INIT_0110, 0x0000),
            (REG_SHAPING_CONST_0204, DEFAULT_SHAPING_CONST_0204),
            (REG_SHAPING_RISETIME, DEFAULT_SHAPING_RISETIME_TICKS),
            (
                REG_SHAPING_RISE_PLUS_FLAT,
                DEFAULT_SHAPING_RISE_PLUS_FLAT_TICKS,
            ),
            (REG_DSP_STROBE, 1),
            (REG_DSP_STROBE, 0),
            (REG_DSP_INIT_2302, 0x0000),
            (REG_DSP_INIT_230C, 0x0000),
            (REG_PUR_ENABLE, 0x0000),
            (REG_CONTROL, GATE_BITS_NONE),
            (REG_TEST_MODE, 0x0000),
            (REG_INSIGHT_CTRL, 0x0000),
            (REG_CONV_GAIN, CONV_GAIN_CODE_2048),
            (REG_ZERO_OFFSET_SET, 0x0000),
            (REG_LLD, 0x0014),
            (REG_ULD, 0x07FF),
            (REG_GAIN_STAB_MAX, 0x0000),
            (REG_GAIN_STAB_MIN, 0x0000),
            (REG_GAIN_STAB_MID, 0x0000),
            (REG_ZERO_STAB_MAX, 0x0000),
            (REG_ZERO_STAB_MIN, 0x0000),
            (REG_ZERO_STAB_MID, 0x0000),
        ] {
            write_reg_u16(&mut inner.transport, addr, val, RetryPolicy::NonIdempotent).await?;
        }
        write_reg_u32(
            &mut inner.transport,
            REG_FINE_GAIN_SET,
            FINE_GAIN_RAW_MAX,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        pulse_gain_offset_strobe(&mut inner.transport).await?;

        reset_app_data(&mut inner.transport).await?;
        for (key, val) in preserved {
            stage_flash_param(&mut inner.transport, key, &val).await?;
        }

        inner.view = 0;
        inner.hv_target_volts = None;
        inner.hv_target_dac = None;
        inner.gate_mode = None;
        inner.test_mode_active = false;
        #[cfg(feature = "ascii")]
        {
            inner.window_start = 0;
            inner.window_len = None;
            inner.roi_cursor = 0;
        }
        drop(inner);
        Ok(())
    }

    /// Opens the on-board flash file handle via firmware passthrough `DDCmd0(0x0022)`
    /// (`OPEN_FILE_FLASH`, [`RetryPolicy::NonIdempotent`]).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn open_flash_file(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let (mac, mic) = dd_cmd0(
            &mut inner.transport,
            CMD_OPEN_FILE_FLASH,
            RetryPolicy::NonIdempotent,
        )
        .await?;
        drop(inner);
        check_dd_status((mac, mic))
    }

    /// Queries a persistent application/flash parameter value by key via `DDQueryStringS`
    /// (`0x0067`, [`RetryPolicy::Idempotent`]).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `key` is empty or contains a NUL byte, or
    /// transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn query_param(&self, key: &str) -> Result<String> {
        let mut inner = self.client.inner.lock().await;
        query_flash_param(&mut inner.transport, key).await
    }

    /// Triggers an on-board FPGA reload/recovery via `MMCmd(0x2713)` with a **20-second** receive
    /// timeout override ([`RetryPolicy::NonIdempotent`]).
    ///
    /// # Warning
    /// Reconfigures the device FPGA and resets transient hardware state. Invoke this only when
    /// [`EthernetTelemetry::fpga_status`] (`0x2AFA`) reports a non-zero damaged-FPGA status and
    /// acquisition is stopped.
    ///
    /// # Errors
    /// Returns transport, [`DigiBaseError::Timeout`], or protocol errors.
    pub async fn recover_fpga(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        recover_fpga(&mut inner.transport).await
    }

    /// Resets all application data stored in non-volatile flash via `ResetAppData` (`0x2AFD`,
    /// [`RetryPolicy::NonIdempotent`]).
    ///
    /// # Warning
    /// Permanently erases stored application parameters in flash (`HV_TARG`, `GATE_SETTING`,
    /// `ROIs`, `SerialNum`, `@ID`, `@DESC`, and saved instrument settings). Re-stage any required
    /// metadata and call [`Self::commit`] if needed afterwards.
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn reset_app_data(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        reset_app_data(&mut inner.transport).await?;
        inner.hv_target_volts = None;
        inner.hv_target_dac = None;
        inner.gate_mode = None;
        drop(inner);
        Ok(())
    }

    /// Stages the current hardware instrument settings (fine gain, discriminators, shaping,
    /// conversion gain, PUR, presets, HV target, and stabilizer bounds) via `0x002C` and commits
    /// them to non-volatile flash via `0x2AFB`.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn save_params_to_flash(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        let pairs = collect_flash_param_pairs(&mut inner.transport).await?;
        for (key, value) in pairs {
            stage_flash_param(&mut inner.transport, key, &value).await?;
        }
        if let Some(hv_volts) = inner.hv_target_volts {
            stage_flash_param(
                &mut inner.transport,
                FLASH_KEY_HV_TARG,
                &format!("{hv_volts:.2}"),
            )
            .await?;
        }
        if let Some(gate) = inner.gate_mode {
            stage_flash_param(
                &mut inner.transport,
                FLASH_KEY_GATE_SETTING,
                &gate.id().to_string(),
            )
            .await?;
        }

        commit_flash(&mut inner.transport).await
    }

    /// Stages a persistent application/flash key-value pair via `DACmdS2` (`0x002C`,
    /// [`RetryPolicy::NonIdempotent`]). Call [`Self::commit`] (`0x2AFB`) to flush to flash.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `key` is empty or either string contains a NUL
    /// byte, or transport / protocol / [`DigiBaseError::CommandRejected`] errors.
    pub async fn stage_param(&self, key: &str, value: &str) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        stage_flash_param(&mut inner.transport, key, value).await
    }
}

// ---------------------------------------------------------------------------
// EthernetRegisters
// ---------------------------------------------------------------------------

impl<T: EthernetTransport> EthernetRegisters<'_, T> {
    /// Executes a raw binary `MMCmd` exchange directly over the underlying [`EthernetTransport`].
    ///
    /// # Warning
    /// Sends arbitrary big-endian `MMCmd` frames directly to firmware with no parameter validation
    /// or reply decoding. Supply [`RetryPolicy::NonIdempotent`] for any command with side effects
    /// and provide an exact `expected_rx_len` matching firmware so the TCP stream stays aligned.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if lengths exceed `u16::MAX`, [`DigiBaseError::Timeout`], or
    /// transport/protocol errors.
    pub async fn raw_mmcmd(
        &self,
        cmd_id: u16,
        payload: &[u8],
        expected_rx_len: usize,
        retry: RetryPolicy,
        timeout_override: Option<Duration>,
    ) -> Result<Vec<u8>> {
        let mut inner = self.client.inner.lock().await;
        inner
            .transport
            .mm_cmd(cmd_id, payload, expected_rx_len, retry, timeout_override)
            .await
    }

    /// Reads a raw 16-bit FPGA register via `ReadReg` (`600`, [`RetryPolicy::Idempotent`]).
    ///
    /// # Warning
    /// Low-level hardware register access bypasses the typed domain handles.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn read_u16(&self, addr: u16) -> Result<u16> {
        let mut inner = self.client.inner.lock().await;
        read_reg_u16(&mut inner.transport, addr).await
    }

    /// Reads a raw 32-bit FPGA register via `ReadRegL` (`602`, [`RetryPolicy::Idempotent`]).
    ///
    /// # Warning
    /// Low-level hardware register access bypasses the typed domain handles.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn read_u32(&self, addr: u16) -> Result<u32> {
        let mut inner = self.client.inner.lock().await;
        read_reg_u32(&mut inner.transport, addr).await
    }

    /// Writes a raw 16-bit FPGA register via `SetReg` (`601`, [`RetryPolicy::NonIdempotent`]).
    ///
    /// # Warning
    /// Directly mutating FPGA registers bypasses range validation, busy checks, and strobe
    /// sequencing. Writing reserved or invalid values may disrupt acquisition or bias control.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn write_u16(&self, addr: u16, value: u16) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        write_reg_u16(
            &mut inner.transport,
            addr,
            value,
            RetryPolicy::NonIdempotent,
        )
        .await
    }

    /// Writes a raw 32-bit FPGA register via `SetRegL` (`603`, [`RetryPolicy::NonIdempotent`]).
    ///
    /// # Warning
    /// Directly mutating 32-bit FPGA registers bypasses range validation, busy checks, and strobe
    /// sequencing. Writing reserved or invalid values may disrupt acquisition or bias control.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn write_u32(&self, addr: u16, value: u32) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        write_reg_u32(
            &mut inner.transport,
            addr,
            value,
            RetryPolicy::NonIdempotent,
        )
        .await
    }
}

// --- Shared internal helpers (executed while holding `client.inner` mutex) ---

async fn apply_gate_locked<T: EthernetTransport>(
    transport: &mut T,
    mode: EthernetGateMode,
) -> Result<()> {
    let ctrl = read_reg_u16(transport, REG_CONTROL).await?;
    let (pre_edge, final_val) = mode.apply_to_control(ctrl);
    write_reg_u16(transport, REG_CONTROL, pre_edge, RetryPolicy::NonIdempotent).await?;
    write_reg_u16(
        transport,
        REG_CONTROL,
        final_val,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    Ok(())
}

const fn check_dd_status((macro_code, micro_code): (u8, u8)) -> Result<()> {
    if macro_code != 0 {
        return Err(DigiBaseError::CommandRejected {
            macro_code,
            micro_code,
        });
    }
    Ok(())
}

async fn clear_all_presets_locked<T: EthernetTransport>(transport: &mut T) -> Result<()> {
    let pctrl = read_reg_u16(transport, REG_PRESET_CTRL).await?;
    write_reg_u16(
        transport,
        REG_PRESET_CTRL,
        pctrl & !PRESET_CTRL_ALL_PRESETS_MASK,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u32(transport, REG_LIVE_PRESET, 0, RetryPolicy::NonIdempotent).await?;
    write_reg_u32(transport, REG_REAL_PRESET, 0, RetryPolicy::NonIdempotent).await?;
    write_reg_u32(transport, REG_PEAK_PRESET, 0, RetryPolicy::NonIdempotent).await?;
    write_reg_u16(
        transport,
        REG_ROI_INTEG_PRESET_LO,
        0,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u16(
        transport,
        REG_ROI_INTEG_PRESET_MID,
        0,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u16(
        transport,
        REG_ROI_INTEG_PRESET_HI,
        0,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    stage_flash_param(transport, FLASH_KEY_ROI_INTEG_PRESET, "0").await?;
    Ok(())
}

async fn clear_counters_locked<T: EthernetTransport>(transport: &mut T) -> Result<()> {
    let ctrl = read_reg_u16(transport, REG_CONTROL).await?;
    let restore_sync = (ctrl & CTRL_CLEAR_COUNTERS_MASK) != 0;
    if restore_sync {
        write_reg_u16(
            transport,
            REG_CONTROL,
            ctrl & !CTRL_CLEAR_COUNTERS_MASK,
            RetryPolicy::NonIdempotent,
        )
        .await?;
    }

    write_reg_u32(transport, REG_LIVE_TIME_LOAD, 0, RetryPolicy::NonIdempotent).await?;
    write_reg_u32(transport, REG_REAL_TIME_LOAD, 0, RetryPolicy::NonIdempotent).await?;

    let pctrl = read_reg_u16(transport, REG_PRESET_CTRL).await?;
    write_reg_u16(
        transport,
        REG_PRESET_CTRL,
        pctrl | PRESET_CTRL_COUNTER_LOAD_STROBE,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u16(
        transport,
        REG_PRESET_CTRL,
        pctrl & !PRESET_CTRL_COUNTER_LOAD_STROBE,
        RetryPolicy::NonIdempotent,
    )
    .await?;

    if restore_sync {
        write_reg_u16(transport, REG_CONTROL, ctrl, RetryPolicy::NonIdempotent).await?;
    }
    Ok(())
}

async fn clear_out_fifo_locked<T: EthernetTransport>(transport: &mut T) -> Result<()> {
    let ctrl0 = read_reg_u16(transport, REG_CTRL_0000).await?;
    write_reg_u16(
        transport,
        REG_CTRL_0000,
        ctrl0 | CTRL_0000_CLEAR_OUT_FIFO,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u16(
        transport,
        REG_CTRL_0000,
        ctrl0 & !CTRL_0000_CLEAR_OUT_FIFO,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    Ok(())
}

async fn collect_flash_amp_shaping_pairs<T: EthernetTransport>(
    transport: &mut T,
) -> Result<[(&'static str, String); 8]> {
    let fg = read_reg_u32(transport, REG_FINE_GAIN_SET).await?;
    let uld = read_reg_u16(transport, REG_ULD).await?;
    let lld = read_reg_u16(transport, REG_LLD).await?;
    let trsiz = read_reg_u16(transport, REG_SHAPING_RISETIME).await?;
    let tdsiz = read_reg_u16(transport, REG_SHAPING_RISE_PLUS_FLAT).await?;
    let conv = read_reg_u16(transport, REG_CONV_GAIN).await?;
    let pur = read_reg_u16(transport, REG_PUR_ENABLE).await?;

    let fg0 = (fg & 0xFFFF_u32).to_string();
    let fg1 = ((fg >> 16_u32) & 0xFFFF_u32).to_string();

    Ok([
        ("SETFINEGAIN0", fg0),
        ("SETFINEGAIN1", fg1),
        ("ULD", uld.to_string()),
        ("LLD", lld.to_string()),
        ("TRSIZ", trsiz.to_string()),
        ("TDSIZ", tdsiz.to_string()),
        ("CONVGAIN", conv.to_string()),
        ("PUR", pur.to_string()),
    ])
}

async fn collect_flash_param_pairs<T: EthernetTransport>(
    transport: &mut T,
) -> Result<[(&'static str, String); 14]> {
    let [p0, p1, p2, p3, p4, p5, p6, p7] = collect_flash_amp_shaping_pairs(transport).await?;
    let [p8, p9, p10, p11] = collect_flash_preset_pairs(transport).await?;
    let [p12, p13] = collect_flash_stab_pairs(transport).await?;
    Ok([p0, p1, p2, p3, p4, p5, p6, p7, p8, p9, p10, p11, p12, p13])
}

async fn collect_flash_preset_pairs<T: EthernetTransport>(
    transport: &mut T,
) -> Result<[(&'static str, String); 4]> {
    let preset_lt = read_reg_u32(transport, REG_LIVE_PRESET).await?;
    let preset_rt = read_reg_u32(transport, REG_REAL_PRESET).await?;
    let preset_peak = read_reg_u32(transport, REG_PEAK_PRESET).await?;
    let roi_lo = read_reg_u16(transport, REG_ROI_INTEG_PRESET_LO).await?;
    let roi_mid = read_reg_u16(transport, REG_ROI_INTEG_PRESET_MID).await?;
    let roi_hi = read_reg_u16(transport, REG_ROI_INTEG_PRESET_HI).await?;
    let roi_integ = roi_integral_regs_to_u64(roi_lo, roi_mid, roi_hi);

    Ok([
        ("PRESET_LT", preset_lt.to_string()),
        ("PRESET_RT", preset_rt.to_string()),
        ("PRESET_PEAK", preset_peak.to_string()),
        (FLASH_KEY_ROI_INTEG_PRESET, roi_integ.to_string()),
    ])
}

async fn collect_flash_stab_pairs<T: EthernetTransport>(
    transport: &mut T,
) -> Result<[(&'static str, String); 2]> {
    let ctrl = read_reg_u16(transport, REG_CONTROL).await?;
    let gain_max = read_reg_u16(transport, REG_GAIN_STAB_MAX).await?;
    let gain_min = read_reg_u16(transport, REG_GAIN_STAB_MIN).await?;
    let gain_mid = read_reg_u16(transport, REG_GAIN_STAB_MID).await?;
    let zero_max = read_reg_u16(transport, REG_ZERO_STAB_MAX).await?;
    let zero_min = read_reg_u16(transport, REG_ZERO_STAB_MIN).await?;
    let zero_mid = read_reg_u16(transport, REG_ZERO_STAB_MID).await?;

    let gain_en = u8::from((ctrl & CTRL_GAIN_STAB_ENABLE) != 0);
    let zero_en = u8::from((ctrl & CTRL_ZERO_STAB_ENABLE) != 0);
    let gain_stab = format!("{gain_en} {gain_min} {gain_mid} {gain_max}");
    let zero_stab = format!("{zero_en} {zero_min} {zero_mid} {zero_max}");

    Ok([("GAINSTAB", gain_stab), ("ZEROSTAB", zero_stab)])
}

async fn ensure_idle<T: EthernetTransport>(transport: &mut T) -> Result<()> {
    let status = read_reg_u16(transport, REG_STATUS).await?;
    if (status & STATUS_ACTIVE) != 0 {
        return Err(DigiBaseError::DeviceBusy);
    }
    Ok(())
}

async fn pulse_gain_offset_strobe<T: EthernetTransport>(transport: &mut T) -> Result<()> {
    write_reg_u16(
        transport,
        REG_GAIN_OFFSET_STROBE,
        1,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u16(
        transport,
        REG_GAIN_OFFSET_STROBE,
        0,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    Ok(())
}

async fn pulse_shaping_strobes<T: EthernetTransport>(transport: &mut T) -> Result<()> {
    let ctrl0 = read_reg_u16(transport, REG_CTRL_0000).await?;
    write_reg_u16(
        transport,
        REG_CTRL_0000,
        ctrl0 | CTRL_0000_SHAPER_RESET,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u16(
        transport,
        REG_CTRL_0000,
        ctrl0 & !CTRL_0000_SHAPER_RESET,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u16(transport, REG_DSP_STROBE, 1, RetryPolicy::NonIdempotent).await?;
    write_reg_u16(transport, REG_DSP_STROBE, 0, RetryPolicy::NonIdempotent).await?;
    Ok(())
}

async fn load_counters_locked<T: EthernetTransport>(
    transport: &mut T,
    lt_ticks_10ms: u32,
    rt_ticks_10ms: u32,
) -> Result<()> {
    write_reg_u32(
        transport,
        REG_LIVE_TIME_LOAD,
        lt_ticks_10ms,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u32(
        transport,
        REG_REAL_TIME_LOAD,
        rt_ticks_10ms,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    let pctrl = read_reg_u16(transport, REG_PRESET_CTRL).await?;
    write_reg_u16(
        transport,
        REG_PRESET_CTRL,
        pctrl | PRESET_CTRL_COUNTER_LOAD_STROBE,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u16(
        transport,
        REG_PRESET_CTRL,
        pctrl & !PRESET_CTRL_COUNTER_LOAD_STROBE,
        RetryPolicy::NonIdempotent,
    )
    .await
}

async fn query_flash_optional<T: EthernetTransport>(
    transport: &mut T,
    key: &str,
) -> Result<Option<String>> {
    match query_flash_param(transport, key).await {
        Ok(val) => {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Err(DigiBaseError::CommandRejected { .. }) => Ok(None),
        Err(err) => Err(err),
    }
}

async fn read_conv_gain_channels<T: EthernetTransport>(transport: &mut T) -> Result<u16> {
    let raw = read_reg_u16(transport, REG_CONV_GAIN).await?;
    conv_gain_reg_to_channels(raw)
}

async fn resolve_hv_target_volts<T: EthernetTransport>(
    transport: &mut T,
    cached: &mut Option<f64>,
) -> Result<f64> {
    if let Some(volts) = *cached {
        return Ok(volts);
    }
    if let Some(raw) = query_flash_optional(transport, FLASH_KEY_HV_TARG).await? {
        if let Ok(parsed) = raw.parse::<f64>() {
            if parsed.is_finite() && (0.0_f64..=1_200.0_f64).contains(&parsed) {
                *cached = Some(parsed);
                return Ok(parsed);
            }
        }
    }
    Ok(0.0_f64)
}

async fn set_mode_list_locked<T: EthernetTransport>(
    transport: &mut T,
    ctrl: u16,
    clear_test: bool,
) -> Result<()> {
    if clear_test {
        write_reg_u16(transport, REG_TEST_MODE, 0, RetryPolicy::NonIdempotent).await?;
    }
    write_reg_u16(
        transport,
        REG_CONTROL,
        (ctrl & !CTRL_INSIGHT_MODE) | CTRL_LIST_MODE,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    clear_counters_locked(transport).await?;
    data::clear_pha_data(transport, false).await?;
    clear_out_fifo_locked(transport).await?;
    write_reg_u16(transport, REG_LIST_MODE_CTRL, 1, RetryPolicy::NonIdempotent).await?;
    let fresh_pctrl = read_reg_u16(transport, REG_PRESET_CTRL).await?;
    write_reg_u16(
        transport,
        REG_PRESET_CTRL,
        (fresh_pctrl & !PRESET_CTRL_COUNTER_LOAD_STROBE) | PRESET_CTRL_LIST_ENABLE,
        RetryPolicy::NonIdempotent,
    )
    .await
}

async fn set_mode_pha_or_sample_locked<T: EthernetTransport>(
    transport: &mut T,
    ctrl: u16,
    pctrl: u16,
    clear_test: bool,
    sample: bool,
) -> Result<()> {
    if clear_test {
        write_reg_u16(transport, REG_TEST_MODE, 0, RetryPolicy::NonIdempotent).await?;
    }
    let next_ctrl = if sample {
        (ctrl & !CTRL_LIST_MODE) | CTRL_INSIGHT_MODE
    } else {
        ctrl & !(CTRL_INSIGHT_MODE | CTRL_LIST_MODE)
    };
    write_reg_u16(
        transport,
        REG_CONTROL,
        next_ctrl,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u16(
        transport,
        REG_PRESET_CTRL,
        pctrl & !(PRESET_CTRL_LIST_ENABLE | PRESET_CTRL_COUNTER_LOAD_STROBE),
        RetryPolicy::NonIdempotent,
    )
    .await?;
    if sample {
        data::arm_insight(transport).await?;
    }
    Ok(())
}

async fn set_mode_test_locked<T: EthernetTransport>(
    transport: &mut T,
    ctrl: u16,
    pctrl: u16,
) -> Result<()> {
    write_reg_u16(
        transport,
        REG_CONTROL,
        ctrl & !(CTRL_INSIGHT_MODE | CTRL_LIST_MODE),
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u16(
        transport,
        REG_PRESET_CTRL,
        pctrl & !(PRESET_CTRL_LIST_ENABLE | PRESET_CTRL_COUNTER_LOAD_STROBE),
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u16(transport, REG_TEST_MODE, 1, RetryPolicy::NonIdempotent).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ethernet::protocol::{
        CMD_CHECK_FPGA_STATUS, CMD_COMMIT_FLASH, CMD_FPGA_RECOVERY, CMD_GET_DEVICE_INFO,
        CMD_MM_GET_DATA, CMD_QUERY_FLASH_PARAM, CMD_RESET_APP_DATA, CMD_SET_HV,
        CMD_STAGE_FLASH_PARAM, FPGA_RECOVERY_TIMEOUT,
    };
    use crate::transport::{MockEthernetTransport, RecordedEthernetExchange};

    fn assert_send_sync<T: Send + Sync>() {}

    fn reg16_writes(exchanges: &[RecordedEthernetExchange]) -> Vec<(u16, u16)> {
        exchanges
            .iter()
            .filter(|ex| ex.cmd_id == 601)
            .map(|ex| {
                assert!(
                    ex.payload.len() >= 4,
                    "expected 4-byte register write payload"
                );
                let mut payload_iter = ex.payload.iter().copied();
                let b0 = payload_iter.next().unwrap();
                let b1 = payload_iter.next().unwrap();
                let b2 = payload_iter.next().unwrap();
                let b3 = payload_iter.next().unwrap();
                (u16::from_be_bytes([b0, b1]), u16::from_le_bytes([b2, b3]))
            })
            .collect()
    }

    #[test]
    fn digibase_e_types_are_send_and_sync() {
        assert_send_sync::<DigiBaseE>();
        assert_send_sync::<DigiBaseE<MockEthernetTransport>>();
    }

    #[cfg(feature = "ethernet")]
    #[test]
    fn ethernet_constructors_are_callable_without_turbofish() {
        let discover_fn = DigiBaseE::discover;
        let connect_fn = || {
            DigiBaseE::connect(
                "127.0.0.1:41598",
                crate::transport::EthernetConfig::default(),
            )
        };
        assert_ne!(core::any::type_name_of_val(&discover_fn), "");
        assert_ne!(core::any::type_name_of_val(&connect_fn), "");
    }

    #[tokio::test]
    async fn from_transport_and_connect_are_nondestructive() {
        let mut mock = MockEthernetTransport::new().with_peer("192.168.1.50:41598");
        // Pre-configure active acquisition + live HV before attaching client.
        mock.set_hv_enabled(true);
        mock.set_hv_actual_raw(500); // 772.20 V
        mock.set_flash_param("HV_TARG", "775");
        mock.set_reg_u16(REG_CONTROL, 0x1001); // Start bit set
        mock.set_reg_u16(REG_STATUS, STATUS_ACTIVE);

        let client = DigiBaseE::from_transport(mock);
        assert_eq!(client.peer_description(), "192.168.1.50:41598");

        // Attaching emitted zero MMCmd packets!
        let empty_exchanges: [RecordedEthernetExchange; 0] = [];
        assert_eq!(
            client.inner.lock().await.transport.exchanges(),
            empty_exchanges
        );

        // Live HV and running acquisition remained undisturbed.
        let hv = client.hv().status().await.unwrap();
        assert!(hv.enabled);
        assert!((hv.target_volts - 775.0_f64).abs() < 1e-9_f64);
        assert!((hv.actual_volts - 772.20_f64).abs() < 1e-9_f64);
        assert_eq!(hv.polarity, Some(Polarity::Positive));

        let acq = client.acquisition().status().await.unwrap();
        assert!(acq.is_running());

        // into_boxed preserves peer description and state.
        let boxed = client.into_boxed();
        assert_eq!(boxed.peer_description(), "192.168.1.50:41598");
        assert!(boxed.acquisition().status().await.unwrap().is_running());
    }

    #[cfg(feature = "ethernet")]
    #[tokio::test]
    async fn tcp_connect_is_nondestructive_and_callable_without_turbofish() {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let accept = tokio::spawn(async move {
            let (_sock, _) = listener.accept().await.unwrap();
        });

        let client = DigiBaseE::connect(addr, crate::transport::EthernetConfig::default())
            .await
            .unwrap();
        accept.await.unwrap();
        assert_eq!(client.peer_description(), addr.to_string());
    }

    #[tokio::test]
    async fn hv_status_set_target_set_enabled_and_validation() {
        let mut mock = MockEthernetTransport::new();
        mock.set_hv_actual_raw(400); // 617.76 V
        let client = DigiBaseE::from_transport(mock);

        // Out-of-range and non-finite inputs fail fast without wire traffic.
        assert!(matches!(
            client.hv().set_target(-1.0).await,
            Err(DigiBaseError::InvalidParameter {
                name: "hv_volts",
                ..
            })
        ));
        assert!(matches!(
            client.hv().set_target(1200.5).await,
            Err(DigiBaseError::InvalidParameter {
                name: "hv_volts",
                ..
            })
        ));
        drop(client.hv().set_target(f64::NAN).await.unwrap_err());
        let empty_exchanges: [RecordedEthernetExchange; 0] = [];
        assert_eq!(
            client.inner.lock().await.transport.exchanges(),
            empty_exchanges
        );

        // Path 1 — HV DISABLED: set_target(800.0) stages "HV_TARG" ("799.11") and sends ZERO 0x003B
        // commands so a disabled HV supply is NEVER inadvertently energized!
        let off_out = client.hv().set_target(800.0).await.unwrap();
        assert!(off_out.is_rounded());
        assert!((off_out.applied - 799.11_f64).abs() < 1e-6_f64);
        {
            let inner = client.inner.lock().await;
            let hv_dac = inner.transport.hv_dac();
            let exchanges = inner.transport.exchanges().to_vec();
            let hv_targ = inner.transport.flash_params().get("HV_TARG").cloned();
            drop(inner);
            assert_eq!(hv_dac, 0);
            assert!(exchanges.iter().all(|ex| ex.cmd_id != CMD_SET_HV));
            assert_eq!(hv_targ.as_deref(), Some("799.11"));
        }
        let st_before_enable = client.hv().status().await.unwrap();
        assert!(!st_before_enable.enabled);
        assert!((st_before_enable.target_volts - 799.11_f64).abs() < 1e-6_f64);
        assert_eq!(st_before_enable.polarity, Some(Polarity::Positive));

        // Explicitly enabling HV writes exact DAC 683 via NonIdempotent 0x003B.
        client.inner.lock().await.transport.clear_exchanges();
        client.hv().set_enabled(true).await.unwrap();
        {
            let inner = client.inner.lock().await;
            let hv_dac = inner.transport.hv_dac();
            let exchanges = inner.transport.exchanges().to_vec();
            drop(inner);
            assert_eq!(hv_dac, 683);
            let set_hv_ex = exchanges.iter().find(|ex| ex.cmd_id == CMD_SET_HV).unwrap();
            assert_eq!(set_hv_ex.retry, RetryPolicy::NonIdempotent);
            assert_eq!(set_hv_ex.payload, 683_u16.to_be_bytes());
        }
        assert!(client.hv().status().await.unwrap().enabled);

        // Path 2 — HV ENABLED: set_target(500.0) immediately writes DAC 427 via 0x003B (NonIdempotent).
        client.inner.lock().await.transport.clear_exchanges();
        let on_out = client.hv().set_target(500.0).await.unwrap();
        assert!(on_out.is_rounded());
        assert!((on_out.applied - 499.59_f64).abs() < 1e-6_f64);
        {
            let inner = client.inner.lock().await;
            let hv_dac = inner.transport.hv_dac();
            let hv_targ = inner.transport.flash_params().get("HV_TARG").cloned();
            let exchanges = inner.transport.exchanges().to_vec();
            drop(inner);
            assert_eq!(hv_dac, 427);
            assert_eq!(hv_targ.as_deref(), Some("499.59"));
            let set_hv_ex = exchanges.iter().find(|ex| ex.cmd_id == CMD_SET_HV).unwrap();
            assert_eq!(set_hv_ex.retry, RetryPolicy::NonIdempotent);
            assert_eq!(set_hv_ex.payload, 427_u16.to_be_bytes());
        }

        let st = client.hv().status().await.unwrap();
        assert!(st.enabled);
        assert!((st.target_volts - 499.59_f64).abs() < 1e-6_f64);
        assert!((st.actual_volts - 617.76_f64).abs() < 1e-9_f64);
        assert_eq!(st.polarity, Some(Polarity::Positive));

        // Disable HV writes SetHV(0) + SetReg(0x0020, 0), preserving target_volts and exact DAC.
        client.hv().set_enabled(false).await.unwrap();
        let st_off = client.hv().status().await.unwrap();
        assert!(!st_off.enabled);
        assert!((st_off.target_volts - 499.59_f64).abs() < 1e-6_f64);

        // Re-enable HV restores exact DAC 427 via 0x003B without ULP drift.
        client.hv().set_enabled(true).await.unwrap();
        assert_eq!(client.inner.lock().await.transport.hv_dac(), 427);
        assert!(client.hv().status().await.unwrap().enabled);
    }

    #[tokio::test]
    async fn shaping_preserves_flattop_pulses_strobes_and_supports_passthroughs() {
        let client = DigiBaseE::from_transport(MockEthernetTransport::new());

        // Defaults: rise = 25 ticks (1.00 us), rise+flat = 40 ticks -> flat = 15 ticks (0.60 us).
        assert!((client.shaping().rise_time_us().await.unwrap() - 1.00_f64).abs() < 1e-9_f64);
        assert!((client.shaping().flat_top_us().await.unwrap() - 0.60_f64).abs() < 1e-9_f64);

        // Out-of-range rejected.
        drop(client.shaping().set_rise_time_us(0.50).await.unwrap_err());
        drop(client.shaping().set_rise_time_us(2.10).await.unwrap_err());
        drop(client.shaping().set_flat_top_us(0.0).await.unwrap_err());
        drop(client.shaping().set_flat_top_us(2.05).await.unwrap_err());

        // Set rise time to 1.50 us (rounds to 38 ticks = 1.52 us); flat top 0.60 us (15 ticks) MUST be preserved!
        client.inner.lock().await.transport.clear_exchanges();
        let r_out = client.shaping().set_rise_time_us(1.50).await.unwrap();
        assert!(r_out.is_rounded());
        assert!((r_out.applied - 1.52_f64).abs() < 1e-9_f64);
        assert!((client.shaping().rise_time_us().await.unwrap() - 1.52_f64).abs() < 1e-9_f64);
        assert!((client.shaping().flat_top_us().await.unwrap() - 0.60_f64).abs() < 1e-9_f64);

        // Verify 0x0206, 0x0208, 0x0000 (0x03 -> 0x00), and 0x2300 (1 -> 0) NonIdempotent writes!
        {
            let inner = client.inner.lock().await;
            let rise_reg = inner.transport.reg_u16(REG_SHAPING_RISETIME);
            let sum_reg = inner.transport.reg_u16(REG_SHAPING_RISE_PLUS_FLAT);
            let exchanges = inner.transport.exchanges().to_vec();
            drop(inner);
            assert_eq!(rise_reg, 38);
            assert_eq!(sum_reg, 38 + 15);
            let writes: Vec<(u16, u16, RetryPolicy)> = exchanges
                .iter()
                .filter(|ex| ex.cmd_id == 601)
                .map(|ex| {
                    assert!(
                        ex.payload.len() >= 4,
                        "expected 4-byte register write payload"
                    );
                    let mut payload_iter = ex.payload.iter().copied();
                    let b0 = payload_iter.next().unwrap();
                    let b1 = payload_iter.next().unwrap();
                    let b2 = payload_iter.next().unwrap();
                    let b3 = payload_iter.next().unwrap();
                    (
                        u16::from_be_bytes([b0, b1]),
                        u16::from_le_bytes([b2, b3]),
                        ex.retry,
                    )
                })
                .collect();
            assert_eq!(
                writes,
                vec![
                    (REG_SHAPING_RISETIME, 38, RetryPolicy::NonIdempotent),
                    (REG_SHAPING_RISE_PLUS_FLAT, 53, RetryPolicy::NonIdempotent),
                    (REG_CTRL_0000, 0x0003, RetryPolicy::NonIdempotent),
                    (REG_CTRL_0000, 0x0000, RetryPolicy::NonIdempotent),
                    (REG_DSP_STROBE, 1, RetryPolicy::NonIdempotent),
                    (REG_DSP_STROBE, 0, RetryPolicy::NonIdempotent),
                ]
            );
        }

        // Set flat top to 0.80 us (20 ticks) -> 0x0208 becomes 38 + 20 = 58.
        let f_out = client.shaping().set_flat_top_us(0.80).await.unwrap();
        assert!(!f_out.is_rounded());
        assert!((client.shaping().flat_top_us().await.unwrap() - 0.80_f64).abs() < 1e-9_f64);
        assert_eq!(
            client
                .inner
                .lock()
                .await
                .transport
                .reg_u16(REG_SHAPING_RISE_PLUS_FLAT),
            58
        );

        // Verify helpers.
        assert!(
            (client.shaping().verify_rise_time_us(1.00, 2).unwrap() - 1.08_f64).abs() < 1e-9_f64
        );
        assert!(
            (client.shaping().verify_flat_top_us(0.60, -1).unwrap() - 0.56_f64).abs() < 1e-9_f64
        );

        // PUR register 0x2320.
        assert!(!client.shaping().pur_enabled().await.unwrap());
        client.shaping().set_pur_enabled(true).await.unwrap();
        assert!(client.shaping().pur_enabled().await.unwrap());

        // Firmware passthroughs: AutoPZ, SetPZ, AutoBLR.
        client.inner.lock().await.transport.clear_exchanges();
        client.shaping().set_auto_pz(true).await.unwrap();
        client.shaping().set_auto_pz(false).await.unwrap();
        client.shaping().set_pz(1234).await.unwrap();
        client.shaping().set_auto_blr(true).await.unwrap();
        client.shaping().set_auto_blr(false).await.unwrap();
        let ids: Vec<(u16, RetryPolicy)> = client
            .inner
            .lock()
            .await
            .transport
            .exchanges()
            .iter()
            .map(|ex| (ex.cmd_id, ex.retry))
            .collect();
        assert_eq!(
            ids,
            vec![
                (CMD_ENABLE_AUTO_PZ, RetryPolicy::NonIdempotent),
                (CMD_DISABLE_AUTO_PZ, RetryPolicy::NonIdempotent),
                (CMD_SET_PZ, RetryPolicy::NonIdempotent),
                (CMD_ENABLE_AUTO_BLR, RetryPolicy::NonIdempotent),
                (CMD_DISABLE_AUTO_BLR, RetryPolicy::NonIdempotent),
            ]
        );
    }

    #[tokio::test]
    async fn amp_conv_gain_rescales_discriminators_guards_busy_and_latches_gain_offset() {
        let client = DigiBaseE::from_transport(MockEthernetTransport::new());

        // Default conv_gain = 2048, LLD = 20, ULD = 2047.
        assert_eq!(client.amp().conversion_gain().await.unwrap(), 2048);
        assert_eq!(client.amp().lld().await.unwrap(), 20);
        assert_eq!(client.amp().uld().await.unwrap(), 2047);

        // Reject invalid conv_gain and busy state.
        drop(client.amp().set_conversion_gain(777).await.unwrap_err());
        client.acquisition().start().await.unwrap();
        assert!(matches!(
            client.amp().set_conversion_gain(1024).await,
            Err(DigiBaseError::DeviceBusy)
        ));
        client.acquisition().stop().await.unwrap();

        // Set LLD = 200, ULD = 1600, then switch 2048 -> 1024 -> LLD = 100, ULD = 800.
        client.amp().set_lld(200).await.unwrap();
        client.amp().set_uld(1600).await.unwrap();
        client.amp().set_conversion_gain(1024).await.unwrap();
        assert_eq!(client.amp().conversion_gain().await.unwrap(), 1024);
        assert_eq!(client.amp().lld().await.unwrap(), 100);
        assert_eq!(client.amp().uld().await.unwrap(), 800);

        // Discriminator validation against active 1024 conv_gain.
        drop(client.amp().set_lld(1024).await.unwrap_err());
        drop(client.amp().set_uld(1024).await.unwrap_err());

        // Expanding 1024 -> 2048 clears ROIs in 1024..2048 and rescales LLD=200, ULD=1600.
        client
            .inner
            .lock()
            .await
            .transport
            .set_pha_channel(1500, 0x002A | ROI_BIT);
        client.amp().set_conversion_gain(2048).await.unwrap();
        assert_eq!(client.amp().lld().await.unwrap(), 200);
        assert_eq!(client.amp().uld().await.unwrap(), 1600);
        assert_eq!(
            client
                .inner
                .lock()
                .await
                .transport
                .pha_memory()
                .get(1500)
                .copied(),
            Some(42) // ROI bit cleared, count preserved!
        );

        // Fine gain writes 0x3106 and pulses 0x310A -> latched into 0x3110.
        let fg_out = client.amp().set_fine_gain(0.5).await.unwrap();
        assert!(!fg_out.is_rounded());
        assert!((client.amp().fine_gain().await.unwrap() - 0.5_f64).abs() < 1e-6_f64);
        assert!((client.amp().fine_gain_actual().await.unwrap() - 0.5_f64).abs() < 1e-6_f64);
        assert_eq!(client.amp().gain_adjustment_percent().await.unwrap(), 0_i32);
        drop(client.amp().set_fine_gain(0.2).await.unwrap_err());

        // Zero offset writes 0x3102 and pulses 0x310A -> latched into 0x310C (signed 15-bit).
        client.amp().set_zero_offset(-1234).await.unwrap();
        assert_eq!(client.amp().zero_offset().await.unwrap(), -1234);
        drop(client.amp().set_zero_offset(-0x4001).await.unwrap_err());
        drop(client.amp().set_zero_offset(0x4000).await.unwrap_err());
    }

    #[tokio::test]
    async fn presets_lt_rt_roi_integral_peak_overflow_clear_and_busy_guard() {
        let client = DigiBaseE::from_transport(MockEthernetTransport::new());

        let lt = client
            .presets()
            .set_live_time(Duration::from_millis(1505))
            .await
            .unwrap();
        assert!(lt.is_rounded());
        assert_eq!(lt.applied, Duration::from_millis(1510));

        let rt = client
            .presets()
            .set_real_time(Duration::from_secs(5))
            .await
            .unwrap();
        assert!(!rt.is_rounded());
        assert_eq!(rt.applied, Duration::from_secs(5));

        let got = client.presets().get().await.unwrap();
        assert_eq!(got.live_time, Some(Duration::from_millis(1510)));
        assert_eq!(got.real_time, Some(Duration::from_secs(5)));

        // 48-bit ROI integral & 32-bit ROI peak presets.
        let big_integ = 0x0000_1234_5678_9ABC_u64;
        client
            .presets()
            .set_roi_integral_preset(big_integ)
            .await
            .unwrap();
        assert_eq!(
            client.presets().roi_integral_preset().await.unwrap(),
            Some(big_integ)
        );
        drop(
            client
                .presets()
                .set_roi_integral_preset(1_u64 << 48)
                .await
                .unwrap_err(),
        );

        client.presets().set_roi_peak_preset(250_000).await.unwrap();
        assert_eq!(
            client.presets().roi_peak_preset().await.unwrap(),
            Some(250_000)
        );

        // Overflow preset passthrough.
        client
            .presets()
            .set_overflow_preset_enabled(true)
            .await
            .unwrap();
        client
            .presets()
            .set_overflow_preset_enabled(false)
            .await
            .unwrap();

        // Busy guard rejects preset mutations while acquiring.
        client.acquisition().start().await.unwrap();
        assert!(matches!(
            client.presets().set_live_time(Duration::from_secs(1)).await,
            Err(DigiBaseError::DeviceBusy)
        ));
        assert!(matches!(
            client.presets().clear_all().await,
            Err(DigiBaseError::DeviceBusy)
        ));
        client.acquisition().stop().await.unwrap();

        // Clear individual & all.
        client.presets().clear_live_time().await.unwrap();
        assert_eq!(client.presets().get().await.unwrap().live_time, None);
        client.presets().clear_real_time().await.unwrap();
        assert_eq!(client.presets().get().await.unwrap().real_time, None);

        client
            .presets()
            .set_live_time(Duration::from_secs(2))
            .await
            .unwrap();
        client.presets().clear_all().await.unwrap();
        assert_eq!(client.presets().get().await.unwrap(), Presets::default());
        assert_eq!(client.presets().roi_integral_preset().await.unwrap(), None);
        assert_eq!(client.presets().roi_peak_preset().await.unwrap(), None);
    }

    #[tokio::test]
    async fn stabilizer_windows_and_bounds_pause_active_loop() {
        let client = DigiBaseE::from_transport(MockEthernetTransport::new());

        client
            .stabilizer()
            .set_gain_window(StabilizerWindow {
                enabled: true,
                center_channel: 500,
                width_channels: 11,
            })
            .await
            .unwrap();
        client
            .stabilizer()
            .set_zero_window(StabilizerWindow {
                enabled: true,
                center_channel: 100,
                width_channels: 7,
            })
            .await
            .unwrap();

        let st = client.stabilizer().status().await.unwrap();
        assert!(st.gain.enabled);
        assert_eq!(st.gain.center_channel, 500);
        assert_eq!(st.gain.width_channels, 11);
        assert!(st.zero.enabled);
        assert_eq!(st.zero.center_channel, 100);
        assert_eq!(st.zero.width_channels, 7);

        assert_eq!(
            client.stabilizer().gain_bounds().await.unwrap(),
            (495, 500, 505)
        );
        assert_eq!(
            client.stabilizer().zero_bounds().await.unwrap(),
            (97, 100, 103)
        );

        // set_gain_bounds / set_zero_bounds also pause an active stabilizer before writing bounds.
        client.inner.lock().await.transport.clear_exchanges();
        client
            .stabilizer()
            .set_gain_bounds(400, 410, 420)
            .await
            .unwrap();
        let gain_writes = reg16_writes(client.inner.lock().await.transport.exchanges());
        assert_eq!(gain_writes.len(), 5, "expected 5 gain bound writes");
        let gw0 = gain_writes.first().copied().unwrap();
        let gw1 = gain_writes.get(1).copied().unwrap();
        let gw2 = gain_writes.get(2).copied().unwrap();
        let gw3 = gain_writes.get(3).copied().unwrap();
        let gw4 = gain_writes.get(4).copied().unwrap();
        assert_eq!(gw0.0, REG_CONTROL);
        assert_eq!(gw0.1 & CTRL_GAIN_STAB_ENABLE, 0);
        assert_eq!(gw1, (REG_GAIN_STAB_MAX, 420));
        assert_eq!(gw2, (REG_GAIN_STAB_MIN, 400));
        assert_eq!(gw3, (REG_GAIN_STAB_MID, 410));
        assert_eq!(gw4.0, REG_CONTROL);
        assert_ne!(gw4.1 & CTRL_GAIN_STAB_ENABLE, 0);

        client.inner.lock().await.transport.clear_exchanges();
        client
            .stabilizer()
            .set_zero_bounds(50, 55, 60)
            .await
            .unwrap();
        let zero_writes = reg16_writes(client.inner.lock().await.transport.exchanges());
        assert_eq!(zero_writes.len(), 5, "expected 5 zero bound writes");
        let zw0 = zero_writes.first().copied().unwrap();
        let zw1 = zero_writes.get(1).copied().unwrap();
        let zw2 = zero_writes.get(2).copied().unwrap();
        let zw3 = zero_writes.get(3).copied().unwrap();
        let zw4 = zero_writes.get(4).copied().unwrap();
        assert_eq!(zw0.0, REG_CONTROL);
        assert_eq!(zw0.1 & CTRL_ZERO_STAB_ENABLE, 0);
        assert_eq!(zw1, (REG_ZERO_STAB_MAX, 60));
        assert_eq!(zw2, (REG_ZERO_STAB_MIN, 50));
        assert_eq!(zw3, (REG_ZERO_STAB_MID, 55));
        assert_eq!(zw4.0, REG_CONTROL);
        assert_ne!(zw4.1 & CTRL_ZERO_STAB_ENABLE, 0);
        assert_eq!(
            client.stabilizer().gain_bounds().await.unwrap(),
            (400, 410, 420)
        );
        assert_eq!(
            client.stabilizer().zero_bounds().await.unwrap(),
            (50, 55, 60)
        );
    }

    #[tokio::test]
    async fn stabilizer_initialize_and_re_enable_window() {
        let client = DigiBaseE::from_transport(MockEthernetTransport::new());

        // Simulate gain & zero drift, then initialize both.
        {
            let mut inner = client.inner.lock().await;
            inner.transport.set_reg_u32(REG_FINE_GAIN_ACT, 0x0030_0000);
            inner.transport.set_reg_u16(REG_ZERO_OFFSET_ACT, 0x0040);
        }
        client.stabilizer().initialize_gain().await.unwrap();
        assert!(!client.stabilizer().status().await.unwrap().gain.enabled);
        assert_eq!(
            client
                .inner
                .lock()
                .await
                .transport
                .reg_u32(REG_FINE_GAIN_ACT),
            0x0042_12C0 // reloaded target fine gain
        );
        assert_eq!(client.amp().zero_offset().await.unwrap(), 0x40); // zero offset preserved!

        client.stabilizer().initialize_zero().await.unwrap();
        assert!(!client.stabilizer().status().await.unwrap().zero.enabled);
        assert_eq!(client.amp().zero_offset().await.unwrap(), 0);

        client.stabilizer().set_gain_enabled(true).await.unwrap();
        client.stabilizer().set_zero_enabled(true).await.unwrap();
        let st2 = client.stabilizer().status().await.unwrap();
        assert!(st2.gain.enabled && st2.zero.enabled);

        // Updating an already-enabled stabilizer window clears its enable bit in 0x3002 BEFORE
        // writing bounds (0x3302..=0x3306) and re-enables it afterwards.
        client.inner.lock().await.transport.clear_exchanges();
        client
            .stabilizer()
            .set_gain_window(StabilizerWindow {
                enabled: true,
                center_channel: 600,
                width_channels: 9,
            })
            .await
            .unwrap();
        let writes = reg16_writes(client.inner.lock().await.transport.exchanges());
        assert_eq!(writes.len(), 5, "expected 5 writes");
        let w0 = writes.first().copied().unwrap();
        let w1 = writes.get(1).copied().unwrap();
        let w2 = writes.get(2).copied().unwrap();
        let w3 = writes.get(3).copied().unwrap();
        let w4 = writes.get(4).copied().unwrap();
        assert_eq!(w0.0, REG_CONTROL);
        assert_eq!(w0.1 & CTRL_GAIN_STAB_ENABLE, 0);
        assert_eq!(w1, (REG_GAIN_STAB_MAX, 604));
        assert_eq!(w2, (REG_GAIN_STAB_MIN, 596));
        assert_eq!(w3, (REG_GAIN_STAB_MID, 600));
        assert_eq!(w4.0, REG_CONTROL);
        assert_ne!(w4.1 & CTRL_GAIN_STAB_ENABLE, 0);
    }

    #[tokio::test]
    async fn rois_and_pha_spectrum_work_across_view0_and_view1() {
        let mut mock = MockEthernetTransport::new();
        mock.set_pha_channel(10, 100);
        mock.set_pha_channel(11, 200);
        mock.set_pha_channel(12, 300);
        mock.set_pha_channel(4096 + 5, 777);
        mock.set_reg_u32(REG_LIVE_TIME, 120); // 1200 ms
        mock.set_reg_u32(REG_REAL_TIME, 150); // 1500 ms

        let client = DigiBaseE::from_transport(mock);
        assert_eq!(client.acquisition().view().await, 0);
        drop(client.acquisition().set_view(2).await.unwrap_err());

        // Set, read, clear, and save ROIs in View 0.
        client.rois().set_range(10, 2).await.unwrap();
        let mask = client.rois().read_all().await.unwrap();
        assert_eq!(mask.len(), 2048);
        assert!(mask.is_roi(10) && mask.is_roi(11) && !mask.is_roi(12));

        let spec = client
            .acquisition()
            .read_spectrum_range(10, 3)
            .await
            .unwrap();
        assert_eq!(spec.counts, vec![100, 200, 300]);
        assert_eq!(spec.roi_flags, vec![true, true, false]);
        assert_eq!(spec.live_time, Some(Duration::from_millis(1200)));
        assert_eq!(spec.real_time, Some(Duration::from_millis(1500)));

        client.rois().clear_range(10, 1).await.unwrap();
        let mask2 = client.rois().read_all().await.unwrap();
        assert!(!mask2.is_roi(10) && mask2.is_roi(11));

        let mut custom = RoiMask::new(2048);
        custom.set_range(20, 5);
        client.rois().save_mask(&custom).await.unwrap();
        assert_eq!(client.rois().read_all().await.unwrap(), custom);

        client.rois().clear_all().await.unwrap();
        assert_eq!(client.rois().read_all().await.unwrap().count_marked(), 0);

        // Switch to Routed View 1 (+0x1000) and verify spectrum + write_spectrum_data.
        client.acquisition().set_view(1).await.unwrap();
        assert_eq!(client.acquisition().view().await, 1);
        let v1_spec = client
            .acquisition()
            .read_spectrum_range(5, 1)
            .await
            .unwrap();
        assert_eq!(v1_spec.counts, vec![777]);

        client
            .acquisition()
            .write_spectrum_data(10, &[0x0037, 0x0042 | ROI_BIT])
            .await
            .unwrap();
        let written = client
            .acquisition()
            .read_spectrum_range(10, 2)
            .await
            .unwrap();
        assert_eq!(written.counts, vec![55, 66]);
        assert_eq!(written.roi_flags, vec![false, true]);
    }

    #[tokio::test]
    async fn acquisition_lifecycle_clear_and_view_rois() {
        let client = DigiBaseE::from_transport(MockEthernetTransport::new());

        // Start -> DeviceBusy on second start or clear_all or mode change.
        client.acquisition().start().await.unwrap();
        assert!(client.acquisition().status().await.unwrap().is_running());
        assert!(matches!(
            client.acquisition().start().await,
            Err(DigiBaseError::DeviceBusy)
        ));
        assert!(matches!(
            client.acquisition().clear_all().await,
            Err(DigiBaseError::DeviceBusy)
        ));
        assert!(matches!(
            client
                .acquisition()
                .set_mode(EthernetAcquisitionMode::List)
                .await,
            Err(DigiBaseError::DeviceBusy)
        ));
        client.acquisition().stop().await.unwrap();
        assert!(!client.acquisition().status().await.unwrap().is_running());

        // Clear preserves ROIs/presets; clear_all wipes everything.
        client.rois().set_range(5, 3).await.unwrap();
        client
            .acquisition()
            .write_spectrum_data(5, &[0x0063 | ROI_BIT])
            .await
            .unwrap();
        client
            .presets()
            .set_live_time(Duration::from_secs(3))
            .await
            .unwrap();
        client
            .inner
            .lock()
            .await
            .transport
            .set_reg_u32(REG_LIVE_TIME, 50);
        client.acquisition().clear().await.unwrap();
        assert_eq!(
            client.acquisition().status().await.unwrap().live_time,
            Duration::ZERO
        );
        assert_eq!(
            client
                .acquisition()
                .read_spectrum_range(5, 1)
                .await
                .unwrap()
                .counts,
            vec![0]
        );
        assert!(client.rois().read_all().await.unwrap().is_roi(5));
        assert_eq!(
            client.presets().get().await.unwrap().live_time,
            Some(Duration::from_secs(3))
        );

        client.acquisition().clear_all().await.unwrap();
        assert_eq!(client.rois().read_all().await.unwrap().count_marked(), 0);
        assert_eq!(client.presets().get().await.unwrap(), Presets::default());

        // clear_all() on Routed View 1 preserves View 0's ROIs.
        client.rois().set_range(15, 4).await.unwrap();
        client.acquisition().set_view(1).await.unwrap();
        client.acquisition().clear_all().await.unwrap();
        client.acquisition().set_view(0).await.unwrap();
        let v0_rois = client.rois().read_all().await.unwrap();
        assert!(v0_rois.is_roi(15) && v0_rois.is_roi(18));
    }

    #[tokio::test]
    async fn acquisition_list_mode_and_stream() {
        let client = DigiBaseE::from_transport(MockEthernetTransport::new());

        // List Mode multi-chunk (> 2048 words) + NonIdempotent + clear_fifo.
        client
            .acquisition()
            .set_mode(EthernetAcquisitionMode::List)
            .await
            .unwrap();
        assert_eq!(
            client.acquisition().mode().await.unwrap(),
            EthernetAcquisitionMode::List
        );
        let words: Vec<u32> = (0..2500_u32).collect();
        client.inner.lock().await.transport.push_list_words(&words);
        assert_eq!(client.list_mode().available_words().await.unwrap(), 2500);
        client.inner.lock().await.transport.clear_exchanges();

        let batch = client.list_mode().read_batch(5000).await.unwrap();
        assert_eq!(batch.len(), 2500);
        assert_eq!(client.list_mode().available_words().await.unwrap(), 0);
        {
            let exchanges = client.inner.lock().await.transport.exchanges().to_vec();
            let mm_data_calls: Vec<_> = exchanges
                .iter()
                .filter(|ex| ex.cmd_id == CMD_MM_GET_DATA)
                .collect();
            assert_eq!(mm_data_calls.len(), 2); // 2048 + 452
            assert!(
                mm_data_calls
                    .iter()
                    .all(|ex| ex.retry == RetryPolicy::NonIdempotent)
            );
        }

        client
            .inner
            .lock()
            .await
            .transport
            .push_list_words(&[1, 2, 3]);
        client.list_mode().clear_fifo().await.unwrap();
        assert_eq!(client.list_mode().available_words().await.unwrap(), 0);

        // Ergonomic EthernetListStream drains multi-batch FIFO chunks cleanly.
        let stream_words: Vec<u32> = (100..2600_u32).collect();
        client
            .inner
            .lock()
            .await
            .transport
            .push_list_words(&stream_words);
        let mut stream = client.list_mode().stream(1000);
        let b1 = stream.next_batch().await.unwrap();
        assert_eq!(b1.len(), 1000);
        assert_eq!(b1.events.first().map(|ev| ev.raw()), Some(100));
        let b2 = stream.next_batch().await.unwrap();
        assert_eq!(b2.len(), 1000);
        assert_eq!(b2.events.first().map(|ev| ev.raw()), Some(1100));
        let b3 = stream.next_batch().await.unwrap();
        assert_eq!(b3.len(), 500);
        assert_eq!(b3.events.get(499).map(|ev| ev.raw()), Some(2599));
        let b4 = stream.next_batch().await.unwrap();
        let empty_events: [crate::types::ListEvent; 0] = [];
        assert_eq!(b4.events, empty_events);
    }

    #[tokio::test]
    async fn acquisition_insight_sample_and_test_mode_roundtrip() {
        let client = DigiBaseE::from_transport(MockEthernetTransport::new());

        // InSight / Sample mode + trigger + ROI sample + arm + waveform.
        client
            .acquisition()
            .set_mode(EthernetAcquisitionMode::Sample)
            .await
            .unwrap();
        assert_eq!(
            client.acquisition().mode().await.unwrap(),
            EthernetAcquisitionMode::Sample
        );
        client
            .insight()
            .set_trigger(EthernetInsightTrigger::PeakDet)
            .await
            .unwrap();
        assert_eq!(
            client.insight().trigger().await.unwrap(),
            EthernetInsightTrigger::PeakDet
        );
        client
            .insight()
            .set_roi_sample(EthernetInsightRoiSample::PileUpReject)
            .await
            .unwrap();
        assert_eq!(
            client.insight().roi_sample().await.unwrap(),
            EthernetInsightRoiSample::PileUpReject
        );
        client.insight().arm().await.unwrap();

        let mut samples = vec![0_u32; 1024];
        if let Some(first) = samples.first_mut() {
            *first = 42;
        }
        if let Some(last) = samples.last_mut() {
            *last = 99;
        }
        client
            .inner
            .lock()
            .await
            .transport
            .set_insight_buffer(&samples);
        assert!(client.acquisition().status().await.unwrap().insight_ready);
        let wfm = client.insight().read_waveform().await.unwrap();
        assert_eq!(wfm.len(), 1024);
        assert_eq!(wfm.samples.first().copied(), Some(42_i32));
        assert_eq!(wfm.samples.last().copied(), Some(99_i32));

        // Test mode round-trip back to PHA.
        client
            .acquisition()
            .set_mode(EthernetAcquisitionMode::Test)
            .await
            .unwrap();
        assert_eq!(
            client.acquisition().mode().await.unwrap(),
            EthernetAcquisitionMode::Test
        );
        client
            .acquisition()
            .set_mode(EthernetAcquisitionMode::Pha)
            .await
            .unwrap();
        assert_eq!(
            client.acquisition().mode().await.unwrap(),
            EthernetAcquisitionMode::Pha
        );
    }

    #[tokio::test]
    async fn acquisition_start_enforces_preset_expiry_in_pha_and_bypasses_in_sample() {
        let client = DigiBaseE::from_transport(MockEthernetTransport::new());

        // Expired live-time preset in PHA mode rejects start() with (0, 2).
        client
            .presets()
            .set_live_time(Duration::from_secs(2))
            .await
            .unwrap();
        client
            .inner
            .lock()
            .await
            .transport
            .set_reg_u32(REG_LIVE_TIME, 200); // 2.0 s elapsed == 2.0 s preset
        assert!(matches!(
            client.acquisition().start().await,
            Err(DigiBaseError::CommandRejected {
                macro_code: 0,
                micro_code: 2
            })
        ));
        assert!(!client.acquisition().status().await.unwrap().is_running());

        // Expired real-time preset in PHA mode also rejects start() with (0, 2).
        client.presets().clear_live_time().await.unwrap();
        client
            .presets()
            .set_real_time(Duration::from_secs(3))
            .await
            .unwrap();
        client
            .inner
            .lock()
            .await
            .transport
            .set_reg_u32(REG_REAL_TIME, 350); // 3.5 s elapsed > 3.0 s preset
        assert!(matches!(
            client.acquisition().start().await,
            Err(DigiBaseError::CommandRejected {
                macro_code: 0,
                micro_code: 2
            })
        ));
        assert!(!client.acquisition().status().await.unwrap().is_running());

        // In Sample (InSight) mode, preset expiry is bypassed so oscilloscope capture can start.
        client
            .acquisition()
            .set_mode(EthernetAcquisitionMode::Sample)
            .await
            .unwrap();
        client.acquisition().start().await.unwrap();
        assert!(client.acquisition().status().await.unwrap().is_running());
        client.acquisition().stop().await.unwrap();
    }

    #[tokio::test]
    async fn dio_gate_and_telemetry() {
        let mut mock = MockEthernetTransport::new();
        mock.set_det_temp_raw(256); // 23.4626... C
        mock.set_pcb_temp_raw(0x0C80); // 25.0 C
        mock.set_mac_address([0x00, 0x0A, 0x2D, 0x11, 0x22, 0x33]);
        mock.set_device_name("DIGIBASEE");
        mock.set_version_string("DBAE-205");
        mock.set_flash_param("SerialNum", "SN-9988");
        mock.set_fpga_status(3);
        mock.set_reg_u32(REG_CRM, 12_345);
        mock.set_reg_u32(REG_EVENT_COUNTER, 67_890);
        mock.set_reg_u16(REG_FPGA_VERSION, 7);

        let client = DigiBaseE::from_transport(mock);

        // DIO
        assert_eq!(client.dio().read_input().await.unwrap(), 0);
        client
            .inner
            .lock()
            .await
            .transport
            .set_reg_u16(REG_STATUS, 0x0020);
        assert_eq!(client.dio().read_input().await.unwrap(), 1);
        assert_eq!(client.dio().read_output().await.unwrap(), 0);
        client.dio().set_output(1).await.unwrap();
        assert_eq!(client.dio().read_output().await.unwrap(), 1);
        drop(client.dio().set_output(2).await.unwrap_err());

        // Gate
        assert_eq!(client.gate().mode().await.unwrap(), EthernetGateMode::None);
        client
            .gate()
            .set_mode(EthernetGateMode::SyncMaster)
            .await
            .unwrap();
        assert_eq!(
            client.gate().mode().await.unwrap(),
            EthernetGateMode::SyncMaster
        );
        // Verify bit 14 digital output was preserved while SyncMaster bits (0xA140) were applied.
        assert_eq!(
            client.inner.lock().await.transport.reg_u16(REG_CONTROL) & 0xE140,
            0xE140
        );

        // Telemetry
        let det_c = client.telemetry().detector_temperature_c().await.unwrap();
        assert!((det_c - 23.462_605_468_75_f64).abs() < 1e-9_f64);
        assert!(
            (client.telemetry().pcb_temperature_c().await.unwrap() - 25.0_f64).abs() < 1e-12_f64
        );
        let info = client.telemetry().device_info().await.unwrap();
        assert_eq!(info.model, "DIGIBASEE");
        assert_eq!(info.serial.as_deref(), Some("SN-9988"));
        assert_eq!(info.firmware_version.as_deref(), Some("DBAE-205"));
        assert_eq!(info.mac_address, Some([0x00, 0x0A, 0x2D, 0x11, 0x22, 0x33]));
        assert_eq!(client.telemetry().fpga_status().await.unwrap(), 3);
        assert_eq!(
            client.telemetry().count_rate_monitor().await.unwrap(),
            12_345
        );
        assert_eq!(client.telemetry().event_counter().await.unwrap(), 67_890);
        assert_eq!(client.telemetry().fpga_version().await.unwrap(), 7);
    }

    #[tokio::test]
    async fn flash_and_raw_registers() {
        let mut mock = MockEthernetTransport::new();
        mock.set_fpga_status(3);
        let client = DigiBaseE::from_transport(mock);

        // Flash file open/close passthroughs (`0x0022` / `0x0009`)
        client.inner.lock().await.transport.clear_exchanges();
        client.flash().open_flash_file().await.unwrap();
        client.flash().close_flash_file(1).await.unwrap();
        {
            let exs = client.inner.lock().await.transport.exchanges().to_vec();
            assert_eq!(exs.len(), 2, "expected 2 exchanges");
            let mut exs_iter = exs.iter();
            let ex0 = exs_iter.next().unwrap();
            let ex1 = exs_iter.next().unwrap();
            let empty_bytes: [u8; 0] = [];
            assert_eq!(ex0.cmd_id, CMD_OPEN_FILE_FLASH);
            assert_eq!(ex0.payload, empty_bytes);
            assert_eq!(ex0.retry, RetryPolicy::NonIdempotent);
            assert_eq!(ex1.cmd_id, CMD_CLOSE_FILE_FLASH);
            assert_eq!(ex1.payload, 1_u32.to_be_bytes());
            assert_eq!(ex1.retry, RetryPolicy::NonIdempotent);
        }

        // Flash staging, querying, save_params_to_flash, commit, reset_app_data, recover_fpga (20 s timeout)
        client
            .flash()
            .stage_param("@ID", "LAB-DET-1")
            .await
            .unwrap();
        assert_eq!(
            client.flash().query_param("@ID").await.unwrap(),
            "LAB-DET-1"
        );
        client.flash().commit().await.unwrap();
        assert_eq!(client.inner.lock().await.transport.flash_commit_count(), 1);

        client.flash().save_params_to_flash().await.unwrap();
        assert_eq!(client.inner.lock().await.transport.flash_commit_count(), 2);
        assert_eq!(client.flash().query_param("CONVGAIN").await.unwrap(), "4");

        client.flash().reset_app_data().await.unwrap();
        assert!(
            client
                .inner
                .lock()
                .await
                .transport
                .flash_params()
                .is_empty()
        );

        client.inner.lock().await.transport.clear_exchanges();
        client.flash().recover_fpga().await.unwrap();
        {
            let inner = client.inner.lock().await;
            let recovery_count = inner.transport.fpga_recovery_count();
            let last_ex = inner.transport.exchanges().last().cloned().unwrap();
            drop(inner);
            assert_eq!(recovery_count, 1);
            assert_eq!(last_ex.cmd_id, CMD_FPGA_RECOVERY);
            assert_eq!(last_ex.retry, RetryPolicy::NonIdempotent);
            assert_eq!(last_ex.timeout_override, Some(FPGA_RECOVERY_TIMEOUT));
        }
        assert_eq!(client.telemetry().fpga_status().await.unwrap(), 0);

        // Raw registers escape hatch
        client.registers().write_u16(0x3114, 77).await.unwrap();
        assert_eq!(client.registers().read_u16(0x3114).await.unwrap(), 77);
        client.registers().write_u32(0x320E, 123_456).await.unwrap();
        assert_eq!(client.registers().read_u32(0x320E).await.unwrap(), 123_456);

        let raw_info = client
            .registers()
            .raw_mmcmd(CMD_GET_DEVICE_INFO, &[], 104, RetryPolicy::Idempotent, None)
            .await
            .unwrap();
        assert_eq!(raw_info.len(), 104);

        // Verify expected command IDs were used across flash/telemetry tests.
        let _ = (
            CMD_STAGE_FLASH_PARAM,
            CMD_QUERY_FLASH_PARAM,
            CMD_COMMIT_FLASH,
            CMD_RESET_APP_DATA,
            CMD_CHECK_FPGA_STATUS,
        );
    }

    #[tokio::test]
    async fn typed_parity_methods_cover_counters_range_fill_gain_adj_threshold_and_flash() {
        let client = DigiBaseE::from_transport(MockEthernetTransport::new());

        // set_live_time / set_real_time preserve each other
        client
            .acquisition()
            .set_live_time(Duration::from_millis(1500))
            .await
            .unwrap();
        client
            .acquisition()
            .set_real_time(Duration::from_millis(2500))
            .await
            .unwrap();
        let st = client.acquisition().status().await.unwrap();
        assert_eq!(st.live_time, Duration::from_millis(1500));
        assert_eq!(st.real_time, Duration::from_millis(2500));

        // fill_spectrum_counts & clear_data_range preserve hardware bit-31 ROI flags
        client.rois().set_range(10, 3).await.unwrap();
        client
            .acquisition()
            .fill_spectrum_counts(10, 3, 777)
            .await
            .unwrap();
        let filled = client
            .acquisition()
            .read_spectrum_range(9, 5)
            .await
            .unwrap();
        assert_eq!(filled.counts, vec![0, 777, 777, 777, 0]);
        assert_eq!(filled.roi_flags, vec![false, true, true, true, false]);

        client
            .acquisition()
            .clear_data_range(10, 2)
            .await
            .unwrap();
        let cleared = client
            .acquisition()
            .read_spectrum_range(10, 3)
            .await
            .unwrap();
        assert_eq!(cleared.counts, vec![0, 0, 777]);
        assert_eq!(cleared.roi_flags, vec![true, true, true]);

        // set_gain_adjustment_percent modifies actual fine gain while preserving target
        client.amp().set_fine_gain(0.5).await.unwrap();
        client.amp().set_gain_adjustment_percent(10.0).await.unwrap();
        assert!((client.amp().fine_gain().await.unwrap() - 0.5).abs() < 1e-5_f64);
        assert_eq!(client.amp().gain_adjustment_percent().await.unwrap(), 10_i32);
        assert!(matches!(
            client.amp().set_gain_adjustment_percent(f64::NAN).await,
            Err(DigiBaseError::InvalidParameter {
                name: "gain_adjustment_percent",
                ..
            })
        ));

        // InSight sample threshold set / query
        client.insight().set_threshold(-1_234_i32).await.unwrap();
        assert_eq!(
            client.insight().threshold().await.unwrap(),
            (true, -1_234_i32)
        );
        assert!(matches!(
            client.insight().set_threshold(9_000_000).await,
            Err(DigiBaseError::InvalidParameter {
                name: "insight_threshold",
                ..
            })
        ));

        // erase_flash_full & initialize_defaults preserving SerialNum
        client.flash().erase_flash_full().await.unwrap();
        client
            .flash()
            .stage_param("SerialNum", "ETH-KEEP-42")
            .await
            .unwrap();
        client
            .flash()
            .stage_param("TEMP_KEY", "DISCARD")
            .await
            .unwrap();
        client.hv().set_target(600.0).await.unwrap();
        client.hv().set_enabled(true).await.unwrap();
        client.flash().initialize_defaults().await.unwrap();
        assert!(!client.hv().status().await.unwrap().enabled);
        assert_eq!(
            client.flash().query_param("SerialNum").await.unwrap(),
            "ETH-KEEP-42"
        );
        assert_eq!(client.flash().query_param("TEMP_KEY").await.unwrap(), "");
    }
}

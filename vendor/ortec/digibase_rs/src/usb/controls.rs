//! Domain-grouped borrowed control handles for [`DigiBaseUsb`].
//!
//! Each handle borrows `&DigiBaseUsb<T>` with zero allocation and serializes all hardware
//! operations through the parent client's async mutex. Typed setters execute atomic
//! read-modify-write (`0x01` -> mutate -> `0x00`) sequences so autonomous hardware updates
//! (live/real counters, `HVActual`, stabilizer drift, preset expiry) are never clobbered.

use std::fmt;
use std::time::Duration;

use crate::error::{DigiBaseError, Result};
use crate::transport::UsbTransport;
use crate::types::{
    AcquisitionMode, AcquisitionState, AcquisitionStatus, HighVoltageStatus, InsightWaveform,
    ListBatch, Polarity, Presets, RoiMask, RoundedOutcome, Spectrum, StabilizerStatus,
    StabilizerWindow,
};
use crate::usb::DigiBaseUsb;
use crate::usb::data::{self, USB_PHA_CHANNELS};
use crate::usb::fpga::{self, FpgaBitstream, FpgaSource, SeuStatus};
use crate::usb::state::{
    AUX_CTL_GATE_MASK, CTRL_GAIN_STAB_EN, CTRL_HV_EN, CTRL_LT_PRESET_EN, CTRL_PHA,
    CTRL_RESET_SHAPING, CTRL_RT_PRESET_EN, CTRL_START, CTRL_ZERO_STAB_EN, CTRL2_CLEAR_COUNTERS,
    CTRL2_HIST_OVERFLOWS, CTRL2_HV_READ_LATCH, CTRL2_PUR_EN, FINE_GAIN_STROBE, HardwareState,
    INSIGHT_ROI_MASK, INSIGHT_TRIG_MASK, INSIGHT_TRIG_SHIFT, OFFSET_STROBE, STATUS_RUNNING,
    STATUS_WFM_READY, WIDTH_FLATTOP_MASK, WIDTH_RISE_MASK, clear_data_memory, read_hardware_state,
    reconcile_stopped_control, write_hardware_state,
};

macro_rules! define_usb_handle {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        pub struct $name<'client, T: UsbTransport = Box<dyn UsbTransport>> {
            client: &'client DigiBaseUsb<T>,
        }

        impl<T: UsbTransport> Copy for $name<'_, T> {}

        impl<T: UsbTransport> Clone for $name<'_, T> {
            fn clone(&self) -> Self {
                *self
            }
        }

        impl<T: UsbTransport> fmt::Debug for $name<'_, T> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name))
                    .field("variant", &self.client.variant())
                    .field("serial", &self.client.serial_number())
                    .finish()
            }
        }

        impl<'client, T: UsbTransport> $name<'client, T> {
            pub(crate) const fn new(client: &'client DigiBaseUsb<T>) -> Self {
                Self { client }
            }
        }
    };
}

const INSIGHT_CTL_MAX: u8 = 0x3F;

define_usb_handle!(
    /// FPGA SRAM configuration, reset, firmware version, and RH SEU telemetry handle.
    UsbFpga
);

define_usb_handle!(
    /// High-voltage power supply target, enable, and 10-bit ADC readback handle.
    UsbHv
);

define_usb_handle!(
    /// Amplifier fine gain, LLD/ULD discriminators, pulse shaping, zero offset, and overflow handle.
    UsbAmp
);

define_usb_handle!(
    /// Live-time and real-time acquisition preset control handle.
    UsbPresets
);

define_usb_handle!(
    /// Hardware gain and zero spectrum stabilizer control handle.
    UsbStabilizer
);

define_usb_handle!(
    /// Pile-Up Rejection (PUR) enable and inspection/protection timing handle.
    UsbPur
);

define_usb_handle!(
    /// Auxiliary digital I/O (`AuxIO`) and gate/control (`AuxCtl`) handle.
    UsbAuxIo
);

define_usb_handle!(
    /// Acquisition lifecycle, mode selection, counter/data clearing, and PHA/List readout handle.
    UsbAcquisition
);

define_usb_handle!(
    /// `InSight` digital oscilloscope arm, trigger/ROI control, and 256-sample waveform handle.
    UsbInsight
);

define_usb_handle!(
    /// Host-side 1024-channel Region-of-Interest (ROI) mask handle.
    UsbRois
);

define_usb_handle!(
    /// Raw 80-byte [`HardwareState`] refresh, cache inspection, and atomic batch-update handle.
    UsbState
);

// ---------------------------------------------------------------------------
// UsbFpga
// ---------------------------------------------------------------------------

impl<T: UsbTransport> UsbFpga<'_, T> {
    /// Ensures the FPGA is configured, loading from `source` only if currently unconfigured.
    ///
    /// Returns `Ok(true)` if a new bitstream was uploaded, or `Ok(false)` if the FPGA was already
    /// configured (attaching non-destructively without disturbing live HV or acquisition).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::Io`], [`DigiBaseError::InvalidParameter`],
    /// [`DigiBaseError::FpgaLoadFailed`], or transport/protocol errors.
    pub async fn ensure_configured(&self, source: &FpgaSource) -> Result<bool> {
        let mut inner = self.client.inner.lock().await;
        let configured = fpga::is_fpga_configured(&mut inner.transport).await?;
        if configured {
            inner.fpga_configured = Some(true);
            if inner.cached_state.is_none() {
                let state = read_hardware_state(&mut inner.transport).await?;
                inner.sync_metadata_from_state(&state);
                inner.cached_state = Some(state);
            }
            drop(inner);
            return Ok(false);
        }

        inner.fpga_configured = Some(false);
        inner.cached_state = None;
        let bitstream = source.resolve_for_variant(self.client.variant())?;
        inner.load_and_initialize_fpga(&bitstream).await?;
        drop(inner);
        Ok(true)
    }

    /// Queries the raw `digiBASE-RH` firmware version via `0x12`; returns `Ok(None)` on Standard.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors on `digiBASE-RH`.
    pub async fn firmware_version(&self) -> Result<Option<u32>> {
        let mut inner = self.client.inner.lock().await;
        fpga::query_rh_version(&mut inner.transport).await
    }

    /// Issues `HardwareResetFPGA` (`0x11`) on `digiBASE-RH`; no-op on Standard `digiBASE`.
    ///
    /// # Errors
    /// Returns transport or [`DigiBaseError::FpgaLoadFailed`] errors on `digiBASE-RH`.
    pub async fn hardware_reset(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        fpga::hardware_reset_fpga(&mut inner.transport).await
    }

    /// Issues `InitFPGA` (`0x04`) to prepare the volatile SRAM FPGA for bitstream loading.
    ///
    /// # Errors
    /// Returns transport or [`DigiBaseError::FpgaLoadFailed`] errors.
    pub async fn init(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        fpga::init_fpga(&mut inner.transport).await?;
        inner.fpga_configured = Some(false);
        inner.cached_state = None;
        drop(inner);
        Ok(())
    }

    /// Queries live FPGA configuration status via opcode `0x06` and updates cached status.
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn is_configured(&self) -> Result<bool> {
        let mut inner = self.client.inner.lock().await;
        let configured = fpga::is_fpga_configured(&mut inner.transport).await?;
        inner.fpga_configured = Some(configured);
        if !configured {
            inner.cached_state = None;
        }
        drop(inner);
        Ok(configured)
    }

    /// Uploads `bitstream` (`0x04` -> chunked `0x05` -> verify `0x06` -> RH `0x11`), pushes safe
    /// cold-boot defaults (HV off, stopped) with shaping/init strobes, and clears spectrum memory.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::FpgaLoadFailed`] errors.
    pub async fn load(&self, bitstream: &FpgaBitstream) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner.load_and_initialize_fpga(bitstream).await
    }

    /// Pulses `Control` bit 7 (`CTRL_RESET_SHAPING`) high then low (`ResetFPGA`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn reset(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner.ensure_configured().await?;
        let mut state = read_hardware_state(&mut inner.transport).await?;
        reconcile_stopped_control(&mut state);
        fpga::reset_fpga(&mut inner.transport, &mut state).await?;
        inner.sync_metadata_from_state(&state);
        inner.cached_state = Some(state);
        drop(inner);
        Ok(())
    }

    /// Reads the Single-Event Upset (SEU) logic status (`0x13` on RH; `0` without I/O on Standard).
    ///
    /// # Errors
    /// Returns transport or protocol errors on `digiBASE-RH`.
    pub async fn seu_status(&self) -> Result<SeuStatus> {
        let mut inner = self.client.inner.lock().await;
        fpga::read_fpga_seu_status(&mut inner.transport).await
    }
}

// ---------------------------------------------------------------------------
// UsbHv
// ---------------------------------------------------------------------------

impl<T: UsbTransport> UsbHv<'_, T> {
    /// Enables or disables the high-voltage supply (`CTRL_HV_EN`) via atomic RMW.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn set_enabled(&self, enabled: bool) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                if enabled {
                    state.control |= CTRL_HV_EN;
                } else {
                    state.control &= !CTRL_HV_EN;
                }
                Ok(())
            })
            .await
    }

    /// Sets the high-voltage target in `0.0..=1200.0` V (`1.25 V` DAC step) via atomic RMW.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if out of
    /// range or non-finite, or transport/protocol errors.
    pub async fn set_target(&self, volts: f64) -> Result<RoundedOutcome<f64>> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| state.set_hv_target_volts(volts))
            .await
    }

    /// Reads live high-voltage status, latching a fresh 10-bit `HVActual` ADC conversion.
    ///
    /// Toggles `Control2` bit 2 (`CTRL2_HV_READ_LATCH`) low then high via `SetHardwareState`
    /// (`0x00`), then reads `GetHardwareState` (`0x01`) and decodes
    /// `((Status & 0x60) << 3) | HVActual`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn status(&self) -> Result<HighVoltageStatus> {
        let mut inner = self.client.inner.lock().await;
        inner.ensure_configured().await?;

        let mut state = read_hardware_state(&mut inner.transport).await?;
        reconcile_stopped_control(&mut state);
        state.control2 &= !CTRL2_HV_READ_LATCH;
        write_hardware_state(&mut inner.transport, &mut state).await?;

        state.control2 |= CTRL2_HV_READ_LATCH;
        write_hardware_state(&mut inner.transport, &mut state).await?;

        let fresh = read_hardware_state(&mut inner.transport).await?;
        inner.sync_metadata_from_state(&fresh);
        inner.cached_state = Some(fresh);
        drop(inner);

        Ok(HighVoltageStatus {
            enabled: (fresh.control & CTRL_HV_EN) != 0,
            target_volts: fresh.hv_target_volts(),
            actual_volts: fresh.hv_actual_volts(),
            polarity: Some(Polarity::Positive),
        })
    }
}

// ---------------------------------------------------------------------------
// UsbAmp
// ---------------------------------------------------------------------------

impl<T: UsbTransport> UsbAmp<'_, T> {
    /// Reads the live target fine gain multiplier (`(FineGainSet & 0x7F_FFFF) * 2^-22`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn fine_gain(&self) -> Result<f64> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.fine_gain())
    }

    /// Reads the live actual fine gain reported by hardware (`FineGainAct`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn fine_gain_actual(&self) -> Result<f64> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.fine_gain_actual())
    }

    /// Reads the stabilizer fine-gain adjustment percentage (`SHOW_GAIN_ADJUSTMENT`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn gain_adjustment_percent(&self) -> Result<i32> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.gain_adjustment_percent())
    }

    /// Reads whether overflow pulses are histogrammed into the top channel (`CTRL2_HIST_OVERFLOWS`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn histogram_overflows(&self) -> Result<bool> {
        let mut inner = self.client.inner.lock().await;
        let state = inner.refresh_state().await?;
        drop(inner);
        Ok((state.control2 & CTRL2_HIST_OVERFLOWS) != 0)
    }

    /// Reads the lower-level discriminator in user MCA channels (`0..=1023`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn lld(&self) -> Result<u16> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.lld_in_user_channels())
    }

    /// Reads the raw 5-bit pulse/shaping rise-width field (`Width & 0x1F`, in `1/12 us` ticks).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn pulse_width_raw(&self) -> Result<u8> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.width & WIDTH_RISE_MASK)
    }

    /// Reads the pulse/shaping rise width in microseconds (`(Width & 0x1F) / 12`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn pulse_width_us(&self) -> Result<f64> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.pulse_width_us())
    }

    /// Sets the target fine gain in `0.4..=1.2` (`2^-16` step) via atomic RMW, recomputing
    /// the gain-coupled `LLD` register so the user-visible LLD channel remains unchanged.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if out of
    /// range or non-finite, or transport/protocol errors.
    pub async fn set_fine_gain(&self, gain: f64) -> Result<RoundedOutcome<f64>> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| state.set_fine_gain_preserving_lld(gain))
            .await
    }

    /// Enables or disables overflow histogramming (`CTRL2_HIST_OVERFLOWS`) via atomic RMW.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn set_histogram_overflows(&self, enabled: bool) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                if enabled {
                    state.control2 |= CTRL2_HIST_OVERFLOWS;
                } else {
                    state.control2 &= !CTRL2_HIST_OVERFLOWS;
                }
                Ok(())
            })
            .await
    }

    /// Sets the lower-level discriminator in user MCA channels (`0..=1023`) via atomic RMW.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if
    /// `channel > 1023`, or transport/protocol errors.
    pub async fn set_lld(&self, channel: u16) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| state.set_lld_user_channels(channel))
            .await
    }

    /// Sets the raw 5-bit pulse/shaping rise-width field (`0..=31`), preserving flat-top bits
    /// and pulsing `CTRL_RESET_SHAPING` (`0x80`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if
    /// `raw > 31`, or transport/protocol errors.
    pub async fn set_pulse_width_raw(&self, raw: u8) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state_with_shaping_pulse(|state| {
                if raw > WIDTH_RISE_MASK {
                    return Err(DigiBaseError::invalid_parameter(
                        "pulse_width_raw",
                        format!("must be in 0..={WIDTH_RISE_MASK}, got {raw}"),
                    ));
                }
                state.width = (state.width & WIDTH_FLATTOP_MASK) | (raw & WIDTH_RISE_MASK);
                Ok(())
            })
            .await
    }

    /// Sets the pulse/shaping rise width in `0.42..=2.58` us (`1/12 us` step) via atomic RMW
    /// and pulses `CTRL_RESET_SHAPING` (`0x80`) high then low to latch the filter change.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if out of
    /// range or non-finite, or transport/protocol errors.
    pub async fn set_pulse_width_us(&self, us: f64) -> Result<RoundedOutcome<f64>> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state_with_shaping_pulse(|state| state.set_pulse_width_us(us))
            .await
    }

    /// Sets the 3-bit shaping flat-top field (`0..=7`), preserving rise-width bits and pulsing
    /// `CTRL_RESET_SHAPING` (`0x80`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if
    /// `raw > 7`, or transport/protocol errors.
    pub async fn set_shaping_flattop_raw(&self, raw: u8) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state_with_shaping_pulse(|state| state.set_flattop(raw))
            .await
    }

    /// Sets the upper-level discriminator channel (`0..=1023`, asserting `ULD_STROBE`) via RMW.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if
    /// `channel > 1023`, or transport/protocol errors.
    pub async fn set_uld(&self, channel: u16) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| state.set_uld_channel(channel))
            .await
    }

    /// Sets the target 15-bit signed zero offset (`-16384..=16383`, asserting `OFFSET_STROBE`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if out of
    /// range, or transport/protocol errors.
    pub async fn set_zero_offset(&self, offset: i16) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner.rmw_state(|state| state.set_offset(offset)).await
    }

    /// Reads the 3-bit shaping flat-top field (`(Width >> 5) & 0x07`, `0..=7`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn shaping_flattop_raw(&self) -> Result<u8> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.flattop())
    }

    /// Reads the upper-level discriminator channel (`0..=1023`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn uld(&self) -> Result<u16> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.uld_channel())
    }

    /// Reads the target 15-bit signed zero offset (`-16384..=16383`) from `OffsetSet`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn zero_offset(&self) -> Result<i16> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.offset_set_value())
    }

    /// Reads the actual 15-bit signed zero offset (`-16384..=16383`) from `OffsetAct`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn zero_offset_actual(&self) -> Result<i16> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.offset_actual())
    }
}

// ---------------------------------------------------------------------------
// UsbPresets
// ---------------------------------------------------------------------------

impl<T: UsbTransport> UsbPresets<'_, T> {
    /// Clears and disables both live-time and real-time presets in a single atomic RMW.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`] if acquisition
    /// is running, or transport/protocol errors.
    pub async fn clear_all(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                if (state.status & STATUS_RUNNING) != 0 {
                    return Err(DigiBaseError::DeviceBusy);
                }
                state.lt_preset = 0;
                state.rt_preset = 0;
                state.control &= !(CTRL_LT_PRESET_EN | CTRL_RT_PRESET_EN);
                Ok(())
            })
            .await
    }

    /// Clears and disables the live-time preset.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`] if acquisition
    /// is running, or transport/protocol errors.
    pub async fn clear_live_time(&self) -> Result<()> {
        self.set_live_time(Duration::ZERO).await.map(|_| ())
    }

    /// Clears and disables the real-time preset.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`] if acquisition
    /// is running, or transport/protocol errors.
    pub async fn clear_real_time(&self) -> Result<()> {
        self.set_real_time(Duration::ZERO).await.map(|_| ())
    }

    /// Reads the live live-time and real-time preset configuration.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn get(&self) -> Result<Presets> {
        let mut inner = self.client.inner.lock().await;
        let state = inner.refresh_state().await?;
        drop(inner);
        Ok(Presets {
            live_time: state.live_preset(),
            real_time: state.real_preset(),
        })
    }

    /// Sets the live-time preset (quantized to 20 ms ticks; [`Duration::ZERO`] disables).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`] if acquisition
    /// is running, [`DigiBaseError::InvalidParameter`] if `duration` overflows 32-bit 20 ms ticks,
    /// or transport errors.
    pub async fn set_live_time(&self, duration: Duration) -> Result<RoundedOutcome<Duration>> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                if (state.status & STATUS_RUNNING) != 0 {
                    return Err(DigiBaseError::DeviceBusy);
                }
                state.set_live_preset(duration)
            })
            .await
    }

    /// Sets the real-time preset (quantized to 20 ms ticks; [`Duration::ZERO`] disables).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`] if acquisition
    /// is running, [`DigiBaseError::InvalidParameter`] if `duration` overflows 32-bit 20 ms ticks,
    /// or transport errors.
    pub async fn set_real_time(&self, duration: Duration) -> Result<RoundedOutcome<Duration>> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                if (state.status & STATUS_RUNNING) != 0 {
                    return Err(DigiBaseError::DeviceBusy);
                }
                state.set_real_preset(duration)
            })
            .await
    }
}

// ---------------------------------------------------------------------------
// UsbStabilizer
// ---------------------------------------------------------------------------

impl<T: UsbTransport> UsbStabilizer<'_, T> {
    /// Reads the raw gain stabilizer bounds `(min, mid, max)`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn gain_bounds(&self) -> Result<(u16, u16, u16)> {
        let mut inner = self.client.inner.lock().await;
        let state = inner.refresh_state().await?;
        drop(inner);
        Ok((
            state.gain_stab_min,
            state.gain_stab_mid,
            state.gain_stab_max,
        ))
    }

    /// Disables the gain stabilizer and re-strobes `FineGainSet` to reset accumulated drift
    /// (`INITIALIZE_GAIN_STABILIZATION`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn initialize_gain(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                state.control &= !CTRL_GAIN_STAB_EN;
                state.fine_gain_set |= FINE_GAIN_STROBE;
                Ok(())
            })
            .await
    }

    /// Disables the zero stabilizer and re-strobes `OffsetSet = 0` to reset accumulated drift
    /// (`INITIALIZE_ZERO_STABILIZATION`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn initialize_zero(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                state.control &= !CTRL_ZERO_STAB_EN;
                state.offset_set = OFFSET_STROBE;
                Ok(())
            })
            .await
    }

    /// Sets raw gain stabilizer bounds `(min, mid, max)` satisfying `0 <= min <= mid <= max <= 1023`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if bounds
    /// are invalid, or transport/protocol errors.
    pub async fn set_gain_bounds(&self, min: u16, mid: u16, max: u16) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| state.set_gain_stabilizer_bounds(min, mid, max))
            .await
    }

    /// Enables or disables the hardware gain stabilizer loop (`CTRL_GAIN_STAB_EN`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn set_gain_enabled(&self, enabled: bool) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                if enabled {
                    state.control |= CTRL_GAIN_STAB_EN;
                } else {
                    state.control &= !CTRL_GAIN_STAB_EN;
                }
                Ok(())
            })
            .await
    }

    /// Configures the gain stabilizer window (`center_channel`, `width_channels`, `enabled`)
    /// in a single atomic RMW.
    ///
    /// When `window.enabled` is `false` and `window.width_channels == 0`, disables the gain
    /// stabilizer without modifying existing bounds. Otherwise validates and expands
    /// `(center_channel, width_channels)` into odd-width `(min, mid, max)` bounds in `0..=1023`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if bounds
    /// are invalid, or transport/protocol errors.
    pub async fn set_gain_window(&self, window: StabilizerWindow) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                if window.enabled || window.width_channels > 0 {
                    state
                        .set_gain_stabilizer_window(window.center_channel, window.width_channels)?;
                }
                if window.enabled {
                    state.control |= CTRL_GAIN_STAB_EN;
                } else {
                    state.control &= !CTRL_GAIN_STAB_EN;
                }
                Ok(())
            })
            .await
    }

    /// Sets raw zero stabilizer bounds `(min, mid, max)` satisfying `0 <= min <= mid <= max <= 1023`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if bounds
    /// are invalid, or transport/protocol errors.
    pub async fn set_zero_bounds(&self, min: u16, mid: u16, max: u16) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| state.set_zero_stabilizer_bounds(min, mid, max))
            .await
    }

    /// Enables or disables the hardware zero stabilizer loop (`CTRL_ZERO_STAB_EN`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn set_zero_enabled(&self, enabled: bool) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                if enabled {
                    state.control |= CTRL_ZERO_STAB_EN;
                } else {
                    state.control &= !CTRL_ZERO_STAB_EN;
                }
                Ok(())
            })
            .await
    }

    /// Configures the zero stabilizer window (`center_channel`, `width_channels`, `enabled`)
    /// in a single atomic RMW.
    ///
    /// When `window.enabled` is `false` and `window.width_channels == 0`, disables the zero
    /// stabilizer without modifying existing bounds. Otherwise validates and expands
    /// `(center_channel, width_channels)` into odd-width `(min, mid, max)` bounds in `0..=1023`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if bounds
    /// are invalid, or transport/protocol errors.
    pub async fn set_zero_window(&self, window: StabilizerWindow) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                if window.enabled || window.width_channels > 0 {
                    state
                        .set_zero_stabilizer_window(window.center_channel, window.width_channels)?;
                }
                if window.enabled {
                    state.control |= CTRL_ZERO_STAB_EN;
                } else {
                    state.control &= !CTRL_ZERO_STAB_EN;
                }
                Ok(())
            })
            .await
    }

    /// Reads the live gain and zero stabilizer window configurations and enable states.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn status(&self) -> Result<StabilizerStatus> {
        let mut inner = self.client.inner.lock().await;
        let state = inner.refresh_state().await?;
        drop(inner);
        Ok(StabilizerStatus {
            gain: state.gain_stabilizer_window(),
            zero: state.zero_stabilizer_window(),
        })
    }

    /// Reads the raw zero stabilizer bounds `(min, mid, max)`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn zero_bounds(&self) -> Result<(u16, u16, u16)> {
        let mut inner = self.client.inner.lock().await;
        let state = inner.refresh_state().await?;
        drop(inner);
        Ok((state.off_stab_min, state.off_stab_mid, state.off_stab_max))
    }
}

// ---------------------------------------------------------------------------
// UsbPur
// ---------------------------------------------------------------------------

impl<T: UsbTransport> UsbPur<'_, T> {
    /// Returns whether the `AllowPUR` feature-mask / shaping-table option is enabled on this
    /// client handle (defaults to `false`).
    pub async fn allow_pur(&self) -> bool {
        self.client.inner.lock().await.allow_pur
    }

    /// Reads whether Pile-Up Rejection (`CTRL2_PUR_EN`) is enabled.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn enabled(&self) -> Result<bool> {
        let mut inner = self.client.inner.lock().await;
        Ok((inner.refresh_state().await?.control2 & CTRL2_PUR_EN) != 0)
    }

    /// Reads the PUR inspection width in microseconds (`PurInspTim / 12`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn inspect_time_us(&self) -> Result<f64> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.pur_inspect_time_us())
    }

    /// Reads the PUR protection width in microseconds (`PurProtTim / 12`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn protect_time_us(&self) -> Result<f64> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.pur_protect_time_us())
    }

    /// Sets the `AllowPUR` feature-mask / shaping-table option on this client handle.
    ///
    /// When `true`, `SHOW_FEATURES` advertises `MIOFEAT_PUR` (word 1 `0x6189800C` vs `0x6089800C`)
    /// and `LIST_SHAPING`/`SET_SHAPING` use the 7-entry PUR shaping table (`0..=6`).
    pub async fn set_allow_pur(&self, allow: bool) {
        self.client.inner.lock().await.allow_pur = allow;
    }

    /// Enables or disables Pile-Up Rejection (`CTRL2_PUR_EN`) via atomic RMW.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn set_enabled(&self, enabled: bool) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                if enabled {
                    state.control2 |= CTRL2_PUR_EN;
                } else {
                    state.control2 &= !CTRL2_PUR_EN;
                }
                Ok(())
            })
            .await
    }

    /// Sets the PUR inspection width in `0.0..=21.25` us (`1/12 us` step) and pulses
    /// `CTRL_RESET_SHAPING` (`0x80`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if out of
    /// range or non-finite, or transport/protocol errors.
    pub async fn set_inspect_time_us(&self, us: f64) -> Result<RoundedOutcome<f64>> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state_with_shaping_pulse(|state| state.set_pur_inspect_time_us(us))
            .await
    }

    /// Sets the PUR protection width in `0.0..=21.25` us (`1/12 us` step) and pulses
    /// `CTRL_RESET_SHAPING` (`0x80`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if out of
    /// range or non-finite, or transport/protocol errors.
    pub async fn set_protect_time_us(&self, us: f64) -> Result<RoundedOutcome<f64>> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state_with_shaping_pulse(|state| state.set_pur_protect_time_us(us))
            .await
    }
}

// ---------------------------------------------------------------------------
// UsbAuxIo
// ---------------------------------------------------------------------------

impl<T: UsbTransport> UsbAuxIo<'_, T> {
    /// Reads the live auxiliary/gate control register (`AuxCtl`; low 4 bits encode gate mode:
    /// `0`=Off, `1`=Coincidence, `3`=Enable, `4`=Event, `8`=Tag).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn aux_ctl(&self) -> Result<u8> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.aux_ctl)
    }

    /// Reads the live auxiliary digital I/O register (`AuxIO`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn aux_io(&self) -> Result<u8> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.aux_io)
    }

    /// Reads the three hardware auxiliary monitor counters `(enable_counter, aux0_counter, aux1_counter)`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn counters(&self) -> Result<(u32, u32, u32)> {
        let mut inner = self.client.inner.lock().await;
        let state = inner.refresh_state().await?;
        drop(inner);
        Ok((state.aux_e_cnt, state.aux0_cnt, state.aux1_cnt))
    }

    /// Writes the 4-bit auxiliary/gate control register (`AuxCtl`, `0x00..=0x0F`) via atomic RMW.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if
    /// `value > 0x0F`, or transport/protocol errors.
    pub async fn set_aux_ctl(&self, value: u8) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                if value > AUX_CTL_GATE_MASK {
                    return Err(DigiBaseError::invalid_parameter(
                        "aux_ctl",
                        format!("must be in 0..=0x{AUX_CTL_GATE_MASK:02X}, got 0x{value:02X}"),
                    ));
                }
                state.aux_ctl = value;
                Ok(())
            })
            .await
    }

    /// Writes the auxiliary digital I/O register (`AuxIO`) via atomic RMW.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn set_aux_io(&self, value: u8) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                state.aux_io = value;
                Ok(())
            })
            .await
    }
}

// ---------------------------------------------------------------------------
// UsbAcquisition
// ---------------------------------------------------------------------------

impl<T: UsbTransport> UsbAcquisition<'_, T> {
    /// Clears live/real counters and MCA spectrum/list memory (matching CONNECTIONS-32 `CLEAR`
    /// `0x0002`), preserving presets and host-side ROIs.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn clear(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner.ensure_configured().await?;
        let mut state = read_hardware_state(&mut inner.transport).await?;
        reconcile_stopped_control(&mut state);
        Self::clear_counters_locked(&mut inner.transport, &mut state).await?;
        clear_data_memory(&mut inner.transport, &mut state).await?;
        inner.sync_metadata_from_state(&state);
        inner.cached_state = Some(state);
        drop(inner);
        Ok(())
    }

    /// Clears counters, MCA spectrum/list memory, live/real presets, and host-side ROIs
    /// atomically (matching CONNECTIONS-32 `CLEAR_ALL` `0x0003`).
    ///
    /// Rejects with [`DigiBaseError::DeviceBusy`] if acquisition is currently running.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`], or
    /// transport/protocol errors.
    pub async fn clear_all(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner.ensure_configured().await?;
        let mut state = read_hardware_state(&mut inner.transport).await?;
        if (state.status & STATUS_RUNNING) != 0 {
            inner.sync_metadata_from_state(&state);
            inner.cached_state = Some(state);
            drop(inner);
            return Err(DigiBaseError::DeviceBusy);
        }
        reconcile_stopped_control(&mut state);
        state.lt_preset = 0;
        state.rt_preset = 0;
        state.control &= !(CTRL_LT_PRESET_EN | CTRL_RT_PRESET_EN);
        Self::clear_counters_locked(&mut inner.transport, &mut state).await?;
        clear_data_memory(&mut inner.transport, &mut state).await?;
        inner.rois.clear_all();
        inner.sync_metadata_from_state(&state);
        inner.cached_state = Some(state);
        drop(inner);
        Ok(())
    }

    /// Clears hardware live-time and real-time counters by pulsing `Control2` bit 0
    /// (`CTRL2_CLEAR_COUNTERS`) high then low.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn clear_counters(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner.ensure_configured().await?;
        let mut state = read_hardware_state(&mut inner.transport).await?;
        reconcile_stopped_control(&mut state);
        Self::clear_counters_locked(&mut inner.transport, &mut state).await?;
        inner.sync_metadata_from_state(&state);
        inner.cached_state = Some(state);
        drop(inner);
        Ok(())
    }

    async fn clear_counters_locked(transport: &mut T, state: &mut HardwareState) -> Result<()> {
        state.control2 |= CTRL2_CLEAR_COUNTERS;
        write_hardware_state(transport, state).await?;
        state.control2 &= !CTRL2_CLEAR_COUNTERS;
        state.live_time = 0;
        state.real_time = 0;
        write_hardware_state(transport, state).await?;
        Ok(())
    }

    /// Clears MCA spectrum / list memory (`0x02` zero-fill on Standard; `0x04` HS clear on RH).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn clear_data(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner.ensure_configured().await?;
        let mut state = read_hardware_state(&mut inner.transport).await?;
        reconcile_stopped_control(&mut state);
        clear_data_memory(&mut inner.transport, &mut state).await?;
        inner.sync_metadata_from_state(&state);
        inner.cached_state = Some(state);
        drop(inner);
        Ok(())
    }

    /// Returns the active [`AcquisitionMode`], synchronizing `Pha` vs `List` from live hardware
    /// `Control & CTRL_PHA` (while preserving host-tracked [`AcquisitionMode::Sample`]).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn mode(&self) -> Result<AcquisitionMode> {
        let mut inner = self.client.inner.lock().await;
        inner.refresh_state().await?;
        let mode = inner.mode;
        drop(inner);
        Ok(mode)
    }

    /// Reads up to `max_words` 32-bit List Mode FIFO words (`0` or `>= 16`, rounded down to
    /// 64-byte hardware transfer blocks).
    ///
    /// Preserves the USB bulk fast path (skipping `SetHardwareState` when `MemStart == 0`
    /// and `MemSize` is unchanged), while refreshing hardware state before any `SetHardwareState`
    /// write so autonomous hardware fields are never clobbered.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if
    /// `max_words` is in `1..16` or overflows 16-bit block count, or transport/protocol errors.
    pub async fn read_list_events(&self, max_words: usize) -> Result<ListBatch> {
        let mut inner = self.client.inner.lock().await;
        inner.ensure_configured().await?;
        if max_words == 0 {
            return Ok(ListBatch::default());
        }
        if max_words < 16 {
            return Err(DigiBaseError::invalid_parameter(
                "max_words",
                format!(
                    "must be 0 or at least 16 words (1 hardware 64-byte block), got {max_words}"
                ),
            ));
        }

        let blocks = max_words / 16;
        let mem_size = u16::try_from(blocks).ok().ok_or_else(|| {
            DigiBaseError::invalid_parameter(
                "max_words",
                format!("max_words ({max_words}) exceeds 16-bit MemSize block limit"),
            )
        })?;
        let needs_mem_update = match inner.cached_state {
            Some(cached) => cached.mem_start != 0 || cached.mem_size != mem_size,
            None => true,
        };

        let mut state = if needs_mem_update {
            let mut fetched = read_hardware_state(&mut inner.transport).await?;
            reconcile_stopped_control(&mut fetched);
            fetched
        } else {
            inner.cached_state.unwrap_or_default()
        };

        let batch = data::read_list_batch(&mut inner.transport, &mut state, max_words).await?;
        inner.sync_metadata_from_state(&state);
        inner.cached_state = Some(state);
        drop(inner);
        Ok(batch)
    }

    /// Reads the full 1024-channel PHA spectrum with live/real time and host-side ROI flags.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn read_spectrum(&self) -> Result<Spectrum> {
        self.read_spectrum_range(0, USB_PHA_CHANNELS).await
    }

    /// Reads a PHA spectrum slice (`start_channel..start_channel + num_channels`) with fresh
    /// live/real timers and host-side ROI flags overlaid.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if the
    /// range exceeds 1024 channels, or transport/protocol errors.
    pub async fn read_spectrum_range(
        &self,
        start_channel: u16,
        num_channels: u16,
    ) -> Result<Spectrum> {
        let mut inner = self.client.inner.lock().await;
        inner.ensure_configured().await?;
        let mut state = read_hardware_state(&mut inner.transport).await?;
        reconcile_stopped_control(&mut state);
        let inner_ref = &mut *inner;
        let spectrum = data::read_pha_spectrum(
            &mut inner_ref.transport,
            &mut state,
            &inner_ref.rois,
            start_channel,
            num_channels,
        )
        .await?;
        inner.sync_metadata_from_state(&state);
        inner.cached_state = Some(state);
        drop(inner);
        Ok(spectrum)
    }

    /// Switches acquisition mode (`Pha`, `List`, or `Sample`), rejecting changes while acquiring.
    ///
    /// When `CTRL_PHA` actually changes (`Pha` <-> `List`), pulses `CTRL_RESET_SHAPING` (`0x80`)
    /// high then low; skips USB writes if `CTRL_PHA` is already in the requested state.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`] if acquisition
    /// is running, or transport/protocol errors.
    pub async fn set_mode(&self, mode: AcquisitionMode) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner.ensure_configured().await?;
        let mut state = read_hardware_state(&mut inner.transport).await?;
        if (state.status & STATUS_RUNNING) != 0 {
            inner.sync_metadata_from_state(&state);
            inner.cached_state = Some(state);
            drop(inner);
            return Err(DigiBaseError::DeviceBusy);
        }
        reconcile_stopped_control(&mut state);

        match mode {
            AcquisitionMode::Pha | AcquisitionMode::List => {
                let want_pha = mode == AcquisitionMode::Pha;
                let has_pha = (state.control & CTRL_PHA) != 0;
                if want_pha != has_pha {
                    if want_pha {
                        state.control |= CTRL_PHA;
                    } else {
                        state.control &= !CTRL_PHA;
                    }
                    state.control |= CTRL_RESET_SHAPING;
                    write_hardware_state(&mut inner.transport, &mut state).await?;
                    state.control &= !CTRL_RESET_SHAPING;
                    write_hardware_state(&mut inner.transport, &mut state).await?;
                }
            }
            AcquisitionMode::Sample => {}
        }

        inner.mode = mode;
        inner.histogram_overflows = (state.control2 & CTRL2_HIST_OVERFLOWS) != 0;
        inner.cached_state = Some(state);
        drop(inner);
        Ok(())
    }

    /// Starts data acquisition.
    ///
    /// 1. Refreshes live hardware state and rejects if already running
    ///    ([`DigiBaseError::DeviceBusy`]).
    /// 2. In [`AcquisitionMode::Sample`], clears both preset-enable bits and skips preset-expiry
    ///    checks; in `Pha`/`List` modes, enables `CTRL_LT_PRESET_EN` / `CTRL_RT_PRESET_EN` for any
    ///    non-zero preset and rejects if the elapsed counter has already reached or exceeded that
    ///    preset ([`DigiBaseError::CommandRejected`] with `macro_code = 0, micro_code = 2`).
    /// 3. Pulses `CTRL_START` `0` -> `1` via `SetHardwareState` (`0x00`).
    /// 4. Arms the `InSight` oscilloscope trigger via [`data::arm_insight`].
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`],
    /// [`DigiBaseError::CommandRejected`], or transport/protocol errors.
    pub async fn start(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner.ensure_configured().await?;
        let mut state = read_hardware_state(&mut inner.transport).await?;

        if (state.status & STATUS_RUNNING) != 0 {
            inner.sync_metadata_from_state(&state);
            inner.cached_state = Some(state);
            drop(inner);
            return Err(DigiBaseError::DeviceBusy);
        }

        if inner.mode == AcquisitionMode::Sample {
            state.control &= !(CTRL_LT_PRESET_EN | CTRL_RT_PRESET_EN);
        } else {
            if state.lt_preset > 0 {
                if state.live_time >= state.lt_preset {
                    inner.sync_metadata_from_state(&state);
                    inner.cached_state = Some(state);
                    drop(inner);
                    return Err(DigiBaseError::CommandRejected {
                        macro_code: 0,
                        micro_code: 2,
                    });
                }
                state.control |= CTRL_LT_PRESET_EN;
            } else {
                state.control &= !CTRL_LT_PRESET_EN;
            }

            if state.rt_preset > 0 {
                if state.real_time >= state.rt_preset {
                    inner.sync_metadata_from_state(&state);
                    inner.cached_state = Some(state);
                    drop(inner);
                    return Err(DigiBaseError::CommandRejected {
                        macro_code: 0,
                        micro_code: 2,
                    });
                }
                state.control |= CTRL_RT_PRESET_EN;
            } else {
                state.control &= !CTRL_RT_PRESET_EN;
            }
        }

        state.control &= !CTRL_START;
        write_hardware_state(&mut inner.transport, &mut state).await?;
        state.control |= CTRL_START;
        write_hardware_state(&mut inner.transport, &mut state).await?;

        data::arm_insight(&mut inner.transport, &mut state).await?;
        inner.sync_metadata_from_state(&state);
        inner.cached_state = Some(state);
        drop(inner);
        Ok(())
    }

    /// Reads live acquisition status, elapsed live/real timers, preset flags, and `InSight`
    /// readiness.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn status(&self) -> Result<AcquisitionStatus> {
        let mut inner = self.client.inner.lock().await;
        let state = inner.refresh_state().await?;
        drop(inner);
        Ok(AcquisitionStatus {
            state: if (state.status & STATUS_RUNNING) != 0 {
                AcquisitionState::Running
            } else {
                AcquisitionState::Idle
            },
            live_time: state.live_time(),
            real_time: state.real_time(),
            live_preset_enabled: (state.control & CTRL_LT_PRESET_EN) != 0,
            real_preset_enabled: (state.control & CTRL_RT_PRESET_EN) != 0,
            insight_ready: (state.status & STATUS_WFM_READY) != 0,
        })
    }

    /// Stops data acquisition by clearing `CTRL_START` via atomic RMW.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn stop(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                state.control &= !CTRL_START;
                Ok(())
            })
            .await
    }
}

// ---------------------------------------------------------------------------
// UsbInsight
// ---------------------------------------------------------------------------

impl<T: UsbTransport> UsbInsight<'_, T> {
    /// Arms the `InSight` waveform trigger (`InSightCtl` bit 5 low -> refresh -> high).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn arm(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner.ensure_configured().await?;
        let mut state = read_hardware_state(&mut inner.transport).await?;
        reconcile_stopped_control(&mut state);
        data::arm_insight(&mut inner.transport, &mut state).await?;
        inner.sync_metadata_from_state(&state);
        inner.cached_state = Some(state);
        drop(inner);
        Ok(())
    }

    /// Reads the live `InSightCtl` register byte.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn control(&self) -> Result<u8> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.insight_ctl)
    }

    /// Reads a 256-sample `InSight` oscilloscope waveform (`0x03`) and re-arms the trigger.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::CommandRejected`]
    /// (`macro_code = 0, micro_code = 0x80`) if no waveform is ready, or transport/protocol errors.
    pub async fn read_waveform(&self) -> Result<InsightWaveform> {
        let mut inner = self.client.inner.lock().await;
        inner.ensure_configured().await?;
        let mut state = inner.cached_state.unwrap_or_default();
        let res = data::read_insight_waveform(&mut inner.transport, &mut state).await;
        let state_refreshed = matches!(
            res,
            Ok(_)
                | Err(DigiBaseError::CommandRejected {
                    macro_code: 0,
                    micro_code: 0x80,
                })
        );
        if state_refreshed {
            inner.sync_metadata_from_state(&state);
            inner.cached_state = Some(state);
        }
        drop(inner);
        res
    }

    /// Reads the 2-bit `InSight` ROI marker selector (`InSightCtl` bits `0..=1`: `0`=PKDET,
    /// `1`=BUSY, `2`=ULD, `3`=LLD).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn roi_sample_bits(&self) -> Result<u8> {
        let mut inner = self.client.inner.lock().await;
        Ok(inner.refresh_state().await?.insight_ctl & INSIGHT_ROI_MASK)
    }

    /// Writes the 6-bit `InSightCtl` register (`0x00..=0x3F`) via atomic RMW.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if
    /// `value > 0x3F`, or transport/protocol errors.
    pub async fn set_control(&self, value: u8) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                if value > INSIGHT_CTL_MAX {
                    return Err(DigiBaseError::invalid_parameter(
                        "insight_ctl",
                        format!("must be in 0..=0x{INSIGHT_CTL_MAX:02X}, got 0x{value:02X}"),
                    ));
                }
                state.insight_ctl = value;
                Ok(())
            })
            .await
    }

    /// Sets the 2-bit `InSight` ROI marker selector (`0..=3`: `0`=PKDET, `1`=BUSY, `2`=ULD,
    /// `3`=LLD) in `InSightCtl` bits `0..=1` via atomic RMW.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if
    /// `bits > 3`, or transport/protocol errors.
    pub async fn set_roi_sample_bits(&self, bits: u8) -> Result<()> {
        if bits > INSIGHT_ROI_MASK {
            return Err(DigiBaseError::invalid_parameter(
                "roi_sample_bits",
                format!("must be in 0..={INSIGHT_ROI_MASK}, got {bits}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                state.insight_ctl = (state.insight_ctl & !INSIGHT_ROI_MASK) | bits;
                Ok(())
            })
            .await
    }

    /// Sets the 2-bit `InSight` trigger source (`0..=3`: `0`=Enable, `1`=`PeakDet`, `2`=LLD,
    /// `3`=Random) in `InSightCtl` bits `2..=3` via atomic RMW.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`] if
    /// `trigger > 3`, or transport/protocol errors.
    pub async fn set_trigger_source(&self, trigger: u8) -> Result<()> {
        if trigger > 3 {
            return Err(DigiBaseError::invalid_parameter(
                "trigger_source",
                format!("must be in 0..=3, got {trigger}"),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        inner
            .rmw_state(|state| {
                state.insight_ctl =
                    (state.insight_ctl & !INSIGHT_TRIG_MASK) | (trigger << INSIGHT_TRIG_SHIFT);
                Ok(())
            })
            .await
    }

    /// Reads the 2-bit `InSight` trigger source (`0`=Enable, `1`=`PeakDet`, `2`=LLD, `3`=Random)
    /// from `InSightCtl` bits `2..=3`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn trigger_source(&self) -> Result<u8> {
        let mut inner = self.client.inner.lock().await;
        Ok((inner.refresh_state().await?.insight_ctl & INSIGHT_TRIG_MASK) >> INSIGHT_TRIG_SHIFT)
    }
}

// ---------------------------------------------------------------------------
// UsbRois
// ---------------------------------------------------------------------------

impl<T: UsbTransport> UsbRois<'_, T> {
    /// Clears every channel in the host-side 1024-channel ROI mask.
    pub async fn clear_all(&self) {
        let mut inner = self.client.inner.lock().await;
        inner.rois.clear_all();
    }

    /// Clears ROI flags for channels `start..start + len` in the host-side 1024-channel mask.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `start + len > 1024`.
    pub async fn clear_range(&self, start: usize, len: usize) -> Result<()> {
        validate_roi_range(start, len)?;
        let mut inner = self.client.inner.lock().await;
        inner.rois.clear_range(start, len);
        drop(inner);
        Ok(())
    }

    /// Replaces the host-side ROI mask with `mask` (must have exact length `1024`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `mask.len() != 1024`.
    pub async fn load_mask(&self, mask: RoiMask) -> Result<()> {
        let expected = usize::from(USB_PHA_CHANNELS);
        if mask.len() != expected {
            return Err(DigiBaseError::invalid_parameter(
                "roi_mask",
                format!("must have exactly {expected} channels, got {}", mask.len()),
            ));
        }
        let mut inner = self.client.inner.lock().await;
        inner.rois = mask;
        drop(inner);
        Ok(())
    }

    /// Returns a cloned copy of the host-side 1024-channel [`RoiMask`].
    pub async fn mask(&self) -> RoiMask {
        let inner = self.client.inner.lock().await;
        let mask = inner.rois.clone();
        drop(inner);
        mask
    }

    /// Marks channels `start..start + len` as ROI in the host-side 1024-channel mask.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `start + len > 1024`.
    pub async fn set_range(&self, start: usize, len: usize) -> Result<()> {
        validate_roi_range(start, len)?;
        let mut inner = self.client.inner.lock().await;
        inner.rois.set_range(start, len);
        drop(inner);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// UsbState
// ---------------------------------------------------------------------------

impl<T: UsbTransport> UsbState<'_, T> {
    /// Returns the last-fetched [`HardwareState`] snapshot without performing any USB I/O.
    pub async fn cached(&self) -> Option<HardwareState> {
        let inner = self.client.inner.lock().await;
        let cached = inner.cached_state;
        drop(inner);
        cached
    }

    /// Resets hardware registers to safe defaults (HV off, acquisition stopped, PHA mode) via
    /// `SetHardwareState` (`0x00`), updating cached state and resetting host acquisition mode to
    /// [`AcquisitionMode::Pha`].
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn initialize(&self) -> Result<()> {
        let mut inner = self.client.inner.lock().await;
        inner.ensure_configured().await?;
        let mut state = HardwareState::default_safe();
        write_hardware_state(&mut inner.transport, &mut state).await?;
        inner.mode = AcquisitionMode::Pha;
        inner.sync_metadata_from_state(&state);
        inner.cached_state = Some(state);
        drop(inner);
        Ok(())
    }

    /// Fetches a fresh 80-byte [`HardwareState`] from the device via `0x01` and updates the cache.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, or protocol errors.
    pub async fn refresh(&self) -> Result<HardwareState> {
        let mut inner = self.client.inner.lock().await;
        inner.refresh_state().await
    }

    /// Executes an atomic single-round-trip read-modify-write (`0x01` -> `mutator` -> `0x00`) under
    /// the device mutex, allowing callers to batch multiple register mutations safely.
    ///
    /// If `mutator` returns `Err`, no `SetHardwareState` (`0x00`) write is sent to the device.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], any error returned by `mutator`, or
    /// transport/protocol errors.
    pub async fn update<F, R>(&self, mutator: F) -> Result<R>
    where
        F: FnOnce(&mut HardwareState) -> Result<R>,
    {
        let mut inner = self.client.inner.lock().await;
        inner.rmw_state(mutator).await
    }
}

fn validate_roi_range(start: usize, len: usize) -> Result<()> {
    let limit = usize::from(USB_PHA_CHANNELS);
    if start >= limit {
        return Err(DigiBaseError::invalid_parameter(
            "start",
            format!("must be < {limit}, got {start}"),
        ));
    }
    let end = start.checked_add(len).ok_or_else(|| {
        DigiBaseError::invalid_parameter("roi_range", "start + len overflowed usize")
    })?;
    if end > limit {
        return Err(DigiBaseError::invalid_parameter(
            "roi_range",
            format!("range {start}..{end} exceeds {limit} channels"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{DigiBaseUsbVariant, MockUsbTransport, UsbPipe};
    use crate::types::ROI_BIT;
    use crate::usb::state::{CTRL2_INIT_STROBE, INSIGHT_ARM_WFM};

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn digibase_usb_types_are_send_and_sync() {
        assert_send_sync::<DigiBaseUsb>();
        assert_send_sync::<DigiBaseUsb<MockUsbTransport>>();
    }

    #[cfg(feature = "usb")]
    #[test]
    fn nusb_constructors_are_callable_without_turbofish() {
        let _: fn() -> Result<Vec<crate::transport::UsbDeviceInfo>> = DigiBaseUsb::list_devices;
        let _ = DigiBaseUsb::connect_first;
        let _ = DigiBaseUsb::connect_serial;
    }

    #[tokio::test]
    async fn cold_boot_connect_standard_and_rh_loads_fpga_initializes_safe_state_and_clears_data() {
        for variant in [
            DigiBaseUsbVariant::Standard,
            DigiBaseUsbVariant::RadiationHardened,
        ] {
            let mut mock = MockUsbTransport::new_unconfigured(variant).with_serial("COLD-01");
            mock.set_pha_channel(42, 999);
            let bs = FpgaBitstream::from_bytes(vec![0xAB; 256]).unwrap();
            let src = FpgaSource::Bitstream(bs.clone());

            let client = DigiBaseUsb::connect_transport(mock, Some(&src))
                .await
                .unwrap();

            assert_eq!(client.variant(), variant);
            assert_eq!(client.serial_number(), Some("COLD-01"));
            assert!(client.fpga().is_configured().await.unwrap());

            let cached = client
                .state()
                .cached()
                .await
                .expect("cold boot caches state");
            assert_eq!(cached.control, CTRL_PHA);
            assert_eq!(cached.control & CTRL_HV_EN, 0);
            assert_eq!(cached.control & CTRL_START, 0);
            assert_eq!(cached.control & CTRL_RESET_SHAPING, 0);
            assert_eq!(cached.control2 & CTRL2_INIT_STROBE, 0);
            assert_eq!(cached.hv_setting, 0);

            // Data memory was cleared during cold boot
            let spectrum = client.acquisition().read_spectrum().await.unwrap();
            assert_eq!(spectrum.counts.get(42).copied(), Some(0));

            // Inspect wire log under mutex to verify shaping/init pulse + clear + RH hw reset
            let inner = client.inner.lock().await;
            assert_eq!(inner.transport.fpga_bitstream_received(), bs.as_bytes());
            if variant == DigiBaseUsbVariant::RadiationHardened {
                assert_eq!(inner.transport.fpga_hardware_reset_count(), 1);
            } else {
                assert_eq!(inner.transport.fpga_hardware_reset_count(), 0);
            }

            let set_writes: Vec<Vec<u8>> = inner
                .transport
                .exchanges()
                .iter()
                .filter(|ex| ex.pipe == variant.mca_pipe() && ex.tx.first() == Some(&0x00))
                .map(|ex| ex.tx.clone())
                .collect();
            drop(inner);
            assert!(set_writes.len() >= 2);
            let write0 = set_writes.first().expect("write0");
            let write1 = set_writes.get(1).expect("write1");
            // First SetHardwareState asserted CTRL_RESET_SHAPING, CTRL2_INIT_STROBE, and CTRL2_CLEAR_COUNTERS
            assert_ne!(write0.get(1).copied().unwrap_or(0) & CTRL_RESET_SHAPING, 0);
            assert_ne!(write0.get(77).copied().unwrap_or(0) & CTRL2_INIT_STROBE, 0);
            assert_ne!(
                write0.get(77).copied().unwrap_or(0) & CTRL2_CLEAR_COUNTERS,
                0
            );
            // Second SetHardwareState cleared all three pulse bits
            assert_eq!(
                write1.get(1).copied().unwrap_or(0xFF) & CTRL_RESET_SHAPING,
                0
            );
            assert_eq!(
                write1.get(77).copied().unwrap_or(0xFF) & CTRL2_INIT_STROBE,
                0
            );
            assert_eq!(
                write1.get(77).copied().unwrap_or(0xFF) & CTRL2_CLEAR_COUNTERS,
                0
            );
        }
    }

    #[tokio::test]
    async fn hot_attach_on_configured_unit_is_nondestructive_and_skips_rbf_upload() {
        let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard).with_serial("HOT-99");
        // Put hardware in live state: HV enabled at 800 V (raw 640), running in List mode!
        {
            let hw = mock.hardware_state_mut();
            *hw.first_mut().expect("ctrl byte") = CTRL_HV_EN | CTRL_START; // List mode (CTRL_PHA=0), HV ON, Running
            *hw.get_mut(1).expect("status byte") = STATUS_RUNNING;
            hw.get_mut(42..44)
                .expect("hv_setting bytes")
                .copy_from_slice(&640_u16.to_le_bytes()); // 800 V
            hw.get_mut(28..32)
                .expect("live_time bytes")
                .copy_from_slice(&250_u32.to_le_bytes()); // 5.0 s live time
        }

        let bs = FpgaBitstream::from_bytes(vec![0x55; 128]).unwrap();
        let src = FpgaSource::Bitstream(bs);

        let client = DigiBaseUsb::connect_transport(mock, Some(&src))
            .await
            .unwrap();

        // Bitstream MUST NOT have been uploaded
        let (rx_len, tx_list): (usize, Vec<Vec<u8>>) = {
            let inner = client.inner.lock().await;
            let len = inner.transport.fpga_bitstream_received().len();
            let txs = inner
                .transport
                .exchanges()
                .iter()
                .map(|ex| ex.tx.clone())
                .collect();
            drop(inner);
            (len, txs)
        };
        assert_eq!(rx_len, 0);
        assert_eq!(tx_list, vec![vec![0x06], vec![0x01]]);

        // HV stayed ON, acquisition stayed running, mode derived as List
        let acq_status = client.acquisition().status().await.unwrap();
        assert!(acq_status.is_running());
        assert_eq!(acq_status.live_time, Duration::from_secs(5));
        assert_eq!(
            client.acquisition().mode().await.unwrap(),
            AcquisitionMode::List
        );

        let hv = client.hv().status().await.unwrap();
        assert!(hv.enabled);
        assert_eq!(hv.target_volts, 800.0_f64);
        assert_eq!(hv.actual_volts, 800.0_f64);

        // ensure_configured also returns Ok(false) and stays non-destructive
        assert!(!client.fpga().ensure_configured(&src).await.unwrap());
        assert!(client.acquisition().status().await.unwrap().is_running());
    }

    #[tokio::test]
    async fn cold_connect_without_fpga_guards_mca_ops_until_fpga_load() {
        let mock = MockUsbTransport::new_unconfigured(DigiBaseUsbVariant::RadiationHardened)
            .with_serial("UNCONF-01");
        let client = DigiBaseUsb::connect_transport(mock, None).await.unwrap();

        // Device info works while unconfigured (returns firmware_version = None on RH)
        let info = client.device_info().await.unwrap();
        assert_eq!(info.model, "digiBASE-RH");
        assert_eq!(info.serial.as_deref(), Some("UNCONF-01"));
        assert_eq!(info.firmware_version, None);

        // Clear exchanges to confirm guarded MCA ops emit ZERO USB traffic!
        client.inner.lock().await.transport.clear_exchanges();
        assert!(matches!(
            client.hv().status().await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        assert!(matches!(
            client.hv().set_enabled(true).await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        assert!(matches!(
            client.amp().fine_gain().await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        assert!(matches!(
            client.acquisition().start().await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        assert!(matches!(
            client.state().refresh().await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        assert_eq!(client.inner.lock().await.transport.exchanges().len(), 0);

        assert!(!client.fpga().is_configured().await.unwrap());

        // Now explicitly load FPGA bitstream -> unlocks MCA operations and RH version query
        let bs = FpgaBitstream::from_bytes(vec![0x7E; 64]).unwrap();
        client.fpga().load(&bs).await.unwrap();
        assert!(client.fpga().is_configured().await.unwrap());

        client.inner.lock().await.transport.set_firmware_version(7);
        let info_after = client.device_info().await.unwrap();
        assert_eq!(info_after.firmware_version.as_deref(), Some("DBAS-007"));

        let hv = client.hv().status().await.unwrap();
        assert!(!hv.enabled);
        assert_eq!(hv.target_volts, 0.0_f64);
    }

    #[tokio::test]
    async fn rmw_setters_preserve_autonomous_hardware_counters_and_preset_expiry() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::connect_transport(mock, None).await.unwrap();

        // Start acquisition so cached_state has CTRL_START set and live/real = 0
        client.acquisition().start().await.unwrap();
        assert_ne!(
            client.state().cached().await.unwrap().control & CTRL_START,
            0
        );

        // Simulate autonomous hardware progression: live/real timers advance and preset expires,
        // clearing CTRL_START and STATUS_RUNNING inside the device without host knowledge!
        {
            let mut inner = client.inner.lock().await;
            let hw = inner.transport.hardware_state_mut();
            *hw.first_mut().expect("ctrl byte") &= !CTRL_START;
            *hw.get_mut(1).expect("status byte") &= !STATUS_RUNNING;
            hw.get_mut(28..32)
                .expect("live_time bytes")
                .copy_from_slice(&500_u32.to_le_bytes()); // 10.0 s live
            hw.get_mut(36..40)
                .expect("real_time bytes")
                .copy_from_slice(&600_u32.to_le_bytes()); // 12.0 s real
            drop(inner);
        }

        // Now call typed setters (set_hv_target, set_lld)
        let hv_out = client.hv().set_target(750.0_f64).await.unwrap();
        assert_eq!(hv_out.applied, 750.0_f64);
        client.amp().set_lld(25).await.unwrap();

        // Counters must still be intact and stale CTRL_START must NOT have been resurrected!
        let status = client.acquisition().status().await.unwrap();
        assert!(!status.is_running());
        assert_eq!(status.live_time, Duration::from_secs(10));
        assert_eq!(status.real_time, Duration::from_secs(12));
        assert_eq!(client.amp().lld().await.unwrap(), 25);
        assert_eq!(
            client.state().cached().await.unwrap().control & CTRL_START,
            0
        );
    }

    #[tokio::test]
    async fn hv_status_toggles_control2_bit2_low_then_high_before_reading_10bit_actual() {
        let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        // Override raw 10-bit HV actual to 601 (0x259 -> 751.25 V -> rounded 751 V)
        mock.set_hv_actual_raw(Some(601));
        // Pre-set Control2 bit 2 high to prove status() explicitly drives it low then high!
        *mock.hardware_state_mut().get_mut(76).unwrap() |= CTRL2_HV_READ_LATCH;

        let client = DigiBaseUsb::connect_transport(mock, None).await.unwrap();
        client.hv().set_target(750.0_f64).await.unwrap();
        client.hv().set_enabled(true).await.unwrap();

        client.inner.lock().await.transport.clear_exchanges();
        let status = client.hv().status().await.unwrap();
        assert!(status.enabled);
        assert_eq!(status.target_volts, 750.0_f64);
        assert_eq!(status.actual_volts, 751.0_f64);
        assert_eq!(status.polarity, Some(Polarity::Positive));

        // Verify exact 4-transfer wire sequence:
        // 0: GetHardwareState (0x01)
        // 1: SetHardwareState (0x00) with Control2 bit 2 == 0
        // 2: SetHardwareState (0x00) with Control2 bit 2 == 1 (rising edge latches 10-bit ADC)
        // 3: GetHardwareState (0x01) reading latched Status bits 5..6 + HVActual
        let txs: Vec<Vec<u8>> = {
            let inner = client.inner.lock().await;
            let list = inner
                .transport
                .exchanges()
                .iter()
                .map(|ex| ex.tx.clone())
                .collect();
            drop(inner);
            list
        };
        assert_eq!(txs.len(), 4);
        let ex0 = txs.first().expect("ex0");
        let ex1 = txs.get(1).expect("ex1");
        let ex2 = txs.get(2).expect("ex2");
        let ex3 = txs.get(3).expect("ex3");
        assert_eq!(ex0.as_slice(), [0x01]);
        assert_eq!(ex1.first().copied(), Some(0x00));
        assert_eq!(
            ex1.get(77).copied().unwrap_or(0xFF) & CTRL2_HV_READ_LATCH,
            0
        );
        assert_eq!(ex2.first().copied(), Some(0x00));
        assert_eq!(
            ex2.get(77).copied().unwrap_or(0) & CTRL2_HV_READ_LATCH,
            CTRL2_HV_READ_LATCH
        );
        assert_eq!(ex3.as_slice(), [0x01]);
    }

    #[tokio::test]
    async fn amp_controls_preserve_lld_report_rounding_and_pulse_shaping_reset() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::connect_transport(mock, None).await.unwrap();

        client.amp().set_lld(40).await.unwrap();
        assert_eq!(client.amp().lld().await.unwrap(), 40);

        // Changing fine gain from 0.5 to 1.0 must preserve user LLD == 40
        let fg_exact = client.amp().set_fine_gain(1.0_f64).await.unwrap();
        assert!(!fg_exact.is_rounded());
        assert_eq!(fg_exact.applied, 1.0_f64);
        assert_eq!(client.amp().fine_gain().await.unwrap(), 1.0_f64);
        assert_eq!(client.amp().fine_gain_actual().await.unwrap(), 1.0_f64);
        assert_eq!(client.amp().gain_adjustment_percent().await.unwrap(), 0_i32);
        assert_eq!(client.amp().lld().await.unwrap(), 40);

        // Rounding reported on non-exact step (0.4)
        let fg_rnd = client.amp().set_fine_gain(0.4_f64).await.unwrap();
        assert!(fg_rnd.is_rounded());
        assert_eq!(client.amp().lld().await.unwrap(), 40);

        // Out-of-range rejected with InvalidParameter
        assert!(matches!(
            client.amp().set_fine_gain(0.39_f64).await,
            Err(DigiBaseError::InvalidParameter {
                name: "fine_gain",
                ..
            })
        ));
        assert!(matches!(
            client.amp().set_lld(1024).await,
            Err(DigiBaseError::InvalidParameter { name: "lld", .. })
        ));
        assert!(matches!(
            client.amp().set_uld(1024).await,
            Err(DigiBaseError::InvalidParameter { name: "uld", .. })
        ));

        // ULD, zero offset, histogram overflows
        client.amp().set_uld(900).await.unwrap();
        assert_eq!(client.amp().uld().await.unwrap(), 900);

        client.amp().set_zero_offset(-250).await.unwrap();
        assert_eq!(client.amp().zero_offset().await.unwrap(), -250);
        assert_eq!(client.amp().zero_offset_actual().await.unwrap(), -250);

        client.amp().set_histogram_overflows(true).await.unwrap();
        assert!(client.amp().histogram_overflows().await.unwrap());

        // Shaping rise time and flattop pulse CTRL_RESET_SHAPING high -> low
        client.inner.lock().await.transport.clear_exchanges();
        let pw = client.amp().set_pulse_width_us(1.5_f64).await.unwrap();
        assert!(!pw.is_rounded());
        assert!((client.amp().pulse_width_us().await.unwrap() - 1.5_f64).abs() < 1e-12_f64);
        assert_eq!(client.amp().pulse_width_raw().await.unwrap(), 18);

        client.amp().set_shaping_flattop_raw(3).await.unwrap();
        assert_eq!(client.amp().shaping_flattop_raw().await.unwrap(), 3);
        assert_eq!(client.amp().pulse_width_raw().await.unwrap(), 18);

        client.amp().set_pulse_width_raw(12).await.unwrap();
        assert_eq!(client.amp().pulse_width_raw().await.unwrap(), 12);
        assert_eq!(client.amp().shaping_flattop_raw().await.unwrap(), 3);
        assert!(matches!(
            client.amp().set_pulse_width_raw(32).await,
            Err(DigiBaseError::InvalidParameter {
                name: "pulse_width_raw",
                ..
            })
        ));
    }

    #[tokio::test]
    async fn acquisition_presets_start_arm_insight_and_clear_counters() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::connect_transport(mock, None).await.unwrap();

        // Set live preset to 10.0 s (500 ticks) and real preset to 20.0 s (1000 ticks)
        let lt_out = client
            .presets()
            .set_live_time(Duration::from_secs(10))
            .await
            .unwrap();
        assert!(!lt_out.is_rounded());
        let rt_out = client
            .presets()
            .set_real_time(Duration::from_secs(20))
            .await
            .unwrap();
        assert!(!rt_out.is_rounded());
        let presets = client.presets().get().await.unwrap();
        assert_eq!(presets.live_time, Some(Duration::from_secs(10)));
        assert_eq!(presets.real_time, Some(Duration::from_secs(20)));

        // If actual >= preset, start() rejects with CommandRejected { macro_code: 0, micro_code: 2 }
        client
            .inner
            .lock()
            .await
            .transport
            .hardware_state_mut()
            .get_mut(28..32)
            .expect("live_time bytes")
            .copy_from_slice(&500_u32.to_le_bytes());
        assert!(matches!(
            client.acquisition().start().await,
            Err(DigiBaseError::CommandRejected {
                macro_code: 0,
                micro_code: 2
            })
        ));

        // Clear counters pulses Control2 bit 0 high -> low and resets timers to 0
        client.inner.lock().await.transport.clear_exchanges();
        client.acquisition().clear_counters().await.unwrap();
        let clear_txs: Vec<Vec<u8>> = {
            let inner = client.inner.lock().await;
            let list = inner
                .transport
                .exchanges()
                .iter()
                .map(|ex| ex.tx.clone())
                .collect();
            drop(inner);
            list
        };
        assert_eq!(clear_txs.len(), 3);
        let set_hi = clear_txs.get(1).expect("set_hi");
        let set_lo = clear_txs.get(2).expect("set_lo");
        assert_ne!(
            set_hi.get(77).copied().unwrap_or(0) & CTRL2_CLEAR_COUNTERS,
            0
        );
        assert_eq!(
            set_lo.get(77).copied().unwrap_or(0xFF) & CTRL2_CLEAR_COUNTERS,
            0
        );
        assert_eq!(
            client.acquisition().status().await.unwrap().live_time,
            Duration::ZERO
        );

        // Start succeeds, sets preset enable bits, pulses CTRL_START 0->1, and arms InSight!
        client.inner.lock().await.transport.clear_exchanges();
        client.acquisition().start().await.unwrap();
        let set_writes: Vec<Vec<u8>> = {
            let inner = client.inner.lock().await;
            let list = inner
                .transport
                .exchanges()
                .iter()
                .filter(|ex| ex.tx.first() == Some(&0x00))
                .map(|ex| ex.tx.clone())
                .collect();
            drop(inner);
            list
        };
        // 4 SetHardwareState writes: CTRL_START=0, CTRL_START=1, ArmInsight=0, ArmInsight=1
        assert_eq!(set_writes.len(), 4);
        let w0 = set_writes.first().expect("w0");
        let w1 = set_writes.get(1).expect("w1");
        let w2 = set_writes.get(2).expect("w2");
        let w3 = set_writes.get(3).expect("w3");
        assert_eq!(w0.get(1).copied().unwrap_or(0xFF) & CTRL_START, 0);
        assert_ne!(w0.get(1).copied().unwrap_or(0) & CTRL_LT_PRESET_EN, 0);
        assert_ne!(w0.get(1).copied().unwrap_or(0) & CTRL_RT_PRESET_EN, 0);
        assert_ne!(w1.get(1).copied().unwrap_or(0) & CTRL_START, 0);
        assert_eq!(w2.get(6).copied().unwrap_or(0xFF) & INSIGHT_ARM_WFM, 0);
        assert_ne!(w3.get(6).copied().unwrap_or(0) & INSIGHT_ARM_WFM, 0);
    }

    #[tokio::test]
    async fn acquisition_busy_rejections_and_mode_switching() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::connect_transport(mock, None).await.unwrap();
        client
            .presets()
            .set_live_time(Duration::from_secs(10))
            .await
            .unwrap();
        client
            .presets()
            .set_real_time(Duration::from_secs(20))
            .await
            .unwrap();
        client.acquisition().start().await.unwrap();

        let st = client.acquisition().status().await.unwrap();
        assert!(st.is_running());
        assert!(st.live_preset_enabled);
        assert!(st.real_preset_enabled);

        // Already running -> start(), set_mode(), and preset setters reject with DeviceBusy
        assert!(matches!(
            client.acquisition().start().await,
            Err(DigiBaseError::DeviceBusy)
        ));
        assert!(matches!(
            client.acquisition().set_mode(AcquisitionMode::List).await,
            Err(DigiBaseError::DeviceBusy)
        ));
        assert!(matches!(
            client.presets().set_live_time(Duration::from_secs(5)).await,
            Err(DigiBaseError::DeviceBusy)
        ));

        // Stop -> mode switch and preset clearing succeed
        client.acquisition().stop().await.unwrap();
        assert!(!client.acquisition().status().await.unwrap().is_running());

        client
            .acquisition()
            .set_mode(AcquisitionMode::List)
            .await
            .unwrap();
        assert_eq!(
            client.acquisition().mode().await.unwrap(),
            AcquisitionMode::List
        );
        client
            .acquisition()
            .set_mode(AcquisitionMode::Sample)
            .await
            .unwrap();
        assert_eq!(
            client.acquisition().mode().await.unwrap(),
            AcquisitionMode::Sample
        );
        client
            .acquisition()
            .set_mode(AcquisitionMode::Pha)
            .await
            .unwrap();
        assert_eq!(
            client.acquisition().mode().await.unwrap(),
            AcquisitionMode::Pha
        );

        client.presets().clear_all().await.unwrap();
        assert_eq!(client.presets().get().await.unwrap(), Presets::default());
    }

    #[tokio::test]
    async fn rois_and_spectrum_readout_separate_counts_and_bit31_overlay() {
        let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        for ch in 0..1024_usize {
            mock.set_pha_channel(ch, u32::try_from(ch).unwrap() * 3);
        }
        let client = DigiBaseUsb::connect_transport(mock, None).await.unwrap();

        client.rois().set_range(10, 4).await.unwrap();
        client.rois().set_range(1020, 4).await.unwrap();
        client.rois().clear_range(11, 1).await.unwrap();

        // Bounds validation
        assert!(matches!(
            client.rois().set_range(1020, 5).await,
            Err(DigiBaseError::InvalidParameter {
                name: "roi_range",
                ..
            })
        ));
        assert!(matches!(
            client.rois().load_mask(RoiMask::new(512)).await,
            Err(DigiBaseError::InvalidParameter {
                name: "roi_mask",
                ..
            })
        ));

        let mask = client.rois().mask().await;
        assert_eq!(mask.count_marked(), 7);

        let spec = client.acquisition().read_spectrum().await.unwrap();
        assert_eq!(spec.len(), 1024);
        assert_eq!(spec.counts.get(10).copied(), Some(30));
        assert!(spec.roi_flags.get(10).copied().unwrap());
        assert!(!spec.roi_flags.get(11).copied().unwrap());
        assert!(spec.roi_flags.get(12).copied().unwrap());
        assert!(spec.roi_flags.get(1023).copied().unwrap());
        assert_eq!(spec.with_roi_bits().get(10).copied(), Some(0x1E | ROI_BIT));
        assert_eq!(spec.with_roi_bits().get(11).copied(), Some(33));

        let sub = client
            .acquisition()
            .read_spectrum_range(10, 4)
            .await
            .unwrap();
        assert_eq!(sub.start_channel, 10);
        assert_eq!(sub.counts, vec![30, 33, 36, 39]);
        assert_eq!(sub.roi_flags, vec![true, false, true, true]);

        let mut custom_mask = RoiMask::new(1024);
        custom_mask.set_range(100, 3);
        client.rois().load_mask(custom_mask).await.unwrap();
        assert_eq!(client.rois().mask().await.count_marked(), 3);

        client.rois().clear_all().await;
        assert_eq!(client.rois().mask().await.count_marked(), 0);
    }

    #[tokio::test]
    async fn stabilizer_pur_aux_insight_and_list_controls() {
        let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::RadiationHardened);
        mock.set_seu_status(0x03);
        mock.push_list_words(&[0x0000_00AA, 0x8000_0001]);
        let mut wfm_words = vec![0_u32; 256];
        *wfm_words.first_mut().expect("sample 0") = 0x0080_0032; // +50, marker=true
        *wfm_words.get_mut(1).expect("sample 1") = 0x007F_FFCE; // -50, marker=false
        mock.set_insight_samples(&wfm_words);

        let client: DigiBaseUsb = DigiBaseUsb::connect_transport(mock, None)
            .await
            .unwrap()
            .into_boxed();

        // Stabilizer window + bounds + initialize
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
            .set_zero_bounds(15, 20, 25)
            .await
            .unwrap();
        client.stabilizer().set_zero_enabled(true).await.unwrap();
        let stab = client.stabilizer().status().await.unwrap();
        assert!(stab.gain.enabled);
        assert_eq!(stab.gain.center_channel, 500);
        assert_eq!(stab.gain.width_channels, 11);
        assert_eq!(
            client.stabilizer().gain_bounds().await.unwrap(),
            (495, 500, 505)
        );
        assert!(stab.zero.enabled);
        assert_eq!(
            client.stabilizer().zero_bounds().await.unwrap(),
            (15, 20, 25)
        );

        client.stabilizer().initialize_gain().await.unwrap();
        client.stabilizer().initialize_zero().await.unwrap();
        let stab_after = client.stabilizer().status().await.unwrap();
        assert!(!stab_after.gain.enabled);
        assert!(!stab_after.zero.enabled);

        // PUR
        client.pur().set_enabled(true).await.unwrap();
        assert!(client.pur().enabled().await.unwrap());
        let insp = client.pur().set_inspect_time_us(1.0_f64).await.unwrap();
        assert!(!insp.is_rounded());
        assert!((client.pur().inspect_time_us().await.unwrap() - 1.0_f64).abs() < 1e-12_f64);
        let prot = client.pur().set_protect_time_us(3.0_f64).await.unwrap();
        assert!(!prot.is_rounded());
        assert!((client.pur().protect_time_us().await.unwrap() - 3.0_f64).abs() < 1e-12_f64);

        // AuxIO
        client.aux_io().set_aux_io(0xA5).await.unwrap();
        client.aux_io().set_aux_ctl(0x08).await.unwrap();
        assert_eq!(client.aux_io().aux_io().await.unwrap(), 0xA5);
        assert_eq!(client.aux_io().aux_ctl().await.unwrap(), 0x08);
        assert!(matches!(
            client.aux_io().set_aux_ctl(0x10).await,
            Err(DigiBaseError::InvalidParameter {
                name: "aux_ctl",
                ..
            })
        ));

        // InSight control & waveform read
        client.insight().set_control(0x15).await.unwrap();
        assert_eq!(client.insight().control().await.unwrap(), 0x15);
        assert!(matches!(
            client.insight().set_control(0x40).await,
            Err(DigiBaseError::InvalidParameter {
                name: "insight_ctl",
                ..
            })
        ));
        let wfm = client.insight().read_waveform().await.unwrap();
        assert_eq!(wfm.len(), 256);
        assert_eq!(wfm.samples.first().copied(), Some(50_i32));
        assert!(wfm.markers.first().copied().unwrap());
        assert_eq!(wfm.samples.get(1).copied(), Some(-50_i32));
        assert!(!wfm.markers.get(1).copied().unwrap());

        // List mode read
        client
            .acquisition()
            .set_mode(AcquisitionMode::List)
            .await
            .unwrap();
        let batch = client.acquisition().read_list_events(32).await.unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch.events.first().unwrap().raw(), 0x0000_00AA);
        assert!(batch.events.get(1).expect("time word").is_time_word());
    }

    #[tokio::test]
    async fn state_batch_update_presets_and_rh_fpga_controls() {
        let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::RadiationHardened);
        mock.set_seu_status(0x03);
        let client: DigiBaseUsb = DigiBaseUsb::connect_transport(mock, None)
            .await
            .unwrap()
            .into_boxed();

        // Atomic batch update via state().update() — error aborts without writing
        let err: Result<()> = client
            .state()
            .update(|state| {
                state.set_hv_target_volts(900.0_f64)?;
                Err(DigiBaseError::invalid_parameter("batch", "abort test"))
            })
            .await;
        assert!(err.is_err());
        assert_ne!(
            client.state().refresh().await.unwrap().hv_target_volts(),
            900.0_f64
        );

        client
            .state()
            .update(|state| {
                state.set_hv_target_volts(600.0_f64)?;
                state.set_uld_channel(800)?;
                Ok(())
            })
            .await
            .unwrap();
        let refreshed = client.state().refresh().await.unwrap();
        assert_eq!(refreshed.hv_target_volts(), 600.0_f64);
        assert_eq!(refreshed.uld_channel(), 800);

        // Additional coverage: insight().arm(), clear_data(), clear_live_time/clear_real_time,
        // set_gain_enabled, set_gain_bounds, set_zero_window
        client.insight().arm().await.unwrap();
        client.acquisition().clear_data().await.unwrap();
        client
            .presets()
            .set_live_time(Duration::from_secs(2))
            .await
            .unwrap();
        client.presets().clear_live_time().await.unwrap();
        client
            .presets()
            .set_real_time(Duration::from_secs(2))
            .await
            .unwrap();
        client.presets().clear_real_time().await.unwrap();
        assert_eq!(client.presets().get().await.unwrap(), Presets::default());
        client
            .stabilizer()
            .set_gain_bounds(490, 500, 510)
            .await
            .unwrap();
        client.stabilizer().set_gain_enabled(true).await.unwrap();
        client
            .stabilizer()
            .set_zero_window(StabilizerWindow {
                enabled: false,
                center_channel: 0,
                width_channels: 0,
            })
            .await
            .unwrap();
        assert!(client.stabilizer().status().await.unwrap().gain.enabled);

        // RH SEU + firmware version + hardware reset
        assert_eq!(
            client.fpga().seu_status().await.unwrap(),
            SeuStatus::new(0x03)
        );
        assert!(client.fpga().firmware_version().await.unwrap().is_some());
        client.fpga().hardware_reset().await.unwrap();
        client.fpga().reset().await.unwrap();
    }

    #[tokio::test]
    async fn from_transport_lazy_fpga_check_works_for_both_configured_and_unconfigured() {
        let configured_mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::from_transport(configured_mock, DigiBaseUsbVariant::Standard);
        assert!(client.state().cached().await.is_none());
        // No I/O happened yet
        assert_eq!(client.inner.lock().await.transport.exchanges().len(), 0);
        // First MCA call lazily checks 0x06 -> succeeds and runs 0x01
        let st = client.acquisition().status().await.unwrap();
        assert!(!st.is_running());
        assert_eq!(
            client
                .inner
                .lock()
                .await
                .transport
                .exchanges()
                .first()
                .unwrap()
                .tx,
            vec![0x06]
        );

        let unconf_mock = MockUsbTransport::new_unconfigured(DigiBaseUsbVariant::Standard);
        let unconf = DigiBaseUsb::from_transport(unconf_mock, DigiBaseUsbVariant::Standard);
        assert!(matches!(
            unconf.acquisition().status().await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        // Second call fails fast with zero additional USB I/O
        let count_after_first = unconf.inner.lock().await.transport.exchanges().len();
        assert_eq!(count_after_first, 1);
        assert!(matches!(
            unconf.hv().status().await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        assert_eq!(
            unconf.inner.lock().await.transport.exchanges().len(),
            count_after_first
        );
    }

    #[tokio::test]
    async fn rh_uses_high_speed_pipe_for_mca_and_full_speed_for_fpga() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::RadiationHardened);
        let client = DigiBaseUsb::connect_transport(mock, None).await.unwrap();
        client.acquisition().clear_all().await.unwrap();
        let _ = client.fpga().seu_status().await.unwrap();

        let pipes_and_last_tx: (UsbPipe, UsbPipe, UsbPipe, Vec<u8>) = {
            let inner = client.inner.lock().await;
            let ex = inner.transport.exchanges();
            let first_pipe = ex.first().expect("first exchange").pipe;
            let second_pipe = ex.get(1).expect("second exchange").pipe;
            let last = ex.last().expect("last exchange");
            let result = (first_pipe, second_pipe, last.pipe, last.tx.clone());
            drop(inner);
            result
        };
        // 0: 0x06 on FullSpeed, 1: 0x01 on HighSpeed, last: 0x13 SEU on FullSpeed
        assert_eq!(pipes_and_last_tx.0, UsbPipe::FullSpeed);
        assert_eq!(pipes_and_last_tx.1, UsbPipe::HighSpeed);
        assert_eq!(pipes_and_last_tx.2, UsbPipe::FullSpeed);
        assert_eq!(pipes_and_last_tx.3, vec![0x13, 0x00, 0x03, 0x00]);
    }

    #[tokio::test]
    async fn standard_device_info_and_fpga_init_then_ensure_configured_cold_load() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard).with_serial("STD-42");
        let client = DigiBaseUsb::connect_transport(mock, None).await.unwrap();

        let info = client.device_info().await.unwrap();
        assert_eq!(info.model, "digiBASE");
        assert_eq!(info.serial.as_deref(), Some("STD-42"));
        assert_eq!(info.firmware_version.as_deref(), Some("DBAS-001"));
        assert_eq!(info.mac_address, None);

        // fpga().init() transitions to unconfigured; ensure_configured() reloads and returns true
        client.fpga().init().await.unwrap();
        assert!(!client.fpga().is_configured().await.unwrap());
        let src = FpgaSource::Bitstream(FpgaBitstream::from_bytes(vec![0xCC; 32]).unwrap());
        assert!(client.fpga().ensure_configured(&src).await.unwrap());
        assert!(!client.fpga().ensure_configured(&src).await.unwrap());
    }

    #[tokio::test]
    async fn stale_ctrl_start_after_preset_expiry_is_reconciled_across_write_paths() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::connect_transport(mock, None).await.unwrap();

        let inject_expired_stale_start = async |dev: &DigiBaseUsb<MockUsbTransport>| {
            let mut inner = dev.inner.lock().await;
            let hw = inner.transport.hardware_state_mut();
            *hw.first_mut().expect("ctrl byte") |= CTRL_START; // stale CTRL_START still latched in Control!
            *hw.get_mut(1).expect("status byte") &= !STATUS_RUNNING; // hardware stopped on preset expiry
            drop(inner);
        };

        // 1. state().refresh() stays raw-faithful
        inject_expired_stale_start(&client).await;
        let raw = client.state().refresh().await.unwrap();
        assert_ne!(raw.control & CTRL_START, 0);
        assert_eq!(raw.status & STATUS_RUNNING, 0);

        // 2. hv().status() reconciles CTRL_START and keeps running == false
        let _ = client.hv().status().await.unwrap();
        assert!(!client.acquisition().status().await.unwrap().is_running());
        assert_eq!(
            client.state().refresh().await.unwrap().control & CTRL_START,
            0
        );

        // 3. hv().set_target() reconciles CTRL_START and keeps running == false
        inject_expired_stale_start(&client).await;
        client.hv().set_target(500.0_f64).await.unwrap();
        assert!(!client.acquisition().status().await.unwrap().is_running());
        assert_eq!(
            client.state().refresh().await.unwrap().control & CTRL_START,
            0
        );

        // 4. presets().clear_all() reconciles CTRL_START and keeps running == false
        inject_expired_stale_start(&client).await;
        client.presets().clear_all().await.unwrap();
        assert!(!client.acquisition().status().await.unwrap().is_running());
        assert_eq!(
            client.state().refresh().await.unwrap().control & CTRL_START,
            0
        );

        // 5. acquisition().clear_counters() reconciles CTRL_START and keeps running == false
        inject_expired_stale_start(&client).await;
        client.acquisition().clear_counters().await.unwrap();
        assert!(!client.acquisition().status().await.unwrap().is_running());
        assert_eq!(
            client.state().refresh().await.unwrap().control & CTRL_START,
            0
        );

        // 6. state().update() runs reconciliation BEFORE the closure so explicit CTRL_START still works
        inject_expired_stale_start(&client).await;
        client
            .state()
            .update(|state| {
                assert_eq!(state.control & CTRL_START, 0);
                state.control |= CTRL_START;
                Ok(())
            })
            .await
            .unwrap();
        assert!(client.acquisition().status().await.unwrap().is_running());
    }

    #[tokio::test]
    async fn failed_fpga_load_and_unconfigured_check_invalidate_cached_state() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::connect_transport(mock, None).await.unwrap();
        assert!(client.state().cached().await.is_some());

        // Inject transport error during fpga().load() on previously configured device
        client
            .inner
            .lock()
            .await
            .transport
            .inject_next_error(DigiBaseError::Usb(
                "cable pulled during InitFPGA".to_owned(),
            ));
        let bs = FpgaBitstream::from_bytes(vec![0xDD; 64]).unwrap();
        assert!(matches!(
            client.fpga().load(&bs).await,
            Err(DigiBaseError::Usb(_))
        ));

        // Cache cleared and subsequent MCA operations fail fast with zero USB traffic
        assert!(client.state().cached().await.is_none());
        client.inner.lock().await.transport.clear_exchanges();
        assert!(matches!(
            client.hv().status().await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        assert!(matches!(
            client.acquisition().start().await,
            Err(DigiBaseError::FpgaNotConfigured)
        ));
        assert_eq!(client.inner.lock().await.transport.exchanges().len(), 0);

        // Reload cleanly, then simulate hardware power-cycling FPGA and calling is_configured()
        client.fpga().load(&bs).await.unwrap();
        assert!(client.state().cached().await.is_some());
        client
            .inner
            .lock()
            .await
            .transport
            .set_fpga_configured(false);
        assert!(!client.fpga().is_configured().await.unwrap());
        assert!(client.state().cached().await.is_none());
    }

    #[tokio::test]
    async fn acquisition_clear_vs_clear_all_behavior() {
        let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        mock.set_pha_channel(5, 777);
        mock.hardware_state_mut()
            .get_mut(28..32)
            .expect("live_time bytes")
            .copy_from_slice(&100_u32.to_le_bytes()); // 2.0 s live
        let client = DigiBaseUsb::connect_transport(mock, None).await.unwrap();

        client
            .presets()
            .set_live_time(Duration::from_secs(10))
            .await
            .unwrap();
        client
            .presets()
            .set_real_time(Duration::from_secs(20))
            .await
            .unwrap();
        client.rois().set_range(5, 3).await.unwrap();

        // clear() clears counters + data while preserving presets and host ROIs
        client.acquisition().clear().await.unwrap();
        assert_eq!(
            client.acquisition().status().await.unwrap().live_time,
            Duration::ZERO
        );
        assert_eq!(
            client
                .acquisition()
                .read_spectrum()
                .await
                .unwrap()
                .counts
                .get(5)
                .copied(),
            Some(0)
        );
        assert_eq!(
            client.presets().get().await.unwrap().live_time,
            Some(Duration::from_secs(10))
        );
        assert_eq!(client.rois().mask().await.count_marked(), 3);

        // Re-populate counts/counters and start -> clear_all() must reject DeviceBusy while running
        {
            let mut inner = client.inner.lock().await;
            inner.transport.set_pha_channel(5, 888);
            inner
                .transport
                .hardware_state_mut()
                .get_mut(28..32)
                .expect("live_time bytes")
                .copy_from_slice(&50_u32.to_le_bytes());
            drop(inner);
        }
        client.acquisition().start().await.unwrap();
        assert!(matches!(
            client.acquisition().clear_all().await,
            Err(DigiBaseError::DeviceBusy)
        ));

        // Stop -> clear_all() clears counters, data, presets, AND host ROIs
        client.acquisition().stop().await.unwrap();
        client.acquisition().clear_all().await.unwrap();
        assert_eq!(
            client.acquisition().status().await.unwrap().live_time,
            Duration::ZERO
        );
        assert_eq!(
            client
                .acquisition()
                .read_spectrum()
                .await
                .unwrap()
                .counts
                .get(5)
                .copied(),
            Some(0)
        );
        assert_eq!(client.presets().get().await.unwrap(), Presets::default());
        assert_eq!(client.rois().mask().await.count_marked(), 0);
    }

    #[tokio::test]
    async fn mode_switch_pulse_sample_start_and_error_edge_cases() {
        let mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let client = DigiBaseUsb::connect_transport(mock, None).await.unwrap();

        // set_mode(Pha) when already Pha skips SetHardwareState writes; switching to List pulses CTRL_RESET_SHAPING
        client.inner.lock().await.transport.clear_exchanges();
        client
            .acquisition()
            .set_mode(AcquisitionMode::Pha)
            .await
            .unwrap();
        let any_set = {
            let inner = client.inner.lock().await;
            let found = inner
                .transport
                .exchanges()
                .iter()
                .any(|ex| ex.tx.first().copied() == Some(0x00));
            drop(inner);
            found
        };
        assert!(!any_set);

        client.inner.lock().await.transport.clear_exchanges();
        client
            .acquisition()
            .set_mode(AcquisitionMode::List)
            .await
            .unwrap();
        let set_writes: Vec<Vec<u8>> = {
            let inner = client.inner.lock().await;
            let list = inner
                .transport
                .exchanges()
                .iter()
                .filter(|ex| ex.tx.first().copied() == Some(0x00))
                .map(|ex| ex.tx.clone())
                .collect();
            drop(inner);
            list
        };
        assert_eq!(set_writes.len(), 2);
        let w0 = set_writes.first().expect("w0");
        let w1 = set_writes.get(1).expect("w1");
        assert_ne!(w0.get(1).copied().unwrap_or(0) & CTRL_RESET_SHAPING, 0);
        assert_eq!(w0.get(1).copied().unwrap_or(0xFF) & CTRL_PHA, 0);
        assert_eq!(w1.get(1).copied().unwrap_or(0xFF) & CTRL_RESET_SHAPING, 0);
        assert_eq!(w1.get(1).copied().unwrap_or(0xFF) & CTRL_PHA, 0);

        // In AcquisitionMode::Sample, start() ignores met presets and clears CTRL_LT/RT_PRESET_EN
        client
            .presets()
            .set_live_time(Duration::from_secs(1))
            .await
            .unwrap();
        client
            .inner
            .lock()
            .await
            .transport
            .hardware_state_mut()
            .get_mut(28..32)
            .expect("live_time bytes")
            .copy_from_slice(&50_u32.to_le_bytes()); // live_time == lt_preset
        client
            .acquisition()
            .set_mode(AcquisitionMode::Sample)
            .await
            .unwrap();
        client.acquisition().start().await.unwrap();
        let st = client.acquisition().status().await.unwrap();
        assert!(st.is_running());
        assert!(!st.live_preset_enabled);
        assert!(!st.real_preset_enabled);
        client.acquisition().stop().await.unwrap();

        // read_list_events block-overflow fails fast with zero USB I/O
        client.inner.lock().await.transport.clear_exchanges();
        assert!(matches!(
            client.acquisition().read_list_events(usize::MAX).await,
            Err(DigiBaseError::InvalidParameter {
                name: "max_words",
                ..
            })
        ));
        assert_eq!(client.inner.lock().await.transport.exchanges().len(), 0);

        // insight().read_waveform() when not ready still refreshes cached_state
        client
            .inner
            .lock()
            .await
            .transport
            .hardware_state_mut()
            .get_mut(28..32)
            .expect("live_time bytes")
            .copy_from_slice(&123_u32.to_le_bytes());
        assert!(matches!(
            client.insight().read_waveform().await,
            Err(DigiBaseError::CommandRejected {
                macro_code: 0,
                micro_code: 0x80
            })
        ));
        assert_eq!(client.state().cached().await.unwrap().live_time, 123);
    }

    #[tokio::test]
    async fn aux_counters_insight_selectors_and_state_initialize_work_typed() {
        let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        mock.hardware_state_mut()
            .get_mut(44..48)
            .expect("aux0_cnt")
            .copy_from_slice(&111_u32.to_le_bytes());
        mock.hardware_state_mut()
            .get_mut(48..52)
            .expect("aux1_cnt")
            .copy_from_slice(&222_u32.to_le_bytes());
        mock.hardware_state_mut()
            .get_mut(52..56)
            .expect("aux_e_cnt")
            .copy_from_slice(&333_u32.to_le_bytes());
        let client = DigiBaseUsb::from_transport(mock, DigiBaseUsbVariant::Standard);

        assert_eq!(client.aux_io().counters().await.unwrap(), (333, 111, 222));

        client.insight().set_trigger_source(2).await.unwrap();
        assert_eq!(client.insight().trigger_source().await.unwrap(), 2);
        assert!(matches!(
            client.insight().set_trigger_source(4).await,
            Err(DigiBaseError::InvalidParameter {
                name: "trigger_source",
                ..
            })
        ));

        client.insight().set_roi_sample_bits(3).await.unwrap();
        assert_eq!(client.insight().roi_sample_bits().await.unwrap(), 3);
        assert!(matches!(
            client.insight().set_roi_sample_bits(4).await,
            Err(DigiBaseError::InvalidParameter {
                name: "roi_sample_bits",
                ..
            })
        ));

        client.hv().set_target(500.0).await.unwrap();
        client.hv().set_enabled(true).await.unwrap();
        client
            .acquisition()
            .set_mode(AcquisitionMode::Sample)
            .await
            .unwrap();
        client.state().initialize().await.unwrap();
        assert!(!client.hv().status().await.unwrap().enabled);
        assert_eq!(
            client.acquisition().mode().await.unwrap(),
            AcquisitionMode::Pha
        );
    }
}

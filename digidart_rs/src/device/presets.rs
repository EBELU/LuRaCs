//! Acquisition presets, MDA presets, uncertainty presets, and USB-only wait timers.
//!
//! Encodes preset bounds, default MDA peak indices, and USB vs. RS-232 wire differences
//! for ORTEC `digiDART` and `digiDART-LF` instruments.

use std::time::Duration;

use crate::device::{DigiDart, require_usb, validate_channel_span};
use crate::error::{CommandOutcome, DigiDartError};
use crate::protocol::{opcodes, scaling, status};
use crate::transport::{RetryPolicy, Transport, TransportKind};

/// Default peak index sent by `SET_MDA_PRESET` (`0x00E2`) and `CLEAR_MDA_PRESET` (`0x00E3`)
/// when the caller omits the peak index.
pub const MDA_ALL_PEAKS: u32 = 20;

/// Three-term MDA calibration coefficients (`a`, `b`, `c`) for `SHOW_MDA_COEFFICIENT` /
/// `SET_MDA_COEFFICIENT`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MdaCoefficients {
    /// First coefficient (`a`, `f32_be`).
    #[cfg_attr(feature = "serde", serde(rename = "a"))]
    pub coeff_a: f32,
    /// Second coefficient (`b`, `f32_be`).
    #[cfg_attr(feature = "serde", serde(rename = "b"))]
    pub coeff_b: f32,
    /// Third coefficient (`c`, `f32_be`).
    #[cfg_attr(feature = "serde", serde(rename = "c"))]
    pub coeff_c: f32,
}

/// Borrowed handle exposing live/true/integral/peak/overflow, MDA, uncertainty, and wait presets.
#[derive(Debug)]
pub struct PresetControl<'client, T: Transport> {
    pub(crate) digi: &'client DigiDart<T>,
}

impl<T: Transport> PresetControl<'_, T> {
    /// Clears an MDA preset (`CLEAR_MDA_PRESET`, `0x00E3`, peak `0..=19`, `None` sends `20`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `peak` exceeds `19`, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn clear_mda_preset(
        &self,
        peak: Option<u8>,
    ) -> Result<CommandOutcome, DigiDartError> {
        let wire_peak = validate_mda_peak(peak)?.unwrap_or(MDA_ALL_PEAKS);
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::CLEAR_MDA_PRESET, wire_peak, RetryPolicy::WriteOnly)
            .await
    }

    /// Clears all acquisition presets (`CLEAR_PRESETS`, `0x0006`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn clear_presets(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::CLEAR_PRESETS, RetryPolicy::WriteOnly)
            .await
    }

    /// Queries the integral-count preset (`SHOW_INTEGRAL_PRESET`, `0x007A`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn integral_preset(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_INTEGRAL_PRESET)
            .await
    }

    /// Queries remaining integral counts (`SHOW_INTEGRAL_REMAINING`, `0x007B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn integral_remaining(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_INTEGRAL_REMAINING)
            .await
    }

    /// Queries the live-time preset in 20 ms ticks (`SHOW_LIVE_PRESET`, `0x007F`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn live_preset(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_LIVE_PRESET)
            .await
    }

    /// Queries the live-time preset as a [`Duration`] (20 ms/tick).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn live_preset_duration(&self) -> Result<Duration, DigiDartError> {
        Ok(ticks_to_duration(self.live_preset().await?))
    }

    /// Queries remaining live time in 20 ms ticks (`SHOW_LIVE_REMAINING`, `0x0080`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn live_remaining(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_LIVE_REMAINING)
            .await
    }

    /// Queries remaining live time as a [`Duration`] (20 ms/tick).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn live_remaining_duration(&self) -> Result<Duration, DigiDartError> {
        Ok(ticks_to_duration(self.live_remaining().await?))
    }

    /// Queries the current MDA reading (`SHOW_MDA`, `0x00E9`, peak `0..=19`, `None` sends `0`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `peak` exceeds `19`, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn mda(&self, peak: Option<u8>) -> Result<f32, DigiDartError> {
        let wire_peak = validate_mda_peak(peak)?.unwrap_or(0);
        self.digi
            .lock_protocol()
            .await
            .query_f32_with_arg(opcodes::SHOW_MDA, wire_peak)
            .await
    }

    /// Queries the three MDA calibration coefficients (`SHOW_MDA_COEFFICIENT`, `0x00E6`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn mda_coefficient(&self) -> Result<MdaCoefficients, DigiDartError> {
        let (coef_a, coef_b, coef_c) = self
            .digi
            .lock_protocol()
            .await
            .query_3f32(opcodes::SHOW_MDA_COEFFICIENT)
            .await?;
        Ok(MdaCoefficients {
            coeff_a: coef_a,
            coeff_b: coef_b,
            coeff_c: coef_c,
        })
    }

    /// Queries an MDA preset (`SHOW_MDA_PRESET`, `0x00E5`, peak `0..=19`, `None` sends `0`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `peak` exceeds `19`, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn mda_preset(&self, peak: Option<u8>) -> Result<f32, DigiDartError> {
        let wire_peak = validate_mda_peak(peak)?.unwrap_or(0);
        self.digi
            .lock_protocol()
            .await
            .query_f32_with_arg(opcodes::SHOW_MDA_PRESET, wire_peak)
            .await
    }

    /// Queries whether overflow preset stop is enabled (`SHOW_OVERFLOW_PRESET`, `0x00B5`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn overflow_preset_enabled(&self) -> Result<bool, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_OVERFLOW_PRESET)
            .await?;
        Ok(raw != 0)
    }

    /// Queries the peak-count preset (`SHOW_PEAK_PRESET`, `0x0088`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn peak_preset(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_PEAK_PRESET)
            .await
    }

    /// Queries the ROI assigned to an MDA peak (`SHOW_ROI_MDA`, `0x00E8`).
    ///
    /// On USB, `peak == None` sends no payload; on RS-232, `peak == None` sends `0_u32_be`.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `peak` exceeds `19`, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn roi_mda(&self, peak: Option<u8>) -> Result<RoiBounds, DigiDartError> {
        let validated = validate_mda_peak(peak)?;
        let (start, length) = {
            let mut proto = self.digi.lock_protocol().await;
            match (validated, proto.kind()) {
                (None, TransportKind::Usb) => proto.query_2u32(opcodes::SHOW_ROI_MDA).await?,
                (None, TransportKind::Serial) => {
                    proto.query_2u32_with_arg(opcodes::SHOW_ROI_MDA, 0).await?
                }
                (Some(peak_idx), _) => {
                    proto
                        .query_2u32_with_arg(opcodes::SHOW_ROI_MDA, peak_idx)
                        .await?
                }
            }
        };
        Ok(RoiBounds { length, start })
    }

    /// Queries the ROI assigned to uncertainty evaluation (`SHOW_ROI_UNCERTAINTY`, `0x00ED`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn roi_uncertainty(&self) -> Result<RoiBounds, DigiDartError> {
        let (start, length) = self
            .digi
            .lock_protocol()
            .await
            .query_2u32(opcodes::SHOW_ROI_UNCERTAINTY)
            .await?;
        Ok(RoiBounds { length, start })
    }

    /// Sets the integral-count preset (`SET_INTEGRAL_PRESET`, `0x003C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_integral_preset(&self, counts: u32) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_INTEGRAL_PRESET, counts, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the live-time preset in 20 ms ticks (`SET_LIVE_PRESET`, `0x003F`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_live_preset(&self, ticks: u32) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_LIVE_PRESET, ticks, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the live-time preset from a [`Duration`] (20 ms/tick, truncating sub-tick remainders).
    ///
    /// Pass [`Duration::ZERO`] to disable the preset (`0` ticks). Non-zero durations strictly
    /// below `20 ms` are rejected instead of silently truncating to `0` ticks (infinite
    /// acquisition).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `duration` is in `1 ns..20 ms` or the tick
    /// count exceeds `u32::MAX`, or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_live_preset_duration(
        &self,
        duration: Duration,
    ) -> Result<CommandOutcome, DigiDartError> {
        self.set_live_preset(duration_to_ticks(duration)?).await
    }

    /// Sets the three MDA calibration coefficients (`SET_MDA_COEFFICIENT`, `0x00E4`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if any coefficient is non-finite, or
    /// transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_mda_coefficient(
        &self,
        coef: MdaCoefficients,
    ) -> Result<CommandOutcome, DigiDartError> {
        if !coef.coeff_a.is_finite() || !coef.coeff_b.is_finite() || !coef.coeff_c.is_finite() {
            return Err(DigiDartError::InvalidParameter(format!(
                "MDA coefficients must be finite (got {coef:?})"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_3f32(
                opcodes::SET_MDA_COEFFICIENT,
                coef.coeff_a,
                coef.coeff_b,
                coef.coeff_c,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets an MDA preset (`SET_MDA_PRESET`, `0x00E2`, peak `0..=19`, `None` sends `20`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `value` is non-finite or `peak` exceeds
    /// `19`, or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_mda_preset(
        &self,
        value: f32,
        peak: Option<u8>,
    ) -> Result<CommandOutcome, DigiDartError> {
        if !value.is_finite() {
            return Err(DigiDartError::InvalidParameter(format!(
                "MDA preset value must be finite (got {value})"
            )));
        }
        let wire_peak = validate_mda_peak(peak)?.unwrap_or(MDA_ALL_PEAKS);
        self.digi
            .lock_protocol()
            .await
            .cmd_f32_u32(
                opcodes::SET_MDA_PRESET,
                value,
                wire_peak,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Enables or disables overflow preset stop (`ENABLE_OVERFLOW_PRESET` / `DISABLE_OVERFLOW_PRESET`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_overflow_preset_enabled(
        &self,
        enabled: bool,
    ) -> Result<CommandOutcome, DigiDartError> {
        let opcode = if enabled {
            opcodes::ENABLE_OVERFLOW_PRESET
        } else {
            opcodes::DISABLE_OVERFLOW_PRESET
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the peak-count preset (`SET_PEAK_PRESET`, `0x0045`, valid `0..=2_147_483_647`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `counts > i32::MAX as u32`, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_peak_preset(&self, counts: u32) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(10, f64::from(counts)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "peak preset {counts} out of bounds (expected 0..=2147483647)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_PEAK_PRESET, counts, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the ROI assigned to an MDA peak (`SET_ROI_MDA`, `0x00E7`, `None` sends peak `0`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `(start, length)` exceeds the 32K range or
    /// `peak` exceeds `19`, or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_roi_mda(
        &self,
        start: u32,
        length: u32,
        peak: Option<u8>,
    ) -> Result<CommandOutcome, DigiDartError> {
        validate_channel_span("MDA ROI", start, length)?;
        let wire_peak = validate_mda_peak(peak)?.unwrap_or(0);
        self.digi
            .lock_protocol()
            .await
            .cmd_3u32(
                opcodes::SET_ROI_MDA,
                start,
                length,
                wire_peak,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the ROI assigned to uncertainty evaluation (`SET_ROI_UNCERTAINTY`, `0x00EC`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `(start, length)` exceeds the 32K range,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_roi_uncertainty(
        &self,
        start: u32,
        length: u32,
    ) -> Result<CommandOutcome, DigiDartError> {
        validate_channel_span("uncertainty ROI", start, length)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_2u32(
                opcodes::SET_ROI_UNCERTAINTY,
                start,
                length,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the true-time preset in 20 ms ticks (`SET_TRUE_PRESET`, `0x0057`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_true_preset(&self, ticks: u32) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_TRUE_PRESET, ticks, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the true-time preset from a [`Duration`] (20 ms/tick, truncating sub-tick remainders).
    ///
    /// Pass [`Duration::ZERO`] to disable the preset (`0` ticks). Non-zero durations strictly
    /// below `20 ms` are rejected instead of silently truncating to `0` ticks (infinite
    /// acquisition).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `duration` is in `1 ns..20 ms` or the tick
    /// count exceeds `u32::MAX`, or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_true_preset_duration(
        &self,
        duration: Duration,
    ) -> Result<CommandOutcome, DigiDartError> {
        self.set_true_preset(duration_to_ticks(duration)?).await
    }

    /// Sets the uncertainty preset percentage (`SET_UNCERTAINTY_PRESET`, `0x00EA`, `0.0..=100.0`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `percent` is non-finite or outside
    /// `0.0..=100.0`, or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_uncertainty_preset(
        &self,
        percent: f32,
    ) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(30, f64::from(percent)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "uncertainty preset {percent}% out of bounds (expected 0.0..=100.0)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_f32(
                opcodes::SET_UNCERTAINTY_PRESET,
                percent,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the current wait timer value (USB only, `SET_WAIT`, `0x0123`, valid `0..=65_535`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on RS-232, [`DigiDartError::InvalidParameter`]
    /// if `value > 65_535`, or transport, protocol, or firmware errors on USB.
    #[tracing::instrument(skip(self))]
    pub async fn set_wait(&self, value: u32) -> Result<CommandOutcome, DigiDartError> {
        require_usb(self.digi.transport_kind(), "SET_WAIT (0x0123)")?;
        validate_u16_preset("wait value", value)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_WAIT, value, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the wait-timer preset (USB only, `SET_WAIT_PRESET`, `0x0120`, valid `0..=65_535`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on RS-232, [`DigiDartError::InvalidParameter`]
    /// if `value > 65_535`, or transport, protocol, or firmware errors on USB.
    #[tracing::instrument(skip(self))]
    pub async fn set_wait_preset(&self, value: u32) -> Result<CommandOutcome, DigiDartError> {
        require_usb(self.digi.transport_kind(), "SET_WAIT_PRESET (0x0120)")?;
        validate_u16_preset("wait preset", value)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_WAIT_PRESET, value, RetryPolicy::WriteOnly)
            .await
    }

    /// Queries the true-time preset in 20 ms ticks (`SHOW_TRUE_PRESET`, `0x009B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn true_preset(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_TRUE_PRESET)
            .await
    }

    /// Queries the true-time preset as a [`Duration`] (20 ms/tick).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn true_preset_duration(&self) -> Result<Duration, DigiDartError> {
        Ok(ticks_to_duration(self.true_preset().await?))
    }

    /// Queries remaining true time in 20 ms ticks (`SHOW_TRUE_REMAINING`, `0x009C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn true_remaining(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_TRUE_REMAINING)
            .await
    }

    /// Queries remaining true time as a [`Duration`] (20 ms/tick).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn true_remaining_duration(&self) -> Result<Duration, DigiDartError> {
        Ok(ticks_to_duration(self.true_remaining().await?))
    }

    /// Queries the current uncertainty reading (`SHOW_UNCERTAINTY`, `0x00EE`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn uncertainty(&self) -> Result<f32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_f32(opcodes::SHOW_UNCERTAINTY)
            .await
    }

    /// Queries the uncertainty preset percentage (`SHOW_UNCERTAINTY_PRESET`, `0x00EB`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn uncertainty_preset(&self) -> Result<f32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_f32(opcodes::SHOW_UNCERTAINTY_PRESET)
            .await
    }

    /// Queries the wait-timer preset (USB only, `SHOW_WAIT_PRESET`, `0x0121`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on RS-232, or transport, protocol, or
    /// firmware errors on USB.
    #[tracing::instrument(skip(self))]
    pub async fn wait_preset(&self) -> Result<u32, DigiDartError> {
        require_usb(self.digi.transport_kind(), "SHOW_WAIT_PRESET (0x0121)")?;
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_WAIT_PRESET)
            .await
    }

    /// Queries remaining wait timer value (USB only, `SHOW_WAIT`, `0x0122`).
    ///
    /// Note: RS-232 assigns opcode `0x0122` to `SET_GATE_INHIBIT`, so this method refuses RS-232
    /// transports before issuing any wire traffic.
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on RS-232, or transport, protocol, or
    /// firmware errors on USB.
    #[tracing::instrument(skip(self))]
    pub async fn wait_remaining(&self) -> Result<u32, DigiDartError> {
        require_usb(self.digi.transport_kind(), "SHOW_WAIT (0x0122)")?;
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_WAIT)
            .await
    }
}

/// Channel ROI span `(start, length)` returned by `SHOW_ROI_MDA`, `SHOW_ROI_UNCERTAINTY`, and
/// `SHOW_ROI_NUCLIDE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RoiBounds {
    /// ROI width in channels (`0..=32_768`, with `start + length <= 32_768`).
    pub length: u32,
    /// Starting channel index (`0..=32_767`).
    pub start: u32,
}

fn duration_to_ticks(duration: Duration) -> Result<u32, DigiDartError> {
    let ticks = duration
        .as_millis()
        .checked_div(u128::from(status::TICK_DURATION_MS))
        .ok_or_else(|| DigiDartError::InvalidParameter("tick duration must be non-zero".into()))?;
    if !duration.is_zero() && ticks == 0 {
        return Err(DigiDartError::InvalidParameter(
            "non-zero duration under 20ms would truncate to 0 ticks (disabling the preset); pass Duration::ZERO to disable or >= 20ms".into(),
        ));
    }
    u32::try_from(ticks).map_err(|_err| {
        DigiDartError::InvalidParameter(format!(
            "preset duration {duration:?} exceeds maximum {} ticks",
            u32::MAX
        ))
    })
}

fn ticks_to_duration(ticks: u32) -> Duration {
    Duration::from_millis(u64::from(ticks) * status::TICK_DURATION_MS)
}

fn validate_mda_peak(peak: Option<u8>) -> Result<Option<u32>, DigiDartError> {
    match peak {
        None => Ok(None),
        Some(peak_idx) if scaling::validate_minmax(29, f64::from(peak_idx)) => {
            Ok(Some(u32::from(peak_idx)))
        }
        Some(peak_idx) => Err(DigiDartError::InvalidParameter(format!(
            "MDA peak index {peak_idx} out of bounds (expected 0..=19)"
        ))),
    }
}

fn validate_u16_preset(label: &str, value: u32) -> Result<(), DigiDartError> {
    if !scaling::validate_minmax(12, f64::from(value)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "{label} {value} out of bounds (expected 0..=65535)"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::DigiDartModel;
    use crate::transport::mock::MockTransport;

    #[tokio::test]
    async fn integral_peak_and_overflow_presets() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 10_000_u32.to_be_bytes().to_vec()); // integral_preset
        handle.push_exchange_raw(0, 0, 4_500_u32.to_be_bytes().to_vec()); // integral_remaining
        handle.push_exchange_raw(0, 0, vec![]); // set_integral_preset
        handle.push_exchange_raw(0, 0, 2_000_u32.to_be_bytes().to_vec()); // peak_preset
        handle.push_exchange_raw(0, 0, vec![]); // set_peak_preset (max i32)
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // overflow_preset_enabled
        handle.push_exchange_raw(0, 0, vec![]); // set_overflow_preset_enabled(true)
        handle.push_exchange_raw(0, 0, vec![]); // set_overflow_preset_enabled(false)
        handle.push_exchange_raw(0, 0, vec![]); // clear_presets

        let dart = DigiDart::from_transport(mock);
        let presets = dart.presets();
        assert_eq!(presets.integral_preset().await.unwrap(), 10_000);
        assert_eq!(presets.integral_remaining().await.unwrap(), 4_500);
        presets.set_integral_preset(u32::MAX).await.unwrap();
        assert_eq!(presets.peak_preset().await.unwrap(), 2_000);
        assert!(matches!(
            presets.set_peak_preset(i32::MAX as u32 + 1).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        presets.set_peak_preset(i32::MAX as u32).await.unwrap();
        assert!(presets.overflow_preset_enabled().await.unwrap());
        presets.set_overflow_preset_enabled(true).await.unwrap();
        presets.set_overflow_preset_enabled(false).await.unwrap();
        presets.clear_presets().await.unwrap();

        let [ex0, ex1, ex2, ex3, ex4, ex5, ex6, ex7, ex8]: [_; 9] =
            handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(ex0.opcode, opcodes::SHOW_INTEGRAL_PRESET);
        assert_eq!(ex1.opcode, opcodes::SHOW_INTEGRAL_REMAINING);
        assert_eq!(ex2.opcode, opcodes::SET_INTEGRAL_PRESET);
        assert_eq!(ex2.payload, u32::MAX.to_be_bytes().to_vec());
        assert_eq!(ex3.opcode, opcodes::SHOW_PEAK_PRESET);
        assert_eq!(ex4.opcode, opcodes::SET_PEAK_PRESET);
        assert_eq!(ex4.payload, (i32::MAX as u32).to_be_bytes().to_vec());
        assert_eq!(ex5.opcode, opcodes::SHOW_OVERFLOW_PRESET);
        assert_eq!(ex6.opcode, opcodes::ENABLE_OVERFLOW_PRESET);
        assert_eq!(ex7.opcode, opcodes::DISABLE_OVERFLOW_PRESET);
        assert_eq!(ex8.opcode, opcodes::CLEAR_PRESETS);
    }

    #[tokio::test]
    async fn live_and_true_presets_opcodes_durations_and_bounds() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 500_u32.to_be_bytes().to_vec()); // live_preset
        handle.push_exchange_raw(0, 0, 250_u32.to_be_bytes().to_vec()); // live_preset_duration -> 5 s
        handle.push_exchange_raw(0, 0, 120_u32.to_be_bytes().to_vec()); // live_remaining
        handle.push_exchange_raw(0, 0, 100_u32.to_be_bytes().to_vec()); // live_remaining_duration -> 2 s
        handle.push_exchange_raw(0, 0, vec![]); // set_live_preset
        handle.push_exchange_raw(0, 0, vec![]); // set_live_preset_duration
        handle.push_exchange_raw(0, 0, 600_u32.to_be_bytes().to_vec()); // true_preset
        handle.push_exchange_raw(0, 0, 300_u32.to_be_bytes().to_vec()); // true_preset_duration -> 6 s
        handle.push_exchange_raw(0, 0, 80_u32.to_be_bytes().to_vec()); // true_remaining
        handle.push_exchange_raw(0, 0, 50_u32.to_be_bytes().to_vec()); // true_remaining_duration -> 1 s
        handle.push_exchange_raw(0, 0, vec![]); // set_true_preset
        handle.push_exchange_raw(0, 0, vec![]); // set_true_preset_duration

        let dart = DigiDart::from_transport(mock);
        let presets = dart.presets();
        assert_eq!(presets.live_preset().await.unwrap(), 500);
        assert_eq!(
            presets.live_preset_duration().await.unwrap(),
            Duration::from_secs(5)
        );
        assert_eq!(presets.live_remaining().await.unwrap(), 120);
        assert_eq!(
            presets.live_remaining_duration().await.unwrap(),
            Duration::from_secs(2)
        );
        presets.set_live_preset(400).await.unwrap();
        presets
            .set_live_preset_duration(Duration::from_secs(3))
            .await
            .unwrap();
        assert!(matches!(
            presets.set_live_preset_duration(Duration::MAX).await,
            Err(DigiDartError::InvalidParameter(_))
        ));

        assert_eq!(presets.true_preset().await.unwrap(), 600);
        assert_eq!(
            presets.true_preset_duration().await.unwrap(),
            Duration::from_secs(6)
        );
        assert_eq!(presets.true_remaining().await.unwrap(), 80);
        assert_eq!(
            presets.true_remaining_duration().await.unwrap(),
            Duration::from_secs(1)
        );
        presets.set_true_preset(700).await.unwrap();
        presets
            .set_true_preset_duration(Duration::from_secs(4))
            .await
            .unwrap();
        assert!(matches!(
            presets.set_true_preset_duration(Duration::MAX).await,
            Err(DigiDartError::InvalidParameter(_))
        ));

        let [ex0, _, ex2, _, ex4, ex5, ex6, _, ex8, _, ex10, ex11]: [_; 12] =
            handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(ex0.opcode, opcodes::SHOW_LIVE_PRESET);
        assert_eq!(ex2.opcode, opcodes::SHOW_LIVE_REMAINING);
        assert_eq!(ex4.opcode, opcodes::SET_LIVE_PRESET);
        assert_eq!(ex4.payload, 400_u32.to_be_bytes().to_vec());
        assert_eq!(ex4.retry, RetryPolicy::WriteOnly);
        assert_eq!(ex5.payload, 150_u32.to_be_bytes().to_vec());
        assert_eq!(ex6.opcode, opcodes::SHOW_TRUE_PRESET);
        assert_eq!(ex8.opcode, opcodes::SHOW_TRUE_REMAINING);
        assert_eq!(ex10.opcode, opcodes::SET_TRUE_PRESET);
        assert_eq!(ex11.payload, 200_u32.to_be_bytes().to_vec());
    }

    #[tokio::test]
    async fn mda_presets_defaults_and_coefficients_usb() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_handle = usb.handle();
        usb_handle.push_exchange_raw(0, 0, 1.25_f32.to_be_bytes().to_vec()); // mda_preset(None)
        usb_handle.push_exchange_raw(0, 0, 2.5_f32.to_be_bytes().to_vec()); // mda_preset(Some(19))
        usb_handle.push_exchange_raw(0, 0, vec![]); // set_mda_preset(None) -> peak 20
        usb_handle.push_exchange_raw(0, 0, vec![]); // set_mda_preset(Some(5))
        usb_handle.push_exchange_raw(0, 0, vec![]); // clear_mda_preset(None) -> peak 20
        usb_handle.push_exchange_raw(0, 0, vec![]); // clear_mda_preset(Some(0))
        usb_handle.push_exchange_raw(0, 0, 0.75_f32.to_be_bytes().to_vec()); // mda(None)
        usb_handle.push_exchange_raw(0, 0, 0.5_f32.to_be_bytes().to_vec()); // mda(Some(3))
        let coefs_tx: Vec<u8> = [1.0_f32, 2.0, 3.0]
            .into_iter()
            .flat_map(f32::to_be_bytes)
            .collect();
        usb_handle.push_exchange_raw(0, 0, coefs_tx); // mda_coefficient
        usb_handle.push_exchange_raw(0, 0, vec![]); // set_mda_coefficient

        let dart_usb = DigiDart::from_transport(usb);
        let presets = dart_usb.presets();
        assert_eq!(presets.mda_preset(None).await.unwrap(), 1.25);
        assert_eq!(presets.mda_preset(Some(19)).await.unwrap(), 2.5);
        assert!(matches!(
            presets.mda_preset(Some(20)).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        presets.set_mda_preset(1.5, None).await.unwrap();
        presets.set_mda_preset(2.5, Some(5)).await.unwrap();
        assert!(matches!(
            presets.set_mda_preset(f32::NAN, None).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            presets.set_mda_preset(1.0, Some(20)).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        presets.clear_mda_preset(None).await.unwrap();
        presets.clear_mda_preset(Some(0)).await.unwrap();
        assert!(matches!(
            presets.clear_mda_preset(Some(20)).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert_eq!(presets.mda(None).await.unwrap(), 0.75);
        assert_eq!(presets.mda(Some(3)).await.unwrap(), 0.5);
        assert!(matches!(
            presets.mda(Some(20)).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        let expected_coef = MdaCoefficients {
            coeff_a: 1.0,
            coeff_b: 2.0,
            coeff_c: 3.0,
        };
        assert_eq!(presets.mda_coefficient().await.unwrap(), expected_coef);
        let new_coef = MdaCoefficients {
            coeff_a: 4.0,
            coeff_b: 5.0,
            coeff_c: 6.0,
        };
        presets.set_mda_coefficient(new_coef).await.unwrap();
        let bad_coef = MdaCoefficients {
            coeff_a: 1.0,
            coeff_b: f32::INFINITY,
            coeff_c: 3.0,
        };
        assert!(matches!(
            presets.set_mda_coefficient(bad_coef).await,
            Err(DigiDartError::InvalidParameter(_))
        ));

        let [u0, u1, u2, u3, u4, u5, u6, u7, u8, u9]: [_; 10] =
            usb_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(u0.opcode, opcodes::SHOW_MDA_PRESET);
        assert_eq!(u0.payload, 0_u32.to_be_bytes().to_vec());
        assert_eq!(u1.payload, 19_u32.to_be_bytes().to_vec());
        let expected_set_mda_default = [1.5_f32.to_be_bytes(), 20_u32.to_be_bytes()].concat();
        assert_eq!(u2.opcode, opcodes::SET_MDA_PRESET);
        assert_eq!(u2.payload, expected_set_mda_default);
        let expected_set_mda_5 = [2.5_f32.to_be_bytes(), 5_u32.to_be_bytes()].concat();
        assert_eq!(u3.payload, expected_set_mda_5);
        assert_eq!(u4.opcode, opcodes::CLEAR_MDA_PRESET);
        assert_eq!(u4.payload, 20_u32.to_be_bytes().to_vec());
        assert_eq!(u5.payload, 0_u32.to_be_bytes().to_vec());
        assert_eq!(u6.opcode, opcodes::SHOW_MDA);
        assert_eq!(u6.payload, 0_u32.to_be_bytes().to_vec());
        assert_eq!(u7.payload, 3_u32.to_be_bytes().to_vec());
        assert_eq!(u8.opcode, opcodes::SHOW_MDA_COEFFICIENT);
        assert_eq!(u9.opcode, opcodes::SET_MDA_COEFFICIENT);
        let expected_coefs: Vec<u8> = [4.0_f32, 5.0, 6.0]
            .into_iter()
            .flat_map(f32::to_be_bytes)
            .collect();
        assert_eq!(u9.payload, expected_coefs);
    }

    #[tokio::test]
    async fn preset_duration_rejects_sub_tick_nonzero_with_zero_io() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        let dart = DigiDart::from_transport(mock);
        let presets = dart.presets();

        // Zero explicitly disables preset (0 ticks); 20 ms encodes 1 tick.
        assert_eq!(duration_to_ticks(Duration::ZERO).unwrap(), 0);
        assert_eq!(duration_to_ticks(Duration::from_millis(20)).unwrap(), 1);

        // Non-zero durations below 20 ms must error with zero wire traffic.
        assert!(matches!(
            presets
                .set_live_preset_duration(Duration::from_nanos(1))
                .await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            presets
                .set_true_preset_duration(Duration::from_nanos(1))
                .await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        for ms in 1..=19_u64 {
            assert!(matches!(
                presets
                    .set_live_preset_duration(Duration::from_millis(ms))
                    .await,
                Err(DigiDartError::InvalidParameter(_))
            ));
            assert!(matches!(
                presets
                    .set_true_preset_duration(Duration::from_millis(ms))
                    .await,
                Err(DigiDartError::InvalidParameter(_))
            ));
        }
        assert_eq!(handle.recorded_exchanges().len(), 0);

        // Duration::ZERO and Duration::from_millis(20) transmit 0 and 1 tick respectively.
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, vec![]);
        presets
            .set_live_preset_duration(Duration::ZERO)
            .await
            .unwrap();
        presets
            .set_live_preset_duration(Duration::from_millis(20))
            .await
            .unwrap();
        presets
            .set_true_preset_duration(Duration::ZERO)
            .await
            .unwrap();
        presets
            .set_true_preset_duration(Duration::from_millis(20))
            .await
            .unwrap();

        let [ex0, ex1, ex2, ex3]: [_; 4] = handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(ex0.payload, 0_u32.to_be_bytes().to_vec());
        assert_eq!(ex1.payload, 1_u32.to_be_bytes().to_vec());
        assert_eq!(ex2.payload, 0_u32.to_be_bytes().to_vec());
        assert_eq!(ex3.payload, 1_u32.to_be_bytes().to_vec());
    }

    #[cfg(feature = "serde")]
    #[test]
    fn presets_types_serde_round_trip() {
        let coef = MdaCoefficients {
            coeff_a: 1.0,
            coeff_b: -2.5,
            coeff_c: 0.25,
        };
        assert_eq!(
            serde_json::from_str::<MdaCoefficients>(&serde_json::to_string(&coef).unwrap())
                .unwrap(),
            coef
        );
        let roi = RoiBounds {
            start: 120,
            length: 48,
        };
        assert_eq!(
            serde_json::from_str::<RoiBounds>(&serde_json::to_string(&roi).unwrap()).unwrap(),
            roi
        );
    }

    #[tokio::test]
    async fn roi_mda_usb_vs_serial() {
        // USB
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_handle = usb.handle();
        usb_handle.push_exchange_raw(
            0,
            0,
            [100_u32, 200]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        ); // roi_mda(None) -> empty payload on USB
        usb_handle.push_exchange_raw(
            0,
            0,
            [50_u32, 60]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        ); // roi_mda(Some(7))
        usb_handle.push_exchange_raw(0, 0, vec![]); // set_roi_mda(None) -> peak 0
        usb_handle.push_exchange_raw(0, 0, vec![]); // set_roi_mda(Some(19))

        let dart_usb = DigiDart::from_transport(usb);
        let presets = dart_usb.presets();
        assert_eq!(
            presets.roi_mda(None).await.unwrap(),
            RoiBounds {
                start: 100,
                length: 200
            }
        );
        assert_eq!(
            presets.roi_mda(Some(7)).await.unwrap(),
            RoiBounds {
                start: 50,
                length: 60
            }
        );
        assert!(matches!(
            presets.roi_mda(Some(20)).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        presets.set_roi_mda(100, 200, None).await.unwrap();
        presets.set_roi_mda(100, 0, Some(19)).await.unwrap();
        assert!(matches!(
            presets.set_roi_mda(0x8000, 0, None).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            presets.set_roi_mda(32_700, 100, None).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            presets.set_roi_mda(10, 20, Some(20)).await,
            Err(DigiDartError::InvalidParameter(_))
        ));

        let [u0, u1, u2, u3]: [_; 4] = usb_handle.recorded_exchanges().try_into().unwrap();
        // USB omits payload when peak is None on SHOW_ROI_MDA
        assert_eq!(u0.opcode, opcodes::SHOW_ROI_MDA);
        assert_eq!(u0.payload, Vec::<u8>::new());
        assert_eq!(u1.payload, 7_u32.to_be_bytes().to_vec());
        assert_eq!(u2.opcode, opcodes::SET_ROI_MDA);
        assert_eq!(
            u2.payload,
            [100_u32, 200, 0]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            u3.payload,
            [100_u32, 0, 19]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect::<Vec<_>>()
        );

        // RS-232 sends peak=0 explicitly when peak is None on SHOW_ROI_MDA
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let ser_handle = ser.handle();
        ser_handle.push_exchange_raw(
            0,
            0,
            [10_u32, 20]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        );
        let dart_ser = DigiDart::from_transport(ser);
        assert_eq!(
            dart_ser.presets().roi_mda(None).await.unwrap(),
            RoiBounds {
                start: 10,
                length: 20
            }
        );
        let [s0]: [_; 1] = ser_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(s0.opcode, opcodes::SHOW_ROI_MDA);
        assert_eq!(s0.payload, 0_u32.to_be_bytes().to_vec());
    }

    #[tokio::test]
    async fn uncertainty_presets_and_roi() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_handle = usb.handle();
        usb_handle.push_exchange_raw(0, 0, 5.5_f32.to_be_bytes().to_vec()); // uncertainty_preset
        usb_handle.push_exchange_raw(0, 0, vec![]); // set_uncertainty_preset
        usb_handle.push_exchange_raw(0, 0, 3.25_f32.to_be_bytes().to_vec()); // uncertainty
        usb_handle.push_exchange_raw(
            0,
            0,
            [10_u32, 40]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        ); // roi_uncertainty
        usb_handle.push_exchange_raw(0, 0, vec![]); // set_roi_uncertainty

        let dart_usb = DigiDart::from_transport(usb);
        let presets = dart_usb.presets();
        assert_eq!(presets.uncertainty_preset().await.unwrap(), 5.5);
        assert!(matches!(
            presets.set_uncertainty_preset(-0.1).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            presets.set_uncertainty_preset(100.1).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            presets.set_uncertainty_preset(f32::NAN).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        presets.set_uncertainty_preset(100.0).await.unwrap();
        assert_eq!(presets.uncertainty().await.unwrap(), 3.25);
        assert_eq!(
            presets.roi_uncertainty().await.unwrap(),
            RoiBounds {
                start: 10,
                length: 40
            }
        );
        assert!(matches!(
            presets.set_roi_uncertainty(0x8000, 1).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        presets.set_roi_uncertainty(20, 50).await.unwrap();

        let [u0, u1, u2, u3, u4]: [_; 5] = usb_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(u0.opcode, opcodes::SHOW_UNCERTAINTY_PRESET);
        assert_eq!(u1.opcode, opcodes::SET_UNCERTAINTY_PRESET);
        assert_eq!(u1.payload, 100.0_f32.to_be_bytes().to_vec());
        assert_eq!(u2.opcode, opcodes::SHOW_UNCERTAINTY);
        assert_eq!(u3.opcode, opcodes::SHOW_ROI_UNCERTAINTY);
        assert_eq!(u4.opcode, opcodes::SET_ROI_UNCERTAINTY);
        assert_eq!(
            u4.payload,
            [20_u32, 50]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn usb_only_wait_presets_reject_serial() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_handle = usb.handle();
        usb_handle.push_exchange_raw(0, 0, 30_u32.to_be_bytes().to_vec()); // wait_preset
        usb_handle.push_exchange_raw(0, 0, vec![]); // set_wait_preset
        usb_handle.push_exchange_raw(0, 0, 12_u32.to_be_bytes().to_vec()); // wait_remaining
        usb_handle.push_exchange_raw(0, 0, vec![]); // set_wait

        let dart_usb = DigiDart::from_transport(usb);
        let presets = dart_usb.presets();
        assert_eq!(presets.wait_preset().await.unwrap(), 30);
        assert!(matches!(
            presets.set_wait_preset(0x0001_0000).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        presets.set_wait_preset(0xFFFF).await.unwrap();
        assert_eq!(presets.wait_remaining().await.unwrap(), 12);
        assert!(matches!(
            presets.set_wait(0x0001_0000).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        presets.set_wait(15).await.unwrap();

        let [u0, u1, u2, u3]: [_; 4] = usb_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(u0.opcode, opcodes::SHOW_WAIT_PRESET);
        assert_eq!(u1.opcode, opcodes::SET_WAIT_PRESET);
        assert_eq!(u1.payload, 0xFFFF_u32.to_be_bytes().to_vec());
        assert_eq!(u2.opcode, opcodes::SHOW_WAIT);
        assert_eq!(u3.opcode, opcodes::SET_WAIT);
        assert_eq!(u3.payload, 15_u32.to_be_bytes().to_vec());

        // RS-232 rejects all WAIT commands with zero wire traffic (0x0122 collides with SET_GATE_INHIBIT!)
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let ser_handle = ser.handle();
        let dart_ser = DigiDart::from_transport(ser);
        let ser_presets = dart_ser.presets();
        assert!(matches!(
            ser_presets.wait_preset().await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        assert!(matches!(
            ser_presets.set_wait_preset(10).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        assert!(matches!(
            ser_presets.wait_remaining().await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        assert!(matches!(
            ser_presets.set_wait(10).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        assert_eq!(ser_handle.recorded_exchanges().len(), 0);
    }
}

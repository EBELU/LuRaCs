//! ADC conversion gain, discriminators, gate routing, timers, count-rate monitor, and dead time.
//!
//! Encodes conversion-gain tables, discriminator ranges, and USB vs. RS-232 wire differences
//! for ORTEC `digiDART` and `digiDART-LF` instruments.

use std::time::Duration;

use crate::device::{DigiDart, std_string_len};
use crate::error::{CommandOutcome, DigiDartError};
use crate::protocol::{opcodes, scaling, status};
use crate::transport::{DigiDartModel, RetryPolicy, Transport, TransportKind};

/// ADC gate operating mode (`SHOW_GATE` / `SET_GATE_*`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum GateMode {
    /// Anticoincidence gating (`ANT` / `2ANT`, `SET_GATE_ANTICOINCIDENT` `0x00F1`).
    Anticoincidence,
    /// Coincidence gating (`COI` / `1COI`, `SET_GATE_COINCIDENT` `0x00F0`).
    Coincidence,
    /// Inhibit gating (`INH` / `3INH`; USB `0x0116`, RS-232 `0x0122`).
    Inhibit,
    /// Gate ignored (`OFF` / `0OFF`, `SET_GATE_OFF` `0x00EF`).
    Off,
    /// Unrecognized raw mode string returned by firmware.
    Unknown(String),
}

impl GateMode {
    /// Parses a `SHOW_GATE` (`0x00F2`) response string into a [`GateMode`].
    #[must_use]
    pub fn from_wire_str(raw: &str) -> Self {
        let trimmed = raw.trim();
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("OFF") || upper.starts_with("0OFF") {
            Self::Off
        } else if upper.starts_with("COI") || upper.starts_with("1COI") {
            Self::Coincidence
        } else if upper.starts_with("ANT") || upper.starts_with("2ANT") {
            Self::Anticoincidence
        } else if upper.starts_with("INH") || upper.starts_with("3INH") {
            Self::Inhibit
        } else {
            Self::Unknown(trimmed.to_owned())
        }
    }
}

/// Borrowed handle exposing ADC, discriminator, gate, timer, CRM, and dead-time APIs.
#[derive(Debug)]
pub struct AdcControl<'client, T: Transport> {
    pub(crate) digi: &'client DigiDart<T>,
}

impl<T: Transport> AdcControl<'_, T> {
    /// Queries the ADC conversion range (`SHOW_ADC_CONVERSION`, `0x005E`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn adc_conversion(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_ADC_CONVERSION)
            .await
    }

    /// Queries the active conversion gain in channels (`SHOW_GAIN_CONVERSION`, `0x0070`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn conversion_gain(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_GAIN_CONVERSION)
            .await
    }

    /// Queries whether extended 32K conversion gain is enabled (`SHOW_CGAIN_SPECIAL`, `0x00F6`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn conversion_gain_special(&self) -> Result<bool, DigiDartError> {
        Ok(self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_CGAIN_SPECIAL)
            .await?
            != 0)
    }

    /// Queries the count-rate monitor (`SHOW_CRM`, `0x0066`, signed `i32_be`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn count_rate(&self) -> Result<i32, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_CRM)
            .await?;
        Ok(raw.cast_signed())
    }

    /// Computes instantaneous dead-time percentage from an atomic `SHOW_STATUS` (`0x0093`) read.
    ///
    /// Returns `0.0` when `true_ticks == 0`, otherwise clamps
    /// `((true_ticks - live_ticks) / true_ticks) * 100.0` into `0.0..=100.0`.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn dead_time_percent(&self) -> Result<f64, DigiDartError> {
        let st = self.digi.status().await?;
        if st.true_ticks == 0 {
            return Ok(0.0);
        }
        let true_f = f64::from(st.true_ticks);
        let live_f = f64::from(st.live_ticks);
        Ok((((true_f - live_f) / true_f) * 100.0).clamp(0.0, 100.0))
    }

    /// Unsupported on `digiDART` / `digiDART-LF` (no digital-offset firmware opcode exists).
    ///
    /// # Errors
    /// Always returns [`DigiDartError::UnsupportedModel`].
    #[tracing::instrument(skip(self))]
    pub async fn digital_offset(&self) -> Result<u32, DigiDartError> {
        Err(DigiDartError::UnsupportedModel(
            "digital offset is not supported on digiDART/digiDART-LF (no firmware opcode exists)"
                .into(),
        ))
    }

    /// Queries the ADC gate mode (`SHOW_GATE`, `0x00F2`: 128 B USB / 32 B RS-232 string).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn gate_mode(&self) -> Result<GateMode, DigiDartError> {
        let max_len = std_string_len(self.digi.transport_kind());
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_string(opcodes::SHOW_GATE, max_len)
            .await?;
        Ok(GateMode::from_wire_str(&raw))
    }

    /// Queries whether external gate routing is enabled (`SHOW_GATE_ROUTE`, `0x00B9`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn gate_route(&self) -> Result<bool, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_GATE_ROUTE)
            .await?;
        Ok(raw != 0)
    }

    /// Returns the supported conversion-gain list for this model (`LIST_GAIN_CONVERSION`).
    ///
    /// - On [`crate::DigiDartModel::DigiDartLf`], returns `[512, 1024, 2048]` with zero I/O.
    /// - On [`crate::DigiDartModel::DigiDart`], queries `SHOW_CGAIN_SPECIAL` (`0x00F6`) and
    ///   returns `[512..=32768]` when enabled or `[512..=16384]` otherwise.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors when querying `SHOW_CGAIN_SPECIAL`.
    #[tracing::instrument(skip(self))]
    pub async fn list_conversion_gains(&self) -> Result<&'static [u32], DigiDartError> {
        if self.digi.model() == DigiDartModel::DigiDartLf {
            return Ok(scaling::CONVERSION_GAINS_LF);
        }
        let special = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_CGAIN_SPECIAL)
            .await?
            != 0;
        Ok(scaling::conversion_gains(self.digi.model(), special))
    }

    /// Returns the static gate mode names (`LIST_GATE`).
    #[must_use]
    pub const fn list_gate_modes(&self) -> &'static [&'static str] {
        scaling::GATE_MODES
    }

    /// Queries the live-time adjustment value (`SHOW_LIVE_ADJUSTMENT`, `0x007E`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn live_adjustment(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_LIVE_ADJUSTMENT)
            .await
    }

    /// Queries elapsed live time as a [`Duration`] (20 ms/tick).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn live_time(&self) -> Result<Duration, DigiDartError> {
        let ticks = self.live_time_ticks().await?;
        Ok(Duration::from_millis(
            u64::from(ticks) * status::TICK_DURATION_MS,
        ))
    }

    /// Queries elapsed live time in 20 ms ticks (`SHOW_LIVE`, `0x007D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn live_time_ticks(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_LIVE)
            .await
    }

    /// Queries the lower-level discriminator (`SHOW_LLDISCRIMINATOR`, `0x0081`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn lld(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_LLDISCRIMINATOR)
            .await
    }

    /// Sets the conversion gain (`SET_GAIN_CONVERSION`, `0x0035`).
    ///
    /// Validates `channels` against [`scaling::CONVERSION_GAINS_LF`] on `DigiDartLf` and
    /// [`scaling::CONVERSION_GAINS_SPECIAL`] on `DigiDart` without issuing an extra hidden
    /// `SHOW_CGAIN_SPECIAL` query.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `channels` is not a supported value for
    /// this model, or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_conversion_gain(
        &self,
        channels: u32,
    ) -> Result<CommandOutcome, DigiDartError> {
        let allowed = match self.digi.model() {
            DigiDartModel::DigiDartLf => scaling::CONVERSION_GAINS_LF,
            DigiDartModel::DigiDart => scaling::CONVERSION_GAINS_SPECIAL,
        };
        if !allowed.contains(&channels) {
            return Err(DigiDartError::InvalidParameter(format!(
                "conversion gain {channels} not supported for {:?} (expected one of {allowed:?})",
                self.digi.model()
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(
                opcodes::SET_GAIN_CONVERSION,
                channels,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Enables or disables extended 32K conversion gain (`SET_CGAIN_SPECIAL`, `0x00F5`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_conversion_gain_special(
        &self,
        enabled: bool,
    ) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(
                opcodes::SET_CGAIN_SPECIAL,
                u32::from(enabled),
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Unsupported on `digiDART` / `digiDART-LF` (no digital-offset firmware opcode exists).
    ///
    /// # Errors
    /// Always returns [`DigiDartError::UnsupportedModel`].
    #[tracing::instrument(skip(self, _offset))]
    pub async fn set_digital_offset(&self, _offset: u32) -> Result<CommandOutcome, DigiDartError> {
        Err(DigiDartError::UnsupportedModel(
            "digital offset is not supported on digiDART/digiDART-LF (no firmware opcode exists)"
                .into(),
        ))
    }

    /// Sets the ADC gate mode (`SET_GATE_OFF` / `_COINCIDENT` / `_ANTICOINCIDENT` / `_INHIBIT`).
    ///
    /// Uses opcode `0x0116` for [`GateMode::Inhibit`] on USB and `0x0122` on RS-232.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] for [`GateMode::Unknown`], or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_gate_mode(&self, mode: GateMode) -> Result<CommandOutcome, DigiDartError> {
        let opcode = match mode {
            GateMode::Off => opcodes::SET_GATE_OFF,
            GateMode::Coincidence => opcodes::SET_GATE_COINCIDENT,
            GateMode::Anticoincidence => opcodes::SET_GATE_ANTICOINCIDENT,
            GateMode::Inhibit => match self.digi.transport_kind() {
                TransportKind::Usb => opcodes::SET_GATE_INHIBIT_USB,
                TransportKind::Serial => opcodes::SET_GATE_INHIBIT_SERIAL,
            },
            GateMode::Unknown(raw) => {
                return Err(DigiDartError::InvalidParameter(format!(
                    "cannot set unknown gate mode {raw:?}"
                )));
            }
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Enables or disables external gate routing (`ENABLE_GATE_ROUTE` / `DISABLE_GATE_ROUTE`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_gate_route(&self, enabled: bool) -> Result<CommandOutcome, DigiDartError> {
        let opcode = if enabled {
            opcodes::ENABLE_GATE_ROUTE
        } else {
            opcodes::DISABLE_GATE_ROUTE
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets elapsed live time in 20 ms ticks (`SET_LIVE`, `0x003E`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_live_time_ticks(&self, ticks: u32) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_LIVE, ticks, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the lower-level discriminator (`SET_LLDISCRIMINATOR`, `0x0040`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_lld(&self, value: u32) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_LLDISCRIMINATOR, value, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets a time-constant compensation entry (`SET_TCCOMP`, `0x00DA`, index `0..=3`, value `0..=255`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `index > 3` or `value > 255`, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_tccomp(
        &self,
        index: u32,
        value: u32,
    ) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(17, f64::from(index)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "TCCOMP index {index} out of bounds (expected 0..=3)"
            )));
        }
        if !scaling::validate_minmax(13, f64::from(value)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "TCCOMP value {value} out of bounds (expected 0..=255)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_2u32(opcodes::SET_TCCOMP, index, value, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets elapsed true (real) time in 20 ms ticks (`SET_TRUE`, `0x0056`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_true_time_ticks(&self, ticks: u32) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_TRUE, ticks, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the upper-level discriminator (`SET_ULDISCRIMINATOR`, `0x0058`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_uld(&self, value: u32) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_ULDISCRIMINATOR, value, RetryPolicy::WriteOnly)
            .await
    }

    /// Queries a time-constant compensation entry (`SHOW_TCCOMP`, `0x00DB`, index `0..=3`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `index > 3`, or transport, protocol, or
    /// firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn tccomp(&self, index: u32) -> Result<u32, DigiDartError> {
        if !scaling::validate_minmax(17, f64::from(index)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "TCCOMP index {index} out of bounds (expected 0..=3)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .query_u32_with_arg(opcodes::SHOW_TCCOMP, index)
            .await
    }

    /// Queries elapsed true (real) time as a [`Duration`] (20 ms/tick).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn true_time(&self) -> Result<Duration, DigiDartError> {
        let ticks = self.true_time_ticks().await?;
        Ok(Duration::from_millis(
            u64::from(ticks) * status::TICK_DURATION_MS,
        ))
    }

    /// Queries elapsed true (real) time in 20 ms ticks (`SHOW_TRUE`, `0x009A`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn true_time_ticks(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_TRUE)
            .await
    }

    /// Queries the upper-level discriminator (`SHOW_ULDISCRIMINATOR`, `0x009D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn uld(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_ULDISCRIMINATOR)
            .await
    }

    /// Queries whether zero dead-time mode is enabled (`SHOW_ZDT`, `0x00C0`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn zdt_enabled(&self) -> Result<bool, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_ZDT)
            .await?;
        Ok(raw != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::mock::{MockTransport, RecordedExchange};

    #[tokio::test]
    async fn adc_conversion_gains_digidart_vs_digidart_lf() {
        // DigiDartLf returns [512, 1024, 2048] with zero wire traffic and rejects 4096
        let lf = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDartLf);
        let lf_h = lf.handle();
        lf_h.push_exchange_raw(0, 0, vec![]);
        let dart_lf = DigiDart::from_transport(lf);
        assert_eq!(
            dart_lf.adc().list_conversion_gains().await.unwrap(),
            &[512, 1024, 2048]
        );
        assert_eq!(lf_h.recorded_exchanges(), &[]);
        assert!(matches!(
            dart_lf.adc().set_conversion_gain(4096).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        dart_lf.adc().set_conversion_gain(2048).await.unwrap();
        let lf_log = lf_h.recorded_exchanges();
        assert_eq!(lf_log.len(), 1);
        assert_eq!(exchange_at(&lf_log, 0).opcode, opcodes::SET_GAIN_CONVERSION);

        // DigiDart checks SHOW_CGAIN_SPECIAL
        let std_mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let std_h = std_mock.handle();
        std_h.push_exchange_raw(0, 0, 0_u32.to_be_bytes().to_vec()); // special = false
        std_h.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // special = true
        std_h.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // conversion_gain_special
        std_h.push_exchange_raw(0, 0, vec![]); // set_conversion_gain_special(true)
        std_h.push_exchange_raw(0, 0, 8192_u32.to_be_bytes().to_vec()); // conversion_gain
        std_h.push_exchange_raw(0, 0, vec![]); // set_conversion_gain(16384)
        std_h.push_exchange_raw(0, 0, 0x4000_u32.to_be_bytes().to_vec()); // adc_conversion

        let dart_std = DigiDart::from_transport(std_mock);
        assert_eq!(
            dart_std.adc().list_conversion_gains().await.unwrap(),
            &[512, 1024, 2048, 4096, 8192, 0x4000]
        );
        assert_eq!(
            dart_std.adc().list_conversion_gains().await.unwrap(),
            &[512, 1024, 2048, 4096, 8192, 0x4000, 0x8000]
        );
        assert!(dart_std.adc().conversion_gain_special().await.unwrap());
        dart_std
            .adc()
            .set_conversion_gain_special(true)
            .await
            .unwrap();
        assert_eq!(dart_std.adc().conversion_gain().await.unwrap(), 8192);
        dart_std.adc().set_conversion_gain(0x4000).await.unwrap();
        assert_eq!(dart_std.adc().adc_conversion().await.unwrap(), 0x4000);
        assert!(matches!(
            dart_std.adc().set_conversion_gain(1000).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        let std_log = std_h.recorded_exchanges();
        assert_eq!(
            exchange_at(&std_log, 2).opcode,
            opcodes::SHOW_CGAIN_SPECIAL
        );
        assert_eq!(
            exchange_at(&std_log, 3).opcode,
            opcodes::SET_CGAIN_SPECIAL
        );
        assert_eq!(exchange_at(&std_log, 3).payload, 1_u32.to_be_bytes().to_vec());
    }

    #[tokio::test]
    async fn adc_discriminators_offset_and_gate_usb_vs_serial() {
        // USB: SET_GATE_INHIBIT = 0x0116, SHOW_GATE payload = 128 B
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let uh = usb.handle();
        uh.push_exchange_raw(0, 0, 50_u32.to_be_bytes().to_vec());
        uh.push_exchange_raw(0, 0, vec![]);
        uh.push_exchange_raw(0, 0, 8000_u32.to_be_bytes().to_vec());
        uh.push_exchange_raw(0, 0, vec![]);
        uh.push_exchange_raw(0, 0, padded_cstr("OFF", 128));
        uh.push_exchange_raw(0, 0, padded_cstr("COI", 128));
        uh.push_exchange_raw(0, 0, padded_cstr("2ANT", 128));
        uh.push_exchange_raw(0, 0, padded_cstr("INH", 128));
        uh.push_exchange_raw(0, 0, vec![]);
        uh.push_exchange_raw(0, 0, vec![]);
        uh.push_exchange_raw(0, 0, vec![]);
        uh.push_exchange_raw(0, 0, vec![]);
        uh.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec());
        uh.push_exchange_raw(0, 0, vec![]);

        let dart_usb = DigiDart::from_transport(usb);
        let adc = dart_usb.adc();
        assert_eq!(adc.lld().await.unwrap(), 50);
        adc.set_lld(75).await.unwrap();
        assert_eq!(adc.uld().await.unwrap(), 8000);
        adc.set_uld(7500).await.unwrap();
        assert!(matches!(
            adc.digital_offset().await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        assert!(matches!(
            adc.set_digital_offset(100).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));

        assert_eq!(
            adc.list_gate_modes(),
            &["Off", "Coincidence", "Anticoincidence", "Inhibit"]
        );
        assert_eq!(adc.gate_mode().await.unwrap(), GateMode::Off);
        assert_eq!(adc.gate_mode().await.unwrap(), GateMode::Coincidence);
        assert_eq!(adc.gate_mode().await.unwrap(), GateMode::Anticoincidence);
        assert_eq!(adc.gate_mode().await.unwrap(), GateMode::Inhibit);
        adc.set_gate_mode(GateMode::Off).await.unwrap();
        adc.set_gate_mode(GateMode::Coincidence).await.unwrap();
        adc.set_gate_mode(GateMode::Anticoincidence).await.unwrap();
        adc.set_gate_mode(GateMode::Inhibit).await.unwrap();
        assert!(matches!(
            adc.set_gate_mode(GateMode::Unknown("BAD".into())).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(adc.gate_route().await.unwrap());
        adc.set_gate_route(false).await.unwrap();

        let ulog = uh.recorded_exchanges();
        assert_eq!(exchange_at(&ulog, 4).expected_rx_payload_len, 128);
        assert_eq!(exchange_at(&ulog, 8).opcode, opcodes::SET_GATE_OFF);
        assert_eq!(exchange_at(&ulog, 9).opcode, opcodes::SET_GATE_COINCIDENT);
        assert_eq!(
            exchange_at(&ulog, 10).opcode,
            opcodes::SET_GATE_ANTICOINCIDENT
        );
        assert_eq!(exchange_at(&ulog, 11).opcode, opcodes::SET_GATE_INHIBIT_USB);
        assert_eq!(exchange_at(&ulog, 12).opcode, opcodes::SHOW_GATE_ROUTE);
        assert_eq!(exchange_at(&ulog, 13).opcode, opcodes::DISABLE_GATE_ROUTE);

        // RS-232: SET_GATE_INHIBIT = 0x0122, SHOW_GATE payload = 32 B
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let sh = ser.handle();
        sh.push_exchange_raw(0, 0, padded_cstr("3INH", 32));
        sh.push_exchange_raw(0, 0, vec![]);
        let dart_ser = DigiDart::from_transport(ser);
        assert_eq!(dart_ser.adc().gate_mode().await.unwrap(), GateMode::Inhibit);
        dart_ser
            .adc()
            .set_gate_mode(GateMode::Inhibit)
            .await
            .unwrap();
        let slog = sh.recorded_exchanges();
        assert_eq!(exchange_at(&slog, 0).expected_rx_payload_len, 32);
        assert_eq!(
            exchange_at(&slog, 1).opcode,
            opcodes::SET_GATE_INHIBIT_SERIAL
        );
    }

    #[tokio::test]
    async fn adc_live_adjustment_and_dead_time_clamping() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 7_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(
            0,
            0,
            [1200_u32, 1000, 1, 2]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        );
        handle.push_exchange_raw(
            0,
            0,
            [0_u32, 500, 1, 2]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        );

        let dart = DigiDart::from_transport(mock);
        let adc = dart.adc();
        assert_eq!(adc.live_adjustment().await.unwrap(), 7);
        assert!((adc.dead_time_percent().await.unwrap() - 0.0_f64).abs() < 1e-12_f64);
        assert!((adc.dead_time_percent().await.unwrap() - 100.0_f64).abs() < 1e-9_f64);
    }

    #[tokio::test]
    async fn adc_timers_crm_dead_time_zdt_and_tccomp() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 100_u32.to_be_bytes().to_vec()); // live_time_ticks
        handle.push_exchange_raw(0, 0, 150_u32.to_be_bytes().to_vec()); // live_time -> 3s
        handle.push_exchange_raw(0, 0, vec![]); // set_live_time_ticks
        handle.push_exchange_raw(0, 0, 200_u32.to_be_bytes().to_vec()); // true_time_ticks
        handle.push_exchange_raw(0, 0, 250_u32.to_be_bytes().to_vec()); // true_time -> 5s
        handle.push_exchange_raw(0, 0, vec![]); // set_true_time_ticks
        handle.push_exchange_raw(0, 0, 1234_i32.to_be_bytes().to_vec()); // count_rate
        handle.push_exchange_raw(0, 0, (-123_i32).to_be_bytes().to_vec()); // negative count_rate
        handle.push_exchange_raw(
            0,
            0,
            [750_u32, 1000, 1, 2]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        ); // dead_time_percent = 25%
        handle.push_exchange_raw(
            0,
            0,
            [0_u32, 0, 0, 2]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        ); // dead_time_percent = 0% when true == 0
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // zdt
        handle.push_exchange_raw(0, 0, 42_u32.to_be_bytes().to_vec()); // tccomp
        handle.push_exchange_raw(0, 0, vec![]); // set_tccomp

        let dart = DigiDart::from_transport(mock);
        let adc = dart.adc();
        assert_eq!(adc.live_time_ticks().await.unwrap(), 100);
        assert_eq!(adc.live_time().await.unwrap(), Duration::from_secs(3));
        adc.set_live_time_ticks(50).await.unwrap();
        assert_eq!(adc.true_time_ticks().await.unwrap(), 200);
        assert_eq!(adc.true_time().await.unwrap(), Duration::from_secs(5));
        adc.set_true_time_ticks(60).await.unwrap();
        assert_eq!(adc.count_rate().await.unwrap(), 1_234_i32);
        assert_eq!(adc.count_rate().await.unwrap(), -123_i32);
        assert!((adc.dead_time_percent().await.unwrap() - 25.0_f64).abs() < 1e-9_f64);
        assert!((adc.dead_time_percent().await.unwrap() - 0.0_f64).abs() < 1e-12_f64);
        assert!(adc.zdt_enabled().await.unwrap());
        assert!(matches!(
            adc.tccomp(4).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert_eq!(adc.tccomp(2).await.unwrap(), 42);
        assert!(matches!(
            adc.set_tccomp(0, 256).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        adc.set_tccomp(2, 99).await.unwrap();

        let log = handle.recorded_exchanges();
        assert_eq!(exchange_at(&log, 6).opcode, opcodes::SHOW_CRM);
        assert_eq!(exchange_at(&log, 7).opcode, opcodes::SHOW_CRM);
        assert_eq!(exchange_at(&log, 8).opcode, opcodes::SHOW_STATUS);
        assert_eq!(exchange_at(&log, 10).opcode, opcodes::SHOW_ZDT);
        assert_eq!(exchange_at(&log, 11).opcode, opcodes::SHOW_TCCOMP);
        assert_eq!(exchange_at(&log, 11).payload, 2_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&log, 12).opcode, opcodes::SET_TCCOMP);
        assert_eq!(exchange_at(&log, 12).payload, vec![0, 0, 0, 2, 0, 0, 0, 99]);
    }

    fn exchange_at(log: &[RecordedExchange], idx: usize) -> &RecordedExchange {
        log.get(idx).expect("missing recorded exchange")
    }

    #[cfg(feature = "serde")]
    #[test]
    fn gate_mode_serde_round_trip() {
        for mode in [
            GateMode::Off,
            GateMode::Coincidence,
            GateMode::Anticoincidence,
            GateMode::Inhibit,
            GateMode::Unknown("CUSTOM".into()),
        ] {
            assert_eq!(
                serde_json::from_str::<GateMode>(&serde_json::to_string(&mode).unwrap()).unwrap(),
                mode
            );
        }
    }

    fn padded_cstr(text: &str, len: usize) -> Vec<u8> {
        let mut buf = vec![0_u8; len];
        let bytes = text.as_bytes();
        let copy_len = bytes.len().min(len);
        if let Some((dst, src)) = buf.get_mut(..copy_len).zip(bytes.get(..copy_len)) {
            dst.copy_from_slice(src);
        }
        buf
    }
}

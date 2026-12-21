//! Gain stabilizer, zero stabilizer, NaI/Ge detector mode, and peak alignment controls.
//!
//! Encodes stabilizer bounds and USB vs. RS-232 sign-handling differences for ORTEC
//! `digiDART` and `digiDART-LF` instruments.

use crate::device::DigiDart;
use crate::error::{CommandOutcome, DigiDartError};
use crate::protocol::{opcodes, scaling};
use crate::transport::{RetryPolicy, Transport, TransportKind};

/// Detector crystal mode controlling HV limits and stabilization behavior (`SHOW_NAI` / `*_NAI`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum DetectorMode {
    /// Germanium (HPGe) detector mode (`SHOW_NAI == 0`, `DISABLE_NAI` `0x0105`).
    Ge,
    /// Sodium iodide (NaI) scintillator mode (`SHOW_NAI != 0`, `ENABLE_NAI` `0x0104`).
    NaI,
}

/// Peak alignment state returned by `SHOW_PEAK_ALIGNMENT` (`0x0101`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PeakAlignment {
    /// `true` when automatic peak alignment is active (`w0 == 0` on the wire).
    pub auto: bool,
    /// Alignment value / mode word (`w1`).
    pub value: u32,
}

/// Borrowed handle exposing gain/zero stabilizer, detector mode, and peak alignment controls.
#[derive(Debug)]
pub struct StabilizerControl<'client, T: Transport> {
    pub(crate) digi: &'client DigiDart<T>,
}

impl<T: Transport> StabilizerControl<'_, T> {
    /// Queries the detector mode (`SHOW_NAI`, `0x0106`: `0 => Ge`, else `NaI`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn detector_mode(&self) -> Result<DetectorMode, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_NAI)
            .await?;
        Ok(if raw == 0 {
            DetectorMode::Ge
        } else {
            DetectorMode::NaI
        })
    }

    /// Queries the signed gain stabilizer adjustment (`SHOW_GAIN_ADJUSTMENT`, `0x006D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn gain_adjustment(&self) -> Result<i32, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_GAIN_ADJUSTMENT)
            .await?;
        Ok(raw.cast_signed())
    }

    /// Queries whether gain stabilization is enabled (`SHOW_GAIN_STABILIZATION`, `0x0074`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn gain_enabled(&self) -> Result<bool, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_GAIN_STABILIZATION)
            .await?;
        Ok(raw != 0)
    }

    /// Queries the gain stabilizer peak channel (`SHOW_GAIN_CHANNEL`, `0x006E`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn gain_peak(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_GAIN_CHANNEL)
            .await
    }

    /// Queries the gain stabilizer count preset (`SHOW_GAIN_PRESET`, `0x0073`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn gain_preset(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_GAIN_PRESET)
            .await
    }

    /// Queries the gain stabilizer window width (`SHOW_GAIN_WIDTH`, `0x0075`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn gain_width(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_GAIN_WIDTH)
            .await
    }

    /// Initializes the gain stabilizer (`INITIALIZE_GAIN_STABILIZATION`, `0x001E`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn init_gain(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(
                opcodes::INITIALIZE_GAIN_STABILIZATION,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Initializes the zero stabilizer (`INITIALIZE_ZERO_STABILIZATION`, `0x001F`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn init_zero(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(
                opcodes::INITIALIZE_ZERO_STABILIZATION,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Queries peak alignment status (`SHOW_PEAK_ALIGNMENT`, `0x0101`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn peak_alignment(&self) -> Result<PeakAlignment, DigiDartError> {
        let (mode, value) = self
            .digi
            .lock_protocol()
            .await
            .query_2u32(opcodes::SHOW_PEAK_ALIGNMENT)
            .await?;
        Ok(PeakAlignment {
            auto: mode == 0,
            value,
        })
    }

    /// Sets the detector mode (`Ge => DISABLE_NAI 0x0105`, `NaI => ENABLE_NAI 0x0104`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_detector_mode(
        &self,
        mode: DetectorMode,
    ) -> Result<CommandOutcome, DigiDartError> {
        let opcode = match mode {
            DetectorMode::Ge => opcodes::DISABLE_NAI,
            DetectorMode::NaI => opcodes::ENABLE_NAI,
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the gain stabilizer adjustment (`SET_GAIN_ADJUSTMENT`, `0x0032`, `-65_535..=65_535`).
    ///
    /// On USB, negates `adjustment` (`-adjustment`) before big-endian encoding. On RS-232,
    /// transmits `adjustment as u32` without negating.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `adjustment` is outside `-65_535..=65_535`,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_gain_adjustment(
        &self,
        adjustment: i32,
    ) -> Result<CommandOutcome, DigiDartError> {
        let wire_word =
            encode_signed_adjustment("gain stabilizer", adjustment, self.digi.transport_kind())?;
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(
                opcodes::SET_GAIN_ADJUSTMENT,
                wire_word,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Enables or disables gain stabilization (`ENABLE_GAIN_STABILIZATION` / `DISABLE_GAIN_STABILIZATION`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_gain_enabled(&self, enabled: bool) -> Result<CommandOutcome, DigiDartError> {
        let opcode = if enabled {
            opcodes::ENABLE_GAIN_STABILIZATION
        } else {
            opcodes::DISABLE_GAIN_STABILIZATION
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the gain stabilizer peak channel (`SET_GAIN_CHANNEL`, `0x0033`, valid `0..=32_767`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `channel > 32_767`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_gain_peak(&self, channel: u32) -> Result<CommandOutcome, DigiDartError> {
        validate_channel("gain stabilizer peak", channel)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_GAIN_CHANNEL, channel, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the gain stabilizer count preset (`SET_GAIN_PRESET`, `0x0039`, `0..=2_147_483_647`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `preset > i32::MAX as u32`, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_gain_preset(&self, preset: u32) -> Result<CommandOutcome, DigiDartError> {
        validate_stabilizer_preset("gain stabilizer", preset)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_GAIN_PRESET, preset, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the gain stabilizer window width (`SET_GAIN_WIDTH`, `0x003A`, valid `0..=32_768`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `width > 32_768`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_gain_width(&self, width: u32) -> Result<CommandOutcome, DigiDartError> {
        validate_width("gain stabilizer", width)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_GAIN_WIDTH, width, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets peak alignment mode/value (`SET_PEAK_ALIGNMENT`, `0x0100`, valid `0..=7`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `value > 7`, or transport, protocol, or
    /// firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_peak_alignment(&self, value: u32) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(33, f64::from(value)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "peak alignment {value} out of bounds (expected 0..=7)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_PEAK_ALIGNMENT, value, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the zero stabilizer adjustment (`SET_ZERO_ADJUSTMENT`, `0x0059`, `-65_535..=65_535`).
    ///
    /// On USB, negates `adjustment` (`-adjustment`) before big-endian encoding. On RS-232,
    /// transmits `adjustment as u32` without negating.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `adjustment` is outside `-65_535..=65_535`,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_zero_adjustment(
        &self,
        adjustment: i32,
    ) -> Result<CommandOutcome, DigiDartError> {
        let wire_word =
            encode_signed_adjustment("zero stabilizer", adjustment, self.digi.transport_kind())?;
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(
                opcodes::SET_ZERO_ADJUSTMENT,
                wire_word,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the zero stabilizer peak channel (`SET_ZERO_CHANNEL`, `0x005A`, valid `0..=32_767`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `channel > 32_767`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_zero_channel(&self, channel: u32) -> Result<CommandOutcome, DigiDartError> {
        validate_channel("zero stabilizer", channel)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_ZERO_CHANNEL, channel, RetryPolicy::WriteOnly)
            .await
    }

    /// Enables or disables zero stabilization (`ENABLE_ZERO_STABILIZATION` / `DISABLE_ZERO_STABILIZATION`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_zero_enabled(&self, enabled: bool) -> Result<CommandOutcome, DigiDartError> {
        let opcode = if enabled {
            opcodes::ENABLE_ZERO_STABILIZATION
        } else {
            opcodes::DISABLE_ZERO_STABILIZATION
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the zero stabilizer count preset (`SET_ZERO_PRESET`, `0x005B`, `0..=2_147_483_647`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `preset > i32::MAX as u32`, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_zero_preset(&self, preset: u32) -> Result<CommandOutcome, DigiDartError> {
        validate_stabilizer_preset("zero stabilizer", preset)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_ZERO_PRESET, preset, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the zero stabilizer window width (`SET_ZERO_WIDTH`, `0x005C`, valid `0..=32_768`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `width > 32_768`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_zero_width(&self, width: u32) -> Result<CommandOutcome, DigiDartError> {
        validate_width("zero stabilizer", width)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_ZERO_WIDTH, width, RetryPolicy::WriteOnly)
            .await
    }

    /// Queries the signed zero stabilizer adjustment (`SHOW_ZERO_ADJUSTMENT`, `0x00A0`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn zero_adjustment(&self) -> Result<i32, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_ZERO_ADJUSTMENT)
            .await?;
        Ok(raw.cast_signed())
    }

    /// Queries the zero stabilizer peak channel (`SHOW_ZERO_CHANNEL`, `0x00A1`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn zero_channel(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_ZERO_CHANNEL)
            .await
    }

    /// Queries whether zero stabilization is enabled (`SHOW_ZERO_STABILIZATION`, `0x00A3`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn zero_enabled(&self) -> Result<bool, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_ZERO_STABILIZATION)
            .await?;
        Ok(raw != 0)
    }

    /// Queries the zero stabilizer count preset (`SHOW_ZERO_PRESET`, `0x00A2`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn zero_preset(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_ZERO_PRESET)
            .await
    }

    /// Queries the zero stabilizer window width (`SHOW_ZERO_WIDTH`, `0x00A4`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn zero_width(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_ZERO_WIDTH)
            .await
    }
}

fn encode_signed_adjustment(
    label: &str,
    adjustment: i32,
    kind: TransportKind,
) -> Result<u32, DigiDartError> {
    if !scaling::validate_minmax(21, f64::from(adjustment)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "{label} adjustment {adjustment} out of bounds (expected -65535..=65535)"
        )));
    }
    Ok(match kind {
        TransportKind::Usb => adjustment.wrapping_neg().cast_unsigned(),
        TransportKind::Serial => adjustment.cast_unsigned(),
    })
}

fn validate_channel(label: &str, channel: u32) -> Result<(), DigiDartError> {
    if !scaling::validate_minmax(8, f64::from(channel)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "{label} channel {channel} out of bounds (expected 0..=32767)"
        )));
    }
    Ok(())
}

fn validate_stabilizer_preset(label: &str, preset: u32) -> Result<(), DigiDartError> {
    if !scaling::validate_minmax(10, f64::from(preset)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "{label} preset {preset} out of bounds (expected 0..=2147483647)"
        )));
    }
    Ok(())
}

fn validate_width(label: &str, width: u32) -> Result<(), DigiDartError> {
    if !scaling::validate_minmax(9, f64::from(width)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "{label} width {width} out of bounds (expected 0..=32768)"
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
    async fn detector_mode_and_peak_alignment() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 0_u32.to_be_bytes().to_vec()); // Ge
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // NaI
        handle.push_exchange_raw(0, 0, vec![]); // set NaI
        handle.push_exchange_raw(0, 0, vec![]); // set Ge
        handle.push_exchange_raw(
            0,
            0,
            [0_u32, 3]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        ); // auto=true, value=3
        handle.push_exchange_raw(
            0,
            0,
            [1_u32, 5]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        ); // auto=false, value=5
        handle.push_exchange_raw(0, 0, vec![]); // set_peak_alignment(7)

        let dart = DigiDart::from_transport(mock);
        let stab = dart.stabilizer();
        assert_eq!(stab.detector_mode().await.unwrap(), DetectorMode::Ge);
        assert_eq!(stab.detector_mode().await.unwrap(), DetectorMode::NaI);
        stab.set_detector_mode(DetectorMode::NaI).await.unwrap();
        stab.set_detector_mode(DetectorMode::Ge).await.unwrap();
        assert_eq!(
            stab.peak_alignment().await.unwrap(),
            PeakAlignment {
                auto: true,
                value: 3
            }
        );
        assert_eq!(
            stab.peak_alignment().await.unwrap(),
            PeakAlignment {
                auto: false,
                value: 5
            }
        );
        assert!(matches!(
            stab.set_peak_alignment(8).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        stab.set_peak_alignment(7).await.unwrap();

        let [ex0, _, ex2, ex3, ex4, _, ex6]: [_; 7] =
            handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(ex0.opcode, opcodes::SHOW_NAI);
        assert_eq!(ex2.opcode, opcodes::ENABLE_NAI);
        assert_eq!(ex3.opcode, opcodes::DISABLE_NAI);
        assert_eq!(ex4.opcode, opcodes::SHOW_PEAK_ALIGNMENT);
        assert_eq!(ex6.opcode, opcodes::SET_PEAK_ALIGNMENT);
        assert_eq!(ex6.payload, 7_u32.to_be_bytes().to_vec());
    }

    #[tokio::test]
    async fn gain_and_zero_adjustment_sign_usb_vs_serial() {
        // USB negates adjustment before big-endian encoding
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_handle = usb.handle();
        for _ in 0..6_u8 {
            usb_handle.push_exchange_raw(0, 0, vec![]);
        }
        let dart_usb = DigiDart::from_transport(usb);
        let usb_stab = dart_usb.stabilizer();
        for bad in [-0x0001_0000_i32, 0x0001_0000_i32] {
            assert!(matches!(
                usb_stab.set_gain_adjustment(bad).await,
                Err(DigiDartError::InvalidParameter(_))
            ));
            assert!(matches!(
                usb_stab.set_zero_adjustment(bad).await,
                Err(DigiDartError::InvalidParameter(_))
            ));
        }
        usb_stab.set_gain_adjustment(123).await.unwrap();
        usb_stab.set_gain_adjustment(-456).await.unwrap();
        usb_stab.set_gain_adjustment(0).await.unwrap();
        usb_stab.set_zero_adjustment(123).await.unwrap();
        usb_stab.set_zero_adjustment(-456).await.unwrap();
        usb_stab.set_zero_adjustment(0).await.unwrap();

        let [u0, u1, u2, u3, u4, u5]: [_; 6] = usb_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(u0.opcode, opcodes::SET_GAIN_ADJUSTMENT);
        assert_eq!(u0.payload, (-123_i32).to_be_bytes().to_vec());
        assert_eq!(u1.payload, 456_i32.to_be_bytes().to_vec());
        assert_eq!(u2.payload, 0_i32.to_be_bytes().to_vec());
        assert_eq!(u3.opcode, opcodes::SET_ZERO_ADJUSTMENT);
        assert_eq!(u3.payload, (-123_i32).to_be_bytes().to_vec());
        assert_eq!(u4.payload, 456_i32.to_be_bytes().to_vec());
        assert_eq!(u5.payload, 0_i32.to_be_bytes().to_vec());

        // RS-232 does NOT negate adjustment
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let ser_handle = ser.handle();
        for _ in 0..6_u8 {
            ser_handle.push_exchange_raw(0, 0, vec![]);
        }
        let dart_ser = DigiDart::from_transport(ser);
        let ser_stab = dart_ser.stabilizer();
        ser_stab.set_gain_adjustment(123).await.unwrap();
        ser_stab.set_gain_adjustment(-456).await.unwrap();
        ser_stab.set_gain_adjustment(0).await.unwrap();
        ser_stab.set_zero_adjustment(123).await.unwrap();
        ser_stab.set_zero_adjustment(-456).await.unwrap();
        ser_stab.set_zero_adjustment(0).await.unwrap();

        let [s0, s1, s2, s3, s4, s5]: [_; 6] = ser_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(s0.opcode, opcodes::SET_GAIN_ADJUSTMENT);
        assert_eq!(s0.payload, 123_i32.to_be_bytes().to_vec());
        assert_eq!(s1.payload, (-456_i32).to_be_bytes().to_vec());
        assert_eq!(s2.payload, 0_i32.to_be_bytes().to_vec());
        assert_eq!(s3.opcode, opcodes::SET_ZERO_ADJUSTMENT);
        assert_eq!(s3.payload, 123_i32.to_be_bytes().to_vec());
        assert_eq!(s4.payload, (-456_i32).to_be_bytes().to_vec());
        assert_eq!(s5.payload, 0_i32.to_be_bytes().to_vec());
    }

    #[tokio::test]
    async fn gain_stabilizer_controls_and_bounds() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // gain_enabled
        handle.push_exchange_raw(0, 0, vec![]); // set_gain_enabled(true)
        handle.push_exchange_raw(0, 0, vec![]); // set_gain_enabled(false)
        handle.push_exchange_raw(0, 0, vec![]); // init_gain
        handle.push_exchange_raw(0, 0, 1024_u32.to_be_bytes().to_vec()); // gain_peak
        handle.push_exchange_raw(0, 0, vec![]); // set_gain_peak
        handle.push_exchange_raw(0, 0, 64_u32.to_be_bytes().to_vec()); // gain_width
        handle.push_exchange_raw(0, 0, vec![]); // set_gain_width
        handle.push_exchange_raw(0, 0, 5000_u32.to_be_bytes().to_vec()); // gain_preset
        handle.push_exchange_raw(0, 0, vec![]); // set_gain_preset
        handle.push_exchange_raw(0, 0, (-123_i32).to_be_bytes().to_vec()); // gain_adjustment

        let dart = DigiDart::from_transport(mock);
        let stab = dart.stabilizer();
        assert!(stab.gain_enabled().await.unwrap());
        stab.set_gain_enabled(true).await.unwrap();
        stab.set_gain_enabled(false).await.unwrap();
        stab.init_gain().await.unwrap();
        assert_eq!(stab.gain_peak().await.unwrap(), 1024);
        assert!(matches!(
            stab.set_gain_peak(0x8000).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        stab.set_gain_peak(0x7FFF).await.unwrap();
        assert_eq!(stab.gain_width().await.unwrap(), 64);
        assert!(matches!(
            stab.set_gain_width(0x8001).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        stab.set_gain_width(0x8000).await.unwrap();
        assert_eq!(stab.gain_preset().await.unwrap(), 5000);
        assert!(matches!(
            stab.set_gain_preset(i32::MAX as u32 + 1).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        stab.set_gain_preset(i32::MAX as u32).await.unwrap();
        assert_eq!(stab.gain_adjustment().await.unwrap(), -123_i32);

        let opcodes_recorded: Vec<u16> = handle
            .recorded_exchanges()
            .into_iter()
            .map(|rec| rec.opcode)
            .collect();
        assert_eq!(
            opcodes_recorded,
            [
                opcodes::SHOW_GAIN_STABILIZATION,
                opcodes::ENABLE_GAIN_STABILIZATION,
                opcodes::DISABLE_GAIN_STABILIZATION,
                opcodes::INITIALIZE_GAIN_STABILIZATION,
                opcodes::SHOW_GAIN_CHANNEL,
                opcodes::SET_GAIN_CHANNEL,
                opcodes::SHOW_GAIN_WIDTH,
                opcodes::SET_GAIN_WIDTH,
                opcodes::SHOW_GAIN_PRESET,
                opcodes::SET_GAIN_PRESET,
                opcodes::SHOW_GAIN_ADJUSTMENT,
            ]
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn stabilizer_types_serde_round_trip() {
        for mode in [DetectorMode::Ge, DetectorMode::NaI] {
            assert_eq!(
                serde_json::from_str::<DetectorMode>(&serde_json::to_string(&mode).unwrap())
                    .unwrap(),
                mode
            );
        }
        let align = PeakAlignment {
            auto: true,
            value: 4,
        };
        assert_eq!(
            serde_json::from_str::<PeakAlignment>(&serde_json::to_string(&align).unwrap()).unwrap(),
            align
        );
    }

    #[tokio::test]
    async fn zero_stabilizer_controls_and_bounds() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 0_u32.to_be_bytes().to_vec()); // zero_enabled
        handle.push_exchange_raw(0, 0, vec![]); // set_zero_enabled(true)
        handle.push_exchange_raw(0, 0, vec![]); // set_zero_enabled(false)
        handle.push_exchange_raw(0, 0, vec![]); // init_zero
        handle.push_exchange_raw(0, 0, 128_u32.to_be_bytes().to_vec()); // zero_channel
        handle.push_exchange_raw(0, 0, vec![]); // set_zero_channel
        handle.push_exchange_raw(0, 0, 32_u32.to_be_bytes().to_vec()); // zero_width
        handle.push_exchange_raw(0, 0, vec![]); // set_zero_width
        handle.push_exchange_raw(0, 0, 6000_u32.to_be_bytes().to_vec()); // zero_preset
        handle.push_exchange_raw(0, 0, vec![]); // set_zero_preset
        handle.push_exchange_raw(0, 0, (-456_i32).to_be_bytes().to_vec()); // zero_adjustment

        let dart = DigiDart::from_transport(mock);
        let stab = dart.stabilizer();
        assert!(!stab.zero_enabled().await.unwrap());
        stab.set_zero_enabled(true).await.unwrap();
        stab.set_zero_enabled(false).await.unwrap();
        stab.init_zero().await.unwrap();
        assert_eq!(stab.zero_channel().await.unwrap(), 128);
        assert!(matches!(
            stab.set_zero_channel(0x8000).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        stab.set_zero_channel(0x7FFF).await.unwrap();
        assert_eq!(stab.zero_width().await.unwrap(), 32);
        assert!(matches!(
            stab.set_zero_width(0x8001).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        stab.set_zero_width(0x8000).await.unwrap();
        assert_eq!(stab.zero_preset().await.unwrap(), 6000);
        assert!(matches!(
            stab.set_zero_preset(i32::MAX as u32 + 1).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        stab.set_zero_preset(i32::MAX as u32).await.unwrap();
        assert_eq!(stab.zero_adjustment().await.unwrap(), -456_i32);

        let opcodes_recorded: Vec<u16> = handle
            .recorded_exchanges()
            .into_iter()
            .map(|rec| rec.opcode)
            .collect();
        assert_eq!(
            opcodes_recorded,
            [
                opcodes::SHOW_ZERO_STABILIZATION,
                opcodes::ENABLE_ZERO_STABILIZATION,
                opcodes::DISABLE_ZERO_STABILIZATION,
                opcodes::INITIALIZE_ZERO_STABILIZATION,
                opcodes::SHOW_ZERO_CHANNEL,
                opcodes::SET_ZERO_CHANNEL,
                opcodes::SHOW_ZERO_WIDTH,
                opcodes::SET_ZERO_WIDTH,
                opcodes::SHOW_ZERO_PRESET,
                opcodes::SET_ZERO_PRESET,
                opcodes::SHOW_ZERO_ADJUSTMENT,
            ]
        );
    }
}

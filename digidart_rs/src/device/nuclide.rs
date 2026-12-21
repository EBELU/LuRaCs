//! Nuclide report configuration, activity/rate readouts, and sample identification strings.
//!
//! Encodes nuclide index bounds, wire argument ordering, and USB vs. RS-232 string lengths
//! for ORTEC `digiDART` and `digiDART-LF` instruments.

use crate::device::presets::RoiBounds;
use crate::device::{DigiDart, short_string_len, std_string_len, validate_channel_span};
use crate::error::{CommandOutcome, DigiDartError};
use crate::protocol::{opcodes, scaling};
use crate::transport::{RetryPolicy, Transport};

/// Nuclide rate and activity readout returned by `SHOW_NUCLIDE` (`0x00C9`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct NuclideReading {
    /// Calculated activity (`f32_be`, second word).
    pub activity: f32,
    /// Count rate (`f32_be`, first word).
    pub rate: f32,
}

/// Borrowed handle exposing nuclide report entries, ROIs, units, descriptions, and sample ID.
#[derive(Debug)]
pub struct NuclideReportControl<'client, T: Transport> {
    pub(crate) digi: &'client DigiDart<T>,
}

impl<T: Transport> NuclideReportControl<'_, T> {
    /// Clears all nuclide report entries (`CLEAR_NUCLIDE_ALL`, `0x00D0`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn clear_all_nuclides(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::CLEAR_NUCLIDE_ALL, RetryPolicy::WriteOnly)
            .await
    }

    /// Clears a single nuclide report entry (`CLEAR_NUCLIDE`, `0x00CA`, index `0..=9`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `index > 9`, or transport, protocol, or
    /// firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn clear_nuclide(&self, index: u8) -> Result<CommandOutcome, DigiDartError> {
        let idx = validate_nuclide_index(index)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::CLEAR_NUCLIDE, idx, RetryPolicy::WriteOnly)
            .await
    }

    /// Queries a nuclide rate and activity readout (`SHOW_NUCLIDE`, `0x00C9`, index `0..=9`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `index > 9`, or transport, protocol, or
    /// firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn nuclide(&self, index: u8) -> Result<NuclideReading, DigiDartError> {
        let idx = validate_nuclide_index(index)?;
        let (rate, activity) = self
            .digi
            .lock_protocol()
            .await
            .query_2f32_with_arg(opcodes::SHOW_NUCLIDE, idx)
            .await?;
        Ok(NuclideReading { activity, rate })
    }

    /// Queries a nuclide coefficient (`SHOW_NUCLIDE_COEFFICIENT`, `0x00CF`, index `0..=9`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `index > 9`, or transport, protocol, or
    /// firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn nuclide_coefficient(&self, index: u8) -> Result<f32, DigiDartError> {
        let idx = validate_nuclide_index(index)?;
        self.digi
            .lock_protocol()
            .await
            .query_f32_with_arg(opcodes::SHOW_NUCLIDE_COEFFICIENT, idx)
            .await
    }

    /// Queries a nuclide description string (`SHOW_NUCLIDE_DESCRIPTION`, `0x00CE`, index `0..=9`).
    ///
    /// Uses a 128-byte response payload on USB and a 20-byte payload on RS-232.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `index > 9`, or transport, protocol, or
    /// firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn nuclide_description(&self, index: u8) -> Result<String, DigiDartError> {
        let idx = validate_nuclide_index(index)?;
        let max_len = short_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string_with_arg(opcodes::SHOW_NUCLIDE_DESCRIPTION, idx, max_len)
            .await
    }

    /// Queries the nuclide report units string (`SHOW_NUCLIDE_UNITS`, `0x00CC`).
    ///
    /// Uses a 128-byte response payload on USB and a 32-byte payload on RS-232.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn nuclide_units(&self) -> Result<String, DigiDartError> {
        let max_len = std_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string(opcodes::SHOW_NUCLIDE_UNITS, max_len)
            .await
    }

    /// Queries the ROI assigned to a nuclide (`SHOW_ROI_NUCLIDE`, `0x00C8`, index `0..=9`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `index > 9`, or transport, protocol, or
    /// firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn roi_nuclide(&self, index: u8) -> Result<RoiBounds, DigiDartError> {
        let idx = validate_nuclide_index(index)?;
        let (start, length) = self
            .digi
            .lock_protocol()
            .await
            .query_2u32_with_arg(opcodes::SHOW_ROI_NUCLIDE, idx)
            .await?;
        Ok(RoiBounds { length, start })
    }

    /// Queries the sample identification string (`SHOW_ID`, `0x00C4`).
    ///
    /// Uses a 128-byte response payload on USB and a 32-byte payload on RS-232.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn sample_id(&self) -> Result<String, DigiDartError> {
        let max_len = std_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string(opcodes::SHOW_ID, max_len)
            .await
    }

    /// Sets a nuclide coefficient (`SET_NUCLIDE_COEFFICIENT`, `0x00C6`, index `0..=9`).
    ///
    /// Wire argument order is `(coefficient_f32_be, index_u32_be)`.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `coefficient` is non-finite or `index > 9`,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_nuclide_coefficient(
        &self,
        index: u8,
        coefficient: f32,
    ) -> Result<CommandOutcome, DigiDartError> {
        let idx = validate_nuclide_index(index)?;
        if !coefficient.is_finite() {
            return Err(DigiDartError::InvalidParameter(format!(
                "nuclide coefficient must be finite (got {coefficient})"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_f32_u32(
                opcodes::SET_NUCLIDE_COEFFICIENT,
                coefficient,
                idx,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets a nuclide description string (`SET_NUCLIDE_DESCRIPTION`, `0x00CD`, index `0..=9`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `index > 9` or `description` contains an
    /// embedded NUL byte, or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_nuclide_description(
        &self,
        index: u8,
        description: &str,
    ) -> Result<CommandOutcome, DigiDartError> {
        let idx = validate_nuclide_index(index)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_u32_string(
                opcodes::SET_NUCLIDE_DESCRIPTION,
                idx,
                description,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the nuclide report units string (`SET_NUCLIDE_UNITS`, `0x00CB`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `units` contains an embedded NUL byte, or
    /// transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_nuclide_units(&self, units: &str) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_string(opcodes::SET_NUCLIDE_UNITS, units, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the ROI assigned to a nuclide (`SET_ROI_NUCLIDE`, `0x00C7`, index `0..=9`).
    ///
    /// Wire argument order is `(start_u32_be, length_u32_be, index_u32_be)`.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `(start, length)` exceeds the 32K range or
    /// `index > 9`, or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_roi_nuclide(
        &self,
        index: u8,
        start: u32,
        length: u32,
    ) -> Result<CommandOutcome, DigiDartError> {
        let idx = validate_nuclide_index(index)?;
        validate_channel_span("nuclide ROI", start, length)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_3u32(
                opcodes::SET_ROI_NUCLIDE,
                start,
                length,
                idx,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the sample identification string (`SET_ID`, `0x00C5`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `id` contains an embedded NUL byte, or
    /// transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_sample_id(&self, id: &str) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_string(opcodes::SET_ID, id, RetryPolicy::WriteOnly)
            .await
    }
}

fn validate_nuclide_index(index: u8) -> Result<u32, DigiDartError> {
    if !scaling::validate_minmax(26, f64::from(index)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "nuclide index {index} out of bounds (expected 0..=9)"
        )));
    }
    Ok(u32::from(index))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::mock::{MockTransport, RecordedExchange};
    use crate::transport::{DigiDartModel, TransportKind};

    fn exchange_at(log: &[RecordedExchange], idx: usize) -> &RecordedExchange {
        log.get(idx).expect("missing recorded exchange")
    }

    #[cfg(feature = "serde")]
    #[test]
    fn nuclide_reading_serde_round_trip() {
        let reading = NuclideReading {
            activity: 42.5,
            rate: 1.75,
        };
        assert_eq!(
            serde_json::from_str::<NuclideReading>(&serde_json::to_string(&reading).unwrap())
                .unwrap(),
            reading
        );
    }

    #[tokio::test]
    async fn nuclide_report_serial_string_lengths() {
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let sh = ser.handle();
        sh.push_exchange_raw(0, 0, padded_cstr("Bq", 32)); // SHOW_NUCLIDE_UNITS = 32 B
        sh.push_exchange_raw(0, 0, padded_cstr("K-40", 20)); // SHOW_NUCLIDE_DESC = 20 B
        sh.push_exchange_raw(0, 0, padded_cstr("SER-ID", 32)); // SHOW_ID = 32 B

        let dart = DigiDart::from_transport(ser);
        let report = dart.nuclide_report();
        assert_eq!(report.nuclide_units().await.unwrap(), "Bq");
        assert_eq!(report.nuclide_description(0).await.unwrap(), "K-40");
        assert_eq!(report.sample_id().await.unwrap(), "SER-ID");

        let log = sh.recorded_exchanges();
        assert_eq!(log.len(), 3);
        assert_eq!(exchange_at(&log, 0).expected_rx_payload_len, 32);
        assert_eq!(exchange_at(&log, 1).expected_rx_payload_len, 20);
        assert_eq!(exchange_at(&log, 2).expected_rx_payload_len, 32);
    }

    #[tokio::test]
    async fn nuclide_report_usb_coefficients_and_units() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let uh = usb.handle();
        uh.push_exchange_raw(0, 0, 1.5_f32.to_be_bytes().to_vec()); // nuclide_coefficient
        uh.push_exchange_raw(0, 0, vec![]); // set_nuclide_coefficient
        uh.push_exchange_raw(0, 0, padded_cstr("Bq/kg", 128)); // nuclide_units
        uh.push_exchange_raw(0, 0, vec![]); // set_nuclide_units

        let dart = DigiDart::from_transport(usb);
        let report = dart.nuclide_report();

        assert!(matches!(
            report.nuclide_coefficient(10).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!((report.nuclide_coefficient(9).await.unwrap() - 1.5_f32).abs() < 1e-6_f32);
        assert!(matches!(
            report.set_nuclide_coefficient(10, 2.0).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            report.set_nuclide_coefficient(0, f32::NAN).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        report.set_nuclide_coefficient(3, 2.25).await.unwrap();

        assert_eq!(report.nuclide_units().await.unwrap(), "Bq/kg");
        assert!(matches!(
            report.set_nuclide_units("u\0Ci").await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        report.set_nuclide_units("uCi").await.unwrap();

        let log = uh.recorded_exchanges();
        assert_eq!(log.len(), 4);
        assert_eq!(
            exchange_at(&log, 0).opcode,
            opcodes::SHOW_NUCLIDE_COEFFICIENT
        );
        assert_eq!(exchange_at(&log, 0).payload, 9_u32.to_be_bytes().to_vec());
        // SET_NUCLIDE_COEFFICIENT: float FIRST, index SECOND!
        let mut expected_coef = 2.25_f32.to_be_bytes().to_vec();
        expected_coef.extend_from_slice(&3_u32.to_be_bytes());
        assert_eq!(
            exchange_at(&log, 1).opcode,
            opcodes::SET_NUCLIDE_COEFFICIENT
        );
        assert_eq!(exchange_at(&log, 1).payload, expected_coef);
        assert_eq!(exchange_at(&log, 2).opcode, opcodes::SHOW_NUCLIDE_UNITS);
        assert_eq!(exchange_at(&log, 2).expected_rx_payload_len, 128);
        assert_eq!(exchange_at(&log, 3).opcode, opcodes::SET_NUCLIDE_UNITS);
        assert_eq!(exchange_at(&log, 3).payload, b"uCi\0".to_vec());
    }

    #[tokio::test]
    async fn nuclide_report_usb_descriptions_and_rois() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let uh = usb.handle();
        uh.push_exchange_raw(0, 0, padded_cstr("Cs-137", 128)); // nuclide_description
        uh.push_exchange_raw(0, 0, vec![]); // set_nuclide_description
        uh.push_exchange_raw(
            0,
            0,
            [500_u32, 40]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        ); // roi_nuclide
        uh.push_exchange_raw(0, 0, vec![]); // set_roi_nuclide

        let dart = DigiDart::from_transport(usb);
        let report = dart.nuclide_report();

        assert!(matches!(
            report.nuclide_description(10).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert_eq!(report.nuclide_description(2).await.unwrap(), "Cs-137");
        assert!(matches!(
            report.set_nuclide_description(10, "Co-60").await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            report.set_nuclide_description(1, "bad\0desc").await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        report.set_nuclide_description(4, "Co-60").await.unwrap();

        assert!(matches!(
            report.roi_nuclide(10).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert_eq!(
            report.roi_nuclide(4).await.unwrap(),
            RoiBounds {
                start: 500,
                length: 40
            }
        );
        assert!(matches!(
            report.set_roi_nuclide(10, 10, 20).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            report.set_roi_nuclide(0, 0x8000, 0).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            report.set_roi_nuclide(0, 0x7FF8, 10).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        report.set_roi_nuclide(4, 1000, 50).await.unwrap();

        let log = uh.recorded_exchanges();
        assert_eq!(log.len(), 4);
        assert_eq!(
            exchange_at(&log, 0).opcode,
            opcodes::SHOW_NUCLIDE_DESCRIPTION
        );
        assert_eq!(exchange_at(&log, 0).expected_rx_payload_len, 128);
        let mut expected_desc = 4_u32.to_be_bytes().to_vec();
        expected_desc.extend_from_slice(b"Co-60\0");
        assert_eq!(
            exchange_at(&log, 1).opcode,
            opcodes::SET_NUCLIDE_DESCRIPTION
        );
        assert_eq!(exchange_at(&log, 1).payload, expected_desc);
        assert_eq!(exchange_at(&log, 2).opcode, opcodes::SHOW_ROI_NUCLIDE);
        assert_eq!(exchange_at(&log, 2).payload, 4_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&log, 3).opcode, opcodes::SET_ROI_NUCLIDE);
        assert_eq!(
            exchange_at(&log, 3).payload,
            [1000_u32, 50, 4]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn nuclide_report_usb_readout_clear_and_sample_id() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let uh = usb.handle();
        uh.push_exchange_raw(
            0,
            0,
            [12.5_f32, 340.25]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        ); // nuclide
        uh.push_exchange_raw(0, 0, vec![]); // clear_nuclide
        uh.push_exchange_raw(0, 0, vec![]); // clear_all_nuclides
        uh.push_exchange_raw(0, 0, padded_cstr("SAMPLE-42", 128)); // sample_id
        uh.push_exchange_raw(0, 0, vec![]); // set_sample_id

        let dart = DigiDart::from_transport(usb);
        let report = dart.nuclide_report();

        assert!(matches!(
            report.nuclide(10).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert_eq!(
            report.nuclide(4).await.unwrap(),
            NuclideReading {
                activity: 340.25,
                rate: 12.5,
            }
        );
        assert!(matches!(
            report.clear_nuclide(10).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        report.clear_nuclide(4).await.unwrap();
        report.clear_all_nuclides().await.unwrap();

        assert_eq!(report.sample_id().await.unwrap(), "SAMPLE-42");
        assert!(matches!(
            report.set_sample_id("A\0B").await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        // Wire-protocol vector for SET_ID("ABC")
        report.set_sample_id("ABC").await.unwrap();

        let log = uh.recorded_exchanges();
        assert_eq!(log.len(), 5);
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::SHOW_NUCLIDE);
        assert_eq!(exchange_at(&log, 0).payload, 4_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&log, 1).opcode, opcodes::CLEAR_NUCLIDE);
        assert_eq!(exchange_at(&log, 1).payload, 4_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&log, 2).opcode, opcodes::CLEAR_NUCLIDE_ALL);
        assert_eq!(exchange_at(&log, 3).opcode, opcodes::SHOW_ID);
        assert_eq!(exchange_at(&log, 3).expected_rx_payload_len, 128);
        assert_eq!(exchange_at(&log, 4).opcode, opcodes::SET_ID);
        assert_eq!(exchange_at(&log, 4).payload, b"ABC\0".to_vec());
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

//! Stored spectrum inventory, recall, clearing, directory, and raw block reads.
//!
//! Encodes stored-spectrum bounds, raw block cache invalidation, and USB vs. RS-232
//! string-length differences for ORTEC `digiDART` and `digiDART-LF` instruments.

use crate::device::{DigiDart, require_usb, short_string_len};
use crate::error::{CommandOutcome, DigiDartError};
use crate::protocol::{opcodes, scaling};
use crate::transport::{RetryPolicy, Transport};

/// Borrowed handle exposing stored-spectrum management controls.
#[derive(Debug)]
pub struct StoredSpectraControl<'client, T: Transport> {
    pub(crate) digi: &'client DigiDart<T>,
}

impl<T: Transport> StoredSpectraControl<'_, T> {
    /// Unsupported on `digiDART` / `digiDART-LF` (no per-index `CLEAR_SPECTRUM` opcode exists).
    ///
    /// Neither USB nor RS-232 firmware defines a per-index `CLEAR_SPECTRUM` command;
    /// only [`Self::clear_all`] (`CLEAR_SPECTRUM_ALL`, `0x00DD`) exists.
    ///
    /// # Errors
    /// Always returns [`DigiDartError::UnsupportedModel`].
    #[tracing::instrument(skip(self, _index))]
    pub async fn clear(&self, _index: u32) -> Result<CommandOutcome, DigiDartError> {
        Err(DigiDartError::UnsupportedModel(
            "per-index CLEAR_SPECTRUM is not supported on digiDART/digiDART-LF (no firmware opcode exists; use clear_all instead)".into(),
        ))
    }

    /// Clears all stored spectra (`CLEAR_SPECTRUM_ALL`, `0x00DD`).
    ///
    /// Unconditionally invalidates the local `SHOW_SPECTRUM_RAW` block cache even if the
    /// wire exchange returns an error.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn clear_all(&self) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let res = proto
            .cmd_0(opcodes::CLEAR_SPECTRUM_ALL, RetryPolicy::WriteOnly)
            .await;
        proto.clear_sample_block_cache();
        res
    }

    /// Queries the number of stored spectra (`SHOW_SPECTRUM_COUNT`, `0x00DC`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn count(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_SPECTRUM_COUNT)
            .await
    }

    /// Queries a stored-spectrum directory entry (USB only, `SHOW_SPECTRUM_DIR`, `0x0125`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on RS-232, [`DigiDartError::InvalidParameter`]
    /// if `index > 65_535`, or transport, protocol, or firmware errors on USB.
    #[tracing::instrument(skip(self))]
    pub async fn directory(&self, index: u32) -> Result<String, DigiDartError> {
        require_usb(self.digi.transport_kind(), "SHOW_SPECTRUM_DIR (0x0125)")?;
        validate_spectrum_index(index)?;
        self.digi
            .lock_protocol()
            .await
            .query_string_with_arg(
                opcodes::SHOW_SPECTRUM_DIR,
                index,
                opcodes::STRING_LEN_STD_USB,
            )
            .await
    }

    /// Reads up to 64 raw bytes from the block-cached `SHOW_SPECTRUM_RAW` buffer (USB only, `0x0126`).
    ///
    /// Delegates directly to [`crate::AmplifierControl::read_spectrum_raw`].
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on RS-232, [`DigiDartError::InvalidParameter`]
    /// if `byte_offset >= 4096` or `block_idx << 10` overflows `u32`, or transport, protocol, or
    /// firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn raw_entry(
        &self,
        block_idx: u32,
        byte_offset: u16,
    ) -> Result<Vec<u8>, DigiDartError> {
        self.digi
            .amplifier()
            .read_spectrum_raw(block_idx, byte_offset)
            .await
    }

    /// Recalls a stored spectrum into live memory (`MOVE`, `0x0020`, index `0..=65_535`).
    ///
    /// Unconditionally invalidates the local `SHOW_SPECTRUM_RAW` block cache even if the
    /// wire exchange returns an error.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `index > 65_535`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn recall(&self, index: u32) -> Result<CommandOutcome, DigiDartError> {
        validate_spectrum_index(index)?;
        let mut proto = self.digi.lock_protocol().await;
        let res = proto
            .cmd_u32(opcodes::MOVE, index, RetryPolicy::WriteOnly)
            .await;
        proto.clear_sample_block_cache();
        res
    }

    /// Queries a stored spectrum ID string (`SHOW_SPECTRUM_ID`, `0x00FB`, index `0..=65_535`).
    ///
    /// Uses a 128-byte response payload on USB and a 20-byte payload on RS-232.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `index > 65_535`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn spectrum_id(&self, index: u32) -> Result<String, DigiDartError> {
        validate_spectrum_index(index)?;
        let max_len = short_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string_with_arg(opcodes::SHOW_SPECTRUM_ID, index, max_len)
            .await
    }

    /// Saves the live spectrum to internal flash storage (`WRITE_SPECTRUM`, `0x00DF`).
    ///
    /// Unconditionally invalidates the local `SHOW_SPECTRUM_RAW` block cache even if the
    /// wire exchange returns an error.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn store_live(&self) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let res = proto
            .cmd_0(opcodes::WRITE_SPECTRUM, RetryPolicy::WriteOnly)
            .await;
        proto.clear_sample_block_cache();
        res
    }
}

fn validate_spectrum_index(index: u32) -> Result<(), DigiDartError> {
    if !scaling::validate_minmax(12, f64::from(index)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "spectrum index {index} out of bounds (expected 0..=65535)"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::mock::MockTransport;
    use crate::transport::{DigiDartModel, TransportKind};

    fn padded_cstr(text: &str, len: usize) -> Vec<u8> {
        assert!(text.len() <= len);
        let mut buf = text.as_bytes().to_vec();
        buf.resize(len, 0_u8);
        buf
    }

    #[tokio::test]
    async fn stored_spectra_invalidate_cache_on_transport_errors() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let uh = usb.handle();
        uh.push_exchange_err(DigiDartError::Timeout);
        uh.push_exchange_err(DigiDartError::Timeout);
        uh.push_exchange_err(DigiDartError::Timeout);

        let dart = DigiDart::from_transport(usb);
        let st = dart.stored_spectra();

        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0x11; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert_eq!(st.store_live().await, Err(DigiDartError::Timeout));
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0x22; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert_eq!(st.recall(1).await, Err(DigiDartError::Timeout));
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0x33; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert_eq!(st.clear_all().await, Err(DigiDartError::Timeout));
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());
    }

    #[tokio::test]
    async fn stored_spectra_serial_lengths_and_usb_only_errors() {
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let sh = ser.handle();
        sh.push_exchange_raw(0, 0, padded_cstr("SHORT_ID", 20)); // RS-232 is 20 B

        let dart = DigiDart::from_transport(ser);
        let st = dart.stored_spectra();
        assert_eq!(st.spectrum_id(0).await.unwrap(), "SHORT_ID");
        assert!(matches!(
            st.directory(0).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        assert!(matches!(
            st.raw_entry(0, 0).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        assert!(matches!(
            st.clear(0).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));

        let [first]: [_; 1] = sh.recorded_exchanges().try_into().unwrap();
        assert_eq!(first.opcode, opcodes::SHOW_SPECTRUM_ID);
        assert_eq!(first.expected_rx_payload_len, 20);
    }

    #[tokio::test]
    async fn stored_spectra_usb_operations_and_cache_invalidation() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let uh = usb.handle();
        uh.push_exchange_raw(0, 0, 5_u32.to_be_bytes().to_vec()); // count
        uh.push_exchange_raw(0, 0, padded_cstr("SPEC_01", 128)); // spectrum_id (128 B USB)
        uh.push_exchange_raw(0, 0, vec![]); // store_live
        uh.push_exchange_raw(0, 0, vec![]); // recall
        uh.push_exchange_raw(0, 0, vec![]); // clear_all
        uh.push_exchange_raw(0, 0, padded_cstr("DIR_ENTRY", 128)); // directory (128 B USB)
        let mut raw_block = vec![0_u8, 0_u8, 0xDE, 0xAD, 0xBE, 0xEF];
        raw_block.resize(2 + opcodes::RAW_SPECTRUM_BLOCK_BYTES, 0_u8);
        uh.push_exchange_raw(0, 0, raw_block); // raw_entry block 0

        let dart = DigiDart::from_transport(usb);
        let st = dart.stored_spectra();

        assert_eq!(st.count().await.unwrap(), 5);
        assert!(matches!(
            st.spectrum_id(0x0001_0000).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert_eq!(st.spectrum_id(2).await.unwrap(), "SPEC_01");
        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0x99; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        st.store_live().await.unwrap();
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        // Populate raw block cache, then verify recall() invalidates it
        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xAA; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert!(matches!(
            st.recall(0x0001_0000).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        st.recall(2).await.unwrap();
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        // Per-index clear has no firmware opcode on USB or RS-232
        assert!(matches!(
            st.clear(2).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xBB; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        st.clear_all().await.unwrap();
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        assert!(matches!(
            st.directory(0x0001_0000).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert_eq!(st.directory(1).await.unwrap(), "DIR_ENTRY");

        let raw = st.raw_entry(0, 0).await.unwrap();
        assert_eq!(raw.len(), 64);
        assert_eq!(raw.first_chunk::<4>(), Some(&[0xDE, 0xAD, 0xBE, 0xEF]));
        // Second call inside cached block triggers zero extra wire traffic
        let raw_cached = st.raw_entry(0, 2).await.unwrap();
        assert_eq!(raw_cached.first_chunk::<2>(), Some(&[0xBE, 0xEF]));

        let [ex0, ex1, ex2, ex3, ex4, ex5, ex6]: [_; 7] =
            uh.recorded_exchanges().try_into().unwrap();
        assert_eq!(ex0.opcode, opcodes::SHOW_SPECTRUM_COUNT);
        assert_eq!(ex1.opcode, opcodes::SHOW_SPECTRUM_ID);
        assert_eq!(ex1.payload, 2_u32.to_be_bytes().to_vec());
        assert_eq!(ex1.expected_rx_payload_len, 128);
        assert_eq!(ex2.opcode, opcodes::WRITE_SPECTRUM);
        assert_eq!(ex2.retry, RetryPolicy::WriteOnly);
        assert_eq!(ex3.opcode, opcodes::MOVE);
        assert_eq!(ex3.payload, 2_u32.to_be_bytes().to_vec());
        assert_eq!(ex3.retry, RetryPolicy::WriteOnly);
        assert_eq!(ex4.opcode, opcodes::CLEAR_SPECTRUM_ALL);
        assert_eq!(ex4.retry, RetryPolicy::WriteOnly);
        assert_eq!(ex5.opcode, opcodes::SHOW_SPECTRUM_DIR);
        assert_eq!(ex5.payload, 1_u32.to_be_bytes().to_vec());
        assert_eq!(ex5.expected_rx_payload_len, 128);
        assert_eq!(ex6.opcode, opcodes::SHOW_SPECTRUM_RAW);
    }
}

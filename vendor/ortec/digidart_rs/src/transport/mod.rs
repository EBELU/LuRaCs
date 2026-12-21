//! Transport trait, wire framing codecs, and transport implementations.
//!
//! This module abstracts the two physical digiDART transports (`USB` bulk and `RS-232` serial)
//! behind [`Transport`], keeping packet framing, spectrum read chunking, and transport-native
//! serial descriptor lookup decoupled from the typed protocol layer.

pub mod mock;
#[cfg(feature = "serial")]
pub mod serial;
#[cfg(feature = "usb")]
pub mod usb;

#[cfg(feature = "serial")]
pub use serial::{SerialConfig, SerialTransport};
#[cfg(feature = "usb")]
pub use usb::{DIGIDART_LF_PID, DIGIDART_PID, ORTEC_VID, UsbConfig, UsbDeviceInfo, UsbTransport};

use std::pin::Pin;

use crate::error::{CommandOutcome, DigiDartError, classify_status};

/// Physical transport kind used to communicate with a digiDART instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TransportKind {
    /// RS-232 serial transport (`38400` baud, 8N1, binary mode).
    Serial,
    /// USB Bulk IN/OUT transport (`VID 0x0A2D`, full-speed endpoints).
    Usb,
}

/// Hardware model variant determining capability masks and conversion-gain lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum DigiDartModel {
    /// Classic ORTEC digiDART (`USB PID 0x0005`, or RS-232 default).
    DigiDart,
    /// ORTEC digiDART-LF (`USB PID 0x0021`, or explicit serial config override).
    DigiDartLf,
}

/// Retry safety policy attached to each wire exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum RetryPolicy {
    /// Safe to retry the full exchange on transport failure (read-only queries, local no-ops).
    Idempotent,
    /// Never retry automatically (destructive, flash/EEPROM, or maintenance commands).
    Never,
    /// Retry only if failure occurred before request bytes left the host; never resend after TX.
    WriteOnly,
}

/// Raw firmware response frame returned by [`Transport::exchange`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RawResponse {
    /// First response byte: firmware macro status/error code (`0`, `1`, `3`, `4`, `129..=131`).
    pub macro_code: u8,
    /// Second response byte: firmware warning bitmask or micro error code.
    pub micro_code: u8,
    /// Remaining payload bytes after the 2-byte `(macro_code, micro_code)` header.
    pub payload: Vec<u8>,
}

/// Decoded spectrum channel words paired with the optional merged [`CommandOutcome`] across chunks.
///
/// Compressed-only USB reads (`[0x00, 0x01]`) carry no status header and yield `None`, allowing
/// callers to preserve the prior `last_warnings` state.
pub type ChannelRead = (Vec<u32>, Option<CommandOutcome>);

#[cfg(any(feature = "usb", feature = "serial"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferStage {
    Read,
    Write,
}

#[cfg(any(feature = "usb", feature = "serial"))]
#[derive(Debug)]
pub(crate) struct TransferFailure {
    pub(crate) bytes_sent: bool,
    pub(crate) err: DigiDartError,
    pub(crate) retryable: bool,
}

/// Low-level async transport returning raw firmware status bytes and payload bytes.
pub trait Transport: Send + Sync {
    /// Sends a binary command `opcode` with big-endian encoded `payload`, reading
    /// `expected_rx_payload_len` payload bytes after the 2-byte status header.
    fn exchange(
        &mut self,
        opcode: u16,
        payload: &[u8],
        expected_rx_payload_len: usize,
        retry: RetryPolicy,
    ) -> Pin<Box<dyn Future<Output = Result<RawResponse, DigiDartError>> + Send + '_>>;

    /// Returns the underlying physical transport kind.
    fn kind(&self) -> TransportKind;

    /// Returns the hardware model variant associated with this connection.
    fn model(&self) -> DigiDartModel;

    /// Reads `count` raw 32-bit spectrum channel words starting at `start_channel`.
    ///
    /// Bit 31 (`0x8000_0000`) holds the ROI flag and bits `0..=30` (`0x7FFF_FFFF`) hold counts.
    fn read_channels(
        &mut self,
        start_channel: u32,
        count: u32,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u32>, DigiDartError>> + Send + '_>>;

    /// Reads `count` raw 32-bit spectrum channel words starting at `start_channel`, returning
    /// both the decoded words and the optional merged [`CommandOutcome`] (warnings and power-up
    /// alerts) across all underlying firmware chunks.
    ///
    /// The default implementation delegates to [`Self::read_channels`] with `None`.
    fn read_channels_with_outcome(
        &mut self,
        start_channel: u32,
        count: u32,
    ) -> Pin<Box<dyn Future<Output = Result<ChannelRead, DigiDartError>> + Send + '_>> {
        let fut = self.read_channels(start_channel, count);
        Box::pin(async move {
            let words = fut.await?;
            Ok((words, None))
        })
    }

    /// Returns a transport-native serial number (USB string descriptor on USB, `None` on RS-232).
    fn transport_serial_number(&self) -> Option<&str> {
        None
    }
}

impl<T: Transport + ?Sized> Transport for Box<T> {
    fn exchange(
        &mut self,
        opcode: u16,
        payload: &[u8],
        expected_rx_payload_len: usize,
        retry: RetryPolicy,
    ) -> Pin<Box<dyn Future<Output = Result<RawResponse, DigiDartError>> + Send + '_>> {
        (**self).exchange(opcode, payload, expected_rx_payload_len, retry)
    }

    fn kind(&self) -> TransportKind {
        (**self).kind()
    }

    fn model(&self) -> DigiDartModel {
        (**self).model()
    }

    fn read_channels(
        &mut self,
        start_channel: u32,
        count: u32,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u32>, DigiDartError>> + Send + '_>> {
        (**self).read_channels(start_channel, count)
    }

    fn read_channels_with_outcome(
        &mut self,
        start_channel: u32,
        count: u32,
    ) -> Pin<Box<dyn Future<Output = Result<ChannelRead, DigiDartError>> + Send + '_>> {
        (**self).read_channels_with_outcome(start_channel, count)
    }

    fn transport_serial_number(&self) -> Option<&str> {
        (**self).transport_serial_number()
    }
}

/// Returns whether a failed transfer attempt should be retried under `policy`.
#[cfg(any(feature = "usb", feature = "serial"))]
pub(crate) const fn should_retry(
    policy: RetryPolicy,
    stage: TransferStage,
    bytes_sent: bool,
    attempt: usize,
    max_attempts: usize,
) -> bool {
    if attempt.saturating_add(1) >= max_attempts {
        return false;
    }
    match policy {
        RetryPolicy::Idempotent => true,
        RetryPolicy::WriteOnly => matches!(stage, TransferStage::Write) && !bytes_sent,
        RetryPolicy::Never => false,
    }
}

/// Returns whether stale RX bytes must be drained before retrying after a failure.
#[cfg(any(feature = "usb", feature = "serial"))]
pub(crate) const fn needs_drain_before_retry(stage: TransferStage, bytes_sent: bool) -> bool {
    matches!(stage, TransferStage::Read) || bytes_sent
}

/// Validates and splits a framed exchange response into `(macro_code, micro_code, payload)`.
#[cfg(any(feature = "usb", feature = "serial"))]
pub(crate) fn parse_exchange_response(
    transport_label: &str,
    raw: &[u8],
    expected_rx_payload_len: usize,
) -> Result<RawResponse, DigiDartError> {
    let Some((&[macro_code, micro_code], payload)) = raw.split_first_chunk::<2>() else {
        return Err(DigiDartError::Protocol(format!(
            "{transport_label} response shorter than 2-byte status header: got {} bytes",
            raw.len()
        )));
    };
    let expected_total = expected_rx_payload_len.checked_add(2).ok_or_else(|| {
        DigiDartError::Protocol(format!(
            "{transport_label} expected response length overflow"
        ))
    })?;
    if raw.len() < expected_total {
        return Err(DigiDartError::Protocol(format!(
            "{transport_label} short read: expected {expected_total} bytes, got {}",
            raw.len()
        )));
    }
    if raw.len() > expected_total {
        return Err(DigiDartError::Protocol(format!(
            "{transport_label} unexpected trailing bytes: expected {expected_total} bytes, got {}",
            raw.len()
        )));
    }
    Ok(RawResponse {
        macro_code,
        micro_code,
        payload: payload.to_vec(),
    })
}

/// Encodes a USB Bulk OUT dialog frame using a 2-byte status header.
///
/// Header bytes are `[opcode_le: u16, expected_rx_total_len_le: u16]` where
/// `expected_rx_total_len = 2 + expected_rx_payload_len`. If the unpadded frame length
/// `(4 + payload.len())` is a multiple of 64 bytes, one trailing `0x00` byte is appended
/// to avoid USB full-speed zero-length packet ambiguity.
///
/// # Panics
/// Panics if `2 + expected_rx_payload_len` exceeds `u16::MAX`.
#[must_use]
pub fn encode_usb_frame(opcode: u16, payload: &[u8], expected_rx_payload_len: usize) -> Vec<u8> {
    assert!(
        expected_rx_payload_len
            .checked_add(2)
            .is_some_and(|total| u16::try_from(total).is_ok()),
        "USB expected_rx_len must fit in u16"
    );
    let total = expected_rx_payload_len.saturating_add(2);
    encode_usb_frame_raw_rx(opcode, payload, total)
}

/// Encodes a USB Bulk OUT frame with an explicit total expected response length.
///
/// Used by bulk spectrum reads (`0x00BB`) and `SHOW_SPECTRUM_RAW` (`0x0126`), whose
/// response begins with a 4-byte header (`expected_rx_total_len = 4 + count * 4`).
/// Appends one `0x00` byte whenever `(4 + payload.len()) % 64 == 0`.
///
/// # Panics
/// Panics if `expected_rx_total_len` exceeds `u16::MAX`.
#[must_use]
pub fn encode_usb_frame_raw_rx(
    opcode: u16,
    payload: &[u8],
    expected_rx_total_len: usize,
) -> Vec<u8> {
    assert!(
        u16::try_from(expected_rx_total_len).is_ok(),
        "USB expected_rx_len must fit in u16"
    );
    let rx_len = u16::try_from(expected_rx_total_len).unwrap_or(0);
    let tx_len = 4_usize.saturating_add(payload.len());
    let needs_pad = tx_len.trailing_zeros() >= 6;
    let mut frame = Vec::with_capacity(tx_len.saturating_add(usize::from(needs_pad)));
    frame.extend_from_slice(&opcode.to_le_bytes());
    frame.extend_from_slice(&rx_len.to_le_bytes());
    frame.extend_from_slice(payload);
    if needs_pad {
        frame.push(0x00);
    }
    frame
}

/// Decodes a USB bulk spectrum chunk (`[b0, b1, b2, b3, data...]`) into `count` words
/// along with its [`CommandOutcome`].
///
/// - When `raw[0..2] == [0x00, 0x01]`, decodes `count` little-endian `u16` compressed entries
///   for all indices `0..count`:
///   bit `0x8000` maps to ROI bit `0x8000_0000`, and bit `0x4000` sign/overflow-extends with
///   `0x7FFF_8000`. Compressed chunks are exempt from status classification and return `None`.
/// - Otherwise classifies `(raw[0], raw[1])` via [`classify_status`] and decodes `count`
///   little-endian `u32` words from `raw[4..]`, returning `Some(outcome)`.
///
/// # Errors
/// Returns [`DigiDartError::Protocol`] if `raw` is shorter than required, or
/// [`DigiDartError::Firmware`] if a non-compressed header reports a firmware error code.
pub fn decode_usb_spectrum_chunk_with_outcome(
    raw: &[u8],
    count: usize,
) -> Result<(Vec<u32>, Option<CommandOutcome>), DigiDartError> {
    let Some((&[b0, b1, _, _], rest)) = raw.split_first_chunk::<4>() else {
        return Err(DigiDartError::Protocol(format!(
            "USB spectrum response header too short: expected at least 4 bytes, got {}",
            raw.len()
        )));
    };

    if b0 == 0x00 && b1 == 0x01 {
        let needed = count
            .checked_mul(2)
            .and_then(|num| num.checked_add(4))
            .ok_or_else(|| DigiDartError::Protocol("USB spectrum channel count overflow".into()))?;
        let Some(slice) = rest.get(..needed.saturating_sub(4)) else {
            return Err(DigiDartError::Protocol(format!(
                "USB compressed spectrum chunk too short: expected at least {needed} bytes, got {}",
                raw.len()
            )));
        };
        let words = slice
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&chunk| {
                let mut val = u32::from(u16::from_le_bytes(chunk));
                if (val & 0x8000) != 0 {
                    val = (val & 0x7FFF) | 0x8000_0000;
                }
                if (val & 0x4000) != 0 {
                    val |= 0x7FFF_8000;
                }
                val
            })
            .collect();
        return Ok((words, None));
    }

    let outcome = classify_status(b0, b1)?;
    let needed = count
        .checked_mul(4)
        .and_then(|num| num.checked_add(4))
        .ok_or_else(|| DigiDartError::Protocol("USB spectrum channel count overflow".into()))?;
    let Some(slice) = rest.get(..needed.saturating_sub(4)) else {
        return Err(DigiDartError::Protocol(format!(
            "USB uncompressed spectrum chunk too short: expected at least {needed} bytes, got {}",
            raw.len()
        )));
    };
    let words = slice
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect();
    Ok((words, Some(outcome)))
}

/// Decodes a USB bulk spectrum chunk (`[b0, b1, b2, b3, data...]`) into `count` words.
///
/// See [`decode_usb_spectrum_chunk_with_outcome`] for full header and compression rules.
///
/// # Errors
/// Returns [`DigiDartError::Protocol`] if `raw` is shorter than required, or
/// [`DigiDartError::Firmware`] if a non-compressed header reports a firmware error code.
pub fn decode_usb_spectrum_chunk(raw: &[u8], count: usize) -> Result<Vec<u32>, DigiDartError> {
    decode_usb_spectrum_chunk_with_outcome(raw, count).map(|(words, _)| words)
}

/// Encodes an RS-232 binary serial frame.
///
/// Header bytes are `[tx_len_be: u32, rx_len_be: u32, opcode_le: u16]` followed by `payload`,
/// where `tx_len = 10 + payload.len()` and `rx_len = 2 + expected_rx_payload_len`.
///
/// # Panics
/// Panics if `10 + payload.len()` or `2 + expected_rx_payload_len` exceeds `u32::MAX`.
#[must_use]
pub fn encode_serial_frame(opcode: u16, payload: &[u8], expected_rx_payload_len: usize) -> Vec<u8> {
    let tx_len_usize = payload.len().saturating_add(10);
    assert!(
        payload.len() <= usize::MAX.saturating_sub(10) && u32::try_from(tx_len_usize).is_ok(),
        "serial tx_len must fit in u32"
    );
    let rx_len_usize = expected_rx_payload_len.saturating_add(2);
    assert!(
        expected_rx_payload_len <= usize::MAX.saturating_sub(2)
            && u32::try_from(rx_len_usize).is_ok(),
        "serial rx_len must fit in u32"
    );
    let tx_len = u32::try_from(tx_len_usize).unwrap_or(u32::MAX);
    let rx_len = u32::try_from(rx_len_usize).unwrap_or(u32::MAX);

    let mut frame = Vec::with_capacity(tx_len_usize);
    frame.extend_from_slice(&tx_len.to_be_bytes());
    frame.extend_from_slice(&rx_len.to_be_bytes());
    frame.extend_from_slice(&opcode.to_le_bytes());
    frame.extend_from_slice(payload);
    frame
}

/// Decodes an RS-232 spectrum chunk (`[macro, micro, be_u32...]`) into `count` words
/// along with its [`CommandOutcome`].
///
/// Classifies `raw[0..2]` via [`classify_status`] and decodes `count` big-endian `u32` channel
/// words starting at byte `2`.
///
/// # Errors
/// Returns [`DigiDartError::Protocol`] if `raw` is too short, or [`DigiDartError::Firmware`]
/// if `(raw[0], raw[1])` encodes a firmware error code.
pub fn decode_serial_spectrum_chunk_with_outcome(
    raw: &[u8],
    count: usize,
) -> Result<(Vec<u32>, CommandOutcome), DigiDartError> {
    let Some((&[macro_code, micro_code], rest)) = raw.split_first_chunk::<2>() else {
        return Err(DigiDartError::Protocol(format!(
            "RS-232 spectrum response header too short: expected at least 2 bytes, got {}",
            raw.len()
        )));
    };
    let outcome = classify_status(macro_code, micro_code)?;
    let needed = count
        .checked_mul(4)
        .and_then(|num| num.checked_add(2))
        .ok_or_else(|| DigiDartError::Protocol("RS-232 spectrum channel count overflow".into()))?;
    let Some(slice) = rest.get(..needed.saturating_sub(2)) else {
        return Err(DigiDartError::Protocol(format!(
            "RS-232 spectrum chunk too short: expected at least {needed} bytes, got {}",
            raw.len()
        )));
    };
    let words = slice
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_be_bytes)
        .collect();
    Ok((words, outcome))
}

/// Decodes an RS-232 spectrum chunk (`[macro, micro, be_u32...]`) into `count` words.
///
/// See [`decode_serial_spectrum_chunk_with_outcome`] for details.
///
/// # Errors
/// Returns [`DigiDartError::Protocol`] if `raw` is too short, or [`DigiDartError::Firmware`]
/// if `(raw[0], raw[1])` encodes a firmware error code.
pub fn decode_serial_spectrum_chunk(raw: &[u8], count: usize) -> Result<Vec<u32>, DigiDartError> {
    decode_serial_spectrum_chunk_with_outcome(raw, count).map(|(words, _)| words)
}

#[cfg(test)]
mod tests {
    use super::mock::MockTransport;
    use super::*;
    use crate::error::FirmwareErrorKind;

    #[test]
    fn usb_frame_hex_vectors() {
        assert_eq!(
            encode_usb_frame(0x00A5, &[], 0),
            vec![0xA5, 0x00, 0x02, 0x00]
        );
        assert_eq!(
            encode_usb_frame(0x00A9, &[], 0),
            vec![0xA9, 0x00, 0x02, 0x00]
        );
        assert_eq!(
            encode_usb_frame(0x0002, &[0, 0, 0, 0, 0, 0, 0x80, 0], 0),
            vec![
                0x02, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00
            ]
        );
        assert_eq!(
            encode_usb_frame(0x0048, &[0, 0, 0, 0x64, 0, 0, 0, 0xFA], 0),
            vec![
                0x48, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0xFA
            ]
        );
        assert_eq!(
            encode_usb_frame(0x0093, &[], 16),
            vec![0x93, 0x00, 0x12, 0x00]
        );
        assert_eq!(
            encode_usb_frame(0x007D, &[], 4),
            vec![0x7D, 0x00, 0x06, 0x00]
        );
        assert_eq!(
            encode_usb_frame(0x0036, &88_437_u32.to_be_bytes(), 0),
            vec![0x36, 0x00, 0x02, 0x00, 0x00, 0x01, 0x59, 0x75]
        );
        assert_eq!(
            encode_usb_frame(0x004B, &8_u32.to_be_bytes(), 0),
            vec![0x4B, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x08]
        );
        assert_eq!(
            encode_usb_frame(0x004A, &8_u32.to_be_bytes(), 0),
            vec![0x4A, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x08]
        );
        assert_eq!(
            encode_usb_frame(0x0030, &5_u32.to_be_bytes(), 0),
            vec![0x30, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x05]
        );
        assert_eq!(
            encode_usb_frame(0x0116, &[], 0),
            vec![0x16, 0x01, 0x02, 0x00]
        );
        assert_eq!(
            encode_usb_frame(0x00C5, b"ABC\0", 0),
            vec![0xC5, 0x00, 0x02, 0x00, 0x41, 0x42, 0x43, 0x00]
        );
        // USB bulk spectrum read (4-byte response header)
        let mut qd0 = Vec::new();
        qd0.extend_from_slice(&0_u32.to_be_bytes());
        qd0.extend_from_slice(&8192_u32.to_be_bytes());
        assert_eq!(
            encode_usb_frame_raw_rx(0x00BB, &qd0, 8192 * 4 + 4),
            vec![
                0xBB, 0x00, 0x04, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00
            ]
        );
        let mut qd1 = Vec::new();
        qd1.extend_from_slice(&8192_u32.to_be_bytes());
        qd1.extend_from_slice(&128_u32.to_be_bytes());
        assert_eq!(
            encode_usb_frame_raw_rx(0x00BB, &qd1, 128 * 4 + 4),
            vec![
                0xBB, 0x00, 0x04, 0x02, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x80
            ]
        );
        let mut raw_blk = Vec::new();
        raw_blk.extend_from_slice(&0_u32.to_be_bytes());
        raw_blk.extend_from_slice(&1024_u32.to_be_bytes());
        assert_eq!(
            encode_usb_frame_raw_rx(0x0126, &raw_blk, 1024 * 4 + 4),
            vec![
                0x26, 0x01, 0x04, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00
            ]
        );
    }

    #[test]
    fn usb_frame_appends_zero_on_64_byte_boundary() {
        let p59 = vec![0x41_u8; 59];
        let f59 = encode_usb_frame(0x004F, &p59, 0);
        assert_eq!(f59.len(), 63);

        // 59 x 0x41 + NUL = 60-byte payload; 4-byte header + 60 = 64 -> padded to 65 with 0x00
        let mut p60 = vec![0x41_u8; 59];
        p60.push(0x00);
        let f60 = encode_usb_frame(0x004F, &p60, 0);
        assert_eq!(f60.len(), 65);
        assert_eq!(f60.get(..4), Some(&[0x4F, 0x00, 0x02, 0x00][..]));
        assert_eq!(f60.get(4..63), Some(p59.as_slice()));
        assert_eq!(f60.get(63), Some(&0x00));
        assert_eq!(f60.get(64), Some(&0x00));

        let p61 = vec![0x41_u8; 61];
        let f61 = encode_usb_frame(0x004F, &p61, 0);
        assert_eq!(f61.len(), 65);
        assert_eq!(f61.get(64), Some(&0x41));

        // Second 64-byte boundary: 124 + 4 = 128 -> 129
        let p124 = vec![0x55_u8; 124];
        let f124 = encode_usb_frame(0x004F, &p124, 0);
        assert_eq!(f124.len(), 129);
        assert_eq!(f124.get(128), Some(&0x00));
    }

    #[test]
    fn usb_compressed_spectrum_decoding_roi_and_overflow() {
        let raw = [
            0x00, 0x01, 0x00, 0x00, // compressed 16-bit LE header
            0x05, 0x00, // idx 0: 0x0005 -> 0x0000_0005 (must NOT be skipped!)
            0x05, 0x80, // idx 1: 0x8005 -> 0x8000_0005 (ROI)
            0x01, 0x40, // idx 2: 0x4001 -> 0x7FFF_C001 (overflow/sign-extend)
            0x01, 0xC0, // idx 3: 0xC001 -> 0xFFFF_C001 (ROI + overflow)
            0x2A, 0x00, // idx 4: 0x002A -> 0x0000_002A
            0x2A, 0x80, // idx 5: 0x802A -> 0x8000_002A
            0xFF, 0x7F, // idx 6: 0x7FFF -> 0x7FFF_FFFF
            0xFF, 0xFF, // idx 7: 0xFFFF -> 0xFFFF_FFFF
        ];

        let decoded = decode_usb_spectrum_chunk(&raw, 8).unwrap();
        assert_eq!(
            decoded,
            vec![
                0x0000_0005,
                0x8000_0005,
                0x7FFF_C001,
                0xFFFF_C001,
                0x0000_002A,
                0x8000_002A,
                0x7FFF_FFFF,
                0xFFFF_FFFF,
            ]
        );
        // Compressed [0x00, 0x01] header is exempt from status classification.
        let (_, outcome) = decode_usb_spectrum_chunk_with_outcome(&raw, 8).unwrap();
        assert_eq!(outcome, None);
    }

    #[test]
    fn usb_uncompressed_spectrum_chunk_with_outcome_preserves_alerts_and_warnings() {
        let mut raw = vec![3_u8, 0x20, 0x00, 0x00];
        raw.extend_from_slice(&0x0000_0077_u32.to_le_bytes());
        let (words, outcome) = decode_usb_spectrum_chunk_with_outcome(&raw, 1).unwrap();
        let outcome = outcome.expect("uncompressed chunk must return Some(outcome)");
        assert_eq!(words, vec![0x77]);
        assert_eq!(
            outcome.power_up_alert,
            Some(crate::error::PowerUpAlert::BatteryDataLost)
        );
        assert_eq!(outcome.warnings.raw(), 0x20);
    }

    #[test]
    fn usb_uncompressed_spectrum_decoding_little_endian_and_errors() {
        let mut raw = vec![0x00, 0x00, 0x00, 0x00];
        raw.extend_from_slice(&0x0000_0042_u32.to_le_bytes());
        raw.extend_from_slice(&0x8000_0123_u32.to_le_bytes());
        assert_eq!(
            decode_usb_spectrum_chunk(&raw, 2).unwrap(),
            vec![0x0000_0042, 0x8000_0123]
        );

        // Firmware error in non-compressed header
        let err_raw = [0x83, 0x87, 0x00, 0x00, 0, 0, 0, 0];
        let err = decode_usb_spectrum_chunk(&err_raw, 1).unwrap_err();
        assert!(
            matches!(
                &err,
                DigiDartError::Firmware(fw) if fw.kind == FirmwareErrorKind::AcquisitionInProgress
            ),
            "expected Firmware error, got {err:?}"
        );

        // Too short header / payload
        assert!(matches!(
            decode_usb_spectrum_chunk(&[0, 0, 0], 0),
            Err(DigiDartError::Protocol(_))
        ));
        assert!(matches!(
            decode_usb_spectrum_chunk(&[0, 1, 0, 0, 0x05], 1),
            Err(DigiDartError::Protocol(_))
        ));
        assert!(matches!(
            decode_usb_spectrum_chunk(&[0, 0, 0, 0, 1, 2, 3], 1),
            Err(DigiDartError::Protocol(_))
        ));
    }

    #[test]
    fn serial_frame_header_big_endian_lengths_and_le_opcode() {
        assert_eq!(
            encode_serial_frame(0x00A5, &[], 0),
            vec![0x00, 0x00, 0x00, 0x0A, 0x00, 0x00, 0x00, 0x02, 0xA5, 0x00]
        );
        assert_eq!(
            encode_serial_frame(0x0093, &[], 16),
            vec![0x00, 0x00, 0x00, 0x0A, 0x00, 0x00, 0x00, 0x12, 0x93, 0x00]
        );
        assert_eq!(
            encode_serial_frame(0x0048, &[0, 0, 0, 0x64, 0, 0, 0, 0xFA], 0),
            vec![
                0x00, 0x00, 0x00, 0x12, 0x00, 0x00, 0x00, 0x02, 0x48, 0x00, 0x00, 0x00, 0x00, 0x64,
                0x00, 0x00, 0x00, 0xFA
            ]
        );
        assert_eq!(
            encode_serial_frame(0x0122, &[], 0),
            vec![0x00, 0x00, 0x00, 0x0A, 0x00, 0x00, 0x00, 0x02, 0x22, 0x01]
        );
        assert_eq!(
            encode_serial_frame(0x00BB, &0_u32.to_be_bytes(), 512),
            vec![
                0x00, 0x00, 0x00, 0x0E, 0x00, 0x00, 0x02, 0x02, 0xBB, 0x00, 0x00, 0x00, 0x00, 0x00
            ]
        );
        assert_eq!(
            encode_serial_frame(0x00BB, &128_u32.to_be_bytes(), 512),
            vec![
                0x00, 0x00, 0x00, 0x0E, 0x00, 0x00, 0x02, 0x02, 0xBB, 0x00, 0x00, 0x00, 0x00, 0x80
            ]
        );
    }

    #[test]
    fn serial_spectrum_decoding_big_endian_and_errors() {
        let mut raw = vec![0x00, 0x00];
        raw.extend_from_slice(&0x0000_0042_u32.to_be_bytes());
        raw.extend_from_slice(&0x8000_0123_u32.to_be_bytes());
        assert_eq!(
            decode_serial_spectrum_chunk(&raw, 2).unwrap(),
            vec![0x0000_0042, 0x8000_0123]
        );

        let mut alert_raw = vec![3_u8, 0x20];
        alert_raw.extend_from_slice(&0x0000_0099_u32.to_be_bytes());
        let (words, outcome) = decode_serial_spectrum_chunk_with_outcome(&alert_raw, 1).unwrap();
        assert_eq!(words, vec![0x99]);
        assert_eq!(
            outcome.power_up_alert,
            Some(crate::error::PowerUpAlert::BatteryDataLost)
        );
        assert_eq!(outcome.warnings.raw(), 0x20);

        let err = decode_serial_spectrum_chunk(&[0x83, 0x89, 0, 0, 0, 0], 1).unwrap_err();
        assert!(
            matches!(
                &err,
                DigiDartError::Firmware(fw) if fw.kind == FirmwareErrorKind::HardwareFailure
            ),
            "expected Firmware error, got {err:?}"
        );

        assert!(matches!(
            decode_serial_spectrum_chunk(&[0x00], 0),
            Err(DigiDartError::Protocol(_))
        ));
        assert!(matches!(
            decode_serial_spectrum_chunk(&[0x00, 0x00, 0, 0, 0], 1),
            Err(DigiDartError::Protocol(_))
        ));
    }

    #[tokio::test]
    async fn box_dyn_transport_forwards_calls() {
        let mut mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDartLf);
        mock.set_serial_number(Some("SN-42".to_owned()));
        mock.push_exchange_raw(0, 0, vec![0, 0, 0, 9]);
        mock.push_read_channels(Ok(vec![10, 20]));

        let mut boxed: Box<dyn Transport> = Box::new(mock);
        assert_eq!(boxed.kind(), TransportKind::Usb);
        assert_eq!(boxed.model(), DigiDartModel::DigiDartLf);
        assert_eq!(boxed.transport_serial_number(), Some("SN-42"));

        let resp = boxed
            .exchange(0x007D, &[], 4, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(resp.payload, vec![0, 0, 0, 9]);
        assert_eq!(boxed.read_channels(0, 2).await.unwrap(), vec![10, 20]);
        mock_outcome_forwarding_check().await;
    }

    async fn mock_outcome_forwarding_check() {
        let mock = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let outcome = classify_status(3, 0x20).unwrap();
        mock.push_read_channels_with_outcome(Ok((vec![7, 8], Some(outcome))));
        let mut boxed: Box<dyn Transport> = Box::new(mock);
        let (words, got) = boxed.read_channels_with_outcome(0, 2).await.unwrap();
        assert_eq!(words, vec![7, 8]);
        assert_eq!(got, Some(outcome));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn transport_types_serde_round_trip() {
        let kind = TransportKind::Serial;
        assert_eq!(
            serde_json::from_str::<TransportKind>(&serde_json::to_string(&kind).unwrap()).unwrap(),
            kind
        );
        let model = DigiDartModel::DigiDartLf;
        assert_eq!(
            serde_json::from_str::<DigiDartModel>(&serde_json::to_string(&model).unwrap()).unwrap(),
            model
        );
        let policy = RetryPolicy::WriteOnly;
        assert_eq!(
            serde_json::from_str::<RetryPolicy>(&serde_json::to_string(&policy).unwrap()).unwrap(),
            policy
        );
        let resp = RawResponse {
            macro_code: 0,
            micro_code: 64,
            payload: vec![1, 2, 3, 4],
        };
        assert_eq!(
            serde_json::from_str::<RawResponse>(&serde_json::to_string(&resp).unwrap()).unwrap(),
            resp
        );
    }
}

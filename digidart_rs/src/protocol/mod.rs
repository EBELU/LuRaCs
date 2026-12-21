//! High-level binary protocol client wrapping a [`Transport`].
//!
//! All numeric command arguments and response words use big-endian encoding across both USB
//! and RS-232 transports. Every response checks status bytes, records the latest
//! [`FirmwareWarnings`], and latches any sticky [`PowerUpAlert`] (`macro_code = 1 | 3`).

pub mod opcodes;
pub mod scaling;
pub mod status;

use crate::error::{
    CommandOutcome, DigiDartError, FirmwareWarnings, PowerUpAlert, classify_status,
};
use crate::transport::{DigiDartModel, RawResponse, RetryPolicy, Transport, TransportKind};

/// Binary protocol client providing typed big-endian command/query codecs and alert tracking.
#[derive(Debug)]
pub struct ProtocolClient<T: Transport> {
    last_warnings: FirmwareWarnings,
    min_gain: u32,
    power_up_alert: Option<PowerUpAlert>,
    sample_cache: Option<(u32, Vec<u8>)>,
    transport: T,
}

impl<T: Transport> ProtocolClient<T> {
    /// ORs additional warning bits (such as driver-synthesized `0x40` rounding) into
    /// [`Self::last_warnings`].
    pub(crate) const fn add_warning_bits(&mut self, bits: u8) {
        self.last_warnings = FirmwareWarnings::from_raw(self.last_warnings.raw() | bits);
    }

    /// Clears the local `SHOW_SPECTRUM_RAW` block cache.
    pub fn clear_sample_block_cache(&mut self) {
        self.sample_cache = None;
    }

    /// Sends a no-argument command expecting only `(macro_code, micro_code)`.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn cmd_0(
        &mut self,
        opcode: u16,
        retry: RetryPolicy,
    ) -> Result<CommandOutcome, DigiDartError> {
        let (outcome, _) = self.exchange_checked(opcode, &[], 0, retry).await?;
        Ok(outcome)
    }

    /// Sends two big-endian `f32` argument values.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn cmd_2f32(
        &mut self,
        opcode: u16,
        first: f32,
        second: f32,
        retry: RetryPolicy,
    ) -> Result<CommandOutcome, DigiDartError> {
        let mut payload = [0_u8; 8];
        payload[0..4].copy_from_slice(&first.to_be_bytes());
        payload[4..8].copy_from_slice(&second.to_be_bytes());
        let (outcome, _) = self.exchange_checked(opcode, &payload, 0, retry).await?;
        Ok(outcome)
    }

    /// Sends two NUL-terminated string arguments.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if either string contains an embedded NUL byte.
    pub async fn cmd_2strings(
        &mut self,
        opcode: u16,
        first: &str,
        second: &str,
        retry: RetryPolicy,
    ) -> Result<CommandOutcome, DigiDartError> {
        let mut payload =
            Vec::with_capacity(first.len().saturating_add(second.len()).saturating_add(2));
        push_cstr(&mut payload, first)?;
        push_cstr(&mut payload, second)?;
        let (outcome, _) = self.exchange_checked(opcode, &payload, 0, retry).await?;
        Ok(outcome)
    }

    /// Sends two big-endian `u32` argument values.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn cmd_2u32(
        &mut self,
        opcode: u16,
        first: u32,
        second: u32,
        retry: RetryPolicy,
    ) -> Result<CommandOutcome, DigiDartError> {
        let mut payload = [0_u8; 8];
        payload[0..4].copy_from_slice(&first.to_be_bytes());
        payload[4..8].copy_from_slice(&second.to_be_bytes());
        let (outcome, _) = self.exchange_checked(opcode, &payload, 0, retry).await?;
        Ok(outcome)
    }

    /// Sends three big-endian `f32` argument values.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn cmd_3f32(
        &mut self,
        opcode: u16,
        first: f32,
        second: f32,
        third: f32,
        retry: RetryPolicy,
    ) -> Result<CommandOutcome, DigiDartError> {
        let mut payload = [0_u8; 12];
        payload[0..4].copy_from_slice(&first.to_be_bytes());
        payload[4..8].copy_from_slice(&second.to_be_bytes());
        payload[8..12].copy_from_slice(&third.to_be_bytes());
        let (outcome, _) = self.exchange_checked(opcode, &payload, 0, retry).await?;
        Ok(outcome)
    }

    /// Sends three big-endian `u32` argument values.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn cmd_3u32(
        &mut self,
        opcode: u16,
        first: u32,
        second: u32,
        third: u32,
        retry: RetryPolicy,
    ) -> Result<CommandOutcome, DigiDartError> {
        let mut payload = [0_u8; 12];
        payload[0..4].copy_from_slice(&first.to_be_bytes());
        payload[4..8].copy_from_slice(&second.to_be_bytes());
        payload[8..12].copy_from_slice(&third.to_be_bytes());
        let (outcome, _) = self.exchange_checked(opcode, &payload, 0, retry).await?;
        Ok(outcome)
    }

    /// Sends a raw pre-encoded payload expecting only `(macro_code, micro_code)`.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn cmd_bytes(
        &mut self,
        opcode: u16,
        payload: &[u8],
        retry: RetryPolicy,
    ) -> Result<CommandOutcome, DigiDartError> {
        let (outcome, _) = self.exchange_checked(opcode, payload, 0, retry).await?;
        Ok(outcome)
    }

    /// Sends a single big-endian `f32` argument value.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn cmd_f32(
        &mut self,
        opcode: u16,
        val: f32,
        retry: RetryPolicy,
    ) -> Result<CommandOutcome, DigiDartError> {
        let (outcome, _) = self
            .exchange_checked(opcode, &val.to_be_bytes(), 0, retry)
            .await?;
        Ok(outcome)
    }

    /// Sends a big-endian `(f32, u32)` argument pair.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn cmd_f32_u32(
        &mut self,
        opcode: u16,
        first: f32,
        second: u32,
        retry: RetryPolicy,
    ) -> Result<CommandOutcome, DigiDartError> {
        let mut payload = [0_u8; 8];
        payload[0..4].copy_from_slice(&first.to_be_bytes());
        payload[4..8].copy_from_slice(&second.to_be_bytes());
        let (outcome, _) = self.exchange_checked(opcode, &payload, 0, retry).await?;
        Ok(outcome)
    }

    /// Sends a single NUL-terminated string argument.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `value` contains an embedded NUL byte.
    pub async fn cmd_string(
        &mut self,
        opcode: u16,
        value: &str,
        retry: RetryPolicy,
    ) -> Result<CommandOutcome, DigiDartError> {
        let mut payload = Vec::with_capacity(value.len().saturating_add(1));
        push_cstr(&mut payload, value)?;
        let (outcome, _) = self.exchange_checked(opcode, &payload, 0, retry).await?;
        Ok(outcome)
    }

    /// Sends a single big-endian `u32` argument command.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn cmd_u32(
        &mut self,
        opcode: u16,
        val: u32,
        retry: RetryPolicy,
    ) -> Result<CommandOutcome, DigiDartError> {
        let (outcome, _) = self
            .exchange_checked(opcode, &val.to_be_bytes(), 0, retry)
            .await?;
        Ok(outcome)
    }

    /// Sends a big-endian `u32` followed by a NUL-terminated string.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `value` contains an embedded NUL byte.
    pub async fn cmd_u32_string(
        &mut self,
        opcode: u16,
        word: u32,
        value: &str,
        retry: RetryPolicy,
    ) -> Result<CommandOutcome, DigiDartError> {
        let mut payload = Vec::with_capacity(4_usize.saturating_add(value.len()).saturating_add(1));
        payload.extend_from_slice(&word.to_be_bytes());
        push_cstr(&mut payload, value)?;
        let (outcome, _) = self.exchange_checked(opcode, &payload, 0, retry).await?;
        Ok(outcome)
    }

    async fn exchange_checked(
        &mut self,
        opcode: u16,
        payload: &[u8],
        expected_rx_payload_len: usize,
        retry: RetryPolicy,
    ) -> Result<(CommandOutcome, Vec<u8>), DigiDartError> {
        let resp = self
            .transport
            .exchange(opcode, payload, expected_rx_payload_len, retry)
            .await?;
        let outcome = classify_status(resp.macro_code, resp.micro_code)?;
        self.record_outcome(opcode, outcome);
        if resp.payload.len() < expected_rx_payload_len {
            return Err(DigiDartError::Protocol(format!(
                "short response payload for opcode 0x{opcode:04X}: expected at least {expected_rx_payload_len} bytes, got {}",
                resp.payload.len()
            )));
        }
        Ok((outcome, resp.payload))
    }

    /// Returns the underlying physical transport kind.
    #[must_use]
    pub fn kind(&self) -> TransportKind {
        self.transport.kind()
    }

    /// Returns the warnings reported by the most recent successful firmware response.
    #[must_use]
    pub const fn last_warnings(&self) -> FirmwareWarnings {
        self.last_warnings
    }

    /// Returns the configured minimum fine-gain index (default [`scaling::DEFAULT_MIN_GAIN`]).
    #[must_use]
    pub const fn min_gain(&self) -> u32 {
        self.min_gain
    }

    /// Returns the hardware model variant associated with the transport.
    #[must_use]
    pub fn model(&self) -> DigiDartModel {
        self.transport.model()
    }

    /// Creates a new [`ProtocolClient`] wrapping `transport` with configured `min_gain`.
    #[must_use]
    pub const fn new(transport: T, min_gain: u32) -> Self {
        Self {
            last_warnings: FirmwareWarnings::empty(),
            min_gain,
            power_up_alert: None,
            sample_cache: None,
            transport,
        }
    }

    /// Queries two big-endian `f32` values.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_2f32(&mut self, opcode: u16) -> Result<(f32, f32), DigiDartError> {
        let (_, payload) = self
            .exchange_checked(opcode, &[], 8, RetryPolicy::Idempotent)
            .await?;
        Ok((read_f32_be(&payload, 0), read_f32_be(&payload, 4)))
    }

    /// Queries two big-endian `f32` values passing one big-endian `u32` argument.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_2f32_with_arg(
        &mut self,
        opcode: u16,
        arg: u32,
    ) -> Result<(f32, f32), DigiDartError> {
        let (_, payload) = self
            .exchange_checked(opcode, &arg.to_be_bytes(), 8, RetryPolicy::Idempotent)
            .await?;
        Ok((read_f32_be(&payload, 0), read_f32_be(&payload, 4)))
    }

    /// Queries two big-endian `u32` words.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_2u32(&mut self, opcode: u16) -> Result<(u32, u32), DigiDartError> {
        let (_, payload) = self
            .exchange_checked(opcode, &[], 8, RetryPolicy::Idempotent)
            .await?;
        Ok((read_u32_be(&payload, 0), read_u32_be(&payload, 4)))
    }

    /// Queries two big-endian `u32` words passing one big-endian `u32` argument.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_2u32_with_arg(
        &mut self,
        opcode: u16,
        arg: u32,
    ) -> Result<(u32, u32), DigiDartError> {
        let (_, payload) = self
            .exchange_checked(opcode, &arg.to_be_bytes(), 8, RetryPolicy::Idempotent)
            .await?;
        Ok((read_u32_be(&payload, 0), read_u32_be(&payload, 4)))
    }

    /// Queries three big-endian `f32` values.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_3f32(&mut self, opcode: u16) -> Result<(f32, f32, f32), DigiDartError> {
        let (_, payload) = self
            .exchange_checked(opcode, &[], 12, RetryPolicy::Idempotent)
            .await?;
        Ok((
            read_f32_be(&payload, 0),
            read_f32_be(&payload, 4),
            read_f32_be(&payload, 8),
        ))
    }

    /// Queries three big-endian `u32` words.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_3u32(&mut self, opcode: u16) -> Result<(u32, u32, u32), DigiDartError> {
        let (_, payload) = self
            .exchange_checked(opcode, &[], 12, RetryPolicy::Idempotent)
            .await?;
        Ok((
            read_u32_be(&payload, 0),
            read_u32_be(&payload, 4),
            read_u32_be(&payload, 8),
        ))
    }

    /// Queries four big-endian `u32` words.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_4u32(&mut self, opcode: u16) -> Result<[u32; 4], DigiDartError> {
        let (_, payload) = self
            .exchange_checked(opcode, &[], 16, RetryPolicy::Idempotent)
            .await?;
        Ok([
            read_u32_be(&payload, 0),
            read_u32_be(&payload, 4),
            read_u32_be(&payload, 8),
            read_u32_be(&payload, 12),
        ])
    }

    /// Queries `expected_len` raw payload bytes using `RetryPolicy::Idempotent`, truncating any
    /// extra trailing bytes to `expected_len` (consistent with `query_string*`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_bytes(
        &mut self,
        opcode: u16,
        payload: &[u8],
        expected_len: usize,
    ) -> Result<Vec<u8>, DigiDartError> {
        let (_, mut rx) = self
            .exchange_checked(opcode, payload, expected_len, RetryPolicy::Idempotent)
            .await?;
        rx.truncate(expected_len);
        Ok(rx)
    }

    /// Queries a single big-endian `f32`.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_f32(&mut self, opcode: u16) -> Result<f32, DigiDartError> {
        let (_, payload) = self
            .exchange_checked(opcode, &[], 4, RetryPolicy::Idempotent)
            .await?;
        Ok(read_f32_be(&payload, 0))
    }

    /// Queries a single big-endian `f32` passing one big-endian `u32` argument.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_f32_with_arg(
        &mut self,
        opcode: u16,
        arg: u32,
    ) -> Result<f32, DigiDartError> {
        let (_, payload) = self
            .exchange_checked(opcode, &arg.to_be_bytes(), 4, RetryPolicy::Idempotent)
            .await?;
        Ok(read_f32_be(&payload, 0))
    }

    /// Queries a NUL-terminated string of up to `max_len` bytes.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_string(
        &mut self,
        opcode: u16,
        max_len: usize,
    ) -> Result<String, DigiDartError> {
        let (_, payload) = self
            .exchange_checked(opcode, &[], max_len, RetryPolicy::Idempotent)
            .await?;
        Ok(decode_cstr(payload.get(..max_len).unwrap_or(&payload)))
    }

    /// Queries a NUL-terminated string passing one big-endian `u32` argument.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_string_with_arg(
        &mut self,
        opcode: u16,
        arg: u32,
        max_len: usize,
    ) -> Result<String, DigiDartError> {
        let (_, payload) = self
            .exchange_checked(opcode, &arg.to_be_bytes(), max_len, RetryPolicy::Idempotent)
            .await?;
        Ok(decode_cstr(payload.get(..max_len).unwrap_or(&payload)))
    }

    /// Queries a NUL-terminated string passing a NUL-terminated C-string key.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `key` contains an embedded NUL byte.
    pub async fn query_string_with_str(
        &mut self,
        opcode: u16,
        key: &str,
        max_len: usize,
    ) -> Result<String, DigiDartError> {
        let mut req = Vec::with_capacity(key.len().saturating_add(1));
        push_cstr(&mut req, key)?;
        let (_, payload) = self
            .exchange_checked(opcode, &req, max_len, RetryPolicy::Idempotent)
            .await?;
        Ok(decode_cstr(payload.get(..max_len).unwrap_or(&payload)))
    }

    /// Queries a single big-endian `u32`.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_u32(&mut self, opcode: u16) -> Result<u32, DigiDartError> {
        let (_, payload) = self
            .exchange_checked(opcode, &[], 4, RetryPolicy::Idempotent)
            .await?;
        Ok(read_u32_be(&payload, 0))
    }

    /// Queries a single big-endian `u32` passing two big-endian `u32` arguments.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_u32_with_2args(
        &mut self,
        opcode: u16,
        first: u32,
        second: u32,
    ) -> Result<u32, DigiDartError> {
        let mut req = [0_u8; 8];
        req[0..4].copy_from_slice(&first.to_be_bytes());
        req[4..8].copy_from_slice(&second.to_be_bytes());
        let (_, payload) = self
            .exchange_checked(opcode, &req, 4, RetryPolicy::Idempotent)
            .await?;
        Ok(read_u32_be(&payload, 0))
    }

    /// Queries a single big-endian `u32` passing one big-endian `u32` argument.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn query_u32_with_arg(
        &mut self,
        opcode: u16,
        arg: u32,
    ) -> Result<u32, DigiDartError> {
        let (_, payload) = self
            .exchange_checked(opcode, &arg.to_be_bytes(), 4, RetryPolicy::Idempotent)
            .await?;
        Ok(read_u32_be(&payload, 0))
    }

    /// Sends a raw binary opcode without mapping firmware error status codes into `Err`.
    ///
    /// If the firmware returns a success or power-up alert status (`0`, `1`, or `3`),
    /// warnings and sticky power-up alerts are still recorded/latched.
    ///
    /// # Errors
    /// Returns [`DigiDartError::Transport`], [`DigiDartError::Timeout`], or
    /// [`DigiDartError::Desync`] on transport failure.
    pub async fn raw_exchange(
        &mut self,
        opcode: u16,
        payload: &[u8],
        expected_rx_payload_len: usize,
        retry: RetryPolicy,
    ) -> Result<RawResponse, DigiDartError> {
        let resp = self
            .transport
            .exchange(opcode, payload, expected_rx_payload_len, retry)
            .await?;
        if let Ok(outcome) = classify_status(resp.macro_code, resp.micro_code) {
            self.record_outcome(opcode, outcome);
        }
        Ok(resp)
    }

    /// Reads `count` raw 32-bit spectrum channel words starting at `start_channel`.
    ///
    /// Records non-fatal firmware warnings and latches any [`PowerUpAlert`] reported by
    /// non-compressed response chunks when `count > 0` and the transport returns `Some(outcome)`.
    /// Compressed-only USB reads return `None` and leave [`Self::last_warnings`] untouched.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    pub async fn read_channels(
        &mut self,
        start_channel: u32,
        count: u32,
    ) -> Result<Vec<u32>, DigiDartError> {
        let (words, outcome) = self
            .transport
            .read_channels_with_outcome(start_channel, count)
            .await?;
        if count > 0
            && let Some(outcome) = outcome
        {
            self.record_outcome(opcodes::READ_DATA, outcome);
        }
        Ok(words)
    }

    fn record_outcome(&mut self, opcode: u16, outcome: CommandOutcome) {
        self.last_warnings = outcome.warnings;
        if !outcome.warnings.is_empty() {
            tracing::warn!(
                opcode = format_args!("0x{opcode:04X}"),
                warnings = %outcome.warnings,
                "firmware returned non-fatal warnings"
            );
        }
        if let Some(alert) = outcome.power_up_alert {
            tracing::warn!(
                opcode = format_args!("0x{opcode:04X}"),
                alert = %alert,
                "firmware reported power-up alert"
            );
            if self.power_up_alert.is_none() || alert == PowerUpAlert::BatteryDataLost {
                self.power_up_alert = Some(alert);
            }
        }
    }

    /// Returns the cached `SHOW_SPECTRUM_RAW` block `(block_idx, bytes)`, if populated.
    #[must_use]
    pub fn sample_block_cache(&self) -> Option<(u32, &[u8])> {
        self.sample_cache
            .as_ref()
            .map(|(idx, data)| (*idx, data.as_slice()))
    }

    /// Updates the minimum fine-gain index used by USB `SET_GAIN_FINE` clamping.
    pub const fn set_min_gain(&mut self, min_gain: u32) {
        self.min_gain = min_gain;
    }

    /// Stores a 4096-byte `SHOW_SPECTRUM_RAW` block cache keyed by `block_idx`.
    pub fn set_sample_block_cache(&mut self, block_idx: u32, data: Vec<u8>) {
        self.sample_cache = Some((block_idx, data));
    }

    /// Takes and clears any latched [`PowerUpAlert`] (`macro_code == 1 | 3`).
    pub const fn take_power_up_alert(&mut self) -> Option<PowerUpAlert> {
        self.power_up_alert.take()
    }

    /// Borrows the underlying transport.
    #[must_use]
    pub const fn transport(&self) -> &T {
        &self.transport
    }

    /// Mutably borrows the underlying transport.
    pub const fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Returns the transport-native serial number, if available (USB only).
    #[must_use]
    pub fn transport_serial_number(&self) -> Option<&str> {
        self.transport.transport_serial_number()
    }
}

fn decode_cstr(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    let slice = bytes.get(..end).unwrap_or(bytes);
    String::from_utf8_lossy(slice).into_owned()
}

fn push_cstr(buf: &mut Vec<u8>, text: &str) -> Result<(), DigiDartError> {
    if text.as_bytes().contains(&0) {
        return Err(DigiDartError::InvalidParameter(
            "string argument must not contain embedded NUL byte".into(),
        ));
    }
    buf.extend_from_slice(text.as_bytes());
    buf.push(0);
    Ok(())
}

fn read_f32_be(bytes: &[u8], offset: usize) -> f32 {
    f32::from_bits(read_u32_be(bytes, offset))
}

fn read_u32_be(bytes: &[u8], offset: usize) -> u32 {
    let Some(slice) = offset.checked_add(4).and_then(|end| bytes.get(offset..end)) else {
        return 0;
    };
    let Ok(arr) = <[u8; 4]>::try_from(slice) else {
        return 0;
    };
    u32::from_be_bytes(arr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::FirmwareErrorKind;
    use crate::transport::mock::MockTransport;

    #[tokio::test]
    async fn protocol_client_latches_powerup_alert_and_records_query_warnings() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        mock.push_exchange_raw(1, 0, 42_u32.to_be_bytes().to_vec());
        mock.push_exchange_raw(0, 64, 7_u32.to_be_bytes().to_vec());
        mock.push_exchange_raw(3, 0, 9_u32.to_be_bytes().to_vec());
        mock.push_exchange_raw(1, 0, 10_u32.to_be_bytes().to_vec());
        mock.push_exchange_raw(0, 0, 11_u32.to_be_bytes().to_vec());

        let mut client = ProtocolClient::new(mock, scaling::DEFAULT_MIN_GAIN);
        assert_eq!(client.query_u32(0x007D).await.unwrap(), 42);
        assert_eq!(
            client.take_power_up_alert(),
            Some(PowerUpAlert::SelftestPassed)
        );
        assert_eq!(client.take_power_up_alert(), None);

        assert_eq!(client.query_u32(0x0071).await.unwrap(), 7);
        assert!(client.last_warnings().value_rounded());
        assert_eq!(client.take_power_up_alert(), None);

        // BatteryDataLost must not be downgraded by SelftestPassed or cleared by clean query
        assert_eq!(client.query_u32(0x007D).await.unwrap(), 9);
        assert_eq!(client.query_u32(0x007D).await.unwrap(), 10);
        assert_eq!(client.query_u32(0x007D).await.unwrap(), 11);
        assert!(client.last_warnings().is_empty());
        assert_eq!(
            client.take_power_up_alert(),
            Some(PowerUpAlert::BatteryDataLost)
        );
    }

    #[tokio::test]
    async fn protocol_client_cmd_codecs_big_endian() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        for _ in 0_usize..12_usize {
            mock.push_exchange_raw(0, 0, vec![]);
        }
        let mut client = ProtocolClient::new(mock, scaling::DEFAULT_MIN_GAIN);

        client.cmd_0(0x00A5, RetryPolicy::WriteOnly).await.unwrap();
        client
            .cmd_u32(0x003B, 0x0102_0304, RetryPolicy::WriteOnly)
            .await
            .unwrap();
        client
            .cmd_2u32(0x0048, 100, 250, RetryPolicy::WriteOnly)
            .await
            .unwrap();
        client
            .cmd_3u32(0x002E, 1, 2, 3, RetryPolicy::WriteOnly)
            .await
            .unwrap();
        client
            .cmd_f32(0x00EA, 1.5, RetryPolicy::WriteOnly)
            .await
            .unwrap();
        client
            .cmd_f32_u32(0x00C6, 2.25, 7, RetryPolicy::WriteOnly)
            .await
            .unwrap();
        client
            .cmd_2f32(0x00C6, 1.0, 2.0, RetryPolicy::WriteOnly)
            .await
            .unwrap();
        client
            .cmd_3f32(0x00E4, 1.0, 2.0, 3.0, RetryPolicy::WriteOnly)
            .await
            .unwrap();
        client
            .cmd_string(0x00C5, "ABC", RetryPolicy::WriteOnly)
            .await
            .unwrap();
        client
            .cmd_2strings(0x002C, "k", "v", RetryPolicy::WriteOnly)
            .await
            .unwrap();
        client
            .cmd_u32_string(0x00CD, 4, "Cs137", RetryPolicy::WriteOnly)
            .await
            .unwrap();
        client
            .cmd_bytes(0x002B, &[9, 8], RetryPolicy::WriteOnly)
            .await
            .unwrap();

        // Embedded NUL rejected before hitting transport
        assert!(matches!(
            client
                .cmd_string(0x00C5, "A\0B", RetryPolicy::WriteOnly)
                .await,
            Err(DigiDartError::InvalidParameter(_))
        ));

        let log = handle.recorded_exchanges();
        let payloads: Vec<&[u8]> = log.iter().map(|entry| entry.payload.as_slice()).collect();
        let mut f_u = 2.25_f32.to_be_bytes().to_vec();
        f_u.extend_from_slice(&7_u32.to_be_bytes());
        let mut f2 = 1.0_f32.to_be_bytes().to_vec();
        f2.extend_from_slice(&2.0_f32.to_be_bytes());
        let mut f3 = f2.clone();
        f3.extend_from_slice(&3.0_f32.to_be_bytes());
        let mut us = 4_u32.to_be_bytes().to_vec();
        us.extend_from_slice(b"Cs137\0");
        assert_eq!(
            payloads,
            vec![
                &[][..],
                &[0x01, 0x02, 0x03, 0x04][..],
                &[0, 0, 0, 100, 0, 0, 0, 250][..],
                &[0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3][..],
                &1.5_f32.to_be_bytes()[..],
                f_u.as_slice(),
                f2.as_slice(),
                f3.as_slice(),
                b"ABC\0",
                b"k\0v\0",
                us.as_slice(),
                &[9, 8][..],
            ]
        );
    }

    #[tokio::test]
    async fn protocol_client_query_u32_codecs_big_endian() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        let mut client = ProtocolClient::new(mock, scaling::DEFAULT_MIN_GAIN);

        handle.push_exchange_raw(0, 0, 11_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, 12_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, 13_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(
            0,
            0,
            [1_u32, 2]
                .iter()
                .flat_map(|val| val.to_be_bytes())
                .collect(),
        );
        handle.push_exchange_raw(
            0,
            0,
            [3_u32, 4]
                .iter()
                .flat_map(|val| val.to_be_bytes())
                .collect(),
        );
        handle.push_exchange_raw(
            0,
            0,
            [5_u32, 6, 7]
                .iter()
                .flat_map(|val| val.to_be_bytes())
                .collect(),
        );
        handle.push_exchange_raw(
            0,
            0,
            [8_u32, 9, 10, 11]
                .iter()
                .flat_map(|val| val.to_be_bytes())
                .collect(),
        );

        assert_eq!(client.query_u32(0x007D).await.unwrap(), 11);
        assert_eq!(client.query_u32_with_arg(0x00DB, 1).await.unwrap(), 12);
        assert_eq!(
            client.query_u32_with_2args(0x0079, 0, 1024).await.unwrap(),
            13
        );
        assert_eq!(client.query_2u32(0x0076).await.unwrap(), (1, 2));
        assert_eq!(client.query_2u32_with_arg(0x00C8, 2).await.unwrap(), (3, 4));
        assert_eq!(client.query_3u32(0x0068).await.unwrap(), (5, 6, 7));
        assert_eq!(client.query_4u32(0x0093).await.unwrap(), [8, 9, 10, 11]);
    }

    #[tokio::test]
    async fn protocol_client_query_f32_and_string_codecs_big_endian() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        let mut client = ProtocolClient::new(mock, scaling::DEFAULT_MIN_GAIN);

        handle.push_exchange_raw(0, 0, 1.25_f32.to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, 2.5_f32.to_be_bytes().to_vec());
        handle.push_exchange_raw(
            0,
            0,
            [3.0_f32, 4.0]
                .iter()
                .flat_map(|val| val.to_be_bytes())
                .collect(),
        );
        handle.push_exchange_raw(
            0,
            0,
            [5.0_f32, 6.0]
                .iter()
                .flat_map(|val| val.to_be_bytes())
                .collect(),
        );
        handle.push_exchange_raw(
            0,
            0,
            [7.0_f32, 8.0, 9.0]
                .iter()
                .flat_map(|val| val.to_be_bytes())
                .collect(),
        );
        handle.push_exchange_raw(0, 0, b"hi\0xxxxx".to_vec());
        handle.push_exchange_raw(0, 0, b"id\0xxxxx".to_vec());
        handle.push_exchange_raw(0, 0, b"val\0xxxx".to_vec());
        handle.push_exchange_raw(0, 0, vec![0xDE, 0xAD]);
        handle.push_read_channels(Ok(vec![100, 200]));

        assert!((client.query_f32(0x00EE).await.unwrap() - 1.25).abs() < 1e-6);
        assert!((client.query_f32_with_arg(0x00CF, 3).await.unwrap() - 2.5).abs() < 1e-6);
        assert_eq!(client.query_2f32(0x00C9).await.unwrap(), (3.0, 4.0));
        assert_eq!(
            client.query_2f32_with_arg(0x00C9, 1).await.unwrap(),
            (5.0, 6.0)
        );
        assert_eq!(client.query_3f32(0x00E6).await.unwrap(), (7.0, 8.0, 9.0));
        assert_eq!(client.query_string(0x009E, 8).await.unwrap(), "hi");
        assert_eq!(
            client.query_string_with_arg(0x00FB, 0, 8).await.unwrap(),
            "id"
        );
        assert_eq!(
            client
                .query_string_with_str(0x0067, "key", 8)
                .await
                .unwrap(),
            "val"
        );
        assert_eq!(
            client.query_bytes(0x0126, &[1], 2).await.unwrap(),
            vec![0xDE, 0xAD]
        );
        assert_eq!(client.read_channels(0, 2).await.unwrap(), vec![100, 200]);
    }

    #[tokio::test]
    async fn protocol_client_read_channels_and_raw_exchange() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        let mut client = ProtocolClient::new(mock, scaling::DEFAULT_MIN_GAIN);

        // read_channels merges and latches warnings and power-up alerts for count > 0
        handle.push_read_channels_with_outcome(Ok((
            vec![300],
            Some(classify_status(3, 0x20).unwrap()),
        )));
        handle
            .push_read_channels_with_outcome(Ok((vec![], Some(classify_status(1, 0x00).unwrap()))));
        assert_eq!(client.read_channels(0, 1).await.unwrap(), vec![300]);
        assert_eq!(
            client.take_power_up_alert(),
            Some(PowerUpAlert::BatteryDataLost)
        );
        assert_eq!(client.last_warnings().raw(), 0x20);
        // count == 0 must not overwrite last_warnings or latch a new alert
        assert_eq!(client.read_channels(0, 0).await.unwrap(), Vec::<u32>::new());
        assert_eq!(client.last_warnings().raw(), 0x20);
        assert_eq!(client.take_power_up_alert(), None);

        // Compressed-only USB read (Some -> None) must preserve pre-existing last_warnings
        handle.push_read_channels_with_outcome(Ok((vec![400, 500], None)));
        assert_eq!(client.read_channels(0, 2).await.unwrap(), vec![400, 500]);
        assert_eq!(client.last_warnings().raw(), 0x20);
        assert_eq!(client.take_power_up_alert(), None);

        // raw_exchange preserves firmware error codes instead of converting to Err
        handle.push_exchange_raw(131, 135, vec![]);
        let raw = client
            .raw_exchange(0x00A5, &[], 0, RetryPolicy::WriteOnly)
            .await
            .unwrap();
        assert_eq!(raw.macro_code, 131);
        assert_eq!(raw.micro_code, 135);
    }

    #[tokio::test]
    async fn protocol_client_short_payload_and_firmware_error() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        mock.push_exchange_raw(1, 0, vec![0, 0, 0, 1]);
        mock.push_exchange_raw(131, 135, vec![]);
        mock.push_exchange_raw(0, 0, vec![0, 1]); // short for u32

        let mut client = ProtocolClient::new(mock, scaling::DEFAULT_MIN_GAIN);
        assert_eq!(client.query_u32(0x007D).await.unwrap(), 1);
        let err = client
            .cmd_0(0x00A5, RetryPolicy::WriteOnly)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            DigiDartError::Firmware(fw) if fw.kind == FirmwareErrorKind::AcquisitionInProgress
        ));
        // Alert latched before firmware error must remain latched
        assert_eq!(
            client.take_power_up_alert(),
            Some(PowerUpAlert::SelftestPassed)
        );
        assert!(matches!(
            client.query_u32(0x007D).await,
            Err(DigiDartError::Protocol(_))
        ));
    }

    #[test]
    fn protocol_client_sample_block_cache_lifecycle() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let mut client = ProtocolClient::new(mock, scaling::DEFAULT_MIN_GAIN);
        assert_eq!(client.sample_block_cache(), None);
        client.set_sample_block_cache(2, vec![1, 2, 3, 4]);
        assert_eq!(client.sample_block_cache(), Some((2, &[1, 2, 3, 4][..])));
        client.clear_sample_block_cache();
        assert_eq!(client.sample_block_cache(), None);
    }

    #[test]
    fn protocol_client_key_opcodes_match_protocol_md() {
        assert_eq!(opcodes::READ_DATA, 0x00BB);
        assert_eq!(opcodes::SHOW_STATUS, 0x0093);
        assert_eq!(opcodes::SET_GATE_INHIBIT_USB, 0x0116);
        assert_eq!(opcodes::SET_GATE_INHIBIT_SERIAL, 0x0122);
        assert_eq!(opcodes::LIST_SHUTDOWN, 0x0394);
        assert_eq!(opcodes::SHOW_SPECTRUM_RAW, 0x0126);
        assert_eq!(opcodes::START_DOIDENT, 0x016B);
    }
}

//! Amplifier, shaping, BLR, pole-zero, optimizer, PUR, and `InSight` oscilloscope sample-mode controls.
//!
//! Encodes fixed-point scaling rules and USB vs. RS-232 wire differences for ORTEC `digiDART`
//! and `digiDART-LF` instruments.

use crate::device::hv::Polarity;
use crate::device::{DigiDart, require_usb};
use crate::error::{
    CommandOutcome, DigiDartError, FirmwareError, FirmwareWarnings, RoundedOutcome, merge_outcomes,
};
use crate::protocol::{ProtocolClient, opcodes, scaling};
use crate::transport::{RetryPolicy, Transport, TransportKind};

const VALUE_ROUNDED_BIT: u8 = 0x40;

/// Allowed fine-gain range reported by [`AmplifierControl::list_fine_gain_range`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FineGainRange {
    /// Maximum raw fine-gain index (`196607`).
    pub max_index: u32,
    /// Maximum floating-point gain (`196607 / 196608.0`).
    pub max_value: f64,
    /// Configured minimum raw index (USB clamps to this; RS-232 still reports it).
    pub min_index: u32,
    /// Minimum floating-point gain (`min_index / 196608.0`).
    pub min_value: f64,
}

/// Static range descriptor returned by `LIST_SHAPING_*`, `LIST_CORRECTION_FLATTOP`, and `LIST_BLRESTORE`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StepRange {
    /// Maximum engineering value reported in the `LIST_*` string.
    pub max: f64,
    /// Maximum raw integer code reported in the `LIST_*` string.
    pub max_raw: u32,
    /// Minimum engineering value reported in the `LIST_*` string.
    pub min: f64,
    /// Minimum raw integer code reported in the `LIST_*` string.
    pub min_raw: u32,
}

/// Pole-zero enable state and manual adjustment value returned by `SHOW_PZADJUST` (`0x0089`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PoleZeroState {
    /// Whether pole-zero adjustment is enabled (`w0 != 0`).
    pub enabled: bool,
    /// Raw pole-zero value (`w1`, valid `0..=4095`).
    pub value: u32,
}

/// Instrument operating mode returned by `SHOW_MODE` (`0x0083`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum OperatingMode {
    /// Pulse-height analysis mode (`0`).
    Pha,
    /// `InSight` oscilloscope sample mode (`1`).
    Sample,
    /// Unrecognized raw mode value returned by firmware.
    Unknown(u32),
}

impl OperatingMode {
    /// Decodes a `SHOW_MODE` (`0x0083`) wire word (`0 => Pha`, `1 => Sample`).
    #[must_use]
    pub const fn from_wire(raw: u32) -> Self {
        match raw {
            0 => Self::Pha,
            1 => Self::Sample,
            other => Self::Unknown(other),
        }
    }
}

/// `InSight` oscilloscope trigger source (`SHOW_TRIGGER_SAMPLE` / `SET_TRIGGER_SAMPLE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SampleTrigger {
    /// External gate trigger (`3`).
    Gate,
    /// Lower-level discriminator trigger (`0`).
    Lld,
    /// Peak detect trigger (`1`).
    Pkd,
    /// Random trigger (`2`).
    Random,
    /// Unrecognized raw trigger code returned by firmware.
    Unknown(u32),
}

impl SampleTrigger {
    /// Decodes a `SHOW_TRIGGER_SAMPLE` (`0x00BA`) wire word (`0..=3`).
    #[must_use]
    pub const fn from_wire(raw: u32) -> Self {
        match raw {
            0 => Self::Lld,
            1 => Self::Pkd,
            2 => Self::Random,
            3 => Self::Gate,
            other => Self::Unknown(other),
        }
    }
}

/// Sample-mode trigger threshold state returned by `SHOW_THRESHOLD_SAMPLE` (`0x0097`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SampleThreshold {
    /// Whether the sample trigger threshold is enabled (`w0 != 0`).
    pub enabled: bool,
    /// Signed threshold word (`w1 as i32`).
    pub value: i32,
}

/// Borrowed handle exposing amplifier, shaping, BLR, PZ, optimize, PUR, and `InSight` sample-mode APIs.
#[derive(Debug)]
pub struct AmplifierControl<'client, T: Transport> {
    pub(crate) digi: &'client DigiDart<T>,
}

impl<T: Transport> AmplifierControl<'_, T> {
    // --- Baseline restorer (BLR) ---

    /// Queries the BLR rate (`SHOW_BLRESTORE`, `0x0060`, decoded via [`scaling::decode_blrestore`]).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn blr(&self) -> Result<f64, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_BLRESTORE)
            .await?;
        Ok(scaling::decode_blrestore(raw))
    }

    /// Queries whether automatic baseline restoration is enabled (`SHOW_BLRESTORE_AUTOMATIC`, `0x005F`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn blr_auto(&self) -> Result<bool, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_BLRESTORE_AUTOMATIC)
            .await?;
        Ok(raw != 0)
    }

    // --- Gain & input polarity ---

    /// Queries the coarse gain multiplier (`SHOW_GAIN_COARSE`, `0x006F`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn coarse_gain(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_GAIN_COARSE)
            .await
    }

    // --- InSight oscilloscope sample mode & frontend ---

    /// Queries the charge-collection delay in microseconds (`SHOW_DELAY_COLLECTION`, `0x006B`).
    ///
    /// Decodes `raw * 0.1` on USB and `raw * 0.05` on RS-232.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn delay_collection(&self) -> Result<f64, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let raw = proto.query_u32(opcodes::SHOW_DELAY_COLLECTION).await?;
        let kind = proto.kind();
        drop(proto);
        Ok(scaling::decode_delay_collection(raw, kind))
    }

    /// Queries the sample delay in samples (`SHOW_DELAY_SAMPLE`, `0x006C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn delay_sample(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_DELAY_SAMPLE)
            .await
    }

    /// Queries the fine gain multiplier (`SHOW_GAIN_FINE`, `0x0071`, decoded as `raw / 196608.0`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn fine_gain(&self) -> Result<f64, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_GAIN_FINE)
            .await?;
        Ok(scaling::decode_fine_gain(raw))
    }

    /// Queries the flattop tilt correction (`SHOW_CORRECTION_FLATTOP`, `0x0064`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn flattop_correction(&self) -> Result<f64, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_CORRECTION_FLATTOP)
            .await?;
        Ok(scaling::decode_correction_flattop(raw))
    }

    /// Queries the frontend bypass setting (`SHOW_FRONTEND_BYPASS`, `0x00BF`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn frontend_bypass(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_FRONTEND_BYPASS)
            .await
    }

    /// Queries the amplifier input polarity (`SHOW_GAIN_POLARITY`, `0x0072`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn input_polarity(&self) -> Result<Polarity, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_GAIN_POLARITY)
            .await?;
        Ok(Polarity::from_wire_flag(raw))
    }

    /// Returns the static `LIST_BLRESTORE` range (`10.0..=100.0`, raw `10..=100`).
    #[must_use]
    pub const fn list_blr(&self) -> StepRange {
        StepRange {
            max: 100.0,
            max_raw: 100,
            min: 10.0,
            min_raw: 10,
        }
    }

    /// Returns the supported coarse gain values (`LIST_GAIN_COARSE`).
    #[must_use]
    pub const fn list_coarse_gains(&self) -> &'static [u32] {
        scaling::COARSE_GAINS
    }

    /// Returns the configured fine-gain range (`LIST_GAIN_FINE`).
    #[tracing::instrument(skip(self))]
    pub async fn list_fine_gain_range(&self) -> FineGainRange {
        let min_index = self.digi.lock_protocol().await.min_gain();
        let max_index = scaling::MAX_FINE_GAIN_INDEX;
        FineGainRange {
            max_index,
            max_value: scaling::decode_fine_gain(max_index),
            min_index,
            min_value: scaling::decode_fine_gain(min_index),
        }
    }

    /// Returns the static `LIST_CORRECTION_FLATTOP` range (`-1.0..=0.992`, raw `0..=255`).
    #[must_use]
    pub const fn list_flattop_corrections(&self) -> StepRange {
        StepRange {
            max: 0.992,
            max_raw: 255,
            min: -1.0,
            min_raw: 0,
        }
    }

    /// Returns the static sample ROI bit names (`LIST_ROI_SAMPLE`).
    #[must_use]
    pub const fn list_roi_sample(&self) -> &'static [&'static str] {
        scaling::SAMPLE_ROIS
    }

    /// Returns the static `LIST_SHAPING_CUSP` range (`1.0..=1.0`, raw `10..=10`).
    #[must_use]
    pub const fn list_shaping_cusp(&self) -> StepRange {
        StepRange {
            max: 1.0,
            max_raw: 10,
            min: 1.0,
            min_raw: 10,
        }
    }

    /// Returns the static `LIST_SHAPING_FLATTOP` range (`0.3..=2.4`, raw `3..=24`).
    #[must_use]
    pub const fn list_shaping_flattops(&self) -> StepRange {
        StepRange {
            max: 2.4,
            max_raw: 24,
            min: 0.3,
            min_raw: 3,
        }
    }

    /// Returns the static `LIST_SHAPING_RISETIME` range (`0.8..=23.0`, raw `4..=115`).
    #[must_use]
    pub const fn list_shaping_risetimes(&self) -> StepRange {
        StepRange {
            max: 23.0,
            max_raw: 115,
            min: 0.8,
            min_raw: 4,
        }
    }

    /// Returns the static sample trigger source names (`LIST_TRIGGER_SAMPLE`).
    #[must_use]
    pub const fn list_trigger_sample(&self) -> &'static [&'static str] {
        scaling::SAMPLE_TRIGGERS
    }

    // --- Operating mode ---

    /// Queries the current operating mode (`SHOW_MODE`, `0x0083`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn operating_mode(&self) -> Result<OperatingMode, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_MODE)
            .await?;
        Ok(OperatingMode::from_wire(raw))
    }

    /// Queries whether optimization is needed via `SHOW_STATUS` (`0x0093`, bit 5).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn optimize_needed(&self) -> Result<bool, DigiDartError> {
        Ok(self.digi.status().await?.optimize_needed())
    }

    // --- Pole-zero (PZ) ---

    /// Queries pole-zero enable state and manual value (`SHOW_PZADJUST`, `0x0089`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn pole_zero(&self) -> Result<PoleZeroState, DigiDartError> {
        let (enabled, value) = self
            .digi
            .lock_protocol()
            .await
            .query_2u32(opcodes::SHOW_PZADJUST)
            .await?;
        Ok(PoleZeroState {
            enabled: enabled != 0,
            value,
        })
    }

    /// Queries whether the pile-up rejector is enabled (USB only, `SHOW_PUR` `0x0129`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on RS-232, or transport, protocol, or
    /// firmware errors on USB.
    #[tracing::instrument(skip(self))]
    pub async fn pur_enabled(&self) -> Result<bool, DigiDartError> {
        require_usb(self.digi.transport_kind(), "SHOW_PUR (0x0129)")?;
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_PUR)
            .await?;
        Ok(raw != 0)
    }

    /// Queries whether automatic pole-zero is enabled (`SHOW_PZADJUST_AUTOMATIC`, `0x008A`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn pz_auto_enabled(&self) -> Result<bool, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_PZADJUST_AUTOMATIC)
            .await?;
        Ok(raw != 0)
    }

    /// Queries the pole-zero delay flag (`SHOW_PZADJUST_DELAY`, `0x008B`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn pz_delay(&self) -> Result<bool, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_PZADJUST_DELAY)
            .await?;
        Ok(raw != 0)
    }

    /// Queries whether pole-zero adjustment is needed via `SHOW_STATUS` (`0x0093`, bit 4).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn pz_needed(&self) -> Result<bool, DigiDartError> {
        Ok(self.digi.status().await?.pole_zero_needed())
    }

    /// Reads the oscilloscope sample buffer via `READ_DATA` (`0x00BB`).
    ///
    /// When `length` is `None`, queries [`Self::sample_length`] first and reads `0..length`.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn read_sample_buffer(&self, length: Option<u32>) -> Result<Vec<u32>, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let count = match length {
            Some(len) => len,
            None => proto.query_u32(opcodes::SHOW_LENGTH_SAMPLE).await?,
        };
        if count == 0 {
            return Ok(Vec::new());
        }
        let Ok(expected_len) = usize::try_from(count) else {
            return Err(DigiDartError::InvalidParameter(format!(
                "sample buffer length {count} exceeds platform usize::MAX"
            )));
        };
        let words = proto.read_channels(0, count).await?;
        drop(proto);
        if words.len() != expected_len {
            return Err(DigiDartError::Protocol(format!(
                "unexpected sample buffer word count from transport: expected {expected_len}, got {}",
                words.len()
            )));
        }
        Ok(words)
    }

    /// Reads up to 64 raw bytes from the block-cached `SHOW_SPECTRUM_RAW` buffer (USB only, `0x0126`).
    ///
    /// Fetches a 4096-byte (1024-word) block when `block_idx` is not currently cached.
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on RS-232, [`DigiDartError::InvalidParameter`]
    /// if `byte_offset >= 4096` or `block_idx << 10` overflows `u32`, or transport, protocol, or
    /// firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn read_spectrum_raw(
        &self,
        block_idx: u32,
        byte_offset: u16,
    ) -> Result<Vec<u8>, DigiDartError> {
        require_usb(self.digi.transport_kind(), "SHOW_SPECTRUM_RAW (0x0126)")?;
        let offset = usize::from(byte_offset);
        if offset >= opcodes::RAW_SPECTRUM_BLOCK_BYTES {
            return Err(DigiDartError::InvalidParameter(format!(
                "raw spectrum byte offset {offset} out of bounds (expected 0..{})",
                opcodes::RAW_SPECTRUM_BLOCK_BYTES
            )));
        }
        let start_word = block_idx
            .checked_mul(opcodes::RAW_SPECTRUM_BLOCK_WORDS)
            .ok_or_else(|| {
                DigiDartError::InvalidParameter(format!(
                    "raw spectrum block index {block_idx} overflows u32 word offset"
                ))
            })?;

        let end = (offset + 64).min(opcodes::RAW_SPECTRUM_BLOCK_BYTES);
        let mut proto = self.digi.lock_protocol().await;
        if let Some((cached_idx, data)) = proto.sample_block_cache()
            && cached_idx == block_idx
            && data.len() == opcodes::RAW_SPECTRUM_BLOCK_BYTES
            && let Some(cached_slice) = data.get(offset..end)
        {
            return Ok(cached_slice.to_vec());
        }

        let mut req = [0_u8; 8];
        req[0..4].copy_from_slice(&start_word.to_be_bytes());
        req[4..8].copy_from_slice(&opcodes::RAW_SPECTRUM_BLOCK_WORDS.to_be_bytes());
        // USB bulk spectrum reads use a 4-byte response header; Transport::exchange prepends 2 bytes
        // for (macro_code, micro_code), so pass 2 + 4096 = 4098 payload bytes to read
        // 4100 bytes total. Exchange directly on the transport because both query_bytes
        // and ProtocolClient::raw_exchange call record_outcome on macro = 0 | 1 | 3, and
        // USB bulk spectrum reads do not classify rx[0..2] as warnings or power-up alerts.
        let expected_payload_len = 2 + opcodes::RAW_SPECTRUM_BLOCK_BYTES;
        let resp = proto
            .transport_mut()
            .exchange(
                opcodes::SHOW_SPECTRUM_RAW,
                &req,
                expected_payload_len,
                RetryPolicy::Idempotent,
            )
            .await?;
        if resp.macro_code >= 0x80 {
            return Err(DigiDartError::Firmware(FirmwareError::new(
                resp.macro_code,
                resp.micro_code,
            )));
        }
        let Some(block_slice) = resp.payload.get(2..expected_payload_len) else {
            return Err(DigiDartError::Protocol(format!(
                "short response payload for opcode 0x{:04X}: expected at least {expected_payload_len} bytes, got {}",
                opcodes::SHOW_SPECTRUM_RAW,
                resp.payload.len()
            )));
        };
        let slice = block_slice
            .get(offset..end)
            .ok_or_else(|| {
                DigiDartError::Protocol(format!(
                    "raw spectrum slice {offset}..{end} out of bounds for {}-byte block",
                    block_slice.len()
                ))
            })?
            .to_vec();
        let block = block_slice.to_vec();
        proto.set_sample_block_cache(block_idx, block);
        drop(proto);
        Ok(slice)
    }

    /// Queries the sample ROI bitmask (`SHOW_ROI_SAMPLE`, `0x008D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn roi_sample(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_ROI_SAMPLE)
            .await
    }

    /// Triggers an oscilloscope sample acquisition (`SAMPLE`, `0x0026`).
    ///
    /// Unconditionally invalidates the local `SHOW_SPECTRUM_RAW` block cache even if the
    /// wire exchange returns an error.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn sample(&self) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let res = proto.cmd_0(opcodes::SAMPLE, RetryPolicy::WriteOnly).await;
        proto.clear_sample_block_cache();
        drop(proto);
        res
    }

    /// Queries the oscilloscope sample buffer length (`SHOW_LENGTH_SAMPLE`, `0x007C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn sample_length(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_LENGTH_SAMPLE)
            .await
    }

    /// Sets the BLR rate (`SET_BLRESTORE`, `0x0027`, valid `10.0..=100.0`, step `1.0`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `value` is outside `10.0..=100.0` or
    /// non-finite, or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_blr(&self, value: f64) -> Result<RoundedOutcome<f64>, DigiDartError> {
        if !scaling::validate_minmax(22, value) {
            return Err(DigiDartError::InvalidParameter(format!(
                "BLR value {value} out of bounds (expected 10.0..=100.0)"
            )));
        }
        let step = scaling::encode_blrestore(value);
        let mut proto = self.digi.lock_protocol().await;
        let outcome = proto
            .cmd_u32(opcodes::SET_BLRESTORE, step.raw, RetryPolicy::WriteOnly)
            .await?;
        let rounded_outcome = apply_rounded(&mut proto, outcome, step.rounded);
        drop(proto);
        Ok(RoundedOutcome::from_outcome(step.value, rounded_outcome))
    }

    /// Enables or disables automatic BLR (`ENABLE_BLRESTORE_AUTOMATIC` / `DISABLE_BLRESTORE_AUTOMATIC`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_blr_auto(&self, enabled: bool) -> Result<CommandOutcome, DigiDartError> {
        let opcode = if enabled {
            opcodes::ENABLE_BLRESTORE_AUTOMATIC
        } else {
            opcodes::DISABLE_BLRESTORE_AUTOMATIC
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the coarse gain (`SET_GAIN_COARSE`, `0x0034`; allowed: `1, 2, 4, 8, 16, 32`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `gain` is not in [`scaling::COARSE_GAINS`],
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_coarse_gain(&self, gain: u32) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::COARSE_GAINS.contains(&gain) {
            return Err(DigiDartError::InvalidParameter(format!(
                "coarse gain {gain} not supported (expected one of {:?})",
                scaling::COARSE_GAINS
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_GAIN_COARSE, gain, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the combined correction value (`SET_CORRECTION_ALL`, `0x0028`, `-1.0..=127/128`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `value` is non-finite, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_correction_all(
        &self,
        value: f64,
    ) -> Result<RoundedOutcome<f64>, DigiDartError> {
        require_finite("correction all", value)?;
        let step = scaling::encode_correction_flattop(value);
        let mut proto = self.digi.lock_protocol().await;
        let outcome = proto
            .cmd_u32(
                opcodes::SET_CORRECTION_ALL,
                step.raw,
                RetryPolicy::WriteOnly,
            )
            .await?;
        let rounded_outcome = apply_rounded(&mut proto, outcome, step.rounded);
        drop(proto);
        Ok(RoundedOutcome::from_outcome(step.value, rounded_outcome))
    }

    /// Sets the charge-collection delay in microseconds (`SET_DELAY_COLLECTION`, `0x0030`).
    ///
    /// On USB: `0.2..=6.3` step `0.1`, sends `idx + 2`.
    /// On RS-232: `0.25..=1.6` step `0.05`, sends `idx`.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `us` is non-finite, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_delay_collection(
        &self,
        us: f64,
    ) -> Result<RoundedOutcome<f64>, DigiDartError> {
        require_finite("delay collection", us)?;
        let mut proto = self.digi.lock_protocol().await;
        let step = scaling::encode_delay_collection(us, proto.kind());
        let outcome = proto
            .cmd_u32(
                opcodes::SET_DELAY_COLLECTION,
                step.raw,
                RetryPolicy::WriteOnly,
            )
            .await?;
        let rounded_outcome = apply_rounded(&mut proto, outcome, step.rounded);
        drop(proto);
        Ok(RoundedOutcome::from_outcome(step.value, rounded_outcome))
    }

    /// Sets the sample delay in samples (`SET_DELAY_SAMPLE`, `0x0031`, valid `0..=65_535`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `samples > 65_535`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_delay_sample(&self, samples: u32) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(12, f64::from(samples)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "sample delay {samples} out of bounds (expected 0..=65535)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_DELAY_SAMPLE, samples, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the fine gain (`SET_GAIN_FINE`, `0x0036`) with transport-aware clamping and rounding.
    ///
    /// On USB, values below `min_gain / 196608.0` clamp to `min_gain` and set warning bit `0x40`
    /// (`value_rounded()`). On RS-232, the minimum clamps to `0`.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `gain` is non-finite, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_fine_gain(&self, gain: f64) -> Result<RoundedOutcome<f64>, DigiDartError> {
        require_finite("fine gain", gain)?;
        let mut proto = self.digi.lock_protocol().await;
        let step = scaling::encode_fine_gain(gain, proto.min_gain(), proto.kind());
        let outcome = proto
            .cmd_u32(opcodes::SET_GAIN_FINE, step.raw, RetryPolicy::WriteOnly)
            .await?;
        let rounded_outcome = apply_rounded(&mut proto, outcome, step.rounded);
        drop(proto);
        Ok(RoundedOutcome::from_outcome(step.value, rounded_outcome))
    }

    /// Sets the flattop tilt correction (`SET_CORRECTION_FLATTOP`, `0x0029`, `-1.0..=127/128`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `value` is non-finite, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_flattop_correction(
        &self,
        value: f64,
    ) -> Result<RoundedOutcome<f64>, DigiDartError> {
        require_finite("flattop correction", value)?;
        let step = scaling::encode_correction_flattop(value);
        let mut proto = self.digi.lock_protocol().await;
        let outcome = proto
            .cmd_u32(
                opcodes::SET_CORRECTION_FLATTOP,
                step.raw,
                RetryPolicy::WriteOnly,
            )
            .await?;
        let rounded_outcome = apply_rounded(&mut proto, outcome, step.rounded);
        drop(proto);
        Ok(RoundedOutcome::from_outcome(step.value, rounded_outcome))
    }

    /// Sets the frontend bypass setting (`SET_FRONTEND_BYPASS`, `0x00BC`, valid `0..=255`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `value > 255`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_frontend_bypass(&self, value: u32) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(13, f64::from(value)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "frontend bypass {value} out of bounds (expected 0..=255)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_FRONTEND_BYPASS, value, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the amplifier input polarity (`SET_GAIN_POSITIVE` `0x0038` / `SET_GAIN_NEGATIVE` `0x0037`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_input_polarity(
        &self,
        polarity: Polarity,
    ) -> Result<CommandOutcome, DigiDartError> {
        let opcode = match polarity {
            Polarity::Positive => opcodes::SET_GAIN_POSITIVE,
            Polarity::Negative => opcodes::SET_GAIN_NEGATIVE,
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Switches to PHA mode by sending `CLEAR_ALL` (`0x0003`) followed by `SET_MODE_PHA` (`0x0042`).
    ///
    /// The two commands are not transactional: if `SET_MODE_PHA` fails, `CLEAR_ALL` has already
    /// executed on the device. Unconditionally invalidates the local `SHOW_SPECTRUM_RAW` block
    /// cache even if the wire exchange returns an error.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_mode_pha(&self) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let first_res = proto
            .cmd_0(opcodes::CLEAR_ALL, RetryPolicy::WriteOnly)
            .await;
        proto.clear_sample_block_cache();
        let first = first_res?;
        let second = proto
            .cmd_0(opcodes::SET_MODE_PHA, RetryPolicy::WriteOnly)
            .await?;
        drop(proto);
        Ok(merge_outcomes(first, second))
    }

    /// Switches to oscilloscope sample mode by sending `CLEAR_ALL` (`0x0003`) followed by
    /// `SET_MODE_SAMPLE` (`0x0044`).
    ///
    /// The two commands are not transactional: if `SET_MODE_SAMPLE` fails, `CLEAR_ALL` has already
    /// executed on the device. Unconditionally invalidates the local `SHOW_SPECTRUM_RAW` block
    /// cache even if the wire exchange returns an error.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_mode_sample(&self) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let first_res = proto
            .cmd_0(opcodes::CLEAR_ALL, RetryPolicy::WriteOnly)
            .await;
        proto.clear_sample_block_cache();
        let first = first_res?;
        let second = proto
            .cmd_0(opcodes::SET_MODE_SAMPLE, RetryPolicy::WriteOnly)
            .await?;
        drop(proto);
        Ok(merge_outcomes(first, second))
    }

    /// Enables or disables the optimize-needed flag (`ENABLE_OPTIMIZE_NEEDED` / `DISABLE_OPTIMIZE_NEEDED`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_optimize_needed(&self, needed: bool) -> Result<CommandOutcome, DigiDartError> {
        let opcode = if needed {
            opcodes::ENABLE_OPTIMIZE_NEEDED
        } else {
            opcodes::DISABLE_OPTIMIZE_NEEDED
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the manual pole-zero value (`SET_PZADJUST`, `0x0046`, valid `0..=4095`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `value > 4095`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_pole_zero(&self, value: u32) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(7, f64::from(value)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "pole-zero value {value} out of bounds (expected 0..=4095)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_PZADJUST, value, RetryPolicy::WriteOnly)
            .await
    }

    /// Enables or disables the pile-up rejector (USB only, `ENABLE_PUR` / `DISABLE_PUR`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on RS-232, or transport, protocol, or
    /// firmware errors on USB.
    #[tracing::instrument(skip(self))]
    pub async fn set_pur_enabled(&self, enabled: bool) -> Result<CommandOutcome, DigiDartError> {
        require_usb(self.digi.transport_kind(), "ENABLE_PUR/DISABLE_PUR")?;
        let opcode = if enabled {
            opcodes::ENABLE_PUR
        } else {
            opcodes::DISABLE_PUR
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Enables or disables automatic pole-zero (`ENABLE_PZADJUST_AUTOMATIC` / `DISABLE_PZADJUST_AUTOMATIC`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_pz_auto(&self, enabled: bool) -> Result<CommandOutcome, DigiDartError> {
        let opcode = if enabled {
            opcodes::ENABLE_PZADJUST_AUTOMATIC
        } else {
            opcodes::DISABLE_PZADJUST_AUTOMATIC
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the pole-zero delay (`SET_PZADJUST_DELAY`, `0x0047`, valid `0..=65_535`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `delay > 65_535`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_pz_delay(&self, delay: u32) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(12, f64::from(delay)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "pole-zero delay {delay} out of bounds (expected 0..=65535)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_PZADJUST_DELAY, delay, RetryPolicy::WriteOnly)
            .await
    }

    /// Enables or disables the pole-zero-needed flag (`ENABLE_PZADJUST_NEEDED` / `DISABLE_PZADJUST_NEEDED`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_pz_needed(&self, needed: bool) -> Result<CommandOutcome, DigiDartError> {
        let opcode = if needed {
            opcodes::ENABLE_PZADJUST_NEEDED
        } else {
            opcodes::DISABLE_PZADJUST_NEEDED
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the sample ROI bitmask (`SET_ROI_SAMPLE`, `0x0049`, valid `0..=512`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `mask > 512`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_roi_sample(&self, mask: u32) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(15, f64::from(mask)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "sample ROI mask {mask} out of bounds (expected 0..=512)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_ROI_SAMPLE, mask, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the oscilloscope sample buffer length (`SET_LENGTH_SAMPLE`, `0x003D`, valid `256..=4096`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `length` is outside `256..=4096`, or
    /// transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_sample_length(&self, length: u32) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(19, f64::from(length)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "sample length {length} out of bounds (expected 256..=4096)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_LENGTH_SAMPLE, length, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the shaping flattop width in microseconds (`SET_SHAPING_FLATTOP`, `0x004A`).
    ///
    /// Quantizes into `0.3..=2.4` µs (step `0.1` µs, wire `idx + 3`) and sets warning bit `0x40`
    /// if rounded or clamped.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `us` is non-finite, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_shaping_flattop(&self, us: f64) -> Result<RoundedOutcome<f64>, DigiDartError> {
        require_finite("shaping flattop", us)?;
        let step = scaling::encode_shaping_flattop(us);
        let mut proto = self.digi.lock_protocol().await;
        let outcome = proto
            .cmd_u32(
                opcodes::SET_SHAPING_FLATTOP,
                step.raw,
                RetryPolicy::WriteOnly,
            )
            .await?;
        let rounded_outcome = apply_rounded(&mut proto, outcome, step.rounded);
        drop(proto);
        Ok(RoundedOutcome::from_outcome(step.value, rounded_outcome))
    }

    /// Sets the shaping rise time in microseconds (`SET_SHAPING_RISETIME`, `0x004B`).
    ///
    /// Quantizes into `0.8..=23.0` µs (step `0.2` µs, wire `idx + 4`) and sets warning bit `0x40`
    /// if rounded or clamped.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `us` is non-finite, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_shaping_risetime(
        &self,
        us: f64,
    ) -> Result<RoundedOutcome<f64>, DigiDartError> {
        require_finite("shaping risetime", us)?;
        let step = scaling::encode_shaping_risetime(us);
        let mut proto = self.digi.lock_protocol().await;
        let outcome = proto
            .cmd_u32(
                opcodes::SET_SHAPING_RISETIME,
                step.raw,
                RetryPolicy::WriteOnly,
            )
            .await?;
        let rounded_outcome = apply_rounded(&mut proto, outcome, step.rounded);
        drop(proto);
        Ok(RoundedOutcome::from_outcome(step.value, rounded_outcome))
    }

    /// Enables or disables automatic threshold tracking (`ENABLE_THRESHOLD_AUTOMATIC` / `DISABLE_THRESHOLD_AUTOMATIC`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_threshold_auto_enabled(
        &self,
        enabled: bool,
    ) -> Result<CommandOutcome, DigiDartError> {
        let opcode = if enabled {
            opcodes::ENABLE_THRESHOLD_AUTOMATIC
        } else {
            opcodes::DISABLE_THRESHOLD_AUTOMATIC
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the negative threshold value (`SET_THRESHOLD_NEGATIVE`, `0x0050`, valid `-8_388_608..=0`).
    ///
    /// On USB, negates `value` (`-value`) before big-endian encoding. On RS-232, transmits
    /// `value as u32` without negating.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `value` is outside `-8_388_608..=0`, or
    /// transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_threshold_negative(
        &self,
        value: i32,
    ) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(20, f64::from(value)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "negative threshold {value} out of bounds (expected -8388608..=0)"
            )));
        }
        let mut proto = self.digi.lock_protocol().await;
        let wire_word = match proto.kind() {
            TransportKind::Usb => value.wrapping_neg().cast_unsigned(),
            TransportKind::Serial => value.cast_unsigned(),
        };
        let outcome = proto
            .cmd_u32(
                opcodes::SET_THRESHOLD_NEGATIVE,
                wire_word,
                RetryPolicy::WriteOnly,
            )
            .await;
        drop(proto);
        outcome
    }

    /// Sets the positive threshold value (`SET_THRESHOLD_POSITIVE`, `0x0051`, valid `0..=16_777_215`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `value > 16_777_215`, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_threshold_positive(
        &self,
        value: u32,
    ) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(14, f64::from(value)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "positive threshold {value} out of bounds (expected 0..=16777215)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(
                opcodes::SET_THRESHOLD_POSITIVE,
                value,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the sample trigger threshold (`SET_THRESHOLD_SAMPLE`, `0x0052`) using the piecewise
    /// fractional/integer scaling in [`scaling::encode_threshold_sample`].
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `value` is non-finite, or transport,
    /// protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_threshold_sample(
        &self,
        value: f64,
    ) -> Result<RoundedOutcome<f64>, DigiDartError> {
        require_finite("sample threshold", value)?;
        let step = scaling::encode_threshold_sample(value);
        let mut proto = self.digi.lock_protocol().await;
        let outcome = proto
            .cmd_u32(
                opcodes::SET_THRESHOLD_SAMPLE,
                step.raw,
                RetryPolicy::WriteOnly,
            )
            .await?;
        let rounded_outcome = apply_rounded(&mut proto, outcome, step.rounded);
        drop(proto);
        Ok(RoundedOutcome::from_outcome(step.value, rounded_outcome))
    }

    /// Enables or disables the sample trigger threshold (`ENABLE_THRESHOLD_SAMPLE` / `DISABLE_THRESHOLD_SAMPLE`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_threshold_sample_enabled(
        &self,
        enabled: bool,
    ) -> Result<CommandOutcome, DigiDartError> {
        let opcode = if enabled {
            opcodes::ENABLE_THRESHOLD_SAMPLE
        } else {
            opcodes::DISABLE_THRESHOLD_SAMPLE
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the sample trigger source (`SET_TRIGGER_SAMPLE`, `0x0055`, valid `0..=3`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `trigger` encodes a value above `3`,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_trigger_sample(
        &self,
        trigger: SampleTrigger,
    ) -> Result<CommandOutcome, DigiDartError> {
        let code = match trigger {
            SampleTrigger::Lld => 0,
            SampleTrigger::Pkd => 1,
            SampleTrigger::Random => 2,
            SampleTrigger::Gate => 3,
            SampleTrigger::Unknown(raw) if scaling::validate_minmax(17, f64::from(raw)) => raw,
            SampleTrigger::Unknown(raw) => {
                return Err(DigiDartError::InvalidParameter(format!(
                    "sample trigger code {raw} out of bounds (expected 0..=3)"
                )));
            }
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_TRIGGER_SAMPLE, code, RetryPolicy::WriteOnly)
            .await
    }

    /// Returns the fixed shaping cusp compatibility value (`1.0`, matching `SHOW_SHAPING_CUSP`).
    #[must_use]
    pub const fn shaping_cusp(&self) -> f64 {
        1.0
    }

    /// Queries the shaping flattop width in microseconds (`SHOW_SHAPING_FLATTOP`, `0x008E`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn shaping_flattop(&self) -> Result<f64, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_SHAPING_FLATTOP)
            .await?;
        Ok(scaling::decode_shaping_flattop(raw))
    }

    // --- Shaping & flattop correction ---

    /// Queries the shaping rise time in microseconds (`SHOW_SHAPING_RISETIME`, `0x008F`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn shaping_risetime(&self) -> Result<f64, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_SHAPING_RISETIME)
            .await?;
        Ok(scaling::decode_shaping_risetime(raw))
    }

    /// Sends the no-arg `SHOW_CORRECTION_ALL` (`0x0065`) command (status-only response).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn show_correction_all(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::SHOW_CORRECTION_ALL, RetryPolicy::WriteOnly)
            .await
    }

    /// Starts automatic pole-zero adjustment (`START_PZADJUST_AUTOMATIC`, `0x00A8`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn start_auto_pz(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::START_PZADJUST_AUTOMATIC, RetryPolicy::WriteOnly)
            .await
    }

    /// Starts automatic flattop optimization (`START_FLATTOP_AUTOMATIC`, `0x00A6`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn start_flattop_auto(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::START_FLATTOP_AUTOMATIC, RetryPolicy::WriteOnly)
            .await
    }

    // --- Optimizer & PUR ---

    /// Starts automatic shaping optimization (`START_OPTIMIZE`, `0x00A7`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn start_optimize(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::START_OPTIMIZE, RetryPolicy::WriteOnly)
            .await
    }

    /// Stops automatic pole-zero adjustment (`STOP_PZADJUST_AUTOMATIC`, `0x00AB`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn stop_auto_pz(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::STOP_PZADJUST_AUTOMATIC, RetryPolicy::WriteOnly)
            .await
    }

    /// Stops optimization (`STOP_OPTIMIZE`, `0x00AA`).
    ///
    /// On USB, also sends `STOP_PZADJUST_AUTOMATIC` (`0x00AB`) immediately afterward.
    /// On RS-232, sends `0x00AA` only.
    ///
    /// On USB the two commands are not transactional: if `0x00AB` fails, `0x00AA` has already
    /// executed on the device.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn stop_optimize(&self) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let first = proto
            .cmd_0(opcodes::STOP_OPTIMIZE, RetryPolicy::WriteOnly)
            .await?;
        if proto.kind() == TransportKind::Usb {
            let second = proto
                .cmd_0(opcodes::STOP_PZADJUST_AUTOMATIC, RetryPolicy::WriteOnly)
                .await?;
            drop(proto);
            Ok(merge_outcomes(first, second))
        } else {
            drop(proto);
            Ok(first)
        }
    }

    /// Stub matching `TEST_PZADJUST` (`173`): returns firmware error `0x83/0x85` (`UnsupportedCommand`).
    ///
    /// # Errors
    /// Always returns [`DigiDartError::Firmware`] with `macro_code = 131, micro_code = 133`
    /// (`UnsupportedCommand`) on both USB and RS-232.
    #[tracing::instrument(skip(self, _mask))]
    pub async fn test_pz(&self, _mask: u32) -> Result<CommandOutcome, DigiDartError> {
        Err(DigiDartError::Firmware(FirmwareError::new(131, 133)))
    }

    /// Queries whether automatic threshold tracking is enabled (`SHOW_THRESHOLD_AUTOMATIC`, `0x0094`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn threshold_auto_enabled(&self) -> Result<bool, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_THRESHOLD_AUTOMATIC)
            .await?;
        Ok(raw != 0)
    }

    /// Queries the negative threshold value (`SHOW_THRESHOLD_NEGATIVE`, `0x0095`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn threshold_negative(&self) -> Result<i32, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_THRESHOLD_NEGATIVE)
            .await?;
        Ok(raw.cast_signed())
    }

    /// Queries the positive threshold value (`SHOW_THRESHOLD_POSITIVE`, `0x0096`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn threshold_positive(&self) -> Result<i32, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_THRESHOLD_POSITIVE)
            .await?;
        Ok(raw.cast_signed())
    }

    /// Queries the sample trigger threshold enable flag and value (`SHOW_THRESHOLD_SAMPLE`, `0x0097`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn threshold_sample(&self) -> Result<SampleThreshold, DigiDartError> {
        let (enabled, value) = self
            .digi
            .lock_protocol()
            .await
            .query_2u32(opcodes::SHOW_THRESHOLD_SAMPLE)
            .await?;
        Ok(SampleThreshold {
            enabled: enabled != 0,
            value: value.cast_signed(),
        })
    }

    /// Queries whether the sample trigger threshold is enabled (`SHOW_THRESHOLD_SAMPLE`, `0x0097`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn threshold_sample_enabled(&self) -> Result<bool, DigiDartError> {
        Ok(self.threshold_sample().await?.enabled)
    }

    /// Queries the sample trigger source (`SHOW_TRIGGER_SAMPLE`, `0x00BA`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn trigger_sample(&self) -> Result<SampleTrigger, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_TRIGGER_SAMPLE)
            .await?;
        Ok(SampleTrigger::from_wire(raw))
    }

    /// Evaluates `VERIFY_CORRECTION_FLATTOP` locally (step `1/128` in `-1.0..=127/128`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `base` is non-finite or `steps` is
    /// outside `-128..=127`.
    pub fn verify_flattop_correction(&self, base: f64, steps: i32) -> Result<f64, DigiDartError> {
        validate_verify_args("flattop correction", base, steps)?;
        Ok(scaling::verify_correction_flattop(base, f64::from(steps)))
    }

    /// Evaluates `VERIFY_SHAPING_FLATTOP` locally (step `0.1` µs in `0.3..=2.4`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `base_us` is non-finite or `steps` is
    /// outside `-128..=127`.
    pub fn verify_shaping_flattop(&self, base_us: f64, steps: i32) -> Result<f64, DigiDartError> {
        validate_verify_args("shaping flattop", base_us, steps)?;
        Ok(scaling::verify_shaping_flattop(base_us, f64::from(steps)))
    }

    /// Evaluates `VERIFY_SHAPING_RISETIME` locally (step `0.1` µs, **not** `0.2` µs).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `base_us` is non-finite or `steps` is
    /// outside `-128..=127`.
    pub fn verify_shaping_risetime(&self, base_us: f64, steps: i32) -> Result<f64, DigiDartError> {
        validate_verify_args("shaping risetime", base_us, steps)?;
        Ok(scaling::verify_shaping_risetime(base_us, f64::from(steps)))
    }
}

const fn apply_rounded<T: Transport>(
    proto: &mut ProtocolClient<T>,
    mut outcome: CommandOutcome,
    rounded: bool,
) -> CommandOutcome {
    if rounded {
        proto.add_warning_bits(VALUE_ROUNDED_BIT);
        outcome.warnings = FirmwareWarnings::from_raw(outcome.warnings.raw() | VALUE_ROUNDED_BIT);
    }
    outcome
}

fn require_finite(label: &str, value: f64) -> Result<(), DigiDartError> {
    if !value.is_finite() {
        return Err(DigiDartError::InvalidParameter(format!(
            "{label} must be finite (got {value})"
        )));
    }
    Ok(())
}

fn validate_verify_args(label: &str, base: f64, steps: i32) -> Result<(), DigiDartError> {
    require_finite(label, base)?;
    if !scaling::validate_minmax(24, f64::from(steps)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "{label} step offset {steps} out of bounds (expected -128..=127)"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::FirmwareErrorKind;
    use crate::transport::DigiDartModel;
    use crate::transport::mock::{MockTransport, RecordedExchange};

    #[tokio::test]
    async fn amplifier_blr_and_pz_controls() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = usb.handle();
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // blr_auto
        handle.push_exchange_raw(0, 0, vec![]); // set_blr_auto(false)
        handle.push_exchange_raw(0, 0, 10_u32.to_be_bytes().to_vec()); // blr -> 20.0
        handle.push_exchange_raw(0, 0, vec![]); // set_blr(20.0) -> raw 10
        let mut pz_rx = 1_u32.to_be_bytes().to_vec();
        pz_rx.extend_from_slice(&1234_u32.to_be_bytes());
        handle.push_exchange_raw(0, 0, pz_rx); // pole_zero
        handle.push_exchange_raw(0, 0, vec![]); // set_pole_zero
        handle.push_exchange_raw(0, 0, vec![]); // start_auto_pz
        handle.push_exchange_raw(0, 0, vec![]); // stop_auto_pz
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // pz_auto_enabled
        handle.push_exchange_raw(0, 0, vec![]); // set_pz_auto(true)
        handle.push_exchange_raw(
            0,
            0,
            [0_u32, 0, 0, 1_u32 << 4_u32]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        ); // pz_needed
        handle.push_exchange_raw(0, 0, vec![]); // set_pz_needed(false)

        let dart = DigiDart::from_transport(usb);
        let amp = dart.amplifier();
        assert!(amp.blr_auto().await.unwrap());
        amp.set_blr_auto(false).await.unwrap();
        assert!((amp.blr().await.unwrap() - 20.0_f64).abs() < 1e-9_f64);
        assert!(matches!(
            amp.set_blr(5.0).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!((amp.set_blr(20.0).await.unwrap().value - 20.0_f64).abs() < 1e-9_f64);
        assert_eq!(amp.list_blr().min_raw, 10);

        assert_eq!(
            amp.pole_zero().await.unwrap(),
            PoleZeroState {
                enabled: true,
                value: 1234
            }
        );
        assert!(matches!(
            amp.set_pole_zero(4096).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        amp.set_pole_zero(1500).await.unwrap();
        amp.start_auto_pz().await.unwrap();
        amp.stop_auto_pz().await.unwrap();
        assert!(amp.pz_auto_enabled().await.unwrap());
        amp.set_pz_auto(true).await.unwrap();
        assert!(amp.pz_needed().await.unwrap());
        amp.set_pz_needed(false).await.unwrap();
        let err = amp.test_pz(0).await.unwrap_err();
        assert_eq!(err, DigiDartError::Firmware(FirmwareError::new(131, 133)));
        if let DigiDartError::Firmware(fw) = err {
            assert_eq!(fw.kind, FirmwareErrorKind::UnsupportedCommand);
        }

        let log = handle.recorded_exchanges();
        assert_eq!(exchange_at(&log, 3).opcode, opcodes::SET_BLRESTORE);
        assert_eq!(exchange_at(&log, 3).payload, 10_u32.to_be_bytes().to_vec());
    }

    #[tokio::test]
    async fn amplifier_coarse_fine_gain_and_polarity_usb_vs_serial() {
        // USB clamps fine gain below min_gain (88437) and sets warning bit 0x40
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_h = usb.handle();
        usb_h.push_exchange_raw(0, 0, 8_u32.to_be_bytes().to_vec());
        usb_h.push_exchange_raw(0, 0, vec![]);
        usb_h.push_exchange_raw(0, 0, 100_000_u32.to_be_bytes().to_vec());
        usb_h.push_exchange_raw(0, 0, vec![]); // clamped fine gain
        usb_h.push_exchange_raw(0, 0, vec![]); // exact fine gain
        usb_h.push_exchange_raw(0, 0, 0_u32.to_be_bytes().to_vec()); // NEG
        usb_h.push_exchange_raw(0, 0, vec![]); // POS
        usb_h.push_exchange_raw(0, 0, vec![]); // NEG

        let dart_usb = DigiDart::from_transport(usb);
        assert_eq!(dart_usb.amplifier().coarse_gain().await.unwrap(), 8);
        assert_eq!(
            dart_usb.amplifier().list_coarse_gains(),
            &[1, 2, 4, 8, 16, 32]
        );
        assert!(matches!(
            dart_usb.amplifier().set_coarse_gain(3).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        dart_usb.amplifier().set_coarse_gain(16).await.unwrap();

        let range = dart_usb.amplifier().list_fine_gain_range().await;
        assert_eq!(range.min_index, scaling::DEFAULT_MIN_GAIN);
        assert_eq!(range.max_index, scaling::MAX_FINE_GAIN_INDEX);

        assert!(
            (dart_usb.amplifier().fine_gain().await.unwrap() - (100_000.0_f64 / 196_608.0_f64))
                .abs()
                < 1e-12_f64
        );
        let clamped = dart_usb.amplifier().set_fine_gain(0.1).await.unwrap();
        assert!(clamped.warnings.value_rounded());
        assert!(dart_usb.last_warnings().await.value_rounded());
        assert!((clamped.value - (88_437.0_f64 / 196_608.0_f64)).abs() < 1e-12_f64);

        let exact_val = 100_000.0_f64 / 196_608.0_f64;
        let exact = dart_usb.amplifier().set_fine_gain(exact_val).await.unwrap();
        assert!(!exact.warnings.value_rounded());
        assert!(!dart_usb.last_warnings().await.value_rounded());

        assert!(matches!(
            dart_usb.amplifier().set_fine_gain(f64::NAN).await,
            Err(DigiDartError::InvalidParameter(_))
        ));

        assert_eq!(
            dart_usb.amplifier().input_polarity().await.unwrap(),
            Polarity::Negative
        );
        dart_usb
            .amplifier()
            .set_input_polarity(Polarity::Positive)
            .await
            .unwrap();
        dart_usb
            .amplifier()
            .set_input_polarity(Polarity::Negative)
            .await
            .unwrap();

        let ulog = usb_h.recorded_exchanges();
        assert_eq!(exchange_at(&ulog, 3).opcode, opcodes::SET_GAIN_FINE);
        assert_eq!(
            exchange_at(&ulog, 3).payload,
            88_437_u32.to_be_bytes().to_vec()
        );
        assert_eq!(
            exchange_at(&ulog, 4).payload,
            100_000_u32.to_be_bytes().to_vec()
        );
        assert_eq!(exchange_at(&ulog, 5).opcode, opcodes::SHOW_GAIN_POLARITY);
        assert_eq!(exchange_at(&ulog, 6).opcode, opcodes::SET_GAIN_POSITIVE);
        assert_eq!(exchange_at(&ulog, 7).opcode, opcodes::SET_GAIN_NEGATIVE);

        // RS-232 clamps fine gain min to 0, NOT min_gain
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let ser_h = ser.handle();
        ser_h.push_exchange_raw(0, 0, vec![]);
        let dart_ser = DigiDart::from_transport(ser);
        let low = dart_ser.amplifier().set_fine_gain(0.1).await.unwrap();
        assert!(low.value < (88_437.0_f64 / 196_608.0_f64));
        let slog = ser_h.recorded_exchanges();
        let sent_raw =
            u32::from_be_bytes(exchange_at(&slog, 0).payload.clone().try_into().unwrap());
        assert!(sent_raw < scaling::DEFAULT_MIN_GAIN);
    }

    #[tokio::test]
    async fn amplifier_optimize_pur_and_modes() {
        // USB: STOP_OPTIMIZE sends 0x00AA then 0x00AB; PUR works; modes send CLEAR_ALL first
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = usb.handle();
        handle.push_exchange_raw(0, 0, vec![]); // start_optimize
        handle.push_exchange_raw(0, 0, vec![]); // start_flattop_auto
        handle.push_exchange_raw(0, 8, vec![]); // stop_optimize part 1 (0x00AA) with warning
        handle.push_exchange_raw(0, 16, vec![]); // stop_optimize part 2 (0x00AB) with warning
        handle.push_exchange_raw(
            0,
            0,
            [0_u32, 0, 0, 1_u32 << 5_u32]
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect(),
        ); // optimize_needed
        handle.push_exchange_raw(0, 0, vec![]); // set_optimize_needed(true)
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // pur_enabled
        handle.push_exchange_raw(0, 0, vec![]); // set_pur_enabled(false)
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // operating_mode -> Sample
        handle.push_exchange_raw(0, 0, vec![]); // set_mode_pha CLEAR_ALL
        handle.push_exchange_raw(0, 0, vec![]); // set_mode_pha SET_MODE_PHA
        handle.push_exchange_raw(0, 0, vec![]); // set_mode_sample CLEAR_ALL
        handle.push_exchange_raw(0, 0, vec![]); // set_mode_sample SET_MODE_SAMPLE

        let dart = DigiDart::from_transport(usb);
        let amp = dart.amplifier();
        amp.start_optimize().await.unwrap();
        amp.start_flattop_auto().await.unwrap();
        let stop_opt = amp.stop_optimize().await.unwrap();
        assert!(stop_opt.warnings.not_optimized());
        assert!(stop_opt.warnings.not_pole_zeroed());
        assert!(amp.optimize_needed().await.unwrap());
        amp.set_optimize_needed(true).await.unwrap();

        assert!(amp.pur_enabled().await.unwrap());
        amp.set_pur_enabled(false).await.unwrap();
        assert_eq!(amp.operating_mode().await.unwrap(), OperatingMode::Sample);
        amp.set_mode_pha().await.unwrap();
        amp.set_mode_sample().await.unwrap();

        let log = handle.recorded_exchanges();
        assert_eq!(exchange_at(&log, 2).opcode, opcodes::STOP_OPTIMIZE);
        assert_eq!(
            exchange_at(&log, 3).opcode,
            opcodes::STOP_PZADJUST_AUTOMATIC
        );
        assert_eq!(exchange_at(&log, 6).opcode, opcodes::SHOW_PUR);
        assert_eq!(exchange_at(&log, 7).opcode, opcodes::DISABLE_PUR);
        assert_eq!(exchange_at(&log, 9).opcode, opcodes::CLEAR_ALL);
        assert_eq!(exchange_at(&log, 9).payload, Vec::<u8>::new());
        assert_eq!(exchange_at(&log, 10).opcode, opcodes::SET_MODE_PHA);
        assert_eq!(exchange_at(&log, 11).opcode, opcodes::CLEAR_ALL);
        assert_eq!(exchange_at(&log, 11).payload, Vec::<u8>::new());
        assert_eq!(exchange_at(&log, 12).opcode, opcodes::SET_MODE_SAMPLE);

        // RS-232: STOP_OPTIMIZE sends 0x00AA ONLY; PUR returns UnsupportedModel
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let sh = ser.handle();
        sh.push_exchange_raw(0, 0, vec![]);
        let sdart = DigiDart::from_transport(ser);
        sdart.amplifier().stop_optimize().await.unwrap();
        assert!(matches!(
            sdart.amplifier().pur_enabled().await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        assert!(matches!(
            sdart.amplifier().set_pur_enabled(true).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        let slog = sh.recorded_exchanges();
        assert_eq!(slog.len(), 1);
        assert_eq!(exchange_at(&slog, 0).opcode, opcodes::STOP_OPTIMIZE);
    }

    #[tokio::test]
    async fn amplifier_remaining_sample_pz_delay_and_bypass_controls() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // pz_delay
        handle.push_exchange_raw(0, 0, vec![]); // set_pz_delay
        handle.push_exchange_raw(0, 0, 12_u32.to_be_bytes().to_vec()); // delay_sample
        handle.push_exchange_raw(0, 0, vec![]); // set_delay_sample
        handle.push_exchange_raw(0, 0, vec![]); // set_sample_length
        handle.push_exchange_raw(0, 0, 777_u32.to_be_bytes().to_vec()); // threshold_positive
        handle.push_exchange_raw(0, 0, vec![]); // set_threshold_positive
        handle.push_exchange_raw(0, 0, (-333_i32).to_be_bytes().to_vec()); // threshold_negative
        handle.push_exchange_raw(0, 0, 3_u32.to_be_bytes().to_vec()); // frontend_bypass
        handle.push_exchange_raw(0, 0, vec![]); // set_frontend_bypass
        handle.push_read_channels(Ok(vec![1, 2, 3])); // read_sample_buffer(Some(3))

        let dart = DigiDart::from_transport(mock);
        let amp = dart.amplifier();
        assert!(amp.pz_delay().await.unwrap());
        assert!(matches!(
            amp.set_pz_delay(0x0001_0000).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        amp.set_pz_delay(40).await.unwrap();
        assert_eq!(amp.delay_sample().await.unwrap(), 12);
        assert!(matches!(
            amp.set_delay_sample(70_000).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        amp.set_delay_sample(20).await.unwrap();
        assert!(matches!(
            amp.set_sample_length(128).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            amp.set_sample_length(4097).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        amp.set_sample_length(512).await.unwrap();
        assert_eq!(amp.threshold_positive().await.unwrap(), 777_i32);
        assert!(matches!(
            amp.set_threshold_positive(0x0100_0000).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        amp.set_threshold_positive(500).await.unwrap();
        assert_eq!(amp.threshold_negative().await.unwrap(), -333_i32);
        assert_eq!(amp.frontend_bypass().await.unwrap(), 3);
        assert!(matches!(
            amp.set_frontend_bypass(256).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        amp.set_frontend_bypass(1).await.unwrap();
        assert_eq!(
            amp.read_sample_buffer(Some(3)).await.unwrap(),
            vec![1, 2, 3]
        );
        assert_eq!(
            amp.read_sample_buffer(Some(0)).await.unwrap(),
            Vec::<u32>::new()
        );

        // Short read length mismatch maps to Protocol error
        handle.push_read_channels(Ok(vec![1, 2]));
        assert!(matches!(
            amp.read_sample_buffer(Some(4)).await,
            Err(DigiDartError::Protocol(_))
        ));

        let log = handle.recorded_exchanges();
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::SHOW_PZADJUST_DELAY);
        assert_eq!(exchange_at(&log, 1).opcode, opcodes::SET_PZADJUST_DELAY);
        assert_eq!(exchange_at(&log, 1).retry, RetryPolicy::WriteOnly);
        assert_eq!(exchange_at(&log, 2).opcode, opcodes::SHOW_DELAY_SAMPLE);
        assert_eq!(exchange_at(&log, 3).opcode, opcodes::SET_DELAY_SAMPLE);
        assert_eq!(exchange_at(&log, 4).opcode, opcodes::SET_LENGTH_SAMPLE);
        assert_eq!(
            exchange_at(&log, 5).opcode,
            opcodes::SHOW_THRESHOLD_POSITIVE
        );
        assert_eq!(exchange_at(&log, 6).opcode, opcodes::SET_THRESHOLD_POSITIVE);
        assert_eq!(
            exchange_at(&log, 7).opcode,
            opcodes::SHOW_THRESHOLD_NEGATIVE
        );
        assert_eq!(exchange_at(&log, 8).opcode, opcodes::SHOW_FRONTEND_BYPASS);
        assert_eq!(exchange_at(&log, 9).opcode, opcodes::SET_FRONTEND_BYPASS);
    }

    #[tokio::test]
    async fn amplifier_sample_mode_raw_block_cache_usb() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let uh = usb.handle();
        let mut raw_block = vec![0x00, 0x00]; // trailing 2 bytes of USB bulk 4-byte header
        raw_block.extend((0..4096_u32).map(|idx| (idx & 0xFF) as u8));
        uh.push_exchange_raw(0, 0, raw_block); // SHOW_SPECTRUM_RAW block 0

        let dart = DigiDart::from_transport(usb);
        let amp = dart.amplifier();

        // Two reads inside block 0 trigger only ONE SHOW_SPECTRUM_RAW exchange
        let chunk0 = amp.read_spectrum_raw(0, 0).await.unwrap();
        let chunk1 = amp.read_spectrum_raw(0, 4090).await.unwrap();
        assert_eq!(chunk0.len(), 64);
        assert_eq!(chunk0.first().copied(), Some(0));
        assert_eq!(chunk0.get(63).copied(), Some(63));
        assert_eq!(chunk1.len(), 6);
        assert_eq!(chunk1, vec![250, 251, 252, 253, 254, 255]);
        assert!(matches!(
            amp.read_spectrum_raw(0, 4096).await,
            Err(DigiDartError::InvalidParameter(_))
        ));

        let ulog = uh.recorded_exchanges();
        assert_eq!(ulog.len(), 1);
        assert_eq!(exchange_at(&ulog, 0).opcode, opcodes::SHOW_SPECTRUM_RAW);
        assert_eq!(exchange_at(&ulog, 0).expected_rx_payload_len, 4098);
        assert_eq!(
            exchange_at(&ulog, 0).payload,
            vec![0, 0, 0, 0, 0, 0, 0x04, 0x00]
        );
    }

    #[tokio::test]
    async fn amplifier_sample_mode_serial() {
        // RS-232: delay_collection * 0.05 / idx; threshold_negative NOT negated; SHOW_SPECTRUM_RAW unsupported
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let sh = ser.handle();
        sh.push_exchange_raw(0, 0, 5_u32.to_be_bytes().to_vec()); // 0.25
        sh.push_exchange_raw(0, 0, vec![]); // set_delay_collection(0.5) -> idx 5
        sh.push_exchange_raw(0, 0, vec![]); // set_threshold_negative(-500) -> -500

        let sdart = DigiDart::from_transport(ser);
        let samp = sdart.amplifier();
        assert!((samp.delay_collection().await.unwrap() - 0.25_f64).abs() < 1e-9_f64);
        samp.set_delay_collection(0.5).await.unwrap();
        samp.set_threshold_negative(-500).await.unwrap();
        assert!(matches!(
            samp.read_spectrum_raw(0, 0).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));

        let slog = sh.recorded_exchanges();
        assert_eq!(exchange_at(&slog, 1).payload, 5_u32.to_be_bytes().to_vec());
        assert_eq!(
            exchange_at(&slog, 2).payload,
            (-500_i32).to_be_bytes().to_vec()
        );
    }

    #[tokio::test]
    async fn amplifier_sample_mode_usb() {
        // USB: delay_collection * 0.1 / idx+2; threshold_negative negated
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let uh = usb.handle();
        uh.push_exchange_raw(0, 0, vec![]); // sample
        uh.push_exchange_raw(0, 0, 2_u32.to_be_bytes().to_vec()); // trigger -> Random
        uh.push_exchange_raw(0, 0, vec![]); // set_trigger -> Gate
        uh.push_exchange_raw(0, 0, 12_u32.to_be_bytes().to_vec()); // roi_sample
        uh.push_exchange_raw(0, 0, vec![]); // set_roi_sample
        uh.push_exchange_raw(0, 0, 5_u32.to_be_bytes().to_vec()); // delay_collection -> 0.5
        uh.push_exchange_raw(0, 0, vec![]); // set_delay_collection(0.5) -> raw 5
        let mut thr_rx = 1_u32.to_be_bytes().to_vec();
        thr_rx.extend_from_slice((-250_i32).to_be_bytes().as_slice());
        uh.push_exchange_raw(0, 0, thr_rx.clone()); // threshold_sample
        uh.push_exchange_raw(0, 0, thr_rx); // threshold_sample_enabled
        uh.push_exchange_raw(0, 0, vec![]); // set_threshold_sample(-0.5) -> 0x400000
        uh.push_exchange_raw(0, 0, vec![]); // set_threshold_sample_enabled(true)
        uh.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // threshold_auto_enabled
        uh.push_exchange_raw(0, 0, vec![]); // set_threshold_auto_enabled(false)
        uh.push_exchange_raw(0, 0, vec![]); // set_threshold_negative(-500) -> +500 on USB
        uh.push_exchange_raw(0, 0, 1024_u32.to_be_bytes().to_vec()); // sample_length
        let mut sample_words = vec![0_u32; 1024];
        if let Some(first) = sample_words.get_mut(0) {
            *first = 11;
        }
        if let Some(second) = sample_words.get_mut(1) {
            *second = 22;
        }
        uh.push_read_channels(Ok(sample_words.clone())); // read_sample_buffer(None) -> len 1024

        let dart = DigiDart::from_transport(usb);
        let amp = dart.amplifier();
        amp.sample().await.unwrap();
        assert_eq!(amp.list_trigger_sample(), &["LLD", "PKD", "Random", "Gate"]);
        assert_eq!(
            amp.list_roi_sample(),
            &["PUR", "BLN", "BLRG", "BLD", "BUSY", "GATE", "RESV", "PKDET"]
        );
        assert_eq!(amp.trigger_sample().await.unwrap(), SampleTrigger::Random);
        amp.set_trigger_sample(SampleTrigger::Gate).await.unwrap();
        assert_eq!(amp.roi_sample().await.unwrap(), 12);
        amp.set_roi_sample(5).await.unwrap();
        assert!((amp.delay_collection().await.unwrap() - 0.5_f64).abs() < 1e-9_f64);
        let dc = amp.set_delay_collection(0.5).await.unwrap();
        assert!(!dc.warnings.value_rounded());
        assert_eq!(
            amp.threshold_sample().await.unwrap(),
            SampleThreshold {
                enabled: true,
                value: -250
            }
        );
        assert!(amp.threshold_sample_enabled().await.unwrap());
        amp.set_threshold_sample(-0.5).await.unwrap();
        amp.set_threshold_sample_enabled(true).await.unwrap();
        assert!(amp.threshold_auto_enabled().await.unwrap());
        amp.set_threshold_auto_enabled(false).await.unwrap();
        assert!(matches!(
            amp.set_threshold_negative(1).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        amp.set_threshold_negative(-500).await.unwrap();
        assert_eq!(amp.read_sample_buffer(None).await.unwrap(), sample_words);

        let ulog = uh.recorded_exchanges();
        assert_eq!(exchange_at(&ulog, 6).opcode, opcodes::SET_DELAY_COLLECTION);
        assert_eq!(exchange_at(&ulog, 6).payload, 5_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&ulog, 9).opcode, opcodes::SET_THRESHOLD_SAMPLE);
        assert_eq!(
            exchange_at(&ulog, 9).payload,
            0x0040_0000_u32.to_be_bytes().to_vec()
        );
        assert_eq!(
            exchange_at(&ulog, 13).opcode,
            opcodes::SET_THRESHOLD_NEGATIVE
        );
        assert_eq!(
            exchange_at(&ulog, 13).payload,
            500_u32.to_be_bytes().to_vec()
        );
        assert_eq!(ulog.len(), 15);
    }

    #[tokio::test]
    async fn amplifier_shaping_flattop_correction_cusp_and_verify() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 8_u32.to_be_bytes().to_vec()); // risetime 1.6
        handle.push_exchange_raw(0, 0, vec![]); // set risetime 1.6
        handle.push_exchange_raw(0, 0, vec![]); // set risetime 1.7 (rounded)
        handle.push_exchange_raw(0, 0, 8_u32.to_be_bytes().to_vec()); // flattop 0.8
        handle.push_exchange_raw(0, 0, vec![]); // set flattop 0.8
        handle.push_exchange_raw(0, 0, 127_u32.to_be_bytes().to_vec()); // corr 127/128
        handle.push_exchange_raw(0, 0, vec![]); // set corr -1.0
        handle.push_exchange_raw(0, 0, vec![]); // set corr all
        handle.push_exchange_raw(0, 0, vec![]); // show corr all

        let dart = DigiDart::from_transport(mock);
        let amp = dart.amplifier();
        assert!((amp.shaping_risetime().await.unwrap() - 1.6_f64).abs() < 1e-9_f64);
        let rt_exact = amp.set_shaping_risetime(1.6).await.unwrap();
        assert!(!rt_exact.warnings.value_rounded());
        let rt_round = amp.set_shaping_risetime(1.7).await.unwrap();
        assert!(rt_round.warnings.value_rounded());
        assert!(dart.last_warnings().await.value_rounded());
        // IEEE 754: ((1.7 - 0.8) / 0.2) + 0.5 == 4.999999999999999 -> truncates to idx 4 (1.6, wire 8).
        assert!((rt_round.value - 1.6_f64).abs() < 1e-9_f64);
        assert_eq!(amp.list_shaping_risetimes().min_raw, 4);
        assert_eq!(amp.list_shaping_risetimes().max_raw, 115);
        // VERIFY_SHAPING_RISETIME uses step 0.1, NOT 0.2
        assert!((amp.verify_shaping_risetime(1.0, 1).unwrap() - 1.1_f64).abs() < 1e-9_f64);
        assert!(matches!(
            amp.verify_shaping_risetime(1.0, 128),
            Err(DigiDartError::InvalidParameter(_))
        ));

        assert!((amp.shaping_flattop().await.unwrap() - 0.8_f64).abs() < 1e-9_f64);
        let ft = amp.set_shaping_flattop(0.8).await.unwrap();
        assert!(!ft.warnings.value_rounded());
        assert_eq!(amp.list_shaping_flattops().min_raw, 3);
        assert_eq!(amp.list_shaping_flattops().max_raw, 24);
        assert!((amp.verify_shaping_flattop(0.5, 2).unwrap() - 0.7_f64).abs() < 1e-9_f64);

        assert!(
            (amp.flattop_correction().await.unwrap() - (127.0_f64 / 128.0_f64)).abs() < 1e-9_f64
        );
        let corr = amp.set_flattop_correction(-1.0).await.unwrap();
        assert!(!corr.warnings.value_rounded());
        amp.set_correction_all(0.0).await.unwrap();
        amp.show_correction_all().await.unwrap();
        assert_eq!(amp.list_flattop_corrections().max_raw, 255);
        assert!(
            (amp.verify_flattop_correction(0.0, 1).unwrap() - (1.0_f64 / 128.0_f64)).abs()
                < 1e-9_f64
        );

        assert!((amp.shaping_cusp() - 1.0_f64).abs() < 1e-9_f64);
        assert_eq!(amp.list_shaping_cusp().min_raw, 10);

        let log = handle.recorded_exchanges();
        assert_eq!(exchange_at(&log, 1).opcode, opcodes::SET_SHAPING_RISETIME);
        assert_eq!(exchange_at(&log, 1).payload, 8_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&log, 2).opcode, opcodes::SET_SHAPING_RISETIME);
        assert_eq!(exchange_at(&log, 2).payload, 8_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&log, 4).opcode, opcodes::SET_SHAPING_FLATTOP);
        assert_eq!(exchange_at(&log, 4).payload, 8_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&log, 6).opcode, opcodes::SET_CORRECTION_FLATTOP);
        assert_eq!(exchange_at(&log, 6).payload, 0_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&log, 7).opcode, opcodes::SET_CORRECTION_ALL);
        assert_eq!(exchange_at(&log, 8).opcode, opcodes::SHOW_CORRECTION_ALL);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn amplifier_types_serde_round_trip() {
        let fgr = FineGainRange {
            max_index: 196_607,
            max_value: 1.0,
            min_index: 88_437,
            min_value: 0.45,
        };
        assert_eq!(
            serde_json::from_str::<FineGainRange>(&serde_json::to_string(&fgr).unwrap()).unwrap(),
            fgr
        );
        let sr = StepRange {
            max: 23.0,
            max_raw: 115,
            min: 0.8,
            min_raw: 4,
        };
        assert_eq!(
            serde_json::from_str::<StepRange>(&serde_json::to_string(&sr).unwrap()).unwrap(),
            sr
        );
        let pz = PoleZeroState {
            enabled: true,
            value: 512,
        };
        assert_eq!(
            serde_json::from_str::<PoleZeroState>(&serde_json::to_string(&pz).unwrap()).unwrap(),
            pz
        );
        for mode in [
            OperatingMode::Pha,
            OperatingMode::Sample,
            OperatingMode::Unknown(3),
        ] {
            assert_eq!(
                serde_json::from_str::<OperatingMode>(&serde_json::to_string(&mode).unwrap())
                    .unwrap(),
                mode
            );
        }
        for trig in [
            SampleTrigger::Lld,
            SampleTrigger::Pkd,
            SampleTrigger::Random,
            SampleTrigger::Gate,
            SampleTrigger::Unknown(9),
        ] {
            assert_eq!(
                serde_json::from_str::<SampleTrigger>(&serde_json::to_string(&trig).unwrap())
                    .unwrap(),
                trig
            );
        }
        let thr = SampleThreshold {
            enabled: false,
            value: -42,
        };
        assert_eq!(
            serde_json::from_str::<SampleThreshold>(&serde_json::to_string(&thr).unwrap()).unwrap(),
            thr
        );
    }

    fn exchange_at(log: &[RecordedExchange], idx: usize) -> &RecordedExchange {
        log.get(idx).expect("missing recorded exchange")
    }

    #[tokio::test]
    async fn read_spectrum_raw_header_bytes_do_not_pollute_warnings_or_alerts_and_evicts_blocks() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = usb.handle();
        // Seed last_warnings with HV disabled (0x20)
        handle.push_exchange_raw(0, 0x20, vec![]);
        // Block 0 with USB bulk header [0x00, 0x01] (must NOT overwrite last_warnings)
        let mut blk0 = vec![0x00, 0x00];
        blk0.extend(std::iter::repeat_n(0x11_u8, 4096));
        handle.push_exchange_raw(0x00, 0x01, blk0);
        // Block 1 with header [0x01, 0x00] (must NOT latch SelftestPassed)
        let mut blk1 = vec![0x00, 0x00];
        blk1.extend(std::iter::repeat_n(0x22_u8, 4096));
        handle.push_exchange_raw(0x01, 0x00, blk1);
        // Block 0 with header [0x03, 0x00] (must NOT latch BatteryDataLost)
        let mut blk0_again = vec![0x00, 0x00];
        blk0_again.extend(std::iter::repeat_n(0x33_u8, 4096));
        handle.push_exchange_raw(0x03, 0x00, blk0_again);
        // Block 2 returning firmware error (macro >= 0x80)
        handle.push_exchange_raw(0x83, 0x87, vec![]);
        // Block 2 returning short payload (4097 instead of 4098)
        handle.push_exchange_raw(0x00, 0x00, vec![0_u8; 4097]);

        let dart = DigiDart::from_transport(usb);
        let amp = dart.amplifier();
        amp.sample().await.unwrap();
        assert_eq!(dart.last_warnings().await.raw(), 0x20);
        assert_eq!(dart.take_power_up_alert().await, None);

        let b0 = amp.read_spectrum_raw(0, 0).await.unwrap();
        assert_eq!(b0.first().copied(), Some(0x11));
        assert_eq!(dart.last_warnings().await.raw(), 0x20);
        assert_eq!(dart.take_power_up_alert().await, None);

        // Reading block 1 evicts block 0 and sends start_word = 0x0400
        let b1 = amp.read_spectrum_raw(1, 0).await.unwrap();
        assert_eq!(b1.first().copied(), Some(0x22));
        assert_eq!(dart.last_warnings().await.raw(), 0x20);
        assert_eq!(dart.take_power_up_alert().await, None);

        // Reading block 0 again misses cache and fetches fresh data
        let b0_refetched = amp.read_spectrum_raw(0, 0).await.unwrap();
        assert_eq!(b0_refetched.first().copied(), Some(0x33));
        assert_eq!(dart.last_warnings().await.raw(), 0x20);
        assert_eq!(dart.take_power_up_alert().await, None);

        let err = amp.read_spectrum_raw(2, 0).await.unwrap_err();
        assert_eq!(err, DigiDartError::Firmware(FirmwareError::new(0x83, 0x87)));
        if let DigiDartError::Firmware(fw) = err {
            assert_eq!(fw.kind, FirmwareErrorKind::AcquisitionInProgress);
        }
        assert!(matches!(
            amp.read_spectrum_raw(2, 0).await,
            Err(DigiDartError::Protocol(_))
        ));

        let log = handle.recorded_exchanges();
        assert_eq!(log.len(), 6);
        assert_eq!(exchange_at(&log, 1).opcode, opcodes::SHOW_SPECTRUM_RAW);
        assert_eq!(
            exchange_at(&log, 1).payload,
            vec![0, 0, 0, 0, 0, 0, 0x04, 0x00]
        );
        assert_eq!(exchange_at(&log, 2).opcode, opcodes::SHOW_SPECTRUM_RAW);
        assert_eq!(
            exchange_at(&log, 2).payload,
            vec![0, 0, 0x04, 0x00, 0, 0, 0x04, 0x00]
        );
        assert_eq!(exchange_at(&log, 3).opcode, opcodes::SHOW_SPECTRUM_RAW);
        assert_eq!(
            exchange_at(&log, 3).payload,
            vec![0, 0, 0, 0, 0, 0, 0x04, 0x00]
        );
    }

    #[tokio::test]
    async fn sample_and_mode_switches_invalidate_cache_on_transport_errors() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = usb.handle();
        handle.push_exchange_err(DigiDartError::Timeout);
        handle.push_exchange_err(DigiDartError::Timeout);
        handle.push_exchange_err(DigiDartError::Timeout);

        let dart = DigiDart::from_transport(usb);
        let amp = dart.amplifier();

        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0x11; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert_eq!(amp.sample().await, Err(DigiDartError::Timeout));
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0x22; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert_eq!(amp.set_mode_pha().await, Err(DigiDartError::Timeout));
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0x33; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert_eq!(amp.set_mode_sample().await, Err(DigiDartError::Timeout));
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());
    }

    #[tokio::test]
    async fn sample_and_mode_switches_invalidate_raw_block_cache() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = usb.handle();
        let make_block = |fill: u8| {
            let mut buf = vec![0x00, 0x00];
            buf.extend(std::iter::repeat_n(fill, 4096));
            buf
        };

        handle.push_exchange_raw(0, 0, make_block(0xAA)); // initial block 0
        handle.push_exchange_raw(0, 0, vec![]); // sample()
        handle.push_exchange_raw(0, 0, make_block(0xBB)); // refetched block 0
        handle.push_exchange_raw(0, 0, vec![]); // set_mode_pha CLEAR_ALL
        handle.push_exchange_raw(0, 0, vec![]); // set_mode_pha SET_MODE_PHA
        handle.push_exchange_raw(0, 0, make_block(0xCC)); // refetched block 0
        handle.push_exchange_raw(0, 0, vec![]); // set_mode_sample CLEAR_ALL
        handle.push_exchange_raw(0, 0, vec![]); // set_mode_sample SET_MODE_SAMPLE
        handle.push_exchange_raw(0, 0, make_block(0xDD)); // refetched block 0

        let dart = DigiDart::from_transport(usb);
        let amp = dart.amplifier();
        assert_eq!(
            amp.read_spectrum_raw(0, 0).await.unwrap().first().copied(),
            Some(0xAA)
        );

        amp.sample().await.unwrap();
        assert_eq!(
            amp.read_spectrum_raw(0, 0).await.unwrap().first().copied(),
            Some(0xBB)
        );

        amp.set_mode_pha().await.unwrap();
        assert_eq!(
            amp.read_spectrum_raw(0, 0).await.unwrap().first().copied(),
            Some(0xCC)
        );

        amp.set_mode_sample().await.unwrap();
        assert_eq!(
            amp.read_spectrum_raw(0, 0).await.unwrap().first().copied(),
            Some(0xDD)
        );

        let raw_reads = handle
            .recorded_exchanges()
            .into_iter()
            .filter(|ex| ex.opcode == opcodes::SHOW_SPECTRUM_RAW)
            .count();
        assert_eq!(raw_reads, 4);
    }
}

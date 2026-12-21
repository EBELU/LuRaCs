//! USB data readout and writeback engines for ORTEC `Detective-X` and legacy
//! `Detective`-family spectrometers.
//!
//! Implements all four USB data paths:
//! - **PHA Spectrum Readout (mode 0):** up to `16,384` channels per view (View 0
//!   offset `0`, View 1 offset `+0x4000` on `Detective-X`), chunked in `<= 0x2000` (`8,192`)
//!   channel transfers via High-Speed `QueryDataFast32` or Full-Speed `QueryData(0x00BB)`
//!   fallback on original `Detective` (`PID 0x0010`), separating bit-31 `ROI_BIT` into
//!   [`Spectrum::roi_flags`] and masking counts with [`crate::types::COUNT_MASK`].
//! - **PHA Spectrum Writeback (`SET_DATA`, `0x014E`):** fixed `260`-byte TX packets (`<= 62`
//!   big-endian `u32` channels per chunk), preserving or merging bit-31 ROI flags.
//! - **Hardware ROI Control (`0x0048` / `0x0007` / `0x008C` / `0x0085`) & Full ROI Mask Readout.**
//! - **List Mode Readout (mode 2) & [`TransportListStream`]:** rejects `Detective`
//!   (`PID 0x0010`) with [`DetectiveXError::UnsupportedFeature`], clamps `Detective-X` transfers to
//!   `<= 0x1FFC` bytes (`8,188` B), attaches host Windows `FILETIME` timestamps, provides codec
//!   helpers for host-prefixed 3-word `FILETIME` buffers (`0x0100_0000`, `0x0200_0000`,
//!   `0x0300_0000`), and yields [`ListBatch`]es.
//! - **Sample / `InSight` Waveform Readout (mode 1):** up to `0x2000` (`8,192`)
//!   samples per transfer via HS `QueryDataFast32` (or FS `0x00BB` fallback on `PID 0x0010`)
//!   into [`InsightWaveform`].

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tracing::trace;

use crate::error::{DetectiveXError, Result};
use crate::transport::{DetectiveUsbVariant, UsbTransport};
use crate::types::{InsightWaveform, ListBatch, ListEvent, RetryPolicy, RoiMask, Spectrum};
use crate::usb::protocol::{
    self, build_fs_frame, fs_dialog_with_retry, opcodes, parse_status_reply,
};

/// Maximum PHA channels per memory view (`16,384` = `0x4000`).
pub const MAX_PHA_CHANNELS_PER_VIEW: usize = 0x4000;

/// Total dual-view PHA channel memory (`32,768` = `0x8000`).
pub const MAX_TOTAL_PHA_CHANNELS: usize = 0x8000;

/// Channel base offset applied when reading or writing PHA View 1 on `Detective-X` (`+0x4000`).
pub const PHA_VIEW1_OFFSET: u32 = 0x4000;

/// Maximum PHA channels read per USB transfer chunk (`0x2000` = `8,192`, `32,768` bytes).
pub const MAX_PHA_CHUNK_CHANNELS: usize = 0x2000;

/// Maximum channels written per `SET_DATA` (`0x014E`) packet (`62` = `0x3E`).
pub const MAX_SET_DATA_CHUNK_CHANNELS: usize = 62;

/// Fixed unframed TX packet length for `SET_DATA` (`0x014E`: `260` = `0x104` bytes).
pub const SET_DATA_TX_LEN: usize = 260;

/// Maximum Sample / `InSight` waveform words read per transfer (`0x2000` = `8,192`).
pub const MAX_SAMPLE_WORDS: usize = 0x2000;

/// Maximum List Mode payload byte count per HS transfer on `Detective-X` (`0x1FFC` = `8,188` B).
pub const MAX_LIST_CHUNK_BYTES_DETECTIVE_X: usize = 0x1FFC;

/// Maximum word-aligned List Mode payload byte count per HS transfer on High-Speed legacy
/// `Detective`-family variants (`0xFFFC` = `65,532` B, strictly below `0xFFFE` B).
pub const MAX_LIST_CHUNK_BYTES_LEGACY: usize = 0xFFFC;

/// Tag byte (`0x01`) in bits `24..32` of packed Windows `FILETIME` header word 1 (bits `0..24`).
pub const FILETIME_WORD1_TAG: u32 = 0x0100_0000;

/// Tag byte (`0x02`) in bits `24..32` of packed Windows `FILETIME` header word 2 (bits `24..48`).
pub const FILETIME_WORD2_TAG: u32 = 0x0200_0000;

/// Tag byte (`0x03`) in bits `24..32` of packed Windows `FILETIME` header word 3 (bits `48..64`).
pub const FILETIME_WORD3_TAG: u32 = 0x0300_0000;

/// High-byte mask isolating the FILETIME header word tag (`0xFF00_0000`).
pub const FILETIME_TAG_MASK: u32 = 0xFF00_0000;

/// Number of `100 ns` Windows `FILETIME` ticks between `1601-01-01T00:00:00Z` and
/// `1970-01-01T00:00:00Z` (`116,444,736,000,000,000`).
const WINDOWS_TO_UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;

/// Selected PHA dual-buffer memory view.
///
/// - [`Self::View0`] (`offset 0x0000`): supported by all 7 USB Detective-family variants.
/// - [`Self::View1`] (`offset 0x4000`): supported exclusively by `Detective-X` (`PID 0x003F`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PhaView {
    /// Primary PHA memory bank (channels `0..16384`).
    #[default]
    View0,
    /// Secondary ping-pong PHA memory bank (offset `+0x4000`, `Detective-X` only).
    View1,
}

impl PhaView {
    /// Resolves the hardware channel base offset for `variant`, rejecting [`Self::View1`] on
    /// legacy `Detective`-family variants with [`DetectiveXError::UnsupportedFeature`].
    ///
    /// # Errors
    /// Returns [`DetectiveXError::UnsupportedFeature`] when [`Self::View1`] is requested on a variant
    /// other than [`DetectiveUsbVariant::DetectiveX`].
    pub const fn channel_offset_for(self, variant: DetectiveUsbVariant) -> Result<u32> {
        match self {
            Self::View0 => Ok(0),
            Self::View1 => {
                if variant.uses_detective_x_framing() {
                    Ok(PHA_VIEW1_OFFSET)
                } else {
                    Err(DetectiveXError::UnsupportedFeature {
                        model: variant.model_name(),
                        feature: "PHA View 1 (+0x4000)",
                    })
                }
            }
        }
    }
}

/// Low-level async pull-based List Mode FIFO stream borrowing a [`UsbTransport`] directly.
///
/// Validates hardware List Mode support on construction, clamps per-batch transfer sizes to the
/// variant's protocol maximum (`0x1FFC` B on `Detective-X`, `0xFFFC` B on High-Speed legacy
/// variants), and tracks cumulative events and bytes drained.
pub struct TransportListStream<'transport, T: UsbTransport + ?Sized> {
    max_bytes_per_batch: usize,
    total_bytes: u64,
    total_events: u64,
    transport: &'transport mut T,
}

impl<T: UsbTransport + ?Sized> fmt::Debug for TransportListStream<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransportListStream")
            .field("variant", &self.transport.variant())
            .field("max_bytes_per_batch", &self.max_bytes_per_batch)
            .field("total_events", &self.total_events)
            .field("total_bytes", &self.total_bytes)
            .finish()
    }
}

impl<'transport, T: UsbTransport + ?Sized> TransportListStream<'transport, T> {
    /// Returns the effective word-aligned batch size in bytes.
    #[must_use]
    pub const fn max_bytes_per_batch(&self) -> usize {
        self.max_bytes_per_batch
    }

    /// Creates a new [`TransportListStream`] with batch size clamped to the variant's hardware limit.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::UnsupportedFeature`] for original `Detective` (`PID 0x0010`), or
    /// [`DetectiveXError::InvalidParameter`] if `max_bytes_per_batch < 4`.
    pub fn new(transport: &'transport mut T, max_bytes_per_batch: usize) -> Result<Self> {
        let limit = max_list_chunk_bytes(transport.variant())?;
        if max_bytes_per_batch < 4 {
            return Err(DetectiveXError::invalid_parameter(
                "max_bytes_per_batch",
                format!("must be >= 4 bytes, got {max_bytes_per_batch}"),
            ));
        }
        let clamped = max_bytes_per_batch.min(limit) & !3;
        Ok(Self {
            max_bytes_per_batch: clamped,
            total_bytes: 0,
            total_events: 0,
            transport,
        })
    }

    /// Reads the next [`ListBatch`] from the instrument's List Mode FIFO.
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn next_batch(&mut self) -> Result<ListBatch> {
        let batch = read_list_batch(self.transport, self.max_bytes_per_batch).await?;
        let event_count = u64::try_from(batch.events.len()).unwrap_or(u64::MAX);
        let bytes_read = u64::try_from(batch.bytes_read).unwrap_or(u64::MAX);
        self.total_events = self.total_events.saturating_add(event_count);
        self.total_bytes = self.total_bytes.saturating_add(bytes_read);
        Ok(batch)
    }

    /// Resets the stream's cumulative event and byte counters to zero.
    pub const fn reset_counters(&mut self) {
        self.total_events = 0;
        self.total_bytes = 0;
    }

    /// Returns the cumulative raw FIFO bytes drained by this stream.
    #[must_use]
    pub const fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    /// Returns the cumulative number of [`ListEvent`]s drained by this stream.
    #[must_use]
    pub const fn total_events(&self) -> u64 {
        self.total_events
    }
}

// ============================================================================
// PHA Spectrum Readout (§2.4.1)
// ============================================================================

/// Reads raw 32-bit PHA channel words (`start_channel..start_channel + num_channels`) from
/// `view`, chunking in `<= 0x2000` (`8,192`) channel transfers.
///
/// Uses High-Speed `QueryDataFast32` for variants where
/// [`DetectiveUsbVariant::uses_high_speed_get_data`] is `true`, and falls back to Full-Speed
/// `QueryData(0x00BB)` for original `Detective` (`PID 0x0010`).
///
/// # Errors
/// Returns [`DetectiveXError::UnsupportedFeature`] if [`PhaView::View1`] is used on a non-`Detective-X`
/// variant, [`DetectiveXError::InvalidParameter`] if `start_channel + num_channels > 16384`, or
/// transport/protocol errors.
pub async fn read_pha_words<T: UsbTransport + ?Sized>(
    transport: &mut T,
    view: PhaView,
    start_channel: u16,
    num_channels: usize,
) -> Result<Vec<u32>> {
    let variant = transport.variant();
    let view_offset = view.channel_offset_for(variant)?;
    let start_usize = usize::from(start_channel);
    if start_usize
        .checked_add(num_channels)
        .is_none_or(|end| end > MAX_PHA_CHANNELS_PER_VIEW)
    {
        return Err(DetectiveXError::invalid_parameter(
            "num_channels",
            format!(
                "start_channel ({start_channel}) + num_channels ({num_channels}) exceeds {MAX_PHA_CHANNELS_PER_VIEW}"
            ),
        ));
    }
    if num_channels == 0 {
        return Ok(Vec::new());
    }

    let mut out = Vec::with_capacity(num_channels);
    let mut remaining = num_channels;
    let mut cur_start = view_offset.saturating_add(u32::from(start_channel));

    while remaining > 0 {
        let chunk = remaining.min(MAX_PHA_CHUNK_CHANNELS);
        trace!(?variant, ?view, cur_start, chunk, "USB PHA readout chunk");

        let words = if variant.uses_high_speed_get_data() {
            protocol::query_data_fast32(transport, cur_start, chunk, RetryPolicy::Idempotent)
                .await?
        } else {
            protocol::query_data_fs(
                transport,
                opcodes::QUERY_DATA,
                cur_start,
                chunk,
                RetryPolicy::Idempotent,
            )
            .await?
        };

        if words.is_empty() {
            return Err(DetectiveXError::Protocol(format!(
                "PHA readout returned 0 words at channel {cur_start} (requested {chunk})"
            )));
        }

        let got = words.len().min(remaining);
        out.extend(words.iter().copied().take(got));
        let got_u32 = u32::try_from(got).unwrap_or(u32::MAX);
        cur_start = cur_start.saturating_add(got_u32);
        remaining = remaining.saturating_sub(got);
    }

    Ok(out)
}

/// Reads a PHA spectrum slice from `view` (`start_channel..start_channel + num_channels`),
/// separating bit-31 hardware ROI flags into [`Spectrum::roi_flags`] and masking counts with
/// [`crate::types::COUNT_MASK`].
///
/// # Errors
/// Returns [`DetectiveXError::UnsupportedFeature`], [`DetectiveXError::InvalidParameter`], or transport/protocol errors.
pub async fn read_pha_spectrum<T: UsbTransport + ?Sized>(
    transport: &mut T,
    view: PhaView,
    start_channel: u16,
    num_channels: usize,
) -> Result<Spectrum> {
    let words = read_pha_words(transport, view, start_channel, num_channels).await?;
    Ok(Spectrum::from_raw_words(start_channel, &words))
}

/// Reads a full `conversion_gain`-channel PHA spectrum from `view` starting at channel `0`.
///
/// # Errors
/// Returns [`DetectiveXError::UnsupportedFeature`], [`DetectiveXError::InvalidParameter`], or transport/protocol errors.
pub async fn read_full_pha_spectrum<T: UsbTransport + ?Sized>(
    transport: &mut T,
    view: PhaView,
    conversion_gain: usize,
) -> Result<Spectrum> {
    read_pha_spectrum(transport, view, 0, conversion_gain).await
}

// ============================================================================
// PHA Spectrum Writeback (`SetData` 0x014E, §2.4.1)
// ============================================================================

/// Writes raw 32-bit channel words (including any bit-31 ROI flags) to `view` starting at
/// `start_channel` via `SET_DATA` (`0x014E`).
///
/// Sends fixed `260`-byte TX frames (`<= 62` big-endian `u32` words per chunk) on Pipe 1 OUT.
///
/// # Errors
/// Returns [`DetectiveXError::UnsupportedFeature`] if [`PhaView::View1`] is used on a non-`Detective-X`
/// variant, [`DetectiveXError::InvalidParameter`] if `start_channel + words.len() > 16384`, or
/// transport/protocol/device errors.
pub async fn set_data_words<T: UsbTransport + ?Sized>(
    transport: &mut T,
    view: PhaView,
    start_channel: u16,
    words: &[u32],
) -> Result<()> {
    let variant = transport.variant();
    let view_offset = view.channel_offset_for(variant)?;
    let start_usize = usize::from(start_channel);
    if start_usize
        .checked_add(words.len())
        .is_none_or(|end| end > MAX_PHA_CHANNELS_PER_VIEW)
    {
        return Err(DetectiveXError::invalid_parameter(
            "words",
            format!(
                "start_channel ({start_channel}) + words.len() ({}) exceeds {MAX_PHA_CHANNELS_PER_VIEW}",
                words.len()
            ),
        ));
    }
    if words.is_empty() {
        return Ok(());
    }

    let mut cur_start = view_offset.saturating_add(u32::from(start_channel));
    for chunk in words.chunks(MAX_SET_DATA_CHUNK_CHANNELS) {
        let mut payload = [0_u8; SET_DATA_TX_LEN - 4];
        let chunk_len_u32 = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
        let mut slots = payload.chunks_exact_mut(4);
        if let Some(slot) = slots.next() {
            slot.copy_from_slice(&cur_start.to_be_bytes());
        }
        if let Some(slot) = slots.next() {
            slot.copy_from_slice(&chunk_len_u32.to_be_bytes());
        }
        for (slot, &word) in slots.zip(chunk) {
            slot.copy_from_slice(&word.to_be_bytes());
        }
        let tx = build_fs_frame(opcodes::SET_DATA, 2, &payload);
        debug_assert_eq!(
            tx.len(),
            SET_DATA_TX_LEN,
            "SetData TX frame must be 260 bytes"
        );

        trace!(
            ?variant,
            ?view,
            cur_start,
            chunk_len = chunk.len(),
            "USB SetData (0x014E)"
        );
        let rx = fs_dialog_with_retry(transport, &tx, 2, RetryPolicy::NonIdempotent).await?;
        let _ = parse_status_reply(&rx, 2, opcodes::SET_DATA)?;
        cur_start = cur_start.saturating_add(chunk_len_u32);
    }

    Ok(())
}

/// Writes a [`Spectrum`] to `view` via `SetData` (`0x014E`), re-encoding each channel's
/// [`Spectrum::roi_flags`] into bit 31 (`ROI_BIT`).
///
/// # Errors
/// Returns [`DetectiveXError::UnsupportedFeature`], [`DetectiveXError::InvalidParameter`], or transport/device errors.
pub async fn set_data<T: UsbTransport + ?Sized>(
    transport: &mut T,
    view: PhaView,
    spectrum: &Spectrum,
) -> Result<()> {
    let raw = spectrum.with_roi_bits();
    set_data_words(transport, view, spectrum.start_channel, &raw).await
}

/// Writes `counts` starting at `start_channel` into `view` via `SetData` (`0x014E`), overlaying
/// bit-31 ROI flags from `roi_mask`.
///
/// # Errors
/// Returns [`DetectiveXError::UnsupportedFeature`], [`DetectiveXError::InvalidParameter`], or transport/device errors.
pub async fn set_data_with_roi_mask<T: UsbTransport + ?Sized>(
    transport: &mut T,
    view: PhaView,
    start_channel: u16,
    counts: &[u32],
    roi_mask: &RoiMask,
) -> Result<()> {
    let merged = roi_mask.apply_to_counts_at(usize::from(start_channel), counts);
    set_data_words(transport, view, start_channel, &merged).await
}

// ============================================================================
// Hardware ROI Control Helpers (0x0048 / 0x0007 / 0x008C / 0x0085)
// ============================================================================

/// Sets hardware ROI flags (bit 31) across `start_channel..start_channel + num_channels`
/// via `SET_ROI` (`0x0048`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `num_channels == 0` or the range exceeds `32,768`,
/// or transport/device errors.
pub async fn set_roi<T: UsbTransport + ?Sized>(
    transport: &mut T,
    start_channel: u32,
    num_channels: u32,
) -> Result<()> {
    validate_roi_range(start_channel, num_channels)?;
    protocol::set_u32x2(
        transport,
        opcodes::SET_ROI,
        start_channel,
        num_channels,
        RetryPolicy::NonIdempotent,
    )
    .await
}

/// Clears hardware ROI flags (bit 31) across `start_channel..start_channel + num_channels`
/// via `CLEAR_ROI` (`0x0007`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `num_channels == 0` or the range exceeds `32,768`,
/// or transport/device errors.
pub async fn clear_roi<T: UsbTransport + ?Sized>(
    transport: &mut T,
    start_channel: u32,
    num_channels: u32,
) -> Result<()> {
    validate_roi_range(start_channel, num_channels)?;
    protocol::set_u32x2(
        transport,
        opcodes::CLEAR_ROI,
        start_channel,
        num_channels,
        RetryPolicy::NonIdempotent,
    )
    .await
}

/// Queries the active hardware ROI `(start, width)` via `SHOW_ROI` (`0x008C`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn show_roi<T: UsbTransport + ?Sized>(transport: &mut T) -> Result<(u32, u32)> {
    protocol::query_u32x2(transport, opcodes::SHOW_ROI, RetryPolicy::Idempotent).await
}

/// Queries the next hardware ROI `(start, width)` via `SHOW_NEXT` (`0x0085`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn show_next_roi<T: UsbTransport + ?Sized>(transport: &mut T) -> Result<(u32, u32)> {
    protocol::query_u32x2(transport, opcodes::SHOW_NEXT, RetryPolicy::Idempotent).await
}

/// Reads the complete per-channel hardware [`RoiMask`] from `view` (`0..conversion_gain`) by
/// inspecting bit 31 (`ROI_BIT`) of each PHA channel word.
///
/// # Errors
/// Returns [`DetectiveXError::UnsupportedFeature`], [`DetectiveXError::InvalidParameter`], or transport/protocol errors.
pub async fn read_roi_mask<T: UsbTransport + ?Sized>(
    transport: &mut T,
    view: PhaView,
    conversion_gain: usize,
) -> Result<RoiMask> {
    let words = read_pha_words(transport, view, 0, conversion_gain).await?;
    Ok(RoiMask::from_raw_words(&words))
}

fn validate_roi_range(start_channel: u32, num_channels: u32) -> Result<()> {
    if num_channels == 0 {
        return Err(DetectiveXError::invalid_parameter(
            "num_channels",
            "ROI length must be > 0",
        ));
    }
    let end = u64::from(start_channel).saturating_add(u64::from(num_channels));
    if end > MAX_TOTAL_PHA_CHANNELS as u64 {
        return Err(DetectiveXError::invalid_parameter(
            "num_channels",
            format!(
                "ROI range {start_channel}..{end} exceeds total PHA memory ({MAX_TOTAL_PHA_CHANNELS})"
            ),
        ));
    }
    Ok(())
}

// ============================================================================
// List Mode Readout, Packed FILETIME Codec & TransportListStream (§2.4.3)
// ============================================================================

/// Packs a 64-bit Windows `FILETIME` into three tagged List Mode header words.
///
/// Encodes `100 ns` ticks since `1601-01-01T00:00:00Z` with tags `0x0100_0000`, `0x0200_0000`,
/// and `0x0300_0000`.
#[must_use]
pub const fn pack_filetime_words(filetime: u64) -> [u32; 3] {
    let lo = (filetime & 0xFFFF_FFFF) as u32;
    let hi = (filetime >> 32_u32) as u32;
    let w1 = FILETIME_WORD1_TAG | (lo & 0x00FF_FFFF);
    let w2 = FILETIME_WORD2_TAG | ((hi & 0x0000_FFFF) << 8_u32) | (lo >> 24_u32);
    let w3 = FILETIME_WORD3_TAG | (hi >> 16_u32);
    [w1, w2, w3]
}

/// Unpacks three tagged List Mode header words back into a 64-bit Windows `FILETIME`.
///
/// Returns `None` if the tag bytes do not match `(0x01, 0x02, 0x03)` or if reserved bits
/// `16..24` of word 3 are non-zero.
#[must_use]
pub const fn unpack_filetime_words(words: [u32; 3]) -> Option<u64> {
    let [w1, w2, w3] = words;
    if (w1 & FILETIME_TAG_MASK) != FILETIME_WORD1_TAG
        || (w2 & FILETIME_TAG_MASK) != FILETIME_WORD2_TAG
        || (w3 & FILETIME_TAG_MASK) != FILETIME_WORD3_TAG
        || (w3 & 0x00FF_0000) != 0
    {
        return None;
    }
    let lo = (w1 & 0x00FF_FFFF) | ((w2 & 0x0000_00FF) << 24_u32);
    let hi = ((w2 >> 8_u32) & 0x0000_FFFF) | ((w3 & 0x0000_FFFF) << 16_u32);
    Some(((hi as u64) << 32_u32) | (lo as u64))
}

/// Converts a [`SystemTime`] into 64-bit Windows `FILETIME` (`100 ns` ticks since
/// `1601-01-01T00:00:00Z`). Times before `UNIX_EPOCH` saturate to the Unix epoch tick count.
#[must_use]
pub fn system_time_to_filetime(time: SystemTime) -> u64 {
    let since_unix = time.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
    let ticks_100ns = since_unix
        .as_secs()
        .saturating_mul(10_000_000)
        .saturating_add(u64::from(since_unix.subsec_nanos() / 100));
    WINDOWS_TO_UNIX_EPOCH_TICKS.saturating_add(ticks_100ns)
}

/// Converts a 64-bit Windows `FILETIME` (`>= 1970-01-01`) back into a [`SystemTime`].
///
/// Returns `None` if `filetime` precedes `UNIX_EPOCH` (`116_444_736_000_000_000`).
#[must_use]
pub fn filetime_to_system_time(filetime: u64) -> Option<SystemTime> {
    let unix_ticks = filetime.checked_sub(WINDOWS_TO_UNIX_EPOCH_TICKS)?;
    let secs = unix_ticks / 10_000_000;
    let rem_ticks = u32::try_from(unix_ticks % 10_000_000).ok()?;
    let nanos = rem_ticks.checked_mul(100)?;
    UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
}

fn current_host_filetime() -> u64 {
    system_time_to_filetime(SystemTime::now())
}

/// Returns the maximum List Mode payload byte count per High-Speed USB transfer for `variant`.
///
/// - [`DetectiveUsbVariant::Detective`] (`PID 0x0010`): unsupported (`DetectiveXError::UnsupportedFeature`).
/// - [`DetectiveUsbVariant::DetectiveX`] (`PID 0x003F`): `0x1FFC` (`8,188`) bytes.
/// - All other High-Speed legacy `Detective`-family variants: `0xFFFC` (`65,532`) bytes.
///
/// # Errors
/// Returns [`DetectiveXError::UnsupportedFeature`] for [`DetectiveUsbVariant::Detective`].
pub const fn max_list_chunk_bytes(variant: DetectiveUsbVariant) -> Result<usize> {
    if !variant.uses_high_speed_get_data() {
        return Err(DetectiveXError::UnsupportedFeature {
            model: variant.model_name(),
            feature: "List Mode",
        });
    }
    if variant.uses_detective_x_framing() {
        Ok(MAX_LIST_CHUNK_BYTES_DETECTIVE_X)
    } else {
        Ok(MAX_LIST_CHUNK_BYTES_LEGACY)
    }
}

/// Decodes a host-prefixed timestamped List Mode word slice (`[w1, w2, w3, event0, ...]`) into a
/// [`ListBatch`].
///
/// This helper is strictly for host-prefixed buffers carrying 3 packed Windows `FILETIME` header
/// words (`0x01xxxxxx`, `0x02xxxxxx`, `0x03xxxxxx`). Raw hardware FIFO streams from
/// `QueryDataFast16` never contain these host-generated header words and are decoded directly by
/// [`read_list_batch`].
#[must_use]
pub fn decode_list_words(
    words: &[u32],
    bytes_read: usize,
    fallback_filetime: Option<u64>,
) -> ListBatch {
    if let [w1, w2, w3, rest @ ..] = words {
        if let Some(ft) = unpack_filetime_words([*w1, *w2, *w3]) {
            return ListBatch {
                events: rest.iter().copied().map(ListEvent::from_raw).collect(),
                bytes_read,
                host_filetime: Some(ft),
            };
        }
    }
    ListBatch::from_raw_words(words, bytes_read).with_host_filetime(fallback_filetime)
}

/// Decodes a length-prefixed timestamped List Mode buffer `[total_bytes, w1, w2, w3, event0, ...]`.
///
/// # Errors
/// Returns [`DetectiveXError::Protocol`] if the buffer is too short, `total_bytes` is inconsistent with
/// the buffer length or not 4-byte aligned, or the 3 FILETIME tag words are invalid.
pub fn decode_timestamped_list_buffer(words: &[u32]) -> Result<ListBatch> {
    let Some(&total_bytes_u32) = words.first() else {
        return Err(DetectiveXError::Protocol(
            "timestamped List Mode buffer is empty".to_owned(),
        ));
    };
    let total_bytes = total_bytes_u32 as usize;
    if total_bytes == 0 {
        return Ok(ListBatch::default());
    }
    if total_bytes < 12 || total_bytes % 4 != 0 {
        return Err(DetectiveXError::Protocol(format!(
            "timestamped List Mode header byte count invalid: {total_bytes}"
        )));
    }
    let payload_words = total_bytes / 4;
    let available = words.len().saturating_sub(1);
    if available < payload_words {
        return Err(DetectiveXError::Protocol(format!(
            "timestamped List Mode buffer truncated: header claims {payload_words} words, have {available}"
        )));
    }
    let [w1, w2, w3] = match words.get(1..4) {
        Some([w1, w2, w3]) => [*w1, *w2, *w3],
        _ => {
            return Err(DetectiveXError::Protocol(
                "timestamped List Mode buffer truncated before FILETIME header".to_owned(),
            ));
        }
    };
    let header_ft = unpack_filetime_words([w1, w2, w3]).ok_or_else(|| {
        DetectiveXError::Protocol(format!(
            "invalid packed FILETIME header words: [0x{w1:08X}, 0x{w2:08X}, 0x{w3:08X}]"
        ))
    })?;
    let event_words = words.get(4..=payload_words).unwrap_or(&[]);
    let fifo_bytes = total_bytes.saturating_sub(12);
    Ok(ListBatch {
        events: event_words
            .iter()
            .copied()
            .map(ListEvent::from_raw)
            .collect(),
        bytes_read: fifo_bytes,
        host_filetime: Some(header_ft),
    })
}

/// Reads a single batch of raw List Mode FIFO events via High-Speed `QueryDataFast16`.
///
/// - Rejects original `Detective` (`PID 0x0010`) with [`DetectiveXError::UnsupportedFeature`].
/// - For `Detective-X` (`PID 0x003F`), clamps `max_bytes` to `<= 0x1FFC` (`8,188`) bytes,
///   rounded down to a 4-byte word boundary.
/// - For High-Speed legacy `Detective`-family variants, clamps `max_bytes` to `<= 0xFFFC`
///   (`65,532`) bytes.
/// - Uses [`RetryPolicy::NonIdempotent`] so a timed-out FIFO read is never re-issued.
/// - Preserves every hardware FIFO word verbatim as a [`ListEvent`] and attaches the host
///   Windows `FILETIME` timestamp.
///
/// # Errors
/// Returns [`DetectiveXError::UnsupportedFeature`] on `Detective`, [`DetectiveXError::InvalidParameter`] if
/// `max_bytes` is in `1..4`, [`DetectiveXError::Protocol`] if the device returns a non-4-byte-aligned
/// payload, or transport errors.
pub async fn read_list_batch<T: UsbTransport + ?Sized>(
    transport: &mut T,
    max_bytes: usize,
) -> Result<ListBatch> {
    let variant = transport.variant();
    let limit = max_list_chunk_bytes(variant)?;

    if max_bytes == 0 {
        return Ok(ListBatch::default());
    }
    if max_bytes < 4 {
        return Err(DetectiveXError::invalid_parameter(
            "max_bytes",
            format!("must be 0 or >= 4 bytes (one 32-bit list word), got {max_bytes}"),
        ));
    }

    let req_bytes = max_bytes.min(limit) & !3;
    let words16 = req_bytes / 2;
    trace!(
        ?variant,
        max_bytes, req_bytes, words16, "USB List Mode QueryDataFast16"
    );

    let rx = protocol::query_data_fast16(transport, 0, words16, RetryPolicy::NonIdempotent).await?;
    if rx.len() % 4 != 0 {
        return Err(DetectiveXError::Protocol(format!(
            "List Mode QueryDataFast16 returned non-4-byte-aligned payload ({} bytes)",
            rx.len()
        )));
    }

    let words: Vec<u32> = rx
        .chunks_exact(4)
        .map(|chunk| chunk.try_into().map_or(0, u32::from_le_bytes))
        .collect();
    let host_ft = current_host_filetime();
    Ok(ListBatch::from_raw_words(&words, rx.len()).with_host_filetime(Some(host_ft)))
}

// ============================================================================
// Sample / InSight Waveform Readout (§2.4.2)
// ============================================================================

/// Reads a Sample / `InSight` oscilloscope waveform (`num_samples <= 0x2000`) starting at
/// `start_sample` into an [`InsightWaveform`].
///
/// Uses High-Speed `QueryDataFast32` on High-Speed variants, and falls back to Full-Speed
/// `QueryData(0x00BB)` on original `Detective` (`PID 0x0010`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `num_samples > 0x2000`, or transport/protocol errors.
pub async fn read_insight_waveform<T: UsbTransport + ?Sized>(
    transport: &mut T,
    start_sample: u32,
    num_samples: usize,
) -> Result<InsightWaveform> {
    if num_samples > MAX_SAMPLE_WORDS {
        return Err(DetectiveXError::invalid_parameter(
            "num_samples",
            format!("must be <= {MAX_SAMPLE_WORDS}, got {num_samples}"),
        ));
    }
    if num_samples == 0 {
        return Ok(InsightWaveform::default());
    }

    let variant = transport.variant();
    trace!(
        ?variant,
        start_sample, num_samples, "USB Sample/InSight waveform readout"
    );

    let raw_words = if variant.uses_high_speed_get_data() {
        protocol::query_data_fast32(
            transport,
            start_sample,
            num_samples,
            RetryPolicy::Idempotent,
        )
        .await?
    } else {
        protocol::query_data_fs(
            transport,
            opcodes::QUERY_DATA,
            start_sample,
            num_samples,
            RetryPolicy::Idempotent,
        )
        .await?
    };

    let samples = raw_words
        .iter()
        .map(|&word| i32::from_le_bytes(word.to_le_bytes()))
        .collect();
    Ok(InsightWaveform { raw_words, samples })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{MockUsbTransport, UsbExchangeKind};
    use crate::types::{AcquisitionMode, ROI_BIT};

    #[tokio::test]
    async fn insight_waveform_reads_hs_and_fs_fallback_and_validates_limit() {
        // High-Speed variant (Detective-X)
        let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        dx.set_operating_mode(AcquisitionMode::Sample);
        dx.set_sample_waveform(vec![(-100_i32).cast_unsigned(), 0, 250, 1024]);
        let wf = read_insight_waveform(&mut dx, 0, 4).await.unwrap();
        assert_eq!(wf.samples, vec![-100_i32, 0_i32, 250_i32, 1_024_i32]);
        assert_eq!(wf.raw_words, vec![(-100_i32).cast_unsigned(), 0, 250, 1024]);
        assert_eq!(
            dx.exchanges().first().unwrap().kind,
            UsbExchangeKind::HsDialog
        );

        // Full-Speed fallback (Detective PID 0x0010)
        let mut det = MockUsbTransport::new(DetectiveUsbVariant::Detective);
        det.set_operating_mode(AcquisitionMode::Sample);
        det.set_sample_waveform(vec![(-50_i32).cast_unsigned(), 42]);
        let wf_fs = read_insight_waveform(&mut det, 0, 2).await.unwrap();
        assert_eq!(wf_fs.samples, vec![-50_i32, 42_i32]);
        assert_eq!(
            det.exchanges().first().unwrap().kind,
            UsbExchangeKind::FsDialog
        );

        // Exceeding 0x2000 samples rejected
        assert!(matches!(
            read_insight_waveform(&mut dx, 0, MAX_SAMPLE_WORDS + 1).await,
            Err(DetectiveXError::InvalidParameter {
                name: "num_samples",
                ..
            })
        ));
    }

    #[tokio::test]
    async fn list_mode_clamps_detective_x_to_0x1ffc_decodes_filetime_and_rejects_pid_0x0010() {
        // 1. FILETIME 3-word packing round-trip across full 64-bit space
        let ft: u64 = 0x01DB_8A12_FEDC_BA98;
        let packed = pack_filetime_words(ft);
        assert_eq!(packed[0] & FILETIME_TAG_MASK, FILETIME_WORD1_TAG);
        assert_eq!(packed[1] & FILETIME_TAG_MASK, FILETIME_WORD2_TAG);
        assert_eq!(packed[2] & FILETIME_TAG_MASK, FILETIME_WORD3_TAG);
        assert_eq!(unpack_filetime_words(packed), Some(ft));

        let now = SystemTime::now();
        let now_ft = system_time_to_filetime(now);
        let rt = filetime_to_system_time(now_ft).unwrap();
        assert!(now.duration_since(rt).unwrap_or_default() < Duration::from_micros(1));

        // 2. Decode timestamped List Mode buffer [byte_len, w1, w2, w3, ev0, ev1]
        let list_buf = [
            20_u32,
            packed[0],
            packed[1],
            packed[2],
            0x0000_1234,
            0x8000_5678,
        ];
        let decoded = decode_timestamped_list_buffer(&list_buf).unwrap();
        assert_eq!(decoded.host_filetime, Some(ft));
        assert_eq!(decoded.bytes_read, 8);
        assert_eq!(
            decoded.events,
            vec![
                ListEvent::from_raw(0x0000_1234),
                ListEvent::from_raw(0x8000_5678)
            ]
        );

        // 3. Original Detective (PID 0x0010) rejects List Mode with UnsupportedFeature
        let mut det = MockUsbTransport::new(DetectiveUsbVariant::Detective);
        assert!(matches!(
            read_list_batch(&mut det, 1024).await,
            Err(DetectiveXError::UnsupportedFeature {
                model: "Detective",
                feature: "List Mode"
            })
        ));
        assert!(matches!(
            TransportListStream::new(&mut det, 1024),
            Err(DetectiveXError::UnsupportedFeature { .. })
        ));

        // 4. Detective-X clamps > 0x1FFC request to 0x1FFC (4094 u16 words = 2047 u32 words)
        //    and preserves every raw FIFO word verbatim (never stripping 0x01../0x02../0x03..).
        let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        dx.set_operating_mode(AcquisitionMode::List);
        let fifo_words: Vec<u32> = (0..2050_u32).map(|idx| 0x0001_0000 + idx).collect();
        dx.push_list_events(&fifo_words);

        let mut stream = TransportListStream::new(&mut dx, 0x8000).unwrap();
        assert_eq!(
            stream.max_bytes_per_batch(),
            MAX_LIST_CHUNK_BYTES_DETECTIVE_X
        );

        let b1 = stream.next_batch().await.unwrap();
        assert!(b1.host_filetime.is_some());
        assert_eq!(b1.events.len(), 2047);
        assert_eq!(b1.bytes_read, MAX_LIST_CHUNK_BYTES_DETECTIVE_X);
        assert_eq!(
            b1.events.first().copied(),
            Some(ListEvent::from_raw(0x0001_0000))
        );
        assert_eq!(
            b1.events.get(2046).copied(),
            Some(ListEvent::from_raw(0x0001_0000 + 2046))
        );

        let b2 = stream.next_batch().await.unwrap();
        assert_eq!(b2.events.len(), 3);
        assert!(b2.host_filetime.is_some());
        assert_eq!(stream.total_events(), 2050);

        // Regression: raw FIFO words coinciding with 0x01../0x02../0x03.. tags MUST NOT be stripped.
        let tricky = [0x0100_0001_u32, 0x0200_0002, 0x0300_0003];
        dx.push_list_events(&tricky);
        let b3 = read_list_batch(&mut dx, 64).await.unwrap();
        assert_eq!(b3.bytes_read, 12);
        assert_eq!(
            b3.events,
            vec![
                ListEvent::from_raw(0x0100_0001),
                ListEvent::from_raw(0x0200_0002),
                ListEvent::from_raw(0x0300_0003),
            ]
        );
        assert!(b3.host_filetime.is_some());

        // Host-prefixed timestamped slice helper still decodes explicit FILETIME prefixes.
        let host_prefixed = [packed[0], packed[1], packed[2], 0x0000_AAAA];
        let ts_decoded = decode_list_words(&host_prefixed, 16, None);
        assert_eq!(ts_decoded.host_filetime, Some(ft));
        assert_eq!(ts_decoded.events, vec![ListEvent::from_raw(0x0000_AAAA)]);

        // Check wire TX requested exact 4094 (0x0FFE) 16-bit words on Detective-X
        let first_hs = dx
            .exchanges()
            .iter()
            .find(|ex| ex.kind == UsbExchangeKind::HsDialog)
            .unwrap();
        assert_eq!(
            first_hs.wire_tx,
            vec![0x01, 0x00, 0x00, 0x00, 0x00, 0xFE, 0x0F, 0x00, 0x00]
        );
    }

    #[tokio::test]
    async fn list_mode_limits_and_set_data_view1_match_per_variant_rules() {
        // Per-variant List Mode chunk limits across all 7 PIDs
        for variant in DetectiveUsbVariant::ALL {
            let res = max_list_chunk_bytes(variant);
            if variant == DetectiveUsbVariant::Detective {
                assert!(matches!(
                    res,
                    Err(DetectiveXError::UnsupportedFeature { .. })
                ));
            } else if variant == DetectiveUsbVariant::DetectiveX {
                assert_eq!(res.unwrap(), MAX_LIST_CHUNK_BYTES_DETECTIVE_X);
            } else {
                assert_eq!(res.unwrap(), MAX_LIST_CHUNK_BYTES_LEGACY);
            }
        }

        // Non-idempotent List Mode FIFO read never retries on Timeout
        let mut md = MockUsbTransport::new(DetectiveUsbVariant::MicroDetective);
        md.set_operating_mode(AcquisitionMode::List);
        md.inject_next_error(DetectiveXError::Timeout(Duration::from_millis(25)));
        assert!(matches!(
            read_list_batch(&mut md, 1024).await,
            Err(DetectiveXError::Timeout(_))
        ));
        assert_eq!(md.exchanges().len(), 1);

        // SetData to View 1 (+0x4000) succeeds on Detective-X and is rejected on Detective-X Board
        let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let sp = Spectrum::from_raw_words(2, &[0x006F | ROI_BIT, 222]);
        set_data(&mut dx, PhaView::View1, &sp).await.unwrap();
        let ex0 = dx.exchanges().first().unwrap();
        assert_eq!(ex0.wire_tx.len(), SET_DATA_TX_LEN + 2);
        assert_eq!(ex0.wire_tx.first().copied(), Some(0x01));
        assert_eq!(dx.pha_memory().get(0x4002).copied(), Some(0x006F | ROI_BIT));
        assert_eq!(dx.pha_memory().get(0x4003).copied(), Some(222));

        let mut board = MockUsbTransport::new(DetectiveUsbVariant::DetectiveXBoard);
        assert!(matches!(
            set_data(&mut board, PhaView::View1, &sp).await,
            Err(DetectiveXError::UnsupportedFeature { .. })
        ));
    }

    #[tokio::test]
    async fn pha_16384_chunking_view0_view1_and_roi_separation() {
        // Detective-X (PID 0x003F): HS QueryDataFast32, 9-byte wire TX, View 0 & View 1 (+0x4000).
        let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let mut view0 = vec![0_u32; MAX_PHA_CHANNELS_PER_VIEW];
        let mut view1 = vec![0_u32; MAX_PHA_CHANNELS_PER_VIEW];
        for (idx, (slot0, slot1)) in view0.iter_mut().zip(view1.iter_mut()).enumerate() {
            let idx_u32 = u32::try_from(idx).unwrap_or(0);
            let roi = if idx % 1000 == 0 { ROI_BIT } else { 0 };
            *slot0 = idx_u32 | roi;
            *slot1 = idx_u32.saturating_add(50_000) | (if idx == 16_383 { ROI_BIT } else { 0 });
        }
        dx.set_pha_view0(&view0);
        dx.set_pha_view1(&view1);

        // Full 16,384-ch View 0 readout -> exactly 2 HS chunks of 8,192 channels each.
        let sp0 = read_full_pha_spectrum(&mut dx, PhaView::View0, 0x4000)
            .await
            .unwrap();
        assert_eq!(sp0.len(), 0x4000);
        assert_eq!(sp0.counts.first().copied(), Some(0));
        assert_eq!(sp0.roi_flags.first().copied(), Some(true));
        assert_eq!(sp0.counts.get(1000).copied(), Some(1000));
        assert_eq!(sp0.roi_flags.get(1000).copied(), Some(true));
        assert_eq!(sp0.roi_flags.get(1001).copied(), Some(false));
        assert_eq!(sp0.counts.get(16_383).copied(), Some(16_383));
        assert_eq!(dx.exchanges().len(), 2);
        // Verify 9-byte Detective-X HS request wire bytes: [0x01, start_le32, 0x2000_le32]
        assert_eq!(
            dx.exchanges().first().unwrap().wire_tx,
            vec![0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00]
        );
        assert_eq!(
            dx.exchanges().get(1).unwrap().wire_tx,
            vec![0x01, 0x00, 0x20, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00]
        );

        // View 1 (+0x4000) readout on Detective-X
        dx.clear_exchanges();
        let sp1 = read_pha_spectrum(&mut dx, PhaView::View1, 0, 0x4000)
            .await
            .unwrap();
        assert_eq!(sp1.counts.first().copied(), Some(50_000));
        assert_eq!(sp1.roi_flags.first().copied(), Some(false));
        assert_eq!(sp1.counts.get(16_383).copied(), Some(66_383));
        assert_eq!(sp1.roi_flags.get(16_383).copied(), Some(true));
        assert_eq!(
            dx.exchanges().first().unwrap().wire_tx,
            vec![0x01, 0x00, 0x40, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00]
        );
        assert_eq!(
            dx.exchanges().get(1).unwrap().wire_tx,
            vec![0x01, 0x00, 0x60, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00]
        );

        // Detective-X Board (PID 0x003E): legacy HS framing (8-byte wire TX, NO dev_seg), rejects View 1!
        let mut board = MockUsbTransport::new(DetectiveUsbVariant::DetectiveXBoard);
        board.set_pha_view0(&[11, 0x16 | ROI_BIT, 33]);
        let b_sp = read_pha_spectrum(&mut board, PhaView::View0, 0, 3)
            .await
            .unwrap();
        assert_eq!(b_sp.counts, vec![11, 22, 33]);
        assert_eq!(b_sp.roi_flags, vec![false, true, false]);
        assert_eq!(board.exchanges().first().unwrap().wire_tx.len(), 8);
        assert!(matches!(
            read_pha_spectrum(&mut board, PhaView::View1, 0, 3).await,
            Err(DetectiveXError::UnsupportedFeature { .. })
        ));

        // Original Detective (PID 0x0010): Full-Speed QueryData (0x00BB) fallback.
        let mut det = MockUsbTransport::new(DetectiveUsbVariant::Detective);
        det.set_pha_view0(&[7, 0x08 | ROI_BIT, 9, 10]);
        let d_sp = read_pha_spectrum(&mut det, PhaView::View0, 0, 4)
            .await
            .unwrap();
        assert_eq!(d_sp.counts, vec![7, 8, 9, 10]);
        assert_eq!(d_sp.roi_flags, vec![false, true, false, false]);
        let det_ex = det.exchanges().first().unwrap();
        assert_eq!(det_ex.kind, UsbExchangeKind::FsDialog);
        assert_eq!(
            det_ex.tx.get(0..2),
            Some(opcodes::QUERY_DATA.to_le_bytes().as_slice())
        );
    }

    #[tokio::test]
    async fn pha_short_read_advances_cleanly_and_zero_progress_errors() {
        use crate::transport::BoxFuture;
        use std::collections::VecDeque;

        struct ScriptedHsTransport {
            replies: VecDeque<Vec<u8>>,
            variant: DetectiveUsbVariant,
        }

        impl UsbTransport for ScriptedHsTransport {
            fn fs_dialog<'tx>(
                &'tx mut self,
                _tx: &'tx [u8],
                _len: usize,
            ) -> BoxFuture<'tx, Result<Vec<u8>>> {
                Box::pin(async { Ok(vec![0, 0]) })
            }
            fn hs_dialog<'tx>(
                &'tx mut self,
                _tx: &'tx [u8],
                _max: usize,
            ) -> BoxFuture<'tx, Result<Vec<u8>>> {
                let next = self.replies.pop_front().unwrap_or_default();
                Box::pin(async move { Ok(next) })
            }
            fn raw_fs_read(&mut self, _max: usize) -> BoxFuture<'_, Result<Vec<u8>>> {
                Box::pin(async { Ok(Vec::new()) })
            }
            fn raw_fs_write<'tx>(&'tx mut self, _tx: &'tx [u8]) -> BoxFuture<'tx, Result<()>> {
                Box::pin(async { Ok(()) })
            }
            fn serial_number(&self) -> Option<&str> {
                Some("SCRIPTED-HS")
            }
            fn variant(&self) -> DetectiveUsbVariant {
                self.variant
            }
        }

        // Short read splits 4 words across two replies (2 words + 2 words)
        let mut transport = ScriptedHsTransport {
            replies: VecDeque::from([
                [10_u32.to_le_bytes(), 20_u32.to_le_bytes()].concat(),
                [30_u32.to_le_bytes(), 40_u32.to_le_bytes()].concat(),
            ]),
            variant: DetectiveUsbVariant::DetectiveX,
        };
        let words = read_pha_words(&mut transport, PhaView::View0, 0, 4)
            .await
            .unwrap();
        assert_eq!(words, vec![10, 20, 30, 40]);

        // Zero-byte reply returns Protocol error rather than looping infinitely
        let mut empty_t = ScriptedHsTransport {
            replies: VecDeque::from([Vec::new()]),
            variant: DetectiveUsbVariant::DetectiveX,
        };
        assert!(matches!(
            read_pha_words(&mut empty_t, PhaView::View0, 0, 4).await,
            Err(DetectiveXError::Protocol(_))
        ));

        // Non-4-byte-aligned List Mode reply returns Protocol error
        let mut unaligned_t = ScriptedHsTransport {
            replies: VecDeque::from([vec![0x01, 0x02, 0x03]]),
            variant: DetectiveUsbVariant::DetectiveX,
        };
        assert!(matches!(
            read_list_batch(&mut unaligned_t, 64).await,
            Err(DetectiveXError::Protocol(_))
        ));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_covers_pha_view() {
        for view in [PhaView::View0, PhaView::View1] {
            let json = serde_json::to_string(&view).unwrap();
            let decoded: PhaView = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, view);
        }
    }

    #[tokio::test]
    async fn set_data_chunks_62_channels_in_260b_packets_and_preserves_rois() {
        let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        // 130 channels -> 3 chunks: 62 + 62 + 6
        let counts: Vec<u32> = (0..130_u32).map(|idx| idx * 3).collect();
        let mut mask = RoiMask::new(200);
        mask.set_range(10, 5);
        mask.set_range(135, 3);

        set_data_with_roi_mask(&mut dx, PhaView::View0, 10, &counts, &mask)
            .await
            .unwrap();

        assert_eq!(dx.exchanges().len(), 3);
        for ex in dx.exchanges() {
            assert_eq!(ex.tx.len(), SET_DATA_TX_LEN);
            assert_eq!(ex.tx.get(0..4), Some([0x4E, 0x01, 0x02, 0x00].as_slice()));
        }
        // Check BE start & count on chunk 0, 1, 2
        assert_eq!(
            dx.exchanges().first().unwrap().tx.get(4..12),
            Some([0_u8, 0, 0, 10, 0, 0, 0, 62].as_slice())
        );
        assert_eq!(
            dx.exchanges().get(1).unwrap().tx.get(4..12),
            Some([0_u8, 0, 0, 72, 0, 0, 0, 62].as_slice())
        );
        assert_eq!(
            dx.exchanges().get(2).unwrap().tx.get(4..12),
            Some([0_u8, 0, 0, 134, 0, 0, 0, 6].as_slice())
        );

        // Read back and verify counts + ROI bit 31 survived intact.
        let readback = read_pha_spectrum(&mut dx, PhaView::View0, 10, 130)
            .await
            .unwrap();
        assert_eq!(readback.counts, counts);
        assert_eq!(readback.roi_flags.first().copied(), Some(true)); // channel 10
        assert_eq!(readback.roi_flags.get(4).copied(), Some(true)); // channel 14
        assert_eq!(readback.roi_flags.get(5).copied(), Some(false)); // channel 15
        assert_eq!(readback.roi_flags.get(125).copied(), Some(true)); // channel 135
        assert_eq!(readback.roi_flags.get(127).copied(), Some(true)); // channel 137

        // Hardware SET_ROI / CLEAR_ROI / SHOW_ROI / read_roi_mask
        set_roi(&mut dx, 200, 10).await.unwrap();
        let (first_start, first_width) = show_roi(&mut dx).await.unwrap();
        assert_eq!((first_start, first_width), (10, 5));
        clear_roi(&mut dx, 10, 5).await.unwrap();
        let full_mask = read_roi_mask(&mut dx, PhaView::View0, 512).await.unwrap();
        assert!(!full_mask.is_roi(10));
        assert!(full_mask.is_roi(135));
        assert!(full_mask.is_roi(200));
        assert!(full_mask.is_roi(209));
        assert!(!full_mask.is_roi(210));
    }
}

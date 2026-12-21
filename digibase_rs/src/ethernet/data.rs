//! Ethernet `digiBASE-E` bulk data readout and memory engine helpers.
//!
//! Covers `MMGetData` (`0x00BB`), List Mode FIFO chunking (`0x351A`), `InSight` oscilloscope
//! capture (`0x3000`/`0x3008`), and hardware ROI / spectrum memory engine helpers
//! (`0x3400..0x3418`).

use std::fmt;

use tracing::{debug, trace};

use crate::error::{DigiBaseError, Result};
use crate::ethernet::protocol::{
    CMD_MM_GET_DATA, read_reg_u16, read_reg_u32, write_reg_u16, write_reg_u32,
};
use crate::ethernet::registers::{
    INSIGHT_ARM_STROBE, LIST_FIFO_HALFWORDS_MASK, MEM_CLEAR_BOTH_VIEWS_COUNT, MEM_CMD_AND_MASK,
    MEM_CMD_OR_MASK, MEM_VIEW_1_OFFSET, REG_INSIGHT_CTRL, REG_LIST_FIFO_HALFWORDS, REG_MEM_BUSY,
    REG_MEM_CMD, REG_MEM_COUNT, REG_MEM_OPERAND, REG_MEM_START, REG_STATUS, STATUS_WFM_READY,
};
use crate::transport::EthernetTransport;
use crate::types::{
    COUNT_MASK, InsightWaveform, ListBatch, ROI_BIT, RetryPolicy, RoiMask, Spectrum,
};

/// Maximum number of 32-bit List Mode words read per `MMGetData` (`0x00BB`) transfer (`0x800` = `2048` words = `8192` B).
pub const MAX_LIST_CHUNK_WORDS: usize = 0x800;

/// Default `InSight` oscilloscope capture length on Ethernet `digiBASE-E` (`0x400` = `1024` samples).
pub const ETHERNET_INSIGHT_SAMPLES: u16 = 0x0400;

/// Maximum per-view channel span (`0x1000` = `4096`), matching the Routed View 1 base offset
/// so View 0 (`0..0x1000`) can never bleed into View 1 (`0x1000..0x2000`) or exceed `u16::MAX`
/// bytes in `MMCmd`.
pub const MAX_VIEW_CHANNELS: u16 = 0x1000;

const _: () = assert!(
    MEM_VIEW_1_OFFSET == 0x1000 && MAX_VIEW_CHANNELS == 0x1000,
    "MAX_VIEW_CHANNELS must equal MEM_VIEW_1_OFFSET"
);

/// Maximum number of `0x3404` memory-engine busy polls before returning [`DigiBaseError::Protocol`].
const MEM_BUSY_MAX_POLLS: usize = 1000;

/// Lightweight async List Mode batch poller over an [`EthernetTransport`].
pub struct ListStream<'transport, T: EthernetTransport + ?Sized> {
    max_words_per_batch: usize,
    transport: &'transport mut T,
}

impl<T: EthernetTransport + ?Sized> fmt::Debug for ListStream<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListStream")
            .field("max_words_per_batch", &self.max_words_per_batch)
            .field("transport", &self.transport.peer_description())
            .finish()
    }
}

impl<'transport, T: EthernetTransport + ?Sized> ListStream<'transport, T> {
    /// Creates a new [`ListStream`] draining up to `max_words_per_batch` words per poll.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`] if `max_words_per_batch == 0`.
    pub fn new(transport: &'transport mut T, max_words_per_batch: usize) -> Result<Self> {
        if max_words_per_batch == 0 {
            return Err(DigiBaseError::invalid_parameter(
                "max_words_per_batch",
                "must be >= 1",
            ));
        }
        Ok(Self {
            max_words_per_batch,
            transport,
        })
    }

    /// Reads the next batch of List Mode events from the hardware FIFO (returns an empty
    /// [`ListBatch`] when no events are currently buffered).
    ///
    /// # Errors
    /// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
    pub async fn next_batch(&mut self) -> Result<ListBatch> {
        read_list_batch(self.transport, self.max_words_per_batch).await
    }
}

fn encode_mm_get_data_payload(start_channel: u16, count: u16) -> [u8; 6] {
    let mut tx = [0_u8; 6];
    tx[2..4].copy_from_slice(&start_channel.to_le_bytes());
    tx[4..6].copy_from_slice(&count.to_le_bytes());
    tx
}

fn validate_channel_range(
    view: u8,
    start_channel: u16,
    num_channels: u16,
    max_channels: u16,
) -> Result<()> {
    if view > 1 {
        return Err(DigiBaseError::invalid_parameter(
            "view",
            format!("must be 0 (Regular) or 1 (Routed), got {view}"),
        ));
    }
    if max_channels == 0 || max_channels > MAX_VIEW_CHANNELS {
        return Err(DigiBaseError::invalid_parameter(
            "max_channels",
            format!("must be in 1..={MAX_VIEW_CHANNELS}, got {max_channels}"),
        ));
    }
    if start_channel >= max_channels {
        return Err(DigiBaseError::invalid_parameter(
            "start_channel",
            format!("must be < {max_channels}, got {start_channel}"),
        ));
    }
    let end = u32::from(start_channel).saturating_add(u32::from(num_channels));
    if end > u32::from(max_channels) {
        return Err(DigiBaseError::invalid_parameter(
            "num_channels",
            format!(
                "start_channel ({start_channel}) + num_channels ({num_channels}) exceeds {max_channels}"
            ),
        ));
    }
    Ok(())
}

// --- PHA Spectrum Readout ---

/// Reads a PHA spectrum range (`start_channel..start_channel + num_channels`) from Regular View 0
/// via `MMGetData` (`0x00BB`, [`RetryPolicy::Idempotent`]).
///
/// Decodes little-endian `u32` words into [`Spectrum::from_raw_words`], automatically separating
/// hardware bit-31 ROI flags ([`ROI_BIT`]) from 31-bit channel counts ([`COUNT_MASK`]).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if the channel range exceeds `max_channels`, or transport /
/// [`DigiBaseError::Protocol`] errors.
pub async fn read_pha_spectrum<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    start_channel: u16,
    num_channels: u16,
    max_channels: u16,
) -> Result<Spectrum> {
    read_pha_spectrum_view(transport, 0, start_channel, num_channels, max_channels).await
}

/// Reads a PHA spectrum range from `view` (`0` = Regular, `1` = Routed `+0x1000`) via
/// `MMGetData` (`0x00BB`, [`RetryPolicy::Idempotent`]).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `view > 1` or the channel range exceeds `max_channels`,
/// or transport / [`DigiBaseError::Protocol`] errors.
pub async fn read_pha_spectrum_view<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    view: u8,
    start_channel: u16,
    num_channels: u16,
    max_channels: u16,
) -> Result<Spectrum> {
    validate_channel_range(view, start_channel, num_channels, max_channels)?;
    if num_channels == 0 {
        return Ok(Spectrum {
            start_channel,
            counts: Vec::new(),
            roi_flags: Vec::new(),
            live_time: None,
            real_time: None,
        });
    }

    let wire_start = if view > 0 {
        start_channel
            .checked_add(MAX_VIEW_CHANNELS)
            .ok_or_else(|| {
                DigiBaseError::invalid_parameter(
                    "start_channel",
                    format!("view 1 offset overflows u16 for start_channel {start_channel}"),
                )
            })?
    } else {
        start_channel
    };

    let payload = encode_mm_get_data_payload(wire_start, num_channels);
    let expected_rx_len = usize::from(num_channels).saturating_mul(4);
    trace!(
        view,
        start_channel, wire_start, num_channels, expected_rx_len, "Ethernet PHA MMGetData (0x00BB)"
    );
    let rx = transport
        .mm_cmd(
            CMD_MM_GET_DATA,
            &payload,
            expected_rx_len,
            RetryPolicy::Idempotent,
            None,
        )
        .await?;
    if rx.len() != expected_rx_len {
        return Err(DigiBaseError::Protocol(format!(
            "PHA MMGetData (0x00BB) expected {expected_rx_len} bytes, got {} bytes",
            rx.len()
        )));
    }

    let words: Vec<u32> = rx
        .chunks_exact(4)
        .filter_map(|chunk| <[u8; 4]>::try_from(chunk).ok())
        .map(u32::from_le_bytes)
        .collect();
    Ok(Spectrum::from_raw_words(start_channel, &words))
}

// --- List Mode Readout ---

/// Queries the number of unread 32-bit List Mode words in the output FIFO.
///
/// Reads [`REG_LIST_FIFO_HALFWORDS`] (`0x351A`, [`RetryPolicy::Idempotent`]):
/// `words = (ReadRegL(0x351A) & 0x7FFFF) >> 1`.
///
/// # Errors
/// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
pub async fn read_list_fifo_available_words<T: EthernetTransport + ?Sized>(
    transport: &mut T,
) -> Result<usize> {
    let raw = read_reg_u32(transport, REG_LIST_FIFO_HALFWORDS).await?;
    let halfwords = raw & LIST_FIFO_HALFWORDS_MASK;
    usize::try_from(halfwords >> 1_u32)
        .map_err(|err| DigiBaseError::Protocol(format!("halfword count overflows usize: {err}")))
}

/// Drains up to `max_words` 32-bit List Mode events from the hardware FIFO via `MMGetData`
/// (`0x00BB`).
///
/// Queries the live FIFO fill level via [`read_list_fifo_available_words`] (`0x351A`), caps the
/// transfer to `min(available, max_words)`, and reads in chunks of at most
/// [`MAX_LIST_CHUNK_WORDS`] (`2048` words) per `MMCmd(0x00BB)` with payload
/// `[0x00, 0x00, 0x00, 0x00, chunk_le]` and **[`RetryPolicy::NonIdempotent`]** so FIFO-draining
/// reads are never re-transmitted after bytes leave the socket.
///
/// # Errors
/// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
pub async fn read_list_batch<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    max_words: usize,
) -> Result<ListBatch> {
    if max_words == 0 {
        return Ok(ListBatch::default());
    }

    let available = read_list_fifo_available_words(transport).await?;
    let to_read = available.min(max_words);
    if to_read == 0 {
        return Ok(ListBatch::default());
    }

    let mut words = Vec::with_capacity(to_read);
    let mut total_bytes = 0_usize;
    let mut remaining = to_read;

    while remaining > 0 {
        let chunk = remaining.min(MAX_LIST_CHUNK_WORDS);
        let chunk_u16 = u16::try_from(chunk).map_err(|err| {
            DigiBaseError::invalid_parameter(
                "max_words",
                format!("chunk size overflows u16: {err}"),
            )
        })?;
        let payload = encode_mm_get_data_payload(0, chunk_u16);
        let expected_rx_len = chunk.saturating_mul(4);
        trace!(
            chunk,
            remaining, expected_rx_len, "Ethernet List Mode MMGetData (0x00BB)"
        );
        let rx = transport
            .mm_cmd(
                CMD_MM_GET_DATA,
                &payload,
                expected_rx_len,
                RetryPolicy::NonIdempotent,
                None,
            )
            .await?;
        if rx.len() != expected_rx_len {
            return Err(DigiBaseError::Protocol(format!(
                "List Mode MMGetData (0x00BB) expected {expected_rx_len} bytes, got {} bytes",
                rx.len()
            )));
        }

        for word_bytes in rx.chunks_exact(4) {
            if let Ok(arr) = <[u8; 4]>::try_from(word_bytes) {
                words.push(u32::from_le_bytes(arr));
            }
        }
        total_bytes = total_bytes.saturating_add(rx.len());
        remaining = remaining.saturating_sub(chunk);
    }

    Ok(ListBatch::from_raw_words(&words, total_bytes))
}

// --- InSight Oscilloscope Readout ---

/// Arms the Ethernet `digiBASE-E` `InSight` oscilloscope trigger by pulsing [`REG_INSIGHT_CTRL`]
/// (`0x3008`) bit `7` (`0x0080`) high then low (`1 -> 0`).
///
/// # Errors
/// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
pub async fn arm_insight<T: EthernetTransport + ?Sized>(transport: &mut T) -> Result<()> {
    debug!("Ethernet ArmInsight (0x3008 bit 7 high -> low)");
    let ctrl = read_reg_u16(transport, REG_INSIGHT_CTRL).await?;
    write_reg_u16(
        transport,
        REG_INSIGHT_CTRL,
        ctrl | INSIGHT_ARM_STROBE,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u16(
        transport,
        REG_INSIGHT_CTRL,
        ctrl & !INSIGHT_ARM_STROBE,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    Ok(())
}

/// Reads an `InSight` / Sample waveform capture via `MMGetData` (`0x00BB`), then re-arms `InSight`
/// via [`arm_insight`].
///
/// Checks [`REG_STATUS`] (`0x3000`) bit `4` (`STATUS_WFM_READY` = `0x0010`) before reading; if no
/// waveform is ready, returns `Err(DigiBaseError::CommandRejected { macro_code: 0, micro_code: 0x80 })`
/// (ORTEC micro status bit `0x80`). Standard capture length is [`ETHERNET_INSIGHT_SAMPLES`]
/// (`1024`).
///
/// Unlike USB `digiBASE` (which shifts bit 23 into a marker flag and sign-extends 23-bit ADC
/// samples), Ethernet `digiBASE-E` returns native 32-bit little-endian waveform words verbatim;
/// each word is stored directly as `raw as i32` in [`InsightWaveform::samples`], preserved in
/// [`InsightWaveform::raw_words`], and [`InsightWaveform::markers`] is filled with `false`.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `num_samples == 0 || num_samples > 1024`,
/// [`DigiBaseError::CommandRejected`] (`0, 0x80`) if no waveform is ready, or transport / protocol errors.
pub async fn read_insight_waveform<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    num_samples: u16,
) -> Result<InsightWaveform> {
    if num_samples == 0 || num_samples > ETHERNET_INSIGHT_SAMPLES {
        return Err(DigiBaseError::invalid_parameter(
            "num_samples",
            format!("must be in 1..={ETHERNET_INSIGHT_SAMPLES}, got {num_samples}"),
        ));
    }

    let status = read_reg_u16(transport, REG_STATUS).await?;
    if (status & STATUS_WFM_READY) == 0 {
        return Err(DigiBaseError::CommandRejected {
            macro_code: 0,
            micro_code: 0x80,
        });
    }

    let payload = encode_mm_get_data_payload(0, num_samples);
    let expected_rx_len = usize::from(num_samples).saturating_mul(4);
    trace!(
        num_samples,
        expected_rx_len, "Ethernet InSight MMGetData (0x00BB)"
    );
    let rx = transport
        .mm_cmd(
            CMD_MM_GET_DATA,
            &payload,
            expected_rx_len,
            RetryPolicy::Idempotent,
            None,
        )
        .await?;
    if rx.len() != expected_rx_len {
        return Err(DigiBaseError::Protocol(format!(
            "InSight MMGetData (0x00BB) expected {expected_rx_len} bytes, got {} bytes",
            rx.len()
        )));
    }

    let mut raw_words = Vec::with_capacity(usize::from(num_samples));
    let mut samples = Vec::with_capacity(usize::from(num_samples));
    let mut markers = Vec::with_capacity(usize::from(num_samples));
    for chunk in rx.chunks_exact(4) {
        if let Ok(arr) = <[u8; 4]>::try_from(chunk) {
            let raw = u32::from_le_bytes(arr);
            raw_words.push(raw);
            samples.push(i32::from_le_bytes(arr));
            markers.push(false);
        }
    }

    arm_insight(transport).await?;

    Ok(InsightWaveform {
        markers,
        raw_words,
        samples,
    })
}

// --- Spectrum Memory Engine (0x3400..0x3418) & Hardware ROI Helpers ---

/// Polls [`REG_MEM_BUSY`] (`0x3404`) until the spectrum memory engine reports idle (`0`).
///
/// # Errors
/// Returns transport, [`DigiBaseError::CommandRejected`], or [`DigiBaseError::Protocol`] if the engine remains
/// busy after the poll limit.
pub async fn wait_mem_not_busy<T: EthernetTransport + ?Sized>(transport: &mut T) -> Result<()> {
    for _ in 0..MEM_BUSY_MAX_POLLS {
        if read_reg_u16(transport, REG_MEM_BUSY).await? == 0 {
            return Ok(());
        }
    }
    Err(DigiBaseError::Protocol(format!(
        "spectrum memory engine (0x{REG_MEM_BUSY:04X}) remained busy after {MEM_BUSY_MAX_POLLS} polls"
    )))
}

async fn run_mem_engine<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    operand: u32,
    start: u32,
    count: u32,
) -> Result<()> {
    trace!(
        cmd,
        operand = format_args!("0x{operand:08X}"),
        start,
        count,
        "Ethernet memory engine op (0x3400..0x3418)"
    );
    write_reg_u32(
        transport,
        REG_MEM_OPERAND,
        operand,
        RetryPolicy::NonIdempotent,
    )
    .await?;
    write_reg_u32(transport, REG_MEM_START, start, RetryPolicy::NonIdempotent).await?;
    write_reg_u32(transport, REG_MEM_COUNT, count, RetryPolicy::NonIdempotent).await?;
    write_reg_u16(transport, REG_MEM_CMD, cmd, RetryPolicy::NonIdempotent).await?;
    wait_mem_not_busy(transport).await
}

/// Clears PHA spectrum memory across both views (`0x2000` channels) via the `0x3400..0x3418`
/// memory engine.
///
/// When `clear_rois` is `false`, ANDs every channel with [`ROI_BIT`] (`0x8000_0000`) to preserve
/// hardware ROI flags; when `true`, ANDs with `0x0000_0000` to wipe counts and ROIs together.
///
/// # Errors
/// Returns transport, [`DigiBaseError::Protocol`], or [`DigiBaseError::CommandRejected`] errors.
pub async fn clear_pha_data<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    clear_rois: bool,
) -> Result<()> {
    let operand = if clear_rois { 0x0000_0000 } else { ROI_BIT };
    run_mem_engine(
        transport,
        MEM_CMD_AND_MASK,
        operand,
        0,
        MEM_CLEAR_BOTH_VIEWS_COUNT,
    )
    .await
}

/// Writes raw 32-bit spectrum words into Regular View 0 starting at `start_channel` via the
/// `0x3400..0x3418` memory engine (`SetData` clear-then-OR sequence).
///
/// Adjacent identical words are coalesced into contiguous memory-engine runs.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if the range exceeds `max_channels`, or transport /
/// protocol / [`DigiBaseError::CommandRejected`] errors.
pub async fn write_pha_data<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    start_channel: u16,
    words: &[u32],
    max_channels: u16,
) -> Result<()> {
    write_pha_data_view(transport, 0, start_channel, words, max_channels).await
}

/// Writes raw 32-bit spectrum words into `view` (`0` = Regular, `1` = Routed `+0x1000`) starting
/// at `start_channel` via the `0x3400..0x3418` memory engine.
///
/// Writes full 32-bit words verbatim (including bit 31 [`ROI_BIT`]); callers that need to
/// preserve hardware ROI bit 31 (`0x8000_0000`) should mask counts separately.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `view > 1`, `max_channels` is outside `1..=4096`, or
/// the range exceeds `max_channels`, or transport / protocol / [`DigiBaseError::CommandRejected`] errors.
pub async fn write_pha_data_view<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    view: u8,
    start_channel: u16,
    words: &[u32],
    max_channels: u16,
) -> Result<()> {
    let num_channels = u16::try_from(words.len()).map_err(|err| {
        DigiBaseError::invalid_parameter(
            "words",
            format!("word slice length {} exceeds u16::MAX: {err}", words.len()),
        )
    })?;
    validate_channel_range(view, start_channel, num_channels, max_channels)?;
    if words.is_empty() {
        return Ok(());
    }

    let base_start =
        u32::from(start_channel).saturating_add(if view > 0 { MEM_VIEW_1_OFFSET } else { 0 });
    // Clear the target span first so OR writes exact 32-bit values.
    run_mem_engine(
        transport,
        MEM_CMD_AND_MASK,
        0x0000_0000,
        base_start,
        u32::from(num_channels),
    )
    .await?;

    let mut offset = 0_u32;
    for run in words.chunk_by(|lhs, rhs| lhs == rhs) {
        let run_len = u32::try_from(run.len()).map_err(|err| {
            DigiBaseError::invalid_parameter("words", format!("run length overflows u32: {err}"))
        })?;
        if let Some(&val) = run.first() {
            if val != 0 {
                run_mem_engine(
                    transport,
                    MEM_CMD_OR_MASK,
                    val,
                    base_start.saturating_add(offset),
                    run_len,
                )
                .await?;
            }
        }
        offset = offset.saturating_add(run_len);
    }

    Ok(())
}

/// Sets hardware ROI bit 31 (`0x8000_0000`) across `start_channel..start_channel + num_channels`
/// in `view` (`0` = Regular, `1` = Routed) via the `0x3400..0x3418` memory engine (`MEM_CMD = 6`).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `view > 1` or the range exceeds `max_channels`, or
/// transport / protocol / [`DigiBaseError::CommandRejected`] errors.
pub async fn set_roi_range<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    view: u8,
    start_channel: u16,
    num_channels: u16,
    max_channels: u16,
) -> Result<()> {
    validate_channel_range(view, start_channel, num_channels, max_channels)?;
    if num_channels == 0 {
        return Ok(());
    }
    let wire_start =
        u32::from(start_channel).saturating_add(if view > 0 { MEM_VIEW_1_OFFSET } else { 0 });
    run_mem_engine(
        transport,
        MEM_CMD_OR_MASK,
        ROI_BIT,
        wire_start,
        u32::from(num_channels),
    )
    .await
}

/// Clears hardware ROI bit 31 across `start_channel..start_channel + num_channels` in `view`.
///
/// Uses `MEM_CMD = 7` (operand `0x7FFF_FFFF`) via the `0x3400..0x3418` memory engine, preserving
/// 31-bit channel counts.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `view > 1` or the range exceeds `max_channels`, or
/// transport / protocol / [`DigiBaseError::CommandRejected`] errors.
pub async fn clear_roi_range<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    view: u8,
    start_channel: u16,
    num_channels: u16,
    max_channels: u16,
) -> Result<()> {
    validate_channel_range(view, start_channel, num_channels, max_channels)?;
    if num_channels == 0 {
        return Ok(());
    }
    let wire_start =
        u32::from(start_channel).saturating_add(if view > 0 { MEM_VIEW_1_OFFSET } else { 0 });
    run_mem_engine(
        transport,
        MEM_CMD_AND_MASK,
        COUNT_MASK,
        wire_start,
        u32::from(num_channels),
    )
    .await
}

/// Reads all hardware ROI flags for `0..max_channels` in `view` (`0` = Regular, `1` = Routed)
/// by reading spectrum memory via [`read_pha_spectrum_view`] and extracting bit 31.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `view > 1` or `max_channels == 0`, or transport /
/// [`DigiBaseError::Protocol`] errors.
pub async fn read_all_rois<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    view: u8,
    max_channels: u16,
) -> Result<RoiMask> {
    let spectrum = read_pha_spectrum_view(transport, view, 0, max_channels, max_channels).await?;
    Ok(RoiMask {
        channels: spectrum.roi_flags,
    })
}

/// Replaces all hardware ROI flags in volatile spectrum RAM for `0..max_channels` in `view`.
///
/// Clears all existing ROI bits in `view` (`0` = Regular, `1` = Routed) and sets each contiguous
/// marked range in `mask` via the `0x3400..0x3418` memory engine without disturbing 31-bit
/// channel counts.
///
/// Note: this updates the live hardware spectrum memory ROI bits only; it does **not** persist
/// the `"ROIs"` flash key via `0x002C` + `0x2AFB`.
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `view > 1`, `max_channels` is outside `1..=4096`, or
/// `mask.len() > usize::from(max_channels)`, or transport / protocol / [`DigiBaseError::CommandRejected`]
/// errors.
pub async fn save_all_rois<T: EthernetTransport + ?Sized>(
    transport: &mut T,
    view: u8,
    mask: &RoiMask,
    max_channels: u16,
) -> Result<()> {
    if view > 1 {
        return Err(DigiBaseError::invalid_parameter(
            "view",
            format!("must be 0 (Regular) or 1 (Routed), got {view}"),
        ));
    }
    if max_channels == 0 || max_channels > MAX_VIEW_CHANNELS {
        return Err(DigiBaseError::invalid_parameter(
            "max_channels",
            format!("must be in 1..={MAX_VIEW_CHANNELS}, got {max_channels}"),
        ));
    }
    if mask.len() > usize::from(max_channels) {
        return Err(DigiBaseError::invalid_parameter(
            "mask",
            format!(
                "ROI mask length ({}) exceeds max_channels ({max_channels})",
                mask.len()
            ),
        ));
    }

    clear_roi_range(transport, view, 0, max_channels, max_channels).await?;

    let mut offset = 0_u16;
    for run in mask.channels.chunk_by(|lhs, rhs| lhs == rhs) {
        let run_len = u16::try_from(run.len()).map_err(|err| {
            DigiBaseError::invalid_parameter(
                "mask",
                format!("ROI run length exceeds u16::MAX: {err}"),
            )
        })?;
        if run.first().copied() == Some(true) {
            set_roi_range(transport, view, offset, run_len, max_channels).await?;
        }
        offset = offset.saturating_add(run_len);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ethernet::registers::REG_CONTROL;
    use crate::transport::MockEthernetTransport;

    #[tokio::test]
    async fn pha_spectrum_read_separates_bit31_roi_flags_and_supports_view1() {
        let mut mock = MockEthernetTransport::new();
        mock.set_pha_channel(10, 100);
        mock.set_pha_channel(11, 0x00C8 | ROI_BIT);
        mock.set_pha_channel(12, 0x012C | ROI_BIT);
        mock.set_pha_channel(13, 400);
        // View 1 offset (+0x1000 = 4096)
        mock.set_pha_channel(0x1000 + 5, 0x03E7 | ROI_BIT);

        let spec = read_pha_spectrum(&mut mock, 10, 4, 2048).await.unwrap();
        assert_eq!(spec.start_channel, 10);
        assert_eq!(spec.counts, vec![100, 200, 300, 400]);
        assert_eq!(spec.roi_flags, vec![false, true, true, false]);

        let ex = mock.exchanges().last().unwrap();
        assert_eq!(ex.cmd_id, CMD_MM_GET_DATA);
        assert_eq!(ex.payload, vec![0x00, 0x00, 10, 0, 4, 0]);
        assert_eq!(ex.expected_rx_len, 16);
        assert_eq!(ex.retry, RetryPolicy::Idempotent);

        // View 1 adds +0x1000 to wire start channel.
        let v1 = read_pha_spectrum_view(&mut mock, 1, 5, 1, 2048)
            .await
            .unwrap();
        assert_eq!(v1.start_channel, 5);
        assert_eq!(v1.counts, vec![999]);
        assert_eq!(v1.roi_flags, vec![true]);
        let ex_v1 = mock.exchanges().last().unwrap();
        assert_eq!(ex_v1.payload, vec![0x00, 0x00, 0x05, 0x10, 0x01, 0x00]);

        // Zero-length slice makes no I/O; invalid ranges fail fast.
        let count_before = mock.exchanges().len();
        let empty = read_pha_spectrum(&mut mock, 0, 0, 2048).await.unwrap();
        assert!(empty.is_empty());
        assert_eq!(mock.exchanges().len(), count_before);

        drop(
            read_pha_spectrum(&mut mock, 2048, 1, 2048)
                .await
                .unwrap_err(),
        );
        drop(
            read_pha_spectrum(&mut mock, 2040, 10, 2048)
                .await
                .unwrap_err(),
        );
        drop(
            read_pha_spectrum(&mut mock, 0, 10, MAX_VIEW_CHANNELS + 1)
                .await
                .unwrap_err(),
        );
        drop(
            read_pha_spectrum_view(&mut mock, 2, 0, 10, 2048)
                .await
                .unwrap_err(),
        );
    }

    #[tokio::test]
    async fn list_mode_multi_chunk_read_splits_at_2048_words_with_non_idempotent_policy() {
        let mut mock = MockEthernetTransport::new();
        // Enter List Mode (0x3002 bit 2 -> 0x3000 bit 3).
        write_reg_u16(&mut mock, REG_CONTROL, 0x1004, RetryPolicy::NonIdempotent)
            .await
            .unwrap();

        // Push 5,000 list words (> 2 * 2048 -> chunks 2048 + 2048 + 904).
        let input: Vec<u32> = (0..5000_u32)
            .map(|idx| {
                if idx % 10 == 0 {
                    0x8000_0000 | idx
                } else {
                    idx
                }
            })
            .collect();
        mock.push_list_words(&input);
        mock.clear_exchanges();

        assert_eq!(
            read_list_fifo_available_words(&mut mock).await.unwrap(),
            5000
        );
        // Verify 0x351A read uses Idempotent policy.
        let first_ex = mock.exchanges().first().unwrap();
        assert_eq!(first_ex.cmd_id, 602);
        assert_eq!(first_ex.payload, 0x351A_u16.to_be_bytes());
        assert_eq!(first_ex.retry, RetryPolicy::Idempotent);
        mock.clear_exchanges();

        let batch = read_list_batch(&mut mock, 10_000).await.unwrap();
        assert_eq!(batch.len(), 5000);
        assert_eq!(batch.bytes_read, 5000 * 4);
        assert_eq!(mock.list_fifo_len(), 0);
        for (ev, expected) in batch.events.iter().zip(input.iter()) {
            assert_eq!(ev.raw(), *expected);
        }

        // Exact exchanges: 1 x ReadRegL(0x351A) + 3 x MMGetData(0x00BB) chunks (2048, 2048, 904).
        assert_eq!(mock.exchanges().len(), 4);
        let reg_ex = mock.exchanges().first().unwrap();
        assert_eq!(reg_ex.cmd_id, 602);
        assert_eq!(reg_ex.retry, RetryPolicy::Idempotent);

        let expected_chunks: [(u16, usize); 3] = [(2048, 8192), (2048, 8192), (904, 3616)];
        for (ex, (chunk_words, rx_bytes)) in mock.exchanges().iter().skip(1).zip(expected_chunks) {
            assert_eq!(ex.cmd_id, CMD_MM_GET_DATA);
            let mut expected_payload = vec![0x00, 0x00, 0x00, 0x00];
            expected_payload.extend_from_slice(&chunk_words.to_le_bytes());
            assert_eq!(ex.payload, expected_payload);
            assert_eq!(ex.expected_rx_len, rx_bytes);
            assert_eq!(ex.retry, RetryPolicy::NonIdempotent);
        }

        // ListStream respects max_words_per_batch and returns empty batch when FIFO is drained.
        mock.push_list_words(&[0x1111_2222, 0x3333_4444, 0x8000_0007]);
        let mut stream = ListStream::new(&mut mock, 2).unwrap();
        let b1 = stream.next_batch().await.unwrap();
        assert_eq!(b1.len(), 2);
        assert_eq!(b1.events.first().unwrap().raw(), 0x1111_2222);
        let b2 = stream.next_batch().await.unwrap();
        assert_eq!(b2.len(), 1);
        assert!(b2.events.first().unwrap().is_time_word());
        let b3 = stream.next_batch().await.unwrap();
        assert!(b3.is_empty());

        drop(ListStream::new(&mut mock, 0).unwrap_err());
    }

    #[tokio::test]
    async fn insight_waveform_checks_ready_reads_samples_and_rearms() {
        let mut mock = MockEthernetTransport::new();
        // Enter InSight/Sample mode (0x3002 bit 1 -> 0x3000 bit 2).
        write_reg_u16(&mut mock, REG_CONTROL, 0x1002, RetryPolicy::NonIdempotent)
            .await
            .unwrap();

        // Not ready -> CommandRejected (0, 0x80).
        assert!(matches!(
            read_insight_waveform(&mut mock, 1024).await,
            Err(DigiBaseError::CommandRejected {
                macro_code: 0,
                micro_code: 0x80
            })
        ));

        // Load waveform (sets 0x3000 bit 4 ready) and verify read + ArmInsight toggle.
        let mut wfm_words = vec![0_u32; 1024];
        if let Some(dst) = wfm_words.get_mut(..2) {
            dst.copy_from_slice(&[0x0000_002A, u32::from_le_bytes((-5_i32).to_le_bytes())]);
        }
        *wfm_words.last_mut().unwrap() = 0x1234_5678;
        mock.set_insight_buffer(&wfm_words);
        mock.set_reg_u16(REG_INSIGHT_CTRL, 0x0085); // trig=1, roi=1, arm=1
        mock.clear_exchanges();

        let wfm = read_insight_waveform(&mut mock, 1024).await.unwrap();
        assert_eq!(wfm.len(), 1024);
        assert_eq!(wfm.samples.first().copied(), Some(42_i32));
        assert_eq!(wfm.samples.get(1).copied(), Some(-5_i32));
        assert_eq!(wfm.raw_words.last().copied(), Some(0x1234_5678));

        // Verify MMGetData payload + ArmInsight bit-7 high then low (1 -> 0) sequence.
        let get_ex = mock.exchanges().get(1).unwrap();
        assert_eq!(get_ex.cmd_id, CMD_MM_GET_DATA);
        assert_eq!(get_ex.payload, vec![0x00, 0x00, 0x00, 0x00, 0x00, 0x04]);
        assert_eq!(get_ex.expected_rx_len, 4096);
        assert_eq!(get_ex.retry, RetryPolicy::Idempotent);

        // Last two writes are ArmInsight 1 -> 0: 0x3008 |= 0x80 (0x0085) then &= !0x80 (0x0005).
        let ex_count = mock.exchanges().len();
        let arm_hi = mock.exchanges().get(ex_count - 2).unwrap();
        assert_eq!(arm_hi.cmd_id, 601);
        assert_eq!(arm_hi.payload, vec![0x30, 0x08, 0x85, 0x00]);
        let arm_lo = mock.exchanges().get(ex_count - 1).unwrap();
        assert_eq!(arm_lo.cmd_id, 601);
        assert_eq!(arm_lo.payload, vec![0x30, 0x08, 0x05, 0x00]);

        drop(read_insight_waveform(&mut mock, 0).await.unwrap_err());
        drop(read_insight_waveform(&mut mock, 1025).await.unwrap_err());
    }

    #[tokio::test]
    async fn hardware_roi_and_memory_engine_preserve_counts_and_round_trip() {
        let mut mock = MockEthernetTransport::new();
        let initial_words = [10_u32, 20, 30, 40, 50, 60, 70, 80];
        write_pha_data(&mut mock, 100, &initial_words, 256)
            .await
            .unwrap();

        // Set ROI on 101..104, then clear 102..103 -> marked channels: 101, 103.
        set_roi_range(&mut mock, 0, 101, 3, 256).await.unwrap();
        clear_roi_range(&mut mock, 0, 102, 1, 256).await.unwrap();

        let spec = read_pha_spectrum(&mut mock, 100, 8, 256).await.unwrap();
        assert_eq!(spec.counts, vec![10, 20, 30, 40, 50, 60, 70, 80]);
        assert_eq!(
            spec.roi_flags,
            vec![false, true, false, true, false, false, false, false]
        );

        // read_all_rois and save_all_rois round-trip without disturbing counts!
        let mut new_mask = RoiMask::new(256);
        new_mask.set_range(100, 2);
        new_mask.set_range(105, 3);
        save_all_rois(&mut mock, 0, &new_mask, 256).await.unwrap();

        let read_back = read_all_rois(&mut mock, 0, 256).await.unwrap();
        assert_eq!(read_back, new_mask);
        let spec_after = read_pha_spectrum(&mut mock, 100, 8, 256).await.unwrap();
        assert_eq!(spec_after.counts, vec![10, 20, 30, 40, 50, 60, 70, 80]);

        // clear_pha_data(false) zeroes counts while preserving ROIs; clear_pha_data(true) clears both.
        clear_pha_data(&mut mock, false).await.unwrap();
        let cleared_counts = read_pha_spectrum(&mut mock, 100, 8, 256).await.unwrap();
        assert_eq!(cleared_counts.counts, vec![0; 8]);
        assert_eq!(
            cleared_counts.roi_flags,
            vec![true, true, false, false, false, true, true, true]
        );

        clear_pha_data(&mut mock, true).await.unwrap();
        let cleared_all = read_pha_spectrum(&mut mock, 100, 8, 256).await.unwrap();
        assert_eq!(cleared_all.counts, vec![0; 8]);
        assert_eq!(cleared_all.roi_flags, vec![false; 8]);

        // View 1 (+0x1000) hardware ROI round-trip isolates View 0.
        let mut view1_mask = RoiMask::new(256);
        view1_mask.set_range(10, 5);
        save_all_rois(&mut mock, 1, &view1_mask, 256).await.unwrap();
        assert_eq!(read_all_rois(&mut mock, 1, 256).await.unwrap(), view1_mask);
        assert_eq!(
            read_all_rois(&mut mock, 0, 256)
                .await
                .unwrap()
                .count_marked(),
            0
        );
        drop(
            save_all_rois(&mut mock, 0, &view1_mask, MAX_VIEW_CHANNELS + 1)
                .await
                .unwrap_err(),
        );
    }

    #[tokio::test]
    async fn fifo_halfword_mask_and_mem_busy_polling_edge_cases() {
        use std::time::Duration;

        use crate::transport::BoxFuture;

        struct BusyAndMaskTransport {
            busy_polls_left: usize,
            fifo_raw: u32,
        }

        impl EthernetTransport for BusyAndMaskTransport {
            fn mm_cmd<'transport>(
                &'transport mut self,
                cmd_id: u16,
                payload: &'transport [u8],
                expected_rx_len: usize,
                _retry: RetryPolicy,
                _timeout_override: Option<Duration>,
            ) -> BoxFuture<'transport, Result<Vec<u8>>> {
                let mut rx = vec![0_u8; expected_rx_len];
                if cmd_id == 602 && payload == REG_LIST_FIFO_HALFWORDS.to_be_bytes() {
                    if let Some(dst) = rx.get_mut(2..6) {
                        dst.copy_from_slice(&self.fifo_raw.to_le_bytes());
                    }
                } else if cmd_id == 600 && payload == REG_MEM_BUSY.to_be_bytes() {
                    let busy_val: u16 = if self.busy_polls_left > 0 {
                        self.busy_polls_left -= 1;
                        1
                    } else {
                        0
                    };
                    if let Some(dst) = rx.get_mut(2..4) {
                        dst.copy_from_slice(&busy_val.to_le_bytes());
                    }
                }
                Box::pin(async move { Ok(rx) })
            }

            fn peer_description(&self) -> String {
                "busy-test".to_owned()
            }
        }

        // Upper bits above bit 18 (0xFFF8_0000) must be masked off; odd halfword count rounds down >> 1.
        let mut transport = BusyAndMaskTransport {
            busy_polls_left: 2,
            fifo_raw: 0xFFF8_000B, // low 19 bits = 11 halfwords -> 5 full u32 words
        };
        assert_eq!(
            read_list_fifo_available_words(&mut transport)
                .await
                .unwrap(),
            5
        );
        wait_mem_not_busy(&mut transport).await.unwrap();
        assert_eq!(transport.busy_polls_left, 0);

        // Permanently busy memory engine fails cleanly after bounded polls.
        let mut stuck = BusyAndMaskTransport {
            busy_polls_left: MEM_BUSY_MAX_POLLS + 10,
            fifo_raw: 0,
        };
        assert!(matches!(
            wait_mem_not_busy(&mut stuck).await,
            Err(DigiBaseError::Protocol(_))
        ));
    }
}

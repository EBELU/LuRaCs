//! USB `digiBASE` / `digiBASE-RH` data readout helpers for PHA spectra (`0x80`), List Mode
//! event streams (`0x80`), and `InSight` oscilloscope waveforms (`0x03`).

use tracing::{debug, trace};

use crate::error::{DigiBaseError, Result};
use crate::transport::{UsbFraming, UsbPipe, UsbTransport};
use crate::types::{COUNT_MASK, InsightWaveform, ListBatch, RoiMask, Spectrum};
use crate::usb::state::{
    HardwareState, INSIGHT_ARM_WFM, STATUS_WFM_READY, read_hardware_state,
    reconcile_stopped_control, write_hardware_state,
};

/// Total PHA spectrum channel count on USB `digiBASE` / `digiBASE-RH` (`1024`).
pub const USB_PHA_CHANNELS: u16 = 1024;

/// Number of 32-bit waveform samples returned by USB `GetInsighData` (`0x03`).
pub const USB_INSIGHT_SAMPLES: usize = 256;

/// USB opcode for `GetData` (PHA and List Mode readout).
pub const OPCODE_GET_DATA: u8 = 0x80;

/// USB opcode for `GetInsighData` (`InSight` oscilloscope readout).
pub const OPCODE_GET_INSIGHT_DATA: u8 = 0x03;

const PHA_MAX_RX_LEN: usize = 0x1001;
const INSIGHT_MAX_RX_LEN: usize = 0x1010;

/// Reads a PHA spectrum range (`start_channel..start_channel + num_channels`) via `0x80`
/// (`GetData`), overlaying host-side ROI flags from `roi_mask`.
///
/// Updates `state.mem_start = 0` and `state.mem_size = ((end_chan * 4 + 64) >> 6)` (in 64-byte
/// blocks) via `SetHardwareState` (`0x00`), then issues `[0x80]` on the variant's MCA pipe
/// (`FullSpeed` on Standard, `HighSpeed` on RH).
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `start_channel >= 1024` or
/// `start_channel + num_channels > 1024`, transport errors, or [`DigiBaseError::Protocol`] if the device
/// returns fewer words than required to cover `start_channel + num_channels`.
pub async fn read_pha_spectrum<T: UsbTransport + ?Sized>(
    transport: &mut T,
    state: &mut HardwareState,
    roi_mask: &RoiMask,
    start_channel: u16,
    num_channels: u16,
) -> Result<Spectrum> {
    if start_channel >= USB_PHA_CHANNELS {
        return Err(DigiBaseError::invalid_parameter(
            "start_channel",
            format!("must be < {USB_PHA_CHANNELS}, got {start_channel}"),
        ));
    }
    let total = u32::from(start_channel).saturating_add(u32::from(num_channels));
    if total > u32::from(USB_PHA_CHANNELS) {
        return Err(DigiBaseError::invalid_parameter(
            "num_channels",
            format!(
                "start_channel ({start_channel}) + num_channels ({num_channels}) exceeds {USB_PHA_CHANNELS}"
            ),
        ));
    }
    if num_channels == 0 {
        return Ok(Spectrum {
            start_channel,
            counts: Vec::new(),
            roi_flags: Vec::new(),
            live_time: Some(state.live_time()),
            real_time: Some(state.real_time()),
        });
    }

    let end_chan = total.saturating_sub(1);
    let mem_size_u32 = end_chan.saturating_mul(4).saturating_add(64) >> 6_u32;
    let mem_size = u16::try_from(mem_size_u32).unwrap_or(u16::MAX);
    state.mem_start = 0;
    state.mem_size = mem_size;
    write_hardware_state(transport, state).await?;

    let pipe = transport.variant().mca_pipe();
    trace!(
        ?pipe,
        start_channel, num_channels, mem_size, "USB PHA GetData (0x80)"
    );
    let rx = transport
        .exchange(
            pipe,
            UsbFraming::SendCommandZlp,
            &[OPCODE_GET_DATA],
            PHA_MAX_RX_LEN,
        )
        .await?;

    let start_idx = usize::from(start_channel);
    let len = usize::from(num_channels);
    let required_words = start_idx.saturating_add(len);
    let start_byte = start_idx.saturating_mul(4);
    let end_byte = required_words.saturating_mul(4);
    let Some(channel_bytes) = rx.get(start_byte..end_byte) else {
        let available_words = rx.len() / 4;
        return Err(DigiBaseError::Protocol(format!(
            "PHA GetData (0x80) returned {available_words} words ({} bytes), need at least {required_words} words",
            rx.len()
        )));
    };

    let mut counts = Vec::with_capacity(len);
    let mut roi_flags = Vec::with_capacity(len);

    for (offset, chunk) in channel_bytes.chunks_exact(4).enumerate() {
        if let Ok(bytes) = <[u8; 4]>::try_from(chunk) {
            let word = u32::from_le_bytes(bytes);
            counts.push(word & COUNT_MASK);
            roi_flags.push(roi_mask.is_roi(start_idx.saturating_add(offset)));
        }
    }

    Ok(Spectrum {
        start_channel,
        counts,
        roi_flags,
        live_time: Some(state.live_time()),
        real_time: Some(state.real_time()),
    })
}

/// Reads up to `max_words` raw 32-bit List Mode FIFO words via `0x80` (`GetData`).
///
/// `max_words` must be `0` (returns an empty [`ListBatch`] without I/O) or at least `16` (one
/// 64-byte hardware transfer block). Values `>= 16` are rounded **down** to whole 64-byte blocks
/// (`blocks = max_words / 16`, `max_rx_len = blocks * 64`) so the hardware never pops more FIFO
/// words than the host requests.
///
/// As a wire-traffic optimization, `SetHardwareState` (`0x00`) is sent **only** when
/// `state.mem_start != 0` or `state.mem_size` differs from `blocks`.
/// On `digiBASE-RH` (`UsbPipe::HighSpeed`), a 1-byte synthetic `[0x01]` reply (synthesized by
/// `SendCommand` when a High-Speed IN transfer returns 0 bytes for an empty FIFO) is decoded as
/// an empty [`ListBatch`].
///
/// # Errors
/// Returns [`DigiBaseError::InvalidParameter`] if `max_words` is in `1..16` or requires more than
/// `u16::MAX` 64-byte blocks, transport errors, or [`DigiBaseError::Protocol`] if the reply length is
/// not a multiple of 4 bytes (excluding the RH High-Speed empty-FIFO `[0x01]` reply).
pub async fn read_list_batch<T: UsbTransport + ?Sized>(
    transport: &mut T,
    state: &mut HardwareState,
    max_words: usize,
) -> Result<ListBatch> {
    if max_words == 0 {
        return Ok(ListBatch::default());
    }
    if max_words < 16 {
        return Err(DigiBaseError::invalid_parameter(
            "max_words",
            format!("must be 0 or at least 16 words (1 hardware 64-byte block), got {max_words}"),
        ));
    }

    let blocks = max_words / 16;
    let mem_size = u16::try_from(blocks).ok().ok_or_else(|| {
        DigiBaseError::invalid_parameter(
            "max_words",
            format!("max_words ({max_words}) exceeds 16-bit MemSize block limit"),
        )
    })?;
    let max_rx_len = usize::from(mem_size).saturating_mul(64);

    if state.mem_start != 0 || state.mem_size != mem_size {
        state.mem_start = 0;
        state.mem_size = mem_size;
        write_hardware_state(transport, state).await?;
    }

    let pipe = transport.variant().mca_pipe();
    trace!(
        ?pipe,
        max_words, mem_size, max_rx_len, "USB List Mode GetData (0x80)"
    );
    let rx = transport
        .exchange(
            pipe,
            UsbFraming::SendCommandZlp,
            &[OPCODE_GET_DATA],
            max_rx_len,
        )
        .await?;

    if pipe == UsbPipe::HighSpeed && rx.as_slice() == [0x01] {
        return Ok(ListBatch::default());
    }

    if rx.len() % 4 != 0 {
        return Err(DigiBaseError::Protocol(format!(
            "List Mode GetData (0x80) returned non-word-aligned byte count ({} bytes)",
            rx.len()
        )));
    }

    let words: Vec<u32> = rx
        .chunks_exact(4)
        .filter_map(|chunk| <[u8; 4]>::try_from(chunk).ok().map(u32::from_le_bytes))
        .collect();

    Ok(ListBatch::from_raw_words(&words, rx.len()))
}

/// Arms the `InSight` oscilloscope trigger by toggling `InSightCtl` bit 5 (`INSIGHT_ARM_WFM` = `0x20`)
/// low, refreshing hardware state, and toggling bit 5 high (`ArmInsight`).
///
/// # Errors
/// Returns transport or protocol errors from `SetHardwareState` / `GetHardwareState`.
pub async fn arm_insight<T: UsbTransport + ?Sized>(
    transport: &mut T,
    state: &mut HardwareState,
) -> Result<()> {
    debug!("USB ArmInsight (InSightCtl bit 5 low -> refresh -> high)");
    state.insight_ctl &= !INSIGHT_ARM_WFM;
    write_hardware_state(transport, state).await?;
    *state = read_hardware_state(transport).await?;
    reconcile_stopped_control(state);
    state.insight_ctl |= INSIGHT_ARM_WFM;
    write_hardware_state(transport, state).await?;
    Ok(())
}

/// Decodes a single raw 32-bit USB `InSight` ADC sample word.
///
/// Extracts bit 23 (`0x0080_0000`) as the trigger/ROI marker flag and sign-extends the lower
/// 23-bit signed sample (sign bit at bit 22, `0x0040_0000`) into `i32` (`-4_194_304..=4_194_303`).
#[must_use]
pub const fn decode_insight_word(raw: u32) -> (i32, bool) {
    let marker = (raw & 0x0080_0000) != 0;
    let mut sample = raw & 0x007F_FFFF;
    if (sample & 0x0040_0000) != 0 {
        sample |= 0xFF80_0000;
    }
    (i32::from_le_bytes(sample.to_le_bytes()), marker)
}

/// Reads a 256-sample `InSight` waveform capture via opcode `0x03` (`GetInsighData`), then
/// re-arms `InSight` via [`arm_insight`].
///
/// First refreshes hardware state (`0x01`) and checks `Status & 0x04` (`STATUS_WFM_READY`).
/// If no waveform is ready, returns `Err(DigiBaseError::CommandRejected { macro_code: 0, micro_code: 0x80 })`
/// (ORTEC micro status bit `0x80`).
///
/// # Errors
/// Returns [`DigiBaseError::CommandRejected`] (`macro_code = 0, micro_code = 0x80`) when no waveform is
/// ready, transport errors, or [`DigiBaseError::Protocol`] if fewer than 1,024 bytes (256 words) are returned.
pub async fn read_insight_waveform<T: UsbTransport + ?Sized>(
    transport: &mut T,
    state: &mut HardwareState,
) -> Result<InsightWaveform> {
    *state = read_hardware_state(transport).await?;
    if (state.status & STATUS_WFM_READY) == 0 {
        return Err(DigiBaseError::CommandRejected {
            macro_code: 0,
            micro_code: 0x80,
        });
    }

    let pipe = transport.variant().mca_pipe();
    trace!(?pipe, "USB GetInsighData (0x03)");
    let rx = transport
        .exchange(
            pipe,
            UsbFraming::SendCommandZlp,
            &[OPCODE_GET_INSIGHT_DATA],
            INSIGHT_MAX_RX_LEN,
        )
        .await?;

    let required_bytes = USB_INSIGHT_SAMPLES.saturating_mul(4);
    let Some(wfm_bytes) = rx.get(..required_bytes) else {
        return Err(DigiBaseError::Protocol(format!(
            "GetInsighData (0x03) returned {} bytes, expected at least {required_bytes}",
            rx.len()
        )));
    };

    let mut samples = Vec::with_capacity(USB_INSIGHT_SAMPLES);
    let mut markers = Vec::with_capacity(USB_INSIGHT_SAMPLES);
    let mut raw_words = Vec::with_capacity(USB_INSIGHT_SAMPLES);

    for chunk in wfm_bytes.chunks_exact(4) {
        if let Ok(bytes) = <[u8; 4]>::try_from(chunk) {
            let raw = u32::from_le_bytes(bytes);
            let (signed, marker) = decode_insight_word(raw);
            samples.push(signed);
            markers.push(marker);
            raw_words.push(raw);
        }
    }

    reconcile_stopped_control(state);
    arm_insight(transport, state).await?;

    Ok(InsightWaveform {
        markers,
        raw_words,
        samples,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::Duration;

    use super::*;
    use crate::transport::{BoxFuture, DigiBaseUsbVariant, MockUsbTransport};
    use crate::types::{ListEvent, ROI_BIT};
    use crate::usb::state::CTRL_PHA;

    struct ScriptedUsbTransport {
        last_max_rx_len: Option<usize>,
        replies: VecDeque<Vec<u8>>,
        variant: DigiBaseUsbVariant,
    }

    impl ScriptedUsbTransport {
        fn new(variant: DigiBaseUsbVariant, replies: impl IntoIterator<Item = Vec<u8>>) -> Self {
            Self {
                last_max_rx_len: None,
                replies: replies.into_iter().collect(),
                variant,
            }
        }
    }

    impl UsbTransport for ScriptedUsbTransport {
        fn exchange<'fut>(
            &'fut mut self,
            _pipe: UsbPipe,
            _framing: UsbFraming,
            _tx: &'fut [u8],
            max_rx_len: usize,
        ) -> BoxFuture<'fut, Result<Vec<u8>>> {
            self.last_max_rx_len = Some(max_rx_len);
            let reply = self.replies.pop_front().unwrap_or_default();
            Box::pin(async move { Ok(reply) })
        }

        fn serial_number(&self) -> Option<&str> {
            Some("SCRIPTED")
        }

        fn variant(&self) -> DigiBaseUsbVariant {
            self.variant
        }
    }

    #[tokio::test]
    async fn pha_full_1024_and_subrange_with_host_roi_overlay() {
        let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        for ch in 0..1024_usize {
            mock.set_pha_channel(ch, u32::try_from(ch).unwrap() * 10);
        }
        // Inject LiveTime = 50 ticks (1.0s), RealTime = 60 ticks (1.2s)
        mock.hardware_state_mut()
            .get_mut(28..32)
            .unwrap()
            .copy_from_slice(&50_u32.to_le_bytes());
        mock.hardware_state_mut()
            .get_mut(36..40)
            .unwrap()
            .copy_from_slice(&60_u32.to_le_bytes());

        let mut state = read_hardware_state(&mut mock).await.unwrap();
        let mut rois = RoiMask::new(1024);
        rois.set_range(10, 5);
        rois.set_range(1022, 2);

        // Full 1024-channel read
        mock.clear_exchanges();
        let full = read_pha_spectrum(&mut mock, &mut state, &rois, 0, 1024)
            .await
            .unwrap();
        assert_eq!(full.start_channel, 0);
        assert_eq!(full.len(), 1024);
        assert_eq!(full.counts.first().copied(), Some(0));
        assert_eq!(full.counts.get(12).copied(), Some(120));
        assert_eq!(full.counts.get(1023).copied(), Some(10230));
        assert!(!full.roi_flags.get(9).copied().unwrap());
        assert!(full.roi_flags.get(10).copied().unwrap());
        assert!(full.roi_flags.get(14).copied().unwrap());
        assert!(!full.roi_flags.get(15).copied().unwrap());
        assert!(full.roi_flags.get(1023).copied().unwrap());
        assert_eq!(full.with_roi_bits().get(10).copied(), Some(0x64 | ROI_BIT));
        assert_eq!(full.with_roi_bits().get(9).copied(), Some(90));
        assert_eq!(full.live_time, Some(Duration::from_secs(1)));
        assert_eq!(full.real_time, Some(Duration::from_millis(1200)));

        // Verify MemSize = 0x40 (64 blocks), SetHardwareState then GetData (0x80)
        assert_eq!(mock.exchanges().len(), 2);
        let ex0 = mock.exchanges().first().unwrap();
        let ex1 = mock.exchanges().get(1).unwrap();
        assert_eq!(ex0.tx.first().copied(), Some(0x00));
        assert_eq!(
            u16::from_le_bytes([
                ex0.tx.get(73).copied().unwrap(),
                ex0.tx.get(74).copied().unwrap()
            ]),
            0x0040
        );
        assert_eq!(ex1.tx, vec![0x80]);

        // Sub-range read: start=10, len=8 -> end_chan=17 -> MemSize = ((17*4 + 64) >> 6) = 2 blocks
        mock.clear_exchanges();
        let sub = read_pha_spectrum(&mut mock, &mut state, &rois, 10, 8)
            .await
            .unwrap();
        assert_eq!(sub.start_channel, 10);
        assert_eq!(sub.len(), 8);
        assert_eq!(sub.counts, vec![100, 110, 120, 130, 140, 150, 160, 170]);
        assert_eq!(
            sub.roi_flags,
            vec![true, true, true, true, true, false, false, false]
        );
        assert_eq!(state.mem_size, 2);

        // Zero-length read performs no I/O
        mock.clear_exchanges();
        let empty = read_pha_spectrum(&mut mock, &mut state, &rois, 100, 0)
            .await
            .unwrap();
        assert_eq!(empty.len(), 0);
        assert_eq!(mock.exchanges().len(), 0);

        // Bounds validation
        assert!(matches!(
            read_pha_spectrum(&mut mock, &mut state, &rois, 1024, 0).await,
            Err(DigiBaseError::InvalidParameter {
                name: "start_channel",
                ..
            })
        ));
        assert!(matches!(
            read_pha_spectrum(&mut mock, &mut state, &rois, 1000, 25).await,
            Err(DigiBaseError::InvalidParameter {
                name: "num_channels",
                ..
            })
        ));
    }

    #[tokio::test]
    async fn list_mode_reads_fifo_and_skips_set_hardware_state_when_mem_size_unchanged() {
        let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::RadiationHardened);
        mock.push_list_words(&[0x0000_0100, 0x8000_0001, 0x0000_0200, 0x8000_0002]);

        let mut state = read_hardware_state(&mut mock).await.unwrap();
        state.control &= !CTRL_PHA; // Switch to List Mode
        write_hardware_state(&mut mock, &mut state).await.unwrap();

        // First read with max_words = 32 -> MemSize changes from 64 to 2 -> sends SetHardwareState + GetData
        mock.clear_exchanges();
        let batch1 = read_list_batch(&mut mock, &mut state, 32).await.unwrap();
        assert_eq!(mock.exchanges().len(), 2);
        assert_eq!(mock.exchanges().first().unwrap().pipe, UsbPipe::HighSpeed);
        assert_eq!(
            mock.exchanges().first().unwrap().tx.first().copied(),
            Some(0x00)
        );
        assert_eq!(mock.exchanges().get(1).unwrap().pipe, UsbPipe::HighSpeed);
        assert_eq!(mock.exchanges().get(1).unwrap().tx, vec![0x80]);
        assert_eq!(state.mem_size, 2);
        assert_eq!(batch1.bytes_read, 16);
        assert_eq!(
            batch1.events,
            vec![
                ListEvent::from_raw(0x0000_0100),
                ListEvent::from_raw(0x8000_0001),
                ListEvent::from_raw(0x0000_0200),
                ListEvent::from_raw(0x8000_0002),
            ]
        );
        assert!(!batch1.events.first().unwrap().is_time_word());
        assert!(batch1.events.get(1).expect("event 1").is_time_word());

        // Second read with same max_words = 32 -> MemSize unchanged (2) & MemStart == 0 -> SKIPS SetHardwareState!
        mock.push_list_words(&[0x0000_0300]);
        mock.clear_exchanges();
        let batch2 = read_list_batch(&mut mock, &mut state, 32).await.unwrap();
        assert_eq!(mock.exchanges().len(), 1);
        assert_eq!(mock.exchanges().first().unwrap().tx, vec![0x80]);
        assert_eq!(batch2.len(), 1);
        assert_eq!(batch2.events.first().unwrap().raw(), 0x0000_0300);

        // Zero max_words does no I/O
        mock.clear_exchanges();
        let empty = read_list_batch(&mut mock, &mut state, 0).await.unwrap();
        assert_eq!(empty.len(), 0);
        assert_eq!(mock.exchanges().len(), 0);
    }

    #[test]
    fn insight_24bit_sign_extension_and_bit23_marker_decode() {
        assert_eq!(decode_insight_word(0x0000_0000), (0_i32, false));
        assert_eq!(decode_insight_word(0x0000_007B), (123_i32, false));
        assert_eq!(decode_insight_word(0x003F_FFFF), (0x003F_FFFF_i32, false));
        assert_eq!(decode_insight_word(0x0040_0000), (-0x0040_0000_i32, false));
        assert_eq!(decode_insight_word(0x007F_FFFF), (-1_i32, false));

        // Bit 23 marker set
        assert_eq!(decode_insight_word(0x0080_0000), (0_i32, true));
        assert_eq!(decode_insight_word(0x00BF_FFFF), (0x003F_FFFF_i32, true));
        assert_eq!(decode_insight_word(0x00C0_0000), (-0x0040_0000_i32, true));
        assert_eq!(decode_insight_word(0x00FF_FFFF), (-1_i32, true));

        // Upper byte ignored
        assert_eq!(decode_insight_word(0xFF80_000A), (10_i32, true));
        assert_eq!(decode_insight_word(0x557F_FFFE), (-2_i32, false));
    }

    #[tokio::test]
    async fn insight_waveform_not_ready_and_ready_read_with_rearm() {
        let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let mut state = HardwareState::default_safe();

        // Not ready -> CommandRejected { macro_code: 0, micro_code: 0x80 }
        let err = read_insight_waveform(&mut mock, &mut state)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            DigiBaseError::CommandRejected {
                macro_code: 0,
                micro_code: 0x80
            }
        ));

        // Load 256 samples with positive, negative, and marker-set words
        let mut raw = vec![0_u32; 256];
        *raw.first_mut().expect("sample 0") = 0x0000_0064; // +100, marker=false
        *raw.get_mut(1).expect("sample 1") = 0x0080_0064; // +100, marker=true
        *raw.get_mut(2).expect("sample 2") = 0x007F_FF9C; // -100, marker=false
        *raw.get_mut(3).expect("sample 3") = 0x00FF_FF9C; // -100, marker=true
        *raw.get_mut(4).expect("sample 4") = 0x003F_FFFF; // +4_194_303, marker=false
        *raw.get_mut(5).expect("sample 5") = 0x00C0_0000; // -4_194_304, marker=true
        mock.set_insight_samples(&raw);

        mock.clear_exchanges();
        let wfm = read_insight_waveform(&mut mock, &mut state).await.unwrap();
        assert_eq!(wfm.len(), 256);
        assert_eq!(
            wfm.samples.get(0..6),
            Some(
                [
                    100_i32,
                    100_i32,
                    -100_i32,
                    -100_i32,
                    0x003F_FFFF_i32,
                    -0x0040_0000_i32
                ]
                .as_slice()
            )
        );
        assert_eq!(
            wfm.markers.get(0..6),
            Some([false, true, false, true, false, true].as_slice())
        );
        assert_eq!(wfm.raw_words.get(0..6), raw.get(0..6));

        // Verify exact wire sequence:
        // 0: GetHardwareState (0x01)
        // 1: GetInsighData (0x03)
        // 2: SetHardwareState (0x00) with InSightCtl bit 5 cleared
        // 3: GetHardwareState (0x01)
        // 4: SetHardwareState (0x00) with InSightCtl bit 5 set
        let ex = mock.exchanges();
        assert_eq!(ex.len(), 5);
        let ex0 = ex.first().expect("ex0");
        let ex1 = ex.get(1).expect("ex1");
        let ex2 = ex.get(2).expect("ex2");
        let ex3 = ex.get(3).expect("ex3");
        let ex4 = ex.get(4).expect("ex4");
        assert_eq!(ex0.tx, vec![0x01]);
        assert_eq!(ex1.tx, vec![0x03]);
        assert_eq!(ex2.tx.first().copied(), Some(0x00));
        assert_eq!(ex2.tx.get(6).copied().unwrap_or(0xFF) & INSIGHT_ARM_WFM, 0);
        assert_eq!(ex3.tx, vec![0x01]);
        assert_eq!(ex4.tx.first().copied(), Some(0x00));
        assert_eq!(
            ex4.tx.get(6).copied().unwrap_or(0) & INSIGHT_ARM_WFM,
            INSIGHT_ARM_WFM
        );
        assert_eq!(state.insight_ctl & INSIGHT_ARM_WFM, INSIGHT_ARM_WFM);
    }

    #[tokio::test]
    async fn list_mode_validation_block_floor_rounding_rh_empty_ack_and_corrupt_len() {
        let mut mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        let mut state = read_hardware_state(&mut mock).await.unwrap();
        state.control &= !CTRL_PHA;
        write_hardware_state(&mut mock, &mut state).await.unwrap();

        // 1..16 words rejected as InvalidParameter (below minimum 1 hardware block = 16 words)
        for bad in [1, 8, 15] {
            assert!(matches!(
                read_list_batch(&mut mock, &mut state, bad).await,
                Err(DigiBaseError::InvalidParameter {
                    name: "max_words",
                    ..
                })
            ));
        }

        // 20 and 31 words round down to 1 block (16 words = 64 bytes) so hardware never pops
        // more words than requested and remaining FIFO words stay intact.
        let queued: Vec<u32> = (1..=25_u32).collect();
        mock.push_list_words(&queued);
        let batch_20 = read_list_batch(&mut mock, &mut state, 20).await.unwrap();
        assert_eq!(state.mem_size, 1);
        assert_eq!(batch_20.len(), 16);
        assert_eq!(batch_20.bytes_read, 64);
        assert_eq!(mock.list_fifo_len(), 9);

        mock.clear_exchanges();
        let batch_31 = read_list_batch(&mut mock, &mut state, 31).await.unwrap();
        // MemSize is still 1 block, so SetHardwareState is skipped
        assert_eq!(mock.exchanges().len(), 1);
        assert_eq!(batch_31.len(), 9);
        assert_eq!(mock.list_fifo_len(), 0);

        // Verify exact max_rx_len = mem_size * 64 = 64 for max_words = 20
        let mut scripted_len =
            ScriptedUsbTransport::new(DigiBaseUsbVariant::Standard, [vec![0x01], vec![0_u8; 64]]);
        let mut s_len = HardwareState::default_safe();
        s_len.mem_size = 64;
        read_list_batch(&mut scripted_len, &mut s_len, 20)
            .await
            .unwrap();
        assert_eq!(s_len.mem_size, 1);
        assert_eq!(scripted_len.last_max_rx_len, Some(64));

        // RH HighSpeed synthetic [0x01] empty-FIFO reply returns empty ListBatch
        let mut scripted_rh_empty =
            ScriptedUsbTransport::new(DigiBaseUsbVariant::RadiationHardened, [vec![0x01]]);
        let mut s_rh = HardwareState::default_safe();
        s_rh.mem_size = 1;
        let empty = read_list_batch(&mut scripted_rh_empty, &mut s_rh, 16)
            .await
            .unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.bytes_read, 0);

        // Non-4-byte-aligned reply on FullSpeed (even [0x01]) or corrupt length on HighSpeed -> Protocol
        let mut scripted_std_bad =
            ScriptedUsbTransport::new(DigiBaseUsbVariant::Standard, [vec![0x01]]);
        let mut s_std = HardwareState::default_safe();
        s_std.mem_size = 1;
        assert!(matches!(
            read_list_batch(&mut scripted_std_bad, &mut s_std, 16).await,
            Err(DigiBaseError::Protocol(_))
        ));

        let mut scripted_rh_corrupt = ScriptedUsbTransport::new(
            DigiBaseUsbVariant::RadiationHardened,
            [vec![0x01, 0x02, 0x03]],
        );
        assert!(matches!(
            read_list_batch(&mut scripted_rh_corrupt, &mut s_rh, 16).await,
            Err(DigiBaseError::Protocol(_))
        ));
    }

    #[tokio::test]
    async fn pha_and_insight_short_reads_return_protocol_error() {
        let rois = RoiMask::new(1024);
        let mut state = HardwareState::default_safe();

        // PHA short read: SetHardwareState ack [0x01], then only 8 bytes for 10 channels
        let mut pha_short =
            ScriptedUsbTransport::new(DigiBaseUsbVariant::Standard, [vec![0x01], vec![0_u8; 8]]);
        assert!(matches!(
            read_pha_spectrum(&mut pha_short, &mut state, &rois, 0, 10).await,
            Err(DigiBaseError::Protocol(_))
        ));

        // InSight short read: GetHardwareState with STATUS_WFM_READY set, then only 100 bytes (< 1024)
        let mut ready_state = HardwareState::default_safe();
        ready_state.status |= STATUS_WFM_READY;
        let mut ready_reply = ready_state.to_wire_bytes().to_vec();
        ready_reply.push(0x01);

        let mut insight_short =
            ScriptedUsbTransport::new(DigiBaseUsbVariant::Standard, [ready_reply, vec![0_u8; 100]]);
        assert!(matches!(
            read_insight_waveform(&mut insight_short, &mut state).await,
            Err(DigiBaseError::Protocol(_))
        ));
    }
}

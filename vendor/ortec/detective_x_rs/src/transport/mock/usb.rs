//! Stateful in-memory USB Detective-family mock transport and hardware state model.

use std::collections::{HashMap, VecDeque};

use super::wire::{
    default_cooler_status_bytes, default_feature_mask, default_hprds_bytes, default_serial_string,
    default_version_string, default_vmon3_bytes, put_i32_be, read_word_slice, reply_string,
};
use super::{
    COOLER_STATUS_LEN, HPRDS_RESPONSE_LEN, PHA_TOTAL_CHANNELS, PHA_VIEW_CHANNELS,
    VMON3_RESPONSE_LEN,
};
use crate::error::{DetectiveXError, Result};
use crate::transport::{
    BoxFuture, DEV_SEG_DETECTIVE_X, DetectiveUsbVariant, UsbTransport, frame_fs_dialog_tx,
    frame_hs_dialog_tx,
};
use crate::types::{AcquisitionMode, Polarity};

/// Kind of USB transport call captured by [`MockUsbTransport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UsbExchangeKind {
    /// Full-Speed command dialog (`UsbTransport::fs_dialog`, Pipe 1 OUT / Pipe 0 IN).
    FsDialog,
    /// High-Speed data dialog (`UsbTransport::hs_dialog`, Pipe 3 OUT / Pipe 2 IN).
    HsDialog,
    /// Direct raw Full-Speed Bulk IN read (`UsbTransport::raw_fs_read`, Pipe 0).
    RawFsRead,
    /// Direct raw Full-Speed Bulk OUT write (`UsbTransport::raw_fs_write`, Pipe 1).
    RawFsWrite,
}

/// Wire-level record of a single [`UsbTransport`] call captured by [`MockUsbTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedUsbExchange {
    /// Transport method that produced this record.
    pub kind: UsbExchangeKind,
    /// Reply bytes returned to the caller (`rx`).
    pub rx: Vec<u8>,
    /// Unframed payload passed by the caller (`tx`).
    pub tx: Vec<u8>,
    /// Variant-framed wire bytes sent on the USB OUT pipe (including `dev_seg` / pad bytes).
    pub wire_tx: Vec<u8>,
}

#[derive(Debug)]
pub(super) struct MockIdentityState {
    pub(super) detector_model: String,
    pub(super) detector_serial: String,
    pub(super) detector_version: String,
    pub(super) feature_mask: [u32; 4],
    pub(super) in_mca_mode: bool,
    pub(super) logic_version: String,
    pub(super) serial: String,
    pub(super) variant: DetectiveUsbVariant,
    pub(super) version: String,
}

#[derive(Debug)]
pub(super) struct MockAcqState {
    pub(super) deadtime_extension: u32,
    pub(super) integral_preset: u32,
    pub(super) list_counter_enabled: bool,
    pub(super) list_preset: u32,
    pub(super) live_preset_ticks: u32,
    pub(super) live_ticks: u32,
    pub(super) mda_presets: HashMap<u32, f32>,
    pub(super) mode: AcquisitionMode,
    pub(super) overflow_preset: bool,
    pub(super) peak_preset: u32,
    pub(super) running: bool,
    pub(super) true_preset_ticks: u32,
    pub(super) true_ticks: u32,
    pub(super) uncertainty_preset: f32,
    pub(super) uncertainty_roi: (u32, u32),
}

#[derive(Debug)]
pub(super) struct MockHvState {
    pub(super) actual_override: Option<u32>,
    pub(super) calibration: (u32, u32),
    pub(super) dim: bool,
    pub(super) enabled: bool,
    pub(super) health: u32,
    pub(super) polarity: Polarity,
    pub(super) recommend: String,
    pub(super) shutdown_actual: bool,
    pub(super) shutdown_mode: u32,
    pub(super) shutdown_temp_c: f32,
    pub(super) target_volts: u32,
}

#[derive(Debug)]
pub(super) struct MockGainState {
    pub(super) coarse_gain: u32,
    pub(super) conversion_gain: u32,
    pub(super) fast_gain: u32,
    pub(super) fine_gain_raw: u32,
    pub(super) gain_polarity: Polarity,
    pub(super) lld: u32,
    pub(super) optimize_needed: bool,
    pub(super) uld: u32,
}

#[derive(Debug)]
pub(super) struct MockShapingState {
    pub(super) blr_auto_enabled: bool,
    pub(super) blr_raw: u32,
    pub(super) collection_delay_raw: u32,
    pub(super) flattop_correction_raw: u32,
    pub(super) gate_mode: String,
    pub(super) gate_route: bool,
    pub(super) lfr_enabled: bool,
    pub(super) shaping_flattop_raw: u32,
    pub(super) shaping_risetime_raw: u32,
}

#[derive(Debug)]
pub(super) struct MockPzState {
    pub(super) auto_enabled: bool,
    pub(super) delay: bool,
    pub(super) needed: bool,
    pub(super) value: u32,
}

#[derive(Debug)]
pub(super) struct MockStabState {
    pub(super) gain_stab_adj: i32,
    pub(super) gain_stab_channel: u32,
    pub(super) gain_stab_enabled: bool,
    pub(super) gain_stab_preset: u32,
    pub(super) gain_stab_width: u32,
    pub(super) peak_align_mode: u32,
    pub(super) peak_align_value: u32,
    pub(super) zero_stab_adj: i32,
    pub(super) zero_stab_channel: u32,
    pub(super) zero_stab_enabled: bool,
    pub(super) zero_stab_preset: u32,
    pub(super) zero_stab_width: u32,
}

#[derive(Debug)]
pub(super) struct MockCoolerTelemetryState {
    pub(super) battery_life: u32,
    pub(super) cooler_controller: u32,
    pub(super) cooler_drive_mv: u32,
    pub(super) cooler_enabled: bool,
    pub(super) cooler_setpoint: u32,
    pub(super) cooler_status_bytes: [u8; COOLER_STATUS_LEN],
    pub(super) cooler_status_text: String,
    pub(super) cooler_version: String,
    pub(super) crm_values: [u32; 4],
    pub(super) detector_temp_k: f32,
    pub(super) dose_max: f32,
    pub(super) dose_rate: f32,
    pub(super) gps_string: String,
    pub(super) hprds_bytes: [u8; HPRDS_RESPONSE_LEN],
    pub(super) neutron_count: u32,
    pub(super) neutron_hv: f32,
    pub(super) neutron_temp: f32,
    pub(super) vmon3_bytes: [u8; VMON3_RESPONSE_LEN],
}

#[derive(Debug)]
pub(super) struct MockAudioCalNuclideState {
    pub(super) aux_threshold: u32,
    pub(super) cal_auto_enabled: bool,
    pub(super) cal_interval: u32,
    pub(super) cal_mode: u32,
    pub(super) clicker_enabled: bool,
    pub(super) clicker_sens: u32,
    pub(super) headphone_vol: u32,
    pub(super) nuclide_id_mode: u32,
    pub(super) nuclide_integral_id: (f32, f32, f32),
    pub(super) nuclide_isotopes: Vec<String>,
    pub(super) nuclide_line_id: (f32, f32, f32),
    pub(super) nuclide_ratio_id: (f32, f32, f32),
    pub(super) nuclide_report: Vec<String>,
    pub(super) speaker_vol: u32,
}

#[derive(Debug)]
pub(super) struct MockClockSampleState {
    pub(super) app_data: HashMap<String, String>,
    pub(super) date: (u32, u32, u32),
    pub(super) date_start: (u32, u32, u32),
    pub(super) sample_delay: u32,
    pub(super) sample_length: u32,
    pub(super) sample_roi: u32,
    pub(super) sample_threshold_auto: bool,
    pub(super) sample_threshold_neg: i32,
    pub(super) sample_threshold_pos: u32,
    pub(super) sample_threshold_raw: i32,
    pub(super) sample_trigger: u32,
    pub(super) stored_spectrum_count: u32,
    pub(super) time: (u32, u32, u32),
    pub(super) time_start: (u32, u32, u32),
}

#[derive(Debug)]
pub(super) struct MockUsbBuffers {
    pub(super) exchanges: Vec<RecordedUsbExchange>,
    pub(super) list_fifo: VecDeque<u32>,
    pub(super) next_errors: VecDeque<DetectiveXError>,
    pub(super) pending_raw_fs_reply: VecDeque<Vec<u8>>,
    pub(super) pha_memory: Vec<u32>,
    pub(super) sample_waveform: Vec<u32>,
    pub(super) stale_raw_fs_packets: VecDeque<Vec<u8>>,
}

/// Stateful in-memory hardware simulator supporting all 7 USB Detective-family PIDs.
///
/// Models `Detective-X` (`PID 0x003F`) and legacy `Detective`-family (`0x0010`, `0x001A`,
/// `0x0022`, `0x0023`, `0x0031`, `0x003E`) wire framing and command behavior.
#[derive(Debug)]
pub struct MockUsbTransport {
    pub(super) acq: MockAcqState,
    pub(super) audio_cal: MockAudioCalNuclideState,
    pub(super) buffers: MockUsbBuffers,
    pub(super) clock_sample: MockClockSampleState,
    pub(super) cooler: MockCoolerTelemetryState,
    pub(super) gain: MockGainState,
    pub(super) hv: MockHvState,
    pub(super) identity: MockIdentityState,
    pub(super) pz: MockPzState,
    pub(super) shaping: MockShapingState,
    pub(super) stab: MockStabState,
}

impl MockIdentityState {
    fn new(variant: DetectiveUsbVariant) -> Self {
        let in_mca_mode = true;
        Self {
            detector_model: variant.model_name().to_owned(),
            detector_serial: "HPGE-MOCK-01".to_owned(),
            detector_version: "1.0".to_owned(),
            feature_mask: default_feature_mask(variant, in_mca_mode),
            in_mca_mode,
            logic_version: "FPGA-2.04".to_owned(),
            serial: default_serial_string(variant),
            variant,
            version: default_version_string(variant),
        }
    }
}

impl Default for MockAcqState {
    fn default() -> Self {
        Self {
            deadtime_extension: 0,
            integral_preset: 0,
            list_counter_enabled: false,
            list_preset: 0,
            live_preset_ticks: 0,
            live_ticks: 0,
            mda_presets: HashMap::new(),
            mode: AcquisitionMode::Pha,
            overflow_preset: false,
            peak_preset: 0,
            running: false,
            true_preset_ticks: 0,
            true_ticks: 0,
            uncertainty_preset: 0.0,
            uncertainty_roi: (0, 0),
        }
    }
}

impl Default for MockHvState {
    fn default() -> Self {
        Self {
            actual_override: None,
            calibration: (0, 1000),
            dim: false,
            enabled: false,
            health: 0,
            polarity: Polarity::Positive,
            recommend: "+3000V".to_owned(),
            shutdown_actual: false,
            shutdown_mode: 0,
            shutdown_temp_c: -160.0,
            target_volts: 3_000,
        }
    }
}

impl MockGainState {
    const fn new(conv_gain: u32) -> Self {
        Self {
            coarse_gain: 1,
            conversion_gain: conv_gain,
            fast_gain: 1,
            fine_gain_raw: 98_304, // 0.5000
            gain_polarity: Polarity::Positive,
            lld: 16,
            optimize_needed: false,
            uld: conv_gain.saturating_sub(1),
        }
    }
}

impl Default for MockShapingState {
    fn default() -> Self {
        Self {
            blr_auto_enabled: true,
            blr_raw: 4,               // ~50
            collection_delay_raw: 10, // 1.0 us
            flattop_correction_raw: 0,
            gate_mode: "OFF".to_owned(),
            gate_route: false,
            lfr_enabled: false,
            shaping_flattop_raw: 8,   // 0.8 us
            shaping_risetime_raw: 60, // 12.0 us
        }
    }
}

impl Default for MockPzState {
    fn default() -> Self {
        Self {
            auto_enabled: false,
            delay: false,
            needed: false,
            value: 2048,
        }
    }
}

impl Default for MockStabState {
    fn default() -> Self {
        Self {
            gain_stab_adj: 0,
            gain_stab_channel: 4_000,
            gain_stab_enabled: false,
            gain_stab_preset: 100,
            gain_stab_width: 20,
            peak_align_mode: 0,
            peak_align_value: 0,
            zero_stab_adj: 0,
            zero_stab_channel: 200,
            zero_stab_enabled: false,
            zero_stab_preset: 100,
            zero_stab_width: 10,
        }
    }
}

impl Default for MockCoolerTelemetryState {
    fn default() -> Self {
        Self {
            battery_life: 92,
            cooler_controller: 2,
            cooler_drive_mv: 6_500,
            cooler_enabled: true,
            cooler_setpoint: 95,
            cooler_status_bytes: default_cooler_status_bytes(),
            cooler_status_text: "COOLER_OK".to_owned(),
            cooler_version: "2.10".to_owned(),
            crm_values: [120, 45, 3, 99],
            detector_temp_k: 85.0,
            dose_max: 100.0,
            dose_rate: 0.15,
            gps_string: "52.5200,13.4050".to_owned(),
            hprds_bytes: default_hprds_bytes(),
            neutron_count: 3,
            neutron_hv: 1_100.0,
            neutron_temp: 25.0,
            vmon3_bytes: default_vmon3_bytes(),
        }
    }
}

impl Default for MockAudioCalNuclideState {
    fn default() -> Self {
        Self {
            aux_threshold: 128,
            cal_auto_enabled: true,
            cal_interval: 1,
            cal_mode: 0,
            clicker_enabled: true,
            clicker_sens: 2,
            headphone_vol: 2,
            nuclide_id_mode: 0,
            nuclide_integral_id: (15_000.0, 420.0, 0.03),
            nuclide_isotopes: vec!["Cs-137".to_owned(), "Co-60".to_owned()],
            nuclide_line_id: (661.66, 1250.0, 0.98),
            nuclide_ratio_id: (1.0, 0.5, 0.02),
            nuclide_report: vec!["Cs-137 (661.7 keV) CONF=98%".to_owned()],
            speaker_vol: 1,
        }
    }
}

impl Default for MockClockSampleState {
    fn default() -> Self {
        Self {
            app_data: HashMap::new(),
            date: (21, 12, 26),
            date_start: (21, 12, 26),
            sample_delay: 0,
            sample_length: 256,
            sample_roi: 0,
            sample_threshold_auto: true,
            sample_threshold_neg: -1_000,
            sample_threshold_pos: 1_000,
            sample_threshold_raw: 0,
            sample_trigger: 0,
            stored_spectrum_count: 2,
            time: (12, 0, 0),
            time_start: (12, 0, 0),
        }
    }
}

impl Default for MockUsbBuffers {
    fn default() -> Self {
        Self {
            exchanges: Vec::new(),
            list_fifo: VecDeque::new(),
            next_errors: VecDeque::new(),
            pending_raw_fs_reply: VecDeque::new(),
            pha_memory: vec![0_u32; PHA_TOTAL_CHANNELS],
            sample_waveform: vec![0_u32; 256],
            stale_raw_fs_packets: VecDeque::new(),
        }
    }
}

impl MockUsbTransport {
    /// Clears the recorded USB exchange log.
    pub fn clear_exchanges(&mut self) {
        self.buffers.exchanges.clear();
    }

    /// Returns all recorded USB exchanges in chronological order.
    #[must_use]
    pub fn exchanges(&self) -> &[RecordedUsbExchange] {
        &self.buffers.exchanges
    }

    /// Enqueues an error to be returned by the next USB transport call.
    pub fn inject_next_error(&mut self, err: DetectiveXError) {
        self.buffers.next_errors.push_back(err);
    }

    /// Enqueues a stale raw FS packet to be returned on the next [`UsbTransport::raw_fs_read`]
    /// call (simulating stale USB buffers drained during `CheckForUSB` sync retries).
    pub fn inject_stale_raw_fs_packet(&mut self, packet: Vec<u8>) {
        self.buffers.stale_raw_fs_packets.push_back(packet);
    }

    /// Returns `true` if simulated acquisition is currently running.
    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.acq.running
    }

    /// Creates a new stateful [`MockUsbTransport`] configured for `variant`.
    #[must_use]
    pub fn new(variant: DetectiveUsbVariant) -> Self {
        let conv_gain = if matches!(
            variant,
            DetectiveUsbVariant::DetectiveX | DetectiveUsbVariant::DetectiveXBoard
        ) {
            0x4000
        } else {
            8_192
        };

        Self {
            acq: MockAcqState::default(),
            audio_cal: MockAudioCalNuclideState::default(),
            buffers: MockUsbBuffers::default(),
            clock_sample: MockClockSampleState::default(),
            cooler: MockCoolerTelemetryState::default(),
            gain: MockGainState::new(conv_gain),
            hv: MockHvState::default(),
            identity: MockIdentityState::new(variant),
            pz: MockPzState::default(),
            shaping: MockShapingState::default(),
            stab: MockStabState::default(),
        }
    }

    /// Returns the simulated operating mode.
    #[must_use]
    pub const fn operating_mode(&self) -> AcquisitionMode {
        self.acq.mode
    }

    /// Returns a slice of the full 32,768-channel dual-view PHA memory.
    #[must_use]
    pub fn pha_memory(&self) -> &[u32] {
        &self.buffers.pha_memory
    }

    fn pop_injected_error(&mut self) -> Option<DetectiveXError> {
        self.buffers.next_errors.pop_front()
    }

    /// Appends raw 32-bit List Mode FIFO words to be drained by `hs_dialog` in List mode.
    pub fn push_list_events(&mut self, words: &[u32]) {
        self.buffers.list_fifo.extend(words.iter().copied());
    }

    /// Overrides the 196-byte big-endian `CoolerStatus` payload (`SHOW_VMON_BINARY 9`).
    pub const fn set_cooler_status_bytes(&mut self, bytes: [u8; COOLER_STATUS_LEN]) {
        self.cooler.cooler_status_bytes = bytes;
    }

    /// Overrides the simulated HPGe detector temperature (Kelvin) returned by `0x00FC` and
    /// reflected in `CoolerStatus` / `VMON3RESPONSE`.
    pub fn set_detector_temp_k(&mut self, temp_k: f32) {
        self.cooler.detector_temp_k = temp_k;
        let scaled = (f64::from(temp_k) * 1000.0_f64)
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX));
        let milli = format!("{scaled:.0}").parse::<i32>().unwrap_or(0_i32);
        put_i32_be(&mut self.cooler.cooler_status_bytes, 0x1E, milli);
        put_i32_be(&mut self.cooler.vmon3_bytes, 0x17, milli);
    }

    /// Overrides the 128-bit `SHOW_FEATURES` (`0x039E`) mask words.
    pub const fn set_feature_mask(&mut self, mask: [u32; 4]) {
        self.identity.feature_mask = mask;
    }

    /// Overrides the 47-byte big-endian `HPRDSRESP` payload (`SHOW_HPRDS_BINARY`).
    pub const fn set_hprds_bytes(&mut self, bytes: [u8; HPRDS_RESPONSE_LEN]) {
        self.cooler.hprds_bytes = bytes;
    }

    /// Overrides the actual HV reading in volts (otherwise tracks target when enabled or `0`
    /// when disabled).
    pub const fn set_hv_actual_override(&mut self, volts: Option<u32>) {
        self.hv.actual_override = volts;
    }

    /// Sets the initial operating mode (`Pha`, `Sample`, or `List`).
    pub const fn set_operating_mode(&mut self, mode: AcquisitionMode) {
        self.acq.mode = mode;
    }

    /// Loads PHA View 0 channel words starting at channel `0`.
    pub fn set_pha_view0(&mut self, words: &[u32]) {
        let len = words.len().min(PHA_VIEW_CHANNELS);
        if let Some(dst) = self.buffers.pha_memory.get_mut(..len) {
            if let Some(src) = words.get(..len) {
                dst.copy_from_slice(src);
            }
        }
    }

    /// Loads PHA View 1 channel words starting at offset `0x4000` (`16,384`).
    pub fn set_pha_view1(&mut self, words: &[u32]) {
        let len = words.len().min(PHA_VIEW_CHANNELS);
        let end = PHA_VIEW_CHANNELS.saturating_add(len);
        if let Some(dst) = self.buffers.pha_memory.get_mut(PHA_VIEW_CHANNELS..end) {
            if let Some(src) = words.get(..len) {
                dst.copy_from_slice(src);
            }
        }
    }

    /// Sets the simulated acquisition running state directly.
    pub const fn set_running(&mut self, running: bool) {
        self.acq.running = running;
    }

    /// Sets the simulated Sample / `InSight` waveform buffer.
    pub fn set_sample_waveform(&mut self, words: Vec<u32>) {
        self.buffers.sample_waveform = words;
    }

    /// Sets simulated live and real (true) timer ticks (`20 ms` per tick).
    pub const fn set_timers_ticks(&mut self, live_ticks: u32, true_ticks: u32) {
        self.acq.live_ticks = live_ticks;
        self.acq.true_ticks = true_ticks;
    }

    /// Overrides the 94-byte big-endian `VMON3RESPONSE` payload (`SHOW_VMON_BINARY 3`).
    pub const fn set_vmon3_bytes(&mut self, bytes: [u8; VMON3_RESPONSE_LEN]) {
        self.cooler.vmon3_bytes = bytes;
    }

    /// Sets whether `SHOW_MODE_MCA` (`0x018D`) reports MCA mode enabled.
    #[must_use]
    pub const fn with_mca_mode(mut self, in_mca_mode: bool) -> Self {
        self.identity.in_mca_mode = in_mca_mode;
        self.identity.feature_mask = default_feature_mask(self.identity.variant, in_mca_mode);
        self
    }

    /// Overrides the reported USB serial number string.
    #[must_use]
    pub fn with_serial<Serial: Into<String>>(mut self, serial: Serial) -> Self {
        self.identity.serial = serial.into();
        self
    }

    /// Overrides the firmware `SHOW_VERSION` string (must begin with `"DET"` for `CheckForUSB`).
    #[must_use]
    pub fn with_version<Version: Into<String>>(mut self, version: Version) -> Self {
        self.identity.version = version.into();
        self
    }
}

impl UsbTransport for MockUsbTransport {
    fn fs_dialog<'fut>(
        &'fut mut self,
        tx: &'fut [u8],
        expected_rx_len: usize,
    ) -> BoxFuture<'fut, Result<Vec<u8>>> {
        Box::pin(async move {
            let wire_tx = frame_fs_dialog_tx(self.identity.variant, tx);
            if let Some(err) = self.pop_injected_error() {
                self.buffers.exchanges.push(RecordedUsbExchange {
                    kind: UsbExchangeKind::FsDialog,
                    tx: tx.to_vec(),
                    wire_tx,
                    rx: Vec::new(),
                });
                return Err(err);
            }
            let rx = self.handle_fs_command(tx, expected_rx_len)?;
            self.buffers.exchanges.push(RecordedUsbExchange {
                kind: UsbExchangeKind::FsDialog,
                tx: tx.to_vec(),
                wire_tx,
                rx: rx.clone(),
            });
            Ok(rx)
        })
    }

    fn hs_dialog<'fut>(
        &'fut mut self,
        tx: &'fut [u8],
        max_rx_len: usize,
    ) -> BoxFuture<'fut, Result<Vec<u8>>> {
        Box::pin(async move {
            if !self.identity.variant.uses_high_speed_get_data() {
                return Err(DetectiveXError::UnsupportedFeature {
                    model: self.identity.variant.model_name(),
                    feature: "High-Speed bulk data channel",
                });
            }
            let wire_tx = frame_hs_dialog_tx(self.identity.variant, tx);
            if let Some(err) = self.pop_injected_error() {
                self.buffers.exchanges.push(RecordedUsbExchange {
                    kind: UsbExchangeKind::HsDialog,
                    tx: tx.to_vec(),
                    wire_tx,
                    rx: Vec::new(),
                });
                return Err(err);
            }
            let [s0, s1, s2, s3, c0, c1, c2, c3, ..] = tx else {
                return Err(DetectiveXError::Protocol(format!(
                    "HS dialog request shorter than 8 bytes ({} bytes)",
                    tx.len()
                )));
            };

            let start = usize::try_from(u32::from_le_bytes([*s0, *s1, *s2, *s3])).unwrap_or(0);
            let count = usize::try_from(u32::from_le_bytes([*c0, *c1, *c2, *c3])).unwrap_or(0);

            let mut rx = match self.acq.mode {
                AcquisitionMode::Pha => {
                    read_word_slice(&self.buffers.pha_memory, start, count, max_rx_len)
                }
                AcquisitionMode::Sample => {
                    read_word_slice(&self.buffers.sample_waveform, start, count, max_rx_len)
                }
                AcquisitionMode::List => {
                    // QueryDataFast16 requests `count` 16-bit words (count * 2 bytes).
                    let req_bytes = count.saturating_mul(2).min(max_rx_len);
                    let max_words = req_bytes / 4;
                    let mut out = Vec::with_capacity(max_words.saturating_mul(4));
                    for _ in 0..max_words {
                        match self.buffers.list_fifo.pop_front() {
                            Some(word) => out.extend_from_slice(&word.to_le_bytes()),
                            None => break,
                        }
                    }
                    out
                }
            };

            if rx.len() > max_rx_len {
                rx.truncate(max_rx_len);
            }

            self.buffers.exchanges.push(RecordedUsbExchange {
                kind: UsbExchangeKind::HsDialog,
                tx: tx.to_vec(),
                wire_tx,
                rx: rx.clone(),
            });
            Ok(rx)
        })
    }

    fn raw_fs_read(&mut self, max_rx_len: usize) -> BoxFuture<'_, Result<Vec<u8>>> {
        Box::pin(async move {
            if let Some(err) = self.pop_injected_error() {
                self.buffers.exchanges.push(RecordedUsbExchange {
                    kind: UsbExchangeKind::RawFsRead,
                    tx: Vec::new(),
                    wire_tx: Vec::new(),
                    rx: Vec::new(),
                });
                return Err(err);
            }

            let mut rx = if let Some(stale) = self.buffers.stale_raw_fs_packets.pop_front() {
                stale
            } else {
                self.buffers
                    .pending_raw_fs_reply
                    .pop_front()
                    .unwrap_or_default()
            };
            if rx.len() > max_rx_len {
                rx.truncate(max_rx_len);
            }

            self.buffers.exchanges.push(RecordedUsbExchange {
                kind: UsbExchangeKind::RawFsRead,
                tx: Vec::new(),
                wire_tx: Vec::new(),
                rx: rx.clone(),
            });
            Ok(rx)
        })
    }

    fn raw_fs_write<'fut>(&'fut mut self, tx: &'fut [u8]) -> BoxFuture<'fut, Result<()>> {
        Box::pin(async move {
            self.buffers.exchanges.push(RecordedUsbExchange {
                kind: UsbExchangeKind::RawFsWrite,
                tx: tx.to_vec(),
                wire_tx: tx.to_vec(),
                rx: Vec::new(),
            });
            if let Some(err) = self.pop_injected_error() {
                return Err(err);
            }

            // Validate CheckForUSB probe wire shape per Detective-X (5 B) vs legacy (10 B).
            if self.identity.variant.uses_detective_x_framing() {
                if let [seg, 0x9E, 0x00, len_lo, len_hi] = tx {
                    if *seg == DEV_SEG_DETECTIVE_X {
                        let expected_len = usize::from(u16::from_le_bytes([*len_lo, *len_hi]));
                        let reply = reply_string(&self.identity.version, expected_len);
                        self.buffers.pending_raw_fs_reply.push_back(reply);
                    }
                }
            } else if tx.len() == 10 {
                if let [0x9E, 0x00, len_lo, len_hi, ..] = tx {
                    let expected_len = usize::from(u16::from_le_bytes([*len_lo, *len_hi]));
                    let reply = reply_string(&self.identity.version, expected_len);
                    self.buffers.pending_raw_fs_reply.push_back(reply);
                }
            }
            Ok(())
        })
    }

    fn serial_number(&self) -> Option<&str> {
        Some(&self.identity.serial)
    }

    fn variant(&self) -> DetectiveUsbVariant {
        self.identity.variant
    }
}

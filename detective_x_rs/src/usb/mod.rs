//! Async USB client ([`DetectiveXUsb`]) and borrowed HPGe domain control handles.
//!
//! Includes the binary protocol codec and data readout engines for ORTEC `Detective-X`
//! (`PID 0x003F`) and legacy `Detective`-family (`PID 0x0010`, `0x001A`, `0x0022`, `0x0023`,
//! `0x0031`, `0x003E`) spectrometers.

#[cfg(feature = "ascii")]
pub mod ascii;
pub mod controls;
pub mod data;
pub mod protocol;

use std::fmt;

use tokio::sync::Mutex;
use tracing::debug;

use crate::error::{DetectiveXError, Result};
#[cfg(feature = "usb")]
use crate::transport::{DEFAULT_USB_TIMEOUT, NusbTransport, UsbDeviceInfo};
use crate::transport::{DetectiveUsbVariant, UsbTransport, VID_ORTEC};
use crate::types::{AcquisitionMode, DeviceInfo, RetryPolicy};

pub use controls::{
    AcquisitionControl, AmpControl, AudioControl, CoolerControl, GateControl, HvControl,
    HvShutdownMode, InsightControl, InstrumentClock, ListModeControl, NuclideControl,
    NuclideIdStatus, PeakAlignmentMode, PresetControl, RoiControl, SampleTriggerMode,
    ShapingControl, StabilizerControl, SystemControl, UsbListStream,
};
pub use data::{
    FILETIME_TAG_MASK, FILETIME_WORD1_TAG, FILETIME_WORD2_TAG, FILETIME_WORD3_TAG,
    MAX_LIST_CHUNK_BYTES_DETECTIVE_X, MAX_LIST_CHUNK_BYTES_LEGACY, MAX_PHA_CHANNELS_PER_VIEW,
    MAX_PHA_CHUNK_CHANNELS, MAX_SAMPLE_WORDS, MAX_SET_DATA_CHUNK_CHANNELS, MAX_TOTAL_PHA_CHANNELS,
    PHA_VIEW1_OFFSET, PhaView, SET_DATA_TX_LEN, TransportListStream, clear_roi, decode_list_words,
    decode_timestamped_list_buffer, filetime_to_system_time, max_list_chunk_bytes,
    pack_filetime_words, read_full_pha_spectrum, read_insight_waveform, read_list_batch,
    read_pha_spectrum, read_pha_words, read_roi_mask, set_data, set_data_with_roi_mask,
    set_data_words, set_roi, show_next_roi, show_roi, system_time_to_filetime,
    unpack_filetime_words,
};
pub use protocol::{
    AudioVolume, CHECK_FOR_USB_MAX_ATTEMPTS, CHECK_FOR_USB_READ_LEN, COOLER_STATUS_BYTES,
    CalibrationInterval, ClickerSensitivity, CoolerStatus, DEFAULT_FINE_GAIN_MIN_RAW,
    DEFAULT_USB_MAX_RETRIES, FINE_GAIN_MAX_RAW, FINE_GAIN_STEP, GateMode, HPRDS_STATUS_BYTES,
    HprdsStatus, MAX_HV_TARGET_VOLTS, MAX_QUERY_DATA_FAST16_WORDS, MAX_QUERY_DATA_FAST32_WORDS,
    MAX_QUERY_DATA_FS_CHANNELS, MIOFEAT_ADVSTOREDSPECTRA_W2_BIT, MIOFEAT_IDREPORTS_W3_BIT,
    MIOFEAT_MANPZ_W0_BIT, MIOFEAT_PINGPONG_W3_BIT, TIMER_TICK_MS, VALID_COARSE_GAINS,
    VALID_CONVERSION_GAINS, VMON3_STATUS_BYTES, Vmon3Status, augment_pingpong_feature,
    build_check_for_usb_probe, build_fs_frame, check_for_usb, decode_aux_threshold,
    decode_blrestore, decode_collection_delay_us, decode_fine_gain, decode_flattop_correction,
    decode_shaping_flattop_us, decode_shaping_risetime_us, duration_to_ticks, encode_aux_threshold,
    encode_blrestore, encode_collection_delay_us, encode_cooler_drive_volts, encode_fine_gain,
    encode_flattop_correction, encode_shaping_flattop_us, encode_shaping_risetime_us,
    fallback_feature_mask, opcodes, query_bytes, query_bytes_with_arg, query_bytes_with_cstr,
    query_cooler_status, query_data_fast16, query_data_fast32, query_data_fs, query_f32,
    query_f32_with_arg, query_f32_with_args2, query_f32x3_with_arg, query_gate, query_hprds,
    query_i32, query_operating_mode, query_string, query_string_with_arg, query_string_with_cstr,
    query_u32, query_u32_with_arg, query_u32_with_args2, query_u32x2, query_u32x3, query_u32x4,
    query_vmon3, set_bytes, set_cstr, set_cstr2, set_f32, set_f32_u32, set_f32x3, set_gate,
    set_i32, set_u32, set_u32x2, set_u32x3, shaping_risetime_min_us, ticks_to_duration, usb_cmd,
    validate_coarse_gain, validate_conversion_gain, validate_crm_index,
    validate_discriminator_channel, validate_hv_target_volts, validate_sample_threshold_raw,
    validate_stabilizer_window,
};

pub(crate) struct UsbInner<T: UsbTransport> {
    pub(crate) active_view: PhaView,
    pub(crate) conversion_gain: u32,
    pub(crate) conversion_gain_known: bool,
    pub(crate) feature_mask: [u32; 4],
    pub(crate) fine_gain_min_raw: u32,
    pub(crate) firmware_version: Option<String>,
    pub(crate) in_mca_mode: bool,
    pub(crate) mode: AcquisitionMode,
    pub(crate) serial_number: Option<String>,
    pub(crate) transport: T,
    #[cfg(feature = "ascii")]
    pub(crate) win_chans: u16,
    #[cfg(feature = "ascii")]
    pub(crate) win_explicit: bool,
    #[cfg(feature = "ascii")]
    pub(crate) win_start: u16,
}

impl<T: UsbTransport> UsbInner<T> {
    /// Returns the cached conversion gain, lazily querying `SHOW_GAIN_CONVERSION` (`0x0070`)
    /// once if constructed via [`DetectiveXUsb::from_transport`].
    pub(crate) async fn ensure_conversion_gain(&mut self, retry: RetryPolicy) -> Result<u32> {
        if !self.conversion_gain_known {
            let queried =
                query_u32(&mut self.transport, opcodes::SHOW_GAIN_CONVERSION, retry).await?;
            if queried > 0 {
                self.conversion_gain = queried;
                #[cfg(feature = "ascii")]
                if !self.win_explicit {
                    self.win_chans =
                        u16::try_from(queried.min(u32::from(u16::MAX))).unwrap_or(u16::MAX);
                }
            }
            self.conversion_gain_known = true;
        }
        Ok(self.conversion_gain)
    }

    /// Ensures the firmware version string is cached for variants whose shaping rise-time range
    /// depends on `version[3]` (`IDM-200` `ver[3] == 'M'`).
    pub(crate) async fn ensure_version_for_shaping(
        &mut self,
        variant: DetectiveUsbVariant,
        retry: RetryPolicy,
    ) -> Result<Option<String>> {
        if variant == DetectiveUsbVariant::Idm200 && self.firmware_version.is_none() {
            match query_string(&mut self.transport, opcodes::SHOW_VERSION, 0x80, retry).await {
                Ok(ver) if !ver.is_empty() => {
                    self.firmware_version = Some(ver);
                }
                Ok(_) | Err(DetectiveXError::CommandRejected { .. }) => {}
                Err(err) => return Err(err),
            }
        }
        Ok(self.firmware_version.clone())
    }

    pub(crate) fn new(transport: T) -> Self {
        let variant = transport.variant();
        let serial_number = transport.serial_number().map(ToOwned::to_owned);
        let default_conv = default_conversion_gain_for(variant);
        Self {
            active_view: PhaView::View0,
            conversion_gain: default_conv,
            conversion_gain_known: false,
            feature_mask: fallback_feature_mask(variant, true, false, false, None),
            fine_gain_min_raw: DEFAULT_FINE_GAIN_MIN_RAW,
            firmware_version: None,
            in_mca_mode: true,
            mode: AcquisitionMode::Pha,
            serial_number,
            transport,
            #[cfg(feature = "ascii")]
            win_chans: u16::try_from(default_conv.min(u32::from(u16::MAX))).unwrap_or(u16::MAX),
            #[cfg(feature = "ascii")]
            win_explicit: false,
            #[cfg(feature = "ascii")]
            win_start: 0,
        }
    }

    async fn probe_conversion_gain(
        &mut self,
        variant: DetectiveUsbVariant,
        retry: RetryPolicy,
    ) -> Result<()> {
        let conv_gain =
            match query_u32(&mut self.transport, opcodes::SHOW_GAIN_CONVERSION, retry).await {
                Ok(ch) if ch > 0 => ch,
                Ok(_) | Err(DetectiveXError::CommandRejected { .. }) => {
                    default_conversion_gain_for(variant)
                }
                Err(err) => return Err(err),
            };
        self.conversion_gain = conv_gain;
        self.conversion_gain_known = true;
        #[cfg(feature = "ascii")]
        {
            self.win_start = 0;
            self.win_chans = u16::try_from(conv_gain.min(u32::from(u16::MAX))).unwrap_or(u16::MAX);
            self.win_explicit = false;
        }
        Ok(())
    }

    async fn probe_mca_mode(&mut self, retry: RetryPolicy) -> Result<bool> {
        match query_u32(&mut self.transport, opcodes::SHOW_MODE_MCA, retry).await {
            Ok(val) => Ok(val != 0),
            Err(DetectiveXError::CommandRejected { .. }) => Ok(false),
            Err(err) => Err(err),
        }
    }

    async fn probe_operating_mode(
        &mut self,
        variant: DetectiveUsbVariant,
        retry: RetryPolicy,
    ) -> Result<AcquisitionMode> {
        match query_operating_mode(&mut self.transport, retry).await {
            Ok(mode) => Ok(mode),
            Err(DetectiveXError::CommandRejected { .. }) => {
                debug!(
                    ?variant,
                    "SHOW_MODE (0x0083) rejected; defaulting cached mode to Pha non-destructively"
                );
                Ok(AcquisitionMode::Pha)
            }
            Err(err) => Err(err),
        }
    }

    async fn probe_serial_number(&mut self, retry: RetryPolicy) -> Result<Option<String>> {
        let serial = match query_string(&mut self.transport, opcodes::SHOW_SNUM, 0x80, retry).await
        {
            Ok(serial_str) if !serial_str.is_empty() => Some(serial_str),
            Ok(_) | Err(DetectiveXError::CommandRejected { .. }) => {
                self.transport.serial_number().map(ToOwned::to_owned)
            }
            Err(err) => return Err(err),
        };
        self.serial_number.clone_from(&serial);
        Ok(serial)
    }

    /// Queries the 128-bit `SHOW_FEATURES` mask (`0x039E`) with initialization fallback
    /// probes (`0x016C`, `0x00DC`) and `MIOFEAT_PINGPONG` augmentation.
    pub(crate) async fn query_features_with_fallback(
        &mut self,
        variant: DetectiveUsbVariant,
        retry: RetryPolicy,
    ) -> Result<[u32; 4]> {
        match query_u32x4(&mut self.transport, opcodes::SHOW_FEATURES, retry).await {
            Ok(mut mask) => {
                augment_pingpong_feature(&mut mask, variant, self.firmware_version.as_deref());
                Ok(mask)
            }
            Err(DetectiveXError::CommandRejected { .. }) => {
                let has_id_reports = match query_bytes_with_arg(
                    &mut self.transport,
                    opcodes::SHOW_REPORT,
                    0,
                    0x100,
                    retry,
                )
                .await
                {
                    Ok(_) => true,
                    Err(DetectiveXError::CommandRejected { .. }) => false,
                    Err(err) => return Err(err),
                };
                let has_adv_stored_spectra =
                    match query_u32(&mut self.transport, opcodes::SHOW_SPECTRUM_COUNT, retry).await
                    {
                        Ok(_) => true,
                        Err(DetectiveXError::CommandRejected { .. }) => false,
                        Err(err) => return Err(err),
                    };
                Ok(fallback_feature_mask(
                    variant,
                    self.in_mca_mode,
                    has_id_reports,
                    has_adv_stored_spectra,
                    self.firmware_version.as_deref(),
                ))
            }
            Err(err) => Err(err),
        }
    }
}

/// Async USB client for ORTEC `Detective-X` (`PID 0x003F`) and legacy `Detective`-family
/// (`PID 0x0010`, `0x001A`, `0x0022`, `0x0023`, `0x0031`, `0x003E`) HPGe gamma spectrometers.
///
/// All USB exchanges are serialized per device through an internal async [`tokio::sync::Mutex`],
/// making `DetectiveXUsb<T>` strictly `Send + Sync` so it can be shared across tasks via `Arc`.
///
/// Connecting via [`Self::connect_transport`], [`Self::connect_first`], or [`Self::connect_serial`]
/// is **strictly non-destructive**: it runs `CheckForUSB` link synchronization and read-only
/// metadata queries without ever dropping HV bias, stopping acquisition, clearing spectrum memory,
/// or mutating presets/settings.
pub struct DetectiveXUsb<T: UsbTransport = Box<dyn UsbTransport>> {
    firmware_version: Option<String>,
    pub(crate) inner: Mutex<UsbInner<T>>,
    retry_policy: RetryPolicy,
    serial: Option<String>,
    variant: DetectiveUsbVariant,
}

impl<T: UsbTransport> fmt::Debug for DetectiveXUsb<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DetectiveXUsb")
            .field("variant", &self.variant)
            .field("serial", &self.serial)
            .field("firmware_version", &self.firmware_version)
            .field("retry_policy", &self.retry_policy)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "usb")]
impl DetectiveXUsb<NusbTransport> {
    /// Connects non-destructively to the first discovered USB `Detective-X` or `Detective`-family
    /// spectrometer.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::DeviceNotFound`], [`DetectiveXError::Usb`], [`DetectiveXError::Protocol`], or transport errors.
    pub async fn connect_first() -> Result<Self> {
        let transport = NusbTransport::open_first(DEFAULT_USB_TIMEOUT).await?;
        Self::connect_transport(transport).await
    }

    /// Connects non-destructively to the USB `Detective-X` or `Detective`-family spectrometer
    /// matching `serial`.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::DeviceNotFound`], [`DetectiveXError::Usb`], [`DetectiveXError::Protocol`], or transport errors.
    pub async fn connect_serial(serial: &str) -> Result<Self> {
        let transport = NusbTransport::open_serial(serial, DEFAULT_USB_TIMEOUT).await?;
        Self::connect_transport(transport).await
    }

    /// Enumerates connected ORTEC `Detective-X` and `Detective`-family USB devices
    /// (`VID 0x0A2D`, all 7 supported PIDs) without opening handles or sending firmware traffic.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Usb`] if OS USB enumeration fails.
    pub fn discover() -> Result<Vec<UsbDeviceInfo>> {
        NusbTransport::list_devices()
    }

    /// Alias for [`Self::discover`], mirroring `digibase_rs` / `digidart_rs` naming.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Usb`] if OS USB enumeration fails.
    pub fn list_devices() -> Result<Vec<UsbDeviceInfo>> {
        Self::discover()
    }
}

impl<T: UsbTransport> DetectiveXUsb<T> {
    /// Returns the acquisition lifecycle, mode, and PHA spectrum handle ([`AcquisitionControl`]).
    #[must_use]
    pub const fn acquisition(&self) -> AcquisitionControl<'_, T> {
        AcquisitionControl::new(self)
    }

    /// Returns the amplifier, gain, discriminator, PZ, and BLR control handle ([`AmpControl`]).
    #[must_use]
    pub const fn amp(&self) -> AmpControl<'_, T> {
        AmpControl::new(self)
    }

    /// Returns the headphone, speaker, and clicker audio control handle ([`AudioControl`]).
    #[must_use]
    pub const fn audio(&self) -> AudioControl<'_, T> {
        AudioControl::new(self)
    }

    /// Returns a zero-I/O [`DeviceInfo`] snapshot populated from cached connection metadata.
    ///
    /// For live hardware readback, call [`Self::device_info`] or [`SystemControl::device_info`].
    #[must_use]
    pub fn cached_device_info(&self) -> DeviceInfo {
        DeviceInfo {
            model: self.variant.model_name().to_owned(),
            serial: self.serial.clone(),
            firmware_version: self.firmware_version.clone(),
            endpoint: Some(format!("usb:{:04X}:{:04X}", VID_ORTEC, self.variant.pid())),
        }
    }

    /// Runs strictly non-destructive USB initialization over any [`UsbTransport`]:
    ///
    /// 1. Synchronizes the Full-Speed command pipes via [`check_for_usb`] (capturing the trimmed
    ///    firmware version string).
    /// 2. Queries the active operating mode (`SHOW_MODE`, `0x0083`) without clearing memory or
    ///    changing mode.
    /// 3. Queries MCA mode (`SHOW_MODE_MCA`, `0x018D`), conversion gain (`SHOW_GAIN_CONVERSION`,
    ///    `0x0070`), and the 128-bit feature mask (`SHOW_FEATURES`, `0x039E`) with fallback mask
    ///    and `MIOFEAT_PINGPONG` augmentation.
    /// 4. Queries the instrument serial number (`SHOW_SNUM`, `0x0092`), falling back to the USB
    ///    descriptor serial if unavailable.
    ///
    /// Never disables HV, never stops acquisition, never clears spectrum memory, and never mutates
    /// presets or amplifier settings.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn connect_transport(mut transport: T) -> Result<Self> {
        let variant = transport.variant();
        let firmware_version = check_for_usb(&mut transport).await?;
        let mut inner = UsbInner::new(transport);
        inner.firmware_version = Some(firmware_version.clone());

        let retry = RetryPolicy::Idempotent;
        inner.mode = inner.probe_operating_mode(variant, retry).await?;
        inner.in_mca_mode = inner.probe_mca_mode(retry).await?;
        inner.feature_mask = inner.query_features_with_fallback(variant, retry).await?;
        inner.probe_conversion_gain(variant, retry).await?;
        let serial = inner.probe_serial_number(retry).await?;

        debug!(
            ?variant,
            ?serial,
            %firmware_version,
            mode = ?inner.mode,
            conv_gain = inner.conversion_gain,
            in_mca_mode = inner.in_mca_mode,
            "DetectiveXUsb connected non-destructively"
        );

        Ok(Self {
            firmware_version: Some(firmware_version),
            inner: Mutex::new(inner),
            retry_policy: RetryPolicy::Idempotent,
            serial,
            variant,
        })
    }

    /// Returns the cryocooler, crystal temperature, `VMON3`, `HPRDS`, dose, neutron, and GPS handle ([`CoolerControl`]).
    #[must_use]
    pub const fn cooler(&self) -> CoolerControl<'_, T> {
        CoolerControl::new(self)
    }

    /// Queries identification metadata ([`DeviceInfo`]) for the connected instrument.
    ///
    /// Delegates to [`SystemControl::device_info`], matching [`crate::DetectiveXHttp::device_info`]
    /// and [`crate::DetectiveX::device_info`].
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
    pub async fn device_info(&self) -> Result<DeviceInfo> {
        self.system().device_info().await
    }

    /// Returns the cached firmware version captured during [`Self::connect_transport`], if available.
    #[must_use]
    pub fn firmware_version(&self) -> Option<&str> {
        self.firmware_version.as_deref()
    }

    /// Wraps an existing [`UsbTransport`] synchronously with zero immediate USB I/O.
    ///
    /// Useful for deterministic unit tests, offline setup, or transports that have already been
    /// synchronized externally.
    #[must_use]
    pub fn from_transport(transport: T) -> Self {
        let variant = transport.variant();
        let serial = transport.serial_number().map(ToOwned::to_owned);
        Self {
            firmware_version: None,
            inner: Mutex::new(UsbInner::new(transport)),
            retry_policy: RetryPolicy::Idempotent,
            serial,
            variant,
        }
    }

    /// Returns the hardware gate control handle ([`GateControl`]).
    #[must_use]
    pub const fn gate(&self) -> GateControl<'_, T> {
        GateControl::new(self)
    }

    /// Returns the high-voltage bias control handle ([`HvControl`]).
    #[must_use]
    pub const fn hv(&self) -> HvControl<'_, T> {
        HvControl::new(self)
    }

    pub(crate) const fn idempotent_retry(&self) -> RetryPolicy {
        self.retry_policy
    }

    /// Returns the Sample / `InSight` oscilloscope control and waveform handle ([`InsightControl`]).
    #[must_use]
    pub const fn insight(&self) -> InsightControl<'_, T> {
        InsightControl::new(self)
    }

    /// Converts this client into a type-erased [`DetectiveXUsb<Box<dyn UsbTransport>>`].
    #[must_use]
    pub fn into_boxed(self) -> DetectiveXUsb<Box<dyn UsbTransport>>
    where
        T: 'static,
    {
        let inner = self.inner.into_inner();
        DetectiveXUsb {
            firmware_version: self.firmware_version,
            inner: Mutex::new(UsbInner {
                active_view: inner.active_view,
                conversion_gain: inner.conversion_gain,
                conversion_gain_known: inner.conversion_gain_known,
                feature_mask: inner.feature_mask,
                fine_gain_min_raw: inner.fine_gain_min_raw,
                firmware_version: inner.firmware_version,
                in_mca_mode: inner.in_mca_mode,
                mode: inner.mode,
                serial_number: inner.serial_number,
                transport: Box::new(inner.transport),
                #[cfg(feature = "ascii")]
                win_chans: inner.win_chans,
                #[cfg(feature = "ascii")]
                win_explicit: inner.win_explicit,
                #[cfg(feature = "ascii")]
                win_start: inner.win_start,
            }),
            retry_policy: self.retry_policy,
            serial: self.serial,
            variant: self.variant,
        }
    }

    /// Consumes this client and returns the underlying [`UsbTransport`].
    #[must_use]
    pub fn into_inner(self) -> T {
        self.inner.into_inner().transport
    }

    /// Returns the High-Speed List Mode FIFO readout and streaming handle ([`ListModeControl`]).
    #[must_use]
    pub const fn list_mode(&self) -> ListModeControl<'_, T> {
        ListModeControl::new(self)
    }

    /// Returns the nuclide/isotope identification and auto-calibration control handle ([`NuclideControl`]).
    #[must_use]
    pub const fn nuclide(&self) -> NuclideControl<'_, T> {
        NuclideControl::new(self)
    }

    /// Returns the acquisition presets control handle ([`PresetControl`]).
    #[must_use]
    pub const fn presets(&self) -> PresetControl<'_, T> {
        PresetControl::new(self)
    }

    /// Returns the configured [`RetryPolicy`] used for read-only idempotent queries.
    ///
    /// Non-idempotent mutations and FIFO reads always enforce [`RetryPolicy::NonIdempotent`]
    /// internally regardless of this setting.
    #[must_use]
    pub const fn retry_policy(&self) -> RetryPolicy {
        self.retry_policy
    }

    /// Returns the hardware bit-31 Region-of-Interest (ROI) control handle ([`RoiControl`]).
    #[must_use]
    pub const fn rois(&self) -> RoiControl<'_, T> {
        RoiControl::new(self)
    }

    /// Returns the cached serial number reported during connection, if available.
    #[must_use]
    pub fn serial_number(&self) -> Option<&str> {
        self.serial.as_deref()
    }

    /// Returns the trapezoidal pulse-shaping control handle ([`ShapingControl`]).
    #[must_use]
    pub const fn shaping(&self) -> ShapingControl<'_, T> {
        ShapingControl::new(self)
    }

    /// Returns the spectrum stabilizer and peak-alignment control handle ([`StabilizerControl`]).
    #[must_use]
    pub const fn stabilizer(&self) -> StabilizerControl<'_, T> {
        StabilizerControl::new(self)
    }

    /// Returns the system identity, clock, feature mask, and raw escape-hatch handle ([`SystemControl`]).
    #[must_use]
    pub const fn system(&self) -> SystemControl<'_, T> {
        SystemControl::new(self)
    }

    /// Returns the hardware variant of the connected USB spectrometer.
    #[must_use]
    pub const fn variant(&self) -> DetectiveUsbVariant {
        self.variant
    }

    /// Configures the [`RetryPolicy`] used for read-only idempotent queries.
    ///
    /// Setting [`RetryPolicy::NonIdempotent`] disables automatic retries even for read-only
    /// queries; mutating commands and FIFO reads always enforce [`RetryPolicy::NonIdempotent`].
    #[must_use]
    pub const fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry_policy = policy;
        self
    }
}

const fn default_conversion_gain_for(variant: DetectiveUsbVariant) -> u32 {
    if matches!(
        variant,
        DetectiveUsbVariant::DetectiveX | DetectiveUsbVariant::DetectiveXBoard
    ) {
        0x4000
    } else {
        0x2000
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::transport::{BoxFuture, MockUsbTransport};
    use crate::types::ROI_BIT;

    struct RejectFeaturesTransport {
        inner: MockUsbTransport,
    }

    impl UsbTransport for RejectFeaturesTransport {
        fn fs_dialog<'tx>(
            &'tx mut self,
            tx: &'tx [u8],
            expected_rx_len: usize,
        ) -> BoxFuture<'tx, Result<Vec<u8>>> {
            if let Some(cmd_bytes) = tx.first_chunk::<2>() {
                if u16::from_le_bytes(*cmd_bytes) == opcodes::SHOW_FEATURES {
                    return Box::pin(async { Ok(vec![0x83, 0x85]) });
                }
            }
            self.inner.fs_dialog(tx, expected_rx_len)
        }

        fn hs_dialog<'tx>(
            &'tx mut self,
            tx: &'tx [u8],
            max_rx_len: usize,
        ) -> BoxFuture<'tx, Result<Vec<u8>>> {
            self.inner.hs_dialog(tx, max_rx_len)
        }

        fn raw_fs_read(&mut self, max_rx_len: usize) -> BoxFuture<'_, Result<Vec<u8>>> {
            self.inner.raw_fs_read(max_rx_len)
        }

        fn raw_fs_write<'tx>(&'tx mut self, tx: &'tx [u8]) -> BoxFuture<'tx, Result<()>> {
            self.inner.raw_fs_write(tx)
        }

        fn serial_number(&self) -> Option<&str> {
            self.inner.serial_number()
        }

        fn variant(&self) -> DetectiveUsbVariant {
            self.inner.variant()
        }
    }

    fn assert_send_sync<T: Send + Sync>() {}

    #[tokio::test]
    async fn connect_transport_is_strictly_non_destructive_across_all_7_variants() {
        for variant in DetectiveUsbVariant::ALL {
            let mut mock = MockUsbTransport::new(variant);
            mock.set_pha_view0(&[100, 0x00C8 | ROI_BIT, 300, 400]);
            mock.set_timers_ticks(150, 200);

            // Pre-configure live state via from_transport: HV enabled at 3500 V, running,
            // non-zero presets and spectrum counts.
            let pre = DetectiveXUsb::from_transport(mock);
            pre.hv().set_target(3_500).await.unwrap();
            pre.hv().enable().await.unwrap();
            pre.presets()
                .set_live_time(Duration::from_secs(30))
                .await
                .unwrap();
            pre.presets()
                .set_real_time(Duration::from_secs(45))
                .await
                .unwrap();
            pre.acquisition().start().await.unwrap();

            let mut pre_mock = pre.into_inner();
            pre_mock.clear_exchanges();

            // Non-destructive connect_transport must NEVER drop HV, stop acquisition, clear data,
            // or mutate presets!
            let client = DetectiveXUsb::connect_transport(pre_mock).await.unwrap();
            assert_eq!(client.variant(), variant);
            assert!(client.firmware_version().is_some());
            assert!(client.serial_number().is_some());

            let cached_info = client.cached_device_info();
            assert_eq!(cached_info.model, variant.model_name());
            assert_eq!(cached_info.serial.as_deref(), client.serial_number());
            assert_eq!(
                cached_info.firmware_version.as_deref(),
                client.firmware_version()
            );
            let live_info = client.device_info().await.unwrap();
            assert_eq!(live_info.model, variant.model_name());
            assert_eq!(live_info.serial.as_deref(), client.serial_number());

            // Verify every single live hardware state remained untouched!
            assert!(
                client.hv().is_enabled().await.unwrap(),
                "{variant:?}: HV was dropped during connect!"
            );
            assert_eq!(client.hv().target().await.unwrap(), 3_500);
            assert!(
                client.acquisition().is_running().await.unwrap(),
                "{variant:?}: acquisition was stopped during connect!"
            );
            assert_eq!(
                client.acquisition().live_time().await.unwrap(),
                Duration::from_secs(3)
            );
            assert_eq!(
                client.acquisition().real_time().await.unwrap(),
                Duration::from_secs(4)
            );
            let presets = client.presets().status().await.unwrap();
            assert_eq!(presets.live_time, Some(Duration::from_secs(30)));
            assert_eq!(presets.real_time, Some(Duration::from_secs(45)));

            let slice = client
                .acquisition()
                .read_spectrum_range(PhaView::View0, 0, 4)
                .await
                .unwrap();
            assert_eq!(slice.counts, vec![100, 200, 300, 400]);
            assert_eq!(slice.roi_flags, vec![false, true, false, false]);
        }
    }

    #[test]
    fn detective_x_usb_is_send_and_sync() {
        assert_send_sync::<DetectiveXUsb<MockUsbTransport>>();
        assert_send_sync::<DetectiveXUsb<Box<dyn UsbTransport>>>();
    }

    #[tokio::test]
    async fn into_boxed_and_retry_policy_gating_work() {
        let mut mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        // Inject transient timeout for an idempotent query (should retry under default policy).
        mock.inject_next_error(DetectiveXError::Timeout(Duration::from_millis(10)));
        let client = DetectiveXUsb::from_transport(mock);
        assert_eq!(client.retry_policy(), RetryPolicy::Idempotent);
        assert_eq!(client.amp().coarse_gain().await.unwrap(), 1);

        // Switching to NonIdempotent disables retries even for read-only queries.
        let mut mock2 = client.into_inner();
        mock2.inject_next_error(DetectiveXError::Timeout(Duration::from_millis(10)));
        let no_retry =
            DetectiveXUsb::from_transport(mock2).with_retry_policy(RetryPolicy::NonIdempotent);
        assert_eq!(no_retry.retry_policy(), RetryPolicy::NonIdempotent);
        assert!(matches!(
            no_retry.amp().coarse_gain().await,
            Err(DetectiveXError::Timeout(_))
        ));

        // Non-idempotent mutations NEVER retry even when client retry_policy == Idempotent.
        let mut mock3 = no_retry.into_inner();
        mock3.clear_exchanges();
        mock3.inject_next_error(DetectiveXError::Timeout(Duration::from_millis(10)));
        let idemp = DetectiveXUsb::from_transport(mock3);
        assert!(matches!(
            idemp.acquisition().start().await,
            Err(DetectiveXError::Timeout(_))
        ));
        assert_eq!(idemp.into_inner().exchanges().len(), 1);

        // into_boxed produces a working DetectiveXUsb<Box<dyn UsbTransport>>
        let boxed: DetectiveXUsb<Box<dyn UsbTransport>> = DetectiveXUsb::connect_transport(
            MockUsbTransport::new(DetectiveUsbVariant::DetectiveX),
        )
        .await
        .unwrap()
        .into_boxed();
        assert_eq!(boxed.variant(), DetectiveUsbVariant::DetectiveX);
        assert_eq!(boxed.system().version().await.unwrap(), "DETX-410");
    }

    #[cfg(feature = "usb")]
    #[test]
    fn nusb_constructors_are_callable() {
        let _: fn() -> Result<Vec<UsbDeviceInfo>> = DetectiveXUsb::<NusbTransport>::discover;
        let _: fn() -> Result<Vec<UsbDeviceInfo>> = DetectiveXUsb::<NusbTransport>::list_devices;
        let _ = DetectiveXUsb::<NusbTransport>::connect_first;
        let _ = DetectiveXUsb::<NusbTransport>::connect_serial;
    }

    #[tokio::test]
    async fn show_features_fallback_and_pingpong_version_rule_match_spec() {
        // PID 0x0010 with version "DETX-305" (>= 305) sets MIOFEAT_PINGPONG
        let mock_305 =
            MockUsbTransport::new(DetectiveUsbVariant::Detective).with_version("DET0-305");
        let client_305 =
            DetectiveXUsb::connect_transport(RejectFeaturesTransport { inner: mock_305 })
                .await
                .unwrap();
        let mask_305 = client_305.system().features_mask().await.unwrap();
        assert_ne!(mask_305[3] & MIOFEAT_PINGPONG_W3_BIT, 0);
        assert_ne!(mask_305[0] & MIOFEAT_MANPZ_W0_BIT, 0);
        assert_ne!(mask_305[2] & MIOFEAT_ADVSTOREDSPECTRA_W2_BIT, 0);
        assert_ne!(mask_305[3] & MIOFEAT_IDREPORTS_W3_BIT, 0);

        // PID 0x0010 with version "DET0-304" (< 305) does NOT set MIOFEAT_PINGPONG
        let mock_304 =
            MockUsbTransport::new(DetectiveUsbVariant::Detective).with_version("DET0-304");
        let client_304 =
            DetectiveXUsb::connect_transport(RejectFeaturesTransport { inner: mock_304 })
                .await
                .unwrap();
        let mask_304 = client_304.system().features_mask().await.unwrap();
        assert_eq!(mask_304[3] & MIOFEAT_PINGPONG_W3_BIT, 0);
    }
}

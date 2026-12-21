//! High-level async [`DigiDart`] client and top-level acquisition, spectrum, window, and ROI APIs.
//!
//! Connecting opens only the underlying transport and sends **zero** firmware commands, so
//! attaching to a unit mid-acquisition will never trigger `0x83/0x87`
//! (`AcquisitionInProgress`) or silently consume a pending [`PowerUpAlert`].

pub mod adc;
pub mod amplifier;
pub mod hv;
pub mod nuclide;
pub mod presets;
pub mod spectra;
pub mod stabilizer;
pub mod system;

pub use adc::{AdcControl, GateMode};
pub use amplifier::{
    AmplifierControl, FineGainRange, OperatingMode, PoleZeroState, SampleThreshold, SampleTrigger,
    StepRange,
};
pub use hv::{HvControl, HvLimits, HvReading, Polarity, ShutdownMode, SmartDetectorInfo};
pub use nuclide::{NuclideReading, NuclideReportControl};
pub use presets::{MdaCoefficients, PresetControl, RoiBounds};
pub use spectra::StoredSpectraControl;
pub use stabilizer::{DetectorMode, PeakAlignment, StabilizerControl};
pub use system::{
    BackdoorResponse, BatteryStatus, DeviceDate, DeviceTime, ModelInfo, MonitorReading, Radix,
    SystemControl,
};

use std::ops::Range;

use tokio::sync::{Mutex, MutexGuard};

#[cfg(feature = "ascii")]
use crate::ascii::AsciiResponse;
use crate::error::{CommandOutcome, DigiDartError, FirmwareWarnings, PowerUpAlert};
use crate::protocol::status::DeviceStatus;
use crate::protocol::{ProtocolClient, opcodes, scaling};
use crate::transport::{DigiDartModel, RawResponse, RetryPolicy, Transport, TransportKind};
#[cfg(feature = "serial")]
use crate::transport::{SerialConfig, SerialTransport};
#[cfg(feature = "usb")]
use crate::transport::{UsbConfig, UsbDeviceInfo, UsbTransport};

/// Bit mask extracting the 31-bit channel count from a raw spectrum word.
pub const SPECTRUM_COUNT_MASK: u32 = 0x7FFF_FFFF;
/// Bit mask extracting the ROI membership flag (bit 31) from a raw spectrum word.
pub const SPECTRUM_ROI_MASK: u32 = 0x8000_0000;

/// Decoded spectrum slice separating 31-bit channel counts from bit-31 ROI flags.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Spectrum {
    /// Per-channel count values (`word & 0x7FFF_FFFF`).
    pub counts: Vec<u32>,
    /// Per-channel ROI flags (`(word & 0x8000_0000) != 0`).
    pub roi_flags: Vec<bool>,
    /// First channel index represented by `counts[0]` and `roi_flags[0]`.
    pub start_channel: u32,
}

/// Local channel window used by CONNECTIONS-32 `SHOW_WINDOW`, `SET_WINDOW`, and 0-arg `CLEAR_ROI`.
///
/// The `digiDART` firmware has no `SET_WINDOW`/`SHOW_WINDOW` opcode, so window state is
/// maintained on the host side when the `ascii` feature is enabled.
#[cfg(feature = "ascii")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ChannelWindow {
    /// Number of channels in the window (`0..=32_768`, with `start + length <= 32_768`).
    pub length: u32,
    /// Starting channel index (`0..=32_767`).
    pub start: u32,
}

/// Async high-level client for ORTEC `digiDART` and `digiDART-LF` MCAs.
///
/// Wraps [`ProtocolClient`] in a [`tokio::sync::Mutex`] so `&DigiDart` is `Send + Sync` and
/// can be shared across concurrent tasks with strict wire request/response serialization.
///
/// Immutable transport metadata ([`Self::transport_kind`] and [`Self::model`]) is cached on
/// construction so those accessors never lock.
#[derive(Debug)]
pub struct DigiDart<T: Transport = Box<dyn Transport>> {
    kind: TransportKind,
    model: DigiDartModel,
    protocol: Mutex<ProtocolClient<T>>,
    #[cfg(feature = "ascii")]
    window: Mutex<Option<ChannelWindow>>,
}

#[cfg(feature = "usb")]
impl DigiDart<Box<dyn Transport>> {
    /// Connects to the first discovered `digiDART` or `digiDART-LF` USB device with default
    /// [`UsbConfig`] and zero firmware traffic.
    ///
    /// # Errors
    /// Returns [`DigiDartError::DeviceNotFound`] if no matching device is connected, or a
    /// transport/protocol error if opening or claiming the interface fails.
    pub async fn connect_usb() -> Result<Self, DigiDartError> {
        let config = UsbConfig::default();
        let transport = UsbTransport::open_first(config).await?;
        let boxed: Box<dyn Transport> = Box::new(transport);
        Ok(Self::from_transport_with_min_gain(boxed, config.min_gain))
    }

    /// Connects to the `digiDART` or `digiDART-LF` USB device matching `serial` with default
    /// [`UsbConfig`] and zero firmware traffic.
    ///
    /// # Errors
    /// Returns [`DigiDartError::DeviceNotFound`] if no matching serial is found, or a
    /// transport/protocol error if opening or claiming the interface fails.
    pub async fn connect_usb_by_serial(serial: &str) -> Result<Self, DigiDartError> {
        let config = UsbConfig::default();
        let transport = UsbTransport::open_by_serial(serial, config).await?;
        let boxed: Box<dyn Transport> = Box::new(transport);
        Ok(Self::from_transport_with_min_gain(boxed, config.min_gain))
    }

    /// Connects to a specific discovered [`UsbDeviceInfo`] using `config` and zero firmware
    /// traffic.
    ///
    /// # Errors
    /// Returns [`DigiDartError::Transport`] or [`DigiDartError::Protocol`] if opening the
    /// device, claiming the interface, or locating bulk endpoints fails.
    pub async fn connect_usb_device(
        info: UsbDeviceInfo,
        config: UsbConfig,
    ) -> Result<Self, DigiDartError> {
        let transport = UsbTransport::open_device(info, config).await?;
        let boxed: Box<dyn Transport> = Box::new(transport);
        Ok(Self::from_transport_with_min_gain(boxed, config.min_gain))
    }

    /// Enumerates connected ORTEC `digiDART` (`PID 0x0005`) and `digiDART-LF` (`PID 0x0021`)
    /// USB devices without opening handles or sending firmware commands.
    ///
    /// # Errors
    /// Returns [`DigiDartError::Transport`] if USB enumeration fails.
    #[cfg(not(target_os = "android"))]
    pub fn list_usb_devices() -> Result<Vec<UsbDeviceInfo>, DigiDartError> {
        UsbTransport::list_devices()
    }

    /// Enumerates connected ORTEC `digiDART` (`PID 0x0005`) and `digiDART-LF` (`PID 0x0021`)
    /// USB devices without opening handles or sending firmware commands.
    ///
    /// On Android, USB bus enumeration is not available via `nusb`; this returns `Ok(Vec::new())`.
    ///
    /// # Errors
    /// Returns [`DigiDartError::Transport`] if USB enumeration fails.
    #[cfg(target_os = "android")]
    pub const fn list_usb_devices() -> Result<Vec<UsbDeviceInfo>, DigiDartError> {
        UsbTransport::list_devices()
    }
}

#[cfg(feature = "serial")]
impl DigiDart<Box<dyn Transport>> {
    /// Connects to a `digiDART` over RS-232 serial using default [`SerialConfig`] (`38400` 8N1)
    /// and zero firmware traffic.
    ///
    /// # Errors
    /// Returns [`DigiDartError::Transport`] if opening or configuring the serial port fails.
    pub async fn connect_serial<Port: AsRef<str>>(port: Port) -> Result<Self, DigiDartError> {
        Self::connect_serial_with_config(port, SerialConfig::default()).await
    }

    /// Connects to a `digiDART` over RS-232 serial using `config` and zero firmware traffic.
    ///
    /// # Errors
    /// Returns [`DigiDartError::Transport`] if opening or configuring the serial port fails.
    pub async fn connect_serial_with_config<Port: AsRef<str>>(
        port: Port,
        config: SerialConfig,
    ) -> Result<Self, DigiDartError> {
        let transport = std::future::ready(SerialTransport::open(port, config)).await?;
        let boxed: Box<dyn Transport> = Box::new(transport);
        Ok(Self::from_transport_with_min_gain(boxed, config.min_gain))
    }
}

impl<T: Transport> DigiDart<T> {
    /// Returns a borrowed handle for ADC conversion gain, discriminators, gate, timers, CRM, and dead time.
    #[must_use]
    pub const fn adc(&self) -> AdcControl<'_, T> {
        AdcControl { digi: self }
    }

    /// Returns a borrowed handle for amplifier, shaping, BLR, PZ, optimizer, PUR, and sample-mode controls.
    #[must_use]
    pub const fn amplifier(&self) -> AmplifierControl<'_, T> {
        AmplifierControl { digi: self }
    }

    #[cfg(feature = "ascii")]
    pub(crate) async fn cached_window(&self) -> Option<ChannelWindow> {
        *self.window.lock().await
    }

    /// Clears spectrum data and counters across the full 32K range (`CLEAR`, opcode `0x0002`).
    ///
    /// Unconditionally invalidates the local `SHOW_SPECTRUM_RAW` block cache even if the
    /// wire exchange returns an error.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors (for example,
    /// `AcquisitionInProgress` if acquiring).
    #[tracing::instrument(skip(self))]
    pub async fn clear(&self) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.lock_protocol().await;
        let res = proto
            .cmd_2u32(
                opcodes::CLEAR,
                0,
                opcodes::SPECTRUM_FULL_RANGE,
                RetryPolicy::WriteOnly,
            )
            .await;
        proto.clear_sample_block_cache();
        drop(proto);
        res
    }

    /// Clears spectrum data, counters, and presets across the full 32K range (`CLEAR_ALL`,
    /// opcode `0x0003`).
    ///
    /// Unconditionally invalidates the local `SHOW_SPECTRUM_RAW` block cache even if the
    /// wire exchange returns an error.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors (for example,
    /// `AcquisitionInProgress` if acquiring).
    #[tracing::instrument(skip(self))]
    pub async fn clear_all(&self) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.lock_protocol().await;
        let res = proto
            .cmd_2u32(
                opcodes::CLEAR_ALL,
                0,
                opcodes::SPECTRUM_FULL_RANGE,
                RetryPolicy::WriteOnly,
            )
            .await;
        proto.clear_sample_block_cache();
        drop(proto);
        res
    }

    /// Clears all ROI flags across the full 32K address space by sending `CLEAR_ROI`
    /// (`0x0007`) with `(0, 32_768)`.
    ///
    /// Unlike CONNECTIONS-32's 0-argument `CLEAR_ROI` (which targets only the local window),
    /// this always clears ROIs across all `0..32_768` channels.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn clear_all_rois(&self) -> Result<CommandOutcome, DigiDartError> {
        self.lock_protocol()
            .await
            .cmd_2u32(
                opcodes::CLEAR_ROI,
                0,
                opcodes::SPECTRUM_FULL_RANGE,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Clears acquisition live/true time counters (`CLEAR_COUNTER`, opcode `0x0004`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn clear_counters(&self) -> Result<CommandOutcome, DigiDartError> {
        self.lock_protocol()
            .await
            .cmd_0(opcodes::CLEAR_COUNTER, RetryPolicy::WriteOnly)
            .await
    }

    /// Clears spectrum channel counts across the full 32K range (`CLEAR_DATA`, opcode `0x0005`).
    ///
    /// Unconditionally invalidates the local `SHOW_SPECTRUM_RAW` block cache even if the
    /// wire exchange returns an error.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn clear_data(&self) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.lock_protocol().await;
        let res = proto
            .cmd_2u32(
                opcodes::CLEAR_DATA,
                0,
                opcodes::SPECTRUM_FULL_RANGE,
                RetryPolicy::WriteOnly,
            )
            .await;
        proto.clear_sample_block_cache();
        drop(proto);
        res
    }

    /// Clears ROI flags across half-open `range` (`[start, end)`), sent on the wire as
    /// `(start, end - start)` via `CLEAR_ROI` (`0x0007`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `range` is empty or exceeds `32_768`, or
    /// transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn clear_roi(&self, range: Range<u32>) -> Result<CommandOutcome, DigiDartError> {
        let (start, length) = validate_non_empty_channel_range("ROI", &range)?;
        self.lock_protocol()
            .await
            .cmd_2u32(opcodes::CLEAR_ROI, start, length, RetryPolicy::WriteOnly)
            .await
    }

    /// Returns a borrowed handle for device identity, monitors, battery, clock, display,
    /// configuration, flash/EEPROM, and maintenance controls.
    #[must_use]
    pub const fn device(&self) -> SystemControl<'_, T> {
        SystemControl { digi: self }
    }

    /// Wraps an already-opened [`Transport`] using the default minimum fine-gain index
    /// ([`scaling::DEFAULT_MIN_GAIN`]). Performs zero firmware traffic.
    #[must_use]
    pub fn from_transport(transport: T) -> Self {
        Self::from_transport_with_min_gain(transport, scaling::DEFAULT_MIN_GAIN)
    }

    /// Wraps an already-opened [`Transport`] with an explicit `min_gain` index for USB
    /// `SET_GAIN_FINE` clamping. Performs zero firmware traffic.
    #[must_use]
    pub fn from_transport_with_min_gain(transport: T, min_gain: u32) -> Self {
        let kind = transport.kind();
        let model = transport.model();
        Self {
            kind,
            model,
            protocol: Mutex::new(ProtocolClient::new(transport, min_gain)),
            #[cfg(feature = "ascii")]
            window: Mutex::new(None),
        }
    }

    /// Returns a borrowed handle for high-voltage bias, shutdown, and SMART-1 detector controls.
    #[must_use]
    pub const fn hv(&self) -> HvControl<'_, T> {
        HvControl { digi: self }
    }

    /// Queries the sum of counts across half-open channel `range` (`SHOW_INTEGRAL`, `0x0079`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `range` is empty or exceeds `32_768`, or
    /// transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn integral(&self, range: Range<u32>) -> Result<u32, DigiDartError> {
        let (start, length) = validate_non_empty_channel_range("integral", &range)?;
        self.lock_protocol()
            .await
            .query_u32_with_2args(opcodes::SHOW_INTEGRAL, start, length)
            .await
    }

    /// Queries whether acquisition is currently active (`SHOW_ACTIVE`, opcode `0x005D`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn is_active(&self) -> Result<bool, DigiDartError> {
        let mask = self
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_ACTIVE)
            .await?;
        Ok(mask != 0)
    }

    /// Returns the non-fatal [`FirmwareWarnings`] reported by the most recent successful
    /// firmware response.
    pub async fn last_warnings(&self) -> FirmwareWarnings {
        self.lock_protocol().await.last_warnings()
    }

    /// Acquires exclusive serialized access to the underlying [`ProtocolClient`].
    pub(crate) async fn lock_protocol(&self) -> MutexGuard<'_, ProtocolClient<T>> {
        self.protocol.lock().await
    }

    /// Returns the hardware model variant without locking.
    #[must_use]
    pub const fn model(&self) -> DigiDartModel {
        self.model
    }

    /// Queries the next region-of-interest bounds (`SHOW_NEXT`, opcode `0x0085`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn next_roi(&self) -> Result<RoiBounds, DigiDartError> {
        let (start, length) = self
            .lock_protocol()
            .await
            .query_2u32(opcodes::SHOW_NEXT)
            .await?;
        Ok(RoiBounds { length, start })
    }

    /// Returns a borrowed handle for nuclide report entries, ROIs, units, descriptions, and sample ID.
    #[must_use]
    pub const fn nuclide_report(&self) -> NuclideReportControl<'_, T> {
        NuclideReportControl { digi: self }
    }

    /// Queries the maximum channel count across half-open `range` (`SHOW_PEAK`, `0x0086`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `range` is empty or exceeds `32_768`, or
    /// transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn peak(&self, range: Range<u32>) -> Result<u32, DigiDartError> {
        let (start, length) = validate_non_empty_channel_range("peak", &range)?;
        self.lock_protocol()
            .await
            .query_u32_with_2args(opcodes::SHOW_PEAK, start, length)
            .await
    }

    /// Queries the peak channel index across half-open `range` (`SHOW_PEAK_CHANNEL`, `0x0087`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `range` is empty or exceeds `32_768`, or
    /// transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn peak_channel(&self, range: Range<u32>) -> Result<u32, DigiDartError> {
        let (start, length) = validate_non_empty_channel_range("peak channel", &range)?;
        self.lock_protocol()
            .await
            .query_u32_with_2args(opcodes::SHOW_PEAK_CHANNEL, start, length)
            .await
    }

    /// Returns a borrowed handle for acquisition, MDA, uncertainty, and USB-only wait presets.
    #[must_use]
    pub const fn presets(&self) -> PresetControl<'_, T> {
        PresetControl { digi: self }
    }

    /// Reads `count` raw 32-bit spectrum words starting at channel `start`.
    ///
    /// Bit 31 (`0x8000_0000`) holds the ROI flag and bits `0..=30` (`0x7FFF_FFFF`) hold counts.
    /// Returns an empty `Vec` without I/O when `count == 0`.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `start >= 32_768`, `start + count`
    /// overflows `u32`, exceeds `32_768` ([`opcodes::SPECTRUM_FULL_RANGE`]), or exceeds
    /// `usize::MAX`; [`DigiDartError::Protocol`] if the transport returns an unexpected word
    /// count; or transport/firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn read_raw_channels(
        &self,
        start: u32,
        count: u32,
    ) -> Result<Vec<u32>, DigiDartError> {
        if count == 0 {
            return Ok(Vec::new());
        }
        validate_channel_span("spectrum", start, count)?;
        let Ok(expected_len) = usize::try_from(count) else {
            return Err(DigiDartError::InvalidParameter(format!(
                "channel count {count} exceeds platform usize::MAX"
            )));
        };
        let words = self
            .lock_protocol()
            .await
            .read_channels(start, count)
            .await?;
        if words.len() != expected_len {
            return Err(DigiDartError::Protocol(format!(
                "unexpected channel count from transport: expected {expected_len}, got {}",
                words.len()
            )));
        }
        Ok(words)
    }

    /// Reads spectrum channels in half-open `range` (`[range.start, range.end)`), splitting
    /// each raw 32-bit word into counts (`word & 0x7FFF_FFFF`) and ROI flags (bit 31).
    ///
    /// An empty range (`range.start == range.end`) returns an empty [`Spectrum`] with zero I/O.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `range.start > range.end` or
    /// `range.end > 32_768` ([`opcodes::SPECTRUM_FULL_RANGE`]), or any error returned by
    /// [`Self::read_raw_channels`].
    #[tracing::instrument(skip(self))]
    pub async fn read_spectrum(&self, range: Range<u32>) -> Result<Spectrum, DigiDartError> {
        if range.start > range.end {
            return Err(DigiDartError::InvalidParameter(format!(
                "spectrum channel range start ({}) must not exceed end ({})",
                range.start, range.end
            )));
        }
        let count = range.end.saturating_sub(range.start);
        if count == 0 {
            return Ok(Spectrum {
                counts: Vec::new(),
                roi_flags: Vec::new(),
                start_channel: range.start,
            });
        }
        let words = self.read_raw_channels(range.start, count).await?;
        let mut counts = Vec::with_capacity(words.len());
        let mut roi_flags = Vec::with_capacity(words.len());
        for word in words {
            counts.push(word & SPECTRUM_COUNT_MASK);
            roi_flags.push((word & SPECTRUM_ROI_MASK) != 0);
        }
        Ok(Spectrum {
            counts,
            roi_flags,
            start_channel: range.start,
        })
    }

    /// Queries the current region-of-interest bounds (`SHOW_ROI`, opcode `0x008C`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn roi(&self) -> Result<RoiBounds, DigiDartError> {
        let (start, length) = self
            .lock_protocol()
            .await
            .query_2u32(opcodes::SHOW_ROI)
            .await?;
        Ok(RoiBounds { length, start })
    }

    /// Sends a CONNECTIONS-32 ASCII command (with optional abbreviations and trailing checksum)
    /// and returns the formatted `$`/labeled response line (if any) and `%aaabbbccc\r` status.
    ///
    /// Syntax (`%129`), checksum/length (`%130`), `MINMAX`/argument-count/unsupported-stub (`%131`),
    /// and firmware execution errors (`macro_code >= 128`) all return `Ok(AsciiResponse)` with
    /// `dollar: None`. Only transport, timeout, cancellation, desync, or malformed-framing errors
    /// return `Err(DigiDartError)`.
    ///
    /// # Errors
    /// Returns [`DigiDartError`] on transport, timeout, desync, or framing failure.
    #[cfg(feature = "ascii")]
    #[tracing::instrument(skip(self))]
    pub async fn send_ascii(&self, cmd: &str) -> Result<AsciiResponse, DigiDartError> {
        crate::ascii::dispatch_ascii(self, cmd).await
    }

    /// Sends a raw binary firmware opcode without converting firmware error codes into `Err`.
    ///
    /// Warnings and sticky power-up alerts (`macro_code = 0 | 1 | 3`) are still recorded.
    ///
    /// # Errors
    /// Returns transport, timeout, or desync errors on I/O failure.
    #[tracing::instrument(skip(self, payload))]
    pub async fn send_raw_opcode(
        &self,
        opcode: u16,
        payload: &[u8],
        expected_rx_len: usize,
        retry: RetryPolicy,
    ) -> Result<RawResponse, DigiDartError> {
        self.lock_protocol()
            .await
            .raw_exchange(opcode, payload, expected_rx_len, retry)
            .await
    }

    #[cfg(feature = "ascii")]
    pub(crate) async fn set_cached_window(&self, win: ChannelWindow) {
        *self.window.lock().await = Some(win);
    }

    /// Writes `value` (`0..=2_147_483_647`) into every channel of half-open `range` (`[start, end)`),
    /// sent on the wire as `(start, end - start, value)` via `SET_DATA` (`0x002B`).
    ///
    /// Unconditionally invalidates the local `SHOW_SPECTRUM_RAW` block cache even if the
    /// wire exchange returns an error.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `range` is empty or exceeds `32_768` or
    /// `value` exceeds `2_147_483_647`, or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_data(
        &self,
        range: Range<u32>,
        value: u32,
    ) -> Result<CommandOutcome, DigiDartError> {
        let (start, length) = validate_non_empty_channel_range("spectrum data", &range)?;
        if !scaling::validate_minmax(10, f64::from(value)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "spectrum channel value {value} out of bounds (expected 0..=2147483647)"
            )));
        }
        let mut proto = self.lock_protocol().await;
        let res = proto
            .cmd_3u32(
                opcodes::SET_DATA,
                start,
                length,
                value,
                RetryPolicy::WriteOnly,
            )
            .await;
        proto.clear_sample_block_cache();
        drop(proto);
        res
    }

    /// Sets ROI flags across half-open `range` (`[start, end)`), sent on the wire as
    /// `(start, end - start)` via `SET_ROI` (`0x0048`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `range` is empty or exceeds `32_768`, or
    /// transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_roi(&self, range: Range<u32>) -> Result<CommandOutcome, DigiDartError> {
        let (start, length) = validate_non_empty_channel_range("ROI", &range)?;
        self.lock_protocol()
            .await
            .cmd_2u32(opcodes::SET_ROI, start, length, RetryPolicy::WriteOnly)
            .await
    }

    /// Validates and updates the local [`ChannelWindow`] (`start < 32_768`,
    /// `start + length <= 32_768`).
    ///
    /// Sends zero firmware traffic, maintaining the CONNECTIONS-32 channel window on the host side.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `start` or `length` falls outside the
    /// 32K address space or overflows `u32`.
    #[cfg(feature = "ascii")]
    #[tracing::instrument(skip(self))]
    pub async fn set_window(&self, start: u32, length: u32) -> Result<(), DigiDartError> {
        validate_window(start, length)?;
        *self.window.lock().await = Some(ChannelWindow { length, start });
        Ok(())
    }

    /// Returns a borrowed handle for gain/zero stabilizers, NaI/Ge detector mode, and peak alignment.
    #[must_use]
    pub const fn stabilizer(&self) -> StabilizerControl<'_, T> {
        StabilizerControl { digi: self }
    }

    /// Starts data acquisition (`START`, opcode `0x00A5`).
    ///
    /// Non-fatal conditions such as HV disabled (`0x20`), amplifier not pole-zeroed (`0x10`),
    /// already started (`5`), or preset exceeded (`6`) are returned in
    /// `Ok(outcome.warnings)`.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn start(&self) -> Result<CommandOutcome, DigiDartError> {
        self.lock_protocol()
            .await
            .cmd_0(opcodes::START, RetryPolicy::WriteOnly)
            .await
    }

    /// Queries live/true times, active state, and hardware status bits (`SHOW_STATUS`,
    /// opcode `0x0093`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn status(&self) -> Result<DeviceStatus, DigiDartError> {
        let words = self
            .lock_protocol()
            .await
            .query_4u32(opcodes::SHOW_STATUS)
            .await?;
        Ok(DeviceStatus::from_words(words))
    }

    /// Stops data acquisition (`STOP`, opcode `0x00A9`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn stop(&self) -> Result<CommandOutcome, DigiDartError> {
        self.lock_protocol()
            .await
            .cmd_0(opcodes::STOP, RetryPolicy::WriteOnly)
            .await
    }

    /// Returns a borrowed handle for stored-spectrum inventory, recall, clearing, and raw block reads.
    #[must_use]
    pub const fn stored_spectra(&self) -> StoredSpectraControl<'_, T> {
        StoredSpectraControl { digi: self }
    }

    /// Takes and clears any latched [`PowerUpAlert`] (`macro_code == 1 | 3`).
    pub async fn take_power_up_alert(&self) -> Option<PowerUpAlert> {
        self.lock_protocol().await.take_power_up_alert()
    }

    /// Returns the underlying physical transport kind without locking.
    #[must_use]
    pub const fn transport_kind(&self) -> TransportKind {
        self.kind
    }

    /// Returns the active local [`ChannelWindow`].
    ///
    /// If [`Self::set_window`] has not been called yet, queries `SHOW_GAIN_CONVERSION`
    /// (`0x0070`) live and returns `ChannelWindow { start: 0, length: conversion_gain }`
    /// without caching it.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors when querying conversion gain.
    #[cfg(feature = "ascii")]
    #[tracing::instrument(skip(self))]
    pub async fn window(&self) -> Result<ChannelWindow, DigiDartError> {
        let cached = *self.window.lock().await;
        if let Some(win) = cached {
            return Ok(win);
        }
        let conv_gain = self
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_GAIN_CONVERSION)
            .await?;
        Ok(ChannelWindow {
            length: conv_gain,
            start: 0,
        })
    }
}

pub(crate) fn require_serial(kind: TransportKind, feature: &str) -> Result<(), DigiDartError> {
    if kind != TransportKind::Serial {
        return Err(DigiDartError::UnsupportedModel(format!(
            "{feature} is only supported on RS-232 serial transports"
        )));
    }
    Ok(())
}

pub(crate) fn require_usb(kind: TransportKind, feature: &str) -> Result<(), DigiDartError> {
    if kind != TransportKind::Usb {
        return Err(DigiDartError::UnsupportedModel(format!(
            "{feature} is only supported on USB transports"
        )));
    }
    Ok(())
}

pub(crate) const fn short_string_len(kind: TransportKind) -> usize {
    match kind {
        TransportKind::Usb => opcodes::STRING_LEN_STD_USB,
        TransportKind::Serial => opcodes::STRING_LEN_SHORT_SERIAL,
    }
}

pub(crate) const fn std_string_len(kind: TransportKind) -> usize {
    match kind {
        TransportKind::Usb => opcodes::STRING_LEN_STD_USB,
        TransportKind::Serial => opcodes::STRING_LEN_STD_SERIAL,
    }
}

pub(crate) fn validate_channel_span(
    label: &str,
    start: u32,
    length: u32,
) -> Result<(), DigiDartError> {
    if start >= opcodes::SPECTRUM_FULL_RANGE {
        return Err(DigiDartError::InvalidParameter(format!(
            "{label} start channel {start} must be less than {}",
            opcodes::SPECTRUM_FULL_RANGE
        )));
    }
    let end = start.checked_add(length).ok_or_else(|| {
        DigiDartError::InvalidParameter(format!(
            "{label} range overflows u32: start={start}, length={length}"
        ))
    })?;
    if end > opcodes::SPECTRUM_FULL_RANGE {
        return Err(DigiDartError::InvalidParameter(format!(
            "{label} range {start}..{end} exceeds maximum channel count {}",
            opcodes::SPECTRUM_FULL_RANGE
        )));
    }
    Ok(())
}

fn validate_non_empty_channel_range(
    label: &str,
    range: &Range<u32>,
) -> Result<(u32, u32), DigiDartError> {
    if range.start >= range.end {
        return Err(DigiDartError::InvalidParameter(format!(
            "{label} channel range must be non-empty (got {}..{})",
            range.start, range.end
        )));
    }
    if range.end > opcodes::SPECTRUM_FULL_RANGE {
        return Err(DigiDartError::InvalidParameter(format!(
            "{label} channel range {}..{} exceeds maximum channel count {}",
            range.start,
            range.end,
            opcodes::SPECTRUM_FULL_RANGE
        )));
    }
    Ok((range.start, range.end.saturating_sub(range.start)))
}

#[cfg(feature = "ascii")]
fn validate_window(start: u32, length: u32) -> Result<(), DigiDartError> {
    validate_channel_span("window", start, length)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::error::{FirmwareError, FirmwareErrorKind};
    use crate::transport::mock::{MockTransport, RecordedExchange, RecordedReadChannels};

    const fn assert_send_sync<T: Send + Sync>() {}

    fn channel_read_at(reads: &[RecordedReadChannels], idx: usize) -> &RecordedReadChannels {
        reads.get(idx).expect("missing recorded channel read")
    }

    #[tokio::test]
    async fn clear_all_returns_firmware_error_when_acquiring() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(131, 135, vec![]);

        let dart = DigiDart::from_transport(mock);
        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xDD; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        let err = dart.clear_all().await.unwrap_err();
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());
        assert_eq!(err, DigiDartError::Firmware(FirmwareError::new(131, 135)));
        if let DigiDartError::Firmware(fw) = err {
            assert_eq!(fw.macro_code, 131);
            assert_eq!(fw.micro_code, 135);
            assert_eq!(fw.kind, FirmwareErrorKind::AcquisitionInProgress);
        }

        // clear() and clear_data() also invalidate sample_block_cache on transport error
        handle.push_exchange_err(DigiDartError::Timeout);
        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xEE; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert_eq!(dart.clear().await, Err(DigiDartError::Timeout));
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        handle.push_exchange_err(DigiDartError::Timeout);
        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xFF; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert_eq!(dart.clear_data().await, Err(DigiDartError::Timeout));
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());
    }

    #[tokio::test]
    async fn clear_variants_send_exact_opcodes_and_full_range() {
        let mock = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let handle = mock.handle();
        for _ in 0_i32..4_i32 {
            handle.push_exchange_raw(0, 0, vec![]);
        }

        let dart = DigiDart::from_transport(mock);
        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xAA; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        dart.clear().await.unwrap();
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xBB; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        dart.clear_all().await.unwrap();
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        dart.clear_counters().await.unwrap();

        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xCC; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        dart.clear_data().await.unwrap();
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        let full_range_payload = vec![0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00];
        let log = handle.recorded_exchanges();
        assert_eq!(log.len(), 4);
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::CLEAR);
        assert_eq!(exchange_at(&log, 0).payload, full_range_payload);
        assert_eq!(exchange_at(&log, 0).retry, RetryPolicy::WriteOnly);
        assert_eq!(exchange_at(&log, 1).opcode, opcodes::CLEAR_ALL);
        assert_eq!(exchange_at(&log, 1).payload, full_range_payload);
        assert_eq!(exchange_at(&log, 1).retry, RetryPolicy::WriteOnly);
        assert_eq!(exchange_at(&log, 2).opcode, opcodes::CLEAR_COUNTER);
        assert_eq!(exchange_at(&log, 2).payload, Vec::<u8>::new());
        assert_eq!(exchange_at(&log, 2).retry, RetryPolicy::WriteOnly);
        assert_eq!(exchange_at(&log, 3).opcode, opcodes::CLEAR_DATA);
        assert_eq!(exchange_at(&log, 3).payload, full_range_payload);
        assert_eq!(exchange_at(&log, 3).retry, RetryPolicy::WriteOnly);
    }

    #[tokio::test]
    async fn concurrent_calls_serialize_cleanly_over_arc() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        for _ in 0_i32..8_i32 {
            handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec());
        }

        let dart = Arc::new(DigiDart::from_transport(mock));
        let mut tasks = Vec::new();
        for _ in 0_i32..8_i32 {
            let client = Arc::clone(&dart);
            tasks.push(tokio::spawn(
                async move { client.is_active().await.unwrap() },
            ));
        }
        for task in tasks {
            assert!(task.await.unwrap());
        }
        assert_eq!(handle.recorded_exchanges().len(), 8);
    }

    #[cfg(feature = "serial")]
    #[tokio::test]
    async fn connect_serial_rejects_empty_port() {
        assert!(matches!(
            DigiDart::connect_serial("").await,
            Err(DigiDartError::Transport(_))
        ));
        assert!(matches!(
            DigiDart::connect_serial_with_config("", SerialConfig::default()).await,
            Err(DigiDartError::Transport(_))
        ));
    }

    #[test]
    fn digidart_is_send_and_sync() {
        assert_send_sync::<DigiDart>();
        assert_send_sync::<DigiDart<MockTransport>>();
    }

    fn exchange_at(log: &[RecordedExchange], idx: usize) -> &RecordedExchange {
        log.get(idx).expect("missing recorded exchange")
    }

    #[tokio::test]
    async fn integral_peak_peak_channel_roi_next_roi_and_set_data() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 12_345_u32.to_be_bytes().to_vec()); // integral
        handle.push_exchange_raw(0, 0, 999_u32.to_be_bytes().to_vec()); // peak
        handle.push_exchange_raw(0, 0, 210_u32.to_be_bytes().to_vec()); // peak_channel
        let roi_payload: Vec<u8> = [100_u32, 50]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        let next_payload: Vec<u8> = [200_u32, 75]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        handle.push_exchange_raw(0, 0, roi_payload); // roi
        handle.push_exchange_raw(0, 0, next_payload); // next_roi
        handle.push_exchange_raw(0, 0, vec![]); // set_data

        let dart = DigiDart::from_transport(mock);

        // Invalid ranges and out-of-range values reject with zero wire traffic
        for bad_range in [
            10..10,
            Range { start: 20, end: 10 },
            0..(opcodes::SPECTRUM_FULL_RANGE + 1),
        ] {
            assert!(matches!(
                dart.integral(bad_range.clone()).await,
                Err(DigiDartError::InvalidParameter(_))
            ));
            assert!(matches!(
                dart.peak(bad_range.clone()).await,
                Err(DigiDartError::InvalidParameter(_))
            ));
            assert!(matches!(
                dart.peak_channel(bad_range.clone()).await,
                Err(DigiDartError::InvalidParameter(_))
            ));
            assert!(matches!(
                dart.set_data(bad_range, 42).await,
                Err(DigiDartError::InvalidParameter(_))
            ));
        }
        assert!(matches!(
            dart.set_data(0..10, SPECTRUM_COUNT_MASK + 1).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert_eq!(handle.recorded_exchanges(), Vec::<RecordedExchange>::new());

        assert_eq!(dart.integral(100..250).await.unwrap(), 12_345);
        assert_eq!(dart.peak(100..250).await.unwrap(), 999);
        assert_eq!(dart.peak_channel(100..250).await.unwrap(), 210);
        assert_eq!(
            dart.roi().await.unwrap(),
            RoiBounds {
                start: 100,
                length: 50,
            }
        );
        assert_eq!(
            dart.next_roi().await.unwrap(),
            RoiBounds {
                start: 200,
                length: 75,
            }
        );

        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xAA; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        dart.set_data(10..30, 77).await.unwrap();
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        let log = handle.recorded_exchanges();
        assert_eq!(log.len(), 6);
        let span_100_150: Vec<u8> = [100_u32, 150]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::SHOW_INTEGRAL);
        assert_eq!(exchange_at(&log, 0).payload, span_100_150);
        assert_eq!(exchange_at(&log, 0).retry, RetryPolicy::Idempotent);
        assert_eq!(exchange_at(&log, 1).opcode, opcodes::SHOW_PEAK);
        assert_eq!(exchange_at(&log, 1).payload, span_100_150);
        assert_eq!(exchange_at(&log, 2).opcode, opcodes::SHOW_PEAK_CHANNEL);
        assert_eq!(exchange_at(&log, 2).payload, span_100_150);
        assert_eq!(exchange_at(&log, 3).opcode, opcodes::SHOW_ROI);
        assert_eq!(exchange_at(&log, 4).opcode, opcodes::SHOW_NEXT);
        assert_eq!(exchange_at(&log, 5).opcode, opcodes::SET_DATA);
        let set_data_payload: Vec<u8> = [10_u32, 20, 77]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        assert_eq!(exchange_at(&log, 5).payload, set_data_payload);
        assert_eq!(exchange_at(&log, 5).retry, RetryPolicy::WriteOnly);
    }

    #[tokio::test]
    async fn power_up_alert_latching_raw_opcode_and_lock_free_metadata() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDartLf);
        let handle = mock.handle();
        handle.push_exchange_raw(1, 0, 0_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(3, 64, vec![0xDE, 0xAD]);
        handle.push_exchange_raw(131, 136, vec![]);

        let dart = DigiDart::from_transport_with_min_gain(mock, 90_000);
        {
            let guard = dart.lock_protocol().await;
            assert_eq!(guard.min_gain(), 90_000);
            // Metadata accessors stay lock-free even while protocol mutex is held
            assert_eq!(dart.transport_kind(), TransportKind::Usb);
            assert_eq!(dart.model(), DigiDartModel::DigiDartLf);
        }

        assert!(!dart.is_active().await.unwrap());
        assert_eq!(
            dart.take_power_up_alert().await,
            Some(PowerUpAlert::SelftestPassed)
        );
        assert_eq!(dart.take_power_up_alert().await, None);

        // send_raw_opcode records warnings/alerts on success codes
        let ok_raw = dart
            .send_raw_opcode(0x0126, &[0, 0, 0, 1], 2, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(ok_raw.payload, vec![0xDE, 0xAD]);
        assert!(dart.last_warnings().await.value_rounded());
        assert_eq!(
            dart.take_power_up_alert().await,
            Some(PowerUpAlert::BatteryDataLost)
        );

        // send_raw_opcode passes through firmware error responses as Ok(RawResponse)
        let err_raw = dart
            .send_raw_opcode(opcodes::START, &[], 0, RetryPolicy::Never)
            .await
            .unwrap();
        assert_eq!(err_raw.macro_code, 131);
        assert_eq!(err_raw.micro_code, 136);
    }

    #[tokio::test]
    async fn read_spectrum_edge_cases_and_validation() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_read_channels(Ok(vec![0x7FFF_FFFF, 0xFFFF_FFFF]));
        handle.push_read_channels(Ok(vec![42])); // short for count = 2

        let dart = DigiDart::from_transport(mock);

        // Empty range makes zero I/O calls
        let empty = dart.read_spectrum(5..5).await.unwrap();
        assert_eq!(
            empty,
            Spectrum {
                counts: Vec::new(),
                roi_flags: Vec::new(),
                start_channel: 5,
            }
        );
        assert_eq!(
            dart.read_raw_channels(0, 0).await.unwrap(),
            Vec::<u32>::new()
        );
        assert_eq!(
            handle.recorded_channel_reads(),
            Vec::<RecordedReadChannels>::new()
        );

        // Inverted, overflowing, and > 32K ranges rejected with zero I/O
        assert!(matches!(
            dart.read_spectrum(Range { start: 10, end: 5 }).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            dart.read_raw_channels(u32::MAX, 1).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            dart.read_raw_channels(0, u32::MAX).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            dart.read_spectrum(0x7FF8..0x8002).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert_eq!(
            handle.recorded_channel_reads(),
            Vec::<RecordedReadChannels>::new()
        );

        // Max 31-bit count with ROI clear and set
        let max_spec = dart.read_spectrum(0..2).await.unwrap();
        assert_eq!(max_spec.counts, vec![0x7FFF_FFFF, 0x7FFF_FFFF]);
        assert_eq!(max_spec.roi_flags, vec![false, true]);

        // Short response from transport maps to Protocol error
        assert!(matches!(
            dart.read_spectrum(0..2).await,
            Err(DigiDartError::Protocol(_))
        ));
    }

    #[tokio::test]
    async fn read_spectrum_latches_alert_and_warning_via_mock_transport() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        let outcome = crate::error::classify_status(3, 0x20).unwrap();
        handle.push_read_channels_with_outcome(Ok((vec![11, 22], Some(outcome))));

        let dart = DigiDart::from_transport(mock);
        let spec = dart.read_spectrum(0..2).await.unwrap();
        assert_eq!(spec.counts, vec![11, 22]);
        assert_eq!(
            dart.take_power_up_alert().await,
            Some(PowerUpAlert::BatteryDataLost)
        );
        assert_eq!(dart.last_warnings().await.raw(), 0x20);
        assert_eq!(dart.take_power_up_alert().await, None);

        // Compressed-only USB read (None outcome) preserves pre-existing last_warnings
        handle.push_read_channels_with_outcome(Ok((vec![33, 44], None)));
        let compressed_spec = dart.read_spectrum(0..2).await.unwrap();
        assert_eq!(compressed_spec.counts, vec![33, 44]);
        assert_eq!(dart.last_warnings().await.raw(), 0x20);
        assert_eq!(dart.take_power_up_alert().await, None);
    }

    #[cfg(feature = "serial")]
    #[tokio::test]
    async fn read_spectrum_latches_alert_and_warning_via_serial_transport() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        use crate::transport::{SerialConfig, SerialTransport};

        let (client_io, mut device_io) = tokio::io::duplex(4096);
        let serial = SerialTransport::from_io(client_io, SerialConfig::default());
        let dart = DigiDart::from_transport(serial);

        let server = tokio::spawn(async move {
            for (chunk_idx, expected_start) in [0_u32, 128_u32].into_iter().enumerate() {
                let mut req = [0_u8; 14];
                device_io.read_exact(&mut req).await.unwrap();
                assert_eq!(req.get(8..10), Some(&[0xBB_u8, 0x00_u8][..]));
                assert_eq!(
                    req.get(10..14),
                    Some(expected_start.to_be_bytes().as_slice())
                );

                let mut resp = Vec::with_capacity(514);
                if chunk_idx == 0 {
                    resp.extend_from_slice(&[3, 0x20]); // BatteryDataLost + hv_disabled warning
                } else {
                    resp.extend_from_slice(&[1, 0x00]); // SelftestPassed must not downgrade
                }
                for offset in 0..128_u32 {
                    resp.extend_from_slice(&(expected_start + offset).to_be_bytes());
                }
                device_io.write_all(&resp).await.unwrap();
            }
        });

        let spec = dart.read_spectrum(0..130).await.unwrap();
        server.await.unwrap();

        assert_eq!(spec.counts.len(), 130);
        assert_eq!(
            dart.take_power_up_alert().await,
            Some(PowerUpAlert::BatteryDataLost)
        );
        assert_eq!(dart.last_warnings().await.raw(), 0x20);
        assert_eq!(dart.take_power_up_alert().await, None);
    }

    #[cfg(feature = "serial")]
    #[tokio::test]
    async fn read_spectrum_multi_chunk_via_serial_transport() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        use crate::transport::{SerialConfig, SerialTransport};

        let (client_io, mut device_io) = tokio::io::duplex(4096);
        let serial = SerialTransport::from_io(client_io, SerialConfig::default());
        let dart = DigiDart::from_transport(serial);

        let server = tokio::spawn(async move {
            for expected_start in [0_u32, 128_u32] {
                let mut req = [0_u8; 14];
                device_io.read_exact(&mut req).await.unwrap();
                assert_eq!(req.get(8..10), Some(&[0xBB_u8, 0x00_u8][..]));
                assert_eq!(
                    req.get(10..14),
                    Some(expected_start.to_be_bytes().as_slice())
                );

                let mut resp = Vec::with_capacity(514);
                resp.push(0);
                resp.push(0);
                for offset in 0..128_u32 {
                    let ch = expected_start + offset;
                    let word = if ch == 0 || ch == 129 {
                        ch | 0x8000_0000
                    } else {
                        ch
                    };
                    resp.extend_from_slice(&word.to_be_bytes());
                }
                device_io.write_all(&resp).await.unwrap();
            }
        });

        let spec = dart.read_spectrum(0..130).await.unwrap();
        server.await.unwrap();

        assert_eq!(spec.start_channel, 0);
        assert_eq!(spec.counts.len(), 130);
        assert_eq!(spec.roi_flags.len(), 130);
        assert_eq!(spec.counts.first().copied(), Some(0));
        assert_eq!(spec.roi_flags.first().copied(), Some(true));
        assert_eq!(spec.counts.get(127).copied(), Some(127));
        assert_eq!(spec.roi_flags.get(127).copied(), Some(false));
        assert_eq!(spec.counts.get(128).copied(), Some(128));
        assert_eq!(spec.roi_flags.get(128).copied(), Some(false));
        assert_eq!(spec.counts.get(129).copied(), Some(129));
        assert_eq!(spec.roi_flags.get(129).copied(), Some(true));
    }

    #[tokio::test]
    async fn read_spectrum_splits_counts_and_roi_bit() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_read_channels(Ok(vec![0x0000_000A, 0x8000_0014]));

        let dart = DigiDart::from_transport(mock);
        let spec = dart.read_spectrum(100..102).await.unwrap();
        assert_eq!(
            spec,
            Spectrum {
                counts: vec![10, 20],
                roi_flags: vec![false, true],
                start_channel: 100,
            }
        );

        let reads = handle.recorded_channel_reads();
        assert_eq!(reads.len(), 1);
        assert_eq!(channel_read_at(&reads, 0).start_channel, 100);
        assert_eq!(channel_read_at(&reads, 0).count, 2);
    }

    #[tokio::test]
    async fn set_and_clear_roi_validates_range_and_sends_opcodes() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        for _ in 0_i32..3_i32 {
            handle.push_exchange_raw(0, 0, vec![]);
        }

        let dart = DigiDart::from_transport(mock);

        // Empty, inverted, and out-of-range ROIs rejected with zero wire traffic
        for bad_range in [
            10..10,
            Range { start: 20, end: 10 },
            opcodes::SPECTRUM_FULL_RANGE..(opcodes::SPECTRUM_FULL_RANGE + 1),
            0..(opcodes::SPECTRUM_FULL_RANGE + 1),
        ] {
            assert!(matches!(
                dart.set_roi(bad_range.clone()).await,
                Err(DigiDartError::InvalidParameter(_))
            ));
            assert!(matches!(
                dart.clear_roi(bad_range).await,
                Err(DigiDartError::InvalidParameter(_))
            ));
        }
        assert_eq!(handle.recorded_exchanges(), Vec::<RecordedExchange>::new());

        // Valid ranges convert half-open [start, end) to wire (start, end - start)
        dart.set_roi(100..350).await.unwrap();
        dart.clear_roi(100..250).await.unwrap();
        dart.clear_all_rois().await.unwrap();

        let log = handle.recorded_exchanges();
        assert_eq!(log.len(), 3);
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::SET_ROI);
        assert_eq!(
            exchange_at(&log, 0).payload,
            vec![0, 0, 0, 0x64, 0, 0, 0, 0xFA]
        );
        assert_eq!(exchange_at(&log, 0).retry, RetryPolicy::WriteOnly);

        assert_eq!(exchange_at(&log, 1).opcode, opcodes::CLEAR_ROI);
        assert_eq!(
            exchange_at(&log, 1).payload,
            vec![0, 0, 0, 100, 0, 0, 0, 150]
        );
        assert_eq!(exchange_at(&log, 1).retry, RetryPolicy::WriteOnly);

        assert_eq!(exchange_at(&log, 2).opcode, opcodes::CLEAR_ROI);
        assert_eq!(
            exchange_at(&log, 2).payload,
            vec![0, 0, 0, 0, 0, 0, 0x80, 0]
        );
        assert_eq!(exchange_at(&log, 2).retry, RetryPolicy::WriteOnly);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn spectrum_and_window_serde_round_trip() {
        let spec = Spectrum {
            counts: vec![1, 2, 3],
            roi_flags: vec![false, true, false],
            start_channel: 64,
        };
        let spec_json = serde_json::to_string(&spec).unwrap();
        assert_eq!(serde_json::from_str::<Spectrum>(&spec_json).unwrap(), spec);

        #[cfg(feature = "ascii")]
        {
            let win = ChannelWindow {
                length: 512,
                start: 128,
            };
            let win_json = serde_json::to_string(&win).unwrap();
            assert_eq!(
                serde_json::from_str::<ChannelWindow>(&win_json).unwrap(),
                win
            );
        }
    }

    #[tokio::test]
    async fn start_surfaces_combined_hv_and_pz_warnings() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 48, vec![]);

        let dart = DigiDart::from_transport(mock);
        assert_eq!(handle.recorded_exchanges(), Vec::<RecordedExchange>::new());
        assert_eq!(
            handle.recorded_channel_reads(),
            Vec::<RecordedReadChannels>::new()
        );

        let outcome = dart.start().await.unwrap();
        assert!(outcome.warnings.hv_disabled());
        assert!(outcome.warnings.not_pole_zeroed());
        assert_eq!(outcome.power_up_alert, None);
        assert_eq!(dart.last_warnings().await, outcome.warnings);

        let log = handle.recorded_exchanges();
        assert_eq!(log.len(), 1);
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::START);
        assert_eq!(exchange_at(&log, 0).payload, Vec::<u8>::new());
        assert_eq!(exchange_at(&log, 0).expected_rx_payload_len, 0);
        assert_eq!(exchange_at(&log, 0).retry, RetryPolicy::WriteOnly);
    }

    #[tokio::test]
    async fn status_decodes_be_words_and_hw_flags() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        let mut payload = Vec::new();
        payload.extend_from_slice(&250_u32.to_be_bytes());
        payload.extend_from_slice(&300_u32.to_be_bytes());
        payload.extend_from_slice(&1_u32.to_be_bytes());
        payload.extend_from_slice(&((1_u32 << 1_u32) | (1_u32 << 2_u32)).to_be_bytes());
        handle.push_exchange_raw(0, 0, payload);

        let dart = DigiDart::from_transport(mock);
        let status = dart.status().await.unwrap();
        assert_eq!(status.live_ticks, 250);
        assert_eq!(status.true_ticks, 300);
        assert!(status.is_active());
        assert!(status.hv_enabled());
        assert!(!status.hv_overload());

        let log = handle.recorded_exchanges();
        assert_eq!(log.len(), 1);
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::SHOW_STATUS);
        assert_eq!(exchange_at(&log, 0).expected_rx_payload_len, 16);
        assert_eq!(exchange_at(&log, 0).retry, RetryPolicy::Idempotent);
    }

    #[tokio::test]
    async fn stop_and_is_active_wire_opcodes() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 5, vec![]);
        handle.push_exchange_raw(0, 0, 0_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec());

        let dart = DigiDart::from_transport(mock);
        let stopped = dart.stop().await.unwrap();
        assert!(stopped.warnings.already_started_or_stopped());
        assert!(!dart.is_active().await.unwrap());
        assert!(dart.is_active().await.unwrap());

        let log = handle.recorded_exchanges();
        assert_eq!(log.len(), 3);
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::STOP);
        assert_eq!(exchange_at(&log, 0).payload, Vec::<u8>::new());
        assert_eq!(exchange_at(&log, 0).retry, RetryPolicy::WriteOnly);
        assert_eq!(exchange_at(&log, 1).opcode, opcodes::SHOW_ACTIVE);
        assert_eq!(exchange_at(&log, 1).expected_rx_payload_len, 4);
        assert_eq!(exchange_at(&log, 1).retry, RetryPolicy::Idempotent);
        assert_eq!(exchange_at(&log, 2).opcode, opcodes::SHOW_ACTIVE);
    }

    #[cfg(feature = "usb")]
    #[test]
    fn usb_connect_signatures_are_accessible() {
        assert_eq!(size_of_val(&DigiDart::list_usb_devices), 0);
        assert_eq!(size_of_val(&DigiDart::connect_usb), 0);
        assert_eq!(size_of_val(&DigiDart::connect_usb_by_serial), 0);
        assert_eq!(size_of_val(&DigiDart::connect_usb_device), 0);
    }

    #[cfg(feature = "ascii")]
    #[tokio::test]
    async fn window_queries_conv_gain_until_set_and_validates_bounds() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 4_096_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, 8_192_u32.to_be_bytes().to_vec());

        let dart = DigiDart::from_transport(mock);
        assert_eq!(
            dart.window().await.unwrap(),
            ChannelWindow {
                length: 4_096,
                start: 0,
            }
        );
        assert_eq!(
            dart.window().await.unwrap(),
            ChannelWindow {
                length: 8_192,
                start: 0,
            }
        );
        let log = handle.recorded_exchanges();
        assert_eq!(log.len(), 2);
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::SHOW_GAIN_CONVERSION);

        // Bounds errors reject before updating window
        for (start, length) in [
            (opcodes::SPECTRUM_FULL_RANGE, 0),
            (32_000, 1_000),
            (u32::MAX, 1),
        ] {
            assert!(matches!(
                dart.set_window(start, length).await,
                Err(DigiDartError::InvalidParameter(_))
            ));
        }

        // Valid window is stored locally with zero firmware traffic
        dart.set_window(256, 1_024).await.unwrap();
        assert_eq!(
            dart.window().await.unwrap(),
            ChannelWindow {
                length: 1_024,
                start: 256,
            }
        );
        dart.set_window(0, opcodes::SPECTRUM_FULL_RANGE)
            .await
            .unwrap();
        assert_eq!(
            dart.window().await.unwrap(),
            ChannelWindow {
                length: opcodes::SPECTRUM_FULL_RANGE,
                start: 0,
            }
        );
        assert_eq!(handle.recorded_exchanges().len(), 2);
    }
}

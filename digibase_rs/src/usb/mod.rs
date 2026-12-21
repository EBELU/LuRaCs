//! Async USB client (`DigiBaseUsb`), domain control handles, 80-byte state codec,
//! FPGA bitstream loader, and data readout modules for ORTEC `digiBASE` (`PID 0x000F`)
//! and `digiBASE-RH` (`PID 0x001F`).

#[cfg(feature = "ascii")]
pub mod ascii;
pub mod controls;
pub mod data;
pub mod fpga;
pub mod state;

use std::fmt;

use tokio::sync::Mutex;
use tracing::debug;

use crate::error::{DigiBaseError, Result};
#[cfg(feature = "usb")]
use crate::transport::{DEFAULT_USB_TIMEOUT, NusbTransport, UsbDeviceInfo};
use crate::transport::{DigiBaseUsbVariant, UsbTransport};
use crate::types::{AcquisitionMode, DeviceInfo, RoiMask};

pub use controls::{
    UsbAcquisition, UsbAmp, UsbAuxIo, UsbFpga, UsbHv, UsbInsight, UsbPresets, UsbPur, UsbRois,
    UsbStabilizer, UsbState,
};
pub use fpga::{FpgaBitstream, FpgaSource, SeuStatus};
pub use state::HardwareState;

use self::data::USB_PHA_CHANNELS;
use self::state::{
    CTRL_PHA, CTRL_RESET_SHAPING, CTRL2_CLEAR_COUNTERS, CTRL2_HIST_OVERFLOWS, CTRL2_INIT_STROBE,
    FINE_GAIN_STROBE, OFFSET_STROBE, ULD_STROBE, clear_data_memory, read_hardware_state,
    reconcile_stopped_control, write_hardware_state,
};

pub(crate) struct UsbInner<T: UsbTransport> {
    pub(crate) allow_pur: bool,
    pub(crate) cached_state: Option<HardwareState>,
    pub(crate) fpga_configured: Option<bool>,
    pub(crate) histogram_overflows: bool,
    pub(crate) mode: AcquisitionMode,
    #[cfg(feature = "ascii")]
    pub(crate) roi_cursor: usize,
    pub(crate) rois: RoiMask,
    pub(crate) transport: T,
    #[cfg(feature = "ascii")]
    pub(crate) window_len: u16,
    #[cfg(feature = "ascii")]
    pub(crate) window_start: u16,
}

impl<T: UsbTransport> UsbInner<T> {
    pub(crate) async fn attach_configured(
        &mut self,
        variant: DigiBaseUsbVariant,
        serial: Option<&str>,
    ) -> Result<()> {
        debug!(
            ?variant,
            ?serial,
            "USB digiBASE already configured; attaching non-destructively"
        );
        self.fpga_configured = Some(true);
        let state = read_hardware_state(&mut self.transport).await?;
        self.sync_metadata_from_state(&state);
        self.cached_state = Some(state);
        Ok(())
    }

    pub(crate) async fn ensure_configured(&mut self) -> Result<()> {
        match self.fpga_configured {
            Some(true) => Ok(()),
            Some(false) => Err(DigiBaseError::FpgaNotConfigured),
            None => {
                let configured = fpga::is_fpga_configured(&mut self.transport).await?;
                self.fpga_configured = Some(configured);
                if configured {
                    Ok(())
                } else {
                    Err(DigiBaseError::FpgaNotConfigured)
                }
            }
        }
    }

    pub(crate) async fn initialize_unconfigured(
        &mut self,
        variant: DigiBaseUsbVariant,
        serial: Option<&str>,
        fpga: Option<&FpgaSource>,
    ) -> Result<()> {
        let Some(source) = fpga else {
            debug!(
                ?variant,
                ?serial,
                "USB digiBASE unconfigured and no FPGA source supplied"
            );
            self.fpga_configured = Some(false);
            return Ok(());
        };
        debug!(
            ?variant,
            ?serial,
            "USB digiBASE unconfigured; loading FPGA bitstream"
        );
        let bitstream = source.resolve_for_variant(variant)?;
        self.load_and_initialize_fpga(&bitstream).await
    }

    pub(crate) async fn load_and_initialize_fpga(
        &mut self,
        bitstream: &FpgaBitstream,
    ) -> Result<()> {
        self.fpga_configured = Some(false);
        self.cached_state = None;

        fpga::load_fpga_bitstream(&mut self.transport, bitstream).await?;

        let mut state = HardwareState::default_safe();
        state.control |= CTRL_RESET_SHAPING;
        state.control2 |= CTRL2_INIT_STROBE | CTRL2_CLEAR_COUNTERS;
        state.fine_gain_set |= FINE_GAIN_STROBE;
        state.offset_set |= OFFSET_STROBE;
        state.uld |= ULD_STROBE;
        write_hardware_state(&mut self.transport, &mut state).await?;

        state.control &= !CTRL_RESET_SHAPING;
        state.control2 &= !(CTRL2_INIT_STROBE | CTRL2_CLEAR_COUNTERS);
        state.live_time = 0;
        state.real_time = 0;
        write_hardware_state(&mut self.transport, &mut state).await?;

        clear_data_memory(&mut self.transport, &mut state).await?;

        self.fpga_configured = Some(true);
        self.mode = AcquisitionMode::Pha;
        self.histogram_overflows = (state.control2 & CTRL2_HIST_OVERFLOWS) != 0;
        self.cached_state = Some(state);
        Ok(())
    }

    pub(crate) fn new(transport: T) -> Self {
        Self {
            allow_pur: false,
            cached_state: None,
            fpga_configured: None,
            histogram_overflows: false,
            mode: AcquisitionMode::Pha,
            #[cfg(feature = "ascii")]
            roi_cursor: 0,
            rois: RoiMask::new(usize::from(USB_PHA_CHANNELS)),
            transport,
            #[cfg(feature = "ascii")]
            window_len: USB_PHA_CHANNELS,
            #[cfg(feature = "ascii")]
            window_start: 0,
        }
    }

    pub(crate) async fn refresh_state(&mut self) -> Result<HardwareState> {
        self.ensure_configured().await?;
        let state = read_hardware_state(&mut self.transport).await?;
        self.sync_metadata_from_state(&state);
        self.cached_state = Some(state);
        Ok(state)
    }

    pub(crate) async fn rmw_state<F, R>(&mut self, func: F) -> Result<R>
    where
        F: FnOnce(&mut HardwareState) -> Result<R>,
    {
        self.ensure_configured().await?;
        let mut state = read_hardware_state(&mut self.transport).await?;
        reconcile_stopped_control(&mut state);
        let outcome = func(&mut state)?;
        write_hardware_state(&mut self.transport, &mut state).await?;
        self.sync_metadata_from_state(&state);
        self.cached_state = Some(state);
        Ok(outcome)
    }

    pub(crate) async fn rmw_state_with_shaping_pulse<F, R>(&mut self, func: F) -> Result<R>
    where
        F: FnOnce(&mut HardwareState) -> Result<R>,
    {
        self.ensure_configured().await?;
        let mut state = read_hardware_state(&mut self.transport).await?;
        reconcile_stopped_control(&mut state);
        let outcome = func(&mut state)?;
        state.control |= CTRL_RESET_SHAPING;
        write_hardware_state(&mut self.transport, &mut state).await?;
        state.control &= !CTRL_RESET_SHAPING;
        write_hardware_state(&mut self.transport, &mut state).await?;
        self.sync_metadata_from_state(&state);
        self.cached_state = Some(state);
        Ok(outcome)
    }

    pub(crate) fn sync_metadata_from_state(&mut self, state: &HardwareState) {
        self.histogram_overflows = (state.control2 & CTRL2_HIST_OVERFLOWS) != 0;
        if self.mode != AcquisitionMode::Sample {
            self.mode = if (state.control & CTRL_PHA) != 0 {
                AcquisitionMode::Pha
            } else {
                AcquisitionMode::List
            };
        }
    }
}

/// Async client for ORTEC USB `digiBASE` (`VID 0x0A2D / PID 0x000F`) and `digiBASE-RH`
/// (`VID 0x0A2D / PID 0x001F`) multichannel analyzers.
///
/// All USB exchanges are serialized per device through an internal async [`tokio::sync::Mutex`],
/// making `DigiBaseUsb<T>` both `Send` and `Sync` so it can be shared safely via `Arc`.
///
/// Every typed setter executes an atomic read-modify-write (`0x01` -> mutate -> `0x00`) under
/// the device mutex so autonomous hardware transitions (live/real counters, `HVActual`,
/// stabilizer drift, and preset-expiry stops) are never clobbered.
pub struct DigiBaseUsb<T: UsbTransport = Box<dyn UsbTransport>> {
    pub(crate) inner: Mutex<UsbInner<T>>,
    serial: Option<String>,
    variant: DigiBaseUsbVariant,
}

impl<T: UsbTransport> fmt::Debug for DigiBaseUsb<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DigiBaseUsb")
            .field("variant", &self.variant)
            .field("serial", &self.serial)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "usb")]
impl DigiBaseUsb<NusbTransport> {
    /// Connects to the first discovered USB `digiBASE` or `digiBASE-RH` device.
    ///
    /// - If the device's volatile FPGA SRAM is **already configured**, attaches non-destructively
    ///   (skips `.rbf` upload even when `fpga` is `Some`, preserving live HV and acquisition state).
    /// - If **unconfigured** and `fpga` is `Some`, loads the matching `.rbf` bitstream, pushes a
    ///   safe initial state (HV off, stopped), and clears data memory.
    /// - If **unconfigured** and `fpga` is `None`, succeeds and returns an unconfigured handle;
    ///   subsequent MCA commands fail fast with [`DigiBaseError::FpgaNotConfigured`] until
    ///   [`UsbFpga::load`] or [`UsbFpga::ensure_configured`] is called.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceNotFound`], [`DigiBaseError::Usb`], [`DigiBaseError::FpgaLoadFailed`],
    /// [`DigiBaseError::Io`], or protocol/transport errors.
    pub async fn connect_first(fpga: Option<&FpgaSource>) -> Result<Self> {
        let transport = NusbTransport::open_first(DEFAULT_USB_TIMEOUT).await?;
        Self::connect_transport(transport, fpga).await
    }

    /// Connects to the USB `digiBASE` or `digiBASE-RH` device with matching `serial`.
    ///
    /// Follows the same non-destructive attach / cold-boot FPGA lifecycle as
    /// [`Self::connect_first`].
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceNotFound`], [`DigiBaseError::Usb`], [`DigiBaseError::FpgaLoadFailed`],
    /// [`DigiBaseError::Io`], or protocol/transport errors.
    pub async fn connect_serial(serial: &str, fpga: Option<&FpgaSource>) -> Result<Self> {
        let transport = NusbTransport::open_serial(serial, DEFAULT_USB_TIMEOUT).await?;
        Self::connect_transport(transport, fpga).await
    }

    /// Enumerates connected ORTEC `digiBASE` (`PID 0x000F`) and `digiBASE-RH` (`PID 0x001F`)
    /// USB devices without opening handles or performing firmware traffic.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::Usb`] if OS USB enumeration fails.
    pub fn list_devices() -> Result<Vec<UsbDeviceInfo>> {
        NusbTransport::list_devices()
    }
}

impl<T: UsbTransport> DigiBaseUsb<T> {
    /// Returns the acquisition lifecycle, spectrum readout, and list-mode handle.
    #[must_use]
    pub const fn acquisition(&self) -> UsbAcquisition<'_, T> {
        UsbAcquisition::new(self)
    }

    /// Returns the amplifier, fine-gain, discriminator, shaping, and zero-offset handle.
    #[must_use]
    pub const fn amp(&self) -> UsbAmp<'_, T> {
        UsbAmp::new(self)
    }

    /// Returns the auxiliary digital I/O and gate control handle.
    #[must_use]
    pub const fn aux_io(&self) -> UsbAuxIo<'_, T> {
        UsbAuxIo::new(self)
    }

    /// Runs the standard `digiBASE` / `digiBASE-RH` connection lifecycle over any [`UsbTransport`].
    ///
    /// 1. Queries `IsFPGAConfigured` (`0x06`).
    /// 2. If already configured (`true`), attaches non-destructively (even if `fpga` is `Some`),
    ///    syncs cached state via `GetHardwareState` (`0x01`), and derives the active acquisition mode.
    /// 3. If unconfigured (`false`) and `fpga` is `Some(source)`, resolves the variant `.rbf`,
    ///    loads the FPGA bitstream, pushes safe cold-boot defaults (HV off, stopped) with shaping
    ///    and init strobes, and clears spectrum memory.
    /// 4. If unconfigured (`false`) and `fpga` is `None`, succeeds returning an unconfigured handle
    ///    whose MCA operations fail fast with [`DigiBaseError::FpgaNotConfigured`].
    ///
    /// # Errors
    /// Returns transport, protocol, [`DigiBaseError::Io`], or [`DigiBaseError::FpgaLoadFailed`] errors.
    pub async fn connect_transport(mut transport: T, fpga: Option<&FpgaSource>) -> Result<Self> {
        let variant = transport.variant();
        let serial = transport.serial_number().map(ToOwned::to_owned);
        let configured = fpga::is_fpga_configured(&mut transport).await?;
        let mut inner = UsbInner::new(transport);

        if configured {
            inner.attach_configured(variant, serial.as_deref()).await?;
        } else {
            inner
                .initialize_unconfigured(variant, serial.as_deref(), fpga)
                .await?;
        }

        Ok(Self {
            inner: Mutex::new(inner),
            serial,
            variant,
        })
    }

    /// Queries identification metadata for this device (`model`, `serial`, and `firmware_version`).
    ///
    /// On Standard `digiBASE`, reports `"DBAS-001"`. On `digiBASE-RH`, queries opcode `0x12`
    /// when the FPGA is configured and formats versions `< 1000` as `"DBAS-XXX"` (matching
    /// the ORTEC `SHOW_VERSION` format), or returns `firmware_version: None` while unconfigured.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors when querying RH version.
    pub async fn device_info(&self) -> Result<DeviceInfo> {
        let mut inner = self.inner.lock().await;
        let firmware_version = match self.variant {
            DigiBaseUsbVariant::Standard => Some("DBAS-001".to_owned()),
            DigiBaseUsbVariant::RadiationHardened => {
                let configured = if let Some(configured) = inner.fpga_configured {
                    configured
                } else {
                    let configured = fpga::is_fpga_configured(&mut inner.transport).await?;
                    inner.fpga_configured = Some(configured);
                    configured
                };
                if configured {
                    match fpga::query_rh_version(&mut inner.transport).await? {
                        Some(ver) if ver < 1000 => Some(format!("DBAS-{ver:03}")),
                        Some(_) | None => Some("DBAS-001".to_owned()),
                    }
                } else {
                    None
                }
            }
        };

        Ok(DeviceInfo {
            model: self.variant.model_name().to_owned(),
            serial: self.serial.clone(),
            firmware_version,
            mac_address: None,
        })
    }

    /// Returns the FPGA configuration, reset, version, and SEU control handle.
    #[must_use]
    pub const fn fpga(&self) -> UsbFpga<'_, T> {
        UsbFpga::new(self)
    }

    /// Wraps an existing [`UsbTransport`] without issuing any immediate USB I/O.
    ///
    /// `variant` must match `transport.variant()` (enforced with a `debug_assert_eq!`; in release
    /// builds `transport.variant()` is treated as authoritative so [`Self::variant`] and
    /// [`Self::device_info`] can never diverge from the transport's wire framing).
    /// FPGA configuration state is queried lazily on the first MCA or state command, preserving
    /// non-destructive attachment semantics for custom or mock transports.
    #[must_use]
    pub fn from_transport(transport: T, variant: DigiBaseUsbVariant) -> Self {
        let transport_variant = transport.variant();
        debug_assert_eq!(
            variant, transport_variant,
            "DigiBaseUsb::from_transport variant must match transport.variant()"
        );
        let serial = transport.serial_number().map(ToOwned::to_owned);
        Self {
            inner: Mutex::new(UsbInner::new(transport)),
            serial,
            variant: transport_variant,
        }
    }

    /// Returns the high-voltage supply control and telemetry handle.
    #[must_use]
    pub const fn hv(&self) -> UsbHv<'_, T> {
        UsbHv::new(self)
    }

    /// Returns the `InSight` digital oscilloscope control and waveform readout handle.
    #[must_use]
    pub const fn insight(&self) -> UsbInsight<'_, T> {
        UsbInsight::new(self)
    }

    /// Converts this client into a type-erased [`DigiBaseUsb<Box<dyn UsbTransport>>`].
    #[must_use]
    pub fn into_boxed(self) -> DigiBaseUsb<Box<dyn UsbTransport>>
    where
        T: 'static,
    {
        let inner = self.inner.into_inner();
        DigiBaseUsb {
            inner: Mutex::new(UsbInner {
                allow_pur: inner.allow_pur,
                cached_state: inner.cached_state,
                fpga_configured: inner.fpga_configured,
                histogram_overflows: inner.histogram_overflows,
                mode: inner.mode,
                #[cfg(feature = "ascii")]
                roi_cursor: inner.roi_cursor,
                rois: inner.rois,
                transport: Box::new(inner.transport),
                #[cfg(feature = "ascii")]
                window_len: inner.window_len,
                #[cfg(feature = "ascii")]
                window_start: inner.window_start,
            }),
            serial: self.serial,
            variant: self.variant,
        }
    }

    /// Returns the live-time and real-time preset control handle.
    #[must_use]
    pub const fn presets(&self) -> UsbPresets<'_, T> {
        UsbPresets::new(self)
    }

    /// Returns the pile-up rejection (PUR) control handle.
    #[must_use]
    pub const fn pur(&self) -> UsbPur<'_, T> {
        UsbPur::new(self)
    }

    /// Returns the host-side 1024-channel Region-of-Interest (ROI) mask handle.
    #[must_use]
    pub const fn rois(&self) -> UsbRois<'_, T> {
        UsbRois::new(self)
    }

    /// Returns the USB serial number reported during connection, if available.
    #[must_use]
    pub fn serial_number(&self) -> Option<&str> {
        self.serial.as_deref()
    }

    /// Returns the hardware gain and zero stabilizer control handle.
    #[must_use]
    pub const fn stabilizer(&self) -> UsbStabilizer<'_, T> {
        UsbStabilizer::new(self)
    }

    /// Returns the raw 80-byte [`HardwareState`] inspection and atomic batch-update handle.
    #[must_use]
    pub const fn state(&self) -> UsbState<'_, T> {
        UsbState::new(self)
    }

    /// Returns the hardware variant (`Standard` or `RadiationHardened`).
    #[must_use]
    pub const fn variant(&self) -> DigiBaseUsbVariant {
        self.variant
    }
}

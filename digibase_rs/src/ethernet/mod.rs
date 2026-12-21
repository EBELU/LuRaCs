//! Async Ethernet `digiBASE-E` client (`DigiBaseE`), domain control handles, `MMCmd` wire
//! protocol, hardware register map, and bulk data readout modules.

#[cfg(feature = "ascii")]
pub mod ascii;
pub mod controls;
pub mod data;
pub mod protocol;
pub mod registers;

use std::fmt;
#[cfg(feature = "ethernet")]
use std::time::Duration;

use tokio::sync::Mutex;

#[cfg(feature = "ethernet")]
use crate::error::{DigiBaseError, Result};
use crate::transport::EthernetTransport;
#[cfg(feature = "ethernet")]
use crate::transport::{DiscoveredDevice, EthernetConfig, TcpEthernetTransport, discover_udp};

pub use controls::{
    EthernetAcquisition, EthernetAmp, EthernetDio, EthernetFlash, EthernetGate, EthernetHv,
    EthernetInsight, EthernetListMode, EthernetListStream, EthernetPresets, EthernetRegisters,
    EthernetRois, EthernetShaping, EthernetStabilizer, EthernetTelemetry,
};
pub use data::{ETHERNET_INSIGHT_SAMPLES, ListStream, MAX_LIST_CHUNK_WORDS, MAX_VIEW_CHANNELS};
pub use protocol::{
    EthernetDeviceInfo, EthernetRawStatus, MMCMD_HEADER_LEN, decode_mm_cmd_header,
    encode_mm_cmd_header,
};
pub use registers::{EthernetGateMode, EthernetInsightRoiSample, EthernetInsightTrigger};

pub(crate) struct EthernetInner<T: EthernetTransport> {
    pub(crate) gate_mode: Option<EthernetGateMode>,
    pub(crate) hv_target_dac: Option<u16>,
    pub(crate) hv_target_volts: Option<f64>,
    #[cfg(feature = "ascii")]
    pub(crate) roi_cursor: usize,
    pub(crate) test_mode_active: bool,
    pub(crate) transport: T,
    pub(crate) view: u8,
    #[cfg(feature = "ascii")]
    pub(crate) window_len: Option<u16>,
    #[cfg(feature = "ascii")]
    pub(crate) window_start: u16,
}

impl<T: EthernetTransport> EthernetInner<T> {
    pub(crate) const fn new(transport: T) -> Self {
        Self {
            gate_mode: None,
            hv_target_dac: None,
            hv_target_volts: None,
            #[cfg(feature = "ascii")]
            roi_cursor: 0,
            test_mode_active: false,
            transport,
            view: 0,
            #[cfg(feature = "ascii")]
            window_len: None,
            #[cfg(feature = "ascii")]
            window_start: 0,
        }
    }
}

/// Async client for ORTEC Ethernet `digiBASE-E` multichannel analyzers.
///
/// All TCP `MMCmd` exchanges are serialized per device through an internal async
/// [`tokio::sync::Mutex`], making `DigiBaseE<T>` both `Send` and `Sync` so it can be shared
/// safely via `Arc`.
///
/// Connecting attaches **non-destructively** (sending zero reset commands on connect), leaving
/// live high voltage and any active acquisition undisturbed.
pub struct DigiBaseE<T: EthernetTransport = Box<dyn EthernetTransport>> {
    pub(crate) inner: Mutex<EthernetInner<T>>,
    peer: String,
}

impl<T: EthernetTransport> fmt::Debug for DigiBaseE<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DigiBaseE")
            .field("peer", &self.peer)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "ethernet")]
impl DigiBaseE<TcpEthernetTransport> {
    /// Resolves `addr` and opens a TCP connection to a `digiBASE-E` unit non-destructively
    /// (without resetting HV or interrupting an active acquisition).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceNotFound`] if `addr` resolves to no socket addresses,
    /// [`DigiBaseError::Timeout`] if the connect deadline expires, or [`DigiBaseError::Io`] on socket failure.
    pub async fn connect<A: tokio::net::ToSocketAddrs>(
        addr: A,
        config: EthernetConfig,
    ) -> Result<Self> {
        let mut addrs = tokio::net::lookup_host(addr).await?;
        let target = addrs.next().ok_or_else(|| {
            DigiBaseError::DeviceNotFound("no socket addresses resolved".to_owned())
        })?;
        let transport = TcpEthernetTransport::connect(target, config).await?;
        Ok(Self::from_transport(transport))
    }

    /// Broadcasts a UDP discovery probe (`"DIGIBASE\0"`) on port `25122` and returns all unique
    /// `digiBASE-E` units responding within `timeout`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::Io`] if binding or broadcasting on UDP fails.
    pub async fn discover(timeout: Duration) -> Result<Vec<DiscoveredDevice>> {
        discover_udp(timeout).await
    }
}

impl<T: EthernetTransport> DigiBaseE<T> {
    /// Returns the acquisition lifecycle, mode, view, clearing, and PHA spectrum readout handle.
    #[must_use]
    pub const fn acquisition(&self) -> EthernetAcquisition<'_, T> {
        EthernetAcquisition::new(self)
    }

    /// Returns the amplifier conversion-gain, fine-gain, zero-offset, and discriminator handle.
    #[must_use]
    pub const fn amp(&self) -> EthernetAmp<'_, T> {
        EthernetAmp::new(self)
    }

    /// Returns the digital input/output pin control handle.
    #[must_use]
    pub const fn dio(&self) -> EthernetDio<'_, T> {
        EthernetDio::new(self)
    }

    /// Returns the persistent flash parameter, app-data reset, and FPGA recovery handle.
    #[must_use]
    pub const fn flash(&self) -> EthernetFlash<'_, T> {
        EthernetFlash::new(self)
    }

    /// Wraps an existing [`EthernetTransport`] non-destructively without sending any immediate
    /// commands.
    #[must_use]
    pub fn from_transport(transport: T) -> Self {
        let peer = transport.peer_description();
        Self {
            inner: Mutex::new(EthernetInner::new(transport)),
            peer,
        }
    }

    /// Returns the hardware gate and synchronization mode handle.
    #[must_use]
    pub const fn gate(&self) -> EthernetGate<'_, T> {
        EthernetGate::new(self)
    }

    /// Returns the high-voltage supply control and readback handle.
    #[must_use]
    pub const fn hv(&self) -> EthernetHv<'_, T> {
        EthernetHv::new(self)
    }

    /// Returns the `InSight` oscilloscope trigger, ROI marker, arm, and waveform readout handle.
    #[must_use]
    pub const fn insight(&self) -> EthernetInsight<'_, T> {
        EthernetInsight::new(self)
    }

    /// Converts this client into a type-erased [`DigiBaseE<Box<dyn EthernetTransport>>`].
    #[must_use]
    pub fn into_boxed(self) -> DigiBaseE<Box<dyn EthernetTransport>>
    where
        T: 'static,
    {
        let inner = self.inner.into_inner();
        DigiBaseE {
            inner: Mutex::new(EthernetInner {
                gate_mode: inner.gate_mode,
                hv_target_dac: inner.hv_target_dac,
                hv_target_volts: inner.hv_target_volts,
                #[cfg(feature = "ascii")]
                roi_cursor: inner.roi_cursor,
                test_mode_active: inner.test_mode_active,
                transport: Box::new(inner.transport),
                view: inner.view,
                #[cfg(feature = "ascii")]
                window_len: inner.window_len,
                #[cfg(feature = "ascii")]
                window_start: inner.window_start,
            }),
            peer: self.peer,
        }
    }

    /// Returns the List Mode FIFO occupancy, chunked batch drain, and FIFO clear handle.
    #[must_use]
    pub const fn list_mode(&self) -> EthernetListMode<'_, T> {
        EthernetListMode::new(self)
    }

    /// Returns a human-readable peer description (for example, `"192.168.1.50:41598"`).
    #[must_use]
    pub fn peer_description(&self) -> &str {
        &self.peer
    }

    /// Returns the live-time, real-time, ROI integral, ROI peak, and overflow preset handle.
    #[must_use]
    pub const fn presets(&self) -> EthernetPresets<'_, T> {
        EthernetPresets::new(self)
    }

    /// Returns the low-level raw FPGA register and `MMCmd` escape-hatch handle.
    ///
    /// # Warning
    /// Directly reading/writing registers or raw `MMCmd` frames bypasses typed parameter
    /// validation, busy checks, and strobe sequencing. Prefer the typed domain handles unless
    /// performing hardware diagnostics.
    #[must_use]
    pub const fn registers(&self) -> EthernetRegisters<'_, T> {
        EthernetRegisters::new(self)
    }

    /// Returns the hardware spectrum-RAM Region-of-Interest (ROI) handle.
    #[must_use]
    pub const fn rois(&self) -> EthernetRois<'_, T> {
        EthernetRois::new(self)
    }

    /// Returns the trapezoidal shaping, PUR, and PZ/BLR passthrough handle.
    #[must_use]
    pub const fn shaping(&self) -> EthernetShaping<'_, T> {
        EthernetShaping::new(self)
    }

    /// Returns the hardware gain and zero stabilizer control handle.
    #[must_use]
    pub const fn stabilizer(&self) -> EthernetStabilizer<'_, T> {
        EthernetStabilizer::new(self)
    }

    /// Returns the detector/PCB temperature, device identification, and FPGA health handle.
    #[must_use]
    pub const fn telemetry(&self) -> EthernetTelemetry<'_, T> {
        EthernetTelemetry::new(self)
    }
}

//! Zero-generic polymorphic [`DigiBase`] facade over USB (`digiBASE` / `digiBASE-RH`)
//! and Ethernet (`digiBASE-E`) multichannel analyzers.
//!
//! Because [`DigiBase`] erases concrete transport generics via `Box<dyn UsbTransport>` and
//! `Box<dyn EthernetTransport>`, applications can store heterogeneous USB, Ethernet, and
//! mock instruments inside a single `Vec<DigiBase>` and execute shared async MCA workflows
//! uniformly across every Cargo feature combination.

use std::time::Duration;

use crate::error::{DigiBaseError, Result};
use crate::ethernet::DigiBaseE;
#[cfg(feature = "ethernet")]
use crate::transport::EthernetConfig;
use crate::transport::{EthernetTransport, UsbTransport};
#[cfg(feature = "ascii")]
use crate::types::AsciiResponse;
use crate::types::{
    AcquisitionMode, AcquisitionStatus, DeviceInfo, EthernetAcquisitionMode, HighVoltageStatus,
    InsightWaveform, ListBatch, Presets, RoiMask, RoundedOutcome, Spectrum, StabilizerStatus,
    StabilizerWindow,
};
use crate::usb::DigiBaseUsb;
#[cfg(feature = "usb")]
use crate::usb::FpgaSource;

/// Unified polymorphic async client wrapping either a USB [`DigiBaseUsb`] or an Ethernet
/// [`DigiBaseE`] multichannel analyzer.
///
/// Implements `Send + Sync` so handles can be shared across Tokio tasks via `Arc<DigiBase>`.
/// Family-specific capabilities (USB FPGA `.rbf` upload / SEU telemetry / PUR timings;
/// Ethernet trapezoidal shaping / conversion gain / flash / DIO / gate / temperature /
/// raw registers) remain directly accessible via [`Self::as_usb`] and [`Self::as_ethernet`].
#[derive(Debug)]
pub enum DigiBase {
    /// Ethernet `digiBASE-E` TCP/UDP client.
    Ethernet(DigiBaseE<Box<dyn EthernetTransport>>),
    /// USB `digiBASE` (`PID 0x000F`) or `digiBASE-RH` (`PID 0x001F`) client.
    Usb(DigiBaseUsb<Box<dyn UsbTransport>>),
}

impl<T: UsbTransport + 'static> From<DigiBaseUsb<T>> for DigiBase {
    fn from(client: DigiBaseUsb<T>) -> Self {
        Self::Usb(client.into_boxed())
    }
}

impl<T: EthernetTransport + 'static> From<DigiBaseE<T>> for DigiBase {
    fn from(client: DigiBaseE<T>) -> Self {
        Self::Ethernet(client.into_boxed())
    }
}

impl DigiBase {
    /// Returns a reference to the underlying [`DigiBaseE`] client if this handle is Ethernet.
    #[must_use]
    pub const fn as_ethernet(&self) -> Option<&DigiBaseE<Box<dyn EthernetTransport>>> {
        match self {
            Self::Usb(_) => None,
            Self::Ethernet(client) => Some(client),
        }
    }

    /// Returns a reference to the underlying [`DigiBaseUsb`] client if this handle is USB.
    #[must_use]
    pub const fn as_usb(&self) -> Option<&DigiBaseUsb<Box<dyn UsbTransport>>> {
        match self {
            Self::Usb(client) => Some(client),
            Self::Ethernet(_) => None,
        }
    }

    /// Clears live/real counters and spectrum data while preserving presets and ROIs.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, protocol, or
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn clear(&self) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.acquisition().clear().await,
            Self::Ethernet(eth) => eth.acquisition().clear().await,
        }
    }

    /// Clears counters, spectrum data, presets, and ROIs atomically (requires stopped device).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`], or
    /// transport/protocol errors.
    pub async fn clear_all(&self) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.acquisition().clear_all().await,
            Self::Ethernet(eth) => eth.acquisition().clear_all().await,
        }
    }

    /// Clears all ROI flags across every channel.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors on Ethernet.
    pub async fn clear_all_rois(&self) -> Result<()> {
        match self {
            Self::Usb(usb) => {
                usb.rois().clear_all().await;
                Ok(())
            }
            Self::Ethernet(eth) => eth.rois().clear_all().await,
        }
    }

    /// Clears hardware live-time and real-time counters.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, protocol, or
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn clear_counters(&self) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.acquisition().clear_counters().await,
            Self::Ethernet(eth) => eth.acquisition().clear_counters().await,
        }
    }

    /// Clears and disables all acquisition presets.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`], or
    /// transport/protocol errors.
    pub async fn clear_presets(&self) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.presets().clear_all().await,
            Self::Ethernet(eth) => eth.presets().clear_all().await,
        }
    }

    /// Clears ROI flags across `start..start + len`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`], or transport/protocol errors on Ethernet.
    pub async fn clear_roi(&self, start: u16, len: u16) -> Result<()> {
        match self {
            Self::Usb(usb) => {
                usb.rois()
                    .clear_range(usize::from(start), usize::from(len))
                    .await
            }
            Self::Ethernet(eth) => eth.rois().clear_range(start, len).await,
        }
    }

    /// Connects non-destructively over TCP to an Ethernet `digiBASE-E` unit and wraps it in
    /// [`DigiBase::Ethernet`].
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceNotFound`], [`DigiBaseError::Timeout`], or
    /// [`DigiBaseError::Io`].
    #[cfg(feature = "ethernet")]
    pub async fn connect_ethernet<Addr: tokio::net::ToSocketAddrs>(
        addr: Addr,
        config: EthernetConfig,
    ) -> Result<Self> {
        let client = DigiBaseE::connect(addr, config).await?;
        Ok(Self::from(client))
    }

    /// Connects to the first discovered USB `digiBASE` or `digiBASE-RH` device and wraps it
    /// in [`DigiBase::Usb`].
    ///
    /// Follows the same non-destructive attach / cold-boot FPGA lifecycle as
    /// [`DigiBaseUsb::connect_first`].
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceNotFound`], [`DigiBaseError::Usb`],
    /// [`DigiBaseError::FpgaLoadFailed`], [`DigiBaseError::Io`], or protocol/transport errors.
    #[cfg(feature = "usb")]
    pub async fn connect_usb_first(fpga: Option<&FpgaSource>) -> Result<Self> {
        let client = DigiBaseUsb::connect_first(fpga).await?;
        Ok(Self::from(client))
    }

    /// Connects to the USB `digiBASE` or `digiBASE-RH` device matching `serial` and wraps it
    /// in [`DigiBase::Usb`].
    ///
    /// Follows the same non-destructive attach / cold-boot FPGA lifecycle as
    /// [`DigiBaseUsb::connect_serial`].
    ///
    /// # Errors
    /// Returns [`DigiBaseError::DeviceNotFound`], [`DigiBaseError::Usb`],
    /// [`DigiBaseError::FpgaLoadFailed`], [`DigiBaseError::Io`], or protocol/transport errors.
    #[cfg(feature = "usb")]
    pub async fn connect_usb_serial(serial: &str, fpga: Option<&FpgaSource>) -> Result<Self> {
        let client = DigiBaseUsb::connect_serial(serial, fpga).await?;
        Ok(Self::from(client))
    }

    /// Queries identification metadata (`model`, `serial`, `firmware_version`, `mac_address`).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors.
    pub async fn device_info(&self) -> Result<DeviceInfo> {
        match self {
            Self::Usb(usb) => usb.device_info().await,
            Self::Ethernet(eth) => eth.telemetry().device_info().await,
        }
    }

    /// Reads the configured target fine gain multiplier.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, protocol, or
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn fine_gain(&self) -> Result<f64> {
        match self {
            Self::Usb(usb) => usb.amp().fine_gain().await,
            Self::Ethernet(eth) => eth.amp().fine_gain().await,
        }
    }

    /// Reads live high-voltage enable state, target voltage, actual ADC readback, and polarity.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, protocol, or
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn hv_status(&self) -> Result<HighVoltageStatus> {
        match self {
            Self::Usb(usb) => usb.hv().status().await,
            Self::Ethernet(eth) => eth.hv().status().await,
        }
    }

    /// Reads the lower-level discriminator (LLD) channel.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, protocol, or
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn lld(&self) -> Result<u16> {
        match self {
            Self::Usb(usb) => usb.amp().lld().await,
            Self::Ethernet(eth) => eth.amp().lld().await,
        }
    }

    /// Reads the active cross-family [`AcquisitionMode`] (`Pha`, `List`, or `Sample`).
    ///
    /// If an Ethernet `digiBASE-E` unit is currently in hardware diagnostic
    /// [`EthernetAcquisitionMode::Test`] mode, returns [`DigiBaseError::UnsupportedFeature`]
    /// (inspect via [`Self::as_ethernet`]).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::UnsupportedFeature`], or
    /// transport/protocol errors.
    pub async fn mode(&self) -> Result<AcquisitionMode> {
        match self {
            Self::Usb(usb) => usb.acquisition().mode().await,
            Self::Ethernet(eth) => match eth.acquisition().mode().await? {
                EthernetAcquisitionMode::Pha => Ok(AcquisitionMode::Pha),
                EthernetAcquisitionMode::List => Ok(AcquisitionMode::List),
                EthernetAcquisitionMode::Sample => Ok(AcquisitionMode::Sample),
                EthernetAcquisitionMode::Test => Err(DigiBaseError::UnsupportedFeature {
                    model: "digiBASE-E",
                    feature: "Test mode via AcquisitionMode facade",
                }),
            },
        }
    }

    /// Reads the active live-time and real-time preset configuration.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, protocol, or
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn presets(&self) -> Result<Presets> {
        match self {
            Self::Usb(usb) => usb.presets().get().await,
            Self::Ethernet(eth) => eth.presets().get().await,
        }
    }

    /// Reads an `InSight` oscilloscope waveform capture and re-arms the hardware trigger.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::CommandRejected`] (`0, 0x80`)
    /// when no waveform is ready, or transport/protocol errors.
    pub async fn read_insight_waveform(&self) -> Result<InsightWaveform> {
        match self {
            Self::Usb(usb) => usb.insight().read_waveform().await,
            Self::Ethernet(eth) => eth.insight().read_waveform().await,
        }
    }

    /// Reads up to `max_words` raw 32-bit List Mode FIFO words.
    ///
    /// Note: on USB `digiBASE`/`digiBASE-RH`, `max_words` must be `0` or at least `16` (one
    /// 64-byte hardware block).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`], or
    /// transport/protocol errors.
    pub async fn read_list_events(&self, max_words: usize) -> Result<ListBatch> {
        match self {
            Self::Usb(usb) => usb.acquisition().read_list_events(max_words).await,
            Self::Ethernet(eth) => eth.list_mode().read_batch(max_words).await,
        }
    }

    /// Reads the full PHA spectrum with clean 31-bit counts, ROI flags, and elapsed timers.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, protocol, or
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn read_spectrum(&self) -> Result<Spectrum> {
        match self {
            Self::Usb(usb) => usb.acquisition().read_spectrum().await,
            Self::Ethernet(eth) => eth.acquisition().read_spectrum().await,
        }
    }

    /// Reads a PHA spectrum sub-range (`start..start + len`).
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`], or
    /// transport/protocol errors.
    pub async fn read_spectrum_range(&self, start: u16, len: u16) -> Result<Spectrum> {
        match self {
            Self::Usb(usb) => usb.acquisition().read_spectrum_range(start, len).await,
            Self::Ethernet(eth) => eth.acquisition().read_spectrum_range(start, len).await,
        }
    }

    /// Reads the full Region-of-Interest (ROI) channel mask.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`DigiBaseError::CommandRejected`] errors on Ethernet.
    pub async fn rois(&self) -> Result<RoiMask> {
        match self {
            Self::Usb(usb) => Ok(usb.rois().mask().await),
            Self::Ethernet(eth) => eth.rois().read_all().await,
        }
    }

    /// Sends a CONNECTIONS-32 ASCII command string through the underlying family adapter.
    ///
    /// Protocol-level command rejections return `Ok(AsciiResponse)` with `macro_code != 0`,
    /// while transport/I/O or unconfigured-FPGA failures return `Err(DigiBaseError)`.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::Io`],
    /// [`DigiBaseError::Usb`], [`DigiBaseError::Timeout`], or [`DigiBaseError::Protocol`] on
    /// transport or FPGA-configuration failure.
    #[cfg(feature = "ascii")]
    pub async fn send_ascii(&self, command: &str) -> Result<AsciiResponse> {
        match self {
            Self::Usb(usb) => usb.send_ascii(command).await,
            Self::Ethernet(eth) => eth.send_ascii(command).await,
        }
    }

    /// Sets the target fine gain multiplier (`0.4..=1.2` on USB; `0.3333..=1.0` on Ethernet),
    /// returning the quantized outcome.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`], or
    /// transport/protocol errors.
    pub async fn set_fine_gain(&self, gain: f64) -> Result<RoundedOutcome<f64>> {
        match self {
            Self::Usb(usb) => usb.amp().set_fine_gain(gain).await,
            Self::Ethernet(eth) => eth.amp().set_fine_gain(gain).await,
        }
    }

    /// Configures the hardware gain stabilizer window and enable state.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`], or
    /// transport/protocol errors.
    pub async fn set_gain_stabilizer(&self, window: StabilizerWindow) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.stabilizer().set_gain_window(window).await,
            Self::Ethernet(eth) => eth.stabilizer().set_gain_window(window).await,
        }
    }

    /// Enables or disables high-voltage output.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, protocol, or
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn set_hv_enabled(&self, enabled: bool) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.hv().set_enabled(enabled).await,
            Self::Ethernet(eth) => eth.hv().set_enabled(enabled).await,
        }
    }

    /// Sets the high-voltage target in volts (`0.0..=1200.0` V), returning the quantized outcome.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`], or
    /// transport/protocol errors.
    pub async fn set_hv_target(&self, volts: f64) -> Result<RoundedOutcome<f64>> {
        match self {
            Self::Usb(usb) => usb.hv().set_target(volts).await,
            Self::Ethernet(eth) => eth.hv().set_target(volts).await,
        }
    }

    /// Sets the live-time preset (`Duration::ZERO` disables), returning the tick-quantized outcome.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`],
    /// [`DigiBaseError::InvalidParameter`], or transport/protocol errors.
    pub async fn set_live_preset(&self, duration: Duration) -> Result<RoundedOutcome<Duration>> {
        match self {
            Self::Usb(usb) => usb.presets().set_live_time(duration).await,
            Self::Ethernet(eth) => eth.presets().set_live_time(duration).await,
        }
    }

    /// Sets the lower-level discriminator (LLD) channel.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`], or
    /// transport/protocol errors.
    pub async fn set_lld(&self, channel: u16) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.amp().set_lld(channel).await,
            Self::Ethernet(eth) => eth.amp().set_lld(channel).await,
        }
    }

    /// Switches acquisition mode (`Pha`, `List`, or `Sample`), rejecting changes while acquiring.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`], or
    /// transport/protocol errors.
    pub async fn set_mode(&self, mode: AcquisitionMode) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.acquisition().set_mode(mode).await,
            Self::Ethernet(eth) => {
                eth.acquisition()
                    .set_mode(EthernetAcquisitionMode::from(mode))
                    .await
            }
        }
    }

    /// Sets the real-time preset (`Duration::ZERO` disables), returning the tick-quantized outcome.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`],
    /// [`DigiBaseError::InvalidParameter`], or transport/protocol errors.
    pub async fn set_real_preset(&self, duration: Duration) -> Result<RoundedOutcome<Duration>> {
        match self {
            Self::Usb(usb) => usb.presets().set_real_time(duration).await,
            Self::Ethernet(eth) => eth.presets().set_real_time(duration).await,
        }
    }

    /// Marks channels `start..start + len` as ROI.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::InvalidParameter`], or transport/protocol errors on Ethernet.
    pub async fn set_roi(&self, start: u16, len: u16) -> Result<()> {
        match self {
            Self::Usb(usb) => {
                usb.rois()
                    .set_range(usize::from(start), usize::from(len))
                    .await
            }
            Self::Ethernet(eth) => eth.rois().set_range(start, len).await,
        }
    }

    /// Configures the hardware zero stabilizer window and enable state.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::InvalidParameter`], or
    /// transport/protocol errors.
    pub async fn set_zero_stabilizer(&self, window: StabilizerWindow) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.stabilizer().set_zero_window(window).await,
            Self::Ethernet(eth) => eth.stabilizer().set_zero_window(window).await,
        }
    }

    /// Reads the hardware gain and zero stabilizer window configurations and enable flags.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, protocol, or
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn stabilizer(&self) -> Result<StabilizerStatus> {
        match self {
            Self::Usb(usb) => usb.stabilizer().status().await,
            Self::Ethernet(eth) => eth.stabilizer().status().await,
        }
    }

    /// Starts data acquisition.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], [`DigiBaseError::DeviceBusy`],
    /// [`DigiBaseError::CommandRejected`], or transport/protocol errors.
    pub async fn start(&self) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.acquisition().start().await,
            Self::Ethernet(eth) => eth.acquisition().start().await,
        }
    }

    /// Reads live acquisition status, elapsed live/real times, preset flags, and `InSight` readiness.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, protocol, or
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn status(&self) -> Result<AcquisitionStatus> {
        match self {
            Self::Usb(usb) => usb.acquisition().status().await,
            Self::Ethernet(eth) => eth.acquisition().status().await,
        }
    }

    /// Stops data acquisition.
    ///
    /// # Errors
    /// Returns [`DigiBaseError::FpgaNotConfigured`], transport, protocol, or
    /// [`DigiBaseError::CommandRejected`] errors.
    pub async fn stop(&self) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.acquisition().stop().await,
            Self::Ethernet(eth) => eth.acquisition().stop().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{DigiBaseUsbVariant, MockEthernetTransport, MockUsbTransport};

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn facade_is_send_and_sync() {
        assert_send_sync::<DigiBase>();
    }

    async fn verify_hv_and_amp(dev: &DigiBase) {
        let info = dev.device_info().await.unwrap();
        assert_ne!(info.model, "");

        // HV workflow
        dev.set_hv_target(500.0_f64).await.unwrap();
        dev.set_hv_enabled(true).await.unwrap();
        let hv = dev.hv_status().await.unwrap();
        assert!(hv.enabled);
        assert!((hv.target_volts - 500.0_f64).abs() < 2.0_f64);
        dev.set_hv_enabled(false).await.unwrap();

        // Fine gain & LLD
        dev.set_fine_gain(0.5_f64).await.unwrap();
        assert!((dev.fine_gain().await.unwrap() - 0.5_f64).abs() < 1e-4_f64);
        dev.set_lld(32).await.unwrap();
        assert_eq!(dev.lld().await.unwrap(), 32);
    }

    async fn verify_presets_and_stabilizer(dev: &DigiBase) {
        // Presets
        dev.set_live_preset(Duration::from_secs(10)).await.unwrap();
        dev.set_real_preset(Duration::from_secs(20)).await.unwrap();
        let pr = dev.presets().await.unwrap();
        assert_eq!(pr.live_time, Some(Duration::from_secs(10)));
        assert_eq!(pr.real_time, Some(Duration::from_secs(20)));
        dev.clear_presets().await.unwrap();
        assert_eq!(dev.presets().await.unwrap(), Presets::default());

        // Stabilizer
        let win = StabilizerWindow {
            enabled: true,
            center_channel: 200,
            width_channels: 11,
        };
        dev.set_gain_stabilizer(win).await.unwrap();
        dev.set_zero_stabilizer(StabilizerWindow {
            enabled: false,
            center_channel: 50,
            width_channels: 7,
        })
        .await
        .unwrap();
        let stab = dev.stabilizer().await.unwrap();
        assert_eq!(stab.gain, win);
        assert!(!stab.zero.enabled);
        assert_eq!(stab.zero.center_channel, 50);
    }

    async fn verify_rois(dev: &DigiBase) {
        dev.set_roi(10, 2).await.unwrap();
        let mask = dev.rois().await.unwrap();
        assert!(mask.is_roi(10));
        assert!(mask.is_roi(11));
        assert!(!mask.is_roi(12));

        dev.clear_roi(10, 1).await.unwrap();
        assert!(!dev.rois().await.unwrap().is_roi(10));
        assert!(dev.rois().await.unwrap().is_roi(11));
        dev.clear_all_rois().await.unwrap();
        assert_eq!(dev.rois().await.unwrap().count_marked(), 0);
    }

    async fn verify_spectrum_readout(dev: &DigiBase) {
        dev.set_roi(10, 2).await.unwrap();
        let spec = dev.read_spectrum_range(10, 2).await.unwrap();
        assert_eq!(spec.counts, vec![123, 456]);
        assert_eq!(spec.roi_flags, vec![true, true]);

        let full = dev.read_spectrum().await.unwrap();
        assert!(full.len() >= 1024);
        dev.clear_all_rois().await.unwrap();
    }

    async fn verify_insight_and_acquisition(dev: &DigiBase) {
        // InSight waveform readout (enter Sample mode so Ethernet MMGetData routes to InSight buffer)
        dev.set_mode(AcquisitionMode::Sample).await.unwrap();
        assert_eq!(dev.mode().await.unwrap(), AcquisitionMode::Sample);
        let wfm = dev.read_insight_waveform().await.unwrap();
        assert!(!wfm.is_empty());
        assert_eq!(wfm.samples.first().copied(), Some(42_i32));
        dev.set_mode(AcquisitionMode::Pha).await.unwrap();

        // Acquisition start / status / stop / clear_counters / clear / clear_all
        dev.start().await.unwrap();
        assert!(dev.status().await.unwrap().is_running());
        dev.stop().await.unwrap();
        assert!(!dev.status().await.unwrap().is_running());
        dev.clear_counters().await.unwrap();
        dev.clear().await.unwrap();
        dev.clear_all().await.unwrap();
    }

    async fn verify_list_and_ascii(dev: &DigiBase) {
        // Mode switching & List readout (FIFO was cleared by clear_all above on both families)
        dev.set_mode(AcquisitionMode::List).await.unwrap();
        assert_eq!(dev.mode().await.unwrap(), AcquisitionMode::List);
        let batch = dev.read_list_events(16).await.unwrap();
        assert!(batch.is_empty());
        dev.set_mode(AcquisitionMode::Pha).await.unwrap();
        assert_eq!(dev.mode().await.unwrap(), AcquisitionMode::Pha);

        // CONNECTIONS-32 ASCII compatibility
        #[cfg(feature = "ascii")]
        {
            let feat = dev.send_ascii("SHOW_FEATURES").await.unwrap();
            assert!(feat.is_ok());
            assert!(feat.data.as_deref().unwrap().starts_with("FEATURES "));
            let bad = dev.send_ascii("NO_SUCH_CMD").await.unwrap();
            assert!(!bad.is_ok());
            assert_eq!(bad.status, "%129001082");
        }
    }

    #[tokio::test]
    async fn polymorphic_mixed_vec_runs_identical_mca_workflows_on_usb_and_ethernet() {
        // Prepare configured USB mock with spectrum, list events, and InSight waveform
        let mut usb_mock =
            MockUsbTransport::new(DigiBaseUsbVariant::Standard).with_serial("USB-FACADE-1");
        usb_mock.set_pha_channel(10, 123);
        usb_mock.set_pha_channel(11, 456);
        usb_mock.push_list_words(&[0x0000_0111, 0x8000_0001]);
        let mut usb_wfm = vec![0_u32; 256];
        if let Some(slot) = usb_wfm.first_mut() {
            *slot = 0x0000_002A;
        }
        usb_mock.set_insight_samples(&usb_wfm);
        let usb_dev: DigiBase =
            DigiBaseUsb::from_transport(usb_mock, DigiBaseUsbVariant::Standard).into();

        // Prepare Ethernet mock with spectrum, list events, and InSight waveform
        let mut eth_mock = MockEthernetTransport::new();
        eth_mock.set_pha_channel(10, 123);
        eth_mock.set_pha_channel(11, 456);
        eth_mock.push_list_words(&[0x0000_0111, 0x8000_0001]);
        let mut eth_wfm = vec![0_u32; 1024];
        if let Some(slot) = eth_wfm.first_mut() {
            *slot = 42;
        }
        eth_mock.set_insight_buffer(&eth_wfm);
        let eth_dev: DigiBase = DigiBaseE::from_transport(eth_mock).into();

        // Escape hatches
        assert!(usb_dev.as_usb().is_some());
        assert!(usb_dev.as_ethernet().is_none());
        assert!(eth_dev.as_usb().is_none());
        assert!(eth_dev.as_ethernet().is_some());

        let devices: Vec<DigiBase> = vec![usb_dev, eth_dev];
        for dev in &devices {
            verify_hv_and_amp(dev).await;
            verify_presets_and_stabilizer(dev).await;
            verify_spectrum_readout(dev).await;
            verify_rois(dev).await;
            verify_insight_and_acquisition(dev).await;
            verify_list_and_ascii(dev).await;
        }
    }

    #[tokio::test]
    async fn facade_drains_list_events_from_both_usb_and_ethernet() {
        let mut usb_mock = MockUsbTransport::new(DigiBaseUsbVariant::Standard);
        usb_mock.hardware_state_mut()[0] &= !0x01; // List mode
        usb_mock.push_list_words(&[0x0000_0AAA, 0x8000_0005]);
        let usb_dev: DigiBase =
            DigiBaseUsb::from_transport(usb_mock, DigiBaseUsbVariant::Standard).into();

        let mut eth_mock = MockEthernetTransport::new();
        eth_mock.set_reg_u16(0x3002, 0x1004); // List mode
        eth_mock.set_reg_u16(0x3000, 0x0008); // STATUS_LIST_MODE
        eth_mock.push_list_words(&[0x0000_0AAA, 0x8000_0005]);
        let eth_dev: DigiBase = DigiBaseE::from_transport(eth_mock).into();

        for dev in [usb_dev, eth_dev] {
            assert_eq!(dev.mode().await.unwrap(), AcquisitionMode::List);
            let batch = dev.read_list_events(16).await.unwrap();
            assert_eq!(batch.len(), 2);
            assert_eq!(batch.events.first().map(|ev| ev.raw()), Some(0x0000_0AAA));
            assert_eq!(batch.events.get(1).map(|ev| ev.raw()), Some(0x8000_0005));
            assert!(batch.events.get(1).is_some_and(|ev| ev.is_time_word()));
        }
    }

    #[tokio::test]
    async fn ethernet_test_mode_returns_unsupported_feature_via_common_mode_facade() {
        let eth = DigiBaseE::from_transport(MockEthernetTransport::new());
        eth.acquisition()
            .set_mode(EthernetAcquisitionMode::Test)
            .await
            .unwrap();
        let facade: DigiBase = eth.into();

        assert!(matches!(
            facade.mode().await,
            Err(DigiBaseError::UnsupportedFeature {
                model: "digiBASE-E",
                ..
            })
        ));
    }
}

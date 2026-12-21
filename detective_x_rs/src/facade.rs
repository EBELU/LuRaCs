//! Zero-generic polymorphic [`DetectiveX`] facade over USB (`Detective-X` / legacy
//! `Detective`-family) and network HTTP/JSON (`/remote/v1/...`) spectrometers.
//!
//! Because [`DetectiveX`] erases concrete transport generics via `Box<dyn UsbTransport>` and
//! `Box<dyn HttpTransport>`, applications can store heterogeneous USB, HTTP, and mock
//! instruments inside a single `Vec<DetectiveX>` and execute shared async spectroscopy
//! workflows uniformly across every Cargo feature combination.

#[cfg(feature = "ascii")]
use crate::error::DetectiveXError;
use crate::error::Result;
use crate::http::DetectiveXHttp;
#[cfg(feature = "http")]
use crate::transport::HttpConfig;
use crate::transport::{HttpTransport, UsbTransport};
#[cfg(feature = "ascii")]
use crate::types::AsciiResponse;
use crate::types::{CrystalTelemetry, DeviceInfo, Spectrum};
use crate::usb::DetectiveXUsb;

/// Unified polymorphic async client wrapping either a USB [`DetectiveXUsb`] or a network
/// HTTP/JSON [`DetectiveXHttp`] spectrometer.
///
/// Implements `Send + Sync` so handles can be shared across Tokio tasks via `Arc<DetectiveX>`.
/// Transport-specific capabilities (USB HPGe amplifier/shaping/HV/cooler/List Mode/InSight
/// controls; HTTP `/remote/v1/...` calibration/dose/floating-point spectrum endpoints) remain
/// directly accessible via [`Self::as_usb`] and [`Self::as_http`].
#[derive(Debug)]
pub enum DetectiveX {
    /// Network HTTP/JSON `/remote/v1/...` `Detective-X` instrument.
    Http(DetectiveXHttp<Box<dyn HttpTransport>>),
    /// USB `Detective-X` (`PID 0x003F`) or legacy `Detective`-family instrument.
    Usb(DetectiveXUsb<Box<dyn UsbTransport>>),
}

impl<T: UsbTransport + 'static> From<DetectiveXUsb<T>> for DetectiveX {
    fn from(client: DetectiveXUsb<T>) -> Self {
        Self::Usb(client.into_boxed())
    }
}

impl<T: HttpTransport + 'static> From<DetectiveXHttp<T>> for DetectiveX {
    fn from(client: DetectiveXHttp<T>) -> Self {
        Self::Http(client.into_boxed())
    }
}

impl DetectiveX {
    /// Returns a reference to the underlying [`DetectiveXHttp`] client if this handle is HTTP.
    #[must_use]
    pub const fn as_http(&self) -> Option<&DetectiveXHttp<Box<dyn HttpTransport>>> {
        match self {
            Self::Usb(_) => None,
            Self::Http(client) => Some(client),
        }
    }

    /// Returns a reference to the underlying [`DetectiveXUsb`] client if this handle is USB.
    #[must_use]
    pub const fn as_usb(&self) -> Option<&DetectiveXUsb<Box<dyn UsbTransport>>> {
        match self {
            Self::Usb(client) => Some(client),
            Self::Http(_) => None,
        }
    }

    /// Clears the accumulated spectrum and acquisition counters.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`crate::DetectiveXError::CommandRejected`] errors.
    pub async fn clear(&self) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.acquisition().clear().await,
            Self::Http(http) => http.clear().await,
        }
    }

    /// Connects non-destructively to a network HTTP/JSON `Detective-X` instrument and wraps it
    /// in [`DetectiveX::Http`].
    ///
    /// # Errors
    /// Returns [`crate::DetectiveXError::InvalidParameter`], [`crate::DetectiveXError::Http`],
    /// [`crate::DetectiveXError::Timeout`], or [`crate::DetectiveXError::Protocol`] if the health probe fails.
    #[cfg(feature = "http")]
    pub async fn connect_http<Address: AsRef<str>>(
        address: Address,
        config: HttpConfig,
    ) -> Result<Self> {
        let client = DetectiveXHttp::connect(address, config).await?;
        Ok(Self::from(client))
    }

    /// Connects non-destructively to the first discovered USB `Detective-X` or `Detective`-family
    /// spectrometer and wraps it in [`DetectiveX::Usb`].
    ///
    /// # Errors
    /// Returns [`crate::DetectiveXError::DeviceNotFound`], [`crate::DetectiveXError::Usb`],
    /// [`crate::DetectiveXError::Protocol`], or transport errors.
    #[cfg(feature = "usb")]
    pub async fn connect_usb_first() -> Result<Self> {
        let client = DetectiveXUsb::connect_first().await?;
        Ok(Self::from(client))
    }

    /// Connects non-destructively to the USB `Detective-X` or `Detective`-family spectrometer
    /// matching `serial` and wraps it in [`DetectiveX::Usb`].
    ///
    /// # Errors
    /// Returns [`crate::DetectiveXError::DeviceNotFound`], [`crate::DetectiveXError::Usb`],
    /// [`crate::DetectiveXError::Protocol`], or transport errors.
    #[cfg(feature = "usb")]
    pub async fn connect_usb_serial(serial: &str) -> Result<Self> {
        let client = DetectiveXUsb::connect_serial(serial).await?;
        Ok(Self::from(client))
    }

    /// Queries a combined [`CrystalTelemetry`] snapshot (crystal temperature °C, battery %, GPS).
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn crystal_telemetry(&self) -> Result<CrystalTelemetry> {
        match self {
            Self::Usb(usb) => usb.cooler().telemetry().await,
            Self::Http(http) => http.crystal_telemetry().await,
        }
    }

    /// Queries the HPGe crystal temperature in degrees Celsius (`None` if unavailable or
    /// non-positive/non-finite on the unit, matching [`Self::crystal_telemetry`]).
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn crystal_temperature_c(&self) -> Result<Option<f64>> {
        match self {
            Self::Usb(usb) => usb.cooler().crystal_temperature_c().await,
            Self::Http(http) => http.crystal_temperature_c().await,
        }
    }

    /// Queries identification metadata ([`DeviceInfo`]) for the connected instrument.
    ///
    /// # Errors
    /// Returns transport or protocol errors.
    pub async fn device_info(&self) -> Result<DeviceInfo> {
        match self {
            Self::Usb(usb) => usb.device_info().await,
            Self::Http(http) => http.device_info().await,
        }
    }

    /// Returns `true` if this handle wraps an HTTP [`DetectiveXHttp`] client.
    #[must_use]
    pub const fn is_http(&self) -> bool {
        matches!(self, Self::Http(_))
    }

    /// Returns `true` if this handle wraps a USB [`DetectiveXUsb`] client.
    #[must_use]
    pub const fn is_usb(&self) -> bool {
        matches!(self, Self::Usb(_))
    }

    // --- Shared Cross-Transport Acquisition & Readout ---

    /// Reads the current accumulated PHA [`Spectrum`] (clean 31-bit `u32` counts, ROI flags, and
    /// live/real durations).
    ///
    /// On [`DetectiveX::Http`], delegates to [`DetectiveXHttp::read_spectrum`] and extracts the
    /// validated [`Spectrum`] (use [`Self::as_http`] when full `Vec<f64>` channel data or
    /// attached calibration is needed).
    ///
    /// # Errors
    /// Returns transport, protocol, or [`crate::DetectiveXError::CommandRejected`] errors.
    pub async fn read_spectrum(&self) -> Result<Spectrum> {
        match self {
            Self::Usb(usb) => usb.acquisition().read_spectrum().await,
            Self::Http(http) => http
                .read_spectrum()
                .await
                .map(|http_spec| http_spec.spectrum),
        }
    }

    /// Sends a CONNECTIONS-32 ASCII command string on [`DetectiveX::Usb`].
    ///
    /// Returns [`DetectiveXError::UnsupportedFeature`] on [`DetectiveX::Http`] because the `/remote/v1/...`
    /// REST API does not expose a CONNECTIONS-32 ASCII interpreter.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::UnsupportedFeature`] on HTTP clients, or USB transport/protocol errors on
    /// USB clients. Protocol-level ASCII rejections (`%129`/`%130`/`%131`) return `Ok(AsciiResponse)`.
    #[cfg(feature = "ascii")]
    pub async fn send_ascii(&self, cmd: &str) -> Result<AsciiResponse> {
        match self {
            Self::Usb(usb) => usb.send_ascii(cmd).await,
            Self::Http(_) => Err(DetectiveXError::UnsupportedFeature {
                model: "Detective-X (HTTP)",
                feature: "CONNECTIONS-32 ASCII",
            }),
        }
    }

    /// Starts spectrum acquisition.
    ///
    /// # Errors
    /// Returns [`crate::DetectiveXError::AlreadyAcquiring`] (HTTP `409`/`423`),
    /// [`crate::DetectiveXError::CommandRejected`], or transport/protocol errors.
    pub async fn start(&self) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.acquisition().start().await,
            Self::Http(http) => http.start().await,
        }
    }

    /// Stops spectrum acquisition.
    ///
    /// # Errors
    /// Returns transport, protocol, or [`crate::DetectiveXError::CommandRejected`] errors.
    pub async fn stop(&self) -> Result<()> {
        match self {
            Self::Usb(usb) => usb.acquisition().stop().await,
            Self::Http(http) => http.stop().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{DetectiveUsbVariant, MockHttpTransport, MockUsbTransport};
    use crate::types::ROI_BIT;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn facade_is_send_and_sync() {
        assert_send_sync::<DetectiveX>();
        #[cfg(feature = "usb")]
        {
            let _ = DetectiveX::connect_usb_first;
            let _ = DetectiveX::connect_usb_serial;
        }
        #[cfg(feature = "http")]
        {
            let _ = DetectiveX::connect_http::<&str>;
        }
    }

    #[tokio::test]
    async fn polymorphic_mixed_vec_runs_shared_workflow_across_usb_and_http() {
        // Prepare USB Detective-X mock
        let mut usb_mock =
            MockUsbTransport::new(DetectiveUsbVariant::DetectiveX).with_serial("DX-USB-99");
        usb_mock.set_pha_view0(&[10, 0x14_u32 | ROI_BIT, 30, 40]);
        usb_mock.set_timers_ticks(450, 500); // 9.0 s live, 10.0 s real
        usb_mock.set_detector_temp_k(85.15); // -188.0 C
        let usb_client = DetectiveXUsb::connect_transport(usb_mock).await.unwrap();
        let usb_dev: DetectiveX = usb_client.into();

        // Prepare HTTP Detective-X mock
        let http_mock = MockHttpTransport::new("192.168.1.50");
        http_mock.set_spectrum(
            vec![10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64],
            "PT9S",
            "PT10S",
        );
        http_mock.set_crystal_temp_k(85.15); // -188.0 C
        let http_client = DetectiveXHttp::connect_transport(http_mock).await.unwrap();
        let http_dev: DetectiveX = http_client.into();

        // Variant inspection & downcast helpers
        assert!(usb_dev.is_usb());
        assert!(!usb_dev.is_http());
        assert!(usb_dev.as_usb().is_some());
        assert!(usb_dev.as_http().is_none());

        assert!(!http_dev.is_usb());
        assert!(http_dev.is_http());
        assert!(http_dev.as_usb().is_none());
        assert!(http_dev.as_http().is_some());

        let devices: Vec<DetectiveX> = vec![usb_dev, http_dev];

        for dev in &devices {
            // Identity
            let info = dev.device_info().await.unwrap();
            assert_eq!(info.model, "Detective-X");
            assert!(info.endpoint.is_some());

            // Crystal temperature (-188.0 C) & telemetry
            let temp_c = dev.crystal_temperature_c().await.unwrap().unwrap();
            assert!((temp_c - (-188.0_f64)).abs() < 1e-2_f64);
            let telemetry = dev.crystal_telemetry().await.unwrap();
            assert!((telemetry.crystal_temp_c.unwrap() - (-188.0_f64)).abs() < 1e-2_f64);

            // Acquisition lifecycle: start -> read_spectrum -> stop -> clear
            dev.start().await.unwrap();
            let spec = dev.read_spectrum().await.unwrap();
            assert!(spec.len() >= 4);
            assert_eq!(spec.counts.get(..4), Some([10, 20, 30, 40].as_slice()));
            assert!(spec.live_time.is_some());
            assert!(spec.real_time.is_some());
            dev.stop().await.unwrap();
            dev.clear().await.unwrap();
        }

        // CONNECTIONS-32 send_ascii succeeds on USB and returns UnsupportedFeature on HTTP
        #[cfg(feature = "ascii")]
        {
            let usb_ascii = devices
                .first()
                .unwrap()
                .send_ascii("SHOW_VERSION")
                .await
                .unwrap();
            assert!(usb_ascii.is_ok());
            assert_eq!(usb_ascii.data.as_deref(), Some("$FDETX-410"));

            let http_ascii = devices.last().unwrap().send_ascii("SHOW_VERSION").await;
            assert!(matches!(
                http_ascii,
                Err(DetectiveXError::UnsupportedFeature {
                    model: "Detective-X (HTTP)",
                    feature: "CONNECTIONS-32 ASCII",
                })
            ));
        }
    }

    #[tokio::test]
    async fn crystal_temperature_c_returns_ok_none_on_non_positive_kelvin_across_usb_and_http() {
        let mut usb_mock = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        usb_mock.set_detector_temp_k(0.0);
        let usb_dev: DetectiveX = DetectiveXUsb::from_transport(usb_mock).into();

        let http_mock = MockHttpTransport::new("192.168.1.55");
        http_mock.set_crystal_temp_k(0.0);
        let http_dev: DetectiveX = DetectiveXHttp::from_transport(http_mock).into();

        for dev in [usb_dev, http_dev] {
            assert_eq!(dev.crystal_temperature_c().await.unwrap(), None);
            assert_eq!(dev.crystal_telemetry().await.unwrap().crystal_temp_c, None);
        }
    }
}

#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Async Rust driver and wire-protocol library for ORTEC `Detective-X` and
//! legacy `Detective`-family HPGe gamma spectrometers over both USB and HTTP/JSON.
//!
//! # Supported Hardware
//! - **USB `Detective-X`** (`VID 0x0A2D`, `PID 0x003F`): Detective-X USB framing with a
//!   1-byte `dev_seg = 0x01` TX prefix, Full-Speed command pipes (`1` OUT / `0` IN), and
//!   High-Speed data pipes (`3` OUT / `2` IN) with a 4-byte little-endian payload-length
//!   header and trailing ZLP drain.
//! - **USB Legacy `Detective` Family** (`VID 0x0A2D`, 0-byte TX prefix):
//!   - `Detective` (`PID 0x0010`, Full-Speed `QueryData 0xBB` readout)
//!   - `MicroDetective` (`PID 0x001A`, High-Speed `QueryDataFast*` readout)
//!   - `Detective-200` (`PID 0x0022`, High-Speed `QueryDataFast*` readout)
//!   - `LDM` (`PID 0x0023`, High-Speed `QueryDataFast*` readout)
//!   - `IDM-200` (`PID 0x0031`, High-Speed `QueryDataFast*` readout)
//!   - `Detective-X Board` (`PID 0x003E`, High-Speed `QueryDataFast*` readout)
//! - **Network HTTP/JSON `Detective-X`**: `/remote/v1/...` REST API (default TCP port `80`).
//!
//! # Cargo Features
//! - `usb` *(default)*: Enables native USB bulk transport via `nusb` (with Tokio integration).
//! - `http` *(default)*: Enables HTTP/HTTPS transport via `reqwest` and `rustls`.
//! - `serde`: Enables `serde::Serialize` and `serde::Deserialize` on public domain,
//!   telemetry, and transport metadata types.
//! - `ascii` *(opt-in)*: Enables the CONNECTIONS-32 ASCII command adapter
//!   (`DetectiveXUsb::send_ascii`, `DetectiveX::send_ascii`, `AsciiResponse`, `format_status`,
//!   and `ortec_checksum`).
//!
//! # Examples
//! ```
//! use detective_x::{Calibration, DetectiveUsbVariant, PID_DETECTIVE_X, RoiMask, Spectrum};
//!
//! // Decode 32-bit ORTEC spectrum words with bit-31 ROI flags.
//! let mut rois = RoiMask::new(4);
//! rois.set_range(1, 2);
//! let raw = rois.apply_to_counts(&[10, 20, 30, 40]);
//! let spectrum = Spectrum::from_raw_words(0, &raw);
//! assert_eq!(spectrum.counts, vec![10, 20, 30, 40]);
//! assert_eq!(spectrum.roi_flags, vec![false, true, true, false]);
//! assert_eq!(spectrum.with_roi_bits(), raw);
//!
//! // Evaluate native ascending polynomial energy calibration.
//! let cal = Calibration {
//!     model: "Polynomial".to_owned(),
//!     coefficients: vec![0.5, 0.25, 0.001],
//! };
//! assert!((cal.eval_kev(10.0) - 3.1).abs() < 1e-12);
//! assert_eq!(cal.coefficients_descending(), vec![0.001, 0.25, 0.5]);
//!
//! // Identify USB framing behavior from Product ID.
//! let variant = DetectiveUsbVariant::from_pid(PID_DETECTIVE_X).unwrap();
//! assert!(variant.uses_detective_x_framing());
//! assert!(variant.uses_high_speed_get_data());
//! assert!(variant.uses_dev_seg_prefix());
//! ```

#[cfg(feature = "ascii")]
mod ascii_common;
pub mod error;
pub mod facade;
pub mod http;
pub mod transport;
pub mod types;
pub mod usb;

pub use error::{DetectiveXError, Result};
pub use facade::DetectiveX;
pub use http::{
    DetectiveXHttp, HttpAcquisitionControl, HttpCalibrationControl, HttpInstrumentStatus,
    HttpSpectrum, HttpTelemetryControl,
};
#[cfg(feature = "http")]
pub use transport::ReqwestHttpTransport;
pub use transport::{
    BoxFuture, DEFAULT_HTTP_PORT, DEV_SEG_DETECTIVE_X, DetectiveUsbVariant, HttpConfig, HttpMethod,
    HttpResponse, HttpTransport, MockHttpTransport, MockUsbTransport, PID_DETECTIVE,
    PID_DETECTIVE_200, PID_DETECTIVE_X, PID_DETECTIVE_X_BOARD, PID_IDM_200, PID_LDM,
    PID_MICRO_DETECTIVE, RecordedHttpRequest, RecordedUsbExchange, UsbDeviceInfo, UsbTransport,
    VID_ORTEC, frame_fs_dialog_tx, frame_hs_dialog_tx, needs_hs_zlp_drain, normalize_base_url,
};
#[cfg(feature = "usb")]
pub use transport::{DEFAULT_USB_TIMEOUT, NusbTransport};
#[cfg(feature = "ascii")]
pub use types::{AsciiResponse, format_status, ortec_checksum};
pub use types::{
    AcquisitionMode, AcquisitionStatus, COUNT_MASK, Calibration, ChannelRate, CrystalTelemetry,
    DeviceInfo, DoseCountRate, GpsFix, HighVoltageStatus, InsightWaveform, ListBatch, ListEvent,
    Polarity, Presets, ROI_BIT, RetryPolicy, RoiMask, RoundedOutcome, Spectrum, StabilizerStatus,
    StabilizerWindow,
};
pub use usb::{
    AcquisitionControl, AmpControl, AudioControl, AudioVolume, CalibrationInterval,
    ClickerSensitivity, CoolerControl, CoolerStatus, DetectiveXUsb, GateControl, GateMode,
    HprdsStatus, HvControl, HvShutdownMode, InsightControl, InstrumentClock, ListModeControl,
    NuclideControl, NuclideIdStatus, PeakAlignmentMode, PhaView, PresetControl, RoiControl,
    SampleTriggerMode, ShapingControl, StabilizerControl, SystemControl, UsbListStream,
    Vmon3Status,
};

#![forbid(unsafe_code)]

//! Async Rust driver and wire-protocol library for ORTEC `digiDART` and `digiDART-LF` MCAs.
//!
//! # Features
//! - `usb` *(default)*: Enables USB Bulk IN/OUT transport via `nusb`.
//! - `serial` *(default)*: Enables RS-232 serial transport (`38400` 8N1) via `tokio-serial`.
//! - `serde`: Enables `serde::Serialize` and `serde::Deserialize` on public data,
//!   status, warning, and error types.
//! - `ascii`: Enables the opt-in ORTEC CONNECTIONS-32 ASCII command adapter (`ascii` module,
//!   `AsciiResponse`, `ChannelWindow`, and `DigiDart::send_ascii`).
//!
//! # Error & Warning Classification
//! Use [`classify_status`] to map raw firmware `(macro_code, micro_code)` status pairs
//! into [`CommandOutcome`] (non-fatal [`FirmwareWarnings`] and [`PowerUpAlert`]s) or
//! [`FirmwareError`].
//!
//! ```
//! use digidart::{classify_status, FirmwareErrorKind, PowerUpAlert};
//!
//! let ok = classify_status(0, 48)?;
//! assert!(ok.warnings.not_pole_zeroed());
//! assert!(ok.warnings.hv_disabled());
//!
//! let power_up = classify_status(1, 0)?;
//! assert_eq!(power_up.power_up_alert, Some(PowerUpAlert::SelftestPassed));
//!
//! let err = classify_status(131, 135).unwrap_err();
//! assert_eq!(err.kind, FirmwareErrorKind::AcquisitionInProgress);
//! # Ok::<(), digidart::FirmwareError>(())
//! ```

#[cfg(feature = "ascii")]
pub mod ascii;
pub mod device;
pub mod error;
pub mod protocol;
pub mod transport;

#[cfg(feature = "ascii")]
pub use ascii::AsciiResponse;
#[cfg(feature = "ascii")]
pub use device::ChannelWindow;

pub use device::{
    AdcControl, AmplifierControl, BackdoorResponse, BatteryStatus, DetectorMode, DeviceDate,
    DeviceTime, DigiDart, FineGainRange, GateMode, HvControl, HvLimits, HvReading, MdaCoefficients,
    ModelInfo, MonitorReading, NuclideReading, NuclideReportControl, OperatingMode, PeakAlignment,
    Polarity, PoleZeroState, PresetControl, Radix, RoiBounds, SampleThreshold, SampleTrigger,
    ShutdownMode, SmartDetectorInfo, Spectrum, StabilizerControl, StepRange, StoredSpectraControl,
    SystemControl,
};
pub use error::{
    CommandOutcome, DigiDartError, FirmwareError, FirmwareErrorKind, FirmwareWarnings,
    PowerUpAlert, RoundedOutcome, classify_status,
};
pub use protocol::ProtocolClient;
pub use protocol::status::{DeviceStatus, FeatureMask, StateOfHealth};
#[cfg(feature = "serial")]
pub use transport::{SerialConfig, SerialTransport};
#[cfg(feature = "usb")]
pub use transport::{
    DIGIDART_LF_PID, DIGIDART_PID, ORTEC_VID, UsbConfig, UsbDeviceInfo, UsbTransport,
};
pub use transport::{DigiDartModel, RawResponse, RetryPolicy, Transport, TransportKind};

//! Hardware detector drivers, transport links, GPS readers, and mock clients
//! for the `LuRaCs` radiation spectroscopy suite.
//!
//! This crate owns communication with gamma-ray spectrometers and auxiliary
//! positioning devices:
//!
//! - **Detector drivers** ([`devices`]): `RadiaCode` (USB/BLE), `Raysid` (BLE),
//!   ORTEC `digiBase` (USB), ORTEC `digiDART` (USB), ORTEC Detective X (HTTP),
//!   FLIR identiFINDER R400 (TCP/HTTP), and [`MockDevice`] for offline testing.
//! - **Unified driver contract** ([`driver`]): [`DeviceDriver`], [`HvControl`],
//!   [`DeviceInfo`], and [`DeviceError`].
//! - **Transport links** ([`link`]): BLE, USB bulk, TCP, and in-memory mock
//!   byte links with reconnection backoff policies.
//! - **Async polling runtime** ([`runner`]): [`DeviceRunner`], [`DeviceHandle`],
//!   [`DeviceCommand`], [`DeviceEvent`], and [`CancelToken`].
//! - **GPS & discovery**: NMEA-0183 serial/mock GPS ([`Gps`], [`MockGps`],
//!   [`GpsData`]) and USB/BLE auto-detection ([`usb_scan`]).
//!
//! # Examples
//!
//! Connect to a [`MockDevice`] and inspect its metadata and a simulated GPS fix:
//!
//! ```
//! use luracs_clients::{
//!     ConnectionType, DeviceAddress, DeviceDriver, MockDevice, MockGps, PollConfig,
//! };
//!
//! let addr = DeviceAddress::Other("Mock-1".to_string());
//! let dev = MockDevice::new(addr, ConnectionType::Usb);
//! assert_eq!(dev.info().channels, 1024);
//!
//! let cfg = PollConfig::default().sanitized();
//! assert!((cfg.update_loop_delay - 1.0).abs() < f64::EPSILON);
//!
//! let mut gps = MockGps::new();
//! gps.open();
//! assert!(gps.data().valid);
//! ```

#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

mod device_wrapper_base;
pub mod devices;
pub mod driver;
mod gps;
mod gps_data;
pub mod link;
mod mock_client;
mod mock_gps;
pub mod runner;
pub mod usb_scan;

#[allow(unused_imports)]
pub use device_wrapper_base::{
    ConnectionType, DeviceAddress, DeviceState, PollConfig, SettingDescriptor, SettingKind,
    SettingValue, SupportedSetting, WrappedRealTimePackage, WrappedSpectrumPackage,
    WrappedStatusPackage,
};
#[allow(unused_imports)]
pub use devices::{
    ConnectOptions, ConnectedDriver, DeviceKind, connect_device, connect_device_with_options,
    match_driver_to_str, register_driver,
};
#[allow(unused_imports)]
pub use driver::{DeviceDriver, DeviceError, DeviceInfo, HvControl};
pub use gps::*;
#[allow(unused_imports)]
pub use mock_client::*;
#[allow(unused_imports)]
pub use mock_gps::*;
pub use runner::{CancelToken, DeviceCommand, DeviceEvent, DeviceHandle, DeviceRunner};
pub use usb_scan::{UsbDeviceInfo, identify_ble_device, identify_usb_device, scan_usb_devices};

//! Radiation detector drivers, transport links, acquisition runners, and GPS readers.
//!
//! This crate owns hardware communication for all supported gamma-ray spectrometers
//! and auxiliary GPS receivers:
//!
//! - **Detector drivers** ([`devices`]): `RadiaCode` (USB/BLE), `RaySID` (BLE),
//!   ORTEC `digiBASE` / `digiBASE-RH` (USB) & `digiBASE-E` (Ethernet), ORTEC `digiDART` /
//!   `digiDART-LF` (USB & RS-232 serial), ORTEC `Detective-X` & `Detective` family (HTTP/USB),
//!   FLIR `identiFINDER` R400 (TCP/HTTP), and the in-memory [`MockDevice`] simulator.
//! - **Driver abstraction** ([`driver`]): [`DeviceDriver`] and [`HvControl`] traits,
//!   [`DeviceError`], [`DeviceInfo`], dead-time/dose-rate helpers, and [`driver::CpsEstimator`].
//! - **Transport links** ([`link`]): USB, BLE, TCP, and [`link::MockLink`] implementations
//!   of [`link::DeviceLink`] with [`link::ReconnectPolicy`] backoff.
//! - **Acquisition runtime** ([`runner`]): [`DeviceRunner`], [`DeviceHandle`],
//!   [`DeviceCommand`], [`DeviceEvent`], and [`CancelToken`] for background polling.
//! - **GPS & discovery**: NMEA-0183 serial/mock GPS ([`Gps`], [`MockGps`], [`GpsData`],
//!   [`parse_gps`]), serial port enumeration ([`serial_scan`]), and USB/BLE auto-detection
//!   ([`usb_scan`]).
//!
//! # Examples
//!
//! Connect to the built-in [`MockDevice`] and inspect its metadata:
//!
//! ```
//! use luracs_clients::{ConnectionType, DeviceAddress, DeviceDriver, MockDevice};
//!
//! let dev = MockDevice::new(DeviceAddress::Other("Demo".into()), ConnectionType::Usb);
//! assert_eq!(dev.info().name, "Demo");
//! assert_eq!(dev.info().channels, 1024);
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
pub mod serial_scan;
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
pub use serial_scan::{SerialPortInfo, scan_serial_ports, try_scan_serial_ports};
pub use usb_scan::{UsbDeviceInfo, identify_ble_device, identify_usb_device, scan_usb_devices};

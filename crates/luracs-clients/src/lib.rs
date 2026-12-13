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

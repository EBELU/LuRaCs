#![allow(dead_code, reason = "library/protocol API used by tests and staged UI")]

mod device_wrapper_base;
pub mod devices;
pub mod driver;
mod gps;
pub mod link;
mod mock_client;
mod mock_gps;
pub mod runner;

#[allow(unused_imports)]
pub use device_wrapper_base::{
    ConnectionType, DeviceAddress, DeviceState, PollConfig, SupportedSetting,
    WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
#[allow(unused_imports)]
pub use devices::{ConnectedDriver, DeviceKind, connect_device, match_driver_to_str, register_driver};
#[allow(unused_imports)]
pub use driver::{DeviceDriver, DeviceError, DeviceInfo, HvControl};
pub use gps::*;
#[allow(unused_imports)]
pub use mock_client::*;
#[allow(unused_imports)]
pub use mock_gps::*;
pub use runner::{DeviceCommand, DeviceEvent, DeviceHandle, DeviceRunner};

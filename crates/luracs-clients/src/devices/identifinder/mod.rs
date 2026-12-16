//! FLIR `identiFINDER` R400 HTTP API and `SignalR` SSE detector client.

pub mod driver;
pub mod protocol;
#[cfg(test)]
mod tests;

pub use driver::IdentifinderDriver;

use crate::devices::detective_x::normalize_base_url;
use crate::driver::{DeviceDriver, DeviceError};

/// Connects to an `identiFINDER` R400 over HTTP, starts acquisition, and spawns its `SignalR` SSE stream.
///
/// # Errors
///
/// Returns [`DeviceError`] if building the HTTP client fails or the initial `Start` command fails.
pub async fn connect_network(address: &str) -> Result<IdentifinderDriver, DeviceError> {
    let base_url = normalize_base_url(address);
    let name = format!("R400_{address}");
    let driver = IdentifinderDriver::new(base_url, name)?;
    driver.on_reconnect().await?;
    Ok(driver)
}

//! Stateful in-memory mock transports modeling USB `digiBASE` / `digiBASE-RH`
//! and Ethernet `digiBASE-E` wire protocols.
//!
//! Always compiled with zero feature gates so unit and integration tests run cleanly under
//! `--no-default-features` as well as `--all-features`.

mod codec;
mod ethernet;
#[cfg(test)]
mod tests;
mod usb;

pub use ethernet::{MockEthernetTransport, RecordedEthernetExchange};
pub use usb::{MockUsbTransport, RecordedUsbExchange, default_usb_hardware_state_bytes};

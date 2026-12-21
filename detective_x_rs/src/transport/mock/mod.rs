//! Stateful in-memory mock transports modeling USB `Detective-X` / legacy `Detective`-family
//! and network HTTP/JSON `Detective-X` (`/remote/v1/...`) wire protocols.
//!
//! Always compiled with zero feature gates so unit and integration tests run identically
//! under `--no-default-features` and `--all-features`.

mod http;
#[cfg(test)]
mod tests;
mod usb;
mod usb_commands;
mod wire;

pub use http::{MockHttpDoseChannel, MockHttpTransport, RecordedHttpRequest};
pub use usb::{MockUsbTransport, RecordedUsbExchange, UsbExchangeKind};
pub use wire::{default_cooler_status_bytes, default_hprds_bytes, default_vmon3_bytes};

/// Maximum channels per PHA view (`16,384` channels; View 0 is `0..16384`, View 1 is `16384..32768`).
pub const PHA_VIEW_CHANNELS: usize = 0x4000;

/// Total dual-view PHA channel memory (`32,768` channels).
pub const PHA_TOTAL_CHANNELS: usize = PHA_VIEW_CHANNELS * 2;

/// Packed byte length of `CoolerStatus` (`SHOW_VMON_BINARY 9`, `0xC4` bytes).
pub const COOLER_STATUS_LEN: usize = 196;

/// Packed byte length of `VMON3RESPONSE` (`SHOW_VMON_BINARY 3`, `0x5E` bytes).
pub const VMON3_RESPONSE_LEN: usize = 94;

/// Packed byte length of `HPRDSRESP` (`SHOW_HPRDS_BINARY`, `0x2F` bytes).
pub const HPRDS_RESPONSE_LEN: usize = 47;

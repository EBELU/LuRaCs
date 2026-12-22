//! Low-level `RaySID` BLE Transparent UART packet encoders, decoders, and checksums.

mod calibration;
mod commands;
mod decode;
mod spectrum;
mod types;

use uuid::{Uuid, uuid};

pub use calibration::{
    channel_to_kev_piecewise, default_calibration_coefficients, default_channel_energies_kev,
};
pub use commands::{
    build_alarm1_level_packet, build_alarm2_level_packet, build_averaging_level_packet,
    build_ble_mode_packet, build_bool_command, build_button_function_packet,
    build_energy_range_packet, build_factory_reset_settings_packet,
    build_led_flash_duration_packet, build_noise_filter_packet, build_ping_packet,
    build_request_settings_packet, build_reset_dose_packet, build_reset_packet,
    build_spectrum_auto_reset_packet, build_spectrum_detail_packet, build_spectrum_request,
    build_spectrum_request_full, build_tick_sound_type_packet, build_ticks_scale_packet,
    build_tx2_packet,
};
pub use decode::{
    checksum_decode, decode_cps_packet, decode_meta_packet, decode_settings_packet,
    decode_status_packet, is_known_rx_packet_type, verify_cps_checksum, verify_packet_checksum,
    verify_spectrum_checksum,
};
pub use spectrum::{
    SpectrumAccumulator, decode_linear_sync_spectrum_packet, decode_sparse_channel_spectrum_packet,
    decode_spectrum_packet,
};
pub use types::{
    AlarmConfig, AlarmFlags, AveragingLevel, BleMode, ButtonFunction, DecodedCps, DecodedMeta,
    DecodedSettings, DecodedSpectrumChunk, DecodedStatus, EnergyRange, SparseSpectrumEntry,
    SpectrumAutoReset, SpectrumDetail, TickConfig, TickSoundType,
};

/// Nominal `RaySID` reference stabilization threshold (`Source.java:76`, `SpectrumUtils.java:362`).
pub const DEFAULT_CHANNEL_TH_AVG: f64 = 847.0_f64;
/// Upper clamp bound for `channelThAvg` preserving strictly ordered calibration knots across all ranges.
pub const MAX_CHANNEL_TH_AVG: f64 = 880.0_f64;
/// Maximum plausible single-acquisition uptime (`1` year in seconds); rejects uninitialized or corrupted tick words.
pub const MAX_PLAUSIBLE_UPTIME_SECS: f64 = 31_536_000.0_f64;
/// Maximum payload bytes in a TX2 packet (total framed length = `payload + 8 <= 255`).
pub const MAX_TX2_PAYLOAD_LEN: usize = 247;
/// Lower clamp bound for `channelThAvg` preserving strictly ordered calibration knots across all ranges.
pub const MIN_CHANNEL_TH_AVG: f64 = 660.0_f64;
/// Number of MCA channels in a `RaySID` spectrum (`1800`).
pub const NUM_CHANNELS: usize = 1800;
/// Minimum count-rate floor (`counts/s`) surfaced when `RaySID` asserts its radiation overload flag.
pub const OVERLOAD_MIN_CPS: f64 = 1_000_000.0_f64;
/// Minimum ambient dose-rate floor (`µSv/h`) surfaced when `RaySID` asserts its radiation overload flag.
pub const OVERLOAD_MIN_DOSE_USV_H: f64 = 100_000.0_f64;
/// Optional trailing frame delimiter byte emitted after `checksum3` by modern `RaySID` firmware.
pub const PACKET_DELIMITER: u8 = 0x55;
/// BLE GATT notify characteristic UUID (`RX` from peripheral).
pub const RX_UUID: Uuid = uuid!("49535343-1e4d-4bd9-ba61-23c647249616");
/// BLE Microchip Transparent UART service UUID.
pub const SERVICE_UUID: Uuid = uuid!("49535343-fe7d-4ae5-8fa9-9fafd205e455");
/// BLE GATT write characteristic UUID (`TX` to peripheral).
pub const TX_UUID: Uuid = uuid!("49535343-8841-43f4-a8d4-ecbe34729bb3");

fn usize_to_f64(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

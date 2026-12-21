//! System identity, monitors, battery, clock, display, configuration, flash/EEPROM, and
//! maintenance controls.
//!
//! Encodes system opcodes, local compatibility commands, and USB vs. RS-232 wire payload
//! and string-length differences for ORTEC `digiDART` and `digiDART-LF` instruments.

use crate::device::hv::app_data_string_len;
use crate::device::{DigiDart, require_serial, require_usb, std_string_len};
use crate::error::{CommandOutcome, DigiDartError, FirmwareError, classify_status};
use crate::protocol::status::{CONF_MASK, FeatureMask};
use crate::protocol::{opcodes, scaling};
use crate::transport::{DigiDartModel, RetryPolicy, Transport, TransportKind};

const MAX_MONITOR_COUNT: usize = 1_025;

/// Response returned by [`SystemControl::backdoor`] (`BACKDOOR`, opcode `0x0001`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BackdoorResponse {
    /// Non-fatal warnings or power-up alert status accompanying the response.
    pub outcome: CommandOutcome,
    /// Raw 32-bit big-endian result word returned by USB firmware (`None` on RS-232).
    pub value: Option<u32>,
}

/// Battery telemetry collected from the hardware monitor table (`SHOW_MONITOR_*`).
///
/// Neither USB nor RS-232 firmware defines a standalone `SHOW_STATUS_BATTERY` opcode.
/// [`SystemControl::battery_status`] scans `SHOW_MONITOR_MAXIMUM`, `SHOW_MONITOR_LABEL`, and
/// `SHOW_MONITOR_VALUE` for entries whose label contains `"bat"` (ASCII case-insensitive).
/// Callers should also check [`DigiDart::take_power_up_alert`] for
/// [`crate::PowerUpAlert::BatteryDataLost`] (`%003000072`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BatteryStatus {
    /// Monitor readings matching `"bat"` (ASCII case-insensitive).
    pub monitors: Vec<MonitorReading>,
}

/// Calendar date in hardware wire order `(day, month, year_2digit)`.
///
/// Matches `SHOW_DATE` (`0x0068`), `SET_DATE` (`0x002D`), `SHOW_DATE_START` (`0x0069`), and
/// `SET_DATE_START` (`0x002E`), where `mm = [4, 2, 6, 0]` (`day` in `1..=31`, `month` in
/// `1..=12`, 2-digit `year` in `0..=99`). Note that [`SystemControl::set_date`] and
/// [`SystemControl::set_start_date`] take arguments in ISO order `(year, month, day)`, which
/// differs from the `(day, month, year)` field/wire order here.
///
/// Per `digidart-mnl.pdf`, the RTC uses the sliding century window `1988..=2087`:
/// - `88..=99` represents `1988..=1999`.
/// - `0..=87` represents `2000..=2087`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DeviceDate {
    /// Day of month (`1..=31`).
    pub day: u8,
    /// Month of year (`1..=12`).
    pub month: u8,
    /// Two-digit RTC year (`0..=99`, interpreted over `1988..=2087`).
    pub year: u8,
}

impl DeviceDate {
    /// Expands the 2-digit RTC [`Self::year`] using the hardware `1988..=2087` sliding window
    /// (`88..=99` -> `1988..=1999`, `0..=87` -> `2000..=2087`).
    #[must_use]
    pub const fn full_year(self) -> u16 {
        if self.year >= 88 {
            1_900 + self.year as u16
        } else {
            2_000 + self.year as u16
        }
    }
}

/// Time-of-day in hardware wire order `(hour, minute, second)`.
///
/// Matches `SHOW_TIME` (`0x0098`), `SET_TIME` (`0x0053`), `SHOW_TIME_START` (`0x0099`), and
/// `SET_TIME_START` (`0x0054`), where `mm = [3, 5, 5, 0]` (`hour` in `0..=23`, `minute` and
/// `second` in `0..=59`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DeviceTime {
    /// Hour (`0..=23`).
    pub hour: u8,
    /// Minute (`0..=59`).
    pub minute: u8,
    /// Second (`0..=59`).
    pub second: u8,
}

/// Immutable transport, hardware model, and capability summary returned by
/// [`SystemControl::model_info`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ModelInfo {
    /// 128-bit `SHOW_FEATURES` capability mask for this transport and hardware model.
    pub features: FeatureMask,
    /// Hardware model variant (`DigiDart` or `DigiDartLf`).
    pub model: DigiDartModel,
    /// Active physical transport kind (`Usb` or `Serial`).
    pub transport: TransportKind,
}

/// Single hardware monitor entry retrieved via `SHOW_MONITOR_LABEL` (`0x00C2`) and
/// `SHOW_MONITOR_VALUE` (`0x00C3`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MonitorReading {
    /// Monitor index (`0..=1024`).
    pub index: u32,
    /// Human-readable monitor label (e.g., `"Battery Voltage"`).
    pub label: String,
    /// Formatted monitor value string returned by firmware.
    pub value: String,
}

/// Numeric radix reported by `SHOW_RADIX`.
///
/// Both USB and RS-232 wire protocols implement `SHOW_RADIX` locally as `$FBIN\n` and
/// `SET_RADIX_BINARY` as a compatibility no-op.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Radix {
    /// Binary radix (`BIN`).
    Binary,
}

/// Borrowed handle exposing identity, monitors, battery, clock, display, configuration,
/// flash/EEPROM, and maintenance controls.
#[derive(Debug)]
pub struct SystemControl<'client, T: Transport> {
    pub(crate) digi: &'client DigiDart<T>,
}

impl<T: Transport> SystemControl<'_, T> {
    /// Queries an application-defined key/value string (`SHOW_DATA_APPLICATION`, `0x0067`).
    ///
    /// Uses a 180-byte response payload on USB and a 126-byte payload on RS-232.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `key` contains an embedded NUL byte, or
    /// transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn app_data(&self, key: &str) -> Result<String, DigiDartError> {
        let max_len = app_data_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string_with_str(opcodes::SHOW_DATA_APPLICATION, key, max_len)
            .await
    }

    /// Queries whether autoloop mode is enabled (USB only, `SHOW_AUTOLOOP`, `0x0124`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on RS-232, or transport, protocol, or
    /// firmware errors on USB.
    #[tracing::instrument(skip(self))]
    pub async fn autoloop(&self) -> Result<bool, DigiDartError> {
        require_usb(self.digi.transport_kind(), "SHOW_AUTOLOOP (0x0124)")?;
        Ok(self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_AUTOLOOP)
            .await?
            != 0)
    }

    /// Queries the special autoloop flag (USB only, `SHOW_AUTOLOOP_SPECIAL`, `0x0127`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on RS-232, or transport, protocol, or
    /// firmware errors on USB.
    #[tracing::instrument(skip(self))]
    pub async fn autoloop_special(&self) -> Result<bool, DigiDartError> {
        require_usb(self.digi.transport_kind(), "SHOW_AUTOLOOP_SPECIAL (0x0127)")?;
        Ok(self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_AUTOLOOP_SPECIAL)
            .await?
            != 0)
    }

    /// Sends a low-level diagnostic `BACKDOOR` command (`0x0001`).
    ///
    /// Transport wire encoding differs by transport:
    /// - On USB, sends `(arg0, arg1)` as two `u32_be` words (`arg2` is unused) and reads a
    ///   `u32_be` response word (`value: Some(word)`).
    /// - On RS-232, sends `(arg0, arg1, arg2)` as three `u32_be` words and returns status only
    ///   (`value: None`).
    ///
    /// # Warning
    /// Undocumented vendor diagnostic/backdoor opcode. Arbitrary writes can hang, misconfigure,
    /// or permanently corrupt device state. Uses [`RetryPolicy::Never`] and invalidates the local
    /// `SHOW_SPECTRUM_RAW` block cache.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn backdoor(
        &self,
        arg0: u8,
        arg1: u32,
        arg2: u32,
    ) -> Result<BackdoorResponse, DigiDartError> {
        let kind = self.digi.transport_kind();
        let mut proto = self.digi.lock_protocol().await;
        let result = match kind {
            TransportKind::Usb => {
                let mut payload = [0_u8; 8];
                payload[0..4].copy_from_slice(&u32::from(arg0).to_be_bytes());
                payload[4..8].copy_from_slice(&arg1.to_be_bytes());
                match proto
                    .raw_exchange(opcodes::BACKDOOR, &payload, 4, RetryPolicy::Never)
                    .await
                {
                    Ok(resp) => match classify_status(resp.macro_code, resp.micro_code) {
                        Ok(outcome) => {
                            if let Some(word_bytes) = resp
                                .payload
                                .get(..4)
                                .and_then(|slice| <[u8; 4]>::try_from(slice).ok())
                            {
                                Ok(BackdoorResponse {
                                    outcome,
                                    value: Some(u32::from_be_bytes(word_bytes)),
                                })
                            } else {
                                Err(DigiDartError::Protocol(format!(
                                    "short BACKDOOR response payload: expected at least 4 bytes, got {}",
                                    resp.payload.len()
                                )))
                            }
                        }
                        Err(fw) => Err(DigiDartError::Firmware(fw)),
                    },
                    Err(err) => Err(err),
                }
            }
            TransportKind::Serial => proto
                .cmd_3u32(
                    opcodes::BACKDOOR,
                    u32::from(arg0),
                    arg1,
                    arg2,
                    RetryPolicy::Never,
                )
                .await
                .map(|outcome| BackdoorResponse {
                    outcome,
                    value: None,
                }),
        };
        proto.clear_sample_block_cache();
        result
    }

    /// Collects battery-related monitor readings by scanning `SHOW_MONITOR_MAXIMUM`,
    /// `SHOW_MONITOR_LABEL`, and `SHOW_MONITOR_VALUE`.
    ///
    /// Neither USB nor RS-232 firmware defines a standalone `SHOW_STATUS_BATTERY`
    /// opcode. This method holds the protocol lock across the scan and retains every monitor
    /// whose label contains `"bat"` (ASCII case-insensitive). Also check
    /// [`DigiDart::take_power_up_alert`] for [`crate::PowerUpAlert::BatteryDataLost`].
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if firmware reports more than `1025` monitors,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn battery_status(&self) -> Result<BatteryStatus, DigiDartError> {
        let max_len = monitor_string_len(self.digi.transport_kind());
        let monitors = {
            let mut proto = self.digi.lock_protocol().await;
            let count_raw = proto
                .query_u32(opcodes::SHOW_MONITOR_MAXIMUM)
                .await?
                .cast_signed();
            if count_raw < 0_i32 {
                return Err(DigiDartError::Protocol(format!(
                    "negative monitor count {count_raw}"
                )));
            }
            if count_raw == 0_i32 {
                return Ok(BatteryStatus::default());
            }
            let count = usize::try_from(count_raw).map_err(|_err| {
                DigiDartError::InvalidParameter(format!("monitor count {count_raw} exceeds usize"))
            })?;
            if count > MAX_MONITOR_COUNT {
                return Err(DigiDartError::InvalidParameter(format!(
                    "monitor count {count} exceeds maximum {MAX_MONITOR_COUNT}"
                )));
            }
            let mut collected = Vec::new();
            for idx in 0..count {
                let index = u32::try_from(idx).map_err(|_err| {
                    DigiDartError::InvalidParameter(format!("monitor index {idx} exceeds u32"))
                })?;
                let label = proto
                    .query_string_with_arg(opcodes::SHOW_MONITOR_LABEL, index, max_len)
                    .await?;
                if label.to_ascii_lowercase().contains("bat") {
                    let value = proto
                        .query_string_with_arg(opcodes::SHOW_MONITOR_VALUE, index, max_len)
                        .await?;
                    collected.push(MonitorReading {
                        index,
                        label,
                        value,
                    });
                }
            }
            drop(proto);
            collected
        };
        Ok(BatteryStatus { monitors })
    }

    /// Closes the firmware flash file stream with checksum `crc` (`CLOSE_FILE_FLASH`, `0x0009`).
    ///
    /// # Warning
    /// Finalizes a low-level flash file write operation; passing an invalid CRC can leave flash
    /// data rejected or corrupt. Uses [`RetryPolicy::Never`] and invalidates the local
    /// `SHOW_SPECTRUM_RAW` block cache.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn close_file_flash(&self, crc: u16) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let result = proto
            .cmd_u32(
                opcodes::CLOSE_FILE_FLASH,
                u32::from(crc),
                RetryPolicy::Never,
            )
            .await;
        proto.clear_sample_block_cache();
        result
    }

    /// Queries the instrument configuration record (`SHOW_CONFIGURATION`, `0x0061`).
    ///
    /// Follows the USB vs. RS-232 wire format:
    /// - On USB, sends `0_u32_be` and reads a 128-byte payload (130 bytes total).
    /// - On RS-232, sends an empty payload and reads a 96-byte payload (98 bytes total).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn configuration(&self) -> Result<String, DigiDartError> {
        let kind = self.digi.transport_kind();
        let mut proto = self.digi.lock_protocol().await;
        match kind {
            TransportKind::Usb => {
                proto
                    .query_string_with_arg(
                        opcodes::SHOW_CONFIGURATION,
                        0,
                        opcodes::STRING_LEN_STD_USB,
                    )
                    .await
            }
            TransportKind::Serial => {
                proto
                    .query_string(
                        opcodes::SHOW_CONFIGURATION,
                        opcodes::STRING_LEN_CONFIG_SERIAL,
                    )
                    .await
            }
        }
    }

    /// Queries the number of stored configuration slots (`SHOW_CONFIGURATION_COUNT`, `0x010A`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn configuration_count(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_CONFIGURATION_COUNT)
            .await
    }

    /// Queries the identifier string of stored configuration `slot` (`SHOW_CONFIGURATION_ID`,
    /// `0x010D`, `0..=255`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn configuration_id(&self, slot: u8) -> Result<String, DigiDartError> {
        let max_len = std_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string_with_arg(opcodes::SHOW_CONFIGURATION_ID, u32::from(slot), max_len)
            .await
    }

    /// Queries the active configuration label (`SHOW_CONFIGURATION_LABEL`, `0x0110`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn configuration_label(&self) -> Result<String, DigiDartError> {
        let max_len = std_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string(opcodes::SHOW_CONFIGURATION_LABEL, max_len)
            .await
    }

    /// Returns the static `CONF_MASK` constant (`[0x7FFF_FFFF, 0x8000_0000]`) without wire traffic.
    #[must_use]
    pub const fn configuration_mask(&self) -> [u32; 2] {
        CONF_MASK
    }

    /// Queries the special configuration flag (`SHOW_CONFIGURATION_SPECIAL`, `0x0108`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn configuration_special(&self) -> Result<bool, DigiDartError> {
        Ok(self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_CONFIGURATION_SPECIAL)
            .await?
            != 0)
    }

    /// Queries the UART configuration string (`SHOW_CONFIGURATION_UART`, `0x0063`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn configuration_uart(&self) -> Result<String, DigiDartError> {
        let max_len = std_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string(opcodes::SHOW_CONFIGURATION_UART, max_len)
            .await
    }

    /// Queries the instrument real-time clock date (`SHOW_DATE`, `0x0068`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn date(&self) -> Result<DeviceDate, DigiDartError> {
        let words = self
            .digi
            .lock_protocol()
            .await
            .query_3u32(opcodes::SHOW_DATE)
            .await?;
        decode_date("SHOW_DATE", words)
    }

    /// Queries the firmware debug bitmask (`SHOW_DEBUG`, `0x006A`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn debug_flags(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_DEBUG)
            .await
    }

    /// Unsupported on `digiDART` / `digiDART-LF` (no `SHOW_DISPLAY` opcode exists).
    ///
    /// Neither USB nor RS-232 firmware exposes a `SHOW_DISPLAY` command.
    ///
    /// # Errors
    /// Always returns [`DigiDartError::UnsupportedModel`].
    #[tracing::instrument(skip(self))]
    pub async fn display_enabled(&self) -> Result<bool, DigiDartError> {
        Err(DigiDartError::UnsupportedModel(
            "SHOW_DISPLAY is not supported on digiDART/digiDART-LF (no firmware opcode exists)"
                .into(),
        ))
    }

    /// Queries nuclide identification count for `index` (`SHOW_DOIDENT_COUNT`, `0x016D`, RS-232
    /// only).
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on USB, or transport, protocol, or firmware
    /// errors on RS-232.
    #[tracing::instrument(skip(self))]
    pub async fn do_ident_count(&self, index: u8) -> Result<u32, DigiDartError> {
        require_serial(self.digi.transport_kind(), "SHOW_DOIDENT_COUNT (0x016D)")?;
        self.digi
            .lock_protocol()
            .await
            .query_u32_with_arg(opcodes::SHOW_DOIDENT_COUNT, u32::from(index))
            .await
    }

    /// Queries nuclide identification status entry `index` (`SHOW_DOIDENT`, `0x016C`, RS-232 only,
    /// 128-byte string payload / 130 bytes total).
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on USB, or transport, protocol, or firmware
    /// errors on RS-232.
    #[tracing::instrument(skip(self))]
    pub async fn do_ident_status(&self, index: u8) -> Result<String, DigiDartError> {
        require_serial(self.digi.transport_kind(), "SHOW_DOIDENT (0x016C)")?;
        self.digi
            .lock_protocol()
            .await
            .query_string_with_arg(
                opcodes::SHOW_DOIDENT,
                u32::from(index),
                opcodes::STRING_LEN_DOIDENT_SERIAL,
            )
            .await
    }

    /// Unsupported stub matching `EEPROM` (`177`).
    ///
    /// # Warning
    /// Low-level EEPROM access; neither USB nor RS-232 firmware exposes an opcode for `EEPROM`.
    /// Never retried.
    ///
    /// # Errors
    /// Always returns [`DigiDartError::Firmware`] with `macro_code = 131, micro_code = 133`
    /// (`UnsupportedCommand`).
    #[tracing::instrument(skip(self, _data))]
    pub async fn eeprom(&self, _data: &[u8]) -> Result<CommandOutcome, DigiDartError> {
        Err(unsupported_stub())
    }

    /// Erases stored configuration `slot` (`ERASE_CONFIGURATION`, `0x010E`, `0..=255`).
    ///
    /// # Warning
    /// Permanently deletes the stored configuration slot in non-volatile storage. Uses
    /// [`RetryPolicy::Never`].
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn erase_configuration(&self, slot: u8) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(
                opcodes::ERASE_CONFIGURATION,
                u32::from(slot),
                RetryPolicy::Never,
            )
            .await
    }

    /// Erases all stored configuration slots (`ERASE_CONFIGURATION_ALL`, `0x010F`).
    ///
    /// # Warning
    /// Permanently deletes **all** stored configuration slots in non-volatile storage. Uses
    /// [`RetryPolicy::Never`].
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn erase_configuration_all(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::ERASE_CONFIGURATION_ALL, RetryPolicy::Never)
            .await
    }

    /// Unsupported stub matching `ERASE_FILE_FLASH` (`179`).
    ///
    /// # Warning
    /// Destructive flash erase operation; neither USB nor RS-232 firmware exposes an opcode
    /// for `ERASE_FILE_FLASH`. Never retried.
    ///
    /// # Errors
    /// Always returns [`DigiDartError::Firmware`] with `macro_code = 131, micro_code = 133`
    /// (`UnsupportedCommand`).
    #[tracing::instrument(skip(self))]
    pub async fn erase_file_flash(&self) -> Result<CommandOutcome, DigiDartError> {
        Err(unsupported_stub())
    }

    /// Erases the full internal flash array (`ERASE_FLASH_FULL`, `0x00B6`).
    ///
    /// # Warning
    /// **Destructive:** Permanently erases all flash-backed stored spectra and configuration data.
    /// Uses [`RetryPolicy::Never`] and invalidates the local `SHOW_SPECTRUM_RAW` block cache.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn erase_flash_full(&self) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let result = proto
            .cmd_0(opcodes::ERASE_FLASH_FULL, RetryPolicy::Never)
            .await;
        proto.clear_sample_block_cache();
        result
    }

    /// Returns the 128-bit `SHOW_FEATURES` capability mask without sending wire traffic.
    ///
    /// Matches `DigiDart` (41 bits), `DigiDartLf` (39 bits), and `RS-232` (42 bits, including
    /// `MIOFEAT_DOWNLOAD` bit 32).
    #[must_use]
    pub const fn features(&self) -> FeatureMask {
        FeatureMask::for_target(self.digi.transport_kind(), self.digi.model())
    }

    /// Re-initializes instrument firmware state (`INITIALIZE`, `0x001D`).
    ///
    /// # Warning
    /// Resets volatile instrument parameters and clears pole-zero / optimization status flags.
    /// Uses [`RetryPolicy::Never`] and invalidates the local `SHOW_SPECTRUM_RAW` block cache.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn initialize(&self) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let result = proto.cmd_0(opcodes::INITIALIZE, RetryPolicy::Never).await;
        proto.clear_sample_block_cache();
        result
    }

    /// Queries the signed logic/FPGA version word (`SHOW_VERSION_LOGIC`, `0x009F`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn logic_version(&self) -> Result<i32, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_VERSION_LOGIC)
            .await?;
        Ok(raw.cast_signed())
    }

    /// Unsupported stub matching `SHOW_MARKER` (`130`).
    ///
    /// # Errors
    /// Always returns [`DigiDartError::Firmware`] with `macro_code = 131, micro_code = 133`
    /// (`UnsupportedCommand`).
    #[tracing::instrument(skip(self))]
    pub async fn marker(&self) -> Result<u32, DigiDartError> {
        Err(unsupported_stub())
    }

    /// Returns immutable transport, hardware model, and capability metadata without wire traffic.
    #[must_use]
    pub const fn model_info(&self) -> ModelInfo {
        let transport = self.digi.transport_kind();
        let model = self.digi.model();
        ModelInfo {
            features: FeatureMask::for_target(transport, model),
            model,
            transport,
        }
    }

    /// Queries the number of hardware monitors (`SHOW_MONITOR_MAXIMUM`, `0x00C1`, signed `i32`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn monitor_count(&self) -> Result<i32, DigiDartError> {
        let raw = self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_MONITOR_MAXIMUM)
            .await?;
        Ok(raw.cast_signed())
    }

    /// Queries the label string for monitor `index` (`SHOW_MONITOR_LABEL`, `0x00C2`, `0..=1024`).
    ///
    /// Uses a 128-byte response payload on USB and a 64-byte payload on RS-232.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `index > 1024`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn monitor_label(&self, index: u32) -> Result<String, DigiDartError> {
        validate_monitor_index(index)?;
        let max_len = monitor_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string_with_arg(opcodes::SHOW_MONITOR_LABEL, index, max_len)
            .await
    }

    /// Queries the formatted value string for monitor `index` (`SHOW_MONITOR_VALUE`, `0x00C3`, `0..=1024`).
    ///
    /// Uses a 128-byte response payload on USB and a 64-byte payload on RS-232.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `index > 1024`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn monitor_value(&self, index: u32) -> Result<String, DigiDartError> {
        validate_monitor_index(index)?;
        let max_len = monitor_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string_with_arg(opcodes::SHOW_MONITOR_VALUE, index, max_len)
            .await
    }

    /// Opens the firmware flash file stream (`OPEN_FILE_FLASH`, `0x0022`).
    ///
    /// # Warning
    /// Low-level flash-programming command. Misuse can corrupt stored files or firmware state.
    /// Uses [`RetryPolicy::Never`].
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn open_file_flash(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::OPEN_FILE_FLASH, RetryPolicy::Never)
            .await
    }

    /// Powers off the instrument (`OFF`, `0x0112`).
    ///
    /// # Warning
    /// Immediately powers down the unit, terminating communication and any active acquisition.
    /// Uses [`RetryPolicy::Never`] and invalidates the local `SHOW_SPECTRUM_RAW` block cache.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn power_off(&self) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let result = proto.cmd_0(opcodes::OFF, RetryPolicy::Never).await;
        proto.clear_sample_block_cache();
        result
    }

    /// Returns the hardcoded binary radix (`SHOW_RADIX` is local `$FBIN\n`, zero wire traffic).
    #[must_use]
    pub const fn radix(&self) -> Radix {
        Radix::Binary
    }

    /// Loads stored configuration `slot` (`READ_CONFIGURATION`, `0x010B`, `0..=255`).
    ///
    /// # Warning
    /// Overwrites active instrument settings with the stored configuration slot. Uses
    /// [`RetryPolicy::Never`] and invalidates the local `SHOW_SPECTRUM_RAW` block cache.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn read_configuration(&self, slot: u8) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let result = proto
            .cmd_u32(
                opcodes::READ_CONFIGURATION,
                u32::from(slot),
                RetryPolicy::Never,
            )
            .await;
        proto.clear_sample_block_cache();
        result
    }

    /// Unsupported stub matching `READ_FILE_FLASH` (`178`).
    ///
    /// # Warning
    /// Low-level flash read operation; neither USB nor RS-232 firmware exposes an opcode
    /// for `READ_FILE_FLASH`. Never retried.
    ///
    /// # Errors
    /// Always returns [`DigiDartError::Firmware`] with `macro_code = 131, micro_code = 133`
    /// (`UnsupportedCommand`).
    #[tracing::instrument(skip(self, _offset, _len))]
    pub async fn read_file_flash(
        &self,
        _offset: u32,
        _len: usize,
    ) -> Result<Vec<u8>, DigiDartError> {
        Err(unsupported_stub())
    }

    /// Returns the hardcoded remote mode flag (`SHOW_REMOTE` is local `$IF\n`, zero wire traffic).
    #[must_use]
    pub const fn remote_enabled(&self) -> bool {
        false
    }

    /// Performs a hardware/firmware reset (`RESET`, `0x0025`).
    ///
    /// # Warning
    /// Reboots or resets the instrument, interrupting any active acquisition and dropping volatile
    /// state. Uses [`RetryPolicy::Never`] and invalidates the local `SHOW_SPECTRUM_RAW` block
    /// cache.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn reset(&self) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let result = proto.cmd_0(opcodes::RESET, RetryPolicy::Never).await;
        proto.clear_sample_block_cache();
        result
    }

    /// Local compatibility no-op matching `RESET_REMOTE` (zero wire traffic).
    #[must_use]
    pub fn reset_remote(&self) -> CommandOutcome {
        CommandOutcome::default()
    }

    /// Queries the special RS-232 compatibility flag (`SHOW_RS232_SPECIAL`, `0x0103`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn rs232_special(&self) -> Result<bool, DigiDartError> {
        Ok(self
            .digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_RS232_SPECIAL)
            .await?
            != 0)
    }

    /// Executes firmware selftest diagnostics selected by `mask` (`TEST`, `0x00AC`, `0..=255`).
    ///
    /// # Warning
    /// Hardware diagnostics can overwrite active memory and interrupt acquisition. Uses
    /// [`RetryPolicy::Never`] and invalidates the local `SHOW_SPECTRUM_RAW` block cache.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors (for example, `SelftestFailure`).
    #[tracing::instrument(skip(self))]
    pub async fn selftest(&self, mask: u8) -> Result<CommandOutcome, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        let result = proto
            .cmd_u32(opcodes::TEST, u32::from(mask), RetryPolicy::Never)
            .await;
        proto.clear_sample_block_cache();
        result
    }

    /// Returns the instrument serial number.
    ///
    /// - On USB, returns the transport-native USB string descriptor with **zero** wire traffic
    ///   when present; if absent on a custom transport, falls back to firmware `SHOW_SNUM`
    ///   (`0x0092`, 8-byte payload / 10 bytes total).
    /// - On RS-232, always queries remote `SHOW_SNUM` (`0x0092`, 8-byte payload / 10 bytes total).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors if the remote query fails.
    #[tracing::instrument(skip(self))]
    pub async fn serial_number(&self) -> Result<String, DigiDartError> {
        let mut proto = self.digi.lock_protocol().await;
        if proto.kind() == TransportKind::Usb
            && let Some(serial) = proto.transport_serial_number()
        {
            return Ok(serial.to_owned());
        }
        let result = proto
            .query_string(opcodes::SHOW_SNUM_SERIAL, opcodes::STRING_LEN_SNUM_SERIAL)
            .await;
        drop(proto);
        result
    }

    /// Stores an application-defined key/value string (`SET_DATA_APPLICATION`, `0x002C`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `key` or `value` contains an embedded NUL
    /// byte, or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_app_data(
        &self,
        key: &str,
        value: &str,
    ) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_2strings(
                opcodes::SET_DATA_APPLICATION,
                key,
                value,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the special autoloop flag (USB only, `SET_AUTOLOOP_SPECIAL`, `0x0128`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on RS-232, or transport, protocol, or
    /// firmware errors on USB.
    #[tracing::instrument(skip(self))]
    pub async fn set_autoloop_special(
        &self,
        enabled: bool,
    ) -> Result<CommandOutcome, DigiDartError> {
        require_usb(self.digi.transport_kind(), "SET_AUTOLOOP_SPECIAL (0x0128)")?;
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(
                opcodes::SET_AUTOLOOP_SPECIAL,
                u32::from(enabled),
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the active configuration label (`SET_CONFIGURATION_LABEL`, `0x0111`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `label` contains an embedded NUL byte,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_configuration_label(
        &self,
        label: &str,
    ) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_string(
                opcodes::SET_CONFIGURATION_LABEL,
                label,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the special configuration flag (`SET_CONFIGURATION_SPECIAL`, `0x0107`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_configuration_special(
        &self,
        enabled: bool,
    ) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(
                opcodes::SET_CONFIGURATION_SPECIAL,
                u32::from(enabled),
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the instrument real-time clock date (`SET_DATE`, `0x002D`).
    ///
    /// Note the parameter order is `(year, month, day)` (unlike [`DeviceDate`]'s
    /// `(day, month, year)` fields and wire order). Accepts `year` as either a raw 2-digit
    /// hardware year (`0..=99`) or a 4-digit year in the `digidart-mnl.pdf` sliding RTC window
    /// `1988..=2087` (`1988..=1999` -> `88..=99`, `2000..=2087` -> `0..=87`). Encodes arguments
    /// on the wire in the verified `(day, month, year_2digit)` order matching `mm = [4, 2, 6, 0]`.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if any component is out of range (including
    /// years outside `0..=99` and `1988..=2087`), or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_date(
        &self,
        year: u16,
        month: u8,
        day: u8,
    ) -> Result<CommandOutcome, DigiDartError> {
        let (day_word, month_word, year_word) = validate_date_args(year, month, day)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_3u32(
                opcodes::SET_DATE,
                day_word,
                month_word,
                year_word,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the firmware debug bitmask (`SET_DEBUG`, `0x002F`, `0..=255`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_debug_flags(&self, flags: u8) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_DEBUG, u32::from(flags), RetryPolicy::WriteOnly)
            .await
    }

    /// Enables or disables the front-panel LCD display (`ENABLE_DISPLAY` `0x00D9` /
    /// `DISABLE_DISPLAY` `0x00D8`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_display_enabled(
        &self,
        enabled: bool,
    ) -> Result<CommandOutcome, DigiDartError> {
        let opcode = if enabled {
            opcodes::ENABLE_DISPLAY
        } else {
            opcodes::DISABLE_DISPLAY
        };
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcode, RetryPolicy::WriteOnly)
            .await
    }

    /// Sets the front-panel marker channel (`SET_MARKER`, `0x0041`, valid `0..=32_767`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `channel > 32_767`, or transport, protocol,
    /// or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_marker(&self, channel: u32) -> Result<CommandOutcome, DigiDartError> {
        if !scaling::validate_minmax(8, f64::from(channel)) {
            return Err(DigiDartError::InvalidParameter(format!(
                "marker channel {channel} out of bounds (expected 0..=32767)"
            )));
        }
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(opcodes::SET_MARKER, channel, RetryPolicy::WriteOnly)
            .await
    }

    /// Local compatibility no-op matching `SET_RADIX_BINARY` (zero wire traffic).
    #[must_use]
    pub fn set_radix(&self, _radix: Radix) -> CommandOutcome {
        CommandOutcome::default()
    }

    /// Local compatibility no-op matching `ENABLE_REMOTE` / `DISABLE_REMOTE` (zero wire traffic).
    #[must_use]
    pub fn set_remote_enabled(&self, _enabled: bool) -> CommandOutcome {
        CommandOutcome::default()
    }

    /// Sets the special RS-232 compatibility flag (`SET_RS232_SPECIAL`, `0x0102`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_rs232_special(&self, enabled: bool) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(
                opcodes::SET_RS232_SPECIAL,
                u32::from(enabled),
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Programs the instrument serial number (`SET_SNUM`, `0x004F`).
    ///
    /// On USB, `UsbTransport`'s cached descriptor returned by [`Self::serial_number`] is not
    /// refreshed after `SET_SNUM`; reconnect to observe the updated USB string descriptor.
    ///
    /// # Warning
    /// Writes permanent instrument identity metadata and uses [`RetryPolicy::Never`]. Only invoke
    /// during authorized factory servicing or provisioning.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `serial` contains an embedded NUL byte,
    /// or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_serial_number(&self, serial: &str) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_string(opcodes::SET_SNUM, serial, RetryPolicy::Never)
            .await
    }

    /// Sets the acquisition start date (`SET_DATE_START`, `0x002E`).
    ///
    /// Accepts `year` in `0..=99` or the `digidart-mnl.pdf` sliding RTC window `1988..=2087`
    /// (`1988..=1999` -> `88..=99`, `2000..=2087` -> `0..=87`) and encodes
    /// `(day, month, year_2digit)` on the wire matching `mm = [4, 2, 6, 0]`.
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if any component is out of range (including
    /// years outside `0..=99` and `1988..=2087`), or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_start_date(
        &self,
        year: u16,
        month: u8,
        day: u8,
    ) -> Result<CommandOutcome, DigiDartError> {
        let (day_word, month_word, year_word) = validate_date_args(year, month, day)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_3u32(
                opcodes::SET_DATE_START,
                day_word,
                month_word,
                year_word,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the acquisition start time (`SET_TIME_START`, `0x0054`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `hour > 23`, `minute > 59`, or
    /// `second > 59`, or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_start_time(
        &self,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Result<CommandOutcome, DigiDartError> {
        let (hour_word, minute_word, second_word) = validate_time_args(hour, minute, second)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_3u32(
                opcodes::SET_TIME_START,
                hour_word,
                minute_word,
                second_word,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the firmware test mode (`SET_MODE_TEST`, `0x0043`, `0..=255`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_test_mode(&self, mode: u8) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_u32(
                opcodes::SET_MODE_TEST,
                u32::from(mode),
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Sets the instrument real-time clock time (`SET_TIME`, `0x0053`).
    ///
    /// # Errors
    /// Returns [`DigiDartError::InvalidParameter`] if `hour > 23`, `minute > 59`, or
    /// `second > 59`, or transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn set_time(
        &self,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Result<CommandOutcome, DigiDartError> {
        let (hour_word, minute_word, second_word) = validate_time_args(hour, minute, second)?;
        self.digi
            .lock_protocol()
            .await
            .cmd_3u32(
                opcodes::SET_TIME,
                hour_word,
                minute_word,
                second_word,
                RetryPolicy::WriteOnly,
            )
            .await
    }

    /// Queries the acquisition start date (`SHOW_DATE_START`, `0x0069`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn start_date(&self) -> Result<DeviceDate, DigiDartError> {
        let words = self
            .digi
            .lock_protocol()
            .await
            .query_3u32(opcodes::SHOW_DATE_START)
            .await?;
        decode_date("SHOW_DATE_START", words)
    }

    /// Starts nuclide identification (`START_DOIDENT`, `0x016B`, RS-232 only).
    ///
    /// # Errors
    /// Returns [`DigiDartError::UnsupportedModel`] on USB, or transport, protocol, or firmware
    /// errors on RS-232.
    #[tracing::instrument(skip(self))]
    pub async fn start_do_ident(&self) -> Result<CommandOutcome, DigiDartError> {
        require_serial(self.digi.transport_kind(), "START_DOIDENT (0x016B)")?;
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::START_DOIDENT, RetryPolicy::WriteOnly)
            .await
    }

    /// Queries the acquisition start time (`SHOW_TIME_START`, `0x0099`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn start_time(&self) -> Result<DeviceTime, DigiDartError> {
        let words = self
            .digi
            .lock_protocol()
            .await
            .query_3u32(opcodes::SHOW_TIME_START)
            .await?;
        decode_time("SHOW_TIME_START", words)
    }

    /// Queries the firmware test mode (`SHOW_MODE_TEST`, `0x0084`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn test_mode(&self) -> Result<u32, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .query_u32(opcodes::SHOW_MODE_TEST)
            .await
    }

    /// Queries the instrument real-time clock time (`SHOW_TIME`, `0x0098`).
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn time(&self) -> Result<DeviceTime, DigiDartError> {
        let words = self
            .digi
            .lock_protocol()
            .await
            .query_3u32(opcodes::SHOW_TIME)
            .await?;
        decode_time("SHOW_TIME", words)
    }

    /// Queries the firmware version string (`SHOW_VERSION`, `0x009E`).
    ///
    /// Uses a 128-byte response payload on USB and a 32-byte payload on RS-232.
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn version(&self) -> Result<String, DigiDartError> {
        let max_len = std_string_len(self.digi.transport_kind());
        self.digi
            .lock_protocol()
            .await
            .query_string(opcodes::SHOW_VERSION, max_len)
            .await
    }

    /// Saves the active instrument configuration to non-volatile storage (`WRITE_CONFIGURATION`,
    /// `0x010C`).
    ///
    /// # Warning
    /// Modifies non-volatile flash/configuration storage and uses [`RetryPolicy::Never`].
    ///
    /// # Errors
    /// Returns transport, protocol, or firmware errors.
    #[tracing::instrument(skip(self))]
    pub async fn write_configuration(&self) -> Result<CommandOutcome, DigiDartError> {
        self.digi
            .lock_protocol()
            .await
            .cmd_0(opcodes::WRITE_CONFIGURATION, RetryPolicy::Never)
            .await
    }

    /// Unsupported stub matching `WRITE_FILE_FLASH` (`176`).
    ///
    /// # Warning
    /// Flash write operation; neither USB nor RS-232 firmware exposes an opcode for
    /// `WRITE_FILE_FLASH`. Never retried.
    ///
    /// # Errors
    /// Always returns [`DigiDartError::Firmware`] with `macro_code = 131, micro_code = 133`
    /// (`UnsupportedCommand`).
    #[tracing::instrument(skip(self, _data))]
    pub async fn write_file_flash(&self, _data: &[u8]) -> Result<CommandOutcome, DigiDartError> {
        Err(unsupported_stub())
    }
}

fn decode_date(label: &str, words: (u32, u32, u32)) -> Result<DeviceDate, DigiDartError> {
    let day = u8::try_from(words.0).map_err(|_err| {
        DigiDartError::Protocol(format!("{label} day word {} exceeds u8", words.0))
    })?;
    let month = u8::try_from(words.1).map_err(|_err| {
        DigiDartError::Protocol(format!("{label} month word {} exceeds u8", words.1))
    })?;
    let year = u8::try_from(words.2).map_err(|_err| {
        DigiDartError::Protocol(format!("{label} year word {} exceeds u8", words.2))
    })?;
    Ok(DeviceDate { day, month, year })
}

fn decode_time(label: &str, words: (u32, u32, u32)) -> Result<DeviceTime, DigiDartError> {
    let hour = u8::try_from(words.0).map_err(|_err| {
        DigiDartError::Protocol(format!("{label} hour word {} exceeds u8", words.0))
    })?;
    let minute = u8::try_from(words.1).map_err(|_err| {
        DigiDartError::Protocol(format!("{label} minute word {} exceeds u8", words.1))
    })?;
    let second = u8::try_from(words.2).map_err(|_err| {
        DigiDartError::Protocol(format!("{label} second word {} exceeds u8", words.2))
    })?;
    Ok(DeviceTime {
        hour,
        minute,
        second,
    })
}

const fn monitor_string_len(kind: TransportKind) -> usize {
    match kind {
        TransportKind::Usb => opcodes::STRING_LEN_STD_USB,
        TransportKind::Serial => opcodes::STRING_LEN_MONITOR_SERIAL,
    }
}

const fn unsupported_stub() -> DigiDartError {
    DigiDartError::Firmware(FirmwareError::new(131, 133))
}

fn validate_date_args(year: u16, month: u8, day: u8) -> Result<(u32, u32, u32), DigiDartError> {
    let year_2digit = match year {
        0..=99 => year,
        1_988..=1_999 => year.saturating_sub(1_900),
        2_000..=2_087 => year.saturating_sub(2_000),
        _ => {
            return Err(DigiDartError::InvalidParameter(format!(
                "year {year} out of bounds (expected 0..=99 or 1988..=2087)"
            )));
        }
    };
    if !scaling::validate_minmax(2, f64::from(month)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "month {month} out of bounds (expected 1..=12)"
        )));
    }
    if !scaling::validate_minmax(4, f64::from(day)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "day {day} out of bounds (expected 1..=31)"
        )));
    }
    Ok((u32::from(day), u32::from(month), u32::from(year_2digit)))
}

fn validate_monitor_index(index: u32) -> Result<(), DigiDartError> {
    if !scaling::validate_minmax(25, f64::from(index)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "monitor index {index} out of bounds (expected 0..=1024)"
        )));
    }
    Ok(())
}

fn validate_time_args(hour: u8, minute: u8, second: u8) -> Result<(u32, u32, u32), DigiDartError> {
    if !scaling::validate_minmax(3, f64::from(hour)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "hour {hour} out of bounds (expected 0..=23)"
        )));
    }
    if !scaling::validate_minmax(5, f64::from(minute)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "minute {minute} out of bounds (expected 0..=59)"
        )));
    }
    if !scaling::validate_minmax(5, f64::from(second)) {
        return Err(DigiDartError::InvalidParameter(format!(
            "second {second} out of bounds (expected 0..=59)"
        )));
    }
    Ok((u32::from(hour), u32::from(minute), u32::from(second)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::FirmwareErrorKind;
    use crate::protocol::status::feature_bits;
    use crate::transport::mock::MockTransport;

    fn padded_cstr(text: &str, len: usize) -> Vec<u8> {
        assert!(text.len() <= len);
        let mut buf = text.as_bytes().to_vec();
        buf.resize(len, 0_u8);
        buf
    }

    fn assert_unsupported_command(err: &DigiDartError) {
        assert!(
            matches!(err, DigiDartError::Firmware(_)),
            "expected UnsupportedCommand, got {err:?}"
        );
        if let DigiDartError::Firmware(fw) = err {
            assert_eq!(fw.macro_code, 131);
            assert_eq!(fw.micro_code, 133);
            assert_eq!(fw.kind, FirmwareErrorKind::UnsupportedCommand);
        }
    }

    #[tokio::test]
    async fn clock_date_packing_and_validation() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        let d_rx = [20_u32, 12, 26]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        let sd_rx = [1_u32, 6, 25]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        handle.push_exchange_raw(0, 0, d_rx);
        handle.push_exchange_raw(0, 0, vec![]); // set_date(2026, 12, 20)
        handle.push_exchange_raw(0, 0, vec![]); // set_date(26, 12, 20)
        handle.push_exchange_raw(0, 0, sd_rx);
        handle.push_exchange_raw(0, 0, vec![]); // set_start_date
        // Out-of-range word from firmware produces Protocol error rather than truncating
        let bad_rx = [20_u32, 12, 300]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        handle.push_exchange_raw(0, 0, bad_rx);

        let dart = DigiDart::from_transport(mock);
        let dev = dart.device();

        assert_eq!(
            dev.date().await.unwrap(),
            DeviceDate {
                day: 20,
                month: 12,
                year: 26
            }
        );
        // Invalid bounds rejected before wire I/O
        for (year, month, day) in [
            (100, 12, 20),
            (1987, 12, 20),
            (2088, 12, 20),
            (2100, 12, 20),
            (2026, 0, 20),
            (2026, 13, 20),
            (2026, 12, 0),
            (2026, 12, 32),
        ] {
            assert!(matches!(
                dev.set_date(year, month, day).await,
                Err(DigiDartError::InvalidParameter(_))
            ));
        }
        for year in [1987, 2088] {
            assert!(matches!(
                dev.set_start_date(year, 1, 1).await,
                Err(DigiDartError::InvalidParameter(_))
            ));
        }
        dev.set_date(2026, 12, 20).await.unwrap();
        dev.set_date(26, 12, 20).await.unwrap();
        assert_eq!(
            dev.start_date().await.unwrap(),
            DeviceDate {
                day: 1,
                month: 6,
                year: 25
            }
        );
        dev.set_start_date(2025, 6, 1).await.unwrap();
        assert!(matches!(dev.date().await, Err(DigiDartError::Protocol(_))));

        let [ex0, ex1, ex2, ex3, ex4, _]: [_; 6] = handle.recorded_exchanges().try_into().unwrap();
        // Wire order for SET_DATE / SET_DATE_START is (day, month, year_2digit)
        let expected_date: Vec<u8> = [20_u32, 12, 26]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        assert_eq!(ex0.opcode, opcodes::SHOW_DATE);
        assert_eq!(ex1.opcode, opcodes::SET_DATE);
        assert_eq!(ex1.payload, expected_date);
        assert_eq!(ex1.retry, RetryPolicy::WriteOnly);
        assert_eq!(ex2.opcode, opcodes::SET_DATE);
        assert_eq!(ex2.payload, expected_date);
        assert_eq!(ex3.opcode, opcodes::SHOW_DATE_START);
        assert_eq!(ex4.opcode, opcodes::SET_DATE_START);
        assert_eq!(
            ex4.payload,
            [1_u32, 6, 25]
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn clock_time_packing_and_validation() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        let t_rx = [22_u32, 35, 59]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        let st_rx = [8_u32, 15, 0]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        handle.push_exchange_raw(0, 0, t_rx);
        handle.push_exchange_raw(0, 0, vec![]); // set_time
        handle.push_exchange_raw(0, 0, st_rx);
        handle.push_exchange_raw(0, 0, vec![]); // set_start_time

        let dart = DigiDart::from_transport(mock);
        let dev = dart.device();
        assert_eq!(
            dev.time().await.unwrap(),
            DeviceTime {
                hour: 22,
                minute: 35,
                second: 59
            }
        );
        for (hour, minute, second) in [(24, 0, 0), (12, 60, 0), (12, 0, 60)] {
            assert!(matches!(
                dev.set_time(hour, minute, second).await,
                Err(DigiDartError::InvalidParameter(_))
            ));
        }
        dev.set_time(22, 35, 59).await.unwrap();
        assert_eq!(
            dev.start_time().await.unwrap(),
            DeviceTime {
                hour: 8,
                minute: 15,
                second: 0
            }
        );
        dev.set_start_time(8, 15, 0).await.unwrap();

        let [ex0, ex1, ex2, ex3]: [_; 4] = handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(ex0.opcode, opcodes::SHOW_TIME);
        assert_eq!(ex1.opcode, opcodes::SET_TIME);
        assert_eq!(
            ex1.payload,
            [22_u32, 35, 59]
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(ex2.opcode, opcodes::SHOW_TIME_START);
        assert_eq!(ex3.opcode, opcodes::SET_TIME_START);
    }

    #[tokio::test]
    async fn date_sliding_century_window_1988_to_2087() {
        assert_eq!(
            DeviceDate {
                day: 1,
                month: 1,
                year: 88
            }
            .full_year(),
            1988
        );
        assert_eq!(
            DeviceDate {
                day: 31,
                month: 12,
                year: 99
            }
            .full_year(),
            1999
        );
        assert_eq!(
            DeviceDate {
                day: 1,
                month: 1,
                year: 0
            }
            .full_year(),
            2000
        );
        assert_eq!(
            DeviceDate {
                day: 31,
                month: 12,
                year: 87
            }
            .full_year(),
            2087
        );

        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        for _ in 0..4_u8 {
            handle.push_exchange_raw(0, 0, vec![]);
        }
        let dart = DigiDart::from_transport(mock);
        let dev = dart.device();

        // Out-of-window boundary years rejected before wire I/O
        assert!(matches!(
            dev.set_date(1987, 12, 31).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            dev.set_date(2088, 1, 1).await,
            Err(DigiDartError::InvalidParameter(_))
        ));

        // Valid sliding-window boundary years encode as (day, month, year_2digit)
        dev.set_date(1988, 1, 2).await.unwrap();
        dev.set_date(1999, 12, 31).await.unwrap();
        dev.set_date(2000, 1, 1).await.unwrap();
        dev.set_start_date(2087, 12, 30).await.unwrap();

        let [ex0, ex1, ex2, ex3]: [_; 4] = handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(
            ex0.payload,
            [2_u32, 1, 88]
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            ex1.payload,
            [31_u32, 12, 99]
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            ex2.payload,
            [1_u32, 1, 0]
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(ex3.opcode, opcodes::SET_DATE_START);
        assert_eq!(
            ex3.payload,
            [30_u32, 12, 87]
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn debug_test_mode_and_rs232_special() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 0x05_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, 2_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, vec![]);
        handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec());
        handle.push_exchange_raw(0, 0, vec![]);

        let dart = DigiDart::from_transport(mock);
        let dev = dart.device();
        assert_eq!(dev.debug_flags().await.unwrap(), 0x05);
        dev.set_debug_flags(0x0A).await.unwrap();
        assert_eq!(dev.test_mode().await.unwrap(), 2);
        dev.set_test_mode(1).await.unwrap();
        assert!(dev.rs232_special().await.unwrap());
        dev.set_rs232_special(false).await.unwrap();

        let [ex0, ex1, ex2, ex3, ex4, ex5]: [_; 6] =
            handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(ex0.opcode, opcodes::SHOW_DEBUG);
        assert_eq!(ex1.opcode, opcodes::SET_DEBUG);
        assert_eq!(ex1.payload, 0x0A_u32.to_be_bytes().to_vec());
        assert_eq!(ex2.opcode, opcodes::SHOW_MODE_TEST);
        assert_eq!(ex3.opcode, opcodes::SET_MODE_TEST);
        assert_eq!(ex3.payload, 1_u32.to_be_bytes().to_vec());
        assert_eq!(ex4.opcode, opcodes::SHOW_RS232_SPECIAL);
        assert_eq!(ex5.opcode, opcodes::SET_RS232_SPECIAL);
        assert_eq!(ex5.payload, 0_u32.to_be_bytes().to_vec());
    }

    #[tokio::test]
    async fn destructive_flash_and_config_use_retry_never_and_clear_cache() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_handle = usb.handle();
        for _ in 0..10_u8 {
            usb_handle.push_exchange_raw(0, 0, vec![]);
        }

        let udart = DigiDart::from_transport(usb);
        let dev = udart.device();

        // Populate cache and confirm cache-invalidating calls clear it
        udart
            .lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xAA; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        dev.read_configuration(2).await.unwrap();
        assert!(udart.lock_protocol().await.sample_block_cache().is_none());

        dev.write_configuration().await.unwrap();
        dev.erase_configuration(3).await.unwrap();
        dev.erase_configuration_all().await.unwrap();
        dev.open_file_flash().await.unwrap();

        udart
            .lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xBB; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        dev.close_file_flash(0xBEEF).await.unwrap();
        assert!(udart.lock_protocol().await.sample_block_cache().is_none());

        udart
            .lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xCC; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        dev.erase_flash_full().await.unwrap();
        assert!(udart.lock_protocol().await.sample_block_cache().is_none());

        udart
            .lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xDD; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        dev.power_off().await.unwrap();
        assert!(udart.lock_protocol().await.sample_block_cache().is_none());

        udart
            .lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xEE; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        dev.initialize().await.unwrap();
        assert!(udart.lock_protocol().await.sample_block_cache().is_none());

        udart
            .lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xFF; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        dev.reset().await.unwrap();
        assert!(udart.lock_protocol().await.sample_block_cache().is_none());

        let ulog = usb_handle.recorded_exchanges();
        for rec in &ulog {
            assert_eq!(
                rec.retry,
                RetryPolicy::Never,
                "opcode 0x{:04X} must use RetryPolicy::Never",
                rec.opcode
            );
        }
        let [u0, u1, u2, u3, u4, u5, u6, u7, u8, u9]: [_; 10] = ulog.try_into().unwrap();
        assert_eq!(u0.opcode, opcodes::READ_CONFIGURATION);
        assert_eq!(u0.payload, 2_u32.to_be_bytes().to_vec());
        assert_eq!(u1.opcode, opcodes::WRITE_CONFIGURATION);
        assert_eq!(u2.opcode, opcodes::ERASE_CONFIGURATION);
        assert_eq!(u2.payload, 3_u32.to_be_bytes().to_vec());
        assert_eq!(u3.opcode, opcodes::ERASE_CONFIGURATION_ALL);
        assert_eq!(u4.opcode, opcodes::OPEN_FILE_FLASH);
        assert_eq!(u5.opcode, opcodes::CLOSE_FILE_FLASH);
        assert_eq!(u5.payload, 0xBEEF_u32.to_be_bytes().to_vec());
        assert_eq!(u6.opcode, opcodes::ERASE_FLASH_FULL);
        assert_eq!(u7.opcode, opcodes::OFF);
        assert_eq!(u8.opcode, opcodes::INITIALIZE);
        assert_eq!(u9.opcode, opcodes::RESET);
    }

    #[tokio::test]
    async fn display_marker_radix_and_autoloop() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_handle = usb.handle();
        usb_handle.push_exchange_raw(0, 0, vec![]); // enable display
        usb_handle.push_exchange_raw(0, 0, vec![]); // disable display
        usb_handle.push_exchange_raw(0, 0, vec![]); // set_marker
        usb_handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // autoloop
        usb_handle.push_exchange_raw(0, 0, 0_u32.to_be_bytes().to_vec()); // autoloop_special
        usb_handle.push_exchange_raw(0, 0, vec![]); // set_autoloop_special

        let udart = DigiDart::from_transport(usb);
        let dev = udart.device();

        // No SHOW_DISPLAY opcode exists on USB or RS-232
        assert!(matches!(
            dev.display_enabled().await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        dev.set_display_enabled(true).await.unwrap();
        dev.set_display_enabled(false).await.unwrap();

        // SHOW_MARKER is an unsupported stub -> 0x83/0x85
        assert_unsupported_command(&dev.marker().await.unwrap_err());
        assert!(matches!(
            dev.set_marker(0x8000).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        dev.set_marker(1024).await.unwrap();

        // SHOW_RADIX / SET_RADIX_BINARY are local
        assert_eq!(dev.radix(), Radix::Binary);
        assert!(dev.set_radix(Radix::Binary).warnings.is_empty());

        // AUTOLOOP is USB-only
        assert!(dev.autoloop().await.unwrap());
        assert!(!dev.autoloop_special().await.unwrap());
        dev.set_autoloop_special(true).await.unwrap();

        let [u0, u1, u2, u3, u4, u5]: [_; 6] = usb_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(u0.opcode, opcodes::ENABLE_DISPLAY);
        assert_eq!(u1.opcode, opcodes::DISABLE_DISPLAY);
        assert_eq!(u2.opcode, opcodes::SET_MARKER);
        assert_eq!(u2.payload, 1024_u32.to_be_bytes().to_vec());
        assert_eq!(u3.opcode, opcodes::SHOW_AUTOLOOP);
        assert_eq!(u4.opcode, opcodes::SHOW_AUTOLOOP_SPECIAL);
        assert_eq!(u5.opcode, opcodes::SET_AUTOLOOP_SPECIAL);
        assert_eq!(u5.payload, 1_u32.to_be_bytes().to_vec());

        // RS-232 rejects AUTOLOOP
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let sdart = DigiDart::from_transport(ser);
        assert!(matches!(
            sdart.device().autoloop().await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        assert!(matches!(
            sdart.device().autoloop_special().await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        assert!(matches!(
            sdart.device().set_autoloop_special(true).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
    }

    #[test]
    fn features_and_model_info_zero_traffic_serial_and_mask() {
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let ser_handle = ser.handle();
        let sdart = DigiDart::from_transport(ser);
        let sinfo = sdart.device().model_info();
        assert_eq!(sinfo.transport, TransportKind::Serial);
        assert_eq!(sdart.device().features(), FeatureMask::RS232);
        assert_eq!(sinfo.features.count_ones(), 42);
        assert!(sinfo.features.is_feature(feature_bits::MIOFEAT_DOWNLOAD));
        assert!(!sinfo.features.is_feature(feature_bits::MIOFEAT_RS232));
        assert_eq!(ser_handle.recorded_exchanges().len(), 0);
        assert_eq!(sdart.device().configuration_mask(), CONF_MASK);
    }

    #[test]
    fn features_and_model_info_zero_traffic_usb_variants() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_handle = usb.handle();
        let udart = DigiDart::from_transport(usb);
        let uinfo = udart.device().model_info();
        assert_eq!(uinfo.transport, TransportKind::Usb);
        assert_eq!(uinfo.model, DigiDartModel::DigiDart);
        assert_eq!(udart.device().features(), FeatureMask::DIGIDART);
        assert_eq!(uinfo.features.count_ones(), 41);
        assert!(uinfo.features.is_feature(feature_bits::MIOFEAT_OPTIMIZE));
        assert!(!uinfo.features.is_feature(feature_bits::MIOFEAT_PUR));
        assert_eq!(usb_handle.recorded_exchanges().len(), 0);

        let lf = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDartLf);
        let lf_handle = lf.handle();
        let lfdart = DigiDart::from_transport(lf);
        let lfinfo = lfdart.device().model_info();
        assert_eq!(lfinfo.model, DigiDartModel::DigiDartLf);
        assert_eq!(lfdart.device().features(), FeatureMask::DIGIDART_LF);
        assert_eq!(lfinfo.features.count_ones(), 39);
        assert!(!lfinfo.features.is_feature(feature_bits::MIOFEAT_HVRANGE));
        assert!(!lfinfo.features.is_feature(feature_bits::MIOFEAT_OPTIMIZE));
        assert!(!lfinfo.features.is_feature(feature_bits::MIOFEAT_SHUTDOWN));
        assert!(lfinfo.features.is_feature(feature_bits::MIOFEAT_PUR));
        assert_eq!(lf_handle.recorded_exchanges().len(), 0);
    }

    #[tokio::test]
    async fn identity_version_and_configuration_usb_vs_serial() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_handle = usb.handle();
        usb_handle.push_exchange_raw(0, 0, padded_cstr("digiDART v2.1", 128));
        usb_handle.push_exchange_raw(0, 0, (-42_i32).to_be_bytes().to_vec());
        usb_handle.push_exchange_raw(0, 0, padded_cstr("CFG_USB", 128));
        usb_handle.push_exchange_raw(0, 0, 4_u32.to_be_bytes().to_vec());
        usb_handle.push_exchange_raw(0, 0, padded_cstr("SLOT_1", 128));
        usb_handle.push_exchange_raw(0, 0, padded_cstr("LAB_A", 128));
        usb_handle.push_exchange_raw(0, 0, vec![]);
        usb_handle.push_exchange_raw(0, 0, padded_cstr("UART_CFG", 128));
        usb_handle.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec());
        usb_handle.push_exchange_raw(0, 0, vec![]);

        let udart = DigiDart::from_transport(usb);
        let dev = udart.device();
        assert_eq!(dev.version().await.unwrap(), "digiDART v2.1");
        assert_eq!(dev.logic_version().await.unwrap(), -42_i32);
        assert_eq!(dev.configuration().await.unwrap(), "CFG_USB");
        assert_eq!(dev.configuration_count().await.unwrap(), 4);
        assert_eq!(dev.configuration_id(1).await.unwrap(), "SLOT_1");
        assert_eq!(dev.configuration_label().await.unwrap(), "LAB_A");
        dev.set_configuration_label("LAB_B").await.unwrap();
        assert_eq!(dev.configuration_uart().await.unwrap(), "UART_CFG");
        assert!(dev.configuration_special().await.unwrap());
        dev.set_configuration_special(false).await.unwrap();

        let [u0, u1, u2, u3, u4, u5, u6, u7, u8, u9]: [_; 10] =
            usb_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(u0.opcode, opcodes::SHOW_VERSION);
        assert_eq!(u0.expected_rx_payload_len, 128);
        assert_eq!(u1.opcode, opcodes::SHOW_VERSION_LOGIC);
        assert_eq!(u2.opcode, opcodes::SHOW_CONFIGURATION);
        assert_eq!(u2.payload, 0_u32.to_be_bytes().to_vec());
        assert_eq!(u2.expected_rx_payload_len, 128);
        assert_eq!(u3.opcode, opcodes::SHOW_CONFIGURATION_COUNT);
        assert_eq!(u4.opcode, opcodes::SHOW_CONFIGURATION_ID);
        assert_eq!(u4.payload, 1_u32.to_be_bytes().to_vec());
        assert_eq!(u4.expected_rx_payload_len, 128);
        assert_eq!(u5.opcode, opcodes::SHOW_CONFIGURATION_LABEL);
        assert_eq!(u5.expected_rx_payload_len, 128);
        assert_eq!(u6.opcode, opcodes::SET_CONFIGURATION_LABEL);
        assert_eq!(u6.payload, b"LAB_B\0".to_vec());
        assert_eq!(u6.retry, RetryPolicy::WriteOnly);
        assert_eq!(u7.opcode, opcodes::SHOW_CONFIGURATION_UART);
        assert_eq!(u7.expected_rx_payload_len, 128);
        assert_eq!(u8.opcode, opcodes::SHOW_CONFIGURATION_SPECIAL);
        assert_eq!(u9.opcode, opcodes::SET_CONFIGURATION_SPECIAL);
        assert_eq!(u9.payload, 0_u32.to_be_bytes().to_vec());
        assert_eq!(u9.retry, RetryPolicy::WriteOnly);

        // RS-232: SHOW_VERSION/LABEL/UART/ID use 32 B; SHOW_CONFIGURATION sends NO arg and reads 96 B
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let ser_handle = ser.handle();
        ser_handle.push_exchange_raw(0, 0, padded_cstr("v2.1-ser", 32));
        ser_handle.push_exchange_raw(0, 0, padded_cstr("CFG_SER", 96));
        ser_handle.push_exchange_raw(0, 0, padded_cstr("ID_SER", 32));
        ser_handle.push_exchange_raw(0, 0, padded_cstr("LBL_SER", 32));
        ser_handle.push_exchange_raw(0, 0, padded_cstr("UART_SER", 32));

        let sdart = DigiDart::from_transport(ser);
        let sdev = sdart.device();
        assert_eq!(sdev.version().await.unwrap(), "v2.1-ser");
        assert_eq!(sdev.configuration().await.unwrap(), "CFG_SER");
        assert_eq!(sdev.configuration_id(2).await.unwrap(), "ID_SER");
        assert_eq!(sdev.configuration_label().await.unwrap(), "LBL_SER");
        assert_eq!(sdev.configuration_uart().await.unwrap(), "UART_SER");

        let [s0, s1, s2, s3, s4]: [_; 5] = ser_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(s0.expected_rx_payload_len, 32);
        assert_eq!(s1.opcode, opcodes::SHOW_CONFIGURATION);
        assert_eq!(s1.payload, Vec::<u8>::new());
        assert_eq!(s1.expected_rx_payload_len, 96);
        assert_eq!(s2.expected_rx_payload_len, 32);
        assert_eq!(s3.expected_rx_payload_len, 32);
        assert_eq!(s4.expected_rx_payload_len, 32);
    }

    #[tokio::test]
    async fn maintenance_backdoor_and_stubs_use_retry_never_and_clear_cache() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_handle = usb.handle();
        usb_handle.push_exchange_raw(0, 0, 0x1234_5678_u32.to_be_bytes().to_vec()); // USB BACKDOOR

        let udart = DigiDart::from_transport(usb);
        let dev = udart.device();

        // Unsupported stubs return 0x83/0x85 with zero wire traffic (never retried)
        for res in [
            dev.write_file_flash(&[1, 2, 3]).await.map(|_| ()),
            dev.read_file_flash(0, 16).await.map(|_| ()),
            dev.erase_file_flash().await.map(|_| ()),
            dev.eeprom(&[0x55]).await.map(|_| ()),
        ] {
            assert_unsupported_command(&res.unwrap_err());
        }

        // USB BACKDOOR sends 2x u32_be and returns u32_be with RetryPolicy::Never
        udart
            .lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0x11; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        let resp = dev.backdoor(7, 0x0102_0304, 0x9999_9999).await.unwrap();
        assert_eq!(resp.value, Some(0x1234_5678));
        assert!(resp.outcome.warnings.is_empty());
        assert!(udart.lock_protocol().await.sample_block_cache().is_none());

        // USB BACKDOOR short payload produces Protocol error and still invalidates cache
        usb_handle.push_exchange_raw(0, 0, vec![0x01, 0x02]);
        udart
            .lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0x33; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert!(matches!(
            dev.backdoor(1, 2, 3).await,
            Err(DigiDartError::Protocol(_))
        ));
        assert!(udart.lock_protocol().await.sample_block_cache().is_none());

        // USB BACKDOOR firmware error still invalidates cache
        usb_handle.push_exchange_raw(131, 137, vec![0, 0, 0, 0]);
        udart
            .lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0x44; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert!(matches!(
            dev.backdoor(1, 2, 3).await,
            Err(DigiDartError::Firmware(_))
        ));
        assert!(udart.lock_protocol().await.sample_block_cache().is_none());

        // Selftest also uses RetryPolicy::Never and clears cache
        usb_handle.push_exchange_raw(0, 0, vec![]);
        udart
            .lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0x22; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        dev.selftest(0x0F).await.unwrap();
        assert!(udart.lock_protocol().await.sample_block_cache().is_none());

        let ulog = usb_handle.recorded_exchanges();
        for rec in &ulog {
            assert_eq!(
                rec.retry,
                RetryPolicy::Never,
                "opcode 0x{:04X} must use RetryPolicy::Never",
                rec.opcode
            );
        }
        let [u0, _, _, u3]: [_; 4] = ulog.try_into().unwrap();
        assert_eq!(u0.opcode, opcodes::BACKDOOR);
        assert_eq!(
            u0.payload,
            [7_u32, 0x0102_0304]
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(u0.expected_rx_payload_len, 4);
        assert_eq!(u3.opcode, opcodes::TEST);
        assert_eq!(u3.payload, 0x0F_u32.to_be_bytes().to_vec());
    }

    #[tokio::test]
    async fn monitors_and_battery_status_usb_and_serial() {
        // USB: monitor strings are 128 B
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_handle = usb.handle();
        usb_handle.push_exchange_raw(0, 0, 3_i32.to_be_bytes().to_vec()); // monitor_count
        usb_handle.push_exchange_raw(0, 0, padded_cstr("Temp C", 128));
        usb_handle.push_exchange_raw(0, 0, padded_cstr("24.5", 128));
        // battery_status() scans monitors 0..3
        usb_handle.push_exchange_raw(0, 0, 3_i32.to_be_bytes().to_vec());
        usb_handle.push_exchange_raw(0, 0, padded_cstr("Board Temp", 128));
        usb_handle.push_exchange_raw(0, 0, padded_cstr("Battery Voltage", 128));
        usb_handle.push_exchange_raw(0, 0, padded_cstr("12.4 V", 128));
        usb_handle.push_exchange_raw(0, 0, padded_cstr("BATT %", 128));
        usb_handle.push_exchange_raw(0, 0, padded_cstr("87%", 128));
        // battery_status() edge cases: count == 0 (empty), count < 0 (Protocol error), and count > MAX_MONITOR_COUNT
        usb_handle.push_exchange_raw(0, 0, 0_i32.to_be_bytes().to_vec());
        usb_handle.push_exchange_raw(0, 0, (-1_i32).to_be_bytes().to_vec());
        usb_handle.push_exchange_raw(0, 0, 1_026_i32.to_be_bytes().to_vec());

        let udart = DigiDart::from_transport(usb);
        let dev = udart.device();
        assert_eq!(dev.monitor_count().await.unwrap(), 3_i32);
        assert_eq!(dev.monitor_label(0).await.unwrap(), "Temp C");
        assert_eq!(dev.monitor_value(0).await.unwrap(), "24.5");
        assert!(matches!(
            dev.monitor_label(1025).await,
            Err(DigiDartError::InvalidParameter(_))
        ));
        assert!(matches!(
            dev.monitor_value(1025).await,
            Err(DigiDartError::InvalidParameter(_))
        ));

        let batt = dev.battery_status().await.unwrap();
        assert_eq!(
            batt.monitors,
            vec![
                MonitorReading {
                    index: 1,
                    label: "Battery Voltage".into(),
                    value: "12.4 V".into(),
                },
                MonitorReading {
                    index: 2,
                    label: "BATT %".into(),
                    value: "87%".into(),
                },
            ]
        );
        assert_eq!(dev.battery_status().await.unwrap().monitors.len(), 0);
        assert!(matches!(
            dev.battery_status().await,
            Err(DigiDartError::Protocol(_))
        ));
        assert!(matches!(
            dev.battery_status().await,
            Err(DigiDartError::InvalidParameter(_))
        ));

        let [u0, u1, u2, _, _, _, _, _, _, _, _, _]: [_; 12] =
            usb_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(u0.opcode, opcodes::SHOW_MONITOR_MAXIMUM);
        assert_eq!(u1.opcode, opcodes::SHOW_MONITOR_LABEL);
        assert_eq!(u1.expected_rx_payload_len, 128);
        assert_eq!(u2.opcode, opcodes::SHOW_MONITOR_VALUE);
        assert_eq!(u2.expected_rx_payload_len, 128);

        // RS-232: monitor strings are 64 B
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let ser_handle = ser.handle();
        ser_handle.push_exchange_raw(0, 0, padded_cstr("VBAT", 64));
        ser_handle.push_exchange_raw(0, 0, padded_cstr("11.9 V", 64));
        let sdart = DigiDart::from_transport(ser);
        assert_eq!(sdart.device().monitor_label(1).await.unwrap(), "VBAT");
        assert_eq!(sdart.device().monitor_value(1).await.unwrap(), "11.9 V");
        let [s0, s1]: [_; 2] = ser_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(s0.expected_rx_payload_len, 64);
        assert_eq!(s1.expected_rx_payload_len, 64);
    }

    #[tokio::test]
    async fn serial_backdoor_app_data_remote_and_doident() {
        // USB app_data uses 180 B and rejects DOIDENT
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_handle = usb.handle();
        usb_handle.push_exchange_raw(0, 0, padded_cstr("APP_USB_VAL", 180));
        usb_handle.push_exchange_raw(0, 0, vec![]);
        let udart = DigiDart::from_transport(usb);
        assert_eq!(
            udart.device().app_data("mykey").await.unwrap(),
            "APP_USB_VAL"
        );
        udart.device().set_app_data("mykey", "val").await.unwrap();
        assert!(!udart.device().remote_enabled());
        assert!(udart.device().set_remote_enabled(true).warnings.is_empty());
        assert!(udart.device().reset_remote().warnings.is_empty());
        assert!(matches!(
            udart.device().start_do_ident().await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        assert!(matches!(
            udart.device().do_ident_status(0).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        assert!(matches!(
            udart.device().do_ident_count(0).await,
            Err(DigiDartError::UnsupportedModel(_))
        ));
        let [u0, u1]: [_; 2] = usb_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(u0.opcode, opcodes::SHOW_DATA_APPLICATION);
        assert_eq!(u0.payload, b"mykey\0".to_vec());
        assert_eq!(u0.expected_rx_payload_len, 180);
        assert_eq!(u1.opcode, opcodes::SET_DATA_APPLICATION);
        assert_eq!(u1.payload, b"mykey\0val\0".to_vec());
        assert_eq!(u1.retry, RetryPolicy::WriteOnly);

        // RS-232: BACKDOOR takes 3x u32_be -> status; app_data uses 126 B; DOIDENT supported
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let ser_handle = ser.handle();
        ser_handle.push_exchange_raw(0, 0, vec![]); // BACKDOOR
        ser_handle.push_exchange_raw(0, 0, padded_cstr("APP_SER_VAL", 126));
        ser_handle.push_exchange_raw(0, 0, vec![]); // START_DOIDENT
        ser_handle.push_exchange_raw(0, 0, padded_cstr("Cs137 98%", 128)); // SHOW_DOIDENT (128 B on RS-232!)
        ser_handle.push_exchange_raw(0, 0, 2_u32.to_be_bytes().to_vec()); // SHOW_DOIDENT_COUNT

        let sdart = DigiDart::from_transport(ser);
        let sdev = sdart.device();
        let resp = sdev.backdoor(1, 2, 3).await.unwrap();
        assert_eq!(resp.value, None);
        assert!(resp.outcome.warnings.is_empty());
        assert_eq!(sdev.app_data("k").await.unwrap(), "APP_SER_VAL");
        sdev.start_do_ident().await.unwrap();
        assert_eq!(sdev.do_ident_status(0).await.unwrap(), "Cs137 98%");
        assert_eq!(sdev.do_ident_count(1).await.unwrap(), 2);

        let [s0, s1, s2, s3, s4]: [_; 5] = ser_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(s0.opcode, opcodes::BACKDOOR);
        assert_eq!(
            s0.payload,
            [1_u32, 2, 3]
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(s0.expected_rx_payload_len, 0);
        assert_eq!(s0.retry, RetryPolicy::Never);
        assert_eq!(s1.expected_rx_payload_len, 126);
        assert_eq!(s2.opcode, opcodes::START_DOIDENT);
        assert_eq!(s2.retry, RetryPolicy::WriteOnly);
        assert_eq!(s3.opcode, opcodes::SHOW_DOIDENT);
        assert_eq!(s3.payload, 0_u32.to_be_bytes().to_vec());
        assert_eq!(s3.expected_rx_payload_len, 128);
        assert_eq!(s4.opcode, opcodes::SHOW_DOIDENT_COUNT);
        assert_eq!(s4.payload, 1_u32.to_be_bytes().to_vec());
    }

    #[tokio::test]
    async fn serial_number_usb_descriptor_zero_traffic_and_fallbacks() {
        // USB with descriptor: zero wire traffic
        let mut usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        usb.set_serial_number(Some("USB-12345".into()));
        let usb_handle = usb.handle();
        let udart = DigiDart::from_transport(usb);
        assert_eq!(udart.device().serial_number().await.unwrap(), "USB-12345");
        assert_eq!(usb_handle.recorded_exchanges().len(), 0);

        // USB without descriptor: falls back to SHOW_SNUM (0x0092, 8 B payload)
        let usb_no_desc = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let usb_no_desc_handle = usb_no_desc.handle();
        usb_no_desc_handle.push_exchange_raw(0, 0, padded_cstr("FW-0001", 8));
        let undart = DigiDart::from_transport(usb_no_desc);
        assert_eq!(undart.device().serial_number().await.unwrap(), "FW-0001");
        let [un0]: [_; 1] = usb_no_desc_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(un0.opcode, opcodes::SHOW_SNUM_SERIAL);
        assert_eq!(un0.expected_rx_payload_len, 8);
        assert_eq!(un0.retry, RetryPolicy::Idempotent);

        // RS-232: always queries remote SHOW_SNUM (0x0092, 8 B payload / 10 B total)
        let mut ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        ser.set_serial_number(Some("IGNORED".into()));
        let ser_handle = ser.handle();
        ser_handle.push_exchange_raw(0, 0, padded_cstr("SER-999", 8));
        let sdart = DigiDart::from_transport(ser);
        assert_eq!(sdart.device().serial_number().await.unwrap(), "SER-999");

        // SET_SNUM uses RetryPolicy::Never
        ser_handle.push_exchange_raw(0, 0, vec![]);
        sdart.device().set_serial_number("NEW-SN").await.unwrap();
        let [s0, s1]: [_; 2] = ser_handle.recorded_exchanges().try_into().unwrap();
        assert_eq!(s0.opcode, opcodes::SHOW_SNUM_SERIAL);
        assert_eq!(s0.expected_rx_payload_len, 8);
        assert_eq!(s0.retry, RetryPolicy::Idempotent);
        assert_eq!(s1.opcode, opcodes::SET_SNUM);
        assert_eq!(s1.payload, b"NEW-SN\0".to_vec());
        assert_eq!(s1.retry, RetryPolicy::Never);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn system_types_serde_round_trip() {
        let info = ModelInfo {
            transport: TransportKind::Usb,
            model: DigiDartModel::DigiDart,
            features: FeatureMask::DIGIDART,
        };
        assert_eq!(
            serde_json::from_str::<ModelInfo>(&serde_json::to_string(&info).unwrap()).unwrap(),
            info
        );
        let batt = BatteryStatus {
            monitors: vec![MonitorReading {
                index: 1,
                label: "BATT".into(),
                value: "12.0 V".into(),
            }],
        };
        assert_eq!(
            serde_json::from_str::<BatteryStatus>(&serde_json::to_string(&batt).unwrap()).unwrap(),
            batt
        );
        let date = DeviceDate {
            day: 20,
            month: 12,
            year: 26,
        };
        assert_eq!(
            serde_json::from_str::<DeviceDate>(&serde_json::to_string(&date).unwrap()).unwrap(),
            date
        );
        let time = DeviceTime {
            hour: 22,
            minute: 35,
            second: 1,
        };
        assert_eq!(
            serde_json::from_str::<DeviceTime>(&serde_json::to_string(&time).unwrap()).unwrap(),
            time
        );
        let radix = Radix::Binary;
        assert_eq!(
            serde_json::from_str::<Radix>(&serde_json::to_string(&radix).unwrap()).unwrap(),
            radix
        );
        let br_value = BackdoorResponse {
            outcome: CommandOutcome::default(),
            value: Some(42),
        };
        assert_eq!(
            serde_json::from_str::<BackdoorResponse>(&serde_json::to_string(&br_value).unwrap())
                .unwrap(),
            br_value
        );
        let br_status = BackdoorResponse {
            outcome: CommandOutcome::default(),
            value: None,
        };
        assert_eq!(
            serde_json::from_str::<BackdoorResponse>(&serde_json::to_string(&br_status).unwrap())
                .unwrap(),
            br_status
        );
    }
}
